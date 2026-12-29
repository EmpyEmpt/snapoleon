//! Read a single window and keep its controls alongside the original pixels.
//! Find can also replay this exact observation or search an OCR-only source.

use std::collections::HashMap;

use super::{scene::Element, *};

fn select(frame: &Frame, area: Rect, result: &snap_ocr::OcrResult, args: &Value) -> Vec<Element> {
    let controls = frame.controls.as_deref().map(|c| &c.native);
    let mut items = scene::elements(frame, area, controls, Some(result), args["query"].as_str());
    let role = args["role"].as_str().map(|s| s.trim().to_lowercase());
    let enabled = args["enabled"].as_bool();
    let id = args["element"].as_str();
    items.retain(|item| {
        role.as_ref().is_none_or(|r| item.role.contains(r))
            && enabled.is_none_or(|v| item.enabled == Some(v))
            && id.is_none_or(|id| item.id == id)
    });
    items
}

fn changes(before: &[Element], after: &mut Vec<Element>, only_changes: bool, limit: usize) -> Value {
    let prior: HashMap<_, _> = before.iter().map(|row| (row.id.as_str(), row)).collect();
    let current: HashMap<_, _> = after.iter().map(|row| (row.id.as_str(), row)).collect();
    let removed = before.iter().filter(|row| !current.contains_key(row.id.as_str())).map(|row| &row.id);
    let removed_count = removed.clone().count();
    let removed: Vec<_> = removed.take(limit).collect();
    let mut added = Vec::new();
    let mut updated = Vec::new();
    after.retain(|row| {
        match prior.get(row.id.as_str()) {
            None => added.push(row.id.clone()),
            Some(previous) if **previous != *row => updated.push(row.id.clone()),
            _ => return !only_changes,
        }
        true
    });
    let count = added.len() + updated.len() + removed_count;
    let truncated = added.len() > limit || updated.len() > limit || removed_count > limit;
    added.truncate(limit);
    updated.truncate(limit);
    json!({"added":added,"removed":removed,"updated":updated,"count":count,"truncated":truncated})
}

impl Tools {
    pub(super) fn look(&self, args: &Value, cancelled: &AtomicBool) -> Result<Output> {
        let start = Instant::now();
        let check = || if cancelled.load(Ordering::Acquire) { Err(Error::Cancelled) } else { Ok(()) };
        let mut options = ocr::options(args)?;
        let region = render::region(args)?;
        let limit = number(args, "limit", 1, 200, 50)? as usize;
        let max_side = number(args, "max_side", 64, 4096, MAX_IMAGE_SIDE.into())? as u32;
        let before = baseline(args)?.map(|id| self.lookup(id)).transpose()?;
        let mut profile = json!({});
        let replay = args.get("capture_id").is_some() || args.get("path").is_some();
        let mut frame = if replay {
            self.source(Request { args, cancelled })?
        } else {
            let mut policy = privacy::Privacy::for_pixels(&self.engine, args, cancelled)?;
            let grab = Instant::now();
            let cap = agent::observe(&self.engine, &target(args)?)?;
            profile["grab_ms"] = json!(ms(grab));
            if cap.kind != CaptureKind::Window
                || !cap.window.as_ref().is_some_and(|w| !w.minimized && w.rect.origin() == cap.screen_rect.origin())
            {
                return Err(Error::invalid(t("observe.identity")));
            }
            check()?;
            let mut frame = self.prepare(cap, region, &mut policy)?;
            let inspect = Instant::now();
            frame.controls = Some(Arc::new(scene::Controls::snapshot(&frame)));
            profile["inspect_ms"] = json!(ms(inspect));
            Arc::new(frame)
        };
        check()?;
        if let Some(prior) = &before {
            let files = frame.details["source"] == "file" && prior.details["source"] == "file";
            if !files {
                observe::compatible(prior, &frame)?;
            }
            if !prior.same_privacy(&frame) || (!files && (prior.controls.is_none() || frame.controls.is_none())) {
                return Err(Error::invalid(t("vision.error.baseline")));
            }
        }
        let store = !replay || args.get("path").is_some() || args.get("privacy").is_some();
        // A follow-up search belongs to the original observation. Selecting the
        // desktop default here can discard the cached text and start a cold model.
        if args.get("engine").is_none() && !options.line {
            options.engine = frame.observation_engine;
        }
        if store {
            let observation = Arc::make_mut(&mut frame);
            observation.observation_engine = options.engine;
            // A masked view gets a replayable ID only when stored as an observation.
            observation.details["capture_id"] = json!(observation.id);
        }
        let pending = store.then(|| self.store.put(&frame, None)).transpose()?;
        let ocr_region = if replay { region } else { None };
        let tick = Instant::now();
        let ocr = self.recognize(&frame, ocr_region, options)?;
        profile["ocr_ms"] = json!(ms(tick));
        profile["ocr_hit"] = json!(ocr.cache_hit);
        if !ocr.cache_hit && args["profile"] == true {
            crate::profile_ocr_device(&mut profile, &ocr.result);
        }
        check()?;
        let view = frame.window_region();
        let area = ocr_region.and_then(|r| scene::local(r, view)).unwrap_or(view);
        let mut items = select(&frame, area, &ocr.result, args);
        let controls = frame.controls.as_deref();
        let ax = controls.map_or(if frame.privacy.is_some() { "masked" } else { "not_recorded" }, |c| c.status);
        let partial = controls.is_some_and(|c| c.native.truncated);
        let mut data = json!({
            "capture_id":frame.id, "accessibility":ax,
            "coordinate_space": if frame.window.is_some() { "window_px" } else { "source_px" },
            "area":area,
        });
        ocr::metadata(&mut data, &ocr.result);
        if let Some(window) = &frame.window {
            data["window_id"] = json!(window.id);
            data["pid"] = json!(window.pid);
        }
        for key in ["privacy", "taken_at_ms", "thumbnail"] {
            if let Some(field) = frame.details.get(key) {
                data[key] = field.clone();
            }
        }
        if let Some(prior) = &before {
            let timer = Instant::now();
            let baseline = self.recognize(prior, None, options)?;
            let old = select(prior, prior.window_region(), &baseline.result, args);
            data["before_id"] = json!(prior.id);
            data["changes"] = changes(&old, &mut items, args["changes_only"] == true, limit);
            let incomplete = partial || prior.controls.as_deref().is_some_and(|c| c.native.truncated || c.status != ax);
            data["changes"]["partial"] = json!(incomplete || baseline.result.provisional || ocr.result.provisional);
            if baseline.result.provisional {
                data["changes"]["baseline_provisional"] = json!(true);
            }
            data["delta"] = json!(visual::diff(&prior.image, &frame.image, 4, 4));
            profile["compare_ms"] = json!(ms(timer));
        }
        check()?;
        let targeted = ["query", "role", "enabled", "element"].iter().any(|key| args.get(key).is_some());
        let ambiguous = if targeted {
            items.len() > 1 || items.iter().any(|item| item.match_rects.len() > 1)
        } else {
            items.iter().any(|item| item.same_name_count.is_some())
        };
        let crop = flag(args, "crop", args.get("element").is_some())?;
        let output = args["output"].as_str().unwrap_or(if crop { "image" } else { "metadata" });
        // A limit of one is still ambiguous when more results exist. Never turn
        // a missed or ambiguous target into a full-window image.
        let shown = if crop {
            if let [item] = items.as_slice()
                && !ambiguous
                && (!partial || args.get("element").is_some())
            {
                data["crop"] = json!(item.crop());
                Some(item.crop())
            } else {
                data["crop"] = Value::Null;
                None
            }
        } else {
            Some(area)
        };
        data["ambiguous"] = json!(ambiguous);
        data["count"] = json!(items.len());
        data["truncated"] = json!(partial || items.len() > limit);
        items.truncate(limit);
        data["elements"] = json!(items);
        let source = shown.unwrap_or(area).relative_to(view.origin());
        let preview = if output == "image" && shown.is_some() {
            let preview = if source == Rect::new(0, 0, view.w, view.h) {
                render::preview(&frame.image, max_side)?
            } else {
                render::preview(&render::crop(&frame.image, source)?, max_side)?
            };
            profile["png_bytes"] = json!(preview.png_bytes);
            Some(preview)
        } else {
            None
        };
        data["coordinates"] = frame.coordinates(source, preview.as_ref());
        if args["profile"] == true {
            frame.privacy_timings.profile(args, &mut profile);
            profile["total_ms"] = json!(ms(start));
            data["profile"] = profile;
        }
        let mut out = Output::data(data);
        if let Some(preview) = preview {
            out.content.insert(0, preview.block);
        }
        check()?;
        if let Some(pending) = pending {
            pending.commit();
        }
        Ok(out)
    }
}
