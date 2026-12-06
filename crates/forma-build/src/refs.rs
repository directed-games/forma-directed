//! Reference images mapped to camera views, so a model can be measured against them.
//!
//! A reference set is a folder (or a `refs.json`) of orthographic pictures of one subject:
//! `front.png`, `back.png`, `left.png`, `right.png`, `top.png`, `bottom.png`. Each name maps to a
//! fixed camera of the `forma render --yaw/--pitch` renderer, under one convention:
//!
//! - the model's **front faces -Y**, Z is up;
//! - `front` looks at the front, `left` looks at the model's own left side (+X), and so on;
//! - in `top` and `bottom` the front of the model points to the top of the picture.
//!
//! From the set this module derives, without anyone estimating by eye:
//!
//! - [`RefSet::measure`]: the subject's proportions, solved across every view, and how well the
//!   views agree with each other;
//! - [`RefSet::outline`] / [`RefSet::hull`]: each silhouette as a polygon in model coordinates
//!   (with its holes), and a Forma script that intersects them into a first solid. Views that do
//!   not look along an axis (a 45-degree corner view) carve that solid further: their scale and
//!   position are fitted, see [`RefSet::place`];
//! - [`RefSet::compare`]: per-view silhouette overlap of a model, with the places it is missing
//!   or has extra material given in model coordinates.
use crate::mask::{iou, signed_area2, simplify_closed, trace_holes, trace_outline, Mask};
use crate::png;
use forma_core::math::Vec3;
use forma_core::view::{png_bytes, render_view, ViewImage, ViewOpts};
use forma_core::PolyMesh;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// View name, camera yaw and pitch in degrees (as `forma render --yaw --pitch`).
pub const STANDARD_VIEWS: [(&str, f64, f64); 6] =
    [("front", 0.0, 0.0), ("back", 180.0, 0.0), ("left", 270.0, 0.0), ("right", 90.0, 0.0), ("top", 180.0, 90.0), ("bottom", 0.0, -90.0)];

pub const CONVENTION: &str = "model front faces -Y, Z up; left = the model's own left (+X); front of the model at the top of top/bottom images";

const AXES: [char; 3] = ['x', 'y', 'z'];
/// Colour distance from the background above which a pixel belongs to the subject.
const DEFAULT_THRESHOLD: u8 = 18;
/// Views are compared at no more than this many pixels on the longer side.
const MAX_COMPARE_SIDE: usize = 1024;
/// Colour behind the model in the comparison sheet: dark, so unpainted (near-white) models show.
const SHEET_BACKDROP: [u8; 3] = [58, 64, 74];

/// One `NAME=FILE[@YAW,PITCH]` mapping given on the command line.
#[derive(Debug, Clone, PartialEq)]
pub struct MapOverride {
    pub name: String,
    pub image: PathBuf,
    pub camera: Option<(f64, f64)>,
}

/// Says that one view draws a region of the subject somewhere else than the model has it
/// (reference views of one subject often disagree). When the texture bake looks a model point
/// inside `box` up in `view`, the point's `axis` coordinate is moved from the `model` range to the
/// `image` range first. Visibility is still tested where the model really is.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Align {
    pub view: String,
    /// Opposite corners of the model-space box the rule applies to.
    #[serde(rename = "box")]
    pub region: [[f64; 3]; 2],
    /// `x`, `y` or `z`.
    pub axis: char,
    /// Where the region lies along `axis` on the model.
    pub model: [f64; 2],
    /// Where this view shows it, in the same model units.
    pub image: [f64; 2],
}

impl Align {
    /// `p` moved to where the view shows it, or `p` unchanged outside the box.
    pub fn apply(&self, p: Vec3) -> Vec3 {
        let c = [p.x, p.y, p.z];
        if (0..3).any(|a| c[a] < self.region[0][a].min(self.region[1][a]) || c[a] > self.region[0][a].max(self.region[1][a])) {
            return p;
        }
        let a = AXES.iter().position(|x| *x == self.axis).unwrap_or(0);
        let mut c = c;
        c[a] = self.image[0] + (c[a] - self.model[0]) * (self.image[1] - self.image[0]) / (self.model[1] - self.model[0]);
        Vec3::new(c[0], c[1], c[2])
    }
}

#[derive(Debug, Clone, Default)]
pub struct RefOptions {
    /// Model-space length of the subject's longest side (default 1).
    pub longest: Option<f64>,
    pub threshold: Option<u8>,
    pub map: Vec<MapOverride>,
    /// Texture alignment rules, added to the manifest's.
    pub align: Vec<Align>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefManifest {
    #[serde(default)]
    longest: Option<f64>,
    #[serde(default)]
    threshold: Option<u8>,
    views: BTreeMap<String, ViewEntry>,
    #[serde(default)]
    align: Vec<Align>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ViewEntry {
    Image(String),
    Full {
        image: String,
        #[serde(default)]
        yaw: Option<f64>,
        #[serde(default)]
        pitch: Option<f64>,
    },
}

/// One reference image with its camera and its silhouette.
#[derive(Debug, Clone)]
pub struct RefView {
    pub name: String,
    pub image: PathBuf,
    pub yaw: f64,
    pub pitch: f64,
    pub image_size: [usize; 2],
    /// Silhouette bounding box in the image, `[x0, y0, x1, y1]` with `x1`/`y1` exclusive.
    pub bbox: [usize; 4],
    /// Silhouette cropped to `bbox`.
    pub mask: Mask,
    /// The picture cropped to `bbox`, RGB.
    pub(crate) rgb: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RefSet {
    pub views: Vec<RefView>,
    /// PNG files in the folder that are not mapped to a view.
    pub ignored: Vec<String>,
    pub longest: f64,
    /// Texture alignment rules (see [`Align`]).
    pub align: Vec<Align>,
}

fn standard_camera(name: &str) -> Option<(f64, f64)> {
    STANDARD_VIEWS.iter().find(|v| v.0 == name).map(|v| (v.1, v.2))
}

fn standard_rank(name: &str) -> usize {
    STANDARD_VIEWS.iter().position(|v| v.0 == name).unwrap_or(STANDARD_VIEWS.len())
}

/// Image-right and image-up directions of the `forma render` camera at `yaw`/`pitch`.
pub fn camera_axes(yaw_deg: f64, pitch_deg: f64) -> (Vec3, Vec3) {
    let (y, p) = (yaw_deg.to_radians(), pitch_deg.to_radians());
    // Looking from the camera toward the subject.
    let f = Vec3::new(y.sin() * p.cos(), y.cos() * p.cos(), -p.sin());
    let mut r = f.cross(Vec3::new(0.0, 0.0, 1.0));
    if r.len_sq() < 1e-12 {
        r = Vec3::new(y.cos(), -y.sin(), 0.0);
    }
    let r = r.normalized();
    (r, r.cross(f).normalized())
}

/// `(axis, sign)` when `v` lies along a world axis.
fn world_axis(v: Vec3) -> Option<(usize, f64)> {
    [v.x, v.y, v.z].iter().position(|c| c.abs() > 0.9999).map(|i| (i, [v.x, v.y, v.z][i].signum()))
}

fn axis_label(a: (usize, f64)) -> String {
    format!("{}{}", if a.1 < 0.0 { '-' } else { '+' }, AXES[a.0])
}

/// Subject pixels of an image: opaque ones when it has transparency, otherwise the ones that
/// differ from the background colour found in the corners.
fn foreground(img: &png::Image, threshold: u8) -> Mask {
    let px = |x: usize, y: usize| &img.rgba[(y * img.w + x) * 4..(y * img.w + x) * 4 + 4];
    let mut mask = Mask::new(img.w, img.h);
    if img.rgba.chunks_exact(4).any(|p| p[3] < 250) {
        mask.px = img.rgba.chunks_exact(4).map(|p| p[3] >= 128).collect();
    } else {
        let corners = [px(0, 0), px(img.w - 1, 0), px(0, img.h - 1), px(img.w - 1, img.h - 1)];
        let mut bg = [0i32; 3];
        for (k, b) in bg.iter_mut().enumerate() {
            let mut v: Vec<i32> = corners.iter().map(|c| c[k] as i32).collect();
            v.sort_unstable();
            *b = (v[1] + v[2]) / 2;
        }
        mask.px = img.rgba.chunks_exact(4).map(|p| (0..3).any(|k| (p[k] as i32 - bg[k]).abs() > threshold as i32)).collect();
    }
    let area = mask.area();
    mask.without_specks((area / 2000).max(4))
}

impl RefView {
    fn load(name: &str, image: &Path, camera: (f64, f64), threshold: u8) -> Result<RefView, String> {
        let label = crate::path_str(image);
        let bytes = std::fs::read(image).map_err(|e| format!("cannot read {label}: {e}"))?;
        let img = png::decode(&bytes).map_err(|e| format!("{label}: {e}"))?;
        let full = foreground(&img, threshold);
        let bbox = full.bbox().ok_or(format!("{label}: no subject found (the image is all background)"))?;
        if bbox == [0, 0, img.w, img.h] && full.area() * 10 > img.w * img.h * 9 {
            return Err(format!("{label}: no background found; references need a plain or transparent background"));
        }
        let mask = full.crop(bbox);
        let mut rgb = Vec::with_capacity(mask.w * mask.h * 3);
        for y in bbox[1]..bbox[3] {
            for x in bbox[0]..bbox[2] {
                let o = (y * img.w + x) * 4;
                rgb.extend_from_slice(&img.rgba[o..o + 3]);
            }
        }
        Ok(RefView { name: name.to_string(), image: image.to_path_buf(), yaw: camera.0, pitch: camera.1, image_size: [img.w, img.h], bbox, mask, rgb })
    }

    /// `(axis, sign)` of image-right and image-up when the camera looks along a world axis.
    pub fn axes(&self) -> Option<[(usize, f64); 2]> {
        let (r, u) = camera_axes(self.yaw, self.pitch);
        Some([world_axis(r)?, world_axis(u)?])
    }

    /// Silhouette width over height.
    pub fn aspect(&self) -> f64 {
        self.mask.w as f64 / self.mask.h as f64
    }
}

impl RefSet {
    /// Load a folder of reference images or a `refs.json` manifest.
    ///
    /// In a folder, `refs.json` is used when present; otherwise every `<view>.png` named after a
    /// standard view is mapped and the other PNG files are listed in [`RefSet::ignored`].
    pub fn load(path: &Path, opts: &RefOptions) -> Result<RefSet, String> {
        let (dir, manifest_path) = if path.is_dir() {
            let m = path.join("refs.json");
            (path.to_path_buf(), m.is_file().then_some(m))
        } else if path.is_file() {
            (path.parent().map(Path::to_path_buf).unwrap_or_default(), Some(path.to_path_buf()))
        } else {
            return Err(format!("reference set not found: {}", crate::path_str(path)));
        };

        // name -> (image, camera)
        let mut entries: Vec<(String, PathBuf, (f64, f64))> = Vec::new();
        let mut ignored = Vec::new();
        let (mut longest, mut threshold) = (None, None);
        let mut align = Vec::new();
        if let Some(mp) = &manifest_path {
            let label = crate::path_str(mp);
            let text = std::fs::read_to_string(mp).map_err(|e| format!("cannot read {label}: {e}"))?;
            let m: RefManifest = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|e| format!("{label}: {e}"))?;
            (longest, threshold) = (m.longest, m.threshold);
            align = m.align;
            for (name, entry) in m.views {
                let (image, yaw, pitch) = match entry {
                    ViewEntry::Image(i) => (i, None, None),
                    ViewEntry::Full { image, yaw, pitch } => (image, yaw, pitch),
                };
                let std_cam = standard_camera(&name);
                let camera = match (yaw.or(std_cam.map(|c| c.0)), pitch.or(std_cam.map(|c| c.1))) {
                    (Some(y), Some(p)) => (y, p),
                    _ => return Err(format!("{label}: view '{name}' is not a standard view (front, back, left, right, top, bottom), so it needs yaw and pitch")),
                };
                entries.push((name, dir.join(image), camera));
            }
        } else {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
                .map_err(|e| format!("cannot read {}: {e}", crate::path_str(&dir)))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")))
                .collect();
            files.sort();
            for f in files {
                let stem = f.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                match standard_camera(&stem) {
                    Some(cam) if !entries.iter().any(|e| e.0 == stem) => entries.push((stem, f, cam)),
                    _ => ignored.push(f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()),
                }
            }
        }
        for o in &opts.map {
            let camera = o.camera.or(standard_camera(&o.name)).ok_or(format!(
                "view '{}' is not a standard view (front, back, left, right, top, bottom); give its camera as NAME=FILE@YAW,PITCH",
                o.name
            ))?;
            entries.retain(|e| e.0 != o.name);
            ignored.retain(|i| Some(i.as_str()) != o.image.file_name().and_then(|s| s.to_str()));
            entries.push((o.name.clone(), o.image.clone(), camera));
        }
        if entries.is_empty() {
            return Err(format!(
                "no reference views in {}: expected front.png, back.png, left.png, right.png, top.png or bottom.png, or a refs.json",
                crate::path_str(&dir)
            ));
        }
        entries.sort_by(|a, b| standard_rank(&a.0).cmp(&standard_rank(&b.0)).then(a.0.cmp(&b.0)));

        let longest = opts.longest.or(longest).unwrap_or(1.0);
        if !longest.is_finite() || longest <= 0.0 {
            return Err(format!("longest must be a positive number (got {longest})"));
        }
        let threshold = opts.threshold.or(threshold).unwrap_or(DEFAULT_THRESHOLD);
        let views = entries.iter().map(|(n, p, c)| RefView::load(n, p, *c, threshold)).collect::<Result<Vec<_>, _>>()?;
        align.extend(opts.align.iter().cloned());
        for a in &align {
            if !views.iter().any(|v| v.name == a.view) {
                return Err(format!("align: no reference view '{}'", a.view));
            }
            if !AXES.contains(&a.axis) {
                return Err(format!("align: axis must be x, y or z (got '{}')", a.axis));
            }
            let finite = a.region.iter().flatten().chain(&a.model).chain(&a.image).all(|v| v.is_finite());
            if !finite || (a.model[1] - a.model[0]).abs() < 1e-9 {
                return Err(format!("align for view '{}': model range must span a length, and every number must be finite", a.view));
            }
        }
        Ok(RefSet { views, ignored, longest, align })
    }

    pub fn view(&self, name: &str) -> Result<&RefView, String> {
        self.views.iter().find(|v| v.name == name).ok_or_else(|| {
            format!("no reference view '{name}' (have: {})", self.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", "))
        })
    }

    /// Least-squares subject size along x, y, z from the views in `use_view`, and each view's
    /// pixels per model unit. Every axis-aligned view measures two axes at its own scale.
    fn solve(&self, use_view: &dyn Fn(usize) -> bool) -> ([Option<f64>; 3], Vec<Option<f64>>) {
        // (view, axis, ln pixels)
        let mut obs: Vec<(usize, usize, f64)> = Vec::new();
        for (i, v) in self.views.iter().enumerate() {
            if let (true, Some(ax)) = (use_view(i), v.axes()) {
                obs.push((i, ax[0].0, (v.mask.w as f64).ln()));
                obs.push((i, ax[1].0, (v.mask.h as f64).ln()));
            }
        }
        let (mut dim, mut scale) = ([0.0f64; 3], vec![0.0f64; self.views.len()]);
        let seen = |a: usize| obs.iter().any(|o| o.1 == a);
        // Alternate: best scale per view given the sizes, best size per axis given the scales.
        for _ in 0..400 {
            for (i, s) in scale.iter_mut().enumerate() {
                let o: Vec<f64> = obs.iter().filter(|o| o.0 == i).map(|o| o.2 - dim[o.1]).collect();
                if !o.is_empty() {
                    *s = o.iter().sum::<f64>() / o.len() as f64;
                }
            }
            for (a, d) in dim.iter_mut().enumerate() {
                let o: Vec<f64> = obs.iter().filter(|o| o.1 == a).map(|o| o.2 - scale[o.0]).collect();
                if !o.is_empty() {
                    *d = o.iter().sum::<f64>() / o.len() as f64;
                }
            }
        }
        let top = (0..3).filter(|a| seen(*a)).map(|a| dim[a]).fold(f64::NEG_INFINITY, f64::max);
        let size = [0, 1, 2].map(|a| seen(a).then(|| (dim[a] - top).exp() * self.longest));
        let scales = (0..self.views.len()).map(|i| obs.iter().any(|o| o.0 == i).then(|| (scale[i] + top).exp() / self.longest)).collect();
        (size, scales)
    }

    /// Subject size along x, y, z in model units (`None` for an axis no view shows).
    pub fn size(&self) -> [Option<f64>; 3] {
        self.solve(&|_| true).0
    }

    /// Proportions and cross-view consistency of the reference set.
    pub fn measure(&self) -> Measure {
        let (size, scales) = self.solve(&|_| true);
        let mut warnings = Vec::new();
        let mut views = Vec::new();
        for (i, v) in self.views.iter().enumerate() {
            let axes = v.axes();
            let stretch = match (axes, scales[i]) {
                (Some(ax), Some(s)) => match (size[ax[0].0], size[ax[1].0]) {
                    (Some(a), Some(b)) => Some([v.mask.w as f64 / (s * a) - 1.0, v.mask.h as f64 / (s * b) - 1.0]),
                    _ => None,
                },
                _ => None,
            };
            if let Some(st) = stretch {
                if st[0].abs().max(st[1].abs()) > 0.04 {
                    warnings.push(format!(
                        "{}: proportions disagree with the other views by {:.0}% (width {:+.1}%, height {:+.1}%)",
                        v.name,
                        (st[0] - st[1]).abs() * 100.0,
                        st[0] * 100.0,
                        st[1] * 100.0
                    ));
                }
            }
            // Would this view fit the others better turned a quarter turn?
            if let Some(ax) = axes {
                let (others, _) = self.solve(&|j| j != i);
                if let (Some(a), Some(b)) = (others[ax[0].0], others[ax[1].0]) {
                    let (seen, as_mapped) = (v.aspect().ln(), (a / b).ln());
                    if (seen - as_mapped).abs() > (seen + as_mapped).abs() + 0.08 {
                        warnings.push(format!(
                            "{}: the image looks turned a quarter turn (its silhouette is {:.2} wide per high; the other views predict {:.2})",
                            v.name,
                            v.aspect(),
                            a / b
                        ));
                    }
                }
            }
            let mirror_axis = axes.is_some_and(|ax| ax[0].0 == 0);
            views.push(ViewMeasure {
                name: v.name.clone(),
                image: crate::path_str(&v.image),
                yaw: v.yaw,
                pitch: v.pitch,
                image_size: v.image_size,
                bbox: v.bbox,
                fill: v.mask.area() as f64 / (v.mask.w * v.mask.h) as f64,
                right: axes.map(|a| axis_label(a[0])),
                up: axes.map(|a| axis_label(a[1])),
                px_per_unit: scales[i],
                stretch,
                symmetry: mirror_axis.then(|| iou(&v.mask, &v.mask.flip_x())),
            });
        }

        let mut pairs = Vec::new();
        for (a, b) in [("front", "back"), ("left", "right"), ("top", "bottom")] {
            let (Ok(va), Ok(vb)) = (self.view(a), self.view(b)) else {
                continue;
            };
            let other = vb.mask.resized(va.mask.w, va.mask.h);
            let (mirrored, same) = (iou(&va.mask, &other.flip_x()), iou(&va.mask, &other));
            if same > mirrored + 0.03 {
                warnings.push(format!(
                    "{a}/{b}: the two images match better unmirrored ({same:.3}) than mirrored ({mirrored:.3}); one of them may be flipped or a copy of the other"
                ));
            } else if mirrored < 0.85 {
                warnings.push(format!("{a}/{b}: the two outlines disagree (overlap {mirrored:.3} after mirroring); the views show different shapes"));
            }
            pairs.push(PairCheck { a: a.to_string(), b: b.to_string(), mirrored_iou: mirrored, same_iou: same });
        }
        for a in 0..3 {
            if size[a].is_none() {
                warnings.push(format!("no view shows the {} axis; add another view to fix that size", AXES[a]));
            }
        }
        let contradictions = self.contradictions();
        warnings.extend(contradictions.iter().map(|c| c.describe()));
        Measure { convention: CONVENTION, longest: self.longest, size, views, pairs, contradictions, ignored: self.ignored.clone(), warnings }
    }

    /// The silhouette of an axis-aligned view as a counter-clockwise polygon in model
    /// coordinates. `tol` is the largest allowed deviation as a fraction of the silhouette's
    /// longer side (0.004 keeps a few dozen points).
    pub fn outline(&self, name: &str, tol: f64) -> Result<Outline, String> {
        let v = self.view(name)?;
        let ax = v.axes().ok_or(format!("view '{name}' is not along a world axis, so its outline has no model coordinates"))?;
        let size = self.size();
        let (sa, sb) = match (size[ax[0].0], size[ax[1].0]) {
            (Some(a), Some(b)) => (a, b),
            _ => return Err(format!("view '{name}': size unknown; add a second view")),
        };
        let (w, h) = (v.mask.w as f64, v.mask.h as f64);
        let px_tol = tol.max(0.0) * w.max(h);
        // X and Y are centred on the origin; Z starts at 0.
        let place = |axis: (usize, f64), t: f64, len: f64| axis.1 * t * len + if axis.0 == 2 { len / 2.0 } else { 0.0 };
        let mut axes = [ax[0].0, ax[1].0];
        let swap = axes[0] > axes[1];
        if swap {
            axes.swap(0, 1);
        }
        let to_model = |traced: &[(f64, f64)]| -> Vec<[f64; 2]> {
            let mut pts: Vec<(f64, f64)> = traced.iter().map(|p| (place(ax[0], p.0 / w - 0.5, sa), place(ax[1], 0.5 - p.1 / h, sb))).collect();
            if swap {
                pts.iter_mut().for_each(|p| *p = (p.1, p.0));
            }
            if signed_area2(&pts) < 0.0 {
                pts.reverse();
            }
            pts.iter().map(|p| [round4(p.0), round4(p.1)]).collect()
        };
        let points = to_model(&simplify_closed(&trace_outline(&v.mask), px_tol));
        if points.len() < 3 {
            return Err(format!("view '{name}': the silhouette is too small to trace"));
        }
        let holes = silhouette_holes(&v.mask, px_tol).iter().map(|h| to_model(h)).collect();
        Ok(Outline { view: name.to_string(), axes: [AXES[axes[0]], AXES[axes[1]]], points, holes })
    }

    /// The script of [`RefSet::hull`].
    pub fn hull_script(&self, tol: f64) -> Result<String, String> {
        self.hull(tol).map(|h| h.script)
    }

    /// A Forma-Pipe script whose part `hull` is the intersection of the extruded outlines (the
    /// visual hull): the largest solid consistent with those silhouettes.
    ///
    /// The top, side and front outlines make the first solid. Every view that does not look along
    /// an axis then carves it: the view is placed on the solid so far ([`RefSet::place`]), its
    /// outline is extruded along its camera direction and intersected. A view is left out, with
    /// the reason, when it does not fit the others (more than `MAX_OUTSIDE` of its silhouette
    /// outside the solid), when the cut fails, or when the cut would remove material an axis view
    /// shows.
    pub fn hull(&self, tol: f64) -> Result<Hull, String> {
        let size = self.size();
        let (Some(sx), Some(sy), Some(sz)) = (size[0], size[1], size[2]) else {
            return Err("a hull needs views along at least two different axes (for example front and top)".into());
        };
        let pick = |plane: [usize; 2]| {
            self.views.iter().find(|v| {
                v.axes().is_some_and(|a| {
                    let mut p = [a[0].0, a[1].0];
                    p.sort_unstable();
                    p == plane
                })
            })
        };
        let ring = |pts: &[[f64; 2]]| format!("[{}]", pts.iter().map(|p| format!("({}, {})", num(p[0]), num(p[1]))).collect::<Vec<_>>().join(", "));
        // The arguments of `extrude2d`: the outline, the two ends, and the holes if there are any.
        let prism = |o: &Outline, z0: f64, z1: f64| {
            let holes = if o.holes.is_empty() {
                String::new()
            } else {
                format!(", holes=[{}]", o.holes.iter().map(|h| ring(h)).collect::<Vec<_>>().join(", "))
            };
            format!("extrude2d({}, {}, {}{holes})", ring(&o.points), num(z0), num(z1))
        };
        let mut lines = vec![
            "# Visual hull of the reference outlines, written by `forma-ref hull`.".to_string(),
            format!("# Convention: {CONVENTION}."),
            format!("# Size x={} y={} z={}; x and y are centred on the origin, z starts at 0.", num(sx), num(sy), num(sz)),
        ];
        let mut parts = Vec::new();
        if let Some(v) = pick([0, 1]) {
            let o = self.outline(&v.name, tol)?;
            lines.push(format!("_xy = {}  # {}", prism(&o, -0.1 * sz, 1.1 * sz), v.name));
            parts.push("_xy");
        }
        if let Some(v) = pick([1, 2]) {
            let o = self.outline(&v.name, tol)?;
            lines.push(format!("_yz = {} | rot(90, 0, 0) | rot(0, 0, 90)  # {}", prism(&o, -0.6 * sx, 0.6 * sx), v.name));
            parts.push("_yz");
        }
        if let Some(v) = pick([0, 2]) {
            let o = self.outline(&v.name, tol)?;
            lines.push(format!("_xz = {} | rot(90, 0, 0)  # {}", prism(&o, -0.6 * sy, 0.6 * sy), v.name));
            parts.push("_xz");
        }
        if parts.len() < 2 {
            return Err("a hull needs views along at least two different axes (for example front and top)".into());
        }
        let mut parts: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
        let script = |lines: &[String], parts: &[String]| {
            let rest: String = parts[1..].iter().map(|p| format!(" | intersect({p})")).collect();
            format!("{}\nhull = {}{rest}\n", lines.join("\n"), parts[0])
        };
        let angled: Vec<&RefView> = self.views.iter().filter(|v| v.axes().is_none()).collect();
        let (mut carved_by, mut skipped) = (Vec::new(), Vec::new());
        if angled.is_empty() {
            return Ok(Hull { script: script(&lines, &parts), carved_by, skipped });
        }

        let build = |src: &str| -> Result<PolyMesh, String> {
            let mut scene = forma_core::Scene::new();
            forma_lang::eval_script(&mut scene, forma_lang::Dialect::Pipe, src)?;
            let mesh = scene.get_part("hull").map_err(|e| e.to_string())?;
            if !forma_core::MeshInvariants::compute(mesh).watertight {
                return Err("the result is not a closed solid".into());
            }
            Ok((**mesh).clone())
        };
        // Share of each axis view's silhouette that the solid does not cover.
        let uncovered = |m: &PolyMesh| -> Result<Vec<(String, f64)>, String> {
            let c = self.compare(&[m], None)?;
            Ok(c.views.into_iter().filter(|s| self.view(&s.name).is_ok_and(|v| v.axes().is_some())).map(|s| (s.name, s.missing)).collect())
        };
        let mut solid = build(&script(&lines, &parts))?;
        let before = uncovered(&solid)?;
        for v in angled {
            let p = self.place(&v.name, &[&solid])?;
            if p.outside > MAX_OUTSIDE {
                skipped.push([
                    v.name.clone(),
                    format!("{:.1}% of its silhouette lies outside what the other views allow; check its yaw and pitch", p.outside * 100.0),
                ]);
                continue;
            }
            // Seen at an angle most edges run diagonally across the pixels, as staircases a pixel
            // high: anything under 1.5 pixels is the staircase, not the subject.
            let px_tol = (tol.max(0.0) * v.mask.w.max(v.mask.h) as f64).max(1.5);
            // Camera-plane coordinates: image right and image up, in model units from the origin.
            let to_plane = |traced: &[(f64, f64)]| -> Vec<[f64; 2]> {
                let mut pts: Vec<(f64, f64)> = traced.iter().map(|q| (p.corner[0] + q.0 / p.px_per_unit, p.corner[1] - q.1 / p.px_per_unit)).collect();
                if signed_area2(&pts) < 0.0 {
                    pts.reverse();
                }
                pts.iter().map(|q| [round4(q.0), round4(q.1)]).collect()
            };
            let outline = Outline {
                view: v.name.clone(),
                axes: ['u', 'v'],
                points: to_plane(&simplify_closed(&trace_outline(&v.mask), px_tol)),
                holes: silhouette_holes(&v.mask, px_tol).iter().map(|hole| to_plane(hole)).collect(),
            };
            if outline.points.len() < 3 {
                skipped.push([v.name.clone(), "its silhouette is too small to trace".into()]);
                continue;
            }
            // Long enough to pass through the solid wherever it lies along the camera direction.
            let bb = solid.aabb();
            let reach = 1.05 * bb.min.len().max(bb.max.len()) + 1e-6;
            let name = format!("_a{}", carved_by.len() + 1);
            // `extrude2d` draws in XY and extrudes along Z; these two turns bring X to image
            // right, Y to image up and Z toward the camera.
            let line = format!(
                "{name} = {} | rot({}, 0, 0) | rot(0, 0, {})  # {}: yaw {} pitch {}, {} px per unit, overlap {:.3}",
                prism(&outline, -reach, reach),
                num(90.0 - v.pitch),
                num(-v.yaw),
                v.name,
                num(v.yaw),
                num(v.pitch),
                num(p.px_per_unit),
                p.iou
            );
            let (mut next_lines, mut next_parts) = (lines.clone(), parts.clone());
            next_lines.push(line);
            next_parts.push(name);
            let cut = match build(&script(&next_lines, &next_parts)) {
                Ok(m) => m,
                Err(e) => {
                    skipped.push([v.name.clone(), format!("cutting with it failed: {e}")]);
                    continue;
                }
            };
            let after = uncovered(&cut)?;
            if let Some((axis_view, _)) = after.iter().zip(&before).find(|(a, b)| a.1 > b.1 + MAX_AXIS_LOSS).map(|(a, _)| a) {
                skipped.push([v.name.clone(), format!("it would cut away material the {axis_view} view shows")]);
                continue;
            }
            (lines, parts, solid) = (next_lines, next_parts, cut);
            carved_by.push(p);
        }
        Ok(Hull { script: script(&lines, &parts), carved_by, skipped })
    }

    /// Where the picture of view `name` sits on `meshes`: its scale and the position of its
    /// silhouette box in the camera plane.
    ///
    /// A view along an axis is placed by convention (the subject's box is centred on X and Y and
    /// stands on Z = 0). An angled view has no such rule, so the three numbers are fitted: the
    /// placement that overlaps the solid's projection best while keeping the silhouette inside it,
    /// since a picture of the subject cannot show material the solid lacks. Inside is judged twice:
    /// by area, and by reach in sixteen directions, because a silhouette blown up a few percent
    /// pokes out only at its tips, which costs next to no area. Where the solid is larger than the
    /// subject on both sides the silhouette is centred on it.
    pub fn place(&self, name: &str, meshes: &[&PolyMesh]) -> Result<Placement, String> {
        let v = self.view(name)?;
        let (right, up) = camera_axes(v.yaw, v.pitch);
        let mut proj: Vec<[(f64, f64); 3]> = Vec::new();
        for m in meshes {
            for fi in 0..m.faces.len() {
                proj.extend(m.triangulate_face(fi).iter().map(|t| [0, 1, 2].map(|k| (m.verts[t[k]].dot(right), m.verts[t[k]].dot(up)))));
            }
        }
        let (mut u0, mut u1, mut v0, mut v1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for p in proj.iter().flatten() {
            (u0, u1, v0, v1) = (u0.min(p.0), u1.max(p.0), v0.min(p.1), v1.max(p.1));
        }
        if !(u1 - u0 > 1e-12 && v1 - v0 > 1e-12) {
            return Err(format!("view '{name}': there is no solid to place it on"));
        }
        // The solid's projection, drawn once with a one-pixel border; candidates sample it.
        let extent = (u1 - u0).max(v1 - v0);
        let q = PLACE_SOLID_SIDE / extent;
        let mut solid = Mask::new(((u1 - u0) * q).ceil() as usize + 2, ((v1 - v0) * q).ceil() as usize + 2);
        for t in &proj {
            solid.fill_tri(t.map(|p| ((p.0 - u0) * q + 1.0, (v1 - p.1) * q + 1.0)));
        }
        let solid_area = solid.area() as f64 / (q * q);
        // The reference, small enough to score a few hundred candidates.
        let shrink = (PLACE_REF_SIDE / v.mask.w.max(v.mask.h) as f64).min(1.0);
        let (w, h) = (((v.mask.w as f64 * shrink).round() as usize).max(1), ((v.mask.h as f64 * shrink).round() as usize).max(1));
        let reference = v.mask.resized(w, h);
        let cells: Vec<(f64, f64)> = (0..w * h).filter(|i| reference.px[*i]).map(|i| ((i % w) as f64 + 0.5, (i / w) as f64 + 0.5)).collect();
        let ref_area = cells.len() as f64;
        // How far the solid and the silhouette reach in sixteen directions of the picture: the
        // solid from the origin in model units, the silhouette from its box centre in pixels.
        let dirs: Vec<(f64, f64)> = (0..PLACE_DIRECTIONS).map(|i| (i as f64 * std::f64::consts::TAU / PLACE_DIRECTIONS as f64).sin_cos()).map(|(s, c)| (c, s)).collect();
        let reach_of = |pts: &mut dyn Iterator<Item = (f64, f64)>| -> Vec<f64> {
            let mut reach = vec![f64::NEG_INFINITY; dirs.len()];
            for p in pts {
                for (r, d) in reach.iter_mut().zip(&dirs) {
                    *r = r.max(p.0 * d.0 + p.1 * d.1);
                }
            }
            reach
        };
        let solid_reach = reach_of(&mut proj.iter().flatten().copied());
        let ref_reach = reach_of(&mut cells.iter().map(|(x, y)| (x - w as f64 / 2.0, h as f64 / 2.0 - y)));
        // A candidate: `g` reference pixels per model unit, and the camera-plane position of the
        // centre of the silhouette box. Returns (objective, overlap, share outside).
        let score = |c: [f64; 3]| -> [f64; 3] {
            let g = c[0].exp();
            let (a0, b0) = (c[1] - w as f64 / (2.0 * g), c[2] + h as f64 / (2.0 * g));
            let inside = cells.iter().filter(|(x, y)| solid.at(((a0 + x / g - u0) * q + 1.0).floor() as i64, ((v1 - b0 + y / g) * q + 1.0).floor() as i64)).count() as f64;
            let (overlap, outside) = (inside / (ref_area + solid_area * g * g - inside), 1.0 - inside / ref_area);
            // Reach past the solid, summed over the directions, with a pixel of slack for the outline.
            let past: f64 = dirs.iter().zip(&ref_reach).zip(&solid_reach).map(|((d, r), s)| (c[1] * d.0 + c[2] * d.1 + (r - 1.0) / g - s).max(0.0)).sum();
            [overlap - PLACE_OUTSIDE_WEIGHT * outside - PLACE_REACH_WEIGHT * past / extent, overlap, outside]
        };
        let centre = [(u0 + u1) / 2.0, (v0 + v1) / 2.0];
        let starts = [w as f64 / (u1 - u0), h as f64 / (v1 - v0), ((w * h) as f64 / ((u1 - u0) * (v1 - v0))).sqrt()];
        let mut best = starts.map(|g| [g.ln(), centre[0], centre[1]]).into_iter().map(|c| (score(c), c)).max_by(|a, b| a.0[0].total_cmp(&b.0[0])).expect("three starts");
        let mut step = [0.08, 0.08 * extent, 0.08 * extent];
        while step[0] > 2e-4 {
            let mut moved = false;
            for k in 0..3 {
                for dir in [-1.0, 1.0] {
                    let mut c = best.1;
                    c[k] += dir * step[k];
                    let s = score(c);
                    if s[0] > best.0[0] + 1e-9 {
                        best = (s, c);
                        moved = true;
                    }
                }
            }
            if !moved {
                step = step.map(|s| s * 0.5);
            }
        }
        let (s, c) = best;
        let g = c[0].exp();
        Ok(Placement {
            view: v.name.clone(),
            yaw: v.yaw,
            pitch: v.pitch,
            px_per_unit: g / shrink,
            corner: [c[1] - w as f64 / (2.0 * g), c[2] + h as f64 / (2.0 * g)],
            iou: s[1],
            outside: s[2],
        })
    }

    /// Score `meshes` against every reference view. With `out_dir`, also writes `sheet.png`:
    /// one row per view with the reference, the model, and their difference.
    pub fn compare(&self, meshes: &[&PolyMesh], out_dir: Option<&Path>) -> Result<Comparison, String> {
        let mut tris: Vec<[Vec3; 3]> = Vec::new();
        for m in meshes {
            for fi in 0..m.faces.len() {
                tris.extend(m.triangulate_face(fi).iter().map(|t| [m.verts[t[0]], m.verts[t[1]], m.verts[t[2]]]));
            }
        }
        if tris.is_empty() {
            return Err("the model has no faces to compare".into());
        }
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in tris.iter().flatten() {
            for (a, c) in [p.x, p.y, p.z].into_iter().enumerate() {
                lo[a] = lo[a].min(c);
                hi[a] = hi[a].max(c);
            }
        }

        let mut views = Vec::new();
        let mut rows = Vec::new();
        for v in &self.views {
            let long = v.mask.w.max(v.mask.h);
            let (w, h) = if long > MAX_COMPARE_SIDE {
                ((v.mask.w * MAX_COMPARE_SIDE / long).max(1), (v.mask.h * MAX_COMPARE_SIDE / long).max(1))
            } else {
                (v.mask.w, v.mask.h)
            };
            let reference = v.mask.resized(w, h);
            let (right, up) = camera_axes(v.yaw, v.pitch);
            let proj: Vec<[(f64, f64); 3]> = tris.iter().map(|t| [0, 1, 2].map(|k| (t[k].dot(right), t[k].dot(up)))).collect();
            let (mut u0, mut u1, mut v0, mut v1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
            for p in proj.iter().flatten() {
                (u0, u1, v0, v1) = (u0.min(p.0), u1.max(p.0), v0.min(p.1), v1.max(p.1));
            }
            if !(u1 - u0 > 1e-12 && v1 - v0 > 1e-12) {
                return Err(format!("view '{}': the model is flat from this side", v.name));
            }
            let mut model = Mask::new(w, h);
            for t in &proj {
                model.fill_tri(t.map(|p| ((p.0 - u0) / (u1 - u0) * w as f64, (v1 - p.1) / (v1 - v0) * h as f64)));
            }

            let score = iou(&reference, &model);
            let mut alts = vec![("mirrored left to right", reference.flip_x())];
            if v.pitch.abs() > 89.0 {
                alts.push(("turned half a turn", reference.rot180()));
                alts.push(("mirrored top to bottom", reference.rot180().flip_x()));
            }
            let best = alts.iter().map(|(what, m)| (*what, iou(m, &model))).max_by(|a, b| a.1.total_cmp(&b.1));
            let hint = best.filter(|b| b.1 > score + 0.05).map(|(what, s)| {
                format!("the reference {what} scores {s:.3}; the image, its camera or the model may be the wrong way round")
            });

            let ref_area = reference.area().max(1) as f64;
            let diff = |a: &Mask, b: &Mask| Mask { w, h, px: a.px.iter().zip(&b.px).map(|(p, q)| *p && !*q).collect() };
            let (missing, extra) = (diff(&reference, &model), diff(&model, &reference));
            let axes = v.axes();
            let blobs = |d: &Mask| -> Vec<Blob> {
                let k = ((0.006 * w.max(h) as f64).round() as usize).max(1);
                let (_, mut comps) = d.erode(k).components();
                comps.sort_by_key(|c| std::cmp::Reverse(c.area));
                let mut out = Vec::new();
                for c in comps.iter().take(3) {
                    let b = [c.bbox[0].saturating_sub(k), c.bbox[1].saturating_sub(k), (c.bbox[2] + k).min(w), (c.bbox[3] + k).min(h)];
                    let share = d.crop(b).area() as f64 / ref_area;
                    if share < 0.004 {
                        continue;
                    }
                    // Image fractions (right, up) of the box, then model coordinates when the view has them.
                    let f = [[b[0] as f64 / w as f64, b[2] as f64 / w as f64], [1.0 - b[3] as f64 / h as f64, 1.0 - b[1] as f64 / h as f64]];
                    out.push(match axes {
                        Some(ax) => {
                            let span = [[u0, u1], [v0, v1]];
                            let range = |i: usize| {
                                let ends = [0, 1].map(|e| ax[i].1 * (span[i][0] + f[i][e] * (span[i][1] - span[i][0])));
                                [ends[0].min(ends[1]), ends[0].max(ends[1])]
                            };
                            let (a, b) = (range(0), range(1));
                            Blob { share, axes: [AXES[ax[0].0], AXES[ax[1].0]], lo: [round4(a[0]), round4(b[0])], hi: [round4(a[1]), round4(b[1])] }
                        }
                        None => Blob { share, axes: ['u', 'v'], lo: [round4(f[0][0]), round4(f[1][0])], hi: [round4(f[0][1]), round4(f[1][1])] },
                    });
                }
                out
            };
            views.push(ViewScore {
                name: v.name.clone(),
                iou: score,
                ref_aspect: v.aspect(),
                model_aspect: (u1 - u0) / (v1 - v0),
                missing: missing.area() as f64 / ref_area,
                extra: extra.area() as f64 / ref_area,
                missing_at: blobs(&missing),
                extra_at: blobs(&extra),
                hint,
            });

            if out_dir.is_some() {
                let mut overlay = Vec::with_capacity(w * h * 3);
                for i in 0..w * h {
                    overlay.extend_from_slice(match (reference.px[i], model.px[i]) {
                        (true, true) => &[150, 150, 150],
                        (true, false) => &[220, 40, 40],
                        (false, true) => &[40, 80, 230],
                        (false, false) => &[255u8, 255, 255],
                    });
                }
                // Frame the render exactly on the model's projected bounding box, so the silhouette
                // mask lines up with it and the background can be cut away whatever the materials.
                let (mu, mv) = (u1 - u0, v1 - v0);
                let side = |d: f64| ((640.0 * d / mu.max(mv)).round() as u32).max(1);
                let fwd = up.cross(right);
                let mid = Vec3::new((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0);
                let (cu, cv, cf) = ((u0 + u1) / 2.0, (v0 + v1) / 2.0, mid.dot(fwd));
                let target = Vec3::new(
                    right.x * cu + up.x * cv + fwd.x * cf,
                    right.y * cu + up.y * cv + fwd.y * cf,
                    right.z * cu + up.z * cv + fwd.z * cf,
                );
                let mut shot = render_view(
                    meshes,
                    &ViewOpts { yaw_deg: v.yaw, pitch_deg: v.pitch, width: side(mu), height: side(mv), ortho_scale: Some(mu.max(mv)), target: Some(target), shadows: false, ..Default::default() },
                )?;
                let cut = model.resized(shot.w as usize, shot.h as usize);
                for (i, inside) in cut.px.iter().enumerate() {
                    if !inside {
                        shot.rgb[i * 3..i * 3 + 3].copy_from_slice(&SHEET_BACKDROP);
                    }
                }
                rows.push([
                    ViewImage { w: v.mask.w as u32, h: v.mask.h as u32, rgb: v.rgb.clone() },
                    shot,
                    ViewImage { w: w as u32, h: h as u32, rgb: overlay },
                ]);
            }
        }

        let sheet = match out_dir {
            Some(dir) => {
                std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", crate::path_str(dir)))?;
                let path = dir.join("sheet.png");
                std::fs::write(&path, png_bytes(&contact_sheet(&rows))).map_err(|e| format!("cannot write {}: {e}", crate::path_str(&path)))?;
                Some(crate::path_str(&path))
            }
            None => None,
        };
        let mean_iou = views.iter().map(|v| v.iou).sum::<f64>() / views.len() as f64;
        let min_iou = views.iter().map(|v| v.iou).fold(f64::INFINITY, f64::min);
        // The model's size rescaled so its longest side matches the references', for a like-for-like read.
        let raw = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let longest = raw.iter().cloned().fold(0.0, f64::max).max(1e-300);
        Ok(Comparison {
            views,
            mean_iou,
            min_iou,
            reference_size: self.size(),
            model_size: raw,
            model_size_scaled: raw.map(|d| d / longest * self.longest),
            sheet,
        })
    }
}

fn round4(v: f64) -> f64 {
    let r = (v * 1e4).round() / 1e4;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// A number as written into a script: at most four decimals, no trailing zeros.
fn num(v: f64) -> String {
    let s = format!("{:.4}", round4(v));
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Scale an image to fit `max_w` x `max_h`, averaging source pixels when shrinking.
fn fit_image(img: &ViewImage, max_w: usize, max_h: usize) -> ViewImage {
    let (sw, sh) = (img.w as usize, img.h as usize);
    let s = (max_w as f64 / sw as f64).min(max_h as f64 / sh as f64);
    let (dw, dh) = (((sw as f64 * s) as usize).clamp(1, max_w), ((sh as f64 * s) as usize).clamp(1, max_h));
    let mut rgb = Vec::with_capacity(dw * dh * 3);
    for y in 0..dh {
        let (y0, y1) = (y * sh / dh, ((y + 1) * sh / dh).max(y * sh / dh + 1).min(sh));
        for x in 0..dw {
            let (x0, x1) = (x * sw / dw, ((x + 1) * sw / dw).max(x * sw / dw + 1).min(sw));
            let mut sum = [0usize; 3];
            for yy in y0..y1 {
                for xx in x0..x1 {
                    for k in 0..3 {
                        sum[k] += img.rgb[(yy * sw + xx) * 3 + k] as usize;
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            rgb.extend(sum.map(|c| (c / n) as u8));
        }
    }
    ViewImage { w: dw as u32, h: dh as u32, rgb }
}

/// Rows of tiles on a white sheet (reference, model, difference for a comparison).
pub(crate) fn contact_sheet<const N: usize>(rows: &[[ViewImage; N]]) -> ViewImage {
    const CELL: (usize, usize) = (470, 310);
    let (w, h) = (CELL.0 * N, CELL.1 * rows.len().max(1));
    let mut rgb = vec![255u8; w * h * 3];
    for (r, row) in rows.iter().enumerate() {
        for (c, tile) in row.iter().enumerate() {
            let t = fit_image(tile, CELL.0 - 10, CELL.1 - 10);
            let (tw, th) = (t.w as usize, t.h as usize);
            let (ox, oy) = (c * CELL.0 + (CELL.0 - tw) / 2, r * CELL.1 + (CELL.1 - th) / 2);
            for y in 0..th {
                let dst = ((oy + y) * w + ox) * 3;
                rgb[dst..dst + tw * 3].copy_from_slice(&t.rgb[y * tw * 3..(y + 1) * tw * 3]);
            }
        }
    }
    ViewImage { w: w as u32, h: h as u32, rgb }
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewMeasure {
    pub name: String,
    pub image: String,
    pub yaw: f64,
    pub pitch: f64,
    pub image_size: [usize; 2],
    pub bbox: [usize; 4],
    /// Share of the bounding box the silhouette covers.
    pub fill: f64,
    /// World axis along image-right and image-up (`+x`, `-y`, ...); `None` for an oblique camera.
    pub right: Option<String>,
    pub up: Option<String>,
    pub px_per_unit: Option<f64>,
    /// Width and height of this silhouette relative to the size all views agree on (0 = agrees).
    pub stretch: Option<[f64; 2]>,
    /// Overlap of the silhouette with its own mirror image, for views that look along Y or Z.
    pub symmetry: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PairCheck {
    pub a: String,
    pub b: String,
    /// Overlap of `a` with the mirror image of `b`: near 1 when they are opposite sides.
    pub mirrored_iou: f64,
    pub same_iou: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Measure {
    pub convention: &'static str,
    pub longest: f64,
    /// Subject size along x, y, z in model units.
    pub size: [Option<f64>; 3],
    pub views: Vec<ViewMeasure>,
    pub pairs: Vec<PairCheck>,
    /// The parts of each silhouette that the other views leave no room for
    /// ([`RefSet::contradictions`]); each is also one of the `warnings`.
    pub contradictions: Vec<crate::regions::Contradiction>,
    pub ignored: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outline {
    pub view: String,
    /// The model axes of the two coordinates of each point (`u`, `v` for an angled view: image
    /// right and image up).
    pub axes: [char; 2],
    pub points: Vec<[f64; 2]>,
    /// Openings through the silhouette, each a polygon like `points`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holes: Vec<Vec<[f64; 2]>>,
}

/// Where an angled reference picture sits on the model, as fitted by [`RefSet::place`].
#[derive(Debug, Clone, Serialize)]
pub struct Placement {
    pub view: String,
    pub yaw: f64,
    pub pitch: f64,
    pub px_per_unit: f64,
    /// Camera-plane position (image right, image up, in model units from the origin) of the
    /// top-left corner of the silhouette box.
    pub corner: [f64; 2],
    /// Overlap (intersection over union) of the silhouette with the solid's projection.
    pub iou: f64,
    /// Share of the silhouette lying outside the solid's projection.
    pub outside: f64,
}

/// The visual hull script and what the angled views did to it.
#[derive(Debug, Clone, Serialize)]
pub struct Hull {
    pub script: String,
    /// The angled views that carved the hull, in order.
    pub carved_by: Vec<Placement>,
    /// Angled views left out: name and reason.
    pub skipped: Vec<[String; 2]>,
}

/// Longest side, in pixels, of the solid's projection that [`RefSet::place`] samples.
const PLACE_SOLID_SIDE: f64 = 768.0;
/// Longest side, in pixels, the reference silhouette is reduced to while it is being placed.
const PLACE_REF_SIDE: f64 = 256.0;
/// How much a share of the silhouette outside the solid costs against the same share of overlap.
/// Overlap alone prefers a silhouette blown up to cover a solid that is too big; this outweighs it.
const PLACE_OUTSIDE_WEIGHT: f64 = 4.0;
/// Directions in which the silhouette's reach is held against the solid's.
const PLACE_DIRECTIONS: usize = 16;
/// What reaching past the solid costs, per direction and per unit of the solid's size.
const PLACE_REACH_WEIGHT: f64 = 4.0;
/// An angled view with more of its silhouette than this outside the solid contradicts the others.
const MAX_OUTSIDE: f64 = 0.03;
/// A cut may uncover at most this share of an axis view's silhouette.
const MAX_AXIS_LOSS: f64 = 0.01;

/// Holes worth cutting: at least a two-thousandth of the silhouette, simplified like the outline.
fn silhouette_holes(mask: &Mask, px_tol: f64) -> Vec<Vec<(f64, f64)>> {
    trace_holes(mask, (mask.area() / 2000).max(16)).iter().map(|h| simplify_closed(h, px_tol)).filter(|h| h.len() >= 3).collect()
}

/// A region where model and reference differ, as a box in model coordinates of the view's two
/// axes (image fractions `u`/`v` for an oblique camera).
#[derive(Debug, Clone, Serialize)]
pub struct Blob {
    /// Differing area inside the box, as a share of the reference silhouette.
    pub share: f64,
    pub axes: [char; 2],
    pub lo: [f64; 2],
    pub hi: [f64; 2],
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewScore {
    pub name: String,
    /// Silhouette overlap after fitting both to their bounding boxes (1 = identical outline).
    pub iou: f64,
    pub ref_aspect: f64,
    pub model_aspect: f64,
    /// Reference area the model does not cover / model area outside the reference, as shares of the reference.
    pub missing: f64,
    pub extra: f64,
    pub missing_at: Vec<Blob>,
    pub extra_at: Vec<Blob>,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub views: Vec<ViewScore>,
    pub mean_iou: f64,
    pub min_iou: f64,
    pub reference_size: [Option<f64>; 3],
    pub model_size: [f64; 3],
    /// `model_size` rescaled so its longest side equals the references' longest side.
    pub model_size_scaled: [f64; 3],
    pub sheet: Option<String>,
}

/// A reference picture under a ruled grid in model coordinates (see [`RefSet::grid`]).
#[derive(Debug, Clone)]
pub struct Grid {
    pub view: String,
    /// Model axes along image-right and image-up.
    pub axes: [char; 2],
    /// Model units between two lines.
    pub step: f64,
    /// Picture pixels per model unit in the grid image, along image-right and image-up.
    pub px_per_unit: [f64; 2],
    /// Pixel in `image` of the model coordinate `(0, 0)` of the two axes.
    pub origin: [f64; 2],
    pub image: ViewImage,
}

impl Grid {
    /// Pixel of the model coordinate `(a, b)` along the view's two axes.
    pub fn pixel(&self, a: f64, b: f64) -> [f64; 2] {
        [self.origin[0] + a * self.px_per_unit[0], self.origin[1] - b * self.px_per_unit[1]]
    }
}

/// 3 x 5 digits and signs for the grid labels, one row per byte, most significant bit left.
fn grid_glyph(ch: u8) -> [u8; 5] {
    match ch {
        b'0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        b'1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        b'2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        b'3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        b'4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        b'5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        b'6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        b'7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        b'8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        b'9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        b'-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        b'.' => [0b000, 0b000, 0b000, 0b000, 0b010],
        b'x' => [0b000, 0b101, 0b010, 0b010, 0b101],
        b'y' => [0b000, 0b101, 0b101, 0b010, 0b100],
        b'z' => [0b000, 0b111, 0b010, 0b100, 0b111],
        _ => [0; 5],
    }
}

/// Pixel width of `text` in the grid font.
fn grid_text_width(text: &str) -> usize {
    text.len() * 8
}

fn grid_text(img: &mut ViewImage, x: i64, y: i64, text: &str, colour: [u8; 3]) {
    for (i, ch) in text.bytes().enumerate() {
        for (row, bits) in grid_glyph(ch).iter().enumerate() {
            for col in 0..3i64 {
                if (bits >> (2 - col)) & 1 == 0 {
                    continue;
                }
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let (px, py) = (x + i as i64 * 8 + col * 2 + dx, y + row as i64 * 2 + dy);
                    if px >= 0 && py >= 0 && (px as u32) < img.w && (py as u32) < img.h {
                        let o = ((py as u32 * img.w + px as u32) * 3) as usize;
                        img.rgb[o..o + 3].copy_from_slice(&colour);
                    }
                }
            }
        }
    }
}

impl RefSet {
    /// The reference picture of an axis-aligned view with a grid ruled over it in model coordinates,
    /// for reading where a feature starts and ends (a step, a chamfer, a panel line) without guessing.
    ///
    /// Lines are `step` model units apart (`None` picks 1, 2 or 5 times a power of ten that gives
    /// 8 to 20 lines along the longer side), labelled along the left and bottom edges, with faint
    /// lines at a fifth of the step between them; the lines through 0 are drawn in red. The letter
    /// in the top-left corner names the vertical axis, the one in the bottom-left the horizontal. The coordinates are those of [`RefSet::outline`]: X and Y centred
    /// on the origin, Z from 0.
    pub fn grid(&self, name: &str, step: Option<f64>) -> Result<Grid, String> {
        let v = self.view(name)?;
        let ax = v.axes().ok_or(format!("view '{name}' is not along a world axis, so its picture has no model grid"))?;
        let size = self.size();
        let (sa, sb) = match (size[ax[0].0], size[ax[1].0]) {
            (Some(a), Some(b)) => (a, b),
            _ => return Err(format!("view '{name}': size unknown; add a second view")),
        };
        let step = match step {
            Some(s) if s.is_finite() && s > 0.0 && sa.max(sb) / s <= 400.0 => s,
            Some(s) => return Err(format!("grid step {s} must be greater than 0 and give at most 400 lines")),
            None => {
                let mut s = 10f64.powf((sa.max(sb) / 8.0).log10().floor());
                for m in [5.0, 2.0] {
                    if sa.max(sb) / (s * m) >= 8.0 {
                        s *= m;
                        break;
                    }
                }
                s
            }
        };
        // Enlarge small pictures so the labels do not crowd them.
        let zoom = (900 / v.mask.w.max(v.mask.h).max(1)).clamp(1, 8);
        let (pw, ph) = (v.mask.w * zoom, v.mask.h * zoom);
        let decimals = if step >= 1.0 && step.fract() == 0.0 { 0 } else { (-step.log10().floor()).max(1.0) as usize + usize::from(step * 10f64.powf(-step.log10().floor()) % 1.0 > 1e-9) };
        let label = |x: f64| {
            let t = format!("{x:.decimals$}");
            if t.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') { format!("{:.decimals$}", 0.0) } else { t }
        };
        // Model value at the picture's left/bottom edge and its change per pixel, per axis.
        let offset = |axis: (usize, f64), len: f64| if axis.0 == 2 { len / 2.0 } else { 0.0 };
        let (a0, b0) = (offset(ax[0], sa) - ax[0].1 * sa / 2.0, offset(ax[1], sb) - ax[1].1 * sb / 2.0);
        let (ka, kb) = (ax[0].1 * pw as f64 / sa, ax[1].1 * ph as f64 / sb);
        let widest = [a0, a0 + pw as f64 / ka, b0, b0 + ph as f64 / kb].iter().map(|x| grid_text_width(&label(*x))).max().unwrap_or(8);
        let (left, bottom, pad) = (widest + 10, 20usize, 12usize);
        let (w, h) = (left + pw + pad, pad + ph + bottom);
        let mut img = ViewImage { w: w as u32, h: h as u32, rgb: vec![255; w * h * 3] };
        for y in 0..ph {
            for x in 0..pw {
                let (s, d) = (((y / zoom) * v.mask.w + x / zoom) * 3, ((pad + y) * w + left + x) * 3);
                img.rgb[d..d + 3].copy_from_slice(&v.rgb[s..s + 3]);
            }
        }
        let origin = [left as f64 - a0 * ka, (pad + ph) as f64 + b0 * kb];
        let mut blend = |x: usize, y: usize, c: [u8; 3], share: u32| {
            let o = (y * w + x) * 3;
            for k in 0..3 {
                img.rgb[o + k] = ((img.rgb[o + k] as u32 * (8 - share) + c[k] as u32 * share) / 8) as u8;
            }
        };
        const LINE: [u8; 3] = [0, 150, 220];
        const ZERO: [u8; 3] = [230, 30, 30];
        let lines = |from: f64, to: f64| -> Vec<f64> {
            let (lo, hi) = (from.min(to), from.max(to));
            (((lo / step) - 1e-9).ceil() as i64..=((hi / step) + 1e-9).floor() as i64).map(|i| i as f64 * step).collect()
        };
        let (va, vb) = (lines(a0, a0 + pw as f64 / ka), lines(b0, b0 + ph as f64 / kb));
        // Faint unlabelled lines at a fifth of the step, where they stay at least 8 pixels apart.
        if step / 5.0 * ka.abs().min(kb.abs()) >= 8.0 {
            let minor = |from: f64, to: f64| -> Vec<f64> {
                let (lo, hi) = (from.min(to), from.max(to));
                (((lo / step * 5.0) - 1e-9).ceil() as i64..=((hi / step * 5.0) + 1e-9).floor() as i64).filter(|i| i % 5 != 0).map(|i| i as f64 * step / 5.0).collect()
            };
            for a in minor(a0, a0 + pw as f64 / ka) {
                let x = ((origin[0] + a * ka).round() as usize).clamp(left, left + pw - 1);
                for y in pad..pad + ph {
                    blend(x, y, LINE, 1);
                }
            }
            for b in minor(b0, b0 + ph as f64 / kb) {
                let y = ((origin[1] - b * kb).round() as usize).clamp(pad, pad + ph - 1);
                for x in left..left + pw {
                    blend(x, y, LINE, 1);
                }
            }
        }
        for &a in &va {
            let x = ((origin[0] + a * ka).round() as usize).clamp(left, left + pw - 1);
            let (c, share) = if a.abs() < step * 1e-6 { (ZERO, 6) } else { (LINE, 4) };
            for y in pad..pad + ph {
                blend(x, y, c, share);
            }
        }
        for &b in &vb {
            let y = ((origin[1] - b * kb).round() as usize).clamp(pad, pad + ph - 1);
            let (c, share) = if b.abs() < step * 1e-6 { (ZERO, 6) } else { (LINE, 4) };
            for x in left..left + pw {
                blend(x, y, c, share);
            }
        }
        // Labels: skip one that would run into the label before it.
        let ink = [40, 40, 40];
        let mut last_end = i64::MIN;
        let mut along: Vec<(i64, String)> = va.iter().map(|&a| ((origin[0] + a * ka).round() as i64, label(a))).collect();
        along.sort_by_key(|l| l.0);
        for (x, t) in along {
            let start = x - grid_text_width(&t) as i64 / 2;
            if start > last_end + 6 {
                grid_text(&mut img, start, (pad + ph + 5) as i64, &t, ink);
                last_end = start + grid_text_width(&t) as i64;
            }
        }
        let mut last_top = i64::MIN;
        let mut up: Vec<(i64, String)> = vb.iter().map(|&b| ((origin[1] - b * kb).round() as i64, label(b))).collect();
        up.sort_by_key(|l| l.0);
        for (y, t) in up {
            if y - 5 > last_top + 14 || last_top == i64::MIN {
                grid_text(&mut img, (left - 5 - grid_text_width(&t)) as i64, y - 5, &t, ink);
                last_top = y - 5;
            }
        }
        grid_text(&mut img, 2, (pad + ph + 5) as i64, &AXES[ax[0].0].to_string(), ZERO);
        grid_text(&mut img, 2, 1, &AXES[ax[1].0].to_string(), ZERO);
        Ok(Grid { view: name.to_string(), axes: [AXES[ax[0].0], AXES[ax[1].0]], step, px_per_unit: [ka, kb], origin, image: img })
    }
}
