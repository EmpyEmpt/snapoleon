//! One compact panel for finding, previewing and copying. The preview and
//! clipboard share the same underlying output, including whitespace in code.

use egui::{Align, Align2, Area, Context, Frame, Key, Layout, Order, Rect, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2, pos2};
use snap_capture::Frozen;
use snap_core::{t, tf};
use snap_ocr::OcrResult;
use snap_ui::{
    Palette, icon, text,
    widgets::{Button, ButtonKind, TextField, chip, divider, icon_button, spinner, tooltip, util},
};
use unicode_segmentation::UnicodeSegmentation;

use super::{Find, Finish, Input, Space, ViewCx};
use crate::views::text::table::{self, Table};

#[derive(PartialEq, Clone, Copy)]
pub(super) enum Format {
    Text,
    Code,
    Table,
    Markdown,
    Translate,
}

pub(super) struct Output {
    pub text: String,
    code: String,
    pub table: Option<Table>,
    markdown: String,
}

impl Output {
    pub fn new(ocr: OcrResult) -> Self {
        let text = ocr.text();
        let table = Table::detect(&text);
        let markdown = table.as_ref().map(Table::markdown).unwrap_or_default();
        Self { text, code: ocr.to_code(), table, markdown }
    }

    fn content(&self, format: Format) -> &str {
        match format {
            Format::Code => &self.code,
            Format::Markdown => &self.markdown,
            _ => &self.text,
        }
    }
}

impl Find {
    pub(super) fn panel(
        &mut self,
        cx: &mut ViewCx,
        ctx: &Context,
        safe: Rect,
        input: &Input,
        frozen: &Frozen,
        space: Space,
    ) -> Option<Finish> {
        let width = (safe.width() - 48.0).clamp(280.0, 490.0);
        let bottom = self.bottom;
        let y = if bottom { safe.bottom() - 16.0 } else { safe.top() + 16.0 };
        let response = Area::new(egui::Id::unique("snap-find"))
            .order(Order::Foreground)
            .pivot(if bottom { Align2::CENTER_BOTTOM } else { Align2::CENTER_TOP })
            .fixed_pos(pos2(safe.center().x, y))
            .constrain_to(safe)
            .sense(Sense::hover())
            .show(ctx, |ui| {
                let p = Palette::of(ui);
                Frame::new()
                    .fill(p.elevated)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(14)
                    .inner_margin(12)
                    .shadow(p.shadow())
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        let mut close = false;
                        let mut copy = false;

                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let label = t("overlay.find.label");
                            snap_ui::ensure_text_fonts(ui.ctx(), &self.query);
                            let field = util::with_control_name(ui, &label, |ui| {
                                // Keep the search text legible when controls need their own row.
                                let width = if width < 370.0 { width } else { width - 210.0 };
                                ui.add(
                                    TextField::new(&mut self.query).hint(&label).icon(icon::MAGNIFYING_GLASS).clearable(true).width(width),
                                )
                            });
                            if std::mem::take(&mut self.focus) {
                                field.request_focus();
                            }
                            if field.changed() {
                                self.search();
                            }
                            let query_selected = field.has_focus()
                                && TextEdit::load_state(ctx, field.id)
                                    .and_then(|state| state.cursor.char_range())
                                    .is_some_and(|r| r.primary != r.secondary);
                            copy = !query_selected
                                && (input.hotkey(Key::C, true, false) || ui.input(|i| i.events.contains(&egui::Event::Copy)));
                            if self.pending == 0 && input.hotkey(Key::A, true, false) && (!field.has_focus() || self.query.is_empty()) {
                                self.select_all();
                            }
                            let count = self.hits.len();
                            ui.allocate_ui_with_layout(Vec2::new(68.0, 32.0), Layout::left_to_right(Align::Center), |ui| {
                                ui.set_min_width(68.0);
                                ui.add_space(12.0);
                                if self.pending > 0 {
                                    spinner(ui);
                                } else if !self.query.trim().is_empty() {
                                    let current = if count == 0 { 0 } else { self.current + 1 };
                                    let total = if count == 0 { String::from("0") } else { format!("{current}/{count}") };
                                    let status = ui.label(text::mono_text(total).color(p.text_dim));
                                    ui.ctx().accesskit_node_builder(status.id, |node| {
                                        node.set_label(if count == 0 {
                                            t("overlay.find.no_match").into_owned()
                                        } else {
                                            tf("overlay.find.match", &[("current", &current.to_string()), ("total", &count.to_string())])
                                        });
                                    });
                                } else if !self.page.ocr.is_empty()
                                    && icon_button(ui, icon::SELECTION_ALL, &t("overlay.find.select_all"), Some("CmdOrCtrl+A")).clicked()
                                {
                                    self.select_all();
                                }
                            });
                            ui.add_enabled_ui(count > 0, |ui| {
                                let prev = icon_button(ui, icon::CARET_UP, &t("overlay.find.previous"), Some("Shift+Enter")).clicked();
                                let next = icon_button(ui, icon::CARET_DOWN, &t("overlay.find.next"), Some("Enter")).clicked();
                                let enter =
                                    input.pressed_key(Key::Enter) && !input.ctrl && !input.alt && (field.has_focus() || field.lost_focus());
                                if prev || next || enter {
                                    self.step(prev || (enter && input.shift));
                                }
                            });
                            let dock = if self.bottom { icon::ARROW_UP } else { icon::ARROW_DOWN };
                            if icon_button(ui, dock, &t("overlay.find.dock"), None).clicked() {
                                self.bottom = !self.bottom;
                            }
                            close = icon_button(ui, icon::X, &t("overlay.action.close"), Some("Esc")).clicked();
                        });
                        if std::mem::take(&mut self.avoid_selection) {
                            let overlap = self.selected_area().map(|r| space.local_rect(super::rect_f(r)));
                            if let Some(selected) = overlap.filter(|r| safe.intersects(*r)) {
                                if selected.top() < safe.top() + 236.0 && selected.center().y < safe.center().y {
                                    self.bottom = true;
                                }
                                if selected.bottom() > safe.bottom() - 236.0 && selected.center().y > safe.center().y {
                                    self.bottom = false;
                                }
                            }
                            ctx.request_repaint();
                        }
                        if let Some(error) = &self.error {
                            ui.label(egui::RichText::new(error).color(p.danger));
                        }
                        if self.output.is_some() {
                            divider(ui);
                            if self.actions(ui, cx, copy, frozen) {
                                close = true;
                            }
                        } else if self.drag.is_none() && (self.error.is_none() || !self.page.ocr.is_empty()) {
                            let key = if self.pending > 0 {
                                "overlay.find.scanning"
                            } else if self.page.ocr.is_empty() {
                                "text.empty.body"
                            } else if !self.query.trim().is_empty() {
                                "overlay.find.no_match"
                            } else {
                                "overlay.find.hint"
                            };
                            ui.label(text::dim(t(key)));
                        }
                        close.then_some(Finish::Cancel)
                    })
                    .inner
            });
        if bottom != self.bottom {
            ctx.request_repaint();
        }
        response.inner
    }

    fn actions(&mut self, ui: &mut Ui, cx: &mut ViewCx, mut copy: bool, frozen: &Frozen) -> bool {
        let Some(output) = self.output.as_ref() else { return false };
        if output.text.is_empty() {
            return self.translate_panel(ui, cx, frozen, copy);
        }
        let table = output.table.is_some();
        let options = [
            (Format::Text, "text.title"),
            (Format::Code, "overlay.find.code"),
            (Format::Table, "text.table.title"),
            (Format::Markdown, "overlay.find.markdown"),
            (Format::Translate, "overlay.find.translation"),
        ];
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (format, key) in options {
                if !table && matches!(format, Format::Table | Format::Markdown) {
                    continue;
                }
                if chip(ui, &t(key), self.format == format).clicked() {
                    self.format = format;
                }
            }
        });
        if self.format == Format::Translate {
            return self.translate_panel(ui, cx, frozen, copy);
        }
        let max_height = (ui.ctx().content_rect().height() * 0.22).clamp(48.0, 148.0);
        let content = output.content(self.format);
        if self.format == Format::Table
            && let Some(table) = output.table.as_ref()
        {
            snap_ui::ensure_text_fonts(ui.ctx(), &output.text);
            table::show(ui, table, max_height);
        } else {
            preview(ui, content, self.format != Format::Text, max_height);
        }
        ui.horizontal(|ui| {
            let caption = text::caption(match self.format {
                Format::Code => t("overlay.find.code_tip").into_owned(),
                Format::Table | Format::Markdown => {
                    let table = output.table.as_ref();
                    let size = table.map(|t| format!("{} × {}", t.rows.len(), t.cols)).unwrap_or_default();
                    tf("overlay.find.cells", &[("size", &size)])
                }
                _ => tf("overlay.find.chars", &[("count", &content.graphemes(true).count().to_string())]),
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = match self.format {
                    Format::Code => "overlay.find.copy_code",
                    Format::Table => "text.copy_table",
                    Format::Markdown => "text.table.markdown",
                    _ => "text.copy",
                };
                copy |=
                    tooltip(ui.add(Button::new(&t(label)).kind(ButtonKind::Primary).icon(icon::COPY)), "", Some("CmdOrCtrl+C")).clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(caption).wrap());
                });
            });
        });
        if copy {
            if self.format == Format::Table
                && let Some(table) = &output.table
            {
                self.copy.start(cx, table.tsv(), Some(table.html()));
            } else {
                self.copy.start(cx, content.to_owned(), None);
            }
        }
        false
    }
}

pub(super) fn preview(ui: &mut Ui, content: &str, mono: bool, height: f32) {
    snap_ui::ensure_text_fonts(ui.ctx(), content);
    ScrollArea::new([mono, true]).id_salt(ui.next_auto_id()).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        #[cfg(target_os = "macos")]
        if crate::views::text::native::label(ui, content, mono) {
            return;
        }
        let label = if mono { text::mono_text(content) } else { egui::RichText::new(content) };
        let mut label = egui::Label::new(label).selectable(false);
        if mono {
            label = label.extend();
        }
        ui.add(label);
    });
}
