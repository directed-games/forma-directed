//! Unwrapping a part made of many separate pieces: a grille of bars, a field of rivets.
//!
//! Every face of such a part is a UV island of its own, and the atlas packer searches for the
//! smallest square that holds them all. A size that does not fit used to cost 24 packing attempts,
//! each quadratic in the number of islands: 600 islands took a quarter of a minute, 2,000 took
//! two minutes, and a detailed model could not be textured at all.
use forma_core::math::Vec3;
use forma_core::primitives::make_box;
use forma_core::uv::unwrap_lscm;
use std::time::Instant;

#[test]
fn a_part_of_a_hundred_pieces_unwraps_in_seconds() {
    // Release builds only: unoptimised, the packer is some twenty times slower and the time
    // limit below would say nothing.
    if cfg!(debug_assertions) {
        return;
    }
    let mut part = make_box(0.3, 0.2, 0.1, 1);
    for i in 1..100 {
        let mut piece = make_box(0.1 + 0.004 * (i % 17) as f64, 0.06 + 0.003 * (i % 11) as f64, 0.03 + 0.002 * (i % 7) as f64, 1);
        piece.translate(Vec3::new(i as f64, 0.0, 0.0));
        part.append_mesh(&piece);
    }
    let started = Instant::now();
    let stats = unwrap_lscm(&mut part, 45.0, 0.006).expect("unwrap");
    let seconds = started.elapsed().as_secs_f64();

    assert_eq!(stats.charts, 600, "one island per box face");
    assert_eq!(stats.inverted_tris, 0);
    assert!(stats.utilization > 0.6, "the islands fill {:.1}% of the atlas", stats.utilization * 100.0);
    // No two islands overlap, and all of them lie in the unit square.
    let boxes: Vec<[f32; 4]> = part
        .faces
        .iter()
        .map(|f| f.uvs.iter().fold([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY], |b, uv| [b[0].min(uv[0]), b[1].min(uv[1]), b[2].max(uv[0]), b[3].max(uv[1])]))
        .collect();
    assert_eq!(boxes.len(), 600);
    for (i, a) in boxes.iter().enumerate() {
        assert!(a[0] >= 0.0 && a[1] >= 0.0 && a[2] <= 1.0 && a[3] <= 1.0 && a[2] > a[0] && a[3] > a[1], "island {i}: {a:?}");
        for (j, b) in boxes.iter().enumerate().skip(i + 1) {
            assert!(a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1], "islands {i} and {j} overlap: {a:?} {b:?}");
        }
    }
    assert!(seconds < 2.5, "unwrapping 600 islands took {seconds:.1} s");
}
