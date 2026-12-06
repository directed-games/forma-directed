//! `forma-ref`: measure a model against reference images mapped to camera views.
//!
//! Exit codes: 0 = done (and `compare` met `--min-iou`), 1 = the script failed or the model
//! scored below `--min-iou`, 2 = usage, reference-set or file error.
use forma_build::refs::{Blob, MapOverride, RefOptions, RefSet, CONVENTION};
use forma_build::regions::RegionOptions;
use forma_build::texture::BakeOptions;
use forma_core::view::png_bytes;
use forma_core::{PolyMesh, Scene};
use forma_lang::{eval_script, Dialect};
use std::io::Read;
use std::path::PathBuf;
use std::process;

const USAGE: &str = "forma-ref — map reference images to camera views and measure a model against them

USAGE:
  forma-ref measure REFS [--json]
  forma-ref outline REFS [--view NAME] [--tol F] [--json]
  forma-ref grid    REFS --out DIR [--view NAME] [--step F]
  forma-ref hull    REFS [--tol F] [--out FILE] [--json]
  forma-ref regions REFS [--view NAME] [--colours N] [--merge F] [--min F] [--outlines] [--out DIR] [--json]
  forma-ref compare REFS SCRIPT [--out DIR] [--min-iou F] [--no-strict] [--json]
  forma-ref texture REFS SCRIPT --out DIR [--size N] [--unlit] [--no-strict]

  REFS    a folder with front.png, back.png, left.png, right.png, top.png, bottom.png
          (any subset; other PNG files are ignored), or a refs.json manifest
  SCRIPT  a Forma-Pipe script, or - for stdin

COMMANDS:
  measure  proportions solved across all views, and how well the views agree: per pair of
           opposite views, and per place where one view shows the subject and the others
           leave no room for it (in model coordinates, with the views that rule it out)
  outline  each silhouette as a polygon in model coordinates, ready to paste into extrude2d
  grid     each reference picture under a grid ruled in model coordinates (DIR/<view>_grid.png),
           for reading where a step, chamfer or panel line starts and ends; red lines pass through 0
  hull     a Forma script: the intersection of the extruded top, side and front outlines,
           with openings cut through. Views at other angles (45 degrees, from above) carve it
           further: each is fitted to the solid and intersected; one that contradicts the
           others is left out with a warning. --json adds how each angled view was placed
  regions  what is inside the outlines: every area of one colour (paint, dark recesses, glass)
           with its box and centre in model coordinates, per view, in one palette shared by
           all views; then the colours two views show at different places along the axis they
           share. --outlines adds each area as a polygon for extrude2d; --out DIR writes
           DIR/<view>_regions.png, the view redrawn in its palette colours
  compare  per-view silhouette overlap of the model (IoU, 1 = identical), with the places it
           is missing or has extra material in model coordinates; --out DIR writes sheet.png
           (one row per view: reference, model, difference; red = missing, blue = extra)
  texture  paint the model from the reference images: every surface takes the picture of the
           view that faces it most squarely and really sees it. Writes DIR/model.glb (one
           texture per part), textured.png (reference beside the textured model, per view)
           turn.png (four three-quarter views) and sources.png (the same views coloured by
           where each colour came from: greens and blues are copied from a reference, warm
           colours and black are made up)

OPTIONS:
  --longest L                  model-space length of the subject's longest side (default 1)
  --threshold N                colour distance from the background that counts as subject (default 18)
  --map NAME=FILE[@YAW,PITCH]  map an image to a view; repeatable; overrides the folder
  --tol F                      outline tolerance as a share of the silhouette's longer side (default 0.004)
  --step F                     grid: model units between lines (default: 8 to 20 lines on the longer side)
  --min-iou F                  compare: exit 1 when any view scores below F
  --colours N                  regions: the most colours to split the pictures into (default 6)
  --merge F                    regions: colours closer than F (0-255 steps, brightness at 60%)
                               are one colour (default 30)
  --min F                      regions: smallest area listed, as a share of the silhouette (default 0.003)
  --size N                     texture: pixels per side for the largest part (default 2048)
  --unlit                      texture: mark materials unlit (the references carry their own lighting)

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
    let (mut as_json, mut strict, mut unlit) = (false, true, false);
    let mut bake_opts = BakeOptions::default();
    let (mut view, mut out, mut tol, mut min_iou): (Option<String>, Option<PathBuf>, f64, Option<f64>) = (None, None, 0.004, None);
    let mut step: Option<f64> = None;
    let mut region_opts = RegionOptions::default();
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
            "--unlit" => unlit = true,
            "--size" => {
                let v = value(a);
                bake_opts.size = v.parse().ok().filter(|n| (16..=8192).contains(n)).unwrap_or_else(|| usage_err(&format!("invalid --size '{v}' (16-8192)")))
            }
            "--longest" => opts.longest = Some(number(a, value(a))),
            "--threshold" => {
                let v = value(a);
                opts.threshold = Some(v.parse().unwrap_or_else(|_| usage_err(&format!("invalid --threshold '{v}' (0-255)"))))
            }
            "--map" => opts.map.push(parse_map(&value(a))),
            "--view" => view = Some(value(a).to_lowercase()),
            "--out" | "-o" => out = Some(PathBuf::from(value(a))),
            "--tol" => tol = number(a, value(a)),
            "--step" => step = Some(number(a, value(a))),
            "--min-iou" => min_iou = Some(number(a, value(a))),
            "--colours" | "--colors" => {
                let v = value(a);
                region_opts.colours = v.parse().ok().filter(|n| (1..=32).contains(n)).unwrap_or_else(|| usage_err(&format!("invalid {a} '{v}' (1-32)")))
            }
            "--merge" => region_opts.merge = number(a, value(a)),
            "--min" => region_opts.min_share = number(a, value(a)),
            "--outlines" => region_opts.outlines = true,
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
        usage_err("missing command (measure, outline, grid, hull, regions, compare or texture)");
    };
    let want = match cmd.as_str() {
        "measure" | "outline" | "grid" | "hull" | "regions" => 2,
        "compare" | "texture" => 3,
        other => usage_err(&format!("unknown command '{other}' (measure, outline, grid, hull, regions, compare or texture)")),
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
        "grid" => {
            let Some(dir) = out.as_deref() else {
                usage_err("`grid` needs --out DIR");
            };
            let names: Vec<String> = match &view {
                Some(v) => vec![v.clone()],
                None => refs.views.iter().filter(|v| v.axes().is_some()).map(|v| v.name.clone()).collect(),
            };
            std::fs::create_dir_all(dir).unwrap_or_else(|e| fail(2, &format!("cannot create {}: {e}", dir.display())));
            println!("{:<8} {:<5} {:<4} {:>7} {:>9}  file", "view", "right", "up", "step", "px/unit");
            for n in &names {
                let g = refs.grid(n, step).unwrap_or_else(|e| fail(2, &e));
                let p = dir.join(format!("{n}_grid.png"));
                std::fs::write(&p, png_bytes(&g.image)).unwrap_or_else(|e| fail(2, &format!("cannot write {}: {e}", p.display())));
                let sign = |k: f64| if k < 0.0 { "-" } else { "+" };
                println!(
                    "{:<8} {:<5} {:<4} {:>7} {:>9.1}  {}",
                    n,
                    format!("{}{}", sign(g.px_per_unit[0]), g.axes[0]),
                    format!("{}{}", sign(g.px_per_unit[1]), g.axes[1]),
                    g.step,
                    g.px_per_unit[0].abs(),
                    p.display()
                );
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
        "regions" => {
            if !(0.0..=1.0).contains(&region_opts.min_share) || region_opts.merge < 0.0 {
                usage_err("--min must be between 0 and 1, and --merge 0 or more");
            }
            region_opts.tol = tol;
            if let Some(v) = &view {
                refs.view(v).unwrap_or_else(|e| fail(2, &e));
            }
            let mut found = refs.regions(&region_opts).unwrap_or_else(|e| fail(2, &e));
            if let Some(dir) = out.as_deref() {
                std::fs::create_dir_all(dir).unwrap_or_else(|e| fail(2, &format!("cannot create {}: {e}", dir.display())));
                for (name, image) in &found.labels {
                    let p = dir.join(format!("{name}_regions.png"));
                    std::fs::write(&p, png_bytes(image)).unwrap_or_else(|e| fail(2, &format!("cannot write {}: {e}", p.display())));
                }
            }
            if let Some(v) = &view {
                found.views.retain(|r| &r.view == v);
                found.shifted.retain(|s| &s.view == v || &s.other == v);
            }
            if as_json {
                return json(&found);
            }
            let tag = |c: usize| format!("c{c} {}", found.colours[c].hex);
            println!("colours (share of the subject over all views): {}", found.colours.iter().map(|c| format!("{} {:.1}%", tag(c.id), c.share * 100.0)).collect::<Vec<_>>().join("   "));
            for v in &found.views {
                println!("{} ({}, {}): {} region(s)", v.view, v.axes[0], v.axes[1], v.regions.len());
                for (i, r) in v.regions.iter().enumerate() {
                    println!(
                        "  {:<11} {:>5.1}%  {} {}..{}  {} {}..{}  centre ({}, {})",
                        tag(r.colour),
                        r.share * 100.0,
                        v.axes[0],
                        r.lo[0],
                        r.hi[0],
                        v.axes[1],
                        r.lo[1],
                        r.hi[1],
                        r.centre[0],
                        r.centre[1]
                    );
                    if !r.outline.is_empty() {
                        let pts: Vec<String> = r.outline.iter().map(|p| format!("({}, {})", p[0], p[1])).collect();
                        println!("  _{}_c{}_{} = [{}]", v.view, r.colour, i, pts.join(", "));
                    }
                }
            }
            if !found.skipped.is_empty() {
                println!("skipped (camera not along an axis): {}", found.skipped.join(", "));
            }
            if !found.shifted.is_empty() {
                println!("same colour, different place (the area may be hidden from one of the two views; if it is not, the views disagree):");
            }
            for s in &found.shifted {
                println!(
                    "  {}: {} has it at {} {}..{}, {} at {} {}..{} ({} apart)",
                    tag(s.colour),
                    s.view,
                    s.axis,
                    s.span[0],
                    s.span[1],
                    s.other,
                    s.axis,
                    s.other_span[0],
                    s.other_span[1],
                    s.apart
                );
            }
        }
        "hull" => {
            let hull = refs.hull(tol).unwrap_or_else(|e| fail(2, &e));
            for [view, why] in &hull.skipped {
                eprintln!("WARN: view '{view}' was not used: {why}");
            }
            match &out {
                Some(p) => std::fs::write(p, &hull.script).unwrap_or_else(|e| fail(2, &format!("cannot write {}: {e}", p.display()))),
                None if as_json => json(&hull),
                None => print!("{}", hull.script),
            }
            if out.is_some() && as_json {
                json(&hull);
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
            let mut names = scene.part_names();
            // `inst(...)` copies are part of the model: each is compared and textured where it stands.
            let placed: Vec<(String, PolyMesh)> =
                scene.placed_nodes().skip(names.len()).map(|n| (n.name.to_string(), n.trs.transform_mesh(n.mesh))).collect();
            let mut meshes: Vec<&PolyMesh> = names.iter().map(|n| scene.get_part(n).expect("named part").as_ref()).collect();
            names.extend(placed.iter().map(|p| p.0.clone()));
            meshes.extend(placed.iter().map(|p| &p.1));
            if meshes.is_empty() {
                fail(1, "the script produced no named parts");
            }
            if cmd == "texture" {
                let Some(dir) = out.as_deref() else {
                    usage_err("`texture` needs --out DIR");
                };
                let parts: Vec<(&str, &PolyMesh)> = names.iter().map(String::as_str).zip(meshes.iter().copied()).collect();
                let bake = refs.bake(&parts, &bake_opts).unwrap_or_else(|e| fail(2, &e));
                let glb = bake.glb(&scene.glb_options(true), unlit).unwrap_or_else(|e| fail(2, &e));
                std::fs::create_dir_all(dir).unwrap_or_else(|e| fail(2, &format!("cannot create {}: {e}", dir.display())));
                let write = |name: &str, bytes: &[u8]| {
                    let p = dir.join(name);
                    std::fs::write(&p, bytes).unwrap_or_else(|e| fail(2, &format!("cannot write {}: {e}", p.display())));
                    p.display().to_string()
                };
                let model = write("model.glb", &glb);
                let sheet = write("textured.png", &png_bytes(&bake.sheet(&refs)));
                let shots = [-36.0, 36.0, 144.0, 216.0].map(|yaw| bake.render(yaw, 27.0, 700, [222, 222, 222]));
                let (tw, th) = (700usize, shots.iter().map(|s| s.h as usize).max().unwrap_or(1));
                let mut turn = vec![222u8; tw * 2 * th * 2 * 3];
                for (i, s) in shots.iter().enumerate() {
                    let (ox, oy) = ((i % 2) * tw, (i / 2) * th);
                    for y in 0..s.h as usize {
                        let dst = ((oy + y) * tw * 2 + ox) * 3;
                        turn[dst..dst + tw * 3].copy_from_slice(&s.rgb[y * tw * 3..(y + 1) * tw * 3]);
                    }
                }
                let turn = write("turn.png", &png_bytes(&forma_core::view::ViewImage { w: (tw * 2) as u32, h: (th * 2) as u32, rgb: turn }));
                let shots = [-36.0, 36.0, 144.0, 216.0].map(|yaw| bake.render_sources(yaw, 27.0, 700));
                let mut map = vec![255u8; tw * 2 * th * 2 * 3];
                for (i, s) in shots.iter().enumerate() {
                    let (ox, oy) = ((i % 2) * tw, (i / 2) * th);
                    for y in 0..s.h as usize {
                        let dst = ((oy + y) * tw * 2 + ox) * 3;
                        map[dst..dst + tw * 3].copy_from_slice(&s.rgb[y * tw * 3..(y + 1) * tw * 3]);
                    }
                }
                let map = write("sources.png", &png_bytes(&forma_core::view::ViewImage { w: (tw * 2) as u32, h: (th * 2) as u32, rgb: map }));
                println!("{:<12} {:>9} {:>10}", "part", "texture", "from refs");
                for p in &bake.parts {
                    println!("{:<12} {:>9} {:>9.1}%", p.name, format!("{0}x{0}", p.texture.w), p.seen * 100.0);
                }
                println!("surface coloured straight from a reference: {:.1}% (the rest is filled from neighbours or the material colour)", bake.seen * 100.0);
                println!("by view: {}", bake.by_view.iter().map(|(n, s)| format!("{n} {:.0}%", s * 100.0)).collect::<Vec<_>>().join(", "));
                println!("sources: {}", bake.sources.iter().map(|(n, s)| format!("{n} {:.1}%", s * 100.0)).collect::<Vec<_>>().join(", "));
                println!("map:   {map}");
                println!("model: {model}
sheet: {sheet}
turn:  {turn}");
                return;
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
