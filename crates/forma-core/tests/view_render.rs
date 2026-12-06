//! Single-camera renderer: framing, camera orientation, sun shadows, materials, determinism.

use forma_core::math::Vec3;
use forma_core::view::{png_bytes, render_view, Projection, ViewImage, ViewOpts};
use forma_core::{Material, Scene};

fn px(img: &ViewImage, x: u32, y: u32) -> [u8; 3] {
    let o = ((y * img.w + x) * 3) as usize;
    [img.rgb[o], img.rgb[o + 1], img.rgb[o + 2]]
}

fn luma(p: [u8; 3]) -> f64 {
    0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64
}

fn cube() -> forma_core::PolyMesh {
    let mut m = forma_core::primitives::make_box(1.0, 1.0, 1.0, 1);
    m.translate(Vec3::new(0.0, 0.0, 0.5));
    m
}

fn painted(mut m: forma_core::PolyMesh, name: &str, color: [f32; 4]) -> forma_core::PolyMesh {
    m.assign_material(Material { name: name.into(), color, ..Default::default() }, None);
    m
}

/// True where the pixel differs from the background (taken from the top-left corner).
fn covered(img: &ViewImage, x: u32, y: u32) -> bool {
    let (p, bg) = (px(img, x, y), px(img, 0, 0));
    (0..3).any(|k| (p[k] as i32 - bg[k] as i32).abs() > 6)
}

#[test]
fn sun_from_the_west_casts_a_shadow_east_of_the_cube() {
    let m = cube();
    let opts = ViewOpts {
        projection: Projection::Ortho,
        yaw_deg: 0.0,
        pitch_deg: 90.0, // straight down: image x = world x, image up = world +y
        width: 128,
        height: 128,
        ortho_scale: Some(6.0),
        target: Some(Vec3::ZERO),
        sun_dir: Some(Vec3::new(-1.0, 0.0, 1.0)),
        ground: Some([0.6, 0.6, 0.6]),
        supersample: 1,
        ..Default::default()
    };
    let img = render_view(&[&m], &opts).unwrap();
    assert_eq!((img.w, img.h), (128, 128));
    // 1 world unit = 128/6 px. Shadow falls on +x (east), lit ground on -x (west).
    let east = luma(px(&img, 64 + 16, 64));
    let west = luma(px(&img, 64 - 16, 64));
    assert!(east + 20.0 < west, "shadow east {east} vs lit west {west}");
}

#[test]
fn framing_fits_the_mesh_and_emissive_glows() {
    let mut m = cube();
    m.assign_material(Material { name: "lamp".into(), color: [0.0, 0.0, 0.0, 1.0], emissive: [1.0, 0.5, 0.1], ..Default::default() }, None);
    for projection in [Projection::Ortho, Projection::Persp] {
        let opts = ViewOpts { projection, width: 96, height: 64, supersample: 1, shadows: false, ..Default::default() };
        let img = render_view(&[&m], &opts).unwrap();
        assert_eq!((img.w, img.h), (96, 64));
        // Black albedo: whatever is orange in the centre is emission.
        let c = px(&img, 48, 32);
        assert!(c[0] > c[2] + 60, "{projection:?} centre {c:?} should glow orange");
        // Auto framing leaves sky around the object.
        let corner = px(&img, 1, 1);
        assert!(corner[2] > corner[0], "{projection:?} corner {corner:?} should be sky");
    }
}

#[test]
fn yaw_and_pitch_place_the_camera_where_documented() {
    // Red box at +X, blue box at -X; both on the Y = 0 line.
    let mut red = painted(cube(), "red", [1.0, 0.0, 0.0, 1.0]);
    red.translate(Vec3::new(2.0, 0.0, 0.0));
    let mut blue = painted(cube(), "blue", [0.0, 0.0, 1.0, 1.0]);
    blue.translate(Vec3::new(-2.0, 0.0, 0.0));
    let base = ViewOpts { width: 120, height: 60, ortho_scale: Some(8.0), target: Some(Vec3::new(0.0, 0.0, 0.5)), supersample: 1, shadows: false, ..Default::default() };
    let is_red = |p: [u8; 3]| p[0] > p[2] + 40;
    let is_blue = |p: [u8; 3]| p[2] > p[0] + 40;

    // Yaw 0, pitch 0: camera on -Y looking toward +Y, so +X is on the right of the image.
    let front = render_view(&[&red, &blue], &ViewOpts { yaw_deg: 0.0, pitch_deg: 0.0, ..base }).unwrap();
    assert!(is_red(px(&front, 90, 30)), "front right {:?}", px(&front, 90, 30));
    assert!(is_blue(px(&front, 30, 30)), "front left {:?}", px(&front, 30, 30));

    // Yaw 180: camera on +Y, so the boxes swap sides.
    let back = render_view(&[&red, &blue], &ViewOpts { yaw_deg: 180.0, pitch_deg: 0.0, ..base }).unwrap();
    assert!(is_blue(px(&back, 90, 30)), "back right {:?}", px(&back, 90, 30));
    assert!(is_red(px(&back, 30, 30)), "back left {:?}", px(&back, 30, 30));

    // Yaw 90: camera on -X looking toward +X; the blue box (nearer) hides the red one.
    let side = render_view(&[&red, &blue], &ViewOpts { yaw_deg: 90.0, pitch_deg: 0.0, ..base }).unwrap();
    assert!(is_blue(px(&side, 60, 30)), "side centre {:?}", px(&side, 60, 30));

    // Pitch 90: top down, +X still to the right.
    let top = render_view(&[&red, &blue], &ViewOpts { yaw_deg: 0.0, pitch_deg: 90.0, ..base }).unwrap();
    assert!(is_red(px(&top, 90, 30)) && is_blue(px(&top, 30, 30)));

    // Yaw still turns a top-down or bottom-up view, and agrees with the view just off vertical.
    for pitch in [90.0, -90.0] {
        let turned = render_view(&[&red, &blue], &ViewOpts { yaw_deg: 180.0, pitch_deg: pitch, ..base.clone() }).unwrap();
        assert!(is_blue(px(&turned, 90, 30)) && is_red(px(&turned, 30, 30)), "pitch {pitch}");
        let nearly = render_view(&[&red, &blue], &ViewOpts { yaw_deg: 180.0, pitch_deg: pitch * 0.999, ..base.clone() }).unwrap();
        assert!(is_blue(px(&nearly, 90, 30)) && is_red(px(&nearly, 30, 30)), "pitch {pitch} (nearly)");
    }
}

#[test]
fn explicit_target_and_scale_lock_the_framing() {
    // With a fixed target and ortho scale a 1-unit cube covers the same pixels no matter what
    // else is in the scene, so two iterations of a model can be compared pixel for pixel.
    let opts = ViewOpts { yaw_deg: 0.0, pitch_deg: 0.0, width: 100, height: 100, ortho_scale: Some(4.0), target: Some(Vec3::new(0.0, 0.0, 0.5)), supersample: 1, shadows: false, ..Default::default() };
    let red = painted(cube(), "red", [1.0, 0.0, 0.0, 1.0]);
    let alone = render_view(&[&red], &opts).unwrap();
    let mut far = red.clone();
    far.translate(Vec3::new(40.0, 0.0, 0.0));
    let with_far = render_view(&[&red, &far], &opts).unwrap();
    // 25 px per unit: the cube spans x 37.5..62.5 and y 37.5..62.5.
    for img in [&alone, &with_far] {
        assert!(covered(img, 50, 50) && covered(img, 39, 39) && covered(img, 61, 61));
        assert!(!covered(img, 35, 50) && !covered(img, 65, 50) && !covered(img, 50, 35) && !covered(img, 50, 65));
    }
    assert_eq!(alone, with_far);
}

#[test]
fn perspective_distance_controls_apparent_size() {
    let count = |d: f64| {
        let opts = ViewOpts { projection: Projection::Persp, yaw_deg: 20.0, pitch_deg: 15.0, width: 96, height: 96, distance: Some(d), target: Some(Vec3::new(0.0, 0.0, 0.5)), supersample: 1, shadows: false, ..Default::default() };
        let img = render_view(&[&painted(cube(), "red", [1.0, 0.0, 0.0, 1.0])], &opts).unwrap();
        (0..96).flat_map(|y| (0..96).map(move |x| (x, y))).filter(|&(x, y)| covered(&img, x, y)).count()
    };
    let (near, far) = (count(4.0), count(8.0));
    assert!(far > 0 && near as f64 > far as f64 * 3.0, "near {near} px, far {far} px");
}

#[test]
fn metallic_and_roughness_change_the_picture() {
    let render = |metallic: f32, roughness: f32| {
        let mut s = forma_core::primitives::make_sphere(1.0, 32, 16, 1);
        s.assign_material(Material { name: "m".into(), color: [0.83, 0.44, 0.23, 1.0], metallic, roughness, ..Default::default() }, None);
        s.smooth_angle_deg = Some(60.0);
        render_view(&[&s], &ViewOpts { width: 96, height: 96, supersample: 1, ..Default::default() }).unwrap()
    };
    let (polished, rough, dielectric) = (render(1.0, 0.15), render(1.0, 0.8), render(0.0, 0.8));
    assert_ne!(polished, rough, "roughness should change the render");
    assert_ne!(rough, dielectric, "metallic should change the render");
    // A polished sphere has a brighter highlight than a rough one.
    let peak = |img: &ViewImage| img.rgb.chunks_exact(3).map(|p| luma([p[0], p[1], p[2]])).fold(0.0, f64::max);
    assert!(peak(&polished) > peak(&rough) + 10.0, "polished {} rough {}", peak(&polished), peak(&rough));
}

#[test]
fn smooth_normals_remove_facets() {
    // Along a horizontal line across a sphere, flat shading jumps at facet edges while smooth
    // shading changes gradually: compare the largest step between neighbouring pixels.
    let render = |smooth: Option<f64>| {
        let mut s = forma_core::primitives::make_sphere(1.0, 12, 6, 1);
        s.smooth_angle_deg = smooth;
        render_view(&[&s], &ViewOpts { yaw_deg: 20.0, pitch_deg: 10.0, width: 128, height: 128, supersample: 1, shadows: false, ..Default::default() }).unwrap()
    };
    let max_step = |img: &ViewImage| (40..88).map(|x| (luma(px(img, x, 64)) - luma(px(img, x + 1, 64))).abs()).fold(0.0, f64::max);
    let (flat, smooth) = (max_step(&render(None)), max_step(&render(Some(80.0))));
    assert!(smooth * 2.0 < flat, "flat step {flat}, smooth step {smooth}");
}

#[test]
fn rendering_is_deterministic_and_encodes_a_png() {
    let m = cube();
    let opts = ViewOpts { width: 80, height: 48, ground: Some([0.5, 0.5, 0.5]), ..Default::default() };
    let (a, b) = (render_view(&[&m], &opts).unwrap(), render_view(&[&m], &opts).unwrap());
    assert_eq!(a, b);
    let png = png_bytes(&a);
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    // IHDR width and height, big endian.
    assert_eq!(&png[16..24], &[0, 0, 0, 80, 0, 0, 0, 48]);
}

#[test]
fn empty_input_and_bad_options_are_reported() {
    assert!(render_view(&[], &ViewOpts::default()).is_err());
    assert!(render_view(&[&forma_core::PolyMesh::new()], &ViewOpts::default()).is_err());

    let mut o = ViewOpts::default();
    for (key, val) in [("yaw", "30"), ("pitch", "-10"), ("camera", "persp"), ("target", "1, 2, 3"), ("ground", "0.2,0.2,0.2"), ("ground", "none"), ("sun", "camera-left"), ("size", "256"), ("shadows", "false")] {
        o.set_opt(key, val).unwrap_or_else(|e| panic!("{key}={val}: {e}"));
    }
    assert_eq!((o.yaw_deg, o.pitch_deg, o.projection, o.width, o.height, o.shadows), (30.0, -10.0, Projection::Persp, 256, 256, false));
    assert_eq!(o.target, Some(Vec3::new(1.0, 2.0, 3.0)));
    for (key, val) in [("yaw", "abc"), ("yaw", "nan"), ("camera", "fisheye"), ("target", "1,2"), ("size", "0"), ("size", "1.5"), ("width", "99999"), ("fov", "-1"), ("ortho-scale", "0"), ("sun", "0,0,0"), ("shadows", "maybe"), ("nope", "1")] {
        assert!(o.set_opt(key, val).is_err(), "{key}={val} should be rejected");
    }
    // Every documented key is accepted by set_opt.
    for key in forma_core::view::VIEW_OPT_KEYS {
        let e = ViewOpts::default().set_opt(key, "definitely-not-valid").unwrap_err();
        assert!(!e.contains("unknown view option"), "{key}: {e}");
    }
}

#[test]
fn scene_camera_render_covers_one_part_or_the_whole_scene() {
    let mut s = Scene::new();
    s.set_part("a", painted(cube(), "red", [1.0, 0.0, 0.0, 1.0])).unwrap();
    let mut b = painted(cube(), "blue", [0.0, 0.0, 1.0, 1.0]);
    b.translate(Vec3::new(3.0, 0.0, 0.0));
    s.set_part("b", b).unwrap();
    let opts = ViewOpts { width: 64, height: 64, supersample: 1, ..Default::default() };
    let whole = s.render_camera_bytes(None, true, &opts).unwrap();
    let last = s.render_camera_bytes(None, false, &opts).unwrap();
    let named = s.render_camera_bytes(Some("b"), false, &opts).unwrap();
    assert_eq!(last, named, "without --scene the last modified part is rendered");
    assert_ne!(whole, named);
    assert!(s.render_camera_bytes(Some("missing"), false, &opts).is_err());
    assert!(Scene::new().render_camera_bytes(None, true, &opts).is_err());
}

fn at(mut m: forma_core::PolyMesh, x: f64, y: f64, z: f64) -> forma_core::PolyMesh {
    m.translate(Vec3::new(x, y, z));
    m
}

fn count(img: &ViewImage, pred: impl Fn([u8; 3]) -> bool) -> usize {
    (0..img.h).flat_map(|y| (0..img.w).map(move |x| (x, y))).filter(|&(x, y)| pred(px(img, x, y))).count()
}

fn is_red(p: [u8; 3]) -> bool {
    // the view transform desaturates bright colours, so a lit pure red comes out near (206, 76, 80)
    p[0] > 90 && p[0] as u32 > 2 * p[1] as u32 && p[0] as u32 > 2 * p[2] as u32
}

/// Found in review: the depth test took view depth as linear across the screen, which it is not in
/// perspective, so the middle of a long wall seen end-on tested as farther than the box behind it.
#[test]
fn a_long_wall_hides_what_stands_behind_it_in_perspective() {
    // Eye at the origin looking along +Y; the wall runs away from the eye at x = 0.5 and the red
    // box stands wholly behind it.
    let wall = at(forma_core::primitives::make_box(0.1, 19.8, 2.0, 1), 0.5, 10.1, 0.0);
    let hidden = painted(at(forma_core::primitives::make_box(1.0, 2.0, 1.0, 2), 1.5, 4.0, 0.0), "red", [1.0, 0.0, 0.0, 1.0]);
    let opts = ViewOpts {
        projection: Projection::Persp, yaw_deg: 0.0, pitch_deg: 0.0, target: Some(Vec3::new(0.0, 10.0, 0.0)), distance: Some(10.0),
        fov_deg: 60.0, width: 128, height: 128, supersample: 1, shadows: false, ..Default::default()
    };
    let alone = render_view(&[&hidden], &opts).unwrap();
    assert!(count(&alone, is_red) > 100, "the box is in frame when nothing hides it");
    let img = render_view(&[&wall, &hidden], &opts).unwrap();
    assert_eq!(count(&img, is_red), 0, "the box shows through the wall");
}

/// Found in review: a triangle with any corner behind the eye was dropped whole, so a floor seen
/// from just above it vanished except for a line at its far edge.
#[test]
fn geometry_that_reaches_behind_the_eye_is_clipped_not_dropped() {
    let floor = painted(forma_core::primitives::make_box(20.0, 20.0, 0.2, 1), "green", [0.0, 1.0, 0.0, 1.0]);
    let opts = ViewOpts {
        projection: Projection::Persp, yaw_deg: 0.0, pitch_deg: 20.0, target: Some(Vec3::new(0.0, 0.0, 0.1)), distance: Some(3.0),
        fov_deg: 60.0, width: 96, height: 96, supersample: 1, shadows: false, ..Default::default()
    };
    let img = render_view(&[&floor], &opts).unwrap();
    let green = |p: [u8; 3]| p[1] > 60 && p[1] as i32 > p[0] as i32 + 30 && p[1] as i32 > p[2] as i32 + 30;
    // The eye is 1 above the floor and the horizon just above the middle: the lower half is floor.
    let lower = (56..96u32).flat_map(|y| (0..96u32).map(move |x| (x, y))).filter(|&(x, y)| green(px(&img, x, y))).count();
    assert_eq!(lower, 40 * 96, "floor pixels in the lower 40 rows");
    assert!(green(px(&img, 48, 95)) && green(px(&img, 0, 95)) && green(px(&img, 95, 95)));
}

/// Found in review: `vcolor` showed in the preview sheet and in exports but not in camera renders.
#[test]
fn vertex_colours_tint_the_surface() {
    let mut m = cube();
    for f in &mut m.faces {
        f.colors = vec![[1.0, 0.0, 0.0, 1.0]; f.verts.len()];
    }
    let opts = ViewOpts { width: 64, height: 64, supersample: 1, ..Default::default() };
    let img = render_view(&[&m], &opts).unwrap();
    assert!(is_red(px(&img, 32, 32)), "{:?}", px(&img, 32, 32));
    // The colours multiply the material, as in glTF: red vertices on a blue material are black.
    let img = render_view(&[&painted(m, "blue", [0.0, 0.0, 1.0, 1.0])], &opts).unwrap();
    assert!(px(&img, 32, 32)[2] < 90, "only the sky's reflection is left: {:?}", px(&img, 32, 32));
}

/// Found in review: `inst(...)` copies were exported with the scene but left out of its renders.
#[test]
fn a_scene_render_includes_instances() {
    let mut s = Scene::new();
    s.set_part("base", forma_core::primitives::make_box(4.0, 4.0, 0.2, 1)).unwrap();
    let opts = ViewOpts { yaw_deg: 30.0, pitch_deg: 30.0, width: 96, height: 96, supersample: 1, ..Default::default() };
    let bare = forma_core::view::render_view(&[&**s.get_part("base").unwrap()], &opts).unwrap();
    assert_eq!(count(&bare, is_red), 0);
    let post = painted(forma_core::primitives::make_box(0.5, 0.5, 2.0, 2), "red", [1.0, 0.0, 0.0, 1.0]);
    let places = [(-1.5, -1.5), (1.5, 1.5)].map(|(x, y)| forma_core::instancing::Trs::from_translation(Vec3::new(x, y, 1.1))).to_vec();
    s.add_instances("post", post, places, None).unwrap();
    let png = s.render_camera_bytes(None, true, &opts).unwrap();
    assert_ne!(png, png_bytes(&bare), "the posts are missing from the scene render");
    // Only the whole-scene render places them; a single named part is still rendered alone.
    assert_eq!(s.render_camera_bytes(Some("base"), false, &opts).unwrap(), png_bytes(&bare));
}

/// Found in review: out-of-range values were clamped and options with no effect ignored.
#[test]
fn out_of_range_and_ineffective_options_are_errors() {
    let mut o = ViewOpts::default();
    for (key, val) in [("fov", "500"), ("fov", "0.5"), ("ss", "99"), ("ss", "1.5"), ("size", "4"), ("width", "15")] {
        assert!(o.set_opt(key, val).is_err(), "{key}={val} should be rejected");
    }
    for (key, val) in [("fov", "170"), ("ss", "4"), ("size", "16")] {
        o.set_opt(key, val).unwrap_or_else(|e| panic!("{key}={val}: {e}"));
    }
    let m = cube();
    let run = |o: ViewOpts| render_view(&[&m], &ViewOpts { width: 32, height: 32, supersample: 1, ..o });
    let e = run(ViewOpts { distance: Some(5.0), ..Default::default() }).unwrap_err();
    assert!(e.contains("camera=persp"), "{e}");
    let e = run(ViewOpts { projection: Projection::Persp, ortho_scale: Some(5.0), ..Default::default() }).unwrap_err();
    assert!(e.contains("orthographic"), "{e}");
    let e = run(ViewOpts { ground_z: Some(5.0), ground: None, ..Default::default() }).unwrap_err();
    assert!(e.contains("ground=r,g,b"), "{e}");
    assert!(run(ViewOpts { ground_z: Some(-1.0), ground: Some([0.5, 0.5, 0.5]), ..Default::default() }).is_ok());
}
