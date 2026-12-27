//! One crop and coordinate convention for the CLI and the MCP server.

use snap_core::{Error, Rect, RectF, Result, RgbaImage, tf};
use snap_ocr::OcrResult;

pub(crate) fn crop(image: &RgbaImage, region: Rect) -> Result<RgbaImage> {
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

/// Recognition runs on the crop. Consumers expect original source pixels.
pub(crate) fn restore_origin(result: &mut OcrResult, region: Option<Rect>) {
    let Some(rect) = region else { return };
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
