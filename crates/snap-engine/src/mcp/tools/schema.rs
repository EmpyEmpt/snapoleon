//! MCP discovery and argument checks. Only discovery needs fresh localized descriptions.

use std::sync::OnceLock;

use serde_json::{Map, Value, json};
use snap_core::{Result, t};

use crate::mcp::{live, privacy, watch};

use super::{DEFAULT_RESULTS, MAX_IMAGE_SIDE, MAX_RESULTS, invalid};

type InputSchema = fn() -> Value;

const TOOLS: &[(&str, InputSchema)] = &[
    ("list_monitors", empty),
    ("list_windows", list_windows),
    ("look", || observation(false)),
    ("find", || observation(true)),
    ("capture_screen", capture_screen),
    ("capture_window", capture_window),
    ("capture_region", capture_region),
    ("capture_windows", capture_windows),
    ("watch_window", watch_window),
    ("stop_watch", || object(json!({ "id": window_id() }), &["id"])),
    ("inspect_window", inspect_window),
    ("get_capture", get_capture),
    ("pin_capture", pin_capture),
    ("diff_captures", diff_captures),
    ("ocr_image", ocr_image),
    ("decode_codes", || object(source(), &[])),
    ("search_history", search_history),
    ("permissions", empty),
    ("profile", delivery_profile),
];

pub(in crate::mcp) fn exists(name: &str) -> bool {
    TOOLS.iter().any(|&(tool, _)| tool == name)
}

pub(in crate::mcp) fn definitions() -> Vec<Value> {
    TOOLS.iter().map(|&(name, build)| tool(name, build())).collect()
}

pub(in crate::mcp) struct Validated {
    pub name: &'static str,
    pub uses_ocr: bool,
}

/// Check the advertised input before dispatch, including before a watch takes a worker slot.
/// Cache each tool independently so a first capture need not build unrelated schemas.
pub(in crate::mcp) fn validate(name: &str, args: &Value) -> Result<Validated> {
    static INPUTS: [OnceLock<Value>; TOOLS.len()] = [const { OnceLock::new() }; TOOLS.len()];
    let index = TOOLS.iter().position(|&(tool, _)| tool == name).ok_or_else(|| invalid("name"))?;
    let schema = INPUTS[index].get_or_init(TOOLS[index].1);
    check("arguments", args, schema)?;

    // These choices stay out of the root schema for clients that require a flat object.
    if args.get("output").is_some() && args.get("return").is_some() {
        return Err(invalid("output"));
    }
    if matches!(name, "capture_window" | "inspect_window" | "watch_window") {
        super::target(args)?;
    }
    let mode = args.get("output").or_else(|| args.get("return")).and_then(Value::as_str);
    let mut reads_text = matches!(name, "ocr_image" | "look" | "find") || mode == Some("text");
    match name {
        "look" | "find" => {
            if args.get("capture_id").is_some() || args.get("path").is_some() {
                if (args.get("capture_id").is_some() && args.get("path").is_some())
                    || ["window", "id", "title"].iter().any(|key| args.get(key).is_some())
                {
                    return Err(snap_core::Error::invalid(t("vision.error.source")));
                }
            } else {
                super::target(args)?;
            }
            if (name == "find" || args["crop"] == true) && ["element", "query", "role"].iter().all(|key| args.get(key).is_none()) {
                return Err(snap_core::Error::invalid(t("vision.error.selector")));
            }
            let since = super::baseline(args)?;
            if since.is_none() && args["changes_only"] == true {
                return Err(invalid("since_id"));
            }
            if since.is_some() && args.get("region").is_some() && (args.get("path").is_some() || args.get("capture_id").is_some()) {
                return Err(invalid("region"));
            }
        }
        "capture_window" => {
            let since = super::baseline(args)?;
            if mode == Some("changes") && since.is_none() {
                return Err(invalid("since_id"));
            }
            if mode == Some("text") && since.is_some() {
                return Err(invalid("output"));
            }
        }
        "get_capture" | "pin_capture" => {
            super::stored_id(args)?;
        }
        "watch_window" => {
            reads_text |= watch::parse(args)?.uses_ocr();
        }
        "ocr_image" | "decode_codes" if args.get("path").is_some() == args.get("capture_id").is_some() => {
            return Err(snap_core::Error::invalid(t("mcp.error.needs_source")));
        }
        _ => {}
    }
    if args.get("engine").is_some() || args["line"] == true {
        if !reads_text {
            return Err(snap_core::Error::invalid(t("ocr.error.unused_options")));
        }
        if args["line"] == true && matches!(args["format"].as_str(), Some("markdown_table" | "tsv")) {
            return Err(snap_core::Error::invalid(t("ocr.error.line_table")));
        }
        super::ocr::options(args)?;
    }
    // Automatic masking runs its own accurate OCR scan, even for image
    // and metadata replies. It must not block the protocol reader.
    Ok(Validated { name: TOOLS[index].0, uses_ocr: reads_text || args["privacy"]["auto"] == true })
}

// The subset used by this registry. Recursion follows the bounded schema, never an arbitrary input tree.
fn check(key: &str, value: &Value, schema: &Value) -> Result<()> {
    let bad = || invalid(key);
    match schema["type"].as_str() {
        Some("object") => {
            let fields = value.as_object().ok_or_else(bad)?;
            for name in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !fields.contains_key(name) {
                    return Err(invalid(name));
                }
            }
            for (name, item) in fields {
                let rule = schema["properties"].get(name).ok_or_else(|| invalid(name))?;
                check(name, item, rule)?;
            }
            if matches!(key, "region" | "masks") {
                for (short, long) in [("w", "width"), ("h", "height")] {
                    if fields.contains_key(short) == fields.contains_key(long) {
                        return Err(invalid(short));
                    }
                }
            }
            if key == "privacy" && value["auto"] != true && !fields.contains_key("masks") {
                return Err(bad());
            }
        }
        Some("array") => {
            let items = value.as_array().ok_or_else(bad)?;
            let len = items.len() as u64;
            if schema["minItems"].as_u64().is_some_and(|min| len < min) || schema["maxItems"].as_u64().is_some_and(|max| len > max) {
                return Err(bad());
            }
            for (index, item) in items.iter().enumerate() {
                check(key, item, &schema["items"])?;
                if schema["uniqueItems"] == true && items[..index].contains(item) {
                    return Err(bad());
                }
            }
        }
        Some("number") => {
            let n = value.as_f64().filter(|n| n.is_finite()).ok_or_else(bad)?;
            if schema["minimum"].as_f64().is_some_and(|min| n < min) || schema["maximum"].as_f64().is_some_and(|max| n > max) {
                return Err(bad());
            }
        }
        Some("integer") => {
            // Window IDs can use the full unsigned range, desktop positions can be negative.
            let integer = |v: &Value| v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from));
            let n = integer(value).ok_or_else(bad)?;
            if integer(&schema["minimum"]).is_some_and(|min| n < min) || integer(&schema["maximum"]).is_some_and(|max| n > max) {
                return Err(bad());
            }
        }
        Some("string") => {
            let text = value.as_str().ok_or_else(bad)?;
            if schema["minLength"] == 1 && text.trim().is_empty() || schema["enum"].as_array().is_some_and(|values| !values.contains(value))
            {
                return Err(bad());
            }
            if key == "element" {
                let valid = if schema["pattern"] == "^e[1-9][0-9]*$" {
                    text.strip_prefix('e').is_some_and(|s| !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()))
                } else {
                    text.strip_prefix('u')
                        .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
                };
                if !valid {
                    return Err(bad());
                }
            }
        }
        Some("boolean") if value.is_boolean() => {}
        _ => return Err(bad()),
    }
    Ok(())
}

fn tool(name: &str, input: Value) -> Value {
    let (title, description) = match name {
        "watch_window" => (t("watch.title"), t("watch.description")),
        _ => (t(&format!("agent_tools.title.{name}")), t(&format!("agent_tools.description.{name}"))),
    };
    // A caller can create a file even though capture alone doesn't write one.
    let read_only = input["properties"].get("save_to").is_none() && !matches!(name, "pin_capture" | "stop_watch");
    json!({
        "name": name, "title": title, "description": description,
        "inputSchema": input,
        "annotations": { "readOnlyHint": read_only, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false },
    })
}

fn empty() -> Value {
    object(json!({}), &[])
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn merge(parts: impl IntoIterator<Item = Value>) -> Value {
    let mut fields = Map::new();
    for part in parts {
        if let Value::Object(properties) = part {
            fields.extend(properties);
        }
    }
    Value::Object(fields)
}

fn window_id() -> Value {
    json!({ "type": "integer", "minimum": 1, "description": t("agent_tools.arg.window_id") })
}

fn target() -> Value {
    json!({
        "id": window_id(),
        "window": { "type": "integer", "minimum": 1, "description": t("agent_tools.arg.window") },
        "title": { "type": "string", "minLength": 1, "description": t("agent_tools.arg.title") },
    })
}

fn region() -> Value {
    let offset = json!({ "type": "integer", "minimum": 0, "maximum": i32::MAX });
    let size = json!({ "type": "integer", "minimum": 1, "maximum": i32::MAX });
    json!({
        "type": "object", "description": t("agent_tools.arg.region"), "additionalProperties": false,
        "properties": { "x": offset, "y": offset, "w": size, "h": size, "width": size, "height": size },
        "required": ["x", "y"],
        "allOf": [
            { "oneOf": [{ "required": ["w"] }, { "required": ["width"] }] },
            { "oneOf": [{ "required": ["h"] }, { "required": ["height"] }] }
        ]
    })
}

fn source() -> Value {
    json!({
        "path": { "type": "string", "minLength": 1, "description": t("agent_tools.arg.path") },
        "capture_id": capture_id(),
    })
}

fn capture_id() -> Value {
    json!({ "type": "string", "minLength": 1, "description": t("agent_tools.arg.capture_id") })
}

fn profile() -> Value {
    json!({ "type": "boolean", "default": false, "description": t("agent_tools.arg.profile") })
}

fn save_to() -> Value {
    json!({ "type": "string", "minLength": 1, "description": t("agent_tools.arg.save_to") })
}

fn max_side() -> Value {
    json!({ "type": "integer", "minimum": 64, "maximum": 4096, "default": MAX_IMAGE_SIDE, "description": t("agent_tools.arg.max_side") })
}

fn threshold() -> Value {
    json!({ "type": "integer", "minimum": 0, "maximum": 255, "default": 4, "description": t("agent_tools.arg.threshold") })
}

fn max_regions() -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": 8, "default": 4, "description": t("agent_tools.arg.max_regions") })
}

fn preview() -> Value {
    json!({ "max_side": max_side(), "privacy": privacy::schema(), "profile": profile() })
}

fn pin_seconds() -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": 3600, "description": t("agent_tools.arg.pin_seconds") })
}

fn image_output() -> Value {
    json!({ "type": "string", "enum": ["image", "metadata", "text"], "description": t("agent_tools.arg.output") })
}

fn ocr_options() -> Value {
    json!({
        "engine": { "type": "string", "enum": crate::OCR_ENGINES, "description": t("agent_tools.arg.ocr_engine") },
        "line": { "type": "boolean", "description": t("agent_tools.arg.ocr_line") },
    })
}

fn capture_options() -> Value {
    merge([preview(), ocr_options(), json!({ "pin_seconds": pin_seconds(), "save_to": save_to(), "output": image_output() })])
}

fn window_options() -> Value {
    let modes = ["image", "metadata", "text", "changes"];
    merge([
        target(),
        preview(),
        ocr_options(),
        json!({
            "save_to": save_to(), "pin_seconds": pin_seconds(), "max_regions": max_regions(), "region": region(),
            "output": { "type": "string", "enum": modes, "description": t("agent_tools.arg.window_output") },
            "return": { "type": "string", "enum": modes, "description": t("agent_tools.arg.return") },
        }),
    ])
}

fn list_windows() -> Value {
    object(
        json!({
            "query": { "type": "string", "minLength": 1, "description": t("agent_tools.arg.window_query") },
            "grouped": { "type": "boolean", "default": false, "description": t("agent_tools.arg.grouped") },
            "pid": { "type": "integer", "minimum": 1, "maximum": u32::MAX },
            "profile": profile(),
        }),
        &[],
    )
}

fn capture_screen() -> Value {
    let mut fields = capture_options();
    fields["monitor"] = json!({ "type": "integer", "minimum": 0, "description": t("agent_tools.arg.monitor") });
    object(fields, &[])
}

fn capture_region() -> Value {
    let coord = json!({ "type": "integer", "minimum": i32::MIN, "maximum": i32::MAX });
    let size = json!({ "type": "integer", "minimum": 1, "maximum": i32::MAX });
    object(merge([capture_options(), json!({ "x": coord, "y": coord, "w": size, "h": size })]), &["x", "y", "w", "h"])
}

fn capture_window() -> Value {
    let fields = merge([
        window_options(),
        json!({
            "live": { "type": "boolean", "default": false, "description": t("agent_tools.arg.live") },
            "since_id": { "type": "string", "minLength": 1, "description": t("agent_tools.arg.since_id") },
            "since": { "type": "string", "minLength": 1, "description": t("agent_tools.arg.since") },
            "threshold": threshold(),
        }),
    ]);
    object(fields, &[])
}

fn capture_windows() -> Value {
    let mut fields = merge([preview(), ocr_options()]);
    fields["ids"] = json!({ "type": "array", "items": window_id(), "minItems": 1, "maxItems": 6, "uniqueItems": true });
    fields["pin_seconds"] = pin_seconds();
    fields["output"] = json!({ "type": "string", "enum": ["image", "metadata", "text"], "default": "image" });
    object(fields, &["ids"])
}

fn watch_window() -> Value {
    let mut fields = merge([window_options(), watch::properties()]);
    fields["live"] = json!({ "type": "boolean", "default": live::SUPPORTED, "description": t("agent_tools.arg.live") });
    fields["output"]["description"] = json!(t("agent_tools.arg.watch_output"));
    object(fields, &[])
}

fn observation(find: bool) -> Value {
    let mut fields = merge([
        target(),
        preview(),
        ocr_options(),
        json!({
            "region": region(),
            "role": { "type": "string", "minLength":1, "description": t("agent_tools.arg.role") },
            "enabled": { "type": "boolean", "description": t("agent_tools.arg.enabled") },
            "query": { "type": "string", "minLength":1, "description": t("agent_tools.arg.phrase") },
            "element": { "type": "string", "pattern": "^u[0-9a-f]{16}$", "description": t("agent_tools.arg.stable_id") },
            "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
            "crop": { "type": "boolean", "description": t("agent_tools.arg.crop") },
            "output": { "type": "string", "enum": ["metadata", "image"], "description": t("agent_tools.arg.look_output") },
        }),
    ]);
    fields = merge([fields, source()]);
    if !find {
        fields["since_id"] = json!({ "type":"string", "minLength":1, "description":t("agent_tools.arg.look_since") });
        fields["since"] = json!({ "type":"string", "minLength":1, "description":t("agent_tools.arg.since") });
        fields["changes_only"] = json!({ "type":"boolean", "description":t("agent_tools.arg.changes_only") });
    }
    object(fields, &[])
}

fn inspect_window() -> Value {
    let fields = merge([
        target(),
        preview(),
        json!({
            "role": { "type": "string", "description": t("agent_tools.arg.role") },
            "query": { "type": "string", "description": t("agent_tools.arg.element_query") },
            "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
            "annotate": { "type": "boolean", "default": false, "description": t("agent_tools.arg.annotate") },
            "element": { "type": "string", "pattern": "^e[1-9][0-9]*$", "description": t("agent_tools.arg.element") },
            "output": { "type": "string", "enum": ["metadata", "image"], "description": t("agent_tools.arg.inspect_output") },
            "save_to": save_to(),
        }),
    ]);
    object(fields, &[])
}

fn delivery_profile() -> Value {
    let engines = crate::mcp::preparation_engines();
    if engines.is_empty() {
        return empty();
    }
    object(
        json!({
            "prepare_ocr": { "type": "string", "enum": engines, "description": t("agent_tools.arg.prepare_ocr") },
        }),
        &[],
    )
}

fn get_capture() -> Value {
    let fields = merge([
        preview(),
        ocr_options(),
        json!({ "id": capture_id(), "capture_id": capture_id(), "region": region(), "save_to": save_to(), "output": image_output() }),
    ]);
    object(fields, &[])
}

fn pin_capture() -> Value {
    let session_id = json!({ "type": "string", "minLength": 1, "description": t("agent_tools.arg.session_id") });
    object(
        json!({
            "id": session_id, "capture_id": session_id,
            "pin": { "type": "boolean", "default": true, "description": t("agent_tools.arg.pin") },
            "ttl_seconds": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 600 },
        }),
        &[],
    )
}

fn diff_captures() -> Value {
    object(
        json!({
            "before_id": capture_id(), "after_id": capture_id(),
            "threshold": threshold(), "max_regions": max_regions(), "max_side": max_side(), "profile": profile(),
            "output": { "type": "string", "enum": ["changes", "metadata"], "default": "changes", "description": t("agent_tools.arg.diff_output") },
        }),
        &["before_id", "after_id"],
    )
}

fn ocr_image() -> Value {
    let mut fields = merge([source(), ocr_options()]);
    fields["region"] = region();
    fields["privacy"] = privacy::schema();
    fields["profile"] = profile();
    fields["format"] = json!({
        "type": "string", "enum": ["text", "code", "markdown_table", "tsv", "lines", "words"],
        "default": "text", "description": t("agent_tools.arg.format"),
    });
    fields["query"] = json!({ "type": "string", "minLength": 1, "description": t("agent_tools.arg.ocr_query") });
    fields["fast"] = json!({ "type": "boolean", "default": false, "description": t("agent_tools.arg.fast") });
    fields["literal"] = json!({ "type": "boolean", "default": false, "description": t("agent_tools.arg.literal") });
    object(fields, &[])
}

fn search_history() -> Value {
    object(
        json!({
            "query": { "type": "string", "description": t("agent_tools.arg.history_query") },
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_RESULTS, "default": DEFAULT_RESULTS },
        }),
        &[],
    )
}
