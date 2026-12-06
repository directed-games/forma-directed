//! Baking reference images onto a model as textures (`forma_build::texture`, `forma-ref texture`).
use forma_build::refs::{Align, RefOptions, RefSet};
use forma_build::texture::{Bake, BakeOptions};
use forma_core::view::{png_bytes, ViewImage};
use forma_core::{GlbOptions, PolyMesh, Scene, Unit};
use forma_lang::{eval_script, Dialect};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("forma_tex_{tag}_{}", std::process::id()));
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
const RED: Rgb = [200, 30, 30];
const GREEN: Rgb = [30, 200, 30];
const BLUE: Rgb = [30, 30, 200];
const YELLOW: Rgb = [200, 200, 30];
const MAGENTA: Rgb = [200, 30, 200];
const CYAN: Rgb = [30, 200, 200];
const WHITE: Rgb = [255, 255, 255];
/// Pixels per model unit in the drawn references, and the white border around the subject.
const PX: usize = 40;
const BORDER: usize = 20;

/// A reference picture: a `w` x `h` (model units) subject on white, painted by `colour(u, v)` with
/// `u`, `v` in 0..1 from the picture's left and top.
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

fn scene_of(src: &str) -> Scene {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, src).unwrap_or_else(|e| panic!("{e}\n{src}"));
    s
}

fn bake(refs: &RefSet, scene: &Scene) -> Bake {
    let names = scene.part_names();
    let parts: Vec<(&str, &PolyMesh)> = names.iter().map(|n| (n.as_str(), scene.get_part(n).expect("test setup").as_ref())).collect();
    refs.bake(&parts, &BakeOptions { size: 256, ..Default::default() }).expect("test setup")
}

/// Colour of the textured model seen from `yaw`/`pitch`, at `(u, v)` of the picture (0..1).
fn seen_at(b: &Bake, yaw: f64, pitch: f64, u: f64, v: f64) -> Rgb {
    let img = b.render(yaw, pitch, 160, WHITE);
    let (x, y) = ((u * img.w as f64) as usize, (v * img.h as f64) as usize);
    let o = (y * img.w as usize + x) * 3;
    [img.rgb[o], img.rgb[o + 1], img.rgb[o + 2]]
}

fn near(a: Rgb, b: Rgb) -> bool {
    (0..3).all(|k| (a[k] as i32 - b[k] as i32).abs() <= 14)
}

#[test]
fn each_face_takes_the_picture_of_the_view_that_faces_it() {
    let tmp = Tmp::new("faces");
    // box 2 x 3 x 1: front/back show 2 x 1, the sides 3 x 1, top/bottom 2 x 3.
    let views = [("front", 2.0, 1.0, RED, 0.0, 0.0), ("back", 2.0, 1.0, GREEN, 180.0, 0.0), ("left", 3.0, 1.0, BLUE, 270.0, 0.0),
                 ("right", 3.0, 1.0, YELLOW, 90.0, 0.0), ("top", 2.0, 3.0, MAGENTA, 180.0, 90.0), ("bottom", 2.0, 3.0, CYAN, 0.0, -90.0)];
    for (name, w, h, c, _, _) in views {
        draw(&tmp.0, name, w, h, |_, _| c);
    }
    let refs = RefSet::load(&tmp.0, &RefOptions::default()).unwrap();
    let scene = scene_of("a = box(2, 3, 1)\n");
    let b = bake(&refs, &scene);
    for (name, _, _, c, yaw, pitch) in views {
        let got = seen_at(&b, yaw, pitch, 0.5, 0.5);
        assert!(near(got, c), "{name}: the face shows {got:?}, its reference is {c:?}");
    }
    assert!(b.seen > 0.8, "a plain box is seen almost everywhere, got {}", b.seen);
    assert!((b.by_view.iter().map(|v| v.1).sum::<f64>() - 1.0).abs() < 1e-9);
    // Every surface texel has a source, and the sources add up to the whole surface.
    assert!((b.sources.iter().map(|v| v.1).sum::<f64>() - 1.0).abs() < 1e-9, "{:?}", b.sources);
    assert_eq!(b.sources.iter().take(6).map(|v| v.0.as_str()).collect::<Vec<_>>(), ["front", "back", "left", "right", "top", "bottom"]);
    let from_views: f64 = b.sources.iter().take(6).map(|v| v.1).sum();
    assert!((from_views - b.seen).abs() < 1e-9);
    assert_eq!(b.parts.len(), 1);
    assert_eq!(b.parts[0].texture.rgb.len(), (b.parts[0].texture.w * b.parts[0].texture.h * 3) as usize);
}

#[test]
fn a_surface_hidden_behind_another_part_does_not_take_its_picture() {
    let tmp = Tmp::new("hidden");
    // Seen from the front: a blue wall with a small red block standing well in front of its middle.
    draw(&tmp.0, "front", 4.0, 4.0, |u, v| if (u - 0.5).abs() < 0.125 && (v - 0.5).abs() < 0.125 { RED } else { BLUE });
    let refs = RefSet::load(&tmp.0, &RefOptions::default()).unwrap();
    let scene = scene_of("wall = box(4, 1, 4)\nblock = box(1, 1, 1) | move(0, -2.5, 0)\n");
    let mut b = bake(&refs, &scene);
    assert!(near(seen_at(&b, 0.0, 0.0, 0.5, 0.5), RED), "the block shows its own picture");
    assert!(near(seen_at(&b, 0.0, 0.0, 0.15, 0.15), BLUE));
    // Take the block away: the wall behind it must not carry the block's red.
    b.parts.retain(|p| p.name == "wall");
    let behind = seen_at(&b, 0.0, 0.0, 0.5, 0.5);
    assert!(near(behind, BLUE), "the wall behind the block shows {behind:?}, expected the wall's blue filled in");
}

#[test]
fn a_face_two_views_face_equally_is_one_even_blend_of_both() {
    // A 45 degree chamfer between the back (+Y) and the left (+X) side. Both views face it equally;
    // it used to be split along its diagonal, one triangle from each picture.
    let tmp = Tmp::new("chamfer");
    draw(&tmp.0, "back", 2.0, 3.0, |_, _| RED);
    draw(&tmp.0, "left", 2.0, 3.0, |_, _| BLUE);
    let refs = RefSet::load(&tmp.0, &RefOptions::default()).unwrap();
    let scene = scene_of("a = extrude2d([(0, 0), (2, 0), (2, 1), (1, 2), (0, 2)], 0, 3)
");
    let b = bake(&refs, &scene);
    // Looking straight at the chamfer it fills the middle of the picture.
    let img = b.render(225.0, 0.0, 400, WHITE);
    let at = |u: f64, v: f64| {
        let o = ((v * img.h as f64) as usize * img.w as usize + (u * img.w as f64) as usize) * 3;
        [img.rgb[o], img.rgb[o + 1], img.rgb[o + 2]]
    };
    let purple = [115, 30, 115];
    for (u, v) in [(0.5, 0.5), (0.42, 0.2), (0.58, 0.8), (0.58, 0.2), (0.42, 0.8)] {
        assert!(near(at(u, v), purple), "chamfer at ({u}, {v}) shows {:?}, expected an even mix of both pictures", at(u, v));
    }
}

#[test]
fn the_wall_around_a_nearer_parts_outline_is_not_darkened() {
    // Regression: texels beside the outline of a nearer part are visible but their reference pixel
    // is not trusted; they were classed as a recess and painted dark, drawing a black line around
    // every part that stands in front of another.
    let tmp = Tmp::new("outline");
    draw(&tmp.0, "front", 4.0, 4.0, |u, v| if (u - 0.5).abs() < 0.125 && (v - 0.5).abs() < 0.125 { RED } else { BLUE });
    let refs = RefSet::load(&tmp.0, &RefOptions::default()).unwrap();
    let scene = scene_of("wall = box(4, 1, 4)
block = box(1, 1, 1) | move(0, -2.5, 0)
");
    let mut b = bake(&refs, &scene);
    b.parts.retain(|p| p.name == "wall");
    let img = b.render(0.0, 0.0, 480, WHITE);
    // A line across the wall through the block's left outline, well inside the wall.
    let y = img.h as usize / 2;
    for x in (img.w as usize * 30 / 100)..(img.w as usize * 45 / 100) {
        let o = (y * img.w as usize + x) * 3;
        let got = [img.rgb[o], img.rgb[o + 1], img.rgb[o + 2]];
        assert!(near(got, BLUE), "wall at x={x} shows {got:?}: a dark line around the block's outline");
    }
}

#[test]
fn a_thin_parts_hidden_face_borrows_its_other_face_and_a_recess_goes_dark() {
    // Two upright plates facing each other. Each side view sees only the outer face of the nearer one.
    let far = |gap: f64| -> Bake {
        let tmp = Tmp::new(&format!("plates{}", (gap * 10.0) as u32));
        draw(&tmp.0, "left", 2.0, 2.0, |_, _| MAGENTA);
        draw(&tmp.0, "right", 2.0, 2.0, |_, _| CYAN);
        let refs = RefSet::load(&tmp.0, &RefOptions::default()).unwrap();
        let x = gap / 2.0 + 0.1;
        let scene = scene_of(&format!("a = box(0.2, 2, 2) | move({x}, 0, 0) | mat(\"m\", color=(0.8, 0.8, 0.8))\nb = box(0.2, 2, 2) | move(-{x}, 0, 0)\n"));
        let mut b = bake(&refs, &scene);
        b.parts.retain(|p| p.name == "a");
        b
    };
    // Far apart: the inner face of `a` (it faces the right view, behind `b`) looks like its outer face.
    let inner = seen_at(&far(2.0), 90.0, 0.0, 0.5, 0.5);
    assert!(near(inner, MAGENTA), "inner face of the plate shows {inner:?}, expected its outer face's magenta");
    // A hand's width apart: the inner face is the wall of a slot, so it is dark, not a copy of the outside.
    let slot = seen_at(&far(0.1), 90.0, 0.0, 0.5, 0.5);
    assert!(slot.iter().all(|c| *c < 150) && !near(slot, MAGENTA), "slot wall shows {slot:?}, expected a darkened colour");
}

#[test]
fn an_align_rule_moves_where_a_view_looks_a_region_up() {
    let tmp = Tmp::new("align");
    // Top view of a 2 x 4 bar: the front half (top of the picture) red, the rear half green.
    draw(&tmp.0, "top", 2.0, 4.0, |_, v| if v < 0.5 { RED } else { GREEN });
    let scene = scene_of("bar = box(2, 4, 1)\n");
    let plain = bake(&RefSet::load(&tmp.0, &RefOptions::default()).unwrap(), &scene);
    assert!(near(seen_at(&plain, 180.0, 90.0, 0.5, 0.25), RED));
    assert!(near(seen_at(&plain, 180.0, 90.0, 0.5, 0.75), GREEN));

    // "This view draws the bar back to front": y in -2..2 on the model is shown at 2..-2.
    let rule = Align { view: "top".into(), region: [[-9.0, -9.0, -9.0], [9.0, 9.0, 9.0]], axis: 'y', model: [-2.0, 2.0], image: [2.0, -2.0] };
    let turned = bake(&RefSet::load(&tmp.0, &RefOptions { align: vec![rule.clone()], ..Default::default() }).unwrap(), &scene);
    assert!(near(seen_at(&turned, 180.0, 90.0, 0.5, 0.25), GREEN));
    assert!(near(seen_at(&turned, 180.0, 90.0, 0.5, 0.75), RED));

    // The same rule from a manifest, and the mistakes a manifest can make.
    let manifest = |align: &str| {
        let p = tmp.0.join("refs.json");
        std::fs::write(&p, format!("{{\"views\": {{\"top\": \"top.png\"}}, \"align\": [{align}]}}")).unwrap();
        RefSet::load(&p, &RefOptions::default())
    };
    let ok = manifest("{\"view\": \"top\", \"box\": [[-9, -9, -9], [9, 9, 9]], \"axis\": \"y\", \"model\": [-2, 2], \"image\": [2, -2]}").unwrap();
    assert_eq!(ok.align, vec![rule]);
    let err = manifest("{\"view\": \"side\", \"box\": [[0, 0, 0], [1, 1, 1]], \"axis\": \"y\", \"model\": [0, 1], \"image\": [0, 1]}").unwrap_err();
    assert!(err.contains("no reference view 'side'"), "{err}");
    let err = manifest("{\"view\": \"top\", \"box\": [[0, 0, 0], [1, 1, 1]], \"axis\": \"w\", \"model\": [0, 1], \"image\": [0, 1]}").unwrap_err();
    assert!(err.contains("axis must be x, y or z"), "{err}");
    let err = manifest("{\"view\": \"top\", \"box\": [[0, 0, 0], [1, 1, 1]], \"axis\": \"y\", \"model\": [1, 1], \"image\": [0, 1]}").unwrap_err();
    assert!(err.contains("model range must span a length"), "{err}");
}

/// The JSON and binary chunks of a `.glb`, after checking the container's own lengths.
fn glb_chunks(glb: &[u8]) -> (serde_json::Value, &[u8]) {
    let word = |o: usize| u32::from_le_bytes([glb[o], glb[o + 1], glb[o + 2], glb[o + 3]]) as usize;
    assert_eq!(&glb[0..4], b"glTF");
    assert_eq!(word(8), glb.len(), "header length");
    let json_len = word(12);
    assert_eq!(&glb[16..20], b"JSON");
    assert_eq!(json_len % 4, 0);
    let bin_at = 20 + json_len;
    assert_eq!(&glb[bin_at + 4..bin_at + 8], b"BIN\0");
    assert_eq!(bin_at + 8 + word(bin_at), glb.len(), "binary chunk runs to the end");
    (serde_json::from_slice(&glb[20..bin_at]).expect("test setup"), &glb[bin_at + 8..])
}

#[test]
fn the_glb_carries_one_png_texture_per_part_and_every_primitive_uses_one() {
    let tmp = Tmp::new("glb");
    draw(&tmp.0, "top", 2.0, 4.0, |_, _| RED);
    draw(&tmp.0, "front", 2.0, 1.5, |_, _| BLUE);
    let refs = RefSet::load(&tmp.0, &RefOptions::default()).unwrap();
    let scene = scene_of("bar = box(2, 4, 1) | mat(\"steel\", color=(0.5, 0.5, 0.5), roughness=0.3)\nknob = box(0.5, 0.5, 0.5) | move(0, 0, 0.75)\n");
    let b = bake(&refs, &scene);
    let glb = b.glb(&GlbOptions::new(true, Unit::Meter), false).unwrap();
    let (doc, bin) = glb_chunks(&glb);
    assert_eq!(doc["buffers"][0]["byteLength"].as_u64().unwrap() as usize, bin.len());
    assert_eq!(doc["images"].as_array().unwrap().len(), 2);
    assert_eq!(doc["textures"].as_array().unwrap().len(), 2);
    for img in doc["images"].as_array().unwrap() {
        assert_eq!(img["mimeType"], "image/png");
        let view = &doc["bufferViews"][img["bufferView"].as_u64().unwrap() as usize];
        let (at, len) = (view["byteOffset"].as_u64().unwrap() as usize, view["byteLength"].as_u64().unwrap() as usize);
        assert_eq!(at % 4, 0);
        assert_eq!(&bin[at..at + 8], b"\x89PNG\r\n\x1a\n");
        assert!(at + len <= bin.len());
    }
    let mut textures_used = Vec::new();
    for mesh in doc["meshes"].as_array().unwrap() {
        for prim in mesh["primitives"].as_array().unwrap() {
            assert!(prim["attributes"]["TEXCOORD_0"].is_u64());
            let mat = &doc["materials"][prim["material"].as_u64().expect("every primitive has a material") as usize];
            assert_eq!(mat["pbrMetallicRoughness"]["baseColorFactor"], serde_json::json!([1.0, 1.0, 1.0, 1.0]));
            textures_used.push(mat["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64().expect("textured"));
            assert!(mat.get("extensions").is_none());
        }
    }
    textures_used.sort_unstable();
    textures_used.dedup();
    assert_eq!(textures_used, vec![0, 1], "each part uses its own texture");
    // The bar keeps the rest of its material.
    let steel = doc["materials"].as_array().unwrap().iter().find(|m| m["name"] == "bar:steel").expect("bar:steel");
    assert!((steel["pbrMetallicRoughness"]["roughnessFactor"].as_f64().unwrap() - 0.3).abs() < 1e-6);

    let (unlit, _) = glb_chunks(&b.glb(&GlbOptions::new(true, Unit::Meter), true).unwrap());
    assert_eq!(unlit["extensionsUsed"], serde_json::json!(["KHR_materials_unlit"]));
    assert!(unlit["materials"].as_array().unwrap().iter().filter(|m| m["extensions"]["KHR_materials_unlit"].is_object()).count() >= 2);
}

#[test]
fn forma_ref_texture_writes_the_model_and_its_previews() {
    let tmp = Tmp::new("cli");
    draw(&tmp.0, "top", 2.0, 4.0, |_, _| RED);
    draw(&tmp.0, "left", 4.0, 1.0, |_, _| BLUE);
    let script = tmp.0.join("bar.forma");
    std::fs::write(&script, "bar = box(2, 4, 1)\n").unwrap();
    let out = tmp.0.join("out");
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_forma-ref")).args(args).output().unwrap();
    let r = run(&["texture", tmp.0.to_str().unwrap(), script.to_str().unwrap(), "--out", out.to_str().unwrap(), "--size", "128"]);
    let text = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success(), "{text}{}", String::from_utf8_lossy(&r.stderr));
    assert!(text.contains("bar") && text.contains("128x128") && text.contains("by view: left"), "{text}");
    glb_chunks(&std::fs::read(out.join("model.glb")).unwrap());
    assert!(text.contains("sources: left ") && text.contains("recess"), "{text}");
    for png in ["textured.png", "turn.png", "sources.png"] {
        assert_eq!(&std::fs::read(out.join(png)).unwrap()[..8], b"\x89PNG\r\n\x1a\n", "{png}");
    }

    let r = run(&["texture", tmp.0.to_str().unwrap(), script.to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&r.stderr).contains("needs --out DIR"));
    let r = run(&["texture", tmp.0.to_str().unwrap(), script.to_str().unwrap(), "--out", out.to_str().unwrap(), "--size", "4"]);
    assert_eq!(r.status.code(), Some(2));
}

/// Found in review: a `vcolor`ed part kept COLOR_0 beside its baked texture, which a glTF viewer
/// multiplies together, and the texels no reference reaches ignored the vertex colour.
#[test]
fn vertex_colours_are_folded_into_the_texture_not_exported_beside_it() {
    let tmp = Tmp::new("vcolor");
    draw(&tmp.0, "front", 2.0, 2.0, |_, _| BLUE);
    let refs = RefSet::load(&tmp.0, &RefOptions::default()).unwrap();
    let scene = scene_of("a = box(2, 2, 2) | vcolor(color=(1, 0, 0))
b = box(1, 1, 1) | move(0, 3, 0) | vcolor(color=(1, 0, 0))
");
    let b = bake(&refs, &scene);
    let (doc, _) = glb_chunks(&b.glb(&GlbOptions::new(true, Unit::Meter), false).unwrap());
    for mesh in doc["meshes"].as_array().unwrap() {
        for prim in mesh["primitives"].as_array().unwrap() {
            assert!(prim["attributes"].get("COLOR_0").is_none(), "{}", prim["attributes"]);
        }
    }
    assert!(near(seen_at(&b, 0.0, 0.0, 0.5, 0.5), BLUE));
    // `b` stands behind `a`, so no reference reaches it: it keeps its own colour, the vertex colour.
    let back = seen_at(&b, 180.0, 0.0, 0.5, 0.5);
    assert!(back[0] > 200 && back[1] < 60 && back[2] < 60, "{back:?}");
}

/// Found in review: `inst(...)` copies were missing from the textured model and from the comparison.
#[test]
fn forma_ref_textures_and_compares_instances() {
    let tmp = Tmp::new("inst");
    draw(&tmp.0, "top", 4.0, 4.0, |_, _| RED);
    let script = tmp.0.join("m.forma");
    std::fs::write(&script, "base = box(4, 4, 0.2)
_p = box(0.5, 0.5, 2)
inst(_p, at=[(-1.5, -1.5, 1.1), (1.5, 1.5, 1.1)], name=\"post\")
").unwrap();
    let out = tmp.0.join("out");
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_forma-ref")).args(args).output().unwrap();
    let r = run(&["texture", tmp.0.to_str().unwrap(), script.to_str().unwrap(), "--out", out.to_str().unwrap(), "--size", "128"]);
    let text = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success(), "{text}{}", String::from_utf8_lossy(&r.stderr));
    assert!(text.contains("post_0") && text.contains("post_1"), "{text}");
    let (doc, _) = glb_chunks(&std::fs::read(out.join("model.glb")).unwrap());
    let nodes: Vec<&str> = doc["nodes"].as_array().unwrap().iter().filter_map(|n| n["name"].as_str()).collect();
    assert!(nodes.contains(&"post_0") && nodes.contains(&"post_1") && nodes.contains(&"base"), "{nodes:?}");
}
