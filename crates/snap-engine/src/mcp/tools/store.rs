//! Per-connection full-resolution frames. Pins protect the original, never the derived caches.

use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::{Mutex, MutexGuard};
use serde_json::{Value, json};
use snap_capture::WindowInfo;
use snap_core::{Error, Rect, Result, RgbaImage, t, tf};
use snap_ocr::{OcrLine, OcrResult, OcrWord};

use super::scene::Controls;
use crate::mcp::privacy;
use crate::mcp::render::{Layout, Preview};

const MAX_RECENT: usize = 16;
const MAX_ENTRIES: usize = 80;
const MAX_BYTES: usize = 256 * 1024 * 1024;

/// Pixels and their original coordinate space stay together, even across a window move.
#[derive(Clone)]
pub(in crate::mcp) struct Frame {
    pub(super) id: String,
    pub(in crate::mcp) image: Arc<RgbaImage>,
    pub(super) screen_rect: Option<Rect>,
    pub(super) window: Option<Box<WindowInfo>>,
    pub(super) scale: f32,
    pub(super) layout: Layout,
    pub(super) details: Value,
    pub(super) controls: Option<Arc<Controls>>,
    pub(super) observation_engine: snap_ocr::OcrBackend,
    pub(super) privacy: Option<privacy::Scope>,
    pub(super) privacy_timings: privacy::Timings,
    pub(super) source_size: (u32, u32),
}

impl Frame {
    pub(super) fn new(
        id: String,
        image: Arc<RgbaImage>,
        screen_rect: Option<Rect>,
        window: Option<Box<WindowInfo>>,
        scale: f32,
        layout: Layout,
        details: Value,
    ) -> Self {
        let source_size = image.dimensions();
        Self {
            id,
            image,
            screen_rect,
            window,
            scale,
            layout,
            details,
            controls: None,
            observation_engine: Default::default(),
            privacy: None,
            privacy_timings: privacy::Timings::default(),
            source_size,
        }
    }

    pub(in crate::mcp) fn window_region(&self) -> Rect {
        match (self.screen_rect, self.window.as_deref()) {
            (Some(view), Some(window)) => view.relative_to(window.rect.origin()),
            _ => Rect::new(0, 0, self.image.width(), self.image.height()),
        }
    }

    pub(super) fn same_privacy(&self, other: &Frame) -> bool {
        self.privacy == other.privacy && (self.privacy.is_none() || (self.source_size == other.source_size && self.scale == other.scale))
    }

    pub(super) fn coordinates(&self, region: Rect, preview: Option<&Preview>) -> Value {
        self.layout.coordinates(self.screen_rect, self.window.as_deref(), self.scale, region, preview)
    }

    fn bytes(&self) -> usize {
        let window_bytes = self.window.as_ref().map_or(0, |w| {
            size_of::<WindowInfo>()
                + w.title.capacity()
                + w.app_name.capacity()
                + w.app_id.as_ref().map_or(0, String::capacity)
                + w.mapping.as_ref().map_or(0, |m| m.class_name.capacity())
        });
        size_of::<Entry>()
            + size_of::<Self>()
            + size_of::<RgbaImage>()
            + self.image.as_raw().capacity()
            + self.id.capacity()
            + self.layout.heap_bytes()
            + window_bytes
            + self.controls.as_deref().map_or(0, Controls::bytes)
            + self.privacy.as_ref().map_or(0, privacy::Scope::heap_bytes)
            + metadata_bytes(&self.details)
    }
}

// Charge the owned buffers, with an allowance for JSON map nodes. Shared results are
// charged to each holder so evicting their first owner cannot undercount retained data.
fn metadata_bytes(value: &Value) -> usize {
    match value {
        Value::String(s) => s.capacity(),
        Value::Array(a) => a.capacity() * size_of::<Value>() + a.iter().map(metadata_bytes).sum::<usize>(),
        Value::Object(o) => o.iter().map(|(k, v)| 128 + k.capacity() + metadata_bytes(v)).sum(),
        _ => 0,
    }
}

fn ocr_bytes(result: &OcrResult) -> usize {
    let mut bytes = size_of::<OcrResult>()
        + result.engine.capacity()
        + result.language.as_ref().map_or(0, String::capacity)
        + result.lines.capacity() * size_of::<OcrLine>();
    for line in &result.lines {
        bytes += line.text.capacity() + line.words.capacity() * size_of::<OcrWord>();
        bytes += line.language.as_ref().map_or(0, String::capacity) + line.script.as_ref().map_or(0, String::capacity);
        bytes += line.words.iter().map(|word| word.text.capacity()).sum::<usize>();
    }
    bytes
}

/// A pending frame reserves the same space it will use after delivery. Its
/// optional pin duration starts only once the entire reply has been prepared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Retention {
    Pending(Option<Duration>),
    Recent,
    Pinned(Instant),
}

impl Retention {
    fn published(now: Instant, ttl: Option<Duration>) -> Self {
        ttl.map_or(Self::Recent, |duration| Self::Pinned(now + duration))
    }

    fn pending(self) -> bool {
        matches!(self, Self::Pending(_))
    }
}

struct Entry {
    frame: Arc<Frame>,
    bytes: usize,
    retention: Retention,
    preview: Option<(u32, Arc<Preview>)>,
    ocr: Option<(String, Arc<OcrResult>, usize)>,
}

/// Newest first. The count limit also bounds lookup work when clients pin tiny crops.
#[derive(Default)]
pub(super) struct Store(Mutex<VecDeque<Entry>>);

/// Delivery needs the new frames in the cache while it prepares the reply.
/// If any frame fails, the caller receives no IDs to release the batch's pins.
#[must_use]
pub(super) struct Pending<'a> {
    store: &'a Store,
    frames: &'a [Arc<Frame>],
}

impl Pending<'_> {
    fn owns(&self, entry: &Entry) -> bool {
        self.frames.iter().any(|frame| Arc::ptr_eq(frame, &entry.frame))
    }

    pub(super) fn commit(mut self) {
        let mut entries = self.store.entries();
        let now = Instant::now();
        // Other batches may have finished first. Keep delivery order, including
        // the newest-first order within this batch, when it becomes evictable.
        let queue = entries.make_contiguous();
        let mut next = 0;
        for i in 0..queue.len() {
            if let Retention::Pending(ttl) = queue[i].retention
                && self.owns(&queue[i])
            {
                queue[i].retention = Retention::published(now, ttl);
                queue[next..=i].rotate_right(1);
                next += 1;
            }
        }
        self.frames = &[];
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if !self.frames.is_empty() {
            self.store.entries().retain(|entry| !self.owns(entry));
        }
    }
}

fn pin_duration(seconds: Option<u64>) -> Result<Option<Duration>> {
    match seconds {
        None => Ok(None),
        Some(s @ 1..=3600) => Ok(Some(Duration::from_secs(s))),
        Some(_) => Err(Error::invalid(t("mcp.store.ttl"))),
    }
}

// Pending unpinned batches reserve recent slots as well as hard capacity.
fn available(entries: &VecDeque<Entry>) -> (usize, usize, usize) {
    let (mut slots, mut recent, mut free) = (MAX_ENTRIES, MAX_RECENT, MAX_BYTES);
    for entry in entries.iter().filter(|e| e.retention != Retention::Recent) {
        slots -= 1;
        free -= entry.bytes;
        if entry.retention == Retention::Pending(None) {
            recent -= 1;
        }
    }
    (slots, recent.min(slots), free)
}

// Reserve pending and pinned frames first, then the newest unpinned frames, then
// derived data. Only callers that preflighted the protected set may grow it.
fn trim(entries: &mut VecDeque<Entry>) {
    let (_, mut recent, mut free) = available(entries);
    entries.retain(|entry| {
        if entry.retention != Retention::Recent {
            return true;
        }
        if recent == 0 || entry.bytes > free {
            recent = 0;
            return false;
        }
        recent -= 1;
        free -= entry.bytes;
        true
    });
    // Prefer keeping expensive OCR results over encoded preview blocks.
    let mut over_budget = |bytes| {
        if bytes > free {
            return true;
        }
        free -= bytes;
        false
    };
    for entry in entries.iter_mut() {
        entry.ocr.take_if(|(_, _, bytes)| over_budget(*bytes));
    }
    for entry in entries {
        entry.preview.take_if(|(_, p)| over_budget(size_of::<Preview>() + metadata_bytes(&p.block)));
    }
}

impl Store {
    fn entries(&self) -> MutexGuard<'_, VecDeque<Entry>> {
        let mut entries = self.0.lock();
        let now = Instant::now();
        let mut expired = false;
        for entry in entries.iter_mut() {
            if matches!(entry.retention, Retention::Pinned(until) if until <= now) {
                entry.retention = Retention::Recent;
                expired = true;
            }
        }
        if expired {
            trim(&mut entries);
        }
        entries
    }

    pub(super) fn get(&self, id: &str) -> Option<Arc<Frame>> {
        self.entries().iter().find(|e| !e.retention.pending() && e.frame.id == id).map(|e| Arc::clone(&e.frame))
    }

    pub(super) fn put<'a>(&'a self, frame: &'a Arc<Frame>, pin_seconds: Option<u64>) -> Result<Pending<'a>> {
        self.put_many(std::slice::from_ref(frame), pin_seconds)
    }

    /// Reject the whole batch if retaining any new id would displace a pin or another new id.
    pub(super) fn put_many<'a>(&'a self, frames: &'a [Arc<Frame>], pin_seconds: Option<u64>) -> Result<Pending<'a>> {
        let mut entries = self.entries();
        let ttl = pin_duration(pin_seconds)?;
        let (slots, recent, mut free) = available(&entries);
        if (ttl.is_none() && frames.len() > recent) || frames.len() > slots {
            return Err(Error::invalid(t("mcp.store.full")));
        }
        let mut batch = Vec::with_capacity(frames.len());
        for (i, frame) in frames.iter().enumerate() {
            if entries.iter().any(|e| e.frame.id == frame.id) || frames[..i].iter().any(|f| f.id == frame.id) {
                return Err(Error::invalid(t("mcp.store.duplicate")));
            }
            let bytes = frame.bytes();
            free = free.checked_sub(bytes).ok_or_else(|| Error::invalid(t("mcp.store.full")))?;
            batch.push(Entry { frame: Arc::clone(frame), bytes, retention: Retention::Pending(ttl), preview: None, ocr: None });
        }
        for entry in batch {
            entries.push_front(entry);
        }
        trim(&mut entries);
        Ok(Pending { store: self, frames })
    }

    pub(super) fn pin(&self, id: &str, ttl_seconds: Option<u64>) -> Result<Value> {
        let mut entries = self.entries();
        let ttl = pin_duration(ttl_seconds)?;
        let entry = entries
            .iter_mut()
            .find(|e| !e.retention.pending() && e.frame.id == id)
            .ok_or_else(|| Error::NotFound(tf("mcp.error.unknown_capture", &[("id", id)])))?;
        entry.retention = Retention::published(Instant::now(), ttl);
        trim(&mut entries);
        Ok(json!({ "capture_id": id, "pinned": ttl.is_some(), "ttl_seconds": ttl_seconds }))
    }

    pub(super) fn preview(&self, id: &str, max_side: u32) -> Option<Arc<Preview>> {
        let entries = self.entries();
        let (side, preview) = entries.iter().find(|e| e.frame.id == id)?.preview.as_ref()?;
        (*side == max_side).then(|| Arc::clone(preview))
    }

    pub(super) fn cache_preview(&self, id: &str, max_side: u32, preview: Arc<Preview>) {
        let mut entries = self.entries();
        if let Some(entry) = entries.iter_mut().find(|e| e.frame.id == id) {
            entry.preview = Some((max_side, preview));
            trim(&mut entries);
        }
    }

    pub(super) fn ocr(&self, id: &str, key: &str) -> Option<Arc<OcrResult>> {
        let (image, previous, result) = {
            let entries = self.entries();
            let entry = entries.iter().find(|e| e.frame.id == id)?;
            if let Some((cached_key, result, _)) = &entry.ocr
                && cached_key == key
                && !result.provisional
            {
                return Some(Arc::clone(result));
            }
            // A privacy report contains counts, not mask coordinates. Never share
            // derived text across different captures when either one was masked.
            if entry.frame.details.get("privacy").is_some() {
                return None;
            }
            // Compare at most one candidate's pixels, outside the session lock.
            let (previous, result) = entries.iter().find_map(|other| {
                let (cached_key, result, _) = other.ocr.as_ref()?;
                (cached_key == key
                    && !result.provisional
                    && !other.retention.pending()
                    && other.frame.details.get("privacy").is_none()
                    && other.frame.image.dimensions() == entry.frame.image.dimensions())
                .then_some((&other.frame.image, result))
            })?;
            (Arc::clone(&entry.frame.image), Arc::clone(previous), Arc::clone(result))
        };
        if !Arc::ptr_eq(&image, &previous) && image.as_raw() != previous.as_raw() {
            return None;
        }
        self.cache_ocr(id, key.to_owned(), Arc::clone(&result));
        Some(result)
    }

    pub(super) fn cache_ocr(&self, id: &str, key: String, ocr: Arc<OcrResult>) {
        // An automatic read can improve on the same pixels as soon as the system reader is warm.
        if ocr.provisional {
            return;
        }
        let bytes = key.capacity() + ocr_bytes(&ocr);
        let mut entries = self.entries();
        if let Some(entry) = entries.iter_mut().find(|e| e.frame.id == id) {
            entry.ocr = Some((key, ocr, bytes));
            trim(&mut entries);
        }
    }
}
