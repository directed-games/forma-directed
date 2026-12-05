//! A bevel that cannot change the mesh is an error, not a silent no-op.
//!
//! The general (non-prism) bevel keeps a vertex welded when only one selected edge reaches it, so an
//! edge that is not connected to another selected edge gets no strip at all. Before this check
//! `bevel("vertical", w)` on a stepped solid returned the input unchanged with no warning.
use forma_core::Scene;
use forma_lang::{eval_script, Dialect};

fn run(src: &str) -> Result<Scene, String> {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, src).map(|_| s)
}

const STEP: &str = "box(1,1,1) | add(box(1,1,1) | move(0.5,0,0.5))";

#[test]
fn isolated_edges_are_reported_instead_of_skipped() {
    for sel in ["vertical", "between:top,front"] {
        let src = if sel == "vertical" { format!("a = {STEP} | bevel(\"{sel}\", 0.05)") } else { format!("a = box(1,1,1) | bevel(\"{sel}\", 0.05)") };
        let err = run(&src).err().unwrap_or_else(|| panic!("{sel}: expected an error"));
        assert!(err.contains("could be bevelled") && err.contains("fillet"), "{sel}: {err}");
    }
}

#[test]
fn connected_selections_and_fillet_still_work_on_the_same_solid() {
    let plain = run(&format!("a = {STEP}")).unwrap().get_part("a").unwrap().signed_volume();
    for op in ["bevel(\"sharp\", 0.05)", "bevel(\"top_rim\", 0.05)", "fillet(\"vertical\", 0.05)", "fillet(\"vertical\", 0.05, segs=1)"] {
        let s = run(&format!("a = {STEP} | {op}")).unwrap_or_else(|e| panic!("{op}: {e}"));
        let v = s.get_part("a").unwrap().signed_volume();
        assert!(v < plain - 1e-4, "{op} removed no material: {v} vs {plain}");
    }
}
