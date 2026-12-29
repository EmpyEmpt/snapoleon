//! Per-request masking in full-resolution source pixels, before any crop or resampling.

#[cfg(target_os = "macos")]
mod vision;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};
use snap_core::{
    Error, Rect, Result, RgbaImage,
    settings::{RedactKind, RedactStyle},
    t,
};

use crate::Engine;

const MAX_MASKS: usize = 128;

fn uses_vision(settings: &snap_core::settings::OcrSettings) -> bool {
    use snap_core::settings::OcrEngine;
    cfg!(target_os = "macos") && matches!(settings.engine, OcrEngine::Auto | OcrEngine::Native)
}

pub(super) fn schema() -> Value {
    let pos = json!({ "type": "integer", "minimum": 0, "maximum": i32::MAX });
    let size = json!({ "type": "integer", "minimum": 1, "maximum": i32::MAX });
    json!({
        "type": "object",
        "description": t("mcp.privacy.description"),
        "additionalProperties": false,
        "properties": {
            "auto": { "type": "boolean", "default": false, "description": t("mcp.privacy.auto") },
            "masks": {
                "type": "array", "minItems": 1, "maxItems": MAX_MASKS,
                "description": t("mcp.privacy.masks"),
                "items": {
                    "type": "object", "additionalProperties": false,
                    "properties": { "x": pos, "y": pos, "w": size, "h": size, "width": size, "height": size },
                    "required": ["x", "y"],
                    "allOf": [
                        { "oneOf": [{ "required": ["w"] }, { "required": ["width"] }] },
                        { "oneOf": [{ "required": ["h"] }, { "required": ["height"] }] }
                    ]
                }
            }
        },
        "anyOf": [
            { "required": ["auto"], "properties": { "auto": { "const": true } } },
            { "required": ["masks"] }
        ]
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mask {
    x: i32,
    y: i32,
    #[serde(alias = "width")]
    w: u32,
    #[serde(alias = "height")]
    h: u32,
}

fn failed() -> Error {
    Error::Policy(t("mcp.privacy.failed").into_owned())
}

#[derive(Clone, Copy, Default)]
pub(super) struct Timings {
    prepare_ms: f64,
    scan_ms: f64,
}

impl Timings {
    pub(super) fn profile(self, args: &Value, profile: &mut Value) {
        // Replaying an already masked capture performs no new scan.
        if args["privacy"]["auto"] == true {
            profile["privacy_prepare_ms"] = json!(self.prepare_ms);
            profile["privacy_scan_ms"] = json!(self.scan_ms);
        }
    }
}

pub(super) struct Privacy<'a> {
    cancelled: &'a AtomicBool,
    pub(super) timings: Timings,
    kinds: Vec<RedactKind>,
    manual: Vec<Rect>,
    detected: Vec<Rect>,
}

/// A report with the same mask count can cover entirely different text.
/// Keep the request's actual policy in memory, outside of the wire metadata.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Scope {
    manual: Vec<Rect>,
    scans: Vec<Scan>,
}

// An automatic scan reads the pixels left by earlier masks. Its detections
// can change between observations, but the input area and policy must match.
#[derive(Clone, PartialEq)]
struct Scan {
    area: Rect,
    prior_masks: usize,
    kinds: Vec<RedactKind>,
}

impl Scope {
    pub(super) fn heap_bytes(&self) -> usize {
        self.manual.capacity() * size_of::<Rect>()
            + self.scans.capacity() * size_of::<Scan>()
            + self.scans.iter().map(|scan| scan.kinds.capacity() * size_of::<RedactKind>()).sum::<usize>()
    }
}

impl<'a> Privacy<'a> {
    pub(super) fn scope(&self, parent: Option<&Scope>, area: Rect) -> Option<Scope> {
        if !self.enabled() {
            return parent.cloned();
        }
        let mut scope = parent.cloned().unwrap_or_default();
        if !self.kinds.is_empty() {
            scope.scans.push(Scan { area, prior_masks: scope.manual.len(), kinds: self.kinds.clone() });
        }
        // A replay's mask coordinates are local to the stored crop. Keep
        // every mask in the original source space for baseline comparisons.
        scope.manual.extend(self.manual.iter().map(|r| Rect::new(area.x + r.x, area.y + r.y, r.w, r.h)));
        Some(scope)
    }

    pub(super) fn for_pixels(engine: &Engine, args: &Value, cancelled: &'a AtomicBool) -> Result<Self> {
        let mut policy = Self::parse(engine, args, cancelled)?;
        policy.prepare(engine)?;
        Ok(policy)
    }

    // Keep a cold Vision compile off the capture path. Metadata-only
    // accessibility inspection has no pixels to scan and skips this step.
    pub(super) fn prepare(&mut self, engine: &Engine) -> Result<()> {
        if !self.kinds.is_empty() {
            let start = Instant::now();
            let settings = engine.settings().ocr;
            if uses_vision(&settings) && !snap_ocr::wait_for_vision(&settings, std::time::Duration::from_secs(1), self.cancelled)? {
                return Err(Error::Policy(t("mcp.privacy.preparing").into_owned()));
            }
            self.timings.prepare_ms = super::tools::ms(start);
        }
        if self.cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    pub(super) fn parse(engine: &Engine, args: &Value, cancelled: &'a AtomicBool) -> Result<Self> {
        let mut policy = Self { cancelled, timings: Timings::default(), kinds: vec![], manual: vec![], detected: vec![] };
        let Some(value) = args.get("privacy") else { return Ok(policy) };
        let invalid = || Error::invalid(t("mcp.privacy.invalid"));
        let options = value.as_object().ok_or_else(invalid)?;
        if options.keys().any(|key| !matches!(key.as_str(), "masks" | "auto")) {
            return Err(invalid());
        }
        if let Some(value) = options.get("masks") {
            let masks = value.as_array().filter(|v| (1..=MAX_MASKS).contains(&v.len())).ok_or_else(invalid)?;
            for item in masks {
                if !item.is_object() {
                    return Err(invalid());
                }
                let Mask { x, y, w, h } = Mask::deserialize(item).map_err(|_| invalid())?;
                // Rect::right and bottom sum signed coordinates. Reject overflows before constructing one.
                if x < 0 || y < 0 || w == 0 || h == 0 || x.checked_add_unsigned(w).is_none() || y.checked_add_unsigned(h).is_none() {
                    return Err(invalid());
                }
                policy.manual.push(Rect::new(x, y, w, h));
            }
        }
        if options.get("auto").unwrap_or(&Value::Bool(false)).as_bool().ok_or_else(invalid)? {
            policy.kinds = engine.settings().privacy.redact_kinds;
            if !policy.kinds.contains(&RedactKind::Secret) {
                policy.kinds.push(RedactKind::Secret);
            }
        }
        if !policy.enabled() {
            return Err(invalid());
        }
        Ok(policy)
    }

    pub(super) fn enabled(&self) -> bool {
        !self.kinds.is_empty() || !self.manual.is_empty()
    }

    pub(super) fn has_manual_masks(&self) -> bool {
        !self.manual.is_empty()
    }

    pub(super) fn check_bounds(&self, width: u32, height: u32) -> Result<()> {
        if self.manual.iter().any(|r| r.right() as u32 > width || r.bottom() as u32 > height) {
            return Err(Error::invalid(t("mcp.privacy.bounds")));
        }
        Ok(())
    }

    /// Keep only rectangles for later AX filtering. Never put recognized values in a reply or diagnostic.
    pub(super) fn apply(&mut self, engine: &Engine, image: &mut RgbaImage) -> Result<Value> {
        if !self.enabled() {
            return Ok(Value::Null);
        }
        let bounds = Rect::new(0, 0, image.width(), image.height());
        self.check_bounds(image.width(), image.height())?;
        self.detected.clear();
        if !self.kinds.is_empty() {
            let start = Instant::now();
            // The caller's recognition engine and single-line hint apply only to
            // the already masked result. Always scan the entire original here.
            let settings = engine.settings().ocr;
            #[cfg(target_os = "macos")]
            let ocr = if uses_vision(&settings) {
                vision::scan(image, settings, self.cancelled)?
            } else {
                snap_ocr::recognize_private(image, &settings).map_err(|_| failed())?
            };
            #[cfg(not(target_os = "macos"))]
            let ocr = snap_ocr::recognize_private(image, &settings).map_err(|_| failed())?;
            self.timings.scan_ms += super::tools::ms(start);
            if self.cancelled.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            if ocr.provisional {
                return Err(failed());
            }
            // Scan once across lines so a multiline private key covers its body as well as its header.
            // Hide whole affected lines: OCR word boundaries can split punctuation and token fragments.
            let mut text = String::new();
            for line in &ocr.lines {
                text.push_str(&line.text);
                text.push('\n');
            }
            let matches = snap_redact::find(&text, &self.kinds);
            let mut remaining = matches.iter().peekable();
            let mut start = 0;
            for line in &ocr.lines {
                let end = start + line.text.len();
                while remaining.peek().is_some_and(|m| m.end <= start) {
                    remaining.next();
                }
                if remaining.peek().is_some_and(|m| m.start < end) {
                    let rect = line.rect.round();
                    if rect.is_empty() {
                        return Err(failed());
                    }
                    self.detected.push(rect.inflate(2).intersect(bounds).ok_or_else(failed)?);
                }
                start = end + 1;
            }
        }
        for &rect in self.manual.iter().chain(&self.detected) {
            snap_image::effects::redact(image, rect, RedactStyle::Solid);
        }
        Ok(json!({ "auto": !self.kinds.is_empty(), "detected": self.detected.len(), "manual": self.manual.len() }))
    }

    /// A window title or unpositioned accessibility value might repeat anything under a manual mask.
    pub(super) fn sanitize(&self, text: &str) -> String {
        self.filter(text, !self.manual.is_empty())
    }

    pub(super) fn sanitize_at(&self, text: &str, rect: Rect) -> String {
        if rect.is_empty() {
            return self.sanitize(text);
        }
        let masked = self.manual.iter().chain(&self.detected).any(|r| r.intersect(rect).is_some());
        self.filter(text, masked)
    }

    fn filter(&self, text: &str, masked: bool) -> String {
        if !text.is_empty() && (masked || !snap_redact::find(text, &self.kinds).is_empty()) {
            t("mcp.privacy.hidden").into_owned()
        } else {
            text.to_owned()
        }
    }
}
