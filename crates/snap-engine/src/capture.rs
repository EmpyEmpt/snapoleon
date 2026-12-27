//! Non-interactive capture: turns a [`CaptureRequest`] into a [`Capture`].

use std::{path::Path, time::Duration};

use snap_capture::{CaptureOptions, WindowInfo};
use snap_core::{Capture, CaptureContext, CaptureKind, Error, Result, RgbaImage, Settings, t, tf};

use crate::{CaptureRequest, Engine};

/// Time the shell needs to repaint after the desktop icons are hidden.
const ICONS_SETTLE: Duration = Duration::from_millis(120);

pub(crate) fn capture(engine: &Engine, req: &CaptureRequest) -> Result<Capture> {
    let settings = engine.settings();
    let opts = CaptureOptions::from(&settings.capture);
    match req {
        CaptureRequest::Clipboard => {
            let img =
                snap_platform::clipboard::get_image().ok_or_else(|| Error::NotFound(t("engine.error.clipboard_empty").into_owned()))?;
            Ok(Capture::from_image(CaptureKind::Clipboard, img))
        }
        CaptureRequest::File(path) => {
            let img = snap_image::encode::load(path)?;
            let mut cap = Capture::from_image(CaptureKind::File, img);
            cap.context.window_title = path.file_name().map(|n| n.to_string_lossy().into_owned());
            Ok(cap)
        }
        CaptureRequest::Window(id) => {
            let id = match id {
                Some(id) => *id,
                None => {
                    snap_capture::foreground_window()
                        .ok_or_else(|| Error::NotFound(t("engine.error.no_foreground_window").into_owned()))?
                        .id
                }
            };
            snap_capture::capture_window(id, &opts)
        }
        CaptureRequest::WindowTitled(title) => snap_capture::capture_window(find_window(title)?.id, &opts),
        CaptureRequest::ElementAtCursor => element_at_cursor(&opts),
        CaptureRequest::Monitor(i) => on_desktop(&settings, || snap_capture::capture_monitor(*i, &opts)),
        CaptureRequest::ActiveMonitor => on_desktop(&settings, || snap_capture::capture_monitor(monitor_under_cursor()?, &opts)),
        CaptureRequest::AllMonitors => on_desktop(&settings, || snap_capture::capture_all(&opts)),
        CaptureRequest::Rect(r) => on_desktop(&settings, || snap_capture::capture_rect(*r, &opts)),
        CaptureRequest::LastRegion => {
            let r = settings.capture.last_region.ok_or_else(|| Error::NotFound(t("engine.error.no_last_region").into_owned()))?;
            on_desktop(&settings, || snap_capture::capture_rect(r, &opts))
        }
    }
}

/// Observations bypass the user's capture preferences, including the guard that hides desktop icons on Windows.
pub(crate) fn observe(req: &CaptureRequest) -> Result<Capture> {
    let opts = CaptureOptions::default();
    match req {
        CaptureRequest::Window(Some(id)) => snap_capture::capture_window_for_agent(*id, &opts),
        CaptureRequest::WindowTitled(title) => {
            let target = crate::agent::resolve_window(title)?;
            let cap = snap_capture::capture_window_for_agent(target.id, &opts)?;
            if cap.window.as_ref().is_none_or(|w| w.id != target.id || w.pid != target.pid) {
                return Err(Error::NotFound(tf("capture.error.missing_window", &[("id", &target.id.to_string())])));
            }
            Ok(cap)
        }
        CaptureRequest::Monitor(index) => snap_capture::capture_monitor(*index, &opts),
        CaptureRequest::AllMonitors => snap_capture::capture_all(&opts),
        CaptureRequest::Rect(rect) => snap_capture::capture_rect(*rect, &opts),
        _ => Err(Error::invalid(t("quiet.target"))),
    }
}

/// Hide the desktop icons on screen when the user asked for that (Windows), and wait for the shell to repaint. They
/// come back when the guard is dropped. Every way of looking at the desktop takes this first. `None` on macOS, where
/// the captures leave Finder's icons out themselves (`CaptureOptions::hide_desktop_icons`).
pub fn icons_hidden(settings: &Settings) -> Option<snap_capture::DesktopIconsGuard> {
    if !settings.capture.hide_desktop_icons {
        return None;
    }
    let icons = snap_capture::hide_desktop_icons();
    if icons.is_some() {
        std::thread::sleep(ICONS_SETTLE);
    }
    icons
}

/// A saved capture and its pixels per point, for the clipboard: the density the file records, else the scale of the
/// monitor it was taken on (`monitor`, the history entry's `context.monitor_name`) while that monitor is connected,
/// else 1. Saved files carry no density of their own, and history does not keep the scale.
pub fn load_saved_image(file: &Path, monitor: Option<&str>) -> Result<(RgbaImage, f32)> {
    let (image, density) = snap_image::encode::load_with_scale(file)?;
    let scale = density.or_else(|| {
        let name = monitor?;
        snap_capture::monitors().ok()?.into_iter().find(|m| m.name == name).map(|m| m.scale_factor)
    });
    Ok((image, scale.unwrap_or(1.0)))
}

/// Grab pixels straight off the desktop, with the icons out of the way when the user asked for that.
pub(crate) fn on_desktop(settings: &Settings, grab: impl FnOnce() -> Result<Capture>) -> Result<Capture> {
    let _icons = icons_hidden(settings);
    grab()
}

/// Index of the monitor containing the cursor, or the primary one.
fn monitor_under_cursor() -> Result<usize> {
    let monitors = snap_capture::monitors()?;
    let cursor = snap_capture::cursor_position();
    monitors
        .iter()
        .find(|m| m.rect.contains(cursor))
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or(monitors.first())
        .map(|m| m.index)
        .ok_or_else(|| Error::NotFound(t("engine.error.no_monitor").into_owned()))
}

/// First window whose title (then app name) contains `title`, preferring windows that are not minimised.
pub(crate) fn find_window(title: &str) -> Result<WindowInfo> {
    // An empty substring would silently select the first window on the desktop.
    if title.trim().is_empty() {
        return Err(Error::invalid(t("engine.error.empty_window_name")));
    }
    let needle = title.to_lowercase();
    let windows = snap_capture::windows()?;
    let pick =
        |keep: &dyn Fn(&WindowInfo) -> bool| windows.iter().find(|w| keep(w) && !w.minimized).or_else(|| windows.iter().find(|w| keep(w)));
    pick(&|w| w.title.to_lowercase().contains(&needle))
        .or_else(|| pick(&|w| w.app_name.to_lowercase().contains(&needle)))
        .cloned()
        .ok_or_else(|| Error::NotFound(tf("engine.error.no_window", &[("title", title)])))
}

/// The smallest accessibility element under the cursor.
fn element_at_cursor(opts: &CaptureOptions) -> Result<Capture> {
    let at = snap_capture::cursor_position();
    let elements = snap_capture::elements_at(at)?;
    let element =
        elements.into_iter().find(|e| !e.rect.is_empty()).ok_or_else(|| Error::NotFound(t("engine.error.no_element").into_owned()))?;
    let mut cap = snap_capture::capture_rect(element.rect, opts)?;
    cap.kind = CaptureKind::Element;
    let monitor_name = cap.context.monitor_name.take();
    cap.context = CaptureContext { element: Some(element.name).filter(|n| !n.is_empty()), monitor_name, ..snap_capture::context_at(at) };
    Ok(cap)
}
