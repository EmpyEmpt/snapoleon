//! Request locally installed fonts only for scripts in the displayed text.
//! No text is sent to the font worker, just a bit mask and the window context.

use std::{
    path::PathBuf,
    sync::{OnceLock, mpsc},
};

use egui::{Context, FontData, FontFamily, FontInsert, FontPriority, Id, InsertFontFamily};

use crate::fonts;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Script {
    Kana,
    Hangul,
    Han,
    Arabic,
    Hebrew,
    Devanagari,
    Bengali,
    Thai,
}

impl Script {
    /// Kana and Hangul come first in the chain so Han characters in Japanese or Korean text take that
    /// language's glyph shapes.
    const CHAIN_ORDER: [Script; 8] =
        [Script::Kana, Script::Hangul, Script::Han, Script::Arabic, Script::Hebrew, Script::Devanagari, Script::Bengali, Script::Thai];

    fn of(c: char) -> Option<Script> {
        match c as u32 {
            0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF61..=0xFF9F => Some(Script::Kana),
            0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7FF | 0xFFA0..=0xFFDC => Some(Script::Hangul),
            0x0590..=0x05FF | 0xFB1D..=0xFB4F => Some(Script::Hebrew),
            0x0600..=0x06FF | 0x0750..=0x077F | 0x0870..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFC => Some(Script::Arabic),
            0x0900..=0x097F | 0xA8E0..=0xA8FF => Some(Script::Devanagari),
            0x0980..=0x09FF => Some(Script::Bengali),
            0x0E00..=0x0E7F => Some(Script::Thai),
            0x3000..=0x303F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FA1F => {
                Some(Script::Han)
            }
            _ => None,
        }
    }

    fn bit(self) -> u8 {
        1 << self as u8
    }

    fn font_name(self) -> String {
        format!("System-{self:?}")
    }

    /// `fc-match` pattern that prefers a font covering the language.
    #[cfg(not(any(windows, target_os = "macos")))]
    fn pattern(self) -> &'static str {
        match self {
            Script::Kana => "sans-serif:lang=ja",
            Script::Hangul => "sans-serif:lang=ko",
            Script::Han => "sans-serif:lang=zh-cn",
            Script::Arabic => "sans-serif:lang=ar",
            Script::Hebrew => "sans-serif:lang=he",
            Script::Devanagari => "sans-serif:lang=hi",
            Script::Bengali => "sans-serif:lang=bn",
            Script::Thai => "sans-serif:lang=th",
        }
    }

    /// Installed font files, best first, as (path, face index in the collection).
    #[cfg(any(windows, target_os = "macos"))]
    fn candidates(self) -> Vec<(PathBuf, u32)> {
        #[cfg(windows)]
        let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
        #[cfg(windows)]
        let files: &[&str] = match self {
            Script::Kana => &["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"],
            Script::Hangul => &["malgun.ttf", "gulim.ttc"],
            Script::Han => &["msyh.ttc", "simsun.ttc", "YuGothM.ttc"],
            Script::Arabic | Script::Hebrew => &["segoeui.ttf", "arial.ttf"],
            Script::Devanagari => &["Nirmala.ttf", "mangal.ttf"],
            Script::Bengali => &["Nirmala.ttf", "vrinda.ttf"],
            Script::Thai => &["LeelawUI.ttf", "tahoma.ttf"],
        };
        #[cfg(target_os = "macos")]
        let dir = PathBuf::from("/System/Library/Fonts");
        #[cfg(target_os = "macos")]
        let files: &[&str] = match self {
            Script::Kana => &["ヒラギノ角ゴシック W3.ttc", "Hiragino Sans GB.ttc"],
            Script::Hangul => &["AppleSDGothicNeo.ttc"],
            Script::Han => &["PingFang.ttc", "Hiragino Sans GB.ttc", "STHeiti Light.ttc"],
            Script::Arabic => &["GeezaPro.ttc", "SFArabic.ttf"],
            Script::Hebrew => &["SFHebrew.ttf", "ArialHB.ttc"],
            Script::Devanagari => &["Kohinoor.ttc", "Supplemental/Devanagari Sangam MN.ttc"],
            Script::Bengali => &["KohinoorBangla.ttc", "Supplemental/Bangla Sangam MN.ttc"],
            Script::Thai => &["ThonburiUI.ttc", "Supplemental/Thonburi.ttc"],
        };
        files.iter().map(|f| (dir.join(f), 0)).collect()
    }

    /// Installed font files, best first, as (path, face index in the collection).
    #[cfg(not(any(windows, target_os = "macos")))]
    fn candidates(self) -> Vec<(PathBuf, u32)> {
        let out = std::process::Command::new("fc-match")
            .args(["-f", "%{file}\n%{index}", self.pattern()])
            .output()
            .ok()
            .filter(|o| o.status.success());
        let Some(out) = out else { return Vec::new() };
        let text = String::from_utf8_lossy(&out.stdout);
        let mut lines = text.lines();
        let file = lines.next().map(PathBuf::from);
        let index = lines.next().and_then(|i| i.trim().parse().ok()).unwrap_or(0);
        file.map(|f| vec![(f, index)]).unwrap_or_default()
    }

    fn load(self) -> Option<FontData> {
        let (path, index) = self.candidates().into_iter().find(|(p, _)| p.is_file())?;
        let bytes = std::fs::read(path).ok()?;
        let mut data = FontData::from_owned(bytes);
        data.index = index;
        Some(data)
    }
}

/// Schedule missing script fonts once per context. Never run fontconfig or
/// read a large font collection on the UI thread.
pub fn ensure_text_fonts(ctx: &Context, text: &str) {
    let id = Id::unique("snap-ui/text-fonts");
    let wanted = text.chars().filter_map(Script::of).fold(0u8, |acc, s| acc | s.bit());
    if wanted == 0 {
        return;
    }
    let missing = ctx.data_mut(|d| {
        let have = d.get_temp::<u8>(id).unwrap_or_default();
        d.insert_temp(id, have | wanted);
        wanted & !have
    });
    if missing == 0 {
        return;
    }
    static QUEUE: OnceLock<mpsc::Sender<(Context, u8)>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(Context, u8)>();
        let _ = std::thread::Builder::new().name("snap-fonts".into()).spawn(move || {
            for (ctx, missing) in rx {
                for script in Script::CHAIN_ORDER.into_iter().filter(|s| missing & s.bit() != 0) {
                    if let Some(data) = script.load() {
                        let families = [FontFamily::Proportional, FontFamily::Monospace, fonts::semibold(), fonts::bold()]
                            .into_iter()
                            .map(|family| InsertFontFamily { family, priority: FontPriority::Lowest })
                            .collect();
                        ctx.add_font(FontInsert::new(&script.font_name(), data, families));
                    }
                }
                ctx.request_repaint();
            }
        });
        tx
    });
    let _ = queue.send((ctx.clone(), missing));
}
