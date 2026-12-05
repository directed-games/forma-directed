use forma_build::{build_all, BuildOptions, Manifest, Status};
use std::path::PathBuf;
use std::process::Command;

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("forma_build_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("test setup");
        Tmp(p)
    }
    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().expect("test setup")).expect("test setup");
        std::fs::write(&p, text).expect("test setup");
        p
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const TABLE: &str = "top = box(1, 1, 0.1, z0=0.7)\nleg = box(0.1, 0.1, 0.7, z0=0)\n";

fn build(dir: &Tmp, manifest: &str) -> Vec<forma_build::AssetReport> {
    let m = Manifest::parse(manifest, &dir.0).expect("manifest parses");
    build_all(&m, &BuildOptions { no_preview: true, ..Default::default() }).expect("build runs")
}

fn statuses(r: &forma_build::AssetReport, id: &str) -> Vec<Status> {
    r.checks.iter().filter(|c| c.id == id).map(|c| c.status).collect()
}

#[test]
fn clean_assembly_passes_and_writes_outputs() {
    let dir = Tmp::new("clean");
    dir.write("table.forma", TABLE);
    let r = &build(&dir, r#"{"defaults": {"pivot": "base"}, "assets": [{"src": "table.forma", "max_tris": 100, "grounded": true}]}"#)[0];
    assert_eq!(r.verdict, Status::Pass, "{:#?}", r.checks);
    assert_eq!(statuses(r, "floating"), vec![Status::Pass]);
    assert_eq!(statuses(r, "coincident"), vec![Status::Pass], "flush opposite-facing contact is not z-fighting");
    let stats = r.stats.as_ref().unwrap();
    assert_eq!((stats.parts, stats.tris), (2, 24));
    assert!(stats.file_bytes > 0);
    let out = dir.0.join("build");
    assert_eq!(r.outputs.model.as_deref(), Some("table.glb"), "outputs are relative to the report");
    assert!(out.join("table.glb").exists());
    assert_eq!(r.src, "table.forma");
    let qa: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join(&r.outputs.report)).unwrap()).unwrap();
    assert_eq!(qa["schema"], "forma-build/qa@1");
    assert_eq!(qa["verdict"], "pass");
    let summary: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.0.join("build/build-report.json")).unwrap()).unwrap();
    assert_eq!(summary["pass"], 1);
}

#[test]
fn floating_part_warns_unless_allowed() {
    let dir = Tmp::new("float");
    dir.write("lamp.forma", &format!("{TABLE}bulb = sphere(0.1) | move(0, 0, 2)\n"));
    let r = &build(&dir, r#"{"assets": [{"src": "lamp.forma"}]}"#)[0];
    assert_eq!(r.verdict, Status::Warn);
    let c = r.checks.iter().find(|c| c.id == "floating").unwrap();
    assert!(c.detail.contains("bulb"), "{}", c.detail);

    let r = &build(&dir, r#"{"assets": [{"src": "lamp.forma", "allow_floating": ["bulb"]}]}"#)[0];
    assert_eq!(r.verdict, Status::Pass, "{:#?}", r.checks);
}

#[test]
fn coincident_same_facing_faces_fail_as_z_fighting() {
    let dir = Tmp::new("zfight");
    dir.write("panel.forma", "base = box(1, 1, 1, z0=0)\npanel = box(0.5, 0.5, 1, z0=0)\n");
    let r = &build(&dir, r#"{"assets": [{"src": "panel.forma"}]}"#)[0];
    assert_eq!(r.verdict, Status::Fail);
    let c = r.checks.iter().find(|c| c.id == "coincident" && c.status == Status::Fail).expect("z-fighting found");
    assert_eq!(c.part.as_deref(), Some("base+panel"));
    // Only the shared top face (z=1) counts; the bottoms lie on the ground plane and are hidden.
    let area: f64 = c.detail.split_whitespace().next().unwrap().parse().unwrap();
    assert!((area - 0.25).abs() < 1e-6, "{}", c.detail);
}

#[test]
fn faces_shared_only_on_the_ground_plane_are_not_z_fighting() {
    let dir = Tmp::new("ground");
    dir.write("slabs.forma", "a = box(2, 1, 0.2, z0=0)
b = box(1, 2, 0.1, z0=0)
");
    let r = &build(&dir, r#"{"assets": [{"src": "slabs.forma"}]}"#)[0];
    assert_eq!(statuses(r, "coincident"), vec![Status::Pass], "{:#?}", r.checks);
}

#[test]
fn a_stray_shell_inside_a_multi_shell_part_is_floating() {
    let dir = Tmp::new("shell");
    dir.write(
        "bolts.forma",
        &format!("{TABLE}bolts = box(0.05, 0.05, 0.05, z0=0.8) | add(box(0.05, 0.05, 0.05, z0=3))
"),
    );
    let r = &build(&dir, r#"{"assets": [{"src": "bolts.forma"}]}"#)[0];
    let c = r.checks.iter().find(|c| c.id == "floating").unwrap();
    assert_eq!(c.status, Status::Warn);
    assert!(c.detail.contains("bolts (1 of 2 shells)"), "{}", c.detail);
    assert_eq!(r.stats.as_ref().unwrap().shells, 4);
}

#[test]
fn budgets_and_script_errors_fail() {
    let dir = Tmp::new("budget");
    dir.write("table.forma", TABLE);
    dir.write("broken.forma", "a = box(1,\n");
    let reports = build(
        &dir,
        r#"{"assets": [
            {"src": "table.forma", "max_tris": 10, "max_size": [2, 2, 0.5]},
            {"src": "broken.forma"}
        ]}"#,
    );
    let t = &reports[0];
    assert_eq!(t.verdict, Status::Fail);
    assert_eq!(statuses(t, "tris"), vec![Status::Fail]);
    assert_eq!(statuses(t, "size"), vec![Status::Fail]);
    assert!(t.outputs.model.is_some(), "failing assets still export for inspection");
    let b = &reports[1];
    assert_eq!(b.verdict, Status::Fail);
    assert_eq!(statuses(b, "eval"), vec![Status::Fail]);
    assert!(b.outputs.model.is_none());
}

#[test]
fn unchanged_assets_are_cached_and_edits_rebuild() {
    let dir = Tmp::new("cache");
    let src = dir.write("table.forma", TABLE);
    let manifest = r#"{"assets": [{"src": "table.forma"}]}"#;
    assert!(!build(&dir, manifest)[0].cached);
    let again = &build(&dir, manifest)[0];
    assert!(again.cached);
    assert_eq!(again.verdict, Status::Pass);
    // Changing settings or the script invalidates the cache.
    assert!(!build(&dir, r#"{"assets": [{"src": "table.forma", "pivot": "center"}]}"#)[0].cached);
    std::fs::write(&src, format!("{TABLE}foot = box(0.2, 0.2, 0.02, z0=0)\n")).unwrap();
    assert!(!build(&dir, r#"{"assets": [{"src": "table.forma", "pivot": "center"}]}"#)[0].cached);
}

#[test]
fn wildcard_sources_bom_and_manifest_validation() {
    let dir = Tmp::new("glob");
    dir.write("props/a.forma", TABLE);
    dir.write("props/b.forma", &format!("\u{feff}{TABLE}"));
    let reports = build(&dir, r#"{"assets": [{"src": "props/*.forma", "name": "SM_"}]}"#);
    let names: Vec<&str> = reports.iter().map(|r| r.asset.as_str()).collect();
    assert_eq!(names, ["SM_a", "SM_b"]);
    assert!(reports.iter().all(|r| r.verdict == Status::Pass), "a UTF-8 BOM must not break evaluation");

    let e = Manifest::parse(r#"{"assets": [{"src": "a.forma", "max_tri": 5}]}"#, &dir.0).unwrap_err();
    assert!(e.contains("unknown key 'max_tri'"), "{e}");
    let e = Manifest::parse(r#"{"assets": [{"src": "a.forma", "pivot": "top"}]}"#, &dir.0).unwrap_err();
    assert!(e.contains("unknown pivot"), "{e}");
    let e = Manifest::parse(r#"{"assets": [{"src": "x/*.forma"}]}"#, &dir.0).unwrap_err();
    assert!(e.contains("cannot list") || e.contains("matched no files"), "{e}");
    let e = Manifest::parse(r#"{"assets": [{"src": "a.forma"}, {"src": "sub/a.forma"}]}"#, &dir.0).unwrap_err();
    assert!(e.contains("duplicate asset name 'a'"), "{e}");
}

#[test]
fn cli_exit_codes() {
    let dir = Tmp::new("cli");
    dir.write("table.forma", TABLE);
    dir.write("lamp.forma", &format!("{TABLE}bulb = sphere(0.1) | move(0, 0, 2)\n"));
    let ok = dir.write("ok.json", r#"{"assets": [{"src": "table.forma"}]}"#);
    let warn = dir.write("warn.json", r#"{"assets": [{"src": "lamp.forma"}]}"#);
    let bad = dir.write("bad.json", r#"{"assets": [{"src": "table.forma", "max_tris": 1}]}"#);
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_forma-build")).args(args).output().unwrap();
        (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let s = |p: &PathBuf| p.to_str().unwrap().to_string();
    let (code, out) = run(&[&s(&ok), "--no-preview"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with("PASS  table"), "{out}");
    assert_eq!(run(&[&s(&warn), "--no-preview", "--force"]).0, 0, "warnings pass by default");
    assert_eq!(run(&[&s(&warn), "--no-preview", "--deny-warnings"]).0, 1);
    assert_eq!(run(&[&s(&bad), "--no-preview"]).0, 1);
    assert_eq!(run(&["missing.json"]).0, 2);
    assert_eq!(run(&[&s(&ok), "--bogus"]).0, 2);
    let (code, json) = run(&[&s(&ok), "--no-preview", "--json"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v[0]["asset"], "table");
}
