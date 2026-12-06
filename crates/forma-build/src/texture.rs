//! Bake the reference images onto a model as textures.
//!
//! Each part is triangulated and unwrapped. Every texel then takes its colour from the reference
//! view that faces its surface most directly and really sees it: the point is depth-tested against
//! the whole model, so a wall hidden behind another part never receives that part's picture. Views
//! that face a surface nearly equally are blended, so one face does not switch pictures halfway.
//!
//! A texel no view colours is made up, in one of four ways: in plain sight but without a pixel to
//! trust (beside an outline, at a grazing angle) it takes its neighbours' colour; in a recess (an
//! intake, the gap behind another part) it goes dark; on the hidden face of a thin part (a fin, a
//! pod wall) it takes the picture of the other face; otherwise its neighbours' or the part's mean
//! colour. [`BakedPart::source`] records which, per texel, and [`Bake::render_sources`] draws it.
//!
//! The result is one texture per part, written into a `.glb` next to the geometry
//! ([`Bake::glb`]), plus unlit previews ([`Bake::render`], [`Bake::sheet`]).
use crate::mask::Mask;
use crate::refs::{camera_axes, contact_sheet, Align, RefSet, RefView};
use forma_core::export_opts::{write_glb_nodes, GlbNode, GlbOptions};
use forma_core::math::Vec3;
use forma_core::uv::unwrap_lscm;
use forma_core::view::{png_bytes, ViewImage};
use forma_core::PolyMesh;

/// A view colours a surface only when the surface faces it at least this much (cosine). Below it
/// one reference pixel is smeared over three or more texels.
const MIN_FACING: f64 = 0.35;
/// Views facing a surface at least this share as well as the best one are blended with it, so a
/// face two views share does not switch pictures along a triangle edge.
const TIE: f64 = 0.8;
/// A surface counts as in plain sight when some view faces it at least this much and nothing hides it.
const SIGHT_FACING: f64 = 0.1;
/// Reference pixels this close to the silhouette edge or to an outline between a nearer and a
/// farther surface are not used: they blend the two, or belong to the other one.
const EDGE_GUARD: usize = 2;
/// Texels between neighbouring UV islands, at least. Each island is drawn half a texel past its
/// edge and a bilinear sample at the edge reads one texel past it.
const ISLAND_GAP: f64 = 3.0;

const EMPTY: u8 = 0;
const SEEN: u8 = 1;
const UNSEEN: u8 = 2;
const FILLED: u8 = 3;
const GUTTER: u8 = 4;
/// Hidden at close range in the view it faces: an intake, a slot, the gap behind another part.
const RECESS: u8 = 5;
/// How much darker a recess is than the part's mean colour.
const RECESS_SHADE: f64 = 0.5;

#[derive(Debug, Clone, Copy)]
pub struct BakeOptions {
    /// Texture side in pixels for the part with the largest surface; smaller parts get smaller textures.
    pub size: usize,
    /// Dihedral angle in degrees above which the unwrap cuts a seam.
    pub angle_deg: f64,
    /// Gap between UV islands as a share of the texture side.
    pub margin: f32,
}

impl Default for BakeOptions {
    fn default() -> Self {
        BakeOptions { size: 2048, angle_deg: 45.0, margin: 0.006 }
    }
}

struct Tri {
    p: [Vec3; 3],
    uv: [[f64; 2]; 3],
    n: Vec3,
    fallback: [u8; 3],
}

/// One part with its unwrapped mesh and baked texture.
pub struct BakedPart {
    pub name: String,
    /// Triangulated copy of the part carrying the UVs the texture was baked for.
    pub mesh: PolyMesh,
    pub texture: ViewImage,
    /// Share of the part's texels coloured straight from a reference image.
    pub seen: f64,
    /// Where each texel's colour came from: `1 + view index` for a reference view, or one of the
    /// `SRC_*` codes; 0 outside the islands.
    pub source: Vec<u8>,
    tris: Vec<Tri>,
}

/// In plain sight of some view, but none gives it a pixel to trust (too close to the silhouette or
/// to a nearer part's outline, or seen at a grazing angle); coloured by its neighbours.
pub const SRC_GUARD: u8 = 200;
/// Hidden at close range in the view it faces.
pub const SRC_RECESS: u8 = 201;
/// Copied from the other face of a thin part.
pub const SRC_THROUGH: u8 = 202;
/// Spread from neighbouring texels.
pub const SRC_NEIGHBOUR: u8 = 203;
/// The part's mean colour (or its material colour).
pub const SRC_MEAN: u8 = 204;

pub struct Bake {
    pub parts: Vec<BakedPart>,
    /// Share of all surface texels coloured straight from a reference image.
    pub seen: f64,
    /// View name and its share of the texels coloured from references.
    pub by_view: Vec<(String, f64)>,
    /// Share of the surface texels per source: each view, then `untrusted pixel`, `recess`, `other face`, `neighbours`, `mean colour`.
    pub sources: Vec<(String, f64)>,
}

/// Calls `f(x, y, barycentric)` for every pixel of a `w` x `h` grid whose centre lies inside the
/// triangle, or within `grow` pixels of it.
fn raster(p: [(f64, f64); 3], w: usize, h: usize, grow: f64, mut f: impl FnMut(usize, usize, [f64; 3])) {
    let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
    if !area.is_finite() || area.abs() < 1e-12 || w == 0 || h == 0 {
        return;
    }
    let min = |a: f64, b: f64, c: f64| a.min(b).min(c);
    let max = |a: f64, b: f64, c: f64| a.max(b).max(c);
    let x0 = (min(p[0].0, p[1].0, p[2].0) - grow - 0.5).floor().max(0.0) as usize;
    let y0 = (min(p[0].1, p[1].1, p[2].1) - grow - 0.5).floor().max(0.0) as usize;
    let x1 = ((max(p[0].0, p[1].0, p[2].0) + grow).ceil().max(0.0) as usize).min(w - 1);
    let y1 = ((max(p[0].1, p[1].1, p[2].1) + grow).ceil().max(0.0) as usize).min(h - 1);
    let len = |a: (f64, f64), b: (f64, f64)| ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt().max(1e-12);
    // Distance from an edge, in pixels, per unit of the barycentric coordinate opposite to it.
    let reach = [area.abs() / len(p[1], p[2]), area.abs() / len(p[2], p[0]), area.abs() / len(p[0], p[1])];
    for y in y0..=y1 {
        for x in x0..=x1 {
            let (cx, cy) = (x as f64 + 0.5, y as f64 + 0.5);
            let edge = |a: (f64, f64), b: (f64, f64)| ((b.0 - a.0) * (cy - a.1) - (b.1 - a.1) * (cx - a.0)) / area;
            let b = [edge(p[1], p[2]), edge(p[2], p[0]), edge(p[0], p[1])];
            if (0..3).all(|i| b[i] * reach[i] >= -grow - 1e-9) {
                let c = b.map(|v| v.max(0.0));
                let s = c[0] + c[1] + c[2];
                f(x, y, c.map(|v| v / s));
            }
        }
    }
}

fn mix(b: [f64; 3], p: &[Vec3; 3]) -> Vec3 {
    p[0] * b[0] + p[1] * b[1] + p[2] * b[2]
}

/// A reference view as a camera: its picture, the mapping from model space to its pixels, and the
/// depth of the model's nearest surface at every pixel.
struct Cam<'a> {
    view: &'a RefView,
    right: Vec3,
    up: Vec3,
    fwd: Vec3,
    u0: f64,
    v1: f64,
    /// Pixels per model unit across and down.
    scale: (f64, f64),
    w: usize,
    h: usize,
    depth: Vec<f32>,
    /// The nearest and the farthest depth within `EDGE_GUARD` pixels.
    nearest: Vec<f32>,
    farthest: Vec<f32>,
    safe: Mask,
    /// Model units per pixel.
    px: f64,
    /// Depth tolerances in model units: on the surface, and before something nearer counts as another part.
    slack: f64,
    part_gap: f64,
    align: Vec<&'a Align>,
}

impl<'a> Cam<'a> {
    fn new(view: &'a RefView, align: &'a [Align], tris: &[[Vec3; 3]], diag: f64) -> Result<Cam<'a>, String> {
        let (right, up) = camera_axes(view.yaw, view.pitch);
        let fwd = up.cross(right);
        let (mut u0, mut u1, mut v0, mut v1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for p in tris.iter().flatten() {
            let (u, v) = (p.dot(right), p.dot(up));
            (u0, u1, v0, v1) = (u0.min(u), u1.max(u), v0.min(v), v1.max(v));
        }
        if !(u1 - u0 > 1e-12 && v1 - v0 > 1e-12) {
            return Err(format!("view '{}': the model is flat from this side", view.name));
        }
        let (w, h) = (view.mask.w, view.mask.h);
        let scale = (w as f64 / (u1 - u0), h as f64 / (v1 - v0));
        let mut cam = Cam {
            view,
            right,
            up,
            fwd,
            u0,
            v1,
            scale,
            w,
            h,
            depth: vec![f32::INFINITY; w * h],
            nearest: Vec::new(),
            farthest: Vec::new(),
            safe: view.mask.erode(EDGE_GUARD),
            px: (1.0 / scale.0).max(1.0 / scale.1),
            slack: 0.0015 * diag,
            part_gap: 0.012 * diag,
            align: align.iter().filter(|a| a.view == view.name).collect(),
        };
        for t in tris {
            let q = [cam.project(t[0]), cam.project(t[1]), cam.project(t[2])];
            let depth = &mut cam.depth;
            raster([(q[0].0, q[0].1), (q[1].0, q[1].1), (q[2].0, q[2].1)], w, h, 0.5, |x, y, b| {
                let d = (b[0] * q[0].2 + b[1] * q[1].2 + b[2] * q[2].2) as f32;
                if d < depth[y * w + x] {
                    depth[y * w + x] = d;
                }
            });
        }
        // Minimum and maximum over a square window, one axis at a time.
        let g = EDGE_GUARD;
        let window = |start: f32, pick: fn(f32, f32) -> f32| -> Vec<f32> {
            let mut rows = cam.depth.clone();
            for y in 0..h {
                for x in 0..w {
                    rows[y * w + x] = (x.saturating_sub(g)..=(x + g).min(w - 1)).map(|q| cam.depth[y * w + q]).fold(start, pick);
                }
            }
            let mut out = rows.clone();
            for y in 0..h {
                for x in 0..w {
                    out[y * w + x] = (y.saturating_sub(g)..=(y + g).min(h - 1)).map(|q| rows[q * w + x]).fold(start, pick);
                }
            }
            out
        };
        (cam.nearest, cam.farthest) = (window(f32::INFINITY, f32::min), window(f32::NEG_INFINITY, f32::max));
        Ok(cam)
    }

    /// Whether a pixel next to (`ix`, `iy`) shows a surface at depth `d`, give or take `tol`.
    fn shown_beside(&self, ix: usize, iy: usize, d: f64, tol: f64) -> bool {
        (iy.saturating_sub(1)..=(iy + 1).min(self.h - 1))
            .any(|y| (ix.saturating_sub(1)..=(ix + 1).min(self.w - 1)).any(|x| (self.depth[y * self.w + x] as f64 - d).abs() <= tol))
    }

    /// Pixel position (continuous) and depth of a model point.
    fn project(&self, p: Vec3) -> (f64, f64, f64) {
        ((p.dot(self.right) - self.u0) * self.scale.0, (self.v1 - p.dot(self.up)) * self.scale.1, p.dot(self.fwd))
    }

    /// How squarely a surface with normal `n` faces this view (cosine; negative when facing away).
    fn facing(&self, n: Vec3) -> f64 {
        -n.dot(self.fwd)
    }

    /// The picture's colour at model point `p` on a surface with normal `n`, when this view sees it.
    fn sample(&self, p: Vec3, n: Vec3) -> Option<[f64; 3]> {
        match self.look(p, n, MIN_FACING) {
            Look::Colour(c) => Some(c),
            _ => None,
        }
    }

    /// What this view makes of model point `p` on a surface with normal `n`.
    fn look(&self, p: Vec3, n: Vec3, min_facing: f64) -> Look {
        let c = self.facing(n);
        if c < min_facing {
            return Look::Away;
        }
        let (x, y, d) = self.project(p);
        if !(x >= 0.0 && y >= 0.0 && x < self.w as f64 && y < self.h as f64) {
            return Look::Away;
        }
        let (ix, iy) = (x as usize, y as usize);
        // A slanted surface changes depth across one pixel; allow for it.
        let slope = self.px * (1.0 - c * c).max(0.0).sqrt() / c;
        let eps = self.slack + 1.5 * slope;
        if d > self.depth[iy * self.w + ix] as f64 + eps {
            // The pixel shows something nearer. A pixel holds one depth, and a part is drawn half
            // a pixel past its outline, so a point within a pixel of a nearer part's outline lands
            // in a pixel that shows the part. When the next pixel shows the point's own surface
            // it is in plain sight, beside the outline, not behind the part.
            return if self.shown_beside(ix, iy, d, eps + slope) { Look::Untrusted } else { Look::Hidden };
        }
        // An outline within the guard: of a nearer part across this surface, or of this surface
        // against something well behind it. The pixels along it blend the two.
        let step = eps + 3.0 * slope + self.part_gap;
        if (self.nearest[iy * self.w + ix] as f64) < d - step || (self.farthest[iy * self.w + ix] as f64) > d + step {
            return Look::Untrusted;
        }
        // Seen. The colour comes from where this view draws the point, which an alignment rule may move.
        let (x, y) = match self.align.is_empty() {
            true => (x, y),
            false => {
                let q = self.project(self.align.iter().fold(p, |q, a| a.apply(q)));
                (q.0, q.1)
            }
        };
        if !(x >= 0.0 && y >= 0.0 && x < self.w as f64 && y < self.h as f64) || !self.safe.at(x as i64, y as i64) {
            return Look::Untrusted;
        }
        Look::Colour(bilinear(&self.view.rgb, self.w, self.h, x - 0.5, y - 0.5))
    }
}

/// What a view makes of a point on the model.
enum Look {
    /// The surface faces away from the view, or lies outside its picture.
    Away,
    /// Something nearer hides it.
    Hidden,
    /// In plain sight, but the pixel is too close to the silhouette or to an outline between a
    /// nearer and a farther surface.
    Untrusted,
    Colour([f64; 3]),
}

/// Whether a point no view has in sight sits in a recess: the view it faces is blocked by something
/// closer than `reach` (the far wall of an intake, a part mounted just in front of it).
fn in_recess(cams: &[Cam], p: Vec3, n: Vec3, reach: f64) -> bool {
    let Some(front) = cams.iter().max_by(|a, b| a.facing(n).total_cmp(&b.facing(n))).filter(|c| c.facing(n) >= 0.7) else {
        return false;
    };
    let (x, y, d) = front.project(p);
    x >= 0.0 && y >= 0.0 && x < front.w as f64 && y < front.h as f64 && d - (front.depth[y as usize * front.w + x as usize] as f64) < reach
}

impl Cam<'_> {
    /// When this view looks at the back of the slab `p` lies on, no more than `max_thickness`
    /// behind it, the colour it shows there.
    fn through(&self, p: Vec3, n: Vec3, max_thickness: f64) -> Option<[f64; 3]> {
        let back = -self.facing(n);
        if back < 0.7 {
            return None;
        }
        let (x, y, d) = self.project(p);
        if !(x >= 0.0 && y >= 0.0 && x < self.w as f64 && y < self.h as f64) {
            return None;
        }
        let surface = self.depth[y as usize * self.w + x as usize] as f64;
        let t = (d - surface) / back;
        if !(t > 0.0 && t <= max_thickness) {
            return None;
        }
        self.sample(p - n * t, n * -1.0)
    }
}

/// Colour of a source code in the source map: reference views in greens and blues (copied), the
/// rest in warm colours (made up): guard yellow, recess black, other face orange, neighbours pink,
/// mean colour red.
pub fn source_colour(code: u8) -> [u8; 3] {
    const VIEWS: [[u8; 3]; 8] = [[40, 160, 70], [30, 110, 50], [60, 130, 220], [30, 80, 160], [120, 210, 190], [70, 150, 140], [150, 200, 90], [100, 100, 200]];
    match code {
        0 => [255, 255, 255],
        SRC_GUARD => [250, 220, 40],
        SRC_RECESS => [20, 20, 20],
        SRC_THROUGH => [240, 140, 30],
        SRC_NEIGHBOUR => [240, 130, 200],
        SRC_MEAN => [220, 40, 40],
        v => VIEWS[(v as usize - 1) % VIEWS.len()],
    }
}

/// Bilinear sample of an RGB image at continuous pixel coordinates (pixel centres at integers).
fn bilinear(rgb: &[u8], w: usize, h: usize, x: f64, y: f64) -> [f64; 3] {
    let (x, y) = (x.clamp(0.0, (w - 1) as f64), y.clamp(0.0, (h - 1) as f64));
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let at = |xx: usize, yy: usize, k: usize| rgb[(yy * w + xx) * 3 + k] as f64;
    [0, 1, 2].map(|k| {
        (at(x0, y0, k) * (1.0 - fx) + at(x1, y0, k) * fx) * (1.0 - fy) + (at(x0, y1, k) * (1.0 - fx) + at(x1, y1, k) * fx) * fy
    })
}

/// Give texels in state `target` the mean colour of their coloured neighbours, one ring per pass,
/// marking them `becomes`. Unseen texels take colour only from texels a reference coloured (directly
/// or through this fill); the gutter around the islands takes it from any texel of an island.
fn spread(rgb: &mut [u8], state: &mut [u8], s: usize, target: u8, becomes: u8, passes: usize) {
    let source = |v: u8| if target == EMPTY { v != EMPTY } else { v == SEEN || v == FILLED };
    for _ in 0..passes {
        let mut updates: Vec<(usize, [u8; 3])> = Vec::new();
        for y in 0..s {
            for x in 0..s {
                let i = y * s + x;
                if state[i] != target {
                    continue;
                }
                let (mut sum, mut n) = ([0u32; 3], 0u32);
                for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                    let (qx, qy) = (x as i64 + dx, y as i64 + dy);
                    if qx < 0 || qy < 0 || qx >= s as i64 || qy >= s as i64 {
                        continue;
                    }
                    let q = qy as usize * s + qx as usize;
                    if source(state[q]) {
                        for k in 0..3 {
                            sum[k] += rgb[q * 3 + k] as u32;
                        }
                        n += 1;
                    }
                }
                if n > 0 {
                    updates.push((i, sum.map(|c| (c / n) as u8)));
                }
            }
        }
        if updates.is_empty() {
            break;
        }
        for (i, c) in updates {
            rgb[i * 3..i * 3 + 3].copy_from_slice(&c);
            state[i] = becomes;
        }
    }
}

/// Colour every texel still `EMPTY` from the nearest coloured ones, so that no black is left to
/// darken the island edges in the smaller mip levels. Each level of a pyramid averages the
/// coloured texels of the level below; an empty texel takes the colour of the first level that
/// has one over it.
fn fill_empty(rgb: &mut [u8], state: &[u8], s: usize) {
    // A cell: the sum of the colours in it and how many there are.
    type Cell = ([u32; 3], u32);
    // Per level: its side and its cells.
    let mut levels: Vec<(usize, Vec<Cell>)> = Vec::new();
    let base: Vec<Cell> = (0..s * s).map(|i| if state[i] == EMPTY { ([0; 3], 0) } else { ([0, 1, 2].map(|k| rgb[i * 3 + k] as u32), 1) }).collect();
    levels.push((s, base));
    while levels[levels.len() - 1].0 > 1 {
        let (side, below) = &levels[levels.len() - 1];
        let half = side.div_ceil(2);
        let mut level = vec![([0u32; 3], 0u32); half * half];
        for y in 0..*side {
            for x in 0..*side {
                let (c, n) = below[y * side + x];
                if n > 0 {
                    let cell = &mut level[(y / 2) * half + x / 2];
                    // Each cell counts once, whatever it holds, so the sums stay small.
                    cell.0 = [0, 1, 2].map(|k| cell.0[k] + c[k] / n);
                    cell.1 += 1;
                }
            }
        }
        levels.push((half, level));
    }
    for i in (0..s * s).filter(|i| state[*i] == EMPTY) {
        let (mut x, mut y) = (i % s, i / s);
        for (side, level) in &levels[1..] {
            (x, y) = (x / 2, y / 2);
            let (c, n) = level[y * side + x];
            if n > 0 {
                rgb[i * 3..i * 3 + 3].copy_from_slice(&c.map(|v| (v / n) as u8));
                break;
            }
        }
    }
}

/// Side in pixels of a part's texture: by its share of the largest part's surface.
fn texture_side(area: f64, largest: f64, size: usize) -> usize {
    let want = size as f64 * (area / largest).sqrt();
    (want.ceil() as usize).next_power_of_two().clamp(64.min(size), size)
}

impl RefSet {
    /// Bake this reference set onto `parts` (name and mesh, in model coordinates).
    pub fn bake(&self, parts: &[(&str, &PolyMesh)], opts: &BakeOptions) -> Result<Bake, String> {
        if parts.is_empty() {
            return Err("the model has no parts to texture".into());
        }
        if !(16..=8192).contains(&opts.size) {
            return Err(format!("texture size must be between 16 and 8192 (got {})", opts.size));
        }
        struct Prepared {
            name: String,
            mesh: PolyMesh,
            tris: Vec<Tri>,
            /// Texture side in pixels.
            side: usize,
        }
        let triangulated: Vec<PolyMesh> = parts
            .iter()
            .map(|(_, mesh)| {
                let mut m = mesh.triangulated();
                m.assembly = mesh.assembly;
                m
            })
            .collect();
        let surface = |m: &PolyMesh| -> f64 {
            let area = |f: &forma_core::Face| (m.verts[f.verts[1]] - m.verts[f.verts[0]]).cross(m.verts[f.verts[2]] - m.verts[f.verts[0]]).len_sq().sqrt() / 2.0;
            m.faces.iter().filter(|f| f.verts.len() == 3).map(area).filter(|a| a.is_finite()).sum()
        };
        let largest_surface = triangulated.iter().map(surface).fold(0.0, f64::max);
        let mut prepared: Vec<Prepared> = Vec::new();
        for ((name, _), mut m) in parts.iter().zip(triangulated) {
            // The gap between islands is a share of the texture side; in a small texture the
            // default is under a texel, and neighbouring islands would share texels.
            let mut side = texture_side(surface(&m), largest_surface.max(1e-300), opts.size);
            let margin = opts.margin.max((ISLAND_GAP / side as f64) as f32);
            let stats = unwrap_lscm(&mut m, opts.angle_deg, margin).map_err(|e| format!("part '{name}': {e}"))?;
            // The unwrap narrows the gap when there are many islands; a larger texture restores it.
            let gap = (margin as f64).min(0.05).min((0.45 / stats.charts.max(1) as f64).sqrt());
            while gap * (side as f64) < ISLAND_GAP - 1e-6 && side < opts.size {
                side *= 2;
            }
            let mut tris = Vec::with_capacity(m.faces.len());
            for f in &m.faces {
                if f.verts.len() != 3 || f.uvs.len() != 3 {
                    return Err(format!("part '{name}': the unwrap left a face without UVs"));
                }
                let p = [m.verts[f.verts[0]], m.verts[f.verts[1]], m.verts[f.verts[2]]];
                let n = (p[1] - p[0]).cross(p[2] - p[0]);
                let len = n.len_sq().sqrt();
                if len.is_nan() || len <= 1e-14 {
                    continue;
                }
                let colour = m.materials.get(f.mat_id as usize).map(|mat| mat.color).unwrap_or([0.8, 0.8, 0.8, 1.0]);
                // Vertex colours multiply the material in linear light (glTF). The texture replaces
                // both, so the colour a texel falls back to is their product.
                let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
                let srgb = |c: f32| if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
                let tint = |k: usize| if f.colors.len() == 3 { f.colors.iter().map(|c| lin(c[k].clamp(0.0, 1.0))).sum::<f32>() / 3.0 } else { 1.0 };
                tris.push(Tri {
                    p,
                    uv: [0, 1, 2].map(|k| [f.uvs[k][0] as f64, f.uvs[k][1] as f64]),
                    n: n * (1.0 / len),
                    fallback: [0, 1, 2].map(|k| (srgb(lin(colour[k].clamp(0.0, 1.0)) * tint(k)).clamp(0.0, 1.0) * 255.0).round() as u8),
                });
            }
            // Left on the mesh they would be exported as COLOR_0 and tint the baked texture again.
            for f in &mut m.faces {
                f.colors.clear();
            }
            if tris.is_empty() {
                return Err(format!("part '{name}' has no faces to texture"));
            }
            prepared.push(Prepared { name: name.to_string(), mesh: m, tris, side });
        }

        let all: Vec<[Vec3; 3]> = prepared.iter().flat_map(|p| p.tris.iter().map(|t| t.p)).collect();
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in all.iter().flatten() {
            for (a, c) in [p.x, p.y, p.z].into_iter().enumerate() {
                lo[a] = lo[a].min(c);
                hi[a] = hi[a].max(c);
            }
        }
        let diag = (0..3).map(|a| (hi[a] - lo[a]).powi(2)).sum::<f64>().sqrt();
        let cams: Vec<Cam> = self.views.iter().map(|v| Cam::new(v, &self.align, &all, diag)).collect::<Result<_, _>>()?;

        let mut used = vec![0usize; cams.len()];
        let mut counts = [0usize; 256];
        let (mut total_seen, mut total_covered) = (0usize, 0usize);
        let mut out = Vec::with_capacity(prepared.len());
        for part in prepared {
            let s = part.side;
            let mut rgb = vec![0u8; s * s * 3];
            let mut state = vec![EMPTY; s * s];
            let mut source = vec![0u8; s * s];
            for t in &part.tris {
                // The views that face this triangle well enough to colour it.
                let facing: Vec<(usize, f64)> = cams.iter().enumerate().map(|(ci, cam)| (ci, cam.facing(t.n))).filter(|v| v.1 >= MIN_FACING).collect();
                let texel = [0, 1, 2].map(|k| (t.uv[k][0] * s as f64, t.uv[k][1] * s as f64));
                raster(texel, s, s, 0.5, |x, y, b| {
                    let i = y * s + x;
                    let p = mix(b, &t.p);
                    // Every view that sees the point; the one facing it best colours it, blended
                    // with any that face it nearly as well.
                    let seen_by: Vec<(usize, f64, [f64; 3])> = facing.iter().filter_map(|&(ci, f)| cams[ci].sample(p, t.n).map(|c| (ci, f, c))).collect();
                    if let Some(&(lead, best, _)) = seen_by.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                        let (mut sum, mut total) = ([0.0; 3], 0.0);
                        for (_, f, c) in &seen_by {
                            let w = ((f / best - TIE) / (1.0 - TIE)).clamp(0.0, 1.0).powi(2);
                            for k in 0..3 {
                                sum[k] += w * c[k];
                            }
                            total += w;
                        }
                        if state[i] != SEEN {
                            used[lead] += 1;
                        }
                        rgb[i * 3..i * 3 + 3].copy_from_slice(&sum.map(|v| (v / total).round().clamp(0.0, 255.0) as u8));
                        state[i] = SEEN;
                        source[i] = lead as u8 + 1;
                        return;
                    }
                    if state[i] == SEEN || state[i] == FILLED || state[i] == RECESS {
                        return;
                    }
                    // Unseen. A recess goes dark; the hidden face of a thin part (a fin, a pod wall)
                    // takes the picture of its other face; anything else is filled in afterwards.
                    let reach = 0.12 * diag;
                    if cams.iter().any(|cam| matches!(cam.look(p, t.n, SIGHT_FACING), Look::Untrusted | Look::Colour(_))) {
                        // In plain sight, but no view gives it a pixel to trust (an outline, a
                        // grazing angle): its neighbours colour it.
                        if state[i] == EMPTY {
                            rgb[i * 3..i * 3 + 3].copy_from_slice(&t.fallback);
                            state[i] = UNSEEN;
                            source[i] = SRC_GUARD;
                        }
                    } else if in_recess(&cams, p, t.n, reach) {
                        rgb[i * 3..i * 3 + 3].copy_from_slice(&t.fallback.map(|c| (c as f64 * RECESS_SHADE) as u8));
                        state[i] = RECESS;
                        source[i] = SRC_RECESS;
                    } else if let Some(c) = cams.iter().find_map(|cam| cam.through(p, t.n, reach)) {
                        rgb[i * 3..i * 3 + 3].copy_from_slice(&c.map(|v| v.round().clamp(0.0, 255.0) as u8));
                        state[i] = FILLED;
                        source[i] = SRC_THROUGH;
                    } else if state[i] == EMPTY {
                        rgb[i * 3..i * 3 + 3].copy_from_slice(&t.fallback);
                        state[i] = UNSEEN;
                        source[i] = SRC_MEAN;
                    }
                });
            }
            let seen = state.iter().filter(|v| **v == SEEN).count();
            let covered = state.iter().filter(|v| **v != EMPTY).count();
            total_seen += seen;
            total_covered += covered;
            // Where no reference reaches, the part's own mean reference colour sits better beside
            // the baked lighting than the flat material colour; keep the material when too little was seen.
            if seen * 20 >= covered.max(1) {
                let mut sum = [0u64; 3];
                for i in (0..s * s).filter(|i| state[*i] == SEEN) {
                    for k in 0..3 {
                        sum[k] += rgb[i * 3 + k] as u64;
                    }
                }
                let mean = sum.map(|c| (c / seen as u64) as u8);
                for i in 0..s * s {
                    match state[i] {
                        UNSEEN => rgb[i * 3..i * 3 + 3].copy_from_slice(&mean),
                        RECESS => rgb[i * 3..i * 3 + 3].copy_from_slice(&mean.map(|c| (c as f64 * RECESS_SHADE) as u8)),
                        _ => {}
                    }
                }
            }
            spread(&mut rgb, &mut state, s, UNSEEN, FILLED, (s / 32).max(8));
            for i in 0..s * s {
                if state[i] == FILLED && source[i] == SRC_MEAN {
                    source[i] = SRC_NEIGHBOUR;
                }
                if source[i] != 0 {
                    counts[source[i] as usize] += 1;
                }
            }
            spread(&mut rgb, &mut state, s, EMPTY, GUTTER, 4);
            fill_empty(&mut rgb, &state, s);
            out.push(BakedPart {
                name: part.name,
                mesh: part.mesh,
                texture: ViewImage { w: s as u32, h: s as u32, rgb },
                seen: seen as f64 / covered.max(1) as f64,
                source,
                tris: part.tris,
            });
        }
        let used_total = used.iter().sum::<usize>().max(1) as f64;
        Ok(Bake {
            parts: out,
            seen: total_seen as f64 / total_covered.max(1) as f64,
            by_view: cams.iter().zip(&used).map(|(c, n)| (c.view.name.clone(), *n as f64 / used_total)).collect(),
            sources: cams
                .iter()
                .enumerate()
                .map(|(i, c)| (c.view.name.clone(), counts[i + 1]))
                .chain([("untrusted pixel", SRC_GUARD), ("recess", SRC_RECESS), ("other face", SRC_THROUGH), ("neighbours", SRC_NEIGHBOUR), ("mean colour", SRC_MEAN)].map(|(n, c)| (n.to_string(), counts[c as usize])))
                .map(|(n, c)| (n, c as f64 / total_covered.max(1) as f64))
                .collect(),
        })
    }
}

impl Bake {
    /// Unlit picture of the textured model through a window of the `right`/`up` plane.
    #[expect(clippy::too_many_arguments, reason = "one camera window: two axes, their span, the image size and two colour options")]
    fn window(&self, right: Vec3, up: Vec3, span: [f64; 4], w: usize, h: usize, background: [u8; 3], by_source: bool) -> ViewImage {
        const SS: usize = 2;
        let (bw, bh) = (w * SS, h * SS);
        let fwd = up.cross(right);
        let [u0, u1, v0, v1] = span;
        let (sx, sy) = (bw as f64 / (u1 - u0), bh as f64 / (v1 - v0));
        let mut depth = vec![f32::INFINITY; bw * bh];
        let mut big: Vec<u8> = background.iter().copied().cycle().take(bw * bh * 3).collect();
        for part in &self.parts {
            let (ts, tex) = (part.texture.w as usize, &part.texture.rgb);
            for t in &part.tris {
                let q = [0, 1, 2].map(|k| ((t.p[k].dot(right) - u0) * sx, (v1 - t.p[k].dot(up)) * sy));
                let d = [0, 1, 2].map(|k| t.p[k].dot(fwd));
                raster(q, bw, bh, 0.0, |x, y, b| {
                    let z = (b[0] * d[0] + b[1] * d[1] + b[2] * d[2]) as f32;
                    let i = y * bw + x;
                    if z < depth[i] {
                        depth[i] = z;
                        let u = b[0] * t.uv[0][0] + b[1] * t.uv[1][0] + b[2] * t.uv[2][0];
                        let v = b[0] * t.uv[0][1] + b[1] * t.uv[1][1] + b[2] * t.uv[2][1];
                        let c = match by_source {
                            false => bilinear(tex, ts, ts, u * ts as f64 - 0.5, v * ts as f64 - 0.5),
                            true => {
                                let at = |f: f64| ((f * ts as f64) as usize).min(ts - 1);
                                source_colour(part.source[at(v) * ts + at(u)]).map(f64::from)
                            }
                        };
                        big[i * 3..i * 3 + 3].copy_from_slice(&c.map(|v| v.round().clamp(0.0, 255.0) as u8));
                    }
                });
            }
        }
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                for k in 0..3 {
                    let mut sum = 0usize;
                    for yy in 0..SS {
                        for xx in 0..SS {
                            sum += big[((y * SS + yy) * bw + x * SS + xx) * 3 + k] as usize;
                        }
                    }
                    rgb.push((sum / (SS * SS)) as u8);
                }
            }
        }
        ViewImage { w: w as u32, h: h as u32, rgb }
    }

    /// Extent of the model on the `right`/`up` plane: `[u0, u1, v0, v1]`.
    fn span(&self, right: Vec3, up: Vec3) -> [f64; 4] {
        let mut s = [f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY];
        for p in self.parts.iter().flat_map(|p| p.tris.iter()).flat_map(|t| t.p.iter()) {
            let (u, v) = (p.dot(right), p.dot(up));
            s = [s[0].min(u), s[1].max(u), s[2].min(v), s[3].max(v)];
        }
        s
    }

    /// Unlit orthographic picture of the textured model from `yaw`/`pitch` (as `forma render`),
    /// `width` pixels wide with a small border.
    pub fn render(&self, yaw: f64, pitch: f64, width: usize, background: [u8; 3]) -> ViewImage {
        let (right, up) = camera_axes(yaw, pitch);
        let [u0, u1, v0, v1] = self.span(right, up);
        let pad = 0.04 * (u1 - u0).max(v1 - v0);
        let span = [u0 - pad, u1 + pad, v0 - pad, v1 + pad];
        let width = width.max(8);
        let height = ((width as f64 * (span[3] - span[2]) / (span[1] - span[0])).round() as usize).max(8);
        self.window(right, up, span, width, height, background, false)
    }

    /// As [`Bake::render`], coloured by where each texel's colour came from ([`source_colour`]).
    pub fn render_sources(&self, yaw: f64, pitch: f64, width: usize) -> ViewImage {
        let (right, up) = camera_axes(yaw, pitch);
        let [u0, u1, v0, v1] = self.span(right, up);
        let pad = 0.04 * (u1 - u0).max(v1 - v0);
        let span = [u0 - pad, u1 + pad, v0 - pad, v1 + pad];
        let width = width.max(8);
        let height = ((width as f64 * (span[3] - span[2]) / (span[1] - span[0])).round() as usize).max(8);
        self.window(right, up, span, width, height, [255, 255, 255], true)
    }

    /// One row per reference view: the reference, then the textured model framed the same way.
    pub fn sheet(&self, refs: &RefSet) -> ViewImage {
        let rows: Vec<[ViewImage; 2]> = refs
            .views
            .iter()
            .map(|v| {
                let (right, up) = camera_axes(v.yaw, v.pitch);
                let long = v.mask.w.max(v.mask.h).max(1);
                let (w, h) = ((v.mask.w * 640 / long).max(1), (v.mask.h * 640 / long).max(1));
                [
                    ViewImage { w: v.mask.w as u32, h: v.mask.h as u32, rgb: v.rgb.clone() },
                    self.window(right, up, self.span(right, up), w, h, [255, 255, 255], false),
                ]
            })
            .collect();
        contact_sheet(&rows)
    }

    /// The model as `.glb` with one embedded PNG texture per part. `unlit` marks the materials
    /// `KHR_materials_unlit`, for references that already carry their own lighting.
    pub fn glb(&self, opts: &GlbOptions, unlit: bool) -> Result<Vec<u8>, String> {
        let nodes: Vec<GlbNode> =
            self.parts.iter().map(|p| GlbNode { name: &p.name, mesh: &p.mesh, translation: [0.0; 3], extras: None }).collect();
        let glb = write_glb_nodes(&nodes, opts)?;
        let bad = || "unexpected GLB layout from the exporter".to_string();
        let word = |o: usize| glb.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        let json_len = word(12).ok_or_else(bad)?;
        let json_end = 20 + json_len;
        let bin_len = word(json_end).ok_or_else(bad)?;
        if glb.get(0..4) != Some(b"glTF") || glb.get(16..20) != Some(b"JSON") || glb.get(json_end + 4..json_end + 8) != Some(b"BIN\0") {
            return Err(bad());
        }
        let mut doc: serde_json::Value = serde_json::from_slice(&glb[20..json_end]).map_err(|e| format!("GLB JSON: {e}"))?;
        let mut bin = glb.get(json_end + 8..json_end + 8 + bin_len).ok_or_else(bad)?.to_vec();

        let list = |doc: &serde_json::Value, key: &str| -> Vec<serde_json::Value> {
            doc.get(key).and_then(|v| v.as_array()).cloned().unwrap_or_default()
        };
        let mut views = list(&doc, "bufferViews");
        let mut materials = list(&doc, "materials");
        let mut meshes = list(&doc, "meshes");
        let gltf_nodes = list(&doc, "nodes");
        let (mut images, mut textures) = (Vec::new(), Vec::new());
        for (ti, part) in self.parts.iter().enumerate() {
            while bin.len() % 4 != 0 {
                bin.push(0);
            }
            let png = png_bytes(&part.texture);
            views.push(serde_json::json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": png.len()}));
            bin.extend_from_slice(&png);
            images.push(serde_json::json!({"bufferView": views.len() - 1, "mimeType": "image/png", "name": part.name}));
            textures.push(serde_json::json!({"sampler": 0, "source": ti}));

            let mesh_index = gltf_nodes
                .iter()
                .find(|n| n.get("name").and_then(|v| v.as_str()) == Some(part.name.as_str()))
                .and_then(|n| n.get("mesh"))
                .and_then(|v| v.as_u64())
                .ok_or_else(bad)? as usize;
            let prims = meshes.get_mut(mesh_index).and_then(|m| m.get_mut("primitives")).and_then(|p| p.as_array_mut()).ok_or_else(bad)?;
            let mut remap: Vec<(Option<u64>, usize)> = Vec::new();
            for prim in prims {
                let old = prim.get("material").and_then(|v| v.as_u64());
                let new = match remap.iter().find(|r| r.0 == old) {
                    Some(r) => r.1,
                    None => {
                        let mut mat = old
                            .and_then(|i| materials.get(i as usize).cloned())
                            .unwrap_or_else(|| serde_json::json!({"pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.8}}));
                        let base = mat.get("name").and_then(|v| v.as_str()).unwrap_or("material").to_string();
                        mat["name"] = serde_json::json!(format!("{}:{base}", part.name));
                        let alpha = mat["pbrMetallicRoughness"]["baseColorFactor"][3].as_f64().unwrap_or(1.0);
                        mat["pbrMetallicRoughness"]["baseColorFactor"] = serde_json::json!([1.0, 1.0, 1.0, alpha]);
                        mat["pbrMetallicRoughness"]["baseColorTexture"] = serde_json::json!({"index": ti});
                        if unlit {
                            mat["extensions"]["KHR_materials_unlit"] = serde_json::json!({});
                        }
                        materials.push(mat);
                        remap.push((old, materials.len() - 1));
                        materials.len() - 1
                    }
                };
                prim["material"] = serde_json::json!(new);
            }
        }
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        doc["bufferViews"] = serde_json::Value::Array(views);
        doc["materials"] = serde_json::Value::Array(materials);
        doc["meshes"] = serde_json::Value::Array(meshes);
        doc["images"] = serde_json::Value::Array(images);
        doc["textures"] = serde_json::Value::Array(textures);
        // Linear filtering with mipmaps, clamped: the islands do not tile.
        doc["samplers"] = serde_json::json!([{"magFilter": 9729, "minFilter": 9987, "wrapS": 33071, "wrapT": 33071}]);
        doc["buffers"][0]["byteLength"] = serde_json::json!(bin.len());
        if unlit {
            let mut used = list(&doc, "extensionsUsed");
            if !used.iter().any(|v| v == "KHR_materials_unlit") {
                used.push(serde_json::json!("KHR_materials_unlit"));
            }
            doc["extensionsUsed"] = serde_json::Value::Array(used);
        }

        let mut json = serde_json::to_vec(&doc).map_err(|e| format!("GLB JSON: {e}"))?;
        while json.len() % 4 != 0 {
            json.push(b' ');
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        Ok(out)
    }
}
