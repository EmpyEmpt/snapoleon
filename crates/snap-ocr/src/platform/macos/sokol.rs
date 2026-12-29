//! Adapter for the local multilingual recognizer. The model is process-wide.
//! Pixel history and recognized text belong to one stream and never enter a global cache.

use std::path::PathBuf;
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use objc2::rc::autoreleasepool;
use snap_core::{Error, RectF, Result, RgbaImage, settings::OcrSettings, tf};
use sokol_ocr::{Compute, Engine, Frame, Incremental, Line, Options, Rect};

use crate::{OcrBackend, OcrLine, OcrOptions, OcrResult, OcrSession, OcrUpdateStats, OcrWord, Preparation};

// Use one recognizer per frame. Accurate Vision can take tens of seconds
// to prepare. Never block a usable Sokol read on that initialization.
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

// Avoid retrying a failed model initialization on every captured frame.
// Read external options once. Client-supplied MCP arguments must never
// select arbitrary filesystem locations for Core ML packages.
fn packs() -> Option<&'static std::path::Path> {
    static PACKS: OnceLock<Option<PathBuf>> = OnceLock::new();
    PACKS
        .get_or_init(|| {
            // An explicit empty setting disables the bundled readers. Look only
            // inside this app's Resources folder, never in the working directory.
            if let Some(path) = std::env::var_os("SNAPOLEON_SOKOL_PACKS") {
                if path.is_empty() {
                    return None;
                }
                let path = PathBuf::from(path);
                // Preserve an invalid override so explicit recognition reports
                // an error instead of silently choosing a different reader.
                return Some(path.canonicalize().unwrap_or(path));
            }
            let exe = std::env::current_exe().ok()?;
            let exe = exe.canonicalize().unwrap_or(exe);
            let contents = exe.parent()?.parent()?;
            if contents.file_name()? != "Contents" {
                return None;
            }
            let dir = contents.join("Resources/SokolPacks");
            dir.join("sources.json").is_file().then_some(dir)
        })
        .as_deref()
}

fn angles() -> bool {
    static ANGLES: OnceLock<bool> = OnceLock::new();
    *ANGLES.get_or_init(|| match std::env::var("SNAPOLEON_SOKOL_ANGLES").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => packs().is_some(),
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
            let model = Engine::embedded(Compute::Auto)?;
            match packs() {
                Some(directory) => model.with_language_packs(directory),
                None => Ok(model),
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

// Preparing the embedded reader says nothing about the three script
// readers. Track them separately so a client can wait for a mixed page.
struct PackWarmup {
    selected: bool,
    state: Preparation,
}

static PACK_WARMUP: Mutex<PackWarmup> = Mutex::new(PackWarmup { selected: false, state: Preparation::Cold });

fn pack_work() -> std::sync::MutexGuard<'static, PackWarmup> {
    PACK_WARMUP.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn pack_preparation() -> Preparation {
    pack_work().state
}

pub(crate) fn prepare_packs(selected: bool) {
    let mut work = pack_work();
    work.selected = selected;
    if !selected || !matches!(work.state, Preparation::Cold | Preparation::Failed) {
        return;
    }
    work.state = Preparation::Preparing;
    if let Err(e) = std::thread::Builder::new().name("snap-sokol-packs".into()).spawn(warm_packs) {
        work.state = Preparation::Failed;
        tracing::debug!("Sokol language pack worker: {e}");
    }
}

fn warm_packs() {
    // Probe on the worker. Legacy packs can retain many large readers:
    // keep them lazy, even when a profile selects automatic recognition.
    let native = packs().is_some_and(|dir| {
        dir.join("sources.json").is_file()
            && ["sokol-cjk", "sokol-indic", "sokol-rtl"]
                .iter()
                .all(|name| dir.join(format!("{name}.mlpackage")).is_dir() && dir.join(format!("{name}.json")).is_file())
    });
    if !native {
        pack_work().state = Preparation::Unavailable;
        return;
    }
    loop {
        // Sokol checks between readers. If settings change back while
        // stopping, resume on this worker without starting a second one.
        let interrupted = std::cell::Cell::new(false);
        let enabled = || {
            let selected = pack_work().selected;
            interrupted.set(!selected);
            selected
        };
        let result = engine().and_then(|model| model.prepare_language_packs(enabled).map_err(|e| failure(&e)));
        let mut work = pack_work();
        match result {
            Err(e) => {
                work.state = Preparation::Failed;
                tracing::debug!("Sokol language pack warm-up: {e}");
            }
            Ok(()) if interrupted.get() && work.selected => continue,
            Ok(()) if interrupted.get() => work.state = Preparation::Cold,
            Ok(()) => work.state = Preparation::Ready,
        }
        return;
    }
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

pub(crate) fn languages() -> &'static [&'static str] {
    static LANGUAGES: OnceLock<&'static [&'static str]> = OnceLock::new();
    LANGUAGES.get_or_init(|| match packs() {
        None => sokol_ocr::EMBEDDED_LANGUAGES,
        Some(dir) if dir.join("sources.json").is_file() => &sokol_ocr::language::LANGUAGES,
        // A missing directory or a hand-built, unregistered set of assets
        // cannot establish coverage for automatic selection or doctor.
        Some(_) => &[],
    })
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
        languages().iter().any(|code| primary.eq_ignore_ascii_case(code))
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
    // Explicit Sokol uses its own alphabet and any explicitly enabled local packs. Preserve the system's
    // language preferences for Auto, Vision and a switch back to the saved engine.
    if auto && !supported(&settings.languages) {
        return Ok(None);
    }

    let frame = Frame::new(img.as_raw(), img.width(), img.height(), img.width() as usize * 4).map_err(|e| Error::invalid(message(&e)))?;
    let model = engine()?;
    let config = Options { literal: options.literal, line: options.line };
    let failed = |e: String| failure(&e);
    if let Some(session) = session {
        let state = session.state.get_or_insert_with(|| {
            // A routed frame must classify the script again after each edit.
            // An unsupported script can also look like an ASCII numeral.
            let counters =
                session.live && !options.line && !options.literal && packs().is_none() && (auto || supported(&settings.languages));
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
        let result = convert(update.lines, frame.bounds(), auto, settings);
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
        // Whole-image orientation needs context outside an incremental patch.
        let (lines, _) = model.profile_with_angles(frame, config, angles() && !config.literal).map_err(failed)?;
        Ok(convert(&lines, frame.bounds(), auto, settings))
    }
}

fn convert(lines: &[Line], bounds: Rect, auto: bool, settings: &OcrSettings) -> Option<OcrResult> {
    let provisional = auto && !lines.iter().all(confident);
    if auto && (lines.is_empty() || (provisional && crate::warmup().state == Preparation::Ready)) {
        return None;
    }
    // A one-shot CLI invocation exits after writing the result. Only warm
    // Vision when another call can actually use it. Privacy OCR bypasses
    // Sokol entirely and keeps its original accuracy requirements.
    if provisional
        && PERSISTENT.load(Ordering::Acquire)
        && let Err(e) = crate::queue_vision(Some(&settings.languages), true)
    {
        tracing::debug!("Deferred Vision preparation: {e}");
    }
    let pixels = |rect: Rect| {
        let r = rect.intersection(bounds)?;
        Some(RectF::new(r.x as f32, r.y as f32, r.width as f32, r.height as f32))
    };
    let detection = sokol_ocr::language::detect_layout(lines);
    let mut result = OcrResult {
        lines: Vec::with_capacity(lines.len()),
        language: Some(detection.page.language.to_owned()),
        engine: if packs().is_some() { "sokol+local-packs" } else { "sokol" }.into(),
        provisional,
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
    Some(result)
}

fn confident(line: &Line) -> bool {
    !line.text.trim().is_empty() && line.confidence >= AUTO_MIN_CONFIDENCE && line.weakest >= AUTO_MIN_WEAKEST
}
