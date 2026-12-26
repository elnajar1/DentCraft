//! Merging bridge abutments, pontics and connectors into one closed, manifold watertight solid
//! while keeping abutment preparation margins exact.

use std::collections::HashMap;

use dentcraft_mesh::{BooleanError, Bvh, DecimateOptions, TriMesh, boolean_union_many, decimate};
use glam::DVec3;

use crate::{Crown, DesignError};

/// Maximum permitted deviation of any abutment margin vertex after merging a bridge, in mm.
pub const MAX_MARGIN_DEVIATION_MM: f64 = 0.01;

/// One physical part of a bridge to be unioned into a single watertight body.
#[derive(Clone, Copy, Debug)]
pub enum BridgePart<'a> {
    /// An abutment crown or coping whose exact margin vertices must be preserved.
    Abutment(&'a Crown),
    /// A pontic tooth body (closed, outward-facing manifold mesh).
    Pontic(&'a TriMesh),
    /// A connector joining two neighbouring bridge units (closed, outward-facing manifold mesh).
    Connector(&'a TriMesh),
}

/// Quality metrics reported for a merged bridge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BridgeReport {
    /// Connected components in the merged mesh (always 1 on success).
    pub components: usize,
    /// Worst 3D distance from any input abutment margin vertex to the merged mesh, in mm.
    pub max_margin_deviation_mm: f64,
    /// Enclosed volume of the merged bridge solid, in mm³.
    pub volume_mm3: f64,
    /// Smallest wall/occlusal thickness across the input abutment crowns, if any.
    pub min_thickness_mm: Option<f64>,
}

/// A merged bridge solid ready for export.
#[derive(Clone, Debug)]
pub struct MergedBridge {
    /// One closed, consistently oriented, self-intersection-free manifold mesh.
    pub mesh: TriMesh,
    /// Sorted, deduplicated vertex indices in `mesh` that lie on the abutment margins (to be
    /// locked during export simplification).
    pub margin_vertices: Vec<u32>,
    pub report: BridgeReport,
}

impl MergedBridge {
    /// Returns a mesh certified to remain closed, oriented, single-component and free of
    /// self-intersections both in `f64` and after `f32` STL quantization, with every abutment
    /// margin kept within [`MAX_MARGIN_DEVIATION_MM`].
    ///
    /// When `simplify_max_error` is `Some(max_error)`, simplifies within `max_error` (mm) with
    /// every abutment margin vertex locked, falling back to locking sharp connector seams and then
    /// to the unsimplified merged mesh. On the unsimplified path (and on simplification fallback),
    /// validates the mesh after `f32` quantization and cleans sub-`f32` seam slivers if needed.
    pub fn export_mesh(&self, simplify_max_error: Option<f64>) -> Result<TriMesh, DesignError> {
        if let Some(max_error) = simplify_max_error
            && (!max_error.is_finite() || max_error < 0.0)
        {
            return Err(DesignError::InvalidParameter(
                "max_error must be finite and non-negative",
            ));
        }

        let margin_points: Vec<DVec3> = self
            .margin_vertices
            .iter()
            .filter_map(|&v| self.mesh.positions.get(v as usize).copied())
            .collect();
        let mut margin_locked = vec![false; self.mesh.positions.len()];
        for &v in &self.margin_vertices {
            if let Some(slot) = margin_locked.get_mut(v as usize) {
                *slot = true;
            }
        }

        if let Some(max_error) = simplify_max_error {
            if let Some(mesh) =
                try_certified_decimate(&self.mesh, max_error, margin_locked.clone(), &margin_points)
            {
                return Ok(mesh);
            }
            let mut seam_locked = margin_locked.clone();
            lock_sharp_creases(&self.mesh, 0.8, &mut seam_locked);
            if let Some(mesh) =
                try_certified_decimate(&self.mesh, max_error, seam_locked, &margin_points)
            {
                return Ok(mesh);
            }
        }

        if let Some(mesh) = certify_for_stl(&self.mesh, &margin_points) {
            return Ok(mesh);
        }
        if let Some(mesh) = try_clean_f32_slivers(&self.mesh, &margin_locked, &margin_points) {
            return Ok(mesh);
        }
        Err(DesignError::BridgeMergeFailed(
            "merged mesh does not remain a closed, self-intersection-free manifold after f32 STL quantization"
                .into(),
        ))
    }

    /// Returns a simplified copy within `max_error` (mm) with every abutment margin vertex locked,
    /// certified to remain closed, manifold and free of self-intersections both in `f64` and after
    /// `f32` STL quantization. Falls back to locking sharp connector seams first, and to the
    /// `f32`-certified unsimplified mesh if simplification cannot preserve those invariants.
    pub fn simplified(&self, max_error: f64) -> Result<TriMesh, DesignError> {
        self.export_mesh(Some(max_error))
    }
}

fn is_valid_solid(mesh: &TriMesh) -> bool {
    mesh.is_closed()
        && mesh.non_manifold_edge_count() == 0
        && mesh.is_consistently_oriented()
        && mesh.connected_components().len() == 1
        && mesh.signed_volume() > 0.0
        && !mesh.has_self_intersections()
}

fn quantize_for_stl(mesh: &TriMesh) -> TriMesh {
    let mut quantized = TriMesh::new(
        mesh.positions
            .iter()
            .map(|p| p.as_vec3().as_dvec3())
            .collect(),
        mesh.triangles.clone(),
    );
    quantized.weld(0.0);
    quantized
}

fn certify_for_stl(mesh: &TriMesh, margin_points: &[DVec3]) -> Option<TriMesh> {
    if !is_valid_solid(mesh) {
        return None;
    }
    let quantized = quantize_for_stl(mesh);
    if !is_valid_solid(&quantized) {
        return None;
    }
    if !margin_points.is_empty() {
        let (_, max_dev) = locate_margin_vertices(&quantized, margin_points).ok()?;
        if max_dev > MAX_MARGIN_DEVIATION_MM {
            return None;
        }
    }
    if quantized.triangle_count() == mesh.triangle_count() {
        Some(mesh.clone())
    } else {
        Some(quantized)
    }
}

fn try_certified_decimate(
    mesh: &TriMesh,
    max_error: f64,
    locked: Vec<bool>,
    margin_points: &[DVec3],
) -> Option<TriMesh> {
    let (candidate, _) = decimate(
        mesh,
        &DecimateOptions {
            max_error,
            target_triangles: None,
            locked: Some(locked),
            keep_boundary: true,
        },
    )
    .ok()?;
    certify_for_stl(&candidate, margin_points)
}

fn try_clean_f32_slivers(
    mesh: &TriMesh,
    margin_locked: &[bool],
    margin_points: &[DVec3],
) -> Option<TriMesh> {
    let max_coord = mesh
        .positions
        .iter()
        .flat_map(|p| p.to_array())
        .map(f64::abs)
        .fold(1.0_f64, f64::max);
    let ulp = ((max_coord as f32).next_up() - (max_coord as f32)) as f64;
    let short_edge_sq = (ulp * 16.0).max(1e-4).powi(2);

    let mut local_locked = vec![true; mesh.positions.len()];
    let mut f32_seen: HashMap<[u32; 3], u32> = HashMap::with_capacity(mesh.positions.len());
    for (i, &p) in mesh.positions.iter().enumerate() {
        let key = p
            .as_vec3()
            .to_array()
            .map(|v| if v == 0.0 { 0 } else { v.to_bits() });
        if let Some(&prev) = f32_seen.get(&key) {
            if !margin_locked[prev as usize] {
                local_locked[prev as usize] = false;
            }
            if !margin_locked[i] {
                local_locked[i] = false;
            }
        } else {
            f32_seen.insert(key, i as u32);
        }
    }
    for (ti, &tri) in mesh.triangles.iter().enumerate() {
        let pts = tri.map(|v| mesh.positions[v as usize]);
        let qpts = pts.map(|p| p.as_vec3().as_dvec3());
        let f64_cross = mesh.triangle_cross(ti);
        let q_cross = (qpts[1] - qpts[0]).cross(qpts[2] - qpts[0]);
        let bad_tri = q_cross.length_squared() <= 1e-24 || q_cross.dot(f64_cross) <= 0.0;
        let has_short = (0..3).any(|k| pts[k].distance_squared(pts[(k + 1) % 3]) <= short_edge_sq);
        if bad_tri || has_short {
            for &v in &tri {
                if !margin_locked[v as usize] {
                    local_locked[v as usize] = false;
                }
            }
        }
    }
    if local_locked.iter().all(|&l| l) {
        return None;
    }
    let max_error = (ulp * 8.0).clamp(1e-4, 0.002);
    try_certified_decimate(mesh, max_error, local_locked, margin_points)
}

fn lock_sharp_creases(mesh: &TriMesh, min_cos: f64, locked: &mut [bool]) {
    let normals: Vec<DVec3> = (0..mesh.triangles.len())
        .map(|i| mesh.triangle_cross(i).normalize_or_zero())
        .collect();
    for ([u, v], tris) in mesh.edge_map() {
        if tris.len() == 2 && normals[tris[0] as usize].dot(normals[tris[1] as usize]) < min_cos {
            locked[u as usize] = true;
            locked[v as usize] = true;
        }
    }
}

/// Combines abutment crowns, pontics and connectors of a bridge into one closed, manifold,
/// self-intersection-free mesh.
///
/// Abutments are folded into the accumulator before pontics and connectors so that whenever a
/// coplanar/tangent retry needs a tiny rigid perturbation, only non-abutment parts move and the
/// abutment margins stay bit-for-bit untouched. Every abutment margin vertex is checked against
/// the merged mesh and must remain within [`MAX_MARGIN_DEVIATION_MM`] (0.01 mm).
pub fn merge_bridge(parts: &[BridgePart<'_>]) -> Result<MergedBridge, DesignError> {
    if parts.is_empty() {
        return Err(DesignError::EmptyBridge);
    }

    let mut abutments: Vec<&Crown> = Vec::new();
    let mut pontics: Vec<&TriMesh> = Vec::new();
    let mut connectors: Vec<&TriMesh> = Vec::new();
    for &part in parts {
        match part {
            BridgePart::Abutment(crown) => abutments.push(crown),
            BridgePart::Pontic(mesh) => pontics.push(mesh),
            BridgePart::Connector(mesh) => connectors.push(mesh),
        }
    }

    let mut margin_points: Vec<DVec3> = Vec::new();
    let mut min_thickness: Option<f64> = None;
    for crown in &abutments {
        for &v in &crown.margin_vertices {
            let Some(&p) = crown.mesh.positions.get(v as usize) else {
                return Err(DesignError::InvalidBridgePart(
                    "abutment margin vertex index out of range".into(),
                ));
            };
            margin_points.push(p);
        }
        let t = crown.report.min_thickness;
        min_thickness = Some(min_thickness.map_or(t, |cur| cur.min(t)));
    }

    // Order abutments first, then pontics, then connectors so abutments sit in the unperturbed
    // left operand during union retries.
    let mut ordered: Vec<&TriMesh> = Vec::with_capacity(parts.len());
    ordered.extend(abutments.iter().map(|c| &c.mesh));
    ordered.extend(pontics);
    ordered.extend(connectors);

    let mesh = boolean_union_many(&ordered).map_err(map_boolean_error)?;

    if !mesh.is_closed() || mesh.non_manifold_edge_count() > 0 || !mesh.is_consistently_oriented() {
        return Err(DesignError::BridgeMergeFailed(
            "merged mesh is not a closed oriented manifold".into(),
        ));
    }
    let components = mesh.connected_components().len();
    if components != 1 {
        return Err(DesignError::BridgeDisconnected { components });
    }
    if mesh.has_self_intersections() {
        return Err(DesignError::BridgeSelfIntersection);
    }

    let (margin_vertices, max_margin_deviation_mm) = locate_margin_vertices(&mesh, &margin_points)?;
    if max_margin_deviation_mm > MAX_MARGIN_DEVIATION_MM {
        return Err(DesignError::BridgeMarginDeviation {
            deviation_mm: max_margin_deviation_mm,
            limit_mm: MAX_MARGIN_DEVIATION_MM,
        });
    }

    let volume_mm3 = mesh.signed_volume();
    Ok(MergedBridge {
        mesh,
        margin_vertices,
        report: BridgeReport {
            components,
            max_margin_deviation_mm,
            volume_mm3,
            min_thickness_mm: min_thickness,
        },
    })
}

/// Convenience wrapper for merging raw closed part meshes (e.g. from the CLI where separate STL
/// files do not carry crown margin metadata).
///
/// Because raw meshes have no abutment margin vertex indices (`margin_vertices` is empty), callers
/// simplifying the merged result should cap `max_error` at [`MAX_MARGIN_DEVIATION_MM`] (0.01 mm)
/// so abutment margins cannot drift beyond tolerance.
pub fn merge_bridge_meshes(meshes: &[&TriMesh]) -> Result<MergedBridge, DesignError> {
    let parts: Vec<BridgePart<'_>> = meshes.iter().map(|&m| BridgePart::Pontic(m)).collect();
    merge_bridge(&parts)
}

fn map_boolean_error(err: BooleanError) -> DesignError {
    match err {
        BooleanError::InvalidMesh
        | BooleanError::DegenerateTriangle
        | BooleanError::NotClosedManifold
        | BooleanError::InvertedOrientation => DesignError::InvalidBridgePart(err.to_string()),
        BooleanError::IntersectionFailed => DesignError::BridgeMergeFailed(err.to_string()),
    }
}

fn pos_bits(p: DVec3) -> [u64; 3] {
    p.to_array().map(|c| if c == 0.0 { 0 } else { c.to_bits() })
}

fn locate_margin_vertices(
    mesh: &TriMesh,
    margin_points: &[DVec3],
) -> Result<(Vec<u32>, f64), DesignError> {
    if margin_points.is_empty() {
        return Ok((Vec::new(), 0.0));
    }
    let mut exact: HashMap<[u64; 3], u32> = HashMap::with_capacity(mesh.positions.len());
    for (i, &p) in mesh.positions.iter().enumerate() {
        exact.entry(pos_bits(p)).or_insert(i as u32);
    }

    let mut bvh: Option<Bvh> = None;
    let mut locked = Vec::with_capacity(margin_points.len());
    let mut max_dev = 0.0_f64;

    for &p in margin_points {
        if let Some(&vid) = exact.get(&pos_bits(p)) {
            locked.push(vid);
            continue;
        }
        let tree = bvh.get_or_insert_with(|| Bvh::build(mesh));
        let hit = tree
            .closest_point(mesh, p)
            .ok_or_else(|| DesignError::BridgeMergeFailed("empty merged mesh".into()))?;
        max_dev = max_dev.max(hit.distance);
        let tri = mesh.triangles[hit.triangle as usize];
        let nearest_v = *tri
            .iter()
            .min_by(|&&a, &&b| {
                mesh.positions[a as usize]
                    .distance_squared(p)
                    .total_cmp(&mesh.positions[b as usize].distance_squared(p))
            })
            .unwrap();
        locked.push(nearest_v);
    }

    locked.sort_unstable();
    locked.dedup();
    Ok((locked, max_dev))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::crown_template;
    use crate::{
        CrownParams, InnerSurfaceParams, StumpParams, auto_placement, build_crown, inner_surface,
        prepared_stump,
    };
    use glam::DQuat;
    use std::f64::consts::TAU;

    fn build_abutment(center_x: f64) -> Crown {
        let mut die = prepared_stump(&StumpParams {
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        let shift = DVec3::new(center_x, 0.0, 0.0);
        for p in &mut die.mesh.positions {
            *p += shift;
        }
        for p in &mut die.margin {
            *p += shift;
        }
        let inner = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: 0.1,
                ..Default::default()
            },
        )
        .unwrap();
        let (template, cervical) = crown_template(4.0, 5.5, 48, 12).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap()
    }

    /// Closed anatomical pontic centred at `(0, 0, 4.0)` spanning `x ∈ [-3.9, 3.9]`,
    /// `y ∈ [-3.5, 3.5]`, `z ∈ [1.6, 6.4]`.
    fn synthetic_pontic() -> TriMesh {
        let mut mesh = TriMesh::uv_sphere(1.0, 32, 16);
        for p in &mut mesh.positions {
            let mut q = DVec3::new(p.x * 3.9, p.y * 3.5, p.z * 2.4);
            if p.z > 0.0 {
                // Gentle occlusal cusp relief on the top hemisphere.
                let cusp = 0.25 * (p.x * std::f64::consts::PI).cos().powi(2) * p.z;
                q.z += cusp;
            }
            *p = q + DVec3::new(0.0, 0.0, 4.0);
        }
        mesh
    }

    /// Closed elliptical connector bar along X from `x0` to `x1`, centred at `(y0, z0)`.
    fn synthetic_connector(
        x0: f64,
        x1: f64,
        y0: f64,
        z0: f64,
        ry: f64,
        rz: f64,
        segments: u32,
    ) -> TriMesh {
        let mut positions = Vec::with_capacity((segments * 2 + 2) as usize);
        let mut triangles = Vec::with_capacity((segments * 4) as usize);
        for &x in &[x0, x1] {
            for s in 0..segments {
                let phi = TAU * s as f64 / segments as f64;
                positions.push(DVec3::new(x, y0 + ry * phi.cos(), z0 + rz * phi.sin()));
            }
        }
        let c0 = positions.len() as u32;
        positions.push(DVec3::new(x0, y0, z0));
        let c1 = positions.len() as u32;
        positions.push(DVec3::new(x1, y0, z0));
        for s in 0..segments {
            let next = (s + 1) % segments;
            let (a0, b0) = (s, next);
            let (a1, b1) = (segments + s, segments + next);
            triangles.push([a0, b0, b1]);
            triangles.push([a0, b1, a1]);
            triangles.push([c0, b0, a0]);
            triangles.push([c1, a1, b1]);
        }
        TriMesh::new(positions, triangles)
    }

    fn rotate_crown(crown: &mut Crown, rot: DQuat, offset: DVec3) {
        for p in &mut crown.mesh.positions {
            *p = rot * *p + offset;
        }
    }

    fn rotate_mesh(mesh: &mut TriMesh, rot: DQuat, offset: DVec3) {
        for p in &mut mesh.positions {
            *p = rot * *p + offset;
        }
    }

    /// Scoreboard-style test: a synthetic 3-unit bridge (2 abutments + 1 pontic + 2 connectors)
    /// merges and exports as one closed, manifold STL with one component, no self-intersections,
    /// and abutment margins unchanged within 0.01 mm (checked at vertices and margin edge
    /// midpoints, before and after binary STL round-trip).
    #[test]
    fn scoreboard_synthetic_three_unit_bridge_exports_watertight_with_exact_margins() {
        let c14 = build_abutment(-8.5);
        let c16 = build_abutment(8.5);
        let pontic = synthetic_pontic();
        let conn_14_15 = synthetic_connector(-5.35, -3.2, 0.0, 3.7, 1.6, 1.2, 24);
        let conn_15_16 = synthetic_connector(3.2, 5.35, 0.0, 3.7, 1.6, 1.2, 24);

        let merged = merge_bridge(&[
            BridgePart::Abutment(&c14),
            BridgePart::Pontic(&pontic),
            BridgePart::Abutment(&c16),
            BridgePart::Connector(&conn_14_15),
            BridgePart::Connector(&conn_15_16),
        ])
        .unwrap();

        assert_eq!(merged.report.components, 1);
        assert!(merged.mesh.is_closed());
        assert_eq!(merged.mesh.non_manifold_edge_count(), 0);
        assert!(merged.mesh.is_consistently_oriented());
        assert!(!merged.mesh.has_self_intersections());
        assert!(
            merged.report.max_margin_deviation_mm <= MAX_MARGIN_DEVIATION_MM,
            "margin deviation {} mm",
            merged.report.max_margin_deviation_mm
        );
        let sum_volumes = c14.mesh.signed_volume()
            + c16.mesh.signed_volume()
            + pontic.signed_volume()
            + conn_14_15.signed_volume()
            + conn_15_16.signed_volume();
        assert!(
            merged.report.volume_mm3 > c14.mesh.signed_volume() + c16.mesh.signed_volume()
                && merged.report.volume_mm3 < sum_volumes,
            "volume {} vs sum {sum_volumes}",
            merged.report.volume_mm3
        );

        // Simplify with margin vertices locked, export to binary STL and reload.
        let simplified = merged.simplified(0.002).unwrap();

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-bridge-scoreboard-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("synthetic_16-14_bridge.stl");
        dentcraft_io::save_mesh(&path, &simplified).unwrap();
        let loaded = dentcraft_io::load_mesh(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(loaded.connected_components().len(), 1);
        assert!(loaded.is_closed());
        assert_eq!(loaded.non_manifold_edge_count(), 0);
        assert!(loaded.is_consistently_oriented());
        assert!(!loaded.has_self_intersections());

        // Check true 3D margin distance at every margin vertex AND every margin edge midpoint.
        let bvh = Bvh::build(&loaded);
        for crown in [&c14, &c16] {
            let n = crown.margin_vertices.len();
            for i in 0..n {
                let a = crown.mesh.positions[crown.margin_vertices[i] as usize];
                let b = crown.mesh.positions[crown.margin_vertices[(i + 1) % n] as usize];
                for sample in [a, a.lerp(b, 0.5)] {
                    let dist = bvh.closest_point(&loaded, sample).unwrap().distance;
                    assert!(
                        dist <= MAX_MARGIN_DEVIATION_MM,
                        "margin sample drifted by {dist:.6} mm (limit {MAX_MARGIN_DEVIATION_MM})"
                    );
                }
            }
        }
    }

    #[test]
    fn tilted_non_grid_aligned_three_unit_bridge_merges_cleanly() {
        let rot = DQuat::from_axis_angle(DVec3::new(0.4, -0.7, 0.5).normalize(), 0.52);
        let offset = DVec3::new(12.3, -7.8, 5.1);
        let mut c14 = build_abutment(-8.5);
        let mut c16 = build_abutment(8.5);
        let mut pontic = synthetic_pontic();
        let mut conn_14_15 = synthetic_connector(-5.35, -3.2, 0.0, 3.7, 1.6, 1.2, 24);
        let mut conn_15_16 = synthetic_connector(3.2, 5.35, 0.0, 3.7, 1.6, 1.2, 24);
        rotate_crown(&mut c14, rot, offset);
        rotate_crown(&mut c16, rot, offset);
        rotate_mesh(&mut pontic, rot, offset);
        rotate_mesh(&mut conn_14_15, rot, offset);
        rotate_mesh(&mut conn_15_16, rot, offset);

        let merged = merge_bridge(&[
            BridgePart::Abutment(&c14),
            BridgePart::Pontic(&pontic),
            BridgePart::Abutment(&c16),
            BridgePart::Connector(&conn_14_15),
            BridgePart::Connector(&conn_15_16),
        ])
        .unwrap();

        assert_eq!(merged.report.components, 1);
        assert!(merged.mesh.is_closed());
        assert_eq!(merged.mesh.non_manifold_edge_count(), 0);
        assert!(merged.mesh.is_consistently_oriented());
        assert!(!merged.mesh.has_self_intersections());
        assert!(merged.report.max_margin_deviation_mm <= MAX_MARGIN_DEVIATION_MM);
    }

    #[test]
    fn rejects_empty_disconnected_and_open_bridge_inputs() {
        assert!(matches!(merge_bridge(&[]), Err(DesignError::EmptyBridge)));

        let s1 = TriMesh::uv_sphere(2.0, 16, 8);
        let mut s2 = TriMesh::uv_sphere(2.0, 16, 8);
        for p in &mut s2.positions {
            *p += DVec3::new(10.0, 0.0, 0.0);
        }
        assert!(matches!(
            merge_bridge_meshes(&[&s1, &s2]),
            Err(DesignError::BridgeDisconnected { components: 2 })
        ));

        let mut open = TriMesh::uv_sphere(2.0, 16, 8);
        open.triangles.pop();
        assert!(matches!(
            merge_bridge_meshes(&[&open]),
            Err(DesignError::InvalidBridgePart(_))
        ));
    }

    #[test]
    fn unsimplified_tilted_three_unit_bridge_40mm_from_origin_round_trips_through_stl() {
        let rot = DQuat::from_axis_angle(DVec3::new(0.4, -0.7, 0.5).normalize(), 0.52);
        let offset = DVec3::new(31.4, -22.7, 15.8); // ~41.8 mm from origin
        assert!(offset.length() > 40.0);

        let mut c14 = build_abutment(-8.5);
        let mut c16 = build_abutment(8.5);
        let mut pontic = synthetic_pontic();
        let mut conn_14_15 = synthetic_connector(-5.35, -3.2, 0.0, 3.7, 1.6, 1.2, 24);
        let mut conn_15_16 = synthetic_connector(3.2, 5.35, 0.0, 3.7, 1.6, 1.2, 24);
        rotate_crown(&mut c14, rot, offset);
        rotate_crown(&mut c16, rot, offset);
        rotate_mesh(&mut pontic, rot, offset);
        rotate_mesh(&mut conn_14_15, rot, offset);
        rotate_mesh(&mut conn_15_16, rot, offset);

        let merged = merge_bridge(&[
            BridgePart::Abutment(&c14),
            BridgePart::Pontic(&pontic),
            BridgePart::Abutment(&c16),
            BridgePart::Connector(&conn_14_15),
            BridgePart::Connector(&conn_15_16),
        ])
        .unwrap();

        let export = merged.export_mesh(None).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-bridge-unsimplified-40mm-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tilted_40mm_unsimplified.stl");
        dentcraft_io::save_mesh(&path, &export).unwrap();
        let loaded = dentcraft_io::load_mesh(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(loaded.triangle_count(), export.triangle_count());
        assert_eq!(loaded.connected_components().len(), 1);
        assert!(loaded.is_closed());
        assert_eq!(loaded.non_manifold_edge_count(), 0);
        assert!(loaded.is_consistently_oriented());
        assert!(loaded.signed_volume() > 0.0);
        assert!(!loaded.has_self_intersections());

        let bvh = Bvh::build(&loaded);
        for crown in [&c14, &c16] {
            let n = crown.margin_vertices.len();
            for i in 0..n {
                let a = crown.mesh.positions[crown.margin_vertices[i] as usize];
                let b = crown.mesh.positions[crown.margin_vertices[(i + 1) % n] as usize];
                for sample in [a, a.lerp(b, 0.5)] {
                    let dist = bvh.closest_point(&loaded, sample).unwrap().distance;
                    assert!(
                        dist <= MAX_MARGIN_DEVIATION_MM,
                        "unsimplified 40 mm margin drifted by {dist:.6} mm"
                    );
                }
            }
        }
    }

    #[test]
    fn export_mesh_rejects_solid_that_degenerates_under_f32_quantization() {
        // A 1e-7 mm thick box at ~40 mm from the origin is a valid closed, oriented,
        // self-intersection-free manifold in f64, but collapses to zero-volume duplicate faces
        // under f32 STL quantization (1 ULP at 40 mm is ~3.8e-6 mm).
        let base = DVec3::new(40.0, 0.0, 40.0);
        let dz = 1e-7;
        let positions = vec![
            base + DVec3::new(0.0, 0.0, 0.0),
            base + DVec3::new(1.0, 0.0, 0.0),
            base + DVec3::new(1.0, 1.0, 0.0),
            base + DVec3::new(0.0, 1.0, 0.0),
            base + DVec3::new(0.0, 0.0, dz),
            base + DVec3::new(1.0, 0.0, dz),
            base + DVec3::new(1.0, 1.0, dz),
            base + DVec3::new(0.0, 1.0, dz),
        ];
        let triangles = vec![
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        let thin_box = TriMesh::new(positions, triangles);
        assert!(is_valid_solid(&thin_box));

        let merged = MergedBridge {
            report: BridgeReport {
                components: 1,
                max_margin_deviation_mm: 0.0,
                volume_mm3: thin_box.signed_volume(),
                min_thickness_mm: None,
            },
            margin_vertices: (0..8).collect(),
            mesh: thin_box,
        };

        assert!(matches!(
            merged.export_mesh(None),
            Err(DesignError::BridgeMergeFailed(_))
        ));
        assert!(matches!(
            merged.simplified(0.002),
            Err(DesignError::BridgeMergeFailed(_))
        ));
    }

    fn build_noisy_abutment(center_x: f64, seed: f64) -> (Crown, crate::InnerSurface) {
        let stump = StumpParams {
            segments: 96,
            ..Default::default()
        };
        let mut die = prepared_stump(&stump).unwrap();
        // Deterministic scan-like 6 um radial noise on the steep preparation walls.
        for p in &mut die.mesh.positions {
            if p.z > stump.margin_height + 0.5 && p.z < stump.margin_height + stump.height - 0.5 {
                let radial = DVec3::new(p.x, p.y, 0.0).normalize_or_zero();
                let noise = 0.006 * (p.x * 73.0 + p.y * 41.0 + p.z * 57.0 + seed).sin();
                *p += radial * noise;
            }
        }
        let shift = DVec3::new(center_x, 0.0, 0.0);
        for p in &mut die.mesh.positions {
            *p += shift;
        }
        for p in &mut die.margin {
            *p += shift;
        }
        let inner = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: 0.1,
                ..Default::default()
            },
        )
        .unwrap();
        let (mut template, cervical) = crown_template(4.0, 5.5, 48, 12).unwrap();
        // Deterministic 15 um scan-like surface noise on the outer anatomy above the cervical ring.
        for p in &mut template.positions {
            if p.z > 0.8 {
                let dir = DVec3::new(p.x, p.y, p.z * 0.3).normalize_or_zero();
                let noise = 0.015 * (p.x * 53.0 + p.y * 67.0 + p.z * 43.0 + seed).sin();
                *p += dir * noise;
            }
        }
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap();
        (crown, inner)
    }

    #[test]
    fn noisy_tilted_three_unit_bridge_preserves_margins_and_intaglio_interiors() {
        let rot = DQuat::from_axis_angle(DVec3::new(-0.55, 0.62, 0.56).normalize(), 0.61);
        let offset = DVec3::new(-24.5, 29.3, 14.2); // ~40.7 mm from origin

        let (mut c14, mut inner14) = build_noisy_abutment(-8.5, 1.3);
        let (mut c16, mut inner16) = build_noisy_abutment(8.5, 4.7);
        let mut pontic = synthetic_pontic();
        for p in &mut pontic.positions {
            let dir = (*p - DVec3::new(0.0, 0.0, 4.0)).normalize_or_zero();
            let noise = 0.015 * (p.x * 61.0 + p.y * 47.0 + p.z * 79.0).sin();
            *p += dir * noise;
        }
        let mut conn_14_15 = synthetic_connector(-5.35, -3.2, 0.0, 3.7, 1.6, 1.2, 24);
        let mut conn_15_16 = synthetic_connector(3.2, 5.35, 0.0, 3.7, 1.6, 1.2, 24);

        rotate_crown(&mut c14, rot, offset);
        rotate_crown(&mut c16, rot, offset);
        rotate_mesh(&mut inner14.mesh, rot, offset);
        rotate_mesh(&mut inner16.mesh, rot, offset);
        rotate_mesh(&mut pontic, rot, offset);
        rotate_mesh(&mut conn_14_15, rot, offset);
        rotate_mesh(&mut conn_15_16, rot, offset);

        let merged = merge_bridge(&[
            BridgePart::Abutment(&c14),
            BridgePart::Pontic(&pontic),
            BridgePart::Abutment(&c16),
            BridgePart::Connector(&conn_14_15),
            BridgePart::Connector(&conn_15_16),
        ])
        .unwrap();

        let dir =
            std::env::temp_dir().join(format!("dentcraft-bridge-noisy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        for (label, simplify, intaglio_limit) in [
            ("unsimplified", None, 0.001),
            ("simplified", Some(0.002), 0.003),
        ] {
            let export = merged.export_mesh(simplify).unwrap();
            let path = dir.join(format!("noisy_{label}.stl"));
            dentcraft_io::save_mesh(&path, &export).unwrap();
            let loaded = dentcraft_io::load_mesh(&path).unwrap();

            assert_eq!(loaded.triangle_count(), export.triangle_count(), "{label}");
            assert_eq!(loaded.connected_components().len(), 1, "{label}");
            assert!(loaded.is_closed(), "{label}");
            assert_eq!(loaded.non_manifold_edge_count(), 0, "{label}");
            assert!(loaded.is_consistently_oriented(), "{label}");
            assert!(!loaded.has_self_intersections(), "{label}");

            let bvh = Bvh::build(&loaded);
            for (crown, inner) in [(&c14, &inner14), (&c16, &inner16)] {
                let n = crown.margin_vertices.len();
                for i in 0..n {
                    let a = crown.mesh.positions[crown.margin_vertices[i] as usize];
                    let b = crown.mesh.positions[crown.margin_vertices[(i + 1) % n] as usize];
                    for sample in [a, a.lerp(b, 0.5)] {
                        let dist = bvh.closest_point(&loaded, sample).unwrap().distance;
                        assert!(
                            dist <= MAX_MARGIN_DEVIATION_MM,
                            "{label}: noisy margin drifted by {dist:.6} mm"
                        );
                    }
                }
                // Check true 3D distance at every intaglio triangle's vertices, edge midpoints and centroid.
                for ti in 0..inner.mesh.triangle_count() {
                    let [a, b, c] = inner.mesh.triangle(ti);
                    for sample in [
                        a,
                        b,
                        c,
                        a.lerp(b, 0.5),
                        b.lerp(c, 0.5),
                        c.lerp(a, 0.5),
                        (a + b + c) / 3.0,
                    ] {
                        let dist = bvh.closest_point(&loaded, sample).unwrap().distance;
                        assert!(
                            dist <= intaglio_limit,
                            "{label}: noisy intaglio triangle {ti} drifted by {dist:.6} mm (limit {intaglio_limit})"
                        );
                    }
                }
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A valid `f64` bridge whose pontic–connector seam carries a sliver thinner than one `f32`
    /// ULP on non-margin vertices folds under STL quantization; `export_mesh` (Simplify off) must
    /// repair it while margins and intaglio stay within 0.002 mm.
    #[test]
    fn export_mesh_repairs_sub_f32_seam_sliver_on_non_margin_vertices() {
        const LIMIT_MM: f64 = 0.002;
        let rot = DQuat::from_axis_angle(DVec3::new(-0.55, 0.62, 0.56).normalize(), 0.61);
        let offset = DVec3::new(-24.5, 29.3, 14.2); // ~40.7 mm from origin: 1 f32 ULP ~3.8e-6 mm

        let (mut c14, mut inner14) = build_noisy_abutment(-8.5, 2.1);
        let (mut c16, mut inner16) = build_noisy_abutment(8.5, 5.9);
        let mut pontic = synthetic_pontic();
        let mut conn_14_15 = synthetic_connector(-5.35, -3.2, 0.0, 3.7, 1.6, 1.2, 24);
        let mut conn_15_16 = synthetic_connector(3.2, 5.35, 0.0, 3.7, 1.6, 1.2, 24);
        rotate_crown(&mut c14, rot, offset);
        rotate_crown(&mut c16, rot, offset);
        rotate_mesh(&mut inner14.mesh, rot, offset);
        rotate_mesh(&mut inner16.mesh, rot, offset);
        rotate_mesh(&mut pontic, rot, offset);
        rotate_mesh(&mut conn_14_15, rot, offset);
        rotate_mesh(&mut conn_15_16, rot, offset);

        let merged = merge_bridge(&[
            BridgePart::Abutment(&c14),
            BridgePart::Pontic(&pontic),
            BridgePart::Abutment(&c16),
            BridgePart::Connector(&conn_14_15),
            BridgePart::Connector(&conn_15_16),
        ])
        .unwrap();
        let margin_points: Vec<DVec3> = merged
            .margin_vertices
            .iter()
            .map(|&v| merged.mesh.positions[v as usize])
            .collect();
        let on_margin: std::collections::HashSet<u32> =
            merged.margin_vertices.iter().copied().collect();

        // Split a seam triangle [a, b, c] by a vertex 1e-7 mm inside its edge ab (in its plane),
        // so the sliver [a, b, p] is a valid f64 triangle far below f32 resolution. Take the
        // first seam triangle off the margins whose sliver folds in f32, so that the raw f32
        // quantization of the whole bridge cannot be certified.
        let inv = rot.inverse();
        let mut fixture = None;
        for ti in 0..merged.mesh.triangle_count() {
            let tri = merged.mesh.triangles[ti];
            if tri.iter().any(|v| on_margin.contains(v)) {
                continue;
            }
            let [pa, pb, pc] = merged.mesh.triangle(ti);
            let local = inv * ((pa + pb + pc) / 3.0 - offset);
            let at_seam = (3.3..3.95).contains(&local.x.abs())
                && local.y.abs() < 1.7
                && (local.z - 3.7).abs() < 1.3;
            if !at_seam {
                continue;
            }
            let normal = (pb - pa).cross(pc - pa).normalize();
            let inward = normal.cross((pb - pa).normalize());
            let p = pa.lerp(pb, 0.5) + inward * 1e-7;
            let q = |v: DVec3| v.as_vec3().as_dvec3();
            if (q(pb) - q(pa)).cross(q(p) - q(pa)).dot(normal) > 0.0 {
                continue; // this sliver keeps its orientation in f32
            }
            let mut mesh = merged.mesh.clone();
            let pi = mesh.positions.len() as u32;
            mesh.positions.push(p);
            let [a, b, c] = tri;
            mesh.triangles[ti] = [a, b, pi];
            mesh.triangles.push([b, c, pi]);
            mesh.triangles.push([c, a, pi]);
            if is_valid_solid(&mesh) && certify_for_stl(&mesh, &margin_points).is_none() {
                fixture = Some(mesh);
                break;
            }
        }
        let mesh = fixture.expect("a seam triangle whose sub-f32 sliver folds under f32");
        let sliver_triangles = mesh.triangle_count();
        let sliver = MergedBridge {
            mesh,
            margin_vertices: merged.margin_vertices.clone(),
            report: merged.report,
        };

        let export = sliver.export_mesh(None).unwrap();
        assert!(
            export.triangle_count() < sliver_triangles,
            "the sliver was not collapsed"
        );
        let quantized = quantize_for_stl(&export);
        assert!(is_valid_solid(&quantized));

        let dir =
            std::env::temp_dir().join(format!("dentcraft-bridge-sliver-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sliver_unsimplified.stl");
        dentcraft_io::save_mesh(&path, &export).unwrap();
        let loaded = dentcraft_io::load_mesh(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(loaded.triangle_count(), export.triangle_count());
        assert_eq!(loaded.connected_components().len(), 1);
        assert!(loaded.is_closed());
        assert_eq!(loaded.non_manifold_edge_count(), 0);
        assert!(loaded.is_consistently_oriented());
        assert!(loaded.signed_volume() > 0.0);
        assert!(!loaded.has_self_intersections());

        let bvh = Bvh::build(&loaded);
        for (crown, inner) in [(&c14, &inner14), (&c16, &inner16)] {
            let n = crown.margin_vertices.len();
            for i in 0..n {
                let a = crown.mesh.positions[crown.margin_vertices[i] as usize];
                let b = crown.mesh.positions[crown.margin_vertices[(i + 1) % n] as usize];
                for sample in [a, a.lerp(b, 0.5)] {
                    let dist = bvh.closest_point(&loaded, sample).unwrap().distance;
                    assert!(dist <= LIMIT_MM, "margin drifted by {dist:.6} mm");
                }
            }
            for ti in 0..inner.mesh.triangle_count() {
                let [a, b, c] = inner.mesh.triangle(ti);
                for sample in [
                    a,
                    b,
                    c,
                    a.lerp(b, 0.5),
                    b.lerp(c, 0.5),
                    c.lerp(a, 0.5),
                    (a + b + c) / 3.0,
                ] {
                    let dist = bvh.closest_point(&loaded, sample).unwrap().distance;
                    assert!(
                        dist <= LIMIT_MM,
                        "intaglio triangle {ti} drifted by {dist:.6} mm"
                    );
                }
            }
        }
    }
}
