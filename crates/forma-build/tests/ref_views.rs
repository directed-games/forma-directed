//! Reference images mapped to camera views: PNG reading, silhouettes, measurement, outlines,
//! the visual hull and the per-view comparison (`forma_build::refs`, `forma-ref`).
use forma_build::mask::{iou, signed_area2, simplify_closed, trace_outline, Mask};
use forma_build::refs::{camera_axes, MapOverride, RefOptions, RefSet, STANDARD_VIEWS};
use forma_build::png;
use forma_core::view::{png_bytes, render_view, ViewImage, ViewOpts};
use forma_core::{PolyMesh, Scene};
use forma_lang::{eval_script, Dialect};
use std::path::{Path, PathBuf};
use std::process::Command;

include!("fixtures/png_fixtures.rs");

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("forma_ref_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("test setup");
        Tmp(p)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A subject with no symmetry: the nose points to -Y, a fin stands on top at the back, and a pod
/// hangs on the model's left (+X). Size 2.8 x 7.5 x 2.2.
fn subject(pod_x: f64, with_pod: bool) -> String {
    let dark = "mat(\"d\", color=(0.5, 0.08, 0.08))";
    let mut s = format!(
        "body = box(2, 6, 1, z0=0) | {dark}\nnose = box(0.8, 1.5, 0.5, z0=0) | move(0, -3.75, 0) | {dark}\nfin = box(0.2, 1.5, 1.2, z0=1) | move({}, 2, 0) | {dark}\n",
        0.6 * pod_x.signum()
    );
    if with_pod {
        s += &format!("pod = box(0.8, 2, 0.6, z0=0.1) | move({pod_x}, 1, 0) | {dark}\n");
    }
    s
}

fn scene_of(src: &str) -> Scene {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, src).unwrap_or_else(|e| panic!("{e}\n{src}"));
    s
}

fn meshes(s: &Scene) -> Vec<&PolyMesh> {
    s.part_names().iter().map(|n| s.get_part(n).expect("test setup").as_ref()).collect::<Vec<_>>()
}

/// A picture of the scene taken by the real renderer, on a white background.
fn photo(s: &Scene, yaw: f64, pitch: f64) -> Vec<u8> {
    let opts = ViewOpts { yaw_deg: yaw, pitch_deg: pitch, width: 360, height: 360, fit: 1.25, sky_color: [1.0, 1.0, 1.0], sky_strength: 3.0, shadows: false, ..Default::default() };
    png_bytes(&render_view(&meshes(s), &opts).expect("test setup"))
}

/// Write the six standard reference views of `src` into `dir`.
fn write_refs(dir: &Path, src: &str) {
    let s = scene_of(src);
    for (name, yaw, pitch) in STANDARD_VIEWS {
        std::fs::write(dir.join(format!("{name}.png")), photo(&s, yaw, pitch)).expect("test setup");
    }
}

fn opts(longest: f64) -> RefOptions {
    RefOptions { longest: Some(longest), ..Default::default() }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

#[test]
fn png_reader_handles_every_colour_type_and_deflate_block_kind() {
    for (name, hex, expected) in FIXTURES {
        let bytes: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
        let img = png::decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((img.w, img.h), (W, H), "{name}");
        assert_eq!(fnv(&img.rgba), *expected, "{name}: pixels differ");
    }
    // What the renderer writes comes back unchanged.
    let rgb: Vec<u8> = (0..30 * 20 * 3).map(|i| (i * 7 % 251) as u8).collect();
    let back = png::decode(&png_bytes(&ViewImage { w: 30, h: 20, rgb: rgb.clone() })).unwrap();
    assert_eq!(back.rgba.chunks(4).flat_map(|p| p[..3].to_vec()).collect::<Vec<u8>>(), rgb);

    assert!(png::decode(b"GIF89a").unwrap_err().contains("not a PNG"));
    let (_, hex, _) = FIXTURES[0];
    let cut: Vec<u8> = (0..hex.len() / 4).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
    assert!(png::decode(&cut).is_err(), "a truncated file is an error, not a panic");
}

#[test]
fn outline_tracing_follows_the_largest_piece_and_simplifies() {
    // An L: 6 wide and 2 high along the bottom, 2 wide and 5 high on the left; plus a speck.
    let mut m = Mask::new(10, 8);
    for y in 1..6 {
        for x in 1..7 {
            m.px[y * 10 + x] = x < 3 || y >= 4;
        }
    }
    m.px[9] = true;
    let pts = trace_outline(&m);
    assert_eq!(pts, vec![(1.0, 1.0), (3.0, 1.0), (3.0, 4.0), (7.0, 4.0), (7.0, 6.0), (1.0, 6.0)]);
    assert_eq!(signed_area2(&pts).abs() / 2.0, m.largest_component().area() as f64);
    assert_eq!(m.without_specks(2).area(), m.area() - 1);

    // A staircase diagonal collapses to its ends within the tolerance, and not below it.
    let mut tri = Mask::new(40, 40);
    for y in 0..40 {
        for x in 0..=y {
            tri.px[y * 40 + x] = true;
        }
    }
    let stairs = trace_outline(&tri);
    assert!(stairs.len() > 70);
    assert_eq!(simplify_closed(&stairs, 1.5), vec![(0.0, 0.0), (40.0, 40.0), (0.0, 40.0)]);
    assert_eq!(simplify_closed(&stairs, 0.1).len(), stairs.len());

    // Erosion keeps only pixels a full square inside; overlap of a mask with itself is 1.
    let mut sq = Mask::new(9, 9);
    sq.px.iter_mut().for_each(|p| *p = true);
    assert_eq!(sq.erode(2).area(), 25);
    assert_eq!(iou(&m, &m), 1.0);
    assert_eq!(iou(&m, &m.flip_x()), iou(&m.flip_x(), &m));
}

#[test]
fn standard_views_map_to_the_renderer_cameras() {
    let want = [("front", "+x", "+z"), ("back", "-x", "+z"), ("left", "+y", "+z"), ("right", "-y", "+z"), ("top", "-x", "-y"), ("bottom", "+x", "-y")];
    let dir = Tmp::new("map");
    write_refs(&dir.0, &subject(1.4, true));
    std::fs::copy(dir.0.join("front.png"), dir.0.join("concept.png")).unwrap();
    let refs = RefSet::load(&dir.0, &opts(7.5)).unwrap();
    assert_eq!(refs.ignored, vec!["concept.png"]);
    let m = refs.measure();
    for (v, (name, right, up)) in m.views.iter().zip(want) {
        assert_eq!((v.name.as_str(), v.right.as_deref(), v.up.as_deref()), (name, Some(right), Some(up)));
    }
    // The pictures were taken of a 2.8 x 7.5 x 2.2 subject; nobody told the tool.
    for (got, want) in m.size.iter().zip([2.8, 7.5, 2.2]) {
        assert!((got.unwrap() - want).abs() < 0.03 * want, "{:?}", m.size);
    }
    assert!(m.warnings.is_empty(), "{:?}", m.warnings);
    assert_eq!(m.pairs.len(), 3);
    for p in &m.pairs {
        assert!(p.mirrored_iou > 0.97 && p.same_iou < 0.95, "{p:?}");
    }
    for v in &m.views {
        assert!(v.stretch.unwrap().iter().all(|s| s.abs() < 0.02), "{v:?}");
    }
    // Vertical cameras keep a right/up pair that is perpendicular and unit length.
    for (_, yaw, pitch) in STANDARD_VIEWS {
        let (r, u) = camera_axes(yaw, pitch);
        assert!(r.dot(u).abs() < 1e-9 && (r.len_sq() - 1.0).abs() < 1e-9 && (u.len_sq() - 1.0).abs() < 1e-9);
    }
}

#[test]
fn compare_scores_the_same_model_near_one_and_locates_what_differs() {
    let dir = Tmp::new("cmp");
    write_refs(&dir.0, &subject(1.4, true));
    let refs = RefSet::load(&dir.0, &opts(7.5)).unwrap();

    let same = scene_of(&subject(1.4, true));
    let out = dir.0.join("out");
    let c = refs.compare(&meshes(&same), Some(&out)).unwrap();
    assert_eq!(c.views.len(), 6);
    for v in &c.views {
        assert!(v.iou > 0.97, "{}: {}", v.name, v.iou);
        assert!(v.hint.is_none() && v.missing_at.is_empty() && v.extra_at.is_empty(), "{v:?}");
    }
    assert!(c.min_iou > 0.97 && c.mean_iou >= c.min_iou);
    let sheet = png::decode(&std::fs::read(out.join("sheet.png")).unwrap()).unwrap();
    assert_eq!((sheet.w, sheet.h), (470 * 3, 310 * 6));
    // Only shape counts: the same model ten times larger and moved away scores the same.
    let grow: String = ["body", "nose", "fin", "pod"].iter().map(|p| format!("{p} = {p} | scale(10, 10, 10) | move(50, -20, 7)\n")).collect();
    let big = refs.compare(&meshes(&scene_of(&format!("{}{grow}", subject(1.4, true)))), None).unwrap();
    assert!(big.sheet.is_none() && big.min_iou > 0.97, "{big:?}");
    assert!((big.model_size[1] - 75.0).abs() < 1e-6 && (big.model_size_scaled[1] - 7.5).abs() < 1e-6);

    // Pod and fin on the wrong side: the views that see the swap say so.
    let swapped = scene_of(&subject(-1.4, true));
    let c = refs.compare(&meshes(&swapped), None).unwrap();
    let score = |n: &str| c.views.iter().find(|v| v.name == n).unwrap();
    assert!(score("top").iou < 0.9 && score("front").iou < 0.9);
    assert!(score("top").hint.as_deref().unwrap().contains("mirrored left to right"), "{:?}", score("top").hint);
    assert!(score("left").iou > 0.97 && score("left").hint.is_none(), "from the side the pod stays inside the body's outline");

    // No pod: the missing area is reported where the pod is, in model coordinates.
    let bare = scene_of(&subject(1.4, false));
    let c = refs.compare(&meshes(&bare), None).unwrap();
    let front = c.views.iter().find(|v| v.name == "front").unwrap();
    assert!(front.missing > 0.05 && front.iou < 0.9, "{front:?}");
    // Without the pod the model is narrower, and the comparison fits bounding boxes, so read the
    // proportions first: the model's x size is too small.
    assert!(c.model_size_scaled[0] < c.reference_size[0].unwrap() - 0.5, "{c:?}");
    let top = c.views.iter().find(|v| v.name == "top").unwrap();
    assert!(top.model_aspect < top.ref_aspect - 0.05);
}

#[test]
fn missing_material_is_located_in_model_coordinates() {
    // Same bounding box with and without the notch filler, so the boxes line up exactly.
    let full = "a = box(4, 2, 1, z0=0) | mat(\"d\", color=(0.4, 0.1, 0.1))\n";
    let notched = "a = box(4, 2, 1, z0=0) | cut(box(1, 3, 0.5, z0=0.5) | move(1, 0, 0))\n";
    let dir = Tmp::new("blob");
    write_refs(&dir.0, full);
    let refs = RefSet::load(&dir.0, &opts(4.0)).unwrap();
    let c = refs.compare(&meshes(&scene_of(notched)), None).unwrap();
    let front = c.views.iter().find(|v| v.name == "front").unwrap();
    assert_eq!(front.missing_at.len(), 1, "{front:?}");
    let b = &front.missing_at[0];
    assert_eq!(b.axes, ['x', 'z']);
    // The notch is x 0.5..1.5, z 0.5..1.
    for (got, want) in [(b.lo[0], 0.5), (b.hi[0], 1.5), (b.lo[1], 0.5), (b.hi[1], 1.0)] {
        assert!((got - want).abs() < 0.06, "{b:?}");
    }
    assert!((b.share - 0.125).abs() < 0.02, "{b:?}");
    assert!(front.extra_at.is_empty());
    // From behind, x runs the other way on the picture but the box is the same in model space.
    let back = c.views.iter().find(|v| v.name == "back").unwrap();
    assert!((back.missing_at[0].lo[0] - 0.5).abs() < 0.06 && (back.missing_at[0].hi[0] - 1.5).abs() < 0.06, "{back:?}");
    // Seen from above the notch does not change the outline.
    assert!(c.views.iter().find(|v| v.name == "top").unwrap().iou > 0.98);
}

#[test]
fn outlines_and_hull_reproduce_the_reference_silhouettes() {
    let dir = Tmp::new("hull");
    write_refs(&dir.0, &subject(1.4, true));
    let refs = RefSet::load(&dir.0, &opts(7.5)).unwrap();

    // Front outline: body 2 x 1, fin 0.2 x 1.2 on top, pod 0.8 x 0.6 at the side = 2.72.
    let o = refs.outline("front", 0.004).unwrap();
    assert_eq!(o.axes, ['x', 'z']);
    assert!(o.points.len() >= 12 && o.points.len() <= 24, "{} points", o.points.len());
    let pts: Vec<(f64, f64)> = o.points.iter().map(|p| (p[0], p[1])).collect();
    let area = signed_area2(&pts) / 2.0;
    assert!((area - 2.72).abs() < 0.1, "front outline area {area}");
    assert!(o.points.iter().all(|p| p[1] > -0.02 && p[1] < 2.25), "z starts at 0: {:?}", o.points);
    // X is centred on the bounding box (-1.4..1.4). The pod is on +X in model space whichever
    // side the picture shows it on: the +X edge is the short pod, the -X edge is the tall, long body.
    for (name, pod_max, body_min) in [("front", 0.8, 0.9), ("back", 0.8, 0.9), ("top", 2.9, 3.5), ("bottom", 2.9, 3.5)] {
        let o = refs.outline(name, 0.004).unwrap();
        let reach = |plus: bool| o.points.iter().filter(|p| if plus { p[0] > 1.3 } else { p[0] < -1.3 }).map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
        assert!(reach(true) < pod_max && reach(false) > body_min, "{name}: +x edge reaches {}, -x edge reaches {}", reach(true), reach(false));
    }
    assert_eq!(refs.outline("left", 0.004).unwrap().axes, ['y', 'z']);
    assert!(refs.outline("nope", 0.004).unwrap_err().contains("no reference view 'nope'"));

    let script = refs.hull_script(0.004).unwrap();
    let mut s = Scene::new();
    s.strict_manifold = true;
    let obs = eval_script(&mut s, Dialect::Pipe, &script).unwrap_or_else(|e| panic!("{e}\n{script}"));
    assert!(obs.ok && obs.parts["hull"].watertight, "{}", obs.text);
    let c = refs.compare(&meshes(&s), None).unwrap();
    for v in &c.views {
        assert!(v.iou > 0.96, "{}: {}\n{script}", v.name, v.iou);
    }
}

#[test]
fn inconsistent_or_misplaced_images_are_reported() {
    let dir = Tmp::new("warn");
    let src = subject(1.4, true);
    write_refs(&dir.0, &src);
    let s = scene_of(&src);

    // A plan view turned a quarter turn.
    std::fs::write(dir.0.join("top.png"), photo(&s, 90.0, 90.0)).unwrap();
    let m = RefSet::load(&dir.0, &opts(7.5)).unwrap().measure();
    assert!(m.warnings.iter().any(|w| w.starts_with("top:") && w.contains("quarter turn")), "{:?}", m.warnings);

    // `right.png` is a copy of `left.png` instead of the other side.
    write_refs(&dir.0, &src);
    std::fs::copy(dir.0.join("left.png"), dir.0.join("right.png")).unwrap();
    let refs = RefSet::load(&dir.0, &opts(7.5)).unwrap();
    assert!(refs.measure().warnings.iter().any(|w| w.starts_with("left/right:") && w.contains("unmirrored")));
    let c = refs.compare(&meshes(&s), None).unwrap();
    let right = c.views.iter().find(|v| v.name == "right").unwrap();
    assert!(right.hint.as_deref().unwrap().contains("mirrored left to right"), "{right:?}");

    // The same file mapped explicitly to the right camera is fine again; an oblique view scores too.
    std::fs::write(dir.0.join("angle.png"), photo(&s, 30.0, 20.0)).unwrap();
    let fixed = RefOptions {
        longest: Some(7.5),
        map: vec![
            MapOverride { name: "right".into(), image: dir.0.join("left.png"), camera: Some((270.0, 0.0)) },
            MapOverride { name: "angle".into(), image: dir.0.join("angle.png"), camera: Some((30.0, 20.0)) },
        ],
        ..Default::default()
    };
    let refs = RefSet::load(&dir.0, &fixed).unwrap();
    let c = refs.compare(&meshes(&s), None).unwrap();
    assert!(c.views.iter().all(|v| v.iou > 0.97 && v.hint.is_none()), "{:?}", c.views);
    assert!(refs.outline("angle", 0.004).unwrap_err().contains("not along a world axis"));
    assert!(refs.measure().views.iter().find(|v| v.name == "angle").unwrap().right.is_none());
}

#[test]
fn manifest_and_error_cases() {
    let dir = Tmp::new("manifest");
    assert!(RefSet::load(&dir.0, &RefOptions::default()).unwrap_err().contains("expected front.png"));
    assert!(RefSet::load(&dir.0.join("missing"), &RefOptions::default()).unwrap_err().contains("not found"));

    let s = scene_of(&subject(1.4, true));
    std::fs::write(dir.0.join("a.png"), photo(&s, 0.0, 0.0)).unwrap();
    std::fs::write(dir.0.join("plan.png"), photo(&s, 0.0, 90.0)).unwrap();
    std::fs::write(dir.0.join("refs.json"), r#"{ "longest": 7.5, "views": { "front": "a.png", "top": { "image": "plan.png", "yaw": 0 } } }"#).unwrap();
    let refs = RefSet::load(&dir.0, &RefOptions::default()).unwrap();
    assert_eq!(refs.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["front", "top"]);
    assert_eq!((refs.longest, refs.view("top").unwrap().yaw, refs.view("top").unwrap().pitch), (7.5, 0.0, 90.0));
    let size = refs.size();
    assert!((size[1].unwrap() - 7.5).abs() < 1e-9 && (size[0].unwrap() - 2.8).abs() < 0.1 && (size[2].unwrap() - 2.2).abs() < 0.1, "{size:?}");
    assert!(refs.compare(&meshes(&s), None).unwrap().min_iou > 0.97);

    std::fs::write(dir.0.join("refs.json"), r#"{ "views": { "hero": "a.png" } }"#).unwrap();
    assert!(RefSet::load(&dir.0, &RefOptions::default()).unwrap_err().contains("needs yaw and pitch"));
    std::fs::write(dir.0.join("refs.json"), r#"{ "views": { "front": "a.png" }, "lenght": 3 }"#).unwrap();
    assert!(RefSet::load(&dir.0, &RefOptions::default()).unwrap_err().contains("lenght"));
    std::fs::remove_file(dir.0.join("refs.json")).unwrap();

    // One view cannot fix the third axis.
    std::fs::rename(dir.0.join("a.png"), dir.0.join("front.png")).unwrap();
    std::fs::remove_file(dir.0.join("plan.png")).unwrap();
    let one = RefSet::load(&dir.0, &RefOptions::default()).unwrap();
    assert!(one.size()[1].is_none());
    assert!(one.hull_script(0.004).unwrap_err().contains("at least two different axes"));
    assert!(one.measure().warnings.iter().any(|w| w.contains("no view shows the y axis")));

    // A blank picture has no subject.
    std::fs::write(dir.0.join("front.png"), png_bytes(&ViewImage { w: 8, h: 8, rgb: vec![255; 192] })).unwrap();
    assert!(RefSet::load(&dir.0, &RefOptions::default()).unwrap_err().contains("no subject found"));
}

#[test]
fn cli_measures_writes_a_hull_and_gates_on_min_iou() {
    let dir = Tmp::new("cli");
    let src = subject(1.4, true);
    write_refs(&dir.0, &src);
    let refs = dir.0.to_str().unwrap();
    let good = dir.0.join("good.forma");
    let bad = dir.0.join("bad.forma");
    std::fs::write(&good, &src).unwrap();
    std::fs::write(&bad, subject(-1.4, true)).unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_forma-ref")).args(args).output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };

    let (code, out, err) = run(&["measure", refs, "--longest", "7.5"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("size (7.5 = longest): x=2.8") && out.contains("pair top/bottom"), "{out}");
    let (code, out, _) = run(&["measure", refs, "--json"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["views"].as_array().unwrap().len(), 6);

    let (code, out, err) = run(&["outline", refs, "--view", "top", "--longest", "7.5"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("_top = [(") && out.contains("in (x, y)"), "{out}");

    let hull = dir.0.join("hull.forma");
    let (code, _, err) = run(&["hull", refs, "--longest", "7.5", "--out", hull.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run(&["compare", refs, hull.to_str().unwrap(), "--min-iou", "0.95", "--out", dir.0.join("o").to_str().unwrap()]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("mean IoU") && dir.0.join("o/sheet.png").is_file(), "{out}");

    assert_eq!(run(&["compare", refs, good.to_str().unwrap(), "--min-iou", "0.95"]).0, 0);
    let (code, out, _) = run(&["compare", refs, bad.to_str().unwrap(), "--min-iou", "0.95"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("HINT:"), "{out}");
    let (code, out, _) = run(&["compare", refs, bad.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0);
    assert!(serde_json::from_str::<serde_json::Value>(&out).unwrap()["min_iou"].as_f64().unwrap() < 0.95);

    // A script that fails is exit 1; bad usage and missing files are exit 2.
    std::fs::write(&bad, "a = nonsense(1)\n").unwrap();
    assert_eq!(run(&["compare", refs, bad.to_str().unwrap()]).0, 1);
    for args in [
        vec!["measure"],
        vec!["measure", refs, "--frobnicate"],
        vec!["measure", refs, "--longest", "abc"],
        vec!["measure", refs, "--map", "front"],
        vec!["measure", refs, "--map", "hero=front.png"],
        vec!["explode", refs],
        vec!["compare", refs],
        vec!["measure", dir.0.join("nowhere").to_str().unwrap()],
        vec!["compare", refs, dir.0.join("nowhere.forma").to_str().unwrap()],
    ] {
        let (code, _, err) = run(&args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.starts_with("ERR: "), "{args:?}: {err}");
    }
}

#[test]
fn grid_rules_a_reference_in_model_coordinates() {
    let dir = Tmp::new("grid");
    write_refs(&dir.0, &subject(1.4, true));
    let refs = RefSet::load(&dir.0, &opts(7.5)).unwrap();
    // Left view: image right is +Y, up is +Z. Y is centred on the subject (-3.75..3.75), so the
    // fin (1.25..2.75 in the script, which spans -4.5..3) stands at 2.0..3.5, from z 1 to 2.2.
    let g = refs.grid("left", None).unwrap();
    assert_eq!((g.axes, g.step), (['y', 'z'], 0.5));
    assert!(g.px_per_unit[0] > 0.0 && (g.px_per_unit[0] / g.px_per_unit[1] - 1.0).abs() < 0.03, "{:?}", g.px_per_unit);
    let at = |a: f64, b: f64| {
        let p = g.pixel(a, b);
        let o = ((p[1].round() as u32 * g.image.w + p[0].round() as u32) * 3) as usize;
        [g.image.rgb[o], g.image.rgb[o + 1], g.image.rgb[o + 2]]
    };
    // the subject's red, as lit in the reference pictures
    let dark = |c: [u8; 3]| c[0] > c[1] + 40 && c[1] == c[2];
    let bg = at(-3.25, 1.85);
    assert!(bg[0] > 200 && bg[0] == bg[1] && bg[1] == bg[2], "{bg:?}");
    assert!(dark(at(2.75, 1.65)), "inside the fin: {:?}", at(2.75, 1.65));
    assert_eq!(at(1.75, 1.65), bg, "in front of the fin");
    assert!(dark(at(-3.25, 0.25)) && at(-3.25, 0.75) == bg, "the nose is 0.5 high");
    // Lines over the background: red through 0, blue every 0.5, nothing at 0.25.
    let (zero, line) = (at(0.0, 1.65), at(1.0, 1.65));
    assert!(zero[0] > 200 && zero[1] < 120, "{zero:?}");
    assert!(line[2] > 200 && line[0] < 160, "{line:?}");
    assert_eq!(at(1.25, 1.65), bg);
    // An explicit step, and the mirrored view: in `right` the image runs towards -Y.
    let r = refs.grid("right", Some(1.0)).unwrap();
    assert!(r.step == 1.0 && r.px_per_unit[0] < 0.0);
    assert!(refs.grid("left", Some(0.0)).is_err() && refs.grid("left", Some(1e-6)).is_err());
    assert!(refs.grid("nope", None).unwrap_err().contains("no reference view 'nope'"));

    let out = dir.0.join("grids");
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_forma-ref")).args(args).output().unwrap();
    let r = run(&["grid", dir.0.to_str().unwrap(), "--longest", "7.5", "--out", out.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success(), "{text}{}", String::from_utf8_lossy(&r.stderr));
    for (name, _, _) in STANDARD_VIEWS {
        assert!(text.contains(name), "{text}");
        assert_eq!(&std::fs::read(out.join(format!("{name}_grid.png"))).unwrap()[..8], b"\x89PNG\r\n\x1a\n", "{name}");
    }
    assert_eq!(run(&["grid", dir.0.to_str().unwrap()]).status.code(), Some(2));
    assert_eq!(run(&["grid", dir.0.to_str().unwrap(), "--out", out.to_str().unwrap(), "--step", "0"]).status.code(), Some(2));
}

/// `inst(...)` copies are part of the model: `compare` used to leave them out and score the rest.
#[test]
fn cli_compare_includes_instances() {
    let dir = Tmp::new("inst");
    write_refs(&dir.0, &subject(1.4, true));
    let script = dir.0.join("inst.forma");
    let pod = "_pod = box(0.8, 2, 0.6, z0=0.1) | mat(\"d\", color=(0.5, 0.08, 0.08))
inst(_pod, at=[(1.4, 1, 0)], name=\"pod\")
";
    std::fs::write(&script, format!("{}{pod}", subject(1.4, false))).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_forma-ref"))
        .args(["compare", dir.0.to_str().unwrap(), script.to_str().unwrap(), "--longest", "7.5", "--min-iou", "0.95"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

/// Write a `refs.json` in `dir` with the six standard views of `src` plus `extra` (name, yaw, pitch),
/// each photographed by the renderer.
fn write_refs_with(dir: &Path, src: &str, extra: &[(&str, f64, f64)]) {
    write_refs(dir, src);
    let s = scene_of(src);
    let mut views: Vec<String> = STANDARD_VIEWS.iter().map(|(n, _, _)| format!("\"{n}\": \"{n}.png\"")).collect();
    for (name, yaw, pitch) in extra {
        std::fs::write(dir.join(format!("{name}.png")), photo(&s, *yaw, *pitch)).expect("test setup");
        views.push(format!("\"{name}\": {{\"image\": \"{name}.png\", \"yaw\": {yaw}, \"pitch\": {pitch}}}"));
    }
    std::fs::write(dir.join("refs.json"), format!("{{\"views\": {{{}}}}}", views.join(", "))).expect("test setup");
}

fn hull_volume(script: &str) -> f64 {
    let mut s = Scene::new();
    s.strict_manifold = true;
    let obs = eval_script(&mut s, Dialect::Pipe, script).unwrap_or_else(|e| panic!("{e}\n{script}"));
    assert!(obs.parts["hull"].watertight, "{}", obs.text);
    obs.parts["hull"].volume
}

#[test]
fn angled_views_carve_what_the_axis_views_cannot_see() {
    // An octahedron with its corners on the axes, standing on z = 0. Each of the six axis views
    // shows a square on its corner, and the solid those three outlines allow is a rhombic
    // dodecahedron of volume 2. The four corner views at eye level show a narrower diamond, and
    // with them the outlines allow exactly the octahedron, volume 4/3.
    let src = "oct = cone(1, 0, 1, segs=4, z0=1) | add(cone(0, 1, 1, segs=4, z0=0)) | mat(\"d\", color=(0.5, 0.08, 0.08))\n";

    let axis_only = Tmp::new("carve_axis");
    write_refs(&axis_only.0, src);
    let axis_hull = RefSet::load(&axis_only.0, &opts(2.0)).unwrap().hull(0.004).unwrap();
    assert!(axis_hull.carved_by.is_empty() && axis_hull.skipped.is_empty());
    let axis_volume = hull_volume(&axis_hull.script);
    assert!((axis_volume - 2.0).abs() < 0.08, "the axis views alone allow {axis_volume}");

    let dir = Tmp::new("carve");
    write_refs_with(&dir.0, src, &[("c045", 45.0, 0.0), ("c135", 135.0, 0.0), ("c225", 225.0, 0.0), ("c315", 315.0, 0.0)]);
    let refs = RefSet::load(&dir.0, &opts(2.0)).unwrap();
    let hull = refs.hull(0.004).unwrap();
    assert_eq!(hull.carved_by.len(), 4, "skipped: {:?}\n{}", hull.skipped, hull.script);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    for p in &hull.carved_by {
        // From a corner the octahedron is a diamond 1.414 wide and 2 high, centred, standing on z = 0.
        let width = refs.view(&p.view).unwrap().mask.w as f64 / p.px_per_unit;
        assert!((width - 2.0 * half).abs() < 0.03, "{}: placed {width} wide", p.view);
        assert!((p.corner[0] + half).abs() < 0.03 && (p.corner[1] - 2.0).abs() < 0.03, "{}: corner {:?}", p.view, p.corner);
        assert!(p.outside < 0.01, "{}: {} outside", p.view, p.outside);
    }
    let volume = hull_volume(&hull.script);
    // The pictures are 100 pixels per unit and every outline lies about a pixel outside the shape
    // (a pixel the edge only touches still counts), which is worth 7% of this small solid.
    assert!(volume > 4.0 / 3.0 && volume < 1.09 * 4.0 / 3.0, "carved volume {volume}, the octahedron has 1.3333\n{}", hull.script);
    assert!(hull.script.contains("| rot(90, 0, 0) | rot(0, 0, -45)  # c045"), "{}", hull.script);
    // An edge at 45 degrees in the picture is a staircase of pixels; it must come out as an edge.
    let c045 = hull.script.lines().find(|l| l.contains("# c045")).unwrap();
    assert!(c045.matches("), (").count() < 12, "outline not simplified: {c045}");
}

#[test]
fn angled_views_from_above_are_placed_on_an_asymmetric_subject() {
    let src = subject(1.4, true);
    let dir = Tmp::new("carve_pitch");
    write_refs_with(&dir.0, &src, &[("high", 40.0, 35.0), ("low", 215.0, 20.0)]);
    let refs = RefSet::load(&dir.0, &opts(7.5)).unwrap();
    let truth = scene_of(&src);
    let true_volume: f64 = meshes(&truth).iter().map(|m| forma_core::MeshInvariants::compute(m).volume).sum();

    let hull = refs.hull(0.004).unwrap();
    assert_eq!(hull.carved_by.len(), 2, "skipped: {:?}", hull.skipped);
    for p in &hull.carved_by {
        // The picture's silhouette box is the box of the subject's projection: that gives the
        // true scale and corner to hold the fit against.
        let v = refs.view(&p.view).unwrap();
        let (right, up) = camera_axes(v.yaw, v.pitch);
        // The references put the subject's box centred on x and y and standing on z = 0; the
        // script that drew it did not, so move it there first.
        let all = || meshes(&truth).into_iter().flat_map(|m| m.verts.iter().copied());
        let (lo, hi) = all().fold((all().next().unwrap(), all().next().unwrap()), |b, q| (b.0.min(q), b.1.max(q)));
        let shift = forma_core::math::Vec3::new(-(lo.x + hi.x) / 2.0, -(lo.y + hi.y) / 2.0, -lo.z);
        let (mut u0, mut u1, mut top) = (f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for q in all().map(|q| q + shift) {
            (u0, u1, top) = (u0.min(q.dot(right)), u1.max(q.dot(right)), top.max(q.dot(up)));
        }
        let scale = v.mask.w as f64 / (u1 - u0);
        assert!((p.px_per_unit / scale - 1.0).abs() < 0.02, "{}: {} px per unit, truly {scale}", p.view, p.px_per_unit);
        assert!((p.corner[0] - u0).abs() < 0.08 && (p.corner[1] - top).abs() < 0.08, "{}: corner {:?}, truly ({u0}, {top})", p.view, p.corner);
    }
    let axis_dir = Tmp::new("carve_pitch_axis");
    write_refs(&axis_dir.0, &src);
    let axis_volume = hull_volume(&RefSet::load(&axis_dir.0, &opts(7.5)).unwrap().hull_script(0.004).unwrap());
    let volume = hull_volume(&hull.script);
    // This subject is all boxes along the axes, so the axis views already pin it down: the angled
    // views may shave the hull by the width of a pixel and must not take more.
    assert!(volume < axis_volume + 1e-6 && volume > 0.97 * true_volume, "carved {volume}, axis hull {axis_volume}, subject {true_volume}");
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, &hull.script).unwrap();
    for v in &refs.compare(&meshes(&s), None).unwrap().views {
        assert!(v.iou > 0.95, "{}: {}", v.name, v.iou);
    }
}

#[test]
fn an_angled_view_that_contradicts_the_others_is_left_out() {
    let src = subject(1.4, true);
    let dir = Tmp::new("carve_wrong");
    write_refs(&dir.0, &src);
    let axis_script = RefSet::load(&dir.0, &opts(7.5)).unwrap().hull_script(0.004).unwrap();
    // A picture taken from yaw 40 above the nose, filed as a view from behind.
    std::fs::write(dir.0.join("odd.png"), photo(&scene_of(&src), 40.0, 35.0)).unwrap();
    let mut views: Vec<String> = STANDARD_VIEWS.iter().map(|(n, _, _)| format!("\"{n}\": \"{n}.png\"")).collect();
    views.push("\"odd\": {\"image\": \"odd.png\", \"yaw\": 250, \"pitch\": 5}".into());
    std::fs::write(dir.0.join("refs.json"), format!("{{\"views\": {{{}}}}}", views.join(", "))).unwrap();
    let hull = RefSet::load(&dir.0, &opts(7.5)).unwrap().hull(0.004).unwrap();
    assert!(hull.carved_by.is_empty(), "{:?}", hull.carved_by);
    assert_eq!(hull.skipped.len(), 1);
    assert_eq!(hull.skipped[0][0], "odd");
    assert!(hull.skipped[0][1].contains("outside what the other views allow") || hull.skipped[0][1].contains("cut away material"), "{}", hull.skipped[0][1]);
    assert_eq!(hull.script, axis_script, "a view that is left out leaves the script as it was");
}

#[test]
fn holes_in_a_silhouette_are_cut_through_the_hull() {
    // A 4 x 1 x 3 wall with a 2 x 1.4 window through it, off centre.
    let src = "wall = box(4, 1, 3, z0=0) | cut(box(2, 3, 1.4) | move(0.3, 0, 1.6)) | mat(\"d\", color=(0.5, 0.08, 0.08))\n";
    let dir = Tmp::new("holes");
    write_refs(&dir.0, src);
    let refs = RefSet::load(&dir.0, &opts(4.0)).unwrap();
    let front = refs.outline("front", 0.004).unwrap();
    assert_eq!(front.holes.len(), 1, "{:?}", front.holes);
    let hole: Vec<(f64, f64)> = front.holes[0].iter().map(|p| (p[0], p[1])).collect();
    assert!((signed_area2(&hole) / 2.0 - 2.8).abs() < 0.1, "window area {}", signed_area2(&hole) / 2.0);
    // The window spans x -0.7..1.3 and z 0.9..2.3 in the model, whichever side the picture is from.
    let (x0, x1) = hole.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p.0), a.1.max(p.0)));
    assert!((x0 + 0.7).abs() < 0.04 && (x1 - 1.3).abs() < 0.04, "window x {x0}..{x1}");
    assert!(refs.outline("back", 0.004).unwrap().holes.len() == 1 && refs.outline("top", 0.004).unwrap().holes.is_empty());

    let script = refs.hull_script(0.004).unwrap();
    assert!(script.contains("holes=[["), "{script}");
    let volume = hull_volume(&script);
    assert!((volume - 9.2).abs() < 0.3, "wall with its window: {volume}\n{script}");
}
