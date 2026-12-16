//! Triangle-triangle intersection and mesh self-intersection detection.

use glam::{DVec2, DVec3};

use crate::bvh::triangle_bounds;
use crate::{Bvh, TriMesh};

impl Bvh {
    /// Returns every distinct triangle pair `(i, j)` with `i < j` whose interiors genuinely
    /// intersect (excluding valid shared vertices/edges between adjacent faces).
    pub fn self_intersecting_pairs(&self, mesh: &TriMesh) -> Vec<(u32, u32)> {
        let n = mesh.triangles.len();
        if n < 2 {
            return Vec::new();
        }
        let mut pairs = Vec::new();
        for (i, &tri_i) in mesh.triangles.iter().enumerate() {
            if !valid_triangle(mesh, tri_i) {
                continue;
            }
            let pts_i = tri_i.map(|v| mesh.positions[v as usize]);
            if (pts_i[1] - pts_i[0])
                .cross(pts_i[2] - pts_i[0])
                .length_squared()
                < 1e-24
            {
                continue;
            }
            let query = triangle_bounds(pts_i);
            let i_u32 = i as u32;
            self.query_aabb(query, |j| {
                if j > i_u32 && mesh_triangles_intersect(mesh, i_u32, j) {
                    pairs.push((i_u32, j));
                }
            });
        }
        pairs.sort_unstable();
        pairs
    }
}

impl TriMesh {
    /// Returns every distinct triangle pair `(i, j)` with `i < j` that self-intersects.
    pub fn self_intersecting_pairs(&self) -> Vec<(u32, u32)> {
        let bvh = Bvh::build(self);
        bvh.self_intersecting_pairs(self)
    }
}

/// Tests whether two 3D triangles strictly intersect in their interiors (excluding mere boundary
/// touching along an edge or vertex). Returns `false` for degenerate or non-finite triangles.
pub fn triangles_intersect(p1: [DVec3; 3], p2: [DVec3; 3]) -> bool {
    if !p1.iter().chain(&p2).all(|p| p.is_finite()) {
        return false;
    }
    let Some((n1, n2, eps)) = triangle_planes(p1, p2) else {
        return false;
    };
    disjoint_triangles_intersect(p1, p2, n1, n2, eps)
}

fn valid_triangle(mesh: &TriMesh, tri: [u32; 3]) -> bool {
    tri[0] != tri[1]
        && tri[1] != tri[2]
        && tri[0] != tri[2]
        && tri.iter().all(|&v| {
            mesh.positions
                .get(v as usize)
                .is_some_and(|p| p.is_finite())
        })
}

fn max_edge_len(p: [DVec3; 3]) -> f64 {
    p[0].distance(p[1])
        .max(p[1].distance(p[2]))
        .max(p[2].distance(p[0]))
}

fn triangle_planes(p1: [DVec3; 3], p2: [DVec3; 3]) -> Option<(DVec3, DVec3, f64)> {
    let cross1 = (p1[1] - p1[0]).cross(p1[2] - p1[0]);
    let cross2 = (p2[1] - p2[0]).cross(p2[2] - p2[0]);
    let len1 = cross1.length();
    let len2 = cross2.length();
    if !len1.is_finite() || !len2.is_finite() || len1 < 1e-12 || len2 < 1e-12 {
        return None;
    }
    let scale = max_edge_len(p1).max(max_edge_len(p2));
    if !scale.is_finite() || scale < 1e-12 {
        return None;
    }
    let eps = scale * 1e-7 + 1e-12;
    Some((cross1 / len1, cross2 / len2, eps))
}

fn mesh_triangles_intersect(mesh: &TriMesh, ti: u32, tj: u32) -> bool {
    let t1 = mesh.triangles[ti as usize];
    let t2 = mesh.triangles[tj as usize];
    if !valid_triangle(mesh, t1) || !valid_triangle(mesh, t2) {
        return false;
    }
    let p1 = t1.map(|v| mesh.positions[v as usize]);
    let p2 = t2.map(|v| mesh.positions[v as usize]);
    let Some((n1, n2, eps)) = triangle_planes(p1, p2) else {
        return false;
    };

    let mut shared = [0u32; 3];
    let mut shared_count = 0usize;
    for &v in &t1 {
        if t2.contains(&v) {
            shared[shared_count] = v;
            shared_count += 1;
        }
    }

    match shared_count {
        // Duplicate triangle occupying the exact same 3 vertices.
        3 => true,
        // Shared edge: only intersects if coplanar and folded onto the same side of the edge.
        2 => {
            let [u, v] = [shared[0], shared[1]];
            let w1 = *t1.iter().find(|&&x| x != u && x != v).unwrap();
            let w2 = *t2.iter().find(|&&x| x != u && x != v).unwrap();
            let pu = mesh.positions[u as usize];
            let pv = mesh.positions[v as usize];
            let pw1 = mesh.positions[w1 as usize];
            let pw2 = mesh.positions[w2 as usize];
            if n1.cross(n2).length() >= 1e-5 || (pw2 - pu).dot(n1).abs() > eps {
                return false;
            }
            let e = pv - pu;
            let e_len2 = e.length_squared();
            if e_len2 < 1e-24 {
                return false;
            }
            let d1 = (pw1 - pu) - e * ((pw1 - pu).dot(e) / e_len2);
            let d2 = (pw2 - pu) - e * ((pw2 - pu).dot(e) / e_len2);
            d1.dot(d2) > eps * eps
        }
        // Shared vertex: check coplanar overlap or opposite-edge piercing beyond the vertex.
        1 => {
            let v = shared[0];
            let pv = mesh.positions[v as usize];
            let a_other = other_two(t1, v, &mesh.positions);
            let b_other = other_two(t2, v, &mesh.positions);
            let dir = n1.cross(n2);
            if dir.length() < 1e-10 {
                return coplanar_triangles_overlap_2d(p1, p2, n1, eps);
            }
            let da1 = (a_other[0] - pv).dot(n2);
            let da2 = (a_other[1] - pv).dot(n2);
            let db1 = (b_other[0] - pv).dot(n1);
            let db2 = (b_other[1] - pv).dot(n1);
            let t1_straddles = (da1 > eps && da2 < -eps) || (da1 < -eps && da2 > eps);
            let t2_straddles = (db1 > eps && db2 < -eps) || (db1 < -eps && db2 > eps);
            if !t1_straddles && !t2_straddles {
                return false;
            }
            let q1 = if t1_straddles {
                a_other[0] + (a_other[1] - a_other[0]) * (da1 / (da1 - da2))
            } else if da1.abs() <= eps {
                a_other[0]
            } else if da2.abs() <= eps {
                a_other[1]
            } else {
                return false;
            };
            let q2 = if t2_straddles {
                b_other[0] + (b_other[1] - b_other[0]) * (db1 / (db1 - db2))
            } else if db1.abs() <= eps {
                b_other[0]
            } else if db2.abs() <= eps {
                b_other[1]
            } else {
                return false;
            };
            (q1 - pv).dot(q2 - pv) > eps * eps
        }
        _ => disjoint_triangles_intersect(p1, p2, n1, n2, eps),
    }
}

fn other_two(tri: [u32; 3], shared: u32, positions: &[DVec3]) -> [DVec3; 2] {
    let mut out = [DVec3::ZERO; 2];
    let mut k = 0;
    for &v in &tri {
        if v != shared && k < 2 {
            out[k] = positions[v as usize];
            k += 1;
        }
    }
    out
}

fn disjoint_triangles_intersect(
    p1: [DVec3; 3],
    p2: [DVec3; 3],
    n1: DVec3,
    n2: DVec3,
    eps: f64,
) -> bool {
    let da = p1.map(|p| (p - p2[0]).dot(n2));
    if da.iter().all(|&d| d > eps) || da.iter().all(|&d| d < -eps) {
        return false;
    }
    let db = p2.map(|p| (p - p1[0]).dot(n1));
    if db.iter().all(|&d| d > eps) || db.iter().all(|&d| d < -eps) {
        return false;
    }
    let dir = n1.cross(n2);
    if dir.length() < 1e-10 {
        return coplanar_triangles_overlap_2d(p1, p2, n1, eps);
    }
    // Non-coplanar triangles only intersect in an interior point if at least one strictly
    // straddles the other's supporting plane.
    let t1_straddles = da.iter().any(|&d| d > eps) && da.iter().any(|&d| d < -eps);
    let t2_straddles = db.iter().any(|&d| d > eps) && db.iter().any(|&d| d < -eps);
    if !t1_straddles && !t2_straddles {
        return false;
    }
    let d_unit = dir.normalize();
    let Some((lo1, hi1)) = plane_slice_interval(p1, da, d_unit, eps) else {
        return false;
    };
    let Some((lo2, hi2)) = plane_slice_interval(p2, db, d_unit, eps) else {
        return false;
    };
    lo1.max(lo2) < hi1.min(hi2) - eps
}

fn plane_slice_interval(p: [DVec3; 3], d: [f64; 3], d_unit: DVec3, eps: f64) -> Option<(f64, f64)> {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut any = false;
    for i in 0..3 {
        let j = (i + 1) % 3;
        if d[i].abs() <= eps {
            let s = p[i].dot(d_unit);
            lo = lo.min(s);
            hi = hi.max(s);
            any = true;
        }
        if (d[i] > eps && d[j] < -eps) || (d[i] < -eps && d[j] > eps) {
            let t = d[i] / (d[i] - d[j]);
            let hit = p[i] + (p[j] - p[i]) * t;
            let s = hit.dot(d_unit);
            lo = lo.min(s);
            hi = hi.max(s);
            any = true;
        }
    }
    any.then_some((lo, hi))
}

/// Separating-axis test in 2D after projecting onto the plane perpendicular to `n`'s dominant
/// coordinate axis. Returns `true` iff the two triangles have strictly overlapping 2D interiors.
fn coplanar_triangles_overlap_2d(p1: [DVec3; 3], p2: [DVec3; 3], n: DVec3, eps: f64) -> bool {
    let drop = n.abs().max_position();
    let project = |p: DVec3| match drop {
        0 => DVec2::new(p.y, p.z),
        1 => DVec2::new(p.x, p.z),
        _ => DVec2::new(p.x, p.y),
    };
    let a = p1.map(project);
    let b = p2.map(project);
    for tri in [a, b] {
        for i in 0..3 {
            let edge = tri[(i + 1) % 3] - tri[i];
            let axis = DVec2::new(-edge.y, edge.x);
            let len = axis.length();
            if len < 1e-12 {
                continue;
            }
            let axis = axis / len;
            let (min_a, max_a) = project_interval_2d(a, axis);
            let (min_b, max_b) = project_interval_2d(b, axis);
            if max_a <= min_b + eps || max_b <= min_a + eps {
                return false;
            }
        }
    }
    true
}

fn project_interval_2d(tri: [DVec2; 3], axis: DVec2) -> (f64, f64) {
    let p0 = tri[0].dot(axis);
    let p1 = tri[1].dot(axis);
    let p2 = tri[2].dot(axis);
    (p0.min(p1).min(p2), p0.max(p1).max(p2))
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
            assert!(
                mesh.self_intersecting_pairs().is_empty(),
                "unexpected self-intersection on clean mesh"
            );
        }
    }

    #[test]
    fn open_box_and_unwelded_box_have_no_self_intersections() {
        let mut open = cube(2.0);
        open.triangles.truncate(10);
        assert!(open.self_intersecting_pairs().is_empty());

        // Duplicate every vertex so adjacent cube faces share no vertex indices.
        let src = cube(2.0);
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for tri in &src.triangles {
            let base = positions.len() as u32;
            for &v in tri {
                positions.push(src.positions[v as usize]);
            }
            triangles.push([base, base + 1, base + 2]);
        }
        let unwelded = TriMesh::new(positions, triangles);
        assert!(unwelded.self_intersecting_pairs().is_empty());
    }

    #[test]
    fn crossing_triangles_are_detected() {
        let mesh = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
                DVec3::new(0.5, 0.5, -1.0),
                DVec3::new(0.5, 0.5, 1.0),
                DVec3::new(2.0, 2.0, 0.0),
            ],
            vec![[0, 1, 2], [3, 4, 5]],
        );
        assert_eq!(mesh.self_intersecting_pairs(), vec![(0, 1)]);
        assert!(triangles_intersect(mesh.triangle(0), mesh.triangle(1)));
    }

    #[test]
    fn coplanar_folded_edge_and_shared_vertex_piercing_are_detected() {
        // Two coplanar triangles sharing edge 0-1, folded onto the same side.
        let folded = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(1.0, 2.0, 0.0),
                DVec3::new(1.0, 1.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 1, 3]],
        );
        assert_eq!(folded.self_intersecting_pairs(), vec![(0, 1)]);

        // Two non-coplanar triangles sharing vertex 0 where the second pierces the first.
        let piercing = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
                DVec3::new(0.5, 0.5, -1.0),
                DVec3::new(0.5, 0.5, 1.0),
            ],
            vec![[0, 1, 2], [0, 3, 4]],
        );
        assert_eq!(piercing.self_intersecting_pairs(), vec![(0, 1)]);
    }

    #[test]
    fn pinched_box_self_intersects() {
        let mut mesh = cube(2.0);
        // Push one top corner down through the bottom face.
        mesh.positions[7].z = -1.0;
        assert!(!mesh.self_intersecting_pairs().is_empty());
    }

    #[test]
    fn degenerate_triangles_do_not_panic_or_false_positive() {
        let mesh = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::X * 2.0, DVec3::Y],
            vec![[0, 1, 2], [0, 0, 3], [0, 1, 3]],
        );
        assert!(mesh.self_intersecting_pairs().is_empty());
    }
}
