//! Find text and interact with it in the frozen capture. Recognition happens once,
//! only after an explicit request. A pooled cover can outlive many searches.

mod copy;
mod live;
mod panel;
mod scan;
mod selection;
mod translate;

use std::sync::{Arc, Weak};

use egui::{Context, CursorIcon, Key, LayerId, Rect, Stroke, StrokeKind};
use snap_capture::Frozen;
use snap_core::{Rect as PxRect, Result, t};
use snap_shell::WindowKey;
use snap_ui::palette;

use self::{
    panel::{Format, Output},
    selection::{Drag, Page, Span},
};
use super::{
    Input, OverlayMode, Session, ViewCx, paint,
    session::Finish,
    space::{Space, rect_f, rect_px},
};
use crate::notices::error_text;

impl OverlayMode {
    /// Capture modes that also expose Find without changing the configured global shortcuts.
    pub fn can_find(self) -> bool {
        matches!(self, Self::Region | Self::Ocr | Self::Translate)
    }
}

impl Session {
    pub fn start_find(&mut self, cx: &ViewCx) {
        let area = self.sel.rect;
        let monitor = area.map(|r| self.dominant_monitor(r)).or_else(|| self.monitor_at(self.frozen.cursor)).unwrap_or_default();
        let owner = if self.mode() == OverlayMode::Find {
            self.windows.get(monitor).copied().filter(|w| cx.shell.exists(*w)).unwrap_or(cx.win)
        } else {
            cx.win
        };
        let id = Arc::new(());
        let scanning = scan::submit(scan::Scan {
            id: Arc::downgrade(&id),
            frozen: Arc::downgrade(&self.frozen),
            area,
            settings: cx.settings.ocr.clone(),
            handle: cx.handle(),
        });
        let translate = self.mode() == OverlayMode::Translate;
        let demo = |var| self.demo.then(|| std::env::var(var).ok()).flatten().unwrap_or_default();
        let format = match demo("SNAPOLEON_DEV_FIND_FORMAT").as_str() {
            "code" => Format::Code,
            "table" => Format::Table,
            "markdown" => Format::Markdown,
            "translate" => Format::Translate,
            _ if translate => Format::Translate,
            _ => Format::Text,
        };
        self.find = Some(Find {
            id,
            owner,
            area,
            fixture: self.demo.then(|| std::env::var_os("SNAPOLEON_DEV_SCREEN")).flatten().map(Into::into),
            pending: if !scanning {
                0
            } else if area.is_some() {
                1
            } else {
                self.frozen.monitors.len()
            },
            error: (!scanning).then(|| t("overlay.find.failed").into_owned()),
            page: Page::default(),
            query: demo("SNAPOLEON_DEV_QUERY"),
            focus: !translate,
            hits: Vec::new(),
            current: 0,
            drag: None,
            block: None,
            spans: Vec::new(),
            output: None,
            copy: copy::CopyJob::default(),
            format,
            bottom: false,
            avoid_selection: false,
            target: cx.settings.translate.target_lang.clone(),
            translation: translate::State::default(),
        });
        self.engaged = true;
        self.pressing = false;
        for &win in &self.windows {
            cx.shell.repaint(win);
        }
    }
}

pub(super) enum Reply {
    Scan(Weak<()>, Result<Page>),
    Copied(Weak<()>, Result<()>),
    Translation(Weak<()>, Result<String>),
}

pub(super) struct Find {
    id: Arc<()>,
    owner: WindowKey,
    area: Option<PxRect>,
    fixture: Option<std::path::PathBuf>,
    pending: usize,
    error: Option<String>,
    page: Page,
    query: String,
    focus: bool,
    hits: Vec<Span>,
    current: usize,
    drag: Option<Drag>,
    block: Option<Rect>,
    spans: Vec<Span>,
    output: Option<Output>,
    copy: copy::CopyJob,
    format: Format,
    bottom: bool,
    avoid_selection: bool,
    target: String,
    translation: translate::State,
}

impl Find {
    pub fn apply(&mut self, reply: Reply) -> Option<Finish> {
        match reply {
            Reply::Scan(id, result) if id.ptr_eq(&Arc::downgrade(&self.id)) => {
                self.pending = self.pending.saturating_sub(1);
                match result {
                    Ok(result) => {
                        self.page.append(result);
                        self.hits = self.page.matches(&self.query);
                        if self.area.is_some() && self.query.trim().is_empty() {
                            self.select_all();
                        } else if self.output.is_none() && self.drag.is_none() {
                            self.preview();
                        }
                    }
                    Err(e) => self.error = Some(error_text(&e)),
                }
            }
            Reply::Copied(id, result) if self.copy.finish(&id) => match result {
                Ok(()) => return Some(Finish::Cancel),
                Err(e) => self.error = Some(error_text(&e)),
            },
            Reply::Translation(id, result) => self.translation.apply(id, result),
            _ => {}
        }
        None
    }

    fn preview(&mut self) {
        self.translation = translate::State::default();
        self.avoid_selection = true;
        let spans =
            if self.spans.is_empty() { self.hits.get(self.current).map(std::slice::from_ref).unwrap_or_default() } else { &self.spans };
        let waiting_for_text = self.block.is_some() && self.format == Format::Translate;
        self.output = (!spans.is_empty() || waiting_for_text).then(|| Output::new(self.page.excerpt(spans)));
        if matches!(self.format, Format::Table | Format::Markdown) && self.output.as_ref().is_some_and(|o| o.table.is_none()) {
            self.format = Format::Text;
        }
    }

    fn select_all(&mut self) {
        self.spans = self.page.all();
        self.block = self.area.map(rect_f);
        self.preview();
    }

    fn search(&mut self) {
        self.hits = self.page.matches(&self.query);
        self.current = 0;
        self.spans.clear();
        self.block = None;
        self.preview();
    }

    fn step(&mut self, previous: bool) {
        self.focus = true;
        let count = self.hits.len();
        if count == 0 {
            return;
        }
        self.spans.clear();
        self.block = None;
        self.current = (self.current + if previous { count - 1 } else { 1 }) % count;
        self.preview();
    }

    fn selected_area(&self) -> Option<PxRect> {
        self.block
            .or_else(|| self.spans.iter().map(|s| s.rect).reduce(Rect::union))
            .or_else(|| self.hits.get(self.current).map(|h| h.rect))
            .map(rect_px)
            .filter(|r| !r.is_empty())
    }

    fn pointer(&mut self, cx: &ViewCx, ctx: &Context, space: Space, input: &Input) -> Option<Span> {
        let Some(local) = input.pos else {
            if self.owner == cx.win && !input.down && self.drag.take().is_some() {
                self.preview();
            }
            return None;
        };
        let at = space.global(local);
        if input.over_ui && self.drag.is_none() {
            return None;
        }
        let hovered = self.page.word(at, input.double_click);
        ctx.set_cursor_icon(if hovered.is_some() || self.drag.is_some() { CursorIcon::Text } else { CursorIcon::Crosshair });
        if input.pressed {
            self.owner = cx.win;
            self.focus = false;
            self.drag = Some(self.page.start(at, input.alt));
            self.spans.clear();
            self.output = None;
            self.block = None;
            self.translation = translate::State::default();
        }
        if let Some(drag) = self.drag
            && self.owner == cx.win
        {
            let click = drag.start.distance(at) < 3.0 * space.ppp;
            self.block = if click {
                None
            } else {
                drag.area(at).map(|r| self.area.map_or(r, |area| r.intersect(rect_f(area)))).filter(|r| r.is_positive())
            };
            if !click {
                self.spans = self.page.drag(drag, at);
            }
            if input.released || !input.down {
                self.drag = None;
                if click {
                    self.spans = hovered.into_iter().collect();
                }
                self.preview();
            }
            return None;
        }
        hovered
    }

    pub fn show(&mut self, cx: &mut ViewCx, ctx: &Context, space: Space, safe: Rect, input: &Input, frozen: &Frozen) -> Option<Finish> {
        if input.secondary_pressed && !input.over_ui {
            return Some(Finish::Cancel);
        }
        let hovered = self.pointer(cx, ctx, space, input);
        let painter = ctx.layer_painter(LayerId::background());
        let p = palette(ctx);
        let screen = ctx.content_rect();
        let scope = self.area.map(|r| space.local_rect(rect_f(r)));
        if scope.is_some() {
            paint::scrim(&painter, p.scrim, screen, scope);
        }
        if let Some(rect) = self.block {
            paint::selection(&painter, &p, space, space.local_rect(rect), false);
        }
        let mark = |span: &Span, active: bool| {
            let rect = space.local_rect(span.rect).expand(1.0);
            if screen.intersects(rect) {
                let color = if active { p.accent } else { p.gold };
                painter.rect_filled(rect, 2.0, color.gamma_multiply(if active { 0.35 } else { 0.45 }));
                painter.rect_stroke(rect, 2.0, Stroke::new(if active { 1.5 } else { space.px() }, color), StrokeKind::Outside);
            }
        };
        for (i, hit) in self.hits.iter().enumerate() {
            mark(hit, self.spans.is_empty() && i == self.current);
        }
        for span in &self.spans {
            mark(span, true);
        }
        if let Some(word) = hovered {
            let r = space.local_rect(word.rect);
            painter.hline(r.x_range(), r.bottom() + 1.0, Stroke::new(1.5, p.accent));
        }
        if input.hotkey(Key::F, true, false) {
            self.owner = cx.win;
            self.focus = true;
        }
        if self.owner == cx.win {
            return self.panel(cx, ctx, safe, input, frozen, space);
        }
        None
    }
}
