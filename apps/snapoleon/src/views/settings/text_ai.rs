//! Text and AI: OCR engines and languages, translation, the AI endpoint.

use egui::Ui;
use snap_core::{
    settings::{AiSettings, OcrEngine, OcrSettings, SokolMode, TranslateProvider, TranslateSettings},
    tf,
};
use snap_ui::{Tone, icon, space, text, widgets};

use super::kit::{self, Msg, Pick, Rows, SecretSlot, field_mono, managed_banner, opts, s, wrap};
use crate::views::ViewCx;

#[derive(Default)]
pub struct State {
    translate_secret: SecretSlot,
    ai_secret: SecretSlot,
    testing: bool,
    ai_test: Option<Result<String, String>>,
    /// Set by the "check again" button; the window re-runs the probe.
    pub reprobe: bool,
}

impl State {
    pub fn on_msg(&mut self, msg: Msg) -> Option<Msg> {
        match msg {
            Msg::AiTested(result) => {
                self.testing = false;
                self.ai_test = Some(result);
                None
            }
            other => Some(other),
        }
    }
}

/// Languages offered as chips next to whatever the system reports, as (BCP-47 code, native name).
const LANGUAGES: [(&str, &str); 13] = [
    ("en", "English"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("es", "Español"),
    ("it", "Italiano"),
    ("pt", "Português"),
    ("pl", "Polski"),
    ("tr", "Türkçe"),
    ("zh", "中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

/// A language code the OCR engine reports ("th-TH", "yue-Hans") as "Thai (th-TH)", or the bare code when the
/// language has no name in the locale files.
fn language_label(code: &str) -> String {
    if let Some((_, name)) = LANGUAGES.iter().find(|(tag, _)| *tag == code) {
        return format!("{name} ({code})");
    }
    let primary = code.split(['-', '_']).next().unwrap_or(code).to_ascii_lowercase();
    let key = format!("settings.text_ai.lang.{primary}");
    let name = snap_core::t(&key);
    if name == key { code.to_owned() } else { format!("{name} ({code})") }
}

#[derive(Clone, Copy, PartialEq)]
enum Provider {
    None,
    Libre,
    DeepL,
    Ai,
}

impl Provider {
    fn of(p: &TranslateProvider) -> Self {
        match p {
            TranslateProvider::None => Provider::None,
            TranslateProvider::LibreTranslate { .. } => Provider::Libre,
            TranslateProvider::DeepL { .. } => Provider::DeepL,
            TranslateProvider::Ai => Provider::Ai,
        }
    }

    fn fresh(self) -> TranslateProvider {
        match self {
            Provider::None => TranslateProvider::None,
            Provider::Libre => TranslateProvider::LibreTranslate { url: "https://libretranslate.com".into() },
            Provider::DeepL => TranslateProvider::DeepL { free_api: true },
            Provider::Ai => TranslateProvider::Ai,
        }
    }
}

pub fn show(ui: &mut Ui, rc: &mut Rows, st: &mut State, cx: &mut ViewCx, set: &mut snap_core::Settings) {
    // The language chips carry native names, including the CJK ones.
    snap_ui::ensure_cjk(ui.ctx(), "中文日本語한국어");
    ocr(ui, rc, st, cx, &mut set.ocr);
    translate(ui, rc, st, cx, &mut set.translate);
    ai(ui, rc, st, cx, &mut set.ai);
}

fn engine_label(engine: OcrEngine) -> String {
    s(match engine {
        OcrEngine::Auto => "text_ai.engine.auto",
        OcrEngine::Native => "text_ai.engine.native",
        OcrEngine::Tesseract => "text_ai.engine.tesseract",
        OcrEngine::Ocrs => "text_ai.engine.ocrs",
    })
}

fn ocr_choice(ui: &mut Ui, rc: &mut Rows, o: &mut OcrSettings) -> SokolMode {
    // One menu, two saved preferences. Picking Sokol keeps the user's regular engine intact.
    let standard = |engine| ((SokolMode::Off, engine), engine_label(engine));
    let mut engines = vec![standard(OcrEngine::Auto)];
    let mut mode = SokolMode::Off;
    if snap_ocr::sokol_compiled() {
        mode = o.sokol_mode;
        engines.push(((SokolMode::Auto, o.engine), s("text_ai.engine.sokol_auto")));
        engines.push(((SokolMode::Only, o.engine), s("text_ai.engine.sokol")));
    }
    engines.extend([standard(OcrEngine::Native), standard(OcrEngine::Tesseract), standard(OcrEngine::Ocrs)]);
    let desc = match mode {
        SokolMode::Off if snap_ocr::sokol_compiled() => s("text_ai.ocr_engine.with_sokol"),
        SokolMode::Off => s("text_ai.ocr_engine.desc"),
        SokolMode::Auto if !snap_ocr::sokol_supports_languages(&o.languages) => {
            tf("settings.text_ai.ocr_engine.sokol_vision", &[("engine", &engine_label(o.engine))])
        }
        SokolMode::Auto => tf("settings.text_ai.ocr_engine.sokol_auto", &[("engine", &engine_label(o.engine))]),
        SokolMode::Only => tf("settings.text_ai.ocr_engine.sokol_only", &[("engine", &engine_label(o.engine))]),
    };
    let mut choice = (mode, o.engine);
    rc.row_raw(ui, false, &s("text_ai.ocr_engine.label"), &desc, |ui| {
        ui.spacing_mut().combo_width = kit::CHOICE_WIDTH;
        if kit::dd(ui, "text_ai.ocr_engine", &mut choice, &engines).changed() {
            (o.sokol_mode, o.engine) = choice;
            snap_ocr::prewarm(o);
        }
    });
    choice.0
}

// A saved "en-US" must be visible and removable through the "en" chip that represents it.
fn chip_covers(chip: &str, tag: &str) -> bool {
    chip.eq_ignore_ascii_case(tag) || tag.split_once(['-', '_']).is_some_and(|(primary, _)| chip.eq_ignore_ascii_case(primary))
}

fn ocr(ui: &mut Ui, rc: &mut Rows, st: &mut State, cx: &mut ViewCx, o: &mut OcrSettings) {
    let statuses: Option<Vec<(OcrEngine, bool, String)>> =
        rc.env.probe.as_ref().map(|p| p.ocr.iter().map(|e| (e.engine, e.available, e.note.clone())).collect());
    let tesseract_langs: Vec<String> = rc.env.probe.as_ref().map(|p| p.ocr_tesseract_langs.clone()).unwrap_or_default();
    let mut languages: Vec<(String, String)> =
        LANGUAGES.iter().map(|(code, name)| ((*code).to_owned(), format!("{name} ({code})"))).collect();
    // Sokol can read languages without a matching system OCR language pack installed.
    let sokol = if o.sokol_mode == SokolMode::Auto { snap_ocr::sokol_languages() } else { &[] };
    let extra = rc.env.probe.iter().flat_map(|p| p.ocr_native_langs.iter()).chain(o.languages.iter()).map(String::as_str);
    let extra = sokol.iter().copied().chain(extra);
    for code in extra {
        if !languages.iter().any(|(chip, _)| chip_covers(chip, code)) {
            languages.push((code.to_owned(), language_label(code)));
        }
    }

    rc.section(ui, &s("text_ai.section.ocr"), |ui, rc| {
        let mode = ocr_choice(ui, rc, o);
        let uses_tesseract = mode == SokolMode::Off && matches!(o.engine, OcrEngine::Tesseract | OcrEngine::Auto);
        if mode == SokolMode::Only {
            rc.row_raw(ui, false, &s("text_ai.ocr_languages.label"), "", |ui| {
                let supported = snap_ocr::sokol_languages();
                let count = supported.len().to_string();
                let labels = supported.iter().map(|code| language_label(code)).collect::<Vec<_>>().join(", ");
                ui.label(tf("settings.text_ai.ocr_languages.sokol", &[("count", &count)])).on_hover_text(labels);
            });
        } else {
            rc.stacked(ui, false, "text_ai.ocr_languages", |ui| {
                wrap(ui, |ui| {
                    for (code, label) in &languages {
                        let on = o.languages.iter().any(|tag| chip_covers(code, tag));
                        if widgets::chip(ui, label, on).clicked() {
                            if on {
                                o.languages.retain(|tag| !chip_covers(code, tag));
                            } else {
                                o.languages.push(code.clone());
                            }
                            snap_ocr::prewarm(o);
                        }
                    }
                });
                if o.languages.is_empty() {
                    kit::note(ui, &s("text_ai.ocr_languages.system"));
                }
                if uses_tesseract && !tesseract_langs.is_empty() {
                    kit::note(ui, &tf("settings.text_ai.tesseract_installed", &[("langs", &tesseract_langs.join(", "))]));
                }
            });
        }
        if mode == SokolMode::Off {
            let hint = s("text_ai.tesseract_hint");
            rc.row(ui, "text_ai.tesseract_path", |ui| {
                kit::path_field(ui, cx, &mut o.tesseract_path, &hint, Pick::TesseractPath, 320.0);
            });
        }
        rc.stacked(ui, false, "text_ai.engines", |ui| match &statuses {
            None => {
                ui.horizontal(|ui| {
                    widgets::spinner(ui);
                    ui.label(text::dim(s("probing")));
                });
            }
            Some(list) => {
                if snap_ocr::sokol_compiled() {
                    ui.horizontal(|ui| {
                        ui.label(text::body_strong(s("text_ai.engine.sokol")));
                        // Checking the active device never forces the model to load on the UI thread.
                        if snap_ocr::sokol_device().is_some() {
                            widgets::badge(ui, &s("text_ai.available"), Tone::Success);
                        } else {
                            widgets::badge(ui, &s("text_ai.sokol_included"), Tone::Neutral);
                        }
                    });
                    ui.add_space(space::XS);
                }
                for (engine, available, note) in list {
                    ui.horizontal(|ui| {
                        ui.label(text::body_strong(engine_label(*engine)));
                        let (label, tone) =
                            if *available { (s("text_ai.available"), Tone::Success) } else { (s("text_ai.unavailable"), Tone::Warning) };
                        widgets::badge(ui, &label, tone);
                    });
                    if !note.is_empty() {
                        ui.add(egui::Label::new(text::caption(note.as_str())).wrap());
                    }
                    ui.add_space(space::XS);
                }
                if widgets::ghost_button(ui, &s("text_ai.check_again")).clicked() {
                    st.reprobe = true;
                }
            }
        });
    });
}

fn translate(ui: &mut Ui, rc: &mut Rows, st: &mut State, cx: &mut ViewCx, t: &mut TranslateSettings) {
    let providers = opts(&[
        (Provider::None, "settings.text_ai.provider.none"),
        (Provider::Libre, "settings.text_ai.provider.libre"),
        (Provider::DeepL, "settings.text_ai.provider.deepl"),
        (Provider::Ai, "settings.text_ai.provider.ai"),
    ]);
    let mut targets: Vec<(String, String)> =
        LANGUAGES.iter().map(|(code, name)| ((*code).to_owned(), format!("{name} ({code})"))).collect();
    for code in crate::views::text::LANGUAGES {
        if !targets.iter().any(|(c, _)| c == code) {
            targets.push((code.to_owned(), language_label(code)));
        }
    }
    if !targets.iter().any(|(c, _)| *c == t.target_lang) {
        targets.push((t.target_lang.clone(), language_label(&t.target_lang)));
    }

    let locked = rc.env.policy.disable_ai;
    ui.add_enabled_ui(!locked, |ui| {
        rc.section(ui, &s("text_ai.section.translate"), |ui, rc| {
            let before = Provider::of(&t.provider);
            let mut provider = before;
            rc.choice(ui, "text_ai.provider", &mut provider, &providers);
            if provider != before {
                t.provider = provider.fresh();
                st.translate_secret.reset();
            }
            rc.choice(ui, "text_ai.target_lang", &mut t.target_lang, &targets);
            match &mut t.provider {
                TranslateProvider::LibreTranslate { url } => {
                    rc.row(ui, "text_ai.libre_url", |ui| field_mono(ui, url, "https://libretranslate.example.com", 320.0));
                    st.translate_secret.row(ui, rc, "text_ai.translate_key", cx, &mut t.secret_ref, "translate:key");
                }
                TranslateProvider::DeepL { free_api } => {
                    rc.toggle(ui, "text_ai.deepl_free", free_api);
                    st.translate_secret.row(ui, rc, "text_ai.translate_key", cx, &mut t.secret_ref, "translate:key");
                }
                TranslateProvider::Ai | TranslateProvider::None => {}
            }
        });
    });
}

fn ai(ui: &mut Ui, rc: &mut Rows, st: &mut State, cx: &mut ViewCx, a: &mut AiSettings) {
    let locked = rc.env.policy.disable_ai;
    if locked {
        managed_banner(ui, &s("text_ai.ai_disabled"));
    }
    ui.add_enabled_ui(!locked, |ui| {
        rc.section(ui, &s("text_ai.section.ai"), |ui, rc| {
            rc.toggle(ui, "text_ai.ai_enabled", &mut a.enabled);
            rc.toggle(ui, "text_ai.smart_names", &mut a.smart_names);
            rc.text(ui, "text_ai.endpoint", &mut a.endpoint, "http://127.0.0.1:11434/v1", true, 320.0);
            rc.text(ui, "text_ai.model", &mut a.model, "qwen3:8b", true, 220.0);
            rc.text(ui, "text_ai.vision_model", &mut a.vision_model, "qwen2.5vl:7b", true, 220.0);
            st.ai_secret.row(ui, rc, "text_ai.ai_key", cx, &mut a.secret_ref, "ai:key");
            rc.row(ui, "text_ai.test", |ui| {
                if st.testing {
                    widgets::spinner(ui);
                    ui.label(text::dim(s("text_ai.testing")));
                } else if widgets::secondary_button(ui, &s("text_ai.test.button")).clicked() {
                    st.testing = true;
                    st.ai_test = None;
                    let settings = a.clone();
                    let secrets = cx.engine.secrets();
                    cx.spawn(move || {
                        Msg::AiTested(snap_ai::Ai::new(&settings, &*secrets).test().map_err(|e| crate::notices::error_text(&e)))
                    });
                }
            });
            match &st.ai_test {
                Some(Ok(message)) => rc.content(ui, |ui| status_line(ui, true, message)),
                Some(Err(message)) => rc.content(ui, |ui| status_line(ui, false, message)),
                None => {}
            }
            rc.content(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.label(text::dim(icon::SHIELD_CHECK.to_string()));
                    ui.add(egui::Label::new(text::caption(s("text_ai.privacy_note"))).wrap());
                });
            });
        });
    });
}

fn status_line(ui: &mut Ui, ok: bool, message: &str) {
    let tone = if ok { Tone::Success } else { Tone::Danger };
    let p = snap_ui::Palette::of(ui);
    let glyph = if ok { icon::CHECK_CIRCLE } else { icon::WARNING_CIRCLE };
    ui.horizontal_top(|ui| {
        ui.label(egui::RichText::new(glyph).color(p.tone(tone)));
        ui.add(egui::Label::new(text::dim(message)).wrap());
    });
}
