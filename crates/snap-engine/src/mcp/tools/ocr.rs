//! Recognition is cached independently of how a caller searches or formats the text.

use std::{sync::Arc, time::Instant};

use snap_core::RectF;
use snap_ocr::{OcrLine, OcrOptions, OcrResult};

use super::*;

pub(super) fn options(args: &Value) -> Result<OcrOptions> {
    let engine = args.get("engine").map(|_| required(args, "engine")).transpose()?;
    OcrOptions {
        engine: crate::ocr_backend(engine)?,
        line: flag(args, "line", false)?,
        fast: flag(args, "fast", false)?,
        literal: flag(args, "literal", false)?,
    }
    .validated()
}

pub(super) fn ocr_key(region: Option<Rect>, settings: &snap_core::settings::OcrSettings, options: OcrOptions) -> String {
    format!("{region:?}:{settings:?}:{options:?}")
}

pub(super) fn metadata(data: &mut Value, result: &OcrResult) {
    data["engine"] = json!(result.engine);
    if let Some(language) = &result.language {
        data["language"] = json!(language);
    }
    if result.provisional {
        data["provisional"] = json!(true);
    }
}

/// A phrase inherits the language of the recognized line, including mixed or unknown labels.
pub(in crate::mcp) fn line_hit(line: &OcrLine, mut hit: Value) -> Value {
    if let Some(language) = &line.language {
        hit["language"] = json!(language);
    }
    if let Some(script) = &line.script {
        hit["script"] = json!(script);
    }
    if let Some(confidence) = line.language_confidence {
        hit["language_confidence"] = json!(confidence);
    }
    hit
}

pub(super) struct Recognition {
    pub(super) result: Arc<OcrResult>,
    pub(super) cache_hit: bool,
    pub(super) incremental: Option<Value>,
}

impl Tools {
    /// Results always refer to the full-resolution source, including when OCR ran on a smaller region.
    pub(super) fn recognize(&self, frame: &Frame, region: Option<Rect>, options: OcrOptions) -> Result<Recognition> {
        let settings = self.engine.settings().ocr;
        let key = ocr_key(region, &settings, options);
        if let Some(result) = self.store.ocr(&frame.id, &key) {
            return Ok(Recognition { result, cache_hit: true, incremental: None });
        }

        let image = match region {
            Some(rect) => Arc::new(render::crop(&frame.image, rect)?),
            None => Arc::clone(&frame.image),
        };
        let (mut result, incremental) = self.recognize_frame(frame, region, &image, &settings, options)?;
        crate::pixels::restore_origin(&mut result, region);
        let result = Arc::new(result);
        self.store.cache_ocr(&frame.id, key, Arc::clone(&result));
        Ok(Recognition { result, cache_hit: false, incremental })
    }

    pub(super) fn ocr_image(&self, call: Request<'_>) -> Result<Output> {
        let args = call.args;
        let start = Instant::now();
        let options = options(args)?;
        let profile = flag(args, "profile", false)?;
        let region = render::region(args)?;
        let query = match args.get("query") {
            None => None,
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.as_str()),
            _ => return Err(Error::invalid(t("vision.error.query"))),
        };
        let format: &str = match args.get("format") {
            None => "text",
            Some(Value::String(f)) if matches!(f.as_str(), "text" | "code" | "lines" | "words" | "tsv" | "markdown_table") => f,
            _ => return Err(Error::invalid(t("vision.error.format"))),
        };
        if query.is_some() && matches!(format, "code" | "tsv" | "markdown_table") {
            return Err(Error::invalid(t("vision.error.query_table")));
        }

        let source = Instant::now();
        let frame = self.source(call)?;
        let source_ms = source.elapsed().as_secs_f64() * 1000.0;
        let ocr = Instant::now();
        let Recognition { result, cache_hit, incremental } = self.recognize(&frame, region, options)?;
        let ocr_ms = ocr.elapsed().as_secs_f64() * 1000.0;

        let mut data = json!({});
        metadata(&mut data, &result);
        if query.is_some() || matches!(format, "lines" | "words") {
            // Region offsets were added to every hit before caching.
            data["coordinates"] = frame.coordinates(Rect::new(0, 0, frame.image.width(), frame.image.height()), None);
            let needle = query.map(snap_ocr::nfc_lowercase);
            let matches = |s: &str| needle.as_ref().is_none_or(|q| snap_ocr::nfc_lowercase(s).contains(q));
            if let Some(query) = query {
                data["query"] = json!(query);
            }
            if format != "words" {
                let hits = result.lines.iter().filter(|l| matches(&l.text));
                data["lines"] = Value::Array(hits.map(|l| line_hit(l, hit(&l.text, l.rect, line_confidence(l)))).collect());
            }
            if format != "lines" {
                let hits = result.lines.iter().flat_map(|l| &l.words).filter(|w| matches(&w.text));
                data["words"] = Value::Array(hits.map(|w| hit(&w.text, w.rect, Some(w.confidence))).collect());
            }
        } else {
            let no_table = || Error::NotFound(t("mcp.error.no_table").into_owned());
            let text = match format {
                "code" if !options.literal => result.to_code_with_image(&frame.image),
                "code" => result.to_code(),
                "markdown_table" => result.to_markdown_table().ok_or_else(no_table)?,
                "tsv" => result.to_tsv().ok_or_else(no_table)?,
                _ => result.text(),
            };
            // Keep the original text-only reply for older callers. Explicit engine
            // requests need the engine name and the exact result, even if empty.
            let legacy = args.get("engine").is_none() && !options.line;
            let text = if legacy && text.trim().is_empty() { t("mcp.ocr.no_text").into_owned() } else { text };
            if legacy && !profile {
                let mut out = Output::text(&text);
                if result.provisional || result.language.is_some() {
                    data["text"] = Value::String(text);
                    out.structured = Some(data);
                }
                return Ok(out);
            }
            data["text"] = Value::String(text);
        }
        if profile {
            data["profile"] = json!({
                "source_ms": source_ms, "ocr_ms": ocr_ms, "cache_hit": cache_hit,
                "total_ms": start.elapsed().as_secs_f64() * 1000.0,
            });
            frame.privacy_timings.profile(args, &mut data["profile"]);
            if !cache_hit {
                crate::profile_ocr_device(&mut data["profile"], &result);
            }
            if let Some(stats) = incremental {
                data["profile"]["incremental"] = stats;
            }
        }
        Ok(Output::data(data))
    }
}

fn hit(text: &str, rect: RectF, confidence: Option<f32>) -> Value {
    json!({ "text": text, "x": rect.x, "y": rect.y, "w": rect.w, "h": rect.h, "confidence": confidence })
}

/// Vision shares one score across the words of a candidate. Other engines can report a different score per word.
pub(super) fn line_confidence(line: &OcrLine) -> Option<f32> {
    let count = line.words.len();
    (count != 0).then(|| (line.words.iter().map(|w| f64::from(w.confidence)).sum::<f64>() / count as f64) as f32)
}
