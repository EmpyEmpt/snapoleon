//! A mask spans the source timeline. Positions are fractions of the picture, independent of preview
//! resolution, the trim range and the final encoder size.

use snap_core::{RectF, RgbaImage};

/// A solid black cover with one or more positions, ordered by source time.
#[derive(Clone, Debug)]
pub struct Mask {
    positions: Vec<(u64, RectF)>,
}

impl Mask {
    /// Start a stationary mask. Coordinates are normalized to the whole frame.
    pub fn new(ms: u64, rect: RectF) -> Option<Self> {
        valid(rect).then(|| Self { positions: vec![(ms, rect)] })
    }

    /// Set or replace a position on the untrimmed source timeline. Reject out-of-picture rectangles.
    pub fn set(&mut self, ms: u64, rect: RectF) -> bool {
        if !valid(rect) {
            return false;
        }
        match self.positions.binary_search_by_key(&ms, |p| p.0) {
            Ok(i) => self.positions[i].1 = rect,
            Err(i) => self.positions.insert(i, (ms, rect)),
        }
        true
    }

    /// Source timestamps and normalized bounds in playback order.
    pub fn positions(&self) -> &[(u64, RectF)] {
        &self.positions
    }

    /// Keep at least one position so a mask can never silently disappear.
    pub fn remove_position(&mut self, ms: u64) {
        if self.positions.len() > 1
            && let Ok(i) = self.positions.binary_search_by_key(&ms, |p| p.0)
        {
            self.positions.remove(i);
        }
    }

    /// Linearly interpolate the edges. Hold the first and last positions outside the keyed interval.
    pub fn at(&self, ms: u64) -> RectF {
        let i = self.positions.partition_point(|p| p.0 <= ms);
        if i == 0 {
            return self.positions[0].1;
        }
        let (start, a) = self.positions[i - 1];
        let Some(&(end, b)) = self.positions.get(i) else { return a };
        let f = (ms - start) as f32 / (end - start) as f32;
        let mix = |x, y| x + (y - x) * f;
        RectF::new(mix(a.x, b.x), mix(a.y, b.y), mix(a.w, b.w), mix(a.h, b.h))
    }

    /// Burn the opaque cover into input pixels before sending a frame to OCR.
    pub fn cover(&self, image: &mut RgbaImage, ms: u64) {
        let (w, h) = image.dimensions();
        black_out(image, w, h, self.at(ms));
    }
}

fn valid(rect: RectF) -> bool {
    rect.x >= 0.0
        && rect.y >= 0.0
        && rect.w > 0.0
        && rect.h > 0.0
        && rect.right() <= 1.0 + f32::EPSILON
        && rect.bottom() <= 1.0 + f32::EPSILON
}

/// BGRA and RGBA have the same opaque black. Round outwards to keep partial pixels covered.
pub(crate) fn black_out(data: &mut [u8], w: u32, h: u32, rect: RectF) {
    let x = (rect.x * w as f32).floor() as usize;
    let y = (rect.y * h as f32).floor() as usize;
    let right = ((rect.right() * w as f32).ceil() as usize).min(w as usize);
    let bottom = ((rect.bottom() * h as f32).ceil() as usize).min(h as usize);
    for row in y..bottom {
        let start = row * w as usize;
        data[(start + x) * 4..(start + right) * 4].as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
    }
}
