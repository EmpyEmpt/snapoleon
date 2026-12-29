//! Apple Vision `VNRecognizeTextRequest`.

mod separators;
#[cfg(feature = "sokol")]
pub(crate) mod sokol;

use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::Arc,
};

use anyhow::anyhow;
use objc2::{
    AnyThread,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSLocale, NSRange, NSString};
use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};
use snap_core::{Error, RectF, Result, RgbaImage, t};

use crate::{OcrLine, OcrOptions, OcrResult, OcrWord};

fn vision(e: Retained<NSError>) -> Error {
    Error::Other(anyhow!("Vision: {}", e.localizedDescription()))
}

pub(crate) fn languages() -> Vec<String> {
    autoreleasepool(|_| supported(&VNRecognizeTextRequest::new()))
}

fn supported(request: &VNRecognizeTextRequest) -> Vec<String> {
    // SAFETY: plain query on a request we own.
    unsafe { request.supportedRecognitionLanguagesAndReturnError() }.map(|a| a.iter().map(|s| s.to_string()).collect()).unwrap_or_default()
}

pub(crate) fn status() -> (bool, String) {
    (true, "Apple Vision".into())
}

/// The user's preferred languages (System Settings, Language & Region), then English as the last resort.
fn profile_languages() -> Vec<String> {
    let mut langs: Vec<String> = NSLocale::preferredLanguages().iter().map(|s| s.to_string()).collect();
    if !langs.iter().any(|l| l.starts_with("en")) {
        langs.push("en-US".into());
    }
    langs
}

/// Requested tags mapped onto languages Vision supports (exact, then same primary subtag). Nothing requested
/// means the user's profile languages.
fn resolve_languages(wanted: &[String], supported: &[String]) -> Vec<String> {
    let profile;
    let wanted = if wanted.is_empty() {
        profile = profile_languages();
        profile.as_slice()
    } else {
        wanted
    };
    if supported.is_empty() {
        return wanted.to_vec();
    }
    let primary = |s: &str| s.split('-').next().unwrap_or(s).to_ascii_lowercase();
    let mut out: Vec<String> = Vec::new();
    for w in wanted {
        let hit = supported.iter().find(|s| s.eq_ignore_ascii_case(w)).or_else(|| supported.iter().find(|s| primary(s) == primary(w)));
        if let Some(h) = hit
            && !out.contains(h)
        {
            out.push(h.clone());
        }
    }
    out
}

pub(crate) fn recognize(img: &RgbaImage, wanted: &[String], options: OcrOptions, shared: Option<&Arc<RgbaImage>>) -> Result<OcrResult> {
    autoreleasepool(|_| {
        let image = cg_image(img, shared).ok_or_else(|| Error::invalid(t("vision.error.image")))?;
        run(&image, img, wanted, options)
    })
}

unsafe extern "C-unwind" fn release_pixels(info: *mut c_void, _: NonNull<c_void>, _: usize) {
    // SAFETY: the provider owns one strong reference from Arc::into_raw and releases it exactly once.
    drop(unsafe { Arc::from_raw(info.cast::<RgbaImage>()) });
}

fn cg_image(img: &RgbaImage, shared: Option<&Arc<RgbaImage>>) -> Option<CFRetained<CGImage>> {
    let (width, height) = (img.width() as usize, img.height() as usize);
    let bytes = &img.as_raw()[..width * height * 4];
    // Vision may retain the image. Share only the original allocation, never the temporary band or upscaled copy.
    let provider = if let Some(owner) = shared.filter(|owner| ptr::eq(owner.as_ref(), img)) {
        let info = Arc::into_raw(Arc::clone(owner)).cast_mut().cast();
        // SAFETY: the retained Arc keeps the immutable pixel buffer alive until CoreGraphics releases the provider.
        let provider = unsafe { CGDataProvider::with_data(info, bytes.as_ptr().cast(), bytes.len(), Some(release_pixels)) };
        if provider.is_none() {
            // SAFETY: creation failed, so ownership was not transferred.
            drop(unsafe { Arc::from_raw(info.cast::<RgbaImage>()) });
        }
        provider?
    } else {
        CGDataProvider::with_cf_data(Some(&CFData::from_bytes(bytes)))?
    };
    // SAFETY: kCGColorSpaceSRGB is a constant CoreGraphics string.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGBitmapInfo(CGImageAlphaInfo::Last.0 | CGImageByteOrderInfo::Order32Big.0);
    // SAFETY: RgbaImage stores straight-alpha RGBA8 rows with no padding. Null selects the default decode array.
    unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            width * 4,
            Some(&space),
            info,
            Some(&provider),
            ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

fn run(image: &CGImage, img: &RgbaImage, wanted: &[String], options: OcrOptions) -> Result<OcrResult> {
    let size = (img.width() as f64, img.height() as f64);
    let image_options: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
    // SAFETY: an empty options dictionary is valid for this immutable CGImage.
    let handler = unsafe { VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), image, &image_options) };

    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(if options.fast { VNRequestTextRecognitionLevel::Fast } else { VNRequestTextRecognitionLevel::Accurate });
    request.setUsesLanguageCorrection(!options.literal);
    // Fast uses only the requested or profile languages. Accurate can also identify the script automatically.
    request.setAutomaticallyDetectsLanguage(!options.fast && wanted.is_empty());
    let langs = resolve_languages(wanted, &supported(&request));
    if !langs.is_empty() {
        let ns: Vec<Retained<NSString>> = langs.iter().map(|l| NSString::from_str(l)).collect();
        request.setRecognitionLanguages(&NSArray::from_retained_slice(&ns));
    }

    let as_request: &VNRequest = &request;
    handler.performRequests_error(&NSArray::from_slice(&[as_request])).map_err(vision)?;

    let mut lines = Vec::new();
    for obs in request.results().iter().flat_map(|r| r.iter()) {
        let Some(candidate) = obs.topCandidates(1).firstObject() else { continue };
        let text = candidate.string().to_string();
        let confidence = candidate.confidence();
        // SAFETY: boundingBox is a plain getter on a live observation.
        let b = unsafe { obs.boundingBox() };
        let rect = flip([b.origin.x, b.origin.y, b.size.width, b.size.height], size);
        let mut words = Vec::new();
        for (start, len, word) in word_ranges(&text) {
            // SAFETY: the range lies inside the candidate string (UTF-16 offsets).
            let Ok(bb) = (unsafe { candidate.boundingBoxForRange_error(NSRange::new(start, len)) }) else { continue };
            let b = unsafe { bb.boundingBox() };
            let r = flip([b.origin.x, b.origin.y, b.size.width, b.size.height], size);
            words.push(OcrWord { text: word.to_string(), rect: r, confidence });
        }
        if words.is_empty() {
            words.push(OcrWord { text: text.clone(), rect, confidence });
        }
        let mut line = OcrLine { text, rect, words, language: None, script: None, language_confidence: None };
        separators::refine(img, &mut line, options.fast);
        lines.push(line);
    }
    Ok(OcrResult { lines, language: (!langs.is_empty()).then(|| langs.join(",")), engine: "vision".into(), provisional: false })
}

/// Normalised bottom-left-origin box to image pixels, top-left origin.
fn flip([x, y, bw, bh]: [f64; 4], (w, h): (f64, f64)) -> RectF {
    // A detected box can extend beyond a cropped image. Clip both edges before returning click coordinates.
    let left = (x * w).clamp(0.0, w);
    let top = ((1.0 - y - bh) * h).clamp(0.0, h);
    let right = ((x + bw) * w).clamp(left, w);
    let bottom = ((1.0 - y) * h).clamp(top, h);
    RectF::new(left as f32, top as f32, (right - left) as f32, (bottom - top) as f32)
}

/// Whitespace-separated words as (UTF-16 start, UTF-16 length, text).
fn word_ranges(text: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let (mut pos16, mut start16, mut start_byte) = (0usize, 0usize, None::<usize>);
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = start_byte.take() {
                out.push((start16, pos16 - start16, &text[s..i]));
            }
        } else if start_byte.is_none() {
            start_byte = Some(i);
            start16 = pos16;
        }
        pos16 += c.len_utf16();
    }
    if let Some(s) = start_byte {
        out.push((start16, pos16 - start16, &text[s..]));
    }
    out
}
