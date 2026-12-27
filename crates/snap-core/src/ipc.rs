//! Messages between the CLI / URL-scheme handler / second instance and the
//! running app. Transport (named pipe / unix socket, newline-delimited JSON)
//! lives in `snap-platform::ipc`.

use serde::{Deserialize, Serialize};

use crate::{
    capture::{CaptureContext, CaptureKind, WindowInfo},
    geom::Rect,
    hotkey::Action,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    /// Run an action as if its hotkey was pressed.
    Action {
        action: Action,
        #[serde(default)]
        pipeline: Option<String>,
        /// Skip the interactive overlay for region actions.
        #[serde(default)]
        region: Option<Rect>,
        #[serde(default)]
        window_title: Option<String>,
        #[serde(default)]
        window_id: Option<u64>,
        #[serde(default)]
        monitor: Option<usize>,
    },
    /// A `snapoleon://` link. A web page can fire one, so it names only the action: the app runs
    /// the interactive form of it (overlay, picker) with the default pipeline, never a target,
    /// a pipeline or a path taken from the URL.
    Link {
        action: Action,
    },
    /// Open a file (image or `.snap` project) in the editor.
    Edit {
        path: String,
    },
    Pin {
        path: String,
    },
    /// Run a pipeline over an existing image file.
    Process {
        path: String,
        pipeline: String,
    },
    ShowWindow {
        window: AppWindow,
    },
    ReloadSettings,
    Quit,
    /// Take a screenshot for a headless `snapoleon capture` or `snapoleon mcp` and write it as a PNG to `out`; the
    /// answer carries the path and a [`GrabInfo`]. macOS checks Screen Recording against the app that started a
    /// process, so a command run from a terminal or an agent host cannot use Snapoleon's grant itself: it hands the
    /// grab to the running app, which holds it.
    Grab {
        target: GrabTarget,
        #[serde(default)]
        cursor: bool,
        out: String,
    },
    /// Quiet agent capture to a private, temporary RGBA file. A distinct command makes older apps reject
    /// observations instead of using their normal capture settings or guessing a window.
    #[cfg(target_os = "macos")]
    Observe {
        target: GrabTarget,
        /// Identifies the client's open, empty file in the per-user temporary directory.
        nonce: u64,
    },
    /// The running app's version and privacy permissions, answered in [`Response::status`].
    Status,
}

/// What a [`Request::Grab`] captures. Coordinates are virtual-desktop physical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GrabTarget {
    Monitor {
        index: usize,
    },
    AllMonitors,
    Window {
        id: u64,
    },
    /// A unique title or app name. Older apps must reject this target, since they pick the first match.
    #[serde(rename = "unique_window", alias = "window_titled")]
    WindowTitled {
        title: String,
    },
    Region {
        rect: Rect,
    },
    ElementAtCursor,
}

/// Everything about a grabbed capture except its pixels, which are in the file the request named.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrabInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at_ms: Option<i64>,
    pub kind: CaptureKind,
    /// Set for raw RGBA observations. A window's backing image can differ from its on-screen size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_size: Option<(u32, u32)>,
    pub screen_rect: Rect,
    pub scale_factor: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<Box<WindowInfo>>,
    #[serde(default)]
    pub context: CaptureContext,
    #[serde(default)]
    pub tone_mapped: bool,
}

/// The privacy permissions and desktop access of one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permissions {
    /// Windows can expose a monitor to a service without allowing desktop capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactive_session: Option<bool>,
    pub screen_recording: bool,
    pub accessibility: bool,
    pub input_monitoring: bool,
    pub microphone: bool,
    /// macOS: this process sent the user to grant Screen Recording and still cannot use it, so a grant made since
    /// applies only after a relaunch (`snap_platform::permissions::needs_relaunch`; also true when the user left it
    /// off).
    #[serde(default)]
    pub needs_relaunch: bool,
}

/// The running app, as [`Request::Status`] reports it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AppStatus {
    pub version: String,
    pub pid: u32,
    pub exe: String,
    pub permissions: Permissions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppWindow {
    Library,
    Settings,
    About,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The answer to a grab or observation. Only regular grabs return a named file at `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grab: Option<GrabInfo>,
    /// The answer to [`Request::Status`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<AppStatus>,
}

impl Response {
    pub fn ok() -> Self {
        Self { ok: true, ..Default::default() }
    }
    pub fn err(e: impl std::fmt::Display) -> Self {
        Self { ok: false, error: Some(e.to_string()), ..Default::default() }
    }
}

/// Parse a `snapoleon://<action>` URL. Anything after `?` is ignored: a URL is untrusted input,
/// so it cannot carry a region, a window, a pipeline or a file path.
pub fn parse_url(url: &str) -> Option<Request> {
    let rest = url.strip_prefix(&format!("{}://", crate::URL_SCHEME))?;
    let path = rest.split(['?', '#']).next().unwrap_or_default().trim_matches('/');
    match path {
        "library" => Some(Request::ShowWindow { window: AppWindow::Library }),
        "settings" => Some(Request::ShowWindow { window: AppWindow::Settings }),
        key => Some(Request::Link { action: Action::from_key(key)? }),
    }
}
