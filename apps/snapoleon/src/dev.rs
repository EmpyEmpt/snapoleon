//! Dev harness for view development. See docs/APP.md.
//!
//! `SNAPOLEON_DEV=<view>` opens one view at startup with realistic demo data and skips everything
//! global (tray, hotkeys, IPC, autostart, URL scheme), so several dev instances can run side by
//! side and next to the installed app. The harness uses private data (see snap_core::paths) unless `SNAPOLEON_DEV_SHARED_DATA` is set.
//!
//! - `SNAPOLEON_DEV_PAGE=<page>`: settings page (`general`, `hotkeys`, ...)
//! - `SNAPOLEON_DEV_MODE=<mode>`: overlay mode (`region`, `window`, `ocr`, `color`, ...)
//! - `SNAPOLEON_DEV_VIDEO=<path>`: video for the `video` view
//! - `SNAPOLEON_DEV_THEME=light|dark`, `SNAPOLEON_DEV_LANG=en|ru`
//! - `SNAPOLEON_DEV_SHOT=<path.png>`: save a PNG of the first view offscreen once it has
//!   rendered for `SNAPOLEON_DEV_SHOT_DELAY_MS` (default 1500), then quit.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use image::imageops;
use snap_capture::CaptureOptions;
use snap_core::{
    Capture, CaptureContext, CaptureKind, Point, Rect, RgbaImage, Settings,
    settings::{ImageFormat, VideoFormat},
    t, tf,
};
use snap_engine::{Engine, RecordTarget};
use snap_history::Entry;
use snap_shell::Shell;

use crate::{
    app::App,
    events::AppEvent,
    views::{
        self,
        colors::{ColorSample, ColorToolInput},
        editor::EditorInput,
        overlay::{OverlayMode, OverlayRequest},
        recorder::RecorderInput,
        scroll::ScrollInput,
        settings::SettingsPage,
    },
};

pub const VIEWS: [&str; 15] = [
    "overlay",
    "editor",
    "pin",
    "recorder",
    "video",
    "library",
    "text",
    "settings",
    "onboarding",
    "about",
    "steps",
    "combine",
    "diff",
    "scroll",
    "colors",
];

#[derive(Debug, Clone)]
pub struct Dev {
    pub view: String,
    page: Option<String>,
    mode: Option<String>,
    video: Option<PathBuf>,
    pub dark: Option<bool>,
    pub lang: Option<String>,
}

/// The interactive harness is opt-in on macOS. A shot always stays offscreen.
pub(crate) fn offscreen() -> bool {
    std::env::var_os("SNAPOLEON_DEV_SHOT").is_some()
        || cfg!(target_os = "macos")
            && std::env::var_os("SNAPOLEON_DEV").is_some()
            && std::env::var("SNAPOLEON_DEV_FOREGROUND").as_deref() != Ok("1")
}

/// A dev preview must not access the system credential store. Its history lives in portable data.
pub(crate) fn preview_engine(settings: Settings) -> Engine {
    use std::sync::Arc;
    let history = snap_history::History::open_default().map_err(|e| tracing::warn!("preview history: {e}")).ok().map(Arc::new);
    Engine::with_parts(settings, Arc::new(snap_core::secrets::MemoryStore::default()), history)
}

pub(crate) fn preview(config: snap_shell::ShellConfig, app: App, path: &Path, delay: Duration) -> snap_core::Result<()> {
    if let Some(dev) = &app.dev
        && dev.view == "video"
        && let Some(path) = &dev.video
        && !path.is_file()
    {
        return Err(snap_core::Error::NotFound(tf("image.error.no_file", &[("path", &path.display().to_string())])));
    }
    let image = snap_shell::render_preview(config, app, delay)?;
    snap_image::encode::save(&image, path, ImageFormat::Png, 90, false, Some(2.0))?;
    Ok(())
}

/// Reject bad fixture requests before a missing view could fall through to the installed app.
pub(crate) fn preview_output(dev: Option<&Dev>) -> Result<(PathBuf, Duration), String> {
    let usage = || t("app.dev.preview_usage").into_owned();
    let dev = dev.ok_or_else(usage)?;
    let path = std::env::var_os("SNAPOLEON_DEV_SHOT").map(PathBuf::from).ok_or_else(usage)?;
    if std::env::var_os("SNAPOLEON_DEV_SHARED_DATA").is_some() || snap_image::encode::format_from_path(&path) != Some(ImageFormat::Png) {
        return Err(usage());
    }
    if !VIEWS.contains(&dev.view.as_str()) {
        return Err(tf("app.dev.unknown_view", &[("view", &dev.view), ("views", &VIEWS.join(", "))]));
    }
    if dev.view == "settings"
        && let Some(page) = &dev.page
        && SettingsPage::from_key(page).is_none()
    {
        return Err(tf("app.dev.unknown_page", &[("page", page), ("pages", &SettingsPage::ALL.map(SettingsPage::key).join(", "))]));
    }
    let needs_image = matches!(dev.view.as_str(), "overlay" | "editor" | "pin" | "combine" | "diff");
    if (needs_image || dev.view == "video" && dev.video.is_none()) && std::env::var_os("SNAPOLEON_DEV_SCREEN").is_none() {
        return Err(t(if needs_image { "app.dev.needs_screen" } else { "app.dev.needs_video" }).into_owned());
    }
    let delay = match std::env::var_os("SNAPOLEON_DEV_SHOT_DELAY_MS") {
        Some(ms) => ms.to_str().and_then(|v| v.parse().ok()).ok_or_else(|| t("app.dev.invalid_delay").into_owned())?,
        None => 1500,
    };
    Ok((path, Duration::from_millis(delay)))
}

impl Dev {
    pub fn from_env() -> Option<Dev> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let view = var("SNAPOLEON_DEV")?;
        Some(Dev {
            view,
            page: var("SNAPOLEON_DEV_PAGE"),
            mode: var("SNAPOLEON_DEV_MODE"),
            video: var("SNAPOLEON_DEV_VIDEO").map(PathBuf::from),
            dark: var("SNAPOLEON_DEV_THEME").map(|v| !v.eq_ignore_ascii_case("light")),
            lang: var("SNAPOLEON_DEV_LANG"),
        })
    }
}

impl App {
    /// Open the requested view with demo data.
    pub(crate) fn dev_start(&mut self, sh: &mut Shell<AppEvent>) {
        let Some(dev) = self.dev.clone() else { return };
        let screen = match dev.view.as_str() {
            "video" if dev.video.is_some() => None,
            "overlay" | "editor" | "pin" | "combine" | "diff" | "library" | "video" => {
                let image = demo_screenshot();
                if sh.offscreen() && image.is_none() && std::env::var_os("SNAPOLEON_DEV_SCREEN").is_some() {
                    sh.quit();
                    return;
                }
                image
            }
            _ => None,
        };
        let engine = self.engine.clone();
        let crop = |i: usize| screen.as_ref().map(|s| demo_crop(s, i));
        let opened = match dev.view.as_str() {
            "overlay" => {
                let request = OverlayRequest { mode: overlay_mode(dev.mode.as_deref()), pipeline: None };
                if sh.offscreen() || std::env::var_os("SNAPOLEON_DEV_SCREEN").is_some() {
                    match screen {
                        Some(image) => self.open_windows(sh, |cx| views::overlay::open_demo(cx, request, image)),
                        None => Vec::new(),
                    }
                } else {
                    self.open_windows(sh, |cx| views::overlay::open(cx, request))
                }
            }
            "editor" => match screen {
                Some(image) => {
                    let mut capture = Capture::new(CaptureKind::Region, image, Rect::default(), 1.0);
                    capture.screen_rect = Rect::new(0, 0, capture.image.width(), capture.image.height());
                    capture.context = demo_context(0);
                    self.open_windows(sh, |cx| views::editor::open(cx, EditorInput::from_capture(capture)))
                }
                None => Vec::new(),
            },
            "pin" => match crop(0) {
                Some(image) => {
                    // A pin without an origin consults the real desktop cursor.
                    let origin = sh.offscreen().then(|| Rect::new(0, 0, image.width(), image.height()));
                    self.open_windows(sh, |cx| views::pin::open(cx, image, origin))
                }
                None => Vec::new(),
            },
            "recorder" => {
                let input = RecorderInput { target: RecordTarget::Region(Rect::new(160, 160, 800, 450)), format: VideoFormat::Mp4 };
                self.open_windows(sh, |cx| views::recorder::open(cx, input))
            }
            "video" => {
                let path = dev.video.clone().or_else(|| demo_video(&crop));
                match path {
                    Some(path) => self.open_windows(sh, |cx| views::video::open(cx, path)),
                    None => {
                        tracing::warn!("no demo video: pass SNAPOLEON_DEV_VIDEO=<path>");
                        Vec::new()
                    }
                }
            }
            "library" => {
                seed_history(&engine, screen.as_ref());
                self.open_windows(sh, views::library::open)
            }
            "text" => {
                let fixture = sh.offscreen().then(|| std::env::var("SNAPOLEON_DEV_TEXT").ok()).flatten();
                self.open_windows(sh, |cx| views::text::open(cx, String::new(), fixture.unwrap_or_else(|| DEMO_TEXT.into())))
            }
            "settings" => {
                let page = dev.page.as_deref().and_then(SettingsPage::from_key);
                self.open_windows(sh, |cx| views::settings::open(cx, page))
            }
            "onboarding" => self.open_windows(sh, views::onboarding::open),
            "about" => self.open_windows(sh, views::about::open),
            "steps" => self.open_windows(sh, views::steps::open),
            "combine" => {
                let images: Vec<(RgbaImage, f32)> = (0..3).filter_map(&crop).map(|image| (image, 1.0)).collect();
                self.open_windows(sh, |cx| views::combine::open(cx, images))
            }
            "diff" => {
                let a = crop(1);
                let b = a.clone().map(|mut image| {
                    let (w, h) = image.dimensions();
                    imageops::overlay(
                        &mut image,
                        &RgbaImage::from_pixel(w / 4, h / 5, image::Rgba([255, 90, 95, 255])),
                        i64::from(w / 3),
                        i64::from(h / 3),
                    );
                    image
                });
                self.open_windows(sh, |cx| views::diff::open(cx, a, b))
            }
            "scroll" => {
                let input = ScrollInput { rect: Rect::new(160, 160, 900, 600), pipeline: None };
                self.open_windows(sh, |cx| views::scroll::open(cx, input))
            }
            "colors" => {
                let sample = ColorSample { rgba: [61, 90, 254, 255], at: Point::new(640, 360) };
                self.open_windows(sh, |cx| views::colors::open(cx, ColorToolInput::Picked(sample)))
            }
            other => {
                eprintln!("{}", tf("app.dev.unknown_view", &[("view", other), ("views", &VIEWS.join(", "))]));
                sh.quit();
                return;
            }
        };
        if opened.is_empty() {
            eprintln!("{}", tf("app.dev.no_window", &[("view", &dev.view)]));
            sh.quit();
        }
    }
}

fn overlay_mode(name: Option<&str>) -> OverlayMode {
    match name.unwrap_or("region") {
        "window" => OverlayMode::Window,
        "element" => OverlayMode::Element,
        "find" => OverlayMode::Find,
        "ocr" => OverlayMode::Ocr,
        "codes" => OverlayMode::Codes,
        "translate" => OverlayMode::Translate,
        "pin" => OverlayMode::Pin,
        "record" => OverlayMode::Record(VideoFormat::Mp4),
        "gif" => OverlayMode::Record(VideoFormat::Gif),
        "scroll" => OverlayMode::Scroll,
        "color" => OverlayMode::ColorPicker,
        "measure" => OverlayMode::Measure,
        _ => OverlayMode::Region,
    }
}

/// A real screenshot of the primary monitor, or the picture `SNAPOLEON_DEV_SCREEN` names: README and store screenshots
/// must not carry whatever happens to be on the developer's screen, and a fixed picture makes them reproducible.
pub(crate) fn demo_screenshot() -> Option<RgbaImage> {
    if let Some(path) = std::env::var_os("SNAPOLEON_DEV_SCREEN") {
        return image::open(&path).map(|i| i.to_rgba8()).map_err(|e| tracing::warn!("SNAPOLEON_DEV_SCREEN: {e}")).ok();
    }
    if offscreen() {
        return None;
    }
    let monitors = snap_capture::monitors().ok()?;
    let primary = monitors.iter().find(|m| m.is_primary).or(monitors.first())?;
    snap_capture::capture_monitor(primary.index, &CaptureOptions::default()).ok().map(|c| c.image)
}

/// The `i`-th of a few fixed crops of `screen`, so combine/diff/pin have different pictures.
fn demo_crop(screen: &RgbaImage, i: usize) -> RgbaImage {
    let (w, h) = screen.dimensions();
    let (cw, ch) = ((w / 2).max(1), (h / 2).max(1));
    let origins = [(0, 0), (w - cw, 0), (0, h - ch), (w - cw, h - ch), (w / 4, h / 4)];
    let (x, y) = origins[i % origins.len()];
    imageops::crop_imm(screen, x, y, cw, ch).to_image()
}

fn demo_context(i: usize) -> CaptureContext {
    const APPS: [(&str, &str); 6] = [
        ("Firefox", "Snapoleon: screenshots without the weight"),
        ("Visual Studio Code", "main.rs - snapoleon"),
        ("Telegram", "Design review"),
        ("Windows Terminal", "cargo run -p snapoleon"),
        ("Figma", "Brand kit"),
        ("Notion", "Release checklist"),
    ];
    let (app, title) = APPS[i % APPS.len()];
    CaptureContext {
        app_name: Some(app.into()),
        window_title: Some(title.into()),
        url: (app == "Firefox").then(|| "https://snapoleon.app/".into()),
        ..CaptureContext::default()
    }
}

/// A short MP4 made from the demo crops, when the platform can encode one.
fn demo_video(crop: &dyn Fn(usize) -> Option<RgbaImage>) -> Option<PathBuf> {
    let slides: Vec<(RgbaImage, u64)> = (0..4).filter_map(|i| Some((crop(i)?, 800))).collect();
    let path = snap_core::paths::cache_dir().join(format!("demo-{}.mp4", snap_core::CaptureId::new()));
    std::fs::create_dir_all(path.parent()?).ok()?;
    snap_record::slideshow::render(&slides, &path, 15).map_err(|e| tracing::warn!("demo video: {e}")).ok()?;
    Some(path)
}

/// Fill an empty history with a dozen believable entries (files, thumbnails, text, tags, links).
fn seed_history(engine: &Engine, screen: Option<&RgbaImage>) {
    let (Some(history), Some(screen)) = (engine.history(), screen) else { return };
    if history.count().unwrap_or(u64::MAX) >= 8 {
        return;
    }
    let dir = snap_core::paths::default_save_dir();
    let now = snap_core::now_ms();
    let kinds = [CaptureKind::Region, CaptureKind::Window, CaptureKind::Monitor, CaptureKind::Element, CaptureKind::Scrolling];
    for i in 0..14 {
        let image = demo_crop(screen, i);
        let mut capture = Capture::new(kinds[i % kinds.len()], image, Rect::default(), 1.0);
        capture.context = demo_context(i);
        capture.taken_at_ms = now - (i as i64) * 7 * 3_600_000;
        let file = dir.join(format!("Snapoleon demo {i:02}.png"));
        let bytes = snap_image::encode::save(&capture.image, &file, ImageFormat::Png, 90, false, Some(capture.scale_factor)).unwrap_or(0);
        let mut entry = Entry::from_capture(&capture, Some(file), bytes);
        entry.thumb = snap_history::write_thumbnail(&capture.image, &capture.id).ok();
        entry.text = Some(DEMO_TEXT.lines().skip(i % 4).take(3).collect::<Vec<_>>().join(" "));
        entry.favorite = i % 5 == 0;
        entry.tags = if i % 3 == 0 { vec!["design".into(), "review".into()] } else { Vec::new() };
        if i % 4 == 1 {
            entry.links.push(snap_history::LinkRecord {
                url: format!("https://snap.example.com/{i:x}k2m9"),
                destination: "team".into(),
                delete_url: None,
                created_ms: capture.taken_at_ms,
            });
        }
        if let Err(e) = history.add(&entry) {
            tracing::warn!("demo history entry: {e}");
        }
    }
}

const DEMO_TEXT: &str = "Quarterly review: 3 launch blockers remain.\nOwner: Anna Petrova, anna@example.com\nПроверить договор до пятницы и отправить скан.\nInvoice 2024-0417, total 1 284,50 EUR\nSee https://snapoleon.app/changelog for details.";

/// The settings the harness runs with: the stored ones plus the language override.
pub fn apply_overrides(settings: &mut Settings, dev: &Dev) {
    if let Some(lang) = &dev.lang {
        settings.general.language = lang.clone();
    }
}
