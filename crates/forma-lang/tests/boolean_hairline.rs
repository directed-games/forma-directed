//! Booleans whose cutter passes a hair beside a corner of a narrow wall.
//!
//! The groove wall below is a strip 0.024 high and 0.9 long, triangulated by one long diagonal.
//! A cutter face 0.003 from the strip's corner meets that diagonal 0.00008 above the groove floor:
//! too far to weld, close enough to be taken for a point of the floor edge. The floor then ran to
//! that point while the wall still ran to the corner, which left a hole four edges long and no
//! wider than a hair, and the cut was rejected as non-manifold.

use forma_core::{MeshInvariants, Scene};
use forma_lang::{eval_script, Dialect};

const GROOVED_HULL: &str = "\
def front(pts, y0, y1) = extrude2d(pts, -y1, -y0) | rot(90, 0, 0)
def erode(m, d) = m | move(d, 0, 0) | intersect(m | move(-d, 0, 0)) | intersect(m | move(0, 0, d)) | intersect(m | move(0, 0, -d)) | intersect(m | move(0, d, 0)) | intersect(m | move(0, -d, 0))
def bx(x0, x1, y0, y1, z0, z1) = box(abs(x1 - x0), abs(y1 - y0), abs(z1 - z0)) | move((x0 + x1) / 2, (y0 + y1) / 2, (z0 + z1) / 2)
_hull = front([(-0.6, 0), (0.6, 0), (0.6, 0.7), (0.45, 0.82), (-0.45, 0.82), (-0.6, 0.7)], -5, 5)
_core = erode(_hull, 0.02)
_gcore = erode(_hull, 0.024)
_r = _hull | cut(box(5, 0.015, 4) | move(0, -4.45, 1) | cut(_gcore))
def panel(x0, x1) = bx(x0, x1, -4.45, -3.95, -1, 0.86) | cut(_core)
";

fn eval_part(body: &str) -> Result<MeshInvariants, String> {
    let mut scene = Scene::new();
    scene.strict_manifold = true;
    eval_script(&mut scene, Dialect::Pipe, &format!("{GROOVED_HULL}{body}"))?;
    Ok(MeshInvariants::compute(scene.get_part("p").map_err(|e| e.to_string())?))
}

#[test]
fn a_cut_beside_a_groove_corner_stays_closed() {
    // The groove floor's corners are at x = +-0.45; the panels start 0.001 to 0.02 inside them.
    for x in [0.449, 0.448, 0.44714, 0.446, 0.444, 0.44, 0.43] {
        let both = eval_part(&format!("p = _r | cut(panel({x}, 2) | add(panel(-2, -{x})))\n"))
            .unwrap_or_else(|e| panic!("x = {x}: {e}"));
        // One panel at a time never met the fault, so it gives the volume to expect.
        let one_by_one = eval_part(&format!("p = _r | cut(panel({x}, 2)) | cut(panel(-2, -{x}))\n"))
            .unwrap_or_else(|e| panic!("x = {x}, one at a time: {e}"));
        assert!(both.watertight && both.non_manifold_edges == 0 && both.boundary_edges == 0, "x = {x}");
        assert!((both.volume - one_by_one.volume).abs() < 1e-4, "x = {x}: {} vs {}", both.volume, one_by_one.volume);
    }
}
