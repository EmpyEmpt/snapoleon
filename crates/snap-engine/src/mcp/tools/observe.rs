//! Exact window grabs and time-limited observations. No switch to desktop pixels on failure.
use super::*;
use snap_core::settings::OcrSettings;
use snap_ocr::{OcrOptions, OcrResult, OcrSession, OcrUpdateStats};

/// Numeric work totals only. Never include a transcript or a recognized fragment in profiling.
#[derive(Default, serde::Serialize)]
struct IncrementalProfile {
    full_frames: usize,
    partial_frames: usize,
    unchanged_frames: usize,
    noise_only_frames: usize,
    counter_frames: usize,
    source_pixels: u64,
    changed_pixels: u64,
    ignored_pixels: u64,
    read_pixels: u64,
    regions: usize,
    reused_lines: usize,
}

impl IncrementalProfile {
    fn record(&mut self, image: &RgbaImage, stats: OcrUpdateStats) {
        if stats.unchanged {
            self.unchanged_frames += 1;
        } else if stats.changed_pixels == stats.ignored_pixels {
            self.noise_only_frames += 1;
        } else if stats.regions == 0 {
            // Exact digit templates recognized a real change without a model call.
            self.counter_frames += 1;
        } else if stats.full {
            self.full_frames += 1;
        } else {
            self.partial_frames += 1;
        }
        self.source_pixels += u64::from(image.width()) * u64::from(image.height());
        self.changed_pixels += stats.changed_pixels;
        self.ignored_pixels += stats.ignored_pixels;
        self.read_pixels += stats.read_pixels;
        self.regions += stats.regions;
        self.reused_lines += stats.reused_lines;
    }
}

impl Tools {
    pub(super) fn recognize_frame(
        &self,
        frame: &Frame,
        region: Option<Rect>,
        image: &Arc<RgbaImage>,
        settings: &OcrSettings,
        options: OcrOptions,
    ) -> Result<(OcrResult, Option<Value>)> {
        // A mask applies to just this request. A watch has its own private session, below.
        if frame.details.get("stream").is_some()
            && frame.details.get("privacy").is_none()
            && frame.details.get("watch").is_none()
            && let (Some(window), Some(rect)) = (frame.window.as_deref(), frame.screen_rect)
            && let Some(result) = self.streams.with_ocr(window, &frame.id, rect, region, |session| {
                let result = session.recognize_stream(image, settings, options)?;
                let profile = session.stats().map(|stats| {
                    let mut totals = IncrementalProfile::default();
                    totals.record(image, stats);
                    json!(totals)
                });
                if result.provisional {
                    *session = OcrSession::default();
                }
                Ok((result, profile))
            })
        {
            return result;
        }
        Ok((snap_ocr::recognize_shared(image, settings, options)?, None))
    }

    pub(super) fn prepare(&self, mut cap: Capture, region: Option<Rect>, policy: &mut privacy::Privacy) -> Result<Frame> {
        // Preserve the display mapping even if it changes during the scan.
        let layout = render::Layout::snapshot(Some(cap.screen_rect));
        let source_size = cap.image.dimensions();
        let report = policy.apply(&self.engine, &mut cap.image)?;
        if policy.enabled() {
            cap.context = Default::default();
            if let Some(window) = &mut cap.window {
                window.title.clear();
            }
        }
        if let Some(rect) = region {
            cap.image = render::crop(&cap.image, rect)?;
            cap.screen_rect = Rect::new(cap.screen_rect.x + rect.x, cap.screen_rect.y + rect.y, rect.w, rect.h);
        }
        let mut details = capture_details(&cap);
        details["taken_at_ms"] = json!(cap.taken_at_ms);
        details["source"] = json!("snapshot");
        if !report.is_null() {
            details["privacy"] = report;
        }
        if let Some(r) = region {
            details["window_region"] = json!(r);
        }
        let mut frame = Frame::new(cap.id.0, Arc::new(cap.image), Some(cap.screen_rect), cap.window, cap.scale_factor, layout, details);
        frame.source_size = source_size;
        frame.privacy = policy.scope(None, Rect::new(0, 0, source_size.0, source_size.1));
        frame.privacy_timings = policy.timings;
        Ok(frame)
    }

    fn prepare_stream(&self, sample: live::Sample, region: Option<Rect>, policy: &mut privacy::Privacy) -> Result<Frame> {
        let mut frame = self.prepare(sample.capture, region, policy)?;
        frame.details["source"] = json!(sample.source);
        frame.details["stream"] =
            json!({"sequence":sample.cursor.sequence,"reused":sample.reused,"age_at_read_ms":sample.age_ms,"idle_ms":live::IDLE_MS});
        Ok(frame)
    }

    fn stream_reference(&self, window: &WindowInfo, region: Option<Rect>) -> Option<(live::Reference, Arc<Frame>, CaptureId)> {
        let last = self.streams.reference(window)?;
        let frame = self.store.get(&last.id.0)?;
        if !frame.window.as_deref().is_some_and(|w| w.id == window.id && w.pid == window.pid)
            || frame.details.get("stream").is_none()
            || frame.details.get("privacy").is_some()
            || frame.details.get("watch").is_some()
            || frame.details["window_region"] != json!(region)
        {
            return None;
        }
        Some((last, frame, CaptureId::new()))
    }

    pub(super) fn capture(&self, request: CaptureRequest, call: Request<'_>) -> Result<Output> {
        let args = call.args;
        let mut policy = privacy::Privacy::for_pixels(&self.engine, args, call.cancelled)?;
        let region = render::region(args)?;
        let pin = pin_seconds(args)?;
        let before = baseline(args)?.map(|id| self.lookup(id)).transpose()?;
        // Clients may share a request across hosts. Keep the same exact window
        // and take a fresh snapshot where no streaming backend exists.
        let live = flag(args, "live", false)? && live::SUPPORTED;
        let mut profile = json!({});
        let start = Instant::now();
        let mut frame = if live {
            let window = resolve(args)?;
            profile["enumerate_ms"] = json!(ms(start));
            let tick = Instant::now();
            let reuse = if policy.enabled() { None } else { self.stream_reference(&window, region) };
            let sample = self.streams.sample(&window, reuse.as_ref().map(|(last, _, id)| (last, id)))?;
            profile["grab_ms"] = json!(ms(tick));
            profile["readback_skipped"] = json!(sample.is_none());
            if let Some(sample) = sample {
                self.prepare_stream(sample, region, &mut policy)?
            } else {
                // Permission, sequence, identity and mapping were rechecked by the native read.
                // Keep the original display time, but issue a fresh ID with its own pin lifetime.
                let (last, prior, id) = reuse.ok_or_else(|| Error::invalid(t("stream.unavailable")))?;
                let mut frame = Arc::unwrap_or_clone(prior);
                frame.id = id.0;
                frame.details["capture_id"] = json!(frame.id);
                if let Some(fields) = frame.details.as_object_mut() {
                    fields.remove("pin_seconds");
                }
                frame.details["stream"]["reused"] = json!(true);
                frame.details["stream"]["age_at_read_ms"] = json!(last.displayed_at.elapsed().as_millis() as u64);
                frame
            }
        } else {
            let cap = agent::observe(&self.engine, &request)?;
            profile["grab_ms"] = json!(ms(start));
            self.prepare(cap, region, &mut policy)?
        };
        profile["process_ms"] = json!(
            (ms(start) - profile["grab_ms"].as_f64().unwrap_or_default() - profile["enumerate_ms"].as_f64().unwrap_or_default()).max(0.)
        );
        if let Some(previous) = &before {
            compatible(previous, &frame)?;
        }
        if let Some(ttl) = pin {
            frame.details["pin_seconds"] = json!(ttl);
        }
        let frame = Arc::new(frame);
        call.check()?;
        let pending = self.store.put(&frame, pin)?;
        let output = self.deliver(&frame, call, before.as_deref(), if before.is_some() { "changes" } else { "image" }, &[], profile)?;
        call.check()?;
        pending.commit();
        Ok(output)
    }

    pub(super) fn batch(&self, call: Request<'_>) -> Result<Output> {
        let args = call.args;
        let ids = args["ids"].as_array().filter(|v| (1..=6).contains(&v.len())).ok_or_else(|| invalid("ids"))?;
        if args.get("save_to").is_some() {
            return Err(invalid("save_to"));
        }
        let pin = pin_seconds(args)?;
        let mut targets = Vec::new();
        for item in ids {
            let id = item.as_u64().filter(|v| *v > 0 && !targets.contains(v)).ok_or_else(|| invalid("ids"))?;
            targets.push(id);
        }
        let start = Instant::now();
        let shots = std::thread::scope(|scope| {
            let jobs: Vec<_> = targets
                .into_iter()
                .map(|id| {
                    scope.spawn(move || {
                        let mut policy = privacy::Privacy::for_pixels(&self.engine, args, call.cancelled)?;
                        let tick = Instant::now();
                        let cap = agent::observe(&self.engine, &CaptureRequest::Window(Some(id)))?;
                        let grab = ms(tick);
                        let frame = Arc::new(self.prepare(cap, None, &mut policy)?);
                        Ok((frame, json!({"grab_ms":grab,"process_ms":ms(tick)-grab})))
                    })
                })
                .collect();
            jobs.into_iter().map(|j| j.join().map_err(|_| Error::invalid(t("observe.batch")))?).collect::<Result<Vec<_>>>()
        })?;
        let frames: Vec<_> = shots.iter().map(|(f, _)| f.clone()).collect();
        call.check()?;
        let pending = self.store.put_many(&frames, pin)?;
        let mut results = Vec::new();
        let mut blocks = Vec::new();
        for (frame, profile) in shots {
            let output = self.deliver(&frame, call, None, "image", &[], profile)?;
            results.push(output.structured.unwrap_or_default());
            blocks.extend(output.content.into_iter().filter(|b| b["type"] == "image"));
        }
        let mut data = json!({"captures":results});
        if flag(args, "profile", false)? {
            data["profile"] = json!({"total_ms":ms(start)});
        }
        let mut out = Output::data(data);
        blocks.append(&mut out.content);
        out.content = blocks;
        call.check()?;
        pending.commit();
        Ok(out)
    }

    pub(super) fn watch_window(&self, args: &Value, cancelled: &AtomicBool) -> Result<Output> {
        let opts = watch::parse(args)?;
        let ocr_options = super::ocr::options(args)?;
        let ocr_settings = self.engine.settings().ocr;
        let region = render::region(args)?;
        let mut policy = privacy::Privacy::for_pixels(&self.engine, args, cancelled)?;
        // Masks are window-local, in the first actual capture's pixels. A crop can
        // conceal a resize, and moving between displays can change only the DPI.
        let manual_masks = policy.has_manual_masks();
        let mut mask_mapping = None;
        let mut check_mapping = |cap: &Capture| -> Result<()> {
            if manual_masks {
                let window = cap.window.as_deref().ok_or_else(|| Error::invalid(t("observe.identity")))?;
                let dpi = window.mapping.as_ref().map(|m| (m.window_dpi, m.monitor.map(|(_, dpi)| dpi)));
                let current = (cap.image.dimensions(), window.rect.size(), cap.scale_factor, dpi);
                if !cap.scale_factor.is_finite() || cap.scale_factor <= 0. || *mask_mapping.get_or_insert(current) != current {
                    return Err(Error::Policy(t("mcp.privacy.mapping_changed").into_owned()));
                }
            }
            Ok(())
        };
        let pin = pin_seconds(args)?;
        let start = Instant::now();
        let may_stream = live::SUPPORTED && agent::can_read_screen();
        // A host without Screen Recording cannot match titles. Let the permitted app resolve it once.
        let mut relayed = if cfg!(target_os = "macos") && !may_stream && args.get("title").is_some() {
            Some(agent::observe(&self.engine, &target(args)?)?)
        } else {
            None
        };
        let window = match relayed.as_ref() {
            Some(cap) => cap.window.as_deref().cloned().ok_or_else(|| Error::invalid(t("observe.identity")))?,
            None => resolve(args)?,
        };
        let mut timings = json!({"enumerate_ms":ms(start)});
        let before = opts.since_id.as_deref().map(|id| self.lookup(id)).transpose()?;
        let mut previous: Option<Arc<Frame>> = None;
        let mut cursor = None;
        let mut first = None;
        let mut live = flag(args, "live", live::SUPPORTED)? && may_stream;
        let mut grab_ms = 0.;
        let mut process_ms = 0.;
        let mut ocr_ms = 0.;
        let mut inspect_ms = 0.;
        let mut last_ocr = None;
        // Only prepared (masked and cropped) pixels from this watch can enter its session.
        let mut session = OcrSession::default();
        let unmasked_stream = std::cell::Cell::new(false);
        let mut incremental = None;
        let changes = args["output"] == "changes" || args["return"] == "changes";
        let result = watch::run(
            &opts,
            before.as_ref().map(|f| f.image.clone()),
            || cancelled.load(Ordering::Acquire),
            || {
                let tick = Instant::now();
                let prior_ms = grab_ms;
                let sample = if live {
                    match self.streams.sample_changed(&window, cursor) {
                        Ok(Some(s)) => {
                            cursor = Some(s.cursor);
                            Some(s)
                        }
                        Ok(None) => {
                            grab_ms += ms(tick);
                            return previous.clone().ok_or_else(|| Error::invalid(t("stream.unavailable")));
                        }
                        Err(Error::Unsupported(_)) if cursor.is_none() => {
                            live = false;
                            None
                        }
                        Err(e) => return Err(e),
                    }
                } else {
                    None
                };
                let frame = if let Some(sample) = sample {
                    grab_ms += ms(tick);
                    check_mapping(&sample.capture)?;
                    self.prepare_stream(sample, region, &mut policy)?
                } else {
                    let cap = match relayed.take() {
                        Some(cap) => cap,
                        None => agent::observe(&self.engine, &CaptureRequest::Window(Some(window.id)))?,
                    };
                    grab_ms += ms(tick);
                    if !cap.window.as_ref().is_some_and(|w| w.id == window.id && w.pid == window.pid && !w.minimized) {
                        return Err(Error::invalid(t("observe.identity")));
                    }
                    check_mapping(&cap)?;
                    self.prepare(cap, region, &mut policy)?
                };
                if let Some(prior) = &before {
                    compatible(prior, &frame)?;
                    if opts.new_error() && !frame.same_privacy(prior) {
                        return Err(Error::invalid(t("watch.private_baseline")));
                    }
                }
                unmasked_stream.set(frame.details.get("stream").is_some() && frame.details.get("privacy").is_none());
                let frame = Arc::new(frame);
                if first.is_none() && changes && before.is_none() {
                    first = Some(frame.clone());
                }
                previous = Some(frame.clone());
                process_ms += (ms(tick) - (grab_ms - prior_ms)).max(0.);
                Ok(frame)
            },
            |pixels| {
                let t = Instant::now();
                let result = if live::fits_ocr_history(pixels.width(), pixels.height()) {
                    if unmasked_stream.get() {
                        session.recognize_stream(pixels, &ocr_settings, ocr_options)?
                    } else {
                        session.recognize_shared(pixels, &ocr_settings, ocr_options)?
                    }
                } else {
                    // Release the previous reference before reading a newly enlarged window.
                    session = OcrSession::default();
                    snap_ocr::recognize_shared(pixels, &ocr_settings, ocr_options)?
                };
                ocr_ms += ms(t);
                if let Some(stats) = session.stats() {
                    incremental.get_or_insert_with(IncrementalProfile::default).record(pixels, stats);
                }
                let result = Arc::new(result);
                if result.provisional {
                    session = OcrSession::default();
                    last_ocr = None;
                } else {
                    last_ocr = Some(Arc::clone(&result));
                }
                Ok(result)
            },
            |frame| {
                let tick = Instant::now();
                if opts.control() {
                    let inspection = scene::inspect(frame, opts.role.as_deref())?;
                    let rows = scene::elements(frame, frame.window_region(), Some(&inspection), None, opts.text.as_deref());
                    let matches = rows.into_iter().filter(|row| opts.enabled.is_none_or(|v| row.enabled == Some(v)));
                    inspect_ms += ms(tick);
                    return Ok(watch::Evidence::controls(matches.map(|item| json!(item)), inspection.truncated));
                }
                let inspection = snap_capture::inspect_window(
                    &window,
                    &snap_capture::InspectOptions { role: Some("dialog".into()), limit: 1, ..Default::default() },
                )?;
                inspect_ms += ms(tick);
                Ok(watch::Evidence::dialog(window.id, inspection.dialog))
            },
        )?;
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        drop(previous);
        let mut frame = Arc::unwrap_or_clone(result.frame);
        let mut history = Vec::new();
        let mut keep = Vec::new();
        if let Some(reference) = first.as_ref().filter(|reference| reference.id != frame.id) {
            keep.push(reference.clone());
        }
        for (at, prior) in result.recent {
            history.push(json!({"at_ms":at,"capture_id":prior.id}));
            if prior.id != frame.id && !keep.iter().any(|f: &Arc<Frame>| f.id == prior.id) {
                keep.push(prior);
            }
        }
        frame.details["watch"] = result.details;
        // A frame arriving after the deadline has no OCR result, even if an earlier sample did.
        let last_ocr = last_ocr.filter(|_| frame.details["watch"].get("text_present").is_some());
        if let Some(ocr) = &last_ocr {
            ocr::metadata(&mut frame.details["watch"], ocr);
            crate::profile_ocr_device(&mut timings, ocr);
        }
        if !history.is_empty() {
            frame.details["watch"]["recent"] = Value::Array(history);
        }
        let frame = Arc::new(frame);
        keep.push(frame.clone());
        let pending = self.store.put_many(&keep, pin)?;
        if let Some(ocr) = last_ocr {
            let key = super::ocr::ocr_key(None, &ocr_settings, ocr_options);
            self.store.cache_ocr(&frame.id, key, ocr);
        }
        timings["grab_ms"] = json!(grab_ms);
        timings["ocr_ms"] = json!(ocr_ms);
        timings["watch_ocr_ms"] = json!(ocr_ms);
        if inspect_ms > 0. {
            timings["inspect_ms"] = json!(inspect_ms);
        }
        if let Some(profile) = incremental {
            timings["incremental"] = json!(profile);
        }
        timings["process_ms"] = json!(process_ms);
        let reference = if changes { before.as_deref().or(first.as_deref()) } else { None };
        let output = self.deliver(&frame, Request { args, cancelled }, reference, "metadata", &[], timings)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        pending.commit();
        Ok(output)
    }
}

// A different window or a different local origin would make a misleading change signal.
// Explicit diff_captures can still compare arbitrary pairs.
pub(super) fn compatible(before: &Frame, after: &Frame) -> Result<()> {
    if !matches!((&before.window, &after.window), (Some(a),Some(b)) if a.id==b.id && a.pid==b.pid)
        || before.details["window_region"] != after.details["window_region"]
    {
        return Err(Error::invalid(t("observe.identity")));
    }
    Ok(())
}
