use std::{collections::HashMap, fmt};

use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::geom::{Point, Rect};

/// Sortable, collision-resistant id: `<ms-since-epoch base36>-<6 random base36>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CaptureId(pub String);

impl CaptureId {
    pub fn new() -> Self {
        use rand::Rng;
        let ms = crate::now_ms().max(0) as u64;
        let mut rng = rand::rng();
        let suffix: String = (0..6).map(|_| char::from_digit(rng.random_range(0..36), 36).unwrap()).collect();
        Self(format!("{}-{suffix}", to_base36(ms)))
    }
}

impl Default for CaptureId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for CaptureId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn to_base36(mut n: u64) -> String {
    let mut out = Vec::new();
    loop {
        out.push(char::from_digit((n % 36) as u32, 36).unwrap());
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.iter().rev().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureKind {
    Region,
    Window,
    Element,
    Monitor,
    AllMonitors,
    Scrolling,
    Clipboard,
    File,
    Recording,
}

/// A window observed during enumeration or during a window capture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub pid: u32,
    pub title: String,
    pub app_name: String,
    /// Executable path when known.
    pub app_id: Option<String>,
    /// Visible frame, without invisible resize borders.
    pub rect: Rect,
    /// 0 = front-most.
    pub z: u32,
    pub minimized: bool,
    /// Windows ownership and DPI for clients matching a frame to an input target.
    pub mapping: Option<WindowMapping>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowMapping {
    pub class_name: String,
    /// Win32 GetParent result. A top-level popup can report its owner here.
    pub parent_id: Option<u64>,
    /// Native owner, including a menu's owner control when reported by its thread.
    pub owner_id: Option<u64>,
    /// Top-level window containing that owner. The control itself may have no list row.
    #[serde(default)]
    pub owner_window_id: Option<u64>,
    /// Outermost owner, or the window itself if unowned.
    pub root_owner_id: Option<u64>,
    /// The DPI seen by the target, which can differ from the display's DPI.
    pub window_dpi: u32,
    /// Physical origin and effective DPI of the display containing most of the window.
    pub monitor: Option<(Point, u32)>,
}

/// One ownership chain from a window enumeration. The root may itself be hidden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WindowGroup {
    pub root_owner_id: u64,
    pub window_ids: Vec<u64>,
}

/// Keep both groups and their members in front-to-back order. Windows with no
/// ownership information stand alone, even if they belong to the same process.
pub fn window_groups(windows: &[WindowInfo]) -> Vec<WindowGroup> {
    let mut groups = Vec::new();
    let mut indices = HashMap::new();
    for window in windows {
        let root = window.mapping.as_ref().and_then(|m| m.root_owner_id).unwrap_or(window.id);
        let index = indices.entry(root).or_insert_with(|| {
            groups.push(WindowGroup { root_owner_id: root, window_ids: Vec::new() });
            groups.len() - 1
        });
        groups[*index].window_ids.push(window.id);
    }
    groups
}

/// What was on screen when the capture happened. Feeds history search,
/// default file names, link titles and AI alt-text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaptureContext {
    /// Human app name ("Firefox", "Visual Studio Code").
    pub app_name: Option<String>,
    /// Executable path or bundle id.
    pub app_id: Option<String>,
    pub window_title: Option<String>,
    /// Active browser URL when it could be read via accessibility APIs.
    pub url: Option<String>,
    /// Accessible name/role of the captured element (element capture).
    pub element: Option<String>,
    pub monitor_name: Option<String>,
}

/// A window title fit to name a capture: without surrounding whitespace and without the status glyphs some apps put
/// in front of it (a terminal's activity spinner such as "◑" or "⠂", a dot for unsaved changes), which name nothing
/// and are often missing from the UI font. `None` when nothing is left.
pub fn tidy_title(title: &str) -> Option<String> {
    let tidy = title.trim_start_matches(|c: char| c.is_whitespace() || is_status_glyph(c)).trim_end();
    (!tidy.is_empty()).then(|| tidy.to_owned())
}

/// Zero-width characters, arrows, technical symbols, block elements, geometric shapes, miscellaneous symbols, dingbats
/// and braille: the blocks such indicators are drawn from.
fn is_status_glyph(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200D}' | '\u{FEFF}' | '\u{2190}'..='\u{21FF}' | '\u{2300}'..='\u{23FF}' | '\u{2580}'..='\u{27BF}' | '\u{2800}'..='\u{28FF}')
}

/// A captured still image plus everything known about where it came from.
#[derive(Debug, Clone)]
pub struct Capture {
    pub id: CaptureId,
    pub kind: CaptureKind,
    /// Straight (non-premultiplied) sRGB RGBA, physical pixels.
    pub image: RgbaImage,
    /// Where the image sat in virtual-desktop physical pixels.
    pub screen_rect: Rect,
    /// DPI scale of the monitor the capture (mostly) came from. 1.0 = 96 DPI.
    pub scale_factor: f32,
    /// Live window IDs are useful to the caller but must never persist in history.
    pub window: Option<Box<WindowInfo>>,
    pub context: CaptureContext,
    pub taken_at_ms: i64,
    /// True when an HDR source was tone-mapped to SDR.
    pub tone_mapped: bool,
}

impl Capture {
    pub fn new(kind: CaptureKind, image: RgbaImage, screen_rect: Rect, scale_factor: f32) -> Self {
        Self {
            id: CaptureId::new(),
            kind,
            image,
            screen_rect,
            scale_factor,
            window: None,
            context: CaptureContext::default(),
            taken_at_ms: crate::now_ms(),
            tone_mapped: false,
        }
    }

    pub fn from_image(kind: CaptureKind, image: RgbaImage) -> Self {
        let rect = Rect::new(0, 0, image.width(), image.height());
        Self::new(kind, image, rect, 1.0)
    }
}
