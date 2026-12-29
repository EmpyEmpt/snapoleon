//! Windows.Media.Ocr through the `windows` crate.

mod rows;

use std::sync::Once;

use anyhow::anyhow;
use image::imageops::{self, FilterType};
use snap_core::{Error, RectF, Result, RgbaImage, t, tf};
use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
};

use crate::{OcrLine, OcrResult, OcrWord};

/// Engines tried per call when several languages are configured.
const MAX_ENGINES: usize = 3;

// The doubled bitmap and each of WinRT's transfer buffers use four
// bytes per pixel. Bound each allocation to 64 MiB on the retry.
const MAX_RETRY_PIXELS: u64 = 4 * 1024 * 1024;

fn win(e: windows::core::Error) -> Error {
    Error::Other(anyhow!("Windows.Media.Ocr: {e}"))
}

fn tag(l: &Language) -> String {
    l.LanguageTag().map(|t| t.to_string()).unwrap_or_default()
}

fn available() -> Result<Vec<Language>> {
    Ok(OcrEngine::AvailableRecognizerLanguages().map_err(win)?.into_iter().collect())
}

/// Auto also checks this from Settings. User preferences are independent
/// of installed OCR packs and need neither a WinRT apartment nor a worker.
#[cfg(feature = "sokol")]
pub(super) fn profile_languages() -> Vec<String> {
    use windows::{
        Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME},
        core::PWSTR,
    };

    let (mut count, mut length) = (0, 0);
    // SAFETY: a null buffer and zero capacity query the required UTF-16 length.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut length) }.is_err() || length == 0 {
        return Vec::new();
    }
    let mut buffer = vec![0u16; length as usize];
    let ptr = PWSTR(buffer.as_mut_ptr());
    // SAFETY: the buffer stays alive and writable for exactly 'length' code units.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(ptr), &mut length) }.is_err() {
        return Vec::new();
    }
    buffer.split(|&c| c == 0).take(count as usize).map(String::from_utf16_lossy).collect()
}

pub(crate) fn languages() -> Vec<String> {
    // WinRT objects must be released on the thread that created them, so only strings leave it.
    std::thread::scope(|s| {
        s.spawn(|| {
            init_apartment()?;
            Ok::<_, Error>(available()?.iter().map(tag).collect::<Vec<_>>())
        })
        .join()
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default()
}

pub(crate) fn status() -> (bool, String) {
    let langs = languages();
    if langs.is_empty() {
        (false, t("ocr.error.no_language").into_owned())
    } else {
        (true, tf("ocr.note.native_windows", &[("langs", &langs.join(", "))]))
    }
}

pub(crate) fn recognize(
    img: &RgbaImage,
    wanted: &[String],
    _: crate::OcrOptions,
    _: Option<&std::sync::Arc<RgbaImage>>,
) -> Result<OcrResult> {
    std::thread::scope(|s| s.spawn(|| recognize_on_thread(img, wanted)).join())
        .map_err(|_| Error::Other(anyhow!("Windows.Media.Ocr worker panicked")))?
}

/// WinRT calls need an initialised multithreaded apartment, and the WinRT
/// factories are cached process-wide. Each call runs on its own short-lived
/// thread, so one parked thread keeps the MTA (and those caches) alive for
/// the life of the process; without it the second call would hit freed factories.
fn init_apartment() -> Result<()> {
    static KEEPER: Once = Once::new();
    KEEPER.call_once(|| {
        let (ready, wait) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("snap-ocr-mta".into()).spawn(move || {
            let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            let _ = ready.send(init.is_ok());
            if init.is_ok() {
                loop {
                    std::thread::park();
                }
            }
        });
        if spawned.is_ok() {
            let _ = wait.recv();
        }
    });
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(win)
}

fn recognize_on_thread(img: &RgbaImage, wanted: &[String]) -> Result<OcrResult> {
    init_apartment()?;
    let max = OcrEngine::MaxImageDimension().map_err(win)?;
    if img.width() > max || img.height() > max {
        return Err(Error::invalid(tf("ocr.error.too_large", &[("max", &max.to_string())])));
    }
    let engines = pick_engines(wanted)?;
    let repaired = sokol_gdi::repair(img.as_raw(), img.width(), img.width() as usize * 4)
        .and_then(|rgba| RgbaImage::from_raw(img.width(), img.height(), rgba));
    let img = repaired.as_ref().unwrap_or(img);
    let read = |image: &RgbaImage| {
        let bitmap = to_bitmap(image)?;
        let results = engines.iter().map(|e| run(e, &bitmap)).collect::<Result<Vec<_>>>()?;
        Ok::<_, Error>(crate::run::merge(results))
    };
    let mut result = read(img)?;
    if img.width() <= crate::run::MAX_UPSCALE_WIDTH
        && img.width().max(img.height()) <= max / 2
        && u64::from(img.width()) * u64::from(img.height()) <= MAX_RETRY_PIXELS
        && crate::run::wants_upscale(&result, img)
    {
        // Upscale the corrected pixels. Interpolation otherwise spreads
        // the dark fringes into the spaces between adjacent strokes.
        let big = imageops::resize(img, img.width() * 2, img.height() * 2, FilterType::CatmullRom);
        if let Ok(mut retry) = read(&big) {
            retry.scale(0.5);
            rows::restore_punctuation(&mut result, &retry);
            result = crate::run::merge(vec![result, retry]);
        }
    }
    rows::assemble(&mut result.lines);
    Ok(result)
}

/// Engines for the requested BCP-47 tags (exact tag, then same primary
/// language). With none requested, or none installed, the user-profile
/// language comes first, followed by the other installed packs.
fn pick_engines(wanted: &[String]) -> Result<Vec<OcrEngine>> {
    let installed = available()?;
    let primary = |s: &str| s.split('-').next().unwrap_or(s).to_ascii_lowercase();

    let mut order: Vec<Language> = Vec::new();
    let push = |order: &mut Vec<Language>, l: &Language| {
        if !order.iter().any(|o| tag(o) == tag(l)) {
            order.push(l.clone());
        }
    };
    for want in wanted {
        let found = installed
            .iter()
            .find(|l| tag(l).eq_ignore_ascii_case(want))
            .or_else(|| installed.iter().find(|l| primary(&tag(l)) == primary(want)));
        if let Some(l) = found {
            push(&mut order, l);
        }
    }
    if order.is_empty() {
        if !wanted.is_empty() {
            tracing::warn!("none of the requested OCR languages {wanted:?} is installed, using defaults");
        }
        if let Some(profile) = OcrEngine::TryCreateFromUserProfileLanguages().ok().and_then(|e| e.RecognizerLanguage().ok()) {
            push(&mut order, &profile);
        }
        for l in &installed {
            push(&mut order, l);
        }
    }

    let engines: Vec<OcrEngine> = order.iter().filter_map(|l| OcrEngine::TryCreateFromLanguage(l).ok()).take(MAX_ENGINES).collect();
    if engines.is_empty() {
        return Err(Error::NotFound(t("ocr.error.no_language").into_owned()));
    }
    Ok(engines)
}

/// BGRA8 bitmap with transparency flattened onto white (the engine ignores alpha).
fn to_bitmap(img: &RgbaImage) -> Result<SoftwareBitmap> {
    let mut bgra = Vec::with_capacity(img.as_raw().len());
    for p in img.pixels() {
        let a = p[3] as u32;
        let over_white = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        bgra.extend_from_slice(&[over_white(p[2]), over_white(p[1]), over_white(p[0]), 255]);
    }
    let writer = DataWriter::new().map_err(win)?;
    writer.WriteBytes(&bgra).map_err(win)?;
    let buffer = writer.DetachBuffer().map_err(win)?;
    SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, img.width() as i32, img.height() as i32).map_err(win)
}

fn run(engine: &OcrEngine, bitmap: &SoftwareBitmap) -> Result<OcrResult> {
    let recognized = engine.RecognizeAsync(bitmap).map_err(win)?.join().map_err(win)?;
    let mut lines = Vec::new();
    for line in recognized.Lines().map_err(win)? {
        let mut words = Vec::new();
        for w in line.Words().map_err(win)? {
            let r = w.BoundingRect().map_err(win)?;
            words.push(OcrWord {
                text: w.Text().map_err(win)?.to_string(),
                rect: RectF::new(r.X, r.Y, r.Width, r.Height),
                confidence: 1.0,
            });
        }
        let Some(rect) = words.iter().map(|w| w.rect).reduce(RectF::union) else { continue };
        let text = line.Text().map_err(win)?.to_string();
        lines.push(OcrLine { text, rect, words, language: None, script: None, language_confidence: None });
    }
    let language = engine.RecognizerLanguage().ok().map(|l| tag(&l));
    Ok(OcrResult { lines, language, engine: "windows".into(), provisional: false })
}
