//! Triangle-triangle intersection queries, self-intersection detection and solid-angle winding
//! numbers.

use glam::{DVec2, DVec3};

use crate::topology::has_distinct_corners;
use crate::{Aabb, Bvh, TriMesh};

/// Geometric tolerance for self-intersection checks (mm).
const INTERSECT_TOL: f64 = 1e-10;
/// Cosine threshold for treating two unit normals as parallel / coplanar.
const COPLANAR_COS: f64 = 1.0 - 1e-8;

impl TriMesh {
    /// Returns every pair of triangles `[i, j]` (`i < j`) that improperly intersect each other.
    ///
    /// Shared vertices and shared edges of adjacent manifold faces are allowed; duplicate faces,
    /// 180-degree folds onto a shared edge, opposite edges piercing a vertex-adjacent face and
    /// crossings between disjoint faces are reported.
    pub fn self_intersections(&self) -> Vec<[u32; 2]> {
        let mut pairs = Vec::new();
        self.find_self_intersections(false, &mut pairs);
        pairs
    }

    /// Whether the mesh contains any improper triangle-triangle self-intersection.
    pub fn has_self_intersections(&self) -> bool {
        let mut pairs = Vec::new();
        self.find_self_intersections(true, &mut pairs);
        !pairs.is_empty()
    }

    fn find_self_intersections(&self, stop_at_first: bool, out: &mut Vec<[u32; 2]>) {
        let n = self.triangles.len();
        if n < 2 {
            return;
        }
        let normals: Vec<Option<DVec3>> = (0..n)
            .map(|i| {
                let tri = self.triangles[i];
                if !has_distinct_corners(&tri)
                    || tri.iter().any(|&v| v as usize >= self.positions.len())
                {
                    return None;
                }
                let cross = self.triangle_cross(i);
                let len = cross.length();
                (len.is_finite() && len > 1e-12).then(|| cross / len)
            })
            .collect();
        let bvh = Bvh::build(self);
        let mut candidates = Vec::new();
        for (i, &normal) in normals.iter().enumerate() {
            let Some(n1) = normal else {
                continue;
            };
            let query = triangle_aabb(self.triangle(i), INTERSECT_TOL * 10.0);
            candidates.clear();
            bvh.query_aabb(query, |j| {
                if j as usize > i {
                    candidates.push(j);
                }
            });
            for &j in &candidates {
                let Some(n2) = normals[j as usize] else {
                    continue;
                };
                if triangles_intersect_pair(self, i, j as usize, n1, n2) {
                    out.push([i as u32, j]);
                    if stop_at_first {
                        return;
                    }
                }
            }
        }
    }
}

pub(crate) fn triangle_aabb([a, b, c]: [DVec3; 3], pad: f64) -> Aabb {
    let p = DVec3::splat(pad);
    Aabb {
        min: a.min(b).min(c) - p,
        max: a.max(b).max(c) + p,
    }
}

/// Right-handed orthonormal basis `(u, v)` in the plane perpendicular to unit `normal`, so
/// `u × v = normal`.
pub(crate) fn tangent_basis(normal: DVec3) -> (DVec3, DVec3) {
    let seed = if normal.x.abs() < 0.9 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let u = normal.cross(seed).normalize();
    let v = normal.cross(u).normalize();
    (u, v)
}

/// Minimum signed inward Euclidean distance (mm) from the projection of `p` onto `tri`'s plane
/// to each of `tri`'s three edges. Positive strictly inside `tri`, negative outside.
pub(crate) fn point_in_triangle_margin(p: DVec3, tri: [DVec3; 3], normal: DVec3) -> f64 {
    let mut min_dist = f64::INFINITY;
    for k in 0..3 {
        let a = tri[k];
        let b = tri[(k + 1) % 3];
        let edge = b - a;
        let len = edge.length();
        if len <= 0.0 {
            return f64::NEG_INFINITY;
        }
        let inward = normal.cross(edge / len);
        let d = (p - a).dot(inward);
        if d < min_dist {
            min_dist = d;
        }
    }
    min_dist
}

/// Whether the 2D projection of segment `(p, q)` onto `tri`'s plane intersects or comes within
/// `tol` of `tri`.
pub(crate) fn segment_near_triangle_2d(
    p: DVec3,
    q: DVec3,
    tri: [DVec3; 3],
    normal: DVec3,
    tol: f64,
) -> bool {
    if point_in_triangle_margin(p, tri, normal) >= -tol
        || point_in_triangle_margin(q, tri, normal) >= -tol
    {
        return true;
    }
    let origin = tri[0];
    let (u, v) = tangent_basis(normal);
    let proj = |pt: DVec3| {
        let d = pt - origin;
        DVec2::new(d.dot(u), d.dot(v))
    };
    let p2 = proj(p);
    let q2 = proj(q);
    let t2 = [proj(tri[0]), proj(tri[1]), proj(tri[2])];
    let tol_sq = tol * tol;
    for k in 0..3 {
        if segment_segment_distance_sq_2d(p2, q2, t2[k], t2[(k + 1) % 3]) <= tol_sq {
            return true;
        }
    }
    false
}

/// Exact generalized winding number of a closed outward-wound mesh at `point` using Van Oosterom
/// and Strackee's solid-angle formula (1983). Evaluates to `~1.0` strictly inside and `~0.0`
/// strictly outside.
pub(crate) fn solid_angle_winding_number(mesh: &TriMesh, point: DVec3) -> f64 {
    let mut total = 0.0;
    for tri in &mesh.triangles {
        let a = mesh.positions[tri[0] as usize] - point;
        let b = mesh.positions[tri[1] as usize] - point;
        let c = mesh.positions[tri[2] as usize] - point;
        let la = a.length();
        let lb = b.length();
        let lc = c.length();
        if la == 0.0 || lb == 0.0 || lc == 0.0 {
            continue;
        }
        let numer = a.dot(b.cross(c));
        let denom = la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb;
        total += 2.0 * numer.atan2(denom);
    }
    total / (4.0 * std::f64::consts::PI)
}

fn triangles_intersect_pair(mesh: &TriMesh, t1: usize, t2: usize, n1: DVec3, n2: DVec3) -> bool {
    let i1 = mesh.triangles[t1];
    let i2 = mesh.triangles[t2];
    let mut shared = [0u32; 3];
    let mut shared_count = 0usize;
    for &v in &i1 {
        if i2.contains(&v) {
            shared[shared_count] = v;
            shared_count += 1;
        }
    }
    match shared_count {
        3 => true,
        2 => {
            let (s0, s1) = (shared[0], shared[1]);
            let o1 = *i1.iter().find(|&&v| v != s0 && v != s1).unwrap();
            let o2 = *i2.iter().find(|&&v| v != s0 && v != s1).unwrap();
            let (p_s0, p_s1) = (mesh.positions[s0 as usize], mesh.positions[s1 as usize]);
            let (p_o1, p_o2) = (mesh.positions[o1 as usize], mesh.positions[o2 as usize]);
            if n1.dot(n2).abs() < COPLANAR_COS || (p_o2 - p_s0).dot(n1).abs() > INTERSECT_TOL {
                return false;
            }
            let edge = (p_s1 - p_s0).normalize_or_zero();
            let perp = n1.cross(edge);
            let d1 = (p_o1 - p_s0).dot(perp);
            let d2 = (p_o2 - p_s0).dot(perp);
            d1 * d2 > INTERSECT_TOL * INTERSECT_TOL
        }
        1 => {
            let sv = shared[0];
            let opp = |tri: [u32; 3]| -> [u32; 2] {
                let mut out = [0u32; 2];
                let mut k = 0;
                for v in tri {
                    if v != sv {
                        out[k] = v;
                        k += 1;
                    }
                }
                out
            };
            let [a1, a2] = opp(i1);
            let [b1, b2] = opp(i2);
            let p_sv = mesh.positions[sv as usize];
            let (p_a1, p_a2) = (mesh.positions[a1 as usize], mesh.positions[a2 as usize]);
            let (p_b1, p_b2) = (mesh.positions[b1 as usize], mesh.positions[b2 as usize]);
            if n1.dot(n2).abs() >= COPLANAR_COS
                && (p_b1 - p_sv).dot(n1).abs() <= INTERSECT_TOL
                && (p_b2 - p_sv).dot(n1).abs() <= INTERSECT_TOL
            {
                let (u, v) = tangent_basis(n1);
                let proj = |p: DVec3| {
                    let d = p - p_sv;
                    DVec2::new(d.dot(u), d.dot(v))
                };
                return coplanar_shared_vertex_overlap(
                    proj(p_a1),
                    proj(p_a2),
                    proj(p_b1),
                    proj(p_b2),
                );
            }
            let tri1 = mesh.triangle(t1);
            let tri2 = mesh.triangle(t2);
            segment_intersects_triangle(p_a1, p_a2, tri2, n2, INTERSECT_TOL)
                || segment_intersects_triangle(p_b1, p_b2, tri1, n1, INTERSECT_TOL)
        }
        _ => {
            let tri1 = mesh.triangle(t1);
            let tri2 = mesh.triangle(t2);
            let d1 = tri2.map(|p| (p - tri1[0]).dot(n1));
            if d1.iter().all(|&d| d > INTERSECT_TOL) || d1.iter().all(|&d| d < -INTERSECT_TOL) {
                return false;
            }
            let d2 = tri1.map(|p| (p - tri2[0]).dot(n2));
            if d2.iter().all(|&d| d > INTERSECT_TOL) || d2.iter().all(|&d| d < -INTERSECT_TOL) {
                return false;
            }
            if n1.dot(n2).abs() >= COPLANAR_COS && d1.iter().all(|&d| d.abs() <= INTERSECT_TOL) {
                return triangles_overlap_2d(tri1, n1, tri2, n2, INTERSECT_TOL);
            }
            for k in 0..3 {
                if segment_intersects_triangle(tri1[k], tri1[(k + 1) % 3], tri2, n2, INTERSECT_TOL)
                    || segment_intersects_triangle(
                        tri2[k],
                        tri2[(k + 1) % 3],
                        tri1,
                        n1,
                        INTERSECT_TOL,
                    )
                {
                    return true;
                }
            }
            false
        }
    }
}

fn segment_intersects_triangle(
    p: DVec3,
    q: DVec3,
    tri: [DVec3; 3],
    normal: DVec3,
    tol: f64,
) -> bool {
    let dp = (p - tri[0]).dot(normal);
    let dq = (q - tri[0]).dot(normal);
    if (dp > tol && dq > tol) || (dp < -tol && dq < -tol) {
        return false;
    }
    if dp.abs() <= tol && dq.abs() <= tol {
        return segment_near_triangle_2d(p, q, tri, normal, tol);
    }
    let t = (dp / (dp - dq)).clamp(0.0, 1.0);
    let x = p + (q - p) * t;
    point_in_triangle_margin(x, tri, normal) >= -tol
}

/// Whether two coplanar triangles sharing the origin `(0, 0)` overlap in interior area.
fn coplanar_shared_vertex_overlap(
    mut a1: DVec2,
    mut a2: DVec2,
    mut b1: DVec2,
    mut b2: DVec2,
) -> bool {
    if a1.perp_dot(a2) < 0.0 {
        std::mem::swap(&mut a1, &mut a2);
    }
    if b1.perp_dot(b2) < 0.0 {
        std::mem::swap(&mut b1, &mut b2);
    }
    let Some(ua1) = a1.try_normalize() else {
        return false;
    };
    let Some(ua2) = a2.try_normalize() else {
        return false;
    };
    let Some(ub1) = b1.try_normalize() else {
        return false;
    };
    let Some(ub2) = b2.try_normalize() else {
        return false;
    };
    let in_wedge = |r: DVec2, w1: DVec2, w2: DVec2| {
        const EPS: f64 = 1e-9;
        w1.perp_dot(r) > EPS && r.perp_dot(w2) > EPS
    };
    let bisector =
        |w1: DVec2, w2: DVec2| (w1 + w2).try_normalize().unwrap_or(DVec2::new(-w1.y, w1.x));
    in_wedge(ua1, ub1, ub2)
        || in_wedge(ua2, ub1, ub2)
        || in_wedge(ub1, ua1, ua2)
        || in_wedge(ub2, ua1, ua2)
        || in_wedge(bisector(ua1, ua2), ub1, ub2)
        || in_wedge(bisector(ub1, ub2), ua1, ua2)
}

fn triangles_overlap_2d(
    tri1: [DVec3; 3],
    n1: DVec3,
    tri2: [DVec3; 3],
    n2: DVec3,
    tol: f64,
) -> bool {
    if tri1
        .iter()
        .any(|&p| point_in_triangle_margin(p, tri2, n2) >= -tol)
        || tri2
            .iter()
            .any(|&p| point_in_triangle_margin(p, tri1, n1) >= -tol)
    {
        return true;
    }
    let origin = tri1[0];
    let (u, v) = tangent_basis(n1);
    let proj = |p: DVec3| {
        let d = p - origin;
        DVec2::new(d.dot(u), d.dot(v))
    };
    let a = tri1.map(proj);
    let b = tri2.map(proj);
    let tol_sq = tol * tol;
    for i in 0..3 {
        for j in 0..3 {
            if segment_segment_distance_sq_2d(a[i], a[(i + 1) % 3], b[j], b[(j + 1) % 3]) <= tol_sq
            {
                return true;
            }
        }
    }
    false
}

/// Squared Euclidean distance between two 2D closed segments `[a0, a1]` and `[b0, b1]`.
pub(crate) fn segment_segment_distance_sq_2d(a0: DVec2, a1: DVec2, b0: DVec2, b1: DVec2) -> f64 {
    if segments_cross_2d(a0, a1, b0, b1) {
        return 0.0;
    }
    point_segment_distance_sq_2d(a0, b0, b1)
        .min(point_segment_distance_sq_2d(a1, b0, b1))
        .min(point_segment_distance_sq_2d(b0, a0, a1))
        .min(point_segment_distance_sq_2d(b1, a0, a1))
}

fn segments_cross_2d(a0: DVec2, a1: DVec2, b0: DVec2, b1: DVec2) -> bool {
    // Separate segments on one line have only rounding noise for orientations below.
    if a0.min(a1).cmpgt(b0.max(b1)).any() || b0.min(b1).cmpgt(a0.max(a1)).any() {
        return false;
    }
    let ab = a1 - a0;
    let cd = b1 - b0;
    let o1 = ab.perp_dot(b0 - a0);
    let o2 = ab.perp_dot(b1 - a0);
    let o3 = cd.perp_dot(a0 - b0);
    let o4 = cd.perp_dot(a1 - b0);
    (o1 * o2 < 0.0) && (o3 * o4 < 0.0)
}

fn point_segment_distance_sq_2d(p: DVec2, a: DVec2, b: DVec2) -> f64 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq == 0.0 {
        return p.distance_squared(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance_squared(a + ab * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{cube, unit_tetrahedron};

    #[test]
    fn clean_meshes_have_no_self_intersections() {
        for mesh in [
            TriMesh::default(),
            unit_tetrahedron(),
            cube(2.0),
            TriMesh::uv_sphere(3.0, 24, 12),
        ] {
            assert!(!mesh.has_self_intersections());
            assert!(mesh.self_intersections().is_empty());
        }
    }

    #[test]
    fn overlapping_cubes_in_one_mesh_report_self_intersections() {
        let mut a = cube(2.0);
        let mut b = cube(2.0);
        for p in &mut b.positions {
            *p += DVec3::new(1.0, 0.5, 0.5);
        }
        a.merge(&b);
        assert!(a.has_self_intersections());
        assert!(!a.self_intersections().is_empty());
    }

    #[test]
    fn folded_adjacent_triangles_are_detected() {
        // Two triangles sharing edge 0-1 folded 180 degrees onto the same side.
        let mesh = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::new(0.5, 0.8, 0.0)],
            vec![[0, 1, 2], [1, 0, 3]],
        );
        assert_eq!(mesh.self_intersections(), vec![[0, 1]]);
        // Flat quad on opposite sides of the shared edge is clean.
        let flat = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::new(1.0, 1.0, 0.0)],
            vec![[0, 1, 2], [2, 1, 3]],
        );
        assert!(!flat.has_self_intersections());
    }

    #[test]
    fn separate_triangles_with_edges_on_one_line_do_not_intersect() {
        // Two faces of one flat facet after `f32` rounding: an edge of each lies on the same line,
        // 0.10 mm apart, so every orientation test of the two edges is rounding noise.
        let mesh = TriMesh::new(
            [
                [40.998_344_f32, -22.811_756, 20.673_16],
                [41.032_29, -22.804_455, 20.577_37],
                [40.979_15, -22.841_39, 20.657_455],
                [40.867_603, -22.968_48, 20.689_762],
                [40.872_864, -22.915_262, 20.817_627],
                [40.926_006, -22.878_326, 20.737_541],
            ]
            .map(|p| glam::Vec3::from(p).as_dvec3())
            .to_vec(),
            vec![[0, 1, 2], [3, 4, 5]],
        );
        assert!(!mesh.has_self_intersections());
    }

    #[test]
    fn shared_vertex_piercing_and_duplicate_triangles_are_detected() {
        // Two triangles sharing vertex 0 where the opposite edge of triangle 1 pierces triangle 0.
        let piercing = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::new(2.0, -1.0, 0.0),
                DVec3::new(2.0, 1.0, 0.0),
                DVec3::new(1.0, 0.0, -1.0),
                DVec3::new(1.0, 0.0, 1.0),
            ],
            vec![[0, 1, 2], [0, 3, 4]],
        );
        assert_eq!(piercing.self_intersections(), vec![[0, 1]]);

        let duplicate = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y],
            vec![[0, 1, 2], [0, 2, 1]],
        );
        assert_eq!(duplicate.self_intersections(), vec![[0, 1]]);
    }

    #[test]
    fn solid_angle_winding_number_distinguishes_inside_and_outside() {
        let mesh = cube(2.0);
        assert!((solid_angle_winding_number(&mesh, DVec3::splat(1.0)) - 1.0).abs() < 1e-12);
        assert!((solid_angle_winding_number(&mesh, DVec3::new(0.2, 1.8, 0.5)) - 1.0).abs() < 1e-12);
        assert!(solid_angle_winding_number(&mesh, DVec3::new(3.0, 1.0, 1.0)).abs() < 1e-12);
        assert!(solid_angle_winding_number(&mesh, DVec3::new(-0.1, 1.0, 1.0)).abs() < 1e-12);
    }
}
