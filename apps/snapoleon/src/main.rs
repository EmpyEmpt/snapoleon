//! Snapoleon: screenshots, recording, OCR and sharing.
//!
//! `snapoleon` with no arguments starts the tray app (single instance). Headless subcommands run
//! right here; GUI-bound ones go to the running instance over IPC, or start it.

mod actions;
mod app;
mod commands;
mod dev;
mod events;
mod hotkeys;
mod ipc;
mod jobs;
#[cfg(target_os = "macos")]
mod launch;
mod logging;
mod notices;
mod routing;
mod server_events;
mod theme;
mod tray;
mod views;
#[cfg(windows)]
mod windows_start;

use std::{
    io::{Write, stderr, stdout},
    process::ExitCode,
};

use snap_core::{APP_ID, Settings, i18n, policy::Policy};
use snap_engine::{
    Engine,
    cli::{self, Cli, Dispatch},
};
use snap_shell::ShellConfig;

use crate::app::{App, Startup};

fn main() -> ExitCode {
    snap_platform::dpi::init();

    // The language comes from the settings and decides the help text, so they are read before the arguments.
    let settings = load_settings();
    let cli = cli::parse();
    match cli::dispatch(&cli) {
        Dispatch::Headless => run_headless(cli),
        Dispatch::Gui(request) => run_gui(request, cli.background, settings),
        Dispatch::RefusedLink => {
            eprintln!("{}", snap_core::t("app.ipc.link_refused"));
            ExitCode::FAILURE
        }
    }
}

fn run_headless(cli: Cli) -> ExitCode {
    // Standard error carries warnings only: `snapoleon mcp` keeps standard output for the protocol, and the other
    // commands print their result there.
    init_logging(logging::Sink::Console);
    match cli::run(cli) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("{}", notices::error_text(&e));
            ExitCode::FAILURE
        }
    }
}

fn run_gui(request: Option<snap_core::ipc::Request>, background: bool, mut settings: Settings) -> ExitCode {
    let dev = dev::Dev::from_env();
    if let Some(dev) = &dev {
        dev::apply_overrides(&mut settings, dev);
        i18n::set_language(&settings.general.language);
    }
    // Reject malformed previews before any IPC or LaunchServices dispatch.
    let preview = if dev::offscreen() {
        match dev::preview_output(dev.as_ref()) {
            Ok(output) => Some(output),
            Err(message) => {
                let _ = writeln!(stderr().lock(), "{message}");
                return ExitCode::from(2);
            }
        }
    } else {
        None
    };
    // Mesa's implicit Vulkan device selector can wait for an unresponsive Wayland or X11
    // server even without a surface. Re-exec once to isolate the preview without mutating
    // the process environment or overriding an explicit choice.
    #[cfg(target_os = "linux")]
    if let Some((path, _)) = &preview
        && std::env::var_os("NODEVICE_SELECT").is_none()
        && (std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some())
    {
        use std::{os::unix::process::CommandExt, process::Command};

        let error = Command::new("/proc/self/exe").args(std::env::args_os().skip(1)).env("NODEVICE_SELECT", "1").exec();
        let _ = writeln!(
            stderr().lock(),
            "{}",
            snap_core::tf("app.dev.preview_failed", &[("path", &path.display().to_string()), ("error", &error.to_string())])
        );
        return ExitCode::FAILURE;
    }
    // The dev harness never talks to (or replaces) the installed app.
    if dev.is_none() && snap_platform::ipc::instance_running() {
        init_logging(logging::Sink::Console);
        return if ipc::forward(request, background) { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    // Nothing runs that could be told to quit: do not start the app only to end it.
    if dev.is_none() && request == Some(snap_core::ipc::Request::Quit) {
        return ExitCode::SUCCESS;
    }
    #[cfg(windows)]
    if dev.is_none() && has_console() {
        init_logging(logging::Sink::Console);
        return match start_from_console(request, background) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("{}", notices::error_text(&e));
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(target_os = "macos")]
    if dev.is_none()
        && let Some(code) = launch::relaunch(request.as_ref(), background)
    {
        return code;
    }
    init_logging(logging::Sink::Application);

    let policy = Policy::load();
    theme::apply(&settings.general, dev.as_ref().and_then(|d| d.dark));

    let engine = if preview.is_some() { dev::preview_engine(settings) } else { Engine::new(settings) };
    let mut config = ShellConfig::new(APP_ID);
    config.accessory = true;
    config.theme_init = Box::new(theme::init);
    let app = App::new(Startup { engine, policy, request, background, dev });
    if let Some((path, delay)) = preview {
        return match dev::preview(config, app, &path, delay) {
            Ok(()) => {
                // A disconnected SSH client must not turn a completed preview into a crash.
                let _ = writeln!(stdout().lock(), "{}", path.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                let _ = writeln!(
                    stderr().lock(),
                    "{}",
                    snap_core::tf("app.dev.preview_failed", &[("path", &path.display().to_string()), ("error", &notices::error_text(&e))])
                );
                ExitCode::FAILURE
            }
        };
    }
    match snap_shell::run(config, app) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn has_console() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }
    // A DETACHED_PROCESS has no console. A pseudoconsole still has a message-only HWND.
    !unsafe { GetConsoleWindow() }.is_null()
}

/// Let PowerShell wait for the requested operation, never for the lifetime of the tray process.
#[cfg(windows)]
fn start_from_console(request: Option<snap_core::ipc::Request>, background: bool) -> snap_core::Result<bool> {
    use std::time::{Duration, Instant};
    let tray = background || request.is_some();
    let mut app = windows_start::start(tray.then_some(snap_platform::autostart::BACKGROUND_ARG))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !snap_platform::ipc::instance_running() {
        if app.try_wait()?.is_some() || Instant::now() >= deadline {
            return Err(snap_core::Error::Other(anyhow::anyhow!(snap_core::t("app.ipc.no_answer").into_owned())));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(request.is_none() || ipc::forward(request, background))
}

/// Starts logging, then repeats what `load_settings` could only say before there was a log.
fn init_logging(sink: logging::Sink) {
    logging::init(sink);
    if snap_core::settings::is_read_only() {
        tracing::warn!(
            "settings file {} is unreadable; using defaults and leaving it untouched",
            snap_core::paths::settings_file().display()
        );
    }
}

/// Policy, then settings (policy applied on top), then the UI language.
fn load_settings() -> Settings {
    snap_platform::policy::load();
    let settings = Settings::load_default();
    i18n::set_language(&settings.general.language);
    settings
}
