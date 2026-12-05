//! `box_uv(tile=)`: world-scale box projection UVs for tiling materials (#67).
use forma_core::{PolyMesh, Scene};
use forma_lang::{eval_script, Dialect};

fn part(src: &str, name: &str) -> (Scene, PolyMesh) {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, src).expect("script evaluates");
    let m = (**s.get_part(name).expect("part exists")).clone();
    (s, m)
}

/// UV bounds over all face corners.
fn uv_bounds(m: &PolyMesh) -> ([f32; 2], [f32; 2]) {
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    for f in &m.faces {
        assert_eq!(f.uvs.len(), f.verts.len(), "every face corner gets a UV");
        for uv in &f.uvs {
            for k in 0..2 {
                lo[k] = lo[k].min(uv[k]);
                hi[k] = hi[k].max(uv[k]);
            }
        }
    }
    (lo, hi)
}

#[test]
fn one_uv_unit_per_tile_metres_on_every_face() {
    let (_, m) = part("a = box(2, 4, 6) | box_uv(1)", "a");
    for (fi, f) in m.faces.iter().enumerate() {
        // Each face's UV extent equals its two in-plane side lengths in metres.
        let mut lo = [f32::INFINITY; 2];
        let mut hi = [f32::NEG_INFINITY; 2];
        for uv in &f.uvs {
            for k in 0..2 {
                lo[k] = lo[k].min(uv[k]);
                hi[k] = hi[k].max(uv[k]);
            }
        }
        let n = m.face_normal(fi);
        let want = if n.z.abs() > 0.5 { [2.0, 4.0] } else if n.x.abs() > 0.5 { [4.0, 6.0] } else { [2.0, 6.0] };
        let got = [hi[0] - lo[0], hi[1] - lo[1]];
        assert!((got[0] - want[0]).abs() < 1e-5 && (got[1] - want[1]).abs() < 1e-5, "face {fi}: {got:?} != {want:?}");
    }
}

#[test]
fn tile_and_scene_unit_set_the_repeat_size() {
    let (_, m) = part("a = box(2, 2, 2) | box_uv(tile=2)", "a");
    assert_eq!(uv_bounds(&m), ([-0.5, -0.5], [0.5, 0.5]));

    // 2000 mm == 2 m, so a mm scene gets the same UVs as the metre scene.
    let (_, mm) = part("units(\"mm\")\na = box(2000, 2000, 2000) | box_uv(tile=2)", "a");
    assert_eq!(uv_bounds(&mm), ([-0.5, -0.5], [0.5, 0.5]));
}

#[test]
fn opposite_faces_are_not_mirrored() {
    let (_, m) = part("a = box(1, 1, 1) | box_uv(1)", "a");
    for (fi, f) in m.faces.iter().enumerate() {
        // Signed UV area must be positive for an outward-facing CCW face.
        let mut area = 0.0f32;
        for i in 0..f.uvs.len() {
            let (a, b) = (f.uvs[i], f.uvs[(i + 1) % f.uvs.len()]);
            area += a[0] * b[1] - b[0] * a[1];
        }
        assert!(area > 0.0, "face {fi} has mirrored UVs (signed area {area})");
    }
}

#[test]
fn invalid_tile_is_rejected() {
    for src in ["a = box(1, 1, 1) | box_uv(0)", "a = box(1, 1, 1) | box_uv(-1)", "a = box(1, 1, 1) | box_uv(size=1)"] {
        assert!(eval_script(&mut Scene::new(), Dialect::Pipe, src).is_err(), "{src}");
    }
}
