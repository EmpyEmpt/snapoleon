//! Read-only observation, scoped to this MCP connection. Never send these frames to the GUI pipeline.

use super::{live, privacy, render, visual, watch};
use crate::{CaptureRequest, Engine, agent};
use serde_json::{Map, Value, json};
use snap_capture::WindowInfo;
use snap_core::{Capture, CaptureId, CaptureKind, Error, Rect, Result, RgbaImage, t, tf};
use snap_history::Query;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use store::Store;

mod deliver;
mod inspect;
mod look;
mod observe;
pub(super) mod ocr;
pub(super) mod scene;
mod schema;
mod store;
pub(super) use store::Frame;

pub(super) use schema::{definitions, exists, validate};

const MAX_IMAGE_SIDE: u32 = 1568;
const SNIPPET_CHARS: usize = 240;
const MAX_RESULTS: u32 = 50;
const DEFAULT_RESULTS: u32 = 10;

/// What a tool hands back: content blocks plus optional structured data.
pub(super) struct Output {
    content: Vec<Value>,
    structured: Option<Value>,
}

impl Output {
    pub(super) fn text(text: impl Into<String>) -> Self {
        Self { content: vec![json!({ "type": "text", "text": text.into() })], structured: None }
    }

    /// Text content mirroring structured data, as the protocol recommends for clients without structured support.
    pub(super) fn data(value: Value) -> Self {
        let text = serde_json::to_string(&value).unwrap_or_default();
        Self { content: vec![json!({ "type": "text", "text": text })], structured: Some(value) }
    }

    pub(super) fn into_result(self, is_error: bool) -> Value {
        let mut result = json!({"isError":is_error});
        result["content"] = Value::Array(self.content);
        if let Some(structured) = self.structured {
            result["structuredContent"] = structured;
        }
        result
    }
}

#[derive(Clone, Copy)]
struct Request<'a> {
    args: &'a Value,
    cancelled: &'a AtomicBool,
}

impl Request<'_> {
    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) { Err(Error::Cancelled) } else { Ok(()) }
    }
}

pub(super) struct Tools {
    engine: Engine,
    store: Arc<Store>,
    streams: live::Streams,
    // Advisory flag for list_windows only. Never used to authorize a capture.
    permission_hint: parking_lot::Mutex<Option<(Instant, bool)>>,
}

pub(super) fn ms(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 1_000_000.).round() / 1000.
}
fn invalid(name: &str) -> Error {
    Error::invalid(tf("observe.invalid", &[("name", name)]))
}
fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key].as_str().filter(|v| !v.trim().is_empty()).ok_or_else(|| invalid(key))
}
fn number(args: &Value, key: &str, min: u64, max: u64, default: u64) -> Result<u64> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v.as_u64().filter(|n| (min..=max).contains(n)).ok_or_else(|| invalid(key)),
    }
}
fn flag(args: &Value, key: &str, default: bool) -> Result<bool> {
    args.get(key).map_or(Ok(default), |v| v.as_bool().ok_or_else(|| invalid(key)))
}
fn pin_seconds(args: &Value) -> Result<Option<u64>> {
    args.get("pin_seconds").map(|_| number(args, "pin_seconds", 1, 3600, 600)).transpose()
}
fn target(args: &Value) -> Result<CaptureRequest> {
    match (args.get("id"), args.get("window"), args.get("title")) {
        (Some(id), None, None) | (None, Some(id), None) => {
            Ok(CaptureRequest::Window(Some(id.as_u64().filter(|v| *v > 0).ok_or_else(|| invalid("id"))?)))
        }
        (None, None, Some(_)) => Ok(CaptureRequest::WindowTitled(required(args, "title")?.to_owned())),
        _ => Err(Error::invalid(t("mcp.error.window_needs_target"))),
    }
}
fn resolve(args: &Value) -> Result<WindowInfo> {
    match target(args)? {
        CaptureRequest::Window(Some(id)) => snap_capture::window_by_id(id),
        CaptureRequest::WindowTitled(title) => agent::resolve_window(&title),
        _ => Err(invalid("id")),
    }
}
/// The tool that returns a capture calls this field capture_id. Keep
/// accepting id for earlier clients, without guessing between two values.
fn stored_id(args: &Value) -> Result<&str> {
    match (args.get("capture_id"), args.get("id")) {
        (Some(_), None) => required(args, "capture_id"),
        (None, Some(_)) => required(args, "id"),
        _ => Err(Error::invalid(t("mcp.error.need_capture"))),
    }
}
fn baseline(args: &Value) -> Result<Option<&str>> {
    match (args.get("since_id"), args.get("since")) {
        (Some(_), None) => required(args, "since_id").map(Some),
        (None, Some(_)) => required(args, "since").map(Some),
        (None, None) => Ok(None),
        _ => Err(invalid("since_id")),
    }
}
impl Tools {
    pub(super) fn new(engine: Engine) -> Self {
        Self { engine, store: Arc::default(), streams: live::Streams::default(), permission_hint: Default::default() }
    }

    // Keep pins and live streams on the connection. Their OCR caches already compare
    // the complete OCR settings, and masked views never reuse unmasked recognition.
    pub(super) fn with_preferences(&self, mut fresh: snap_core::Settings) -> Option<Self> {
        snap_core::policy::Policy::load().apply(&mut fresh);
        let mut settings = self.engine.settings();
        if settings.ocr == fresh.ocr && settings.privacy == fresh.privacy {
            return None;
        }
        settings.ocr = fresh.ocr;
        settings.privacy = fresh.privacy;
        let engine = Engine::with_parts(settings, self.engine.secrets(), self.engine.history());
        Some(Self { engine, store: Arc::clone(&self.store), streams: self.streams.clone(), permission_hint: Default::default() })
    }

    pub(super) fn prepare_ocr(&self, name: &str) -> Result<()> {
        snap_ocr::prepare_mcp(&self.engine.settings().ocr, crate::ocr_backend(Some(name))?)
    }

    pub(super) fn call(&self, name: &str, args: &Value, cancelled: &AtomicBool) -> Result<Output> {
        if !args.is_object() {
            return Err(invalid("arguments"));
        }
        let start = Instant::now();
        let request = Request { args, cancelled };
        match name {
            "list_monitors" => list_monitors(),
            "list_windows" => self.list_windows(args),
            "permissions" => Ok(permissions()),
            "capture_screen" => {
                let monitor = match args.get("monitor") {
                    Some(m) => m.as_u64().ok_or_else(|| invalid("monitor"))? as usize,
                    None => snap_capture::monitors()?.iter().find(|m| m.is_primary).map_or(0, |m| m.index),
                };
                self.capture(CaptureRequest::Monitor(monitor), request)
            }
            "capture_window" => self.capture(target(args)?, request),
            "capture_region" => {
                let v = |k: &str| args[k].as_i64().and_then(|n| i32::try_from(n).ok()).ok_or_else(|| invalid(k));
                let (x, y, w, h) = (v("x")?, v("y")?, v("w")?, v("h")?);
                if w <= 0 || h <= 0 || x.checked_add(w).is_none() || y.checked_add(h).is_none() {
                    return Err(invalid("region"));
                }
                self.capture(CaptureRequest::Rect(Rect::new(x, y, w as u32, h as u32)), request)
            }
            "capture_windows" => self.batch(request),
            "watch_window" => self.watch_window(args, cancelled),
            "stop_watch" => {
                let id = args["id"].as_u64().ok_or_else(|| invalid("id"))?;
                Ok(Output::data(json!({"id":id,"stopped":self.streams.stop(id)})))
            }
            "inspect_window" => self.inspect_window(request),
            "look" | "find" => self.look(args, cancelled),
            "pin_capture" => {
                let ttl = flag(args, "pin", true)?.then(|| number(args, "ttl_seconds", 1, 3600, 600)).transpose()?;
                Ok(Output::data(self.store.pin(stored_id(args)?, ttl)?))
            }
            "diff_captures" => {
                let before = self.lookup(required(args, "before_id")?)?;
                let after = self.lookup(required(args, "after_id")?)?;
                self.deliver(&after, request, Some(&before), "changes", &[], json!({"lookup_ms":ms(start)}))
            }
            "ocr_image" => self.ocr_image(request),
            "decode_codes" => self.decode_codes(request),
            "search_history" => self.search_history(args),
            "get_capture" => {
                let frame = self.masked_source(self.lookup(stored_id(args)?)?, request)?;
                self.deliver(&frame, request, None, "image", &[], json!({"lookup_ms":ms(start)}))
            }
            other => Err(Error::NotFound(other.to_string())),
        }
    }

    fn source(&self, call: Request<'_>) -> Result<Arc<Frame>> {
        let args = call.args;
        let frame = match (args.get("path"), args.get("capture_id")) {
            (Some(_), None) => {
                let img = snap_image::encode::load(Path::new(required(args, "path")?))?;
                let id = CaptureId::new().0;
                let details = json!({"capture_id":id, "source":"file"});
                Arc::new(Frame::new(id, Arc::new(img), None, None, 1., Default::default(), details))
            }
            (None, Some(_)) => self.lookup(required(args, "capture_id")?)?,
            _ => return Err(Error::invalid(t("mcp.error.needs_source"))),
        };
        self.masked_source(frame, call)
    }

    // A masked view never fills or reads the unmasked frame's OCR or preview cache.
    fn masked_source(&self, frame: Arc<Frame>, call: Request<'_>) -> Result<Arc<Frame>> {
        let mut policy = privacy::Privacy::for_pixels(&self.engine, call.args, call.cancelled)?;
        if !policy.enabled() {
            return Ok(frame);
        }
        let mut img = (*frame.image).clone();
        let mut report = policy.apply(&self.engine, &mut img)?;
        if let Some(previous) = frame.details.get("privacy") {
            report["auto"] = json!(report["auto"] == true || previous["auto"] == true);
            for key in ["manual", "detected"] {
                report[key] = json!(report[key].as_u64().unwrap_or_default() + previous[key].as_u64().unwrap_or_default());
            }
        }
        let mut window = frame.window.clone();
        if let Some(w) = &mut window {
            w.title.clear();
        }
        let mut details = json!({"privacy":report,"masked_view":true});
        for key in ["taken_at_ms", "stream", "source", "kind", "screen_rect", "window_region", "thumbnail"] {
            if let Some(value) = frame.details.get(key) {
                details[key] = value.clone();
            }
        }
        // A mask changes pixels but retains the original display mapping, even
        // if the desktop has since been rearranged.
        let mut masked =
            Frame::new(CaptureId::new().0, Arc::new(img), frame.screen_rect, window, frame.scale, frame.layout.clone(), details);
        // A mask invalidates text and controls, not the choice of reader.
        masked.observation_engine = frame.observation_engine;
        masked.source_size = frame.source_size;
        masked.privacy = policy.scope(frame.privacy.as_ref(), frame.window_region());
        masked.privacy_timings = policy.timings;
        Ok(Arc::new(masked))
    }

    fn lookup(&self, id: &str) -> Result<Arc<Frame>> {
        if let Some(frame) = self.store.get(id) {
            return Ok(frame);
        }
        let entry = self.history_entry(id)?;
        let mut details = entry_json(&entry);
        let file = match entry.file.filter(|f| f.exists()) {
            Some(file) => file,
            None => {
                details["thumbnail"] = json!(true);
                entry.thumb.ok_or_else(|| Error::NotFound(tf("mcp.error.no_file", &[("id", id)])))?
            }
        };
        let (image, density) = snap_image::encode::load_with_scale(&file)?;
        Ok(Arc::new(Frame::new(id.to_owned(), Arc::new(image), None, None, density.unwrap_or(1.), Default::default(), details)))
    }

    fn history_entry(&self, id: &str) -> Result<snap_history::Entry> {
        let history = self.engine.history().ok_or_else(|| Error::NotFound(t("mcp.error.no_history").into_owned()))?;
        history.get(&snap_core::CaptureId(id.to_string()))?.ok_or_else(|| Error::NotFound(tf("mcp.error.unknown_capture", &[("id", id)])))
    }

    fn decode_codes(&self, call: Request<'_>) -> Result<Output> {
        let codes = self.engine.decode_codes(&self.source(call)?.image);
        let list: Vec<Value> = codes
            .iter()
            .map(|c| json!({ "format": c.format, "text": c.text, "rect": c.rect.map(|r| json!({ "x": r.x, "y": r.y, "w": r.w, "h": r.h })) }))
            .collect();
        Ok(Output::data(json!({ "codes": list })))
    }

    fn search_history(&self, args: &Value) -> Result<Output> {
        let history = self.engine.history().ok_or_else(|| Error::NotFound(t("mcp.error.no_history").into_owned()))?;
        let limit = args.get("limit").and_then(Value::as_u64).map_or(DEFAULT_RESULTS, |l| l.clamp(1, u64::from(MAX_RESULTS)) as u32);
        let text = args.get("query").and_then(Value::as_str).unwrap_or_default().to_string();
        let results: Vec<Value> = history.search(&Query { text, limit, ..Query::default() })?.iter().map(entry_json).collect();
        Ok(Output::data(json!({ "results": results })))
    }
}

fn list_monitors() -> Result<Output> {
    Ok(Output::data(json!({ "monitors": agent::monitors_json()? })))
}

impl Tools {
    fn list_windows(&self, args: &Value) -> Result<Output> {
        let start = Instant::now();
        let mut windows = agent::listed_windows()?;
        let elapsed = ms(start);
        if args.get("pid").is_some() {
            let pid = number(args, "pid", 1, u32::MAX.into(), 0)?;
            windows.retain(|w| u64::from(w.pid) == pid);
        }
        if args.get("query").is_some() {
            let query = required(args, "query")?.to_lowercase();
            windows.retain(|w| [&w.title, &w.app_name].iter().any(|s| s.to_lowercase().contains(&query)));
        }
        // A macOS preflight can take longer than the entire window enumeration. Keep the
        // advisory status for one second, while always asking the OS for fresh rows and titles.
        let mut hint = self.permission_hint.lock();
        let readable = match *hint {
            Some((time, allowed)) if time.elapsed() < std::time::Duration::from_secs(1) => allowed,
            _ => {
                let allowed = agent::can_read_screen();
                *hint = Some((Instant::now(), allowed));
                allowed
            }
        };
        drop(hint);
        let mut value = json!({ "screen_recording": readable });
        if flag(args, "grouped", false)? {
            value["groups"] = json!(snap_core::capture::window_groups(&windows));
        }
        value["windows"] = Value::Array(windows.iter().map(agent::window_json).collect());
        if flag(args, "profile", false)? {
            value["profile"] = json!({"enumerate_ms":elapsed, "total_ms":ms(start)});
        }
        #[cfg(target_os = "macos")]
        let value = {
            let mut value = value;
            if !readable {
                let host = agent::host_app().unwrap_or_else(|| t("engine.agent.unknown_host").into_owned());
                value["hint"] = json!(tf("mcp.windows.no_titles", &[("host", &host)]));
            }
            value
        };
        Ok(Output::data(value))
    }
}

/// This server's permissions and the running app's: on macOS the first are those of the app that started the server,
/// and the second are what captures use, since they go through the app when this process may not read the screen.
fn permissions() -> Output {
    let app = match agent::app_status() {
        Some(app) => json!({ "running": true, "version": app.version, "pid": app.pid, "permissions": app.permissions }),
        None => json!({ "running": snap_platform::ipc::instance_running() }),
    };
    let mut value = json!({ "server": agent::permissions(), "app": app });
    if value["server"]["interactive_session"] == false {
        value["hint"] = json!(t("capture.error.noninteractive"));
    }
    #[cfg(target_os = "macos")]
    {
        value["server_host_app"] = json!(agent::host_app());
        value["hint"] = json!(t("mcp.permissions.hint"));
    }
    Output::data(value)
}

// --- helpers --------------------------------------------------------------------------------------------------------

fn capture_details(cap: &Capture) -> Value {
    let mut details = json!({
        "capture_id": cap.id,
        "kind": kind_name(cap.kind),
        "screen_rect": cap.screen_rect,
        "app": cap.context.app_name,
        "window_title": cap.context.window_title,
        "url": cap.context.url,
    });
    if let Some(window) = &cap.window {
        details["window"] = agent::window_json(window);
    }
    details
}

fn kind_name(kind: CaptureKind) -> Value {
    serde_json::to_value(kind).unwrap_or(Value::Null)
}

fn entry_json(e: &snap_history::Entry) -> Value {
    let snippet: Option<String> = e.text.as_ref().map(|t| t.chars().take(SNIPPET_CHARS).collect());
    let mut object = Map::new();
    object.insert("id".into(), json!(e.id));
    object.insert("kind".into(), kind_name(e.kind));
    object.insert("created".into(), json!(chrono::DateTime::from_timestamp_millis(e.created_ms).map(|d| d.to_rfc3339())));
    object.insert("app".into(), json!(e.context.app_name));
    object.insert("window_title".into(), json!(e.context.window_title));
    object.insert("url".into(), json!(e.context.url));
    object.insert("file".into(), json!(e.file));
    object.insert("width".into(), json!(e.width));
    object.insert("height".into(), json!(e.height));
    object.insert("text".into(), json!(snippet));
    object.insert("links".into(), json!(e.links.iter().map(|l| &l.url).collect::<Vec<_>>()));
    object.insert("tags".into(), json!(e.tags));
    Value::Object(object)
}
