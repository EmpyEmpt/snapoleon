//! Both Windows entry points start the tray process without a terminal or inherited pipes.
use std::{
    io,
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
};

pub fn start(args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>) -> io::Result<Child> {
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let exe = std::env::current_exe()?.with_file_name("snapoleon.exe");
    Command::new(exe).args(args).creation_flags(DETACHED_PROCESS).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
}
