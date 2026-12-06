//! `loft(sections, resample=false)`: the wall runs through each section's own points.
//!
//! The default loft spreads `segs` points evenly along every outline, so a polygon's corners fall
//! between samples and get cut off (an octagon lofted with `segs=8` loses 4% of its volume).
use forma_core::Scene;
use forma_lang::{eval_script, Dialect};

const OCT: &str = "def oct(w, h, c) = [(w / 2 - c, -h / 2), (w / 2, c - h / 2), (w / 2, h / 2 - c), (w / 2 - c, h / 2), (c - w / 2, h / 2), (-w / 2, h / 2 - c), (-w / 2, c - h / 2), (c - w / 2, -h / 2)]\n";

fn run(src: &str) -> Result<Scene, String> {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, &format!("{OCT}{src}")).map(|_| s)
}

fn volume(s: &Scene, part: &str) -> f64 {
    s.get_part(part).unwrap_or_else(|e| panic!("no part {part}: {e}")).signed_volume()
}

#[test]
fn a_prism_keeps_its_corners_and_its_exact_volume() {
    let s = run("a = loft([(0, oct(2, 2, 0.5)), (1, oct(2, 2, 0.5))], resample=false)\n\
                 b = loft([(0, oct(2, 2, 0.5)), (1, oct(2, 2, 0.5))], segs=8)")
    .unwrap();
    // A 2 x 2 square with four 0.5 corner cuts, 1 high.
    assert!((volume(&s, "a") - 3.5).abs() < 1e-12, "{}", volume(&s, "a"));
    assert!(volume(&s, "b") < 3.4, "the resampled loft is expected to cut the corners: {}", volume(&s, "b"));
    let a = s.get_part("a").unwrap();
    assert_eq!(a.verts.len(), 16);
    for (x, y) in [(0.5, -1.0), (1.0, -0.5), (1.0, 0.5), (0.5, 1.0), (-0.5, 1.0), (-1.0, 0.5), (-1.0, -0.5), (-0.5, -1.0)] {
        for z in [0.0, 1.0] {
            assert!(
                a.verts.iter().any(|v| (v.x - x).abs() < 1e-12 && (v.y - y).abs() < 1e-12 && (v.z - z).abs() < 1e-12),
                "corner ({x}, {y}, {z}) is not a vertex"
            );
        }
    }
}

#[test]
fn a_taper_joins_point_i_to_point_i() {
    // Frustum between two similar octagons: volume = h / 3 * (A0 + A1 + sqrt(A0 * A1)).
    let s = run("a = loft([(0, oct(2, 2, 0.5)), (3, oct(1, 1, 0.25))], resample=false)").unwrap();
    let (a0, a1) = (3.5, 0.875);
    let want = (a0 + a1 + f64::sqrt(a0 * a1)) * 3.0 / 3.0;
    assert!((volume(&s, "a") - want).abs() < 1e-9, "{} vs {want}", volume(&s, "a"));
}

#[test]
fn a_different_start_point_or_winding_does_not_twist_the_wall() {
    let s = run("a = loft([(0, [(0, 0), (0, 1), (1, 1), (1, 0)]), (1, [(1, 1), (0, 1), (0, 0), (1, 0)])], resample=false)").unwrap();
    assert!((volume(&s, "a") - 1.0).abs() < 1e-12, "{}", volume(&s, "a"));
}

#[test]
fn smooth_and_hollow_lofts_keep_the_section_points_too() {
    let s = run("c = loft([(0, oct(2, 2, 0.5)), (1, oct(1, 1, 0.25)), (2, oct(2, 2, 0.5))], resample=false, smooth=true)\n\
                 d = loft([(0, oct(2, 2, 0.5)), (1, oct(1.6, 1.6, 0.4))], resample=false, t=0.05)")
    .unwrap();
    let c = s.get_part("c").unwrap();
    // The curved wall still passes through the drawn corners of the middle section.
    assert!(c.verts.iter().any(|v| (v.x - 0.5).abs() < 1e-9 && (v.y + 0.25).abs() < 1e-9 && (v.z - 1.0).abs() < 1e-9));
    assert_eq!(c.verts.iter().filter(|v| v.z.abs() < 1e-12).count(), 8);
    assert!(volume(&s, "d") > 0.0);
}

#[test]
fn sections_with_different_point_counts_or_a_segs_argument_are_errors() {
    let e = run("a = loft([(0, [(0, 0), (1, 0), (1, 1), (0, 1)]), (1, [(0, 0), (1, 0), (0, 1)])], resample=false)").err().unwrap();
    assert!(e.contains("same number of points") && e.contains("4 and 3"), "{e}");
    let e = run("a = loft([(0, oct(2, 2, 0.5)), (1, oct(2, 2, 0.5))], resample=false, segs=16)").err().unwrap();
    assert!(e.contains("remove segs"), "{e}");
    let e = run("a = loft([(0, oct(2, 2, 0.5)), (1, oct(1, 1, 0.25)), (2, oct(2, 2, 0.5))], resample=false, smooth=true, t=0.05)").err().unwrap();
    assert!(e.contains("wall thickness"), "{e}");
}
