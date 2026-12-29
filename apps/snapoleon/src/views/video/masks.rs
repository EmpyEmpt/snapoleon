//! Draw on the picture to add a mask, or explicitly key a new position at the playhead.

use egui::{Color32, CursorIcon, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, vec2};
use snap_core::{RectF, t, tf};
use snap_record::edit::Mask;
use snap_ui::{
    icon, palette, text,
    widgets::{Button, dropdown, icon_button, util},
};

use super::{Editor, ExportState, Panel, UploadState, timecode};

#[derive(Default)]
pub(super) struct Masks {
    pub items: Vec<Mask>,
    pub selected: usize,
    keying: bool,
    drag: Option<Pos2>,
}

pub(super) fn on_screen(picture: Rect, bounds: RectF) -> Rect {
    let point = |x, y| picture.min + vec2(x * picture.width(), y * picture.height());
    Rect::from_min_max(point(bounds.x, bounds.y), point(bounds.right(), bounds.bottom()))
}

impl Masks {
    pub fn reset_tool(&mut self) {
        self.keying = false;
        self.drag = None;
    }

    pub fn markers(&self) -> impl Iterator<Item = u64> + '_ {
        self.items.get(self.selected).into_iter().flat_map(|m| m.positions().iter().map(|p| p.0))
    }
}

impl Editor {
    fn masks_changed(&mut self) {
        self.masks.reset_tool();
        self.search.forget();
        // Never offer to share a stale, possibly unmasked file.
        self.export = ExportState::Idle;
        self.upload = UploadState::Idle;
    }

    pub(super) fn can_edit_masks(&self) -> bool {
        !matches!(self.export, ExportState::Running { .. }) && !matches!(self.upload, UploadState::Running(_))
    }

    pub(super) fn masks_panel(&mut self, ui: &mut Ui) {
        let p = palette(ui.ctx());
        ui.label(text::body_strong(t("video.mask.draw")));
        ui.label(text::dim(t("video.mask.notice")));
        if !self.can_edit_masks() {
            ui.label(text::dim(t("video.mask.busy")));
            return;
        }
        let masks = &mut self.masks;
        if masks.items.is_empty() {
            return;
        }
        ui.add_space(8.0);
        let remove = ui
            .horizontal(|ui| {
                let names: Vec<_> = (1..=masks.items.len()).map(|n| tf("video.mask.name", &[("n", &n.to_string())])).collect();
                let choices: Vec<_> = names.iter().enumerate().map(|(i, name)| (i, name.as_str())).collect();
                ui.spacing_mut().combo_width = ui.available_width() - 40.0;
                if util::with_control_name(ui, &t("video.mask.select"), |ui| dropdown(ui, "video-mask", &mut masks.selected, &choices))
                    .changed()
                {
                    masks.reset_tool();
                }
                icon_button(ui, icon::TRASH, &t("video.mask.remove"), None).clicked()
            })
            .inner;
        if remove {
            masks.items.remove(masks.selected);
            masks.selected = masks.selected.saturating_sub(1);
            self.masks_changed();
        }
        let masks = &mut self.masks;
        let Some(mask) = masks.items.get_mut(masks.selected) else { return };
        ui.label(text::dim(t("video.mask.track")));
        let label = t(if masks.keying { "common.cancel" } else { "video.mask.set" });
        if ui.add(Button::new(&label).min_width(ui.available_width())).clicked() {
            masks.keying = !masks.keying;
            self.playing = None;
        }
        if masks.keying {
            ui.label(text::body_strong(t("video.mask.redraw")).color(p.accent));
        }
        ui.add_space(8.0);
        ui.label(text::caption(t("video.mask.positions")));
        let mut seek = None;
        let mut remove = None;
        for &(ms, _) in mask.positions() {
            ui.horizontal(|ui| {
                let stamp = timecode(ms);
                if ui.add(Button::new(&stamp).icon(icon::SKIP_FORWARD).min_width(ui.available_width() - 40.0)).clicked() {
                    seek = Some(ms);
                }
                if mask.positions().len() > 1 && icon_button(ui, icon::X, &t("video.mask.remove_key"), None).clicked() {
                    remove = Some(ms);
                }
            });
        }
        if let Some(ms) = remove {
            mask.remove_position(ms);
            self.masks_changed();
        }
        if let Some(ms) = seek {
            self.playing = None;
            self.seek(ms);
        }
    }

    pub(super) fn draw_masks(&mut self, ui: &mut Ui, picture: Rect, shown_ms: u64) {
        let p = palette(ui.ctx());
        let editing = self.panel == Panel::Masks && self.can_edit_masks();
        for (i, mask) in self.masks.items.iter().enumerate() {
            let rect = on_screen(picture, mask.at(shown_ms));
            ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
            if editing && i == self.masks.selected {
                ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.5, p.accent), StrokeKind::Outside);
            }
        }
        if !editing || self.playing.is_some() || self.shown_key != self.wanted {
            self.masks.drag = None;
            return;
        }
        let response = ui.interact(picture, ui.scope_id().with("mask-draw"), Sense::drag()).on_hover_cursor(CursorIcon::Crosshair);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::GenericContainer, true, t("video.mask.draw")));
        if response.drag_started() {
            self.masks.drag = ui.input(|i| i.pointer.press_origin()).map(|pt| picture.clamp(pt));
        }
        let Some(start) = self.masks.drag else { return };
        let Some(end) = ui.input(|i| i.pointer.latest_pos()) else {
            self.masks.drag = None;
            return;
        };
        let rect = Rect::from_two_pos(picture.clamp(start), picture.clamp(end));
        ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
        ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.5, p.accent), StrokeKind::Outside);
        if !response.drag_stopped() {
            return;
        }
        self.masks.drag = None;
        if rect.width() < 3.0 || rect.height() < 3.0 {
            return;
        }
        let origin = rect.min - picture.min;
        let bounds = RectF::new(
            origin.x / picture.width(),
            origin.y / picture.height(),
            rect.width() / picture.width(),
            rect.height() / picture.height(),
        );
        let masks = &mut self.masks;
        if masks.keying {
            if !masks.items[masks.selected].set(shown_ms, bounds) {
                return;
            }
        } else if let Some(mask) = Mask::new(shown_ms, bounds) {
            masks.selected = masks.items.len();
            masks.items.push(mask);
        }
        self.masks_changed();
        ui.ctx().request_repaint();
    }
}
