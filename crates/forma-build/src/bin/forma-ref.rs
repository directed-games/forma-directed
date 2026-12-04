//! `forma-ref`: measure a model against reference images mapped to camera views.
//!
//! Exit codes: 0 = done (and `compare` met `--min-iou`), 1 = the script failed or the model
//! scored below `--min-iou`, 2 = usage, reference-set or file error.
use forma_build::refs::{Blob, MapOverride, RefOptions, RefSet, CONVENTION};
use forma_core::{PolyMesh, Scene};
use forma_lang::{eval_script, Dialect};
use std::io::Read;
use std::path::PathBuf;
use std::process;

const USAGE: &str = "forma-ref — map reference images to camera views and measure a model against them

USAGE:
  forma-ref measure REFS [--json]
  forma-ref outline REFS [--view NAME] [--tol F] [--json]
  forma-ref hull    REFS [--tol F] [--out FILE]
  forma-ref compare REFS SCRIPT [--out DIR] [--min-iou F] [--no-strict] [--json]

  REFS    a folder with front.png, back.png, left.png, right.png, top.png, bottom.png
          (any subset; other PNG files are ignored), or a refs.json manifest
  SCRIPT  a Forma-Pipe script, or - for stdin

COMMANDS:
  measure  proportions solved across all views, and how well the views agree
  outline  each silhouette as a polygon in model coordinates, ready to paste into extrude2d
  hull     a Forma script: the intersection of the extruded top, side and front outlines
  compare  per-view silhouette overlap of the model (IoU, 1 = identical), with the places it
           is missing or has extra material in model coordinates; --out DIR writes sheet.png
           (one row per view: reference, model, difference; red = missing, blue = extra)

OPTIONS:
  --longest L                  model-space length of the subject's longest side (default 1)
  --threshold N                colour distance from the background that counts as subject (default 18)
  --map NAME=FILE[@YAW,PITCH]  map an image to a view; repeatable; overrides the folder
  --tol F                      outline tolerance as a share of the silhouette's longer side (default 0.004)
  --min-iou F                  compare: exit 1 when any view scores below F

CAMERAS (yaw, pitch as in `forma render --yaw --pitch`):
  front 0,0   back 180,0   left 270,0   right 90,0   top 180,90   bottom 0,-90
  Convention: model front faces -Y, Z up; `left` shows the model's own left side (+X);
  in top and bottom images the front of the model points to the top of the picture.

MANIFEST (refs.json):
  { \"longest\": 10, \"threshold\": 18,
    \"views\": { \"front\": \"front.png\", \"top\": { \"image\": \"plan.png\", \"yaw\": 0, \"pitch\": 90 } } }

EXIT CODES:
  0  done        1  script failed, or a view scored below --min-iou        2  usage or file error";

fn usage_err(msg: &str) -> ! {
    eprintln!("ERR: {msg}. Run `forma-ref --help`.");
    process::exit(2);
}

fn fail(code: i32, msg: &str) -> ! {
    eprintln!("ERR: {msg}");
    process::exit(code);
}

fn parse_map(v: &str) -> MapOverride {
    let (name, rest) = v.split_once('=').unwrap_or_else(|| usage_err(&format!("--map expects NAME=FILE[@YAW,PITCH], got '{v}'")));
    let (file, camera) = match rest.rsplit_once('@') {
        Some((f, cam)) => {
            let nums: Vec<f64> = cam.split(',').filter_map(|n| n.trim().parse().ok()).filter(|n: &f64| n.is_finite()).collect();
            if nums.len() != 2 || cam.split(',').count() != 2 {
                usage_err(&format!("--map camera must be YAW,PITCH in degrees, got '{cam}'"));
            }
            (f, Some((nums[0], nums[1])))
        }
        None => (rest, None),
    };
    if name.is_empty() || file.is_empty() {
        usage_err(&format!("--map expects NAME=FILE[@YAW,PITCH], got '{v}'"));
    }
    MapOverride { name: name.to_lowercase(), image: PathBuf::from(file), camera }
}

fn fmt_size(s: [Option<f64>; 3]) -> String {
    let one = |v: Option<f64>| v.map(|v| format!("{v:.4}")).unwrap_or_else(|| "?".into());
    format!("x={} y={} z={}", one(s[0]), one(s[1]), one(s[2]))
}

fn fmt_blob(b: &Blob) -> String {
    format!("{:.1}% at {}[{}, {}] {}[{}, {}]", b.share * 100.0, b.axes[0], b.lo[0], b.hi[0], b.axes[1], b.lo[1], b.hi[1])
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut positional: Vec<String> = Vec::new();
    let mut opts = RefOptions::default();
    let (mut as_json, mut strict) = (false, true);
    let (mut view, mut out, mut tol, mut min_iou): (Option<String>, Option<PathBuf>, f64, Option<f64>) = (None, None, 0.004, None);
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let mut value = |flag: &str| -> String {
            i += 1;
            args.get(i).cloned().unwrap_or_else(|| usage_err(&format!("{flag} requires a value")))
        };
        let number = |flag: &str, v: String| -> f64 {
            v.parse().ok().filter(|n: &f64| n.is_finite()).unwrap_or_else(|| usage_err(&format!("invalid {flag} '{v}'")))
        };
        match a {
            "-h" | "--help" | "help" => {
                println!("{USAGE}");
                return;
            }
            "-V" | "--version" | "version" => {
                println!("forma-ref {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--json" => as_json = true,
            "--no-strict" => strict = false,
            "--longest" => opts.longest = Some(number(a, value(a))),
            "--threshold" => {
                let v = value(a);
                opts.threshold = Some(v.parse().unwrap_or_else(|_| usage_err(&format!("invalid --threshold '{v}' (0-255)"))))
            }
            "--map" => opts.map.push(parse_map(&value(a))),
            "--view" => view = Some(value(a).to_lowercase()),
            "--out" | "-o" => out = Some(PathBuf::from(value(a))),
            "--tol" => tol = number(a, value(a)),
            "--min-iou" => min_iou = Some(number(a, value(a))),
            "-" => positional.push(a.to_string()),
            flag if flag.starts_with('-') => usage_err(&format!("unknown flag '{flag}'")),
            _ => positional.push(a.to_string()),
        }
        i += 1;
    }
    if !(0.0..0.5).contains(&tol) {
        usage_err(&format!("--tol must be between 0 and 0.5 (got {tol})"));
    }
    let Some(cmd) = positional.first().cloned() else {
        usage_err("missing command (measure, outline, hull or compare)");
    };
    let want = match cmd.as_str() {
        "measure" | "outline" | "hull" => 2,
        "compare" => 3,
        other => usage_err(&format!("unknown command '{other}' (measure, outline, hull or compare)")),
    };
    if positional.len() != want {
        usage_err(&format!("`{cmd}` takes {}", if want == 3 { "REFS and SCRIPT" } else { "REFS" }));
    }
    let refs = RefSet::load(&PathBuf::from(&positional[1]), &opts).unwrap_or_else(|e| fail(2, &e));
    let json = |v: &dyn erased::Json| println!("{}", v.to_json());

    match cmd.as_str() {
        "measure" => {
            let m = refs.measure();
            if as_json {
                return json(&m);
            }
            println!("convention: {CONVENTION}");
            println!("size ({} = longest): {}", m.longest, fmt_size(m.size));
            println!("{:<8} {:>5} {:>6}  {:<5} {:<4} {:>11} {:>8} {:>16} {:>9}", "view", "yaw", "pitch", "right", "up", "silhouette", "px/unit", "stretch w,h", "symmetry");
            for v in &m.views {
                println!(
                    "{:<8} {:>5} {:>6}  {:<5} {:<4} {:>11} {:>8} {:>16} {:>9}",
                    v.name,
                    v.yaw,
                    v.pitch,
                    v.right.as_deref().unwrap_or("-"),
                    v.up.as_deref().unwrap_or("-"),
                    format!("{}x{}", v.bbox[2] - v.bbox[0], v.bbox[3] - v.bbox[1]),
                    v.px_per_unit.map(|s| format!("{s:.1}")).unwrap_or_else(|| "-".into()),
                    v.stretch.map(|s| format!("{:+.1}%,{:+.1}%", s[0] * 100.0, s[1] * 100.0)).unwrap_or_else(|| "-".into()),
                    v.symmetry.map(|s| format!("{s:.3}")).unwrap_or_else(|| "-".into()),
                );
            }
            for p in &m.pairs {
                println!("pair {}/{}: overlap {:.3} mirrored, {:.3} unmirrored", p.a, p.b, p.mirrored_iou, p.same_iou);
            }
            if !m.ignored.is_empty() {
                println!("ignored: {}", m.ignored.join(", "));
            }
            for w in &m.warnings {
                println!("WARN: {w}");
            }
        }
        "outline" => {
            let names: Vec<String> = match &view {
                Some(v) => vec![v.clone()],
                None => refs.views.iter().filter(|v| v.axes().is_some()).map(|v| v.name.clone()).collect(),
            };
            let outlines: Vec<_> = names.iter().map(|n| refs.outline(n, tol).unwrap_or_else(|e| fail(2, &e))).collect();
            if as_json {
                return json(&outlines);
            }
            for o in &outlines {
                let pts: Vec<String> = o.points.iter().map(|p| format!("({}, {})", p[0], p[1])).collect();
                println!("# {}: {} points in ({}, {})", o.view, o.points.len(), o.axes[0], o.axes[1]);
                println!("_{} = [{}]", o.view, pts.join(", "));
            }
        }
        "hull" => {
            let script = refs.hull_script(tol).unwrap_or_else(|e| fail(2, &e));
            match &out {
                Some(p) => std::fs::write(p, &script).unwrap_or_else(|e| fail(2, &format!("cannot write {}: {e}", p.display()))),
                None => print!("{script}"),
            }
        }
        _ => {
            let src = if positional[2] == "-" {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s).unwrap_or_else(|e| fail(2, &format!("cannot read stdin: {e}")));
                s
            } else {
                std::fs::read_to_string(&positional[2]).unwrap_or_else(|e| fail(2, &format!("cannot read {}: {e}", positional[2])))
            };
            let mut scene = Scene::new();
            scene.strict_manifold = strict;
            if let Err(e) = eval_script(&mut scene, Dialect::Pipe, src.strip_prefix('\u{feff}').unwrap_or(&src)) {
                fail(1, &e);
            }
            let names = scene.part_names();
            let meshes: Vec<&PolyMesh> = names.iter().map(|n| scene.get_part(n).expect("named part").as_ref()).collect();
            if meshes.is_empty() {
                fail(1, "the script produced no named parts");
            }
            let c = refs.compare(&meshes, out.as_deref()).unwrap_or_else(|e| fail(2, &e));
            if as_json {
                json(&c);
            } else {
                println!("{:<8} {:>6} {:>8} {:>10} {:>8} {:>7}", "view", "IoU", "ref w/h", "model w/h", "missing", "extra");
                for v in &c.views {
                    println!(
                        "{:<8} {:>6.3} {:>8.3} {:>10.3} {:>7.1}% {:>6.1}%",
                        v.name,
                        v.iou,
                        v.ref_aspect,
                        v.model_aspect,
                        v.missing * 100.0,
                        v.extra * 100.0
                    );
                    for b in &v.missing_at {
                        println!("    missing {}", fmt_blob(b));
                    }
                    for b in &v.extra_at {
                        println!("    extra   {}", fmt_blob(b));
                    }
                    if let Some(h) = &v.hint {
                        println!("    HINT: {h}");
                    }
                }
                println!("mean IoU {:.3}, worst {:.3}", c.mean_iou, c.min_iou);
                println!("size, longest side = {}: reference {}", refs.longest, fmt_size(c.reference_size));
                println!("{:>width$} {}", "model", fmt_size(c.model_size_scaled.map(Some)), width = format!("size, longest side = {}: reference", refs.longest).len());
                if let Some(s) = &c.sheet {
                    println!("sheet: {s}");
                }
            }
            if min_iou.is_some_and(|m| c.min_iou < m) {
                process::exit(1);
            }
        }
    }
}

/// Pretty JSON for any serializable report.
mod erased {
    pub trait Json {
        fn to_json(&self) -> String;
    }
    impl<T: serde::Serialize> Json for T {
        fn to_json(&self) -> String {
            serde_json::to_string_pretty(self).unwrap_or_else(|e| format!("{{\"error\": \"{e}\"}}"))
        }
    }
}
