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
    /// Returns a simplified copy within `max_error` (mm) with every abutment margin vertex locked,
    /// certified to remain closed, manifold and free of self-intersections both in `f64` and after
    /// `f32` STL quantization. Falls back to locking sharp connector seams first, and to the
    /// unsimplified merged mesh if simplification cannot preserve those invariants.
    pub fn simplified(&self, max_error: f64) -> TriMesh {
        let mut margin_locked = vec![false; self.mesh.positions.len()];
        for &v in &self.margin_vertices {
            if let Some(slot) = margin_locked.get_mut(v as usize) {
                *slot = true;
            }
        }
        if let Some(mesh) = try_certified_decimate(&self.mesh, max_error, margin_locked.clone()) {
            return mesh;
        }
        let mut seam_locked = margin_locked;
        lock_sharp_creases(&self.mesh, 0.8, &mut seam_locked);
        if let Some(mesh) = try_certified_decimate(&self.mesh, max_error, seam_locked) {
            return mesh;
        }
        self.mesh.clone()
    }
}

fn try_certified_decimate(mesh: &TriMesh, max_error: f64, locked: Vec<bool>) -> Option<TriMesh> {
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
    if !candidate.is_closed()
        || candidate.non_manifold_edge_count() > 0
        || !candidate.is_consistently_oriented()
        || candidate.connected_components().len() != 1
        || candidate.has_self_intersections()
    {
        return None;
    }
    let mut quantized = TriMesh::new(
        candidate
            .positions
            .iter()
            .map(|p| p.as_vec3().as_dvec3())
            .collect(),
        candidate.triangles.clone(),
    );
    quantized.weld(0.0);
    if !quantized.is_closed()
        || quantized.non_manifold_edge_count() > 0
        || !quantized.is_consistently_oriented()
        || quantized.connected_components().len() != 1
        || quantized.has_self_intersections()
    {
        return None;
    }
    Some(candidate)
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
        let simplified = merged.simplified(0.002);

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
}
