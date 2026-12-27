//! OCR (native + fallback engines) and QR/barcode decoding.
//!
//! [`recognize`] honors the saved [`OcrSettings`]. With Sokol disabled and
//! [`OcrEngine::Auto`] the order is native (Windows.Media.Ocr / Apple Vision),
//! the `tesseract` CLI, then the optional pure-Rust `ocrs` engine. All
//! rectangles are in pixel space of the image that was passed in. For an
//! explicit per-call choice, see [`OcrBackend`] and [`OcrSession`].

pub mod codes;
mod layout;
mod platform;
mod request;
mod run;
mod tesseract;

#[cfg(feature = "ocrs")]
mod ocrs_engine;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use snap_core::settings::{OcrEngine, OcrSettings, SokolMode};
use snap_core::{Error, RectF, Result, RgbaImage, Settings, t, tf};

pub use request::{
    OcrBackend, OcrOptions, OcrSession, OcrUpdateStats, sokol_compiled, sokol_device, sokol_model_step, sokol_supports_languages,
};

/// One recognised word. `confidence` is 0..1; engines that do not report one
/// (Windows.Media.Ocr) use 1.0. Apple Vision reports one confidence per line candidate, shared by its words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrWord {
    pub text: String,
    pub rect: RectF,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub rect: RectF,
    pub words: Vec<OcrWord>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OcrResult {
    pub lines: Vec<OcrLine>,
    /// Language the engine used (BCP-47 tag or engine specific code).
    pub language: Option<String>,
    /// Engine that produced the result: `windows`, `vision`, `sokol`, `tesseract` or `ocrs`.
    pub engine: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineStatus {
    pub engine: OcrEngine,
    pub available: bool,
    pub note: String,
}

/// Recognise text in `img`. Blocking; small text is upscaled x2 when that
/// improves the result, very tall images are processed in bands.
pub fn recognize(img: &RgbaImage, s: &OcrSettings) -> Result<OcrResult> {
    recognize_with_options(img, s, OcrOptions::default())
}

/// Read text for automatic redaction using the original configured engine and
/// language list. A missed word in this path can expose sensitive information.
pub fn recognize_private(img: &RgbaImage, settings: &OcrSettings) -> Result<OcrResult> {
    let mut settings = settings.clone();
    settings.sokol_mode = SokolMode::Off;
    recognize(img, &settings)
}

/// Like [`recognize`], with per-request controls that do not alter the saved OCR settings.
pub fn recognize_with_options(img: &RgbaImage, s: &OcrSettings, options: OcrOptions) -> Result<OcrResult> {
    recognize_source(img, s, options.resolve(s)?, None, None)
}

/// Like [`recognize_with_options`], but Vision can hold a reference to the original pixels
/// instead of copying them into its own storage.
pub fn recognize_shared(img: &Arc<RgbaImage>, s: &OcrSettings, options: OcrOptions) -> Result<OcrResult> {
    recognize_source(img, s, options.resolve(s)?, Some(img), None)
}

fn recognize_source(
    img: &RgbaImage,
    s: &OcrSettings,
    options: OcrOptions,
    shared: Option<&Arc<RgbaImage>>,
    _session: Option<&mut OcrSession>,
) -> Result<OcrResult> {
    if img.width() == 0 || img.height() == 0 {
        return Ok(OcrResult::default());
    }
    let engine = match options.engine {
        OcrBackend::Default => s.engine,
        OcrBackend::Native => OcrEngine::Native,
        OcrBackend::Sokol | OcrBackend::Auto => {
            #[cfg(all(target_os = "macos", feature = "sokol"))]
            match platform::sokol::recognize(img, s, options, _session) {
                Ok(Some(result)) => return Ok(result),
                Ok(None) => {}
                Err(e) if options.engine == OcrBackend::Sokol => return Err(e),
                Err(e) => tracing::debug!("Sokol OCR failed, trying Vision: {e}"),
            }
            // Explicit auto stays offline, including on platforms without Sokol or system OCR.
            if cfg!(any(target_os = "macos", target_os = "windows")) { OcrEngine::Native } else { OcrEngine::Tesseract }
        }
    };
    let chain: &[OcrEngine] = match engine {
        OcrEngine::Auto => &[OcrEngine::Native, OcrEngine::Tesseract, OcrEngine::Ocrs],
        OcrEngine::Native => &[OcrEngine::Native],
        OcrEngine::Tesseract => &[OcrEngine::Tesseract],
        OcrEngine::Ocrs => &[OcrEngine::Ocrs],
    };

    let mut failures = Vec::new();
    for &engine in chain {
        match run_engine(engine, img, s, options, shared) {
            Ok(result) => return Ok(result),
            Err(e) if chain.len() == 1 => return Err(e),
            Err(e) => {
                tracing::debug!("ocr engine {engine:?} failed: {e}");
                failures.push(format!("{}: {e}", engine_name(engine)));
            }
        }
    }
    Err(Error::NotFound(tf("ocr.error.no_engine", &[("details", &failures.join("; "))])))
}

/// A successful accurate request has prepared Apple Vision's models in this process.
static NATIVE_READY: AtomicBool = AtomicBool::new(false);

// Settings changes replace pending work, including cancellation when the newly
// selected engine needs no preparation. Never hold the lock during recognition.
struct Warmup {
    running: bool,
    sokol: bool,
    vision: Option<Vec<String>>,
}

static WARMUP: Mutex<Warmup> = Mutex::new(Warmup { running: false, sokol: false, vision: None });

/// Models that can participate in a normal request and have yet to initialize.
fn cold_models(s: &OcrSettings) -> (bool, bool) {
    let backend = OcrBackend::saved(s);
    #[cfg(all(target_os = "macos", feature = "sokol"))]
    let sokol = !platform::sokol::initialized()
        && (backend == OcrBackend::Sokol || (backend == OcrBackend::Auto && sokol_supports_languages(&s.languages)));
    #[cfg(not(all(target_os = "macos", feature = "sokol")))]
    let sokol = false;
    let vision = cfg!(target_os = "macos")
        && !NATIVE_READY.load(Ordering::Relaxed)
        && match backend {
            OcrBackend::Sokol => false,
            OcrBackend::Default => matches!(s.engine, OcrEngine::Auto | OcrEngine::Native),
            OcrBackend::Auto | OcrBackend::Native => true,
        };
    (sokol, vision)
}

/// Whether recognition may have to wait for model preparation on macOS.
pub fn warming_up(s: &OcrSettings) -> bool {
    let (sokol, vision) = cold_models(s);
    sokol || vision
}

/// Prepare the selected models on a worker thread. Apple Vision's first request
/// after an update can take half a minute. Sokol-only users skip that work.
pub fn prewarm(s: &OcrSettings) {
    queue_warmup(s, true);
}

/// Prepare explicitly selected models in a long-lived stdio server. A client
/// using the default profile only for captures should never trigger a Vision compile.
pub fn prewarm_mcp(s: &OcrSettings) {
    let selected = OcrBackend::saved(s) != OcrBackend::Default || s.engine == OcrEngine::Native;
    queue_warmup(s, selected);
}

fn queue_warmup(s: &OcrSettings, enabled: bool) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (sokol, vision) = if enabled { cold_models(s) } else { (false, false) };
    let mut work = WARMUP.lock().unwrap_or_else(|e| e.into_inner());
    work.sokol = sokol;
    work.vision = vision.then(|| s.languages.clone());
    if work.running || (!work.sokol && work.vision.is_none()) {
        return;
    }
    work.running = true;
    if let Err(e) = std::thread::Builder::new().name("snap-ocr-prewarm".into()).spawn(warm_models) {
        work.running = false;
        tracing::debug!("text recognition warm-up: {e}");
    }
}

fn warm_models() {
    // Let startup finish. Short-lived MCP invocations usually exit during this delay.
    std::thread::sleep(Duration::from_secs(3));
    loop {
        let mut work = WARMUP.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(all(target_os = "macos", feature = "sokol"))]
        if std::mem::take(&mut work.sokol) && !platform::sokol::initialized() {
            drop(work);
            if let Err(e) = platform::sokol::prewarm() {
                tracing::debug!("Sokol OCR warm-up: {e}");
            }
            continue;
        }
        let Some(languages) = work.vision.take().filter(|_| !NATIVE_READY.load(Ordering::Relaxed)) else {
            work.running = false;
            return;
        };
        drop(work);
        let began = Instant::now();
        // A blank picture is enough: the models are compiled before anything is detected.
        let blank = RgbaImage::from_pixel(64, 32, image::Rgba([255; 4]));
        match platform::recognize(&blank, &languages, OcrOptions::default(), None) {
            Ok(_) => {
                NATIVE_READY.store(true, Ordering::Relaxed);
                tracing::info!("text recognition ready after {} ms", began.elapsed().as_millis());
            }
            Err(e) => tracing::debug!("text recognition warm-up: {e}"),
        }
    }
}

fn run_engine(
    engine: OcrEngine,
    img: &RgbaImage,
    s: &OcrSettings,
    options: OcrOptions,
    shared: Option<&Arc<RgbaImage>>,
) -> Result<OcrResult> {
    match engine {
        OcrEngine::Native => {
            let backend = |part: &RgbaImage| platform::recognize(part, &s.languages, options, shared);
            if cfg!(target_os = "macos") && options.fast {
                return run::single_pass(img, &backend);
            }
            if cfg!(target_os = "macos") && !NATIVE_READY.load(Ordering::Relaxed) {
                // This real request takes the place of any queued blank image.
                WARMUP.lock().unwrap_or_else(|e| e.into_inner()).vision = None;
            }
            let result = run::run(img, &backend)?;
            if cfg!(target_os = "macos") {
                NATIVE_READY.store(true, Ordering::Relaxed);
            }
            Ok(result)
        }
        OcrEngine::Tesseract => run::run(img, &|part| tesseract::recognize(part, s)),
        OcrEngine::Ocrs => run_ocrs(img),
        OcrEngine::Auto => unreachable!("Auto is expanded by recognize()"),
    }
}

#[cfg(feature = "ocrs")]
fn run_ocrs(img: &RgbaImage) -> Result<OcrResult> {
    run::run(img, &ocrs_engine::recognize)
}

#[cfg(not(feature = "ocrs"))]
fn run_ocrs(_: &RgbaImage) -> Result<OcrResult> {
    Err(Error::unsupported(t("ocr.note.ocrs_disabled").into_owned()))
}

fn engine_name(engine: OcrEngine) -> String {
    t(match engine {
        OcrEngine::Auto => "ocr.engine.auto",
        OcrEngine::Native => "ocr.engine.native",
        OcrEngine::Tesseract => "ocr.engine.tesseract",
        OcrEngine::Ocrs => "ocr.engine.ocrs",
    })
    .into_owned()
}

/// Availability of every concrete engine, using the saved settings for the
/// tesseract path.
pub fn engines() -> Vec<EngineStatus> {
    engines_with(&Settings::load_default().ocr)
}

pub fn engines_with(s: &OcrSettings) -> Vec<EngineStatus> {
    let native = platform::status();
    let tess = tesseract::status(&s.tesseract_path);
    #[cfg(feature = "ocrs")]
    let ocrs = ocrs_engine::status();
    #[cfg(not(feature = "ocrs"))]
    let ocrs = (false, t("ocr.note.ocrs_disabled").into_owned());
    vec![
        EngineStatus { engine: OcrEngine::Native, available: native.0, note: native.1 },
        EngineStatus { engine: OcrEngine::Tesseract, available: tess.0, note: tess.1 },
        EngineStatus { engine: OcrEngine::Ocrs, available: ocrs.0, note: ocrs.1 },
    ]
}

/// Languages the OS engine can recognise (BCP-47 tags); empty where there is
/// no native engine.
pub fn native_languages() -> Vec<String> {
    platform::languages()
}

/// Language packs installed for the tesseract CLI (tesseract codes such as `eng`).
pub fn tesseract_languages(s: &OcrSettings) -> Vec<String> {
    tesseract::installed_languages(&s.tesseract_path)
}
