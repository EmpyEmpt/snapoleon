//! OCR (native + fallback engines) and QR/barcode decoding.
//!
//! [`recognize`] honors the saved [`OcrSettings`]. With Sokol disabled and
//! [`OcrEngine::Auto`] the order is native (Windows.Media.Ocr / Apple Vision),
//! the `tesseract` CLI, then the optional pure-Rust `ocrs` engine. All
//! rectangles are in pixel space of the image that was passed in. For an
//! explicit per-call choice, see [`OcrBackend`] and [`OcrSession`].

pub mod codes;
mod find;
mod layout;
mod platform;
mod request;
mod run;
mod tesseract;

#[cfg(feature = "ocrs")]
mod ocrs_engine;

use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use snap_core::settings::{OcrEngine, OcrSettings, SokolMode};
use snap_core::{Error, RectF, Result, RgbaImage, Settings, t, tf};

pub use find::{OcrMatch, nfc_lowercase};
pub use request::{
    OcrBackend, OcrOptions, OcrSession, OcrUpdateStats, sokol_compiled, sokol_device, sokol_languages, sokol_model_step,
    sokol_supports_languages,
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
    /// Recognized language (ISO 639-1, mul or und) when the reader supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Script of the recognized text (ISO 15924).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Evidence strength for the language label, independent of OCR confidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_confidence: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OcrResult {
    pub lines: Vec<OcrLine>,
    /// Language the engine used (BCP-47 tag or engine specific code).
    pub language: Option<String>,
    /// Reader that produced the result. A routed Sokol process reports `sokol+local-packs`.
    pub engine: String,
    /// An uncertain automatic read returned before the system reader was warm.
    /// Do not persist it in an OCR response cache.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provisional: bool,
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
        #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
        OcrBackend::Sokol | OcrBackend::Auto => {
            return platform::sokol::recognize(img, s, options, _session, || run_engine(OcrEngine::Native, img, s, options, shared));
        }
        #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
        OcrBackend::Sokol | OcrBackend::Auto => {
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

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Preparation {
    Unavailable,
    Cold,
    Preparing,
    Ready,
    Failed,
}

#[derive(Serialize)]
struct PreparationStatus {
    sokol: Preparation,
    sokol_packs: Preparation,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_device: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_step: Option<&'static str>,
    vision: Preparation,
}

/// Process-local snapshot. Vision is ready after an accurate request succeeds,
/// which cannot guarantee that Apple has compiled every future configuration.
/// Sokol can serve requests on CPU while preparing another device.
pub fn preparation_status() -> impl Serialize {
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    let (sokol, active_device) = platform::sokol::preparation();
    #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
    let (sokol, active_device) = (Preparation::Unavailable, None);
    #[cfg(all(target_os = "macos", feature = "sokol"))]
    let sokol_packs = platform::sokol::pack_preparation();
    #[cfg(not(all(target_os = "macos", feature = "sokol")))]
    let sokol_packs = Preparation::Unavailable;
    let work = warmup();
    let vision = if work.pending.is_some() { Preparation::Preparing } else { work.state };
    PreparationStatus { sokol, sokol_packs, active_device, model_step: sokol_model_step(), vision }
}

// Settings changes replace delayed work. Explicit requests can wake that worker
// without waiting for startup or for an accurate request already in progress.
struct Warmup {
    worker: bool,
    pending: Option<Vec<String>>,
    immediate: bool,
    state: Preparation,
}

static WARMUP: Mutex<Warmup> = Mutex::new(Warmup {
    worker: false,
    pending: None,
    immediate: false,
    state: if cfg!(target_os = "macos") { Preparation::Cold } else { Preparation::Unavailable },
});
static VISION_CHANGED: Condvar = Condvar::new();

fn warmup() -> MutexGuard<'static, Warmup> {
    WARMUP.lock().unwrap_or_else(|e| e.into_inner())
}

/// Models that can participate in a normal request and have yet to initialize.
fn cold_models(s: &OcrSettings) -> (bool, bool) {
    let backend = OcrBackend::saved(s);
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    let sokol = !platform::sokol::initialized()
        && (backend == OcrBackend::Sokol || (backend == OcrBackend::Auto && sokol_supports_languages(&s.languages)));
    #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
    let sokol = false;
    let vision = cfg!(target_os = "macos")
        && warmup().state != Preparation::Ready
        && match backend {
            OcrBackend::Sokol => false,
            OcrBackend::Default => matches!(s.engine, OcrEngine::Auto | OcrEngine::Native),
            OcrBackend::Auto | OcrBackend::Native => true,
        };
    (sokol, vision)
}

/// Whether recognition may have to wait for model preparation.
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

/// Explicitly prepare a local backend in this process without changing
/// preferences, taking a capture, or waiting for model initialization.
pub fn prepare_mcp(settings: &OcrSettings, backend: OcrBackend) -> Result<()> {
    if !cfg!(any(windows, target_os = "macos")) || (cfg!(windows) && backend == OcrBackend::Native) {
        return Err(Error::unsupported(t("ocr.error.prepare_unsupported")));
    }
    if backend == OcrBackend::Default {
        return Err(Error::invalid(t("ocr.error.engine")));
    }
    if backend != OcrBackend::Native {
        #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
        {
            let selected = backend == OcrBackend::Sokol || sokol_supports_languages(&settings.languages);
            platform::sokol::persistent(selected)?;
            #[cfg(target_os = "macos")]
            if selected {
                platform::sokol::prepare_packs(true);
            }
        }
        #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
        return Err(Error::unsupported(t("ocr.error.sokol_disabled")));
    }
    if cfg!(target_os = "macos") && backend != OcrBackend::Sokol {
        queue_vision(Some(&settings.languages), true)?;
    }
    Ok(())
}

/// Join the same accurate, blank-image preparation as an explicit native
/// request. A timed-out caller leaves only that shared preparation running.
pub fn wait_for_vision(settings: &OcrSettings, timeout: Duration, cancelled: &std::sync::atomic::AtomicBool) -> Result<bool> {
    if !cfg!(target_os = "macos") {
        return Err(Error::unsupported(t("ocr.error.prepare_unsupported")));
    }
    let start = Instant::now();
    queue_vision(Some(&settings.languages), true)?;
    let mut work = warmup();
    while work.pending.is_some() || work.state == Preparation::Preparing {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ok(false);
        }
        (work, _) = VISION_CHANGED.wait_timeout(work, left.min(Duration::from_millis(25))).unwrap_or_else(|e| e.into_inner());
    }
    if work.state != Preparation::Ready {
        return Err(Error::Policy(t("mcp.privacy.failed").into_owned()));
    }
    Ok(true)
}

fn queue_warmup(s: &OcrSettings, enabled: bool) {
    if !cfg!(target_os = "macos") && !sokol_compiled() {
        return;
    }
    let (_sokol, vision) = if enabled { cold_models(s) } else { (false, false) };
    // The accelerator should be ready for the second read, even if Vision
    // is still compiling. Keep single-shot CLI calls free of startup tasks.
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    if let Err(e) = platform::sokol::persistent(_sokol) {
        tracing::debug!("Sokol OCR warm-up: {e}");
    }
    #[cfg(all(target_os = "macos", feature = "sokol"))]
    platform::sokol::prepare_packs(
        enabled
            && match OcrBackend::saved(s) {
                OcrBackend::Sokol => true,
                OcrBackend::Auto => sokol_supports_languages(&s.languages),
                _ => false,
            },
    );
    if cfg!(target_os = "macos")
        && let Err(e) = queue_vision(vision.then_some(s.languages.as_slice()), false)
    {
        tracing::debug!("text recognition warm-up: {e}");
    }
}

fn queue_vision(languages: Option<&[String]>, immediate: bool) -> Result<()> {
    let mut work = warmup();
    if work.immediate || matches!(work.state, Preparation::Ready | Preparation::Preparing) {
        return Ok(());
    }
    work.pending = languages.map(<[String]>::to_vec);
    work.immediate = immediate;
    if work.worker {
        VISION_CHANGED.notify_all();
    } else if work.pending.is_some() {
        work.worker = true;
        if let Err(e) = std::thread::Builder::new().name("snap-ocr-prewarm".into()).spawn(warm_models) {
            work.worker = false;
            work.pending = None;
            work.immediate = false;
            work.state = Preparation::Failed;
            return Err(e.into());
        }
    }
    Ok(())
}

fn warm_models() {
    // Short-lived MCP invocations usually exit during this delay.
    let (mut work, _) = VISION_CHANGED
        .wait_timeout_while(warmup(), Duration::from_secs(3), |w| w.pending.is_some() && !w.immediate)
        .unwrap_or_else(|e| e.into_inner());
    work.worker = false;
    let Some(languages) = work.pending.take() else { return };
    let first = FirstVision::begin(work);
    let began = Instant::now();
    // A blank picture is enough: the models are compiled before anything is detected.
    let blank = RgbaImage::from_pixel(64, 32, image::Rgba([255; 4]));
    match first.finish(platform::recognize(&blank, &languages, OcrOptions::default(), None)) {
        Ok(_) => tracing::info!("text recognition ready after {} ms", began.elapsed().as_millis()),
        Err(e) => tracing::debug!("text recognition warm-up: {e}"),
    }
}

// Only the first accurate Vision call needs coordination. Release the queue
// lock before OCR, and wake any waiting reads even if the initializer unwinds.
struct FirstVision(Preparation);

impl FirstVision {
    fn begin(mut work: MutexGuard<'_, Warmup>) -> Self {
        work.state = Preparation::Preparing;
        work.pending = None;
        work.immediate = false;
        VISION_CHANGED.notify_all();
        Self(Preparation::Failed)
    }

    fn for_read() -> Option<Self> {
        let work = VISION_CHANGED.wait_while(warmup(), |w| w.state == Preparation::Preparing).unwrap_or_else(|e| e.into_inner());
        // A real request takes the place of any queued blank image.
        (work.state != Preparation::Ready).then(|| Self::begin(work))
    }

    fn finish(mut self, result: Result<OcrResult>) -> Result<OcrResult> {
        if result.is_ok() {
            self.0 = Preparation::Ready;
        }
        result
    }
}

impl Drop for FirstVision {
    fn drop(&mut self) {
        warmup().state = self.0;
        VISION_CHANGED.notify_all();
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
            // Windows retries inside the native backend, after compensating text
            // fringes and checking the WinRT bitmap size limit.
            if cfg!(windows) || (cfg!(target_os = "macos") && options.fast) {
                return run::single_pass(img, &backend);
            }
            run::run(img, &|part| {
                if cfg!(target_os = "macos")
                    && let Some(first) = FirstVision::for_read()
                {
                    return first.finish(backend(part));
                }
                backend(part)
            })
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
