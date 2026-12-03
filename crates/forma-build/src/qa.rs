//! Deterministic assembly QA: part contact graph, floating parts, and coincident (z-fighting) faces.
use forma_core::math::{Aabb, Vec3};
use forma_core::PolyMesh;
use std::collections::HashMap;

/// A triangle with its plane, used for coplanar-overlap (z-fighting) detection.
struct Tri {
    p: [Vec3; 3],
    n: Vec3,
    d: f64,
    bb: Aabb,
}

/// Split a mesh into its connected shells (faces joined through shared vertices).
pub fn split_shells(mesh: &PolyMesh) -> Vec<PolyMesh> {
    let n = mesh.verts.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for f in &mesh.faces {
        if let Some(&first) = f.verts.first() {
            for &v in f.verts.iter().skip(1) {
                let (a, b) = (find(&mut parent, first), find(&mut parent, v));
                if a != b {
                    parent[a] = b;
                }
            }
        }
    }
    let mut shell_of_root: HashMap<usize, usize> = HashMap::new();
    let mut shells: Vec<(PolyMesh, HashMap<usize, usize>)> = Vec::new();
    for f in &mesh.faces {
        let Some(&first) = f.verts.first() else { continue };
        let root = find(&mut parent, first);
        let si = *shell_of_root.entry(root).or_insert_with(|| {
            shells.push((PolyMesh::new(), HashMap::new()));
            shells.len() - 1
        });
        let (sub, remap) = &mut shells[si];
        let mut nf = f.clone();
        for v in nf.verts.iter_mut() {
            *v = *remap.entry(*v).or_insert_with(|| sub.add_vert(mesh.verts[*v]));
        }
        sub.faces.push(nf);
    }
    shells.into_iter().map(|(m, _)| m).collect()
}

fn tris_of(mesh: &PolyMesh, region: &Aabb, pad: f64, ground_z: Option<f64>) -> Vec<Tri> {
    let mut out = Vec::new();
    for fi in 0..mesh.faces.len() {
        for [a, b, c] in mesh.triangulate_face(fi) {
            let p = [mesh.verts[a], mesh.verts[b], mesh.verts[c]];
            let n = (p[1] - p[0]).cross(p[2] - p[0]);
            let len = n.len();
            if len.is_nan() || len <= 1e-18 {
                continue;
            }
            let n = n * (1.0 / len);
            // Downward faces lying on the asset's ground plane are hidden by the ground itself.
            if let Some(gz) = ground_z {
                if n.z < -0.9998 && p.iter().all(|q| (q.z - gz).abs() <= pad) {
                    continue;
                }
            }
            let mut bb = Aabb::empty();
            for q in p {
                bb.include(q);
            }
            if !bb.overlaps(region, pad) {
                continue;
            }
            out.push(Tri { p, n, d: n.dot(p[0]), bb });
        }
    }
    out
}

/// Project onto the plane that drops the dominant axis of `n`.
fn project(p: Vec3, axis: usize) -> (f64, f64) {
    match axis {
        0 => (p.y, p.z),
        1 => (p.z, p.x),
        _ => (p.x, p.y),
    }
}

fn signed_area(poly: &[(f64, f64)]) -> f64 {
    let mut a = 0.0;
    for i in 0..poly.len() {
        let (x0, y0) = poly[i];
        let (x1, y1) = poly[(i + 1) % poly.len()];
        a += x0 * y1 - x1 * y0;
    }
    a * 0.5
}

/// Area of the intersection of two convex polygons (Sutherland-Hodgman).
fn convex_overlap_area(subject: &[(f64, f64)], clip: &[(f64, f64)]) -> f64 {
    let mut clip = clip.to_vec();
    if signed_area(&clip) < 0.0 {
        clip.reverse();
    }
    let mut out = subject.to_vec();
    for i in 0..clip.len() {
        if out.is_empty() {
            return 0.0;
        }
        let (ax, ay) = clip[i];
        let (bx, by) = clip[(i + 1) % clip.len()];
        let inside = |(x, y): (f64, f64)| (bx - ax) * (y - ay) - (by - ay) * (x - ax) >= 0.0;
        let input = std::mem::take(&mut out);
        for j in 0..input.len() {
            let cur = input[j];
            let prev = input[(j + input.len() - 1) % input.len()];
            let (ci, pi) = (inside(cur), inside(prev));
            if ci != pi {
                // Edge crosses the clip line: add the intersection point.
                let (dx, dy) = (cur.0 - prev.0, cur.1 - prev.1);
                let denom = (bx - ax) * dy - (by - ay) * dx;
                if denom.abs() > 1e-300 {
                    let t = ((by - ay) * (prev.0 - ax) - (bx - ax) * (prev.1 - ay)) / denom;
                    out.push((prev.0 + t * dx, prev.1 + t * dy));
                }
            }
            if ci {
                out.push(cur);
            }
        }
    }
    if out.len() < 3 { 0.0 } else { signed_area(&out).abs() }
}

/// Coincident same-facing surface area between two parts (renders as z-fighting), with a sample location.
/// `tol` is the plane-distance tolerance in model units; downward faces on `ground_z` are ignored.
pub fn coincident_area(a: &PolyMesh, b: &PolyMesh, tol: f64, ground_z: Option<f64>) -> (f64, Option<Vec3>) {
    let (ba, bb) = (a.aabb(), b.aabb());
    if !ba.overlaps(&bb, tol) {
        return (0.0, None);
    }
    // Restrict both triangle sets to the AABB overlap region.
    let region = Aabb { min: ba.min.max(bb.min), max: ba.max.min(bb.max) };
    let ta = tris_of(a, &region, tol, ground_z);
    let tb = tris_of(b, &region, tol, ground_z);
    if ta.is_empty() || tb.is_empty() {
        return (0.0, None);
    }
    // Uniform grid over the region for the B triangles.
    let ext = region.size();
    let cell = (ext.x.max(ext.y).max(ext.z) / 32.0).max(tol * 4.0).max(1e-9);
    let key = |p: Vec3| -> (i64, i64, i64) {
        (
            ((p.x - region.min.x) / cell).floor() as i64,
            ((p.y - region.min.y) / cell).floor() as i64,
            ((p.z - region.min.z) / cell).floor() as i64,
        )
    };
    let mut grid: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
    let pad = Vec3::new(tol, tol, tol);
    for (i, t) in tb.iter().enumerate() {
        let (lo, hi) = (key(t.bb.min - pad), key(t.bb.max + pad));
        let cells = (hi.0 - lo.0 + 1) * (hi.1 - lo.1 + 1) * (hi.2 - lo.2 + 1);
        if cells > 4096 {
            // Huge triangle: index at its centre cell only; the AABB test below still applies.
            grid.entry(key(t.bb.center())).or_default().push(i);
            continue;
        }
        for x in lo.0..=hi.0 {
            for y in lo.1..=hi.1 {
                for z in lo.2..=hi.2 {
                    grid.entry((x, y, z)).or_default().push(i);
                }
            }
        }
    }
    let same_facing = (1.0_f64).to_radians().cos();
    let mut area = 0.0;
    let mut at: Option<Vec3> = None;
    let mut seen: Vec<u32> = vec![u32::MAX; tb.len()];
    for (ia, t) in ta.iter().enumerate() {
        let (lo, hi) = (key(t.bb.min - pad), key(t.bb.max + pad));
        let mut cands: Vec<usize> = Vec::new();
        let mut visit = |c: &(i64, i64, i64)| {
            if let Some(list) = grid.get(c) {
                for &j in list {
                    if seen[j] != ia as u32 {
                        seen[j] = ia as u32;
                        cands.push(j);
                    }
                }
            }
        };
        if (hi.0 - lo.0 + 1) * (hi.1 - lo.1 + 1) * (hi.2 - lo.2 + 1) > 4096 {
            for c in grid.keys().copied().collect::<Vec<_>>() {
                visit(&c);
            }
        } else {
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        visit(&(x, y, z));
                    }
                }
            }
        }
        for j in cands {
            let u = &tb[j];
            if t.n.dot(u.n) < same_facing || !t.bb.overlaps(&u.bb, tol) {
                continue;
            }
            if u.p.iter().any(|q| (t.n.dot(*q) - t.d).abs() > tol) {
                continue;
            }
            let ax = {
                let n = t.n;
                if n.x.abs() >= n.y.abs() && n.x.abs() >= n.z.abs() { 0 } else if n.y.abs() >= n.z.abs() { 1 } else { 2 }
            };
            let pa: Vec<(f64, f64)> = t.p.iter().map(|q| project(*q, ax)).collect();
            let pb: Vec<(f64, f64)> = u.p.iter().map(|q| project(*q, ax)).collect();
            let mut pa_ccw = pa.clone();
            if signed_area(&pa_ccw) < 0.0 {
                pa_ccw.reverse();
            }
            // Projected area -> true area: divide by |n[axis]|.
            let scale = match ax { 0 => t.n.x.abs(), 1 => t.n.y.abs(), _ => t.n.z.abs() }.max(1e-12);
            let ov = convex_overlap_area(&pa_ccw, &pb) / scale;
            if ov > 0.0 {
                area += ov;
                if at.is_none() {
                    at = Some((t.p[0] + t.p[1] + t.p[2]) * (1.0 / 3.0));
                }
            }
        }
    }
    (area, at)
}

/// Indices of parts not connected (through contacts) to any part that rests on the asset's ground
/// plane (its lowest Z). `contact[i]` lists the parts touching part `i`.
pub fn floating_parts(min_z: &[f64], contact: &[Vec<usize>], ground_tol: f64) -> Vec<usize> {
    let n = min_z.len();
    let ground = min_z.iter().cloned().fold(f64::INFINITY, f64::min);
    let mut reached = vec![false; n];
    let mut stack: Vec<usize> = (0..n).filter(|&i| min_z[i] - ground <= ground_tol).collect();
    for &i in &stack {
        reached[i] = true;
    }
    while let Some(i) = stack.pop() {
        for &j in &contact[i] {
            if !reached[j] {
                reached[j] = true;
                stack.push(j);
            }
        }
    }
    (0..n).filter(|&i| !reached[i]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_of_identical_unit_squares_is_one() {
        let sq = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        assert!((convex_overlap_area(&sq, &sq) - 1.0).abs() < 1e-12);
        let shifted = [(0.5, 0.5), (1.5, 0.5), (1.5, 1.5), (0.5, 1.5)];
        assert!((convex_overlap_area(&sq, &shifted) - 0.25).abs() < 1e-12);
        let far = [(5.0, 5.0), (6.0, 5.0), (6.0, 6.0)];
        assert_eq!(convex_overlap_area(&sq, &far), 0.0);
    }

    #[test]
    fn floating_parts_follow_the_contact_graph() {
        // 0 on the ground, 1 touches 0, 2 touches nothing, 3 touches only 2.
        let min_z = [0.0, 1.0, 5.0, 6.0];
        let contact = vec![vec![1], vec![0], vec![3], vec![2]];
        assert_eq!(floating_parts(&min_z, &contact, 1e-6), vec![2, 3]);
    }
}
