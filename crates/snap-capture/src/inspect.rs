//! Read-only accessibility queries rooted at one native window.

use serde::Serialize;
use snap_core::{Error, Rect, Result, t};

use crate::WindowInfo;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// Name and role are case-insensitive substrings. Both must match when supplied.
#[derive(Clone, Debug)]
pub struct InspectOptions {
    pub role: Option<String>,
    pub name: Option<String>,
    /// Maximum matching elements to return, clamped to 1..=200.
    pub limit: usize,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self { role: None, name: None, limit: 50 }
    }
}

#[cfg(any(windows, target_os = "macos"))]
impl InspectOptions {
    fn matches(&self, element: &InspectedElement) -> bool {
        self.role.as_ref().is_none_or(|r| element.role.to_lowercase().contains(r))
            && self.name.as_ref().is_none_or(|n| element.name.to_lowercase().contains(n))
    }
}

/// Missing state means the provider has no answer, including mixed toggle states.
#[derive(Clone, Debug, Default, Serialize)]
pub struct InspectedElement {
    pub role: String,
    pub name: String,
    pub enabled: Option<bool>,
    pub selected: Option<bool>,
    pub checked: Option<bool>,
    /// Physical pixels relative to the visible window frame, clipped to its bounds.
    pub rect: Option<Rect>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Inspection {
    pub elements: Vec<InspectedElement>,
    /// A native dialog was observed in the requested window.
    pub dialog: bool,
    /// The result limit, traversal budget or a provider failure cut the search short.
    pub truncated: bool,
}

/// Inspect one previously resolved window without focusing it or reading editable values.
/// Run on a worker thread. A change to the window's identity or geometry invalidates the response.
pub fn inspect_window(window: &WindowInfo, options: &InspectOptions) -> Result<Inspection> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        crate::ensure_dpi_aware();
        if window.minimized || window.rect.is_empty() || window.pid == 0 || window.id == 0 {
            return Err(crate::labels::missing_window(window.id));
        }
        let options = InspectOptions {
            role: options.role.as_ref().map(|r| r.trim().to_lowercase()),
            name: options.name.as_ref().map(|n| n.trim().to_lowercase()),
            limit: options.limit.clamp(1, 200),
        };
        #[cfg(target_os = "macos")]
        let result = macos::inspect(window, &options)?;
        #[cfg(windows)]
        let result = windows::inspect(window, &options)?;
        let current = crate::window_by_id(window.id)?;
        if current.pid != window.pid || current.minimized || current.rect != window.rect {
            return Err(Error::Other(anyhow::anyhow!(t("inspect.changed").into_owned())));
        }
        Ok(result)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (window, options);
        Err(Error::unsupported(t("inspect.unsupported")))
    }
}
