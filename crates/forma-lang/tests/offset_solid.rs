//! `offset(d)`: a closed solid grown or shrunk by moving every face plane the same distance.

use forma_core::{MeshInvariants, Scene};
use forma_lang::{eval_script, Dialect};

fn part(script: &str) -> Result<MeshInvariants, String> {
    let mut scene = Scene::new();
    scene.strict_manifold = true;
    eval_script(&mut scene, Dialect::Pipe, script)?;
    Ok(MeshInvariants::compute(scene.get_part("a").map_err(|e| e.to_string())?))
}

fn volume(script: &str) -> f64 {
    let inv = part(script).unwrap_or_else(|e| panic!("{e}\n{script}"));
    assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.boundary_edges == 0, "{script}");
    inv.volume
}

fn close(got: f64, want: f64) -> bool {
    (got - want).abs() < 1e-9 * want.abs().max(1.0)
}

#[test]
fn a_box_grows_and_shrinks_with_sharp_edges() {
    assert!(close(volume("a = box(2, 2, 2) | offset(-0.25)\n"), 1.5f64.powi(3)));
    assert!(close(volume("a = box(2, 2, 2) | offset(0.25)\n"), 2.5f64.powi(3)));
    assert!(close(volume("a = offset(box(2, 2, 2), d=-0.25)\n"), 1.5f64.powi(3)), "call form with a keyword");
    assert!(close(volume("a = box(2, 2, 2) | offset(0)\n"), 8.0));
}

#[test]
fn slanted_faces_move_by_the_same_distance_as_square_ones() {
    // An octahedron with its corners 1 from the centre: its faces are 1/sqrt(3) from the centre,
    // and an offset that moves each of them by 0.1 scales the solid by (1/sqrt(3) - 0.1) * sqrt(3).
    let octahedron = "cone(1, 0, 1, segs=4, z0=1) | add(cone(0, 1, 1, segs=4, z0=0))";
    let scale = (1.0 / 3f64.sqrt() - 0.1) * 3f64.sqrt();
    assert!(close(volume(&format!("a = {octahedron} | offset(-0.1)\n")), 4.0 / 3.0 * scale.powi(3)));
    // Shifting the solid six ways and intersecting, the usual substitute, moves a slanted face by
    // 0.1 along an axis, which is 0.058 along its normal: it leaves 13% more than a true offset.
    let shifted = volume(&format!(
        "_o = {octahedron}\na = _o | move(0.1, 0, 0) | intersect(_o | move(-0.1, 0, 0)) | intersect(_o | move(0, 0.1, 0)) | intersect(_o | move(0, -0.1, 0)) | intersect(_o | move(0, 0, 0.1)) | intersect(_o | move(0, 0, -0.1))\n"
    ));
    assert!(shifted > 1.1 * 4.0 / 3.0 * scale.powi(3), "{shifted}");
}

#[test]
fn a_concave_edge_stays_sharp_both_ways() {
    // An L of area 3 and outline 8, 1 high. Offset by d, a polygon with only right angles has
    // area A - P d + 4 d^2 (inward) or A + P d + 4 d^2 (outward).
    let l = "extrude2d([(0, 0), (2, 0), (2, 1), (1, 1), (1, 2), (0, 2)], 0, 1)";
    assert!(close(volume(&format!("a = {l} | offset(-0.1)\n")), (3.0 - 0.8 + 0.04) * 0.8));
    assert!(close(volume(&format!("a = {l} | offset(0.1)\n")), (3.0 + 0.8 + 0.04) * 1.2));
}

#[test]
fn a_bevel_narrower_than_the_offset_closes_up() {
    // A 2 x 2 bar with one edge chamfered by 0.2. Shrinking by d shortens each leg of the chamfer
    // by (2 - sqrt(2)) d, so the chamfer is gone at d = 0.341.
    let bar = "extrude2d([(-1, -1), (1, -1), (1, 0.8), (0.8, 1), (-1, 1)], 0, 2)";
    let leg = 0.2 - (2.0 - 2f64.sqrt()) * 0.1;
    assert!(close(volume(&format!("a = {bar} | offset(-0.1)\n")), (1.8 * 1.8 - leg * leg / 2.0) * 1.8));
    let gone = part(&format!("a = {bar} | offset(-0.5)\n")).unwrap();
    assert!(close(gone.volume, 1.0), "{}", gone.volume);
    assert_eq!((gone.verts, gone.faces), (8, 6), "the chamfer face is removed, leaving a box");
    // The same with every edge and corner of a box bevelled: 20 faces close up.
    assert!(close(volume("a = box(2, 2, 2) | bevel(\"sharp\", 0.2) | offset(-0.4)\n"), 1.2f64.powi(3)));
}

#[test]
fn triangles_a_boolean_left_on_a_flat_face_do_not_get_in_the_way() {
    // The union is all triangles, some of them thin; they are not edges of the solid.
    let cross = "box(3, 1, 1) | add(box(1, 3, 1))";
    assert!(close(volume(&format!("a = {cross}\n")), 5.0));
    // Area 5, outline 12, eight convex corners and four concave: A - P d + 4 d^2.
    assert!(close(volume(&format!("a = {cross} | offset(-0.1)\n")), (5.0 - 1.2 + 0.04) * 0.8));
    assert!(close(volume(&format!("a = {cross} | offset(0.2)\n")), (5.0 + 2.4 + 0.16) * 1.4));
}

#[test]
fn each_member_of_a_group_is_offset_on_its_own() {
    assert!(close(volume("a = group(box(1, 1, 1), box(1, 1, 1) | move(3, 0, 0)) | offset(-0.1)\n"), 2.0 * 0.8f64.powi(3)));
}

#[test]
fn an_offset_the_shape_cannot_take_is_refused_with_the_largest_that_works() {
    // A plate 0.2 thick is gone once each side has moved 0.1.
    let e = part("a = box(2, 2, 0.2) | offset(-0.15)\n").unwrap_err();
    assert!(e.contains("shrinks to nothing") && e.contains("0.1000") && e.contains("largest offset"), "{e}");
    // A slot 0.2 wide closes once each wall has moved 0.1.
    let slotted = "extrude2d([(0, 0), (2, 0), (2, 2), (1.1, 2), (1.1, 0.5), (0.9, 0.5), (0.9, 2), (0, 2)], 0, 1)";
    let e = part(&format!("a = {slotted} | offset(0.15)\n")).unwrap_err();
    assert!(e.contains("two sides of the solid meet") && e.contains("0.1000"), "{e}");
    assert!(close(volume(&format!("a = {slotted} | offset(0.09)\n")), {
        // Area 3.7, outline 11; six convex corners and two concave: A + P d + 4 d^2.
        (3.7 + 11.0 * 0.09 + 4.0 * 0.09 * 0.09) * 1.18
    }));
    // Not a solid.
    let e = part("a = box(1, 1, 1) | offset()\n").unwrap_err();
    assert!(e.contains("missing distance") && e.contains("usage: offset(d)"), "{e}");
}
