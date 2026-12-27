//! AX reads scoped to a single CoreGraphics window. Never activate an app to obtain a tree.

use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr,
    time::{Duration, Instant},
};

use core_foundation::{
    array::{CFArray, CFArrayRef},
    base::{CFIndex, CFRange, CFType, CFTypeID, CFTypeRef, TCFType},
    boolean::CFBoolean,
    number::CFNumber,
    string::{CFString, CFStringGetCharacters, CFStringRef},
};
use core_graphics::geometry::{CGPoint, CGSize};
use snap_core::{
    Error, Rect, Result,
    geom::{PointDisplay, PointLayout},
    t,
};

use super::{InspectOptions, InspectedElement, Inspection};
use crate::{WindowInfo, labels::permission_error};

const MAX_NODES: usize = 1000;
const TIMEOUT: Duration = Duration::from_secs(2);
const CALL_TIMEOUT: f32 = 0.12;
const CANNOT_COMPLETE: i32 = -25204;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementGetPid(el: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(el: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(el: CFTypeRef, attr: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementGetAttributeValueCount(el: CFTypeRef, attr: CFStringRef, count: *mut CFIndex) -> i32;
    fn AXUIElementCopyAttributeValues(el: CFTypeRef, attr: CFStringRef, index: CFIndex, max: CFIndex, out: *mut CFArrayRef) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(el: CFTypeRef, attrs: CFArrayRef, flags: u32, out: *mut CFArrayRef) -> i32;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
}

fn failed() -> Error {
    Error::Other(anyhow::anyhow!(t("inspect.failed").into_owned()))
}

fn timed_out() -> Error {
    Error::Other(anyhow::anyhow!(t("inspect.timeout").into_owned()))
}

/// Apply the messaging timeout to each proxy. AX does not inherit it from the application.
fn prepare(el: &CFType, pid: u32) -> bool {
    let mut owner = 0;
    unsafe {
        el.type_of() == AXUIElementGetTypeID()
            && AXUIElementGetPid(el.as_CFTypeRef(), &mut owner) == 0
            && owner as u32 == pid
            && AXUIElementSetMessagingTimeout(el.as_CFTypeRef(), CALL_TIMEOUT) == 0
    }
}

fn children(el: &CFType, key: &CFString, limit: usize) -> Result<Option<CFArray<CFType>>> {
    let mut array = ptr::null();
    let status = unsafe { AXUIElementCopyAttributeValues(el.as_CFTypeRef(), key.as_concrete_TypeRef(), 0, limit as CFIndex, &mut array) };
    match status {
        0 if !array.is_null() => Ok(Some(unsafe { CFArray::wrap_under_create_rule(array) })),
        -25205 | -25212 => Ok(None), // Unsupported or no value on a leaf.
        -25201 => {
            // Some AppKit leaves reject index zero when the children array is empty.
            let mut count = 0;
            match unsafe { AXUIElementGetAttributeValueCount(el.as_CFTypeRef(), key.as_concrete_TypeRef(), &mut count) } {
                0 if count == 0 => Ok(None),
                -25205 | -25212 => Ok(None),
                _ => Err(failed()),
            }
        }
        CANNOT_COMPLETE => Err(timed_out()),
        _ => Err(failed()),
    }
}

fn root(window: &WindowInfo, deadline: Instant) -> Result<CFType> {
    // The AX-to-CG bridge is undocumented. Resolve it at runtime and fail closed if it disappears.
    // Matching on a title, focus or geometry could leak another window from the same process.
    type GetWindow = unsafe extern "C" fn(CFTypeRef, *mut u32) -> i32;
    let addr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"_AXUIElementGetWindow".as_ptr()) };
    if addr.is_null() {
        return Err(failed());
    }
    let get_window = unsafe { std::mem::transmute::<*mut c_void, GetWindow>(addr) };
    let pid = i32::try_from(window.pid).map_err(|_| failed())?;
    let raw = unsafe { AXUIElementCreateApplication(pid) };
    if raw.is_null() {
        return Err(failed());
    }
    let app = unsafe { CFType::wrap_under_create_rule(raw) };
    if !prepare(&app, window.pid) {
        return Err(failed());
    }
    let windows = children(&app, &CFString::new("AXWindows"), 256)?.ok_or_else(failed)?;
    for el in windows.iter() {
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        let mut id = 0;
        if prepare(&el, window.pid) && unsafe { get_window(el.as_CFTypeRef(), &mut id) } == 0 && u64::from(id) == window.id {
            return Ok(el.clone());
        }
    }
    Err(failed())
}

// CFString may hold an entire document. Bound the conversion as well as the response.
fn text(value: &CFType) -> Option<String> {
    let value = value.downcast::<CFString>()?;
    let mut buf = [0u16; 256];
    let len = value.char_len().min(buf.len() as CFIndex);
    unsafe { CFStringGetCharacters(value.as_concrete_TypeRef(), CFRange::init(0, len), buf.as_mut_ptr()) };
    let s = String::from_utf16_lossy(&buf[..len as usize]).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn flag(value: &CFType) -> Option<bool> {
    if let Some(b) = value.downcast::<CFBoolean>() {
        return Some(b.into());
    }
    match value.downcast::<CFNumber>()?.to_i32()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn value(el: &CFType) -> Option<CFType> {
    let mut raw = ptr::null();
    let key = CFString::new("AXValue");
    let status = unsafe { AXUIElementCopyAttributeValue(el.as_CFTypeRef(), key.as_concrete_TypeRef(), &mut raw) };
    (status == 0 && !raw.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(raw) })
}

fn frame(pos: &CFType, size: &CFType) -> Option<[f64; 4]> {
    let (mut p, mut s) = (CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
    // Missing attributes in a batch are AX errors or CFNull, not necessarily AXValues.
    let ok = unsafe {
        pos.type_of() == AXValueGetTypeID()
            && size.type_of() == AXValueGetTypeID()
            && AXValueGetValue(pos.as_CFTypeRef(), AX_POINT, (&raw mut p).cast())
            && AXValueGetValue(size.as_CFTypeRef(), AX_SIZE, (&raw mut s).cast())
    };
    let bounds = [p.x, p.y, s.width, s.height];
    (ok && bounds.iter().all(|n| n.is_finite()) && s.width > 0.0 && s.height > 0.0).then_some(bounds)
}

/// Use one display transform for the whole window, even if a control crosses a Retina boundary.
fn local_rect(display: &PointDisplay, window: Rect, [x, y, w, h]: [f64; 4]) -> Option<Rect> {
    let (x0, y0) = display.to_pixels(x, y);
    let (x1, y1) = display.to_pixels(x + w, y + h);
    let local = |v: f64, start: i32, len: u32| (v.round() - f64::from(start)).clamp(0.0, f64::from(len)) as i32;
    let (left, top) = (local(x0, window.x, window.w), local(y0, window.y, window.h));
    let (right, bottom) = (local(x1, window.x, window.w), local(y1, window.y, window.h));
    (right > left && bottom > top).then(|| Rect::new(left, top, (right - left) as u32, (bottom - top) as u32))
}

fn role_name(native: &str) -> String {
    match native {
        "AXCheckBox" => return "checkbox".into(),
        "AXTabGroup" => return "tab".into(),
        "AXProgressIndicator" => return "progress_bar".into(),
        "" | "AXUnknown" => return "element".into(),
        _ => {}
    }
    let mut name = String::new();
    for c in native.strip_prefix("AX").unwrap_or(native).chars() {
        if c.is_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.extend(c.to_lowercase());
    }
    name
}

pub(super) fn inspect(window: &WindowInfo, options: &InspectOptions) -> Result<Inspection> {
    if !unsafe { AXIsProcessTrusted() } {
        return Err(permission_error("capture.permission.accessibility"));
    }
    let deadline = Instant::now() + TIMEOUT;
    let root = root(window, deadline)?;
    let layout = PointLayout::current();
    let mut display = None;
    let mut result = Inspection::default();
    let mut queue = VecDeque::from([(root.clone(), 0)]);
    let mut remaining = MAX_NODES - 1;
    let children_key = CFString::new("AXChildren");
    // One round trip per node for the common metadata. Never batch AXValue: it can contain editable text.
    let keys = CFArray::from_CFTypes(
        &["AXRole", "AXSubrole", "AXWindow", "AXTitle", "AXDescription", "AXPosition", "AXSize", "AXEnabled", "AXSelected", "AXModal"]
            .map(CFString::new),
    );
    while let Some((el, depth)) = queue.pop_front() {
        if Instant::now() >= deadline || result.elements.len() >= options.limit {
            result.truncated = true;
            break;
        }
        if !prepare(&el, window.pid) {
            if depth == 0 {
                return Err(failed());
            }
            result.truncated = true;
            continue;
        }
        let mut raw = ptr::null();
        let status = unsafe { AXUIElementCopyMultipleAttributeValues(el.as_CFTypeRef(), keys.as_concrete_TypeRef(), 0, &mut raw) };
        if status != 0 || raw.is_null() {
            if depth == 0 {
                return Err(if status == CANNOT_COMPLETE { timed_out() } else { failed() });
            }
            result.truncated = true;
            continue;
        }
        let attrs: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(raw) };
        let attrs: Vec<_> = attrs.iter().collect();
        let [role, subrole, owner, title, description, pos, size, enabled, selected, modal] = attrs.as_slice() else {
            return Err(failed());
        };
        let role = text(role).unwrap_or_default();
        let subrole = text(subrole).unwrap_or_default();
        if role == "AXSecureTextField" || subrole == "AXSecureTextField" || role == "AXApplication" {
            continue;
        }
        if depth > 0 && (role == "AXWindow" || (owner.type_of() == unsafe { AXUIElementGetTypeID() } && **owner != root)) {
            continue;
        }
        let dialog = matches!(role.as_str(), "AXDialog" | "AXSheet")
            || matches!(subrole.as_str(), "AXDialog" | "AXSystemDialog" | "AXApplicationAlert" | "AXApplicationAlertDialog")
            || flag(modal) == Some(true);
        result.dialog |= dialog;
        let bounds = frame(pos, size);
        if depth == 0 {
            let [x, y, w, h] = bounds.ok_or_else(failed)?;
            display = layout.display_at_points(x + w / 2.0, y + h / 2.0);
        } else {
            let toggle = matches!(role.as_str(), "AXCheckBox" | "AXRadioButton" | "AXSwitch") || subrole == "AXSwitch";
            let name = text(title)
                .or_else(|| text(description))
                .or_else(|| if role == "AXStaticText" { value(&el).as_ref().and_then(text) } else { None })
                .unwrap_or_default();
            if toggle
                || dialog
                || !name.is_empty()
                || matches!(
                    role.as_str(),
                    "AXButton" | "AXLink" | "AXTextField" | "AXTextArea" | "AXSlider" | "AXComboBox" | "AXPopUpButton"
                )
            {
                let mut node = InspectedElement {
                    name,
                    role: if dialog { "dialog".into() } else { role_name(&role) },
                    enabled: flag(enabled),
                    selected: flag(selected),
                    checked: None,
                    rect: bounds.and_then(|b| local_rect(display?, window.rect, b)),
                };
                if options.matches(&node) {
                    if toggle {
                        node.checked = value(&el).as_ref().and_then(flag);
                        if role == "AXRadioButton" && node.selected.is_none() {
                            node.selected = node.checked;
                        }
                    }
                    result.elements.push(node);
                }
            }
        }
        // Do not descend into editors: rich text controls may expose their contents as static text.
        if matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox") {
            continue;
        }
        if Instant::now() >= deadline || depth >= 40 || remaining == 0 {
            result.truncated = true;
            continue;
        }
        match children(&el, &children_key, remaining + 1) {
            Ok(Some(list)) => {
                result.truncated |= list.len() as usize > remaining;
                for child in list.iter().take(remaining) {
                    queue.push_back((child.clone(), depth + 1));
                    remaining -= 1;
                }
            }
            Ok(None) => {}
            Err(e) if depth == 0 => return Err(e),
            Err(_) => result.truncated = true,
        }
    }
    Ok(result)
}
