//! Window-scoped UI Automation. Keep slow tree walks off the overlay's hit-test worker.

use std::{
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Sender, bounded};
use snap_core::{Error, Rect, Result, t};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
        UI::{
            Accessibility::{
                CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationTreeWalker,
                UIA_BoundingRectanglePropertyId, UIA_CONTROLTYPE_ID, UIA_ControlTypePropertyId, UIA_IsDialogPropertyId,
                UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId,
                UIA_NativeWindowHandlePropertyId, UIA_PROPERTY_ID, UIA_SelectionItemIsSelectedPropertyId, UIA_ToggleToggleStatePropertyId,
                UIA_WindowIsModalPropertyId,
            },
            WindowsAndMessaging::{GA_ROOT, GetAncestor, GetDesktopWindow, GetShellWindow, GetWindowThreadProcessId, IsWindowVisible},
        },
    },
    core::{Interface, Result as WinResult},
};

use super::{InspectOptions, InspectedElement, Inspection};
use crate::WindowInfo;

struct Request {
    window: WindowInfo,
    options: InspectOptions,
    deadline: Instant,
    reply: Sender<Result<Inspection>>,
}

fn failed() -> Error {
    Error::Other(anyhow::anyhow!(t("inspect.failed").into_owned()))
}

fn timeout() -> Error {
    Error::Other(anyhow::anyhow!(t("inspect.timeout").into_owned()))
}

pub(super) fn inspect(window: &WindowInfo, options: &InspectOptions) -> Result<Inspection> {
    // A provider can ignore UIA timeouts. Bound both the caller's wait and the queue behind a hung provider.
    static WORKER: OnceLock<Sender<Request>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = bounded::<Request>(1);
        let _ = thread::Builder::new().name("snap-inspect".into()).spawn(move || {
            if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                return;
            }
            for req in rx {
                let result = if Instant::now() < req.deadline { collect(&req).map_err(|_| failed()) } else { Err(timeout()) };
                let _ = req.reply.send(result);
            }
            unsafe { CoUninitialize() };
        });
        tx
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let (reply, rx) = bounded(1);
    let req = Request { window: window.clone(), options: options.clone(), deadline: deadline - Duration::from_millis(300), reply };
    worker.try_send(req).map_err(|e| if e.is_full() { timeout() } else { failed() })?;
    rx.recv_deadline(deadline).map_err(|e| if e.is_timeout() { timeout() } else { failed() })?
}

fn collect(req: &Request) -> WinResult<Inspection> {
    let hwnd = HWND(req.window.id as usize as *mut _);
    if unsafe {
        GetAncestor(hwnd, GA_ROOT) != hwnd || hwnd == GetDesktopWindow() || hwnd == GetShellWindow() || !IsWindowVisible(hwnd).as_bool()
    } {
        return Err(windows::core::Error::empty());
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    // ApplicationFrameHost owns the HWND of some UWP apps. Our window list reports the hosted app's PID.
    if pid != req.window.pid
        && !crate::windows_with_transients().is_ok_and(|windows| {
            windows.iter().any(|w| w.id == req.window.id && w.pid == req.window.pid && w.rect == req.window.rect && !w.minimized)
        })
    {
        return Err(windows::core::Error::empty());
    }
    let auto: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }?;
    let client = auto.cast::<IUIAutomation2>()?;
    unsafe {
        client.SetConnectionTimeout(250)?;
        client.SetTransactionTimeout(250)?;
    }
    let cache = unsafe { auto.CreateCacheRequest() }?;
    for property in [
        UIA_NativeWindowHandlePropertyId,
        UIA_ControlTypePropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_IsPasswordPropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_NamePropertyId,
        UIA_IsEnabledPropertyId,
        UIA_SelectionItemIsSelectedPropertyId,
        UIA_ToggleToggleStatePropertyId,
        UIA_WindowIsModalPropertyId,
    ] {
        unsafe { cache.AddProperty(property) }?;
    }
    // Older Windows 10 providers only expose the modal state and the native dialog class.
    let _ = unsafe { cache.AddProperty(UIA_IsDialogPropertyId) };
    let root = unsafe { auto.ElementFromHandleBuildCache(hwnd, &cache) }?;
    if unsafe { root.CachedNativeWindowHandle() }? != hwnd {
        return Err(windows::core::Error::empty());
    }
    let dialog = is_dialog(&root) || req.window.mapping.as_ref().is_some_and(|m| m.class_name == "#32770");
    let walker = unsafe { auto.ControlViewWalker() }?;
    let mut walk = Walk { req, hwnd, cache, walker, visited: 1, out: Inspection { dialog, ..Default::default() } };
    walk.children(&root, 1);
    Ok(walk.out)
}

struct Walk<'a> {
    req: &'a Request,
    hwnd: HWND,
    cache: IUIAutomationCacheRequest,
    walker: IUIAutomationTreeWalker,
    visited: usize,
    out: Inspection,
}

impl Walk<'_> {
    fn exhausted(&mut self) -> bool {
        let stop = self.visited >= 1000 || self.out.elements.len() >= self.req.options.limit || Instant::now() >= self.req.deadline;
        self.out.truncated |= stop;
        stop
    }

    fn children(&mut self, parent: &IUIAutomationElement, depth: usize) {
        if self.exhausted() || depth > 40 {
            self.out.truncated = true;
            return;
        }
        // Fetch one cached node per call. FindAll can materialize thousands of rows before the first result.
        let mut next = unsafe { self.walker.GetFirstChildElementBuildCache(parent, &self.cache) };
        while let Ok(node) = next {
            self.visited += 1;
            if self.in_scope(&node) {
                let item = describe(&node, self.req.window.rect);
                self.out.dialog |= item.role == "dialog";
                // Some providers repeat an edit's value as the name of a child text node.
                let descend = !matches!(item.role.as_str(), "text_field" | "combo_box");
                if (!item.name.is_empty() || actionable(&item.role)) && self.req.options.matches(&item) {
                    self.out.elements.push(item);
                }
                if descend {
                    self.children(&node, depth + 1);
                }
            }
            if self.exhausted() {
                return;
            }
            next = unsafe { self.walker.GetNextSiblingElementBuildCache(&node, &self.cache) };
        }
        // A successful call with a null interface (no more siblings) becomes Error::empty in windows-rs.
        self.out.truncated |= next.is_err_and(|e| e.code().is_err());
    }

    fn in_scope(&mut self, node: &IUIAutomationElement) -> bool {
        // UIA can expose another top-level owned window as a child. Virtual controls have no HWND.
        let (Ok(h), Ok(password), Ok(offscreen)) =
            (unsafe { (node.CachedNativeWindowHandle(), node.CachedIsPassword(), node.CachedIsOffscreen()) })
        else {
            self.out.truncated = true;
            return false;
        };
        !password.as_bool() && !offscreen.as_bool() && (h.is_invalid() || unsafe { GetAncestor(h, GA_ROOT) } == self.hwnd)
    }
}

// Request the unsupported marker rather than UIA's default false for controls without a pattern.
fn flag(node: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<bool> {
    let value = unsafe { node.GetCachedPropertyValueEx(id, true) }.ok()?;
    bool::try_from(&value).ok()
}

fn is_dialog(node: &IUIAutomationElement) -> bool {
    flag(node, UIA_IsDialogPropertyId) == Some(true) || flag(node, UIA_WindowIsModalPropertyId) == Some(true)
}

fn describe(node: &IUIAutomationElement, frame: Rect) -> InspectedElement {
    let role = if is_dialog(node) { "dialog" } else { role_name(unsafe { node.CachedControlType() }.unwrap_or_default()) };
    let name = unsafe { node.CachedName() }.map(|s| String::from_utf16_lossy(&s[..s.len().min(256)])).unwrap_or_default();
    let rect = unsafe { node.CachedBoundingRectangle() }.ok().and_then(|r| {
        let (x, y) = (r.left.max(frame.x), r.top.max(frame.y));
        let (right, bottom) = (r.right.min(frame.right()), r.bottom.min(frame.bottom()));
        (right > x && bottom > y).then(|| Rect::new(x - frame.x, y - frame.y, (right - x) as u32, (bottom - y) as u32))
    });
    let selected = flag(node, UIA_SelectionItemIsSelectedPropertyId);
    let state = unsafe { node.GetCachedPropertyValueEx(UIA_ToggleToggleStatePropertyId, true) }.ok();
    let checked = match state.as_ref().and_then(|v| i32::try_from(v).ok()) {
        Some(0) => Some(false),
        Some(1) => Some(true),
        // UIA radio buttons expose SelectionItem rather than Toggle.
        None if role == "radio_button" => selected,
        _ => None,
    };
    InspectedElement {
        role: role.to_owned(),
        name: name.trim().to_owned(),
        rect,
        enabled: flag(node, UIA_IsEnabledPropertyId),
        selected,
        checked,
    }
}

fn actionable(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "dialog"
            | "checkbox"
            | "combo_box"
            | "text_field"
            | "link"
            | "list_item"
            | "menu_item"
            | "radio_button"
            | "scroll_bar"
            | "slider"
            | "spinner"
            | "tab_item"
            | "tree_item"
            | "split_button"
    )
}

fn role_name(id: UIA_CONTROLTYPE_ID) -> &'static str {
    // UIA control type IDs are consecutive, beginning with UIA_ButtonControlTypeId.
    const ROLES: [&str; 41] = [
        "button",
        "calendar",
        "checkbox",
        "combo_box",
        "text_field",
        "link",
        "image",
        "list_item",
        "list",
        "menu",
        "menu_bar",
        "menu_item",
        "progress_bar",
        "radio_button",
        "scroll_bar",
        "slider",
        "spinner",
        "status_bar",
        "tab",
        "tab_item",
        "static_text",
        "toolbar",
        "tooltip",
        "tree",
        "tree_item",
        "custom",
        "group",
        "thumb",
        "data_grid",
        "data_item",
        "document",
        "split_button",
        "window",
        "pane",
        "header",
        "header_item",
        "table",
        "title_bar",
        "separator",
        "semantic_zoom",
        "app_bar",
    ];
    ROLES.get(id.0.wrapping_sub(50000) as usize).copied().unwrap_or("element")
}
