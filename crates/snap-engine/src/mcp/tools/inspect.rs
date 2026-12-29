//! Accessibility names and numbered previews of one resolved native window.

use snap_capture::{InspectOptions, Inspection};

use super::*;

impl Tools {
    pub(super) fn inspect_window(&self, call: Request<'_>) -> Result<Output> {
        let args = call.args;
        let start = Instant::now();
        let string = |key: &str| args.get(key).map(|v| v.as_str().ok_or_else(|| invalid(key))).transpose();
        let options = InspectOptions {
            role: string("role")?.map(String::from),
            name: string("query")?.map(String::from),
            limit: number(args, "limit", 1, 200, 50)? as usize,
        };
        let annotate = flag(args, "annotate", false)?;
        let profile = flag(args, "profile", false)?;
        let element = string("element")?;
        let default_output = if annotate || element.is_some() { "image" } else { "metadata" };
        let output = string("output")?.unwrap_or(default_output);
        if !matches!(output, "image" | "metadata") {
            return Err(invalid("output"));
        }
        let save_to = args.get("save_to").map(|_| required(args, "save_to")).transpose()?;
        number(args, "max_side", 64, 4096, u64::from(MAX_IMAGE_SIDE))?;
        let mut policy = privacy::Privacy::parse(&self.engine, args, call.cancelled)?;
        let window = resolve(args)?;
        policy.check_bounds(window.rect.w, window.rect.h)?;
        let inspect_start = Instant::now();
        let result = snap_capture::inspect_window(&window, &options)?;
        let mut timings = json!({ "inspect_ms": ms(inspect_start) });

        // References are 1-based positions within this exact query, never global handles or indices into another window.
        let selection = element
            .map(|reference| {
                let index = reference
                    .strip_prefix('e')
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|&n| n > 0 && n <= result.elements.len() && format!("e{n}") == reference)
                    .ok_or_else(|| Error::invalid(t("inspect.reference")))?;
                let rect = result.elements[index - 1].rect.ok_or_else(|| Error::invalid(t("inspect.no_bounds")))?;
                Ok::<_, Error>((index, rect))
            })
            .transpose()?;

        if output == "metadata" && save_to.is_none() {
            let mut data = json!({
                "window_id": window.id, "pid": window.pid, "window_rect": window.rect,
                "inspection": inspection(result, &policy, element),
            });
            if profile {
                timings["total_ms"] = json!(ms(start));
                data["profile"] = timings;
            }
            return Ok(Output::data(data));
        }

        policy.prepare(&self.engine)?;
        let capture_start = Instant::now();
        let cap = agent::observe(&self.engine, &CaptureRequest::Window(Some(window.id)))?;
        timings["capture_ms"] = json!(ms(capture_start));
        // Never crop a replacement window, a shifted frame or a desktop fallback using stale control coordinates.
        if cap.kind != CaptureKind::Window
            || cap.screen_rect.origin() != window.rect.origin()
            || !cap.window.as_ref().is_some_and(|w| w.id == window.id && w.pid == window.pid && !w.minimized && w.rect == window.rect)
        {
            return Err(Error::Other(anyhow::anyhow!(t("inspect.changed").into_owned())));
        }

        let mut marks = Vec::new();
        if annotate {
            if let Some((index, r)) = selection {
                marks.push((index, Rect::new(0, 0, r.w, r.h)));
            } else {
                marks.extend(result.elements.iter().enumerate().filter_map(|(i, item)| item.rect.map(|r| (i + 1, r))));
            }
        }
        let mut frame = self.prepare(cap, selection.map(|(_, r)| r), &mut policy)?;
        // Auto masking populates detected regions during prepare. Only sanitized labels may enter the frame store.
        frame.details["inspection"] = inspection(result, &policy, element);
        let frame = Arc::new(frame);
        call.check()?;
        let pending = self.store.put(&frame, None)?;
        let output = self.deliver(&frame, call, None, default_output, &marks, timings)?;
        call.check()?;
        pending.commit();
        Ok(output)
    }
}

fn inspection(mut result: Inspection, policy: &privacy::Privacy, selected: Option<&str>) -> Value {
    for element in &mut result.elements {
        if policy.enabled() {
            element.name = match element.rect {
                Some(r) => policy.sanitize_at(&element.name, r),
                None => policy.sanitize(&element.name),
            };
        }
    }
    let mut data = json!(result);
    if let Some(items) = data["elements"].as_array_mut() {
        for (i, element) in items.iter_mut().enumerate() {
            element["ref"] = json!(format!("e{}", i + 1));
        }
    }
    data["coordinate_space"] = json!("window_px");
    if let Some(reference) = selected {
        data["element"] = json!(reference);
        if let Some(items) = data["elements"].as_array_mut() {
            items.retain(|item| item["ref"] == reference);
        }
    }
    data
}
