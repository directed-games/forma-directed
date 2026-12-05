//! Production GLB materials: alpha (BLEND), emission (+ KHR_materials_emissive_strength), double-sided.
use forma_core::Scene;
use forma_lang::{eval_script, Dialect};
use serde_json::Value;

fn glb_json(glb: &[u8]) -> Value {
    let len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    serde_json::from_slice(&glb[20..20 + len]).expect("test setup")
}

fn scene_glb(src: &str) -> (Scene, Vec<u8>) {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, src).expect("script evaluates");
    let glb = s.export_scene_glb_bytes(true).expect("test setup");
    (s, glb)
}

fn material<'a>(json: &'a Value, name: &str) -> &'a Value {
    json["materials"].as_array().expect("test setup").iter().find(|m| m["name"] == name).expect("material exists")
}

#[test]
fn plain_material_output_is_unchanged() {
    let (_, glb) = scene_glb("a = box(1, 1, 1) | mat(\"steel\", color=(0.5, 0.5, 0.5), metallic=0.9)\n");
    let json = glb_json(&glb);
    let m = material(&json, "steel");
    for key in ["emissiveFactor", "extensions", "alphaMode", "doubleSided"] {
        assert!(m.get(key).is_none(), "plain material must not gain `{key}`: {m}");
    }
    assert!(json.get("extensionsUsed").is_none());
}

#[test]
fn glass_neon_and_card_materials_export_to_gltf() {
    let (_, glb) = scene_glb(
        "glass = box(1, 1, 1) | mat(\"glass\", color=(0.8, 0.9, 1.0), alpha=0.3, roughness=0.05)\n\
         neon = cyl(0.1, 2) | move(3, 0, 0) | mat(\"neon\", color=(0.1, 0.1, 0.1), emissive=(1, 0.2, 0.6), glow=8)\n\
         led = box(0.2, 0.2, 0.2) | move(6, 0, 0) | mat(\"led\", emissive=(0.5, 0.5, 0.5))\n\
         leaf = box(1, 0.01, 1) | move(9, 0, 0) | mat(\"leaf\", color=(0.2, 0.6, 0.2), double_sided=true)\n",
    );
    let json = glb_json(&glb);

    let glass = material(&json, "glass");
    assert_eq!(glass["alphaMode"], "BLEND");
    assert!((glass["pbrMetallicRoughness"]["baseColorFactor"][3].as_f64().unwrap() - 0.3).abs() < 1e-6);

    let neon = material(&json, "neon");
    let e: Vec<f64> = neon["emissiveFactor"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    // sRGB (1, 0.2, 0.6) -> linear
    assert!((e[0] - 1.0).abs() < 1e-4 && (e[1] - 0.033_104_76).abs() < 1e-4 && (e[2] - 0.318_546_9).abs() < 1e-4, "{e:?}");
    assert_eq!(neon["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"], 8.0);
    assert_eq!(json["extensionsUsed"], serde_json::json!(["KHR_materials_emissive_strength"]));
    assert!(json.get("extensionsRequired").is_none(), "the extension is optional: viewers fall back to emissiveFactor");

    let led = material(&json, "led");
    assert!(led.get("emissiveFactor").is_some());
    assert!(led.get("extensions").is_none(), "glow=1 needs no extension");

    assert_eq!(material(&json, "leaf")["doubleSided"], true);
}

#[test]
fn materials_differing_only_in_emission_are_not_merged() {
    let (_, glb) = scene_glb(
        "a = box(1, 1, 1) | mat(\"lamp\")\n\
         b = box(1, 1, 1) | move(2, 0, 0) | mat(\"lamp\", emissive=(1, 1, 1))\n",
    );
    let json = glb_json(&glb);
    assert_eq!(json["materials"].as_array().unwrap().len(), 2);
}

#[test]
fn glb_import_round_trips_the_new_material_fields() {
    let (s, _) = scene_glb(
        "neon = box(1, 1, 1) | mat(\"neon\", color=(0.2, 0.2, 0.2), alpha=0.5, emissive=(1, 0.2, 0.6), glow=4, double_sided=true)\n",
    );
    let mesh = s.get_part("neon").unwrap();
    let glb = s.export_mesh_bytes(mesh, "glb").unwrap();
    let back = forma_core::import::read_glb_bytes_with_opts(&glb, None).unwrap();
    let m = &back.materials[0];
    let src = &mesh.materials[0];
    assert!((m.color[3] - 0.5).abs() < 1e-4);
    for i in 0..3 {
        assert!((m.emissive[i] - src.emissive[i]).abs() < 1e-4, "emissive[{i}] {} vs {}", m.emissive[i], src.emissive[i]);
    }
    assert_eq!(m.emissive_strength, 4.0);
    assert!(m.double_sided);
}

#[test]
fn material_kwargs_are_validated() {
    let mut s = Scene::new();
    let e = eval_script(&mut s, Dialect::Pipe, "a = box(1, 1, 1) | mat(\"x\", emissive=0.5)\n").unwrap_err();
    assert!(e.contains("expected 3-tuple"), "{e}");
    let e = eval_script(&mut s, Dialect::Pipe, "a = box(1, 1, 1) | mat(\"x\", glowing=2)\n").unwrap_err();
    assert!(e.contains("glow"), "unknown kwarg should suggest `glow`: {e}");
}
