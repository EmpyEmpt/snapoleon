//! Platform clipboard calls wait for a reply from the OS. Keep the overlay
//! responsive until a successful write, and ignore replies to a previous session.

use std::sync::{Arc, Weak};

use snap_core::{Error, t};
use snap_platform::clipboard;

use super::{Reply, ViewCx};

#[derive(Default)]
pub(super) struct CopyJob(Option<Arc<()>>);

impl CopyJob {
    pub fn start(&mut self, cx: &ViewCx, text: String, html: Option<String>) {
        if self.0.is_some() || cx.shell.offscreen() {
            return;
        }
        let token = Arc::new(());
        let id = Arc::downgrade(&token);
        self.0 = Some(token);
        let handle = cx.handle();
        rayon::spawn(move || {
            if id.strong_count() == 0 {
                return;
            }
            let result = std::panic::catch_unwind(|| match html {
                Some(html) => clipboard::set_html(&html, &text),
                None => clipboard::set_text(&text),
            })
            .unwrap_or_else(|_| Err(Error::invalid(t("overlay.find.copy_failed"))));
            handle.send(Reply::Copied(id, result));
        });
    }

    pub fn finish(&mut self, id: &Weak<()>) -> bool {
        self.0.take_if(|job| id.ptr_eq(&Arc::downgrade(job))).is_some()
    }
}
