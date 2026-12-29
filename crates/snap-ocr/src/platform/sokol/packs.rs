//! Optional script readers distributed inside the macOS app bundle.

use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use super::{Preparation, engine, failure};

// Read external options once. Client-supplied MCP arguments must never
// select arbitrary filesystem locations for Core ML packages.
pub(super) fn directory() -> Option<&'static std::path::Path> {
    static PACKS: OnceLock<Option<PathBuf>> = OnceLock::new();
    PACKS
        .get_or_init(|| {
            // An explicit empty setting disables the bundled readers. Look only
            // inside this app's Resources folder, never in the working directory.
            if let Some(path) = std::env::var_os("SNAPOLEON_SOKOL_PACKS") {
                if path.is_empty() {
                    return None;
                }
                let path = PathBuf::from(path);
                // Preserve an invalid override so explicit recognition reports
                // an error instead of silently choosing a different reader.
                return Some(path.canonicalize().unwrap_or(path));
            }
            let exe = std::env::current_exe().ok()?;
            let exe = exe.canonicalize().unwrap_or(exe);
            let contents = exe.parent()?.parent()?;
            if contents.file_name()? != "Contents" {
                return None;
            }
            let dir = contents.join("Resources/SokolPacks");
            dir.join("sources.json").is_file().then_some(dir)
        })
        .as_deref()
}

// Preparing the embedded reader says nothing about the three script
// readers. Track them separately so a client can wait for a mixed page.
struct PackWarmup {
    selected: bool,
    state: Preparation,
}

static PACK_WARMUP: Mutex<PackWarmup> = Mutex::new(PackWarmup { selected: false, state: Preparation::Cold });

fn pack_work() -> std::sync::MutexGuard<'static, PackWarmup> {
    PACK_WARMUP.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn pack_preparation() -> Preparation {
    pack_work().state
}

pub(crate) fn prepare_packs(selected: bool) {
    let mut work = pack_work();
    work.selected = selected;
    if !selected || !matches!(work.state, Preparation::Cold | Preparation::Failed) {
        return;
    }
    work.state = Preparation::Preparing;
    if let Err(e) = std::thread::Builder::new().name("snap-sokol-packs".into()).spawn(warm_packs) {
        work.state = Preparation::Failed;
        tracing::debug!("Sokol language pack worker: {e}");
    }
}

fn warm_packs() {
    // Probe on the worker. Legacy packs can retain many large readers:
    // keep them lazy, even when a profile selects automatic recognition.
    let native = directory().is_some_and(|dir| {
        dir.join("sources.json").is_file()
            && ["sokol-cjk", "sokol-indic", "sokol-rtl"]
                .iter()
                .all(|name| dir.join(format!("{name}.mlpackage")).is_dir() && dir.join(format!("{name}.json")).is_file())
    });
    if !native {
        pack_work().state = Preparation::Unavailable;
        return;
    }
    loop {
        // Sokol checks between readers. If settings change back while
        // stopping, resume on this worker without starting a second one.
        let interrupted = std::cell::Cell::new(false);
        let enabled = || {
            let selected = pack_work().selected;
            interrupted.set(!selected);
            selected
        };
        let result = engine().and_then(|model| model.prepare_language_packs(enabled).map_err(|e| failure(&e)));
        let mut work = pack_work();
        match result {
            Err(e) => {
                work.state = Preparation::Failed;
                tracing::debug!("Sokol language pack warm-up: {e}");
            }
            Ok(()) if interrupted.get() && work.selected => continue,
            Ok(()) if interrupted.get() => work.state = Preparation::Cold,
            Ok(()) => work.state = Preparation::Ready,
        }
        return;
    }
}

pub(crate) fn languages() -> &'static [&'static str] {
    static LANGUAGES: OnceLock<&'static [&'static str]> = OnceLock::new();
    LANGUAGES.get_or_init(|| match directory() {
        None => sokol_ocr::EMBEDDED_LANGUAGES,
        Some(dir) if dir.join("sources.json").is_file() => &sokol_ocr::language::LANGUAGES,
        // A missing directory or a hand-built, unregistered set of assets
        // cannot establish coverage for automatic selection or doctor.
        Some(_) => &[],
    })
}
