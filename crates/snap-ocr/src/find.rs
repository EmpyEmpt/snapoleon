//! Search original OCR lines so a result can be highlighted without rerunning recognition.

use std::ops::Range;

use icu_normalizer::ComposingNormalizer;
use snap_core::RectF;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::{OcrLine, OcrResult};

/// Lowercase a search key after canonical composition. Preserve whitespace so
/// callers can keep their existing distinction between words and phrases.
/// The result is for comparisons only. Use `OcrResult::find` for text offsets.
pub fn nfc_lowercase(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    ComposingNormalizer::new_nfc().normalize(text).to_lowercase()
}

/// One occurrence, in the same coordinate system as the recognition result.
#[derive(Clone, Debug)]
pub struct OcrMatch {
    /// Index into `OcrResult::lines`.
    pub line_index: usize,
    /// UTF-8 byte range in the original `OcrLine::text`, including any intervening whitespace.
    pub bytes: Range<usize>,
    /// Union of the words containing the occurrence, or the line if word bounds were unavailable.
    pub rect: RectF,
    /// Word positions are inferred by the recognizer or the entire line was used.
    pub estimated: bool,
}

impl OcrResult {
    /// Find non-overlapping substrings within each line, ignoring canonical Unicode
    /// representation, case and whitespace runs.
    /// Separate lines can belong to unrelated controls or columns, so a phrase never crosses one.
    pub fn find(&self, query: &str) -> Vec<OcrMatch> {
        let query = fold(query.trim(), None);
        let mut hits = Vec::new();
        if query.is_empty() {
            return hits;
        }
        let mut origins = Vec::new();
        for (line_index, line) in self.lines.iter().enumerate() {
            origins.clear();
            let folded = fold(&line.text, Some(&mut origins));
            let mut words = None;
            let mut previous_end = 0;
            for (start, _) in folded.match_indices(&query) {
                let bytes = origins[start].start..origins[start + query.len() - 1].end;
                // Multiple scalar matches can project onto one conjunct.
                if bytes.start < previous_end {
                    continue;
                }
                previous_end = bytes.end;
                let spans = words.get_or_insert_with(|| line.word_spans());
                let rect = spans.as_ref().and_then(|spans| text_bounds(spans, &bytes));
                hits.push(OcrMatch {
                    line_index,
                    bytes,
                    rect: rect.unwrap_or(line.rect),
                    estimated: rect.is_none() || matches!(self.engine.as_str(), "sokol" | "sokol+local-packs"),
                });
            }
        }
        hits
    }
}

impl OcrLine {
    /// Original byte ranges paired with their word boxes. Returns `None` if they cannot be aligned.
    // A provider can omit a word or repair punctuation after producing its boxes. Require
    // a sequential alignment to avoid attributing a repeated word to the wrong location.
    pub fn word_spans(&self) -> Option<Vec<(Range<usize>, RectF)>> {
        let mut tail = self.text.trim_start();
        let mut spans = Vec::with_capacity(self.words.len());
        for word in &self.words {
            let text = word.text.trim();
            if text.is_empty() || word.rect.w <= 0. || word.rect.h <= 0. {
                return None;
            }
            let start = self.text.len() - tail.len();
            let rest = tail.strip_prefix(text)?;
            // Some readers split touching tokens without a space. Never
            // expose a selection boundary inside an accent or conjunct.
            if !rest.is_empty()
                && !rest.starts_with(char::is_whitespace)
                && !GraphemeCursor::new(start + text.len(), self.text.len(), true).is_boundary(&self.text, 0).ok()?
            {
                return None;
            }
            tail = rest.trim_start();
            spans.push((start..start + text.len(), word.rect));
        }
        tail.is_empty().then_some(spans)
    }

    /// Bounds of whole words covering a UTF-8 byte range. Returns the line bounds
    /// if the range is invalid or the engine did not provide matching word boxes.
    pub fn text_rect(&self, bytes: Range<usize>) -> RectF {
        self.text.get(bytes.clone()).and_then(|_| text_bounds(&self.word_spans()?, &bytes)).unwrap_or(self.rect)
    }
}

fn text_bounds(spans: &[(Range<usize>, RectF)], bytes: &Range<usize>) -> Option<RectF> {
    if bytes.is_empty() {
        return None;
    }
    let start = spans.partition_point(|(range, _)| range.end <= bytes.start);
    spans[start..].iter().take_while(|(range, _)| range.start < bytes.end).map(|(_, rect)| *rect).reduce(RectF::union)
}

// Both NFC and lowercasing can change the number of bytes. Map each output byte
// to its original grapheme, so a match never leaves a combining mark behind.
fn fold(text: &str, mut origins: Option<&mut Vec<Range<usize>>>) -> String {
    let nfc = ComposingNormalizer::new_nfc();
    let mut out = String::with_capacity(text.len());
    for (offset, cluster) in text.grapheme_indices(true) {
        let before = out.len();
        if cluster.chars().all(char::is_whitespace) {
            if out.ends_with(' ') {
                continue;
            }
            out.push(' ');
        } else if cluster.len() == 1 {
            out.push((cluster.as_bytes()[0] as char).to_ascii_lowercase());
        } else {
            out.extend(nfc.normalize_iter(cluster.chars()).flat_map(char::to_lowercase));
        }
        if let Some(map) = &mut origins {
            map.extend(std::iter::repeat_n(offset..offset + cluster.len(), out.len() - before));
        }
    }
    out
}
