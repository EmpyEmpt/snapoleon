//! Vision can call a middle dot a bullet, or skip it entirely in fast mode. Word boxes are
//! approximate and span the line height, so compare the actual ink with the adjacent type.

use snap_core::{RectF, RgbaImage};

use crate::{OcrLine, OcrWord};

pub(super) fn refine(img: &RgbaImage, line: &mut OcrLine, fast: bool) {
    if !fast && !line.text.contains(['•', '.']) {
        return;
    }
    // A missing range from Vision would put the edits in the wrong place. Leave that line alone.
    if !line.text.split_whitespace().eq(line.words.iter().map(|w| w.text.as_str())) {
        return;
    }
    let mut end = line.text.len();
    // Work backwards to keep earlier byte offsets and word indices valid, including for non-ASCII text.
    for i in (1..line.words.len()).rev() {
        let right = &line.words[i];
        let before = line.text[..end].trim_end().len() - right.text.len();
        end = before;
        if !right.text.starts_with(char::is_alphanumeric) {
            continue;
        }
        let mark = matches!(line.words[i - 1].text.as_str(), "•" | ".");
        let left = match (mark, fast) {
            (true, _) if i >= 2 => &line.words[i - 2],
            (false, true) => &line.words[i - 1],
            _ => continue,
        };
        if !left.text.ends_with(char::is_alphanumeric) || (!mark && right.rect.x - left.rect.right() < 0.75 * left.rect.h.min(right.rect.h))
        {
            continue;
        }
        let Some(rect) = middle_dot(img, left.rect, right.rect) else { continue };
        if mark {
            let stop = line.text[..before].trim_end().len();
            let start = stop - line.words[i - 1].text.len();
            line.text.replace_range(start..stop, "·");
            end = start + "·".len();
            line.words[i - 1].text = "·".into();
            line.words[i - 1].rect = rect;
        } else {
            let confidence = left.confidence.min(right.confidence);
            line.text.insert_str(before, "· ");
            line.words.insert(i, OcrWord { text: "·".into(), rect, confidence });
        }
    }
}

fn middle_dot(img: &RgbaImage, left: RectF, right: RectF) -> Option<RectF> {
    let h = left.h.min(right.h);
    let gap = right.x - left.right();
    if !(12.0..=192.0).contains(&h) || !(0.25 * h..=2.5 * h).contains(&gap) || (left.center().y - right.center().y).abs() > 0.3 * h {
        return None;
    }
    // Include some text on each side so we can measure the actual scale, polarity and contrast.
    let x0 = left.x.max(left.right() - h).floor() as u32;
    let x1 = (right.right().min(right.x + h).ceil() as u32).min(img.width());
    let y0 = left.y.max(right.y).floor() as u32;
    let y1 = (left.bottom().min(right.bottom()).ceil() as u32).min(img.height());
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let luma = |x, y| {
        let [r, g, b, _] = img.get_pixel(x, y).0;
        ((u16::from(r) + 2 * u16::from(g) + u16::from(b)) / 4) as u8
    };
    let mut histogram = [0u32; 256];
    for y in y0..y1 {
        for x in x0..x1 {
            histogram[luma(x, y) as usize] += 1;
        }
    }
    // Only try to separate ink on a flat background with strong contrast.
    let (background, &count) = histogram.iter().enumerate().max_by_key(|&(_, count)| count)?;
    if count * 2 < (x1 - x0) * (y1 - y0) {
        return None;
    }
    let contrast = histogram.iter().enumerate().filter(|(_, n)| **n != 0).map(|(level, _)| background.abs_diff(level)).max()?;
    if contrast < 64 {
        return None;
    }
    // Project the ink onto x. A separator must be a single isolated round mark between two larger glyphs.
    let mut runs: Vec<(RectF, u32)> = Vec::new();
    for x in x0..x1 {
        for y in y0..y1 {
            if usize::from(luma(x, y)).abs_diff(background) * 2 < contrast {
                continue;
            }
            let pixel = RectF::new(x as f32, y as f32, 1.0, 1.0);
            if let Some((r, n)) = runs.last_mut().filter(|(r, _)| r.right() >= pixel.x) {
                *r = r.union(pixel);
                *n += 1;
            } else {
                runs.push((pixel, 1));
            }
        }
    }
    let mut candidates = runs.windows(3).filter_map(|three| {
        let [(a, _), (dot, area), (b, _)] = *three else { return None };
        let height = a.h.max(b.h);
        let diameter = dot.w.max(dot.h);
        let center = dot.center();
        let midline = (a.center().y + b.center().y) * 0.5;
        (a.h.min(b.h) >= 0.4 * h
            && center.x > left.right()
            && center.x < right.x
            && (center.y - midline).abs() <= 0.2 * height
            && (dot.x - a.right()).min(b.x - dot.right()) >= 0.18 * height
            && dot.w.min(dot.h) >= 2.0
            && dot.w.min(dot.h) >= 0.7 * diameter
            && area as f32 >= 0.55 * dot.w * dot.h
            && (0.10 * height..=0.26 * height).contains(&diameter))
        .then_some(dot)
    });
    let dot = candidates.next()?;
    candidates.next().is_none().then_some(dot)
}
