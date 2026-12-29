//! Translation always requires an explicit action. Starting a live session also
//! requires an unambiguous rectangular source inside a single window.

use std::sync::{Arc, Weak};

use egui::Ui;
use snap_capture::Frozen;
use snap_core::{
    Error, Result, Settings,
    settings::{AiSettings, TranslateProvider, TranslateSettings},
    t, tf,
};
use snap_engine::Engine;
use snap_ui::{
    Palette, icon, text,
    widgets::{Button, ButtonKind, spinner},
};

use super::{Find, Reply, ViewCx, live, panel::preview, rect_px};
use crate::{
    commands::Command,
    notices::error_text,
    views::{
        settings::SettingsPage,
        text::{target_dropdown, translation_ready},
    },
};

/// Keep the service whose name the user saw when they agreed to translate.
/// A settings change cannot redirect an existing session to another endpoint.
#[derive(Clone)]
pub(super) struct Provider {
    translate: TranslateSettings,
    ai: AiSettings,
}

impl Provider {
    fn new(settings: &Settings) -> Self {
        Self { translate: settings.translate.clone(), ai: settings.ai.clone() }
    }

    pub fn ensure_current(&self, engine: &Engine) -> Result<()> {
        let current = engine.settings();
        if current.translate != self.translate || (self.translate.provider == TranslateProvider::Ai && current.ai != self.ai) {
            return Err(Error::invalid(t("overlay.live.provider_changed")));
        }
        if engine.policy().disable_ai {
            return Err(Error::Policy(t("engine.error.ai_disabled").into_owned()));
        }
        Ok(())
    }

    pub fn send(&self, engine: &Engine, text: &str, target: &str, id: &Weak<()>) -> Result<String> {
        self.ensure_current(engine)?;
        if id.strong_count() == 0 {
            return Err(Error::Cancelled);
        }
        let reply = snap_ai::translate(text, target, &self.translate, &self.ai, &*engine.secrets())?;
        if reply.trim().is_empty() {
            return Err(Error::invalid(t("overlay.find.no_translation")));
        }
        Ok(reply)
    }
}

#[derive(Default)]
pub(super) enum State {
    #[default]
    Idle,
    Waiting(Arc<()>),
    Ready(String),
    Failed(String),
}

impl State {
    pub fn apply(&mut self, id: Weak<()>, result: Result<String>) {
        if let Self::Waiting(pending) = self
            && id.ptr_eq(&Arc::downgrade(pending))
        {
            *self = match result {
                Ok(text) => Self::Ready(text),
                Err(e) => Self::Failed(error_text(&e)),
            };
        }
    }
}

impl Find {
    pub(super) fn translate_panel(&mut self, ui: &mut Ui, cx: &mut ViewCx, frozen: &Frozen, copy: bool) -> bool {
        let Some(output) = self.output.as_ref() else { return false };
        if output.text.is_empty() {
            ui.label(text::dim(t("text.empty.title")));
        } else {
            preview(ui, &output.text, false, 64.0);
        }
        if cx.engine.policy().disable_ai {
            ui.label(text::dim(t("engine.error.ai_disabled")));
            return false;
        }
        if !translation_ready(cx.settings) {
            ui.label(text::dim(t("text.translate_off")));
            if ui.add(Button::new(&t("text.translate_setup")).icon(icon::GEAR)).clicked() {
                cx.push(Command::OpenSettings { page: Some(SettingsPage::TextAi) });
                return true;
            }
            return false;
        }
        let service = t(match cx.settings.translate.provider {
            TranslateProvider::DeepL { .. } => "settings.text_ai.provider.deepl",
            TranslateProvider::Ai => "settings.text_ai.provider.ai",
            TranslateProvider::LibreTranslate { .. } => "settings.text_ai.provider.libre",
            TranslateProvider::None => return false,
        });
        let source = self.block.and_then(|r| live::Source::from_area(frozen, rect_px(r), self.fixture.as_deref()));
        let warning = if source.is_some() { "overlay.live.send" } else { "overlay.find.send" };
        ui.label(text::dim(tf(warning, &[("service", &service)])));
        if source.is_none() {
            ui.label(text::caption(t("overlay.live.select")));
        }
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if target_dropdown(ui, &mut self.target).changed() {
                self.translation = State::Idle;
            }
            if matches!(self.translation, State::Waiting(_)) {
                spinner(ui);
                ui.label(text::dim(t("text.translating")));
            } else {
                if ui
                    .add_enabled(
                        !output.text.is_empty() && !self.target.trim().is_empty(),
                        Button::new(&t("text.translate")).icon(icon::TRANSLATE),
                    )
                    .clicked()
                    && !cx.shell.offscreen()
                {
                    let token = Arc::new(());
                    let id = Arc::downgrade(&token);
                    self.translation = State::Waiting(token);
                    let (engine, text, target) = (cx.engine.clone(), output.text.clone(), self.target.clone());
                    let provider = Provider::new(cx.settings);
                    cx.spawn(move || {
                        let result = provider.send(&engine, &text, &target, &id);
                        Reply::Translation(id, result)
                    });
                }
                if let Some(source) = source
                    && ui.add_enabled(!self.target.trim().is_empty(), Button::new(&t("overlay.live.start")).icon(icon::PLAY)).clicked()
                    && !cx.shell.offscreen()
                {
                    let target = self.target.clone();
                    let settings = Provider::new(cx.settings);
                    cx.push(Command::Open(Box::new(move |cx| live::open(cx, source, target, settings))));
                    close = true;
                }
            }
        });
        match &self.translation {
            State::Ready(translation) => {
                preview(ui, translation, false, 96.0);
                if copy || ui.add(Button::new(&t("text.translation.copy")).kind(ButtonKind::Primary).icon(icon::COPY)).clicked() {
                    self.copy.start(cx, translation.clone(), None);
                }
            }
            State::Failed(reason) => {
                ui.label(egui::RichText::new(reason).color(Palette::of(ui).danger));
            }
            _ => {}
        }
        close
    }
}
