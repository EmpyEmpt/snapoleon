//! Single-window live snapshots. Keep a single retained surface, so even a busy
//! game does no CPU readback until a client requests a picture.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use objc2::{AllocAnyThread, available};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, kCGColorSpaceSRGB};
use objc2_core_media::{CMClock, CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCFrameStatus, SCStreamConfiguration, SCStreamFrameInfoDisplayTime, SCStreamFrameInfoStatus,
};
use parking_lot::Mutex;
use snap_core::{Error, Result, RgbaImage, t, tf};

use super::{Session, Video, shareable_content, start_stream};
use crate::WindowFrame;

/// A cursor-free, silent ScreenCaptureKit stream. Dropping the handle stops capture.
pub struct WindowStream {
    _session: Session,
    latest: Arc<Latest>,
    scale_factor: f32,
}

impl WindowStream {
    /// Start a stream for exactly this window and process, even when the window is covered.
    pub fn open(id: u64, pid: u32) -> Result<Self> {
        // The MCP server and its background watch threads have no AppKit event loop.
        objc2::rc::autoreleasepool(|_| Self::start(id, pid))
    }

    fn start(id: u64, pid: u32) -> Result<Self> {
        if !available!(macos = 14.0) {
            return Err(Error::unsupported(t("stream.unsupported")));
        }
        let content = shareable_content(false)?;
        // SAFETY: immutable SCK objects; the configuration is private until start_stream.
        let (filter, config, scale_factor) = unsafe {
            let window = content
                .windows()
                .iter()
                .find(|w| {
                    u64::from(w.windowID()) == id
                        && w.isOnScreen()
                        && w.owningApplication().is_some_and(|app| app.processID() as u32 == pid)
                })
                .ok_or_else(|| Error::NotFound(tf("capture.error.missing_window", &[("id", &id.to_string())])))?;
            let filter = SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window);
            let scale = filter.pointPixelScale();
            let size = filter.contentRect().size;
            let config = SCStreamConfiguration::new();
            config.setWidth((size.width * f64::from(scale)).round() as usize);
            config.setHeight((size.height * f64::from(scale)).round() as usize);
            config.setCaptureResolution(SCCaptureResolutionType::Best);
            config.setPixelFormat(kCVPixelFormatType_32BGRA);
            config.setColorSpaceName(kCGColorSpaceSRGB);
            config.setShouldBeOpaque(false);
            config.setIgnoreShadowsSingleWindow(true);
            config.setShowsCursor(false);
            config.setCapturesAudio(false);
            config.setMinimumFrameInterval(CMTime::new(1, 60));
            // One in the slot, at most one being read and two available to the compositor.
            config.setQueueDepth(4);
            (filter, config, scale)
        };
        let latest = Arc::new(Latest::default());
        let session = start_stream(&filter, &config, Video::Live(latest.clone()), None)?;
        Ok(Self { _session: session, latest, scale_factor })
    }

    /// False once the stream has been stopped or suspended by macOS.
    pub fn is_running(&self) -> bool {
        !self.latest.0.lock().stopped
    }

    /// Read the newest picture unless its sequence matches `previous`. Idle notifications
    /// leave both the last picture and its original presentation time intact.
    pub fn latest(&self, previous: Option<u64>) -> Result<Option<WindowFrame>> {
        if !CGPreflightScreenCaptureAccess() {
            return Err(Error::permission(t("record.error.screen_permission")));
        }
        let surface = self.latest.0.lock().surface.clone().ok_or_else(unavailable)?;
        if Some(surface.sequence) == previous {
            return Ok(None);
        }
        let image = to_rgba(&surface.pixels)?;
        if !self.is_running() {
            return Err(unavailable());
        }
        Ok(Some(WindowFrame { image, sequence: surface.sequence, displayed_at: surface.displayed_at, scale_factor: self.scale_factor }))
    }
}

fn unavailable() -> Error {
    Error::NotFound(t("stream.unavailable").into_owned())
}

#[derive(Clone)]
struct Surface {
    pixels: CFRetained<CVPixelBuffer>,
    displayed_at: Instant,
    sequence: u64,
}

// SAFETY: the retained buffer keeps its surface alive and is only locked for read-only access.
unsafe impl Send for Surface {}

#[derive(Default)]
struct State {
    surface: Option<Surface>,
    stopped: bool,
}

#[derive(Default)]
pub(super) struct Latest(Mutex<State>);

impl Latest {
    pub(super) fn invalidate(&self) {
        *self.0.lock() = State { surface: None, stopped: true };
    }

    pub(super) fn publish(&self, buffer: &CMSampleBuffer) -> bool {
        // SAFETY: SCK provides one sample attachment dictionary keyed by NSString
        // (toll-free bridged to CFString), and an immutable 32BGRA image on completed samples.
        unsafe {
            let Some(entries) = buffer.sample_attachments_array(false) else { return false };
            let entries = CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(entries);
            let Some(info) = entries.get(0) else { return false };
            let number = |key: &CFString| info.get(key)?.downcast::<CFNumber>().ok()?.as_i64();
            let Some(status) = number(SCStreamFrameInfoStatus.as_ref()) else { return false };
            match SCFrameStatus(status as isize) {
                SCFrameStatus::Complete => {}
                SCFrameStatus::Idle | SCFrameStatus::Started => return false,
                _ => {
                    self.invalidate();
                    return false;
                }
            }
            let Some(pixels) = buffer.image_buffer() else { return false };
            // DisplayTime uses mach absolute ticks. Include any time queued before this callback.
            let timestamp = number(SCStreamFrameInfoDisplayTime.as_ref())
                .filter(|&ticks| ticks > 0)
                .map_or_else(|| buffer.presentation_time_stamp(), |ticks| CMClock::make_host_time_from_system_units(ticks as u64));
            let stamp = timestamp.seconds();
            if !stamp.is_finite() || stamp <= 0.0 {
                return false;
            }
            let delay = CMClock::host_time_clock().time().seconds() - stamp;
            let Ok(age) = Duration::try_from_secs_f64(delay.max(0.0)) else { return false };
            let Some(displayed_at) = Instant::now().checked_sub(age) else { return false };
            let mut state = self.0.lock();
            if state.stopped {
                return false;
            }
            let sequence = state.surface.as_ref().map_or(1, |s| s.sequence + 1);
            state.surface = Some(Surface { pixels, displayed_at, sequence });
            true
        }
    }
}

fn to_rgba(pixels: &CVPixelBuffer) -> Result<RgbaImage> {
    // SAFETY: the retained, read-locked buffer contains height rows of at least width BGRA pixels.
    unsafe {
        let w = CVPixelBufferGetWidth(pixels);
        let h = CVPixelBufferGetHeight(pixels);
        let stride = CVPixelBufferGetBytesPerRow(pixels);
        if w == 0 || h == 0 || stride < w * 4 || CVPixelBufferGetPixelFormatType(pixels) != kCVPixelFormatType_32BGRA {
            return Err(unavailable());
        }
        if CVPixelBufferLockBaseAddress(pixels, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return Err(unavailable());
        }
        let base = CVPixelBufferGetBaseAddress(pixels).cast::<u8>();
        if base.is_null() {
            CVPixelBufferUnlockBaseAddress(pixels, CVPixelBufferLockFlags::ReadOnly);
            return Err(unavailable());
        }
        let mut image = RgbaImage::new(w as u32, h as u32);
        for (y, row) in image.chunks_exact_mut(w * 4).enumerate() {
            let source = std::slice::from_raw_parts(base.add(y * stride), w * 4);
            let out = row.as_chunks_mut::<4>().0;
            // Keep the colour permutation branchless. Opaque blocks need no unpremultiplication.
            for (&[b, g, r, a], dst) in source.as_chunks::<4>().0.iter().zip(&mut *out) {
                *dst = [r, g, b, a];
            }
            let (blocks, tail) = out.as_chunks_mut::<16>();
            for block in blocks {
                if block.iter().fold(255, |mask, px| mask & px[3]) != 255 {
                    block.iter_mut().for_each(straighten);
                }
            }
            tail.iter_mut().for_each(straighten);
        }
        CVPixelBufferUnlockBaseAddress(pixels, CVPixelBufferLockFlags::ReadOnly);
        Ok(image)
    }
}

fn straighten(px: &mut [u8; 4]) {
    let a = u32::from(px[3]);
    if a != 0 && a != 255 {
        for c in &mut px[..3] {
            *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
        }
    }
}
