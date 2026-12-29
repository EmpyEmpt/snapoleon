//! Linux extras next to the xcap backend: pointer, input injection through XTest, and accessibility elements
//! and browser addresses through AT-SPI.

use std::{thread, time::Duration};

use snap_core::{Error, Point, Rect, Result, RgbaImage};
use xcb::{Connection, x, xtest};

mod atspi;

pub use atspi::{browser_url, elements_at};

const MOTION_NOTIFY: u8 = 6;
const BUTTON_PRESS: u8 = 4;
const BUTTON_RELEASE: u8 = 5;
const WHEEL_UP: u8 = 4;
const WHEEL_DOWN: u8 = 5;

fn connect() -> Result<(Connection, x::Window)> {
    let (conn, index) = Connection::connect(None).map_err(|e| Error::Other(anyhow::anyhow!("X11 connection: {e}")))?;
    let root = conn.get_setup().roots().nth(index as usize).map(|s| s.root()).ok_or_else(|| Error::NotFound("X11 screen".into()))?;
    Ok((conn, root))
}

/// xcap only tries COMPOUND_TEXT for WM_NAME when _NET_WM_NAME is missing.
/// Batch the remaining lookups on one connection, leaving modern titles alone.
pub(super) fn fill_missing_titles(windows: &mut [crate::WindowInfo]) {
    let mut missing = windows.iter_mut().filter(|w| w.title.chars().all(|c| c == '\0' || c.is_whitespace())).peekable();
    if missing.peek().is_none() {
        return;
    }
    let Ok((conn, _)) = connect() else { return };
    let utf8 = conn.send_request(&x::InternAtom { only_if_exists: true, name: b"UTF8_STRING" });
    let mut pending = Vec::new();
    for w in missing {
        w.title.clear();
        let Ok(id) = u32::try_from(w.id) else { continue };
        let cookie = conn.send_request(&x::GetProperty {
            delete: false,
            window: xcb::XidNew::new(id),
            property: x::ATOM_WM_NAME,
            r#type: x::ATOM_ANY,
            long_offset: 0,
            long_length: 1024,
        });
        pending.push((w, cookie));
    }
    let utf8 = conn.wait_for_reply(utf8).ok().map(|reply| reply.atom());
    for (w, cookie) in pending {
        let Ok(reply) = conn.wait_for_reply(cookie) else { continue };
        if reply.format() != 8 || reply.r#type() == x::ATOM_NONE {
            continue;
        }
        let bytes = reply.value::<u8>().split(|&b| b == 0).next().unwrap_or_default();
        let title = if reply.r#type() == x::ATOM_STRING {
            xcb::Lat1Str::from_bytes(bytes).to_utf8().into_owned()
        } else if Some(reply.r#type()) == utf8 {
            let Ok(text) = std::str::from_utf8(bytes) else { continue };
            text.to_owned()
        } else {
            continue;
        };
        if !title.trim().is_empty() {
            w.title = title;
        }
    }
}

/// Pointer position in root-window pixels. `None` without an X server (pure Wayland).
pub fn pointer() -> Option<(f64, f64)> {
    let (conn, root) = connect().ok()?;
    let reply = conn.wait_for_reply(conn.send_request(&x::QueryPointer { window: root })).ok()?;
    Some((reply.root_x() as f64, reply.root_y() as f64))
}

/// Read a window by X11 id straight off the server, without needing window-manager (EWMH) support.
/// Returns the pixels and the window's position on the root.
pub fn window_by_id(id: u64) -> Result<(RgbaImage, Rect)> {
    let x_err = |e: xcb::Error| Error::Other(anyhow::anyhow!("X11: {e}"));
    let id = u32::try_from(id).map_err(|_| Error::invalid("window id"))?;
    let window: x::Window = xcb::XidNew::new(id);
    let (conn, root) = connect()?;
    let geometry = conn.wait_for_reply(conn.send_request(&x::GetGeometry { drawable: x::Drawable::Window(window) })).map_err(x_err)?;
    let origin = conn
        .wait_for_reply(conn.send_request(&x::TranslateCoordinates { src_window: window, dst_window: root, src_x: 0, src_y: 0 }))
        .map_err(x_err)?;
    let (w, h) = (geometry.width() as u32, geometry.height() as u32);
    let reply = conn
        .wait_for_reply(conn.send_request(&x::GetImage {
            format: x::ImageFormat::ZPixmap,
            drawable: x::Drawable::Window(window),
            x: 0,
            y: 0,
            width: geometry.width(),
            height: geometry.height(),
            plane_mask: u32::MAX,
        }))
        .map_err(x_err)?;
    let bgrx = reply.data();
    if bgrx.len() < w as usize * h as usize * 4 {
        return Err(Error::unsupported(format!("{}-bit X11 visuals", reply.depth())));
    }
    let mut rgba = Vec::with_capacity(bgrx.len());
    for px in bgrx.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    let image = RgbaImage::from_raw(w, h, rgba).ok_or_else(|| Error::invalid("X11 image size"))?;
    Ok((image, Rect::new(origin.dst_x() as i32, origin.dst_y() as i32, w, h)))
}

pub fn exe_path(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned())
}

/// Linux desktops have no common icon layer to hide, so no guard is ever created.
pub enum IconsGuard {}

pub fn hide_desktop_icons() -> Option<IconsGuard> {
    None
}

/// Wheel scrolling through the XTest extension (X11 and XWayland only).
pub fn scroll_at(p: Point, notches: i32) -> Result<()> {
    if notches == 0 {
        return Ok(());
    }
    let (conn, root) = connect().map_err(|_| Error::unsupported("scrolling needs an X11 display"))?;
    let fake = |kind: u8, detail: u8, x: i16, y: i16| {
        conn.send_and_check_request(&xtest::FakeInput { r#type: kind, detail, time: 0, root, root_x: x, root_y: y, deviceid: 0 })
            .map_err(|e| Error::Other(anyhow::anyhow!("XTest: {e}")))
    };
    fake(MOTION_NOTIFY, 0, p.x as i16, p.y as i16)?;
    thread::sleep(Duration::from_millis(10));
    let button = if notches > 0 { WHEEL_DOWN } else { WHEEL_UP };
    for _ in 0..notches.unsigned_abs() {
        fake(BUTTON_PRESS, button, 0, 0)?;
        fake(BUTTON_RELEASE, button, 0, 0)?;
    }
    conn.flush().map_err(|e| Error::Other(anyhow::anyhow!("X11 flush: {e}")))
}
