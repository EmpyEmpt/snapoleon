//! Per-call engine selection and stream-scoped recognition state.

use std::sync::Arc;

use serde::Serialize;
use snap_core::{
    Error, Result, RgbaImage,
    settings::{OcrSettings, SokolMode},
    t,
};

use crate::OcrResult;

/// Per-call choice, independent of the persistent desktop OCR preferences.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OcrBackend {
    /// Honor the saved [`OcrSettings`], including their usual engine order.
    #[default]
    Default,
    /// Use the system recognizer, even in a build that includes Sokol.
    Native,
    /// Require the embedded Sokol model. Never substitute another engine.
    Sokol,
    /// Try Sokol, then the local system recognizer (Tesseract on Linux) if uncertain or unavailable.
    Auto,
}

impl OcrBackend {
    pub(crate) fn saved(settings: &OcrSettings) -> Self {
        // A portable profile can move to a build without the private engine.
        if !sokol_compiled() {
            return Self::Default;
        }
        match settings.sokol_mode {
            SokolMode::Off => Self::Default,
            SokolMode::Auto => Self::Auto,
            SokolMode::Only => Self::Sokol,
        }
    }
}

/// Per-call controls for text recognition. The defaults preserve the saved OCR settings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OcrOptions {
    /// Select Vision's fast model and skip the 2x small-text retry. This supports fewer languages.
    pub fast: bool,
    /// Disable language correction, for example when reading code or identifiers.
    pub literal: bool,
    /// Override the desktop engine for this request.
    pub engine: OcrBackend,
    /// The caller already cropped a single text line. Skip Sokol's page detector.
    pub line: bool,
}

/// Whether Sokol is compiled into this binary. Does not initialize the model.
pub const fn sokol_compiled() -> bool {
    cfg!(all(any(windows, target_os = "macos"), feature = "sokol"))
}

/// Script coverage selected for this process. No model is downloaded or opened.
pub fn sokol_languages() -> &'static [&'static str] {
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    {
        crate::platform::sokol::languages()
    }
    #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
    {
        &[]
    }
}

/// Whether Auto can route this entire language profile to Sokol. Empty
/// preferences use the system language list, as they do during recognition.
/// Does not load the neural network.
pub fn sokol_supports_languages(langs: &[String]) -> bool {
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    {
        crate::platform::sokol::supported(langs)
    }
    #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
    {
        let _ = langs;
        false
    }
}

/// Training step of the embedded model, independent of lazy device startup.
pub fn sokol_model_step() -> Option<&'static str> {
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    {
        Some(sokol_ocr::MODEL_STEP)
    }
    #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
    {
        None
    }
}

/// Currently active Sokol backend, if initialized. Never starts or waits for model loading.
pub fn sokol_device() -> Option<&'static str> {
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    {
        crate::platform::sokol::device()
    }
    #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
    {
        None
    }
}

impl OcrOptions {
    pub(crate) fn resolve(self, settings: &OcrSettings) -> Result<Self> {
        let mut options = self.validated()?;
        if options.engine == OcrBackend::Default {
            options.engine = OcrBackend::saved(settings);
        }
        Ok(options)
    }

    /// Check combinations before acquiring a capture or opening a stream. Line mode alone requests Sokol.
    pub fn validated(mut self) -> Result<Self> {
        if self.line {
            match self.engine {
                OcrBackend::Default => self.engine = OcrBackend::Sokol,
                OcrBackend::Native => return Err(Error::invalid(t("ocr.error.sokol_line"))),
                _ => {}
            }
        }
        if self.engine == OcrBackend::Sokol && !sokol_compiled() {
            return Err(Error::unsupported(t("ocr.error.sokol_disabled")));
        }
        Ok(self)
    }
}

/// Work performed on the most recent incremental Sokol frame, in source-image pixels.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct OcrUpdateStats {
    pub unchanged: bool,
    pub full: bool,
    pub changed_pixels: u64,
    pub ignored_pixels: u64,
    pub read_pixels: u64,
    pub regions: usize,
    pub reused_lines: usize,
}

/// One stream of related frames. Keep one session per source and drop it when the stream ends.
/// Only the model is shared across sessions. A settings or options change invalidates all cached lines.
#[derive(Default)]
pub struct OcrSession {
    #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
    pub(crate) state: Option<crate::platform::sokol::State>,
    pub(crate) stats: Option<OcrUpdateStats>,
    pub(crate) live: bool,
}

impl OcrSession {
    /// Like [`crate::recognize_shared`], with incremental recognition for Sokol requests.
    pub fn recognize_shared(&mut self, img: &Arc<RgbaImage>, s: &OcrSettings, options: OcrOptions) -> Result<OcrResult> {
        self.read(img, s, options, false)
    }

    /// Only for an unmasked, continuous ScreenCaptureKit source. Small
    /// scene-wide RGB rounding changes can be discounted for OCR damage.
    pub fn recognize_stream(&mut self, img: &Arc<RgbaImage>, s: &OcrSettings, options: OcrOptions) -> Result<OcrResult> {
        self.read(img, s, options, true)
    }

    fn read(&mut self, img: &Arc<RgbaImage>, s: &OcrSettings, options: OcrOptions, live: bool) -> Result<OcrResult> {
        self.stats = None;
        let options = options.resolve(s)?;
        if self.live != live {
            *self = Self { live, ..Self::default() };
        }
        #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
        if self.state.as_ref().is_some_and(|state| !state.matches(s, options)) {
            self.state = None;
        }
        crate::recognize_source(img, s, options, Some(img), Some(self))
    }

    /// No statistics are attributed to a request that returned another engine's result.
    pub fn stats(&self) -> Option<OcrUpdateStats> {
        self.stats
    }

    /// An uncertain Sokol frame can still be reused for change detection after
    /// the system reader answered the request. The next frame is evaluated for confidence anew.
    pub fn has_history(&self) -> bool {
        #[cfg(all(any(windows, target_os = "macos"), feature = "sokol"))]
        {
            self.state.as_ref().is_some_and(crate::platform::sokol::State::has_history)
        }
        #[cfg(not(all(any(windows, target_os = "macos"), feature = "sokol")))]
        {
            false
        }
    }
}
