//! `group()`: an intentional multi-shell assembly that strict mode accepts without a boolean.
use forma_core::Scene;
use forma_lang::{eval_script, Dialect};

fn strict() -> Scene {
    let mut s = Scene::new();
    s.strict_manifold = true;
    s
}

fn run_strict(src: &str) -> (Scene, forma_core::Observation) {
    let mut s = strict();
    match eval_script(&mut s, Dialect::Pipe, src) {
        Ok(obs) => (s, obs),
        Err(e) => panic!("script failed: {e}\n{src}"),
    }
}

fn err_strict(src: &str) -> String {
    let mut s = strict();
    eval_script(&mut s, Dialect::Pipe, src).expect_err("script should fail")
}

const TWO_OVERLAPPING: &str = "_a = box(1, 1, 1)\n_b = box(1, 1, 1) | move(0.5, 0.25, 0.25)\n";

#[test]
fn group_of_overlapping_solids_passes_strict_without_merging() {
    let (s, obs) = run_strict(&format!("{TWO_OVERLAPPING}g = group(_a, _b)\n"));
    let g = s.get_part("g").unwrap();
    assert!(g.assembly);
    // No boolean: both boxes keep all 6 faces and 8 vertices.
    assert_eq!(g.faces.len(), 12);
    assert_eq!(g.verts.len(), 16);
    assert!(obs.warnings.is_empty(), "{:?}", obs.warnings);
    assert!(obs.text.contains("group: 2 shells, not boolean-merged"), "{}", obs.text);
    assert!(obs.text.starts_with("OK"), "{}", obs.text);
}

#[test]
fn the_same_shells_without_group_are_still_rejected() {
    use forma_core::primitives::make_box;

    // Two overlapping boxes appended without the group flag: strict mode still refuses them,
    // and the message points at group().
    let mut p = make_box(1.0, 1.0, 1.0, 1);
    let mut other = make_box(1.0, 1.0, 1.0, 2);
    other.translate(forma_core::math::Vec3::new(0.5, 0.25, 0.25));
    p.append_mesh(&other);
    let e = strict().set_part("p", p).expect_err("unmarked overlapping shells must fail").to_string();
    assert!(e.contains("invariant violation on 'p'"), "{e}");
    assert!(e.contains("group(a, b, ...)"), "{e}");
}

#[test]
fn group_accepts_lists_and_comprehensions() {
    let (s, _) = run_strict(
        "_ring = [torus(1, 0.2) | move(0, 0, 0.15 * i) for i in range(4)]\n\
         coil = group(_ring)\n\
         both = group(box(1, 1, 1), [sphere(0.6), sphere(0.6) | move(0.3, 0, 0)])\n",
    );
    assert_eq!(s.observe(0.0, None).parts["coil"].components, 4);
    assert_eq!(s.observe(0.0, None).parts["both"].components, 3);
}

#[test]
fn transforms_and_materials_keep_the_group() {
    let (s, obs) = run_strict(&format!(
        "{TWO_OVERLAPPING}g = group(_a, _b) | move(2, 0, 0) | rot(0, 0, 30) | scale(2) | mat(\"red\", color=(1, 0, 0))\n"
    ));
    assert!(s.get_part("g").unwrap().assembly);
    assert!(obs.warnings.is_empty(), "{:?}", obs.warnings);
}

#[test]
fn members_keep_their_own_materials() {
    let (s, _) = run_strict(
        "_a = box(1, 1, 1) | mat(\"red\", color=(1, 0, 0))\n\
         _b = box(1, 1, 1) | move(0.5, 0, 0) | mat(\"blue\", color=(0, 0, 1))\n\
         g = group(_a, _b)\n",
    );
    let g = s.get_part("g").unwrap();
    let names: Vec<&str> = g.materials.iter().map(|m| m.name.as_str()).collect();
    assert!(names.contains(&"red") && names.contains(&"blue"), "{names:?}");
    let used: std::collections::BTreeSet<u16> = g.faces.iter().map(|f| f.mat_id).collect();
    assert_eq!(used.len(), 2);
}

#[test]
fn booleans_reject_a_group_operand() {
    let e = err_strict(&format!("{TWO_OVERLAPPING}g = group(_a, _b) | cut(box(0.2, 0.2, 3))\n"));
    assert!(e.contains("group() assembly"), "{e}");
    let e = err_strict(&format!("{TWO_OVERLAPPING}_g = group(_a, _b)\nh = box(3, 3, 0.2) | add(_g)\n"));
    assert!(e.contains("group() assembly"), "{e}");
}

#[test]
fn a_shell_that_cuts_through_itself_is_still_rejected_inside_a_group() {
    use forma_core::primitives::{make_box, make_sphere};

    // Pull the north pole of a sphere down through its south pole: still closed, but the
    // top fan now passes through the lower hemisphere.
    let mut pierced = make_sphere(1.0, 24, 12, 1);
    let pole = (0..pierced.verts.len()).max_by(|&a, &b| pierced.verts[a].z.total_cmp(&pierced.verts[b].z)).unwrap();
    pierced.verts[pole].z = -2.0;

    let mut bad = pierced.clone();
    bad.append_mesh(&make_box(1.0, 1.0, 1.0, 2));
    bad.assembly = true;
    let e = strict().set_part("bad", bad).expect_err("a pierced shell must fail").to_string();
    assert!(e.contains("self-intersecting surface"), "{e}");

    // Control: the same assembly with an intact sphere is accepted.
    let mut good = make_sphere(1.0, 24, 12, 1);
    good.append_mesh(&make_box(1.0, 1.0, 1.0, 2));
    good.assembly = true;
    strict().set_part("good", good).expect("overlapping intact shells are a valid group");
}

#[test]
fn group_argument_errors_are_clear() {
    assert!(err_strict("g = group()\n").contains("needs at least one mesh"));
    assert!(err_strict("g = group(1, 2)\n").contains("expected meshes or lists of meshes"));
    assert!(err_strict("g = group(box(1, 1, 1), n=2)\n").contains("group()"));
}

#[test]
fn group_is_a_built_in_name() {
    // Upstream added group("path") as a built-in, so a user def can no longer take the name.
    let e = err_strict("def group(a, b) = a | add(b)\n");
    assert!(e.contains("cannot redefine built-in 'group'"), "{e}");
}

#[test]
fn a_group_exports_to_glb() {
    let (s, _) = run_strict(&format!("{TWO_OVERLAPPING}g = group(_a, _b)\n"));
    let dir = std::env::temp_dir().join(format!("forma_group_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("g.glb");
    s.export(&path, Some("g")).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..4], b"glTF");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ops_that_rebuild_each_shell_keep_the_group() {
    for op in ["bevel(all, 0.05)", "subsurf(1)", "decimate(0.9)", "extrude(top, 0.2)", "smooth(30)", "array(3, (3, 0, 0))"] {
        let (s, obs) = run_strict(&format!("{TWO_OVERLAPPING}g = group(_a, _b) | {op}\n"));
        assert!(s.get_part("g").unwrap().assembly, "{op}");
        assert!(obs.text.contains("shells, not boolean-merged"), "{op}: {}", obs.text);
    }
}

#[test]
fn remesh_fuses_a_group_into_one_solid() {
    let (s, obs) = run_strict(&format!("{TWO_OVERLAPPING}g = group(_a, _b) | remesh(0.1)\n"));
    assert!(!s.get_part("g").unwrap().assembly);
    assert_eq!(obs.parts["g"].components, 1);
}

#[test]
fn ops_that_need_a_boolean_say_so_for_a_group() {
    for op in ["mirror(x)", "array(2, (0.3, 0, 0))", "bisect((0, 0, 1), 0)"] {
        let e = err_strict(&format!("{TWO_OVERLAPPING}g = group(_a, _b) | {op}\n"));
        assert!(e.contains("group() assembly"), "{op}: {e}");
    }
}

/// Found in review: bevel welded the coincident corners of two members that touch into one
/// non-manifold shell (NM=4), and fillet, shell and solidify rejected members that overlap.
#[test]
fn surface_ops_work_on_each_member_of_a_group() {
    let (s, _) = run_strict("g = group(box(1, 1, 1), box(1, 1, 1) | move(1, 0, 0)) | bevel(\"all\", 0.05)
one = box(1, 1, 1) | bevel(\"all\", 0.05)
");
    let (g, one) = (s.get_part("g").unwrap(), s.get_part("one").unwrap());
    assert!(g.assembly);
    assert_eq!(g.split_shells().len(), 2);
    assert_eq!((g.verts.len(), g.faces.len()), (2 * one.verts.len(), 2 * one.faces.len()));
    assert!((g.signed_volume() - 2.0 * one.signed_volume()).abs() < 1e-9);
    for op in ["fillet(\"all\", 0.05)", "shell(0.05)", "solidify(0.05)"] {
        let (s, _) = run_strict(&format!("g = group(box(1, 1, 1), box(1, 1, 1) | move(0.5, 0, 0)) | {op}
one = box(1, 1, 1) | {op}
"));
        let (g, one) = (s.get_part("g").unwrap(), s.get_part("one").unwrap());
        assert!(g.assembly, "{op}");
        assert!((g.signed_volume() - 2.0 * one.signed_volume()).abs() < 1e-9, "{op}: {} vs 2 x {}", g.signed_volume(), one.signed_volume());
    }
}

/// Found in review: `inst()` tested a group prototype as one shell and refused members that overlap.
#[test]
fn a_group_can_be_instanced() {
    let (s, _) = run_strict(&format!("{TWO_OVERLAPPING}_g = group(_a, _b)
inst(_g, at=[(0, 0, 0), (5, 0, 0)], name=\"pair\")
"));
    assert_eq!(s.total_instance_count(), 2);
}

/// Found in review: the remesh volume target summed the shells, counting their overlap twice, so
/// the fused surface was inflated towards the sum.
#[test]
fn remeshing_overlapping_members_does_not_inflate_them() {
    let (s, _) = run_strict("g = group(sphere(1), sphere(1) | move(1, 0, 0)) | remesh(0.1)
u = sphere(1) | add(sphere(1) | move(1, 0, 0))
");
    let (g, u) = (s.get_part("g").unwrap().signed_volume(), s.get_part("u").unwrap().signed_volume());
    assert!(g <= u * 1.01 && g > u * 0.97, "remeshed group {g}, union {u}");
}

/// Found in review: a negative bevel width returned the mesh unchanged without a word, and
/// `box_uv(mesh)` was listed as a function but had no function form.
#[test]
fn a_bevel_width_that_cannot_cut_is_reported_and_box_uv_has_a_function_form() {
    let e = err_strict("p = box(1, 1, 1) | bevel(\"all\", -0.1)
");
    assert!(e.contains("width must be greater than 0"), "{e}");
    let (s, obs) = run_strict("p = box(1, 1, 1) | bevel(\"all\", 0)
");
    assert_eq!(s.get_part("p").unwrap().faces.len(), 6);
    assert!(obs.text.contains("the mesh is unchanged"), "{}", obs.text);
    let (s, _) = run_strict("p = box_uv(box(1, 1, 1))
q = box(1, 1, 1) | box_uv()
");
    let (p, q) = (s.get_part("p").unwrap(), s.get_part("q").unwrap());
    assert!(p.faces.iter().all(|f| f.uvs.len() == f.verts.len()));
    assert_eq!(p.faces.iter().map(|f| f.uvs.to_vec()).collect::<Vec<_>>(), q.faces.iter().map(|f| f.uvs.to_vec()).collect::<Vec<_>>());
}
