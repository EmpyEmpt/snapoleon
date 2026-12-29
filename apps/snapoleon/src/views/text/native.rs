//! Core Text handles mixed-direction runs, diacritics and Indic conjuncts in
//! their natural order. The raster is for display only. All copy, editing,
//! accessibility and search operations keep the original logical Unicode text.

use std::{
    ptr,
    sync::{Arc, OnceLock},
};

use egui::{Color32, ColorImage, Context, Id, Rect, Role, Sense, TextureHandle, TextureOptions, Ui, WidgetInfo, pos2};
use objc2_core_foundation::{CFArray, CFAttributedString, CFDictionary, CFRange, CFRetained, CFString};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext};
use objc2_core_text::{CTFont, CTLine, CTRun, CTRunStatus, CTTypesetter, kCTFontAttributeName};
use unicode_segmentation::UnicodeSegmentation;

use super::is_rtl;

fn complex(text: &str) -> bool {
    text.chars().any(|c| is_rtl(c) || matches!(c as u32, 0x300..=0x36F | 0x900..=0x9FF | 0xE00..=0xE7F))
}

fn attributed(text: &str, size: f64, mono: bool) -> Option<CFRetained<CFAttributedString>> {
    let name = CFString::from_static_str(if mono { "Menlo" } else { "Helvetica Neue" });
    let text = CFString::from_str(text);
    // SAFETY: null denotes an identity transform. The attribute is a retained CTFont.
    unsafe {
        let font = CTFont::with_name(&name, size, ptr::null());
        let attrs = CFDictionary::from_slices(&[kCTFontAttributeName], &[&*font]);
        CFAttributedString::new(None, Some(&text), Some(attrs.as_opaque()))
    }
}

/// Logical grapheme boundaries projected onto the OCR word, in fractions of
/// its width. Core Text indices count UTF-16 units, not scalars or UTF-8 bytes.
pub fn offsets(text: &str) -> Option<Vec<(f32, f32)>> {
    if !complex(text) {
        return None;
    }
    let string = attributed(text, 24.0, false)?;
    // SAFETY: all indices are boundaries in this exact attributed string.
    // CTLineGetGlyphRuns returns an immutable array of CTRun objects.
    unsafe {
        let line = CTLine::with_attributed_string(&string);
        let width = line.typographic_bounds(ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        if !width.is_finite() || width <= 0.0 {
            return None;
        }
        // At a direction change, the same logical boundary can have two
        // different visual positions. Pick both edges from the current run.
        let edge = |index| {
            let mut secondary = 0.0;
            let primary = line.offset_for_string_index(index, &mut secondary);
            [primary, secondary].map(|x| (x / width).clamp(0.0, 1.0) as f32)
        };
        let mut previous = edge(0);
        let base_rtl = previous[0] > 0.5;
        let runs = CFRetained::cast_unchecked::<CFArray<CTRun>>(line.glyph_runs());
        let mut opposite = Vec::new();
        for run in runs.iter() {
            if run.status().contains(CTRunStatus::RightToLeft) != base_rtl {
                let r = run.string_range();
                opposite.push(r.location..r.location + r.length);
            }
        }
        opposite.sort_unstable_by_key(|r| r.start);
        let mut positions = Vec::new();
        let mut index = 0;
        for cluster in text.graphemes(true) {
            let run = opposite.partition_point(|r| r.end <= index);
            let side = usize::from(opposite.get(run).is_some_and(|r| r.contains(&index)));
            index += cluster.encode_utf16().count() as isize;
            let next = edge(index);
            positions.push((previous[side], next[side]));
            previous = next;
        }
        Some(positions)
    }
}

#[derive(Clone)]
struct Label {
    key: Id,
    image: Arc<OnceLock<Option<TextureHandle>>>,
}

/// Pooled capture windows keep their context. Drop the old presentation as
/// soon as the session ends, even if a background layout is still running.
pub fn clear(ctx: &Context) {
    ctx.data_mut(|d| d.remove_by_type::<Label>());
}

/// Returns false for scripts handled directly by egui or an unsupported size.
pub fn label(ui: &mut Ui, text: &str, mono: bool) -> bool {
    if !complex(text) {
        return false;
    }
    let scale = ui.ctx().pixels_per_point();
    let width = (ui.available_width() * scale).floor() as usize;
    if !(32..=4096).contains(&width) || text.len() > 65_536 {
        return false;
    }
    let size = super::util::font_id(ui, &super::body_style()).size * scale;
    let id = ui.next_auto_id().with("core-text");
    let key = id.with((text, size.to_bits(), width, mono));
    let image = match ui.data(|d| d.get_temp::<Label>(id)).filter(|l| l.key == key) {
        Some(label) => label.image,
        None => {
            let image = Arc::new(OnceLock::new());
            ui.data_mut(|d| d.insert_temp(id, Label { key, image: image.clone() }));
            let slot = Arc::downgrade(&image);
            let ctx = ui.ctx().clone();
            let text = text.to_owned();
            rayon::spawn(move || {
                if slot.strong_count() == 0 {
                    return;
                }
                let max_side = ctx.input(|i| i.max_texture_side);
                let raster = std::panic::catch_unwind(|| render(&text, size as f64, width, mono))
                    .ok()
                    .flatten()
                    .filter(|image| image.width().max(image.height()) <= max_side);
                if let Some(slot) = slot.upgrade() {
                    let texture = raster.map(|pixels| ctx.load_texture("ocr-layout", pixels, TextureOptions::LINEAR));
                    let _ = slot.set(texture);
                    ctx.request_repaint();
                }
            });
            image
        }
    };
    let Some(texture) = image.get() else {
        snap_ui::widgets::spinner(ui);
        return true;
    };
    let Some(texture) = texture else { return false };
    let (rect, response) = ui.allocate_exact_size(texture.size_vec2() / scale, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().image(texture.id(), rect, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), snap_ui::Palette::of(ui).text);
    true
}

fn render(text: &str, size: f64, width: usize, mono: bool) -> Option<ColorImage> {
    let string = attributed(text, size, mono)?;
    let len = text.encode_utf16().count() as isize;
    let available = (width - 8) as f64;
    let (mut index, mut height) = (0, 2.0);
    let mut lines = Vec::new();
    // SAFETY: each range comes from this typesetter, measured in UTF-16
    // units. The optional font metrics point to stack floats or null.
    unsafe {
        let layout = CTTypesetter::with_attributed_string(&string);
        while index < len {
            let count = layout.suggest_line_break(index, available);
            if count <= 0 || count > len - index {
                return None;
            }
            let line = layout.line(CFRange { location: index, length: count });
            let (mut ascent, mut descent) = (0.0, 0.0);
            let line_width = line.typographic_bounds(&mut ascent, &mut descent, ptr::null_mut());
            let rtl = line.offset_for_string_index(index, ptr::null_mut()) > line_width * 0.5;
            let x = if rtl { line.pen_offset_for_flush(1.0, available) } else { 0.0 };
            lines.push((line, 4.0 + x, height + ascent));
            height += (ascent + descent + 2.0).max(size * 1.25).ceil();
            if height > 4096.0 || height * width as f64 > 4_194_304.0 {
                return None;
            }
            index += count;
        }
    }
    let height = height.ceil() as usize;
    let mut bytes = vec![255u8; width * height];
    let gray = CGColorSpace::new_device_gray()?;
    // SAFETY: the bitmap borrows exactly width*height bytes of grayscale
    // storage. The context drops before Rust reads that storage again.
    unsafe {
        let context = CGBitmapContextCreate(bytes.as_mut_ptr().cast(), width, height, 8, width, Some(&gray), 0)?;
        for (line, x, y) in lines {
            CGContext::set_text_position(Some(&context), x, height as f64 - y);
            line.draw(&context);
        }
    }
    let pixels = bytes.into_iter().map(|gray| Color32::from_white_alpha(255 - gray)).collect();
    Some(ColorImage::new([width, height], pixels))
}
