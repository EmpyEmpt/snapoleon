//! Selection stays in virtual-desktop pixels, including across monitor boundaries.
//! Character advances within one OCR word are estimates. Copy always takes a slice
//! of the original UTF-8 string, including punctuation and intervening spaces.

use std::ops::Range;

use egui::{Pos2, Rect, pos2};
use snap_core::RectF;
use snap_ocr::{OcrLine, OcrMatch, OcrResult};
use unicode_segmentation::UnicodeSegmentation;

use crate::views::text::is_rtl;

#[derive(Default)]
pub(in crate::views::overlay) struct Page {
    pub ocr: OcrResult,
    glyphs: Vec<Vec<Glyph>>,
}

struct Glyph {
    bytes: Range<usize>,
    rect: Rect,
    rtl: bool,
}

#[derive(Clone, Copy)]
struct Caret {
    line: usize,
    byte: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub start: Pos2,
    caret: Option<Caret>,
}

pub(super) struct Span {
    pub line: usize,
    bytes: Range<usize>,
    pub rect: Rect,
}

impl Page {
    /// Do character layout on the OCR worker, once per source monitor.
    pub(super) fn new(mut result: OcrResult) -> Self {
        result.lines.retain(|line| !line.text.trim().is_empty() && line.rect.w > 0.0 && line.rect.h > 0.0);
        let glyphs = result.lines.iter().map(glyphs).collect();
        Self { ocr: result, glyphs }
    }

    pub(super) fn append(&mut self, page: Self) {
        self.ocr.engine = page.ocr.engine;
        self.ocr.language = page.ocr.language;
        self.ocr.provisional |= page.ocr.provisional;
        self.glyphs.extend(page.glyphs);
        self.ocr.lines.extend(page.ocr.lines);
    }

    pub(super) fn matches(&self, query: &str) -> Vec<Span> {
        self.ocr.find(query).into_iter().filter_map(|OcrMatch { line_index, bytes, .. }| self.span(line_index, bytes)).collect()
    }

    pub(super) fn all(&self) -> Vec<Span> {
        self.ocr.lines.iter().enumerate().filter_map(|(i, line)| self.span(i, 0..line.text.len())).collect()
    }

    fn span(&self, line: usize, bytes: Range<usize>) -> Option<Span> {
        let glyphs = &self.glyphs[line];
        let first = glyphs.partition_point(|g| g.bytes.end <= bytes.start);
        let last = glyphs.partition_point(|g| g.bytes.start < bytes.end);
        if last <= first {
            return None;
        }
        let bytes = glyphs[first].bytes.start..glyphs[last - 1].bytes.end;
        let rect = glyphs[first..last].iter().map(|g| g.rect).reduce(Rect::union)?;
        Some(Span { line, bytes, rect })
    }

    /// Keep word geometry for the code and table layout passes. An incomplete
    /// endpoint must not put the unselected part of its word back into the copy.
    pub(super) fn excerpt(&self, spans: &[Span]) -> OcrResult {
        let lines = spans
            .iter()
            .map(|span| {
                let line = &self.ocr.lines[span.line];
                let text = line.text[span.bytes.clone()].to_owned();
                let words = line
                    .word_spans()
                    .unwrap_or_default()
                    .into_iter()
                    .zip(&line.words)
                    .filter_map(|((bytes, _), source)| {
                        let part = bytes.start.max(span.bytes.start)..bytes.end.min(span.bytes.end);
                        if part.is_empty() {
                            return None;
                        }
                        let mut word = source.clone();
                        word.text = line.text[part.clone()].to_owned();
                        word.rect = to_ocr(self.span(span.line, part)?.rect);
                        Some(word)
                    })
                    .collect();
                OcrLine {
                    text,
                    rect: to_ocr(span.rect),
                    words,
                    language: line.language.clone(),
                    script: line.script.clone(),
                    language_confidence: line.language_confidence,
                }
            })
            .collect();
        OcrResult { lines, language: self.ocr.language.clone(), engine: self.ocr.engine.clone(), provisional: self.ocr.provisional }
    }

    fn line_at(&self, at: Pos2, nearest: bool) -> Option<usize> {
        self.ocr
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                let r = to_rect(line.rect);
                let d = r.distance_to_pos(at);
                (nearest || d <= 0.22 * r.height()).then_some((i, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    fn glyph_at(&self, line: usize, at: Pos2) -> Option<&Glyph> {
        self.glyphs[line].iter().min_by(|a, b| (a.rect.center().x - at.x).abs().total_cmp(&(b.rect.center().x - at.x).abs()))
    }

    fn caret(&self, at: Pos2, nearest: bool) -> Option<Caret> {
        let line = self.line_at(at, nearest)?;
        let glyph = self.glyph_at(line, at)?;
        let before = (at.x < glyph.rect.center().x) != glyph.rtl;
        let byte = if before { glyph.bytes.start } else { glyph.bytes.end };
        Some(Caret { line, byte })
    }

    pub(super) fn word(&self, at: Pos2, whole_line: bool) -> Option<Span> {
        let i = self.line_at(at, false)?;
        let text = &self.ocr.lines[i].text;
        if whole_line {
            return self.span(i, 0..text.len());
        }
        let glyph = self.glyph_at(i, at)?;
        let byte = glyph.bytes.start;
        // A whole Han, Japanese or Thai sentence may contain no spaces.
        // A click can still pick one grapheme, with drag for longer ranges.
        if text[glyph.bytes.clone()]
            .chars()
            .any(|c| matches!(c as u32, 0xE00..=0xE7F | 0x3000..=0x30FF | 0x3400..=0x9FFF | 0xFF61..=0xFF9F | 0x20000..=0x2FA1F))
        {
            return self.span(i, glyph.bytes.clone());
        }
        let left = text[..byte].trim_end_matches(|c: char| !c.is_whitespace()).len();
        let right = byte + text[byte..].find(char::is_whitespace).unwrap_or(text.len() - byte);
        self.span(i, left..right)
    }

    pub(super) fn start(&self, start: Pos2, block: bool) -> Drag {
        Drag { start, caret: if block { None } else { self.caret(start, false) } }
    }

    pub(super) fn drag(&self, drag: Drag, end: Pos2) -> Vec<Span> {
        let Some(mut a) = drag.caret else {
            let area = Rect::from_two_pos(drag.start, end);
            // In a bidirectional line a visual block can contain several
            // disjoint logical runs. Never include bytes from outside the block.
            let mut selected = Vec::new();
            for (i, line) in self.glyphs.iter().enumerate() {
                for run in line.split(|g| !area.contains(g.rect.center())).filter(|run| !run.is_empty()) {
                    if let Some(span) = self.span(i, run[0].bytes.start..run[run.len() - 1].bytes.end) {
                        selected.push(span);
                    }
                }
            }
            return selected;
        };
        let Some(mut b) = self.caret(end, true) else { return Vec::new() };
        if (a.line, a.byte) > (b.line, b.byte) {
            std::mem::swap(&mut a, &mut b);
        }
        (a.line..=b.line)
            .filter_map(|i| {
                let start = if i == a.line { a.byte } else { 0 };
                let end = if i == b.line { b.byte } else { self.ocr.lines[i].text.len() };
                self.span(i, start..end)
            })
            .collect()
    }
}

impl Drag {
    pub(super) fn area(&self, end: Pos2) -> Option<Rect> {
        self.caret.is_none().then(|| Rect::from_two_pos(self.start, end))
    }
}

fn glyphs(line: &OcrLine) -> Vec<Glyph> {
    let words = line.word_spans().unwrap_or_else(|| vec![(0..line.text.len(), line.rect)]);
    let mut glyphs = Vec::new();
    for (bytes, r) in words {
        let text = &line.text[bytes.clone()];
        let count = text.graphemes(true).count().max(1);
        let rtl = text.chars().find(|c| c.is_alphabetic()).is_some_and(is_rtl);
        #[cfg(target_os = "macos")]
        let offsets = crate::views::text::native::offsets(text);
        #[cfg(not(target_os = "macos"))]
        let offsets: Option<Vec<(f32, f32)>> = None;
        let fraction = |i: usize| {
            let i = if rtl { count - i } else { i };
            i as f32 / count as f32
        };
        for (i, (offset, cluster)) in text.grapheme_indices(true).enumerate().filter(|(_, (_, s))| !s.trim().is_empty()) {
            let start = bytes.start + offset;
            let (a, b) = offsets.as_ref().map_or_else(|| (fraction(i), fraction(i + 1)), |positions| positions[i]);
            let rect = to_rect(RectF::new(r.x + a.min(b) * r.w, r.y, ((b - a).abs() * r.w).max(1.0), r.h));
            glyphs.push(Glyph { bytes: start..start + cluster.len(), rect, rtl: a > b });
        }
    }
    glyphs
}

fn to_rect(r: RectF) -> Rect {
    Rect::from_min_max(pos2(r.x, r.y), pos2(r.right(), r.bottom()))
}

fn to_ocr(r: Rect) -> RectF {
    RectF::new(r.left(), r.top(), r.width(), r.height())
}
