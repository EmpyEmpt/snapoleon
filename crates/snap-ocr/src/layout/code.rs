//! Optional fixed-width text for horizontal source and terminal captures.

use std::ops::Range;

use snap_core::RgbaImage;

use super::{Cell, OcrResult, Row, RowKind, median, regular_pitch, word_rows};

impl OcrResult {
    /// Recover indentation and blank lines from a monospaced screenshot.
    /// Keep every recognized token unless a sequential line-number gutter
    /// clearly identifies the editor body. No syntax or spelling repair.
    pub fn to_code(&self) -> String {
        self.format_code(None)
    }

    /// Format code using the original pixels to resolve ambiguous member
    /// capitals. The image and word boxes must share an origin.
    pub fn to_code_with_image(&self, image: &RgbaImage) -> String {
        let sokol = matches!(self.engine.as_str(), "sokol" | "sokol+local-packs");
        self.format_code(sokol.then_some(image))
    }

    fn format_code(&self, image: Option<&RgbaImage>) -> String {
        let mut lines: Vec<_> = self.lines.iter().filter(|l| !l.text.trim().is_empty()).collect();
        lines.sort_unstable_by(|a, b| a.rect.center().y.total_cmp(&b.rect.center().y));
        let h = median(lines.iter().map(|l| l.rect.h)).max(1.0);
        let rows = word_rows(&lines, h, 1.4 * h, RowKind::Code);
        let editor = editor_body(&rows, h);
        let body = editor.as_ref().map_or(0..rows.len(), |e| e.body.clone());
        let words = |i: usize| {
            let number = editor.as_ref().is_some_and(|e| e.numbers.contains(&i) && rows[i].words[0].rect.x <= e.edge);
            &rows[i].words[usize::from(number)..]
        };
        let width = editor.as_ref().map(|e| e.width).or_else(|| character_width(&rows, h, f32::NEG_INFINITY));
        let pitch = editor.as_ref().map(|e| e.pitch).or_else(|| regular_pitch(rows.iter().map(row_y), h));
        // An ambiguous label left beside the editor should never shift all of the code.
        let margin = editor.as_ref().map_or(f32::NEG_INFINITY, |e| e.edge);
        let origin = body.clone().filter_map(|i| words(i).first()).map(|w| w.rect.x).filter(|x| *x >= margin).fold(f32::INFINITY, f32::min);

        let mut out = String::new();
        let start = body.start;
        for i in body {
            if i > start {
                // A numbered empty row counts on its own. If a number was
                // missed as well, the vertical gap still carries its pitch.
                let dy = row_y(&rows[i]) - row_y(&rows[i - 1]);
                let count = pitch.map_or(1, |step| (dy / step).round().clamp(1.0, 9.0) as usize);
                out.extend(std::iter::repeat_n('\n', count));
            }
            append_row(&mut out, words(i), origin, width, image);
        }
        out
    }
}

/// Estimate the fixed advance from longer runs, whose ink bounds are
/// less sensitive to side bearings. Avoid projecting a grid onto prose.
fn character_width(rows: &[Row], h: f32, edge: f32) -> Option<f32> {
    let widths: Vec<_> = rows
        .iter()
        .flat_map(|row| row.lines)
        .filter(|l| l.rect.right() > edge)
        .filter_map(|l| {
            let chars = l.text.trim().chars().count();
            (chars >= 5).then(|| (l.rect.w + 0.1 * h) / chars as f32)
        })
        .collect();
    let width = median(widths.iter().copied());
    let aligned = widths.iter().filter(|&&w| (w - width).abs() <= 0.10 * width).count();
    (width >= 1.0 && aligned >= 2 && aligned * 3 >= widths.len() * 2).then_some(width)
}

fn append_row(out: &mut String, words: &[Cell], origin: f32, width: Option<f32>, image: Option<&RgbaImage>) {
    for (i, word) in words.iter().enumerate() {
        let spaces = match width {
            None => usize::from(i > 0),
            Some(w) if i == 0 => ((word.rect.x - origin) / w).round() as usize,
            Some(w) => {
                let prev = &words[i - 1];
                let distance = (word.rect.x - prev.rect.x) / w - prev.text.chars().count() as f32;
                distance.round().max(1.0) as usize
            }
        };
        // A far-away status label or corrupt box cannot force an arbitrarily
        // large output allocation.
        out.extend(std::iter::repeat_n(' ', spaces.min(256)));
        let start = out.len();
        out.push_str(word.text);
        if let (Some(image), Some(pitch)) = (image, width)
            && let Some(i) = member_case(image, word, pitch)
        {
            out[start + i..start + i + 1].make_ascii_lowercase();
        }
    }
}

// Some source fonts distinguish C from c and similar pairs mainly by
// height. Require one separated stroke group per cell, a consistent
// x-height and a taller ascender in this same identifier.
fn member_case(image: &RgbaImage, word: &Cell<'_>, pitch: f32) -> Option<usize> {
    let s = word.text;
    if !(6..=72).contains(&s.len()) || !(9.0..=64.0).contains(&pitch) {
        return None;
    }
    let (name, field) = s.split_once('.')?;
    let (&initial, tail) = field.as_bytes().split_first()?;
    if !b"COSUVWXZ".contains(&initial)
        || name.len() < 2
        || tail.len() < 2
        || !name.bytes().chain(tail.iter().copied()).all(|b| b.is_ascii_lowercase())
    {
        return None;
    }
    let index = name.len() + 1;
    let r = word.rect;
    let (x, y, w, h) = (r.x.round() as u32, r.y.round() as u32, r.w.round() as u32, r.h.round() as u32);
    if y == 0
        || !(14..=96).contains(&h)
        || w > 4096
        || x.checked_add(w)? > image.width()
        || y.checked_add(h)? >= image.height()
        || (w as f32 / s.len() as f32 - pitch).abs() > 0.12 * pitch
    {
        return None;
    }
    let bg = image.get_pixel(x, y - 1);
    let ink = |col, row| {
        let p = image.get_pixel(x + col, row);
        (0..3).any(|c| p[c].abs_diff(bg[c]) >= 48)
    };
    let mut spans = Vec::with_capacity(s.len());
    let mut start = 0;
    let (mut top, mut bottom) = (h, 0);
    for col in 0..=w {
        if col < w {
            // A selection edge or neighboring line makes the height ambiguous.
            if ink(col, y - 1) || ink(col, y + h) {
                return None;
            }
            let mut active = false;
            for row in 0..h {
                if ink(col, y + row) {
                    active = true;
                    top = top.min(row);
                    bottom = bottom.max(row + 1);
                }
            }
            if active {
                continue;
            }
        }
        if top < h {
            let center = (start + col) as f32 / 2.0;
            if (center - (spans.len() as f32 + 0.5) * pitch).abs() > 0.32 * pitch {
                return None;
            }
            spans.push((top, bottom));
            (top, bottom) = (h, 0);
        }
        start = col + 1;
    }
    if spans.len() != s.len() {
        return None;
    }
    let (top, base) = spans[index];
    let mut peers = 0;
    let mut ascender = false;
    for (c, &(above, below)) in s.bytes().zip(&spans) {
        if b"acemnorsuvwxz".contains(&c) {
            if top.abs_diff(above) > 1 || base.abs_diff(below) > 1 {
                return None;
            }
            peers += 1;
        }
        if b"bdfhiklt".contains(&c) && base.abs_diff(below) <= 1 && above + 3 <= top {
            ascender = true;
        }
    }
    (peers >= 3 && ascender && base - top >= 9).then_some(index)
}

fn row_y(row: &Row) -> f32 {
    row.lines[0].rect.center().y
}

struct Editor {
    body: Range<usize>,
    numbers: Range<usize>,
    edge: f32,
    width: f32,
    pitch: f32,
}

/// A gutter has consecutive numbers at a fixed right edge and a steady
/// vertical pitch, clearly separated from enough monospaced source lines.
/// Only bridge a missed number if the physical pitch accounts for it.
/// A contradictory number keeps all of the surrounding text intact.
fn editor_body(rows: &[Row], h: f32) -> Option<Editor> {
    let number = |row: &Row| {
        let first = row.words.first()?;
        if row.spans[0].right() > first.rect.right() || !first.text.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        first.text.parse::<u32>().ok()
    };
    let start = rows.iter().position(|row| number(row).is_some())?;
    let end = rows.iter().rposition(|row| number(row).is_some())?;
    let body = &rows[start..=end];
    let initial = number(&body[0])?;
    let span = number(&rows[end])?.checked_sub(initial)?;
    if span < 3 {
        return None;
    }
    let anchor = body[0].words[0].rect.right();
    let edge = anchor + h;
    let top = body[0].words[0].rect.center().y;
    let pitch = (rows[end].words[0].rect.center().y - top) / span as f32;
    if pitch < h * 0.7 {
        return None;
    }

    // Each observed number must agree with the physical row. A missing
    // number must leave an empty gutter, never a conflicting token.
    let mut previous = None;
    let mut seen = 0u64;
    for row in body {
        let first = row.words[0].rect;
        let y = (first.center().y - top) / pitch;
        let slot = y.round() as u32;
        if (y - slot as f32).abs() > 0.25 || previous.is_some_and(|p| slot <= p) {
            return None;
        }
        previous = Some(slot);
        if first.x > edge {
            continue;
        }
        if number(row)? != initial.checked_add(slot)? || (first.right() - anchor).abs() > 0.5 * h {
            return None;
        }
        seen += 1;
    }
    if seen < 4 || seen * 4 < (u64::from(span) + 1) * 3 {
        return None;
    }

    // Compact status bars may sit exactly one row below the last number.
    // Text beginning well left of the number column cannot be source in
    // this editor. Conversely small single digits can go undetected, so
    // retain unnumbered runs that continue the source grid above or below.
    let left = body.iter().map(|r| r.words[0].rect.x).fold(f32::INFINITY, f32::min);
    let starts = body.iter().filter_map(|row| row.words.get(usize::from(row.words[0].rect.x <= edge))).map(|w| w.rect.x);
    if starts.clone().count() < 3 {
        return None;
    }
    let deepest = starts.clone().fold(f32::NEG_INFINITY, f32::max);
    let shallowest = starts.fold(f32::INFINITY, f32::min);
    let continues = |row: &Row, adjacent: &Row| {
        let first = row.words[0].rect;
        let crosses_gutter = first.x < anchor - h && row.spans[0].right() > anchor + 0.25 * h;
        let wide_gap = row.spans.windows(2).any(|p| p[1].x - p[0].right() > 6.0 * h);
        if first.x < left - h || (crosses_gutter && wide_gap) {
            return false;
        }
        let steps = (row_y(row) - row_y(adjacent)).abs() / pitch;
        steps < 1.3 || (first.x > edge && first.x <= deepest + 2.0 * h && (steps - steps.round()).abs() < 0.18 && steps < 3.5)
    };
    let mut range = start..end + 1;
    while range.start > 0 && continues(&rows[range.start - 1], &rows[range.start]) {
        range.start -= 1;
    }
    while range.end < rows.len() && continues(&rows[range.end], &rows[range.end - 1]) {
        range.end += 1;
    }
    let width = character_width(&rows[range.clone()], h, edge)?;
    // A flat numbered list is indistinguishable from an editor without
    // other evidence. Prefer keeping its first column in that case.
    let blank = body.iter().any(|r| r.words.len() == 1 && r.words[0].rect.x <= edge);
    if !blank && deepest - shallowest < 1.5 * width {
        return None;
    }
    Some(Editor { body: range, numbers: start..end + 1, pitch, width, edge })
}
