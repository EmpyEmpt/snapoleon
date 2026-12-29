//! Reading-order text, paragraph breaks and table detection over OCR boxes.

mod code;

use snap_core::RectF;

use crate::{OcrLine, OcrResult};

/// A vertical gap larger than this many line heights starts a new paragraph.
const PARAGRAPH_GAP: f32 = 0.85;
/// First-line indent (in line heights) that starts a paragraph after a sentence end.
const INDENT: f32 = 1.5;
/// A horizontal gap wider than this many line heights between lines sharing a row becomes a tab.
const TAB_GAP: f32 = 2.5;
/// Maximum centre drift in line heights for labels sharing a baseline.
const ROW_DRIFT: f32 = 0.35;
/// A column separator must be at least this many line heights wide.
const COLUMN_GAP: f32 = 0.9;
/// Share of rows allowed to cross a column separator (titles, spanning cells).
const CROSSING_ROWS: f32 = 0.12;
/// Cells longer than this many words on average mean columns of prose, not a table.
const MAX_CELL_WORDS: f32 = 5.0;

impl OcrResult {
    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|l| l.text.trim().is_empty())
    }

    /// Plain text with a blank line between paragraphs. Paragraphs are split
    /// on vertical gaps and on indented first lines; lines that sit on the
    /// same row (side-by-side blocks) are joined with a space or a tab, and a
    /// detected table is written row by row with tab-separated cells.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let sokol = matches!(self.engine.as_str(), "sokol" | "sokol+local-packs");
        for lines in self.panes() {
            let table = detect_table(lines);
            if let Some(cut) = table.as_ref().and_then(|t| t.sidebar) {
                append_text(&mut out, lines.iter().filter(|l| l.rect.right() <= cut), None, sokol);
                append_text(&mut out, lines.iter().filter(|l| l.rect.x >= cut), table.as_ref(), sokol);
            } else {
                append_text(&mut out, lines.iter(), table.as_ref(), sokol);
            }
        }
        out
    }

    /// Sokol starts a new pane by returning to the top of the page.
    /// Vision can also return to the top for each column of a real table.
    fn panes(&self) -> impl Iterator<Item = &[OcrLine]> {
        let ordered = matches!(self.engine.as_str(), "sokol" | "sokol+local-packs");
        self.lines.chunk_by(move |prev, next| !ordered || next.rect.bottom() + prev.rect.h >= prev.rect.y)
    }

    /// Cells of the detected table, row-major, or `None` when the layout is
    /// not table-like (fewer than two columns or two rows).
    pub fn table(&self) -> Option<Vec<Vec<String>>> {
        self.panes().filter_map(detect_table).max_by_key(|t| t.rows.len()).map(|t| t.rows)
    }

    /// GitHub-flavoured markdown table; the first row becomes the header.
    pub fn to_markdown_table(&self) -> Option<String> {
        let rows = self.table()?;
        let cols = rows[0].len();
        let line = |cells: &[String]| format!("| {} |", cells.iter().map(|c| c.replace('|', r"\|")).collect::<Vec<_>>().join(" | "));
        let mut out = vec![line(&rows[0]), format!("|{}", "---|".repeat(cols))];
        out.extend(rows[1..].iter().map(|r| line(r)));
        Some(out.join("\n"))
    }

    /// Tab-separated values, one table row per line.
    pub fn to_tsv(&self) -> Option<String> {
        let rows = self.table()?;
        Some(
            rows.iter()
                .map(|r| r.iter().map(|c| c.replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t"))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }
}

fn append_text<'a>(out: &mut String, lines: impl Iterator<Item = &'a OcrLine> + Clone, table: Option<&Table>, sokol: bool) {
    // The table contains a consecutive range of line centres. Its outer
    // rectangle can also overlap a nearby label that must stay in the text.
    let in_table = |line: &OcrLine| table.is_some_and(|t| t.centers.contains(&line.rect.center().y));
    let h = median(lines.clone().filter(|l| !in_table(l)).map(|l| l.rect.h)).max(1.0);
    // Sokol reports tight ink boxes. A list can have a large white gap
    // after every label even when the rows are evenly spaced.
    let pitch = if sokol { regular_pitch(lines.clone().map(|l| l.rect.center().y), h) } else { None };
    let mut previous: Option<RectF> = None;
    let mut pending = table;
    for line in lines.filter(|l| !l.text.trim().is_empty()) {
        let current = if in_table(line) {
            let Some(t) = pending.take() else { continue };
            Some(t)
        } else {
            None
        };
        let cur = current.map_or(line.rect, |t| t.bounds);
        if let Some(prev) = previous {
            let overlap = prev.bottom().min(cur.bottom()) - prev.y.max(cur.y);
            let same_row = overlap > 0.5 * prev.h.min(cur.h) && cur.x >= prev.right() - 0.5 * h;
            let paragraph = cur.y - prev.bottom() > PARAGRAPH_GAP * h && pitch.is_none_or(|step| cur.y - prev.bottom() + h > 1.35 * step);
            let sep = if same_row {
                if cur.x - prev.right() > TAB_GAP * h { "\t" } else { " " }
            } else if paragraph || (cur.x - prev.x > INDENT * h && ends_sentence(out)) {
                "\n\n"
            } else {
                "\n"
            };
            out.push_str(sep);
        } else if !out.is_empty() {
            out.push_str("\n\n");
        }
        if let Some(t) = current {
            for (i, row) in t.rows.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                out.push_str(&row.join("\t"));
            }
        } else {
            out.push_str(line.text.trim());
        }
        previous = Some(cur);
    }
}

/// Typical vertical distance between consecutive rows, if there are enough
/// repeated steps to distinguish the pitch from a section break.
fn regular_pitch(centers: impl Iterator<Item = f32>, h: f32) -> Option<f32> {
    let mut previous = None;
    let mut steps = Vec::new();
    for center in centers {
        if let Some(y) = previous {
            if center - y < 0.6 * h {
                continue;
            }
            steps.push(center - y);
        }
        previous = Some(center);
    }
    if steps.len() < 3 {
        return None;
    }
    let pitch = median(steps.iter().copied());
    let regular = steps.iter().filter(|&&s| (s - pitch).abs() <= 0.18 * pitch).count();
    (regular >= 3 && regular * 2 > steps.len()).then_some(pitch)
}

fn ends_sentence(s: &str) -> bool {
    s.trim_end().ends_with(['.', '!', '?', ':', '…', '"', '»', '”', ')'])
}

fn median(values: impl Iterator<Item = f32>) -> f32 {
    let mut v: Vec<f32> = values.filter(|x| *x > 0.0).collect();
    if v.is_empty() {
        return 0.0;
    }
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, f32::total_cmp).1
}

#[derive(Clone)]
struct Cell<'a> {
    text: &'a str,
    rect: RectF,
}

struct Table {
    rows: Vec<Vec<String>>,
    bounds: RectF,
    centers: std::ops::RangeInclusive<f32>,
    sidebar: Option<f32>,
}

struct Row<'a> {
    lines: &'a [&'a OcrLine],
    words: Vec<Cell<'a>>,
    spans: Vec<RectF>,
}

#[derive(PartialEq)]
enum RowKind {
    Table,
    Code,
}

/// Group whole lines first. A raised symbol or a low punctuation box
/// belongs to the same table row as the rest of its text.
fn word_rows<'a>(mut lines: &'a [&'a OcrLine], h: f32, gap: f32, kind: RowKind) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    while let Some(first) = lines.first() {
        let mut center = first.rect.center().y;
        let mut len = 1;
        for line in &lines[1..] {
            let cy = line.rect.center().y;
            if (cy - center).abs() >= ROW_DRIFT * h.max(line.rect.h) {
                break;
            }
            len += 1;
            center += (cy - center) / len as f32;
        }
        let (row, rest) = lines.split_at(len);
        lines = rest;
        let mut words = Vec::with_capacity(row.iter().map(|l| l.words.len().max(1)).sum());
        let mut logical_order = false;
        for line in row {
            // Vision can omit individual word boxes. Keep the complete
            // line in one cell instead of silently dropping a word.
            let reversed = !line.words.is_sorted_by(|a, b| a.rect.x <= b.rect.x);
            if line.words.is_empty()
                || !line.text.split_whitespace().eq(line.words.iter().map(|w| w.text.as_str()))
                || (reversed && kind == RowKind::Code)
            {
                words.push(Cell { text: line.text.trim(), rect: line.rect });
            } else {
                logical_order |= reversed;
                words.extend(line.words.iter().map(|w| Cell { text: w.text.as_str(), rect: w.rect }));
            }
        }
        // Geometry needs left-to-right intervals. Within an Arabic, Hebrew
        // or mixed cell, preserve the recognizer's original word sequence.
        // Code instead keeps such a line intact, estimating indentation only.
        let logical = logical_order.then(|| words.clone());
        words.sort_unstable_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
        let mut spans: Vec<RectF> = Vec::new();
        for word in &words {
            match spans.last_mut() {
                Some(span) if word.rect.x - span.right() < gap => *span = span.union(word.rect),
                _ => spans.push(word.rect),
            }
        }
        rows.push(Row { lines: row, words: logical.unwrap_or(words), spans });
    }
    rows
}

/// Two cells beside a shared gutter may be left-, right- or centre-aligned.
/// Walk the gaps together, visiting each at most once.
fn aligned(a: &Row, b: &Row, h: f32, gap: f32, first: bool) -> bool {
    let matches = |a: RectF, b: RectF| {
        let tolerance = 1.25 * h;
        (a.x - b.x).abs() <= tolerance || (a.right() - b.right()).abs() <= tolerance || (a.center().x - b.center().x).abs() <= tolerance
    };
    let (a, b) = (&a.spans, &b.spans);
    let (mut i, mut j) = (0, 0);
    while i + 1 < a.len() && j + 1 < b.len() {
        let start = a[i].right().max(b[j].right());
        let end = a[i + 1].x.min(b[j + 1].x);
        if end - start >= gap {
            // Require a pair of aligned columns to start a table. Once
            // established, one side can move or be empty in a later row.
            let left = matches(a[i], b[j]) || matches(a[0], b[0]);
            let right = matches(a[i + 1], b[j + 1]) || matches(a[a.len() - 1], b[b.len() - 1]);
            if (left && right) || (!first && (left || right)) {
                return true;
            }
        }
        if a[i + 1].x <= b[j + 1].x {
            i += 1;
        } else {
            j += 1;
        }
    }
    false
}

/// Find consecutive rows with repeated columns, allowing a single intervening
/// empty or spanning cell. Only consider each run once, even on a full page
/// of code with persistent line-number gutters.
fn detect_table(lines: &[OcrLine]) -> Option<Table> {
    if lines.len() < 2 {
        return None;
    }
    let mut ordered: Vec<_> = lines.iter().filter(|l| !l.text.trim().is_empty()).collect();
    ordered.sort_unstable_by(|a, b| a.rect.center().y.total_cmp(&b.rect.center().y));
    let h = median(ordered.iter().map(|l| l.rect.h)).max(1.0);
    let gap = (COLUMN_GAP * h).max(6.0);
    let rows = word_rows(&ordered, h, gap, RowKind::Table);
    let mut best: Option<Table> = None;
    let mut start = 0;
    while start + 1 < rows.len() {
        let mut end = start;
        while end + 1 < rows.len() {
            let mut next = end + 1;
            if rows[next].spans.len() < 2 {
                next += 1;
            }
            if next >= rows.len() || !aligned(&rows[end], &rows[next], h, gap, end == start) {
                break;
            }
            end = next;
        }
        if end > start
            && best.as_ref().is_none_or(|t| t.rows.len() < end - start + 1)
            && let Some(table) = build_table(&rows[start..=end], gap)
        {
            best = Some(table);
        }
        start = end + 1;
    }
    // Check the leading gutter against the full page only once, for
    // the selected grid. Checking all lines per candidate would be quadratic.
    let mut table = best?;
    if let Some(cut) = table.sidebar
        && has_sidebar(&table, lines, cut)
    {
        for row in &mut table.rows {
            row.remove(0);
        }
        table.rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
        table.bounds.w = table.bounds.right() - cut;
        table.bounds.x = cut;
    } else {
        table.sidebar = None;
    }
    Some(table)
}

// A list alongside a grid can line up with several records by accident.
// Only detach it if both sides have independent rows, the list continues
// past the grid, and the proposed gutter is clear across the whole page.
fn has_sidebar(table: &Table, lines: &[OcrLine], cut: f32) -> bool {
    if table.rows[0].len() < 3
        || !table.rows.iter().any(|r| r[1..].iter().all(String::is_empty))
        || table.rows.iter().filter(|r| r[0].is_empty()).count() < 2
    {
        return false;
    }
    let mut continued = false;
    for line in lines {
        if line.rect.right() <= cut {
            continued |= line.rect.y > table.bounds.bottom();
        } else if line.rect.x < cut {
            return false;
        }
    }
    continued
}

/// Sweep occupied interval endpoints, rather than allocating and rescanning
/// a row-by-pixel bitmap. Gaps crossed by a few spanning labels are allowed.
fn separators(block: &[Row], gap: f32) -> Vec<f32> {
    let tolerance = (block.len() as f32 * CROSSING_ROWS) as i32;
    let mut edges = Vec::with_capacity(block.iter().map(|r| r.spans.len() * 2).sum());
    for row in block {
        for span in &row.spans {
            edges.extend([(span.x, 1), (span.right(), -1)]);
        }
    }
    edges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut seps = Vec::new();
    let mut active = 0;
    let mut last = None;
    for (x, delta) in edges {
        active += delta;
        if active == tolerance && delta < 0 {
            last = Some(x);
        } else if active == tolerance + 1
            && delta > 0
            && let Some(start) = last
            && x - start >= gap
        {
            seps.push((start + x) * 0.5);
        }
    }
    seps
}

fn build_table(block: &[Row], gap: f32) -> Option<Table> {
    let seps = separators(block, gap);
    let columns = seps.len() + 1;
    let words: usize = block.iter().map(|r| r.words.len()).sum();
    // Every column must be occupied in at least half the rows. Bound the
    // output allocation by the number of actual words, even on sparse pages.
    if columns < 2 || columns > words / block.len().div_ceil(2) || words as f32 > MAX_CELL_WORDS * (columns * block.len()) as f32 {
        return None;
    }
    let mut table = Vec::with_capacity(block.len());
    let mut used = vec![0usize; columns];
    let (mut multi, mut cells, mut count) = (0usize, 0usize, 0usize);
    for (i, row) in block.iter().enumerate() {
        let mut values = vec![String::new(); columns];
        let mut filled = 0;
        for w in &row.words {
            let col = seps.partition_point(|x| *x < w.rect.center().x);
            let cell = &mut values[col];
            if cell.is_empty() {
                filled += 1;
                used[col] += 1;
            } else {
                cell.push(' ');
            }
            count += w.text.split_whitespace().count();
            cell.push_str(w.text);
        }
        // The outer rows anchor the grid. A pair alone needs matching
        // occupied columns to distinguish a table from unrelated controls.
        if (i == 0 || i + 1 == block.len()) && (filled < 2 || (block.len() == 2 && filled < columns)) {
            return None;
        }
        multi += usize::from(filled >= 2);
        cells += filled;
        table.push(values);
    }
    if multi * 10 < block.len() * 7 || used.iter().any(|n| n * 2 < block.len()) || count as f32 > MAX_CELL_WORDS * cells as f32 {
        return None;
    }
    let bounds = block.iter().flat_map(|r| r.lines).map(|l| l.rect).reduce(RectF::union)?;
    let centers = block.first()?.lines.first()?.rect.center().y..=block.last()?.lines.last()?.rect.center().y;
    Some(Table { rows: table, bounds, centers, sidebar: seps.first().copied() })
}
