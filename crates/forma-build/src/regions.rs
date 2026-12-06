//! What lies inside the outlines of a reference set, in model coordinates.
//!
//! - [`RefSet::regions`] (`forma-ref regions`): the areas of one colour in each view (paint, dark
//!   recesses, glass), with where they are on the model, and the areas two views show in
//!   different places.
//! - [`RefSet::contradictions`] (part of `forma-ref measure`): the parts of a silhouette that the
//!   other views leave no room for, so no solid can match every view there.
//!
//! Both read the views that look along a world axis; a view at another angle has no model
//! coordinates of its own.

use crate::mask::{signed_area2, simplify_closed, trace_outline, Mask};
use crate::refs::{RefSet, RefView};
use forma_core::view::ViewImage;
use serde::Serialize;

const AXES: [char; 3] = ['x', 'y', 'z'];

fn round4(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}

/// An axis view's picture laid over the model: its silhouette box spans the size all views agree
/// on, X and Y centred on the origin and Z from 0 (as `forma-ref outline` places it).
struct Frame {
    /// `(axis, sign)` along image right and image up.
    axes: [(usize, f64); 2],
    len: [f64; 2],
    w: f64,
    h: f64,
}

impl Frame {
    fn of(v: &RefView, size: [Option<f64>; 3]) -> Option<Frame> {
        let axes = v.axes()?;
        Some(Frame { axes, len: [size[axes[0].0]?, size[axes[1].0]?], w: v.mask.w as f64, h: v.mask.h as f64 })
    }

    fn start(&self, i: usize) -> f64 {
        if self.axes[i].0 == 2 {
            self.len[i] / 2.0
        } else {
            0.0
        }
    }

    /// Model coordinates, along image right and image up, of a position in the cropped picture.
    fn model(&self, px: f64, py: f64) -> [f64; 2] {
        [self.axes[0].1 * (px / self.w - 0.5) * self.len[0] + self.start(0), self.axes[1].1 * (0.5 - py / self.h) * self.len[1] + self.start(1)]
    }

    /// Position in the cropped picture of the model coordinates `a` (image right) and `b` (image up).
    fn pixel(&self, a: f64, b: f64) -> (f64, f64) {
        (((a - self.start(0)) / (self.axes[0].1 * self.len[0]) + 0.5) * self.w, (0.5 - (b - self.start(1)) / (self.axes[1].1 * self.len[1])) * self.h)
    }

    /// The box of the pixel rectangle `[x0, y0, x1, y1]` in model coordinates, as `(lo, hi)`.
    fn span(&self, b: [usize; 4]) -> ([f64; 2], [f64; 2]) {
        let (p, q) = (self.model(b[0] as f64, b[1] as f64), self.model(b[2] as f64, b[3] as f64));
        ([round4(p[0].min(q[0])), round4(p[1].min(q[1]))], [round4(p[0].max(q[0])), round4(p[1].max(q[1]))])
    }
}

/// Every cell within `k` cells (along a row, then a column) of a set one.
fn dilate(m: &Mask, k: usize) -> Mask {
    let pass = |src: &Mask, along_x: bool| -> Mask {
        let mut out = Mask::new(src.w, src.h);
        let (lines, len) = if along_x { (src.h, src.w) } else { (src.w, src.h) };
        let at = |line: usize, i: usize| if along_x { line * src.w + i } else { i * src.w + line };
        for line in 0..lines {
            for i in 0..len {
                out.px[at(line, i)] = (i.saturating_sub(k)..=(i + k).min(len - 1)).any(|j| src.px[at(line, j)]);
            }
        }
        out
    };
    pass(&pass(m, true), false)
}

// ---------------------------------------------------------------------------------------------
// Contradictions between views
// ---------------------------------------------------------------------------------------------

/// Cells along the subject's longest side in the grid the views are held against each other on.
const GRID: f64 = 256.0;
/// Views may disagree by this share of the longest side before it counts (pictures are never
/// aligned to the pixel).
const SLACK: f64 = 0.01;
/// The smallest contradiction reported, as a share of the view's silhouette.
const MIN_CONTRADICTION: f64 = 0.003;
/// Contradictions reported per view, largest first.
const PER_VIEW: usize = 4;

/// A part of one view's silhouette that the other views leave no room for.
#[derive(Debug, Clone, Serialize)]
pub struct Contradiction {
    pub view: String,
    /// The model axes of `lo` and `hi`.
    pub axes: [char; 2],
    pub lo: [f64; 2],
    pub hi: [f64; 2],
    /// Area, as a share of the view's silhouette.
    pub share: f64,
    /// The views that rule it out: without any one of them the others would leave room. Empty
    /// when it takes more than these to tell (the other views rule it out between them).
    pub against: Vec<String>,
}

impl Contradiction {
    /// One line for a report.
    pub fn describe(&self) -> String {
        let who = match self.against.len() {
            0 => "the other views leave no room for it".to_string(),
            1 => format!("the {} view leaves no room for it", self.against[0]),
            _ => format!("the {} views together leave no room for it", self.against.join(" and ")),
        };
        format!(
            "{}: shows the subject at {} {}..{}, {} {}..{} ({:.1}% of its outline), but {who}",
            self.view,
            self.axes[0],
            self.lo[0],
            self.hi[0],
            self.axes[1],
            self.lo[1],
            self.hi[1],
            self.share * 100.0
        )
    }
}

impl RefSet {
    /// Where the axis views cannot all be right.
    ///
    /// A point of the subject shows in every view. So a pixel of one silhouette needs some depth
    /// behind it at which every other view also shows the subject; where there is none, no solid
    /// matches all the views. The pieces of each silhouette with no such depth are returned,
    /// largest first per view, with the views that rule them out. Views may differ by 1% of the
    /// longest side before anything is reported.
    pub fn contradictions(&self) -> Vec<Contradiction> {
        let size = self.size();
        let (Some(sx), Some(sy), Some(sz)) = (size[0], size[1], size[2]) else {
            return Vec::new();
        };
        let dims = [sx, sy, sz];
        let cell = sx.max(sy).max(sz) / GRID;
        let n = dims.map(|d| ((d / cell).ceil() as usize).max(1));
        let low = |axis: usize| if axis == 2 { 0.0 } else { -dims[axis] / 2.0 };
        let slack = ((SLACK * GRID).round() as usize).max(1);

        /// One view on the grid of its two axes: where it shows the subject, and the same grown
        /// by the slack.
        struct Seen {
            view: usize,
            axes: [usize; 2],
            strict: Mask,
            loose: Mask,
        }
        let mut seen: Vec<Seen> = Vec::new();
        for (vi, v) in self.views.iter().enumerate() {
            let Some(f) = Frame::of(v, size) else {
                continue;
            };
            let (a, b) = (f.axes[0].0, f.axes[1].0);
            let mut strict = Mask::new(n[a], n[b]);
            for j in 0..n[b] {
                for i in 0..n[a] {
                    let (px, py) = f.pixel(low(a) + (i as f64 + 0.5) * cell, low(b) + (j as f64 + 0.5) * cell);
                    strict.px[j * n[a] + i] = v.mask.at(px.floor() as i64, py.floor() as i64);
                }
            }
            let loose = dilate(&strict, slack);
            seen.push(Seen { view: vi, axes: [a, b], strict, loose });
        }
        seen.truncate(64);

        let mut out = Vec::new();
        for s in &seen {
            let [a, b] = s.axes;
            let depth = 3 - a - b;
            let (wa, wb) = (n[a], n[b]);
            let mut unexplained = Mask::new(wa, wb);
            // Per cell: the views that are, at some depth, the only one to show nothing there.
            let mut alone = vec![0u64; wa * wb];
            for j in 0..wb {
                for i in 0..wa {
                    if !s.strict.px[j * wa + i] {
                        continue;
                    }
                    let mut at = [0usize; 3];
                    (at[a], at[b]) = (i, j);
                    let (mut explained, mut only) = (false, 0u64);
                    for k in 0..n[depth] {
                        at[depth] = k;
                        let (mut against, mut count) = (0u64, 0);
                        for (oi, o) in seen.iter().enumerate() {
                            if o.view != s.view && !o.loose.px[at[o.axes[1]] * n[o.axes[0]] + at[o.axes[0]]] {
                                against |= 1 << oi;
                                count += 1;
                                if count > 1 {
                                    break;
                                }
                            }
                        }
                        if count == 0 {
                            explained = true;
                            break;
                        }
                        if count == 1 {
                            only |= against;
                        }
                    }
                    if !explained {
                        unexplained.px[j * wa + i] = true;
                        alone[j * wa + i] = only;
                    }
                }
            }
            let area = s.strict.area().max(1) as f64;
            let (labels, comps) = unexplained.components();
            let mut order: Vec<usize> = (0..comps.len()).collect();
            order.sort_by_key(|c| std::cmp::Reverse(comps[*c].area));
            for &c in order.iter().take(PER_VIEW) {
                let comp = comps[c];
                let share = comp.area as f64 / area;
                if share < MIN_CONTRADICTION {
                    break;
                }
                let mut votes = vec![0usize; seen.len()];
                for (p, _) in labels.iter().enumerate().filter(|(_, l)| **l as usize == c + 1) {
                    for (oi, v) in votes.iter_mut().enumerate() {
                        *v += (alone[p] >> oi & 1) as usize;
                    }
                }
                let against = votes.iter().enumerate().filter(|(_, v)| **v * 10 >= comp.area * 9).map(|(oi, _)| self.views[seen[oi].view].name.clone()).collect();
                let edge = |axis: usize, i: usize| round4((low(axis) + i as f64 * cell).min(low(axis) + dims[axis]));
                out.push(Contradiction {
                    view: self.views[s.view].name.clone(),
                    axes: [AXES[a], AXES[b]],
                    lo: [edge(a, comp.bbox[0]), edge(b, comp.bbox[1])],
                    hi: [edge(a, comp.bbox[2]), edge(b, comp.bbox[3])],
                    share,
                    against,
                });
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Colour regions
// ---------------------------------------------------------------------------------------------

/// How [`RefSet::regions`] splits the pictures.
#[derive(Debug, Clone, Copy)]
pub struct RegionOptions {
    /// The most colours the pictures are split into.
    pub colours: usize,
    /// Colours closer than this are one colour. The distance is in 0-255 steps, with brightness
    /// counted at 60% so a lit and a shaded side of one paint stay together.
    pub merge: f64,
    /// The smallest region listed, as a share of its view's silhouette.
    pub min_share: f64,
    /// Trace each region's outline.
    pub outlines: bool,
    /// Outline tolerance, as a share of the silhouette's longer side.
    pub tol: f64,
}

impl Default for RegionOptions {
    fn default() -> Self {
        RegionOptions { colours: 6, merge: 30.0, min_share: 0.003, outlines: false, tol: 0.004 }
    }
}

/// One colour of the palette shared by all views.
#[derive(Debug, Clone, Serialize)]
pub struct Colour {
    pub id: usize,
    pub rgb: [u8; 3],
    pub hex: String,
    /// Share of all subject pixels, over every view.
    pub share: f64,
}

/// A connected area of one colour in one view.
#[derive(Debug, Clone, Serialize)]
pub struct Region {
    /// Index into [`Regions::colours`].
    pub colour: usize,
    /// Mean colour of the area itself.
    pub rgb: [u8; 3],
    /// Area, as a share of the view's silhouette.
    pub share: f64,
    /// Bounding box and centre of area in model coordinates of the view's two axes.
    pub lo: [f64; 2],
    pub hi: [f64; 2],
    pub centre: [f64; 2],
    /// Counter-clockwise outline in model coordinates (with [`RegionOptions::outlines`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outline: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewRegions {
    pub view: String,
    /// The model axes of every coordinate pair, in order.
    pub axes: [char; 2],
    /// Largest first.
    pub regions: Vec<Region>,
}

/// One colour that two views show at different places along the axis they share.
#[derive(Debug, Clone, Serialize)]
pub struct Shift {
    pub colour: usize,
    pub axis: char,
    pub view: String,
    pub span: [f64; 2],
    pub other: String,
    /// The nearest area of that colour in the other view.
    pub other_span: [f64; 2],
    /// Distance between the two centres.
    pub apart: f64,
}

/// The colour regions of a reference set.
#[derive(Clone, Serialize)]
pub struct Regions {
    /// Largest share first; a region's `colour` is an index into this list.
    pub colours: Vec<Colour>,
    pub views: Vec<ViewRegions>,
    /// Views left out because their camera does not look along a world axis.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// Areas of one colour, of much the same length, that two views place differently along the
    /// axis they share; nearest first. The area may be hidden from one of the views; when it is
    /// not, the views disagree.
    pub shifted: Vec<Shift>,
    /// Each view redrawn in its palette colours, for checking the split.
    #[serde(skip)]
    pub labels: Vec<(String, ViewImage)>,
}

/// An area of a view as (colour, lo, hi) in model coordinates.
type Span = (usize, [f64; 2], [f64; 2]);

/// Two areas are at the same place along an axis when they share this much of the shorter one.
const SAME_PLACE: f64 = 0.7;

/// Brightness at 60%, then two colour differences: the space palette distances are taken in.
fn feature(c: [f64; 3]) -> [f64; 3] {
    [0.6 * (c[0] + c[1] + c[2]) / 3.0, c[0] - c[1], (c[0] + c[1]) / 2.0 - c[2]]
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (p, q) = (feature(a), feature(b));
    (0..3).map(|k| (p[k] - q[k]) * (p[k] - q[k])).sum()
}

/// A palette for the weighted colours `bins`: up to `k` centres, none closer than `merge` to
/// another, each with the weight it stands for. Always the same for the same input.
fn palette(bins: &[([f64; 3], f64)], k: usize, merge: f64) -> Vec<([f64; 3], f64)> {
    let total: f64 = bins.iter().map(|b| b.1).sum();
    let Some(first) = bins.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
        return Vec::new();
    };
    let mut centres = vec![first.0];
    let nearest = |centres: &[[f64; 3]], c: [f64; 3]| -> (usize, f64) {
        centres.iter().enumerate().map(|(i, m)| (i, dist2(*m, c))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0))
    };
    // Start from colours far from those already taken, passing over ones too rare to be a region.
    while centres.len() < k.max(1) {
        let next = bins.iter().filter(|b| b.1 >= total / 2000.0).map(|b| (b.0, nearest(&centres, b.0).1 * b.1.sqrt())).max_by(|a, b| a.1.total_cmp(&b.1));
        match next {
            Some((c, score)) if score > 0.0 => centres.push(c),
            _ => break,
        }
    }
    let mut weights = vec![0.0; centres.len()];
    for _ in 0..16 {
        let mut sums = vec![([0.0f64; 3], 0.0f64); centres.len()];
        for (c, w) in bins {
            let s = &mut sums[nearest(&centres, *c).0];
            for (acc, v) in s.0.iter_mut().zip(c) {
                *acc += v * w;
            }
            s.1 += w;
        }
        for (i, s) in sums.iter().enumerate() {
            if s.1 > 0.0 {
                centres[i] = [s.0[0] / s.1, s.0[1] / s.1, s.0[2] / s.1];
            }
            weights[i] = s.1;
        }
    }
    // Colours that are near each other are one colour.
    let mut out: Vec<([f64; 3], f64)> = centres.into_iter().zip(weights).filter(|c| c.1 > 0.0).collect();
    loop {
        let mut best: Option<(usize, usize, f64)> = None;
        for i in 0..out.len() {
            for j in i + 1..out.len() {
                let d = dist2(out[i].0, out[j].0);
                if d < merge * merge && best.is_none_or(|b| d < b.2) {
                    best = Some((i, j, d));
                }
            }
        }
        let Some((i, j, _)) = best else {
            break;
        };
        let (a, b) = (out[i], out[j]);
        let w = a.1 + b.1;
        out[i] = ([0, 1, 2].map(|k| (a.0[k] * a.1 + b.0[k] * b.1) / w), w);
        out.remove(j);
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

impl RefSet {
    /// The areas of one colour in every axis view, in model coordinates.
    ///
    /// All views share one palette, so the same paint has the same colour index everywhere it
    /// is lit alike. Each view is then cut into connected areas of one palette colour; areas
    /// smaller than [`RegionOptions::min_share`] of the silhouette are dropped.
    pub fn regions(&self, opts: &RegionOptions) -> Result<Regions, String> {
        let size = self.size();
        let framed: Vec<(&RefView, Frame)> = self.views.iter().filter_map(|v| Frame::of(v, size).map(|f| (v, f))).collect();
        if framed.is_empty() {
            return Err("no view looks along a world axis with a known size, so no region has model coordinates".into());
        }
        let skipped = self.views.iter().filter(|v| !framed.iter().any(|f| f.0.name == v.name)).map(|v| v.name.clone()).collect();

        // The palette comes from the pixels inside each outline; the outermost ring is mixed
        // with the background.
        let mut hist = vec![([0.0f64; 3], 0.0f64); 1 << 15];
        for (v, _) in &framed {
            let inner = v.mask.erode(1);
            for (p, _) in inner.px.iter().enumerate().filter(|(_, on)| **on) {
                let c = &v.rgb[p * 3..p * 3 + 3];
                let bin = &mut hist[(c[0] as usize >> 3) << 10 | (c[1] as usize >> 3) << 5 | c[2] as usize >> 3];
                for (acc, v) in bin.0.iter_mut().zip(c) {
                    *acc += *v as f64;
                }
                bin.1 += 1.0;
            }
        }
        let bins: Vec<([f64; 3], f64)> = hist.iter().filter(|b| b.1 > 0.0).map(|b| ([b.0[0] / b.1, b.0[1] / b.1, b.0[2] / b.1], b.1)).collect();
        let centres = palette(&bins, opts.colours.clamp(1, 32), opts.merge.max(0.0));
        if centres.is_empty() {
            return Err("the silhouettes are too thin to read a colour from".into());
        }
        let class_of = |c: &[u8]| -> u8 {
            let c = [c[0] as f64, c[1] as f64, c[2] as f64];
            centres.iter().enumerate().map(|(i, m)| (i, dist2(m.0, c))).min_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |m| m.0 as u8)
        };

        const NONE: u8 = u8::MAX;
        let mut counts = vec![0usize; centres.len()];
        let (mut views, mut labels_out) = (Vec::new(), Vec::new());
        // Every area of each view, the small ones too, as (colour, lo, hi): what a region of
        // another view is looked for among.
        let mut every: Vec<Vec<Span>> = Vec::new();
        for (v, f) in &framed {
            let (w, h) = (v.mask.w, v.mask.h);
            let raw: Vec<u8> = (0..w * h).map(|p| if v.mask.px[p] { class_of(&v.rgb[p * 3..p * 3 + 3]) } else { NONE }).collect();
            // A pixel with fewer than three neighbours of its own colour takes the colour most of
            // its neighbours have: the blended pixels along a boundary would otherwise be slivers
            // of a third colour. (The corner pixel of a rectangle has three, and stays.)
            let mut label = raw.clone();
            for y in 0..h {
                for x in 0..w {
                    if raw[y * w + x] == NONE {
                        continue;
                    }
                    let mut tally = [0u8; 33];
                    for yy in y.saturating_sub(1)..(y + 2).min(h) {
                        for xx in x.saturating_sub(1)..(x + 2).min(w) {
                            let c = raw[yy * w + xx];
                            if c != NONE {
                                tally[c as usize] += 1;
                            }
                        }
                    }
                    let own = raw[y * w + x] as usize;
                    if tally[own] < 4 {
                        label[y * w + x] = (0..centres.len()).max_by_key(|c| tally[*c]).unwrap_or(own) as u8;
                    }
                }
            }
            let area = v.mask.area().max(1) as f64;
            let px_tol = opts.tol.max(0.0) * w.max(h) as f64;
            let mut regions = Vec::new();
            let mut spans = Vec::new();
            for (class, total) in counts.iter_mut().enumerate() {
                let mut m = Mask::new(w, h);
                m.px = label.iter().map(|l| *l as usize == class).collect();
                *total += m.area();
                let (ids, comps) = m.components();
                for comp in comps.iter().filter(|c| c.area >= 9) {
                    let (lo, hi) = f.span(comp.bbox);
                    spans.push((class, lo, hi));
                }
                for (ci, comp) in comps.iter().enumerate().filter(|(_, c)| c.area as f64 >= opts.min_share * area) {
                    let (mut sum, mut at) = ([0.0f64; 3], [0.0f64; 2]);
                    let mut piece = Mask::new(w, h);
                    for y in comp.bbox[1]..comp.bbox[3] {
                        for x in comp.bbox[0]..comp.bbox[2] {
                            let p = y * w + x;
                            if ids[p] as usize == ci + 1 {
                                piece.px[p] = true;
                                for (acc, c) in sum.iter_mut().zip(&v.rgb[p * 3..p * 3 + 3]) {
                                    *acc += *c as f64;
                                }
                                at[0] += x as f64 + 0.5;
                                at[1] += y as f64 + 0.5;
                            }
                        }
                    }
                    let count = comp.area as f64;
                    let (lo, hi) = f.span(comp.bbox);
                    let centre = f.model(at[0] / count, at[1] / count);
                    let mut outline = Vec::new();
                    if opts.outlines {
                        let mut pts: Vec<(f64, f64)> = simplify_closed(&trace_outline(&piece), px_tol).iter().map(|p| f.model(p.0, p.1)).map(|p| (p[0], p[1])).collect();
                        if signed_area2(&pts) < 0.0 {
                            pts.reverse();
                        }
                        outline = pts.iter().map(|p| [round4(p.0), round4(p.1)]).collect();
                    }
                    regions.push(Region {
                        colour: class,
                        rgb: sum.map(|s| (s / count).round() as u8),
                        share: count / area,
                        lo,
                        hi,
                        centre: [round4(centre[0]), round4(centre[1])],
                        outline,
                    });
                }
            }
            regions.sort_by(|a, b| b.share.total_cmp(&a.share));
            views.push(ViewRegions { view: v.name.clone(), axes: [AXES[f.axes[0].0], AXES[f.axes[1].0]], regions });
            every.push(spans);
            let mut rgb = Vec::with_capacity(w * h * 3);
            for l in &label {
                rgb.extend_from_slice(&if *l == NONE { [58, 64, 74] } else { centres[*l as usize].0.map(|c| c.round() as u8) });
            }
            labels_out.push((v.name.clone(), ViewImage { w: w as u32, h: h as u32, rgb }));
        }

        let total = counts.iter().sum::<usize>().max(1) as f64;
        let colours = centres
            .iter()
            .enumerate()
            .map(|(id, c)| {
                let rgb = c.0.map(|v| v.round() as u8);
                Colour { id, rgb, hex: format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]), share: counts[id] as f64 / total }
            })
            .collect();

        // The same colour at different places along the axis two views share.
        let longest = size.iter().flatten().fold(0.0f64, |m, v| m.max(*v));
        let mut shifted: Vec<Shift> = Vec::new();
        for (ai, a) in views.iter().enumerate() {
            for r in &a.regions {
                for (bi, b) in views.iter().enumerate() {
                    // Views along the same line of sight show opposite faces, not the same area.
                    let shared: Vec<(usize, usize)> = (0..2).flat_map(|s| (0..2).map(move |t| (s, t))).filter(|(s, t)| a.axes[*s] == b.axes[*t]).collect();
                    if ai == bi || shared.len() != 1 {
                        continue;
                    }
                    let (s, t) = shared[0];
                    let (lo, hi) = (r.lo[s], r.hi[s]);
                    let mut nearest: Option<([f64; 2], f64)> = None;
                    let mut matched = false;
                    for (_, olo, ohi) in every[bi].iter().filter(|o| o.0 == r.colour) {
                        let (olo, ohi) = (olo[t], ohi[t]);
                        let (shorter, longer) = ((hi - lo).min(ohi - olo), (hi - lo).max(ohi - olo));
                        let apart = ((lo + hi) / 2.0 - (olo + ohi) / 2.0).abs();
                        if hi.min(ohi) - lo.max(olo) >= SAME_PLACE * shorter || apart <= SLACK * longest {
                            matched = true;
                            break;
                        }
                        // An area of much the same length is the likeliest to be the same thing.
                        if shorter >= 0.5 * longer && nearest.is_none_or(|n| apart < n.1) {
                            nearest = Some(([olo, ohi], apart));
                        }
                    }
                    let Some((other_span, _)) = nearest.filter(|_| !matched) else {
                        continue;
                    };
                    let same = |x: &Shift| x.colour == r.colour && x.axis == a.axes[s] && ((x.view == a.view && x.other == b.view) || (x.view == b.view && x.other == a.view));
                    if !shifted.iter().any(same) {
                        shifted.push(Shift {
                            colour: r.colour,
                            axis: a.axes[s],
                            view: a.view.clone(),
                            span: [lo, hi],
                            other: b.view.clone(),
                            other_span,
                            apart: round4(((lo + hi) / 2.0 - (other_span[0] + other_span[1]) / 2.0).abs()),
                        });
                    }
                }
            }
        }
        shifted.sort_by(|a, b| a.apart.total_cmp(&b.apart));
        Ok(Regions { colours, views, skipped, shifted, labels: labels_out })
    }
}
