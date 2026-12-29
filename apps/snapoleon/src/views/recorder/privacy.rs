//! Live privacy uses the regular local recognizer. Search OCR can estimate word bounds, so it
//! cannot decide which pixels to write to a recording. Cover whole lines, including a margin.

use snap_core::{
    CaptureContext, Error, Rect, Result, RgbaImage, Settings,
    settings::{FrameStyle, OcrEngine},
    t,
};

const HOLD_MS: u64 = 1500;

pub(super) type Detector = Box<dyn FnMut(&mut RgbaImage, u64) -> Result<()> + Send>;

pub(super) fn detector(settings: Settings) -> Result<Detector> {
    let kinds = settings.privacy.redact_kinds;
    if kinds.is_empty() {
        return Err(Error::invalid(t("recorder.mask.empty")));
    }
    let mut ocr = settings.ocr;
    // Do not download models on this path. An unavailable recognizer must stop the recording.
    ocr.engine = if cfg!(target_os = "linux") { OcrEngine::Tesseract } else { OcrEngine::Native };
    // Vision may spend tens of seconds compiling the first recognition request. Exercise the
    // recognizer with a synthetic title before the countdown, without accessing any screen pixels.
    let title = CaptureContext { window_title: Some("Snapoleon".into()), ..Default::default() };
    let sample = snap_image::beautify::draw_frame(&RgbaImage::new(480, 96), FrameStyle::MacWindow, 0, &title);
    snap_ocr::recognize_private(&sample, &ocr)?;
    let mut tracks = Tracks::default();
    Ok(Box::new(move |image: &mut RgbaImage, ms| {
        let read = snap_ocr::recognize_private(image, &ocr)?;
        let mut current = Vec::new();
        for line in read.lines {
            // OCR sometimes inserts spaces inside addresses or tokens. Err towards hiding a whole
            // line even if joining those fragments produces extra detections.
            if !snap_redact::find(&line.text, &kinds).is_empty()
                || !snap_redact::find(&line.text.split_whitespace().collect::<String>(), &kinds).is_empty()
            {
                let rect = line.rect.round();
                if rect.is_empty() {
                    return Err(Error::invalid(t("recorder.mask.failed")));
                }
                current.push(rect.inflate((rect.h as i32 / 2).max(8)));
            }
        }
        tracks.cover(image, ms, current);
        Ok(())
    }))
}

/// Remember geometry alone. A close detection updates the track; a missed detection briefly
/// holds its last location. Large jumps leave the old area covered as well as the new one.
#[derive(Default)]
struct Tracks(Vec<(Rect, u64)>);

impl Tracks {
    fn cover(&mut self, image: &mut RgbaImage, ms: u64, current: Vec<Rect>) {
        self.0.retain(|&(_, seen)| ms.saturating_sub(seen) <= HOLD_MS);
        let mut next = Vec::with_capacity(current.len());
        let black = |image: &mut RgbaImage, rect| snap_image::effects::fill(image, rect, [0, 0, 0, 255]);
        for rect in current {
            let previous = self
                .0
                .iter()
                .enumerate()
                .filter_map(|(i, (old, _))| {
                    let area = rect.intersect(*old)?.area();
                    (area * 2 >= rect.area().min(old.area())).then_some((i, area))
                })
                .max_by_key(|&(_, area)| area);
            let area = match previous {
                Some((i, _)) => rect.union(self.0.swap_remove(i).0),
                None => rect,
            };
            black(image, area);
            next.push((rect, ms));
        }
        for &(rect, _) in &self.0 {
            black(image, rect);
        }
        self.0.extend(next);
    }
}
