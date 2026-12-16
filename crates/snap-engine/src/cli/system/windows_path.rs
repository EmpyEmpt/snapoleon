//! One PATH editor for the per-user installer, its uninstaller and manual repairs.

use std::{
    io,
    path::{Path, PathBuf},
};

use snap_core::{Error, Result, paths, t};
use windows::{
    Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Environment::ExpandEnvironmentStringsW,
        UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE},
    },
    core::{PCWSTR, w},
};
use winreg::{
    HKCU, RegKey,
    enums::{REG_EXPAND_SZ, REG_SZ, RegType},
    transaction::Transaction,
    types::ToRegValue,
};

// Each value name is a folder we added. The value records how to restore the previous separator
// or a missing Path, without keeping a copy of the user's PATH or undoing edits made since.
const OWNERS: &str = r"Software\Snapoleon\Path";
const CREATED_VALUE: u32 = 1;
const REUSED_SEPARATOR: u32 = 2;

pub(super) fn install() -> Result<PathBuf> {
    if paths::is_portable() {
        return Err(Error::invalid(t("cli.install.portable")));
    }
    let exe = std::env::current_exe()?;
    let dir = directory(&exe)?;

    // Both writes must succeed together. Never claim an existing user entry on repair or upgrade.
    let tx = Transaction::new()?;
    let (env, _) = HKCU.create_subkey_transacted("Environment", &tx)?;
    let previous = read_path(&env)?;
    let marker = match &previous {
        None => CREATED_VALUE,
        Some((path, _)) if path.ends_with(';') => REUSED_SEPARATOR,
        Some(_) => 0,
    };
    let (mut path, kind) = previous.unwrap_or_else(|| (String::new(), REG_EXPAND_SZ));
    let expanded = if kind == REG_EXPAND_SZ { expand(&path)? } else { path.clone() };
    let target = PathBuf::from(dir.to_lowercase());
    if std::env::split_paths(&expanded).any(|p| Path::new(&p.to_string_lossy().to_lowercase()) == target) {
        return Ok(exe);
    }
    if !path.is_empty() && marker != REUSED_SEPARATOR {
        path.push(';');
    }
    path.push_str(dir);
    if path.encode_utf16().count() >= 32767 || (kind == REG_EXPAND_SZ && expand(&path)?.encode_utf16().count() >= 32767) {
        return Err(Error::invalid(t("cli.install.path_too_long")));
    }
    let (owners, _) = HKCU.create_subkey_transacted(OWNERS, &tx)?;
    owners.set_value(dir, &marker)?;
    write_path(&env, &path, kind)?;
    tx.commit()?;
    notify();
    Ok(exe)
}

pub(in crate::cli) fn remove() -> Result<()> {
    let exe = std::env::current_exe()?;
    let dir = directory(&exe)?;
    let tx = Transaction::new()?;
    let (owners, _) = HKCU.create_subkey_transacted(OWNERS, &tx)?;
    let marker = match owners.get_value::<u32, _>(dir) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let (env, _) = HKCU.create_subkey_transacted("Environment", &tx)?;
    if let Some((path, kind)) = read_path(&env)? {
        // Remove one literal entry only. split_paths/join_paths would re-quote unrelated entries.
        let mut quoted = false;
        let mut parts: Vec<_> = path
            .split(|c| {
                if c == '"' {
                    quoted = !quoted;
                }
                c == ';' && !quoted
            })
            .collect();
        if let Some(i) = parts.iter().rposition(|&p| p == dir) {
            parts.remove(i);
            if parts.is_empty() && marker == CREATED_VALUE {
                env.delete_value("Path")?;
            } else {
                if i == parts.len() && marker == REUSED_SEPARATOR {
                    parts.push("");
                }
                write_path(&env, &parts.join(";"), kind)?;
            }
        }
    }
    owners.delete_value(dir)?;
    tx.commit()?;
    notify();
    Ok(())
}

fn directory(exe: &Path) -> Result<&str> {
    // PATH entries and expandable registry strings cannot safely represent these delimiters.
    exe.parent().and_then(Path::to_str).filter(|dir| !dir.contains([';', '%'])).ok_or_else(|| Error::invalid(t("cli.install.windows_dir")))
}

fn read_path(env: &RegKey) -> Result<Option<(String, RegType)>> {
    let raw = match env.get_raw_value("Path") {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    // Reject malformed data instead of silently replacing characters in someone else's PATH.
    let invalid = || Error::invalid(t("cli.install.invalid_path"));
    if !matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ) || raw.bytes.len() % 2 != 0 {
        return Err(invalid());
    }
    let words: Vec<_> = raw.bytes.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect();
    let words = words.strip_suffix(&[0]).unwrap_or(&words);
    let path = String::from_utf16(words).map_err(|_| invalid())?;
    if path.contains('\0') || path.matches('"').count() % 2 != 0 {
        return Err(invalid());
    }
    Ok(Some((path, raw.vtype)))
}

fn write_path(env: &RegKey, path: &str, kind: RegType) -> Result<()> {
    let mut value = path.to_reg_value();
    value.vtype = kind;
    Ok(env.set_raw_value("Path", &value)?)
}

/// Expand just for comparison, never for storage.
fn expand(path: &str) -> Result<String> {
    let input: Vec<_> = path.encode_utf16().chain([0]).collect();
    let mut output = vec![0; 32768];
    let n = unsafe { ExpandEnvironmentStringsW(PCWSTR(input.as_ptr()), Some(&mut output)) } as usize;
    if n == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if n > output.len() {
        return Err(Error::invalid(t("cli.install.path_too_long")));
    }
    Ok(String::from_utf16_lossy(&output[..n - 1]))
}

fn notify() {
    // A hung application must not block setup. Existing terminals still need to restart.
    let area = LPARAM(w!("Environment").as_ptr() as isize);
    unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), area, SMTO_ABORTIFHUNG, 1000, None) };
}
