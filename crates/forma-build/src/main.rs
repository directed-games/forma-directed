//! `forma-build`: build every asset in a manifest and gate it on deterministic QA.
//!
//! Exit codes: 0 = every asset passed (warnings allowed unless `--deny-warnings`),
//! 1 = an asset failed QA or errored, 2 = usage or manifest error.
use forma_build::{build_all, path_str, BuildOptions, Manifest, Status};
use std::path::PathBuf;
use std::process;

const USAGE: &str = "forma-build — build Forma assets from a manifest and gate them on QA

USAGE:
  forma-build [MANIFEST] [--out DIR] [--only NAME[,NAME...]] [--jobs N]
              [--no-preview] [--force] [--deny-warnings] [--json]

  MANIFEST         JSON manifest (default: forma-build.json)
  --out DIR        override the manifest's out_dir
  --only NAMES     build only these assets (comma-separated)
  --jobs N         parallel workers (default: all cores)
  --no-preview     skip preview PNGs
  --force          rebuild assets whose inputs are unchanged
  --deny-warnings  treat QA warnings as failures (exit 1)
  --json           print the per-asset reports as JSON

EXIT CODES:
  0  all assets passed QA
  1  an asset failed QA or could not be built
  2  usage or manifest error

MANIFEST:
  {
    \"out_dir\": \"build\",
    \"defaults\": { \"unit\": \"m\", \"pivot\": \"base\", \"smooth\": 35, \"max_tris\": 20000 },
    \"assets\": [
      { \"src\": \"props/crate.forma\", \"max_materials\": 2 },
      { \"src\": \"props/lamp_*.forma\", \"allow_floating\": [\"bulb\"] }
    ]
  }
  Asset keys: name, src, dialect, unit, strict, pivot, smooth, format (glb|blend), preview,
  preview_size, preview_view, max_tris, max_materials, max_size [x,y,z], grounded,
  allow_floating [parts], contact_tol.";

fn usage_err(msg: &str) -> ! {
    eprintln!("ERR: {msg}. Run `forma-build --help`.");
    process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut manifest_path: Option<PathBuf> = None;
    let mut opts = BuildOptions::default();
    let mut deny_warnings = false;
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let mut value = |flag: &str| -> String {
            i += 1;
            args.get(i).cloned().unwrap_or_else(|| usage_err(&format!("{flag} requires a value")))
        };
        match a {
            "-h" | "--help" | "help" => {
                println!("{USAGE}");
                return;
            }
            "-V" | "--version" | "version" => {
                println!("forma-build {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--out" | "-o" => opts.out_dir = Some(PathBuf::from(value(a))),
            "--only" => {
                opts.only = value(a).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
            }
            "--jobs" | "-j" => {
                let v = value(a);
                opts.jobs = v.parse().ok().filter(|n| *n > 0).unwrap_or_else(|| usage_err(&format!("invalid --jobs '{v}'")))
            }
            "--no-preview" => opts.no_preview = true,
            "--force" => opts.force = true,
            "--deny-warnings" => deny_warnings = true,
            "--json" => as_json = true,
            flag if flag.starts_with('-') => usage_err(&format!("unknown flag '{flag}'")),
            path => {
                if manifest_path.is_some() {
                    usage_err("only one manifest may be given");
                }
                manifest_path = Some(PathBuf::from(path));
            }
        }
        i += 1;
    }

    let manifest_path = manifest_path.unwrap_or_else(|| PathBuf::from("forma-build.json"));
    let manifest = Manifest::load(&manifest_path).unwrap_or_else(|e| {
        eprintln!("ERR: {e}");
        process::exit(2);
    });
    let reports = build_all(&manifest, &opts).unwrap_or_else(|e| {
        eprintln!("ERR: {e}");
        process::exit(2);
    });

    if as_json {
        println!("{}", serde_json::to_string_pretty(&reports).unwrap_or_else(|e| {
            eprintln!("ERR: cannot encode the report: {e}");
            process::exit(2);
        }));
    } else {
        let width = reports.iter().map(|r| r.asset.len()).max().unwrap_or(0);
        for r in &reports {
            let stats = r
                .stats
                .as_ref()
                .map(|s| format!("{:>7} tris {:>3} parts {:>3} mats", s.tris, s.parts, s.materials))
                .unwrap_or_default();
            let tag = if r.cached { " (cached)" } else { "" };
            println!("{}  {:<width$}  {stats}  {:.0} ms{tag}", r.verdict.label(), r.asset, r.elapsed_ms);
            for c in r.checks.iter().filter(|c| c.status != Status::Pass) {
                let part = c.part.as_deref().map(|p| format!(" [{p}]")).unwrap_or_default();
                println!("      {} {}{part}: {}", c.status.label().to_lowercase(), c.id, c.detail);
            }
        }
        let count = |s: Status| reports.iter().filter(|r| r.verdict == s).count();
        let out_dir = opts.out_dir.unwrap_or(manifest.out_dir);
        println!(
            "{} pass, {} warn, {} fail -> {}",
            count(Status::Pass),
            count(Status::Warn),
            count(Status::Fail),
            path_str(&out_dir.join("build-report.json"))
        );
    }

    let failed = reports.iter().any(|r| r.verdict == Status::Fail || (deny_warnings && r.verdict == Status::Warn));
    process::exit(if failed { 1 } else { 0 });
}
