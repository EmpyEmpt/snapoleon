//! WinRT groups narrow pieces of a terminal into columns even when the
//! prompt, command and arguments share a baseline and character pitch.

use crate::{OcrLine, OcrResult, OcrWord};

/// WinRT may emit two hyphens as separate words. Only remove a boundary
/// at a sub-character gap. Preserve native spacing for scripts where
/// the line text isn't constructed by separating words with spaces.
fn join_punctuation(line: &mut OcrLine) {
    if line.words.len() < 2 || !line.text.contains(['-', '.', '/', '\\', '_']) {
        return;
    }
    let spaced = |words: &[OcrWord]| words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    if spaced(&line.words) != line.text {
        return;
    }
    let letters = line.words.iter().map(|w| w.text.chars().count()).sum::<usize>();
    let max_gap = (0.35 * line.rect.h).min(0.55 * line.rect.w / letters.max(1) as f32);
    let mut joined: Vec<OcrWord> = Vec::new();
    let mut separator = false;
    for word in std::mem::take(&mut line.words) {
        let next = word.text == "."
            || word.text.ends_with(['-', '/', '\\', '_'])
            || word.text.ends_with("..")
            || (word.text.ends_with('.') && word.text.contains(['/', '\\']));
        if let Some(prev) = joined.last_mut()
            && (separator || word.text == ".")
            && (0.0..=max_gap).contains(&(word.rect.x - prev.rect.right()))
        {
            prev.text.push_str(&word.text);
            prev.rect = prev.rect.union(word.rect);
        } else {
            joined.push(word);
        }
        separator = next;
    }
    line.text = spaced(&joined);
    line.words = joined;
}

/// Alphanumeric scores tie when an enlarged read recovers a leading
/// symbol. Require the additional ink to occupy new space on that side.
pub(super) fn restore_punctuation(first: &mut OcrResult, retry: &OcrResult) {
    for line in &retry.lines {
        if !line.text.starts_with(|c: char| c.is_ascii_punctuation()) {
            continue;
        }
        let b = line.rect;
        for original in &mut first.lines {
            let a = original.rect;
            if a.x - b.x > 0.25 * a.h
                && (a.right() - b.right()).abs() < 0.25 * a.h
                && (a.center().y - b.center().y).abs() < 0.25 * a.h
                && let Some(prefix) = line.text.replace(' ', "").strip_suffix(&original.text.replace(' ', ""))
                && !prefix.is_empty()
                && prefix.chars().all(|c| c.is_ascii_punctuation())
            {
                original.clone_from(line);
                break;
            }
        }
    }
}

fn pitch(line: &OcrLine) -> Option<(f32, usize)> {
    // Limit this to horizontal, left-to-right text with simple character
    // widths. Respect the recognizer's order in bidirectional scripts.
    if !line.text.chars().all(|c| c.is_ascii() || matches!(c, '\u{c0}'..='\u{24f}' | '\u{400}'..='\u{4ff}')) {
        return None;
    }
    let n = line.text.chars().count();
    (n > 0).then(|| ((line.rect.w + 0.1 * line.rect.h) / n as f32, n))
}

fn continues(left: &OcrLine, right: &OcrLine) -> bool {
    let (a, b) = (left.rect, right.rect);
    let height = a.h.max(b.h);
    let gap = b.x - a.right();
    if !(0.0..=height).contains(&gap) || (a.center().y - b.center().y).abs() > 0.25 * height || a.h.min(b.h) < 0.55 * height {
        return false;
    }
    let (Some((p, m)), Some((q, n))) = (pitch(left), pitch(right)) else { return false };
    // The longer run is less sensitive to side bearings. Only join if
    // there is room for exactly one blank cell between these fragments.
    let cell = if m >= n { p } else { q };
    let spaces = (b.x - a.x) / cell - m as f32;
    m.max(n) >= 4 && cell >= 0.45 * height && (p - q).abs() < 0.16 * cell && (0.65..=1.35).contains(&spaces)
}

pub(super) fn assemble(lines: &mut Vec<OcrLine>) {
    // Group by physical position, then put independent blocks back into
    // WinRT reading order. Don't interleave two columns of prose.
    let mut parts: Vec<_> = std::mem::take(lines).into_iter().enumerate().collect();
    parts.sort_unstable_by(|a, b| a.1.rect.center().y.total_cmp(&b.1.rect.center().y));
    let mut output: Vec<(usize, OcrLine)> = Vec::with_capacity(parts.len());
    let mut start = 0;
    while start < parts.len() {
        let anchor = parts[start].1.rect;
        let mut end = start + 1;
        while end < parts.len() && parts[end].1.rect.center().y - anchor.center().y <= 0.4 * anchor.h {
            end += 1;
        }
        parts[start..end].sort_unstable_by(|a, b| a.1.rect.x.total_cmp(&b.1.rect.x));
        start = end;
    }
    for (i, mut part) in parts {
        join_punctuation(&mut part);
        if let Some((index, line)) = output.last_mut()
            && continues(line, &part)
        {
            *index = (*index).min(i);
            line.rect = line.rect.union(part.rect);
            line.text.push(' ');
            line.text.push_str(&part.text);
            line.words.extend(part.words);
        } else {
            output.push((i, part));
        }
    }
    output.sort_unstable_by_key(|(i, _)| *i);
    lines.extend(output.into_iter().map(|(_, line)| line));
}
