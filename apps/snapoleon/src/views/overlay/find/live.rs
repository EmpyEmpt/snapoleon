//! An opt-in translation pin. Read the original window by id, never the desktop under
//! the pin. The fixed rectangle cannot silently follow a different app or a resize.

use std::{
    any::Any,
    sync::{Arc, Weak},
    time::Duration,
};

use egui::{Align, Context, Frame, Id, Key, Layout, Margin, Sense, Stroke};
use snap_capture::{CaptureOptions, Frozen};
use snap_core::{Error, Point, Rect, Result, RgbaImage, capture::WindowInfo, t, tf};
use snap_engine::Engine;
use snap_ocr::OcrSession;
use snap_shell::WindowSpec;
use snap_ui::{
    icon, palette, text,
    widgets::{icon_button, spinner},
};

use super::{Reply, copy::CopyJob, panel::preview, translate::Provider};
use crate::{
    notices::error_text,
    views::{OpenCx, View, ViewCx, ViewHandle},
};

#[derive(Clone)]
enum Content {
    Window(Box<WindowInfo>),
    /// The dev harness follows the same image file, never a screen behind it.
    Fixture(std::path::PathBuf),
}

#[derive(Clone)]
pub(super) struct Source {
    content: Content,
    area: Rect,
}

impl Source {
    pub fn from_area(frozen: &Frozen, area: Rect, fixture: Option<&std::path::Path>) -> Option<Self> {
        if area.is_empty() || frozen.bounds().intersect(area) != Some(area) {
            return None;
        }
        if let Some(path) = fixture {
            return Some(Self { content: Content::Fixture(path.to_owned()), area });
        }
        // A partial overlap means the frozen selection contains pixels from
        // multiple windows. Do not start sending text that was hidden below it.
        let window = frozen.windows.iter().find(|w| !w.minimized && w.rect.intersect(area).is_some())?;
        (window.rect.intersect(area) == Some(area) && window.pid != 0)
            .then(|| Self { content: Content::Window(Box::new(window.clone())), area })
    }

    fn grab(&self) -> Result<RgbaImage> {
        let (image, crop) = match &self.content {
            Content::Window(original) => {
                let cap = snap_capture::capture_window_for_agent(original.id, &CaptureOptions::default())?;
                if cap.screen_rect != original.rect
                    || cap.image.dimensions() != (original.rect.w, original.rect.h)
                    || !cap.window.as_ref().is_some_and(|w| {
                        w.id == original.id
                            && w.pid == original.pid
                            && w.app_id == original.app_id
                            && w.rect == original.rect
                            && !w.minimized
                    })
                {
                    return Err(Error::invalid(t("overlay.live.changed")));
                }
                (cap.image, self.area.relative_to(original.rect.origin()))
            }
            Content::Fixture(path) => {
                let image = image::open(path)?.into_rgba8();
                if Rect::new(0, 0, image.width(), image.height()).intersect(self.area) != Some(self.area) {
                    return Err(Error::invalid(t("overlay.live.changed")));
                }
                (image, self.area)
            }
        };
        Ok(image::imageops::crop_imm(&image, crop.x as u32, crop.y as u32, crop.w, crop.h).to_image())
    }
}

pub(super) fn open(cx: &mut OpenCx, source: Source, target: String, provider: Provider) {
    if cx.shell.offscreen() {
        return;
    }
    let area = source.area;
    let (screen, scale) =
        cx.shell.monitors().into_iter().max_by_key(|(r, _)| r.intersect(area).map_or(0, Rect::area)).unwrap_or((area, 1.0));
    let width = (area.w as f32 / scale).clamp(340.0, 680.0);
    let height = (area.h as f32 / scale + 52.0).clamp(116.0, 360.0);
    let w = (width * scale).round() as i32;
    let h = (height * scale).round() as i32;
    let x = area.x.clamp(screen.x, (screen.right() - w).max(screen.x));
    let y = (area.y - (44.0 * scale) as i32).clamp(screen.y, (screen.bottom() - h).max(screen.y));
    let spec = WindowSpec {
        title: t("overlay.live.title").into_owned(),
        size: Some((width, height)),
        position: Some(Point::new(x, y)),
        decorations: false,
        resizable: false,
        always_on_top: true,
        tool_window: true,
        activate: false,
        exclude_from_capture: true,
        rounded: true,
        tag: "live-translation".into(),
        ..WindowSpec::default()
    };
    cx.open(spec, Pin { source, target, provider, run: None, start: true, text: None, error: None, copy: CopyJob::default() });
}

struct Pin {
    source: Source,
    target: String,
    provider: Provider,
    run: Option<Arc<()>>,
    start: bool,
    text: Option<String>,
    error: Option<String>,
    copy: CopyJob,
}

struct Update(Weak<()>, Result<String>);

impl View for Pin {
    fn ui(&mut self, cx: &mut ViewCx, ctx: &Context) {
        if std::mem::take(&mut self.start) {
            let token = Arc::new(());
            let id = Arc::downgrade(&token);
            self.run = Some(token);
            self.error = None;
            self.text = None;
            let source = self.source.clone();
            let target = self.target.clone();
            let provider = self.provider.clone();
            let (engine, handle) = (cx.engine.clone(), cx.handle());
            cx.spawn(move || {
                let result = follow(&id, &source, &engine, &target, &provider, &handle);
                Update(id, result)
            });
        }
        let p = palette(ctx);
        ctx.root_ui(|ui| {
            let frame = Frame::new().fill(p.elevated).stroke(Stroke::new(1.0, p.border)).inner_margin(Margin::symmetric(12, 8));
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                let drag = ui.interact(ctx.content_rect(), Id::unique("live-drag"), Sense::DRAG);
                if drag.drag_started() {
                    cx.shell.drag_window(cx.win);
                }
                ui.horizontal(|ui| {
                    let key = if self.run.is_some() { "overlay.live.running" } else { "overlay.live.paused" };
                    ui.label(text::body_strong(tf(key, &[("lang", &self.target.to_uppercase())])));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if icon_button(ui, icon::X, &t("overlay.live.stop"), Some("Esc")).clicked()
                            || ui.input(|i| i.key_pressed(Key::Escape))
                        {
                            self.run = None;
                            cx.close();
                        }
                        let (glyph, tip) =
                            if self.run.is_some() { (icon::PAUSE, "overlay.live.pause") } else { (icon::PLAY, "overlay.live.resume") };
                        if icon_button(ui, glyph, &t(tip), None).clicked() && self.run.take().is_none() {
                            self.start = true;
                            ctx.request_repaint();
                        }
                        if let Some(text) = self.text.as_ref().filter(|s| !s.is_empty())
                            && icon_button(ui, icon::COPY, &t("text.translation.copy"), None).clicked()
                        {
                            self.copy.start(cx, text.clone(), None);
                        }
                    });
                });
                if let Some(error) = &self.error {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.colored_label(p.danger, error);
                    });
                } else if let Some(text) = &self.text {
                    if text.is_empty() {
                        ui.label(text::dim(t("text.empty.title")));
                    } else {
                        preview(ui, text, false, ui.available_height());
                    }
                } else if self.run.is_some() {
                    ui.horizontal(|ui| {
                        spinner(ui);
                        ui.label(text::dim(t("text.translating")));
                    });
                }
            });
        });
    }

    fn on_msg(&mut self, cx: &mut ViewCx, msg: Box<dyn Any + Send>) {
        if let Some(Reply::Copied(id, result)) = msg.downcast_ref::<Reply>()
            && self.copy.finish(id)
        {
            match result {
                Ok(()) => cx.toast(snap_ui::ToastKind::Success, t("common.copied")),
                Err(e) => cx.toast_error(e),
            }
            return;
        }
        let Ok(update) = msg.downcast::<Update>() else { return };
        if !self.run.as_ref().is_some_and(|id| update.0.ptr_eq(&Arc::downgrade(id))) {
            return;
        }
        match update.1 {
            Ok(text) => self.text = Some(text),
            Err(error) => {
                self.run = None;
                self.text = None;
                self.error = Some(error_text(&error));
            }
        }
    }

    fn closed(&mut self, _: &mut ViewCx) {
        self.run = None;
    }
}

/// Keep a single frame and OCR session per pin. Never enqueue translation requests:
/// after a slow reply sample the current frame, skipping intervening stale ones.
fn follow(id: &Weak<()>, source: &Source, engine: &Engine, target: &str, provider: &Provider, handle: &ViewHandle) -> Result<String> {
    let mut previous: Option<Arc<RgbaImage>> = None;
    let mut previous_text = None;
    let mut session = OcrSession::default();
    while id.strong_count() > 0 {
        provider.ensure_current(engine)?;
        let image = Arc::new(source.grab()?);
        if previous.as_deref() != Some(&*image) {
            let settings = engine.settings();
            let reading = session.recognize_shared(&image, &settings.ocr, Default::default())?;
            // A provisional frame may improve when the system recognizer is ready.
            // Keep checking those pixels, still sending only actual text changes.
            previous = (!reading.provisional).then_some(image);
            let text = reading.text();
            if previous_text.as_ref() != Some(&text) {
                if id.strong_count() == 0 {
                    break;
                }
                let translated = if text.trim().is_empty() { String::new() } else { provider.send(engine, &text, target, id)? };
                previous_text = Some(text);
                if id.strong_count() == 0 {
                    break;
                }
                handle.send(Update(id.clone(), Ok(translated)));
            }
        }
        std::thread::sleep(Duration::from_millis(650));
    }
    Err(Error::Cancelled)
}
