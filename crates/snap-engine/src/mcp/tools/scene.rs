//! Bind native controls to the captured window, then reconcile them with visible text.
//! Snapshot data never refers to the current desktop when replayed by capture ID.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

use serde::Serialize;
use snap_capture::{InspectOptions, InspectedElement, Inspection};
use snap_core::{Error, Point, Rect, Result, t};
use snap_ocr::OcrResult;

use super::{Frame, ocr};
use crate::mcp::watch::normalize;

pub(super) struct Controls {
    pub status: &'static str,
    pub native: Inspection,
}

impl Controls {
    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.native.elements.capacity() * size_of::<InspectedElement>()
            + self.native.elements.iter().map(|item| item.role.capacity() + item.name.capacity()).sum::<usize>()
    }

    pub fn snapshot(frame: &Frame) -> Self {
        // A non-overlapping AX label can repeat text covered by a mask elsewhere.
        // Never even query AX for masked lookups, including for automatic masks.
        let unavailable = |status| Self { status, native: Inspection::default() };
        if frame.privacy.is_some() {
            return unavailable("masked");
        }
        match inspect(frame, None) {
            Ok(native) => Self { status: "ok", native },
            Err(Error::Permission(_)) => unavailable("permission_denied"),
            Err(Error::Unsupported(_)) => unavailable("unsupported"),
            Err(_) => unavailable("unavailable"),
        }
    }
}

pub(super) fn inspect(frame: &Frame, role: Option<&str>) -> Result<Inspection> {
    let Some(window) = frame.window.as_deref() else { return Err(Error::invalid(t("observe.identity"))) };
    if frame.privacy.is_some() {
        return Err(Error::Policy(t("watch.private_control").into_owned()));
    }
    // AX returns the physical window frame. A stream changing its backing scale
    // mid-move must not attach old coordinates to pixels from another display.
    if frame.source_size != (window.rect.w, window.rect.h) {
        return Err(Error::invalid(t("inspect.changed")));
    }
    let mut native = snap_capture::inspect_window(window, &InspectOptions { role: role.map(str::to_owned), name: None, limit: 200 })?;
    let region = frame.window_region();
    native.elements.retain(|item| item.rect.is_some_and(|r| r.intersect(region) == Some(r)));
    Ok(native)
}

#[derive(Serialize, PartialEq)]
pub(super) struct Element {
    pub id: String,
    pub name: String,
    pub role: String,
    pub source: &'static str,
    pub rect: Rect,
    center: Point,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    confidence: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    script: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language_confidence: Option<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub match_rects: Vec<Rect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub same_name_count: Option<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    matches_truncated: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    estimated: bool,
}

impl Element {
    fn new(name: String, role: String, source: &'static str, rect: Rect) -> Self {
        Self {
            id: String::new(),
            source,
            role,
            name,
            rect,
            center: Point::new(rect.x + (rect.w / 2) as i32, rect.y + (rect.h / 2) as i32),
            enabled: None,
            selected: None,
            checked: None,
            confidence: None,
            language: None,
            script: None,
            language_confidence: None,
            match_rects: Vec::new(),
            same_name_count: None,
            matches_truncated: false,
            estimated: false,
        }
    }

    pub fn crop(&self) -> Rect {
        if matches!(self.role.as_str(), "text" | "static_text") && self.match_rects.len() == 1 { self.match_rects[0] } else { self.rect }
    }

    fn is_control(&self) -> bool {
        self.role.ends_with("button") || matches!(self.role.as_str(), "checkbox" | "link" | "switch" | "tab" | "menu_item")
    }
}

pub(in crate::mcp) fn local(rect: Rect, view: Rect) -> Option<Rect> {
    let clipped = rect.intersect(Rect::new(0, 0, view.w, view.h))?;
    Some(Rect::new(view.x + clipped.x, view.y + clipped.y, clipped.w, clipped.h))
}

fn overlaps(label: Rect, control: Rect) -> bool {
    label.intersect(control).is_some_and(|r| r.area() * 2 >= label.area())
}

fn accessible(controls: &Inspection, region: Rect) -> Vec<Element> {
    let mut items: Vec<_> = controls
        .elements
        .iter()
        .filter_map(|item| {
            let rect = item.rect.filter(|r| r.intersect(region) == Some(*r))?;
            let mut row = Element::new(item.name.clone(), item.role.clone(), "ax", rect);
            row.enabled = item.enabled;
            row.checked = item.checked;
            row.selected = item.selected;
            Some(row)
        })
        .collect();
    // Some AX trees expose both the button and a child carrying exactly its caption.
    let captions: Vec<_> =
        items.iter().filter(|item| item.is_control() && !item.name.is_empty()).map(|item| (item.rect, normalize(&item.name))).collect();
    items.retain(|item| {
        !matches!(item.role.as_str(), "text" | "static_text")
            || !captions.iter().any(|(rect, name)| overlaps(item.rect, *rect) && *name == normalize(&item.name))
    });
    items
}

/// IDs are assigned before any query, role filter or output limit. Position breaks
/// ties for repeated names, while a uniquely named control can move or change state.
fn identify(frame: &Frame, rows: &mut [Element]) {
    rows.sort_by_key(|row| (row.rect.y, row.rect.x, row.rect.h, row.rect.w));
    let mut labels = HashMap::new();
    let mut identities = HashMap::new();
    let mut keys = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        let name = normalize(&row.name);
        let mut key = DefaultHasher::new();
        if let Some(window) = &frame.window {
            (window.id, window.pid).hash(&mut key);
        } else if frame.details["source"] != "file" {
            frame.id.hash(&mut key);
        }
        (&row.role, &name).hash(&mut key);
        *identities.entry(key.finish()).or_insert(0_u32) += 1;
        *labels.entry(name.clone()).or_insert(0_usize) += 1;
        keys.push((key, name));
    }
    let mut occurrences = HashMap::new();
    for (row, (mut key, name)) in rows.iter_mut().zip(keys) {
        let count = labels[&name];
        row.same_name_count = (count > 1 && !name.is_empty()).then_some(count);
        // Never silently retarget an old reference when the first of two
        // identical buttons disappears or a region omits one of them.
        if name.is_empty() || identities[&key.finish()] > 1 {
            row.rect.hash(&mut key);
        }
        let occurrence = occurrences.entry(key.finish()).or_insert(0_u32);
        *occurrence += 1;
        occurrence.hash(&mut key);
        row.id = format!("u{:016x}", key.finish());
    }
}

pub(super) fn elements(
    frame: &Frame,
    region: Rect,
    controls: Option<&Inspection>,
    result: Option<&OcrResult>,
    query: Option<&str>,
) -> Vec<Element> {
    let mut items = controls.map(|c| accessible(c, region)).unwrap_or_default();
    let ax_count = items.len();
    let view = frame.window_region();
    if let Some(ocr) = result {
        let mut phrases = HashMap::<usize, Vec<_>>::new();
        if let Some(query) = query {
            for hit in ocr.find(query) {
                phrases.entry(hit.line_index).or_default().push(hit);
            }
        }
        for (i, line) in ocr.lines.iter().enumerate() {
            let Some(rect) = local(line.rect.round(), view) else { continue };
            let name = normalize(&line.text);
            if name.is_empty() {
                continue;
            }
            // Do not turn a nearby word into a button by proximity. Require the
            // provider's actual caption and substantial overlap with these pixels.
            let paired = items[..ax_count]
                .iter_mut()
                .filter(|item| item.source == "ax" && overlaps(rect, item.rect) && normalize(&item.name) == name)
                .min_by_key(|item| (!item.is_control(), item.rect.area()));
            let row = if let Some(item) = paired {
                item.source = "ax+ocr";
                item
            } else {
                let index = items.len();
                items.push(Element::new(line.text.clone(), "text".to_owned(), "ocr", rect));
                &mut items[index]
            };
            row.confidence = ocr::line_confidence(line);
            row.language.clone_from(&line.language);
            row.script.clone_from(&line.script);
            row.language_confidence = line.language_confidence;
            for hit in phrases.remove(&i).into_iter().flatten() {
                if row.match_rects.len() == 32 {
                    row.matches_truncated = true;
                    break;
                }
                if let Some(r) = local(hit.rect.round(), view) {
                    row.match_rects.push(r);
                    row.estimated |= hit.estimated;
                }
            }
        }
    }
    identify(frame, &mut items);
    if let Some(needle) = query.map(normalize) {
        items.retain(|item| !item.match_rects.is_empty() || normalize(&item.name).contains(&needle));
    }
    items
}
