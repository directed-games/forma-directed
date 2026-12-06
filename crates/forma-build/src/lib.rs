//! `forma-build`: an opt-in production asset build + QA gate for Forma.
//!
//! A JSON manifest lists assets (Forma scripts). For each asset the builder evaluates the script,
//! exports a multi-node GLB (or `.blend`), renders a preview PNG, runs deterministic QA checks and
//! writes `<name>.qa.json`. A build summary goes to `build-report.json`. Unchanged assets are skipped
//! (content hash of the script, its settings and the Forma version).
//!
//! QA checks (each `pass` / `warn` / `fail`):
//! - `eval`: script evaluates (and passes `--strict` when strict).
//! - `manifold` (per part): watertight, no non-manifold or boundary edges, finite vertices.
//! - `degenerate` (per part): zero-area faces (warn).
//! - `floating`: shells (connected pieces, so a lone rivet inside a `rivets` part counts) not
//!   connected through contacts to anything resting on the asset's ground plane (warn).
//! - `coincident`: same-facing coplanar faces shared by two parts, i.e. z-fighting (fail). Downward
//!   faces lying on the ground plane are ignored.
//! - `tris`, `materials`, `size`, `grounded`: optional budgets from the manifest.
//!
//! The crate also holds [`refs`] and the `forma-ref` binary: reference images mapped to camera
//! views, for measuring a subject and scoring a model against it.
pub mod mask;
pub mod png;
pub mod qa;
pub mod refs;
pub mod regions;
pub mod texture;

use forma_core::{ExportSettings, Pivot, PolyMesh, Scene, Unit};
use forma_lang::{eval_script, Dialect};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const REPORT_SCHEMA: &str = "forma-build/qa@1";

/// Per-asset settings. Every field is optional; an asset's own value wins over `defaults`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
    /// Export pivot default: `origin`, `center` or `base`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<String>,
    /// Export auto-smooth default angle in degrees (0 = off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smooth: Option<f64>,
    /// Output format: `glb` (default) or `blend` (needs Blender).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_size: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tris: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_materials: Option<usize>,
    /// Maximum bounding-box size per axis, in model units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<[f64; 3]>,
    /// Require the asset's lowest point to sit on Z = 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grounded: Option<bool>,
    /// Parts allowed to float (lamps, particles, hanging signs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_floating: Option<Vec<String>>,
    /// Gap (model units) below which two parts count as touching. Default: 1e-4 of the asset diagonal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_tol: Option<f64>,
}

const CONFIG_KEYS: &[&str] = &[
    "dialect", "unit", "strict", "pivot", "smooth", "format", "preview", "preview_size", "preview_view",
    "max_tris", "max_materials", "max_size", "grounded", "allow_floating", "contact_tol",
];

impl AssetConfig {
    /// `self` with unset fields taken from `base`.
    pub fn or(&self, base: &AssetConfig) -> AssetConfig {
        AssetConfig {
            dialect: self.dialect.clone().or_else(|| base.dialect.clone()),
            unit: self.unit.clone().or_else(|| base.unit.clone()),
            strict: self.strict.or(base.strict),
            pivot: self.pivot.clone().or_else(|| base.pivot.clone()),
            smooth: self.smooth.or(base.smooth),
            format: self.format.clone().or_else(|| base.format.clone()),
            preview: self.preview.or(base.preview),
            preview_size: self.preview_size.or(base.preview_size),
            preview_view: self.preview_view.clone().or_else(|| base.preview_view.clone()),
            max_tris: self.max_tris.or(base.max_tris),
            max_materials: self.max_materials.or(base.max_materials),
            max_size: self.max_size.or(base.max_size),
            grounded: self.grounded.or(base.grounded),
            allow_floating: self.allow_floating.clone().or_else(|| base.allow_floating.clone()),
            contact_tol: self.contact_tol.or(base.contact_tol),
        }
    }
}

/// One resolved asset to build.
#[derive(Debug, Clone)]
pub struct Asset {
    pub name: String,
    pub src: PathBuf,
    /// `src` relative to the manifest directory, for reports.
    pub src_label: String,
    pub config: AssetConfig,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub root: PathBuf,
    pub out_dir: PathBuf,
    pub assets: Vec<Asset>,
}

fn check_keys(v: &serde_json::Value, allowed: &[&str], ctx: &str) -> Result<(), String> {
    let obj = v.as_object().ok_or(format!("{ctx}: expected a JSON object"))?;
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("{ctx}: unknown key '{k}' (allowed: {})", allowed.join(", ")));
        }
    }
    Ok(())
}

/// Match `name` against a pattern with `*` wildcards.
fn wildcard(pat: &str, name: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == name;
    }
    let mut rest = name;
    for (i, p) in parts.iter().enumerate() {
        if i == 0 {
            if !rest.starts_with(p) {
                return false;
            }
            rest = &rest[p.len()..];
        } else if i == parts.len() - 1 {
            return rest.ends_with(p) && rest.len() >= p.len();
        } else if let Some(pos) = rest.find(p) {
            rest = &rest[pos + p.len()..];
        } else {
            return false;
        }
    }
    true
}

impl Manifest {
    /// Load a manifest file. Paths inside it are relative to the manifest's directory.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read manifest '{}': {e}", path.display()))?;
        let root = path.parent().map(Path::to_path_buf).unwrap_or_default();
        Self::parse(text.trim_start_matches('\u{feff}'), &root)
    }

    pub fn parse(text: &str, root: &Path) -> Result<Self, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("manifest is not valid JSON: {e}"))?;
        check_keys(&v, &["out_dir", "defaults", "assets"], "manifest")?;
        let defaults = match v.get("defaults") {
            Some(d) => {
                check_keys(d, CONFIG_KEYS, "defaults")?;
                serde_json::from_value::<AssetConfig>(d.clone()).map_err(|e| format!("defaults: {e}"))?
            }
            None => AssetConfig::default(),
        };
        let out_dir = root.join(v.get("out_dir").and_then(|o| o.as_str()).unwrap_or("build"));
        let list = v.get("assets").and_then(|a| a.as_array()).ok_or("manifest: `assets` must be a list")?;
        let mut entry_keys: Vec<&str> = vec!["name", "src"];
        entry_keys.extend_from_slice(CONFIG_KEYS);
        let mut assets = Vec::new();
        for (i, e) in list.iter().enumerate() {
            let ctx = format!("assets[{i}]");
            check_keys(e, &entry_keys, &ctx)?;
            let src = e.get("src").and_then(|s| s.as_str()).ok_or(format!("{ctx}: missing `src`"))?;
            let mut cfg_v = e.clone();
            if let Some(o) = cfg_v.as_object_mut() {
                o.remove("name");
                o.remove("src");
            }
            let own: AssetConfig = serde_json::from_value(cfg_v).map_err(|e| format!("{ctx}: {e}"))?;
            let config = own.or(&defaults);
            validate_config(&config, &ctx)?;
            let explicit_name = e.get("name").and_then(|n| n.as_str());
            for src_path in expand_src(root, src, &ctx)? {
                let stem = src_path.file_stem().and_then(|s| s.to_str()).unwrap_or("asset");
                let stem = stem.strip_suffix(".forma").unwrap_or(stem).to_string();
                let name = match explicit_name {
                    Some(n) if !src.contains('*') => n.to_string(),
                    Some(n) => format!("{n}{stem}"), // `name` acts as a prefix for wildcard sources
                    None => stem,
                };
                let src_label = path_str(src_path.strip_prefix(root).unwrap_or(&src_path));
                assets.push(Asset { name, src: src_path, src_label, config: config.clone() });
            }
        }
        let mut seen = BTreeSet::new();
        for a in &assets {
            if !a.name.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) || a.name.is_empty() {
                return Err(format!("asset name '{}' must use only letters, digits, '_', '-' or '.'", a.name));
            }
            if !seen.insert(a.name.clone()) {
                return Err(format!("duplicate asset name '{}'", a.name));
            }
        }
        Ok(Manifest { root: root.to_path_buf(), out_dir, assets })
    }
}

fn expand_src(root: &Path, src: &str, ctx: &str) -> Result<Vec<PathBuf>, String> {
    let full = root.join(src);
    let file_pat = full.file_name().and_then(|f| f.to_str()).unwrap_or_default().to_string();
    if !file_pat.contains('*') {
        if full.parent().is_some_and(|p| p.to_string_lossy().contains('*')) {
            return Err(format!("{ctx}: wildcards are only supported in the file name ('{src}')"));
        }
        return Ok(vec![full]);
    }
    let dir = full.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut out: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{ctx}: cannot list '{}': {e}", dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.file_name().and_then(|f| f.to_str()).is_some_and(|f| wildcard(&file_pat, f)))
        .collect();
    out.sort();
    if out.is_empty() {
        return Err(format!("{ctx}: '{src}' matched no files"));
    }
    Ok(out)
}

fn validate_config(c: &AssetConfig, ctx: &str) -> Result<(), String> {
    if let Some(d) = &c.dialect {
        Dialect::parse_name(d).map_err(|e| format!("{ctx}: {e}"))?;
    }
    if let Some(u) = &c.unit {
        Unit::parse(u).map_err(|e| format!("{ctx}: {e}"))?;
    }
    if let Some(p) = &c.pivot {
        Pivot::parse(p).map_err(|e| format!("{ctx}: {e}"))?;
    }
    if let Some(s) = c.smooth {
        if !(s.is_finite() && s >= 0.0) {
            return Err(format!("{ctx}: smooth must be an angle >= 0"));
        }
    }
    if let Some(f) = &c.format {
        if f != "glb" && f != "blend" {
            return Err(format!("{ctx}: format must be \"glb\" or \"blend\""));
        }
    }
    if let Some(t) = c.contact_tol {
        if !(t.is_finite() && t >= 0.0) {
            return Err(format!("{ctx}: contact_tol must be >= 0"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub detail: String,
}

fn check(id: &str, status: Status, part: Option<&str>, detail: impl Into<String>) -> Check {
    Check { id: id.into(), status, part: part.map(str::to_string), detail: detail.into() }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub parts: usize,
    /// Connected shells across all parts.
    pub shells: usize,
    pub tris: usize,
    pub materials: usize,
    pub unit: String,
    /// Bounding-box size in model units.
    pub size: [f64; 3],
    pub file_bytes: usize,
}

/// Output file names, relative to the directory holding the report (so `build/` can be moved).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Outputs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    pub report: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetReport {
    pub schema: String,
    pub asset: String,
    pub src: String,
    pub verdict: Status,
    pub forma_version: String,
    pub input_hash: String,
    #[serde(default)]
    pub cached: bool,
    pub elapsed_ms: f64,
    pub outputs: Outputs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Stats>,
    pub checks: Vec<Check>,
}

impl AssetReport {
    pub fn count(&self, s: Status) -> usize {
        self.checks.iter().filter(|c| c.status == s).count()
    }
}

#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    /// Override the manifest's `out_dir`.
    pub out_dir: Option<PathBuf>,
    /// Only build these asset names (empty = all).
    pub only: Vec<String>,
    /// Force previews off (`--no-preview`).
    pub no_preview: bool,
    /// Rebuild even when the inputs are unchanged.
    pub force: bool,
    /// Worker threads (0 = available parallelism).
    pub jobs: usize,
}

/// FNV-1a 64-bit: stable across runs and Rust versions (unlike `DefaultHasher`).
fn fnv1a(chunks: &[&[u8]]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for c in chunks {
        for &b in *c {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Path with forward slashes, for reports and messages.
pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Build one asset into `out_dir`, reusing a previous report when nothing changed.
pub fn build_asset(asset: &Asset, out_dir: &Path, opts: &BuildOptions) -> AssetReport {
    let t0 = Instant::now();
    let cfg = &asset.config;
    let format = cfg.format.clone().unwrap_or_else(|| "glb".into());
    let preview = cfg.preview.unwrap_or(true) && !opts.no_preview;
    let model_path = out_dir.join(format!("{}.{format}", asset.name));
    let preview_path = out_dir.join(format!("{}.png", asset.name));
    let report_path = out_dir.join(format!("{}.qa.json", asset.name));

    let mut report = AssetReport {
        schema: REPORT_SCHEMA.into(),
        asset: asset.name.clone(),
        src: asset.src_label.clone(),
        verdict: Status::Fail,
        forma_version: env!("CARGO_PKG_VERSION").into(),
        input_hash: String::new(),
        cached: false,
        elapsed_ms: 0.0,
        outputs: Outputs { model: None, preview: None, report: format!("{}.qa.json", asset.name) },
        stats: None,
        checks: Vec::new(),
    };
    let finish = |mut r: AssetReport, t0: Instant| -> AssetReport {
        r.verdict = r.checks.iter().map(|c| c.status).max().unwrap_or(Status::Pass);
        r.elapsed_ms = (t0.elapsed().as_secs_f64() * 1e4).round() / 10.0;
        if let Ok(json) = serde_json::to_string_pretty(&r) {
            let _ = std::fs::write(&report_path, format!("{json}\n"));
        }
        r
    };

    if let Err(e) = std::fs::create_dir_all(out_dir) {
        report.checks.push(check("output", Status::Fail, None, format!("cannot create '{}': {e}", out_dir.display())));
        return finish(report, t0);
    }
    let src = match std::fs::read(&asset.src) {
        Ok(b) => b,
        Err(e) => {
            report.checks.push(check("eval", Status::Fail, None, format!("cannot read '{}': {e}", asset.src.display())));
            return finish(report, t0);
        }
    };
    let cfg_json = serde_json::to_string(cfg).unwrap_or_default();
    report.input_hash = fnv1a(&[env!("CARGO_PKG_VERSION").as_bytes(), &src, cfg_json.as_bytes(), &[preview as u8]]);

    // Incremental: reuse the previous report when inputs and outputs are unchanged.
    if !opts.force {
        if let Some(prev) = std::fs::read(&report_path).ok().and_then(|b| serde_json::from_slice::<AssetReport>(&b).ok()) {
            let outputs_exist = prev.outputs.model.as_ref().is_none_or(|m| out_dir.join(m).exists())
                && prev.outputs.preview.as_ref().is_none_or(|p| out_dir.join(p).exists());
            if prev.input_hash == report.input_hash && prev.schema == REPORT_SCHEMA && outputs_exist {
                return AssetReport { cached: true, ..prev };
            }
        }
    }

    let text = match String::from_utf8(src) {
        Ok(t) => t,
        Err(_) => {
            report.checks.push(check("eval", Status::Fail, None, "script is not valid UTF-8"));
            return finish(report, t0);
        }
    };
    // A UTF-8 BOM (common from Windows editors) is not part of the script.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);

    let mut scene = Scene::new();
    scene.strict_manifold = cfg.strict.unwrap_or(true);
    if let Some(u) = &cfg.unit {
        scene.unit = Unit::parse(u).unwrap_or_default();
    }
    scene.export_settings = ExportSettings {
        pivot: cfg.pivot.as_deref().map(|p| Pivot::parse(p).unwrap_or_default()).unwrap_or_default(),
        smooth_deg: cfg.smooth.filter(|s| *s > 0.0),
    };
    let dialect = cfg.dialect.as_deref().map(|d| Dialect::parse_name(d).unwrap_or(Dialect::Pipe)).unwrap_or(Dialect::Pipe);

    match eval_script(&mut scene, dialect, text) {
        Ok(obs) if obs.ok => report.checks.push(check("eval", Status::Pass, None, format!("{:.1} ms", obs.elapsed_ms))),
        Ok(obs) => {
            let why = if obs.warnings.is_empty() { "strict invariant check failed".to_string() } else { obs.warnings.join("; ") };
            report.checks.push(check("eval", Status::Fail, None, why));
            return finish(report, t0);
        }
        Err(e) => {
            report.checks.push(check("eval", Status::Fail, None, e));
            return finish(report, t0);
        }
    }

    let names = scene.part_names();
    if names.is_empty() {
        report.checks.push(check("eval", Status::Fail, None, "script produced no named parts"));
        return finish(report, t0);
    }
    let meshes: Vec<&PolyMesh> = names.iter().map(|n| scene.get_part(n).expect("named part").as_ref()).collect();
    let obs = scene.observe(0.0, None);
    report.checks.extend(part_checks(&obs.parts));
    let stats = asset_stats(&scene, &obs.parts, &meshes);
    report.checks.extend(assembly_checks(&names, &meshes, cfg, &stats));
    report.checks.extend(budget_checks(cfg, &stats, &meshes));

    // Outputs are written even when QA fails, so the failure can be inspected.
    match scene.export_scene_path(&model_path) {
        Ok(bytes) => {
            report.outputs.model = Some(format!("{}.{format}", asset.name));
            report.stats = Some(Stats { file_bytes: bytes, ..stats });
        }
        Err(e) => {
            report.stats = Some(stats);
            report.checks.push(check("export", Status::Fail, None, e.to_string()));
        }
    }
    if preview {
        let size = cfg.preview_size.unwrap_or(768);
        let view = cfg.preview_view.clone().unwrap_or_else(|| "quad".into());
        match scene.render_preview_scene_view(&preview_path, size, &view) {
            Ok(()) => report.outputs.preview = Some(format!("{}.png", asset.name)),
            Err(e) => report.checks.push(check("preview", Status::Warn, None, e.to_string())),
        }
    } else {
        let _ = std::fs::remove_file(&preview_path);
    }
    finish(report, t0)
}

fn part_checks(parts: &std::collections::BTreeMap<String, forma_core::MeshInvariants>) -> Vec<Check> {
    let mut out = Vec::new();
    for (name, inv) in parts {
        let mut issues = Vec::new();
        if !inv.watertight {
            issues.push("not watertight".to_string());
        }
        if inv.non_manifold_edges > 0 {
            issues.push(format!("{} non-manifold edges", inv.non_manifold_edges));
        }
        if inv.boundary_edges > 0 {
            issues.push(format!("{} open boundary edges", inv.boundary_edges));
        }
        if inv.nan_verts > 0 {
            issues.push(format!("{} non-finite vertices", inv.nan_verts));
        }
        if issues.is_empty() {
            out.push(check("manifold", Status::Pass, Some(name), "watertight, 0 non-manifold edges"));
        } else {
            out.push(check("manifold", Status::Fail, Some(name), issues.join(", ")));
        }
        if inv.degenerate_faces > 0 {
            out.push(check("degenerate", Status::Warn, Some(name), format!("{} zero-area faces", inv.degenerate_faces)));
        }
    }
    out
}

fn asset_stats(
    scene: &Scene,
    parts: &std::collections::BTreeMap<String, forma_core::MeshInvariants>,
    meshes: &[&PolyMesh],
) -> Stats {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for inv in parts.values() {
        for i in 0..3 {
            lo[i] = lo[i].min(inv.bbox_min[i]);
            hi[i] = hi[i].max(inv.bbox_max[i]);
        }
    }
    let mats: BTreeSet<String> =
        meshes.iter().flat_map(|m| m.materials.iter().map(|mat| format!("{mat:?}"))).collect();
    Stats {
        parts: parts.len(),
        shells: parts.values().map(|i| i.components).sum(),
        tris: parts.values().map(|i| i.tris).sum(),
        materials: mats.len(),
        unit: scene.unit.symbol().into(),
        size: [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]],
        file_bytes: 0,
    }
}

fn assembly_checks(names: &[String], meshes: &[&PolyMesh], cfg: &AssetConfig, stats: &Stats) -> Vec<Check> {
    let mut out = Vec::new();
    let diag = (stats.size[0].powi(2) + stats.size[1].powi(2) + stats.size[2].powi(2)).sqrt().max(1e-12);
    let tol = cfg.contact_tol.unwrap_or(1e-4 * diag);
    let bbs: Vec<_> = meshes.iter().map(|m| m.aabb()).collect();
    let ground_z = bbs.iter().map(|b| b.min.z).fold(f64::INFINITY, f64::min);

    // Floating: contact graph over shells, so a stray piece inside a multi-shell part is caught too.
    let mut shells: Vec<(usize, PolyMesh)> = Vec::new();
    for (pi, m) in meshes.iter().enumerate() {
        let split = qa::split_shells(m);
        if split.len() <= 1 {
            shells.push((pi, (*m).clone()));
        } else {
            shells.extend(split.into_iter().map(|s| (pi, s)));
        }
    }
    if shells.len() > 1 {
        let sbbs: Vec<_> = shells.iter().map(|(_, s)| s.aabb()).collect();
        let mut contact: Vec<Vec<usize>> = vec![Vec::new(); shells.len()];
        for i in 0..shells.len() {
            for j in (i + 1)..shells.len() {
                if !sbbs[i].overlaps(&sbbs[j], tol) {
                    continue;
                }
                let c = forma_core::spatial::clearance(&shells[i].1, &shells[j].1);
                if c.intersecting || c.min_distance <= tol {
                    contact[i].push(j);
                    contact[j].push(i);
                }
            }
        }
        let min_z: Vec<f64> = sbbs.iter().map(|b| b.min.z).collect();
        let allowed: BTreeSet<&str> = cfg.allow_floating.iter().flatten().map(String::as_str).collect();
        let mut per_part: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
        for si in qa::floating_parts(&min_z, &contact, tol) {
            *per_part.entry(shells[si].0).or_default() += 1;
        }
        let total_shells = |pi: usize| shells.iter().filter(|(p, _)| *p == pi).count();
        let floating: Vec<String> = per_part
            .into_iter()
            .filter(|(pi, _)| !allowed.contains(names[*pi].as_str()))
            .map(|(pi, k)| {
                let n = total_shells(pi);
                if n > 1 { format!("{} ({k} of {n} shells)", names[pi]) } else { names[pi].clone() }
            })
            .collect();
        if floating.is_empty() {
            out.push(check("floating", Status::Pass, None, "every piece connects to the ground through contacts"));
        } else {
            out.push(check(
                "floating",
                Status::Warn,
                None,
                format!(
                    "not touching the rest of the asset (gap > {tol:.2e}): {} (move into contact or list the part in allow_floating)",
                    floating.join(", ")
                ),
            ));
        }
    }

    // Coincident same-facing faces between parts (z-fighting).
    if meshes.len() > 1 {
        let mut zfight = Vec::new();
        for i in 0..meshes.len() {
            for j in (i + 1)..meshes.len() {
                if !bbs[i].overlaps(&bbs[j], tol) {
                    continue;
                }
                let (area, at) = qa::coincident_area(meshes[i], meshes[j], tol.max(1e-9 * diag), Some(ground_z));
                // Ignore slivers below (diag * 1e-3)^2: numerical noise along shared edges.
                if area > (diag * 1e-3).powi(2) {
                    let at = at.map(|p| format!(" near ({:.4}, {:.4}, {:.4})", p.x, p.y, p.z)).unwrap_or_default();
                    zfight.push(check(
                        "coincident",
                        Status::Fail,
                        Some(&format!("{}+{}", names[i], names[j])),
                        format!("{area:.3e} sq units of same-facing coplanar faces{at} (z-fighting): inset, offset or union them"),
                    ));
                }
            }
        }
        if zfight.is_empty() {
            out.push(check("coincident", Status::Pass, None, "no coplanar same-facing faces between parts"));
        }
        out.extend(zfight);
    }
    out
}

fn budget_checks(cfg: &AssetConfig, stats: &Stats, meshes: &[&PolyMesh]) -> Vec<Check> {
    let mut out = Vec::new();
    if let Some(max) = cfg.max_tris {
        let st = if stats.tris <= max { Status::Pass } else { Status::Fail };
        out.push(check("tris", st, None, format!("{} / {max} triangles", stats.tris)));
    }
    if let Some(max) = cfg.max_materials {
        let st = if stats.materials <= max { Status::Pass } else { Status::Fail };
        out.push(check("materials", st, None, format!("{} / {max} materials", stats.materials)));
    }
    if let Some(max) = cfg.max_size {
        let over: Vec<String> = (0..3)
            .filter(|&i| stats.size[i] > max[i] * (1.0 + 1e-9))
            .map(|i| format!("{}={:.4} > {}", ["x", "y", "z"][i], stats.size[i], max[i]))
            .collect();
        let st = if over.is_empty() { Status::Pass } else { Status::Fail };
        let detail = if over.is_empty() {
            format!("size {:.4} x {:.4} x {:.4} {}", stats.size[0], stats.size[1], stats.size[2], stats.unit)
        } else {
            over.join(", ")
        };
        out.push(check("size", st, None, detail));
    }
    if cfg.grounded == Some(true) {
        let min_z = meshes.iter().map(|m| m.aabb().min.z).fold(f64::INFINITY, f64::min);
        let tol = 1e-6 * stats.size.iter().cloned().fold(1.0, f64::max);
        let st = if min_z.abs() <= tol { Status::Pass } else { Status::Fail };
        out.push(check("grounded", st, None, format!("lowest point z = {min_z:.6} {}", stats.unit)));
    }
    out
}

/// Build every asset in the manifest (in parallel); reports come back in manifest order.
pub fn build_all(manifest: &Manifest, opts: &BuildOptions) -> Result<Vec<AssetReport>, String> {
    let out_dir = opts.out_dir.clone().unwrap_or_else(|| manifest.out_dir.clone());
    let assets: Vec<&Asset> = if opts.only.is_empty() {
        manifest.assets.iter().collect()
    } else {
        for o in &opts.only {
            if !manifest.assets.iter().any(|a| &a.name == o) {
                return Err(format!("--only: no asset named '{o}'"));
            }
        }
        manifest.assets.iter().filter(|a| opts.only.contains(&a.name)).collect()
    };
    let jobs = if opts.jobs == 0 {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
    } else {
        opts.jobs
    }
    .clamp(1, assets.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Option<AssetReport>>> = std::sync::Mutex::new(vec![None; assets.len()]);
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= assets.len() {
                    break;
                }
                let r = build_asset(assets[i], &out_dir, opts);
                results.lock().expect("no worker panics while holding the lock")[i] = Some(r);
            });
        }
    });
    let reports: Vec<AssetReport> =
        results.into_inner().expect("no worker panics while holding the lock").into_iter().flatten().collect();
    let summary = serde_json::json!({
        "schema": "forma-build/summary@1",
        "forma_version": env!("CARGO_PKG_VERSION"),
        "pass": reports.iter().filter(|r| r.verdict == Status::Pass).count(),
        "warn": reports.iter().filter(|r| r.verdict == Status::Warn).count(),
        "fail": reports.iter().filter(|r| r.verdict == Status::Fail).count(),
        "assets": reports.iter().map(|r| serde_json::json!({
            "asset": r.asset, "verdict": r.verdict, "cached": r.cached, "report": r.outputs.report,
        })).collect::<Vec<_>>(),
    });
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create '{}': {e}", out_dir.display()))?;
    let summary_json = serde_json::to_string_pretty(&summary).map_err(|e| format!("cannot encode build-report.json: {e}"))?;
    std::fs::write(out_dir.join("build-report.json"), format!("{summary_json}\n"))
        .map_err(|e| format!("cannot write build-report.json: {e}"))?;
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matches_file_names() {
        assert!(wildcard("*.forma", "crate.forma"));
        assert!(wildcard("prop_*.forma", "prop_lamp.forma"));
        assert!(!wildcard("prop_*.forma", "crate.forma"));
        assert!(wildcard("a*b*c", "a-x-b-y-c"));
        assert!(!wildcard("*.forma", "crate.forma.bak"));
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(fnv1a(&[b"abc"]), fnv1a(&[b"abc"]));
        assert_ne!(fnv1a(&[b"ab", b"c"]), fnv1a(&[b"a", b"bc"]));
    }
}
