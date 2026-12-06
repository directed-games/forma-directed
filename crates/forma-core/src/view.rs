//! Single-camera CPU renderer for comparing a model against reference images: orthographic or
//! perspective camera at any yaw/pitch, smooth normals, metallic/roughness and emissive materials,
//! a sun with soft (PCSS) shadows, a uniform sky fill, an optional infinite ground plane, and
//! Blender's AgX view transform. Conventions follow a Blender scene: Z-up, sun strength in W/m²,
//! world (sky) strength as radiance, emission strength 1.
//!
//! Yaw 0 puts the camera on -Y looking toward +Y; yaw 45 is south-west. Pitch is the camera's
//! elevation above the horizon. The render is deterministic: the same meshes and options give
//! the same bytes.
//!
//! Extracted from upstream PR #33 (`wrong-nebula/forma`) without its texture, turntable and
//! animation parts, so it needs no image codecs.

use crate::math::Vec3;
use crate::mesh::PolyMesh;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Projection {
    Ortho,
    Persp,
}

/// Camera, light and output settings for [`render_view`].
#[derive(Debug, Clone)]
pub struct ViewOpts {
    pub projection: Projection,
    pub yaw_deg: f64,
    pub pitch_deg: f64,
    pub width: u32,
    pub height: u32,
    /// Margin multiplier when the view is framed automatically.
    pub fit: f64,
    /// Visible extent along the longer image side in world units (Blender `ortho_scale`); `None` frames the meshes.
    pub ortho_scale: Option<f64>,
    /// Vertical field of view for `Persp`.
    pub fov_deg: f64,
    /// Camera distance from the target for `Persp`; `None` frames the meshes.
    pub distance: Option<f64>,
    /// Point the camera looks at; `None` uses the framed centre.
    pub target: Option<Vec3>,
    /// Direction toward the sun; `None` puts it camera-left, mid-high (turns with the camera).
    pub sun_dir: Option<Vec3>,
    pub sun_color: [f64; 3],
    /// Irradiance in W/m² (Blender sun strength).
    pub sun_strength: f64,
    /// Sun disc angle in degrees; widens shadow penumbrae.
    pub sun_angle_deg: f64,
    pub sky_color: [f64; 3],
    pub sky_strength: f64,
    /// Albedo of an infinite ground plane, `None` for no ground (sky background).
    pub ground: Option<[f64; 3]>,
    /// Ground height; `None` uses the lowest mesh point.
    pub ground_z: Option<f64>,
    pub shadows: bool,
    /// Supersampling factor per axis (1..=4).
    pub supersample: u32,
    /// Exposure in stops.
    pub exposure: f64,
    /// Auto-smooth angle for meshes that never called `smooth()` or `flat()` (the scene's export default).
    pub default_smooth_deg: Option<f64>,
}

/// CLI flag names (without the dashes) that [`ViewOpts::set_opt`] accepts.
pub const VIEW_OPT_KEYS: &[&str] = &[
    "camera", "yaw", "pitch", "fit", "ortho-scale", "fov", "distance", "target", "sun", "sun-color", "sun-strength",
    "sun-angle", "sky", "sky-strength", "ground", "ground-z", "ss", "exposure", "width", "height", "size", "shadows",
];

impl ViewOpts {
    /// Set one option by its CLI flag name without the dashes (`yaw`, `ortho-scale`, `ground`, ...).
    /// Vectors and colours are `x,y,z`; `camera` is `ortho|persp`; `sun` also takes `camera-left`;
    /// `ground` also takes `none`; `size` sets width and height; `shadows` is `true|false`.
    pub fn set_opt(&mut self, key: &str, val: &str) -> Result<(), String> {
        let num = || val.trim().parse::<f64>().ok().filter(|x| x.is_finite()).ok_or_else(|| format!("{key} expects a number, got '{val}'"));
        let positive = || num().and_then(|x| if x > 0.0 { Ok(x) } else { Err(format!("{key} must be greater than 0, got '{val}'")) });
        let pixels = || positive().and_then(|x| if x.fract() == 0.0 && (16.0..=4096.0).contains(&x) { Ok(x as u32) } else { Err(format!("{key} expects a whole number of pixels from 16 to 4096, got '{val}'")) });
        let vec3 = || -> Result<Vec3, String> {
            let v: Vec<f64> = val.split(',').map(|p| p.trim().parse::<f64>().ok().filter(|x| x.is_finite())).collect::<Option<_>>().unwrap_or_default();
            match v[..] {
                [x, y, z] => Ok(Vec3::new(x, y, z)),
                _ => Err(format!("{key} expects x,y,z, got '{val}'")),
            }
        };
        let rgb = || vec3().map(|v| [v.x, v.y, v.z]);
        match key {
            "camera" => {
                self.projection = match val {
                    "ortho" => Projection::Ortho,
                    "persp" | "perspective" => Projection::Persp,
                    other => return Err(format!("camera must be ortho or persp, got '{other}'")),
                }
            }
            "yaw" => self.yaw_deg = num()?,
            "pitch" => self.pitch_deg = num()?,
            "fit" => self.fit = positive()?,
            "ortho-scale" => self.ortho_scale = Some(positive()?),
            "fov" => self.fov_deg = positive().and_then(|x| if (1.0..=170.0).contains(&x) { Ok(x) } else { Err(format!("fov expects degrees from 1 to 170, got '{val}'")) })?,
            "distance" => self.distance = Some(positive()?),
            "target" => self.target = Some(vec3()?),
            "sun" => {
                self.sun_dir = if val == "camera-left" {
                    None
                } else {
                    let d = vec3()?;
                    if d.len_sq() < 1e-18 {
                        return Err(format!("sun expects a non-zero direction, got '{val}'"));
                    }
                    Some(d)
                }
            }
            "sun-color" => self.sun_color = rgb()?,
            "sun-strength" => self.sun_strength = num()?,
            "sun-angle" => self.sun_angle_deg = num()?,
            "sky" => self.sky_color = rgb()?,
            "sky-strength" => self.sky_strength = num()?,
            "ground" => self.ground = if val == "none" { None } else { Some(rgb()?) },
            "ground-z" => self.ground_z = Some(num()?),
            "ss" => self.supersample = positive().and_then(|x| if x.fract() == 0.0 && x <= 4.0 { Ok(x as u32) } else { Err(format!("ss expects 1, 2, 3 or 4 samples per pixel side, got '{val}'")) })?,
            "exposure" => self.exposure = num()?,
            "width" => self.width = pixels()?,
            "height" => self.height = pixels()?,
            "size" => {
                self.width = pixels()?;
                self.height = self.width;
            }
            "shadows" => {
                self.shadows = match val {
                    "true" | "1" | "on" => true,
                    "false" | "0" | "off" => false,
                    other => return Err(format!("shadows must be true or false, got '{other}'")),
                }
            }
            other => return Err(format!("unknown view option '{other}'")),
        }
        Ok(())
    }
}

impl ViewOpts {
    /// Options that have no effect with the others as set: silently ignoring one hides a mistake
    /// (a `distance` that does nothing because the camera is still orthographic).
    pub fn check(&self) -> Result<(), String> {
        match self.projection {
            Projection::Ortho if self.distance.is_some() => Err("distance applies to a perspective camera; add camera=persp, or use ortho-scale to set the framing".into()),
            Projection::Persp if self.ortho_scale.is_some() => Err("ortho-scale applies to an orthographic camera; use distance and fov with camera=persp".into()),
            _ if self.ground_z.is_some() && self.ground.is_none() => Err("ground-z sets the height of the ground plane, which is off; add ground=r,g,b".into()),
            _ => Ok(()),
        }
    }
}

impl Default for ViewOpts {
    fn default() -> Self {
        Self {
            projection: Projection::Ortho,
            yaw_deg: 45.0,
            pitch_deg: 55.0,
            width: 768,
            height: 768,
            fit: 1.1,
            ortho_scale: None,
            fov_deg: 35.0,
            distance: None,
            target: None,
            sun_dir: None,
            sun_color: [1.0, 0.82, 0.58],
            sun_strength: 4.5,
            sun_angle_deg: 5.0,
            sky_color: [0.62, 0.74, 0.95],
            sky_strength: 0.9,
            ground: None,
            ground_z: None,
            shadows: true,
            supersample: 2,
            exposure: 0.0,
            default_smooth_deg: None,
        }
    }
}

impl ViewOpts {
    /// Direction from the target toward the camera.
    fn cam_dir(&self) -> Vec3 {
        let (y, p) = (self.yaw_deg.to_radians(), self.pitch_deg.to_radians());
        Vec3::new(-y.sin() * p.cos(), -y.cos() * p.cos(), p.sin())
    }

    /// Direction toward the sun: given, or camera-left and mid-high.
    pub fn sun(&self) -> Vec3 {
        if let Some(d) = self.sun_dir {
            return d.normalized();
        }
        let y = self.yaw_deg.to_radians();
        let fwd = Vec3::new(y.sin(), y.cos(), 0.0);
        let left = Vec3::new(-fwd.y, fwd.x, 0.0);
        ((left * 0.8 - fwd * 0.4).normalized() * 40.0 + Vec3::new(0.0, 0.0, 28.0)).normalized()
    }
}

/// An 8-bit RGB image, rows top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewImage {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
}

struct Tri {
    p: [Vec3; 3],
    n: [Vec3; 3],
    /// Linear per-corner vertex colours, which multiply the material's base colour as in glTF.
    c: Option<[[f64; 3]; 3]>,
    mat: usize,
}

struct Mat {
    base: [f64; 3],
    metallic: f64,
    roughness: f64,
    emissive: [f64; 3],
}

fn srgb_to_linear(c: f32) -> f64 {
    let c = (c as f64).clamp(0.0, 1.0);
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn view_mat(m: &crate::mesh::Material) -> Mat {
    let strength = (m.emissive_strength as f64).max(0.0);
    Mat {
        base: [0, 1, 2].map(|k| srgb_to_linear(m.color[k])),
        metallic: (m.metallic as f64).clamp(0.0, 1.0),
        roughness: (m.roughness as f64).clamp(0.02, 1.0),
        emissive: [0, 1, 2].map(|k| srgb_to_linear(m.emissive[k]) * strength),
    }
}

/// Collect triangles and materials from the meshes.
fn gather(meshes: &[&PolyMesh], default_smooth_deg: Option<f64>) -> (Vec<Tri>, Vec<Mat>) {
    let mut tris = Vec::new();
    let mut mats: Vec<Mat> = Vec::new();
    for m in meshes {
        let base_slot = mats.len();
        if m.materials.is_empty() {
            mats.push(view_mat(&crate::mesh::Material::default()));
        }
        mats.extend(m.materials.iter().map(view_mat));
        let n_mats = mats.len() - base_slot;
        let settings = crate::export_opts::ExportSettings { smooth_deg: default_smooth_deg, ..Default::default() };
        let (angle, weighted) = crate::export_opts::effective_smoothing(m, &settings);
        let normals = m.compute_corner_normals_with(angle, weighted);
        for (fi, f) in m.faces.iter().enumerate() {
            for [a, b, c] in m.triangulate_face_corners(fi) {
                let corners = [a, b, c];
                let p = corners.map(|ci| m.verts[f.verts[ci]]);
                if !p.iter().all(|q| q.is_finite()) {
                    continue;
                }
                let c = (f.colors.len() == f.verts.len())
                    .then(|| corners.map(|ci| [0, 1, 2].map(|k| if f.colors[ci][k].is_finite() { srgb_to_linear(f.colors[ci][k]) } else { 1.0 })));
                tris.push(Tri {
                    p,
                    n: corners.map(|ci| normals[fi][ci]),
                    c,
                    mat: base_slot + (f.mat_id as usize).min(n_mats.saturating_sub(1)),
                });
            }
        }
    }
    (tris, mats)
}

/// Orthonormal basis (right, up, forward) looking along `fwd` with Z as world up.
fn basis(fwd: Vec3) -> (Vec3, Vec3, Vec3) {
    basis_or(fwd, Vec3::new(1.0, 0.0, 0.0))
}

/// [`basis`] with the `right` vector to use when `fwd` is vertical and Z cannot define it.
fn basis_or(fwd: Vec3, vertical_right: Vec3) -> (Vec3, Vec3, Vec3) {
    let f = fwd.normalized();
    let mut r = f.cross(Vec3::new(0.0, 0.0, 1.0));
    if r.len_sq() < 1e-12 {
        r = vertical_right;
    }
    let r = r.normalized();
    (r, r.cross(f), f)
}

struct Camera {
    persp: bool,
    eye: Vec3,
    target: Vec3,
    right: Vec3,
    up: Vec3,
    fwd: Vec3,
    /// Half extents of the view (ortho: world units; persp: tan of half-angles).
    half_w: f64,
    half_h: f64,
    /// Ortho only: how far behind the target view rays start.
    back: f64,
    w: u32,
    h: u32,
}

impl Camera {
    /// Screen position (pixels), view depth and 1/w for a world point.
    fn project(&self, p: Vec3) -> (f64, f64, f64, f64) {
        if self.persp {
            let d = p - self.eye;
            let z = d.dot(self.fwd).max(1e-6);
            let x = d.dot(self.right) / (z * self.half_w);
            let y = d.dot(self.up) / (z * self.half_h);
            ((x + 1.0) * 0.5 * self.w as f64, (1.0 - y) * 0.5 * self.h as f64, z, 1.0 / z)
        } else {
            let d = p - self.target;
            let x = d.dot(self.right) / self.half_w;
            let y = d.dot(self.up) / self.half_h;
            ((x + 1.0) * 0.5 * self.w as f64, (1.0 - y) * 0.5 * self.h as f64, d.dot(self.fwd), 1.0)
        }
    }

    /// World-space ray (origin, direction) through pixel centre (px, py).
    fn ray(&self, px: f64, py: f64) -> (Vec3, Vec3) {
        let x = px / self.w as f64 * 2.0 - 1.0;
        let y = 1.0 - py / self.h as f64 * 2.0;
        if self.persp {
            let d = self.fwd + self.right * (x * self.half_w) + self.up * (y * self.half_h);
            (self.eye, d.normalized())
        } else {
            (self.target + self.right * (x * self.half_w) + self.up * (y * self.half_h) - self.fwd * self.back, self.fwd)
        }
    }
}

fn mesh_bounds(tris: &[Tri]) -> (Vec3, Vec3) {
    let mut lo = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for t in tris {
        for p in t.p {
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    (lo, hi)
}

/// Frame the camera: explicit target/scale/distance, or the projected bounds of the meshes times `fit`.
fn make_camera(opts: &ViewOpts, tris: &[Tri], w: u32, h: u32) -> Camera {
    // Straight up or down, yaw still turns the image: use the right vector the camera has just
    // before it reaches the vertical.
    let yaw = opts.yaw_deg.to_radians();
    let (right, up, fwd) = basis_or(-opts.cam_dir(), Vec3::new(yaw.cos(), -yaw.sin(), 0.0));
    let (lo, hi) = mesh_bounds(tris);
    let centre = (lo + hi) * 0.5;
    let aspect = w as f64 / h as f64;
    // Projected extents of the bounding-box corners around `centre`.
    let corners: Vec<Vec3> = (0..8)
        .map(|i| Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z }))
        .collect();
    let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    for c in &corners {
        let d = *c - centre;
        x0 = x0.min(d.dot(right));
        x1 = x1.max(d.dot(right));
        y0 = y0.min(d.dot(up));
        y1 = y1.max(d.dot(up));
    }
    let target = opts.target.unwrap_or(centre + right * ((x0 + x1) * 0.5) + up * ((y0 + y1) * 0.5));
    let (ext_x, ext_y) = ((x1 - x0).max(1e-9), (y1 - y0).max(1e-9));
    let radius = ((hi - lo).len() * 0.5).max(1e-9);
    if opts.projection == Projection::Persp {
        let half_h = (opts.fov_deg.clamp(1.0, 170.0).to_radians() * 0.5).tan();
        let half_w = half_h * aspect;
        let dist = opts.distance.unwrap_or_else(|| radius * opts.fit / half_h.min(half_w).atan().sin());
        Camera { persp: true, eye: target + opts.cam_dir() * dist, target, right, up, fwd, half_w, half_h, back: 0.0, w, h }
    } else {
        // `ortho_scale` spans the longer image side, as in Blender.
        let span = opts.ortho_scale.unwrap_or_else(|| (ext_x / aspect.min(1.0)).max(ext_y * aspect.max(1.0)) * opts.fit);
        let (half_w, half_h) = if aspect >= 1.0 { (span * 0.5, span * 0.5 / aspect) } else { (span * 0.5 * aspect, span * 0.5) };
        // Start rays behind everything, however far the target is from the model.
        let back = (target - centre).len() + radius * 2.0 + span;
        Camera { persp: false, eye: target + opts.cam_dir() * back, target, right, up, fwd, half_w, half_h, back, w, h }
    }
}

/// Orthographic depth map seen from the sun, for shadow lookups.
struct ShadowMap {
    right: Vec3,
    up: Vec3,
    fwd: Vec3,
    x0: f64,
    y0: f64,
    texel: f64,
    res: usize,
    depth: Vec<f32>,
    tan_sun: f64,
    min_depth: f64,
}

const SHADOW_RES: usize = 1024;
/// Most supersamples per frame (4096 x 4096 at 1x, 2048 x 2048 at 2x).
const MAX_SAMPLES: u64 = 4096 * 4096;
/// Widest penumbra (in shadow-map texels) the soft-shadow filter will sample.
const MAX_PENUMBRA_TEXELS: f64 = 48.0;

impl ShadowMap {
    fn build(tris: &[Tri], sun: Vec3, sun_angle_deg: f64) -> Self {
        let (right, up, fwd) = basis(-sun);
        let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for t in tris {
            for p in t.p {
                x0 = x0.min(p.dot(right));
                x1 = x1.max(p.dot(right));
                y0 = y0.min(p.dot(up));
                y1 = y1.max(p.dot(up));
            }
        }
        let pad = ((x1 - x0).max(y1 - y0)) * 0.02 + 1e-6;
        let (x0, y0) = (x0 - pad, y0 - pad);
        let texel = ((x1 + pad - x0).max(y1 + pad - y0)) / SHADOW_RES as f64;
        let mut sm = ShadowMap { right, up, fwd, x0, y0, texel, res: SHADOW_RES, depth: vec![f32::INFINITY; SHADOW_RES * SHADOW_RES], tan_sun: (sun_angle_deg.max(0.0).to_radians() * 0.5).tan(), min_depth: f64::INFINITY };
        for t in tris {
            let v = t.p.map(|p| ((p.dot(right) - x0) / texel, (p.dot(up) - y0) / texel, p.dot(fwd)));
            raster_tri(&v, sm.res, sm.res, |x, y, _b1, _b2, z| {
                let o = y * sm.res + x;
                if (z as f32) < sm.depth[o] {
                    sm.depth[o] = z as f32;
                }
            });
        }
        sm.min_depth = sm.depth.iter().copied().fold(f32::INFINITY, f32::min) as f64;
        sm
    }

    /// Fraction of sunlight reaching `p` (1 = fully lit), with contact-hardening soft edges whose
    /// width follows the sun's angular size. `seed` rotates the sample pattern per pixel.
    fn lit(&self, p: Vec3, n: Vec3, seed: u32) -> f64 {
        let p = p + n * (self.texel * 1.5);
        let (u, v, d) = ((p.dot(self.right) - self.x0) / self.texel, (p.dot(self.up) - self.y0) / self.texel, p.dot(self.fwd));
        let bias = self.texel * 1.0;
        let res = self.res as i64;
        let fetch = |x: i64, y: i64| -> f64 {
            if x < 0 || y < 0 || x >= res || y >= res { f64::INFINITY } else { self.depth[(y * res + x) as usize] as f64 }
        };
        // Per-pixel rotation of a golden-angle spiral, so wide kernels dither instead of banding.
        let rot = (seed.wrapping_mul(2654435761) >> 8) as f64 / (1u32 << 24) as f64 * std::f64::consts::TAU;
        let spiral = |i: usize, n: usize, r: f64| -> (f64, f64) {
            let a = i as f64 * 2.399963229728653 + rot;
            let rr = r * ((i as f64 + 0.5) / n as f64).sqrt();
            (u + rr * a.cos(), v + rr * a.sin())
        };
        // Blocker search: the widest penumbra any occluder above `p` could cast.
        let search = ((d - self.min_depth).max(0.0) * self.tan_sun / self.texel).clamp(2.0, MAX_PENUMBRA_TEXELS);
        let (mut sum, mut cnt) = (0.0, 0);
        for i in 0..8 {
            let (x, y) = spiral(i, 8, search);
            let z = fetch(x.floor() as i64, y.floor() as i64);
            if z < d - bias {
                sum += z;
                cnt += 1;
            }
        }
        if cnt == 0 {
            return 1.0;
        }
        let blocker = sum / cnt as f64;
        let radius = ((d - blocker) * self.tan_sun / self.texel).clamp(1.0, MAX_PENUMBRA_TEXELS);
        let (mut lit, n) = (0.0, 16);
        for i in 0..n {
            let (x, y) = spiral(i, n, radius);
            if fetch(x.floor() as i64, y.floor() as i64) >= d - bias {
                lit += 1.0;
            }
        }
        lit / n as f64
    }
}

/// Rasterize a screen triangle `(x, y, depth)` and call `f(x, y, b1, b2, depth)` per covered pixel
/// centre, with screen-space barycentrics for vertices 1 and 2.
fn raster_tri(v: &[(f64, f64, f64); 3], w: usize, h: usize, mut f: impl FnMut(usize, usize, f64, f64, f64)) {
    let area = (v[1].0 - v[0].0) * (v[2].1 - v[0].1) - (v[1].1 - v[0].1) * (v[2].0 - v[0].0);
    if area.abs() < 1e-12 || !area.is_finite() {
        return;
    }
    let minx = v.iter().map(|p| p.0).fold(f64::INFINITY, f64::min).floor().max(0.0) as usize;
    let maxx = v.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max).ceil().min(w as f64).max(0.0) as usize;
    let miny = v.iter().map(|p| p.1).fold(f64::INFINITY, f64::min).floor().max(0.0) as usize;
    let maxy = v.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max).ceil().min(h as f64).max(0.0) as usize;
    let inv = 1.0 / area;
    for y in miny..maxy {
        let py = y as f64 + 0.5;
        for x in minx..maxx {
            let px = x as f64 + 0.5;
            let w0 = ((v[1].0 - px) * (v[2].1 - py) - (v[1].1 - py) * (v[2].0 - px)) * inv;
            let w1 = ((v[2].0 - px) * (v[0].1 - py) - (v[2].1 - py) * (v[0].0 - px)) * inv;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            f(x, y, w1, w2, w0 * v[0].2 + w1 * v[1].2 + w2 * v[2].2);
        }
    }
}

/// Blender's AgX view transform (default contrast), from linear Rec.709 to display RGB.
fn agx(c: [f64; 3]) -> [f64; 3] {
    const M: [[f64; 3]; 3] = [
        [0.842479062253094, 0.0784335999999992, 0.0792237451477643],
        [0.0423282422610123, 0.878468636469772, 0.0791661274605434],
        [0.0423756549057051, 0.0784336, 0.879142973793104],
    ];
    const MI: [[f64; 3]; 3] = [
        [1.19687900512017, -0.0980208811401368, -0.0990297440797205],
        [-0.0528968517574562, 1.15190312990417, -0.0989611768448433],
        [-0.0529716355144438, -0.0980434501171241, 1.15107367264116],
    ];
    let (min_ev, max_ev) = (-12.47393, 4.026069);
    let mut v = [0.0; 3];
    for i in 0..3 {
        let x = M[i][0] * c[0] + M[i][1] * c[1] + M[i][2] * c[2];
        let l = (x.max(1e-10).log2().clamp(min_ev, max_ev) - min_ev) / (max_ev - min_ev);
        let (x2, x4) = (l * l, l * l * l * l);
        v[i] = 15.5 * x4 * x2 - 40.14 * x4 * l + 31.96 * x4 - 6.868 * x2 * l + 0.4298 * x2 + 0.1191 * l - 0.00232;
    }
    let mut out = [0.0; 3];
    for i in 0..3 {
        out[i] = (MI[i][0] * v[0] + MI[i][1] * v[1] + MI[i][2] * v[2]).clamp(0.0, 1.0);
    }
    out
}

/// Render the meshes from one camera.
pub fn render_view(meshes: &[&PolyMesh], opts: &ViewOpts) -> Result<ViewImage, String> {
    opts.check()?;
    let (tris, mats) = gather(meshes, opts.default_smooth_deg);
    if tris.is_empty() {
        return Err("nothing to render".into());
    }
    let (w, h) = (opts.width.clamp(16, 4096), opts.height.clamp(16, 4096));
    // Keep the sample buffers (~44 bytes per sample) under ~1 GB: lower supersampling first.
    let mut ss = opts.supersample.clamp(1, 4);
    while ss > 1 && (w * ss) as u64 * (h * ss) as u64 > MAX_SAMPLES {
        ss -= 1;
    }
    let (sw, sh) = ((w * ss) as usize, (h * ss) as usize);
    let cam = make_camera(opts, &tris, sw as u32, sh as u32);

    // G-buffer: nearest triangle and its perspective-correct barycentrics per sample.
    let mut depth = vec![f64::INFINITY; sw * sh];
    let mut tri_id = vec![u32::MAX; sw * sh];
    let mut bary = vec![(0.0f32, 0.0f32); sw * sh];
    // A perspective view cuts geometry off just in front of the eye. Dropping a triangle that
    // reaches behind the eye, as this once did, removes the floor from any close-up of a long model.
    let near = {
        let (lo, hi) = mesh_bounds(&tris);
        ((hi - lo).len() * 1e-4).max(1e-9)
    };
    for (ti, t) in tris.iter().enumerate() {
        // The polygon to draw, each vertex as barycentric weights of the triangle's corners.
        let mut poly: Vec<[f64; 3]> = vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        if cam.persp {
            let zs = t.p.map(|p| (p - cam.eye).dot(cam.fwd));
            let z_at = |b: &[f64; 3]| b[0] * zs[0] + b[1] * zs[1] + b[2] * zs[2];
            if zs.iter().any(|z| *z < near) {
                let mut clipped = Vec::with_capacity(4);
                for i in 0..3 {
                    let (a, b) = (poly[i], poly[(i + 1) % 3]);
                    let (za, zb) = (z_at(&a), z_at(&b));
                    if za >= near {
                        clipped.push(a);
                    }
                    if (za >= near) != (zb >= near) {
                        let u = (near - za) / (zb - za);
                        clipped.push([0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * u));
                    }
                }
                poly = clipped;
            }
        }
        if poly.len() < 3 {
            continue;
        }
        let pr: Vec<(f64, f64, f64, f64)> = poly.iter().map(|b| cam.project(t.p[0] * b[0] + t.p[1] * b[1] + t.p[2] * b[2])).collect();
        for k in 1..poly.len() - 1 {
            let ids = [0, k, k + 1];
            let sv = ids.map(|i| (pr[i].0, pr[i].1, pr[i].2));
            let iw = ids.map(|i| pr[i].3);
            raster_tri(&sv, sw, sh, |x, y, b1, b2, z| {
                let o = y * sw + x;
                // Perspective-correct weights (identity for ortho, where 1/w = 1).
                let a = [(1.0 - b1 - b2) * iw[0], b1 * iw[1], b2 * iw[2]];
                let s = a[0] + a[1] + a[2];
                // View depth is not linear across the screen in perspective; 1/depth is. Taking the
                // screen-linear depth put the middle of a long wall behind whatever stood behind it.
                let z = if cam.persp { 1.0 / s } else { z };
                if z < depth[o] {
                    depth[o] = z;
                    tri_id[o] = ti as u32;
                    let at = |c: usize| (a[0] * poly[ids[0]][c] + a[1] * poly[ids[1]][c] + a[2] * poly[ids[2]][c]) / s;
                    bary[o] = (at(1) as f32, at(2) as f32);
                }
            });
        }
    }

    let sun = opts.sun();
    let shadow = if opts.shadows { Some(ShadowMap::build(&tris, sun, opts.sun_angle_deg)) } else { None };
    let sun_rad: [f64; 3] = opts.sun_color.map(|c| c * opts.sun_strength / std::f64::consts::PI);
    let sky: [f64; 3] = opts.sky_color.map(|c| c * opts.sky_strength);
    let (lo, _) = mesh_bounds(&tris);
    let ground_z = opts.ground_z.unwrap_or(lo.z);
    // Light bounced up by the ground (or the lower sky when there is no ground).
    let bounce: [f64; 3] = match opts.ground {
        Some(g) => [0, 1, 2].map(|k| g[k] * (sky[k] + sun_rad[k] * sun.z.max(0.0))),
        None => sky,
    };
    let exposure = 2f64.powf(opts.exposure);

    // Principled-style shading: Lambert diffuse + GGX/Smith specular (F0 0.04 for dielectrics),
    // with a uniform-sky reflection term. `v` points from the surface toward the eye.
    let shade = |p: Vec3, n: Vec3, v: Vec3, albedo: [f64; 3], metallic: f64, roughness: f64, emit: [f64; 3], seed: u32| -> [f64; 3] {
        let ndl = n.dot(sun).max(0.0);
        let ndv = n.dot(v).max(1e-4);
        let vis = if ndl > 0.0 { shadow.as_ref().map_or(1.0, |s| s.lit(p, n, seed)) } else { 0.0 };
        let (up_w, down_w) = (0.5 + 0.5 * n.z, 0.5 - 0.5 * n.z);
        let f0 = [0, 1, 2].map(|k| 0.04 * (1.0 - metallic) + albedo[k] * metallic);
        let a = roughness * roughness;
        let a2 = a * a;
        let hv = (sun + v).normalized();
        let ndh = n.dot(hv).max(0.0);
        let vdh = v.dot(hv).max(0.0);
        let dd = ndh * ndh * (a2 - 1.0) + 1.0;
        let d_ggx = a2 / (std::f64::consts::PI * dd * dd).max(1e-12);
        let k = a * 0.5;
        let g = (ndl / (ndl * (1.0 - k) + k)) * (ndv / (ndv * (1.0 - k) + k));
        let spec_brdf = if ndl > 0.0 { d_ggx * g / (4.0 * ndl * ndv).max(1e-6) } else { 0.0 };
        let fresnel = |f0: f64, c: f64| f0 + (1.0 - f0) * (1.0 - c).powi(5);
        let env_f = |f0: f64| f0 + ((1.0 - roughness).max(f0) - f0) * (1.0 - ndv).powi(5);
        [0, 1, 2].map(|c| {
            let fs = fresnel(f0[c], vdh);
            let diffuse = albedo[c] * (1.0 - metallic) * (1.0 - fs);
            let sun_term = sun_rad[c] * std::f64::consts::PI * ndl * vis;
            let direct = diffuse * sun_rad[c] * ndl * vis + fs * spec_brdf * sun_term;
            let ambient = albedo[c] * (1.0 - metallic) * (sky[c] * up_w + bounce[c] * down_w)
                + env_f(f0[c]) * (sky[c] * up_w + bounce[c] * down_w);
            (direct + ambient + emit[c]) * exposure
        })
    };

    let mut samples = vec![[0.0f64; 3]; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let o = y * sw + x;
            let (ro, rd) = cam.ray(x as f64 + 0.5, y as f64 + 0.5);
            // Ground hit distance along the view ray, compared in view depth.
            let ground_hit = opts.ground.and_then(|_| {
                if rd.z.abs() < 1e-9 {
                    return None;
                }
                let t = (ground_z - ro.z) / rd.z;
                (t > 0.0).then(|| ro + rd * t)
            });
            let ground_depth = ground_hit.map(|g| cam.project(g).2).unwrap_or(f64::INFINITY);
            let lin = if tri_id[o] != u32::MAX && depth[o] <= ground_depth {
                let t = &tris[tri_id[o] as usize];
                let (b1, b2) = (bary[o].0 as f64, bary[o].1 as f64);
                let b0 = 1.0 - b1 - b2;
                let p = t.p[0] * b0 + t.p[1] * b1 + t.p[2] * b2;
                let mut n = (t.n[0] * b0 + t.n[1] * b1 + t.n[2] * b2).normalized();
                if n.dot(rd) > 0.0 {
                    n = -n; // back side: light it as seen
                }
                let m = &mats[t.mat];
                let base = match &t.c {
                    Some(c) => [0, 1, 2].map(|k| m.base[k] * (c[0][k] * b0 + c[1][k] * b1 + c[2][k] * b2)),
                    None => m.base,
                };
                shade(p, n, -rd, base, m.metallic, m.roughness, m.emissive, o as u32)
            } else if let (Some(g), Some(albedo)) = (ground_hit, opts.ground) {
                shade(g, Vec3::new(0.0, 0.0, 1.0), -rd, albedo, 0.0, 1.0, [0.0; 3], o as u32)
            } else {
                sky.map(|c| c * exposure)
            };
            samples[o] = agx(lin);
        }
    }

    // Box-filter the supersamples down to the output size.
    let mut rgb = vec![255u8; (w * h * 3) as usize];
    let ssu = ss as usize;
    let norm = 1.0 / (ssu * ssu) as f64;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let mut acc = [0.0; 3];
            for j in 0..ssu {
                for i in 0..ssu {
                    let s = samples[(y * ssu + j) * sw + x * ssu + i];
                    for k in 0..3 {
                        acc[k] += s[k];
                    }
                }
            }
            let o = (y * w as usize + x) * 3;
            for k in 0..3 {
                rgb[o + k] = (acc[k] * norm * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(ViewImage { w, h, rgb })
}

/// Encode a rendered view as an RGB PNG.
pub fn png_bytes(img: &ViewImage) -> Vec<u8> {
    crate::render::encode_png_rgb(img.w, img.h, &img.rgb)
}
