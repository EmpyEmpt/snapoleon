//! Adapter for the local multilingual recognizer. The model is process-wide.
//! Pixel history and recognized text belong to one stream and never enter a global cache.

#[cfg(target_os = "macos")]
mod packs;
#[cfg(target_os = "macos")]
pub(crate) use packs::{languages, pack_preparation, prepare_packs};

use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use snap_core::{Error, RectF, Result, RgbaImage, settings::OcrSettings, tf};
use sokol_ocr::{Compute, Engine, Frame, Incremental, Line, Options, Rect};

use crate::{OcrBackend, OcrLine, OcrOptions, OcrResult, OcrSession, OcrUpdateStats, OcrWord, Preparation};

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
        last.unchanged || last.changed_pixels > 0
    }
}

fn message(details: &str) -> String {
    tf("ocr.error.sokol", &[("details", details)])
}

fn failure(details: &str) -> Error {
    Error::Other(anyhow::anyhow!(message(details)))
}

fn has_packs() -> bool {
    #[cfg(target_os = "macos")]
    return packs::directory().is_some();
    #[cfg(windows)]
    false
}

fn angles() -> bool {
    static ANGLES: OnceLock<bool> = OnceLock::new();
    *ANGLES.get_or_init(|| match std::env::var("SNAPOLEON_SOKOL_ANGLES").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => has_packs(),
    })
}

static MODEL: OnceLock<Result<Engine, String>> = OnceLock::new();
static PERSISTENT: AtomicBool = AtomicBool::new(false);
// OnceLock::get alone cannot distinguish a cold model from one being loaded.
static START: Mutex<Preparation> = Mutex::new(Preparation::Cold);

fn engine() -> Result<&'static Engine> {
    let engine = MODEL
        .get_or_init(|| {
            *START.lock().unwrap_or_else(|e| e.into_inner()) = Preparation::Preparing;
            #[cfg(windows)]
            return Engine::embedded(Compute::Cpu);
            #[cfg(target_os = "macos")]
            {
                let model = Engine::embedded(Compute::Auto)?;
                match packs::directory() {
                    Some(directory) => model.with_language_packs(directory),
                    None => Ok(model),
                }
            }
        })
        .as_ref()
        .map_err(|e| failure(e))?;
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
pub(crate) fn persistent(selected: bool) -> Result<()> {
    PERSISTENT.store(true, Ordering::Release);
    if !selected {
        return Ok(());
    }
    if let Some(model) = MODEL.get() {
        if let Ok(engine) = model {
            engine.warm_up();
        }
        return Ok(());
    }
    let mut start = START.lock().unwrap_or_else(|e| e.into_inner());
    if *start == Preparation::Preparing {
        return Ok(());
    }
    *start = Preparation::Preparing;
    if let Err(e) = std::thread::Builder::new().name("snap-sokol-prewarm".into()).spawn(|| {
        if let Err(e) = engine() {
            tracing::debug!("Sokol OCR warm-up: {e}");
        }
    }) {
        *start = Preparation::Failed;
        return Err(e.into());
    }
    Ok(())
}

pub(crate) fn preparation() -> (Preparation, Option<&'static str>) {
    match MODEL.get() {
        Some(Ok(engine)) => (Preparation::Ready, Some(engine.backend())),
        Some(Err(_)) => (Preparation::Failed, None),
        None => (*START.lock().unwrap_or_else(|e| e.into_inner()), None),
    }
}

pub(crate) fn device() -> Option<&'static str> {
    Some(MODEL.get()?.as_ref().ok()?.backend())
}

#[cfg(windows)]
pub(crate) fn languages() -> &'static [&'static str] {
    sokol_ocr::EMBEDDED_LANGUAGES
}

pub(crate) fn supported(langs: &[String]) -> bool {
    if langs.is_empty() {
        #[cfg(target_os = "macos")]
        return objc2::rc::autoreleasepool(|_| covers(&super::macos::profile_languages()));
        #[cfg(windows)]
        {
            let profile = super::windows::profile_languages();
            return !profile.is_empty() && covers(&profile);
        }
    }
    covers(langs)
}

fn covers(langs: &[String]) -> bool {
    langs.iter().all(|tag| {
        let primary = tag.split(['-', '_']).next().unwrap_or_default();
        languages().iter().any(|code| primary.eq_ignore_ascii_case(code))
    })
}

/// Keep one reader per frame. Only Auto may consult the system reader.
/// A native read still goes through the normal tiling and small-text retry.
pub(crate) fn recognize(
    img: &RgbaImage,
    settings: &OcrSettings,
    options: OcrOptions,
    mut session: Option<&mut OcrSession>,
    native: impl FnOnce() -> Result<OcrResult>,
) -> Result<OcrResult> {
    let auto = options.engine == OcrBackend::Auto;
    if auto && !supported(&settings.languages) {
        let result = native();
        // Windows language packs are optional. Even an unsupported profile
        // can contain readable text from the embedded alphabet.
        #[cfg(windows)]
        if !has_text(&result) {
            return read(img, settings, options, session).map(|(result, _)| result);
        }
        return result;
    }

    let (result, certain) = match read(img, settings, options, session.as_deref_mut()) {
        Ok(read) => read,
        Err(e) if auto => {
            tracing::debug!("Sokol OCR failed, trying native OCR: {e}");
            return native();
        }
        Err(e) => return Err(e),
    };
    if !auto || certain {
        return Ok(result);
    }

    #[cfg(target_os = "macos")]
    if !result.lines.is_empty() && crate::warmup().state != Preparation::Ready {
        // Never block a usable read on a cold Vision model. Only long-lived
        // callers can use a deferred warm-up on the next frame.
        if PERSISTENT.load(Ordering::Acquire)
            && let Err(e) = crate::queue_vision(Some(&settings.languages), true)
        {
            tracing::debug!("Deferred Vision preparation: {e}");
        }
        return Ok(OcrResult { provisional: true, ..result });
    }

    let fallback = native();
    // Windows has no deferred warm-up. Keep Sokol's best effort if the
    // system recognizer failed or would replace it with an empty read.
    #[cfg(windows)]
    if !has_text(&fallback) {
        return Ok(result);
    }
    if let Some(session) = session {
        session.stats = None;
    }
    fallback
}

#[cfg(windows)]
fn has_text(result: &Result<OcrResult>) -> bool {
    result.as_ref().is_ok_and(|r| r.lines.iter().any(|line| !line.text.trim().is_empty()))
}

fn read(img: &RgbaImage, settings: &OcrSettings, options: OcrOptions, session: Option<&mut OcrSession>) -> Result<(OcrResult, bool)> {
    let stride = img.width() as usize * 4;
    let pixels = img.as_raw().as_slice();
    #[cfg(windows)]
    let repaired = sokol_gdi::repair(pixels, img.width(), stride);
    #[cfg(windows)]
    let pixels = repaired.as_deref().unwrap_or(pixels);
    let frame = Frame::new(pixels, img.width(), img.height(), stride).map_err(|e| Error::invalid(message(&e)))?;
    let model = engine()?;
    let config = Options { literal: options.literal, line: options.line };
    let failed = |e: String| failure(&e);
    if let Some(session) = session {
        let state = session.state.get_or_insert_with(|| {
            // A routed frame must classify the script again after each edit.
            // An unsupported script can also look like an ASCII numeral.
            let counters = session.live && !options.line && !options.literal && !has_packs() && supported(&settings.languages);
            State {
                settings: settings.clone(),
                options,
                incremental: if counters { Incremental::with_counters() } else { Incremental::new() },
            }
        });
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
        Ok(convert(update.lines, frame.bounds()))
    } else {
        // Whole-image orientation needs context outside an incremental patch.
        let (lines, _) = model.profile_with_angles(frame, config, angles() && !config.literal).map_err(failed)?;
        Ok(convert(&lines, frame.bounds()))
    }
}

fn convert(lines: &[Line], bounds: Rect) -> (OcrResult, bool) {
    let pixels = |rect: Rect| {
        let r = rect.intersection(bounds)?;
        Some(RectF::new(r.x as f32, r.y as f32, r.width as f32, r.height as f32))
    };
    let detection = sokol_ocr::language::detect_layout(lines);
    let mut result = OcrResult {
        lines: Vec::with_capacity(lines.len()),
        language: Some(detection.page.language.to_owned()),
        engine: if has_packs() { "sokol+local-packs" } else { "sokol" }.into(),
        provisional: false,
    };
    for (line, tag) in lines.iter().zip(detection.lines) {
        let Some(rect) = pixels(line.rect) else { continue };
        let mut words: Vec<_> = line
            .words
            .iter()
            .filter_map(|word| Some(OcrWord { text: word.text.clone(), rect: pixels(word.rect)?, confidence: word.confidence }))
            .collect();
        if words.is_empty() {
            words.push(OcrWord { text: line.text.clone(), rect, confidence: line.confidence });
        }
        result.lines.push(OcrLine {
            text: line.text.clone(),
            rect,
            words,
            language: Some(tag.language.to_owned()),
            script: Some(tag.script.to_owned()),
            language_confidence: Some(tag.confidence),
        });
    }
    // Windows OCR returns no confidence scores and can misread entire
    // multilingual pages. Don't discard a good page over a single weak
    // label. Keep Vision's stricter all-lines policy on macOS.
    let certain = !result.lines.is_empty()
        && if cfg!(windows) {
            lines.iter().filter(|line| confident(line)).count() >= lines.len().div_ceil(2)
        } else {
            lines.iter().all(confident)
        };
    (result, certain)
}

fn confident(line: &Line) -> bool {
    !line.text.trim().is_empty() && line.confidence >= AUTO_MIN_CONFIDENCE && line.weakest >= AUTO_MIN_WEAKEST
}
