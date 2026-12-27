//! Preview rendering and pixel coordinates shared by the read-only MCP tools.

use std::{borrow::Cow, time::Instant};

use base64::Engine as _;
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image, ImageRef},
};
use serde::Deserialize;
use serde_json::{Value, json};
use snap_capture::WindowInfo;
use snap_core::{
    Error, Rect, Result, RgbaImage,
    geom::{PointDisplay, PointLayout},
    t,
};

#[derive(Clone)]
pub(super) struct Preview {
    pub(super) block: Value,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) resize_ms: f64,
    pub(super) encode_ms: f64,
    pub(super) base64_ms: f64,
    pub(super) png_bytes: usize,
}

pub(super) fn preview(image: &RgbaImage, max_side: u32) -> Result<Preview> {
    preview_marked(image, max_side, &[])
}

pub(super) fn preview_marked(image: &RgbaImage, max_side: u32, marks: &[(usize, Rect)]) -> Result<Preview> {
    let start = Instant::now();
    let mut shown = shrink(image, max_side)?;
    if !marks.is_empty() {
        // Keep labels crisp at the delivered size and leave the stored capture untouched.
        super::visual::mark_elements(shown.to_mut(), image.dimensions(), marks);
    }
    let resize_ms = start.elapsed().as_secs_f64() * 1000.0;

    // Use fdeflate + Up on the RGBA rows directly. File exports still use the full encoder and its density metadata.
    let start = Instant::now();
    let (width, height) = shown.dimensions();
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fastest);
    let mut writer = encoder.write_header().map_err(std::io::Error::from)?;
    writer.write_image_data(shown.as_raw()).map_err(std::io::Error::from)?;
    writer.finish().map_err(std::io::Error::from)?;
    let encode_ms = start.elapsed().as_secs_f64() * 1000.0;

    let start = Instant::now();
    let mut block = json!({ "type": "image", "mimeType": "image/png" });
    block["data"] = Value::String(base64::engine::general_purpose::STANDARD.encode(&png));
    let base64_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(Preview { block, width, height, resize_ms, encode_ms, base64_ms, png_bytes: png.len() })
}

fn shrink(image: &RgbaImage, max_side: u32) -> Result<Cow<'_, RgbaImage>> {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return Err(Error::invalid(t("image.error.empty")));
    }
    if w.max(h) <= max_side {
        return Ok(Cow::Borrowed(image));
    }
    let scale = f64::from(max_side) / f64::from(w.max(h));
    let scaled = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
    let (tw, th) = (scaled(w), scaled(h));

    // Hamming preserves thin text with a small antialiasing kernel. Use a single SIMD pass per axis, without
    // premultiplying an entire Retina frame for the handful of translucent pixels at the window corners.
    let src = ImageRef::new(w, h, image.as_raw(), PixelType::U8x4).map_err(anyhow::Error::from)?;
    let mut dst = Image::new(tw, th, PixelType::U8x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Hamming)).use_alpha(false);
    Resizer::new().resize(&src, &mut dst, &options).map_err(anyhow::Error::from)?;
    Ok(Cow::Owned(RgbaImage::from_raw(tw, th, dst.into_vec()).expect("RGBA8 destination matches its dimensions")))
}

/// Never silently clip a region: the returned pixels must have the exact origin and extent the caller requested.
pub(super) fn region(args: &Value) -> Result<Option<Rect>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Region {
        x: i32,
        y: i32,
        #[serde(alias = "w")]
        width: i32,
        #[serde(alias = "h")]
        height: i32,
    }

    let Some(value) = args.get("region") else {
        return Ok(None);
    };
    let invalid = || Error::invalid(t("render.invalid_region"));
    if !value.is_object() {
        return Err(invalid());
    }
    let Region { x, y, width, height } = Region::deserialize(value).map_err(|_| invalid())?;
    if x < 0 || y < 0 || width <= 0 || height <= 0 || x.checked_add(width).is_none() || y.checked_add(height).is_none() {
        return Err(invalid());
    }
    Ok(Some(Rect::new(x, y, width as u32, height as u32)))
}

pub(super) use crate::pixels::crop;

fn bounds(r: Rect) -> Value {
    json!({ "x": r.x, "y": r.y, "width": r.w, "height": r.h })
}

/// Keep the display transforms with the captured pixels. Replaying a pinned or masked frame must not reinterpret
/// its origin using a later arrangement of displays. PointLayout::current reads at most 32 displays.
#[derive(Clone, Default)]
pub(super) struct Layout(PointLayout);

impl Layout {
    pub(super) fn snapshot(_screen_rect: Option<Rect>) -> Self {
        #[cfg(target_os = "macos")]
        if _screen_rect.is_some() {
            return Self(PointLayout::current());
        }
        Self::default()
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.0.displays.capacity() * size_of::<PointDisplay>()
    }

    /// The stored window origin includes any initial crop in backing pixels. A get_capture region adds a second
    /// offset in that same space. Files and history don't have a reliable desktop origin.
    pub(super) fn coordinates(
        &self,
        screen_rect: Option<Rect>,
        window: Option<&WindowInfo>,
        scale: f32,
        region: Rect,
        preview: Option<&Preview>,
    ) -> Value {
        let mut map = json!({ "source_region": bounds(region) });
        if let Some(p) = preview {
            map["preview"] = json!({ "width": p.width, "height": p.height, "downscaled": p.width < region.w || p.height < region.h });
            // Rounding the shorter side means the two ratios can differ slightly.
            map["preview_to_source"] = json!({
                "offset_x": region.x, "offset_y": region.y,
                "scale_x": f64::from(region.w) / f64::from(p.width),
                "scale_y": f64::from(region.h) / f64::from(p.height),
            });
        }
        let Some(frame) = screen_rect else {
            return map;
        };
        let view = Rect::new(frame.x + region.x, frame.y + region.y, region.w, region.h);
        map["scale_factor"] = json!(scale);
        if let Some(w) = window {
            let local = view.relative_to(w.rect.origin());
            map["window_px"] = bounds(local);
            // Restore bounds don't identify live desktop pixels.
            if w.minimized {
                return map;
            }
            #[cfg(target_os = "macos")]
            {
                self.window_points(&mut map, w.rect, local, f64::from(scale));
                return map;
            }
            #[cfg(not(target_os = "macos"))]
            if let Some((origin, dpi)) = w.mapping.as_ref().and_then(|m| m.monitor).filter(|(_, dpi)| *dpi > 0) {
                let r = view.relative_to(origin);
                let factor = f64::from(dpi) / 96.0;
                map["windows_monitor_dip"] = json!({
                    "x": f64::from(r.x) / factor, "y": f64::from(r.y) / factor,
                    "width": f64::from(r.w) / factor, "height": f64::from(r.h) / factor,
                });
            }
        }
        map["desktop_px"] = bounds(view);
        #[cfg(target_os = "macos")]
        self.desktop_points(&mut map, view);
        map
    }

    /// Preserve the original x/y/w/h wire shape where there is one physical rectangle. A window spanning
    /// different transforms has per-display rectangles instead. A stored crop's private origin stays unchanged.
    pub(super) fn align_screen_rect(&self, data: &mut Value) {
        if !cfg!(target_os = "macos") || data.get("screen_rect").is_none() || data["coordinates"].get("window_px").is_none() {
            return;
        }
        let px = &data["coordinates"]["desktop_px"];
        if px.is_object() {
            data["screen_rect"] = json!({ "x": px["x"], "y": px["y"], "w": px["width"], "h": px["height"] });
        } else if let Some(fields) = data.as_object_mut() {
            fields.remove("screen_rect");
        }
    }
}

#[cfg(target_os = "macos")]
impl Layout {
    fn window_points(&self, map: &mut Value, window: Rect, local: Rect, backing: f64) {
        // The CG window list maps the frame through the display under its centre. Reverse just that origin.
        // ScreenCaptureKit can retain a different backing scale across the seam, including for a live stream.
        let centre = snap_core::Point::new(window.x + (window.w / 2) as i32, window.y + (window.h / 2) as i32);
        let Some(anchor) = self.0.display_at(centre) else { return };
        if !backing.is_finite() || backing <= 0.0 {
            return;
        }
        let (wx, wy) = anchor.to_points(f64::from(window.x), f64::from(window.y));
        let x = wx + f64::from(local.x) / backing;
        let y = wy + f64::from(local.y) / backing;
        let w = f64::from(local.w) / backing;
        let h = f64::from(local.h) / backing;
        map["macos_points"] = json!({ "x": x, "y": y, "width": w, "height": h });

        // A crop can lie on a different display than the window centre. Split only when one transform cannot
        // describe the visible pieces. Keep fractional points for clicks, enclosing physical pixels for crops.
        let pieces = self.0.displays.iter().filter_map(|d| {
            let left = x.max(d.origin.0);
            let top = y.max(d.origin.1);
            let right = (x + w).min(d.origin.0 + d.size.0);
            let bottom = (y + h).min(d.origin.1 + d.size.1);
            (right > left && bottom > top).then_some((d, left, top, right, bottom))
        });
        let Some((first, ..)) = pieces.clone().next() else { return };
        if pieces.clone().all(|(d, ..)| d.scale == first.scale && d.to_pixels(0., 0.) == first.to_pixels(0., 0.)) {
            map["desktop_px"] = bounds(covering_pixels(first, x, y, x + w, y + h));
            return;
        }
        map["displays"] = Value::Array(
            pieces
                .map(|(display, left, top, right, bottom)| {
                    json!({
                        "desktop_px": bounds(covering_pixels(display, left, top, right, bottom)),
                        "macos_points": { "x": left, "y": top, "width": right - left, "height": bottom - top },
                    })
                })
                .collect(),
        );
    }

    fn desktop_points(&self, map: &mut Value, desktop: Rect) {
        let mut parts = Vec::new();
        for display in &self.0.displays {
            if let Some(r) = display.rect.intersect(desktop) {
                let (x, y) = display.to_points(f64::from(r.x), f64::from(r.y));
                let points = json!({ "x": x, "y": y, "width": f64::from(r.w) / display.scale, "height": f64::from(r.h) / display.scale });
                if r == desktop {
                    map["macos_points"] = points;
                    return;
                }
                parts.push(json!({ "desktop_px": bounds(r), "macos_points": points }));
            }
        }
        if !parts.is_empty() {
            map["displays"] = Value::Array(parts);
        }
    }
}

#[cfg(target_os = "macos")]
fn covering_pixels(display: &PointDisplay, left: f64, top: f64, right: f64, bottom: f64) -> Rect {
    let (x0, y0) = display.to_pixels(left, top);
    let (x1, y1) = display.to_pixels(right, bottom);
    let (x, y) = (x0.floor() as i32, y0.floor() as i32);
    Rect::new(x, y, x.abs_diff(x1.ceil() as i32), y.abs_diff(y1.ceil() as i32))
}
