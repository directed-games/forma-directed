//! `make_loft_ex(.., smooth = true)`: the wall curves through every section.
use forma_core::primitives::{make_loft, make_loft_ex};
use forma_core::{MeshInvariants, PolyMesh};

fn circle(r: f64, n: usize) -> Vec<(f64, f64)> {
    (0..n).map(|i| {
        let a = std::f64::consts::TAU * i as f64 / n as f64;
        (r * a.cos(), r * a.sin())
    }).collect()
}

fn square(h: f64) -> Vec<(f64, f64)> {
    vec![(-h, -h), (h, -h), (h, h), (-h, h)]
}

/// Largest distance from the Z axis among vertices at height `z`.
fn radius_at(m: &PolyMesh, z: f64) -> f64 {
    let ring: Vec<f64> = m.verts.iter().filter(|v| (v.z - z).abs() < 1e-9).map(|v| v.x.hypot(v.y)).collect();
    assert!(!ring.is_empty(), "no ring at z = {z}");
    ring.into_iter().fold(0.0, f64::max)
}

fn assert_closed_solid(m: &PolyMesh) -> MeshInvariants {
    let inv = MeshInvariants::compute(m);
    assert!(inv.watertight && inv.consistent_winding, "{inv:?}");
    assert_eq!((inv.non_manifold_edges, inv.boundary_edges, inv.nan_verts, inv.components), (0, 0, 0, 1), "{inv:?}");
    assert!(inv.signed_volume > 0.0, "{inv:?}");
    inv
}

#[test]
fn smooth_loft_passes_through_every_section_and_bulges_between_them() {
    let secs = vec![(0.0, circle(1.0, 24)), (1.0, circle(2.0, 24)), (2.0, circle(1.0, 24))];
    let ruled = make_loft(&secs, 24, 1).unwrap();
    let smooth = make_loft_ex(&secs, 24, true, 1).unwrap();
    assert_closed_solid(&smooth);

    // 6 rings per span: 2 spans -> 13 rings of 24 points, 12 bands of quads plus two caps.
    assert_eq!(smooth.verts.len(), 13 * 24);
    assert_eq!(smooth.faces.len(), 12 * 24 + 2);

    // The section rings are untouched.
    for (z, r) in [(0.0, 1.0), (1.0, 2.0), (2.0, 1.0)] {
        assert!((radius_at(&smooth, z) - r).abs() < 1e-9, "z {z}");
    }
    // Through radii 1, 2, 1 the smooth wall is the parabola r = 1 + 2z - z^2: 1.75 at z = 0.5,
    // where the ruled loft would be at 1.5.
    assert!((radius_at(&smooth, 0.5) - 1.75).abs() < 1e-9, "{}", radius_at(&smooth, 0.5));
    assert!((radius_at(&smooth, 1.5) - 1.75).abs() < 1e-9);
    assert!(MeshInvariants::compute(&smooth).volume > MeshInvariants::compute(&ruled).volume);
}

#[test]
fn four_or_more_sections_use_a_cubic_and_stay_closed() {
    let secs = vec![(0.0, circle(1.0, 32)), (1.0, circle(1.6, 32)), (2.5, circle(0.7, 32)), (3.0, circle(0.9, 32)), (4.0, circle(0.3, 32))];
    let m = make_loft_ex(&secs, 32, true, 1).unwrap();
    assert_closed_solid(&m);
    assert_eq!(m.verts.len(), (4 * 6 + 1) * 32);
    for (z, sec) in &secs {
        let r = sec[0].0.hypot(sec[0].1);
        assert!((radius_at(&m, *z) - r).abs() < 1e-9, "z {z}");
    }
    // Rings rise monotonically: no fold-back between sections.
    let mut zs: Vec<f64> = m.verts.iter().step_by(32).map(|v| v.z).collect();
    let sorted = { let mut s = zs.clone(); s.sort_by(f64::total_cmp); s };
    assert_eq!(zs, sorted);
    zs.dedup();
    assert_eq!(zs.len(), 4 * 6 + 1);
}

#[test]
fn sections_of_different_shapes_blend() {
    // Square base to a circle to a small square: still one closed solid.
    let secs = vec![(0.0, square(1.0)), (1.0, circle(1.2, 16)), (2.0, square(0.4))];
    assert_closed_solid(&make_loft_ex(&secs, 32, true, 1).unwrap());
}

#[test]
fn without_smooth_or_with_two_sections_the_mesh_is_the_ruled_loft() {
    let three = vec![(0.0, circle(1.0, 16)), (1.0, circle(2.0, 16)), (2.0, circle(1.0, 16))];
    let same = |a: &PolyMesh, b: &PolyMesh| a.verts == b.verts && a.faces.len() == b.faces.len() && a.faces.iter().zip(&b.faces).all(|(x, y)| x.verts == y.verts && x.tags == y.tags);
    assert!(same(&make_loft(&three, 24, 1).unwrap(), &make_loft_ex(&three, 24, false, 1).unwrap()));
    let two = &three[..2];
    assert!(same(&make_loft(two, 24, 1).unwrap(), &make_loft_ex(two, 24, true, 1).unwrap()));
}

#[test]
fn smooth_loft_rejects_repeated_heights_and_keeps_section_order_free() {
    let dup = vec![(0.0, circle(1.0, 16)), (1.0, circle(2.0, 16)), (1.0, circle(1.5, 16))];
    let e = make_loft_ex(&dup, 24, true, 1).unwrap_err();
    assert!(e.contains("distinct"), "{e}");

    let up = vec![(0.0, circle(1.0, 16)), (1.0, circle(2.0, 16)), (2.0, circle(1.0, 16))];
    let shuffled = vec![up[2].clone(), up[0].clone(), up[1].clone()];
    assert_eq!(make_loft_ex(&up, 24, true, 1).unwrap().verts, make_loft_ex(&shuffled, 24, true, 1).unwrap().verts);
}

/// Found in review: the smooth loft skipped the ring alignment the ruled loft does, so a square
/// (sampled from its first corner) and a circle (sampled from angle 0) were joined 45 degrees out
/// of step and the wall came out twisted, with a third less volume than the ruled loft.
#[test]
fn sections_of_different_shapes_are_not_twisted() {
    let secs = vec![(0.0, square(1.0)), (1.0, circle(1.2, 16)), (2.0, square(0.4))];
    let ruled = assert_closed_solid(&make_loft(&secs, 32, 1).unwrap()).signed_volume;
    let smooth = assert_closed_solid(&make_loft_ex(&secs, 32, true, 1).unwrap()).signed_volume;
    assert!(smooth > ruled, "a wall bulging through the wide middle section holds more than the ruled one: {smooth} vs {ruled}");
    // the same square listed from two different corners
    let a = vec![(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let b = vec![(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
    let v = assert_closed_solid(&make_loft_ex(&[(0.0, a.clone()), (1.0, b), (2.0, a)], 24, true, 1).unwrap()).signed_volume;
    assert!((v - 8.0).abs() < 1e-9, "{v}");
}

/// Found in review: one global spline with parameters proportional to z overshot without bound
/// when two sections sat close together (a wall 1.6 wide from sections no wider than 1).
#[test]
fn the_wall_stays_between_neighbouring_sections() {
    let secs = vec![(0.0, circle(0.95, 16)), (0.02, circle(1.0, 16)), (1.0, circle(1.0, 16))];
    let m = make_loft_ex(&secs, 16, true, 1).unwrap();
    assert_closed_solid(&m);
    let widest = m.verts.iter().map(|v| v.x.hypot(v.y)).fold(0.0, f64::max);
    assert!(widest <= 1.0 + 1e-9, "{widest}");
    // a bottle: straight body, short shoulder, straight neck
    let bottle = vec![(0.0, circle(1.0, 16)), (2.0, circle(1.0, 16)), (2.2, circle(0.3, 16)), (3.0, circle(0.3, 16))];
    let m = make_loft_ex(&bottle, 16, true, 1).unwrap();
    assert_closed_solid(&m);
    for v in &m.verts {
        let r = v.x.hypot(v.y);
        assert!((0.3 - 1e-9..=1.0 + 1e-9).contains(&r), "radius {r} at z = {}", v.z);
        if v.z <= 2.0 {
            assert!((r - 1.0).abs() < 1e-9, "the body is straight: radius {r} at z = {}", v.z);
        }
    }
}
