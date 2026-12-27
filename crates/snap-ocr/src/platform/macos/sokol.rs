//! Adapter for the embedded English/Russian recognizer. The model is process-wide.
//! Pixel history and recognized text belong to one stream and never enter a global cache.

use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

use objc2::rc::autoreleasepool;
use snap_core::{Error, RectF, Result, RgbaImage, settings::OcrSettings, tf};
use sokol_ocr::{Compute, Engine, Frame, Incremental, Line, Options, Rect};

use crate::{OcrBackend, OcrLine, OcrOptions, OcrResult, OcrSession, OcrUpdateStats, OcrWord};

// Auto switches the whole frame to Vision when any line is uncertain. This avoids
// merging incompatible reading orders or reporting Vision words as Sokol output.
const AUTO_MIN_CONFIDENCE: f32 = 0.90;
const AUTO_MIN_WEAKEST: f32 = 0.55;

pub(crate) struct State {
    settings: OcrSettings,
    options: OcrOptions,
    incremental: Incremental,
}

impl State {
    pub(crate) fn matches(&self, settings: &OcrSettings, options: OcrOptions) -> bool {
        self.settings == *settings && self.options == options
    }

    pub(crate) fn has_history(&self) -> bool {
        let last = self.incremental.stats();
        last.unchanged || last.regions > 0 || last.ignored_pixels > 0
    }
}

fn message(details: &str) -> String {
    tf("ocr.error.sokol", &[("details", details)])
}

fn failure(details: &str) -> Error {
    Error::Other(anyhow::anyhow!(message(details)))
}

// Avoid retrying a failed model initialization on every captured frame.
static MODEL: OnceLock<Result<Engine, String>> = OnceLock::new();
static PERSISTENT: AtomicBool = AtomicBool::new(false);

fn engine() -> Result<&'static Engine> {
    let engine = MODEL.get_or_init(|| Engine::embedded(Compute::Auto)).as_ref().map_err(|e| failure(e))?;
    // The first real read may win a race against startup. Starting the CPU
    // model alone does not mean the accelerator has been prepared.
    if PERSISTENT.load(Ordering::Acquire) {
        engine.warm_up();
    }
    Ok(engine)
}

pub(crate) fn initialized() -> bool {
    MODEL.get().is_some()
}

/// Long-lived callers can issue a Sokol request even on a native profile.
/// Only load a model in advance when the user has selected it.
pub(crate) fn persistent(selected: bool) {
    static START: OnceLock<()> = OnceLock::new();
    PERSISTENT.store(true, Ordering::Release);
    if selected {
        START.get_or_init(|| {
            let _ = std::thread::Builder::new().name("snap-sokol-prewarm".into()).spawn(|| {
                if let Err(e) = engine() {
                    tracing::debug!("Sokol OCR warm-up: {e}");
                }
            });
        });
    }
}

pub(crate) fn device() -> Option<&'static str> {
    Some(MODEL.get()?.as_ref().ok()?.backend())
}

pub(crate) fn supported(langs: &[String]) -> bool {
    let profile;
    let langs = if langs.is_empty() {
        profile = autoreleasepool(|_| super::profile_languages());
        profile.as_slice()
    } else {
        langs
    };
    langs.iter().all(|tag| {
        let primary = tag.split(['-', '_']).next().unwrap_or_default();
        primary.eq_ignore_ascii_case("en") || primary.eq_ignore_ascii_case("ru")
    })
}

/// Only an auto request may decline the frame. An explicit request either returns
/// Sokol's own result (including a genuine empty read) or surfaces the error.
pub(crate) fn recognize(
    img: &RgbaImage,
    settings: &OcrSettings,
    options: OcrOptions,
    session: Option<&mut OcrSession>,
) -> Result<Option<OcrResult>> {
    let auto = options.engine == OcrBackend::Auto;
    // Explicit Sokol uses its fixed bilingual alphabet. Preserve the system's
    // language preferences for Auto, Vision and a switch back to the saved engine.
    if auto && !supported(&settings.languages) {
        return Ok(None);
    }

    let frame = Frame::new(img.as_raw(), img.width(), img.height(), img.width() as usize * 4).map_err(|e| Error::invalid(message(&e)))?;
    let model = engine()?;
    let config = Options { literal: options.literal, line: options.line };
    let failed = |e: String| failure(&e);
    if let Some(session) = session {
        let state = session.state.get_or_insert_with(|| State { settings: settings.clone(), options, incremental: Incremental::new() });
        // A caller-supplied line is already a single recognition unit. Keep its
        // surrounding word context if any of the pixels changed.
        let read = |source, roi| model.region(source, roi, config);
        let update = if options.line {
            state.incremental.update_line(frame, read)
        } else if session.live {
            state.incremental.update_live(frame, read)
        } else {
            state.incremental.update(frame, read)
        }
        .map_err(failed)?;
        let result = convert(update.lines, frame.bounds(), auto);
        if result.is_some() {
            let stats = update.stats;
            session.stats = Some(OcrUpdateStats {
                unchanged: stats.unchanged,
                full: stats.full,
                changed_pixels: stats.changed_pixels,
                ignored_pixels: stats.ignored_pixels,
                read_pixels: stats.read_pixels,
                regions: stats.regions,
                reused_lines: stats.reused_lines,
            });
        }
        Ok(result)
    } else {
        let lines = model.recognize(frame, config).map_err(failed)?;
        Ok(convert(&lines, frame.bounds(), auto))
    }
}

fn convert(lines: &[Line], bounds: Rect, auto: bool) -> Option<OcrResult> {
    if auto && (lines.is_empty() || !lines.iter().all(confident)) {
        return None;
    }
    let pixels = |rect: Rect| {
        let r = rect.intersection(bounds)?;
        Some(RectF::new(r.x as f32, r.y as f32, r.width as f32, r.height as f32))
    };
    let mut result = OcrResult { lines: Vec::with_capacity(lines.len()), language: Some("en,ru".into()), engine: "sokol".into() };
    for line in lines {
        let Some(rect) = pixels(line.rect) else { continue };
        let mut words: Vec<_> = line
            .words
            .iter()
            .filter_map(|word| Some(OcrWord { text: word.text.clone(), rect: pixels(word.rect)?, confidence: word.confidence }))
            .collect();
        if words.is_empty() {
            words.push(OcrWord { text: line.text.clone(), rect, confidence: line.confidence });
        }
        result.lines.push(OcrLine { text: line.text.clone(), rect, words });
    }
    Some(result)
}

fn confident(line: &Line) -> bool {
    !line.text.trim().is_empty() && line.confidence >= AUTO_MIN_CONFIDENCE && line.weakest >= AUTO_MIN_WEAKEST
}
