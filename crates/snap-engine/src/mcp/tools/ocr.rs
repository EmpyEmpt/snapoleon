//! Recognition is cached independently of how a caller searches or formats the text.

use std::{sync::Arc, time::Instant};

use snap_core::RectF;
use snap_ocr::{OcrLine, OcrOptions, OcrResult};

use super::*;

pub(super) fn ocr_key(region: Option<Rect>, settings: &snap_core::settings::OcrSettings, options: OcrOptions) -> String {
    format!("{region:?}:{settings:?}:{options:?}")
}

impl Tools {
    /// Results always refer to the full-resolution source, including when Vision ran on a smaller region.
    pub(super) fn recognize(&self, frame: &Frame, region: Option<Rect>, options: OcrOptions) -> Result<(Arc<OcrResult>, bool)> {
        let settings = self.engine.settings().ocr;
        let key = ocr_key(region, &settings, options);
        if let Some(result) = self.store.ocr(&frame.id, &key) {
            return Ok((result, true));
        }

        let image = match region {
            Some(rect) => Arc::new(render::crop(&frame.image, rect)?),
            None => Arc::clone(&frame.image),
        };
        let mut result = snap_ocr::recognize_shared(&image, &settings, options)?;
        if let Some(rect) = region {
            let shift = |r: &mut RectF| {
                r.x += rect.x as f32;
                r.y += rect.y as f32;
            };
            for line in &mut result.lines {
                shift(&mut line.rect);
                for word in &mut line.words {
                    shift(&mut word.rect);
                }
            }
        }
        let result = Arc::new(result);
        self.store.cache_ocr(&frame.id, key, Arc::clone(&result));
        Ok((result, false))
    }

    pub(super) fn ocr_image(&self, args: &Value) -> Result<Output> {
        let start = Instant::now();
        let flag = |name: &str| match args.get(name) {
            None => Ok(false),
            Some(Value::Bool(v)) => Ok(*v),
            Some(_) => Err(Error::invalid(tf("vision.error.flag", &[("name", name)]))),
        };
        let options = OcrOptions { fast: flag("fast")?, literal: flag("literal")? };
        let profile = flag("profile")?;
        let region = render::region(args)?;
        let query = match args.get("query") {
            None => None,
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.as_str()),
            _ => return Err(Error::invalid(t("vision.error.query"))),
        };
        let format: &str = match args.get("format") {
            None => "text",
            Some(Value::String(f)) if matches!(f.as_str(), "text" | "lines" | "words" | "tsv" | "markdown_table") => f,
            _ => return Err(Error::invalid(t("vision.error.format"))),
        };
        if query.is_some() && matches!(format, "tsv" | "markdown_table") {
            return Err(Error::invalid(t("vision.error.query_table")));
        }

        let source = Instant::now();
        let frame = self.source(args)?;
        let source_ms = source.elapsed().as_secs_f64() * 1000.0;
        let ocr = Instant::now();
        let (result, cache_hit) = self.recognize(&frame, region, options)?;
        let ocr_ms = ocr.elapsed().as_secs_f64() * 1000.0;

        let mut data = json!({ "engine": result.engine });
        if query.is_some() || matches!(format, "lines" | "words") {
            let needle = query.map(str::to_lowercase);
            let matches = |s: &str| needle.as_ref().is_none_or(|q| s.to_lowercase().contains(q));
            if let Some(query) = query {
                data["query"] = json!(query);
            }
            if format != "words" {
                let hits = result.lines.iter().filter(|l| matches(&l.text));
                data["lines"] = Value::Array(hits.map(|l| hit(&l.text, l.rect, line_confidence(l))).collect());
            }
            if format != "lines" {
                let hits = result.lines.iter().flat_map(|l| &l.words).filter(|w| matches(&w.text));
                data["words"] = Value::Array(hits.map(|w| hit(&w.text, w.rect, Some(w.confidence))).collect());
            }
        } else {
            let no_table = || Error::NotFound(t("mcp.error.no_table").into_owned());
            let text = match format {
                "markdown_table" => result.to_markdown_table().ok_or_else(no_table)?,
                "tsv" => result.to_tsv().ok_or_else(no_table)?,
                _ => result.text(),
            };
            let text = if text.trim().is_empty() { t("mcp.ocr.no_text").into_owned() } else { text };
            if !profile {
                return Ok(Output::text(text));
            }
            data["text"] = Value::String(text);
        }
        if profile {
            data["profile"] = json!({
                "source_ms": source_ms, "ocr_ms": ocr_ms, "cache_hit": cache_hit,
                "total_ms": start.elapsed().as_secs_f64() * 1000.0,
            });
        }
        Ok(Output::data(data))
    }
}

fn hit(text: &str, rect: RectF, confidence: Option<f32>) -> Value {
    json!({ "text": text, "x": rect.x, "y": rect.y, "w": rect.w, "h": rect.h, "confidence": confidence })
}

/// Vision shares one score across the words of a candidate. Other engines can report a different score per word.
fn line_confidence(line: &OcrLine) -> Option<f32> {
    let count = line.words.len();
    (count != 0).then(|| (line.words.iter().map(|w| f64::from(w.confidence)).sum::<f64>() / count as f64) as f32)
}
