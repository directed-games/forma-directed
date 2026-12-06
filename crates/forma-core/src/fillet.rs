//! Constant-radius edge fillets on closed solids made of planar faces.
//!
//! Each selected edge between two planar faces is replaced by a circular blend of `segs` flat
//! strips. The blend ball touches both faces along "setback" lines at distance `r * tan(phi / 2)`
//! from the edge (`phi` = turning angle between the face normals), so the faces are trimmed back
//! to those lines. Convex edges lose material, concave edges gain it.
//!
//! Corners are resolved exactly for the vertex shapes that occur on box-like parts (all faces
//! planar, three faces per corner), for any face angles:
//! - 1 filleted edge: the strip is cut by the third face (rim of a single edge).
//! - 2 filleted edges + 1 sharp edge: the two strips meet on the mitre plane of the equal-radius
//!   cylinders (the intersection of two rounded edges, as in CAD "mitred" fillets).
//! - 3 filleted edges: a spherical triangle of radius `r` centred on the offset-plane intersection.
//! - 2 collinear filleted edges on a 2-face vertex (edge split by an earlier boolean): pass-through.
//!
//! Anything else (valence >= 4, mixed convex/concave corners, non-planar faces, radii that collapse
//! a face, ...) is rejected with an error and the input mesh is untouched.

use crate::boolean::has_self_intersections;
use crate::invariants::MeshInvariants;
use crate::math::Vec3;
use crate::mesh::{edge_key, EdgeAdjacency, PolyMesh};
use crate::selector::EdgeSelector;
use std::collections::{HashMap, HashSet};

/// Maximum number of flat strips used to approximate each fillet arc.
pub const MAX_FILLET_SEGS: usize = 32;
const MIN_TURN_DEG: f64 = 0.5;
const MAX_TURN_DEG: f64 = 170.0;

struct FilletEdge {
    u: usize,
    w: usize,
    f0: usize,
    f1: usize,
    n0: Vec3,
    n1: Vec3,
    /// +1 for convex (ball inside the solid), -1 for concave.
    sign: f64,
    /// Unit direction `u -> w`, oriented as traversed by `f0`.
    t: Vec3,
    /// Point on the ball-centre axis, in the cross-section through `u`.
    c: Vec3,
}

/// A generated blend polygon plus the reference used to orient it outward.
struct Surface {
    verts: Vec<usize>,
    center: Vec3,
    sign: f64,
    mat_face: usize,
}

struct Builder<'a> {
    src: &'a PolyMesh,
    adj: EdgeAdjacency,
    r: f64,
    segs: usize,
    scale: f64,
    edges: Vec<FilletEdge>,
    out: PolyMesh,
    /// Profile vertex ids (`segs + 1`, ordered from `f0` side to `f1` side) at each edge end.
    prof: Vec<[Option<Vec<usize>>; 2]>,
    /// Replacement vertex list for the corner of `(face, vertex)`.
    repl: HashMap<(usize, usize), Vec<usize>>,
    surfaces: Vec<Surface>,
}

fn fmt_pt(p: Vec3) -> String {
    format!("({:.3},{:.3},{:.3})", p.x, p.y, p.z)
}

fn newell(pts: &[Vec3]) -> Vec3 {
    let mut n = Vec3::ZERO;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        n.x += (a.y - b.y) * (a.z + b.z);
        n.y += (a.z - b.z) * (a.x + b.x);
        n.z += (a.x - b.x) * (a.y + b.y);
    }
    n
}

/// Merge edge-connected coplanar faces (e.g. the triangle pairs a boolean leaves on every flat
/// face) back into single polygons so corners are classified by real faces, not triangulation.
/// A coplanar patch is only merged when its outline is a single simple loop; patches with holes
/// stay as they are.
pub(crate) fn merge_coplanar_faces(mesh: &PolyMesh) -> PolyMesh {
    let nf = mesh.faces.len();
    let normals: Vec<Vec3> = (0..nf).map(|fi| mesh.face_normal(fi)).collect();
    let adj = mesh.build_adjacency();
    let mut group = vec![usize::MAX; nf];
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for seed in 0..nf {
        if group[seed] != usize::MAX {
            continue;
        }
        let gi = groups.len();
        group[seed] = gi;
        let mut members = vec![seed];
        let mut i = 0;
        while i < members.len() {
            let f = members[i];
            i += 1;
            let fv = &mesh.faces[f].verts;
            for k in 0..fv.len() {
                let Some(ef) = adj.edge_faces.get(&edge_key(fv[k], fv[(k + 1) % fv.len()])) else {
                    continue;
                };
                for &g in ef {
                    if group[g] == usize::MAX && normals[f].dot(normals[g]) > 1.0 - 1e-9 {
                        group[g] = gi;
                        members.push(g);
                    }
                }
            }
        }
        groups.push(members);
    }

    let mut out = mesh.clone();
    out.faces.clear();
    for members in &groups {
        let first = &mesh.faces[members[0]];
        let outline = if members.len() > 1 {
            simple_outline(mesh, members)
        } else {
            None
        };
        match outline {
            Some(verts) => {
                let mut f = first.clone();
                f.verts = verts.into();
                f.uvs.clear();
                out.faces.push(f);
            }
            None => out
                .faces
                .extend(members.iter().map(|&fi| mesh.faces[fi].clone())),
        }
    }
    out
}

/// Boundary loop of a face patch, if it is exactly one simple cycle.
fn simple_outline(mesh: &PolyMesh, members: &[usize]) -> Option<Vec<usize>> {
    let mut directed: HashSet<(usize, usize)> = HashSet::new();
    for &fi in members {
        let fv = &mesh.faces[fi].verts;
        for k in 0..fv.len() {
            directed.insert((fv[k], fv[(k + 1) % fv.len()]));
        }
    }
    let mut next: HashMap<usize, usize> = HashMap::new();
    for &(a, b) in &directed {
        if !directed.contains(&(b, a)) && next.insert(a, b).is_some() {
            return None;
        }
    }
    let start = *next.keys().min()?;
    let mut loop_verts = vec![start];
    let mut cur = *next.get(&start)?;
    while cur != start {
        loop_verts.push(cur);
        cur = *next.get(&cur)?;
        if loop_verts.len() > next.len() {
            return None;
        }
    }
    (loop_verts.len() == next.len() && loop_verts.len() >= 3).then_some(loop_verts)
}

/// Round the selected edges with a constant radius `radius`, approximating each arc with `segs`
/// flat strips. See the module docs for the supported corner configurations.
pub fn fillet_edges(
    mesh: &PolyMesh,
    sel: &EdgeSelector,
    radius: f64,
    segs: usize,
    op_id: u32,
) -> Result<PolyMesh, String> {
    if !radius.is_finite() || radius <= 1e-9 {
        return Err(format!(
            "fillet: radius must be positive and finite (got {radius})"
        ));
    }
    if segs == 0 || segs > MAX_FILLET_SEGS {
        return Err(format!(
            "fillet: segs must be in 1..={MAX_FILLET_SEGS} (got {segs})"
        ));
    }
    let mut src = merge_coplanar_faces(mesh);
    src.ensure_outward_winding();
    let selected = sel.select(&src);
    if selected.is_empty() {
        return Err("fillet: edge selector matched 0 edges".into());
    }
    let bb = src.aabb();
    let scale = bb.size().len().max(1e-9);
    let mut out = src.clone();
    out.faces.clear();
    let mut b = Builder {
        src: &src,
        adj: src.build_adjacency(),
        r: radius,
        segs,
        scale,
        edges: Vec::new(),
        out,
        prof: Vec::new(),
        repl: HashMap::new(),
        surfaces: Vec::new(),
    };
    b.collect_edges(&selected)?;
    b.resolve_corners()?;
    b.build_strips()?;
    b.assemble(op_id)?;

    let mut out = b.out;
    out.compact_unused_verts();
    let inv = MeshInvariants::compute(&out);
    if !inv.is_valid_solid() {
        return Err(format!(
            "fillet: radius {radius} produced invalid geometry (WT={}, NM={}, B={}); try a smaller radius",
            inv.watertight, inv.non_manifold_edges, inv.boundary_edges
        ));
    }
    if has_self_intersections(&out) {
        return Err(format!(
            "fillet: radius {radius} does not fit this part (filleted surfaces self-intersect: radius too large, \
             or a filleted edge ends on a face nearly parallel to it); try a smaller radius"
        ));
    }
    Ok(out)
}

impl Builder<'_> {
    fn collect_edges(&mut self, selected: &[(usize, usize)]) -> Result<(), String> {
        let min_turn = MIN_TURN_DEG.to_radians();
        let max_turn = MAX_TURN_DEG.to_radians();
        for &(a, b) in selected {
            let ends = format!(
                "{}-{}",
                fmt_pt(self.src.verts[a]),
                fmt_pt(self.src.verts[b])
            );
            let faces = &self.adj.edge_faces[&edge_key(a, b)];
            if faces.len() != 2 {
                return Err(format!(
                    "fillet: edge {ends} is shared by {} face(s); fillet needs a closed manifold solid (exactly 2)",
                    faces.len()
                ));
            }
            let (f0, f1) = (faces[0], faces[1]);
            let fv = &self.src.faces[f0].verts;
            let n = fv.len();
            let (u, w) = (0..n)
                .find_map(|i| {
                    let (p, q) = (fv[i], fv[(i + 1) % n]);
                    (edge_key(p, q) == edge_key(a, b)).then_some((p, q))
                })
                .ok_or_else(|| format!("fillet: edge {ends} is inconsistent with its face"))?;
            let (n0, n1) = (self.src.face_normal(f0), self.src.face_normal(f1));
            let t = (self.src.verts[w] - self.src.verts[u]).normalized();
            let cos = n0.dot(n1);
            let phi = n0.cross(n1).dot(t).atan2(cos);
            if phi.abs() < min_turn {
                continue;
            }
            if phi.abs() > max_turn {
                return Err(format!(
                    "fillet: edge {ends} is too sharp ({:.0} deg turn, max {MAX_TURN_DEG:.0})",
                    phi.abs().to_degrees()
                ));
            }
            let sign = phi.signum();
            let c = self.src.verts[u] - (n0 + n1) * (sign * self.r / (1.0 + cos));
            self.edges.push(FilletEdge {
                u,
                w,
                f0,
                f1,
                n0,
                n1,
                sign,
                t,
                c,
            });
        }
        if self.edges.is_empty() {
            return Err(
                "fillet: selected edges all lie between (nearly) coplanar faces; nothing to round"
                    .into(),
            );
        }
        self.prof = vec![[None, None]; self.edges.len()];
        Ok(())
    }

    fn arc_pt(&self, e: &FilletEdge, i: usize) -> Vec3 {
        let t = i as f64 / self.segs as f64;
        e.c + (e.n0 * (1.0 - t) + e.n1 * t).normalized() * (e.sign * self.r)
    }

    /// Arc cross-section of edge `ei` slid along its axis onto the plane `(p0, n)`.
    fn project_profile(&self, ei: usize, p0: Vec3, n: Vec3, at: Vec3) -> Result<Vec<Vec3>, String> {
        let e = &self.edges[ei];
        let den = n.dot(e.t);
        if den.abs() < 1e-6 {
            return Err(format!(
                "fillet: unsupported corner at {}: the end face is parallel to the filleted edge",
                fmt_pt(at)
            ));
        }
        Ok((0..=self.segs)
            .map(|i| {
                let p = self.arc_pt(e, i);
                p + e.t * (n.dot(p0 - p) / den)
            })
            .collect())
    }

    fn add_pts(&mut self, pts: &[Vec3]) -> Vec<usize> {
        pts.iter().map(|&p| self.out.add_vert(p)).collect()
    }

    fn end_of(&self, ei: usize, v: usize) -> usize {
        usize::from(self.edges[ei].u != v)
    }

    /// Profile of edge `ei` at vertex `v`, ordered starting on face `from`.
    fn oriented(&self, ei: usize, v: usize, from: usize) -> Vec<usize> {
        let mut ids = self.prof[ei][self.end_of(ei, v)]
            .clone()
            .unwrap_or_default();
        if self.edges[ei].f0 != from {
            ids.reverse();
        }
        ids
    }

    fn set_prof(&mut self, ei: usize, v: usize, ids: Vec<usize>) {
        let end = self.end_of(ei, v);
        self.prof[ei][end] = Some(ids);
    }

    fn resolve_corners(&mut self) -> Result<(), String> {
        let src = self.src;
        let edge_idx: HashMap<(usize, usize), usize> = self
            .edges
            .iter()
            .enumerate()
            .map(|(i, e)| (edge_key(e.u, e.w), i))
            .collect();
        let mut affected: Vec<usize> = self.edges.iter().flat_map(|e| [e.u, e.w]).collect();
        affected.sort_unstable();
        affected.dedup();
        let affected_set: HashSet<usize> = affected.iter().copied().collect();

        let mut star: HashMap<usize, Vec<usize>> = HashMap::new();
        for (fi, f) in src.faces.iter().enumerate() {
            let touched = f.verts.iter().any(|v| affected_set.contains(v));
            if touched {
                let n = src.face_normal(fi);
                let c = src.face_centroid(fi);
                let dev = f
                    .verts
                    .iter()
                    .map(|&v| n.dot(src.verts[v] - c).abs())
                    .fold(0.0, f64::max);
                if dev > 1e-6 * self.scale {
                    return Err(format!(
                        "fillet: face near {} is not planar (deviation {dev:.2e}); only planar faces are supported",
                        fmt_pt(c)
                    ));
                }
            }
            for &v in &f.verts {
                if affected_set.contains(&v) {
                    star.entry(v).or_default().push(fi);
                }
            }
        }

        for &v in &affected {
            let at = src.verts[v];
            let faces = &star[&v];
            let mut nbrs: Vec<usize> = Vec::new();
            for &fi in faces {
                let fv = &src.faces[fi].verts;
                let n = fv.len();
                let i = fv.iter().position(|&x| x == v).unwrap_or(0);
                nbrs.push(fv[(i + n - 1) % n]);
                nbrs.push(fv[(i + 1) % n]);
            }
            nbrs.sort_unstable();
            nbrs.dedup();
            let closed = nbrs.len() == faces.len()
                && nbrs.iter().all(|&x| {
                    self.adj
                        .edge_faces
                        .get(&edge_key(v, x))
                        .is_some_and(|ef| ef.len() == 2 && ef.iter().all(|f| faces.contains(f)))
                });
            if !closed {
                return Err(format!(
                    "fillet: vertex {} is not a closed manifold corner",
                    fmt_pt(at)
                ));
            }
            let sel: Vec<usize> = nbrs
                .iter()
                .filter_map(|&x| edge_idx.get(&edge_key(v, x)).copied())
                .collect();
            match (faces.len(), sel.len()) {
                (2, 2) => self.corner_inline(v, &sel)?,
                (3, 1) => self.corner_single(v, sel[0], faces)?,
                (3, 2) => self.corner_mitre(v, &sel)?,
                (3, 3) => self.corner_sphere(v, &sel, faces)?,
                (k, m) => {
                    return Err(format!(
                        "fillet: unsupported corner at {}: {m} filleted edge(s) meet {k} faces \
                         (supported: 1-3 filleted edges at 3-face corners). Faces with holes or a pyramid-like apex \
                         are not supported; fillet before cutting holes into the filleted faces",
                        fmt_pt(at)
                    ))
                }
            }
        }
        Ok(())
    }

    fn corner_inline(&mut self, v: usize, sel: &[usize]) -> Result<(), String> {
        let (a, b) = (&self.edges[sel[0]], &self.edges[sel[1]]);
        if a.f0 != b.f0 || a.f1 != b.f1 || a.t.cross(b.t).len() > 1e-6 || a.t.dot(b.t) < 0.0 {
            return Err(format!(
                "fillet: unsupported corner at {}",
                fmt_pt(self.src.verts[v])
            ));
        }
        let (f0, f1, t) = (a.f0, a.f1, a.t);
        let at = self.src.verts[v];
        let pts = self.project_profile(sel[0], at, t, at)?;
        let ids = self.add_pts(&pts);
        for &ei in sel {
            self.set_prof(ei, v, ids.clone());
        }
        self.repl.insert((f0, v), vec![ids[0]]);
        self.repl.insert((f1, v), vec![ids[self.segs]]);
        Ok(())
    }

    fn corner_single(&mut self, v: usize, ei: usize, faces: &[usize]) -> Result<(), String> {
        let at = self.src.verts[v];
        let (f0, f1) = (self.edges[ei].f0, self.edges[ei].f1);
        let g = *faces
            .iter()
            .find(|&&f| f != f0 && f != f1)
            .ok_or("fillet: corner has no end face")?;
        let pts = self.project_profile(ei, at, self.src.face_normal(g), at)?;
        let ids = self.add_pts(&pts);
        self.set_prof(ei, v, ids.clone());
        self.repl.insert((f0, v), vec![ids[0]]);
        self.repl.insert((f1, v), vec![ids[self.segs]]);

        // The end face is notched by the projected arc, entered from whichever side its previous edge lies on.
        let fv = &self.src.faces[g].verts;
        let n = fv.len();
        let i = fv.iter().position(|&x| x == v).unwrap_or(0);
        let prev = fv[(i + n - 1) % n];
        let side = self.adj.edge_faces[&edge_key(prev, v)]
            .iter()
            .copied()
            .find(|&f| f != g);
        let mut notch = ids;
        if side == Some(f1) {
            notch.reverse();
        }
        self.repl.insert((g, v), notch);
        Ok(())
    }

    /// Ball centre of three offset planes meeting at `v` (all offset to the ball side `sign`).
    fn ball_center(&self, v: usize, sign: f64, nrm: [Vec3; 3]) -> Result<Vec3, String> {
        let at = self.src.verts[v];
        let det = nrm[0].dot(nrm[1].cross(nrm[2]));
        if det.abs() < 1e-4 {
            return Err(format!(
                "fillet: unsupported corner at {}: its faces are (nearly) coplanar",
                fmt_pt(at)
            ));
        }
        let sum = nrm[1].cross(nrm[2]) + nrm[2].cross(nrm[0]) + nrm[0].cross(nrm[1]);
        Ok(at + sum * (-sign * self.r / det))
    }

    fn corner_sphere(&mut self, v: usize, sel: &[usize], faces: &[usize]) -> Result<(), String> {
        let at = self.src.verts[v];
        let sign = self.edges[sel[0]].sign;
        if sel.iter().any(|&e| self.edges[e].sign != sign) {
            return Err(format!(
                "fillet: unsupported corner at {}: mixes convex and concave edges",
                fmt_pt(at)
            ));
        }
        let nrm = [faces[0], faces[1], faces[2]].map(|f| self.src.face_normal(f));
        let c = self.ball_center(v, sign, nrm)?;
        let tv: Vec<usize> = nrm
            .iter()
            .map(|&n| self.out.add_vert(c + n * (sign * self.r)))
            .collect();
        let tid: HashMap<usize, usize> = faces.iter().copied().zip(tv.iter().copied()).collect();
        for &ei in sel {
            let e = &self.edges[ei];
            let (f0, f1, t) = (e.f0, e.f1, e.t);
            let pts = self.project_profile(ei, c, t, at)?;
            let mut ids = vec![tid[&f0]];
            ids.extend(pts[1..self.segs].iter().map(|&p| self.out.add_vert(p)));
            ids.push(tid[&f1]);
            self.set_prof(ei, v, ids);
        }
        for (i, &f) in faces.iter().enumerate() {
            self.repl.insert((f, v), vec![tv[i]]);
        }

        let edge_between = |s: &Builder, a: usize, b: usize| {
            sel.iter().copied().find(|&e| {
                let (x, y) = (s.edges[e].f0, s.edges[e].f1);
                (x == a && y == b) || (x == b && y == a)
            })
        };
        let (fa, fb, fc) = (faces[0], faces[1], faces[2]);
        let (eab, ebc, eca) = (
            edge_between(self, fa, fb),
            edge_between(self, fb, fc),
            edge_between(self, fc, fa),
        );
        let (Some(eab), Some(ebc), Some(eca)) = (eab, ebc, eca) else {
            return Err(format!("fillet: unsupported corner at {}", fmt_pt(at)));
        };
        let arcs = [
            self.oriented(eab, v, fa),
            self.oriented(ebc, v, fb),
            self.oriented(eca, v, fc),
        ];
        let n = self.segs;
        let mut grid: HashMap<(usize, usize), usize> = HashMap::new();
        for i in 0..=n {
            for j in 0..=(n - i) {
                let id = if j == 0 {
                    arcs[0][i]
                } else if i == 0 {
                    arcs[2][n - j]
                } else if i + j == n {
                    arcs[1][n - i]
                } else {
                    let (wb, wc) = (i as f64 / n as f64, j as f64 / n as f64);
                    let d = (nrm[0] * (1.0 - wb - wc) + nrm[1] * wb + nrm[2] * wc).normalized();
                    self.out.add_vert(c + d * (sign * self.r))
                };
                grid.insert((i, j), id);
            }
        }
        for i in 0..n {
            for j in 0..(n - i) {
                let mut tris = vec![vec![grid[&(i, j)], grid[&(i + 1, j)], grid[&(i, j + 1)]]];
                if i + j + 1 < n {
                    tris.push(vec![
                        grid[&(i + 1, j)],
                        grid[&(i + 1, j + 1)],
                        grid[&(i, j + 1)],
                    ]);
                }
                for verts in tris {
                    self.surfaces.push(Surface {
                        verts,
                        center: c,
                        sign,
                        mat_face: fa,
                    });
                }
            }
        }
        Ok(())
    }

    fn corner_mitre(&mut self, v: usize, sel: &[usize]) -> Result<(), String> {
        let at = self.src.verts[v];
        let (ea, eb) = (&self.edges[sel[0]], &self.edges[sel[1]]);
        let sign = ea.sign;
        if eb.sign != sign {
            return Err(format!(
                "fillet: unsupported corner at {}: mixes convex and concave edges",
                fmt_pt(at)
            ));
        }
        let shared = [ea.f0, ea.f1]
            .into_iter()
            .find(|&f| f == eb.f0 || f == eb.f1);
        let Some(f2) = shared else {
            return Err(format!("fillet: unsupported corner at {}", fmt_pt(at)));
        };
        let fa = if ea.f0 == f2 { ea.f1 } else { ea.f0 };
        let fb = if eb.f0 == f2 { eb.f1 } else { eb.f0 };
        let far = |e: &FilletEdge| self.src.verts[if e.u == v { e.w } else { e.u }];
        let m = (far(ea) - at).normalized() - (far(eb) - at).normalized();
        if m.len() < 1e-6 {
            return Err(format!("fillet: unsupported corner at {}", fmt_pt(at)));
        }
        let m = m.normalized();
        let nrm = [fa, f2, fb].map(|f| self.src.face_normal(f));
        let c = self.ball_center(v, sign, nrm)?;

        let mut pa = self.project_profile(sel[0], c, m, at)?;
        if self.edges[sel[0]].f0 != fa {
            pa.reverse();
        }
        let mut pb = self.project_profile(sel[1], c, m, at)?;
        if self.edges[sel[1]].f0 != f2 {
            pb.reverse();
        }
        let n = self.segs;
        let tol = 1e-5 * self.r;
        if (0..=n).any(|j| (pb[j] - pa[n - j]).len() > tol) {
            return Err(format!(
                "fillet: unsupported corner at {}: the two filleted edges meet the sharp edge asymmetrically \
                 (unequal face angles); fillet all three edges or pick a symmetric selection",
                fmt_pt(at)
            ));
        }
        let ids = self.add_pts(&pa);
        let mut ids_a = ids.clone();
        if self.edges[sel[0]].f0 != fa {
            ids_a.reverse();
        }
        let mut ids_b: Vec<usize> = ids.iter().rev().copied().collect();
        if self.edges[sel[1]].f0 != f2 {
            ids_b.reverse();
        }
        self.set_prof(sel[0], v, ids_a);
        self.set_prof(sel[1], v, ids_b);
        self.repl.insert((fa, v), vec![ids[0]]);
        self.repl.insert((fb, v), vec![ids[0]]);
        self.repl.insert((f2, v), vec![ids[n]]);
        Ok(())
    }

    fn build_strips(&mut self) -> Result<(), String> {
        for ei in 0..self.edges.len() {
            let (Some(pu), Some(pw)) = (self.prof[ei][0].clone(), self.prof[ei][1].clone()) else {
                return Err("fillet: internal error: edge end left unresolved".into());
            };
            let e = &self.edges[ei];
            for i in 0..=self.segs {
                let len = (self.out.verts[pw[i]] - self.out.verts[pu[i]]).dot(e.t);
                if len <= 1e-9 * self.scale {
                    return Err(format!(
                        "fillet: radius {} is too large for the edge {}-{} (the corner setbacks consume its length)",
                        self.r,
                        fmt_pt(self.src.verts[e.u]),
                        fmt_pt(self.src.verts[e.w])
                    ));
                }
            }
            for i in 0..self.segs {
                let verts = vec![pu[i], pu[i + 1], pw[i + 1], pw[i]];
                let mid = (self.out.verts[pu[i]] + self.out.verts[pw[i + 1]]) * 0.5;
                let center = e.c + e.t * (mid - e.c).dot(e.t);
                self.surfaces.push(Surface {
                    verts,
                    center,
                    sign: e.sign,
                    mat_face: e.f0,
                });
            }
        }
        Ok(())
    }

    fn assemble(&mut self, op_id: u32) -> Result<(), String> {
        let affected: HashSet<usize> = self.edges.iter().flat_map(|e| [e.u, e.w]).collect();
        for (fi, f) in self.src.faces.iter().enumerate() {
            let mut nf = f.clone();
            if f.verts.iter().any(|v| affected.contains(v)) {
                let mut verts: Vec<usize> = Vec::with_capacity(f.verts.len() + 4);
                for &v in &f.verts {
                    match self.repl.get(&(fi, v)) {
                        Some(r) => verts.extend(r.iter().copied()),
                        None if affected.contains(&v) => {
                            return Err("fillet: internal error: corner left unresolved".into())
                        }
                        None => verts.push(v),
                    }
                }
                verts.dedup();
                while verts.len() > 1 && verts.first() == verts.last() {
                    verts.pop();
                }
                let pts: Vec<Vec3> = verts.iter().map(|&v| self.out.verts[v]).collect();
                if verts.len() < 3
                    || newell(&pts).dot(self.src.face_normal(fi)) <= 1e-9 * self.scale * self.scale
                {
                    return Err(format!(
                        "fillet: radius {} is too large: the face near {} collapses",
                        self.r,
                        fmt_pt(self.src.face_centroid(fi))
                    ));
                }
                nf.verts = verts.into();
                nf.uvs.clear();
            }
            self.out.faces.push(nf);
        }
        for s in std::mem::take(&mut self.surfaces) {
            let mut verts = s.verts;
            let pts: Vec<Vec3> = verts.iter().map(|&v| self.out.verts[v]).collect();
            let centroid = pts.iter().fold(Vec3::ZERO, |a, &p| a + p) / pts.len() as f64;
            if newell(&pts).dot(centroid - s.center) * s.sign < 0.0 {
                verts.reverse();
            }
            let fi = self.out.add_face(verts, op_id, Some("fillet"));
            self.out.faces[fi].mat_id = self.src.faces[s.mat_face].mat_id;
        }
        Ok(())
    }
}
