//! Top-level window enumeration.

use std::{ffi::c_void, mem};

use snap_core::{Point, Rect, Result};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow},
        },
        UI::{
            HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                EnumChildWindows, EnumWindows, GA_ROOT, GUITHREADINFO, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW,
                GetForegroundWindow, GetGUIThreadInfo, GetParent, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
                GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, WINDOWPLACEMENT, WS_EX_APPWINDOW,
                WS_EX_TOOLWINDOW,
            },
        },
    },
    core::BOOL,
};

use super::{monitors::virtual_bounds, os_err, process, rect_of};
use crate::{WindowInfo, WindowMapping};

/// Shell and desktop windows that are visible but never meaningful capture targets.
const SHELL_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "NotifyIconOverflowWindow"];

pub fn hwnd_from_id(id: u64) -> HWND {
    HWND(id as usize as *mut c_void)
}

pub fn id_of(h: HWND) -> u64 {
    h.0 as usize as u64
}

pub fn is_minimized(h: HWND) -> bool {
    unsafe { IsIconic(h) }.as_bool()
}

/// The visible frame (DWM extended frame bounds, i.e. without the invisible resize borders).
pub fn visible_frame(h: HWND) -> Option<Rect> {
    if !unsafe { IsWindow(Some(h)) }.as_bool() {
        return None;
    }
    if is_minimized(h) {
        let mut wp = WINDOWPLACEMENT { length: mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        return unsafe { GetWindowPlacement(h, &mut wp) }.ok().map(|_| rect_of(wp.rcNormalPosition));
    }
    let mut r = RECT::default();
    let ok =
        unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut c_void, mem::size_of::<RECT>() as u32) }
            .is_ok();
    if !ok {
        unsafe { GetWindowRect(h, &mut r) }.ok()?;
    }
    Some(rect_of(r))
}

pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

pub(super) fn is_cloaked(h: HWND) -> bool {
    let mut cloaked = 0u32;
    let ok = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, mem::size_of::<u32>() as u32) };
    ok.is_ok() && cloaked != 0
}

/// UWP windows are hosted by `ApplicationFrameHost`; the real app owns the `CoreWindow` child.
fn hosted_app_pid(h: HWND, host_pid: u32) -> u32 {
    struct Search {
        host_pid: u32,
        found: u32,
    }
    unsafe extern "system" fn visit(child: HWND, data: LPARAM) -> BOOL {
        let s = unsafe { &mut *(data.0 as *mut Search) };
        let pid = pid_of(child);
        if pid != s.host_pid && class_name(child) == "Windows.UI.Core.CoreWindow" {
            s.found = pid;
            return false.into();
        }
        true.into()
    }
    let mut s = Search { host_pid, found: 0 };
    let _ = unsafe { EnumChildWindows(Some(h), Some(visit), LPARAM(&mut s as *mut _ as isize)) };
    if s.found != 0 { s.found } else { host_pid }
}

unsafe extern "system" fn collect(h: HWND, data: LPARAM) -> BOOL {
    unsafe { &mut *(data.0 as *mut Vec<HWND>) }.push(h);
    true.into()
}

/// A native popup menu can have no GW_OWNER. The thread running its menu loop
/// knows which window owns the menu, even if another application has focus.
fn owner(h: HWND, class: &str) -> Option<HWND> {
    let owner = unsafe { GetWindow(h, GW_OWNER) }.ok();
    if owner.is_some() || class != "#32768" {
        return owner;
    }
    let thread = unsafe { GetWindowThreadProcessId(h, None) };
    if thread == 0 {
        return None;
    }
    let mut info = GUITHREADINFO { cbSize: mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(thread, &mut info) }.ok()?;
    (!info.hwndMenuOwner.is_invalid() && info.hwndMenuOwner != h).then_some(info.hwndMenuOwner)
}

fn top_level(h: HWND) -> Option<HWND> {
    let root = unsafe { GetAncestor(h, GA_ROOT) };
    (!root.is_invalid()).then_some(root)
}

/// GA_ROOTOWNER follows GetParent, which can stop at an owned overlapped window.
/// Follow explicit owners instead, promoting any menu-owner control to its top-level window.
fn root_owner(mut h: HWND) -> Option<HWND> {
    // Menus can close and their handles be reused while we walk the chain.
    for _ in 0..32 {
        let Some(next) = owner(h, &class_name(h)) else {
            return unsafe { IsWindow(Some(h)) }.as_bool().then_some(h);
        };
        h = top_level(next)?;
    }
    None
}

/// GetDpiForWindow can return 96 for a DPI-unaware target on a scaled display.
/// Use the display DPI to convert physical pixels to device-independent units.
fn display(h: HWND) -> Option<(Point, u32)> {
    let monitor = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONULL) };
    let mut info = MONITORINFO { cbSize: mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let (mut x, mut y) = (0, 0);
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.ok()?;
    (x != 0).then(|| (rect_of(info.rcMonitor).origin(), x))
}

/// Describe `h` if it is a window worth offering as a capture target.
fn describe(h: HWND, own_pid: u32, desktop: Rect, with_transients: bool) -> Option<WindowInfo> {
    if !unsafe { IsWindowVisible(h) }.as_bool() {
        return None;
    }
    let ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32;
    let app_window = ex & WS_EX_APPWINDOW.0 != 0;
    let tool = ex & WS_EX_TOOLWINDOW.0 != 0 && !app_window;
    if tool && !with_transients {
        return None;
    }
    let host_pid = pid_of(h);
    if host_pid == 0 || host_pid == own_pid || is_cloaked(h) {
        return None;
    }
    let class = class_name(h);
    if SHELL_CLASSES.contains(&class.as_str()) {
        return None;
    }
    let owner = if with_transients { owner(h, &class) } else { None };
    let transient = with_transients && (owner.is_some() || matches!(class.as_str(), "#32768" | "#32770"));
    let title = title(h);
    if !transient && (tool || (title.is_empty() && !app_window)) {
        return None;
    }
    let minimized = is_minimized(h);
    let rect = visible_frame(h)?;
    if rect.is_empty() || (!minimized && rect.intersect(desktop).is_none()) {
        return None;
    }
    let pid = if class == "ApplicationFrameWindow" { hosted_app_pid(h, host_pid) } else { host_pid };
    if pid == own_pid {
        return None;
    }
    let app = process::app_info(pid);
    let app_name = if app.name.is_empty() { class.clone() } else { app.name };
    let mapping = if with_transients {
        let window_dpi = unsafe { GetDpiForWindow(h) };
        if window_dpi == 0 {
            return None;
        }
        let owner_window = owner.and_then(top_level);
        let root = if owner.is_some() { owner_window.and_then(root_owner) } else { Some(h) };
        Some(WindowMapping {
            class_name: class,
            owner_id: owner.map(id_of),
            owner_window_id: owner_window.map(id_of),
            parent_id: unsafe { GetParent(h) }.ok().map(id_of),
            root_owner_id: root.map(id_of),
            window_dpi,
            monitor: if minimized { None } else { display(h) },
        })
    } else {
        None
    };
    if with_transients && pid_of(h) != host_pid {
        return None;
    }
    Some(WindowInfo { id: id_of(h), pid, title, app_name, app_id: app.exe, rect, z: 0, minimized, mapping })
}

pub fn list() -> Result<Vec<WindowInfo>> {
    enumerate(false)
}

pub(crate) fn list_with_transients() -> Result<Vec<WindowInfo>> {
    enumerate(true)
}

fn enumerate(with_transients: bool) -> Result<Vec<WindowInfo>> {
    let mut handles: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(collect), LPARAM(&mut handles as *mut _ as isize)) }.map_err(|e| os_err("EnumWindows", e))?;
    let (own_pid, desktop) = (std::process::id(), virtual_bounds());
    let mut out: Vec<WindowInfo> = handles.into_iter().filter_map(|h| describe(h, own_pid, desktop, with_transients)).collect();
    for (z, w) in out.iter_mut().enumerate() {
        w.z = z as u32;
    }
    Ok(out)
}

pub fn foreground() -> Option<WindowInfo> {
    let fg = id_of(unsafe { GetForegroundWindow() });
    list().ok()?.into_iter().find(|w| w.id == fg)
}
