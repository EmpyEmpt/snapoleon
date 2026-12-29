//! On-demand recording search, progress, matching occurrences and timeline jumps.

use egui::{Key, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2};
use snap_core::{Result, t, tf};
use snap_ui::{
    icon, palette, radius, text,
    widgets::{Button, ButtonKind, progress_sized, search_field, util},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::{
    Editor, Msg, ViewCx,
    index::{Sample, fold, scan, step_sec},
    timecode,
};

#[derive(Default)]
pub(super) struct Search {
    query: String,
    folded: String,
    pub focus: bool,
    cancel: Option<Arc<AtomicBool>>,
    samples: Vec<Sample>,
    hits: Vec<(usize, usize)>,
    previous_matched: bool,
    jump_to_first: bool,
    error: Option<String>,
}

impl Drop for Search {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Search {
    pub fn forget(&mut self) {
        self.clear();
        self.query.clear();
        self.folded.clear();
    }

    /// Wait for the worker's last message before admitting another scan. Late results from a
    /// cancelled scan must never bring back text that a new mask was meant to cover.
    pub fn clear(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        self.samples.clear();
        self.hits.clear();
        self.previous_matched = false;
        self.jump_to_first = false;
        self.error = None;
    }

    pub fn finish(&mut self, result: Result<()>) {
        if self.cancel.take().is_some_and(|c| !c.load(Ordering::Relaxed)) {
            self.error = result.err().map(|e| crate::notices::error_text(&e));
        }
    }

    pub fn push(&mut self, sample: Sample) -> Option<u64> {
        if self.cancel.as_ref().is_some_and(|c| !c.load(Ordering::Relaxed)) {
            self.samples.push(sample);
            self.match_sample(self.samples.len() - 1);
            if self.jump_to_first && !self.hits.is_empty() {
                self.jump_to_first = false;
                return Some(self.samples[self.hits[0].0].ms);
            }
        }
        None
    }

    fn match_sample(&mut self, index: usize) {
        if self.folded.is_empty() {
            return;
        }
        let found = self.samples[index].lines.iter().position(|l| l.folded.contains(&self.folded));
        // A persistent title should produce one jump, until it disappears and returns.
        if let Some(line) = found
            && !self.previous_matched
        {
            self.hits.push((index, line));
        }
        self.previous_matched = found.is_some();
    }

    fn filter(&mut self) {
        self.folded = fold(&self.query);
        self.hits.clear();
        self.previous_matched = false;
        for i in 0..self.samples.len() {
            self.match_sample(i);
        }
    }

    pub fn markers(&self) -> impl Iterator<Item = u64> + '_ {
        self.hits.iter().map(|&(i, _)| self.samples[i].ms)
    }

    pub fn highlight(&self, ui: &Ui, picture: Rect, ms: u64) {
        if self.folded.is_empty() {
            return;
        }
        let Ok(i) = self.samples.binary_search_by_key(&ms, |s| s.ms) else { return };
        let p = palette(ui.ctx());
        let painter = ui.painter().with_clip_rect(picture);
        for line in self.samples[i].lines.iter().filter(|l| l.folded.contains(&self.folded)) {
            let rect = super::masks::on_screen(picture, line.bounds).expand(3.0);
            painter.rect_filled(rect, 3.0, p.gold.gamma_multiply(0.18));
            painter.rect_stroke(rect, 3.0, Stroke::new(1.5, p.gold), StrokeKind::Outside);
        }
    }
}

impl Editor {
    pub(super) fn start_scan(&mut self, cx: &ViewCx, jump_query: Option<String>) {
        self.search.clear();
        if let Some(query) = jump_query {
            self.search.query = query;
            self.search.filter();
            self.search.jump_to_first = true;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.search.cancel = Some(cancel.clone());
        let (path, info, handle) = (self.path.clone(), self.info.clone(), cx.handle());
        let (settings, masks) = (cx.settings.ocr.clone(), self.masks.items.clone());
        cx.spawn(move || Msg::Scanned(scan(&path, &info, &settings, &masks, &cancel, |sample| handle.send(Msg::Sample(sample)))));
    }

    pub(super) fn find_panel(&mut self, ui: &mut Ui, cx: &ViewCx) {
        let search = &mut self.search;
        let p = palette(ui.ctx());
        let label = t("video.find.label");
        ui.label(text::body_strong(&*label));
        let input = util::with_control_name(ui, &label, |ui| search_field(ui, &mut search.query, &t("video.find.hint")));
        if std::mem::take(&mut search.focus) {
            input.request_focus();
        }
        if input.changed() {
            search.filter();
        }
        let enter = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let step = step_sec(self.info.duration_ms);
        let total = self.info.duration_ms.max(1).div_ceil(step * 1000);
        ui.label(text::caption(tf("video.find.scope", &[("n", &step.to_string())])));
        if let Some(message) = &search.error {
            ui.label(text::body_strong(t("video.find.failed")).color(p.danger));
            ui.label(text::dim(message));
        }
        if let Some(cancel) = &search.cancel {
            let stopping = cancel.load(Ordering::Relaxed);
            let progress = search.samples.len() as f32 / total as f32;
            ui.horizontal(|ui| {
                ui.label(text::mono_text(format!("{} / {total}", search.samples.len())));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(!stopping, Button::new(&t("common.cancel"))).clicked() {
                        search.clear();
                    }
                });
            });
            progress_sized(ui, progress, ui.available_width());
        } else if search.samples.is_empty() {
            if ui
                .add(
                    Button::new(&t("video.find.scan"))
                        .icon(icon::MAGNIFYING_GLASS)
                        .kind(ButtonKind::Primary)
                        .min_width(ui.available_width()),
                )
                .clicked()
                || enter
            {
                search.focus = true;
                self.start_scan(cx, None);
            }
            return;
        } else {
            ui.horizontal(|ui| {
                ui.label(text::caption(tf(
                    "video.find.done",
                    &[("n", &search.samples.len().to_string()), ("engine", &search.samples[0].engine)],
                )));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(Button::new(&t("video.find.clear")).kind(ButtonKind::Ghost)).clicked() {
                        search.forget();
                    }
                });
            });
        }
        if search.folded.is_empty() || search.samples.is_empty() {
            return;
        }
        if search.hits.is_empty() {
            if search.cancel.is_none() {
                ui.label(text::dim(t("video.find.empty")));
            }
            return;
        }
        ui.add_space(4.0);
        let mut seek = enter.then(|| search.samples[search.hits[0].0].ms);
        for &(i, line) in &search.hits {
            let sample = &search.samples[i];
            let line = &sample.lines[line];
            let stamp = timecode(sample.ms);
            let selected = self.playhead_ms == sample.ms;
            let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 52.0), Sense::click());
            response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, format!("{stamp}  {}", line.text)));
            if response.clicked() {
                seek = Some(sample.ms);
            }
            if ui.is_rect_visible(rect) {
                let fill = if selected { p.accent_soft } else { p.hover().gamma_multiply(util::hover_anim(ui, &response)) };
                ui.painter().rect_filled(rect, radius::CONTROL, fill);
                let top = pos2(rect.left() + 8.0, rect.top() + 7.0);
                ui.painter().galley(top, util::layout(ui, &stamp, &text::mono(), p.text_dim), p.text_dim);
                util::paint_icon(ui, pos2(rect.right() - 16.0, top.y + 7.0), icon::ARROW_RIGHT, 14.0, p.text_dim);
                let mut job = egui::text::LayoutJob::simple_singleline(line.text.clone(), text::body_style().resolve(ui.style()), p.text);
                job.wrap.max_width = rect.width() - 16.0;
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                ui.painter().galley(top + Vec2::new(0.0, 19.0), ui.painter().layout_job(job), p.text);
                util::focus_ring(ui, &response, rect, radius::CONTROL);
            }
        }
        if let Some(ms) = seek {
            self.playing = None;
            self.seek(ms);
        }
    }
}
