//! What is inside the outlines of a reference set: colour regions in model coordinates
//! (`forma-ref regions`) and the places where the views cannot all be right (`forma-ref measure`).
use forma_build::refs::{RefOptions, RefSet};
use forma_build::regions::{Region, RegionOptions, Regions};
use forma_core::view::{png_bytes, ViewImage};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("forma_regions_{tag}_{}", std::process::id()));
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

type Rgb = [u8; 3];
const GREY: Rgb = [150, 150, 150];
const RED: Rgb = [190, 60, 50];
const DARK: Rgb = [45, 45, 50];
const WHITE: Rgb = [255, 255, 255];
/// Pixels per model unit in the drawn references, and the white border around the subject.
const PX: usize = 40;
const BORDER: usize = 20;

/// A reference picture: a `w` x `h` (model units) subject on white, painted by `colour(u, v)` with
/// `u`, `v` in 0..1 from the picture's left and top. White is background.
fn draw(dir: &Path, name: &str, w: f64, h: f64, colour: impl Fn(f64, f64) -> Rgb) {
    let (sw, sh) = ((w * PX as f64) as usize, (h * PX as f64) as usize);
    let (cw, ch) = (sw + 2 * BORDER, sh + 2 * BORDER);
    let mut rgb = vec![255u8; cw * ch * 3];
    for y in 0..sh {
        for x in 0..sw {
            let o = ((y + BORDER) * cw + x + BORDER) * 3;
            rgb[o..o + 3].copy_from_slice(&colour((x as f64 + 0.5) / sw as f64, (y as f64 + 0.5) / sh as f64));
        }
    }
    std::fs::write(dir.join(format!("{name}.png")), png_bytes(&ViewImage { w: cw as u32, h: ch as u32, rgb })).expect("test setup");
}

fn load(dir: &Path) -> RefSet {
    RefSet::load(dir, &RefOptions { longest: Some(4.0), ..Default::default() }).expect("test setup")
}

// The subject is a block 2 (x) by 4 (y) by 1 (z). In the pictures:
//   top:   x = 1 - 2u, y = 4v - 2      front: x = 2u - 1, z = 1 - v
//   left:  y = 4u - 2, z = 1 - v       back:  x = 1 - 2u, z = 1 - v

/// A red band across the block at y 1.0..1.5 as the top view shows it, and a dark panel at
/// x 0.2..0.8, y -1.5..-0.5.
fn top_painted(u: f64, v: f64) -> Rgb {
    if (0.75..0.875).contains(&v) {
        RED
    } else if (0.1..0.4).contains(&u) && (0.125..0.375).contains(&v) {
        DARK
    } else {
        GREY
    }
}

fn painted(dir: &Path, band_from_the_side: std::ops::Range<f64>) {
    draw(dir, "top", 2.0, 4.0, top_painted);
    draw(dir, "front", 2.0, 1.0, |_, _| GREY);
    draw(dir, "left", 4.0, 1.0, move |u, _| if band_from_the_side.contains(&u) { RED } else { GREY });
}

fn of_colour<'a>(found: &'a Regions, view: &str, near: Rgb) -> Vec<&'a Region> {
    let v = found.views.iter().find(|v| v.view == view).expect("view");
    v.regions.iter().filter(|r| (0..3).all(|k| (found.colours[r.colour].rgb[k] as i32 - near[k] as i32).abs() < 12)).collect()
}

fn close(a: [f64; 2], b: [f64; 2]) -> bool {
    (a[0] - b[0]).abs() < 0.03 && (a[1] - b[1]).abs() < 0.03
}

#[test]
fn areas_of_one_colour_are_located_in_model_coordinates() {
    let dir = Tmp::new("locate");
    painted(&dir.0, 0.75..0.875);
    let found = load(&dir.0).regions(&RegionOptions { outlines: true, ..Default::default() }).unwrap();
    assert_eq!(found.colours.len(), 3, "grey, red and dark: {:?}", found.colours);
    assert!(found.colours[0].share > 0.8 && (0..3).all(|k| (found.colours[0].rgb[k] as i32 - 150).abs() < 6), "{:?}", found.colours[0]);
    assert_eq!(found.views.iter().map(|v| (v.view.as_str(), v.axes)).collect::<Vec<_>>(), [("front", ['x', 'z']), ("left", ['y', 'z']), ("top", ['x', 'y'])]);

    let band = of_colour(&found, "top", RED);
    assert_eq!(band.len(), 1);
    assert!(close(band[0].lo, [-1.0, 1.0]) && close(band[0].hi, [1.0, 1.5]) && close(band[0].centre, [0.0, 1.25]), "{:?}", band[0]);
    assert!((band[0].share - 0.125).abs() < 0.005, "{}", band[0].share);
    let panel = of_colour(&found, "top", DARK);
    assert_eq!(panel.len(), 1);
    assert!(close(panel[0].lo, [0.2, -1.5]) && close(panel[0].hi, [0.8, -0.5]) && close(panel[0].centre, [0.5, -1.0]), "{:?}", panel[0]);
    // The outline is the panel as a counter-clockwise polygon, ready for extrude2d.
    let o = &panel[0].outline;
    let area: f64 = (0..o.len()).map(|i| o[i][0] * o[(i + 1) % o.len()][1] - o[(i + 1) % o.len()][0] * o[i][1]).sum::<f64>() / 2.0;
    assert_eq!(o.len(), 4, "{o:?}");
    assert!((area - 0.6).abs() < 0.01, "{area}");
    // The grey that is left is one area with the rest of the view.
    let grey = of_colour(&found, "top", GREY);
    assert_eq!(grey.len(), 2, "the band cuts the grey in two");

    // From the side the band is at the same y, over the whole height.
    let side = of_colour(&found, "left", RED);
    assert_eq!(side.len(), 1);
    assert!(close(side[0].lo, [1.0, 0.0]) && close(side[0].hi, [1.5, 1.0]), "{:?}", side[0]);
    assert!(found.shifted.is_empty(), "{:?}", found.shifted);
    assert_eq!(found.labels.len(), 3);
}

#[test]
fn a_colour_two_views_put_in_different_places_is_listed() {
    let dir = Tmp::new("shift");
    // The side view has the band at y 0.0..0.5; the top view has it at y 1.0..1.5.
    painted(&dir.0, 0.5..0.625);
    let found = load(&dir.0).regions(&RegionOptions::default()).unwrap();
    assert_eq!(found.shifted.len(), 1, "{:?}", found.shifted);
    let s = &found.shifted[0];
    assert_eq!((s.axis, s.view.as_str(), s.other.as_str()), ('y', "left", "top"));
    assert!(close(s.span, [0.0, 0.5]) && close(s.other_span, [1.0, 1.5]) && (s.apart - 1.0).abs() < 0.03, "{s:?}");
    assert!((0..3).all(|k| (found.colours[s.colour].rgb[k] as i32 - RED[k] as i32).abs() < 12));
    // Areas under the asked share are not listed, and nothing is said about them; the grey
    // around them is still found in the other view.
    let coarse = load(&dir.0).regions(&RegionOptions { min_share: 0.2, ..Default::default() }).unwrap();
    assert!(coarse.views.iter().all(|v| v.regions.iter().all(|r| r.share >= 0.2)));
    assert!(coarse.shifted.is_empty(), "{:?}", coarse.shifted);
}

#[test]
fn views_that_agree_have_no_contradiction() {
    let dir = Tmp::new("agree");
    painted(&dir.0, 0.75..0.875);
    draw(&dir.0, "back", 2.0, 1.0, |_, _| GREY);
    let refs = load(&dir.0);
    assert!(refs.contradictions().is_empty(), "{:?}", refs.contradictions());
    let m = refs.measure();
    assert!(m.warnings.is_empty() && m.contradictions.is_empty(), "{:?}", m.warnings);
}

#[test]
fn what_one_view_shows_and_its_opposite_does_not_is_located() {
    let dir = Tmp::new("opposite");
    draw(&dir.0, "top", 2.0, 4.0, |_, _| GREY);
    draw(&dir.0, "left", 4.0, 1.0, |_, _| GREY);
    // The front view has nothing at x > 0, z > 0.5 (the corner is cut off); the back view has.
    draw(&dir.0, "front", 2.0, 1.0, |u, v| if u > 0.5 && v < 0.5 { WHITE } else { GREY });
    draw(&dir.0, "back", 2.0, 1.0, |_, _| GREY);
    let refs = load(&dir.0);
    let found = refs.contradictions();
    assert_eq!(found.len(), 1, "{found:?}");
    let c = &found[0];
    assert_eq!((c.view.as_str(), c.axes, c.against.as_slice()), ("back", ['x', 'z'], ["front".to_string()].as_slice()));
    // Up to the 1% of the longest side the views may differ by.
    assert!((c.lo[0] - 0.0).abs() < 0.07 && (c.lo[1] - 0.5).abs() < 0.07 && close(c.hi, [1.0, 1.0]), "{c:?}");
    assert!(c.share > 0.18 && c.share < 0.25, "{}", c.share);
    let m = refs.measure();
    assert!(m.warnings.iter().any(|w| w.starts_with("back: shows the subject at x ") && w.ends_with("but the front view leaves no room for it")), "{:?}", m.warnings);
    assert_eq!(m.contradictions.len(), 1);
}

#[test]
fn what_two_other_views_rule_out_between_them_is_located() {
    let dir = Tmp::new("joint");
    // Top: nothing at x > 0 from y -0.4 on. Left: nothing at z > 0.5 up to y 0.4. So nothing can
    // be at x > 0, z > 0.5 for any y, yet the front view shows the subject there.
    draw(&dir.0, "top", 2.0, 4.0, |u, v| if u < 0.5 && v > 0.4 { WHITE } else { GREY });
    draw(&dir.0, "left", 4.0, 1.0, |u, v| if u < 0.6 && v < 0.5 { WHITE } else { GREY });
    draw(&dir.0, "front", 2.0, 1.0, |_, _| GREY);
    let found = load(&dir.0).contradictions();
    assert_eq!(found.len(), 1, "{found:?}");
    let c = &found[0];
    assert_eq!((c.view.as_str(), c.axes), ("front", ['x', 'z']));
    assert_eq!(c.against, ["left", "top"], "either view alone would leave room");
    assert!((c.lo[0] - 0.0).abs() < 0.07 && (c.lo[1] - 0.5).abs() < 0.07 && close(c.hi, [1.0, 1.0]), "{c:?}");
    assert!(c.describe().contains("the left and top views together leave no room for it"), "{}", c.describe());
}

#[test]
fn forma_ref_regions_prints_writes_and_checks_its_flags() {
    let dir = Tmp::new("cli");
    painted(&dir.0, 0.5..0.625);
    let bin = env!("CARGO_BIN_EXE_forma-ref");
    let run = |args: &[&str]| {
        let o = Command::new(bin).args(args).output().expect("run forma-ref");
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let refs = dir.0.to_string_lossy().into_owned();
    let out = dir.0.join("labels");
    let (code, text, err) = run(&["regions", &refs, "--longest", "4", "--outlines", "--out", &out.to_string_lossy()]);
    assert_eq!(code, 0, "{err}");
    assert!(text.starts_with("colours (share of the subject over all views): c0 #969696 "), "{text}");
    assert!(text.contains("top (x, y): 4 region(s)") && text.contains("_top_c2_3 = [(") && text.contains("same colour, different place"), "{text}");
    assert!(text.contains("left has it at y 0..0.5, top at y 1..1.5 (1 apart)"), "{text}");
    for view in ["top", "front", "left"] {
        let png = std::fs::read(out.join(format!("{view}_regions.png"))).expect("label picture");
        assert_eq!(&png[..4], [0x89, b'P', b'N', b'G']);
    }
    let (code, json, err) = run(&["regions", &refs, "--longest", "4", "--view", "left", "--json"]);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&json).expect("json");
    assert_eq!(v["views"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(v["views"][0]["view"], "left");
    assert_eq!(v["colours"].as_array().map(|a| a.len()), Some(3));
    assert_eq!(v["shifted"][0]["axis"], "y");
    assert!(v["views"][0]["regions"][0].get("outline").is_none(), "outlines only when asked for");
    for (args, message) in [
        (vec!["regions", refs.as_str(), "--colours", "0"], "invalid --colours '0' (1-32)"),
        (vec!["regions", refs.as_str(), "--min", "2"], "--min must be between 0 and 1"),
        (vec!["regions", refs.as_str(), "--view", "nose"], "no reference view 'nose'"),
        (vec!["regions"], "`regions` takes REFS"),
    ] {
        let (code, _, err) = run(&args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains(message), "{args:?}: {err}");
    }
}
