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
        let mut contacts = Vec::new();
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
                if j <= i_u32 {
                    return;
                }
                if mesh_triangles_intersect(mesh, i_u32, j) {
                    pairs.push((i_u32, j));
                } else {
                    push_edge_contacts(mesh, i_u32, j, &mut contacts);
                }
            });
        }
        push_edge_crossings(contacts, &mut pairs);
        pairs.sort_unstable();
        pairs.dedup();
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
/// touching along an edge or vertex, on either triangle's boundary). Returns `false` for degenerate
/// or non-finite triangles.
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
            let da1 = (a_other[0] - pv).dot(n2);
            let da2 = (a_other[1] - pv).dot(n2);
            let db1 = (b_other[0] - pv).dot(n1);
            let db2 = (b_other[1] - pv).dot(n1);
            if let Some(n) = coplanar_normal(
                dir,
                da1.abs() <= eps && da2.abs() <= eps,
                db1.abs() <= eps && db2.abs() <= eps,
                n1,
                n2,
            ) {
                return coplanar_triangles_overlap_2d(p1, p2, n, eps);
            }
            // A real crossing needs both triangles to straddle: one alone passes beside the other.
            let t1_straddles = (da1 > eps && da2 < -eps) || (da1 < -eps && da2 > eps);
            let t2_straddles = (db1 > eps && db2 < -eps) || (db1 < -eps && db2 > eps);
            if !t1_straddles || !t2_straddles {
                return false;
            }
            let q1 = a_other[0] + (a_other[1] - a_other[0]) * (da1 / (da1 - da2));
            let q2 = b_other[0] + (b_other[1] - b_other[0]) * (db1 / (db1 - db2));
            (q1 - pv).dot(q2 - pv) > eps * eps
        }
        _ => disjoint_triangles_intersect(p1, p2, n1, n2, eps),
    }
}

/// Edge `edge` of triangle `other` lies in the plane of `face` and runs through its interior, with
/// the rest of `other` strictly on one side of that plane.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct EdgeContact {
    face: u32,
    edge: [u32; 2],
    above: bool,
    other: u32,
}

/// Records the edges of either triangle that lie in the other's interior. Such a pair alone only
/// touches; whether the surface passes through depends on the edge's other triangles.
fn push_edge_contacts(mesh: &TriMesh, ti: u32, tj: u32, contacts: &mut Vec<EdgeContact>) {
    let pi = mesh.triangle(ti as usize);
    let pj = mesh.triangle(tj as usize);
    let Some((ni, nj, eps)) = triangle_planes(pi, pj) else {
        return;
    };
    for (face, pf, nf, other, po) in [(ti, pi, ni, tj, pj), (tj, pj, nj, ti, pi)] {
        let d = po.map(|p| (p - pf[0]).dot(nf));
        for apex in 0..3 {
            let (a, b) = ((apex + 1) % 3, (apex + 2) % 3);
            if d[a].abs() <= eps
                && d[b].abs() <= eps
                && d[apex].abs() > eps
                && in_plane_segment_enters(pf, nf, po[a], po[b], eps)
            {
                let tri = mesh.triangles[other as usize];
                contacts.push(EdgeContact {
                    face,
                    edge: [tri[a].min(tri[b]), tri[a].max(tri[b])],
                    above: d[apex] > 0.0,
                    other,
                });
            }
        }
    }
}

/// Adds the pairs of every recorded edge whose triangles lie on both sides of the face: the mesh
/// passes through the face exactly along that edge, so no single pair of triangles crosses.
fn push_edge_crossings(mut contacts: Vec<EdgeContact>, pairs: &mut Vec<(u32, u32)>) {
    contacts.sort_unstable();
    for group in contacts.chunk_by(|a, b| (a.face, a.edge) == (b.face, b.edge)) {
        if group[0].above != group[group.len() - 1].above {
            pairs.extend(
                group
                    .iter()
                    .map(|c| (c.face.min(c.other), c.face.max(c.other))),
            );
        }
    }
}

/// Whether the segment `a`-`b`, lying in the plane of triangle `p` with unit normal `n`, runs
/// through the triangle's interior rather than along or outside its boundary.
fn in_plane_segment_enters(p: [DVec3; 3], n: DVec3, a: DVec3, b: DVec3, eps: f64) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for i in 0..3 {
        let inward = n.cross(p[(i + 1) % 3] - p[i]).normalize();
        let sa = (a - p[i]).dot(inward) - eps;
        let sb = (b - p[i]).dot(inward) - eps;
        if sa <= 0.0 && sb <= 0.0 {
            return false;
        }
        if sa < 0.0 {
            t0 = t0.max(sa / (sa - sb));
        } else if sb < 0.0 {
            t1 = t1.min(sa / (sa - sb));
        }
    }
    (t1 - t0) * a.distance(b) > eps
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
    if let Some(n) = coplanar_normal(
        dir,
        da.iter().all(|d| d.abs() <= eps),
        db.iter().all(|d| d.abs() <= eps),
        n1,
        n2,
    ) {
        return coplanar_triangles_overlap_2d(p1, p2, n, eps);
    }
    // Non-coplanar triangles only cross if each strictly straddles the other's supporting plane.
    // Where a mesh passes through a face exactly along an edge, `push_edge_crossings` reports it.
    let t1_straddles = da.iter().any(|&d| d > eps) && da.iter().any(|&d| d < -eps);
    let t2_straddles = db.iter().any(|&d| d > eps) && db.iter().any(|&d| d < -eps);
    if !t1_straddles || !t2_straddles {
        return false;
    }
    let d_unit = dir.normalize();
    let (lo1, hi1) = plane_slice_interval(p1, da, d_unit);
    let (lo2, hi2) = plane_slice_interval(p2, db, d_unit);
    lo1.max(lo2) < hi1.min(hi2) - eps
}

/// The plane to compare two triangles in when they are coplanar, `None` when they are not. They
/// count as coplanar when their normals agree (`dir = n1 × n2` vanishes) or when every vertex of
/// one lies within `eps` of the other's plane (`t1_in_plane2` / `t2_in_plane1`): then neither
/// straddles the other, yet they may overlap, as two nearly coincident faces do. The comparison
/// uses the plane the other triangle lies in, which a sliver's own normal would not represent.
fn coplanar_normal(
    dir: DVec3,
    t1_in_plane2: bool,
    t2_in_plane1: bool,
    n1: DVec3,
    n2: DVec3,
) -> Option<DVec3> {
    if dir.length() < 1e-10 || t2_in_plane1 {
        Some(n1)
    } else if t1_in_plane2 {
        Some(n2)
    } else {
        None
    }
}

/// The interval along `d_unit` where triangle `p`, at signed distances `d` from a plane it
/// straddles, meets that plane. Takes no tolerance: at a tiny angle a vertex close to the plane can
/// be far from the line where the planes meet, and counting it would stretch the interval.
fn plane_slice_interval(p: [DVec3; 3], d: [f64; 3], d_unit: DVec3) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for i in 0..3 {
        let j = (i + 1) % 3;
        let hit = if d[i] == 0.0 {
            p[i]
        } else if d[i] * d[j] < 0.0 {
            p[i] + (p[j] - p[i]) * (d[i] / (d[i] - d[j]))
        } else {
            continue;
        };
        let s = hit.dot(d_unit);
        lo = lo.min(s);
        hi = hi.max(s);
    }
    (lo, hi)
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

    /// Overlapping faces a hair (1e-8 mm) out of plane straddle nothing and have normals that
    /// differ by more than the strict coplanar test allows: they still overlap. Covers disjoint
    /// triangles, triangles sharing one vertex, a duplicated shell with its own indices, and a
    /// tilted (non-axis) plane.
    #[test]
    fn nearly_coplanar_overlapping_faces_are_detected() {
        let tilt = glam::DQuat::from_axis_angle(DVec3::new(0.4, -0.7, 0.6).normalize(), 0.9);
        let nudge = 1e-8;
        let disjoint = TriMesh::new(
            [
                DVec3::ZERO,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
                DVec3::new(0.5, 0.5, nudge),
                DVec3::new(2.5, 0.5, 0.0),
                DVec3::new(0.5, 2.5, 0.0),
            ]
            .map(|p| tilt * p)
            .to_vec(),
            vec![[0, 1, 2], [3, 4, 5]],
        );
        assert_eq!(disjoint.self_intersecting_pairs(), vec![(0, 1)]);
        assert!(triangles_intersect(
            disjoint.triangle(0),
            disjoint.triangle(1)
        ));

        let shared_vertex = TriMesh::new(
            [
                DVec3::ZERO,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
                DVec3::new(2.0, 0.5, nudge),
                DVec3::new(0.5, 2.0, 0.0),
            ]
            .map(|p| tilt * p)
            .to_vec(),
            vec![[0, 1, 2], [0, 3, 4]],
        );
        assert_eq!(shared_vertex.self_intersecting_pairs(), vec![(0, 1)]);

        let mut shell = cube(2.0);
        let copy = cube(2.0);
        let base = shell.positions.len() as u32;
        shell.positions.extend(
            copy.positions
                .iter()
                .enumerate()
                .map(|(i, p)| *p + DVec3::splat(nudge) * (i % 3) as f64),
        );
        shell
            .triangles
            .extend(copy.triangles.iter().map(|t| t.map(|v| v + base)));
        let shell = TriMesh::new(
            shell.positions.iter().map(|&p| tilt * p).collect(),
            shell.triangles,
        );
        assert!(!shell.self_intersecting_pairs().is_empty());

        // Side by side in the same plane, touching only along an edge: no overlap.
        let touching = TriMesh::new(
            [
                DVec3::ZERO,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, nudge),
                DVec3::new(2.0, 2.0, 0.0),
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
            ]
            .map(|p| tilt * p)
            .to_vec(),
            vec![[0, 1, 2], [3, 5, 4]],
        );
        assert!(touching.self_intersecting_pairs().is_empty());
    }

    #[test]
    fn pinched_box_self_intersects() {
        let mut mesh = cube(2.0);
        // Push one top corner down through the bottom face.
        mesh.positions[7].z = -1.0;
        assert!(!mesh.self_intersecting_pairs().is_empty());
    }

    /// The mesh as given and turned so that no plane is grid-aligned.
    fn both_poses(mesh: TriMesh) -> [TriMesh; 2] {
        let turn = glam::DQuat::from_euler(glam::EulerRot::XYZ, 0.7, -0.4, 1.1);
        let turned = mesh.positions.iter().map(|&p| turn * p).collect();
        let turned = TriMesh::new(turned, mesh.triangles.clone());
        [mesh, turned]
    }

    /// Points in two planes that meet along the x axis at 1e-5 rad: `flat` in z = 0, `tilted` in the
    /// other.
    fn sliver_mesh(flat: &[(f64, f64)], tilted: &[(f64, f64)], tris: [[u32; 3]; 2]) -> TriMesh {
        let flat = flat.iter().map(|&(x, y)| DVec3::new(x, y, 0.0));
        let tilted = tilted.iter().map(|&(x, y)| DVec3::new(x, y, y * 1e-5));
        TriMesh::new(flat.chain(tilted).collect(), tris.to_vec())
    }

    #[test]
    fn near_coplanar_slivers_that_do_not_cross_are_clean() {
        let flat = [(0.24, -0.014), (1.36, 0.014), (1.36, -0.5)];
        let disjoint = [[0, 1, 2], [3, 4, 5]];
        // Seen from above no pair overlaps: they pass beside each other or share only vertex 0.
        let cases = [
            // Only the flat triangle straddles; an edge of the other is within eps of its plane.
            (
                "one straddles",
                sliver_mesh(&flat, &[(0.0, 0.009), (1.0, 0.009), (0.5, 1.0)], disjoint),
            ),
            // Both straddle; a vertex within eps of the plane is far from the meeting line.
            (
                "both straddle",
                sliver_mesh(&flat, &[(0.0, -0.014), (1.0, 0.009), (0.0, 0.6)], disjoint),
            ),
            (
                "shared vertex",
                sliver_mesh(
                    &[(0.0, 0.0), (1.0, 0.012), (1.0, -0.5)],
                    &[(0.7, 0.0095), (0.3, 0.6)],
                    [[0, 1, 2], [0, 3, 4]],
                ),
            ),
        ];
        for (name, mesh) in cases {
            for mesh in both_poses(mesh) {
                assert_eq!(mesh.self_intersecting_pairs(), vec![], "{name}");
            }
        }
    }

    /// A height field cannot cross itself however thin its strips are, until a vertex is pushed
    /// sideways past its neighbours.
    #[test]
    fn finely_stripped_steep_wall_is_clean_until_a_vertex_is_pushed_through() {
        for (width, shear, amp) in [(1e-3, 0.5, 1e-6), (1e-2, 2.0, 1e-5), (1e-2, 10.0, 1e-5)] {
            for mesh in both_poses(wall(60, width, shear, amp)) {
                assert_eq!(mesh.self_intersecting_pairs(), vec![], "width {width}");
            }
        }
        let mut pushed = wall(60, 1e-2, 2.0, 1e-5);
        pushed.positions[30 * 3 + 1].x += 0.035;
        for mesh in both_poses(pushed) {
            assert!(!mesh.self_intersecting_pairs().is_empty());
        }
    }

    /// A steep wall `y = f(x, z)` cut into `n` narrow strips 4 mm tall that lean by `shear`, with a
    /// ripple of `amp` across the strips.
    fn wall(n: u32, width: f64, shear: f64, amp: f64) -> TriMesh {
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for i in 0..=n {
            for k in 0..3 {
                let z = f64::from(k) * 2.0;
                let x = f64::from(i) * width + z * shear;
                let ripple = amp * (0.1 * x / width + z).sin();
                positions.push(DVec3::new(x, z * 0.1 + ripple, z));
            }
        }
        for i in 0..n {
            for k in 0..2 {
                let a = i * 3 + k;
                triangles.extend([[a, a + 3, a + 1], [a + 3, a + 4, a + 1]]);
            }
        }
        TriMesh::new(positions, triangles)
    }

    const PLATE: [DVec3; 3] = [
        DVec3::new(-5.0, -5.0, 0.0),
        DVec3::new(5.0, -4.0, 0.0),
        DVec3::new(0.0, 7.0, 0.0),
    ];

    /// `mesh` with the plate triangle added before and after its own triangles.
    fn with_plate(mesh: &TriMesh) -> [TriMesh; 2] {
        let n = mesh.positions.len() as u32;
        let positions = [mesh.positions.as_slice(), &PLATE].concat();
        let plate = [[n, n + 1, n + 2]];
        [
            TriMesh::new(
                positions.clone(),
                [&plate, mesh.triangles.as_slice()].concat(),
            ),
            TriMesh::new(positions, [mesh.triangles.as_slice(), &plate].concat()),
        ]
    }

    fn plate_pairs(mesh: &TriMesh) -> Vec<usize> {
        with_plate(mesh)
            .into_iter()
            .flat_map(both_poses)
            .map(|m| m.self_intersecting_pairs().len())
            .collect()
    }

    /// A vertex lies exactly on the plate and the surface passes through there: the two side
    /// triangles of its fan cross the plate, the ones above and below only touch it.
    #[test]
    fn passing_through_a_face_at_a_vertex_is_detected() {
        let fan = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::new(1.0, 0.2, 1.0),
                DVec3::new(-1.0, 0.1, 1.0),
                DVec3::new(-1.0, -0.1, -1.0),
                DVec3::new(1.0, -0.3, -1.0),
            ],
            vec![[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1]],
        );
        assert_eq!(plate_pairs(&fan), [2; 4]);
    }

    /// A tube whose middle ring lies exactly on the plate: every triangle stays on one side, yet
    /// the tube passes through along the ring's four edges.
    #[test]
    fn passing_through_a_face_along_edges_is_detected() {
        let ring = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
        let mut positions = Vec::new();
        for z in [-1.0, 0.0, 1.0] {
            positions.extend(ring.map(|(x, y)| DVec3::new(x, y, z)));
        }
        let mut triangles = Vec::new();
        for level in [0, 4] {
            for i in 0..4 {
                let (a, b) = (level + i, level + (i + 1) % 4);
                triangles.extend([[a, b, b + 4], [a, b + 4, a + 4]]);
            }
        }
        let tube = TriMesh::new(positions, triangles);
        assert_eq!(plate_pairs(&tube), [8; 4]);

        // Its upper half alone rests on the plate without passing through.
        let half = TriMesh::new(tube.positions.clone(), tube.triangles[8..].to_vec());
        assert_eq!(plate_pairs(&half), [0; 4]);

        // The crossing edge may start at a vertex of the plate itself.
        let mut hinged = TriMesh::new(PLATE.to_vec(), vec![[0, 1, 2], [0, 3, 4], [3, 0, 5]]);
        hinged.positions.extend([
            DVec3::ZERO,
            DVec3::new(-2.0, -2.5, 1.0),
            DVec3::new(-2.0, -2.5, -1.0),
        ]);
        for mesh in both_poses(hinged) {
            assert_eq!(mesh.self_intersecting_pairs(), vec![(0, 1), (0, 2)]);
        }
    }

    /// An edge that touches the plate with both its triangles on the same side is not a crossing.
    #[test]
    fn a_crease_resting_on_a_face_is_clean() {
        let crease = TriMesh::new(
            vec![
                DVec3::new(-1.0, 0.0, 0.0),
                DVec3::new(1.0, 0.0, 0.0),
                DVec3::new(0.0, 1.0, 1.0),
                DVec3::new(0.0, -1.0, 1.0),
            ],
            vec![[0, 1, 2], [1, 0, 3]],
        );
        assert_eq!(plate_pairs(&crease), [0; 4]);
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
