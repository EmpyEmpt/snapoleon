//! Reuse a single recognition thread across overlay sessions. The frozen pixels are shared,
//! and a dismissed session releases queued work without retaining its desktop in the queue.

use std::sync::{Arc, OnceLock, Weak};

use crossbeam_channel::Sender;
use snap_capture::Frozen;
use snap_core::{Error, Rect, RectF, Result, settings::OcrSettings, t};
use snap_ocr::{OcrOptions, OcrResult};

use super::{Reply, selection::Page};
use crate::views::ViewHandle;

pub(super) struct Scan {
    pub id: Weak<()>,
    pub frozen: Weak<Frozen>,
    pub area: Option<Rect>,
    pub settings: OcrSettings,
    pub handle: ViewHandle,
}

pub(super) fn submit(scan: Scan) -> bool {
    static WORKER: OnceLock<Sender<Scan>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = crossbeam_channel::unbounded::<Scan>();
            if let Err(e) = std::thread::Builder::new().name("snap-overlay-ocr".into()).spawn(move || {
                for scan in rx {
                    let Some(frozen) = scan.frozen.upgrade() else { continue };
                    for (monitor, image) in &frozen.monitors {
                        if scan.id.strong_count() == 0 {
                            break;
                        }
                        let result = std::panic::catch_unwind(|| {
                            // Literal mode disables inline routing for mixed-language text.
                            let options = OcrOptions::default();
                            let (result, area) = if let Some(area) = scan.area {
                                (snap_ocr::recognize_shared(&Arc::new(frozen.crop(area)), &scan.settings, options), area)
                            } else {
                                (snap_ocr::recognize_with_options(image, &scan.settings, options), monitor.rect)
                            };
                            global(result, area).map(Page::new)
                        })
                        .unwrap_or_else(|_| Err(Error::invalid(t("overlay.find.failed"))));
                        if scan.id.strong_count() == 0 {
                            break;
                        }
                        scan.handle.send(Reply::Scan(scan.id.clone(), result));
                        if scan.area.is_some() {
                            break;
                        }
                    }
                }
            }) {
                tracing::warn!("could not start overlay OCR worker: {e}");
            }
            tx
        })
        .send(scan)
        .is_ok()
}

fn global(result: Result<OcrResult>, area: Rect) -> Result<OcrResult> {
    let mut result = result?;
    let shift = |r: &mut RectF| {
        r.x += area.x as f32;
        r.y += area.y as f32;
    };
    for line in &mut result.lines {
        shift(&mut line.rect);
        for word in &mut line.words {
            shift(&mut word.rect);
        }
    }
    Ok(result)
}
