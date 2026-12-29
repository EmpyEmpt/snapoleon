use std::time::Instant;

use egui_winit::accesskit_winit;
use winit::event_loop::EventLoopProxy;

use crate::{OsRequest, WindowKey, window::EditAction};

/// Everything the event loop can be woken with.
pub(crate) enum Msg<E> {
    User(E),
    Repaint {
        key: WindowKey,
        at: Instant,
    },
    RepaintAll,
    Hook(AppHook),
    /// A screen reader or another accessibility client asked a window for its tree, acted on it, or went away.
    AccessKit(accesskit_winit::Event),
}

impl<E> From<accesskit_winit::Event> for Msg<E> {
    fn from(event: accesskit_winit::Event) -> Self {
        Msg::AccessKit(event)
    }
}

/// What the OS integration (the macOS app delegate and app menu) hands the loop.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum AppHook {
    Request(OsRequest),
    /// An Edit menu command for the window with the keyboard focus.
    Edit(EditAction),
}

/// Thread-safe handle to the running shell; wakes the loop from any thread.
pub struct Proxy<E: Send + 'static> {
    inner: Destination<E>,
}

enum Destination<E: Send + 'static> {
    Native(EventLoopProxy<Msg<E>>),
    #[cfg(target_os = "macos")]
    Preview(std::sync::mpsc::Sender<E>),
}

impl<E: Send + 'static> Clone for Proxy<E> {
    fn clone(&self) -> Self {
        match &self.inner {
            Destination::Native(proxy) => Self::new(proxy.clone()),
            #[cfg(target_os = "macos")]
            Destination::Preview(tx) => Self::preview(tx.clone()),
        }
    }
}

impl<E: Send + 'static> Proxy<E> {
    pub(crate) fn new(inner: EventLoopProxy<Msg<E>>) -> Self {
        Self { inner: Destination::Native(inner) }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn preview(tx: std::sync::mpsc::Sender<E>) -> Self {
        Self { inner: Destination::Preview(tx) }
    }

    /// Deliver a user event to [`ShellApp::event`](crate::ShellApp::event).
    /// Silently dropped once the event loop has exited.
    pub fn send(&self, e: E) {
        match &self.inner {
            Destination::Native(proxy) => {
                let _ = proxy.send_event(Msg::User(e));
            }
            #[cfg(target_os = "macos")]
            Destination::Preview(tx) => {
                let _ = tx.send(e);
            }
        }
    }

    /// Repaint every window.
    pub fn repaint_all(&self) {
        if let Some(proxy) = self.event_loop() {
            let _ = proxy.send_event(Msg::RepaintAll);
        }
    }

    /// The loop's own proxy, for the AccessKit adapters.
    pub(crate) fn event_loop(&self) -> Option<&EventLoopProxy<Msg<E>>> {
        match &self.inner {
            Destination::Native(proxy) => Some(proxy),
            #[cfg(target_os = "macos")]
            Destination::Preview(_) => None,
        }
    }

    pub(crate) fn repaint_at(&self, key: WindowKey, at: Instant) {
        if let Some(proxy) = self.event_loop() {
            let _ = proxy.send_event(Msg::Repaint { key, at });
        }
    }
}
