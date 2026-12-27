//! AI-assisted extras: redaction suggestions on top of pattern detection, and titles for file names and links.

use snap_core::{Capture, Result, RgbaImage, settings::RedactKind};
use snap_redact::LineWords;

use crate::{Engine, Hit};

/// Share of the smaller box an AI hit must cover of a pattern hit to count as the same finding.
const SAME_FINDING: f32 = 0.5;

impl Engine {
    /// [`find_redactions`](Engine::find_redactions) plus what the AI endpoint flags in the recognised text, such as
    /// names and addresses that no pattern matches. The AI part is best effort: when the endpoint fails, the pattern
    /// hits are returned alone. Sends the recognised text to the configured endpoint.
    pub fn find_redactions_smart(&self, img: &RgbaImage, kinds: &[RedactKind]) -> Result<Vec<Hit>> {
        let settings = self.settings();
        let kinds = if kinds.is_empty() { &settings.privacy.redact_kinds[..] } else { kinds };
        let lines: Vec<LineWords> = snap_ocr::recognize_private(img, &settings.ocr)?
            .lines
            .into_iter()
            .map(|line| LineWords { words: line.words.into_iter().map(|w| (w.text, w.rect)).collect() })
            .collect();
        let mut hits = snap_redact::locate(&lines, kinds);
        let ai = self.ai();
        if !ai.available() {
            return Ok(hits);
        }
        let text = lines.iter().map(|l| l.words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n");
        match ai.suggest_redactions(&text) {
            Ok(needles) => {
                let known = hits.clone();
                hits.extend(
                    snap_redact::locate_substrings(&lines, &needles)
                        .into_iter()
                        .filter(|h| !known.iter().any(|k| overlap(k.rect, h.rect) > SAME_FINDING)),
                );
            }
            Err(e) => tracing::warn!("AI redaction suggestions failed, keeping pattern hits only: {e}"),
        }
        Ok(hits)
    }
}

/// Share of the smaller rectangle covered by the other.
fn overlap(a: snap_core::RectF, b: snap_core::RectF) -> f32 {
    let w = (a.right().min(b.right()) - a.x.max(b.x)).max(0.0);
    let h = (a.bottom().min(b.bottom()) - a.y.max(b.y)).max(0.0);
    let smaller = (a.w * a.h).min(b.w * b.h);
    if smaller <= 0.0 { 0.0 } else { w * h / smaller }
}

/// A capture keeps its ID through edits and redaction, so never reuse a previous
/// title for it. Uploading a fresh saved file already reuses its name.
pub(crate) fn title(engine: &Engine, img: &RgbaImage, cap: &Capture) -> Option<String> {
    if !engine.settings().ai.smart_names {
        return None;
    }
    let ai = engine.ai();
    if !ai.available() {
        return None;
    }
    match ai.title(Some(img), None, &cap.context) {
        Ok(title) => Some(title),
        Err(e) => {
            tracing::warn!("AI title failed, using the template name: {e}");
            None
        }
    }
}
