//! Offset of a closed solid: every face plane moved along its normal by the same distance.
//!
//! A positive distance grows the solid, a negative one shrinks it. Edges stay sharp (mitred): the
//! result is the solid bounded by the moved planes, not the rounded shape a rolling ball leaves.
//!
//! The surface keeps its faces and each vertex goes where its planes now meet. Planes move at one
//! speed, so every vertex moves in a straight line and an edge keeps its direction while its
//! length changes at a constant rate. An edge that reaches zero length is an event: its two ends
//! become one vertex, faces left with fewer than three corners disappear (a bevel shrinking to
//! nothing leaves the sharp edge it was cut from), and the offset goes on from there.
//!
//! Limits, each reported as an error:
//! - two parts of the surface that are not neighbours meet (a slot closing as the solid grows, a
//!   thin wall vanishing as it shrinks); the error names the largest distance that works;
//! - a face turns inside out without one of its edges closing first. That happens on strips of
//!   narrow faces that do not share a plane, such as a bevel or a blend along a curved edge.
//!   Offset the solid before it is bevelled.
//!
//! Flat faces a boolean left as triangles are offset as the polygons they make up.
//!
//! Where more than three planes meet in a vertex they usually stop meeting in one point once
//! moved (the exact surface grows a short new edge there). Such a vertex is put at the least
//! squares point of its planes; [`OffsetReport::plane_error`] says how far off the planes that is.

use crate::math::Vec3;
use crate::mesh::PolyMesh;
use smallvec::SmallVec;

/// What [`offset_solid`] did besides moving planes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OffsetReport {
    /// Faces that shrank to nothing and were removed.
    pub faces_removed: usize,
    /// Largest distance between a vertex and one of its moved planes (0 when every vertex is exact).
    pub plane_error: f64,
}

/// A vertex whose planes disagree by more than this share of the distance is not a corner any
/// more: opposite walls have met.
const MAX_PLANE_DISAGREEMENT: f64 = 0.35;

/// The symmetric 3x3 matrix `a` as eigenvalues and unit eigenvectors (cyclic Jacobi).
fn eigen_sym3(mut a: [[f64; 3]; 3]) -> ([f64; 3], [[f64; 3]; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..32 {
        let off = a[0][1].abs() + a[0][2].abs() + a[1][2].abs();
        if off < 1e-300 {
            break;
        }
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if a[p][q].abs() < 1e-300 {
                continue;
            }
            let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let t = if theta == 0.0 { 1.0 } else { t };
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            for row in &mut a {
                let (akp, akq) = (row[p], row[q]);
                row[p] = c * akp - s * akq;
                row[q] = s * akp + c * akq;
            }
            for k in 0..3 {
                let (apk, aqk) = (a[p][k], a[q][k]);
                a[p][k] = c * apk - s * aqk;
                a[q][k] = s * apk + c * aqk;
            }
            for row in &mut v {
                let (vp, vq) = (row[p], row[q]);
                row[p] = c * vp - s * vq;
                row[q] = s * vp + c * vq;
            }
        }
    }
    ([a[0][0], a[1][1], a[2][2]], v)
}

/// The shortest `w` with `n . w = r` for every plane `(n, r)`, in the least squares sense, and the
/// largest `|n . w - r|` it leaves.
fn solve(planes: impl Iterator<Item = (Vec3, f64)> + Clone) -> (Vec3, f64) {
    let (mut a, mut b) = ([[0.0; 3]; 3], [0.0; 3]);
    for (n, r) in planes.clone() {
        let c = [n.x, n.y, n.z];
        for i in 0..3 {
            b[i] += c[i] * r;
            for j in 0..3 {
                a[i][j] += c[i] * c[j];
            }
        }
    }
    let (values, vectors) = eigen_sym3(a);
    let largest = values.iter().fold(0.0f64, |m, v| m.max(*v));
    let mut w = [0.0; 3];
    for k in 0..3 {
        // A direction none of the planes constrains (the line two planes share) gets no speed.
        if values[k] > 1e-9 * largest {
            let along: f64 = (0..3).map(|i| vectors[i][k] * b[i]).sum::<f64>() / values[k];
            for i in 0..3 {
                w[i] += along * vectors[i][k];
            }
        }
    }
    let w = Vec3::new(w[0], w[1], w[2]);
    (w, planes.map(|(n, r)| (n.dot(w) - r).abs()).fold(0.0, f64::max))
}

/// A face while it is being offset: its corners and the plane it lies on.
struct Side {
    loop_: Vec<usize>,
    normal: Vec3,
    /// Where the plane was before the offset: `normal . p = level` for its points.
    level: f64,
    source: usize,
}

/// The planes through each vertex as (normal, level), without repeats.
fn planes_of(sides: &[Side], verts: usize) -> Vec<SmallVec<[(Vec3, f64); 4]>> {
    let mut planes: Vec<SmallVec<[(Vec3, f64); 4]>> = vec![SmallVec::new(); verts];
    for s in sides {
        for &v in &s.loop_ {
            if !planes[v].iter().any(|p| p.0.dot(s.normal) > 1.0 - 1e-12) {
                planes[v].push((s.normal, s.level));
            }
        }
    }
    planes
}

/// Move every vertex onto its planes, each `moved` along its normal from where it started (the
/// nearest such point; the least squares point where the planes no longer meet in one). Returns
/// the largest distance left between a vertex and one of its planes.
fn settle(sides: &[Side], pos: &mut [Vec3], moved: f64) -> f64 {
    let mut worst = 0.0f64;
    for (v, ps) in planes_of(sides, pos.len()).iter().enumerate().filter(|(_, ps)| !ps.is_empty()) {
        let (shift, left) = solve(ps.iter().map(|p| (p.0, p.1 + moved - p.0.dot(pos[v]))));
        pos[v] += shift;
        worst = worst.max(left);
    }
    worst
}

/// Offset the closed solid `mesh` by `distance` (positive grows, negative shrinks).
pub fn offset_solid(mesh: &PolyMesh, distance: f64, op_id: u32) -> Result<(PolyMesh, OffsetReport), String> {
    if !distance.is_finite() {
        return Err("offset distance must be a finite number".into());
    }
    let inv = crate::invariants::MeshInvariants::compute(mesh);
    if !inv.watertight || inv.non_manifold_edges > 0 || inv.boundary_edges > 0 || !inv.consistent_winding {
        return Err("offset needs a closed solid (watertight, consistently wound)".into());
    }
    // A boolean leaves every flat face as triangles. Their shared edges are no edges of the solid,
    // and a thin one would turn over long before anything real happens: offset the polygons.
    let merged = crate::fillet::merge_coplanar_faces(mesh);
    let mesh = &merged;
    let size = mesh.aabb().size().len().max(1e-12);
    let flat = 1e-9 * size;
    let sign = if distance < 0.0 { -1.0 } else { 1.0 };

    // Faces as corner loops with the plane each one lies on. A polygon that is not flat has no
    // plane: it goes in as triangles.
    let mut sides: Vec<Side> = Vec::with_capacity(mesh.faces.len());
    for (fi, f) in mesh.faces.iter().enumerate() {
        let n = mesh.face_normal(fi);
        let is_flat = n.len_sq() > 1e-24 && f.verts.iter().all(|&v| (mesh.verts[v] - mesh.verts[f.verts[0]]).dot(n.normalized()).abs() <= flat);
        if f.verts.len() == 3 || is_flat {
            if n.len_sq() > 1e-24 {
                sides.push(Side { loop_: f.verts.to_vec(), normal: n.normalized(), level: n.normalized().dot(mesh.verts[f.verts[0]]), source: fi });
            }
            continue;
        }
        for t in mesh.triangulate_face(fi) {
            let tn = (mesh.verts[t[1]] - mesh.verts[t[0]]).cross(mesh.verts[t[2]] - mesh.verts[t[0]]);
            if tn.len_sq() > 1e-24 {
                sides.push(Side { loop_: t.to_vec(), normal: tn.normalized(), level: tn.normalized().dot(mesh.verts[t[0]]), source: fi });
            }
        }
    }
    if sides.is_empty() {
        return Err("offset: the mesh has no faces with area".into());
    }

    let mut pos = mesh.verts.clone();
    let mut report = OffsetReport::default();
    let mut remaining = distance.abs();
    let mut done = 0.0;
    let stop = |done: f64, what: &str, at: Vec3| -> String {
        format!(
            "offset({distance}): {what} near ({:.3}, {:.3}, {:.3}) once the surface has moved {:.4}; the largest offset this shape takes in that direction is about {:.4}",
            at.x,
            at.y,
            at.z,
            done,
            sign * done * 0.98
        )
    };
    // Each round runs to the next edge that closes; a face can lose each corner once.
    let max_rounds = 4 * sides.iter().map(|s| s.loop_.len()).sum::<usize>() + 8;
    for _ in 0..max_rounds {
        if remaining <= 0.0 {
            break;
        }
        let planes = planes_of(&sides, pos.len());
        let mut speed = vec![Vec3::ZERO; pos.len()];
        for (v, ps) in planes.iter().enumerate().filter(|(_, ps)| !ps.is_empty()) {
            let (w, disagreement) = solve(ps.iter().map(|p| (p.0, 1.0)));
            // A thin wedge moves fast along its edge, and planes that nearly agree there differ
            // by a share of that speed; walls that face each other leave no speed at all.
            if disagreement > MAX_PLANE_DISAGREEMENT * w.len().max(1.0) {
                return Err(stop(done, "two sides of the solid meet", pos[v]));
            }
            speed[v] = w * sign;
        }
        // When each shrinking edge closes, and the first of those times.
        let mut closing: Vec<(f64, usize, usize)> = Vec::new();
        for s in &sides {
            for (i, &a) in s.loop_.iter().enumerate() {
                let b = s.loop_[(i + 1) % s.loop_.len()];
                let (e, de) = (pos[b] - pos[a], speed[b] - speed[a]);
                let rate = de.dot(e);
                if a < b && rate < 0.0 && e.len_sq() / -rate <= remaining {
                    closing.push((e.len_sq() / -rate, a, b));
                }
            }
        }
        let step = closing.iter().fold(remaining, |m, c| m.min(c.0));
        for (p, w) in pos.iter_mut().zip(&speed) {
            *p += *w * step;
        }
        done += step;
        remaining -= step;

        // Edges that have closed: their ends become one vertex. An edge due to close now counts
        // even if it has a little length left: at a vertex of more than three planes the edge
        // turns as it shrinks, and its closing time was reckoned along its first direction.
        let closed = (1e-7 * size).max(1e-9 * done);
        closing.retain(|c| c.0 <= step * (1.0 + 1e-9) + 1e-12 * size);
        let mut root: Vec<usize> = (0..pos.len()).collect();
        fn find(root: &mut [usize], mut v: usize) -> usize {
            while root[v] != v {
                root[v] = root[root[v]];
                v = root[v];
            }
            v
        }
        let mut merged = false;
        for &(_, a, b) in &closing {
            let (ra, rb) = (find(&mut root, a), find(&mut root, b));
            if ra != rb {
                root[rb.max(ra)] = rb.min(ra);
                merged = true;
            }
        }
        for s in &sides {
            for (i, &a) in s.loop_.iter().enumerate() {
                let b = s.loop_[(i + 1) % s.loop_.len()];
                if (pos[b] - pos[a]).len() <= closed {
                    let (ra, rb) = (find(&mut root, a), find(&mut root, b));
                    if ra != rb {
                        root[rb.max(ra)] = rb.min(ra);
                        merged = true;
                    }
                }
            }
        }
        if merged {
            for s in &mut sides {
                let mut next: Vec<usize> = Vec::with_capacity(s.loop_.len());
                for &v in &s.loop_ {
                    let r = find(&mut root, v);
                    if next.last() != Some(&r) {
                        next.push(r);
                    }
                }
                while next.len() > 1 && next.first() == next.last() {
                    next.pop();
                }
                s.loop_ = next;
            }
            let before = sides.len();
            sides.retain(|s| s.loop_.len() >= 3);
            report.faces_removed += before - sides.len();
            if sides.len() < 4 {
                return Err(stop(done, "the solid shrinks to nothing", pos[0]));
            }
            // A vertex made of several has moved at the speed of each in turn: put it where its
            // planes are now.
            settle(&sides, &mut pos, sign * done);
        }
    }
    if remaining > 0.0 {
        return Err(stop(done, "the surface keeps collapsing", pos[sides[0].loop_[0]]));
    }

    report.plane_error = settle(&sides, &mut pos, sign * done);

    // Every face still faces the way its plane does (one that has shrunk to a line faces no way).
    for s in &sides {
        let mut newell = Vec3::ZERO;
        for (i, &a) in s.loop_.iter().enumerate() {
            let (p, q) = (pos[a], pos[s.loop_[(i + 1) % s.loop_.len()]]);
            newell += Vec3::new((p.y - q.y) * (p.z + q.z), (p.z - q.z) * (p.x + q.x), (p.x - q.x) * (p.y + q.y));
        }
        if newell.dot(s.normal) < -1e-12 * size * size {
            let at = pos[s.loop_[0]];
            return Err(format!(
                "offset({distance}): a face turns inside out near ({:.3}, {:.3}, {:.3}). The surface there is made of narrow faces that do not share a plane (a bevel or a blend along a curved edge), which this offset cannot follow: offset the solid before bevelling it, or use a smaller distance",
                at.x, at.y, at.z
            ));
        }
    }

    let mut out = PolyMesh::new();
    out.verts = pos;
    out.materials = mesh.materials.clone();
    out.smooth_angle_deg = mesh.smooth_angle_deg;
    out.weighted_normals = mesh.weighted_normals;
    out.pivot = mesh.pivot;
    out.assembly = mesh.assembly;
    for s in &sides {
        let fi = out.add_face(SmallVec::from_slice(&s.loop_), op_id, None);
        out.faces[fi].mat_id = mesh.faces[s.source].mat_id;
        out.faces[fi].tags = mesh.faces[s.source].tags.clone();
    }
    out.compact_unused_verts();
    let after = crate::invariants::MeshInvariants::compute(&out);
    if !after.watertight || after.non_manifold_edges > 0 || after.boundary_edges > 0 {
        return Err(stop(done, "the surface no longer closes", out.verts.first().copied().unwrap_or(Vec3::ZERO)));
    }
    if matches!(crate::boolean::check_self_intersections_with_witness(&out, crate::boolean::SELF_INTERSECTION_BUDGET), (crate::boolean::OverlapCheck::Overlap, _)) {
        return Err(format!(
            "offset({distance}): parts of the surface that are not neighbours pass through each other (a slot closing, a wall thinner than the offset); use a smaller distance"
        ));
    }
    Ok((out, report))
}
