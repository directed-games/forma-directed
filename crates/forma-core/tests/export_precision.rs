use forma_core::export::{write_3mf_bytes, write_obj_bytes};
use forma_core::math::Vec3;
use forma_core::mesh::PolyMesh;
use smallvec::smallvec;

#[test]
fn text_mesh_exports_preserve_sub_micrometre_coordinates() {
    let mut mesh = PolyMesh::new();
    mesh.add_vert(Vec3::new(0.000000125, 0.0, 0.0));
    mesh.add_vert(Vec3::new(1.0, 0.0, 0.0));
    mesh.add_vert(Vec3::new(0.0, 1.0, 0.0));
    mesh.add_face(smallvec![0, 1, 2], 0, None);
    let obj = String::from_utf8(write_obj_bytes(&mesh).unwrap()).unwrap();
    let x: f64 = obj.lines().nth(1).unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    assert_eq!(x, mesh.verts[0].x);
    let archive = write_3mf_bytes(&mesh).unwrap();
    let model = String::from_utf8_lossy(&archive);
    assert!(model.contains(r#"<vertex x="0.000000125" y="0" z="0"/>"#));
}
