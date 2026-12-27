//! Opt-in, per-MCP-session window streams. No frames go through the recorder,
//! the history, or a temporary file. The last client dropping the pool stops capture.

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use snap_capture::WindowInfo;
use snap_core::{Capture, CaptureContext, CaptureKind, Error, Rect, Result, capture::tidy_title, t, tf};
use snap_record::WindowStream;

pub(super) const IDLE_MS: u64 = 10_000;
const IDLE: Duration = Duration::from_millis(IDLE_MS);
const MAX_STREAMS: usize = 4;
const RECHECK: Duration = Duration::from_millis(500);

// A fresh surface number alone cannot identify a window move or a restarted stream.
// Each watch remembers its own mapping revision, even if another reader got here first.
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
pub(super) struct Cursor {
    pub sequence: u64,
    revision: u64,
}

pub(super) struct Sample {
    pub capture: Capture,
    pub source: &'static str,
    pub age_ms: u64,
    pub cursor: Cursor,
    pub reused: bool,
}

struct Active {
    revision: u64,
    target: WindowInfo,
    stream: WindowStream,
    last_used: Instant,
}

enum Slot {
    Opening,
    Running(Box<Active>),
    Closed,
}

struct Entry {
    id: u64,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Pool {
    /// Most recently sampled first. Only the index is shared across windows.
    entries: VecDeque<Arc<Entry>>,
    reaping: bool,
}

#[derive(Default)]
pub(super) struct Streams(Arc<Mutex<Pool>>);

impl Streams {
    pub(super) fn stop(&self, id: u64) -> bool {
        let mut pool = self.0.lock();
        let Some(index) = pool.entries.iter().position(|entry| entry.id == id) else { return false };
        let Some(entry) = pool.entries.remove(index) else { return false };
        drop(pool);
        !matches!(std::mem::replace(&mut *entry.slot.lock(), Slot::Closed), Slot::Closed)
    }

    fn reserve(&self, id: u64, continuing: bool) -> Result<Arc<Entry>> {
        let mut pool = self.0.lock();
        let existing = pool.entries.iter().position(|e| e.id == id).and_then(|i| pool.entries.remove(i));
        let existing = existing.filter(|e| !e.slot.try_lock().is_some_and(|s| matches!(*s, Slot::Closed)));
        if continuing && existing.is_none() {
            return Err(unavailable());
        }
        if !pool.reaping {
            self.start_reaper()?;
            pool.reaping = true;
        }
        let entry = existing.unwrap_or_else(|| Arc::new(Entry { id, slot: Mutex::new(Slot::Opening) }));
        pool.entries.push_front(entry.clone());
        let evicted = if pool.entries.len() > MAX_STREAMS { pool.entries.pop_back() } else { None };
        drop(pool);
        if let Some(old) = evicted {
            *old.slot.lock() = Slot::Closed;
        }
        Ok(entry)
    }

    pub(super) fn sample(&self, window: &WindowInfo) -> Result<Sample> {
        self.sample_changed(window, None)?.ok_or_else(unavailable)
    }

    /// Pass None to start. An unchanged picture and mapping avoid even a GPU readback.
    /// A stopped watch must not silently reopen a stream on its next timer tick.
    pub(super) fn sample_changed(&self, window: &WindowInfo, previous: Option<Cursor>) -> Result<Option<Sample>> {
        let reservation = self.reserve(window.id, previous.is_some())?;
        let mut slot = reservation.slot.lock();
        // Leave the slot closed on any error, including a failed identity check.
        let existing = match std::mem::replace(&mut *slot, Slot::Closed) {
            Slot::Closed => return Err(unavailable()),
            Slot::Opening => None,
            Slot::Running(entry) => {
                check_owner(&entry.target, window)?;
                // A resized window needs a new native stream, with a matching output surface.
                (entry.last_used.elapsed() < IDLE && entry.target.rect.size() == window.rect.size()).then_some(entry)
            }
        };
        let reused = existing.is_some();
        let mut entry = match existing {
            Some(entry) => entry,
            None if previous.is_some() => return Err(unavailable()),
            None => {
                let stream = WindowStream::open(window.id, window.pid).map_err(stream_error)?;
                Box::new(Active {
                    revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
                    target: window.clone(),
                    stream,
                    last_used: Instant::now(),
                })
            }
        };
        let sequence = previous.filter(|cursor| cursor.revision == entry.revision).map(|cursor| cursor.sequence);
        let mut picture = entry.stream.latest(sequence).map_err(stream_error)?;
        // Validate *after* reading the pixels. A window can close, resize, or change owners
        // while the first frame arrives. Errors drop the removed entry, including its surface.
        let mut current = validate(&entry.target)?;
        if picture.is_none() && current != entry.target {
            // Moving an idle window can change screen coordinates without a new surface.
            // Refresh the capture metadata instead of handing the watch an old mapping.
            picture = entry.stream.latest(None).map_err(stream_error)?;
            current = validate(&entry.target)?;
        }
        if !entry.stream.is_running() {
            return Err(unavailable());
        }
        if current != entry.target {
            entry.revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed);
            entry.target = current.clone();
        }
        let revision = entry.revision;
        entry.last_used = Instant::now();
        *slot = Slot::Running(entry);
        drop(slot);

        let Some(frame) = picture else { return Ok(None) };
        let rect = Rect::new(current.rect.x, current.rect.y, frame.image.width(), frame.image.height());
        let mut capture = Capture::new(CaptureKind::Window, frame.image, rect, frame.scale_factor);
        let age_ms = frame.displayed_at.elapsed().as_millis() as u64;
        capture.taken_at_ms = capture.taken_at_ms.saturating_sub(age_ms as i64);
        capture.context = CaptureContext {
            app_name: Some(current.app_name.clone()),
            app_id: current.app_id.clone(),
            window_title: tidy_title(&current.title),
            ..CaptureContext::default()
        };
        capture.window = Some(Box::new(current));
        Ok(Some(Sample { capture, source: "sck_stream", age_ms, cursor: Cursor { sequence: frame.sequence, revision }, reused }))
    }

    /// The stdio reader can stay blocked forever after one request, so expire even with no traffic.
    fn start_reaper(&self) -> Result<()> {
        let weak = Arc::downgrade(&self.0);
        thread::Builder::new().name("snap-window-expiry".into()).spawn(move || {
            loop {
                thread::sleep(RECHECK);
                let Some(pool) = weak.upgrade() else { break };
                let mut pool = pool.lock();
                pool.entries.retain(|entry| {
                    let Some(mut slot) = entry.slot.try_lock() else { return true };
                    match &*slot {
                        Slot::Opening => true,
                        Slot::Closed => false,
                        Slot::Running(active) => {
                            let idle = active.last_used.elapsed();
                            if active.stream.is_running() && idle < IDLE && (idle < RECHECK || validate(&active.target).is_ok()) {
                                return true;
                            }
                            *slot = Slot::Closed;
                            false
                        }
                    }
                });
                if pool.entries.is_empty() {
                    pool.reaping = false;
                    break;
                }
            }
        })?;
        Ok(())
    }
}

fn check_owner(target: &WindowInfo, current: &WindowInfo) -> Result<()> {
    if target.pid != current.pid || target.app_id != current.app_id || target.app_name != current.app_name {
        return Err(Error::NotFound(tf("stream.identity", &[("id", &target.id.to_string())])));
    }
    Ok(())
}

fn validate(target: &WindowInfo) -> Result<WindowInfo> {
    let current = snap_capture::window_by_id(target.id)?;
    check_owner(target, &current)?;
    if current.rect.size() != target.rect.size() {
        return Err(Error::invalid(t("capture.error.window_changed")));
    }
    Ok(current)
}

fn stream_error(error: Error) -> Error {
    #[cfg(target_os = "macos")]
    if matches!(error, Error::Permission(_)) {
        let host = crate::agent::host_app().unwrap_or_else(|| t("engine.agent.unknown_host").into_owned());
        return Error::permission(tf("stream.permission", &[("host", &host)]));
    }
    error
}

fn unavailable() -> Error {
    Error::NotFound(t("stream.unavailable").into_owned())
}
