use forma_core::boolean::{boolean_op, has_self_intersections, BoolOp};
use forma_core::fillet::fillet_edges;
use forma_core::invariants::MeshInvariants;
use forma_core::math::Vec3;
use forma_core::primitives::{make_box, make_cone, make_cylinder, make_extrude_2d, make_sphere};
use forma_core::selector::{EdgeSelector, FaceSelector};
use forma_core::{PolyMesh, Scene};
use std::f64::consts::PI;

fn between(a: &str, b: &str) -> EdgeSelector {
    EdgeSelector::parse_simple(&format!("between:{a},{b}")).expect("valid between: selector")
}

fn assert_solid(m: &PolyMesh, what: &str) -> MeshInvariants {
    let inv = MeshInvariants::compute(m);
    assert!(inv.is_valid_solid(), "{what}: not a valid solid: {inv:?}");
    assert!(!has_self_intersections(m), "{what}: self-intersects");
    inv
}

/// Volume of a convex box rounded on all 12 edges: Minkowski sum of the inset box with a ball.
fn rounded_box_volume(a: f64, b: f64, c: f64, r: f64) -> f64 {
    let (x, y, z) = (a - 2.0 * r, b - 2.0 * r, c - 2.0 * r);
    x * y * z
        + 2.0 * r * (x * y + y * z + x * z)
        + PI * r * r * (x + y + z)
        + 4.0 / 3.0 * PI * r.powi(3)
}

#[test]
fn test_fillet_all_box_edges_has_spherical_corners() {
    let b = make_box(4.0, 3.0, 2.0, 1);
    let m = fillet_edges(&b, &EdgeSelector::All, 0.3, 32, 2).unwrap();
    let inv = assert_solid(&m, "all-edge fillet");
    assert_eq!(inv.genus, 0);
    let exact = rounded_box_volume(4.0, 3.0, 2.0, 0.3);
    assert!(
        (inv.volume - exact).abs() < 2e-3 * exact,
        "vol {} vs exact {exact}",
        inv.volume
    );
    assert_eq!(
        inv.size,
        [4.0, 3.0, 2.0],
        "fillet must not change the bounding box"
    );
    assert!(inv.tags.get("fillet").copied().unwrap_or(0) > 0);
    assert_eq!(inv.tags["top"], 1, "flat faces stay single faces");
}

#[test]
fn test_fillet_vertical_and_single_edge_volumes() {
    let b = make_box(4.0, 3.0, 2.0, 1);
    let corner = (1.0 - PI / 4.0) * 0.3 * 0.3;

    let v = fillet_edges(&b, &EdgeSelector::Vertical, 0.3, 32, 2).unwrap();
    let inv = assert_solid(&v, "vertical fillet");
    assert!(
        (inv.volume - (24.0 - 4.0 * corner * 2.0)).abs() < 1e-3,
        "vertical vol {}",
        inv.volume
    );

    // One edge: its strip is cut by the two end faces.
    let one = fillet_edges(&b, &between("top", "front"), 0.3, 32, 2).unwrap();
    let inv = assert_solid(&one, "single edge fillet");
    assert!(
        (inv.volume - (24.0 - corner * 4.0)).abs() < 1e-3,
        "single-edge vol {}",
        inv.volume
    );
    assert_eq!(inv.faces, 6 + 32);

    // Two rim edges meeting a sharp vertical edge: mitred corners.
    let rim = fillet_edges(&b, &EdgeSelector::TopRim, 0.3, 16, 2).unwrap();
    let inv = assert_solid(&rim, "top rim fillet");
    let plain = 24.0 - corner * 14.0;
    assert!(
        inv.volume > plain - 0.01 && inv.volume < plain + 0.01,
        "rim vol {} vs ~{plain}",
        inv.volume
    );
}

#[test]
fn test_fillet_oblique_end_faces_and_non_right_angles() {
    // Parallelogram prism: the filleted top/front edge ends on oblique side faces.
    let para = make_extrude_2d(
        &[(0.0, 0.0), (4.0, 0.0), (5.0, 2.0), (1.0, 2.0)],
        0.0,
        1.0,
        1,
    )
    .unwrap();
    let m = fillet_edges(&para, &between("top", "front"), 0.3, 32, 2).unwrap();
    let inv = assert_solid(&m, "oblique edge fillet");
    let removed = (1.0 - PI / 4.0) * 0.09 * 4.0;
    assert!(
        (inv.volume - (8.0 - removed)).abs() < 1e-3,
        "vol {}",
        inv.volume
    );

    // Vertical fillets on a parallelogram: removed area per corner is r^2 (cot(theta/2) - (pi - theta)/2).
    let m = fillet_edges(&para, &EdgeSelector::Vertical, 0.2, 32, 2).unwrap();
    let inv = assert_solid(&m, "non-right-angle vertical fillet");
    let theta = (2.0f64).atan2(1.0);
    let acute = 0.04 * (1.0 / (theta / 2.0).tan() - (PI - theta) / 2.0);
    let obtuse_t = PI - theta;
    let obtuse = 0.04 * (1.0 / (obtuse_t / 2.0).tan() - (PI - obtuse_t) / 2.0);
    let exact = 8.0 - 2.0 * acute - 2.0 * obtuse;
    assert!(
        (inv.volume - exact).abs() < 1e-3,
        "vol {} vs {exact}",
        inv.volume
    );
}

#[test]
fn test_fillet_concave_edges_add_material() {
    // L-shaped prism: five convex vertical edges and one concave inner edge.
    let l = make_extrude_2d(
        &[
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 1.0),
            (1.0, 1.0),
            (1.0, 3.0),
            (0.0, 3.0),
        ],
        0.0,
        1.0,
        1,
    )
    .unwrap();
    let m = fillet_edges(&l, &EdgeSelector::Vertical, 0.3, 32, 2).unwrap();
    let inv = assert_solid(&m, "L fillet");
    let c = (1.0 - PI / 4.0) * 0.09;
    assert!(
        (inv.volume - (6.0 - 5.0 * c + c)).abs() < 1e-3,
        "vol {}",
        inv.volume
    );

    let plus_x = FaceSelector::Normal {
        dir: Vec3::X,
        tol_deg: 1.0,
    };
    let plus_y = FaceSelector::Normal {
        dir: Vec3::Y,
        tol_deg: 1.0,
    };
    let far_wall = EdgeSelector::Or(
        Box::new(EdgeSelector::OnFaces(FaceSelector::CoordGt {
            axis: 'y',
            val: 2.5,
        })),
        Box::new(EdgeSelector::OnFaces(FaceSelector::CoordGt {
            axis: 'x',
            val: 3.5,
        })),
    );
    let inner_corner = EdgeSelector::And(
        Box::new(EdgeSelector::Between(plus_x, plus_y)),
        Box::new(EdgeSelector::Not(Box::new(far_wall))),
    );
    let only = fillet_edges(&l, &inner_corner, 0.3, 32, 2).unwrap();
    let inv = assert_solid(&only, "concave-only fillet");
    assert!(
        (inv.volume - (6.0 + c)).abs() < 1e-3,
        "a concave fillet adds material, got {}",
        inv.volume
    );
}

#[test]
fn test_fillet_prisms_and_chained_fillets() {
    let hex = make_cylinder(1.0, 0.8, 6, 1);
    let m = fillet_edges(&hex, &EdgeSelector::Sharp { min_deg: 35.0 }, 0.1, 6, 2).unwrap();
    assert_solid(&m, "hex prism sharp fillet");

    let cyl = make_cylinder(1.0, 2.0, 32, 1);
    let m = fillet_edges(&cyl, &EdgeSelector::OuterRim, 0.2, 6, 2).unwrap();
    assert_solid(&m, "cylinder rim fillet");

    // Fillet a box that already has filleted vertical edges, then shell it.
    let b = make_box(4.0, 3.0, 2.0, 1);
    let v = fillet_edges(&b, &EdgeSelector::Vertical, 0.4, 4, 2).unwrap();
    let both = fillet_edges(&v, &EdgeSelector::TopRim, 0.3, 4, 3).unwrap();
    assert_solid(&both, "chained fillet");
}

#[test]
fn test_fillet_merges_triangulated_coplanar_faces() {
    // A boolean leaves every flat face as triangle pairs; fillet must treat them as one face.
    let big = make_box(4.0, 3.0, 2.0, 1);
    let mut small = make_box(2.0, 3.0, 2.0, 2);
    small.translate(Vec3::new(1.0, 0.0, 1.0));
    let l = boolean_op(&big, &small, BoolOp::Union, None, 3).unwrap();
    assert!(l.faces.len() > 12, "union is expected to be triangulated");
    let m = fillet_edges(&l, &between("top", "front"), 0.2, 8, 4).unwrap();
    assert_solid(&m, "fillet after union");
    let outer = fillet_edges(&l, &EdgeSelector::Vertical, 0.2, 8, 4);
    assert!(outer.is_ok(), "{outer:?}");
}

#[test]
fn test_fillet_result_supports_booleans_and_all_exports() {
    let mut s = Scene::new();
    s.strict_manifold = true;
    s.add_box("p", 4.0, 3.0, 2.0, Vec3::ZERO).unwrap();
    s.fillet("p", &EdgeSelector::All, 0.3, 6).unwrap();
    s.add_cyl("hole", 0.5, 4.0, 24, Vec3::new(0.5, 0.0, 0.0), 'z')
        .unwrap();
    let cut = s
        .boolean_parts("p", "hole", BoolOp::Difference, false)
        .unwrap();
    assert!(cut.is_valid_solid() && cut.genus == 1, "{cut:?}");
    s.add_box("lug", 1.0, 1.0, 1.0, Vec3::new(0.0, 0.0, 1.2))
        .unwrap();
    let add = s.boolean_parts("p", "lug", BoolOp::Union, false).unwrap();
    assert!(add.is_valid_solid(), "{add:?}");

    let dir = std::env::temp_dir().join("forma_fillet_exports");
    std::fs::create_dir_all(&dir).unwrap();
    for ext in ["glb", "step", "3mf", "stl", "obj"] {
        let path = dir.join(format!("fillet.{ext}"));
        let inv = s.export(&path, None).unwrap();
        assert!(inv.watertight, "{ext}");
        assert!(
            std::fs::metadata(&path).unwrap().len() > 100,
            "{ext} export is empty"
        );
    }
}

#[test]
fn test_fillet_keeps_materials_and_tags() {
    let mut s = Scene::new();
    s.add_box("p", 2.0, 2.0, 2.0, Vec3::ZERO).unwrap();
    let mut m = (**s.get_part("p").unwrap()).clone();
    m.assign_material(
        forma_core::Material {
            name: "red".into(),
            color: [1.0, 0.0, 0.0, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            ..Default::default()
        },
        None,
    );
    let f = fillet_edges(&m, &EdgeSelector::Vertical, 0.2, 3, 2).unwrap();
    assert!(f.faces.iter().all(|face| face.mat_id == 0) && f.materials.len() == 1);
    assert!(f.faces.iter().filter(|face| face.has_tag("fillet")).count() == 12);
}

#[test]
fn test_fillet_is_scale_invariant() {
    for k in [1e-3, 1.0, 1e3] {
        let b = make_box(4.0 * k, 3.0 * k, 2.0 * k, 1);
        let m = fillet_edges(&b, &EdgeSelector::All, 0.3 * k, 8, 2).unwrap();
        assert_solid(&m, &format!("scale {k}"));
    }
}

#[test]
fn test_fillet_rejects_bad_radius_segments_and_selection() {
    let b = make_box(4.0, 3.0, 2.0, 1);
    let sel = EdgeSelector::All;
    for r in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let e = fillet_edges(&b, &sel, r, 4, 2).unwrap_err();
        assert!(e.contains("radius must be positive"), "{e}");
    }
    for segs in [0, 33] {
        let e = fillet_edges(&b, &sel, 0.2, segs, 2).unwrap_err();
        assert!(e.contains("segs must be in 1..=32"), "{e}");
    }
    let e = fillet_edges(&b, &EdgeSelector::Boundary, 0.2, 4, 2).unwrap_err();
    assert!(e.contains("matched 0 edges"), "{e}");

    // Radius larger than what a face or edge can absorb.
    for (selector, r) in [
        (EdgeSelector::All, 1.0),
        (EdgeSelector::All, 5.0),
        (EdgeSelector::TopRim, 2.0),
        (EdgeSelector::Vertical, 1.6),
    ] {
        let e = fillet_edges(&b, &selector, r, 4, 2).unwrap_err();
        assert!(e.contains("too large"), "r={r}: {e}");
    }
    // The input mesh is never modified.
    assert_eq!(MeshInvariants::compute(&b).faces, 6);
}

#[test]
fn test_fillet_rejects_unsupported_geometry() {
    // Apex with 4 filleted edges.
    let pyramid = make_cone(1.0, 0.0, 2.0, 4, 1);
    let e = fillet_edges(&pyramid, &EdgeSelector::Sharp { min_deg: 35.0 }, 0.1, 4, 2).unwrap_err();
    assert!(e.contains("unsupported corner"), "{e}");

    // Convex and concave edges meeting at one corner.
    let big = make_box(4.0, 3.0, 2.0, 1);
    let mut step = make_box(2.0, 3.0, 2.0, 2);
    step.translate(Vec3::new(1.0, 0.0, 1.0));
    let l = boolean_op(&big, &step, BoolOp::Union, None, 3).unwrap();
    let e = fillet_edges(&l, &EdgeSelector::Sharp { min_deg: 35.0 }, 0.1, 4, 4).unwrap_err();
    assert!(e.contains("mixes convex and concave"), "{e}");

    // Curved (non-planar) faces.
    let ball = make_sphere(1.0, 8, 6, 1);
    assert!(fillet_edges(&ball, &EdgeSelector::All, 0.05, 4, 2).is_err());

    // Open surface.
    let mut open = make_box(2.0, 2.0, 2.0, 1);
    open.faces.pop();
    let e = fillet_edges(&open, &EdgeSelector::All, 0.1, 4, 2).unwrap_err();
    assert!(e.contains("closed manifold"), "{e}");

    // Mitre corner whose two filleted edges turn by different angles (90 and ~31 degrees).
    let mut wedge = make_extrude_2d(
        &[(0.0, 0.0), (4.0, 0.0), (4.0, 1.0), (1.0, 2.5), (0.0, 2.5)],
        0.0,
        3.0,
        1,
    )
    .unwrap();
    wedge.rotate_deg(90.0, 0.0, 0.0);
    let top = FaceSelector::Normal {
        dir: Vec3::Z,
        tol_deg: 1.0,
    };
    let around_top = EdgeSelector::Between(top, FaceSelector::All);
    let e = fillet_edges(&wedge, &around_top, 0.1, 4, 2).unwrap_err();
    assert!(e.contains("asymmetrically"), "{e}");
}

#[test]
fn test_fillet_mitre_corner_with_skewed_faces() {
    let skew = make_extrude_2d(
        &[(0.0, 0.0), (4.0, 0.0), (5.0, 2.0), (1.0, 2.0)],
        0.0,
        1.0,
        1,
    )
    .unwrap();
    let m = fillet_edges(&skew, &EdgeSelector::TopRim, 0.2, 8, 2).unwrap();
    assert_solid(&m, "skewed top rim");
}

#[test]
fn test_fillet_concave_corner_with_three_edges() {
    // Box with a corner block removed: the inner corner joins three concave edges (spherical blend).
    let b = make_box(4.0, 3.0, 2.0, 1);
    let mut notch = make_box(2.0, 1.5, 1.0, 2);
    notch.translate(Vec3::new(1.0, 0.75, 0.5));
    let part = boolean_op(&b, &notch, BoolOp::Difference, None, 3).unwrap();
    let base = MeshInvariants::compute(&part).volume;

    let normal = |dir| FaceSelector::Normal { dir, tol_deg: 1.0 };
    let outer = EdgeSelector::OnFaces(FaceSelector::Or(
        Box::new(FaceSelector::Or(
            Box::new(FaceSelector::CoordGt {
                axis: 'y',
                val: 1.4,
            }),
            Box::new(FaceSelector::CoordGt {
                axis: 'z',
                val: 0.9,
            }),
        )),
        Box::new(FaceSelector::CoordGt {
            axis: 'x',
            val: 1.9,
        }),
    ));
    let pairs = [(Vec3::X, Vec3::Y), (Vec3::X, Vec3::Z), (Vec3::Y, Vec3::Z)]
        .map(|(a, b)| EdgeSelector::Between(normal(a), normal(b)));
    let [p0, p1, p2] = pairs;
    let inner = EdgeSelector::And(
        Box::new(EdgeSelector::Or(
            Box::new(EdgeSelector::Or(Box::new(p0), Box::new(p1))),
            Box::new(p2),
        )),
        Box::new(EdgeSelector::Not(Box::new(outer))),
    );
    assert_eq!(
        inner.select(&part).len(),
        3,
        "setup must pick the three inner edges"
    );
    let m = fillet_edges(&part, &inner, 0.2, 8, 4).unwrap();
    let inv = assert_solid(&m, "concave corner fillet");
    let c = (1.0 - PI / 4.0) * 0.04;
    assert!(
        inv.volume > base + 0.5 * c * 4.5 && inv.volume < base + c * 4.5,
        "vol {} base {base}",
        inv.volume
    );
}

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn usize(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64) * (hi - lo)
    }
}

/// A fillet either fails with an error or returns a valid, non-self-intersecting solid.
#[test]
fn test_fillet_fuzz_never_returns_invalid_solids() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut ok, mut err) = (0usize, 0usize);
    for _ in 0..120 {
        let mut mesh = match rng.usize(4) {
            0 => make_box(
                rng.range(1.0, 4.0),
                rng.range(1.0, 4.0),
                rng.range(1.0, 4.0),
                1,
            ),
            1 => make_cylinder(
                rng.range(0.6, 1.5),
                rng.range(0.6, 2.0),
                [4, 6, 8, 16][rng.usize(4)],
                1,
            ),
            2 => make_extrude_2d(
                &[
                    (0.0, 0.0),
                    (3.0, 0.0),
                    (3.0, 1.0),
                    (1.0, 1.0),
                    (1.0, 2.5),
                    (0.0, 2.5),
                ],
                0.0,
                rng.range(0.5, 2.0),
                1,
            )
            .unwrap(),
            _ => make_cone(
                rng.range(0.8, 1.5),
                rng.range(0.3, 0.8),
                rng.range(0.8, 2.0),
                6,
                1,
            ),
        };
        for step in 0..4 {
            let sel = match rng.usize(7) {
                0 => EdgeSelector::All,
                1 => EdgeSelector::Vertical,
                2 => EdgeSelector::TopRim,
                3 => EdgeSelector::BottomRim,
                4 => EdgeSelector::OuterRim,
                5 => EdgeSelector::Sharp { min_deg: 35.0 },
                _ => between("top", "front"),
            };
            match fillet_edges(
                &mesh,
                &sel,
                rng.range(0.02, 0.4),
                1 + rng.usize(6),
                2 + step,
            ) {
                Ok(m) => {
                    ok += 1;
                    assert_solid(&m, "fuzzed fillet");
                    mesh = m;
                }
                Err(e) => {
                    err += 1;
                    assert!(e.starts_with("fillet:"), "{e}");
                }
            }
            if rng.usize(3) == 0 {
                let mut tool = make_cylinder(rng.range(0.15, 0.4), 6.0, 12, 9);
                tool.translate(Vec3::new(rng.range(-0.3, 0.3), rng.range(-0.3, 0.3), 0.0));
                if let Ok(cut) = boolean_op(&mesh, &tool, BoolOp::Difference, None, 9) {
                    if MeshInvariants::compute(&cut).is_valid_solid() {
                        mesh = cut;
                    }
                }
            }
        }
    }
    println!("fillet fuzz: {ok} ok, {err} rejected");
    assert!(
        ok >= 100,
        "expected a healthy share of successful fillets, got {ok} ok / {err} rejected"
    );
}
