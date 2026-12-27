//! A stdio server can outlive many desktop settings changes. Refresh on its reader thread
//! so each worker sees one consistent pair of recognition and redaction preferences.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use serde_json::Value;
use snap_core::{Error, Result, Settings, t};

use super::tools::Tools;
use crate::Engine;

#[derive(PartialEq)]
struct Stamp {
    modified: SystemTime,
    bytes: u64,
    // Both atomic replacements and in-place edits can preserve size and mtime.
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let file = path.metadata()?;
        Ok(Self {
            modified: file.modified()?,
            bytes: file.len(),
            #[cfg(unix)]
            identity: (file.dev(), file.ino(), file.ctime(), file.ctime_nsec()),
        })
    }
}

pub(super) struct Preferences {
    tools: Arc<Tools>,
    file: Option<PathBuf>,
    // Remember invalid TOML too, so one bad edit cannot make every capture parse it.
    checked: Option<(Stamp, bool)>,
}

impl Preferences {
    pub(super) fn new(engine: Engine, file: Option<PathBuf>) -> Self {
        Self { tools: Arc::new(Tools::new(engine)), file, checked: None }
    }

    pub(super) fn tools(&mut self, args: &Value) -> Result<&Arc<Tools>> {
        // Ordinary OCR can use the last good settings. Auto masking must not guess
        // which classes of sensitive text the user intended to hide.
        if !self.refresh() && args["privacy"]["auto"] == true {
            return Err(Error::Policy(t("mcp.privacy.failed").into_owned()));
        }
        Ok(&self.tools)
    }

    fn refresh(&mut self) -> bool {
        let Some(path) = &self.file else { return true };
        let stamp = match Stamp::read(path) {
            Ok(stamp) => stamp,
            // A new installation without a profile uses the engine's startup defaults.
            Err(error) => return error.kind() == io::ErrorKind::NotFound && self.checked.is_none(),
        };
        if let Some((previous, valid)) = &self.checked
            && *previous == stamp
        {
            return *valid;
        }
        // Settings::load treats an absent or empty file as defaults. Never publish
        // those defaults from the middle of a save. Retry transient errors next call.
        if stamp.bytes == 0 {
            return false;
        }
        let loaded = Settings::load(path);
        if Stamp::read(path).as_ref().ok() != Some(&stamp) {
            return false;
        }
        match loaded {
            Ok(settings) => {
                let ocr = settings.ocr.clone();
                if let Some(tools) = self.tools.with_preferences(settings) {
                    snap_ocr::prewarm_mcp(&ocr);
                    self.tools = Arc::new(tools);
                }
                self.checked = Some((stamp, true));
                true
            }
            Err(Error::Invalid(_)) => {
                // Parser diagnostics may contain private values from the file.
                tracing::warn!("invalid MCP preferences, keeping the previous OCR settings");
                self.checked = Some((stamp, false));
                false
            }
            Err(_) => false,
        }
    }
}
