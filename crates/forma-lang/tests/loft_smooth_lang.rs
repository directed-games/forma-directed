//! `loft(sections, smooth=true)` through the Pipe dialect, under strict mode.
use forma_core::Scene;
use forma_lang::{eval_script, Dialect};

const RING: &str = "def ring(r) = [(r * cos(rad(15 * i)), r * sin(rad(15 * i))) for i in range(24)]\n";

fn strict() -> Scene {
    let mut s = Scene::new();
    s.strict_manifold = true;
    s
}

#[test]
fn smooth_loft_is_accepted_by_strict_mode_and_holds_more_volume_than_the_ruled_one() {
    let mut s = strict();
    let obs = eval_script(
        &mut s,
        Dialect::Pipe,
        &format!(
            "{RING}_secs = [(0, ring(0.6)), (1, ring(1.2)), (2.2, ring(0.5)), (3, ring(0.7))]\n\
             ruled = loft(_secs)\n\
             vase = loft(_secs, smooth=true)\n\
             also = loft(sections=_secs, segs=32, smooth=true)\n"
        ),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(obs.warnings.is_empty(), "{:?}", obs.warnings);
    assert!(obs.parts["vase"].volume > obs.parts["ruled"].volume);
    assert_eq!(obs.parts["ruled"].verts, 4 * 24);
    assert_eq!(obs.parts["vase"].verts, (3 * 6 + 1) * 24);
    assert_eq!(obs.parts["also"].verts, (3 * 6 + 1) * 32);
}

#[test]
fn smooth_loft_errors_are_reported_with_the_line() {
    let mut s = strict();
    let e = eval_script(&mut s, Dialect::Pipe, &format!("{RING}a = loft([(0, ring(1)), (1, ring(2)), (1, ring(1))], smooth=true)\n")).unwrap_err();
    assert!(e.contains("line 2: loft()") && e.contains("distinct"), "{e}");
    let e = eval_script(&mut s, Dialect::Pipe, &format!("{RING}a = loft([(0, ring(1)), (1, ring(2))], smoth=true)\n")).unwrap_err();
    assert!(e.contains("smoth"), "{e}");
}
