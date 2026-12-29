//! A dev preview has no winit event loop. There is no NSApplication launch, native window,
//! keyboard, clipboard, accessibility adapter or compositor surface to activate by accident.

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use egui::{Context, RawInput, ViewportId};
use snap_core::{Error, Result, RgbaImage};

use crate::{Proxy, Shell, ShellApp, ShellConfig, render::PreviewRenderer, shell::Core};

/// Resolve the first dev view in a virtual 2× viewport. Let asynchronous messages reach
/// the view until the requested delay, then draw the final frame directly into a texture.
pub fn render_preview<E: Send + 'static>(cfg: ShellConfig, mut app: impl ShellApp<E>, delay: Duration) -> Result<RgbaImage> {
    let (tx, rx) = mpsc::channel();
    let mut core = Core::new(cfg, Proxy::preview(tx), None);
    let mut sh = Shell { core: &mut core, el: None };
    app.init(&mut sh);
    let (&key, spec) = sh.core.previews.first_key_value().ok_or(Error::Cancelled)?;
    let (width, height) = spec.size.unwrap_or((640.0, 480.0));
    let (width, height) = spec.cover.map_or(((width * 2.0).round() as u32, (height * 2.0).round() as u32), |r| (r.w, r.h));
    let mut renderer = PreviewRenderer::new(width, height)?;
    let ctx = Context::default();
    (sh.core.theme_init)(&ctx);
    let start = Instant::now();
    loop {
        for event in rx.try_iter().take(128) {
            app.event(&mut sh, event);
        }
        if !sh.exists(key) {
            return Err(Error::Cancelled);
        }
        let elapsed = start.elapsed();
        let size = egui::vec2(width as f32, height as f32) / (2.0 * ctx.zoom_factor());
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut input = RawInput { screen_rect: Some(rect), time: Some(elapsed.as_secs_f64()), ..Default::default() };
        let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
        viewport.native_pixels_per_point = Some(2.0);
        viewport.inner_rect = Some(rect);
        viewport.outer_rect = Some(rect);
        viewport.focused = Some(true);
        // No viewport commands or platform output are ever dispatched to a desktop.
        let out = ctx.run_pass(input, |ctx| app.ui(&mut sh, key, ctx));
        if !sh.exists(key) {
            out.drop_without_applying_deltas();
            return Err(Error::Cancelled);
        }
        if elapsed >= delay {
            return renderer.finish(&ctx, out);
        }
        renderer.upload(out);
        let wait = delay.saturating_sub(start.elapsed()).min(Duration::from_millis(32));
        if let Ok(event) = rx.recv_timeout(wait) {
            app.event(&mut sh, event);
        }
    }
}
