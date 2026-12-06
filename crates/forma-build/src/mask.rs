//! Binary silhouette masks: the common currency between a reference image and a model view.
//!
//! A mask is `true` where the subject is. Everything here is deterministic integer or f64 work on
//! small grids; nothing allocates more than a few copies of the mask.

/// A binary image, row-major from the top-left.
#[derive(Debug, Clone, PartialEq)]
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub px: Vec<bool>,
}

/// One 4-connected piece of a mask. `bbox` is `[x0, y0, x1, y1]` with `x1`/`y1` exclusive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Component {
    pub area: usize,
    pub bbox: [usize; 4],
}

impl Mask {
    pub fn new(w: usize, h: usize) -> Mask {
        Mask { w, h, px: vec![false; w * h] }
    }

    /// Pixel value; `false` outside the image.
    pub fn at(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h && self.px[y as usize * self.w + x as usize]
    }

    pub fn area(&self) -> usize {
        self.px.iter().filter(|p| **p).count()
    }

    /// Bounding box of the set pixels, `[x0, y0, x1, y1]` with `x1`/`y1` exclusive.
    pub fn bbox(&self) -> Option<[usize; 4]> {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..self.h {
            for x in 0..self.w {
                if self.px[y * self.w + x] {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        (x1 > 0).then_some([x0, y0, x1, y1])
    }

    pub fn crop(&self, b: [usize; 4]) -> Mask {
        let mut out = Mask::new(b[2] - b[0], b[3] - b[1]);
        for y in 0..out.h {
            let src = (y + b[1]) * self.w + b[0];
            out.px[y * out.w..(y + 1) * out.w].copy_from_slice(&self.px[src..src + out.w]);
        }
        out
    }

    /// Mirror left to right.
    pub fn flip_x(&self) -> Mask {
        let mut out = self.clone();
        for row in out.px.chunks_mut(self.w.max(1)) {
            row.reverse();
        }
        out
    }

    /// Turn by half a turn.
    pub fn rot180(&self) -> Mask {
        let mut out = self.clone();
        out.px.reverse();
        out
    }

    /// Nearest-neighbour resize.
    pub fn resized(&self, w: usize, h: usize) -> Mask {
        let mut out = Mask::new(w, h);
        if self.w == 0 || self.h == 0 {
            return out;
        }
        for y in 0..h {
            let sy = ((y * 2 + 1) * self.h / (2 * h)).min(self.h - 1);
            for x in 0..w {
                let sx = ((x * 2 + 1) * self.w / (2 * w)).min(self.w - 1);
                out.px[y * w + x] = self.px[sy * self.w + sx];
            }
        }
        out
    }

    /// Keep a pixel only if the whole `(2k+1)` square around it is set (outside counts as unset).
    pub fn erode(&self, k: usize) -> Mask {
        if k == 0 {
            return self.clone();
        }
        let (w, h) = (self.w, self.h);
        // Along a line of `n` cells: is every cell in `i-k ..= i+k` set?
        let pass = |get: &dyn Fn(usize) -> bool, n: usize, out: &mut dyn FnMut(usize, bool)| {
            let mut run = 0usize; // set cells ending at the current one
            let mut runs = vec![0usize; n];
            for (i, r) in runs.iter_mut().enumerate() {
                run = if get(i) { run + 1 } else { 0 };
                *r = run;
            }
            for i in 0..n {
                out(i, i >= k && i + k < n && runs[i + k] > 2 * k);
            }
        };
        let mut horiz = Mask::new(w, h);
        for y in 0..h {
            pass(&|x| self.px[y * w + x], w, &mut |x, v| horiz.px[y * w + x] = v);
        }
        let mut out = Mask::new(w, h);
        for x in 0..w {
            pass(&|y| horiz.px[y * w + x], h, &mut |y, v| out.px[y * w + x] = v);
        }
        out
    }

    /// Label 4-connected pieces. Returns a label per pixel (0 = unset, piece `i` is `i + 1`) and the pieces.
    pub fn components(&self) -> (Vec<u32>, Vec<Component>) {
        let (w, h) = (self.w, self.h);
        let mut labels = vec![0u32; w * h];
        let mut comps = Vec::new();
        let mut stack = Vec::new();
        for start in 0..w * h {
            if !self.px[start] || labels[start] != 0 {
                continue;
            }
            let id = comps.len() as u32 + 1;
            let mut c = Component { area: 0, bbox: [usize::MAX, usize::MAX, 0, 0] };
            labels[start] = id;
            stack.push(start);
            while let Some(i) = stack.pop() {
                let (x, y) = (i % w, i / w);
                c.area += 1;
                c.bbox = [c.bbox[0].min(x), c.bbox[1].min(y), c.bbox[2].max(x + 1), c.bbox[3].max(y + 1)];
                let mut visit = |j: usize| {
                    if self.px[j] && labels[j] == 0 {
                        labels[j] = id;
                        stack.push(j);
                    }
                };
                if x > 0 {
                    visit(i - 1);
                }
                if x + 1 < w {
                    visit(i + 1);
                }
                if y > 0 {
                    visit(i - w);
                }
                if y + 1 < h {
                    visit(i + w);
                }
            }
            comps.push(c);
        }
        (labels, comps)
    }

    /// Drop pieces smaller than `min_area` pixels.
    pub fn without_specks(&self, min_area: usize) -> Mask {
        let (labels, comps) = self.components();
        Mask { w: self.w, h: self.h, px: labels.iter().map(|l| *l != 0 && comps[*l as usize - 1].area >= min_area).collect() }
    }

    /// Only the largest piece.
    pub fn largest_component(&self) -> Mask {
        let (labels, comps) = self.components();
        let best = comps.iter().enumerate().max_by_key(|(_, c)| c.area).map(|(i, _)| i as u32 + 1);
        Mask { w: self.w, h: self.h, px: labels.iter().map(|l| Some(*l) == best).collect() }
    }

    /// Set every pixel whose centre lies inside the triangle (either winding). Coordinates are in
    /// pixels with the origin at the top-left corner of the image.
    pub fn fill_tri(&mut self, p: [(f64, f64); 3]) {
        let edge = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        let area = edge(p[0], p[1], p[2]);
        if area.abs() < 1e-12 {
            return;
        }
        let lo = |v: f64, n: usize| (v.floor().max(0.0) as usize).min(n);
        let hi = |v: f64, n: usize| (v.ceil().max(0.0) as usize).min(n);
        let (x0, x1) = (lo(p[0].0.min(p[1].0).min(p[2].0), self.w), hi(p[0].0.max(p[1].0).max(p[2].0), self.w));
        let (y0, y1) = (lo(p[0].1.min(p[1].1).min(p[2].1), self.h), hi(p[0].1.max(p[1].1).max(p[2].1), self.h));
        let s = area.signum();
        for y in y0..y1 {
            for x in x0..x1 {
                let c = (x as f64 + 0.5, y as f64 + 0.5);
                if s * edge(p[0], p[1], c) >= 0.0 && s * edge(p[1], p[2], c) >= 0.0 && s * edge(p[2], p[0], c) >= 0.0 {
                    self.px[y * self.w + x] = true;
                }
            }
        }
    }
}

/// Intersection over union of two masks of the same size (1.0 when both are empty).
pub fn iou(a: &Mask, b: &Mask) -> f64 {
    assert_eq!((a.w, a.h), (b.w, b.h), "iou: masks differ in size");
    let (mut inter, mut union) = (0usize, 0usize);
    for (p, q) in a.px.iter().zip(&b.px) {
        inter += (*p && *q) as usize;
        union += (*p || *q) as usize;
    }
    if union == 0 {
        1.0
    } else {
        inter as f64 / union as f64
    }
}

/// Outer boundary of the largest piece as a closed polygon on pixel corners (x right, y down),
/// with only the corner points kept. Holes are ignored. Empty when the mask is empty.
pub fn trace_outline(mask: &Mask) -> Vec<(f64, f64)> {
    let m = mask.largest_component();
    let Some(start_px) = m.px.iter().position(|p| *p) else {
        return Vec::new();
    };
    // Walk the pixel-corner grid with the subject on the right-hand side, starting along the top
    // edge of the first set pixel in reading order (nothing is set above it).
    let start = ((start_px % m.w) as i64, (start_px / m.w) as i64);
    let (mut pos, mut dir) = (start, (1i64, 0i64));
    let mut pts = vec![(pos.0 as f64, pos.1 as f64)];
    let limit = 4 * (m.w + 1) * (m.h + 1) + 8;
    for _ in 0..limit {
        pos = (pos.0 + dir.0, pos.1 + dir.1);
        let right = (-dir.1, dir.0);
        // The pixel in the quadrant (qx, qy) of the corner `pos`.
        let quad = |qx: i64, qy: i64| m.at(pos.0 + (qx - 1) / 2, pos.1 + (qy - 1) / 2);
        let ahead_right = quad(dir.0 + right.0, dir.1 + right.1);
        let ahead_left = quad(dir.0 - right.0, dir.1 - right.1);
        let next = if !ahead_right {
            right
        } else if ahead_left {
            (-right.0, -right.1)
        } else {
            dir
        };
        if pos == start && next == (1, 0) {
            break;
        }
        if next != dir {
            pts.push((pos.0 as f64, pos.1 as f64));
        }
        dir = next;
    }
    pts
}

/// Holes of the largest piece, each as a closed polygon on pixel corners, largest first. A hole is
/// background the piece encloses on all four sides; holes under `min_area` pixels are left out.
pub fn trace_holes(mask: &Mask, min_area: usize) -> Vec<Vec<(f64, f64)>> {
    let m = mask.largest_component();
    let background = Mask { w: m.w, h: m.h, px: m.px.iter().map(|p| !*p).collect() };
    let (labels, comps) = background.components();
    let mut holes: Vec<(usize, Vec<(f64, f64)>)> = Vec::new();
    for (i, c) in comps.iter().enumerate() {
        let open = c.bbox[0] == 0 || c.bbox[1] == 0 || c.bbox[2] == m.w || c.bbox[3] == m.h;
        if open || c.area < min_area {
            continue;
        }
        let piece = Mask { w: m.w, h: m.h, px: labels.iter().map(|l| *l == i as u32 + 1).collect() };
        holes.push((c.area, trace_outline(&piece)));
    }
    holes.sort_by_key(|h| std::cmp::Reverse(h.0));
    holes.into_iter().map(|h| h.1).collect()
}

/// Douglas-Peucker on a closed polygon: drop points closer than `tol` to the simplified outline.
pub fn simplify_closed(pts: &[(f64, f64)], tol: f64) -> Vec<(f64, f64)> {
    let n = pts.len();
    if n < 4 || tol <= 0.0 {
        return pts.to_vec();
    }
    let d2 = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2);
    // Split the loop at point 0 and the point farthest from it; both are kept.
    let far = (1..n).max_by(|i, j| d2(pts[0], pts[*i]).total_cmp(&d2(pts[0], pts[*j]))).unwrap_or(n / 2);
    let mut keep = vec![false; n + 1];
    keep[0] = true;
    keep[far] = true;
    keep[n] = true; // index n is point 0 again
    let at = |i: usize| pts[i % n];
    let mut stack = vec![(0usize, far), (far, n)];
    while let Some((i, j)) = stack.pop() {
        if j <= i + 1 {
            continue;
        }
        let (a, b) = (at(i), at(j));
        let len2 = d2(a, b);
        let dist = |p: (f64, f64)| {
            if len2 < 1e-18 {
                return d2(a, p).sqrt();
            }
            let t = (((p.0 - a.0) * (b.0 - a.0) + (p.1 - a.1) * (b.1 - a.1)) / len2).clamp(0.0, 1.0);
            d2(p, (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))).sqrt()
        };
        let (mut worst, mut worst_d) = (i, 0.0);
        for k in i + 1..j {
            let d = dist(at(k));
            if d > worst_d {
                (worst, worst_d) = (k, d);
            }
        }
        if worst_d > tol {
            keep[worst] = true;
            stack.push((i, worst));
            stack.push((worst, j));
        }
    }
    (0..n).filter(|i| keep[*i]).map(|i| pts[i]).collect()
}

/// Twice the signed area of a polygon (positive when counter-clockwise with y up).
pub fn signed_area2(pts: &[(f64, f64)]) -> f64 {
    (0..pts.len()).map(|i| {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        a.0 * b.1 - b.0 * a.1
    }).sum()
}
