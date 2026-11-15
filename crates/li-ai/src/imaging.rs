//! Pixel work around the AI models: selection cleanup and region planning, the red-outlined input
//! FLUX.2 Klein's removal LoRA expects, seamless (Poisson) blending of generated patches, Qwen
//! reference sizing and cutout alpha cleanup. Plain `image` buffers in, plain buffers out.

use image::{GrayImage, Luma, Rgb, RgbImage, Rgba, RgbaImage, imageops};
use li_raster::{RgbFrame, RgbaFrame};

/// An integer pixel rectangle `[x0, x1) × [y0, y1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl Rect {
    pub fn width(&self) -> u32 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> u32 {
        self.y1 - self.y0
    }
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    pub fn expand(&self, by: u32, w: u32, h: u32) -> Rect {
        Rect { x0: self.x0.saturating_sub(by), y0: self.y0.saturating_sub(by), x1: (self.x1 + by).min(w), y1: (self.y1 + by).min(h) }
    }
}

/// Bounding box of pixels above `threshold`.
pub fn bbox(mask: &GrayImage, threshold: u8) -> Option<Rect> {
    let (w, h) = mask.dimensions();
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for (x, y, p) in mask.enumerate_pixels() {
        if p[0] > threshold {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    (x1 > x0).then_some(Rect { x0, y0, x1, y1 })
}

/// Removes faint stray pixels (value 1) that are not near a real stroke (value ≥ 2): antialiasing
/// dust from brushes that would otherwise inflate crops.
pub fn clean_selection_mask(mask: &GrayImage) -> GrayImage {
    let (w, h) = mask.dimensions();
    if !mask.pixels().any(|p| p[0] >= 2) {
        return mask.clone();
    }
    let strong = GrayImage::from_fn(w, h, |x, y| Luma([if mask.get_pixel(x, y)[0] >= 2 { 255 } else { 0 }]));
    let near = dilate(&strong, 2);
    GrayImage::from_fn(w, h, |x, y| {
        let v = mask.get_pixel(x, y)[0];
        Luma([if v == 1 && near.get_pixel(x, y)[0] == 0 { 0 } else { v }])
    })
}

/// Square max filter of radius `r` (separable).
pub fn dilate(mask: &GrayImage, r: u32) -> GrayImage {
    let (w, h) = mask.dimensions();
    let r = r as i64;
    let mut tmp = GrayImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let mut m = 0;
            for dx in -r..=r {
                let xx = x as i64 + dx;
                if xx >= 0 && xx < w as i64 {
                    m = m.max(mask.get_pixel(xx as u32, y)[0]);
                }
            }
            tmp.put_pixel(x, y, Luma([m]));
        }
    }
    let mut out = GrayImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let mut m = 0;
            for dy in -r..=r {
                let yy = y as i64 + dy;
                if yy >= 0 && yy < h as i64 {
                    m = m.max(tmp.get_pixel(x, yy as u32)[0]);
                }
            }
            out.put_pixel(x, y, Luma([m]));
        }
    }
    out
}

/// Splits a selection into independent regions at wide empty gaps (≥ `min_gap` px) so distant
/// strokes are repaired one at a time with their own context. At most 8 regions, top-to-bottom,
/// then left-to-right.
pub fn plan_regions(mask: &GrayImage, min_gap: u32) -> Vec<Rect> {
    let Some(b) = bbox(mask, 0) else { return Vec::new() };
    let mut out = Vec::new();
    split(mask, b, min_gap, &mut out);
    out.sort_by_key(|r| (r.y0, r.x0));
    out.truncate(8);
    out
}

fn split(mask: &GrayImage, r: Rect, gap: u32, out: &mut Vec<Rect>) {
    if out.len() >= 8 {
        out.push(r);
        return;
    }
    let col_used: Vec<bool> = (r.x0..r.x1).map(|x| (r.y0..r.y1).any(|y| mask.get_pixel(x, y)[0] > 0)).collect();
    let row_used: Vec<bool> = (r.y0..r.y1).map(|y| (r.x0..r.x1).any(|x| mask.get_pixel(x, y)[0] > 0)).collect();
    let widest = |used: &[bool]| -> Option<(usize, usize)> {
        let (mut best, mut start) = (None::<(usize, usize)>, None);
        for (i, u) in used.iter().enumerate() {
            match (u, start) {
                (false, None) => start = Some(i),
                (true, Some(s)) => {
                    if best.is_none_or(|(a, b)| i - s > b - a) {
                        best = Some((s, i));
                    }
                    start = None;
                }
                _ => {}
            }
        }
        best
    };
    let cg = widest(&col_used).filter(|(a, b)| (b - a) as u32 >= gap);
    let rg = widest(&row_used).filter(|(a, b)| (b - a) as u32 >= gap);
    let pick = match (cg, rg) {
        (Some(c), Some(rw)) => Some(if c.1 - c.0 >= rw.1 - rw.0 { (true, c) } else { (false, rw) }),
        (Some(c), None) => Some((true, c)),
        (None, Some(rw)) => Some((false, rw)),
        _ => None,
    };
    let Some((vertical, (a, b))) = pick else {
        out.push(r);
        return;
    };
    let (ra, rb) = if vertical {
        (Rect { x1: r.x0 + a as u32, ..r }, Rect { x0: r.x0 + b as u32, ..r })
    } else {
        (Rect { y1: r.y0 + a as u32, ..r }, Rect { y0: r.y0 + b as u32, ..r })
    };
    for part in [ra, rb] {
        let sub = shrink_to_content(mask, part);
        if let Some(s) = sub {
            split(mask, s, gap, out);
        }
    }
}

fn shrink_to_content(mask: &GrayImage, r: Rect) -> Option<Rect> {
    let (mut x0, mut y0, mut x1, mut y1) = (r.x1, r.y1, r.x0, r.y0);
    for y in r.y0..r.y1 {
        for x in r.x0..r.x1 {
            if mask.get_pixel(x, y)[0] > 0 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    (x1 > x0).then_some(Rect { x0, y0, x1, y1 })
}

/// The context crop around a removal region: at least 768 px, 2.5× the width and 2× the height
/// of the region, centred and clamped to the image.
pub fn klein_crop_box(w: u32, h: u32, region: Rect) -> Rect {
    let cw = w.min(768.max((region.width() as f32 * 2.5).round() as u32));
    let ch = h.min(768.max((region.height() as f32 * 2.0).round() as u32));
    let cx = (region.x0 + region.x1) as i64;
    let cy = (region.y0 + region.y1) as i64;
    let x = ((cx - cw as i64) / 2).clamp(0, (w - cw) as i64) as u32;
    let y = ((cy - ch as i64) / 2).clamp(0, (h - ch) as i64) as u32;
    Rect { x0: x, y0: y, x1: x + cw, y1: y + ch }
}

/// Scales a crop to the removal model's budget (≈1536² px, ≤2048 edge, multiples of 16) and
/// draws a 3 px red rectangle around the object, which stays visible (the LoRA's input format).
pub fn klein_highlight(crop: &RgbImage, region_in_crop: Rect) -> RgbImage {
    let (cw, ch) = crop.dimensions();
    let scale = 1f64.min((1536.0 * 1536.0 / (cw as f64 * ch as f64)).sqrt()).min(2048.0 / cw.max(ch) as f64);
    let tw = 16.max(((cw as f64 * scale / 16.0).round() * 16.0) as u32);
    let th = 16.max(((ch as f64 * scale / 16.0).round() * 16.0) as u32);
    let mut img = li_raster::resize_rgb8(crop, tw, th, li_raster::Filter::Lanczos3);
    let (sx, sy) = (tw as f64 / cw as f64, th as f64 / ch as f64);
    let l = ((region_in_crop.x0 as f64 * sx).round() as i64 - 3).max(0) as u32;
    let t = ((region_in_crop.y0 as f64 * sy).round() as i64 - 3).max(0) as u32;
    let r = ((region_in_crop.x1 as f64 * sx).round() as u32 + 3).min(tw - 1);
    let b = ((region_in_crop.y1 as f64 * sy).round() as u32 + 3).min(th - 1);
    let red = Rgb([255, 0, 0]);
    for k in 0..3u32 {
        for x in l..=r {
            for y in [t.saturating_add(k).min(b), b.saturating_sub(k).max(t)] {
                img.put_pixel(x, y, red);
            }
        }
        for y in t..=b {
            for x in [l.saturating_add(k).min(r), r.saturating_sub(k).max(l)] {
                img.put_pixel(x, y, red);
            }
        }
    }
    img
}

/// Seamless cloning: keeps the generated patch's gradients inside the selection while matching
/// the original at the selection's edge, so the repair has no visible seam or colour shift.
/// Solves Laplace's equation for the correction `c = blended − generated` (membrane
/// interpolation) with a coarse-to-fine Gauss–Seidel solver. Pixels outside the selection are
/// returned untouched.
pub fn poisson_blend(original: &RgbImage, generated: &RgbImage, mask: &GrayImage) -> RgbImage {
    poisson_blend_frame(&RgbFrame::from_rgb8(original), &RgbFrame::from_rgb8(generated), mask).to_rgb8()
}

/// [`poisson_blend`] on normalized frames: the boundary is matched against the unquantized
/// original (a 16-bit or float document), and the result is not rounded.
pub fn poisson_blend_frame(original: &RgbFrame, generated: &RgbFrame, mask: &GrayImage) -> RgbFrame {
    let (w, h) = (original.width as u32, original.height as u32);
    assert_eq!(generated.dimensions(), original.dimensions());
    assert_eq!(mask.dimensions(), (w, h));
    let inside = |x: u32, y: u32| mask.get_pixel(x, y)[0] > 0;
    let Some(b) = bbox(mask, 0) else { return original.clone() };
    if b.width() < 4 || b.height() < 4 {
        return RgbFrame::from_fn(original.width, original.height, |x, y| if inside(x as u32, y as u32) { generated.get(x, y) } else { original.get(x, y) });
    }
    // Work in the bbox grown by the 3 px ring the boundary values are taken from.
    let r = b.expand(3, w, h);
    let (rw, rh) = (r.width() as usize, r.height() as usize);
    let n = rw * rh;
    // Selected pixels on the document edge stay unknown too: the solver treats the edge as
    // Neumann, so the removed object's own pixels there never become boundary values.
    let unknown: Vec<bool> = (0..n).map(|i| inside(r.x0 + (i % rw) as u32, r.y0 + (i / rw) as u32)).collect();
    // Boundary values: original − generated outside the selection. Unknown cells start at zero,
    // which a selection with no known cell at all keeps.
    let raw: Vec<[f32; 3]> = (0..n)
        .map(|i| {
            if unknown[i] {
                return [0.0; 3];
            }
            let (gx, gy) = (r.x0 as usize + i % rw, r.y0 as usize + i / rw);
            let (o, g) = (original.get(gx, gy), generated.get(gx, gy));
            [o[0] - g[0], o[1] - g[1], o[2] - g[2]]
        })
        .collect();
    // A single dark speck or antialiased edge pixel next to the selection would tint the whole
    // fill, so each boundary pixel takes the median over the 1-3 px ring in its 5x5 neighbourhood.
    let dist = distance_to(&unknown, rw, rh, 4);
    let mut boundary = raw.clone();
    let mut window: [Vec<f32>; 3] = Default::default();
    for i in (0..n).filter(|&i| dist[i] == 1) {
        let (x, y) = (i % rw, i / rw);
        window.iter_mut().for_each(Vec::clear);
        for yy in y.saturating_sub(2)..(y + 3).min(rh) {
            for xx in x.saturating_sub(2)..(x + 3).min(rw) {
                let j = yy * rw + xx;
                if (1..=3).contains(&dist[j]) {
                    (0..3).for_each(|k| window[k].push(raw[j][k]));
                }
            }
        }
        for k in 0..3 {
            let mid = window[k].len() / 2;
            boundary[i][k] = *window[k].select_nth_unstable_by(mid, f32::total_cmp).1;
        }
    }
    let field = solve_membrane(rw, rh, &unknown, &boundary);
    let mut out = original.clone();
    for y in 0..rh {
        for x in 0..rw {
            let i = y * rw + x;
            let (gx, gy) = (r.x0 as usize + x, r.y0 as usize + y);
            if !inside(gx as u32, gy as u32) {
                continue;
            }
            let g = generated.get(gx, gy);
            out.set(gx, gy, [0, 1, 2].map(|k| (g[k] + field[i][k]).clamp(0.0, 1.0)));
        }
    }
    out
}

/// Harmonic interpolation of `boundary` into the `unknown` cells (4-neighbour Laplacian = 0).
fn solve_membrane(w: usize, h: usize, unknown: &[bool], boundary: &[[f32; 3]]) -> Vec<[f32; 3]> {
    // Coarse initial guess: solve at half resolution first when the region is large.
    let mut x = boundary.to_vec();
    if w > 32 && h > 32 {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let mut cu = vec![false; cw * ch];
        let mut cb = vec![[0f32; 3]; cw * ch];
        let mut cnt = vec![0f32; cw * ch];
        for y in 0..h {
            for xx in 0..w {
                let ci = (y / 2) * cw + xx / 2;
                let i = y * w + xx;
                if unknown[i] {
                    cu[ci] = true;
                } else {
                    for k in 0..3 {
                        cb[ci][k] += boundary[i][k];
                    }
                    cnt[ci] += 1.0;
                }
            }
        }
        for i in 0..cw * ch {
            if cnt[i] > 0.0 {
                for k in 0..3 {
                    cb[i][k] /= cnt[i];
                }
                // Any known fine cell makes the coarse cell known; otherwise the one-pixel ring
                // around a boxy selection vanishes at the first coarse level and the correction
                // never reaches the middle.
                cu[i] = false;
            }
        }
        let coarse = solve_membrane(cw, ch, &cu, &cb);
        for y in 0..h {
            for xx in 0..w {
                let i = y * w + xx;
                if unknown[i] {
                    x[i] = coarse[(y / 2) * cw + xx / 2];
                }
            }
        }
    }
    let iterations = 40 + (w.max(h) as f32).log2() as usize * 10;
    let omega = 1.8f32;
    for _ in 0..iterations {
        for y in 0..h {
            for xx in 0..w {
                let i = y * w + xx;
                if !unknown[i] {
                    continue;
                }
                let mut sum = [0f32; 3];
                let mut c = 0f32;
                for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                    let (nx, ny) = (xx as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    for k in 0..3 {
                        sum[k] += x[j][k];
                    }
                    c += 1.0;
                }
                if c > 0.0 {
                    for k in 0..3 {
                        let gs = sum[k] / c;
                        x[i][k] += omega * (gs - x[i][k]);
                    }
                }
            }
        }
    }
    x
}

/// Chessboard distance from each pixel to the nearest `inside` pixel (0 inside), saturating at
/// `limit`.
fn distance_to(inside: &[bool], w: usize, h: usize, limit: u32) -> Vec<u32> {
    let mut d: Vec<u32> = inside.iter().map(|&i| if i { 0 } else { limit }).collect();
    chamfer(&mut d, None, w, h);
    d
}

/// Two-pass chessboard distance transform of `d` (0 on seeds, the limit elsewhere). With `label`,
/// each pixel also takes the label of the seed it is nearest to.
fn chamfer(d: &mut [u32], mut label: Option<&mut [u32]>, w: usize, h: usize) {
    let mut relax = |x: usize, y: usize, offsets: [(isize, isize); 4]| {
        let i = y * w + x;
        for (dx, dy) in offsets {
            let (nx, ny) = (x as isize + dx, y as isize + dy);
            if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                continue;
            }
            let j = ny as usize * w + nx as usize;
            if d[j].saturating_add(1) < d[i] {
                d[i] = d[j] + 1;
                if let Some(l) = label.as_deref_mut() {
                    l[i] = l[j];
                }
            }
        }
    };
    for y in 0..h {
        for x in 0..w {
            relax(x, y, [(-1, 0), (-1, -1), (0, -1), (1, -1)]);
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            relax(x, y, [(1, 0), (1, 1), (0, 1), (-1, 1)]);
        }
    }
}

/// 8-connected components of the selected pixels inside `b`: a label per pixel of `b` (row-major,
/// 0 for unselected) and each label's bounds (label `n` at index `n - 1`).
fn label_components(mask: &GrayImage, b: Rect) -> (Vec<u32>, Vec<Rect>) {
    let (bw, bh) = (b.width() as usize, b.height() as usize);
    let selected = |i: usize| mask.get_pixel(b.x0 + (i % bw) as u32, b.y0 + (i / bw) as u32)[0] > 0;
    let mut labels = vec![0u32; bw * bh];
    let mut bounds = Vec::new();
    let mut stack = Vec::new();
    for start in 0..bw * bh {
        if labels[start] != 0 || !selected(start) {
            continue;
        }
        bounds.push(Rect { x0: u32::MAX, y0: u32::MAX, x1: 0, y1: 0 });
        let id = bounds.len() as u32;
        let r = bounds.last_mut().expect("just pushed");
        labels[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % bw, i / bw);
            *r = Rect { x0: r.x0.min(x as u32), y0: r.y0.min(y as u32), x1: r.x1.max(x as u32 + 1), y1: r.y1.max(y as u32 + 1) };
            for ny in y.saturating_sub(1)..(y + 2).min(bh) {
                for nx in x.saturating_sub(1)..(x + 2).min(bw) {
                    let j = ny * bw + nx;
                    if labels[j] == 0 && selected(j) {
                        labels[j] = id;
                        stack.push(j);
                    }
                }
            }
        }
    }
    (labels, bounds)
}

/// Luma of encoded RGB (Rec. 709 weights).
fn luma(p: [f32; 3]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

/// The default removal margin: 0.4 % of the image's long side, at least 6 px.
pub fn auto_margin(long_side: u32) -> u32 {
    6.max((long_side as f32 * 0.004).round() as u32)
}

/// Grows a cleaned removal mask so its edge lands on clean surface instead of the object's rim or
/// its cast shadow. With `include_shadow` it first grows into connected pixels darker than the lit
/// surface 30-60 px outside the margin, at most 15 % of the long side of the object (connected
/// part of the selection) it starts from, then adds `margin` px all round. Grown pixels are fully
/// selected.
pub fn grow_removal_mask(image: &RgbFrame, mask: &GrayImage, margin: u32, include_shadow: bool) -> GrayImage {
    // Encoded-luma ratio below which a pixel counts as shadow (about 0.5 in linear light).
    const SHADOW_RATIO: f32 = 0.75;
    const RING: (u32, u32) = (30, 60);
    const LOCAL_RADIUS: usize = 45;
    let (w, h) = mask.dimensions();
    let Some(b) = bbox(mask, 0) else { return mask.clone() };
    if margin == 0 && !include_shadow {
        return mask.clone();
    }
    // Each object's cap comes from its own size, so two small objects far apart don't each get
    // a cap sized to the span between them.
    let (labels, objects) = if include_shadow { label_components(mask, b) } else { (Vec::new(), Vec::new()) };
    let caps: Vec<u32> = std::iter::once(0).chain(objects.iter().map(|o| (o.width().max(o.height()) as f32 * 0.15).ceil() as u32)).collect();
    let cap = caps.iter().copied().max().unwrap_or(0);
    let reach = (margin + cap + margin).max(margin + RING.1) + 2;
    let win = b.expand(reach, w, h);
    let (ww, wh) = (win.width() as usize, win.height() as usize);
    let at = |i: usize| (win.x0 + (i % ww) as u32, win.y0 + (i / ww) as u32);
    let selected: Vec<bool> = (0..ww * wh).map(at).map(|(x, y)| mask.get_pixel(x, y)[0] > 0).collect();
    let mut d0: Vec<u32> = selected.iter().map(|&s| if s { 0 } else { reach }).collect();
    // The object each pixel is nearest to.
    let mut owner: Vec<u32> = if include_shadow {
        (0..ww * wh)
            .map(at)
            .map(|(x, y)| if (b.x0..b.x1).contains(&x) && (b.y0..b.y1).contains(&y) { labels[((y - b.y0) * b.width() + x - b.x0) as usize] } else { 0 })
            .collect()
    } else {
        Vec::new()
    };
    chamfer(&mut d0, include_shadow.then_some(owner.as_mut_slice()), ww, wh);
    let mut grown: Vec<bool> = d0.iter().map(|&d| d <= margin).collect();
    if include_shadow {
        let lum = li_raster::GrayFrame::from_fn(ww, wh, |x, y| luma(image.get(win.x0 as usize + x, win.y0 as usize + y))).gaussian(1.5);
        let ring: Vec<usize> = (0..ww * wh).filter(|&i| (margin + RING.0..=margin + RING.1).contains(&d0[i])).collect();
        let mut ring_lum: Vec<f32> = ring.iter().map(|&i| lum.data[i]).collect();
        ring_lum.sort_by(f32::total_cmp);
        if let Some(&median) = ring_lum.get(ring_lum.len() / 2) {
            // The lit surface is the brighter half of the ring; a shadow reaching into it falls
            // in the darker half.
            let lit = |i: usize| (margin + RING.0..=margin + RING.1).contains(&d0[i]) && lum.data[i] >= median;
            let lit_mean = ring.iter().filter(|&&i| lit(i)).map(|&i| lum.data[i] as f64).sum::<f64>() / ring.iter().filter(|&&i| lit(i)).count().max(1) as f64;
            let sums = Integral::new(ww, wh, |i| if lit(i) { (lum.data[i] as f64, 1.0) } else { (0.0, 0.0) });
            let lit_level = |i: usize| {
                let (sum, n) = sums.window(i % ww, i / ww, LOCAL_RADIUS);
                if n > 0.0 { sum / n } else { lit_mean }
            };
            let mut queue: std::collections::VecDeque<usize> = (0..ww * wh).filter(|&i| grown[i]).collect();
            while let Some(i) = queue.pop_front() {
                let (x, y) = (i % ww, i / ww);
                for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                    if nx >= ww || ny >= wh {
                        continue;
                    }
                    let j = ny * ww + nx;
                    if !grown[j] && d0[j] <= margin + caps[owner[j] as usize] && (lum.data[j] as f64) < SHADOW_RATIO as f64 * lit_level(j) {
                        grown[j] = true;
                        queue.push_back(j);
                    }
                }
            }
        }
        // The margin goes round the shadow too, past its soft penumbra.
        let core: Vec<bool> = (0..ww * wh).map(|i| selected[i] || (grown[i] && d0[i] > margin)).collect();
        let d1 = distance_to(&core, ww, wh, margin + 1);
        grown = d1.iter().map(|&d| d <= margin).collect();
    }
    let mut out = mask.clone();
    for (i, &g) in grown.iter().enumerate() {
        let (x, y) = at(i);
        // Without a margin the selection keeps its own soft edge.
        if g && !(margin == 0 && selected[i]) {
            out.put_pixel(x, y, Luma([255]));
        }
    }
    out
}

/// Robust standard deviation (scaled median absolute value) of zero-mean samples.
fn robust_sigma(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.iter_mut().for_each(|x| *x = x.abs());
    let mid = v.len() / 2;
    1.4826 * *v.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// Restores the grain a fill generated below native resolution lost. The high frequencies (the
/// image minus its σ = 1 Gaussian) are measured per channel in a 4-32 px ring outside the
/// selection and inside the fill, and the missing part is added as Gaussian grain seeded by
/// `seed`, with the ring's correlation between channels.
pub fn restore_grain(fill: &mut RgbFrame, mask: &GrayImage, seed: u64) {
    use rand::{Rng, SeedableRng};
    const MIN_SAMPLES: usize = 64;
    let (w, h) = mask.dimensions();
    let Some(b) = bbox(mask, 0) else { return };
    let win = b.expand(33, w, h);
    let (ww, wh) = (win.width() as usize, win.height() as usize);
    let (ox, oy) = (win.x0 as usize, win.y0 as usize);
    let sub = fill.crop(ox, oy, ww, wh);
    let high_pass = |f: &RgbFrame| f.zip_map(&f.gaussian(1.0), |a, b| [a[0] - b[0], a[1] - b[1], a[2] - b[2]]);
    let hp = high_pass(&sub);
    let selected: Vec<bool> = (0..ww * wh).map(|i| mask.get_pixel(win.x0 + (i % ww) as u32, win.y0 + (i / ww) as u32)[0] > 0).collect();
    let outside: Vec<bool> = selected.iter().map(|s| !s).collect();
    let (d_out, d_in) = (distance_to(&selected, ww, wh, 33), distance_to(&outside, ww, wh, 3));
    let ring: Vec<usize> = (0..ww * wh).filter(|&i| (4..=32).contains(&d_out[i])).collect();
    let interior: Vec<usize> = (0..ww * wh).filter(|&i| d_in[i] >= 3).collect();
    if ring.len() < MIN_SAMPLES || interior.len() < MIN_SAMPLES {
        return;
    }
    let sigma = |f: &RgbFrame, at: &[usize], k: usize| robust_sigma(at.iter().map(|&i| f.data[i][k]).collect());
    let missing: [f32; 3] = std::array::from_fn(|k| (sigma(&hp, &ring, k).powi(2) - sigma(&hp, &interior, k).powi(2)).max(0.0).sqrt());
    if missing.iter().all(|&m| m == 0.0) {
        return;
    }
    let correlation = {
        let corr = |a: usize, c: usize| {
            let (mut ab, mut aa, mut cc) = (0f64, 0f64, 0f64);
            for &i in &ring {
                let (x, y) = (hp.data[i][a] as f64, hp.data[i][c] as f64);
                ab += x * y;
                aa += x * x;
                cc += y * y;
            }
            if aa > 0.0 && cc > 0.0 { ab / (aa * cc).sqrt() } else { 0.0 }
        };
        (((corr(0, 1) + corr(1, 2) + corr(0, 2)) / 3.0).clamp(0.0, 1.0)) as f32
    };
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let mut normal = move || {
        let (u, v) = (1.0 - rng.random::<f32>(), rng.random::<f32>());
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
    };
    let (shared, own) = (correlation.sqrt(), (1.0 - correlation).sqrt());
    let noise = RgbFrame::from_vec(
        ww,
        wh,
        (0..ww * wh)
            .map(|_| {
                let z = normal();
                [own * normal() + shared * z, own * normal() + shared * z, own * normal() + shared * z]
            })
            .collect(),
    )
    .expect("one sample per pixel");
    // Scale by the noise's own measured high-pass level, so the added grain matches what the
    // ring measurement sees whatever the filter's gain.
    let noise_hp = high_pass(&noise);
    let gain: [f32; 3] = std::array::from_fn(|k| missing[k] / sigma(&noise_hp, &interior, k).max(1e-6));
    for (i, &s) in selected.iter().enumerate() {
        if s {
            let (x, y) = (ox + i % ww, oy + i / ww);
            let p = fill.get(x, y);
            let n = noise.data[i];
            fill.set(x, y, std::array::from_fn(|k| (p[k] + gain[k] * n[k]).clamp(0.0, 1.0)));
        }
    }
}

/// How well a blended fill sits in its surroundings; lower is better.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CandidateScore {
    /// Mean step across the selection edge beyond the surface's own step there, in 8-bit levels.
    pub seam: f32,
    /// Luma difference between the fill and the 16 px ring around it, in 8-bit levels.
    pub luminance: f32,
    /// Correlation (0-1) of the fill's fine structure with the removed object's: a ghost.
    pub ghost: f32,
    pub total: f32,
}

/// Scores a blended removal candidate against the original it replaces (both the same size as
/// `mask`). Seam and luminance are measured over `mask`, the repaired selection; the ghost only
/// over `object`, the selection before it was grown, because the grown margin and shadow keep the
/// surface's own texture, which a good fill continues.
pub fn score_candidate(original: &RgbFrame, blended: &RgbFrame, mask: &GrayImage, object: &GrayImage) -> CandidateScore {
    let (w, h) = mask.dimensions();
    let Some(b) = bbox(mask, 0) else { return CandidateScore { seam: 0.0, luminance: 0.0, ghost: 0.0, total: 0.0 } };
    let win = b.expand(17, w, h);
    let (ww, wh) = (win.width() as usize, win.height() as usize);
    let (ox, oy) = (win.x0 as usize, win.y0 as usize);
    let (o, f) = (original.crop(ox, oy, ww, wh), blended.crop(ox, oy, ww, wh));
    let selected: Vec<bool> = (0..ww * wh).map(|i| mask.get_pixel(win.x0 + (i % ww) as u32, win.y0 + (i / ww) as u32)[0] > 0).collect();
    let step = |a: [f32; 3], c: [f32; 3]| (0..3).map(|k| (a[k] - c[k]).abs()).sum::<f32>() / 3.0;
    let (mut seam, mut pairs) = (0f32, 0usize);
    for (i, _) in selected.iter().enumerate().filter(|(_, s)| **s) {
        let (x, y) = ((i % ww) as isize, (i / ww) as isize);
        for (dx, dy) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
            let out = |n: isize| {
                let (qx, qy) = (x + n * dx, y + n * dy);
                (qx >= 0 && qy >= 0 && qx < ww as isize && qy < wh as isize && !selected[qy as usize * ww + qx as usize])
                    .then(|| o.get(qx as usize, qy as usize))
            };
            if let Some(q) = out(1) {
                let own = out(2).map_or(0.0, |q2| step(q, q2));
                seam += (step(f.data[i], q) - own).max(0.0);
                pairs += 1;
            }
        }
    }
    let d_out = distance_to(&selected, ww, wh, 17);
    let mean = |frame: &RgbFrame, keep: &dyn Fn(usize) -> bool| {
        let (sum, n) = (0..ww * wh).filter(|&i| keep(i)).fold((0f64, 0usize), |(s, n), i| (s + luma(frame.data[i]) as f64, n + 1));
        (sum / n.max(1) as f64) as f32
    };
    let luminance = (mean(&f, &|i| selected[i]) - mean(&o, &|i| !selected[i] && d_out[i] <= 16)).abs() * 255.0;
    let fine = |frame: &RgbFrame| {
        let l = li_raster::GrayFrame::from_fn(ww, wh, |x, y| luma(frame.get(x, y)));
        l.zip_map(&l.gaussian(2.0), |a, b| (a - b) as f64)
    };
    let (fo, ff) = (fine(&o), fine(&f));
    let (mut ab, mut aa, mut cc) = (0f64, 0f64, 0f64);
    let removed = |i: usize| object.get_pixel(win.x0 + (i % ww) as u32, win.y0 + (i / ww) as u32)[0] > 0;
    for i in (0..ww * wh).filter(|&i| removed(i)) {
        ab += fo.data[i] * ff.data[i];
        aa += fo.data[i] * fo.data[i];
        cc += ff.data[i] * ff.data[i];
    }
    let ghost = if aa > 0.0 && cc > 0.0 { (ab / (aa * cc).sqrt()).max(0.0) as f32 } else { 0.0 };
    let seam = seam / pairs.max(1) as f32 * 255.0;
    // Weights put a 0.5 ghost correlation on a par with a 10-level seam or a 20-level cast.
    CandidateScore { seam, luminance, ghost, total: seam + 0.5 * luminance + 20.0 * ghost }
}

/// Summed-area table of `(value, weight)` pairs for constant-time window sums.
struct Integral {
    w: usize,
    h: usize,
    t: Vec<(f64, f64)>,
}

impl Integral {
    fn new(w: usize, h: usize, f: impl Fn(usize) -> (f64, f64)) -> Self {
        let mut t = vec![(0.0, 0.0); (w + 1) * (h + 1)];
        for y in 0..h {
            let mut row = (0.0, 0.0);
            for x in 0..w {
                let v = f(y * w + x);
                row = (row.0 + v.0, row.1 + v.1);
                let up = t[y * (w + 1) + x + 1];
                t[(y + 1) * (w + 1) + x + 1] = (up.0 + row.0, up.1 + row.1);
            }
        }
        Integral { w, h, t }
    }

    /// Sums over the square of radius `r` around `(x, y)`, clipped to the grid.
    fn window(&self, x: usize, y: usize, r: usize) -> (f64, f64) {
        let (x0, y0, x1, y1) = (x.saturating_sub(r), y.saturating_sub(r), (x + r + 1).min(self.w), (y + r + 1).min(self.h));
        let at = |x: usize, y: usize| self.t[y * (self.w + 1) + x];
        let (a, b, c, d) = (at(x1, y1), at(x0, y1), at(x1, y0), at(x0, y0));
        (a.0 - b.0 - c.0 + d.0, a.1 - b.1 - c.1 + d.1)
    }
}

/// Size for a reference image: at most 4 MP and 4096 px, aligned to 32.
pub fn qwen_canvas_size(w: u32, h: u32) -> (u32, u32) {
    let (wf, hf) = (w as f64, h as f64);
    let scale = 1f64.min((4194304.0 / (wf * hf)).sqrt()).min(4096.0 / wf.max(hf));
    let bound = |v: f64| 32u32.max(((v * scale) as u32) / 32 * 32);
    let (bw, bh) = (bound(wf), bound(hf));
    let fit = (bw as f64 / wf).min(bh as f64 / hf);
    let al = |v: f64, b: u32| b.min(32u32.max(((v * fit / 32.0).round() as u32) * 32));
    (al(wf, bw), al(hf, bh))
}

/// Snaps a generation canvas to the model's grid, within 256..=4096 per edge.
pub fn snap_size(w: u32, h: u32, grid: u32) -> (u32, u32) {
    let s = |v: u32| (((v.clamp(256, 4096) + grid / 2) / grid) * grid).clamp(256, 4096);
    (s(w), s(h))
}

/// Composite an RGBA result over white (opaque outputs whose invisible pixels may hold junk).
pub fn over_white(img: &RgbaImage) -> RgbaImage {
    RgbaImage::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y);
        let a = if p[3] >= 254 { 255 } else { p[3] } as f32 / 255.0;
        let c = |k: usize| (p[k] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
        Rgba([c(0), c(1), c(2), 255])
    })
}

/// Centre-crops to fill `w × h`.
pub fn fit_cover(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let scale = (w as f64 / img.width() as f64).max(h as f64 / img.height() as f64);
    let (nw, nh) = (((img.width() as f64 * scale).ceil() as u32).max(w), ((img.height() as f64 * scale).ceil() as u32).max(h));
    let r = li_raster::resize_rgba8(img, nw, nh, li_raster::Filter::Lanczos3);
    imageops::crop_imm(&r, (nw - w) / 2, (nh - h) / 2, w, h).to_image()
}

pub fn encode_png<P: image::PixelWithColorType>(img: &image::ImageBuffer<P, Vec<P::Subpixel>>) -> anyhow::Result<Vec<u8>>
where
    [P::Subpixel]: image::EncodableLayout,
{
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

pub fn decode_rgba(bytes: &[u8]) -> anyhow::Result<RgbaImage> {
    Ok(image::load_from_memory(bytes)?.to_rgba8())
}

/// Decode a wire image at its own precision (8-bit, 16-bit or float) as straight RGBA.
pub fn decode_frame(bytes: &[u8]) -> anyhow::Result<RgbaFrame> {
    Ok(RgbaFrame::from_dynamic(&image::load_from_memory(bytes)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_split_at_wide_gaps() {
        let mut m = GrayImage::new(400, 100);
        for y in 10..30 {
            for x in 10..40 {
                m.put_pixel(x, y, Luma([255]));
                m.put_pixel(x + 300, y + 50, Luma([255]));
            }
        }
        let r = plan_regions(&m, 64);
        assert_eq!(r.len(), 2, "{r:?}");
        assert_eq!(r[0], Rect { x0: 10, y0: 10, x1: 40, y1: 30 });
        assert_eq!(plan_regions(&m, 400).len(), 1);
    }

    #[test]
    fn crop_box_has_context_and_stays_inside() {
        let b = klein_crop_box(4000, 3000, Rect { x0: 3900, y0: 10, x1: 3990, y1: 50 });
        assert_eq!((b.width(), b.height()), (768, 768));
        assert_eq!(b.x1, 4000);
        assert_eq!(b.y0, 0);
        let small = klein_crop_box(500, 400, Rect { x0: 100, y0: 100, x1: 200, y1: 200 });
        assert_eq!((small.width(), small.height()), (500, 400));
    }

    #[test]
    fn highlight_is_model_sized_and_outlined() {
        let crop = RgbImage::from_pixel(1000, 600, Rgb([10, 200, 10]));
        let h = klein_highlight(&crop, Rect { x0: 400, y0: 200, x1: 600, y1: 400 });
        assert_eq!(h.width() % 16, 0);
        assert_eq!(h.height() % 16, 0);
        let reds = h.pixels().filter(|p| p.0 == [255, 0, 0]).count();
        assert!(reds > 100);
    }

    #[test]
    fn poisson_matches_the_edge_and_keeps_detail() {
        let (w, h) = (64, 64);
        let original = RgbImage::from_pixel(w, h, Rgb([100, 100, 100]));
        // Generated is 40 levels too bright with a feature in the middle.
        let generated =
            RgbImage::from_fn(w, h, |x, y| if (30..34).contains(&x) && (30..34).contains(&y) { Rgb([200, 140, 140]) } else { Rgb([140, 140, 140]) });
        let mut mask = GrayImage::new(w, h);
        for y in 16..48 {
            for x in 16..48 {
                mask.put_pixel(x, y, Luma([255]));
            }
        }
        let out = poisson_blend(&original, &generated, &mask);
        // Flat area inside is pulled to the surroundings' level.
        assert!((out.get_pixel(20, 20)[1] as i32 - 100).abs() <= 3, "{:?}", out.get_pixel(20, 20));
        // The feature's contrast survives.
        assert!(out.get_pixel(31, 31)[0] as i32 - out.get_pixel(20, 31)[0] as i32 > 50);
        // Outside is untouched.
        assert_eq!(out.get_pixel(5, 5), original.get_pixel(5, 5));
    }

    /// A lit, lightly textured surface with a 200x60 grey object at (100, 100) and, below it, a
    /// cast shadow `shadow` px long. The selection is exactly the object.
    fn shadow_scene(shadow: usize) -> (RgbFrame, GrayImage) {
        let (w, h) = (420usize, 420usize);
        let image = RgbFrame::from_fn(w, h, |x, y| {
            let lit = 0.62 + 0.03 * ((x as f32 * 0.31).sin() + (y as f32 * 0.17).cos());
            if (100..300).contains(&x) && (100..160).contains(&y) {
                [0.3, 0.3, 0.34]
            } else if (100..300).contains(&x) && (160..160 + shadow).contains(&y) {
                [lit * 0.4; 3]
            } else {
                [lit, lit * 0.97, lit * 0.9]
            }
        });
        let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if (100..300).contains(&x) && (100..160).contains(&y) { 255 } else { 0 }]));
        (image, mask)
    }

    fn selected(m: &GrayImage) -> Vec<(u32, u32)> {
        m.enumerate_pixels().filter(|(_, _, p)| p[0] > 0).map(|(x, y, _)| (x, y)).collect()
    }

    #[test]
    fn grow_on_lit_surface_adds_only_the_margin() {
        let (image, mask) = shadow_scene(0);
        let grown = grow_removal_mask(&image, &mask, 6, true);
        assert_eq!(bbox(&grown, 0), Some(Rect { x0: 94, y0: 94, x1: 306, y1: 166 }));
        assert_eq!(selected(&grown).len(), 212 * 72, "a filled rectangle grown by exactly the margin");
        assert!(grown.pixels().all(|p| p[0] == 0 || p[0] == 255));
    }

    #[test]
    fn grow_includes_the_cast_shadow_and_a_margin_past_it() {
        let (image, mask) = shadow_scene(24);
        let grown = grow_removal_mask(&image, &mask, 6, true);
        for x in 100..300 {
            for y in 160..184 {
                assert_eq!(grown.get_pixel(x, y)[0], 255, "shadow pixel ({x}, {y}) left out");
            }
        }
        let b = bbox(&grown, 0).unwrap();
        assert!((188..=192).contains(&b.y1), "margin past the shadow's end at 184, got {b:?}");
        // The shadow's blurred side edge may add a pixel or two of penumbra.
        assert!(b.y0 == 94 && (92..=94).contains(&b.x0) && (306..=308).contains(&b.x1), "lit sides get only the margin: {b:?}");
        // Without the option only the margin is added.
        assert_eq!(bbox(&grow_removal_mask(&image, &mask, 6, false), 0).unwrap().y1, 166);
    }

    #[test]
    fn grow_stops_at_the_cap_on_a_long_shadow() {
        let (image, mask) = shadow_scene(200);
        let grown = grow_removal_mask(&image, &mask, 6, true);
        // Cap: 15 % of the 200 px long side = 30 px of shadow, then the margin.
        let b = bbox(&grown, 0).unwrap();
        assert!(b.y1 <= 160 + 6 + 30 + 6 + 1, "growth past the cap: {b:?}");
        assert!(b.y1 >= 160 + 30, "shadow within the cap is included: {b:?}");
    }

    #[test]
    fn grow_caps_each_object_by_its_own_size() {
        // Two 40x20 objects far apart, each with a 120 px shadow below it.
        let (w, h) = (1300usize, 300usize);
        let object = |x: usize, y: usize| (80..100).contains(&y) && ((100..140).contains(&x) || (1160..1200).contains(&x));
        let shadow = |x: usize, y: usize| (100..220).contains(&y) && ((100..140).contains(&x) || (1160..1200).contains(&x));
        let image = RgbFrame::from_fn(w, h, |x, y| {
            let lit = 0.62 + 0.03 * ((x as f32 * 0.31).sin() + (y as f32 * 0.17).cos());
            if object(x, y) {
                [0.3, 0.3, 0.34]
            } else if shadow(x, y) {
                [lit * 0.4; 3]
            } else {
                [lit, lit * 0.97, lit * 0.9]
            }
        });
        let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if object(x as usize, y as usize) { 255 } else { 0 }]));
        let grown = grow_removal_mask(&image, &mask, 6, true);
        // Cap: 15 % of each object's 40 px long side = 6 px of shadow, then the margin.
        for x0 in [100u32, 1160] {
            let half = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if (x0 - 20..x0 + 60).contains(&x) { grown.get_pixel(x, y)[0] } else { 0 }]));
            let b = bbox(&half, 0).unwrap();
            assert!(b.y1 <= 100 + 6 + 6 + 6 + 1, "object at x {x0} grew past its own cap: {b:?}");
            assert!(b.y1 >= 100 + 6, "object at x {x0} lost its shadow within the cap: {b:?}");
        }
    }

    #[test]
    fn qwen_sizes_align() {
        assert_eq!(qwen_canvas_size(1024, 1024), (1024, 1024));
        let (w, h) = qwen_canvas_size(6000, 4000);
        assert!(w % 32 == 0 && h % 32 == 0 && w * h <= 4194304, "{w}x{h}");
        assert_eq!(snap_size(1000, 1500, 16), (1008, 1504));
        assert_eq!(snap_size(10, 9000, 32), (256, 4096));
    }
}

#[cfg(test)]
mod poisson_tests {
    use super::*;

    /// The earlier 8-bit blend, verbatim: the golden reference for the adapter.
    fn previous_poisson_blend(original: &RgbImage, generated: &RgbImage, mask: &GrayImage) -> RgbImage {
        let (w, h) = original.dimensions();
        let inside = |x: u32, y: u32| mask.get_pixel(x, y)[0] > 0;
        let Some(b) = bbox(mask, 0) else { return original.clone() };
        if b.width() < 4 || b.height() < 4 {
            return RgbImage::from_fn(w, h, |x, y| if inside(x, y) { *generated.get_pixel(x, y) } else { *original.get_pixel(x, y) });
        }
        let r = b.expand(1, w, h);
        let (rw, rh) = (r.width() as usize, r.height() as usize);
        let n = rw * rh;
        let mut unknown = vec![false; n];
        let mut boundary = vec![[0f32; 3]; n];
        for y in 0..rh {
            for x in 0..rw {
                let (gx, gy) = (r.x0 + x as u32, r.y0 + y as u32);
                let i = y * rw + x;
                let on_edge = gx == 0 || gy == 0 || gx == w - 1 || gy == h - 1;
                if inside(gx, gy) && !on_edge {
                    unknown[i] = true;
                } else {
                    let o = original.get_pixel(gx, gy);
                    let g = generated.get_pixel(gx, gy);
                    boundary[i] = [o[0] as f32 - g[0] as f32, o[1] as f32 - g[1] as f32, o[2] as f32 - g[2] as f32];
                }
            }
        }
        let field = solve_membrane(rw, rh, &unknown, &boundary);
        let mut out = original.clone();
        for y in 0..rh {
            for x in 0..rw {
                let i = y * rw + x;
                let (gx, gy) = (r.x0 + x as u32, r.y0 + y as u32);
                if !inside(gx, gy) {
                    continue;
                }
                let g = generated.get_pixel(gx, gy);
                let c = if unknown[i] { field[i] } else { [0.0; 3] };
                out.put_pixel(gx, gy, Rgb([0, 1, 2].map(|k| (g[k] as f32 + if unknown[i] { c[k] } else { boundary[i][k] }).round().clamp(0.0, 255.0) as u8)));
            }
        }
        out
    }

    fn case(w: u32, h: u32) -> (RgbFrame, RgbImage, GrayImage) {
        // A deep gradient (16-bit document) and a generated patch: the same scene, brighter, and
        // 8-bit as everything coming back over the ComfyUI wire.
        let truth = RgbFrame::from_fn(w as usize, h as usize, |x, y| [0.30 + 0.03 * x as f32 / w as f32, 0.50 + 0.02 * y as f32 / h as f32, 0.62]);
        let generated = truth.map(|p| p.map(|v| v + 0.08)).to_rgb8();
        let mask = GrayImage::from_fn(w, h, |x, y| Luma([if (w / 4..3 * w / 4).contains(&x) && (h / 4..3 * h / 4).contains(&y) { 255 } else { 0 }]));
        (truth, generated, mask)
    }

    #[test]
    fn poisson_u8_adapter_matches_the_pre_j28_blend() {
        for (w, h) in [(48, 40), (160, 120), (6, 6)] {
            let (truth, generated, mask) = case(w, h);
            let original = truth.to_rgb8();
            let old = previous_poisson_blend(&original, &generated, &mask);
            let new = poisson_blend(&original, &generated, &mask);
            let diff = old.as_raw().iter().zip(new.as_raw()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(diff <= 1, "{w}x{h}: max difference {diff}");
            let differing = old.as_raw().iter().zip(new.as_raw()).filter(|(a, b)| a != b).count();
            eprintln!("poisson {w}x{h}: adapter vs the previous blend max {diff} level(s), {differing} of {} samples differ", old.as_raw().len());
        }
    }

    /// Mean and max absolute error against `truth` over the selected pixels, in 8-bit levels.
    fn error_inside(out: &RgbFrame, truth: &RgbFrame, mask: &GrayImage) -> (f32, f32) {
        let (mut sum, mut max, mut n) = (0f32, 0f32, 0usize);
        for (x, y, m) in mask.enumerate_pixels() {
            if m[0] > 0 {
                let (o, t) = (out.get(x as usize, y as usize), truth.get(x as usize, y as usize));
                for k in 0..3 {
                    let e = (o[k] - t[k]).abs() * 255.0;
                    sum += e;
                    max = max.max(e);
                    n += 1;
                }
            }
        }
        (sum / n as f32, max)
    }

    fn textured(w: usize, h: usize) -> RgbFrame {
        RgbFrame::from_fn(w, h, |x, y| {
            let t = 0.04 * ((x as f32 * 0.37).sin() * (y as f32 * 0.23).cos());
            [0.35 + t + 0.1 * y as f32 / h as f32, 0.45 - t, 0.30 + 0.5 * t]
        })
    }

    #[test]
    fn poisson_corrects_the_middle_of_a_boxy_fill() {
        let (w, h) = (320usize, 200usize);
        let truth = textured(w, h);
        // Klein's colour drift: a smooth (linear, so harmonic) offset the blend must cancel exactly.
        let generated = RgbFrame::from_fn(w, h, |x, y| truth.get(x, y).map(|v| v + 0.06 + 0.0002 * x as f32 - 0.0001 * y as f32));
        let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if (40..280).contains(&x) && (40..160).contains(&y) { 255 } else { 0 }]));
        let (mean, max) = error_inside(&poisson_blend_frame(&truth, &generated, &mask), &truth, &mask);
        assert!(mean < 0.3 && max < 1.0, "rectangle fill keeps drift: mean {mean:.2}, max {max:.2} levels");
    }

    #[test]
    fn poisson_ignores_the_object_where_the_selection_meets_the_document_edge() {
        let (w, h) = (200usize, 160usize);
        let background = textured(w, h);
        let original = RgbFrame::from_fn(w, h, |x, y| if x < 60 && (50..110).contains(&y) { [0.8, 0.1, 0.1] } else { background.get(x, y) });
        let generated = background.map(|p| p.map(|v| v + 0.05));
        let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if x < 70 && (44..116).contains(&y) { 255 } else { 0 }]));
        let (mean, max) = error_inside(&poisson_blend_frame(&original, &generated, &mask), &background, &mask);
        assert!(mean < 0.3 && max < 1.5, "edge selection pulls the object in: mean {mean:.2}, max {max:.2} levels");
    }

    #[test]
    fn poisson_dark_speck_on_the_boundary_does_not_tint_the_fill() {
        let (w, h) = (160usize, 120usize);
        let background = textured(w, h);
        // A two-pixel dark speck (a leaf, a stone) right against the selection's left edge.
        let original = RgbFrame::from_fn(w, h, |x, y| if (38..40).contains(&x) && y == 60 { [0.05; 3] } else { background.get(x, y) });
        let generated = background.map(|p| p.map(|v| v + 0.04));
        let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if (40..120).contains(&x) && (30..90).contains(&y) { 255 } else { 0 }]));
        let (mean, max) = error_inside(&poisson_blend_frame(&original, &generated, &mask), &background, &mask);
        assert!(mean < 0.3 && max < 2.0, "speck tints the fill: mean {mean:.2}, max {max:.2} levels");
    }

    #[test]
    fn poisson_selection_covering_the_whole_frame_keeps_the_fill() {
        // Small enough that the solver runs no coarse level.
        let (w, h) = (30usize, 24usize);
        let background = textured(w, h);
        let original = RgbFrame::from_fn(w, h, |x, y| if (6..24).contains(&x) && (4..20).contains(&y) { [0.8, 0.1, 0.1] } else { background.get(x, y) });
        let mask = GrayImage::from_pixel(w as u32, h as u32, Luma([255]));
        // No known boundary: nothing to correct towards, so the fill must come through unchanged.
        let (mean, max) = error_inside(&poisson_blend_frame(&original, &background, &mask), &background, &mask);
        assert!(mean < 0.3 && max < 1.0, "the object comes back: mean {mean:.2}, max {max:.2} levels");
    }

    #[test]
    fn grain_restores_the_high_frequencies_of_an_upscaled_fill() {
        use rand::{Rng, SeedableRng};
        let (w, h) = (260usize, 220usize);
        let mut rng = rand::rngs::StdRng::seed_from_u64(5);
        // Native grain: Gaussian noise with σ = 0.02 per channel, as a sensor gives.
        let mut truth = textured(w, h);
        let mut gauss = || (-2.0 * (1.0 - rng.random::<f32>()).ln()).sqrt() * (std::f32::consts::TAU * rng.random::<f32>()).cos();
        truth.data.iter_mut().for_each(|p| *p = p.map(|v| v + 0.02 * gauss()));
        let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if (60..200).contains(&x) && (60..160).contains(&y) { 255 } else { 0 }]));
        // A fill generated at 0.4x and upscaled: right colours, no grain.
        let soft = truth.resize(104, 88, li_raster::Filter::Lanczos3).resize(w, h, li_raster::Filter::Lanczos3);
        let fill = RgbFrame::from_fn(w, h, |x, y| if mask.get_pixel(x as u32, y as u32)[0] > 0 { soft.get(x, y) } else { truth.get(x, y) });
        let energy = |f: &RgbFrame, k: usize| {
            let hp = f.zip_map(&f.gaussian(1.0), |a, b| [a[0] - b[0], a[1] - b[1], a[2] - b[2]]);
            let v: Vec<f32> = (70..190).flat_map(|x| (70..150).map(move |y| (x, y))).map(|(x, y)| hp.get(x, y)[k]).collect();
            (v.iter().map(|e| e * e).sum::<f32>() / v.len() as f32).sqrt()
        };
        let mut restored = fill.clone();
        restore_grain(&mut restored, &mask, 11);
        for k in 0..3 {
            let (want, before, after) = (energy(&truth, k), energy(&fill, k), energy(&restored, k));
            assert!(before < 0.5 * want, "test setup: the upscaled fill should be soft ({before} vs {want})");
            assert!((after / want - 1.0).abs() < 0.15, "channel {k}: high-frequency energy {after:.4}, native {want:.4}");
        }
        let mut again = fill.clone();
        restore_grain(&mut again, &mask, 11);
        assert_eq!(again.data, restored.data, "grain is deterministic from the seed");
        assert_eq!(restored.get(10, 10), fill.get(10, 10), "outside the selection is untouched");
    }

    #[test]
    fn scoring_prefers_a_clean_fill_over_a_ghost_or_a_colour_cast() {
        let (w, h) = (200usize, 160usize);
        let background = textured(w, h);
        let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if (60..140).contains(&x) && (50..110).contains(&y) { 255 } else { 0 }]));
        let selected = |x: usize, y: usize| mask.get_pixel(x as u32, y as u32)[0] > 0;
        let stripes = |x: usize| if (x / 4).is_multiple_of(2) { 0.8 } else { 0.2 };
        let original = RgbFrame::from_fn(w, h, |x, y| if selected(x, y) { [stripes(x); 3] } else { background.get(x, y) });
        let fill = |f: &dyn Fn(usize, usize) -> [f32; 3]| RgbFrame::from_fn(w, h, |x, y| if selected(x, y) { f(x, y) } else { background.get(x, y) });
        let clean = score_candidate(&original, &background, &mask, &mask);
        let ghost = score_candidate(&original, &fill(&|x, y| background.get(x, y).map(|v| v + 0.25 * (stripes(x) - 0.5))), &mask, &mask);
        let cast = score_candidate(&original, &fill(&|x, y| background.get(x, y).map(|v| v + 0.08)), &mask, &mask);
        assert!(clean.ghost < 0.1 && ghost.ghost > 0.5, "ghost: clean {clean:?}, ghosted {ghost:?}");
        assert!(cast.seam > clean.seam + 10.0 && cast.luminance > clean.luminance + 15.0, "cast: clean {clean:?}, cast {cast:?}");
        assert!(clean.total < ghost.total && clean.total < cast.total, "{clean:?} {ghost:?} {cast:?}");
    }

    #[test]
    fn scoring_ignores_the_surface_texture_in_the_grown_margin() {
        use rand::{Rng, SeedableRng};
        let (w, h) = (200usize, 160usize);
        let mut rng = rand::rngs::StdRng::seed_from_u64(3);
        // Gravel: fine texture a correct fill continues, also under the margin around the object.
        let mut background = textured(w, h);
        background.data.iter_mut().for_each(|p| *p = p.map(|v| v + 0.06 * (rng.random::<f32>() - 0.5)));
        let object = |x: usize, y: usize| (60..140).contains(&x) && (50..110).contains(&y);
        let object_mask = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if object(x as usize, y as usize) { 255 } else { 0 }]));
        let grown = GrayImage::from_fn(w as u32, h as u32, |x, y| Luma([if (50..150).contains(&x) && (40..120).contains(&y) { 255 } else { 0 }]));
        let in_grown = |x: usize, y: usize| grown.get_pixel(x as u32, y as u32)[0] > 0;
        // A smooth, untextured object such as a car's panel.
        let original = RgbFrame::from_fn(w, h, |x, y| if object(x, y) { [0.3, 0.3, 0.34] } else { background.get(x, y) });
        let cast = RgbFrame::from_fn(w, h, |x, y| background.get(x, y).map(|v| if in_grown(x, y) { v + 0.08 } else { v }));
        let clean = score_candidate(&original, &background, &grown, &object_mask);
        let cast = score_candidate(&original, &cast, &grown, &object_mask);
        assert!(clean.ghost < 0.1, "the margin's own texture counts as a ghost: {clean:?}");
        assert!(clean.total < cast.total, "{clean:?} {cast:?}");
    }

    #[test]
    fn poisson_float_meets_the_unquantized_document() {
        let (truth, generated, mask) = case(160, 120);
        let old = previous_poisson_blend(&truth.to_rgb8(), &generated, &mask);
        let new = poisson_blend_frame(&truth, &RgbFrame::from_rgb8(&generated), &mask);
        // Seam: step between each selected edge pixel and its unselected neighbour, against the
        // document's own step there.
        let (mut seam_old, mut seam_new) = (0f32, 0f32);
        for y in 30..90usize {
            for (inner, outer) in [(40usize, 39usize), (119, 120)] {
                for k in 0..3 {
                    let want = truth.get(inner, y)[k] - truth.get(outer, y)[k];
                    seam_new = seam_new.max((new.get(inner, y)[k] - truth.get(outer, y)[k] - want).abs());
                    seam_old = seam_old.max((old.get_pixel(inner as u32, y as u32)[k] as f32 / 255.0 - truth.get(outer, y)[k] - want).abs());
                }
            }
        }
        eprintln!("poisson seam vs 16-bit document: before {:.1}, after {:.1} 16-bit levels", seam_old * 65535.0, seam_new * 65535.0);
        assert!(seam_new < seam_old, "float blend must meet the document more closely ({seam_new} vs {seam_old})");
        for (i, m) in mask.as_raw().iter().enumerate() {
            if *m == 0 {
                assert_eq!(new.data[i], truth.data[i], "unselected samples keep every bit");
            }
        }
    }
}
