//! Conservative sheet bounds from visible backing contrast or intersecting sheet shadows.

const WORK_SIDE: usize = 192;
const MARGIN: usize = 2;

/// The sheet's bounding rectangle in original pixels, with exclusive right and bottom edges.
/// Keep the full scan area when the sheet cannot be distinguished from the backing.
pub(crate) fn detect_page_bounds(width: u32, height: u32, rgba: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let (width, height) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    if width.checked_mul(height)?.checked_mul(4)? != rgba.len() {
        return None;
    }
    contrasting_bounds(width, height, rgba).or_else(|| pale_backing_bounds(width, height, rgba))
}

fn contrasting_bounds(width: usize, height: usize, rgba: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let step = width.max(height).div_ceil(WORK_SIDE).max(1);
    let (w, h) = (width.div_ceil(step), height.div_ceil(step));
    if w < 16 || h < 16 {
        return None;
    }

    let mut histogram = [0usize; 256];
    let mut luminance = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let src_x = (x * step + step / 2).min(width - 1);
            let src_y = (y * step + step / 2).min(height - 1);
            let offset = (src_y * width + src_x) * 4;
            let [r, g, b, 255] = *rgba.get(offset..offset + 4)?.first_chunk::<4>()? else { return None };
            let grey = (54 * u16::from(r) + 183 * u16::from(g) + 19 * u16::from(b)) >> 8;
            *histogram.get_mut(usize::from(grey))? += 1;
            luminance.push(usize::from(grey));
        }
    }
    let percentile = |percent| {
        let mut count = 0;
        histogram.iter().position(|frequency| {
            count += frequency;
            count * 100 >= percent * w * h
        })
    };
    let (dark, light) = (percentile(4)?, percentile(96)?);
    if light < 145 || light - dark < 28 {
        return None;
    }
    let threshold = (dark + light).div_ceil(2);

    // Leave one false cell around the grid so every foreground cell has four valid neighbors.
    let stride = w + 2;
    let mut bright = vec![false; stride * (h + 2)];
    let mut total_bright = 0;
    for (index, grey) in luminance.into_iter().enumerate() {
        if grey >= threshold {
            *bright.get_mut((index / w + 1) * stride + index % w + 1)? = true;
            total_bright += 1;
        }
    }
    let paper = largest_component(&mut bright, stride)?;
    // A sheet touching both sides along one axis needs visible backing on both sides of
    // the other axis. A tiny shape or competing bright material is ambiguous.
    let (left, top, right, bottom) = paper.bounds;
    let (bw, bh) = (right - left + 1, bottom - top + 1);
    if paper.count * 12 < w * h
        || (total_bright - paper.count) * 8 > paper.count
        || bw * 6 < w
        || bh * 6 < h
        || (bw + MARGIN >= w && (top <= MARGIN || bottom + 1 + MARGIN >= h))
        || (bh + MARGIN >= h && (left <= MARGIN || right + 1 + MARGIN >= w))
        || bw * bh * 100 > w * h * 94
        || !paper.looks_rectangular()
    {
        return None;
    }

    Some((
        u32::try_from(left.saturating_sub(MARGIN) * step).ok()?,
        u32::try_from(top.saturating_sub(MARGIN) * step).ok()?,
        u32::try_from(((right + 1 + MARGIN) * step).min(width)).ok()?,
        u32::try_from(((bottom + 1 + MARGIN) * step).min(height)).ok()?,
    ))
}

/// White backing can leave only a faint shadow. Require a long right-edge shadow in the
/// upper part of the bed and an independent bottom-edge shadow near where it ends.
fn pale_backing_bounds(width: usize, height: usize, rgba: &[u8]) -> Option<(u32, u32, u32, u32)> {
    const ROWS: usize = 64;
    if width < 40 || height < ROWS {
        return None;
    }
    let luma = |x, y| {
        let start = (y * width + x) * 4;
        let &[r, g, b, 255] = rgba.get(start..start + 4)?.first_chunk::<4>()? else { return None };
        Some(((54 * u16::from(r) + 183 * u16::from(g) + 19 * u16::from(b)) >> 8) as u8)
    };
    let x_step = width.div_ceil(1500);
    let y_step = height.div_ceil(1700);
    let x_flank = 5 * x_step;
    let first_x = (width / 5).max(x_flank);
    let last_x = width - x_flank.max(width / 20);
    let mut best = (0, 0, 0);
    let mut sides = Vec::new();
    for x in (first_x..last_x).step_by(x_step) {
        let mut support = [0; ROWS];
        for (index, supported) in support.iter_mut().enumerate() {
            let y = index * height / ROWS;
            let (a, b) = (luma(x - x_flank, y)?, luma(x + x_flank, y)?);
            let center = luma(x - x_step, y)?.min(luma(x - 1, y)?).min(luma(x, y)?).min(luma(x + 1, y)?).min(luma(x + x_step, y)?);
            let contrast = a.min(b).saturating_sub(center);
            if a.min(b) >= 247 && center >= 223 {
                *supported = contrast;
            }
        }
        if support.iter().filter(|&&contrast| contrast >= 2).count() < 8 {
            continue;
        }
        // Ignore isolated marks beyond the endpoint. A candidate needs support along a
        // substantial prefix and a blank area after it.
        let end = support.windows(8).rposition(|band| band.iter().filter(|&&contrast| contrast > 0).count() >= 3).map_or(0, |start| start + 8);
        let Some(last) = support.iter().take(end).rposition(|&contrast| contrast > 0) else { continue };
        let count = support.iter().take(last + 1).filter(|&&contrast| contrast > 0).count();
        if !(ROWS / 4..ROWS - 3).contains(&last) || count * 2 < last {
            continue;
        }
        let reaches_top = support.iter().take(8).filter(|&&contrast| contrast > 0).count() >= 4;
        let faint = support.iter().take(last + 1).filter(|&&contrast| (1..=6).contains(&contrast)).count();
        let Some(first) = support.iter().position(|&contrast| contrast > 0) else { continue };
        // Native low-resolution scans can wash out the start of a physical shadow. When
        // the early evidence is sparse, require a long, nearly continuous pale run.
        let delayed_shadow = first <= ROWS / 5 && last - first >= ROWS / 3 && count * 5 >= (last - first + 1) * 4 && faint * 4 >= count * 3;
        if !reaches_top && !delayed_shadow {
            continue;
        }
        sides.push((x, count));
        if count > best.2 {
            best = (x, last, count);
        }
    }
    let (right, last, count) = best;
    if count == 0 || sides.iter().any(|&(x, support)| right.abs_diff(x) > 6 * x_step && support * 5 >= count * 4) {
        return None;
    }

    const STRIPES: usize = 6;
    const PER_STRIPE: usize = 40;
    let pitch = height.div_ceil(ROWS);
    let end = last * height / ROWS;
    let y_flank = 5 * y_step;
    let mut bottom = None;
    let mut first_supported_row = None;
    let mut best_support = 0;
    for y in (end.saturating_sub(pitch).max(y_flank)..(end + 2 * pitch).min(height - y_flank)).step_by(y_step) {
        let mut stripes = [0; STRIPES];
        let span = right.saturating_sub(2 * x_flank);
        for (stripe, hits) in stripes.iter_mut().enumerate() {
            for sample in 0..PER_STRIPE {
                let x = x_flank + (stripe * PER_STRIPE + sample) * span / (STRIPES * PER_STRIPE);
                let (a, b) = (luma(x, y - y_flank)?, luma(x, y + y_flank)?);
                let center = luma(x, y - y_step)?.min(luma(x, y)?).min(luma(x, y + y_step)?);
                *hits += usize::from(a.min(b) >= 250 && (238..a.min(b)).contains(&center));
            }
        }
        let support = stripes.iter().sum::<usize>();
        if support >= STRIPES * 4 && stripes.iter().filter(|&&hits| hits >= 2).count() >= 5 {
            let first = *first_supported_row.get_or_insert(y);
            if y - first > 8 * y_step {
                return None;
            }
            if support >= best_support {
                bottom = Some(y);
                best_support = support;
            }
        }
    }
    let (right, bottom) = ((right + x_flank).min(width), (bottom? + y_flank).min(height));
    let mut marks = 0;
    for y in (0..height).step_by(height.div_ceil(48)) {
        for x in (0..width).step_by(width.div_ceil(48)) {
            if (x >= right || y >= bottom) && luma(x, y)? < 238 {
                marks += 1;
                // An isolated speck can come from the scanner glass. More marks make
                // the inferred exterior unreliable.
                if marks > 1 {
                    return None;
                }
            }
        }
    }
    Some((0, 0, u32::try_from(right).ok()?, u32::try_from(bottom).ok()?))
}

struct Component {
    count: usize,
    bounds: (usize, usize, usize, usize),
    corners: [(i64, i64); 4],
    extremes: [i64; 4],
}

impl Component {
    fn new() -> Self {
        Self { count: 0, bounds: (usize::MAX, usize::MAX, 0, 0), corners: [(0, 0); 4], extremes: [i64::MIN; 4] }
    }

    fn add(&mut self, x: usize, y: usize) {
        self.count += 1;
        let (left, top, right, bottom) = self.bounds;
        self.bounds = (left.min(x), top.min(y), right.max(x), bottom.max(y));
        let (x, y) = (x as i64, y as i64);
        // Diagonal extrema locate the four corners of a modestly skewed sheet.
        for (index, score) in [-(x + y), x - y, x + y, y - x].into_iter().enumerate() {
            if let Some(best) = self.extremes.get_mut(index)
                && score > *best
                && let Some(corner) = self.corners.get_mut(index)
            {
                *best = score;
                *corner = (x, y);
            }
        }
    }

    fn looks_rectangular(&self) -> bool {
        let doubled_area: i64 =
            self.corners.iter().zip(self.corners.iter().cycle().skip(1)).map(|((x, y), (next_x, next_y))| x * next_y - next_x * y).sum();
        let Ok(area) = usize::try_from(doubled_area / 2) else { return false };
        let (left, top, right, bottom) = self.bounds;
        let quantization = right - left + bottom - top + 1;
        // Internal marks can reduce the bright area. Rounded or irregular edges typically
        // leave too much bright area outside the quadrilateral from the diagonal extrema.
        area > 0 && self.count * 4 >= area * 3 && self.count <= area + quantization + area / 10
    }
}

fn largest_component(bright: &mut [bool], stride: usize) -> Option<Component> {
    let mut largest: Option<Component> = None;
    let mut pending = Vec::new();
    for seed in 0..bright.len() {
        if !std::mem::take(bright.get_mut(seed)?) {
            continue;
        }
        let mut component = Component::new();
        pending.push(seed);
        while let Some(index) = pending.pop() {
            component.add(index % stride - 1, index / stride - 1);
            for neighbor in [index - 1, index + 1, index - stride, index + stride] {
                if std::mem::take(bright.get_mut(neighbor)?) {
                    pending.push(neighbor);
                }
            }
        }
        if largest.as_ref().is_none_or(|best| component.count > best.count) {
            largest = Some(component);
        }
    }
    largest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, shade: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let grey = shade(x, y);
                [grey, grey, grey, 255]
            })
            .collect()
    }

    #[test]
    fn finds_a_sheet_aligned_at_the_scan_origin() {
        let bytes = image(160, 140, |x, y| if x < 120 && y < 105 { 237 } else { 45 });
        assert_eq!(detect_page_bounds(160, 140, &bytes), Some((0, 0, 122, 107)));
    }

    #[test]
    fn reports_original_pixel_bounds_for_a_large_sampled_preview() {
        let bytes = image(1024, 768, |x, y| if (96..864).contains(&x) && (60..660).contains(&y) { 237 } else { 45 });
        assert_eq!(detect_page_bounds(1024, 768, &bytes), Some((84, 48, 876, 672)));
    }

    #[test]
    fn finds_a_full_height_sheet_with_two_visible_side_margins() {
        let bytes = image(160, 140, |x, _| if (20..130).contains(&x) { 235 } else { 43 });
        assert_eq!(detect_page_bounds(160, 140, &bytes), Some((18, 0, 132, 140)));
    }

    #[test]
    fn needs_two_measurable_shadows_on_pale_backing() {
        let preview = |bottom: bool, first_row: u32| {
            image(160, 180, |x, y| {
                if x == 120 && (first_row..127).contains(&y) {
                    245
                } else if bottom && y == 127 && x < 120 && x % 3 == 0 {
                    254
                } else {
                    255
                }
            })
        };
        let (left, top, right, bottom) = detect_page_bounds(160, 180, &preview(true, 0)).unwrap();
        assert_eq!((left, top), (0, 0));
        assert!((123..=126).contains(&right) && (130..=134).contains(&bottom));
        assert_eq!(detect_page_bounds(160, 180, &preview(false, 0)), None);
        assert_eq!(detect_page_bounds(160, 180, &preview(true, 20)), None);
        let mut with_outside_content = preview(true, 0);
        for y in 144..155 {
            for x in 35..95 {
                let index = (y * 160 + x) * 4;
                with_outside_content[index..index + 3].fill(100);
            }
        }
        assert_eq!(detect_page_bounds(160, 180, &with_outside_content), None);
    }

    #[test]
    fn accepts_a_long_faint_shadow_when_its_leading_end_washes_out() {
        let preview = |bottom: bool, first_row: u32| {
            image(160, 180, |x, y| {
                if x == 120 && (first_row..127).contains(&y) && !(55..62).contains(&y) {
                    252
                } else if bottom && y == 127 && x < 120 && x % 4 == 0 {
                    254
                } else {
                    255
                }
            })
        };
        let corrected = detect_page_bounds(160, 180, &preview(true, 28)).unwrap();
        assert!(corrected.2 > 120 && corrected.3 > 127);
        assert_eq!(detect_page_bounds(160, 180, &preview(false, 28)), None);
        assert_eq!(detect_page_bounds(160, 180, &preview(true, 42)), None);
    }

    #[test]
    fn finds_the_outer_corners_of_a_skewed_sheet_with_print() {
        let bytes = image(180, 150, |x, y| {
            let (dx, dy) = (i32::try_from(x).unwrap() - 90, i32::try_from(y).unwrap() - 75);
            let on_paper = (5 * dx + dy).abs() <= 250 && (5 * dy - dx).abs() <= 230;
            if !on_paper {
                35
            } else if dx.abs() < 35 && dy.abs() < 30 && y % 9 < 2 {
                30
            } else {
                245
            }
        });
        let (left, top, right, bottom) = detect_page_bounds(180, 150, &bytes).unwrap();
        assert!(left < 34 && top < 23 && right > 146 && bottom > 127);
        assert!(left > 25 && top > 16 && right < 155 && bottom < 135);
    }

    #[test]
    fn keeps_the_full_area_for_an_indistinguishable_sheet_or_ambiguous_shape() {
        let white_bed = image(160, 140, |x, y| if (40..120).contains(&x) && (20..115).contains(&y) && y % 8 < 3 { 20 } else { 247 });
        assert_eq!(detect_page_bounds(160, 140, &white_bed), None);
        let circle =
            image(
                160,
                140,
                |x, y| {
                    if (i32::try_from(x).unwrap() - 80).pow(2) + (i32::try_from(y).unwrap() - 70).pow(2) <= 45i32.pow(2) { 235 } else { 35 }
                },
            );
        assert_eq!(detect_page_bounds(160, 140, &circle), None);
        assert_eq!(detect_page_bounds(160, 140, &image(160, 140, |_, _| 192)), None);
        assert_eq!(detect_page_bounds(160, 140, &white_bed[..100]), None);
        assert_eq!(detect_page_bounds(u32::MAX, u32::MAX, &[]), None);
    }
}
