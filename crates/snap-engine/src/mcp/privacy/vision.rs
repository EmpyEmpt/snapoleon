//! An OS request can stall even after preparation. Keep at most one privacy
//! scan alive, with no pending frame queue and no link back to the frame store.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{RecvTimeoutError, SendTimeoutError, Sender, bounded};
use snap_core::{Error, Result, RgbaImage, settings::OcrSettings, t};
use snap_ocr::OcrResult;

const TIMEOUT: Duration = Duration::from_secs(5);

struct Scan {
    pixels: RgbaImage,
    settings: OcrSettings,
    reply: Sender<Option<(RgbaImage, OcrResult)>>,
}

fn worker() -> Result<&'static Sender<Scan>> {
    static WORKER: OnceLock<Option<Sender<Scan>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (send, receive) = bounded::<Scan>(0);
            std::thread::Builder::new()
                .name("mcp-privacy".into())
                .spawn(move || {
                    for Scan { pixels, settings, reply } in receive {
                        let read = snap_ocr::recognize_private(&pixels, &settings);
                        // The caller can abandon the scan. Drop the late result here.
                        let _ = reply.send(read.ok().map(|ocr| (pixels, ocr)));
                    }
                })
                .ok()?;
            Some(send)
        })
        .as_ref()
        .ok_or_else(super::failed)
}

pub(super) fn scan(image: &mut RgbaImage, settings: OcrSettings, cancelled: &AtomicBool) -> Result<OcrResult> {
    let start = Instant::now();
    let wait = || {
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let left = TIMEOUT.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(Error::Policy(t("mcp.privacy.timeout").into_owned()));
        }
        Ok(left.min(Duration::from_millis(25)))
    };
    let worker = worker()?;
    let (reply, result) = bounded(1);
    // Transfer the original allocation. A cancelled call cannot accidentally
    // save unmasked pixels or keep a second copy alive in the caller.
    let mut job = Scan { pixels: std::mem::take(image), settings, reply };
    loop {
        match worker.send_timeout(job, wait()?) {
            Ok(()) => break,
            Err(SendTimeoutError::Timeout(pending)) => job = pending,
            Err(SendTimeoutError::Disconnected(_)) => return Err(super::failed()),
        }
    }
    loop {
        match result.recv_timeout(wait()?) {
            Ok(Some((pixels, ocr))) => {
                *image = pixels;
                return Ok(ocr);
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Ok(None) | Err(RecvTimeoutError::Disconnected) => return Err(super::failed()),
        }
    }
}
