//! macOS: the app has to be its own responsible process. Started from a terminal (`snapoleon` through the PATH shim,
//! the bundle's executable run by hand, `snapoleon capture --pipeline ...`) it would be checked for Screen Recording,
//! Accessibility and the rest as part of the terminal, so the user's grants to Snapoleon would not apply and the
//! prompts would name the terminal. Such a start goes through LaunchServices instead, like a double-click.

use std::process::ExitCode;

use snap_core::{ipc::Request, t};
use snap_engine::agent::AppStart;

/// Return `None` to run here when already started by launchd or running a bare binary (`cargo run`).
pub fn relaunch(request: Option<&Request>, background: bool) -> Option<ExitCode> {
    // launchd is the parent of everything LaunchServices starts: Finder, the Dock, Spotlight, login items, `open`.
    if std::os::unix::process::parent_id() == 1 {
        return None;
    }
    snap_engine::agent::app_bundle()?;
    // Keep requests in this terminal until the tray is ready, so the answer still reaches the caller.
    match snap_engine::agent::start_app(background || request.is_some()) {
        AppStart::Answered => Some(match request {
            Some(request) if !crate::ipc::forward(Some(request.clone()), background) => ExitCode::FAILURE,
            _ => ExitCode::SUCCESS,
        }),
        // Starting a terminal-owned GUI here would silently change which process holds the privacy grants.
        AppStart::NotOpened | AppStart::NoAnswer => {
            eprintln!("{}", t("app.ipc.no_answer"));
            Some(ExitCode::FAILURE)
        }
    }
}
