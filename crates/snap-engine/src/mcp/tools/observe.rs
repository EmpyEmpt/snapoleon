//! Exact window grabs and time-limited observations. No switch to desktop pixels on failure.
use super::*;

impl Tools {
    pub(super) fn prepare(&self, mut cap: Capture, region: Option<Rect>, policy: &mut privacy::Privacy) -> Result<Frame> {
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
        Ok(Frame::new(cap.id.0, Arc::new(cap.image), Some(cap.screen_rect), cap.window, cap.scale_factor, details))
    }

    fn prepare_stream(&self, sample: live::Sample, region: Option<Rect>, policy: &mut privacy::Privacy) -> Result<Frame> {
        let mut frame = self.prepare(sample.capture, region, policy)?;
        frame.details["source"] = json!(sample.source);
        frame.details["stream"] =
            json!({"sequence":sample.cursor.sequence,"reused":sample.reused,"age_at_read_ms":sample.age_ms,"idle_ms":live::IDLE_MS});
        Ok(frame)
    }

    pub(super) fn capture(&self, request: CaptureRequest, args: &Value) -> Result<Output> {
        let mut policy = privacy::Privacy::parse(&self.engine, args)?;
        let region = render::region(args)?;
        let pin = pin_seconds(args)?;
        let before = baseline(args)?.map(|id| self.lookup(id)).transpose()?;
        let live = flag(args, "live", false)?;
        let mut profile = json!({});
        let start = Instant::now();
        let mut frame = if live {
            let window = resolve(args)?;
            profile["enumerate_ms"] = json!(ms(start));
            let t = Instant::now();
            let sample = self.streams.sample(&window)?;
            profile["grab_ms"] = json!(ms(t));
            self.prepare_stream(sample, region, &mut policy)?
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
        self.store.put(frame.clone(), pin)?;
        self.deliver(&frame, args, before.as_deref(), if before.is_some() { "changes" } else { "image" }, &[], profile)
    }

    pub(super) fn batch(&self, args: &Value) -> Result<Output> {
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
                        let mut policy = privacy::Privacy::parse(&self.engine, args)?;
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
        self.store.put_many(&frames, pin)?;
        let mut results = Vec::new();
        let mut blocks = Vec::new();
        for (frame, profile) in shots {
            let output = self.deliver(&frame, args, None, "image", &[], profile)?;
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
        Ok(out)
    }

    pub(super) fn watch_window(&self, args: &Value, cancelled: &AtomicBool) -> Result<Output> {
        let opts = watch::parse(args)?;
        let region = render::region(args)?;
        let mut policy = privacy::Privacy::parse(&self.engine, args)?;
        let pin = pin_seconds(args)?;
        let start = Instant::now();
        let may_stream = cfg!(target_os = "macos") && agent::can_read_screen();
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
        let mut live = flag(args, "live", true)? && may_stream;
        let mut grab_ms = 0.;
        let mut process_ms = 0.;
        let mut ocr_ms = 0.;
        let mut last_ocr = None;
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
                    self.prepare(cap, region, &mut policy)?
                };
                if let Some(prior) = &before {
                    compatible(prior, &frame)?;
                }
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
                let result = self.engine.ocr(pixels)?;
                ocr_ms += ms(t);
                let text = result.text();
                last_ocr = Some(Arc::new(result));
                Ok(text)
            },
            || {
                let inspection = snap_capture::inspect_window(
                    &window,
                    &snap_capture::InspectOptions { role: Some("dialog".into()), limit: 1, ..Default::default() },
                )?;
                Ok(inspection.dialog.then(|| json!({"window":window.id})))
            },
        )?;
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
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
        if !history.is_empty() {
            frame.details["watch"]["recent"] = Value::Array(history);
        }
        let frame = Arc::new(frame);
        keep.push(frame.clone());
        self.store.put_many(&keep, pin)?;
        if let Some(ocr) = last_ocr.filter(|_| frame.details["watch"].get("text_present").is_some()) {
            let key = super::ocr::ocr_key(None, &self.engine.settings().ocr, Default::default());
            self.store.cache_ocr(&frame.id, key, ocr);
        }
        timings["grab_ms"] = json!(grab_ms);
        timings["ocr_ms"] = json!(ocr_ms);
        timings["process_ms"] = json!(process_ms);
        let reference = if changes { before.as_deref().or(first.as_deref()) } else { None };
        self.deliver(&frame, args, reference, "metadata", &[], timings)
    }
}

// A different window or a different local origin would make a misleading change signal.
// Explicit diff_captures can still compare arbitrary pairs.
fn compatible(before: &Frame, after: &Frame) -> Result<()> {
    if !matches!((&before.window, &after.window), (Some(a),Some(b)) if a.id==b.id && a.pid==b.pid)
        || before.details["window_region"] != after.details["window_region"]
    {
        return Err(Error::invalid(t("observe.identity")));
    }
    Ok(())
}
