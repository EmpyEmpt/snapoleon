//! A bounded watch of a single, already resolved window. The caller supplies window-relative
//! pixels and owns all capture IDs, privacy checks and output formatting.

use std::{
    collections::VecDeque,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use super::tools::Frame;
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use snap_core::{Error, Result, t, tf};

use super::visual;
mod evidence;
pub(super) use evidence::Evidence;

const MAX_HISTORY_BYTES: usize = 96 * 1024 * 1024;
const MAX_PRIOR: u64 = 8;

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Condition {
    TextAppears,
    TextDisappears,
    Changed,
    Stable,
    Settled,
    Dialog,
    Error,
    NewError,
    Control,
    Progress,
    Samples,
}

pub(super) struct Options {
    pub since_id: Option<String>,
    pub timeout_ms: u64,
    pub interval_ms: u64,
    condition: Condition,
    pub text: Option<String>,
    pub role: Option<String>,
    pub enabled: Option<bool>,
    at_least: Option<f64>,
    stable_ms: u64,
    threshold: u8,
    min_changed_pixels: u64,
    recent_frames: usize,
}

impl Options {
    pub(super) fn uses_ocr(&self) -> bool {
        matches!(
            self.condition,
            Condition::TextAppears | Condition::TextDisappears | Condition::Error | Condition::NewError | Condition::Progress
        )
    }

    pub(super) fn control(&self) -> bool {
        self.condition == Condition::Control
    }

    pub(super) fn new_error(&self) -> bool {
        self.condition == Condition::NewError
    }
}

pub(super) struct Outcome {
    pub frame: Arc<Frame>,
    pub details: Value,
    /// Earlier samples, oldest first, with their offsets in ms from the beginning of the watch.
    pub recent: Vec<(u64, Arc<Frame>)>,
}

// Keep validation and the published bounds in sync.
struct Number(&'static str, u64, u64, u64);

const TIMEOUT: Number = Number("timeout_ms", 1, 60_000, 5_000);
const INTERVAL: Number = Number("interval_ms", 50, 5_000, 200);
const STABLE: Number = Number("stable_ms", 50, 60_000, 500);
const THRESHOLD: Number = Number("threshold", 0, 255, 4);
const MIN_CHANGED: Number = Number("min_changed_pixels", 1, u32::MAX as u64, 1);
const RECENT: Number = Number("recent_frames", 0, MAX_PRIOR, 0);
const COUNT: Number = Number("sample_count", 2, MAX_PRIOR + 1, 3);

impl Number {
    fn schema(&self) -> Value {
        let Self(name, min, max, default) = *self;
        let mut schema = json!({"type":"integer", "minimum":min, "maximum":max, "description": t(&format!("watch.{name}"))});
        // Conditional defaults belong in the description: some clients fill in every default.
        if !matches!(name, "stable_ms" | "sample_count" | "recent_frames") {
            schema["default"] = json!(default);
        }
        schema
    }

    fn read(&self, args: &Value) -> Result<u64> {
        let Self(name, min, max, default) = *self;
        let Some(value) = args.get(name) else { return Ok(default) };
        value
            .as_u64()
            .filter(|v| (min..=max).contains(v))
            .ok_or_else(|| Error::invalid(tf("watch.range", &[("name", name), ("min", &min.to_string()), ("max", &max.to_string())])))
    }
}

/// Merge these with the common target, region and rendering properties.
pub(super) fn properties() -> Value {
    use Condition::*;
    let text = json!({"type":"string", "minLength":1, "description":t("watch.text")});
    let role = json!({"type":"string", "minLength":1, "description":t("watch.role")});
    let enabled = json!({"type":"boolean", "description":t("watch.enabled")});
    let at_least = json!({"type":"number", "minimum":0, "description":t("watch.at_least")});
    json!({
        "condition": {"type":"string", "description":t("watch.condition"),
            "enum":[TextAppears, TextDisappears, Changed, Stable, Settled, Dialog, Error, NewError, Control, Progress, Samples]},
        "text": text, "role":role, "enabled":enabled, "at_least":at_least,
        "wait_for": {"type":"object", "description":t("watch.wait_for"), "additionalProperties":false,
            "properties":{"text":text, "role":role, "enabled":enabled, "at_least":at_least, "stable_ms":STABLE.schema()}},
        "since_id": {"type":"string", "minLength":1, "description":t("watch.since_id")},
        "since": {"type":"string", "minLength":1, "description":t("watch.since")},
        "timeout_ms": TIMEOUT.schema(),
        "interval_ms": INTERVAL.schema(),
        "stable_ms": STABLE.schema(),
        "threshold": THRESHOLD.schema(),
        "min_changed_pixels": MIN_CHANGED.schema(),
        "recent_frames": RECENT.schema(),
        "sample_count": COUNT.schema(),
    })
}

pub(super) fn normalize(text: &str) -> String {
    snap_ocr::nfc_lowercase(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Validate the full request before opening a stream or reading an earlier capture.
pub(super) fn parse(args: &Value) -> Result<Options> {
    let (condition, source) = if let Some(wait) = args.get("wait_for") {
        if ["condition", "text", "role", "enabled", "at_least"].iter().any(|key| args.get(key).is_some())
            || (args.get("stable_ms").is_some() && wait.get("stable_ms").is_some())
        {
            return Err(Error::invalid(t("watch.invalid_wait")));
        }
        let condition = if wait.get("role").is_some() || wait.get("enabled").is_some() {
            Condition::Control
        } else if wait.get("at_least").is_some() {
            Condition::Progress
        } else {
            Condition::TextAppears
        };
        (condition, wait)
    } else {
        let condition = args
            .get("condition")
            .filter(|v| v.is_string())
            .and_then(|v| Condition::deserialize(v).ok())
            .ok_or_else(|| Error::invalid(t("watch.invalid_condition")))?;
        (condition, args)
    };
    let text = source.get("text").and_then(Value::as_str).map(normalize).filter(|s| !s.is_empty());
    let role = source["role"].as_str().map(normalize);
    let enabled = source["enabled"].as_bool();
    let at_least = source["at_least"].as_f64();
    if condition == Condition::Control {
        if args.get("privacy").is_some() {
            return Err(Error::Policy(t("watch.private_control").into_owned()));
        }
        if role.is_none() && text.is_none() {
            return Err(Error::invalid(t("watch.invalid_control")));
        }
    } else if role.is_some() || enabled.is_some() {
        return Err(Error::invalid(t("watch.invalid_control")));
    }
    if (condition == Condition::Progress) != at_least.is_some() {
        return Err(Error::invalid(t("watch.invalid_progress")));
    }
    let text_required = matches!(condition, Condition::TextAppears | Condition::TextDisappears);
    if text.is_none() && (text_required || source.get("text").is_some()) {
        return Err(Error::invalid(t("watch.missing_text")));
    }
    if text.is_some()
        && !(text_required || matches!(condition, Condition::Error | Condition::NewError | Condition::Control | Condition::Progress))
    {
        return Err(Error::invalid(t("watch.unused_text")));
    }
    let since_id = match (args.get("since_id"), args.get("since")) {
        (None, None) => None,
        (Some(Value::String(id)), None) | (None, Some(Value::String(id)))
            if !id.trim().is_empty() && matches!(condition, Condition::Changed | Condition::Settled | Condition::NewError) =>
        {
            Some(id.clone())
        }
        _ => return Err(Error::invalid(t("watch.invalid_since"))),
    };
    let stable_ms = if source.get("stable_ms").is_some() {
        STABLE.read(source)?
    } else if args.get("stable_ms").is_some() || matches!(condition, Condition::Stable | Condition::Settled) {
        STABLE.read(args)?
    } else {
        0
    };
    if stable_ms != 0 && matches!(condition, Condition::Changed | Condition::Samples) {
        return Err(Error::invalid(t("watch.invalid_stable")));
    }
    let recent_frames = if condition == Condition::Samples {
        if args.get("recent_frames").is_some() {
            return Err(Error::invalid(t("watch.invalid_count")));
        }
        COUNT.read(args)? - 1
    } else {
        if args.get("sample_count").is_some() {
            return Err(Error::invalid(t("watch.invalid_count")));
        }
        RECENT.read(args)?
    };
    Ok(Options {
        since_id,
        condition,
        text,
        role,
        enabled,
        at_least,
        stable_ms,
        recent_frames: recent_frames as usize,
        timeout_ms: TIMEOUT.read(args)?,
        interval_ms: INTERVAL.read(args)?,
        threshold: THRESHOLD.read(args)? as u8,
        min_changed_pixels: MIN_CHANGED.read(args)?,
    })
}

fn looks_like_error(text: &str) -> bool {
    text.lines().any(|line| {
        let line = normalize(line);
        let mut previous = "";
        for word in line.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            if matches!(word, "error" | "failed" | "failure" | "exception" | "fatal" | "ошибка" | "сбой")
                && !matches!(previous, "0" | "no" | "нет" | "без")
            {
                return true;
            }
            previous = word;
        }
        false
    })
}

#[derive(Default)]
struct History {
    frames: VecDeque<(u64, Arc<Frame>)>,
    bytes: usize,
    truncated: bool,
}

impl History {
    fn push(&mut self, max: usize, ms: u64, image: Arc<Frame>) {
        if max == 0 {
            return;
        }
        self.bytes += image.image.len();
        self.frames.push_back((ms, image));
        while self.frames.len() > max || self.bytes > MAX_HISTORY_BYTES {
            self.truncated |= self.frames.len() <= max;
            if let Some((_, oldest)) = self.frames.pop_front() {
                self.bytes -= oldest.image.len();
            }
        }
    }
}

/// The first frame is always sampled. No new capture or OCR starts once the deadline expires.
/// Cancellation can interrupt waits between frames, but not a native capture or OCR call in flight.
pub(super) fn run(
    options: &Options,
    baseline: Option<Arc<RgbaImage>>,
    cancelled: impl Fn() -> bool,
    mut sample: impl FnMut() -> Result<Arc<Frame>>,
    mut ocr: impl FnMut(&Arc<RgbaImage>) -> Result<Arc<snap_ocr::OcrResult>>,
    mut inspect: impl FnMut(&Frame) -> Result<Evidence>,
) -> Result<Outcome> {
    use Condition::*;
    let check = || if cancelled() { Err(snap_core::Error::Cancelled) } else { Ok(()) };
    let start = Instant::now();
    let deadline = start + Duration::from_millis(options.timeout_ms);
    let mut history = History::default();
    let mut samples = 0usize;
    let mut previous_ocr = None;
    let mut ocr_runs = 0usize;
    let mut ocr_reuses = 0usize;
    let mut provisional_runs = 0usize;
    let mut last_provisional = 0usize;
    let mut baseline_errors = evidence::ErrorBaseline::default();
    let mut anchor = baseline;
    let mut error_reference = if options.new_error() { anchor.take() } else { None };
    let mut original = None;
    let mut changed = false;
    let mut since = None;
    let mut evaluation = None;
    let (frame, at, matched) = loop {
        check()?;
        let tick = Instant::now();
        let frame = sample()?;
        let image = Arc::clone(&frame.image);
        samples += 1;
        check()?;
        let observed = Instant::now();
        let at = (observed - start).as_millis() as u64;
        if observed >= deadline {
            // This frame arrived too late to evaluate. Do not attribute the previous result to it.
            since = None;
            previous_ocr = None;
            evaluation = None;
            break (frame, at, false);
        }
        let ready = match options.condition {
            Changed | Stable | Settled => {
                if options.condition == Settled && original.is_none() {
                    original = Some(anchor.as_ref().unwrap_or(&image).clone());
                }
                // Compare against the beginning of the quiet period, so gradual drift counts too.
                if let Some(first) = &anchor {
                    if !Arc::ptr_eq(first, &image) && visual::changed_at_least(first, &image, options.threshold, options.min_changed_pixels)
                    {
                        changed = true;
                        since = None;
                        if options.condition != Changed {
                            anchor = Some(image.clone());
                        }
                    }
                } else {
                    anchor = Some(image.clone());
                }
                options.condition == Stable || changed
            }
            TextAppears | TextDisappears | Error | NewError | Progress => 'read: {
                if previous_ocr.as_ref().is_none_or(|last| !Arc::ptr_eq(last, &image) && last != &image) {
                    // An uncertain read proves neither presence nor absence. Retry even on
                    // identical pixels, without carrying forward a prior match or quiet period.
                    previous_ocr = None;
                    evaluation = None;
                    let first_reference = options.new_error() && samples == 1 && error_reference.is_none();
                    if let Some(reference) = &error_reference {
                        let baseline = ocr(reference)?;
                        ocr_runs += 1;
                        if baseline.provisional {
                            last_provisional = samples;
                            break 'read false;
                        }
                        baseline_errors.remember(&baseline, options.text.as_deref());
                        error_reference = None;
                    }
                    // A large snapshot can take time to compare even after the grab completed.
                    check()?;
                    if Instant::now() >= deadline {
                        break 'read false;
                    }
                    let recognized = ocr(&image)?;
                    ocr_runs += 1;
                    if recognized.provisional {
                        // Preserve the actual first sample for new_error, never its tentative text.
                        if first_reference {
                            error_reference = Some(image);
                        }
                        last_provisional = samples;
                        break 'read false;
                    }
                    evaluation = Some(Evidence::text(options, &recognized, frame.window_region(), &mut baseline_errors));
                } else {
                    ocr_reuses += 1;
                }
                // A new surface can have identical pixels. Keep its Arc so the next
                // unchanged stream tick can skip even the byte comparison.
                previous_ocr = Some(image);
                evaluation.as_ref().is_some_and(|result| result.present) != (options.condition == TextDisappears)
            }
            Dialog | Control => {
                let result = inspect(&frame)?;
                let found = result.present;
                evaluation = Some(result);
                found
            }
            Samples => samples > options.recent_frames,
        };
        check()?;
        if last_provisional == samples {
            provisional_runs += 1;
        }
        if !ready {
            since = None;
        }
        let matched = ready && at - *since.get_or_insert(at) >= options.stable_ms;
        let expired = Instant::now() >= deadline;
        if matched || expired {
            break (frame, at, matched && !expired);
        }
        let next = deadline.min(tick + Duration::from_millis(options.interval_ms));
        while let Some(left) = next.checked_duration_since(Instant::now()) {
            check()?;
            thread::sleep(left.min(Duration::from_millis(20)));
        }
        if Instant::now() >= deadline {
            break (frame, at, false);
        }
        history.push(options.recent_frames, at, frame);
    };
    check()?;
    let mut details = json!({
        "condition":options.condition, "matched":matched, "timed_out":!matched,
        "elapsed_ms": start.elapsed().as_millis() as u64, "last_sample_ms":at, "samples":samples,
        "ocr_runs":ocr_runs, "recent_truncated":history.truncated,
    });
    if options.stable_ms != 0 {
        details["stable_for_ms"] = json!(since.map_or(0, |time| at - time));
    }
    if let Some(reference) = original.or(anchor) {
        details["change_seen"] = json!(changed);
        details["delta"] = json!(visual::diff(&reference, &frame.image, options.threshold, 0));
    }
    if options.uses_ocr() {
        details["ocr_reuses"] = json!(ocr_reuses);
        if provisional_runs > 0 {
            details["provisional_runs"] = json!(provisional_runs);
            if last_provisional == samples {
                details["provisional"] = json!(true);
            }
        }
    }
    if let Some(result) = evaluation {
        if previous_ocr.is_some() {
            details["text_present"] = json!(result.present);
        }
        if options.condition != Dialog || result.present {
            result.write(&mut details);
        }
    }
    check()?;
    Ok(Outcome { frame, details, recent: history.frames.into() })
}
