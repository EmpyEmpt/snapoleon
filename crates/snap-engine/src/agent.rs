//! What the command line and the MCP server share as processes outside the app: captures that go through the
//! running app when this process may not read the screen, the privacy-permission report, and the window list as
//! agents should see it.
//!
//! macOS checks Screen Recording against the *responsible* app. For `snapoleon capture` or `snapoleon mcp` started
//! from a terminal or an agent host (Terminal, iTerm, an editor, Claude) that is the host, not Snapoleon, so the
//! user's grant to Snapoleon does not count there. Such a process hands the grab to the running app
//! via IPC. Only the CLI may start the app in the background. Quiet observations require an already running app,
//! since a first launch can open onboarding.

use std::path::Path;

use serde_json::{Value, json};
use snap_core::{
    Error, Result,
    ipc::{AppStatus, GrabInfo, GrabTarget, Permissions, Request, Response},
    settings::ImageFormat,
    t, tf,
};
use snap_platform::permissions::{self, Perm};

use crate::{CaptureRequest, Engine};

/// [`Engine::capture`] for a process outside the app.
pub fn capture(engine: &Engine, request: &CaptureRequest) -> Result<snap_core::Capture> {
    #[cfg(target_os = "macos")]
    if !permissions::granted(Perm::ScreenRecording)
        && let Some(target) = mac::grab_target(request)
    {
        return mac::through_app(target, mac::Relay::Cli { cursor: engine.settings().capture.include_cursor });
    }
    capture_cli(engine, request)
}

fn capture_cli(engine: &Engine, request: &CaptureRequest) -> Result<snap_core::Capture> {
    if let CaptureRequest::WindowTitled(title) = request {
        return engine.capture(&CaptureRequest::Window(Some(resolve_window(title)?.id)));
    }
    engine.capture(request)
}

/// Quiet MCP captures never start the app, change desktop settings, or fall back to another target.
pub(crate) fn observe(_engine: &Engine, request: &CaptureRequest) -> Result<snap_core::Capture> {
    #[cfg(target_os = "macos")]
    {
        // Exact SCK grabs already preflight the host before acquiring any pixels. Only relay
        // a permission denial, never a missing window, changed owner or invalid crop.
        if matches!(request, CaptureRequest::Window(Some(_))) {
            match crate::capture::observe(request) {
                Err(Error::Permission(_)) => {}
                result => return result,
            }
        } else if can_read_screen() {
            return crate::capture::observe(request);
        }
        let target = mac::grab_target(request).ok_or_else(|| Error::invalid(t("quiet.target")))?;
        mac::through_app(target, mac::Relay::Quiet)
    }
    #[cfg(not(target_os = "macos"))]
    crate::capture::observe(request)
}

/// Match all exact titles and app names before considering substrings. Never break ties by z-order.
pub(crate) fn resolve_window(title: &str) -> Result<snap_capture::WindowInfo> {
    let needle = title.trim().to_lowercase();
    if needle.is_empty() {
        return Err(Error::invalid(t("engine.error.empty_window_name")));
    }
    #[cfg(target_os = "macos")]
    if !can_read_screen() {
        return Err(mac::host_permission_error());
    }
    let mut exact = Vec::new();
    let mut partial = Vec::new();
    for window in snap_capture::windows()?.into_iter().filter(listed_window) {
        let name = window.title.trim().to_lowercase();
        let app = window.app_name.trim().to_lowercase();
        if name == needle || app == needle {
            exact.push(window);
        } else if name.contains(&needle) || app.contains(&needle) {
            partial.push(window);
        }
    }
    let matches = if exact.is_empty() { partial } else { exact };
    match matches.as_slice() {
        [] => Err(Error::NotFound(tf("engine.error.no_window", &[("title", title)]))),
        [window] => Ok(window.clone()),
        _ => {
            let ids = matches.iter().map(|w| w.id.to_string()).collect::<Vec<_>>().join(", ");
            Err(Error::invalid(tf("quiet.ambiguous", &[("ids", &ids)])))
        }
    }
}

/// The app's half of [`Request::Grab`], run on a worker thread: capture, write the PNG to `out`, describe it.
pub fn grab(engine: &Engine, target: GrabTarget, cursor: bool, out: &Path) -> Response {
    let mut settings = engine.settings();
    let with_cursor;
    let engine = if settings.capture.include_cursor == cursor {
        engine
    } else {
        settings.capture.include_cursor = cursor;
        with_cursor = Engine::with_parts(settings, engine.secrets(), None);
        &with_cursor
    };
    let grabbed = capture_cli(engine, &capture_request(target)).and_then(|cap| {
        snap_image::encode::save(&cap.image, out, ImageFormat::Png, 100, false, Some(cap.scale_factor))?;
        Ok(cap)
    });
    grab_response(grabbed, Some(out))
}

/// The app's half of a quiet observation. Keep large images out of the size-limited IPC message and avoid a
/// full-resolution PNG round trip before the caller crops or downsizes them.
#[cfg(target_os = "macos")]
pub fn grab_observation(target: GrabTarget, nonce: u64) -> Response {
    use std::{
        io::Write,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };

    let grabbed = (|| {
        let path = mac::observation_path(nonce);
        let mut file = std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() != 0 || meta.mode() & 0o077 != 0 {
            return Err(Error::invalid(t("quiet.invalid_image")));
        }
        // Both processes now hold the file. Unlink before writing any pixels, even if the client dies mid-capture.
        std::fs::remove_file(path)?;
        if !can_read_screen() {
            return Err(Error::permission(tf("capture.permission.needed", &[("what", &t("capture.permission.screen_recording"))])));
        }
        let cap = crate::capture::observe(&capture_request(target))?;
        file.write_all(cap.image.as_raw())?;
        Ok(cap)
    })();
    grab_response(grabbed, None)
}

fn capture_request(target: GrabTarget) -> CaptureRequest {
    match target {
        GrabTarget::Monitor { index } => CaptureRequest::Monitor(index),
        GrabTarget::AllMonitors => CaptureRequest::AllMonitors,
        GrabTarget::Window { id } => CaptureRequest::Window(Some(id)),
        GrabTarget::WindowTitled { title } => CaptureRequest::WindowTitled(title),
        GrabTarget::Region { rect } => CaptureRequest::Rect(rect),
        GrabTarget::ElementAtCursor => CaptureRequest::ElementAtCursor,
    }
}

fn grab_response(grabbed: Result<snap_core::Capture>, out: Option<&Path>) -> Response {
    match grabbed {
        Ok(cap) => Response {
            ok: true,
            path: out.map(|p| p.display().to_string()),
            grab: Some(GrabInfo {
                taken_at_ms: Some(cap.taken_at_ms),
                kind: cap.kind,
                pixel_size: out.is_none().then(|| cap.image.dimensions()),
                screen_rect: cap.screen_rect,
                scale_factor: cap.scale_factor,
                window: cap.window,
                context: cap.context,
                tone_mapped: cap.tone_mapped,
            }),
            ..Response::default()
        },
        Err(e) => Response::err(crate::exec::error_text(&e)),
    }
}

/// The privacy permissions of this process.
pub fn permissions() -> Permissions {
    #[cfg(windows)]
    let interactive_session = snap_capture::interactive_session();
    #[cfg(not(windows))]
    let interactive_session = None;
    Permissions {
        interactive_session,
        screen_recording: interactive_session != Some(false) && permissions::granted(Perm::ScreenRecording),
        accessibility: permissions::granted(Perm::Accessibility),
        input_monitoring: permissions::granted(Perm::InputMonitoring),
        microphone: permissions::granted(Perm::Microphone),
        needs_relaunch: permissions::needs_relaunch(),
    }
}

/// The app's answer to [`Request::Status`].
pub fn status() -> Response {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    let status = AppStatus { version: snap_core::VERSION.to_owned(), pid: std::process::id(), exe, permissions: permissions() };
    Response { ok: true, status: Some(status), ..Response::default() }
}

/// The running app's status; `None` when no app runs or it does not answer (an older version).
pub(crate) fn app_status() -> Option<AppStatus> {
    if !snap_platform::ipc::instance_running() {
        return None;
    }
    snap_platform::ipc::send(&Request::Status).ok().and_then(|r| r.status)
}

/// The monitors as the CLI and the MCP server report them.
pub(crate) fn monitors_json() -> Result<Vec<Value>> {
    Ok(snap_capture::monitors()?
        .iter()
        .map(|m| {
            json!({
                "index": m.index,
                "name": m.name,
                "x": m.rect.x, "y": m.rect.y, "width": m.rect.w, "height": m.rect.h,
                "scale_factor": m.scale_factor,
                "primary": m.is_primary,
                "hdr": m.hdr,
                "refresh_hz": m.refresh_hz,
            })
        })
        .collect())
}

/// The windows, front to back, as the CLI and the MCP server report them. Snapoleon's own untitled windows are left
/// out: on macOS the text input system gives every app with a text field an invisible 500x500 cursor-accessory
/// window (`TUINSWindow`), which window lists report as an untitled Snapoleon window and which is never worth a capture.
pub(crate) fn windows_json() -> Result<Vec<Value>> {
    Ok(listed_windows()?.iter().map(window_json).collect())
}

pub(crate) fn listed_windows() -> Result<Vec<snap_capture::WindowInfo>> {
    let mut windows = snap_capture::windows_with_transients()?;
    windows.retain(listed_window);
    Ok(windows)
}

fn listed_window(w: &snap_capture::WindowInfo) -> bool {
    !(cfg!(target_os = "macos") && w.title.is_empty() && w.app_name.eq_ignore_ascii_case(snap_core::APP_NAME))
}

/// List rows and capture results use the same frame and ownership conventions.
pub(crate) fn window_json(w: &snap_capture::WindowInfo) -> Value {
    let mut value = json!({
        "id": w.id,
        "title": w.title,
        "app": w.app_name,
        "pid": w.pid,
        "x": w.rect.x, "y": w.rect.y, "width": w.rect.w, "height": w.rect.h,
        "z": w.z,
        "minimized": w.minimized,
    });
    if let Some(mapping) = &w.mapping {
        value["class_name"] = json!(mapping.class_name);
        value["owner_id"] = json!(mapping.owner_id);
        value["owner_window_id"] = json!(mapping.owner_window_id);
        value["parent_id"] = json!(mapping.parent_id);
        value["root_owner_id"] = json!(mapping.root_owner_id);
        value["window_dpi"] = json!(mapping.window_dpi);
        if mapping.window_dpi != 0 {
            value["window_scale_factor"] = json!(f64::from(mapping.window_dpi) / 96.0);
        }
        // A minimized window has a restore position in workspace coordinates, no visible desktop frame.
        if w.minimized {
            return value;
        }
        value["physical_rect"] = json!(w.rect);
        if let Some((origin, dpi)) = mapping.monitor {
            // Mixed-DPI desktops have no single DIP coordinate system. Anchor to the window's display.
            let scale = f64::from(dpi) / 96.0;
            let r = w.rect.relative_to(origin);
            value["monitor_origin"] = json!(origin);
            value["monitor_dpi"] = json!(dpi);
            value["scale_factor"] = json!(scale);
            value["logical_rect"] = json!({
                "x": f64::from(r.x) / scale, "y": f64::from(r.y) / scale,
                "w": f64::from(r.w) / scale, "h": f64::from(r.h) / scale,
            });
        }
    }
    value
}

/// Whether this process may read window titles and pixels. Without it macOS lists windows with empty titles.
pub(crate) fn can_read_screen() -> bool {
    permissions::granted(Perm::ScreenRecording)
}

#[cfg(target_os = "macos")]
pub use mac::{AppStart, app_bundle, start_app};
#[cfg(target_os = "macos")]
pub(crate) use mac::{host_app, host_permission_error};

#[cfg(target_os = "macos")]
mod mac {
    use std::{
        ffi::OsString,
        fs::File,
        hash::{BuildHasher, RandomState},
        io::Read,
        os::unix::{ffi::OsStringExt, fs::OpenOptionsExt},
        path::{Path, PathBuf},
        process::Command,
        time::{Duration, Instant},
    };

    use snap_core::{
        Capture, CaptureId, Error, Result,
        ipc::{GrabTarget, Request},
        t, tf,
    };

    use crate::CaptureRequest;

    /// How long a freshly started app may take to answer on its IPC endpoint.
    const APP_START_TIMEOUT: Duration = Duration::from_secs(15);
    const APP_START_POLL: Duration = Duration::from_millis(200);
    /// Process trees are shallow; this only stops a loop on a corrupt parent chain.
    const MAX_ANCESTORS: usize = 32;

    /// The grab the app can do for `request`. The clipboard and files need no permission, and the other requests are
    /// never made from outside the app.
    pub(super) fn grab_target(request: &CaptureRequest) -> Option<GrabTarget> {
        Some(match request {
            CaptureRequest::Monitor(index) => GrabTarget::Monitor { index: *index },
            CaptureRequest::AllMonitors => GrabTarget::AllMonitors,
            CaptureRequest::Window(Some(id)) => GrabTarget::Window { id: *id },
            CaptureRequest::WindowTitled(title) => GrabTarget::WindowTitled { title: title.clone() },
            CaptureRequest::Rect(rect) => GrabTarget::Region { rect: *rect },
            CaptureRequest::ElementAtCursor => GrabTarget::ElementAtCursor,
            _ => return None,
        })
    }

    pub(super) enum Relay {
        Cli { cursor: bool },
        Quiet,
    }

    pub(super) fn observation_path(nonce: u64) -> PathBuf {
        std::env::temp_dir().join(format!("snapoleon-observe-{nonce:016x}.rgba"))
    }

    /// The app resolves titles itself, since macOS withholds them from this process.
    pub(super) fn through_app(target: GrabTarget, mode: Relay) -> Result<Capture> {
        if !snap_platform::ipc::instance_running() && (matches!(mode, Relay::Quiet) || !matches!(start_app(true), AppStart::Answered)) {
            return Err(host_permission_error());
        }
        let (request, path, reader) = match mode {
            Relay::Cli { cursor } => {
                let path = std::env::temp_dir().join(format!("snapoleon-grab-{}.png", CaptureId::new()));
                (Request::Grab { target, cursor, out: path.display().to_string() }, path, None)
            }
            Relay::Quiet => {
                let nonce = RandomState::new().hash_one(CaptureId::new());
                let path = observation_path(nonce);
                let file = File::options().read(true).write(true).create_new(true).mode(0o600).open(&path)?;
                (Request::Observe { target, nonce }, path, Some(file))
            }
        };
        let result = read_grab(&request, &path, reader);
        let _ = std::fs::remove_file(path);
        result
    }

    fn read_grab(request: &Request, path: &Path, reader: Option<File>) -> Result<Capture> {
        let response = snap_platform::ipc::send(request)?;
        let Some(info) = response.grab.filter(|_| response.ok) else {
            // Older versions report the unknown command or target as malformed JSON. Never retry as a legacy grab.
            let error = response.error.unwrap_or_else(|| t("engine.agent.app_failed").into_owned());
            if error.starts_with("invalid request:") {
                return Err(Error::unsupported(t("quiet.update")));
            }
            return Err(Error::Other(anyhow::anyhow!(error)));
        };
        let image = if let Some(mut file) = reader {
            let invalid = || Error::invalid(t("quiet.invalid_image"));
            let (width, height) = info.pixel_size.ok_or_else(invalid)?;
            let len = (u64::from(width) * u64::from(height)).checked_mul(4).ok_or_else(invalid)?;
            if len == 0 || file.metadata()?.len() != len {
                return Err(invalid());
            }
            let mut image = snap_core::RgbaImage::new(width, height);
            file.read_exact(image.as_mut())?;
            image
        } else {
            snap_image::encode::load(path)?
        };
        let mut cap = Capture::new(info.kind, image, info.screen_rect, info.scale_factor);
        cap.taken_at_ms = info.taken_at_ms.unwrap_or(cap.taken_at_ms);
        cap.window = info.window;
        cap.context = info.context;
        cap.tone_mapped = info.tone_mapped;
        Ok(cap)
    }

    /// The `.app` this executable runs from, symlinks resolved; `None` for a bare binary (`cargo build`).
    pub fn app_bundle() -> Option<PathBuf> {
        let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok()?;
        let macos = exe.parent()?;
        let contents = macos.parent()?;
        let bundle = contents.parent()?;
        (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && bundle.extension()? == "app").then(|| bundle.to_path_buf())
    }

    /// How [`start_app`] went.
    pub enum AppStart {
        /// The app answers on its IPC endpoint.
        Answered,
        /// Nothing was started: no bundle, or `open` failed.
        NotOpened,
        /// LaunchServices started the app, but it did not answer in time (it may still be starting).
        NoAnswer,
    }

    /// Start the bundled app through LaunchServices after the caller has ruled out a running GUI via IPC.
    /// Wait for the single-instance endpoint even when the caller has no further request.
    pub fn start_app(background: bool) -> AppStart {
        let Some(bundle) = app_bundle() else {
            return AppStart::NotOpened;
        };
        // A stdio MCP worker can outlive an update and still own a LaunchServices registration for this bundle.
        // Reusing that registration can produce -600, or succeed without a GUI. Only the GUI owns the IPC socket.
        // If two clients race to start it, the normal startup check and exclusive bind arbitrate between them.
        let mut open = Command::new("/usr/bin/open");
        open.arg("-n");
        if background {
            open.args(["-g", "-j"]);
        }
        open.arg(&bundle);
        if background {
            open.args(["--args", snap_platform::autostart::BACKGROUND_ARG]);
        }
        let opened = open.status();
        if !matches!(opened, Ok(status) if status.success()) {
            tracing::warn!("could not start {}: {opened:?}", bundle.display());
            return AppStart::NotOpened;
        }
        let deadline = Instant::now() + APP_START_TIMEOUT;
        while Instant::now() < deadline {
            if snap_platform::ipc::instance_running() {
                return AppStart::Answered;
            }
            std::thread::sleep(APP_START_POLL);
        }
        tracing::warn!("{} did not answer within {APP_START_TIMEOUT:?}", bundle.display());
        AppStart::NoAnswer
    }

    /// The permission error for a process outside the app, naming the app macOS actually asks.
    pub(crate) fn host_permission_error() -> Error {
        let host = host_app().unwrap_or_else(|| t("engine.agent.unknown_host").into_owned());
        Error::permission(tf("engine.agent.host_permission", &[("host", &host)]))
    }

    /// The app macOS holds responsible for this process: the outermost `.app` among its ancestors (Terminal, iTerm,
    /// Visual Studio Code for its integrated terminal, Claude). `None` with no app above it (ssh, launchd).
    pub(crate) fn host_app() -> Option<String> {
        let mut pid = std::os::unix::process::parent_id() as i32;
        for _ in 0..MAX_ANCESTORS {
            if pid <= 1 {
                return None;
            }
            if let Some(name) = process_path(pid).as_deref().and_then(outermost_app) {
                return Some(name);
            }
            pid = parent_of(pid)?;
        }
        None
    }

    fn process_path(pid: i32) -> Option<PathBuf> {
        let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer is as large as the size passed; the call writes at most that many bytes.
        let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        (n > 0).then(|| {
            buf.truncate(n as usize);
            PathBuf::from(OsString::from_vec(buf))
        })
    }

    fn parent_of(pid: i32) -> Option<i32> {
        // SAFETY: proc_bsdinfo is plain old data, so all zeroes is a valid value.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: the buffer is a proc_bsdinfo of the size passed, which is what PROC_PIDTBSDINFO fills.
        let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
        (n == size).then_some(info.pbi_ppid as i32)
    }

    fn outermost_app(path: &Path) -> Option<String> {
        let app = path.ancestors().filter(|p| p.extension().is_some_and(|e| e == "app")).last()?;
        Some(app.file_stem()?.to_string_lossy().into_owned())
    }
}
