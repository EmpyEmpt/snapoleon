//! Evidence always belongs to the last evaluated frame. In particular, never
//! attribute a previous match to a grab which arrived after the deadline.

use std::{collections::HashMap, ops::Range};

use serde_json::{Value, json};
use snap_core::Rect;
use snap_ocr::{OcrLine, OcrResult};

use super::{Condition, Options, looks_like_error, normalize};
use crate::mcp::tools::{ocr::line_hit, scene};

const MAX_MATCHES: usize = 32;

#[derive(Default)]
pub(in crate::mcp) struct Evidence {
    pub(super) present: bool,
    rows: Vec<Value>,
    count: usize,
    truncated: bool,
    maximum: Option<f64>,
    dialog: Option<u64>,
}

impl Evidence {
    pub(in crate::mcp) fn controls(items: impl Iterator<Item = Value>, truncated: bool) -> Self {
        let mut result = Self { truncated, ..Default::default() };
        for item in items {
            result.push(item);
        }
        result
    }

    pub(in crate::mcp) fn dialog(window: u64, present: bool) -> Self {
        Self { present, dialog: present.then_some(window), ..Default::default() }
    }

    fn push(&mut self, row: Value) {
        self.present = true;
        self.count += 1;
        if self.rows.len() < MAX_MATCHES {
            self.rows.push(row);
        }
    }

    pub(super) fn write(self, details: &mut Value) {
        if let Some(window) = self.dialog {
            details["dialog"] = json!({"window":window});
            return;
        }
        details["match_count"] = json!(self.count);
        details["ambiguous"] = json!(self.count > 1);
        details["matches_truncated"] = json!(self.truncated || self.rows.len() < self.count);
        details["coordinate_space"] = json!("window_px");
        details["matches"] = Value::Array(self.rows);
        if let Some(value) = self.maximum {
            details["observed_max"] = json!(value);
        }
    }

    pub(super) fn text(options: &Options, result: &OcrResult, view: Rect, baseline: &mut ErrorBaseline) -> Self {
        let mut evidence = Self::default();
        let needle = options.text.as_deref();
        match options.condition {
            Condition::Progress => {
                let target = options.at_least.unwrap_or_default();
                if let Some(label) = needle {
                    for hit in result.find(label) {
                        let line = &result.lines[hit.line_index];
                        if let Some((bytes, value)) = number(&line.text, hit.bytes.end, false) {
                            evidence.progress(line, bytes, value, target, view);
                        }
                    }
                } else {
                    for line in &result.lines {
                        let mut start = 0;
                        while let Some((bytes, value)) = number(&line.text, start, true) {
                            start = bytes.end;
                            evidence.progress(line, bytes, value, target, view);
                        }
                    }
                }
            }
            Condition::NewError => {
                let Some(prior) = &baseline.0 else {
                    baseline.remember(result, needle);
                    return evidence;
                };
                let mut seen = HashMap::new();
                for (line, key) in errors(result, needle) {
                    let count = seen.entry(key.clone()).or_insert(0_usize);
                    *count += 1;
                    if *count > prior.get(&key).copied().unwrap_or_default() {
                        evidence.error(line, view);
                    }
                }
            }
            _ => {
                if let Some(needle) = needle {
                    for hit in result.find(needle) {
                        let rect = scene::local(hit.rect.round(), view);
                        let line = &result.lines[hit.line_index];
                        let text = &line.text[hit.bytes];
                        evidence.push(line_hit(line, json!({"source":"ocr", "text":text, "rect":rect, "estimated":hit.estimated})));
                    }
                    // The original watch also matched across layout-generated
                    // line breaks. Don't invent coordinates for such a phrase.
                    if !evidence.present {
                        evidence.present = normalize(&result.text()).contains(needle);
                    }
                } else {
                    for (line, _) in errors(result, None) {
                        evidence.error(line, view);
                    }
                    if !evidence.present {
                        evidence.present = looks_like_error(&result.text());
                    }
                }
            }
        }
        evidence
    }

    fn error(&mut self, line: &OcrLine, view: Rect) {
        let text: String = line.text.chars().take(240).collect();
        self.push(line_hit(line, json!({"source":"ocr","text":text,"rect":scene::local(line.rect.round(), view)})));
    }

    fn progress(&mut self, line: &OcrLine, bytes: Range<usize>, value: f64, target: f64, view: Rect) {
        self.maximum = Some(self.maximum.map_or(value, |prior| prior.max(value)));
        if value >= target {
            let rect = scene::local(line.text_rect(bytes.clone()).round(), view);
            self.push(line_hit(line, json!({"source":"ocr","text":&line.text[bytes],"rect":rect,"value":value})));
        }
    }
}

/// Compare complete lines and multiplicities, so moving a log pane is not
/// a new error, but printing the same failure a second time is.
#[derive(Default)]
pub(super) struct ErrorBaseline(Option<HashMap<String, usize>>);

impl ErrorBaseline {
    pub(super) fn remember(&mut self, result: &OcrResult, needle: Option<&str>) {
        let mut known = HashMap::new();
        for (_, line) in errors(result, needle) {
            *known.entry(line).or_default() += 1;
        }
        self.0 = Some(known);
    }
}

fn errors<'a>(result: &'a OcrResult, needle: Option<&'a str>) -> impl Iterator<Item = (&'a OcrLine, String)> {
    result.lines.iter().filter_map(move |line| {
        let key = normalize(&line.text);
        let matches = needle.map_or_else(|| looks_like_error(&key), |needle| key.contains(needle));
        matches.then_some((line, key))
    })
}

// Without a label require an explicit percent sign. Otherwise timestamps,
// version numbers or counts elsewhere in the window could satisfy the watch.
fn number(line: &str, mut from: usize, percent_only: bool) -> Option<(Range<usize>, f64)> {
    let bytes = line.as_bytes();
    while from < bytes.len() {
        let start = from + bytes[from..].iter().position(u8::is_ascii_digit)?;
        let mut end = start + 1;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if matches!(bytes.get(end), Some(b'.' | b',')) && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            end += 1;
            while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
        }
        from = end;
        let suffix = line[end..].trim_start();
        let percent = suffix.starts_with('%');
        if (percent_only && !percent) || line[..start].ends_with(['-', '−']) {
            continue;
        }
        let value: f64 = line[start..end].replace(',', ".").parse().ok()?;
        if value.is_finite() {
            let end = if percent { line.len() - suffix.len() + 1 } else { end };
            return Some((start..end, value));
        }
    }
    None
}
