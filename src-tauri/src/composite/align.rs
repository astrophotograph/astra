//! Lining channels up: a small translation of one plane onto another.
//!
//! Stacks of one target from one night are registered to a common frame,
//! but only to within a pixel or two, and two pixels between H and S are
//! colour fringes on every star. Now and then two stacks of a night are
//! built on different reference frames and sit tens of pixels apart
//! (NGC 1499 of 2026-12-14: H and S 58 pixels apart). This module
//! measures the offset and removes it. It is not a registration:
//! translation only, at most [`MAX_SHIFT`] pixels. A rotation, or anything
//! further, is a different job.
//!
//! # How the shift is measured
//!
//! In two passes, coarse on reduced planes and then fine at full size
//! (see [`measure_shift`]), each by cross-correlation over every
//! whole-pixel shift in its range, on the centre of the frame, of the two
//! planes reduced to their stars (sky
//! subtracted, everything under a few sigma set to zero, the brightest
//! capped so one star does not decide alone). The peak is then placed
//! between pixels with a parabola through its neighbours.
//!
//! The search range is small and known, so the correlation is summed
//! directly rather than through a Fourier transform: only the star pixels
//! of the reference take part, which is a few thousand samples times 33 x
//! 33 shifts (65 x 65 in the coarse pass), and it needs no periodic
//! boundary and no extra dependency.
//!
//! A peak that does not stand clear of the rest of the surface, or of the
//! next best match on it, means the planes have no stars in common to go
//! by (noise, another field, nebulosity alone); the answer is then `None`
//! and the plane is left where it is. A wrong shift is worse than none.
//!
//! Checked on real stacks (IC 1848, 2026-12-17, 6248 x 4176): S sits
//! (-1.46, +0.66) px from H and O (-0.46, +0.90); centroids of the 32
//! brightest stars, measured separately, give (-1.39, +0.73) for S. Each
//! measurement takes about 20 ms.

use super::manifest::{Crop, Transform};
use super::render::ChannelPlane;

/// The largest shift measured or applied, in pixels, on either axis: what
/// the coarse pass can reach plus what the fine pass adds around it.
pub const MAX_SHIFT: i32 = (COARSE_RANGE * BIN + FINE_RANGE) as i32;

/// Reach of the fine pass, in pixels either way.
const FINE_RANGE: usize = 16;
/// The coarse pass works on the planes reduced by this factor…
const BIN: usize = 4;
/// …and reaches this many reduced pixels either way (128 at full size).
const COARSE_RANGE: usize = 32;

/// Side of the central square the measurement looks at.
const CROP: usize = 1024;
/// A sample belongs to a star when it is this many sigma above the sky.
const STAR_SIGMA: f64 = 4.0;
/// Stars are capped at this many sigma, so the brightest does not decide.
const CAP_SIGMA: f64 = 60.0;
/// Fewer star samples than this in the reference is nothing to go by.
const MIN_STAR_SAMPLES: usize = 24;
/// How far the peak must stand above the correlation surface, in the
/// surface's own scatter. Unrelated star fields reach 6; the same field in
/// two filters gives 40 and more (IC 1848, H against O and S: 61 and 46).
const MIN_PEAK_SIGMA: f64 = 15.0;
/// And how far above the next best match elsewhere on the surface.
/// Unrelated fields stay under 1.5; IC 1848 gives 5 to 6. This is the test
/// that still means something in a sparse field, where most of the surface
/// is empty and has no scatter to speak of.
const MIN_PEAK_RATIO: f64 = 3.0;
/// A rival to the peak is looked for further than this from it, in pixels.
const RIVAL_DISTANCE: usize = 8;
/// At most this many reference samples take part (the brightest).
const MAX_SAMPLES: usize = 60_000;

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mid = values.len() / 2;
    *values.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1
}

/// Side of the cells the local sky is taken over. Larger than any star,
/// smaller than the nebulosity that would otherwise swamp the stars: an
/// emission nebula is most of what a narrowband frame shows, it differs
/// from filter to filter, and its broad correlation hides the stars' peak.
const SKY_CELL: usize = 32;

/// The plane reduced to its stars over the rectangle `x0..x1, y0..y1`:
/// local sky removed (the median of each [`SKY_CELL`] square), samples
/// under [`STAR_SIGMA`] zero, the rest capped. Row major, `(x1 - x0)` wide.
fn stars(data: &[f64], width: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> Vec<f64> {
    let (w, h) = (x1 - x0, y1 - y0);
    let mut region: Vec<f64> = Vec::with_capacity(w * h);
    for y in y0..y1 {
        region.extend_from_slice(&data[y * width + x0..y * width + x1]);
    }
    let mut cell: Vec<f64> = Vec::with_capacity(SKY_CELL * SKY_CELL);
    for cy in (0..h).step_by(SKY_CELL) {
        for cx in (0..w).step_by(SKY_CELL) {
            let (ex, ey) = ((cx + SKY_CELL).min(w), (cy + SKY_CELL).min(h));
            cell.clear();
            for y in cy..ey {
                cell.extend_from_slice(&region[y * w + cx..y * w + ex]);
            }
            let sky = median(&mut cell);
            for y in cy..ey {
                for v in &mut region[y * w + cx..y * w + ex] {
                    *v -= sky;
                }
            }
        }
    }
    let mut deviations: Vec<f64> = region.iter().map(|v| v.abs()).collect();
    // 1.4826 turns a median absolute deviation into a standard deviation
    let sigma = (1.4826 * median(&mut deviations)).max(f64::MIN_POSITIVE);
    let (floor, cap) = (STAR_SIGMA * sigma, (CAP_SIGMA - STAR_SIGMA) * sigma);
    for v in &mut region {
        *v = (*v - floor).clamp(0.0, cap);
    }
    region
}

/// Where the content of `other` sits relative to `reference`, in pixels:
/// `(dx, dy)` such that `other(x + dx, y + dy)` is `reference(x, y)`. A
/// plane that is the reference moved 3 right and 2 up gives `(3, -2)`.
/// [`shift`] with the same numbers lines `other` up.
///
/// Two passes. The coarse one, on both planes reduced [`BIN`] times, says
/// roughly where the other plane is, up to 128 pixels off: two stacks of
/// one night are sometimes built on different reference frames (the mount
/// re-centred in between) and sit tens of pixels apart. The fine one, at
/// full size, searches [`FINE_RANGE`] pixels around that and places the
/// answer between pixels. It is the fine pass that is believed: a coarse
/// answer the fine pass cannot confirm is dropped, and the search then
/// falls back to the planes being nearly in place.
///
/// `None` when there is nothing to go by (too few stars, or no peak that
/// stands clear of the noise) or the planes are further apart than
/// [`MAX_SHIFT`]: leave the plane alone.
pub fn measure_shift(
    reference: &[f64],
    other: &[f64],
    width: usize,
    height: usize,
) -> Option<(f64, f64)> {
    if reference.len() != width * height || other.len() != width * height {
        return None;
    }
    let fine = |centre: (i64, i64)| {
        let found = correlate(reference, other, width, height, centre, FINE_RANGE)?;
        log::debug!("composite align: around {centre:?}: {found:?}");
        found.accepted().then_some((found.dx, found.dy))
    };
    match coarse(reference, other, width, height) {
        Some(centre) if centre != (0, 0) => fine(centre).or_else(|| fine((0, 0))),
        _ => fine((0, 0)),
    }
}

/// `data` reduced [`BIN`] times each way (block means), with its size.
fn reduced(data: &[f64], width: usize, height: usize) -> (Vec<f64>, usize, usize) {
    let (w, h) = (width / BIN, height / BIN);
    let mut out = vec![0.0f64; w * h];
    for y in 0..h {
        let row = &mut out[y * w..(y + 1) * w];
        for by in 0..BIN {
            let from = &data[(y * BIN + by) * width..][..w * BIN];
            for (cell, block) in row.iter_mut().zip(from.chunks_exact(BIN)) {
                *cell += block.iter().sum::<f64>();
            }
        }
        for cell in row.iter_mut() {
            *cell /= (BIN * BIN) as f64;
        }
    }
    (out, w, h)
}

/// The coarse pass: roughly where `other` sits, in whole pixels of the
/// full-size planes. `None` when the planes are too small for it or it
/// finds no clear answer.
fn coarse(reference: &[f64], other: &[f64], width: usize, height: usize) -> Option<(i64, i64)> {
    let (small_ref, w, h) = reduced(reference, width, height);
    if w < 4 * COARSE_RANGE || h < 4 * COARSE_RANGE {
        return None;
    }
    let (small_other, _, _) = reduced(other, width, height);
    let found = correlate(&small_ref, &small_other, w, h, (0, 0), COARSE_RANGE)?;
    log::debug!("composite align: coarse: {found:?}");
    found.accepted().then_some((
        (found.dx * BIN as f64).round() as i64,
        (found.dy * BIN as f64).round() as i64,
    ))
}

/// What the correlation found, before it is judged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Correlation {
    /// The peak, placed between pixels.
    pub dx: f64,
    pub dy: f64,
    /// Star samples of the reference that took part.
    pub samples: usize,
    /// How far the peak stands above the rest of the surface, in its
    /// standard deviations.
    pub peak_sigma: f64,
    /// The peak against the highest point of the surface away from it.
    pub peak_ratio: f64,
    /// The peak sits on the rim of the search range.
    pub on_rim: bool,
}

impl Correlation {
    fn accepted(&self) -> bool {
        !self.on_rim
            && self.samples >= MIN_STAR_SAMPLES
            && self.peak_sigma >= MIN_PEAK_SIGMA
            && self.peak_ratio >= MIN_PEAK_RATIO
    }
}

/// The correlation peak of `other` against `reference`, looked for within
/// `range` pixels of `centre`; `None` only when the planes cannot be
/// compared at all (too small for the search, flat).
pub(crate) fn correlate(
    reference: &[f64],
    other: &[f64],
    width: usize,
    height: usize,
    centre: (i64, i64),
    range: usize,
) -> Option<Correlation> {
    if reference.len() != width * height || other.len() != width * height {
        return None;
    }
    // The reference is read over a central rectangle; `other` over the
    // same rectangle moved by `centre` and grown by the range, so every
    // shift stays inside the plane.
    let (off_x, off_y) = (
        centre.0.unsigned_abs() as usize,
        centre.1.unsigned_abs() as usize,
    );
    if width < 4 * range + 2 * off_x || height < 4 * range + 2 * off_y {
        return None;
    }
    let side_x = CROP.min(width - 2 * (range + off_x));
    let side_y = CROP.min(height - 2 * (range + off_y));
    let (x0, y0) = ((width - side_x) / 2, (height - side_y) / 2);

    let reference = stars(reference, width, x0, y0, x0 + side_x, y0 + side_y);
    let grown_w = side_x + 2 * range;
    let (ox, oy) = (
        (x0 as i64 + centre.0) as usize - range,
        (y0 as i64 + centre.1) as usize - range,
    );
    let other = stars(
        other,
        width,
        ox,
        oy,
        ox + side_x + 2 * range,
        oy + side_y + 2 * range,
    );

    // The reference's star samples, brightest first, as (x, y, value)
    let mut samples: Vec<(usize, usize, f64)> = reference
        .iter()
        .enumerate()
        .filter(|(_, v)| **v > 0.0)
        .map(|(i, v)| (i % side_x, i / side_x, *v))
        .collect();
    if samples.is_empty() {
        return None;
    }
    if samples.len() > MAX_SAMPLES {
        samples.select_nth_unstable_by(MAX_SAMPLES, |a, b| b.2.total_cmp(&a.2));
        samples.truncate(MAX_SAMPLES);
    }

    // C(dx, dy) = sum over star samples of reference(x, y) * other(x + dx, y + dy)
    let span = 2 * range + 1;
    let mut surface = vec![0.0f64; span * span];
    for &(x, y, value) in &samples {
        for sy in 0..span {
            let row = (y + sy) * grown_w + x;
            let out = &mut surface[sy * span..(sy + 1) * span];
            for (sx, cell) in out.iter_mut().enumerate() {
                *cell += value * other[row + sx];
            }
        }
    }

    let (peak_at, peak) = surface
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, v)| (i, *v))?;
    if peak <= 0.0 {
        return None;
    }
    let (px, py) = (peak_at % span, peak_at / span);
    let on_rim = px == 0 || py == 0 || px == span - 1 || py == span - 1;

    // How far the peak stands above the surface, in the surface's own
    // scatter. Median and median deviation, not mean and variance: the
    // peak of real stars is wide (a bright star is a plateau many pixels
    // across once capped), and its skirts would otherwise be counted as
    // the noise it is being compared with.
    let mut sorted = surface.clone();
    let mean = median(&mut sorted);
    let mut deviations: Vec<f64> = surface.iter().map(|v| (v - mean).abs()).collect();
    let deviation = 1.4826 * median(&mut deviations);
    let peak_sigma = if deviation > 0.0 {
        (peak - mean) / deviation
    } else if peak > mean {
        f64::INFINITY
    } else {
        0.0
    };
    // And against the next best place the planes could be said to match:
    // the highest point away from the peak.
    let rival = surface
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            (i % span).abs_diff(px) > RIVAL_DISTANCE || (i / span).abs_diff(py) > RIVAL_DISTANCE
        })
        .map(|(_, v)| v - mean)
        .fold(0.0, f64::max);
    let peak_ratio = if rival > 0.0 {
        (peak - mean) / rival
    } else if peak > mean {
        f64::INFINITY
    } else {
        0.0
    };

    // Between pixels. The peak of two star fields is close to a Gaussian
    // on top of the surface's level, and for a Gaussian a parabola through
    // the logarithms of the peak and its neighbours is exact. Where a
    // neighbour is not above the level, a plain parabola.
    let at = |x: usize, y: usize| surface[y * span + x];
    let refine = |before: f64, centre: f64, after: f64| {
        let (b, c, a) = (before - mean, centre - mean, after - mean); // above the level
        let (b, c, a) = if b > 0.0 && c > 0.0 && a > 0.0 {
            (b.ln(), c.ln(), a.ln())
        } else {
            (before, centre, after)
        };
        let curvature = b - 2.0 * c + a;
        if curvature >= 0.0 {
            0.0
        } else {
            (0.5 * (b - a) / curvature).clamp(-0.5, 0.5)
        }
    };
    let (fx, fy) = if on_rim {
        (0.0, 0.0)
    } else {
        (
            refine(at(px - 1, py), peak, at(px + 1, py)),
            refine(at(px, py - 1), peak, at(px, py + 1)),
        )
    };
    Some(Correlation {
        dx: centre.0 as f64 + px as f64 - range as f64 + fx,
        dy: centre.1 as f64 + py as f64 - range as f64 + fy,
        samples: samples.len(),
        peak_sigma,
        peak_ratio,
        on_rim,
    })
}

/// How far a plane must have been moved, along either axis, before the
/// composite is cropped for it. The usual pixel or two between the stacks of a night is
/// not worth giving every composite a size of its own.
pub const MIN_CROP: u32 = 4;

/// The rectangle of a `width` x `height` grid that every plane covers once
/// each is moved by its transform, or `None` when no plane was moved by
/// [`MIN_CROP`] pixels or more along either axis.
///
/// A plane moved by `(dx, dy)` shows `data(x + dx, y + dy)` at `(x, y)`,
/// so it has nothing for `x < -dx` or `x > width - 1 - dx`. A whole-pixel
/// move (as [`shift`] counts them) loses exactly that many; one between
/// pixels reads the neighbour as well, and loses the next whole number.
pub fn common_area(width: usize, height: usize, transforms: &[Transform]) -> Option<Crop> {
    let lost = |v: f64| {
        if v <= 0.0 {
            0
        } else if (v - v.round()).abs() < WHOLE_PIXEL_TOLERANCE {
            v.round() as u32
        } else {
            v.ceil() as u32
        }
    };
    let (mut left, mut right, mut top, mut bottom) = (0u32, 0u32, 0u32, 0u32);
    let mut furthest = 0.0f64;
    for transform in transforms {
        if let Transform::Translate { dx, dy } = *transform {
            furthest = furthest.max(dx.abs()).max(dy.abs());
            left = left.max(lost(-dx));
            right = right.max(lost(dx));
            top = top.max(lost(-dy));
            bottom = bottom.max(lost(dy));
        }
    }
    if furthest < f64::from(MIN_CROP) {
        return None;
    }
    let (w, h) = (width as u32, height as u32);
    if left + right >= w || top + bottom >= h {
        return None;
    }
    Some(Crop {
        x: left,
        y: top,
        width: w - left - right,
        height: h - top - bottom,
    })
}

/// Cut `plane` down to `area`. An area that does not lie inside the plane
/// is refused: it was made for other planes.
pub fn crop(plane: &mut ChannelPlane, area: Crop) -> Result<(), String> {
    let (x, y, w, h) = (
        area.x as usize,
        area.y as usize,
        area.width as usize,
        area.height as usize,
    );
    if w == 0 || h == 0 || x + w > plane.width || y + h > plane.height {
        return Err(format!(
            "a crop of {w} x {h} at ({x}, {y}) does not fit a {} x {} plane",
            plane.width, plane.height
        ));
    }
    let mut data = Vec::with_capacity(w * h);
    for row in y..y + h {
        data.extend_from_slice(&plane.data[row * plane.width + x..][..w]);
    }
    plane.data = data;
    plane.width = w;
    plane.height = h;
    Ok(())
}

/// The transform that lines `other` up with `reference`: a translation
/// when one can be measured and is worth applying, identity otherwise.
/// Recorded to a hundredth of a pixel.
pub fn measure(reference: &ChannelPlane, other: &ChannelPlane) -> Transform {
    if (reference.width, reference.height) != (other.width, other.height) {
        return Transform::Identity;
    }
    match measure_shift(
        &reference.data,
        &other.data,
        reference.width,
        reference.height,
    ) {
        Some((dx, dy)) if dx.abs().max(dy.abs()) >= WHOLE_PIXEL_TOLERANCE => Transform::Translate {
            dx: (dx * 100.0).round() / 100.0,
            dy: (dy * 100.0).round() / 100.0,
        },
        _ => Transform::Identity,
    }
}

/// Bring a plane onto the composite's grid.
pub fn apply(plane: &mut ChannelPlane, transform: Transform) {
    match transform {
        Transform::Identity => {}
        Transform::Translate { dx, dy } => {
            // What the move uncovers along two edges gets the plane's sky
            // level: it has no data there, and should not look like any.
            let mut sample: Vec<f64> = plane.data.iter().step_by(61).copied().collect();
            let sky = median(&mut sample);
            plane.data = shift(&plane.data, plane.width, plane.height, dx, dy, sky);
        }
    }
}

/// A shift closer than this to a whole number of pixels is applied as
/// one: a plain copy keeps every sample as it was, where resampling
/// between pixels softens the stars a little, and the measurement is not
/// good to much better than this anyway.
const WHOLE_PIXEL_TOLERANCE: f64 = 0.25;

/// `data` moved so that it lines up with the reference it was measured
/// against: `out(x, y) = data(x + dx, y + dy)`, and `fill` where that
/// falls outside the plane. Whole-pixel shifts copy; others interpolate
/// between the four neighbours.
pub fn shift(data: &[f64], width: usize, height: usize, dx: f64, dy: f64, fill: f64) -> Vec<f64> {
    debug_assert_eq!(data.len(), width * height);
    if width == 0 || height == 0 {
        return data.to_vec();
    }
    let whole = |v: f64| (v - v.round()).abs() < WHOLE_PIXEL_TOLERANCE;
    let at = |x: i64, y: i64| {
        if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
            fill
        } else {
            data[y as usize * width + x as usize]
        }
    };
    let mut out = vec![fill; data.len()];

    if whole(dx) && whole(dy) {
        let (ix, iy) = (dx.round() as i64, dy.round() as i64);
        if ix == 0 && iy == 0 {
            return data.to_vec();
        }
        // The columns of the output that have a source column
        let from_x = (-ix).clamp(0, width as i64) as usize;
        let to_x = (width as i64 - ix).clamp(0, width as i64) as usize;
        for y in 0..height {
            let sy = y as i64 + iy;
            if sy < 0 || sy >= height as i64 || from_x >= to_x {
                continue;
            }
            let source = &data[sy as usize * width..][..width];
            out[y * width + from_x..y * width + to_x].copy_from_slice(
                &source[(from_x as i64 + ix) as usize..(to_x as i64 + ix) as usize],
            );
        }
        return out;
    }

    let (fx, fy) = (dx.floor(), dy.floor());
    let (tx, ty) = (dx - fx, dy - fy);
    let (ix, iy) = (fx as i64, fy as i64);
    for y in 0..height {
        let sy = y as i64 + iy;
        let row = &mut out[y * width..(y + 1) * width];
        for (x, cell) in row.iter_mut().enumerate() {
            let sx = x as i64 + ix;
            let upper = at(sx, sy) * (1.0 - tx) + at(sx + 1, sy) * tx;
            let lower = at(sx, sy + 1) * (1.0 - tx) + at(sx + 1, sy + 1) * tx;
            *cell = upper * (1.0 - ty) + lower * ty;
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Deterministic noise in -0.5..0.5.
    fn noise(seed: u64) -> impl FnMut() -> f64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        }
    }

    /// A field of Gaussian stars on a noisy sky. The stars sit at
    /// positions fixed by `layout`, displaced by `(dx, dy)`; `seed` sets
    /// the noise, so two fields of one layout differ as two exposures do.
    pub(crate) fn star_field(
        width: usize,
        height: usize,
        layout: u64,
        seed: u64,
        (dx, dy): (f64, f64),
        stars: usize,
    ) -> Vec<f64> {
        let mut place = noise(layout);
        let mut jitter = noise(seed ^ 0xABCD_EF01);
        let mut data: Vec<f64> = (0..width * height)
            .map(|_| 0.05 + 0.004 * jitter())
            .collect();
        for star in 0..=stars {
            // The last one is a bright star in the middle, to follow
            let (cx, cy, amplitude, sigma) = if star == stars {
                (width as f64 / 2.0 + dx, height as f64 / 2.0 + dy, 0.9, 1.5)
            } else {
                (
                    (place() + 0.5) * width as f64 + dx,
                    (place() + 0.5) * height as f64 + dy,
                    0.2 + 0.6 * (place() + 0.5),
                    1.2 + 0.6 * (place() + 0.5),
                )
            };
            let reach = (4.0 * sigma).ceil() as i64;
            for y in (cy as i64 - reach).max(0)..=(cy as i64 + reach).min(height as i64 - 1) {
                for x in (cx as i64 - reach).max(0)..=(cx as i64 + reach).min(width as i64 - 1) {
                    let r2 = (x as f64 - cx).powi(2) + (y as f64 - cy).powi(2);
                    data[y as usize * width + x as usize] +=
                        amplitude * (-r2 / (2.0 * sigma * sigma)).exp();
                }
            }
        }
        data
    }

    /// Brightness-weighted centre of what stands above the sky within
    /// `radius` of the middle of the plane. Every [`star_field`] has a
    /// bright star there (displaced as the field is), so this follows
    /// that star.
    pub(crate) fn centroid(data: &[f64], width: usize, radius: usize) -> (f64, f64) {
        let height = data.len() / width;
        centroid_at(data, width, (width / 2, height / 2), radius)
    }

    /// The same around `(cx, cy)`: for a plane cut out of the field, where
    /// the star is no longer in the middle.
    pub(crate) fn centroid_at(
        data: &[f64],
        width: usize,
        (cx, cy): (usize, usize),
        radius: usize,
    ) -> (f64, f64) {
        let mut sorted = data.to_vec();
        let sky = median(&mut sorted);
        let (mut sum, mut sx, mut sy) = (0.0, 0.0, 0.0);
        for y in cy - radius..=cy + radius {
            for x in cx - radius..=cx + radius {
                let w = (data[y * width + x] - sky - 0.03).max(0.0);
                sum += w;
                sx += w * x as f64;
                sy += w * y as f64;
            }
        }
        (sx / sum, sy / sum)
    }

    const W: usize = 240;
    const H: usize = 200;

    #[test]
    fn a_shifted_star_field_is_measured() {
        let reference = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        for shift in [(3.0, -2.0), (-5.0, 4.0), (0.0, 0.0), (11.0, 9.0)] {
            let other = star_field(W, H, 7, 2, shift, 60);
            let (dx, dy) = measure_shift(&reference, &other, W, H).expect("stars in common");
            assert!(
                (dx - shift.0).abs() < 0.2 && (dy - shift.1).abs() < 0.2,
                "{shift:?} measured as ({dx:.2}, {dy:.2})"
            );
        }
    }

    #[test]
    fn a_shift_between_pixels_is_measured() {
        let reference = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        let other = star_field(W, H, 7, 2, (1.5, -0.5), 60);
        let (dx, dy) = measure_shift(&reference, &other, W, H).unwrap();
        assert!((dx - 1.5).abs() < 0.25, "dx {dx:.2}");
        assert!((dy + 0.5).abs() < 0.25, "dy {dy:.2}");
    }

    #[test]
    fn channels_of_unequal_strength_still_line_up() {
        // As H against O: the same stars, a third as bright, noisier sky
        let reference = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        let mut faint = star_field(W, H, 7, 2, (2.0, 1.0), 60);
        let mut extra = noise(99);
        for v in &mut faint {
            *v = 0.05 + (*v - 0.05) * 0.3 + 0.004 * extra();
        }
        let (dx, dy) = measure_shift(&reference, &faint, W, H).unwrap();
        assert!(
            (dx - 2.0).abs() < 0.2 && (dy - 1.0).abs() < 0.2,
            "({dx:.2}, {dy:.2})"
        );
    }

    /// The two measures of how clear the peak is, over many fields: the
    /// thresholds sit in a wide gap.
    #[test]
    fn peak_clarity_separates_the_cases() {
        let reference = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        let clarity = |other: &[f64]| {
            let found = correlate(&reference, other, W, H, (0, 0), FINE_RANGE).unwrap();
            (found.peak_sigma, found.peak_ratio)
        };
        let (mut refused, mut accepted) = ((0.0f64, 0.0f64), (f64::INFINITY, f64::INFINITY));
        for n in 0..32u64 {
            // Another part of the sky (moved far enough that the star every
            // field has in the middle is out of reach, so nothing is shared)
            let (sigma, ratio) = clarity(&star_field(W, H, 8 + n, 2, (40.0, 30.0), 60));
            refused = (refused.0.max(sigma), refused.1.max(ratio));
            // The same field, another exposure, moved
            let moved = (n as f64 % 7.0 - 3.0, 2.0);
            let (sigma, ratio) = clarity(&star_field(W, H, 7, 2 + n, moved, 60));
            accepted = (accepted.0.min(sigma), accepted.1.min(ratio));
        }
        assert!(
            refused.0 < MIN_PEAK_SIGMA / 2.0,
            "unrelated sigma {refused:?}"
        );
        assert!(
            refused.1 < MIN_PEAK_RATIO / 1.5,
            "unrelated ratio {refused:?}"
        );
        assert!(
            accepted.0 > MIN_PEAK_SIGMA * 2.0,
            "same-field sigma {accepted:?}"
        );
        assert!(
            accepted.1 > MIN_PEAK_RATIO * 2.0,
            "same-field ratio {accepted:?}"
        );
    }

    #[test]
    fn a_sparse_field_is_still_measured() {
        for stars in [3, 8, 20] {
            let reference = star_field(W, H, 7, 1, (0.0, 0.0), stars);
            let other = star_field(W, H, 7, 2, (2.0, 1.0), stars);
            let (dx, dy) =
                measure_shift(&reference, &other, W, H).unwrap_or_else(|| panic!("{stars} stars"));
            assert!(
                (dx - 2.0).abs() < 0.2 && (dy - 1.0).abs() < 0.2,
                "{stars}: ({dx:.2}, {dy:.2})"
            );
        }
    }

    #[test]
    fn a_measured_transform_is_recorded_only_when_worth_applying() {
        let plane = |shift| ChannelPlane {
            channel: "X".to_string(),
            width: W,
            height: H,
            data: star_field(W, H, 7, 3, shift, 60),
        };
        let reference = plane((0.0, 0.0));
        match measure(&reference, &plane((2.0, 1.0))) {
            Transform::Translate { dx, dy } => {
                assert!(
                    (dx - 2.0).abs() < 0.2 && (dy - 1.0).abs() < 0.2,
                    "({dx}, {dy})"
                );
                // To a hundredth of a pixel
                assert_eq!(dx, (dx * 100.0).round() / 100.0);
            }
            other => panic!("{other:?}"),
        }
        // Already in place: nothing to do
        assert_eq!(measure(&reference, &reference), Transform::Identity);
        // Nothing to go by, or another size: left alone
        let mut flat = plane((0.0, 0.0));
        flat.data.fill(0.2);
        assert_eq!(measure(&reference, &flat), Transform::Identity);
        let small = ChannelPlane {
            channel: "X".to_string(),
            width: W / 2,
            height: H,
            data: vec![0.1; W / 2 * H],
        };
        assert_eq!(measure(&reference, &small), Transform::Identity);

        let mut moved = plane((2.0, 1.0));
        let before = moved.clone();
        apply(&mut moved, Transform::Identity);
        assert_eq!(moved, before);
        apply(&mut moved, Transform::Translate { dx: 2.0, dy: 1.0 });
        let (a, b) = (centroid(&reference.data, W, 8), centroid(&moved.data, W, 8));
        assert!(
            (a.0 - b.0).abs() < 0.3 && (a.1 - b.1).abs() < 0.3,
            "{a:?} {b:?}"
        );
    }

    #[test]
    fn noise_alone_gives_nothing() {
        let mut a = noise(1);
        let mut b = noise(2);
        let reference: Vec<f64> = (0..W * H).map(|_| 0.05 + 0.01 * a()).collect();
        let other: Vec<f64> = (0..W * H).map(|_| 0.05 + 0.01 * b()).collect();
        assert_eq!(measure_shift(&reference, &other, W, H), None);
        // Stars in one plane and none in the other: nothing in common
        let field = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        assert_eq!(measure_shift(&field, &other, W, H), None);
        assert_eq!(measure_shift(&other, &field, W, H), None);
    }

    #[test]
    fn different_fields_and_far_shifts_give_nothing() {
        let reference = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        // Another part of the sky altogether
        let elsewhere = star_field(W, H, 8, 2, (0.0, 0.0), 60);
        assert_eq!(measure_shift(&reference, &elsewhere, W, H), None);
        // The same stars, further off than the fine pass reaches, on
        // planes too small for the coarse one
        let far = star_field(W, H, 7, 2, (25.0, 0.0), 60);
        assert_eq!(measure_shift(&reference, &far, W, H), None);
        let edge = star_field(W, H, 7, 2, (16.0, 0.0), 60);
        assert_eq!(measure_shift(&reference, &edge, W, H), None);
    }

    /// Planes large enough for the coarse pass.
    const BW: usize = 720;
    const BH: usize = 600;

    #[test]
    fn stacks_built_on_different_frames_are_brought_together() {
        let reference = star_field(BW, BH, 7, 1, (0.0, 0.0), 300);
        for shift in [
            (58.0, -10.0),
            (-97.0, 44.0),
            (120.0, 120.0),
            (3.0, -2.0),
            (0.0, 0.0),
        ] {
            let other = star_field(BW, BH, 7, 2, shift, 300);
            let (dx, dy) = measure_shift(&reference, &other, BW, BH)
                .unwrap_or_else(|| panic!("{shift:?} not measured"));
            assert!(
                (dx - shift.0).abs() < 0.2 && (dy - shift.1).abs() < 0.2,
                "{shift:?} measured as ({dx:.2}, {dy:.2})"
            );
        }
        // Between pixels, far off
        let other = star_field(BW, BH, 7, 2, (58.5, -10.5), 300);
        let (dx, dy) = measure_shift(&reference, &other, BW, BH).unwrap();
        assert!(
            (dx - 58.5).abs() < 0.25 && (dy + 10.5).abs() < 0.25,
            "({dx:.2}, {dy:.2})"
        );
    }

    #[test]
    fn what_is_out_of_reach_or_unrelated_is_left_alone_at_any_size() {
        let reference = star_field(BW, BH, 7, 1, (0.0, 0.0), 300);
        // Further than the coarse pass reaches
        let beyond = star_field(BW, BH, 7, 2, (170.0, 0.0), 300);
        assert_eq!(measure_shift(&reference, &beyond, BW, BH), None);
        // Other parts of the sky (moved so the middle star is not shared)
        for layout in 8..24 {
            let elsewhere = star_field(BW, BH, layout, 2, (200.0, 150.0), 300);
            assert_eq!(
                measure_shift(&reference, &elsewhere, BW, BH),
                None,
                "layout {layout}"
            );
        }
        let mut n = noise(5);
        let sky: Vec<f64> = (0..BW * BH).map(|_| 0.05 + 0.01 * n()).collect();
        assert_eq!(measure_shift(&reference, &sky, BW, BH), None);
        assert_eq!(measure_shift(&sky, &reference, BW, BH), None);
    }

    #[test]
    fn a_far_shift_lines_up_and_leaves_sky_where_it_has_no_data() {
        let plane = |seed, shift| ChannelPlane {
            channel: "X".to_string(),
            width: BW,
            height: BH,
            data: star_field(BW, BH, 7, seed, shift, 300),
        };
        let (reference, mut other) = (plane(1, (0.0, 0.0)), plane(2, (58.0, -10.0)));
        let transform = measure(&reference, &other);
        assert!(
            matches!(transform, Transform::Translate { .. }),
            "{transform:?}"
        );
        apply(&mut other, transform);
        let (a, b) = (
            centroid(&reference.data, BW, 8),
            centroid(&other.data, BW, 8),
        );
        assert!(
            (a.0 - b.0).abs() < 0.3 && (a.1 - b.1).abs() < 0.3,
            "{a:?} {b:?}"
        );
        // The 58 columns on the right and 10 rows at the top have no
        // source: flat, at the sky's level
        let strip: Vec<f64> = (0..BH).map(|y| other.data[y * BW + BW - 20]).collect();
        assert!(strip.iter().all(|v| *v == strip[0]), "flat");
        assert!((strip[0] - 0.05).abs() < 0.01, "sky level, {}", strip[0]);
        assert_eq!(other.data[3 * BW + 100], strip[0]);
    }

    #[test]
    fn the_shared_area_is_what_every_moved_plane_covers() {
        let moved = |dx, dy| Transform::Translate { dx, dy };
        let area = |x, y, width, height| {
            Some(Crop {
                x,
                y,
                width,
                height,
            })
        };
        // Nothing moved, or by less than is worth a crop
        assert_eq!(common_area(720, 600, &[Transform::Identity]), None);
        assert_eq!(
            common_area(720, 600, &[Transform::Identity, moved(-1.46, 0.66)]),
            None
        );
        assert_eq!(
            common_area(720, 600, &[moved(3.0, -3.0), moved(-3.0, 3.0)]),
            None
        );
        // Read 58 to the left and 10 further down: nothing for the left
        // 58 columns or the bottom 10 rows
        assert_eq!(
            common_area(720, 600, &[Transform::Identity, moved(-58.0, 10.0)]),
            area(58, 0, 662, 590)
        );
        // A whole-pixel move (to a quarter) loses that many; one between
        // pixels the next whole number
        assert_eq!(
            common_area(720, 600, &[Transform::Identity, moved(-58.08, 9.62)]),
            area(58, 0, 662, 590)
        );
        assert_eq!(
            common_area(720, 600, &[Transform::Identity, moved(-58.4, 0.0)]),
            area(59, 0, 661, 600)
        );
        // Just under four pixels is still the whole frame
        assert_eq!(common_area(720, 600, &[moved(-3.9, 3.02)]), None);
        // Two planes moved opposite ways trim both edges; one edge past
        // the threshold takes the small ones with it
        assert_eq!(
            common_area(720, 600, &[moved(20.0, 0.0), moved(-30.0, 2.0)]),
            area(30, 0, 670, 598)
        );
        assert_eq!(
            common_area(720, 600, &[moved(0.0, -12.5)]),
            area(0, 13, 720, 587)
        );
        // Planes that do not overlap at all share nothing to crop to
        assert_eq!(
            common_area(100, 100, &[moved(60.0, 0.0), moved(-60.0, 0.0)]),
            None
        );
    }

    #[test]
    fn a_plane_is_cut_down_to_an_area_inside_it() {
        // 4 x 3, value = 10 * y + x
        let plane = || ChannelPlane {
            channel: "X".to_string(),
            width: 4,
            height: 3,
            data: (0..12).map(|i| (10 * (i / 4) + i % 4) as f64).collect(),
        };
        let area = |x, y, width, height| Crop {
            x,
            y,
            width,
            height,
        };
        let mut cut = plane();
        crop(&mut cut, area(1, 1, 2, 2)).unwrap();
        assert_eq!((cut.width, cut.height), (2, 2));
        assert_eq!(cut.data, vec![11.0, 12.0, 21.0, 22.0]);
        let mut whole = plane();
        crop(&mut whole, area(0, 0, 4, 3)).unwrap();
        assert_eq!(whole.data, plane().data);
        // An area made for other planes is refused, and the plane kept
        for outside in [area(2, 0, 3, 3), area(0, 2, 4, 2), area(0, 0, 0, 3)] {
            let mut kept = plane();
            assert!(crop(&mut kept, outside).is_err(), "{outside:?}");
            assert_eq!((kept.width, kept.data.len()), (4, 12));
        }
    }

    #[test]
    fn a_far_shift_cropped_leaves_no_band_without_data() {
        let plane = |seed, shift| ChannelPlane {
            channel: "X".to_string(),
            width: BW,
            height: BH,
            data: star_field(BW, BH, 7, seed, shift, 300),
        };
        let (mut reference, mut other) = (plane(1, (0.0, 0.0)), plane(2, (58.0, -10.0)));
        let transform = measure(&reference, &other);
        apply(&mut other, transform);
        let area = common_area(BW, BH, &[Transform::Identity, transform]).expect("worth a crop");
        crop(&mut reference, area).unwrap();
        crop(&mut other, area).unwrap();
        assert_eq!(
            (other.width, other.height),
            (area.width as usize, area.height as usize)
        );
        // No column or row of the moved plane is the flat fill any more
        let (w, h) = (other.width, other.height);
        let flat = |values: Vec<f64>| values.iter().all(|v| *v == values[0]);
        for x in [0, w - 1] {
            assert!(
                !flat((0..h).map(|y| other.data[y * w + x]).collect()),
                "column {x}"
            );
        }
        for y in [0, h - 1] {
            assert!(!flat(other.data[y * w..(y + 1) * w].to_vec()), "row {y}");
        }
        // And the two still coincide, on the star in the middle of the field
        let star = (BW / 2 - area.x as usize, BH / 2 - area.y as usize);
        let (a, b) = (
            centroid_at(&reference.data, w, star, 8),
            centroid_at(&other.data, w, star, 8),
        );
        assert!(
            (a.0 - b.0).abs() < 0.3 && (a.1 - b.1).abs() < 0.3,
            "{a:?} {b:?}"
        );
    }

    #[test]
    fn planes_that_cannot_be_compared_give_nothing() {
        let small = vec![0.1; 40 * 40];
        assert_eq!(measure_shift(&small, &small, 40, 40), None);
        let reference = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        assert_eq!(measure_shift(&reference, &reference[..100], W, H), None);
        // A flat plane has no stars
        let flat = vec![0.2; W * H];
        assert_eq!(measure_shift(&flat, &flat, W, H), None);
    }

    #[test]
    fn a_whole_pixel_shift_copies_and_fills_what_it_uncovers() {
        // 4 x 3, value = 10 * y + x
        let data: Vec<f64> = (0..12).map(|i| (10 * (i / 4) + i % 4) as f64).collect();
        assert_eq!(shift(&data, 4, 3, 0.0, 0.0, 99.0), data);
        // out(x, y) = data(x + 1, y - 1)
        let moved = shift(&data, 4, 3, 1.0, -1.0, 99.0);
        assert_eq!(
            moved,
            vec![99.0, 99.0, 99.0, 99.0, 1.0, 2.0, 3.0, 99.0, 11.0, 12.0, 13.0, 99.0]
        );
        // Near enough to whole is whole: samples are copied, not blended
        assert_eq!(shift(&data, 4, 3, 1.2, -0.9, 99.0), moved);
        // The other way, and further than the plane is wide
        assert_eq!(
            shift(&data, 4, 3, -2.0, 1.0, 99.0),
            vec![99.0, 99.0, 10.0, 11.0, 99.0, 99.0, 20.0, 21.0, 99.0, 99.0, 99.0, 99.0]
        );
        assert_eq!(shift(&data, 4, 3, 9.0, 0.0, 99.0), vec![99.0; 12]);
        assert_eq!(shift(&data, 4, 3, 0.0, -7.0, 99.0), vec![99.0; 12]);
    }

    #[test]
    fn a_shift_between_pixels_interpolates() {
        let data: Vec<f64> = (0..12).map(|i| (10 * (i / 4) + i % 4) as f64).collect();
        let moved = shift(&data, 4, 3, 0.5, 0.0, 99.0);
        assert_eq!(&moved[0..4], &[0.5, 1.5, 2.5, 51.0]);
        let moved = shift(&data, 4, 3, 0.0, 0.5, 99.0);
        assert_eq!(moved[0], 5.0);
        assert_eq!(moved[8], (20.0 + 99.0) / 2.0);
    }

    #[test]
    fn shifting_by_the_measured_amount_lines_the_planes_up() {
        let reference = star_field(W, H, 7, 1, (0.0, 0.0), 60);
        let other = star_field(W, H, 7, 2, (2.0, 1.0), 60);
        let before = (centroid(&reference, W, 8), centroid(&other, W, 8));
        assert!((before.1 .0 - before.0 .0 - 2.0).abs() < 0.3, "{before:?}");
        assert!((before.1 .1 - before.0 .1 - 1.0).abs() < 0.3, "{before:?}");

        let (dx, dy) = measure_shift(&reference, &other, W, H).unwrap();
        let aligned = shift(&other, W, H, dx, dy, 0.05);
        let (a, b) = (centroid(&reference, W, 8), centroid(&aligned, W, 8));
        assert!(
            (a.0 - b.0).abs() < 0.3 && (a.1 - b.1).abs() < 0.3,
            "{a:?} vs {b:?}"
        );
        assert_eq!(
            measure_shift(&reference, &aligned, W, H).map(|(x, y)| (x.round(), y.round())),
            Some((0.0, 0.0))
        );
    }

    #[test]
    fn a_shifted_channel_renders_with_its_stars_on_the_others() {
        use crate::composite::palette::{default_view, Palette};
        use crate::composite::render::render;

        let plane = |channel: &str, seed, shift| ChannelPlane {
            channel: channel.to_string(),
            width: W,
            height: H,
            data: star_field(W, H, 7, seed, shift, 60),
        };
        let channels = ["H".to_string(), "O".to_string()];
        let view = default_view(&channels, Palette::Hoo);
        // HOO: hydrogen is the red of the picture, oxygen its green and blue
        let apart = |planes: Vec<ChannelPlane>| {
            let picture = render(planes, &view).unwrap();
            let (red, green) = (
                centroid(picture.channel(0), W, 8),
                centroid(picture.channel(1), W, 8),
            );
            ((red.0 - green.0).abs(), (red.1 - green.1).abs())
        };

        let (h, mut o) = (plane("H", 1, (0.0, 0.0)), plane("O", 2, (2.0, 1.0)));
        let unaligned = apart(vec![h.clone(), o.clone()]);
        assert!(
            unaligned.0 > 1.5 && unaligned.1 > 0.6,
            "as loaded: {unaligned:?}"
        );

        let transform = measure(&h, &o);
        assert_ne!(transform, Transform::Identity);
        apply(&mut o, transform);
        let aligned = apart(vec![h, o]);
        assert!(aligned.0 < 0.3 && aligned.1 < 0.3, "lined up: {aligned:?}");
    }

    /// A look at real stacks: `ASTRA_COMPOSITE_SAMPLE='H=path,O=path,S=path'`
    /// prints the shift of every channel against the first.
    #[test]
    #[ignore = "needs ASTRA_COMPOSITE_SAMPLE; a manual look at real data"]
    fn real_files() {
        let Ok(spec) = std::env::var("ASTRA_COMPOSITE_SAMPLE") else {
            return;
        };
        let planes: Vec<crate::composite::render::ChannelPlane> = spec
            .split(',')
            .map(|pair| {
                let (channel, path) = pair.split_once('=').expect("CHANNEL=path");
                crate::composite::render::load_plane(std::path::Path::new(path), "L", channel)
                    .unwrap()
            })
            .collect();
        let reference = &planes[0];
        for other in &planes[1..] {
            let started = std::time::Instant::now();
            let (w, h) = (reference.width, reference.height);
            let centre = coarse(&reference.data, &other.data, w, h);
            let found = correlate(
                &reference.data,
                &other.data,
                w,
                h,
                centre.unwrap_or((0, 0)),
                FINE_RANGE,
            );
            println!(
                "{} against {}: coarse {:?}, fine {:?} accepted={:?}, answer {:?} in {:?}",
                other.channel,
                reference.channel,
                centre,
                found,
                found.map(|f| f.accepted()),
                measure_shift(&reference.data, &other.data, w, h),
                started.elapsed()
            );
        }
    }
}
