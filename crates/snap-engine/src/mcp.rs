//! MCP server over stdio (JSON-RPC 2.0, newline-delimited).
//!
//! Stdout carries protocol messages only, one JSON object per line. Diagnostics go through `tracing`, which the
//! host binary must send to stderr.

use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};

use parking_lot::Mutex;
use serde_json::{Value, json};
use snap_core::{Result, t, tf};

use crate::Engine;

mod live;
mod preferences;
mod privacy;
mod render;
mod tools;
mod visual;
mod watch;

/// Versions we can speak, newest first. A client asking for another one is answered with the newest.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const SERVER_BUSY: i64 = -32000;

const MAX_WATCHES: usize = 4;
const MAX_OCR: usize = 2;

struct Job {
    watch: bool,
    cancelled: Arc<AtomicBool>,
}

enum Shutdown {
    Eof,
    Abort,
}

/// Serve until the MCP host closes stdin or asks the server to shut down.
pub fn serve_stdio(engine: Engine) -> Result<()> {
    snap_ocr::prewarm_mcp(&engine.settings().ocr);
    let preferences = preferences::Preferences::new(engine, Some(snap_core::paths::settings_file()));
    run(preferences, io::stdin().lock(), io::stdout())
}

/// Embedded servers use the supplied engine without consulting the desktop profile.
pub fn serve(engine: Engine, input: impl BufRead, output: impl Write + Send) -> Result<()> {
    run(preferences::Preferences::new(engine, None), input, output)
}

/// Watches and requests that can invoke OCR run on workers. A cold recognition
/// engine cannot stall the reader. EOF cancels watches but drains piped OCR.
fn run(mut preferences: preferences::Preferences, input: impl BufRead, output: impl Write + Send) -> Result<()> {
    let session = Mutex::new(Session { output, jobs: HashMap::new(), previous: Value::Null, failure: None, closing: false });
    thread::scope(|scope| {
        let result = read_requests(scope, &mut preferences, &session, input);
        session.lock().close(if result.is_ok() { Shutdown::Eof } else { Shutdown::Abort });
        result
    })?;
    if let Some(error) = session.into_inner().failure {
        return Err(error.into());
    }
    Ok(())
}

// The last participant in a legacy JSON-RPC batch sends one array, even if a worker finishes
// before the reader reaches the end of the batch.
type Batch = Arc<Mutex<Vec<Value>>>;

struct Session<W> {
    output: W,
    jobs: HashMap<Value, Job>,
    previous: Value,
    failure: Option<io::Error>,
    closing: bool,
}

impl<W: Write> Session<W> {
    fn close(&mut self, reason: Shutdown) {
        self.closing = true;
        for job in self.jobs.values() {
            if matches!(reason, Shutdown::Abort) || job.watch {
                job.cancelled.store(true, Ordering::Release);
            }
        }
    }

    // Cancellation, retirement of an id and emission of a complete line share one lock.
    // Once a cancellation is accepted, no reply for that job can follow it.
    fn reply(&mut self, batch: Option<Batch>, reply: Option<Value>) {
        if self.failure.is_some() {
            return;
        }
        let reply = if let Some(batch) = batch {
            if let Some(reply) = reply {
                batch.lock().push(reply);
            }
            let Some(replies) = Arc::into_inner(batch) else { return };
            let replies = replies.into_inner();
            if replies.is_empty() {
                return;
            }
            Value::Array(replies)
        } else if let Some(reply) = reply {
            reply
        } else {
            return;
        };
        // The size and flush time become known only after sending, so report them on demand in profile.
        let started = Instant::now();
        let mut line = reply.to_string();
        line.push('\n');
        let writing = Instant::now();
        if let Err(error) = self.output.write_all(line.as_bytes()).and_then(|()| self.output.flush()) {
            self.failure = Some(error);
            self.close(Shutdown::Abort);
            return;
        }
        let written = Instant::now();
        self.previous = json!({
            "request_id": reply.get("id"),
            "encoded_bytes": line.len(),
            "serialize_ms": (writing - started).as_secs_f64() * 1000.0,
            "write_ms": (written - writing).as_secs_f64() * 1000.0,
        });
    }
}

fn read_requests<'scope, W: Write + Send>(
    scope: &'scope thread::Scope<'scope, '_>,
    preferences: &mut preferences::Preferences,
    session: &'scope Mutex<Session<W>>,
    input: impl BufRead,
) -> io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let (messages, batch) = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(messages)) if !messages.is_empty() => (messages, Some(Batch::default())),
            Ok(message) => (vec![message], None),
            Err(e) => {
                let error = error_reply(Value::Null, PARSE_ERROR, tf("mcp.transport.parse", &[("error", &e.to_string())]));
                let mut state = session.lock();
                state.reply(None, Some(error));
                if state.closing {
                    break;
                }
                continue;
            }
        };
        for message in messages {
            if session.lock().closing {
                break;
            }
            if let Some(reply) = handle_message(scope, preferences, session, &message, batch.as_ref()) {
                session.lock().reply(batch.clone(), Some(reply));
            }
        }
        let mut state = session.lock();
        state.reply(batch, None);
        if state.closing {
            break;
        }
    }
    Ok(())
}

// Windows.Media.Ocr has no separate preparation step. Only the embedded reader
// can be warmed there, either directly or via language-aware Auto.
fn preparation_engines() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &crate::OCR_ENGINES
    } else if snap_ocr::sokol_compiled() {
        &["auto", "sokol"]
    } else {
        &[]
    }
}

fn handle_message<'scope, W: Write + Send>(
    scope: &'scope thread::Scope<'scope, '_>,
    preferences: &mut preferences::Preferences,
    session: &'scope Mutex<Session<W>>,
    message: &Value,
    batch: Option<&Batch>,
) -> Option<Value> {
    if !message.is_object() {
        return Some(error_reply(Value::Null, INVALID_REQUEST, t("mcp.transport.object")));
    }
    let method = message.get("method").and_then(Value::as_str);
    let params = &message["params"];
    if method == Some("notifications/cancelled") {
        if let Some(id) = params.get("requestId")
            && let Some(job) = session.lock().jobs.get(id)
        {
            job.cancelled.store(true, Ordering::Release);
        }
        return None;
    }
    if method == Some("shutdown") || method == Some("exit") {
        session.lock().close(Shutdown::Abort);
    }
    // A notification never receives a response. In particular it cannot start an unaddressable job.
    let id = message.get("id")?.clone();
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Some(error_reply(Value::Null, INVALID_REQUEST, t("mcp.transport.invalid_id")));
    }
    if session.lock().jobs.contains_key(&id) {
        return Some(error_reply(Value::Null, INVALID_REQUEST, t("mcp.transport.duplicate")));
    }
    let result = match method {
        Some("initialize") => initialize(params),
        Some("ping") => json!({}),
        Some("tools/list") => json!({ "tools": tools::definitions() }),
        Some("tools/call") => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error_reply(id, INVALID_PARAMS, t("mcp.transport.name")));
            };
            if !tools::exists(name) {
                return Some(error_reply(id, INVALID_PARAMS, tf("mcp.transport.unknown", &[("name", name)])));
            }
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let validated = match tools::validate(name, &args) {
                Ok(validated) => validated,
                Err(error) => {
                    let output = tools::Output::text(crate::exec::error_text(&error));
                    return Some(success(&id, output.into_result(true)));
                }
            };
            if name == "profile" {
                let previous = session.lock().previous.clone();
                if let Some(engine) = args.get("prepare_ocr").and_then(Value::as_str)
                    && let Err(error) = preferences.tools(&args).and_then(|tools| tools.prepare_ocr(engine))
                {
                    let output = tools::Output::text(crate::exec::error_text(&error));
                    return Some(success(&id, output.into_result(true)));
                }
                let mut data = json!({ "previous": previous });
                if !preparation_engines().is_empty() {
                    data["ocr"] = json!(snap_ocr::preparation_status());
                }
                let result = tools::Output::data(data).into_result(false);
                return Some(success(&id, result));
            }
            let tools = match preferences.tools(&args) {
                Ok(tools) => tools,
                Err(error) => {
                    let output = tools::Output::text(crate::exec::error_text(&error));
                    return Some(success(&id, output.into_result(true)));
                }
            };
            let tool = validated.name;
            let watch = tool == "watch_window";
            let (limit, busy) = if watch {
                (MAX_WATCHES, "mcp.transport.busy")
            } else if validated.uses_ocr {
                (MAX_OCR, "mcp.transport.ocr_busy")
            } else {
                return Some(call(tools, &id, name, &args, &AtomicBool::new(false)));
            };
            let cancelled = Arc::new(AtomicBool::new(false));
            {
                let mut state = session.lock();
                if state.jobs.values().filter(|job| job.watch == watch).count() >= limit {
                    return Some(error_reply(id, SERVER_BUSY, t(busy)));
                }
                state.jobs.insert(id.clone(), Job { watch, cancelled: cancelled.clone() });
            }
            let batch = batch.cloned();
            let job_id = id.clone();
            let tools = Arc::clone(tools);
            let started = thread::Builder::new().name(format!("mcp-{tool}")).spawn_scoped(scope, move || {
                let reply = (!cancelled.load(Ordering::Acquire)).then(|| call(&tools, &job_id, tool, &args, &cancelled));
                // A native OCR call can outlive cancellation. Hold its slot until it returns, then discard the result.
                let mut state = session.lock();
                state.jobs.remove(&job_id);
                state.reply(batch, reply.filter(|_| !cancelled.load(Ordering::Acquire)));
            });
            if let Err(error) = started {
                session.lock().jobs.remove(&id);
                tracing::warn!(%error, tool, "could not start MCP worker");
                return Some(error_reply(id, INTERNAL_ERROR, t("mcp.transport.failed")));
            }
            return None;
        }
        Some("shutdown" | "exit" | "notifications/initialized" | "notifications/roots/list_changed") => Value::Null,
        Some(other) => return Some(error_reply(id, METHOD_NOT_FOUND, tf("mcp.transport.method", &[("method", other)]))),
        None => return Some(error_reply(id, INVALID_REQUEST, t("mcp.transport.missing_method"))),
    };
    Some(success(&id, result))
}

fn call(tools: &tools::Tools, id: &Value, name: &str, args: &Value, cancelled: &AtomicBool) -> Value {
    let result = match catch_unwind(AssertUnwindSafe(|| tools.call(name, args, cancelled))) {
        Ok(Ok(output)) => output.into_result(false),
        Ok(Err(e)) => tools::Output::text(crate::exec::error_text(&e)).into_result(true),
        Err(_) => return error_reply(id.clone(), INTERNAL_ERROR, t("mcp.transport.failed")),
    };
    success(id, result)
}

fn success(id: &Value, result: Value) -> Value {
    // Move the potentially large image blocks instead of passing them through json! again.
    let mut reply = json!({ "jsonrpc": "2.0", "id": id });
    reply["result"] = result;
    reply
}

fn initialize(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = PROTOCOL_VERSIONS.into_iter().find(|v| Some(*v) == requested).unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "snapoleon", "title": snap_core::APP_NAME, "version": snap_core::VERSION },
        "instructions": tf("agent_tools.instructions", &[("details", &t("mcp.transport.instructions"))]),
    })
}

fn error_reply(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}
