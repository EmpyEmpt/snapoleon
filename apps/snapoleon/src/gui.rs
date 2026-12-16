//! Desktop entry point. PowerShell decides whether to wait before main runs, so
//! snapoleon.exe must be a console application even when packaged for release.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod windows_start;

fn main() -> std::io::Result<()> {
    let args = std::env::args_os().skip(1);
    #[cfg(windows)]
    windows_start::start(args)?;
    #[cfg(unix)]
    std::process::Command::new(std::env::current_exe()?.with_file_name("snapoleon")).args(args).spawn()?;
    Ok(())
}
