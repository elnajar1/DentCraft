//! Watertight boolean union of closed, consistently oriented manifold triangle meshes via
//! exact per-face corefinement (`spade` constrained Delaunay triangulation) and patch
//! classification.
//!
//! Triangles outside the overlap between two meshes are never modified, so protected regions
//! (such as dental preparation margins and intaglio surfaces) stay bit-for-bit exact.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use glam::{DQuat, DVec2, DVec3};
use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

use crate::intersect::{
    point_in_triangle_margin, segment_near_triangle_2d, solid_angle_winding_number,
};
use crate::topology::{directed_edges, edge_key, has_distinct_corners};
use crate::{Aabb, Bvh, TriMesh};

/// Plane-distance degeneracy band (mm).
const EPS_PLANE: f64 = 1e-7;
/// In-plane edge-distance degeneracy band (mm).
const EPS_EDGE: f64 = 1e-7;
/// Minimum allowed separation between distinct vertices inside a split face or on a split edge (mm).
const EPS_VERT: f64 = 1e-6;
/// Padding applied when querying the BVH for overlapping triangles (mm).
const AABB_PAD: f64 = 1e-5;
/// Progressive tiny rigid perturbation scales (mm) applied only to the second operand when exact
/// corefinement encounters coplanar, vertex-on-plane or edge-on-edge degeneracies.
const PERTURB_SCALES: [f64; 8] = [1e-5, 2e-5, 4e-5, 8e-5, 1.5e-4, 2.5e-4, 4e-4, 6e-4];

/// Why a boolean union could not be computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BooleanError {
    /// A mesh contains out-of-range vertex indices or non-finite coordinates.
    InvalidMesh,
    /// A mesh contains a zero-area or repeated-vertex triangle.
    DegenerateTriangle,
    /// A mesh is empty, has open boundaries, non-manifold edges or inconsistent winding.
    NotClosedManifold,
    /// A closed component has non-positive enclosed volume (inward winding).
    InvertedOrientation,
    /// Corefinement could not cleanly resolve surface intersections after bounded retries.
    IntersectionFailed,
}

impl fmt::Display for BooleanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidMesh => "mesh contains invalid indices or non-finite geometry",
            Self::DegenerateTriangle => "mesh contains degenerate or zero-area triangles",
            Self::NotClosedManifold => {
                "mesh must be a non-empty, closed, consistently oriented manifold"
            }
            Self::InvertedOrientation => "mesh must have positive outward enclosed volume",
            Self::IntersectionFailed => {
                "could not resolve surface intersections into a watertight manifold"
            }
        })
    }
}

impl std::error::Error for BooleanError {}

#[derive(Clone, Copy, Debug)]
enum AttemptError {
    Degenerate,
}

#[derive(Clone, Copy, Debug)]
enum Crossing {
    None,
    Degenerate,
    Hit { t: f64, point: DVec3 },
}

#[derive(Clone, Copy)]
struct CdtVertex {
    point: Point2<f64>,
    vid: u32,
}

impl HasPosition for CdtVertex {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.point
    }
}

/// Computes the watertight boolean union `a ∪ b` of two closed, outward-oriented manifold meshes.
///
/// Triangles of `a` and `b` that do not intersect the other mesh are copied verbatim. Exact
/// coordinates are attempted first; if coplanar faces, vertex-on-plane touches or edge-on-edge
/// crossings occur, a tiny deterministic rigid perturbation (at most 0.6 µm) is applied only to
/// `b` so `a` stays bit-for-bit untouched outside the overlap.
pub fn boolean_union(a: &TriMesh, b: &TriMesh) -> Result<TriMesh, BooleanError> {
    validate_solid(a)?;
    validate_solid(b)?;

    let (Some(ba), Some(bb)) = (a.bounds(), b.bounds()) else {
        return Err(BooleanError::NotClosedManifold);
    };
    if !aabbs_overlap(&ba, &bb, AABB_PAD) {
        let mut combined = a.clone();
        combined.merge(b);
        combined.remove_unreferenced_vertices();
        return Ok(combined);
    }

    if let Ok(mesh) = try_corefine_union(a, b) {
        return Ok(mesh);
    }

    let center = bb.center();
    for (attempt, &scale) in PERTURB_SCALES.iter().enumerate() {
        let b_perturbed = rigid_perturb(b, center, attempt + 1, scale);
        if let Ok(mesh) = try_corefine_union(a, &b_perturbed) {
            return Ok(mesh);
        }
    }
    Err(BooleanError::IntersectionFailed)
}

/// Computes the watertight boolean union of a non-empty sequence of closed, outward-oriented
/// manifold meshes, folding left-to-right so earlier meshes stay unperturbed whenever retries are
/// needed.
pub fn boolean_union_many(meshes: &[&TriMesh]) -> Result<TriMesh, BooleanError> {
    let Some((&first, rest)) = meshes.split_first() else {
        return Err(BooleanError::NotClosedManifold);
    };
    validate_solid(first)?;
    let mut acc = first.clone();
    acc.remove_unreferenced_vertices();
    for &next in rest {
        acc = boolean_union(&acc, next)?;
    }
    Ok(acc)
}

fn validate_solid(mesh: &TriMesh) -> Result<(), BooleanError> {
    if mesh.is_empty() {
        return Err(BooleanError::NotClosedManifold);
    }
    for (i, tri) in mesh.triangles.iter().enumerate() {
        if !has_distinct_corners(tri) {
            return Err(BooleanError::DegenerateTriangle);
        }
        for &v in tri {
            let Some(&p) = mesh.positions.get(v as usize) else {
                return Err(BooleanError::InvalidMesh);
            };
            if !p.is_finite() {
                return Err(BooleanError::InvalidMesh);
            }
        }
        let cross_sq = mesh.triangle_cross(i).length_squared();
        if !cross_sq.is_finite() || cross_sq <= 1e-24 {
            return Err(BooleanError::DegenerateTriangle);
        }
    }
    if !mesh.is_closed() || mesh.non_manifold_edge_count() > 0 || !mesh.is_consistently_oriented() {
        return Err(BooleanError::NotClosedManifold);
    }
    let vol = mesh.signed_volume();
    if !vol.is_finite() || vol <= 0.0 {
        return Err(BooleanError::InvertedOrientation);
    }
    Ok(())
}

fn aabbs_overlap(a: &Aabb, b: &Aabb, pad: f64) -> bool {
    a.min.x <= b.max.x + pad
        && a.max.x + pad >= b.min.x
        && a.min.y <= b.max.y + pad
        && a.max.y + pad >= b.min.y
        && a.min.z <= b.max.z + pad
        && a.max.z + pad >= b.min.z
}

fn rigid_perturb(mesh: &TriMesh, center: DVec3, attempt: usize, scale: f64) -> TriMesh {
    let angle = attempt as f64 * 1.618_033_988_75;
    let shift_dir = DVec3::new(angle.cos(), (angle * 2.17).sin(), (angle * 3.31).cos()).normalize();
    let rot_axis = DVec3::new(
        (angle * 1.37).sin(),
        (angle * 2.71).cos(),
        (angle * 0.89).sin(),
    )
    .normalize();
    let rot = DQuat::from_axis_angle(rot_axis, scale * 0.05);
    let shift = shift_dir * scale;
    let positions = mesh
        .positions
        .iter()
        .map(|&p| center + rot * (p - center) + shift)
        .collect();
    TriMesh::new(positions, mesh.triangles.clone())
}

struct ClosedEdges {
    /// `(endpoints [low, high], incident_faces [f0, f1])`
    list: Vec<([u32; 2], [u32; 2])>,
    lookup: HashMap<[u32; 2], u32>,
}

fn build_closed_edges(mesh: &TriMesh) -> Result<ClosedEdges, AttemptError> {
    let mut map: HashMap<[u32; 2], [u32; 2]> = HashMap::with_capacity(mesh.triangles.len() * 3 / 2);
    let mut counts: HashMap<[u32; 2], u8> = HashMap::with_capacity(mesh.triangles.len() * 3 / 2);
    for (fi, tri) in mesh.triangles.iter().enumerate() {
        for e in directed_edges(*tri) {
            let key = edge_key(e);
            let c = counts.entry(key).or_insert(0);
            if *c == 0 {
                map.insert(key, [fi as u32, u32::MAX]);
            } else if *c == 1 {
                map.get_mut(&key).unwrap()[1] = fi as u32;
            } else {
                return Err(AttemptError::Degenerate);
            }
            *c += 1;
        }
    }
    let mut list = Vec::with_capacity(map.len());
    let mut lookup = HashMap::with_capacity(map.len());
    for (key, faces) in map {
        if faces[1] == u32::MAX {
            return Err(AttemptError::Degenerate);
        }
        let idx = list.len() as u32;
        list.push((key, faces));
        lookup.insert(key, idx);
    }
    Ok(ClosedEdges { list, lookup })
}

fn unit_normals(mesh: &TriMesh) -> Vec<DVec3> {
    (0..mesh.triangles.len())
        .map(|i| mesh.triangle_cross(i).normalize())
        .collect()
}

fn try_corefine_union(a: &TriMesh, b: &TriMesh) -> Result<TriMesh, AttemptError> {
    let bvh_a = Bvh::build(a);
    let bvh_b = Bvh::build(b);
    let edges_a = build_closed_edges(a)?;
    let edges_b = build_closed_edges(b)?;
    let normals_a = unit_normals(a);
    let normals_b = unit_normals(b);

    let b_offset = a.positions.len() as u32;
    let mut all_positions = Vec::with_capacity(a.positions.len() + b.positions.len() + 256);
    all_positions.extend_from_slice(&a.positions);
    all_positions.extend_from_slice(&b.positions);

    let mut pair_crossings: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    let mut edge_a_splits: HashMap<u32, Vec<(f64, u32)>> = HashMap::new();
    let mut edge_b_splits: HashMap<u32, Vec<(f64, u32)>> = HashMap::new();
    let mut face_a_interior: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut face_b_interior: HashMap<u32, Vec<u32>> = HashMap::new();

    // 1. Edges of A piercing faces of B.
    let mut candidates = Vec::new();
    for (ei, &([u, v], [fa0, fa1])) in edges_a.list.iter().enumerate() {
        let (p, q) = (a.positions[u as usize], a.positions[v as usize]);
        let query = Aabb {
            min: p.min(q) - DVec3::splat(AABB_PAD),
            max: p.max(q) + DVec3::splat(AABB_PAD),
        };
        candidates.clear();
        bvh_b.query_aabb(query, |fb| candidates.push(fb));
        for &fb in &candidates {
            match segment_pierces_triangle(p, q, b.triangle(fb as usize), normals_b[fb as usize]) {
                Crossing::None => {}
                Crossing::Degenerate => return Err(AttemptError::Degenerate),
                Crossing::Hit { t, point } => {
                    let vid = all_positions.len() as u32;
                    all_positions.push(point);
                    edge_a_splits.entry(ei as u32).or_default().push((t, vid));
                    face_b_interior.entry(fb).or_default().push(vid);
                    pair_crossings.entry((fa0, fb)).or_default().push(vid);
                    pair_crossings.entry((fa1, fb)).or_default().push(vid);
                }
            }
        }
    }

    // 2. Edges of B piercing faces of A.
    for (ei, &([u, v], [fb0, fb1])) in edges_b.list.iter().enumerate() {
        let (p, q) = (b.positions[u as usize], b.positions[v as usize]);
        let query = Aabb {
            min: p.min(q) - DVec3::splat(AABB_PAD),
            max: p.max(q) + DVec3::splat(AABB_PAD),
        };
        candidates.clear();
        bvh_a.query_aabb(query, |fa| candidates.push(fa));
        for &fa in &candidates {
            match segment_pierces_triangle(p, q, a.triangle(fa as usize), normals_a[fa as usize]) {
                Crossing::None => {}
                Crossing::Degenerate => return Err(AttemptError::Degenerate),
                Crossing::Hit { t, point } => {
                    let vid = all_positions.len() as u32;
                    all_positions.push(point);
                    edge_b_splits.entry(ei as u32).or_default().push((t, vid));
                    face_a_interior.entry(fa).or_default().push(vid);
                    pair_crossings.entry((fa, fb0)).or_default().push(vid);
                    pair_crossings.entry((fa, fb1)).or_default().push(vid);
                }
            }
        }
    }

    // 3. Validate intersection pairs and sort edge splits.
    let mut face_a_segments: HashMap<u32, Vec<[u32; 2]>> = HashMap::new();
    let mut face_b_segments: HashMap<u32, Vec<[u32; 2]>> = HashMap::new();
    let mut isect_edges: HashMap<[u32; 2], (u32, u32)> = HashMap::new();
    let mut cross_degree: HashMap<u32, u32> = HashMap::new();
    let eps_vert_sq = EPS_VERT * EPS_VERT;

    for (&(fa, fb), verts) in &pair_crossings {
        if verts.len() != 2 {
            return Err(AttemptError::Degenerate);
        }
        let seg = [verts[0], verts[1]];
        if seg[0] == seg[1]
            || all_positions[seg[0] as usize].distance_squared(all_positions[seg[1] as usize])
                < eps_vert_sq
        {
            return Err(AttemptError::Degenerate);
        }
        let key = edge_key(seg);
        if isect_edges.insert(key, (fa, fb)).is_some() {
            return Err(AttemptError::Degenerate);
        }
        *cross_degree.entry(seg[0]).or_insert(0) += 1;
        *cross_degree.entry(seg[1]).or_insert(0) += 1;
        face_a_segments.entry(fa).or_default().push(seg);
        face_b_segments.entry(fb).or_default().push(seg);
    }
    if cross_degree.values().any(|&deg| deg != 2) {
        return Err(AttemptError::Degenerate);
    }

    sort_and_check_splits(&mut edge_a_splits, &edges_a, a, &all_positions)?;
    sort_and_check_splits(&mut edge_b_splits, &edges_b, b, &all_positions)?;

    // 4. Retriangulate touched faces of A and B while keeping untouched faces verbatim.
    let refined_a = retriangulate_mesh(
        a,
        0,
        &normals_a,
        &edges_a,
        &edge_a_splits,
        &face_a_interior,
        &face_a_segments,
        &all_positions,
    )?;
    let refined_b = retriangulate_mesh(
        b,
        b_offset,
        &normals_b,
        &edges_b,
        &edge_b_splits,
        &face_b_interior,
        &face_b_segments,
        &all_positions,
    )?;

    // 5. Partition each refined mesh along the intersection curves and keep only exterior patches.
    let kept_a = keep_exterior_patches(
        &refined_a,
        &all_positions,
        &isect_edges,
        b,
        &normals_b,
        true,
    )?;
    let kept_b = keep_exterior_patches(
        &refined_b,
        &all_positions,
        &isect_edges,
        a,
        &normals_a,
        false,
    )?;

    // 6. Stitch kept patches and certify closed, oriented, self-intersection-free manifoldness.
    let mut triangles = Vec::with_capacity(kept_a.len() + kept_b.len());
    triangles.extend_from_slice(&kept_a);
    triangles.extend_from_slice(&kept_b);
    let mut out = TriMesh::new(all_positions, triangles);
    out.remove_unreferenced_vertices();

    if !out.is_closed()
        || out.non_manifold_edge_count() > 0
        || !out.is_consistently_oriented()
        || out.signed_volume() <= 0.0
        || out.has_self_intersections()
    {
        return Err(AttemptError::Degenerate);
    }
    Ok(out)
}

fn segment_pierces_triangle(p: DVec3, q: DVec3, tri: [DVec3; 3], normal: DVec3) -> Crossing {
    let dp = (p - tri[0]).dot(normal);
    let dq = (q - tri[0]).dot(normal);
    if (dp > EPS_PLANE && dq > EPS_PLANE) || (dp < -EPS_PLANE && dq < -EPS_PLANE) {
        return Crossing::None;
    }
    if dp.abs() <= EPS_PLANE && dq.abs() <= EPS_PLANE {
        return if segment_near_triangle_2d(p, q, tri, normal, 10.0 * EPS_EDGE) {
            Crossing::Degenerate
        } else {
            Crossing::None
        };
    }
    if dp.abs() <= EPS_PLANE || dq.abs() <= EPS_PLANE {
        let near = if dp.abs() <= EPS_PLANE { p } else { q };
        return if point_in_triangle_margin(near, tri, normal) >= -10.0 * EPS_EDGE {
            Crossing::Degenerate
        } else {
            Crossing::None
        };
    }
    let t = dp / (dp - dq);
    if !t.is_finite() || t <= 1e-9 || t >= 1.0 - 1e-9 {
        let x = p + (q - p) * t.clamp(0.0, 1.0);
        return if point_in_triangle_margin(x, tri, normal) >= -10.0 * EPS_EDGE {
            Crossing::Degenerate
        } else {
            Crossing::None
        };
    }
    let point = p + (q - p) * t;
    let margin = point_in_triangle_margin(point, tri, normal);
    if margin > EPS_EDGE {
        Crossing::Hit { t, point }
    } else if margin >= -EPS_EDGE {
        Crossing::Degenerate
    } else {
        Crossing::None
    }
}

fn sort_and_check_splits(
    splits: &mut HashMap<u32, Vec<(f64, u32)>>,
    edges: &ClosedEdges,
    mesh: &TriMesh,
    all_positions: &[DVec3],
) -> Result<(), AttemptError> {
    let eps_sq = EPS_VERT * EPS_VERT;
    for (&ei, list) in splits.iter_mut() {
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        let [u, v] = edges.list[ei as usize].0;
        let mut prev = mesh.positions[u as usize];
        for &(_, vid) in list.iter() {
            let cur = all_positions[vid as usize];
            if cur.distance_squared(prev) < eps_sq {
                return Err(AttemptError::Degenerate);
            }
            prev = cur;
        }
        if prev.distance_squared(mesh.positions[v as usize]) < eps_sq {
            return Err(AttemptError::Degenerate);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn retriangulate_mesh(
    mesh: &TriMesh,
    vertex_offset: u32,
    normals: &[DVec3],
    edges: &ClosedEdges,
    edge_splits: &HashMap<u32, Vec<(f64, u32)>>,
    face_interior: &HashMap<u32, Vec<u32>>,
    face_segments: &HashMap<u32, Vec<[u32; 2]>>,
    all_positions: &[DVec3],
) -> Result<Vec<[u32; 3]>, AttemptError> {
    let mut out = Vec::with_capacity(mesh.triangles.len() + face_segments.len() * 4);
    for (fi, &tri) in mesh.triangles.iter().enumerate() {
        let fi_u32 = fi as u32;
        let Some(segments) = face_segments.get(&fi_u32) else {
            out.push(tri.map(|v| v + vertex_offset));
            continue;
        };
        let interior = face_interior.get(&fi_u32).map(Vec::as_slice).unwrap_or(&[]);
        retriangulate_face(
            mesh,
            tri,
            vertex_offset,
            normals[fi],
            edges,
            edge_splits,
            interior,
            segments,
            all_positions,
            &mut out,
        )?;
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn retriangulate_face(
    mesh: &TriMesh,
    tri: [u32; 3],
    vertex_offset: u32,
    normal: DVec3,
    edges: &ClosedEdges,
    edge_splits: &HashMap<u32, Vec<(f64, u32)>>,
    interior: &[u32],
    segments: &[[u32; 2]],
    all_positions: &[DVec3],
    out: &mut Vec<[u32; 3]>,
) -> Result<(), AttemptError> {
    let p = tri.map(|v| mesh.positions[v as usize]);
    let origin = p[0];
    let Some(u_axis) = (p[1] - p[0]).try_normalize() else {
        return Err(AttemptError::Degenerate);
    };
    let Some(v_axis) = normal.cross(u_axis).try_normalize() else {
        return Err(AttemptError::Degenerate);
    };
    let project = |pt: DVec3| {
        let d = pt - origin;
        DVec2::new(d.dot(u_axis), d.dot(v_axis))
    };
    let corners_2d = [project(p[0]), project(p[1]), project(p[2])];
    let orig_area = 0.5 * (corners_2d[1] - corners_2d[0]).perp_dot(corners_2d[2] - corners_2d[0]);
    if !orig_area.is_finite() || orig_area <= 1e-14 {
        return Err(AttemptError::Degenerate);
    }

    // Build ordered CCW boundary loop (global vertex ID + exact 2D position on boundary edge).
    let mut boundary_loop: Vec<(u32, DVec2)> = Vec::with_capacity(6);
    for k in 0..3 {
        let a_local = tri[k];
        let b_local = tri[(k + 1) % 3];
        let pa2 = corners_2d[k];
        let pb2 = corners_2d[(k + 1) % 3];
        boundary_loop.push((a_local + vertex_offset, pa2));
        let ei = *edges
            .lookup
            .get(&edge_key([a_local, b_local]))
            .ok_or(AttemptError::Degenerate)?;
        if let Some(splits) = edge_splits.get(&ei) {
            if a_local < b_local {
                for &(t, vid) in splits {
                    boundary_loop.push((vid, pa2.lerp(pb2, t)));
                }
            } else {
                for &(t, vid) in splits.iter().rev() {
                    boundary_loop.push((vid, pa2.lerp(pb2, 1.0 - t)));
                }
            }
        }
    }

    let mut verts: Vec<CdtVertex> = Vec::with_capacity(boundary_loop.len() + interior.len());
    let mut vid_to_local: HashMap<u32, usize> =
        HashMap::with_capacity(boundary_loop.len() + interior.len());
    for &(vid, pt) in &boundary_loop {
        if vid_to_local.contains_key(&vid) {
            return Err(AttemptError::Degenerate);
        }
        let local = verts.len();
        verts.push(CdtVertex {
            point: Point2::new(pt.x, pt.y),
            vid,
        });
        vid_to_local.insert(vid, local);
    }
    for &vid in interior {
        if vid_to_local.contains_key(&vid) {
            return Err(AttemptError::Degenerate);
        }
        let pt = project(all_positions[vid as usize]);
        let local = verts.len();
        verts.push(CdtVertex {
            point: Point2::new(pt.x, pt.y),
            vid,
        });
        vid_to_local.insert(vid, local);
    }

    // Reject near-coincident 2D vertices inside this face.
    let eps_sq = EPS_VERT * EPS_VERT;
    for i in 0..verts.len() {
        let pi = DVec2::new(verts[i].point.x, verts[i].point.y);
        for v in &verts[i + 1..] {
            let pj = DVec2::new(v.point.x, v.point.y);
            if pi.distance_squared(pj) < eps_sq {
                return Err(AttemptError::Degenerate);
            }
        }
    }

    let mut constraints: Vec<[usize; 2]> = Vec::with_capacity(boundary_loop.len() + segments.len());
    let blen = boundary_loop.len();
    for i in 0..blen {
        let a = i;
        let b = (i + 1) % blen;
        constraints.push([a.min(b), a.max(b)]);
    }
    for &[s0, s1] in segments {
        let &la = vid_to_local.get(&s0).ok_or(AttemptError::Degenerate)?;
        let &lb = vid_to_local.get(&s1).ok_or(AttemptError::Degenerate)?;
        if la == lb {
            return Err(AttemptError::Degenerate);
        }
        constraints.push([la.min(lb), la.max(lb)]);
    }
    constraints.sort_unstable();
    constraints.dedup();

    let mut conflict = false;
    let cdt = ConstrainedDelaunayTriangulation::<CdtVertex>::try_bulk_load_cdt(
        verts.clone(),
        constraints,
        |_| {
            conflict = true;
        },
    )
    .map_err(|_| AttemptError::Degenerate)?;
    if conflict {
        return Err(AttemptError::Degenerate);
    }

    let cdt_tris: Vec<[u32; 3]> = cdt
        .inner_faces()
        .map(|face| face.vertices().map(|vh| vh.data().vid))
        .collect();
    if cdt_tris.is_empty() {
        return Err(AttemptError::Degenerate);
    }

    // Extract strictly interior triangles via BFS seeded from CCW boundary edges, never crossing
    // boundary edges. This excludes any microscopic exterior slivers caused by collinear boundary
    // vertices.
    let mut boundary_ccw: HashSet<[u32; 2]> = HashSet::with_capacity(blen);
    let mut boundary_undir: HashSet<[u32; 2]> = HashSet::with_capacity(blen);
    for i in 0..blen {
        let e = [boundary_loop[i].0, boundary_loop[(i + 1) % blen].0];
        boundary_ccw.insert(e);
        boundary_undir.insert(edge_key(e));
    }

    let mut edge_adj: HashMap<[u32; 2], Vec<usize>> = HashMap::with_capacity(cdt_tris.len() * 2);
    for (ti, &t) in cdt_tris.iter().enumerate() {
        for e in directed_edges(t) {
            let key = edge_key(e);
            if !boundary_undir.contains(&key) {
                edge_adj.entry(key).or_default().push(ti);
            }
        }
    }

    let mut visited = vec![false; cdt_tris.len()];
    let mut queue = VecDeque::new();
    for (ti, &t) in cdt_tris.iter().enumerate() {
        if directed_edges(t).iter().any(|e| boundary_ccw.contains(e)) {
            visited[ti] = true;
            queue.push_back(ti);
        }
    }
    while let Some(ti) = queue.pop_front() {
        for e in directed_edges(cdt_tris[ti]) {
            let key = edge_key(e);
            if let Some(neighbors) = edge_adj.get(&key) {
                for &ni in neighbors {
                    if !visited[ni] {
                        visited[ni] = true;
                        queue.push_back(ni);
                    }
                }
            }
        }
    }

    // Certify area, boundary coverage and constraint edge presence.
    let mut kept_boundary_hits: HashMap<[u32; 2], u32> = HashMap::with_capacity(blen);
    let mut kept_edge_hits: HashMap<[u32; 2], u32> = HashMap::new();
    let mut area_sum = 0.0;
    let start_len = out.len();
    for (ti, &t) in cdt_tris.iter().enumerate() {
        if !visited[ti] {
            continue;
        }
        let pts = t.map(|vid| {
            let local = vid_to_local[&vid];
            DVec2::new(verts[local].point.x, verts[local].point.y)
        });
        let a = 0.5 * (pts[1] - pts[0]).perp_dot(pts[2] - pts[0]);
        if !a.is_finite() || a <= 1e-11 {
            return Err(AttemptError::Degenerate);
        }
        area_sum += a;
        for e in directed_edges(t) {
            if boundary_ccw.contains(&e) {
                *kept_boundary_hits.entry(e).or_insert(0) += 1;
            }
            *kept_edge_hits.entry(edge_key(e)).or_insert(0) += 1;
        }
        out.push(t);
    }

    if out.len() == start_len
        || (area_sum - orig_area).abs() > orig_area * 1e-5 + 1e-9
        || kept_boundary_hits.len() != boundary_ccw.len()
        || kept_boundary_hits.values().any(|&c| c != 1)
    {
        return Err(AttemptError::Degenerate);
    }
    for &seg in segments {
        if kept_edge_hits.get(&edge_key(seg)).copied() != Some(2) {
            return Err(AttemptError::Degenerate);
        }
    }
    Ok(())
}

fn keep_exterior_patches(
    refined: &[[u32; 3]],
    all_positions: &[DVec3],
    isect_edges: &HashMap<[u32; 2], (u32, u32)>,
    other_mesh: &TriMesh,
    other_normals: &[DVec3],
    is_mesh_a: bool,
) -> Result<Vec<[u32; 3]>, AttemptError> {
    let n = refined.len();
    let mut adj: HashMap<[u32; 2], Vec<usize>> = HashMap::with_capacity(n * 3 / 2);
    for (ti, &t) in refined.iter().enumerate() {
        for e in directed_edges(t) {
            let key = edge_key(e);
            if !isect_edges.contains_key(&key) {
                adj.entry(key).or_default().push(ti);
            }
        }
    }

    let mut seen = vec![false; n];
    let mut kept = Vec::with_capacity(n);
    let mut queue = VecDeque::new();
    let mut patch = Vec::new();

    for start in 0..n {
        if seen[start] {
            continue;
        }
        patch.clear();
        seen[start] = true;
        queue.push_back(start);
        while let Some(ti) = queue.pop_front() {
            patch.push(ti);
            for e in directed_edges(refined[ti]) {
                let key = edge_key(e);
                if let Some(neighbors) = adj.get(&key) {
                    for &ni in neighbors {
                        if !seen[ni] {
                            seen[ni] = true;
                            queue.push_back(ni);
                        }
                    }
                }
            }
        }

        let mut outside_votes = 0usize;
        let mut inside_votes = 0usize;
        for &ti in &patch {
            let tri = refined[ti];
            for k in 0..3 {
                let e = [tri[k], tri[(k + 1) % 3]];
                let Some(&(fa, fb)) = isect_edges.get(&edge_key(e)) else {
                    continue;
                };
                let other_face = if is_mesh_a { fb } else { fa } as usize;
                let other_normal = other_normals[other_face];
                let other_origin = other_mesh.triangle(other_face)[0];
                let opp = tri[(k + 2) % 3];
                let signed = (all_positions[opp as usize] - other_origin).dot(other_normal);
                if signed > 1e-11 {
                    outside_votes += 1;
                } else if signed < -1e-11 {
                    inside_votes += 1;
                } else {
                    return Err(AttemptError::Degenerate);
                }
            }
        }

        let keep = if outside_votes > 0 && inside_votes > 0 {
            return Err(AttemptError::Degenerate);
        } else if outside_votes > 0 {
            true
        } else if inside_votes > 0 {
            false
        } else {
            // Disconnected component: classify by exact solid-angle winding number at the
            // centroid of the patch's largest triangle.
            let best_tri = patch
                .iter()
                .copied()
                .max_by(|&i, &j| {
                    let area = |ti: usize| {
                        let [p0, p1, p2] = refined[ti].map(|v| all_positions[v as usize]);
                        (p1 - p0).cross(p2 - p0).length_squared()
                    };
                    area(i).total_cmp(&area(j))
                })
                .expect("patch is non-empty");
            let [p0, p1, p2] = refined[best_tri].map(|v| all_positions[v as usize]);
            let centroid = (p0 + p1 + p2) / 3.0;
            solid_angle_winding_number(other_mesh, centroid) < 0.5
        };

        if keep {
            for &ti in &patch {
                kept.push(refined[ti]);
            }
        }
    }

    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{cube, unit_tetrahedron};
    use std::f64::consts::PI;

    fn shifted(mut mesh: TriMesh, delta: DVec3) -> TriMesh {
        for p in &mut mesh.positions {
            *p += delta;
        }
        mesh
    }

    /// Closed cylinder along the X axis from `x0` to `x1` with radius `r`.
    fn x_cylinder(x0: f64, x1: f64, r: f64, segments: u32) -> TriMesh {
        let mut positions = Vec::with_capacity((segments * 2 + 2) as usize);
        let mut triangles = Vec::with_capacity((segments * 4) as usize);
        for &x in &[x0, x1] {
            for s in 0..segments {
                let phi = std::f64::consts::TAU * s as f64 / segments as f64;
                positions.push(DVec3::new(x, r * phi.cos(), r * phi.sin()));
            }
        }
        let c0 = positions.len() as u32;
        positions.push(DVec3::new(x0, 0.0, 0.0));
        let c1 = positions.len() as u32;
        positions.push(DVec3::new(x1, 0.0, 0.0));
        for s in 0..segments {
            let next = (s + 1) % segments;
            let (a0, b0) = (s, next);
            let (a1, b1) = (segments + s, segments + next);
            // Side wall wound CCW seen from outside (+radial).
            triangles.push([a0, b0, b1]);
            triangles.push([a0, b1, a1]);
            // Left cap (-X outward).
            triangles.push([c0, b0, a0]);
            // Right cap (+X outward).
            triangles.push([c1, a1, b1]);
        }
        TriMesh::new(positions, triangles)
    }

    #[test]
    fn rejects_degenerate_open_and_inverted_inputs() {
        let valid = cube(1.0);
        assert_eq!(
            boolean_union(&TriMesh::default(), &valid),
            Err(BooleanError::NotClosedManifold)
        );
        let mut open = cube(1.0);
        open.triangles.pop();
        assert_eq!(
            boolean_union(&open, &valid),
            Err(BooleanError::NotClosedManifold)
        );
        let mut flipped = cube(1.0);
        flipped.flip_orientation();
        assert_eq!(
            boolean_union(&flipped, &valid),
            Err(BooleanError::InvertedOrientation)
        );
        let mut degen = unit_tetrahedron();
        degen.positions.push(DVec3::ZERO);
        degen.triangles.push([0, 1, 1]);
        assert_eq!(
            boolean_union(&degen, &valid),
            Err(BooleanError::DegenerateTriangle)
        );
        // Unwelded triangle soup (duplicate vertices) is not closed.
        let mut soup = TriMesh::default();
        for i in 0..valid.triangle_count() {
            let base = soup.positions.len() as u32;
            soup.positions.extend(valid.triangle(i));
            soup.triangles.push([base, base + 1, base + 2]);
        }
        assert_eq!(
            boolean_union(&soup, &valid),
            Err(BooleanError::NotClosedManifold)
        );
    }

    #[test]
    fn overlapping_spheres_union_is_closed_manifold_and_accurate() {
        let r = 2.0;
        let d = 2.0; // center distance: overlap depth = 2r - d = 2.0
        let a = TriMesh::uv_sphere(r, 24, 12);
        let b = shifted(TriMesh::uv_sphere(r, 24, 12), DVec3::new(d, 0.0, 0.0));
        let u = boolean_union(&a, &b).unwrap();
        assert!(u.is_closed());
        assert_eq!(u.non_manifold_edge_count(), 0);
        assert!(u.is_consistently_oriented());
        assert_eq!(u.connected_components().len(), 1);
        assert!(!u.has_self_intersections());
        // Analytical union volume of two equal spheres of radius r at distance d:
        // V = 2*(4/3 π r^3) - π*(2r - d)^2*(4r + d)/12.
        let v_single = a.signed_volume();
        let lens = PI * (2.0 * r - d).powi(2) * (4.0 * r + d) / 12.0;
        let expected = 2.0 * v_single - lens;
        assert!(
            (u.signed_volume() - expected).abs() / expected < 0.03,
            "got {}, expected {expected}",
            u.signed_volume()
        );
    }

    #[test]
    fn coplanar_overlapping_cubes_recover_via_tiny_perturbation() {
        let a = cube(2.0);
        let b = shifted(cube(2.0), DVec3::new(1.0, 0.0, 0.0));
        let u = boolean_union(&a, &b).unwrap();
        assert!(u.is_closed());
        assert_eq!(u.non_manifold_edge_count(), 0);
        assert!(u.is_consistently_oriented());
        assert_eq!(u.connected_components().len(), 1);
        assert!(!u.has_self_intersections());
        // Expected union is a 3 x 2 x 2 box = 12.0 mm³.
        assert!(
            (u.signed_volume() - 12.0).abs() < 1e-2,
            "volume {}",
            u.signed_volume()
        );
    }

    #[test]
    fn cylinder_piercing_single_cube_face_produces_clean_union() {
        let a = shifted(cube(4.0), DVec3::splat(-2.0));
        let bar = x_cylinder(-3.5, 3.5, 0.6, 16);
        assert!(bar.is_closed() && bar.signed_volume() > 0.0);
        let u = boolean_union(&a, &bar).unwrap();
        assert!(u.is_closed());
        assert_eq!(u.non_manifold_edge_count(), 0);
        assert!(u.is_consistently_oriented());
        assert_eq!(u.connected_components().len(), 1);
        assert!(!u.has_self_intersections());
        // Box 64 + two protruding cylinder ends (each length 1.5, radius 0.6).
        let expected = 64.0 + 2.0 * 1.5 * PI * 0.6 * 0.6;
        assert!(
            (u.signed_volume() - expected).abs() < 0.3,
            "volume {} vs {expected}",
            u.signed_volume()
        );
    }

    #[test]
    fn disjoint_and_contained_solids_are_handled_cleanly() {
        let a = TriMesh::uv_sphere(2.0, 16, 8);
        let far = shifted(TriMesh::uv_sphere(1.5, 16, 8), DVec3::new(10.0, 0.0, 0.0));
        let disjoint = boolean_union(&a, &far).unwrap();
        assert!(disjoint.is_closed());
        assert_eq!(disjoint.connected_components().len(), 2);
        assert!(!disjoint.has_self_intersections());
        assert!(
            (disjoint.signed_volume() - (a.signed_volume() + far.signed_volume())).abs() < 1e-9
        );

        let inner = TriMesh::uv_sphere(0.8, 12, 6);
        let contained = boolean_union(&a, &inner).unwrap();
        assert!(contained.is_closed());
        assert_eq!(contained.connected_components().len(), 1);
        assert!((contained.signed_volume() - a.signed_volume()).abs() < 1e-9);
    }

    #[test]
    fn chain_of_two_spheres_and_bar_preserves_untouched_vertices_exactly() {
        let s1 = shifted(TriMesh::uv_sphere(2.0, 20, 10), DVec3::new(-4.0, 0.0, 0.0));
        let s2 = shifted(TriMesh::uv_sphere(2.0, 20, 10), DVec3::new(4.0, 0.0, 0.0));
        let bar = x_cylinder(-3.2, 3.2, 0.7, 16);
        let merged = boolean_union_many(&[&s1, &s2, &bar]).unwrap();
        assert!(merged.is_closed());
        assert_eq!(merged.non_manifold_edge_count(), 0);
        assert!(merged.is_consistently_oriented());
        assert_eq!(merged.connected_components().len(), 1);
        assert!(!merged.has_self_intersections());
        // Far ends of both spheres are completely untouched (bit-for-bit identical).
        for p in s1
            .positions
            .iter()
            .filter(|p| p.x < -4.5)
            .chain(s2.positions.iter().filter(|p| p.x > 4.5))
        {
            assert!(
                merged.positions.contains(p),
                "untouched vertex {p} moved or vanished"
            );
        }
    }
}
