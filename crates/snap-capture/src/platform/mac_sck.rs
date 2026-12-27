//! macOS capture: ScreenCaptureKit for pixels (`CGWindowListCreateImage` on macOS 12.3 and 13, which have no
//! ScreenCaptureKit screenshot call), the CoreGraphics window list for windows, and `snap_core::geom::PointLayout`
//! for every conversion between the points macOS works in and virtual-desktop pixels.
//!
//! Pixels always come out in sRGB: captures arrive in the display's colour profile (Color LCD, Display P3), while the
//! overlay and every encoder treat bytes as sRGB.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::Path,
    sync::Once,
    time::{Duration, Instant},
};

use block2::{DynBlock, RcBlock};
use objc2::{AllocAnyThread, MainThreadMarker, available, rc::Retained};
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBlendMode, CGColorSpace, CGContext, CGDisplayCopyDisplayMode, CGDisplayMode, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGMainDisplayID, CGRectMakeWithDictionaryRepresentation, CGRectNull, CGWindowID, CGWindowImageOption,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGColorSpaceSRGB, kCGMainMenuWindowLevel, kCGNormalWindowLevel, kCGNullWindowID,
    kCGPopUpMenuWindowLevel, kCGWindowAlpha, kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowName, kCGWindowNumber,
    kCGWindowOwnerName, kCGWindowOwnerPID, kCGWindowSharingState,
};
use objc2_foundation::{NSArray, NSError, NSNumber, ns_string};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCScreenshotConfiguration, SCScreenshotDynamicRange, SCScreenshotManager, SCScreenshotOutput,
    SCShareableContent, SCStreamConfiguration, SCWindow,
};
use parking_lot::Mutex;
use snap_core::{
    Error, Point, Rect, Result, RgbaImage,
    geom::{PointDisplay, PointLayout},
    t, tf,
};

use super::{CursorSprite, Grab, WindowGrab, mac};
use crate::{CaptureOptions, MonitorInfo, WindowInfo, blit, labels::permission_error};

/// `SCStreamErrorUserDeclined`: Screen Recording is not granted.
const USER_DECLINED: isize = -3801;
/// How long one ScreenCaptureKit request may take. A capture normally answers in tens of milliseconds.
const SCK_TIMEOUT: Duration = Duration::from_secs(5);
/// Display content is reused this long, so the monitors of one freeze and the frames of a scroll do not each pay
/// for a fresh content query (about 30 ms).
const CONTENT_TTL: Duration = Duration::from_secs(1);

/// System surfaces that are never useful capture targets, by owner name.
const SHELL_APPS: &[&str] =
    &["Window Server", "Dock", "SystemUIServer", "Control Center", "Notification Center", "Spotlight", "WindowManager"];

/// Processes that put up system prompts: UserNotificationCenter (the screen capture approval), CoreServicesUIAgent
/// (Gatekeeper and other consent prompts) and SecurityAgent (password prompts).
const ALERT_PROCESSES: &[&str] = &["UserNotificationCenter", "CoreServicesUIAgent", "SecurityAgent"];

pub(crate) fn init() {
    static SESSION: Once = Once::new();
    // Connects the process to the window server. A process that has not done that yet (the CLI, the MCP server)
    // trips an assertion inside SCScreenshotConfiguration.
    SESSION.call_once(|| {
        CGMainDisplayID();
    });
}

pub(crate) fn warm_up() {}

fn failed(reason: &str) -> Error {
    Error::Other(anyhow::anyhow!(tf("capture.sck.failed", &[("reason", reason)])))
}

fn timed_out() -> Error {
    Error::Other(anyhow::anyhow!(t("capture.sck.timeout").into_owned()))
}

fn ns_error(e: *mut NSError) -> Option<Error> {
    // SAFETY: ScreenCaptureKit passes either null or a valid NSError.
    let e = unsafe { e.as_ref() }?;
    if e.code() == USER_DECLINED {
        return Some(permission_error("capture.permission.screen_recording"));
    }
    Some(failed(&e.localizedDescription().to_string()))
}

/// What only AppKit knows about a display. NSScreen is main-thread only, so this is read whenever a capture call runs
/// on the main thread and kept for calls from other threads.
#[derive(Clone)]
struct ScreenInfo {
    id: u32,
    name: String,
    /// Area without the menu bar and the Dock: x, y, w, h in global points, top-left origin.
    visible: [f64; 4],
    hdr: bool,
    max_fps: f32,
}

static SCREENS: Mutex<Vec<ScreenInfo>> = Mutex::new(Vec::new());

fn screens() -> Vec<ScreenInfo> {
    let Some(mtm) = MainThreadMarker::new() else { return SCREENS.lock().clone() };
    let screens = NSScreen::screens(mtm);
    // AppKit frames grow upwards from the bottom of the main screen, which is listed first.
    let Some(main_height) = screens.firstObject().map(|s| s.frame().size.height) else { return Vec::new() };
    let fresh: Vec<ScreenInfo> = screens
        .iter()
        .filter_map(|s| {
            let id = s.deviceDescription().objectForKey(ns_string!("NSScreenNumber"))?.downcast::<NSNumber>().ok()?.unsignedIntValue();
            let v = s.visibleFrame();
            Some(ScreenInfo {
                id,
                name: s.localizedName().to_string(),
                visible: [v.origin.x, main_height - v.origin.y - v.size.height, v.size.width, v.size.height],
                hdr: s.maximumPotentialExtendedDynamicRangeColorComponentValue() > 1.0,
                max_fps: s.maximumFramesPerSecond() as f32,
            })
        })
        .collect();
    *SCREENS.lock() = fresh.clone();
    fresh
}

fn refresh_rate(id: u32) -> f32 {
    CGDisplayMode::refresh_rate(CGDisplayCopyDisplayMode(id).as_deref()) as f32
}

pub(crate) fn monitors() -> Result<Vec<MonitorInfo>> {
    let layout = PointLayout::current();
    if layout.displays.is_empty() {
        return Err(Error::NotFound("no monitors".into()));
    }
    let screens = screens();
    Ok(layout
        .displays
        .iter()
        .enumerate()
        .map(|(index, d)| {
            let screen = screens.iter().find(|s| s.id == d.id);
            // Built-in panels with a variable refresh rate report 0 for their display mode.
            let refresh = refresh_rate(d.id);
            MonitorInfo {
                index,
                id: d.id,
                name: screen.map(|s| s.name.clone()).unwrap_or_default(),
                rect: d.rect,
                work_area: screen
                    .and_then(|s| {
                        let [x, y, w, h] = s.visible;
                        d.rect_to_pixels(x, y, w, h).intersect(d.rect)
                    })
                    .unwrap_or(d.rect),
                scale_factor: d.scale as f32,
                is_primary: d.is_main,
                hdr: screen.is_some_and(|s| s.hdr),
                refresh_hz: if refresh > 0.0 { refresh } else { screen.map_or(0.0, |s| s.max_fps) },
            }
        })
        .collect())
}

/// A CoreGraphics snapshot. Titles, owner names and executable paths need only be read for the rows the caller uses.
struct CgWindow {
    id: u32,
    pid: u32,
    bounds: CGRect,
    row: CFRetained<CFDictionary<CFString, CFType>>,
}

impl CgWindow {
    fn number(&self, key: &CFString) -> Option<i64> {
        self.row.get(key)?.downcast::<CFNumber>().ok()?.as_i64()
    }

    fn text(&self, key: &CFString) -> String {
        self.row.get(key).and_then(|v| v.downcast::<CFString>().ok()).map(|s| s.to_string()).unwrap_or_default()
    }

    fn on_screen(&self) -> bool {
        // SAFETY: the key is a constant CoreGraphics string.
        self.row.get(unsafe { kCGWindowIsOnscreen }).and_then(|v| v.downcast::<CFBoolean>().ok()).is_some_and(|v| v.as_bool())
    }

    fn shared(&self) -> bool {
        // SAFETY: the key is a constant CoreGraphics string.
        self.number(unsafe { kCGWindowSharingState }) != Some(0)
    }

    fn alpha(&self) -> f64 {
        // SAFETY: the key is a constant CoreGraphics string.
        self.row.get(unsafe { kCGWindowAlpha }).and_then(|v| v.downcast::<CFNumber>().ok()?.as_f64()).unwrap_or(1.0)
    }

    fn owner(&self) -> String {
        // SAFETY: the key is a constant CoreGraphics string.
        self.text(unsafe { kCGWindowOwnerName })
    }

    /// Normal, floating and panel levels, and pop-up menus. Ignore windows that opted out of sharing.
    fn listed_owner(&self, explicit_target: bool) -> Option<String> {
        // SAFETY: the key is a constant CoreGraphics string.
        let level = self.number(unsafe { kCGWindowLayer }).unwrap_or(0) as i32;
        if !((kCGNormalWindowLevel..kCGMainMenuWindowLevel).contains(&level) || level == kCGPopUpMenuWindowLevel)
            || (!explicit_target && self.pid == std::process::id())
            || !self.shared()
            || self.alpha() <= 0.0
            || self.bounds.size.width < 1.0
            || self.bounds.size.height < 1.0
        {
            return None;
        }
        let owner = self.owner();
        (!SHELL_APPS.contains(&owner.as_str())).then_some(owner)
    }

    fn info(&self, layout: &PointLayout, z: u32, owner: String, app_id: Option<String>) -> WindowInfo {
        WindowInfo {
            id: u64::from(self.id),
            pid: self.pid,
            app_id,
            rect: pixel_rect(layout, self.bounds),
            // SAFETY: the key is a constant CoreGraphics string.
            title: self.text(unsafe { kCGWindowName }),
            app_name: owner,
            z,
            minimized: false,
            mapping: None,
        }
    }
}

/// The window list, front to back.
fn window_list(options: CGWindowListOption, relative_to: CGWindowID) -> impl Iterator<Item = CgWindow> {
    let list = CGWindowListCopyWindowInfo(options, relative_to).map(|list| {
        // SAFETY: the window list is an array of dictionaries keyed by strings.
        unsafe { CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(list) }
    });
    (0..list.as_ref().map_or(0, |l| l.len())).filter_map(move |i| {
        let row = list.as_ref()?.get(i)?;
        let number = |key: &CFString| row.get(key)?.downcast::<CFNumber>().ok()?.as_i64();
        // SAFETY: the keys are constant CoreGraphics strings.
        let (id, pid, bounds_dict) = unsafe {
            (number(kCGWindowNumber)? as u32, number(kCGWindowOwnerPID)? as u32, row.get(kCGWindowBounds)?.downcast::<CFDictionary>().ok()?)
        };
        let mut bounds = CGRect::ZERO;
        // SAFETY: a bounds dictionary as CoreGraphics writes it, and a valid out pointer.
        unsafe { CGRectMakeWithDictionaryRepresentation(Some(&bounds_dict), &mut bounds) }.then_some(())?;
        Some(CgWindow { id, pid, bounds, row })
    })
}

fn pixel_rect(layout: &PointLayout, r: CGRect) -> Rect {
    layout.rect_to_pixels(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

/// File name of a process's executable.
fn exe_name(pid: u32) -> Option<String> {
    mac::exe_path(pid).and_then(|p| Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()))
}

fn listed_windows() -> impl Iterator<Item = (usize, (CgWindow, String))> {
    window_list(CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements, kCGNullWindowID)
        .filter_map(|w| w.listed_owner(false).map(|owner| (w, owner)))
        .enumerate()
}

pub(crate) fn windows() -> Result<Vec<WindowInfo>> {
    let layout = PointLayout::current();
    let mut paths = HashMap::new();
    Ok(listed_windows()
        .map(|(z, (w, owner))| {
            let path = paths.entry(w.pid).or_insert_with(|| mac::exe_path(w.pid));
            w.info(&layout, z as u32, owner, path.clone())
        })
        .collect())
}

/// The active application. `activeApplication` is read live, while `frontmostApplication` is only refreshed by a
/// running main run loop, which the CLI and the MCP server do not have.
fn active_pid() -> Option<u32> {
    let workspace = NSWorkspace::sharedWorkspace();
    #[allow(deprecated)]
    let live = workspace
        .activeApplication()
        .and_then(|app| app.objectForKey(ns_string!("NSApplicationProcessIdentifier")))
        .and_then(|pid| pid.downcast::<NSNumber>().ok())
        .map(|pid| pid.intValue());
    let pid = live.or_else(|| workspace.frontmostApplication().map(|app| app.processIdentifier()))?;
    u32::try_from(pid).ok()
}

pub(crate) fn foreground_window() -> Option<WindowInfo> {
    let pid = active_pid()?;
    let (z, (w, owner)) = listed_windows().find(|(_, (w, _))| w.pid == pid)?;
    Some(w.info(&PointLayout::current(), z as u32, owner, mac::exe_path(pid)))
}

pub(crate) fn cursor_position() -> Point {
    mac::pointer().map_or(Point::default(), |(x, y)| PointLayout::current().to_pixels(x, y))
}

/// ScreenCaptureKit draws the real pointer into the capture when it is asked to (`showsCursor`).
pub(crate) fn cursor_sprite() -> Option<CursorSprite> {
    None
}

/// Draw `image` into an sRGB RGBA bitmap: CoreGraphics converts from the image's colour profile and swaps BGRA to RGBA
/// in the same pass. Translucent pixels (window corners, shadows) come back straight, not premultiplied.
fn to_rgba(image: &CGImage) -> Result<RgbaImage> {
    let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    if w == 0 || h == 0 {
        return Err(failed("empty image"));
    }
    let mut buf = vec![0u8; w * h * 4];
    // SAFETY: kCGColorSpaceSRGB is a constant CoreGraphics string.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: the buffer holds `h` rows of `w * 4` bytes and outlives the context, which is dropped right after drawing.
    let ctx = unsafe { CGBitmapContextCreate(buf.as_mut_ptr().cast(), w, h, 8, w * 4, srgb.as_deref(), info) }
        .ok_or_else(|| failed("no bitmap context"))?;
    CGContext::set_blend_mode(Some(&ctx), CGBlendMode::Copy);
    CGContext::draw_image(Some(&ctx), CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)), Some(image));
    drop(ctx);
    // Most of a Retina window is opaque. Check 16 pixels at a time so the compiler can vectorise the common case.
    fn straighten(px: &mut [u8; 4]) {
        let a = u32::from(px[3]);
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let (blocks, tail) = buf.as_chunks_mut::<4>().0.as_chunks_mut::<16>();
    for block in blocks {
        if block.iter().fold(255, |mask, px| mask & px[3]) != 255 {
            block.iter_mut().for_each(straighten);
        }
    }
    tail.iter_mut().for_each(straighten);
    RgbaImage::from_raw(w as u32, h as u32, buf).ok_or_else(|| failed("image size"))
}

/// Run one ScreenCaptureKit image request and wait for the result. The completion handler runs on a ScreenCaptureKit
/// queue, never on the calling thread, so waiting here does not deadlock, not even on the main thread.
fn sck_image(request: impl FnOnce(&DynBlock<dyn Fn(*mut CGImage, *mut NSError)>)) -> Result<RgbaImage> {
    let (tx, rx) = crossbeam_channel::bounded::<Result<RgbaImage>>(1);
    let handler = RcBlock::new(move |image: *mut CGImage, err: *mut NSError| {
        let result = match ns_error(err) {
            Some(e) => Err(e),
            // SAFETY: on success the image is valid for the duration of the call.
            None => unsafe { image.as_ref() }.map_or_else(|| Err(failed("no image")), to_rgba),
        };
        let _ = tx.send(result);
    });
    request(&handler);
    rx.recv_timeout(SCK_TIMEOUT).map_err(|_| timed_out())?
}

/// macOS 12.3 and 13 have no ScreenCaptureKit screenshot call; CoreGraphics' own still works there. It never draws the
/// pointer and cannot leave the desktop icons out.
#[allow(deprecated)]
fn legacy_image(bounds: CGRect, list: CGWindowListOption, window: CGWindowID, options: CGWindowImageOption) -> Result<RgbaImage> {
    let image = objc2_core_graphics::CGWindowListCreateImage(bounds, list, window, options | CGWindowImageOption::BestResolution)
        .ok_or_else(|| failed("no image"))?;
    to_rgba(&image)
}

fn shareable_content(desktop_windows: bool, on_screen_only: bool) -> Result<Retained<SCShareableContent>> {
    let (tx, rx) = crossbeam_channel::bounded::<Result<Retained<SCShareableContent>>>(1);
    let handler = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        let result = match ns_error(err) {
            Some(e) => Err(e),
            // SAFETY: on success ScreenCaptureKit passes a valid SCShareableContent.
            None => unsafe { Retained::retain(content) }.ok_or_else(|| failed("no shareable content")),
        };
        let _ = tx.send(result);
    });
    // SAFETY: ScreenCaptureKit copies the handler, which only sends on a channel.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            !desktop_windows,
            on_screen_only,
            &handler,
        );
    }
    rx.recv_timeout(SCK_TIMEOUT).map_err(|_| timed_out())?
}

/// Finder draws the desktop icons in a window of its own below every normal window.
fn is_desktop_icons(w: &SCWindow) -> bool {
    // SAFETY: reading immutable properties of a listed window.
    unsafe { w.windowLayer() < 0 && w.owningApplication().is_some_and(|app| app.bundleIdentifier().to_string() == "com.apple.finder") }
}

thread_local! {
    /// Recent display content with or without the desktop windows. ScreenCaptureKit objects stay on the thread that
    /// asked for them.
    static DISPLAY_CONTENT: RefCell<Option<(Instant, bool, Retained<SCShareableContent>)>> = const { RefCell::new(None) };
}

/// A filter for one whole display, without Finder's desktop icons when `hide_icons`.
fn display_filter(id: u32, hide_icons: bool) -> Result<Retained<SCContentFilter>> {
    let build = |c: &SCShareableContent| {
        // SAFETY: reading immutable properties of ScreenCaptureKit objects, and creating a filter from them.
        unsafe {
            let display = c.displays().iter().find(|d| d.displayID() == id)?;
            let excluded: Vec<Retained<SCWindow>> =
                if hide_icons { c.windows().iter().filter(|w| is_desktop_icons(w)).collect() } else { Vec::new() };
            Some(SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::from_retained_slice(&excluded),
            ))
        }
    };
    let cached = DISPLAY_CONTENT.with_borrow(|slot| {
        slot.as_ref().filter(|(at, icons, _)| *icons == hide_icons && at.elapsed() < CONTENT_TTL).and_then(|(_, _, c)| build(c))
    });
    if let Some(filter) = cached {
        return Ok(filter);
    }
    let content = shareable_content(hide_icons, true)?;
    let filter = build(&content).ok_or_else(|| Error::NotFound(format!("display {id}")))?;
    DISPLAY_CONTENT.set(Some((Instant::now(), hide_icons, content)));
    Ok(filter)
}

/// Settings every filter capture shares: exact pixel size, sRGB, and the pointer only when asked for (it defaults to on).
fn stream_config(width: usize, height: usize, cursor: bool) -> Retained<SCStreamConfiguration> {
    // SAFETY: setters on a fresh configuration; kCGColorSpaceSRGB is a constant CoreGraphics string.
    unsafe {
        let c = SCStreamConfiguration::new();
        c.setWidth(width);
        c.setHeight(height);
        c.setShowsCursor(cursor);
        c.setColorSpaceName(kCGColorSpaceSRGB);
        c.setCaptureResolution(SCCaptureResolutionType::Best);
        c
    }
}

pub(crate) fn grab_monitor(m: &MonitorInfo, region: Rect, o: &CaptureOptions) -> Result<Grab> {
    mac::check_capture_access()?;
    let layout = PointLayout::current();
    let d = layout.displays.iter().find(|d| d.id == m.id).ok_or_else(|| Error::NotFound(format!("monitor {}", m.id)))?;
    let s = d.scale;
    // Capture whole points around the region (half a point at 2x would be resampled), then cut the region out.
    let local = region.relative_to(m.rect.origin());
    let (x0, y0) = ((f64::from(local.x) / s).floor(), (f64::from(local.y) / s).floor());
    let (x1, y1) = ((f64::from(local.right()) / s).ceil(), (f64::from(local.bottom()) / s).ceil());
    let size = CGSize::new(x1 - x0, y1 - y0);
    let global = CGRect::new(CGPoint::new(d.origin.0 + x0, d.origin.1 + y0), size);
    let full = if !available!(macos = 14.0) {
        legacy_image(global, CGWindowListOption::OptionOnScreenOnly, kCGNullWindowID, CGWindowImageOption::Default)?
    } else if available!(macos = 15.2) && !o.include_cursor && !o.hide_desktop_icons {
        // The fastest call (about 15 ms for a whole display), but it never draws the pointer and cannot leave a
        // window out.
        // SAFETY: a plain request; the handler outlives it.
        sck_image(|h| unsafe { SCScreenshotManager::captureImageInRect_completionHandler(global, Some(h)) })?
    } else {
        let filter = display_filter(d.id, o.hide_desktop_icons)?;
        let config = stream_config((size.width * s).round() as usize, (size.height * s).round() as usize, o.include_cursor);
        // SAFETY: setters on a fresh configuration, then a plain request; the handler outlives it.
        unsafe {
            config.setSourceRect(CGRect::new(CGPoint::new(x0, y0), size));
            config.setShouldBeOpaque(true);
            sck_image(|h| SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &config, Some(h)))?
        }
    };
    let offset = Point::new(local.x - (x0 * s).round() as i32, local.y - (y0 * s).round() as i32);
    let image = if offset == Point::default() && full.dimensions() == (region.w, region.h) {
        full
    } else {
        let mut out = RgbaImage::new(region.w, region.h);
        blit::copy(&full, Rect::new(offset.x, offset.y, region.w, region.h), &mut out, Point::default());
        out
    };
    Ok(Grab { image, tone_mapped: m.hdr })
}

/// A window without its shadow, at its full pixel size, also when other windows cover it (macOS 14 to 25, and later
/// ones when no shadow is wanted).
fn window_image(filter: &SCContentFilter, scale: f32, cursor: bool) -> Result<RgbaImage> {
    // SAFETY: reading the filter's geometry, setters on a fresh configuration, then a plain request.
    unsafe {
        let r = filter.contentRect();
        let s = f64::from(scale);
        // With the shadow on, this size would squeeze window and shadow together, so the shadow stays off here and
        // the synthetic one is added later when asked for.
        let config = stream_config((r.size.width * s).round() as usize, (r.size.height * s).round() as usize, cursor);
        config.setIgnoreShadowsSingleWindow(true);
        config.setShouldBeOpaque(false);
        if available!(macos = 14.2) {
            config.setIncludeChildWindows(true);
        }
        sck_image(|h| SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(filter, &config, Some(h)))
    }
}

/// A window with the system's own drop shadow, sized by the system (macOS 26 and later), like Cmd-Shift-4 then Space.
fn window_screenshot(filter: &SCContentFilter, cursor: bool) -> Result<RgbaImage> {
    let (tx, rx) = crossbeam_channel::bounded::<Result<RgbaImage>>(1);
    let handler = RcBlock::new(move |output: *mut SCScreenshotOutput, err: *mut NSError| {
        let result = match ns_error(err) {
            Some(e) => Err(e),
            // SAFETY: on success the output is valid for the duration of the call.
            None => unsafe { output.as_ref().and_then(|o| o.sdrImage()) }.map_or_else(|| Err(failed("no image")), |img| to_rgba(&img)),
        };
        let _ = tx.send(result);
    });
    // SAFETY: setters on a fresh configuration, then a plain request; the handler only sends on a channel.
    unsafe {
        let config = SCScreenshotConfiguration::new();
        config.setShowsCursor(cursor);
        config.setIgnoreShadows(false);
        config.setIncludeChildWindows(true);
        config.setDynamicRange(SCScreenshotDynamicRange::SDR);
        SCScreenshotManager::captureScreenshotWithFilter_configuration_completionHandler(filter, &config, Some(&handler));
    }
    rx.recv_timeout(SCK_TIMEOUT).map_err(|_| timed_out())?
}

/// ScreenCaptureKit has no public SCWindow constructor by id. Keep just the last requested handle on the
/// requesting thread, never the pixels, and validate it against a fresh CoreGraphics snapshot on every shot.
struct WindowHandle {
    acquired: Instant,
    id: u32,
    pid: u32,
    bounds: CGRect,
    display: Option<PointDisplay>,
    window: Retained<SCWindow>,
}

thread_local! {
    static LAST_WINDOW: RefCell<Option<WindowHandle>> = const { RefCell::new(None) };
}

fn window_handle(target: &CgWindow, display: Option<PointDisplay>, agent: bool) -> Result<WindowHandle> {
    let visible = agent && target.on_screen();
    if visible
        && let Some(previous) = LAST_WINDOW.take()
        && previous.acquired.elapsed() < Duration::from_secs(30)
        && previous.id == target.id
        && previous.pid == target.pid
        && previous.bounds == target.bounds
        && previous.display == display
    {
        return Ok(previous);
    }
    let find = |on_screen_only| -> Result<_> {
        let content = shareable_content(false, on_screen_only)?;
        // SAFETY: immutable properties of listed windows and their owning applications.
        Ok(unsafe {
            content.windows().iter().find(|w| {
                w.windowID() == target.id && (!agent || w.owningApplication().is_none_or(|app| app.processID() as u32 == target.pid))
            })
        })
    };
    // A covered or Stage Manager window can disagree with the CoreGraphics on-screen flag.
    let mut window = find(visible)?;
    if visible && window.is_none() {
        window = find(false)?;
    }
    let window = window.ok_or_else(|| crate::labels::missing_window(u64::from(target.id)))?;
    Ok(WindowHandle { acquired: Instant::now(), id: target.id, pid: target.pid, bounds: target.bounds, display, window })
}

fn cg_window_by_id(id: u64) -> Result<CgWindow> {
    let not_found = || crate::labels::missing_window(id);
    let window_id = CGWindowID::try_from(id).map_err(|_| not_found())?;
    window_list(CGWindowListOption::OptionIncludingWindow, window_id).find(|w| w.id == window_id).ok_or_else(not_found)
}

pub(crate) fn grab_window(id: u64, o: &CaptureOptions) -> Result<WindowGrab> {
    mac::check_capture_access()?;
    let target = cg_window_by_id(id)?;
    capture_target(&target, &PointLayout::current(), o, false).map(|(grab, _)| grab)
}

pub(crate) fn grab_window_for_agent(id: u64, o: &CaptureOptions) -> Result<(WindowGrab, Option<WindowInfo>, f32)> {
    // The stdio server can live for hours without an AppKit event loop to drain autoreleased framework objects.
    let result = objc2::rc::autoreleasepool(|_| agent_snapshot(id, o));
    if result.is_err() {
        LAST_WINDOW.set(None);
    }
    result
}

fn agent_snapshot(id: u64, o: &CaptureOptions) -> Result<(WindowGrab, Option<WindowInfo>, f32)> {
    mac::check_capture_access()?;
    let target = cg_window_by_id(id)?;
    if !target.shared() || !target.on_screen() {
        return Err(crate::labels::missing_window(id));
    }
    let layout = PointLayout::current();
    let (grab, scale) = capture_target(&target, &layout, o, true)?;

    let info = current_window_info(id, &layout, Some(&target))?.ok_or_else(|| crate::labels::missing_window(id))?;
    Ok((grab, Some(info), scale))
}

pub(crate) fn window_by_id(id: u64) -> Result<WindowInfo> {
    current_window_info(id, &PointLayout::current(), None)?.ok_or_else(|| crate::labels::missing_window(id))
}

/// Count listed windows above the target for the same z as list_windows. For a capture, recheck that the
/// owner and geometry still match the frame we will return.
fn current_window_info(id: u64, layout: &PointLayout, expected: Option<&CgWindow>) -> Result<Option<WindowInfo>> {
    let window_id = CGWindowID::try_from(id).map_err(|_| crate::labels::missing_window(id))?;
    let mut options = CGWindowListOption::OptionIncludingWindow;
    let visible = expected.is_none_or(CgWindow::on_screen);
    if visible {
        options |= CGWindowListOption::OptionOnScreenAboveWindow | CGWindowListOption::ExcludeDesktopElements;
    }
    let mut z = 0;
    for w in window_list(options, window_id) {
        // An explicitly requested ID can belong to the app relaying a host's request.
        // Ordinary enumeration and the z-order count must still omit our own windows.
        let owner = w.listed_owner(w.id == window_id);
        if w.id == window_id {
            if expected.is_some_and(|target| w.pid != target.pid) || !w.shared() {
                return Err(crate::labels::missing_window(id));
            }
            if expected.is_some_and(|target| w.bounds != target.bounds) {
                return Err(Error::Other(anyhow::anyhow!(t("capture.error.window_changed").into_owned())));
            }
            return Ok(owner.filter(|_| visible && w.on_screen()).map(|name| w.info(layout, z, name, mac::exe_path(w.pid))));
        }
        z += u32::from(owner.is_some());
    }
    Err(crate::labels::missing_window(id))
}

fn capture_target(target: &CgWindow, layout: &PointLayout, o: &CaptureOptions, agent: bool) -> Result<(WindowGrab, f32)> {
    let window_id = target.id;
    let bounds = target.bounds;
    let frame = pixel_rect(layout, bounds);
    let display = layout.display_at_points(bounds.origin.x + bounds.size.width / 2.0, bounds.origin.y + bounds.size.height / 2.0);
    let mut scale = display.map_or(1.0, |d| d.scale as f32);

    let (image, shadow) = if !available!(macos = 14.0) {
        // SAFETY: CGRectNull is a constant; with it the image is exactly the window's own bounds.
        let everything = unsafe { CGRectNull };
        (legacy_image(everything, CGWindowListOption::OptionIncludingWindow, window_id, CGWindowImageOption::BoundsIgnoreFraming)?, false)
    } else {
        let handle = window_handle(target, display.copied(), agent)?;
        // SAFETY: an immutable SCWindow from the system, retained through the screenshot.
        let filter = unsafe { SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &handle.window) };
        // SAFETY: immutable property on macOS 14+. A window straddling displays can retain its original backing scale.
        scale = unsafe { filter.pointPixelScale() };
        let result = if o.window_shadow && available!(macos = 26.0) {
            (window_screenshot(&filter, o.include_cursor)?, true)
        } else {
            (window_image(&filter, scale, o.include_cursor)?, false)
        };
        if agent && target.on_screen() {
            LAST_WINDOW.set(Some(handle));
        }
        result
    };
    // The image decides the size: ScreenCaptureKit's window bounds can be taller than the window list's. The system
    // shadow is symmetric sideways but deeper below the window than above it (more so for the key window), so the top
    // margin is measured, not halved.
    let (dx, dy) = if shadow { shadow_offset(&image, frame) } else { (0, 0) };
    let screen_rect = Rect::new(frame.x - dx, frame.y - dy, image.width(), image.height());
    // Window jobs normally run off the main thread. Reuse the app's last HDR flags even when the headless
    // server is on its main thread, without starting AppKit just to read monitor names and refresh rates.
    let tone_mapped = display.is_some_and(|d| {
        if agent { SCREENS.lock().iter().any(|s| s.id == d.id && s.hdr) } else { screens().iter().any(|s| s.id == d.id && s.hdr) }
    });
    Ok((WindowGrab { image, screen_rect, tone_mapped, shadow }, scale))
}

/// Where the window body sits inside a capture with the system shadow: centred sideways, and vertically from the first
/// fully opaque row down the middle, trusted only when the opaque run is the window's height (a translucent window
/// falls back to a centred margin).
fn shadow_offset(image: &RgbaImage, frame: Rect) -> (i32, i32) {
    let (iw, ih) = image.dimensions();
    let (mx, my) = (iw.saturating_sub(frame.w), ih.saturating_sub(frame.h));
    let opaque = |y: &u32| iw > 0 && image.get_pixel(iw / 2, *y)[3] == 255;
    let dy = match ((0..ih).find(opaque), (0..ih).rev().find(opaque)) {
        // One pixel of slack for rounding at fractional scales.
        (Some(top), Some(bottom)) if (bottom + 1 - top).abs_diff(frame.h) <= 1 && top <= my => top,
        _ => my / 2,
    };
    ((mx / 2) as i32, dy as i32)
}

/// Whether a system prompt window is on screen: the screen capture approval, a Gatekeeper or a password prompt.
pub(crate) fn system_alert_on_screen() -> bool {
    window_list(CGWindowListOption::OptionOnScreenOnly, kCGNullWindowID).any(|w| {
        w.alpha() > 0.0
            && w.bounds.size.width > 1.0
            && w.bounds.size.height > 1.0
            // The owner name is the process name; the executable's file name also holds where a name is localised.
            && (ALERT_PROCESSES.contains(&w.owner().as_str()) || exe_name(w.pid).is_some_and(|n| ALERT_PROCESSES.contains(&n.as_str())))
    })
}

/// A throwaway capture of a few pixels of the main display, so that macOS asks its "bypass the private window picker"
/// question now, while nothing covers the prompt. Skipped without the Screen Recording grant, which only an explicit
/// user action may request.
pub(crate) fn prime_capture_consent() {
    if mac::check_capture_access().is_err() {
        return;
    }
    let Some(main) = monitors().ok().and_then(|ms| ms.into_iter().find(|m| m.is_primary)) else { return };
    let corner = Rect::new(main.rect.x, main.rect.y, 2, 2);
    if let Err(e) = grab_monitor(&main, corner, &CaptureOptions::default()) {
        tracing::debug!("consent capture: {e}");
    }
}
