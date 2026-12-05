//! GLB export of `box_uv` UVs (#67).
use forma_core::export::export_mesh_bytes_with_unit;
use forma_core::Unit;

#[test]
fn glb_export_carries_box_uvs() {
    let mut m = forma_core::primitives::make_box(2.0, 2.0, 2.0, 1);
    forma_core::uv::unwrap_box(&mut m, Unit::Meter.meters_per_unit(), 1.0).unwrap();
    let glb = export_mesh_bytes_with_unit(&m, "glb", Unit::Meter).unwrap();
    let jlen = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    let gltf: serde_json::Value = serde_json::from_slice(&glb[20..20 + jlen]).unwrap();
    let idx = gltf["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"]
        .as_u64()
        .expect("TEXCOORD_0") as usize;
    let acc = &gltf["accessors"][idx];
    let view = &gltf["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
    let bin = 20 + jlen + 8; // skip the BIN chunk header
    let start = bin
        + view["byteOffset"].as_u64().unwrap_or(0) as usize
        + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let stride = view["byteStride"].as_u64().unwrap_or(8) as usize;
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for i in 0..acc["count"].as_u64().unwrap() as usize {
        for k in 0..2 {
            let o = start + i * stride + k * 4;
            let x = f32::from_le_bytes(glb[o..o + 4].try_into().unwrap());
            lo[k] = lo[k].min(x);
            hi[k] = hi[k].max(x);
        }
    }
    assert_eq!((lo, hi), ([-1.0, -1.0], [1.0, 1.0]));
}

#[test]
fn box_uv_rejects_bad_tile_and_empty_mesh() {
    let mut m = forma_core::primitives::make_box(1.0, 1.0, 1.0, 1);
    assert!(forma_core::uv::unwrap_box(&mut m, 1.0, 0.0).is_err());
    assert!(forma_core::uv::unwrap_box(&mut m, 1.0, f64::NAN).is_err());
    assert!(forma_core::uv::unwrap_box(&mut forma_core::PolyMesh::new(), 1.0, 1.0).is_err());
}
