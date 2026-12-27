//! Pixel measurements stay in the original capture space. Only the optional AX labels touch a preview.

use ab_glyph::{Font, FontRef, ScaleFont, point};
use image::{Pixel, Rgba, RgbaImage};
use serde::Serialize;
use snap_core::{Rect, fonts::INTER_BOLD};

#[derive(Debug, Clone, Serialize)]
pub(super) struct Delta {
    pub changed_pixels: u64,
    pub total_pixels: u64,
    pub changed_percent: f64,
    /// Includes removed pixels, which can extend beyond the new image after a resize.
    pub bbox: Option<Rect>,
    /// Tight bounds of clusters available to crop from the new image, most changed pixels first.
    pub regions: Vec<Rect>,
    pub resized: bool,
    pub truncated: bool,
}

#[derive(Clone, Copy, Default)]
struct Changes {
    bounds: Rect,
    count: u64,
}

impl Changes {
    fn add(&mut self, other: Self) {
        self.bounds = self.bounds.union(other.bounds);
        self.count += other.count;
    }
}

// Tiles group nearby glyphs into useful crops, but never round the pixel counts or the bounds.
const TILE: u32 = 24;

/// Return the changed pixels removed by a resize, separately because there is no crop for them.
fn removed(before: &RgbaImage, after: &RgbaImage) -> Changes {
    let (w, h) = before.dimensions();
    let (shared_w, shared_h) = (w.min(after.width()), h.min(after.height()));
    let right = Rect::new(shared_w as i32, 0, w - shared_w, shared_h);
    let bottom = Rect::new(0, shared_h as i32, w, h - shared_h);
    Changes { bounds: right.union(bottom), count: right.area() + bottom.area() }
}

/// A compositor can rasterize a rounded edge differently after a redraw. Ignore only
/// subpixel coverage shifts at the translucent outer rim, never opaque content. A zero
/// threshold requests exact RGBA comparison, including the antialiased edge.
fn rim(image: &RgbaImage, x: u32, y: u32) -> bool {
    let (w, h) = image.dimensions();
    let dx = x.min(w - 1 - x);
    let dy = y.min(h - 1 - y);
    if w < 192 || h < 192 || dx >= 64 || dy >= 64 {
        return false;
    }
    let inward = |p: u32, n: u32| if p < n / 2 { p + 4 } else { p - 4 };
    let outward = |p: u32, n: u32| if p < n / 2 { p.saturating_sub(4) } else { (p + 4).min(n - 1) };
    // Past the outermost row/column the surface is transparent, even if the
    // adjacent edge pixels in this buffer are still partially covered.
    let outside = dx == 0 || dy == 0 || image.get_pixel(outward(x, w), outward(y, h))[3] < 16;
    outside && image.get_pixel(inward(x, w), inward(y, h))[3] == 255
}

/// Visit changed spans in the new frame. A false return from the visitor stops the scan.
/// Equal rows and blocks go through slice equality, including on the common idle watch path.
fn scan(before: &RgbaImage, after: &RgbaImage, threshold: u8, mut visit: impl FnMut(Changes) -> bool) {
    let stride = before.width() as usize * 4;
    let row_len = after.width() as usize * 4;
    if row_len == 0 {
        return;
    }
    for (y, row) in after.as_raw().chunks_exact(row_len).take(after.height() as usize).enumerate() {
        let old = if y < before.height() as usize { &before.as_raw()[y * stride..y * stride + stride.min(row_len)] } else { &[] };
        if row == old {
            continue;
        }
        for (i, block) in row.chunks(TILE as usize * 4).enumerate() {
            let offset = i * TILE as usize * 4;
            let prev = &old[offset.min(old.len())..(offset + block.len()).min(old.len())];
            if block == prev {
                continue;
            }

            // New columns count even at threshold 255. The overlap uses snap_image::diff's strict RGBA threshold.
            let (now, _) = block.as_chunks::<4>();
            let (then, _) = prev.as_chunks::<4>();
            let mut count = now.len() - then.len();
            let mut first = then.len();
            let mut end = if count > 0 { now.len() } else { 0 };
            for (x, (p, q)) in now.iter().zip(then).enumerate() {
                if (0..4).any(|c| p[c].abs_diff(q[c]) > threshold) {
                    if threshold > 0 && p[3] != q[3] && p[3] < 255 && q[3] < 255 && before.dimensions() == after.dimensions() {
                        let col = (offset / 4 + x) as u32;
                        if rim(after, col, y as u32) && rim(before, col, y as u32) {
                            continue;
                        }
                    }
                    count += 1;
                    first = first.min(x);
                    end = end.max(x + 1);
                }
            }
            if count > 0 {
                let bounds = Rect::new((offset / 4 + first) as i32, y as i32, (end - first) as u32, 1);
                if !visit(Changes { bounds, count: count as u64 }) {
                    return;
                }
            }
        }
    }
}

/// Watch polling needs only a decision. No masks, crops or tile storage are allocated.
pub(super) fn changed_at_least(before: &RgbaImage, after: &RgbaImage, threshold: u8, min_changed_pixels: u64) -> bool {
    let mut count = removed(before, after).count;
    if count < min_changed_pixels {
        scan(before, after, threshold, |span| {
            count += span.count;
            count < min_changed_pixels
        });
    }
    count >= min_changed_pixels
}

/// Measure change over the union of both image footprints. Pass zero for statistics without clustering.
pub(super) fn diff(before: &RgbaImage, after: &RgbaImage, threshold: u8, max_regions: usize) -> Delta {
    let mut changes = removed(before, after);
    let total_pixels = changes.count + u64::from(after.width()) * u64::from(after.height());
    let cols = after.width().div_ceil(TILE) as usize;
    let rows = after.height().div_ceil(TILE) as usize;
    // Allocate only on the first above-threshold change in the current image.
    let mut tiles = Vec::new();
    scan(before, after, threshold, |span| {
        changes.add(span);
        if max_regions > 0 {
            if tiles.is_empty() {
                tiles.resize(cols * rows, Changes::default());
            }
            let col = span.bounds.x as usize / TILE as usize;
            let row = span.bounds.y as usize / TILE as usize;
            tiles[row * cols + col].add(span);
        }
        true
    });
    let groups = clusters(tiles, cols, rows);
    Delta {
        changed_pixels: changes.count,
        total_pixels,
        changed_percent: changes.count as f64 * 100.0 / total_pixels.max(1) as f64,
        bbox: (changes.count > 0).then_some(changes.bounds),
        resized: before.dimensions() != after.dimensions(),
        truncated: groups.len() > max_regions,
        regions: groups.into_iter().take(max_regions).map(|g| g.bounds).collect(),
    }
}

/// Flood-fill adjacent tiles iteratively so a full-screen transition cannot exhaust the stack.
fn clusters(mut tiles: Vec<Changes>, cols: usize, rows: usize) -> Vec<Changes> {
    let mut groups = Vec::new();
    let mut pending = Vec::new();
    for start in 0..tiles.len() {
        if tiles[start].count == 0 {
            continue;
        }
        let mut group = std::mem::take(&mut tiles[start]);
        pending.push(start);
        while let Some(i) = pending.pop() {
            let (x, y) = (i % cols, i / cols);
            for row in y.saturating_sub(1)..=(y + 1).min(rows - 1) {
                for col in x.saturating_sub(1)..=(x + 1).min(cols - 1) {
                    let neighbor = row * cols + col;
                    if tiles[neighbor].count > 0 {
                        group.add(std::mem::take(&mut tiles[neighbor]));
                        pending.push(neighbor);
                    }
                }
            }
        }
        groups.push(group);
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.count));
    groups
}

// Same blue and embedded face as the numbered steps in a guide.
const BLUE: Rgba<u8> = Rgba([0x3D, 0x5A, 0xFE, 255]);
const WHITE: Rgba<u8> = Rgba([255; 4]);

/// Mark numbered, capture-local element bounds on the already resized preview. Rounding each edge
/// outwards keeps even one-pixel source elements visible and accounts for both resize ratios.
pub(super) fn mark_elements(preview: &mut RgbaImage, source_size: (u32, u32), elements: &[(usize, Rect)]) {
    let (sw, sh) = source_size;
    let canvas = Rect::new(0, 0, preview.width(), preview.height());
    if sw == 0 || sh == 0 || canvas.is_empty() || elements.is_empty() {
        return;
    }
    let source = Rect::new(0, 0, sw, sh);
    let scale_x = f64::from(canvas.w) / f64::from(sw);
    let scale_y = f64::from(canvas.h) / f64::from(sh);
    let mut targets = Vec::new();
    for &(number, bounds) in elements {
        let Some(r) = bounds.intersect(source) else { continue };
        let x = (f64::from(r.x) * scale_x).floor() as u32;
        let y = (f64::from(r.y) * scale_y).floor() as u32;
        let right = ((f64::from(r.right()) * scale_x).ceil() as u32).min(canvas.w);
        let bottom = ((f64::from(r.bottom()) * scale_y).ceil() as u32).min(canvas.h);
        let target = Rect::new(x as i32, y as i32, right - x, bottom - y);
        outline(preview, target, BLUE);
        targets.push((number, target));
    }

    // Draw badges last so nested controls cannot paint over the numbers of their parents.
    let font = FontRef::try_from_slice(INTER_BOLD).expect("the bundled Inter font is valid");
    let size = (canvas.w.max(canvas.h) as f32 * 0.012).clamp(16.0, 26.0);
    let scaled = font.as_scaled(size);
    let mut placed = Vec::new();
    for &(number, target) in &targets {
        let text = number.to_string();
        let advance: f32 = text.chars().map(|c| scaled.h_advance(scaled.glyph_id(c))).sum();
        let h = (size + 4.0).ceil() as i32;
        let w = (advance.ceil() as i32 + 10).max(h);
        let badge = badge_position(target, w, h, canvas, &targets, &placed);
        placed.push(badge);
        let Some(clipped) = badge.intersect(canvas) else { continue };
        for y in clipped.y..clipped.bottom() {
            for x in clipped.x..clipped.right() {
                preview.put_pixel(x as u32, y as u32, BLUE);
            }
        }
        outline(preview, clipped, WHITE);
        let mut pen = badge.x as f32 + (w as f32 - advance) * 0.5;
        let baseline = (badge.y as f32 + h as f32 * 0.5 + size * 0.3).round();
        for c in text.chars() {
            let id = scaled.glyph_id(c);
            let glyph = id.with_scale_and_position(scaled.scale(), point(pen, baseline));
            pen += scaled.h_advance(id);
            let Some(outlined) = font.outline_glyph(glyph) else { continue };
            let origin = outlined.px_bounds().min;
            outlined.draw(|dx, dy, coverage| {
                let x = origin.x as i32 + dx as i32;
                let y = origin.y as i32 + dy as i32;
                if let Some(pixel) = preview.get_pixel_mut_checked(x as u32, y as u32) {
                    pixel.blend(&Rgba([255, 255, 255, (255.0 * coverage).round() as u8]));
                }
            });
        }
    }
}

/// Prefer a corner just outside the control. If toolbars or nested elements compete for the same
/// space, protect other numbers first, then avoid covering text in any of the controls.
fn badge_position(r: Rect, w: i32, h: i32, canvas: Rect, targets: &[(usize, Rect)], placed: &[Rect]) -> Rect {
    let above = r.y - h + 2;
    let below = r.bottom() - 2;
    let middle = r.y + (r.h as i32 - h) / 2;
    let left = r.x - w + 2;
    let right = r.right() - 2;
    let candidates = [
        (r.x, above),
        (r.right() - w, above),
        (left, middle),
        (right, middle),
        (r.x, below),
        (r.right() - w, below),
        (r.x, r.y),
        (r.right() - w, r.y),
        (r.x, r.bottom() - h),
        (r.right() - w, r.bottom() - h),
    ];
    candidates
        .into_iter()
        .map(|(x, y)| {
            let x = x.clamp(0, (canvas.right() - w).max(0));
            let y = y.clamp(0, (canvas.bottom() - h).max(0));
            Rect::new(x, y, w as u32, h as u32)
        })
        .min_by_key(|badge| {
            let overlap = placed.iter().filter_map(|other| other.intersect(*badge)).map(Rect::area).sum::<u64>();
            let covered = targets.iter().filter_map(|(_, target)| target.intersect(*badge)).map(Rect::area).sum::<u64>();
            (overlap, covered, badge.intersect(r).map_or(0, Rect::area))
        })
        .expect("nonempty list of corners")
}

fn outline(image: &mut RgbaImage, r: Rect, color: Rgba<u8>) {
    let (x0, x1) = (r.x as u32, r.right() as u32 - 1);
    let (y0, y1) = (r.y as u32, r.bottom() as u32 - 1);
    for x in x0..=x1 {
        image.put_pixel(x, y0, color);
        image.put_pixel(x, y1, color);
    }
    for y in y0..=y1 {
        image.put_pixel(x0, y, color);
        image.put_pixel(x1, y, color);
    }
}
