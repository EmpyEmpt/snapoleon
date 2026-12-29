//! One worker owns the incremental OCR session. Only text and normalized line bounds return to the
//! view. Sampling uses the same seek path as the player without persisting an index or raw frames.

use snap_core::{
    Error, RectF, Result,
    settings::{OcrSettings, SokolMode},
    t,
};
use snap_ocr::{OcrBackend, OcrOptions, OcrSession};
use snap_record::edit::{self, Mask, VideoInfo};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_SAMPLES: u64 = 1200;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct Sample {
    pub ms: u64,
    pub lines: Vec<Line>,
    pub engine: String,
}

pub(super) struct Line {
    pub text: String,
    pub folded: String,
    pub bounds: RectF,
}

pub(super) fn fold(value: &str) -> String {
    snap_ocr::nfc_lowercase(&value.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub(super) fn step_sec(duration_ms: u64) -> u64 {
    duration_ms.div_ceil(MAX_SAMPLES * 1000).max(1)
}

pub(super) fn scan(
    path: &Path,
    info: &VideoInfo,
    settings: &OcrSettings,
    masks: &[Mask],
    cancel: &AtomicBool,
    mut receive: impl FnMut(Sample),
) -> Result<()> {
    // Keep video indexing offline. Desktop Auto can download optional models.
    // On Windows preserve native indexing unless the user opted into Sokol.
    let engine = if !snap_ocr::sokol_compiled() {
        OcrBackend::Auto
    } else if cfg!(windows) {
        match settings.sokol_mode {
            SokolMode::Off => OcrBackend::Native,
            SokolMode::Auto => OcrBackend::Auto,
            SokolMode::Only => OcrBackend::Sokol,
        }
    } else {
        OcrBackend::Sokol
    };
    let options = OcrOptions { engine, ..Default::default() };
    let mut session = OcrSession::default();
    let mut bytes = 0;
    for second in (0..info.duration_ms.max(1).div_ceil(1000)).step_by(step_sec(info.duration_ms) as usize) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // Use the same timestamp rounding and seek path as the preview, including noninteger rates.
        let frame_ms = 1000.0 / f64::from(info.fps);
        let ms = (((second * 1000) as f64 / frame_ms).round() * frame_ms).round() as u64;
        let ms = ms.min(info.duration_ms.saturating_sub(1));
        let mut frame = edit::frame_at(path, ms, 0)?;
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        for mask in masks {
            mask.cover(&mut frame, ms);
        }
        let (w, h) = (frame.width() as f32, frame.height() as f32);
        let result = session.recognize_shared(&Arc::new(frame), settings, options)?;
        let mut lines = Vec::new();
        for line in result.lines {
            let folded = fold(&line.text);
            if folded.is_empty() {
                continue;
            }
            bytes += size_of::<Line>() + line.text.capacity() + folded.capacity();
            if bytes > MAX_INDEX_BYTES {
                return Err(Error::invalid(t("video.find.limit")));
            }
            let r = line.rect;
            let bounds = RectF::new(r.x / w, r.y / h, r.w / w, r.h / h);
            lines.push(Line { text: line.text, folded, bounds });
        }
        receive(Sample { ms, lines, engine: result.engine });
    }
    Ok(())
}
