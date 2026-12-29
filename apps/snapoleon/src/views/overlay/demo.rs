//! A supplied dev screenshot must never fall through to a real screen grab.
//! The offscreen shell supplies a virtual monitor and never presents the fixture.

use std::{cell::RefCell, rc::Rc, time::Instant};

use snap_capture::{Frozen, MonitorInfo};
use snap_core::{CaptureKind, Point, Rect, RgbaImage, t};
use snap_shell::WindowSpec;

use super::{OpenCx, OverlayMode, OverlayRequest, OverlayView, Seat, Session, TAG, pool};

/// The dev harness passes explicit image pixels, skipping the desktop and accessibility backends.
pub fn open_demo(cx: &mut OpenCx, request: OverlayRequest, image: RgbaImage) {
    let scale = cx.shell.monitors().first().map_or(1.0, |(_, scale)| *scale);
    let rect = Rect::new(0, 0, image.width(), image.height());
    let monitor = MonitorInfo {
        index: 0,
        id: 0,
        name: String::new(),
        rect,
        work_area: rect,
        scale_factor: scale,
        is_primary: true,
        hdr: false,
        refresh_hz: 60.0,
    };
    let frozen =
        Frozen { monitors: vec![(monitor, image)], windows: Vec::new(), cursor: Point::default(), taken_at_ms: snap_core::now_ms() };
    let mut session = Session::new(frozen, request, cx.settings, Instant::now());
    session.demo = true;
    if session.mode() == OverlayMode::Find
        && let Ok(area) = std::env::var("SNAPOLEON_DEV_FIND_AREA")
        && let Some(area) = Rect::parse(&area).and_then(|r| r.intersect(rect))
    {
        session.sel.set(area, CaptureKind::Region);
    }
    let session = Rc::new(RefCell::new(session));
    let seat = Rc::new(RefCell::new(Some(Seat { session: session.clone(), monitor: 0 })));
    let spec = WindowSpec {
        title: t(if session.borrow().mode() == OverlayMode::Find { "action.find_text" } else { "overlay.title" }).into_owned(),
        size: Some((rect.w as f32 / scale, rect.h as f32 / scale)),
        tag: TAG.into(),
        activate: false,
        skip_taskbar: true,
        decorations: false,
        resizable: false,
        ..WindowSpec::default()
    };
    let key = cx.open(spec, OverlayView::new(seat));
    session.borrow_mut().windows.push(key);
    pool::set_active(true);
}
