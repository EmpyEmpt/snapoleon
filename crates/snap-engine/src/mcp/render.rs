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
use snap_core::{Error, Rect, Result, RgbaImage, t, tf};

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

pub(super) fn crop(image: &RgbaImage, region: Rect) -> Result<RgbaImage> {
    let (w, h) = image.dimensions();
    let Rect { x, y, w: width, h: height } = region;
    let fits = |start: i32, len: u32, bound: u32| start >= 0 && i64::from(start) + i64::from(len) <= i64::from(bound);
    if region.is_empty() || !fits(x, width, w) || !fits(y, height, h) {
        return Err(Error::invalid(tf("render.outside", &[("width", &w.to_string()), ("height", &h.to_string())])));
    }

    let stride = w as usize * 4;
    let row_bytes = width as usize * 4;
    let mut out = RgbaImage::new(width, height);
    for (row, dst) in out.chunks_exact_mut(row_bytes).enumerate() {
        let start = (y as usize + row) * stride + x as usize * 4;
        dst.copy_from_slice(&image.as_raw()[start..start + row_bytes]);
    }
    Ok(out)
}

fn bounds(r: Rect) -> Value {
    json!({ "x": r.x, "y": r.y, "width": r.w, "height": r.h })
}

/// `screen_rect` describes the entire captured image; `region` is relative to that image. History files have no
/// reliable desktop position. A minimized window's restore bounds also don't identify live desktop pixels.
pub(super) fn coordinates(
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
    let desktop = Rect::new(frame.x + region.x, frame.y + region.y, region.w, region.h);
    map["scale_factor"] = json!(scale);
    if let Some(w) = window {
        map["window_px"] = bounds(desktop.relative_to(w.rect.origin()));
        if w.minimized {
            return map;
        }
        if let Some((origin, dpi)) = w.mapping.as_ref().and_then(|m| m.monitor).filter(|(_, dpi)| *dpi > 0) {
            let r = desktop.relative_to(origin);
            let factor = f64::from(dpi) / 96.0;
            map["windows_monitor_dip"] = json!({
                "x": f64::from(r.x) / factor, "y": f64::from(r.y) / factor,
                "width": f64::from(r.w) / factor, "height": f64::from(r.h) / factor,
            });
        }
    }
    map["desktop_px"] = bounds(desktop);
    #[cfg(target_os = "macos")]
    macos_points(&mut map, desktop, window);
    map
}

#[cfg(target_os = "macos")]
fn macos_points(map: &mut Value, desktop: Rect, window: Option<&WindowInfo>) {
    use snap_core::{
        Point,
        geom::{PointDisplay, PointLayout},
    };

    let layout = PointLayout::current();
    let points = |display: &PointDisplay, r: Rect| {
        let (x, y) = display.to_points(f64::from(r.x), f64::from(r.y));
        json!({ "x": x, "y": y, "width": f64::from(r.w) / display.scale, "height": f64::from(r.h) / display.scale })
    };
    // Window frames use the display under their centre, even for a crop that falls on the other side of a seam.
    if let Some(w) = window {
        let centre = Point::new(w.rect.x + (w.rect.w / 2) as i32, w.rect.y + (w.rect.h / 2) as i32);
        if let Some(display) = layout.display_at(centre) {
            map["macos_points"] = points(display, desktop);
        }
        return;
    }
    // A desktop region spanning displays can have different offsets and pixels per point on each side.
    let mut parts = Vec::new();
    for display in &layout.displays {
        if let Some(r) = display.rect.intersect(desktop) {
            if r == desktop {
                map["macos_points"] = points(display, r);
                return;
            }
            parts.push(json!({ "desktop_px": bounds(r), "macos_points": points(display, r) }));
        }
    }
    if !parts.is_empty() {
        map["displays"] = Value::Array(parts);
    }
}
