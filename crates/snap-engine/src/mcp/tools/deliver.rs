//! Assemble only the requested representation. PNG encoding never runs for a metadata or OCR reply.
use super::*;
use snap_core::settings::ImageFormat;
use std::{
    borrow::Cow,
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
};

fn output_mode<'a>(args: &'a Value, default: &'a str) -> Result<&'a str> {
    match (args.get("output"), args.get("return")) {
        (Some(_), None) => required(args, "output"),
        (None, Some(_)) => required(args, "return"),
        (None, None) if args.get("save_to").is_some() => Ok("metadata"),
        (None, None) => Ok(default),
        _ => Err(invalid("output")),
    }
}
impl Tools {
    /// On a live capture the requested region has already been applied before storage.
    /// On get_capture the region is a view on the stored original, never a new grab.
    pub(super) fn deliver(
        &self,
        frame: &Frame,
        call: Request<'_>,
        before: Option<&Frame>,
        default: &str,
        marks: &[(usize, Rect)],
        mut profile: Value,
    ) -> Result<Output> {
        call.check()?;
        let args = call.args;
        let start = Instant::now();
        let mode = output_mode(args, default)?;
        let region = if args["id"].is_string() || args["capture_id"].is_string() { render::region(args)? } else { None };
        let max_side = number(args, "max_side", 64, 4096, MAX_IMAGE_SIDE.into())? as u32;
        let bounds = Rect::new(0, 0, frame.image.width(), frame.image.height());
        let view = region.unwrap_or(bounds);
        let mut data = frame.details.clone();
        let mut images = Vec::new();
        data["width"] = json!(view.w);
        data["height"] = json!(view.h);
        if let Some(fields) = data.as_object_mut().filter(|_| region.is_some()) {
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "capture_id"
                        | "kind"
                        | "source"
                        | "stream"
                        | "taken_at_ms"
                        | "privacy"
                        | "thumbnail"
                        | "masked_view"
                        | "width"
                        | "height"
                )
            });
        }
        let pixels = if let Some(r) = region.filter(|_| mode != "text" || args.get("save_to").is_some()) {
            Cow::Owned(render::crop(&frame.image, r)?)
        } else {
            Cow::Borrowed(frame.image.as_ref())
        };
        let mut shown = None;
        match mode {
            "image" => {
                let cacheable = region.is_none() && marks.is_empty();
                let cached = cacheable.then(|| self.store.preview(&frame.id, max_side)).flatten();
                profile["preview_hit"] = json!(cached.is_some());
                let preview = if let Some(p) = cached {
                    p
                } else {
                    let p = Arc::new(render::preview_marked(&pixels, max_side, marks)?);
                    profile["resize_ms"] = json!(p.resize_ms);
                    profile["encode_ms"] = json!(p.encode_ms);
                    profile["base64_ms"] = json!(p.base64_ms);
                    if cacheable {
                        self.store.cache_preview(&frame.id, max_side, Arc::clone(&p));
                    }
                    p
                };
                profile["png_bytes"] = json!(preview.png_bytes);
                data["image_width"] = json!(preview.width);
                data["image_height"] = json!(preview.height);
                data["scale"] = json!(preview.width as f64 / view.w as f64);
                shown = Some(preview);
            }
            "text" if before.is_none() => {
                let t = Instant::now();
                let ocr = self.recognize(frame, region, ocr::options(args)?)?;
                // A watch may already have spent time reading several frames.
                let elapsed = ms(t);
                let watch_ms = profile["watch_ocr_ms"].as_f64();
                if watch_ms.is_some() {
                    profile["delivery_ocr_ms"] = json!(elapsed);
                }
                profile["ocr_ms"] = json!(watch_ms.unwrap_or_default() + elapsed);
                profile["ocr_hit"] = json!(ocr.cache_hit);
                if !ocr.cache_hit && args["profile"] == true {
                    crate::profile_ocr_device(&mut profile, &ocr.result);
                }
                if let Some(stats) = ocr.incremental {
                    let key = if profile.get("incremental").is_some() { "delivery_incremental" } else { "incremental" };
                    profile[key] = stats;
                }
                ocr::metadata(&mut data, &ocr.result);
                data["text"] = json!(ocr.result.text());
            }
            "metadata" if before.is_none() => {}
            "changes" | "metadata" => {
                let before = before.ok_or_else(|| invalid("since_id"))?;
                let threshold = number(args, "threshold", 0, 255, 4)? as u8;
                let limit = number(args, "max_regions", 1, 8, 4)? as usize;
                let t = Instant::now();
                let delta = visual::diff(&before.image, &pixels, threshold, limit);
                profile["diff_ms"] = json!(ms(t));
                data["before_id"] = json!(before.id);
                data["status"] = json!(if delta.changed_pixels == 0 { "unchanged" } else { "changed" });
                data["delta"] = json!(delta);
                if mode == "changes" && !delta.regions.is_empty() {
                    let mut crops = Vec::new();
                    let t = Instant::now();
                    for r in delta.regions {
                        if let Some(area) = r.inflate(8).intersect(bounds) {
                            let preview = render::preview(&render::crop(&pixels, area)?, max_side)?;
                            crops.push(frame.coordinates(area, Some(&preview)));
                            images.push(preview.block);
                        }
                    }
                    data["crops"] = Value::Array(crops);
                    profile["diff_previews_ms"] = json!(ms(t));
                }
            }
            _ => return Err(invalid("output")),
        }
        data["coordinates"] = frame.coordinates(view, shown.as_deref());
        frame.layout.align_screen_rect(&mut data);
        if let Some(p) = shown {
            images.push(Arc::try_unwrap(p).map_or_else(|p| p.block.clone(), |p| p.block));
        }
        if args.get("save_to").is_some() {
            let t = Instant::now();
            call.check()?;
            let scale = frame.screen_rect.map(|_| frame.scale);
            data["file"] = json!(self.save_to(required(args, "save_to")?, &pixels, scale)?);
            profile["save_ms"] = json!(ms(t));
        }
        if let Some(taken) = data["taken_at_ms"].as_i64() {
            data["age_ms"] = json!(snap_core::now_ms().saturating_sub(taken).max(0));
        }
        if flag(args, "profile", false)? {
            frame.privacy_timings.profile(args, &mut profile);
            profile["delivery_prep_ms"] = json!(ms(start));
            data["profile"] = profile;
        }
        let mut result = Output::data(data);
        images.append(&mut result.content);
        result.content = images;
        Ok(result)
    }

    fn save_to(&self, path: &str, image: &RgbaImage, scale: Option<f32>) -> Result<PathBuf> {
        let file = Path::new(path);
        let format = snap_image::encode::format_from_path(file).unwrap_or(ImageFormat::Png);
        let capture = self.engine.settings().capture;
        let quality = if format == ImageFormat::Webp { capture.webp_quality } else { capture.jpeg_quality };
        let bytes = snap_image::encode::encode(image, format, quality, false, scale)?;
        if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        // The output may outlive this process. Do not follow a symlink or replace a file created during encoding.
        let mut create = OpenOptions::new();
        create.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            create.mode(0o600);
        }
        let mut out = match create.open(file) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::invalid(tf("mcp.error.file_exists", &[("path", path)])));
            }
            Err(e) => return Err(e.into()),
        };
        if let Err(e) = out.write_all(&bytes) {
            drop(out);
            let _ = fs::remove_file(file);
            return Err(e.into());
        }
        Ok(std::path::absolute(file)?)
    }
}
