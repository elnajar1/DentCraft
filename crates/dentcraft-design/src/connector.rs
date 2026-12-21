//! Bridge connector cross-section area measurement and material-minimum checks.
//!
//! Slices connected or merged bridge geometry with planes perpendicular to the line between
//! neighbouring unit centres across the connector region, computes the smallest closed
//! cross-section area (mm²), and classifies it against a material's minimum connector area.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use dentcraft_mesh::{Aabb, TriMesh};
use glam::{DVec2, DVec3};

use crate::{
    DesignError,
    geometry::{Frame, unit_axis},
};

/// Factor above the material minimum below which a passing connector is marked amber (marginal):
/// areas in `[min, min * CONNECTOR_MARGINAL_FACTOR)` are marginal and areas
/// `>= min * CONNECTOR_MARGINAL_FACTOR` are ok.
pub const CONNECTOR_MARGINAL_FACTOR: f64 = 1.10;

/// Traffic-light classification of a connector's minimum cross-section area against a material
/// minimum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectorStatus {
    /// Meets the material minimum with at least 10 % safety margin (green).
    Ok,
    /// Meets the material minimum, but within 10 % of the limit (amber).
    Marginal,
    /// Below the material minimum, or no closed cross-section spans the connector (red).
    BelowMinimum,
}

/// Parameters controlling plane slicing across a connector region.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConnectorMeasureParams {
    /// Start of the sampled region along the `center_a -> center_b` segment, in `(0, 1)`.
    pub span_start: f64,
    /// End of the sampled region along the `center_a -> center_b` segment, in `(0, 1)`.
    pub span_end: f64,
    /// Number of evenly spaced slicing planes across `[span_start, span_end]` (at least 1).
    pub samples: usize,
}

impl Default for ConnectorMeasureParams {
    fn default() -> Self {
        Self {
            span_start: 0.2,
            span_end: 0.8,
            samples: 41,
        }
    }
}

impl ConnectorMeasureParams {
    fn validate(self) -> Result<(), DesignError> {
        if self.samples == 0 {
            return Err(DesignError::InvalidParameter("samples must be at least 1"));
        }
        if !self.span_start.is_finite()
            || !self.span_end.is_finite()
            || self.span_start <= 0.0
            || self.span_end >= 1.0
            || self.span_start > self.span_end
        {
            return Err(DesignError::InvalidParameter(
                "connector span must satisfy 0 < span_start <= span_end < 1",
            ));
        }
        Ok(())
    }
}

/// Cross-section measurement on a single slicing plane.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectorSlice {
    /// Fractional position along `center_a -> center_b`.
    pub t: f64,
    /// Plane origin on the line between unit centres.
    pub origin: DVec3,
    /// Net closed cross-section area on this plane, in mm² (`0.0` if no closed section exists).
    pub area_mm2: f64,
    /// Closed 3D loop(s) forming the measured cross-section on this plane.
    pub loops: Vec<Vec<DVec3>>,
}

/// Minimum cross-section measurement across a connector region.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectorMeasurement {
    /// Smallest closed cross-section area across all sampled planes, in mm².
    pub min_area_mm2: f64,
    /// The slicing plane where `min_area_mm2` was attained.
    pub min_slice: ConnectorSlice,
    /// Unit direction pointing from `center_a` to `center_b`.
    pub axis: DVec3,
    /// Distance between `center_a` and `center_b`, in mm.
    pub span_mm: f64,
    /// Number of sampled planes that produced a non-empty closed cross-section.
    pub closed_slices: usize,
    /// Total number of sampled planes.
    pub total_slices: usize,
}

/// Comparison of a measured connector cross-section against the material's minimum area.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectorCheck {
    /// Measured minimum closed cross-section area, in mm².
    pub area_mm2: f64,
    /// Material's required minimum cross-section area, in mm².
    pub min_area_mm2: f64,
    /// Green / amber / red state against `min_area_mm2`.
    pub status: ConnectorStatus,
    /// Full cross-section measurement details.
    pub measurement: ConnectorMeasurement,
}

/// Classifies a measured connector area (mm²) against the material minimum (mm²).
///
/// - `< min_area_mm2` (or non-positive / non-finite): [`ConnectorStatus::BelowMinimum`] (red)
/// - `[min_area_mm2, min_area_mm2 * 1.10)`: [`ConnectorStatus::Marginal`] (amber)
/// - `>= min_area_mm2 * 1.10`: [`ConnectorStatus::Ok`] (green)
pub fn classify_connector_area(area_mm2: f64, min_area_mm2: f64) -> ConnectorStatus {
    if !area_mm2.is_finite() || !min_area_mm2.is_finite() || area_mm2 <= 0.0 {
        return ConnectorStatus::BelowMinimum;
    }
    if min_area_mm2 <= 0.0 {
        return ConnectorStatus::Ok;
    }
    if area_mm2 < min_area_mm2 {
        ConnectorStatus::BelowMinimum
    } else if area_mm2 < min_area_mm2 * CONNECTOR_MARGINAL_FACTOR {
        ConnectorStatus::Marginal
    } else {
        ConnectorStatus::Ok
    }
}

/// Measures the minimum closed cross-section area of a connector in `mesh` between neighbouring
/// unit centres `center_a` and `center_b` using [`ConnectorMeasureParams::default`].
pub fn measure_connector_area(
    mesh: &TriMesh,
    center_a: DVec3,
    center_b: DVec3,
) -> Result<ConnectorMeasurement, DesignError> {
    measure_connector_area_with_params(mesh, center_a, center_b, &ConnectorMeasureParams::default())
}

/// Measures the minimum closed cross-section area of a connector in `mesh` between `center_a` and
/// `center_b` using explicit slicing parameters.
///
/// Planes perpendicular to `center_b - center_a` are sampled across `[span_start, span_end]`.
/// Only closed loops contribute; open boundaries yield zero area. The mesh is partitioned into
/// physically connected 3D solid clusters; if no single cluster reaches both `center_a` and
/// `center_b` (for example, laterally offset units that overlap in projection without touching),
/// the connector area is `0.0` with zero closed slices. Overlapping same-sign shells on a plane
/// are merged via their 2D planar union before selecting the connector region closest to the
/// centre-to-centre line.
pub fn measure_connector_area_with_params(
    mesh: &TriMesh,
    center_a: DVec3,
    center_b: DVec3,
    params: &ConnectorMeasureParams,
) -> Result<ConnectorMeasurement, DesignError> {
    params.validate()?;
    if !center_a.is_finite() || !center_b.is_finite() {
        return Err(DesignError::InvalidAxis);
    }
    let delta = center_b - center_a;
    let span_mm = delta.length();
    if !span_mm.is_finite() || span_mm <= 1e-9 {
        return Err(DesignError::InvalidAxis);
    }
    let axis = unit_axis(delta)?;

    let valid_indices = validate_mesh_triangles(mesh)?;
    let mut proj = vec![0.0_f64; mesh.positions.len()];
    let mut projected = vec![false; mesh.positions.len()];
    let mut valid_tris = Vec::with_capacity(valid_indices.len());

    for tri in valid_indices {
        let mut ds = [0.0_f64; 3];
        for (slot, &v) in tri.iter().enumerate() {
            if !projected[v as usize] {
                proj[v as usize] = (mesh.positions[v as usize] - center_a).dot(axis);
                projected[v as usize] = true;
            }
            ds[slot] = proj[v as usize];
        }
        let d_min = ds[0].min(ds[1]).min(ds[2]);
        let d_max = ds[0].max(ds[1]).max(ds[2]);
        valid_tris.push(ValidTri {
            idx: tri,
            d_min,
            d_max,
        });
    }

    let snap_tol = (span_mm * 1e-6).clamp(1e-7, 1e-4);
    let touch_tol = (span_mm * 1e-7).clamp(1e-7, 1e-5);
    let max_offset = span_mm.max(15.0);

    // Keep only the physically connected 3D cluster joining `center_a` and `center_b`.
    let Some(connected_tris) =
        connecting_cluster_triangles(&mesh.positions, &valid_tris, center_a, center_b, touch_tol)
    else {
        return Ok(zero_measurement(center_a, axis, span_mm, params));
    };

    let mut min_slice: Option<ConnectorSlice> = None;
    let mut closed_slices = 0usize;

    for k in 0..params.samples {
        let t = if params.samples == 1 {
            0.5 * (params.span_start + params.span_end)
        } else {
            params.span_start
                + (params.span_end - params.span_start) * (k as f64 / (params.samples - 1) as f64)
        };
        let slice = slice_plane(
            &mesh.positions,
            &proj,
            &connected_tris,
            center_a,
            axis,
            span_mm,
            t,
            snap_tol,
            max_offset,
        );
        if slice.area_mm2 > 0.0 {
            closed_slices += 1;
        }
        let replace = match &min_slice {
            None => true,
            Some(best) => {
                slice.area_mm2 < best.area_mm2 - 1e-12
                    || ((slice.area_mm2 - best.area_mm2).abs() <= 1e-12
                        && (slice.t - 0.5).abs() < (best.t - 0.5).abs())
            }
        };
        if replace {
            min_slice = Some(slice);
        }
    }

    let min_slice = min_slice.expect("params.samples >= 1 guarantees at least one slice");
    Ok(ConnectorMeasurement {
        min_area_mm2: min_slice.area_mm2,
        min_slice,
        axis,
        span_mm,
        closed_slices,
        total_slices: params.samples,
    })
}

/// Returns whether two meshes physically touch, intersect, or one encloses a shell of the other
/// in 3D. Both meshes are validated first.
pub fn meshes_touch(mesh_a: &TriMesh, mesh_b: &TriMesh) -> Result<bool, DesignError> {
    let tris_a = validate_mesh_triangles(mesh_a)?;
    let tris_b = validate_mesh_triangles(mesh_b)?;
    let mut shells_a = build_shells(&mesh_a.positions, &tris_a, 1e-7);
    let mut shells_b = build_shells(&mesh_b.positions, &tris_b, 1e-7);
    let tol = 1e-6;
    for sa in &mut shells_a {
        for sb in &mut shells_b {
            if shells_touch(sa, sb, tol) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Measures the connector cross-section between two separate unit meshes (`mesh_a` and `mesh_b`)
/// using [`ConnectorMeasureParams::default`].
///
/// Both meshes are validated first; if they do not physically touch in 3D, the measurement returns
/// zero area with zero closed slices.
pub fn measure_units_connector_area(
    mesh_a: &TriMesh,
    mesh_b: &TriMesh,
) -> Result<ConnectorMeasurement, DesignError> {
    measure_units_connector_area_with_params(mesh_a, mesh_b, &ConnectorMeasureParams::default())
}

/// Measures the connector cross-section between two separate unit meshes with explicit slicing
/// parameters.
pub fn measure_units_connector_area_with_params(
    mesh_a: &TriMesh,
    mesh_b: &TriMesh,
    params: &ConnectorMeasureParams,
) -> Result<ConnectorMeasurement, DesignError> {
    params.validate()?;
    let tris_a = validate_mesh_triangles(mesh_a)?;
    let tris_b = validate_mesh_triangles(mesh_b)?;

    let bounds_a = triangles_bounds(&mesh_a.positions, &tris_a);
    let bounds_b = triangles_bounds(&mesh_b.positions, &tris_b);
    let center_a = bounds_a.center();
    let center_b = bounds_b.center();
    let delta = center_b - center_a;
    let span_mm = delta.length();
    if !span_mm.is_finite() || span_mm <= 1e-9 {
        return Err(DesignError::InvalidAxis);
    }
    let axis = unit_axis(delta)?;

    let touch_tol = (span_mm * 1e-7).clamp(1e-7, 1e-5);
    let mut shells_a = build_shells(&mesh_a.positions, &tris_a, 1e-7);
    let mut shells_b = build_shells(&mesh_b.positions, &tris_b, 1e-7);
    let mut touching = false;
    'outer: for sa in &mut shells_a {
        for sb in &mut shells_b {
            if shells_touch(sa, sb, touch_tol) {
                touching = true;
                break 'outer;
            }
        }
    }
    if !touching {
        return Ok(zero_measurement(center_a, axis, span_mm, params));
    }

    let mut positions = Vec::with_capacity(mesh_a.positions.len() + mesh_b.positions.len());
    positions.extend_from_slice(&mesh_a.positions);
    let offset = positions.len() as u32;
    positions.extend_from_slice(&mesh_b.positions);

    let mut triangles = Vec::with_capacity(tris_a.len() + tris_b.len());
    triangles.extend_from_slice(&tris_a);
    triangles.extend(
        tris_b
            .iter()
            .map(|&[i0, i1, i2]| [i0 + offset, i1 + offset, i2 + offset]),
    );
    let combined = TriMesh::new(positions, triangles);
    measure_connector_area_with_params(&combined, center_a, center_b, params)
}

/// Measures the connector between two separate unit meshes and compares it with `min_area_mm2`.
pub fn check_units_connector_area(
    mesh_a: &TriMesh,
    mesh_b: &TriMesh,
    min_area_mm2: f64,
) -> Result<ConnectorCheck, DesignError> {
    check_units_connector_area_with_params(
        mesh_a,
        mesh_b,
        min_area_mm2,
        &ConnectorMeasureParams::default(),
    )
}

/// Measures the connector between two separate unit meshes with explicit parameters and compares
/// it with `min_area_mm2`.
pub fn check_units_connector_area_with_params(
    mesh_a: &TriMesh,
    mesh_b: &TriMesh,
    min_area_mm2: f64,
    params: &ConnectorMeasureParams,
) -> Result<ConnectorCheck, DesignError> {
    if !min_area_mm2.is_finite() || min_area_mm2 < 0.0 {
        return Err(DesignError::InvalidParameter(
            "min_area_mm2 must be finite and non-negative",
        ));
    }
    let measurement = measure_units_connector_area_with_params(mesh_a, mesh_b, params)?;
    let area_mm2 = measurement.min_area_mm2;
    let status = classify_connector_area(area_mm2, min_area_mm2);
    Ok(ConnectorCheck {
        area_mm2,
        min_area_mm2,
        status,
        measurement,
    })
}

fn zero_measurement(
    center_a: DVec3,
    axis: DVec3,
    span_mm: f64,
    params: &ConnectorMeasureParams,
) -> ConnectorMeasurement {
    let t = 0.5 * (params.span_start + params.span_end);
    ConnectorMeasurement {
        min_area_mm2: 0.0,
        min_slice: ConnectorSlice {
            t,
            origin: center_a + axis * (t * span_mm),
            area_mm2: 0.0,
            loops: Vec::new(),
        },
        axis,
        span_mm,
        closed_slices: 0,
        total_slices: params.samples,
    }
}

fn validate_mesh_triangles(mesh: &TriMesh) -> Result<Vec<[u32; 3]>, DesignError> {
    if mesh.triangles.is_empty() {
        return Err(DesignError::EmptyRegion);
    }
    let mut valid = Vec::with_capacity(mesh.triangles.len());
    for &tri in &mesh.triangles {
        let mut pts = [DVec3::ZERO; 3];
        for (slot, &v) in tri.iter().enumerate() {
            let p = *mesh
                .positions
                .get(v as usize)
                .ok_or(DesignError::InvalidMesh)?;
            if !p.is_finite() {
                return Err(DesignError::InvalidMesh);
            }
            pts[slot] = p;
        }
        let cross_len_sq = (pts[1] - pts[0]).cross(pts[2] - pts[0]).length_squared();
        if !cross_len_sq.is_finite() {
            return Err(DesignError::InvalidMesh);
        }
        if cross_len_sq <= 1e-24 {
            continue;
        }
        valid.push(tri);
    }
    if valid.is_empty() {
        return Err(DesignError::DegenerateRegion);
    }
    Ok(valid)
}

fn triangles_bounds(positions: &[DVec3], tris: &[[u32; 3]]) -> Aabb {
    let first = positions[tris[0][0] as usize];
    let (mut min, mut max) = (first, first);
    for &[i0, i1, i2] in tris {
        for i in [i0, i1, i2] {
            let p = positions[i as usize];
            min = min.min(p);
            max = max.max(p);
        }
    }
    Aabb { min, max }
}

/// Measures a connector's minimum cross-section area and compares it with `min_area_mm2`
/// (typically `Material::min_connector_area`).
pub fn check_connector_area(
    mesh: &TriMesh,
    center_a: DVec3,
    center_b: DVec3,
    min_area_mm2: f64,
) -> Result<ConnectorCheck, DesignError> {
    check_connector_area_with_params(
        mesh,
        center_a,
        center_b,
        min_area_mm2,
        &ConnectorMeasureParams::default(),
    )
}

/// Measures a connector with explicit slicing parameters and compares it with `min_area_mm2`.
pub fn check_connector_area_with_params(
    mesh: &TriMesh,
    center_a: DVec3,
    center_b: DVec3,
    min_area_mm2: f64,
    params: &ConnectorMeasureParams,
) -> Result<ConnectorCheck, DesignError> {
    if !min_area_mm2.is_finite() || min_area_mm2 < 0.0 {
        return Err(DesignError::InvalidParameter(
            "min_area_mm2 must be finite and non-negative",
        ));
    }
    let measurement = measure_connector_area_with_params(mesh, center_a, center_b, params)?;
    let area_mm2 = measurement.min_area_mm2;
    let status = classify_connector_area(area_mm2, min_area_mm2);
    Ok(ConnectorCheck {
        area_mm2,
        min_area_mm2,
        status,
        measurement,
    })
}

#[derive(Clone, Copy)]
struct ValidTri {
    idx: [u32; 3],
    d_min: f64,
    d_max: f64,
}

#[derive(Clone, Copy)]
struct SliceSegment {
    start: DVec2,
    end: DVec2,
    start_edge: (u32, u32),
    end_edge: (u32, u32),
}

struct Loop2D {
    points: Vec<DVec2>,
    signed_area: f64,
    min: DVec2,
    max: DVec2,
}

#[allow(clippy::too_many_arguments)]
fn slice_plane(
    positions: &[DVec3],
    proj: &[f64],
    tris: &[ValidTri],
    center_a: DVec3,
    axis: DVec3,
    span_mm: f64,
    t: f64,
    snap_tol: f64,
    max_offset: f64,
) -> ConnectorSlice {
    let plane_d = t * span_mm;
    let origin = center_a + axis * plane_d;
    let frame = Frame::new(origin, axis);

    let mut segments = Vec::new();
    for tri in tris {
        // Symbolic perturbation: `proj[v] >= plane_d` is strictly `+`, `< plane_d` is `-`.
        if tri.d_min >= plane_d || tri.d_max < plane_d {
            continue;
        }
        let [i0, i1, i2] = tri.idx;
        let [d0, d1, d2] = [
            proj[i0 as usize] - plane_d,
            proj[i1 as usize] - plane_d,
            proj[i2 as usize] - plane_d,
        ];
        let [a0, a1, a2] = [d0 >= 0.0, d1 >= 0.0, d2 >= 0.0];
        let above_count = u8::from(a0) + u8::from(a1) + u8::from(a2);
        let (va, vb, vc, da, db, dc, lone_above) = match above_count {
            1 => {
                if a0 {
                    (i0, i1, i2, d0, d1, d2, true)
                } else if a1 {
                    (i1, i2, i0, d1, d2, d0, true)
                } else {
                    (i2, i0, i1, d2, d0, d1, true)
                }
            }
            2 => {
                if !a0 {
                    (i0, i1, i2, d0, d1, d2, false)
                } else if !a1 {
                    (i1, i2, i0, d1, d2, d0, false)
                } else {
                    (i2, i0, i1, d2, d0, d1, false)
                }
            }
            _ => continue,
        };
        let (e_ab, p_ab) = edge_crossing(va, vb, da, db, positions);
        let (e_ac, p_ac) = edge_crossing(va, vc, da, dc, positions);
        let q_ab = frame.project(p_ab);
        let q_ac = frame.project(p_ac);
        let seg = if lone_above {
            SliceSegment {
                start: q_ab,
                end: q_ac,
                start_edge: e_ab,
                end_edge: e_ac,
            }
        } else {
            SliceSegment {
                start: q_ac,
                end: q_ab,
                start_edge: e_ac,
                end_edge: e_ab,
            }
        };
        segments.push(seg);
    }

    let raw_loops = chain_closed_loops(&segments, snap_tol);
    let loops: Vec<Loop2D> = raw_loops
        .into_iter()
        .filter_map(|points| {
            let signed_area = signed_area_2d(&points);
            if signed_area.abs() <= 1e-10 {
                return None;
            }
            let min = points.iter().copied().reduce(DVec2::min)?;
            let max = points.iter().copied().reduce(DVec2::max)?;
            Some(Loop2D {
                points,
                signed_area,
                min,
                max,
            })
        })
        .collect();

    if loops.is_empty() {
        return ConnectorSlice {
            t,
            origin,
            area_mm2: 0.0,
            loops: Vec::new(),
        };
    }

    let resolved = resolve_overlapping_loops(loops);
    let (area_mm2, selected_indices) = select_connector_region(&resolved, max_offset);
    let loops_3d = selected_indices
        .into_iter()
        .map(|i| {
            resolved[i]
                .points
                .iter()
                .map(|&p| frame.lift(p, 0.0))
                .collect()
        })
        .collect();

    ConnectorSlice {
        t,
        origin,
        area_mm2,
        loops: loops_3d,
    }
}

/// Deterministic edge-plane intersection point, invariant to the order of `(u, v)`.
fn edge_crossing(u: u32, v: u32, du: f64, dv: f64, positions: &[DVec3]) -> ((u32, u32), DVec3) {
    let (a, b, da, db) = if u < v {
        (u, v, du, dv)
    } else {
        (v, u, dv, du)
    };
    let denom = db - da;
    let alpha = if denom.abs() > 0.0 {
        (-da / denom).clamp(0.0, 1.0)
    } else {
        0.5
    };
    (
        (a, b),
        positions[a as usize].lerp(positions[b as usize], alpha),
    )
}

/// Extracts closed 2D loops from directed slice segments.
///
/// Pass 1 chains segments by exact mesh edge keys (handles welded manifold meshes with zero
/// tolerance, including planes passing directly through mesh vertices). Pass 2 falls back to 2D
/// coordinate proximity for remaining segments (handles unwelded / duplicate-vertex meshes).
/// Open chains are discarded.
fn chain_closed_loops(segments: &[SliceSegment], snap_tol: f64) -> Vec<Vec<DVec2>> {
    if segments.is_empty() {
        return Vec::new();
    }
    let mut loops = Vec::new();
    let mut used = vec![false; segments.len()];
    let mut visited_pass1 = vec![false; segments.len()];

    let mut outgoing: HashMap<(u32, u32), Vec<usize>> = HashMap::with_capacity(segments.len());
    for (idx, seg) in segments.iter().enumerate() {
        outgoing.entry(seg.start_edge).or_default().push(idx);
    }

    for start_idx in 0..segments.len() {
        if used[start_idx] || visited_pass1[start_idx] {
            continue;
        }
        let first_edge = segments[start_idx].start_edge;
        let mut chain = vec![start_idx];
        visited_pass1[start_idx] = true;
        let mut curr_edge = segments[start_idx].end_edge;
        let mut closed = false;

        loop {
            if curr_edge == first_edge {
                closed = true;
                break;
            }
            let Some(candidates) = outgoing.get(&curr_edge) else {
                break;
            };
            let mut next = None;
            let mut ambiguous = false;
            for &cand in candidates {
                if used[cand] || visited_pass1[cand] {
                    continue;
                }
                if next.is_some() {
                    ambiguous = true;
                    break;
                }
                next = Some(cand);
            }
            if ambiguous {
                break;
            }
            let Some(next_idx) = next else {
                break;
            };
            visited_pass1[next_idx] = true;
            chain.push(next_idx);
            curr_edge = segments[next_idx].end_edge;
        }

        if closed {
            for &idx in &chain {
                used[idx] = true;
            }
            let pts = clean_loop_points(chain.iter().map(|&i| segments[i].start));
            if pts.len() >= 3 {
                loops.push(pts);
            }
        }
    }

    // Pass 2: coordinate-proximity chaining for unwelded / non-manifold segments.
    let remaining: Vec<SliceSegment> = segments
        .iter()
        .enumerate()
        .filter(|&(i, s)| !used[i] && s.start.distance_squared(s.end) > 1e-24)
        .map(|(_, s)| *s)
        .collect();
    if remaining.is_empty() {
        return loops;
    }

    let snap_tol_sq = snap_tol * snap_tol;
    let cell = (snap_tol * 2.0).max(1e-7);
    let cell_of = |p: DVec2| -> (i64, i64) {
        (
            (p.x / cell).clamp(-1e15, 1e15).floor() as i64,
            (p.y / cell).clamp(-1e15, 1e15).floor() as i64,
        )
    };
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::with_capacity(remaining.len());
    for (idx, seg) in remaining.iter().enumerate() {
        grid.entry(cell_of(seg.start)).or_default().push(idx);
    }

    let mut used_p2 = vec![false; remaining.len()];
    for start_idx in 0..remaining.len() {
        if used_p2[start_idx] {
            continue;
        }
        let mut chain = vec![start_idx];
        used_p2[start_idx] = true;
        let first_start = remaining[start_idx].start;
        let mut curr_end = remaining[start_idx].end;

        loop {
            if chain.len() >= 3 && curr_end.distance_squared(first_start) <= snap_tol_sq {
                let pts = clean_loop_points(chain.iter().map(|&i| remaining[i].start));
                if pts.len() >= 3 {
                    loops.push(pts);
                }
                break;
            }
            let (cx, cy) = cell_of(curr_end);
            let mut best: Option<(usize, f64)> = None;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    let Some(bucket) = grid.get(&(cx + dx, cy + dy)) else {
                        continue;
                    };
                    for &cand in bucket {
                        if used_p2[cand] {
                            continue;
                        }
                        let dist_sq = curr_end.distance_squared(remaining[cand].start);
                        if dist_sq <= snap_tol_sq
                            && best.is_none_or(|(_, best_sq)| dist_sq < best_sq)
                        {
                            best = Some((cand, dist_sq));
                        }
                    }
                }
            }
            if let Some((next_idx, _)) = best {
                used_p2[next_idx] = true;
                chain.push(next_idx);
                curr_end = remaining[next_idx].end;
            } else {
                // If an open stem ran into a closed sub-loop, keep only the closed portion.
                if let Some(pos) = chain
                    .iter()
                    .position(|&idx| curr_end.distance_squared(remaining[idx].start) <= snap_tol_sq)
                    && chain.len() - pos >= 3
                {
                    let pts = clean_loop_points(chain[pos..].iter().map(|&i| remaining[i].start));
                    if pts.len() >= 3 {
                        loops.push(pts);
                    }
                }
                break;
            }
        }
    }

    loops
}

fn clean_loop_points(raw: impl Iterator<Item = DVec2>) -> Vec<DVec2> {
    let mut pts: Vec<DVec2> = Vec::new();
    for p in raw {
        if pts
            .last()
            .is_none_or(|last| last.distance_squared(p) > 1e-24)
        {
            pts.push(p);
        }
    }
    while pts.len() > 1 && pts.first().unwrap().distance_squared(*pts.last().unwrap()) <= 1e-24 {
        pts.pop();
    }
    pts
}

fn signed_area_2d(pts: &[DVec2]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let o = pts[0];
    let mut sum = 0.0;
    for w in pts[1..].windows(2) {
        sum += (w[0] - o).perp_dot(w[1] - o);
    }
    0.5 * sum
}

fn point_in_polygon(p: DVec2, poly: &[DVec2]) -> bool {
    let n = poly.len();
    let mut inside = false;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y) {
            inside = !inside;
        }
    }
    inside
}

fn distance_to_edges(p: DVec2, poly: &[DVec2]) -> f64 {
    let n = poly.len();
    let mut best_sq = f64::INFINITY;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let ab = b - a;
        let len_sq = ab.length_squared();
        let t = if len_sq > 0.0 {
            ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        best_sq = best_sq.min(p.distance_squared(a + ab * t));
    }
    best_sq.sqrt()
}

fn distance_to_polygon(p: DVec2, poly: &[DVec2]) -> f64 {
    if point_in_polygon(p, poly) {
        0.0
    } else {
        distance_to_edges(p, poly)
    }
}

fn aabb_contains(outer: &Loop2D, inner: &Loop2D, tol: f64) -> bool {
    outer.min.x - tol <= inner.min.x
        && outer.min.y - tol <= inner.min.y
        && outer.max.x + tol >= inner.max.x
        && outer.max.y + tol >= inner.max.y
}

fn loop_inside(inner: &Loop2D, outer: &Loop2D) -> bool {
    if !aabb_contains(outer, inner, 1e-9) {
        return false;
    }
    // Prefer a sample point strictly away from `outer`'s boundary if available.
    let candidates = [
        inner.points[0],
        (inner.points[0] + inner.points[1]) * 0.5,
        (inner.points[1] + inner.points[2]) * 0.5,
    ];
    for pt in candidates {
        if distance_to_edges(pt, &outer.points) > 1e-9 {
            return point_in_polygon(pt, &outer.points);
        }
    }
    point_in_polygon(candidates[0], &outer.points)
}

fn effective_region(
    idx: usize,
    expected_sign: f64,
    loops: &[Loop2D],
    children: &[Vec<usize>],
    collected: &mut Vec<usize>,
) -> f64 {
    let sign = loops[idx].signed_area.signum();
    if sign != expected_sign {
        // Same-sign solid embedded inside an already-counted solid: do not double-count or
        // mistakenly subtract it as a hole.
        return 0.0;
    }
    collected.push(idx);
    let mut area = loops[idx].signed_area.abs();
    for &child in &children[idx] {
        if loops[child].signed_area.signum() == -expected_sign {
            area -= effective_region(child, -expected_sign, loops, children, collected);
        }
    }
    area.max(0.0)
}

/// Groups closed 2D loops into outer boundaries and their true holes (opposite winding sign),
/// ignores same-sign overlapping inner solids, and picks the region closest to the connector line
/// (`DVec2::ZERO`) within `max_offset`.
fn select_connector_region(loops: &[Loop2D], max_offset: f64) -> (f64, Vec<usize>) {
    let n = loops.len();
    let mut parent: Vec<Option<usize>> = vec![None; n];
    for (i, inner) in loops.iter().enumerate() {
        let area_i = inner.signed_area.abs();
        let mut best_parent: Option<(usize, f64)> = None;
        for (j, outer) in loops.iter().enumerate() {
            if i == j {
                continue;
            }
            let area_j = outer.signed_area.abs();
            if area_j <= area_i {
                continue;
            }
            if loop_inside(inner, outer)
                && best_parent.is_none_or(|(_, best_area)| area_j < best_area)
            {
                best_parent = Some((j, area_j));
            }
        }
        parent[i] = best_parent.map(|(p, _)| p);
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, p) in parent.iter().enumerate() {
        if let Some(p) = *p {
            children[p].push(i);
        }
    }

    let mut best: Option<(f64, f64, Vec<usize>)> = None; // (dist_to_origin, area, loop_indices)
    for r in 0..n {
        if parent[r].is_some() {
            continue;
        }
        let dist = distance_to_polygon(DVec2::ZERO, &loops[r].points);
        if dist > max_offset {
            continue;
        }
        let mut members = Vec::new();
        let area = effective_region(
            r,
            loops[r].signed_area.signum(),
            loops,
            &children,
            &mut members,
        );
        if area <= 1e-10 {
            continue;
        }
        let better = match &best {
            None => true,
            Some((best_dist, best_area, _)) => {
                dist < *best_dist - 1e-9 || ((dist - *best_dist).abs() <= 1e-9 && area < *best_area)
            }
        };
        if better {
            best = Some((dist, area, members));
        }
    }

    match best {
        Some((_, area, members)) => (area, members),
        None => (0.0, Vec::new()),
    }
}

// ---------------------------------------------------------------------------
// 3D shell decomposition & physical connectivity (Item 1)
// ---------------------------------------------------------------------------

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
    }
}

#[derive(Clone, Copy)]
struct TreeNode {
    bounds: Aabb,
    first: usize,
    count: usize,
}

struct ShellBvh {
    nodes: Vec<TreeNode>,
    order: Vec<usize>,
}

const BVH_LEAF_SIZE: usize = 4;

impl ShellBvh {
    fn build(tris: &[[DVec3; 3]]) -> Self {
        let n = tris.len();
        if n == 0 {
            return Self {
                nodes: Vec::new(),
                order: Vec::new(),
            };
        }
        let boxes: Vec<Aabb> = tris.iter().map(|&t| tri_bounds(t)).collect();
        let mut order: Vec<usize> = (0..n).collect();
        let empty = TreeNode {
            bounds: boxes[0],
            first: 0,
            count: 0,
        };
        let mut nodes = vec![empty];
        let mut stack = vec![(0usize, 0usize, n)];
        while let Some((node_idx, start, end)) = stack.pop() {
            let range = &mut order[start..end];
            nodes[node_idx].bounds = range
                .iter()
                .map(|&t| boxes[t])
                .reduce(aabb_union)
                .expect("BVH range is non-empty");
            if range.len() <= BVH_LEAF_SIZE {
                nodes[node_idx].first = start;
                nodes[node_idx].count = range.len();
                continue;
            }
            let (lo, hi) =
                range
                    .iter()
                    .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), &t| {
                        let c = boxes[t].center();
                        (lo.min(c), hi.max(c))
                    });
            let axis = (hi - lo).max_position();
            let mid = range.len() / 2;
            range.select_nth_unstable_by(mid, |&a, &b| {
                boxes[a].center()[axis].total_cmp(&boxes[b].center()[axis])
            });
            let left = nodes.len();
            nodes.extend([empty, empty]);
            nodes[node_idx].first = left;
            stack.push((left, start, start + mid));
            stack.push((left + 1, start + mid, end));
        }
        Self { nodes, order }
    }

    fn any_intersecting(
        &self,
        tris: &[[DVec3; 3]],
        query: [DVec3; 3],
        q_bounds: Aabb,
        tol: f64,
    ) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let mut stack = vec![0usize];
        while let Some(node_idx) = stack.pop() {
            let node = &self.nodes[node_idx];
            if !aabb_overlaps(node.bounds, q_bounds, tol) {
                continue;
            }
            if node.count > 0 {
                for &idx in &self.order[node.first..node.first + node.count] {
                    if triangles_intersect(query, tris[idx], tol) {
                        return true;
                    }
                }
            } else {
                stack.push(node.first);
                stack.push(node.first + 1);
            }
        }
        false
    }

    fn min_distance_sq(&self, tris: &[[DVec3; 3]], p: DVec3) -> f64 {
        if self.nodes.is_empty() {
            return f64::INFINITY;
        }
        let mut best_sq = f64::INFINITY;
        let mut stack = vec![(0usize, aabb_dist_sq(self.nodes[0].bounds, p))];
        while let Some((node_idx, lb_sq)) = stack.pop() {
            if lb_sq > best_sq {
                continue;
            }
            let node = &self.nodes[node_idx];
            if node.count > 0 {
                for &idx in &self.order[node.first..node.first + node.count] {
                    let q = closest_point_on_triangle(tris[idx], p);
                    best_sq = best_sq.min(q.distance_squared(p));
                }
                continue;
            }
            let left = node.first;
            let right = node.first + 1;
            let dl = aabb_dist_sq(self.nodes[left].bounds, p);
            let dr = aabb_dist_sq(self.nodes[right].bounds, p);
            if dr < dl {
                stack.push((left, dl));
                stack.push((right, dr));
            } else {
                stack.push((right, dr));
                stack.push((left, dl));
            }
        }
        best_sq
    }
}

struct ShellData {
    tri_indices: Vec<usize>,
    tris: Vec<[DVec3; 3]>,
    bounds: Aabb,
    bvh: Option<ShellBvh>,
}

fn tri_bounds([a, b, c]: [DVec3; 3]) -> Aabb {
    Aabb {
        min: a.min(b).min(c),
        max: a.max(b).max(c),
    }
}

fn aabb_union(a: Aabb, b: Aabb) -> Aabb {
    Aabb {
        min: a.min.min(b.min),
        max: a.max.max(b.max),
    }
}

fn aabb_overlaps(a: Aabb, b: Aabb, pad: f64) -> bool {
    a.min.x - pad <= b.max.x
        && a.max.x + pad >= b.min.x
        && a.min.y - pad <= b.max.y
        && a.max.y + pad >= b.min.y
        && a.min.z - pad <= b.max.z
        && a.max.z + pad >= b.min.z
}

fn aabb_contains_point(a: Aabb, p: DVec3, pad: f64) -> bool {
    (a.min.x - pad..=a.max.x + pad).contains(&p.x)
        && (a.min.y - pad..=a.max.y + pad).contains(&p.y)
        && (a.min.z - pad..=a.max.z + pad).contains(&p.z)
}

fn aabb_dist_sq(a: Aabb, p: DVec3) -> f64 {
    (a.min - p).max(p - a.max).max(DVec3::ZERO).length_squared()
}

fn canon_bits(x: f64) -> u64 {
    if x == 0.0 {
        0.0_f64.to_bits()
    } else {
        x.to_bits()
    }
}

/// Decomposes triangles into connected shells, welding both shared vertex indices and
/// coincident/near-coincident vertices (within `weld_tol`, for unwelded STL meshes).
fn build_shells(positions: &[DVec3], tris: &[[u32; 3]], weld_tol: f64) -> Vec<ShellData> {
    let n = tris.len();
    let mut uf = UnionFind::new(n);

    // 1. Union triangles sharing a vertex index.
    let mut vert_owner: Vec<Option<usize>> = vec![None; positions.len()];
    for (ti, &tri) in tris.iter().enumerate() {
        for v in tri {
            if let Some(prev) = vert_owner[v as usize] {
                uf.union(prev, ti);
            } else {
                vert_owner[v as usize] = Some(ti);
            }
        }
    }

    // 2. Union triangles sharing exact or near-exact vertex positions (unwelded meshes).
    let mut exact_owner: HashMap<(u64, u64, u64), usize> = HashMap::new();
    let mut unique_pts: Vec<(DVec3, usize)> = Vec::new();
    for (v, owner_opt) in vert_owner.iter().enumerate() {
        let Some(&ti) = owner_opt.as_ref() else {
            continue;
        };
        let p = positions[v];
        let key = (canon_bits(p.x), canon_bits(p.y), canon_bits(p.z));
        if let Some(&prev_ti) = exact_owner.get(&key) {
            uf.union(prev_ti, ti);
        } else {
            exact_owner.insert(key, ti);
            unique_pts.push((p, ti));
        }
    }

    if weld_tol > 0.0 && unique_pts.len() > 1 {
        let cell = (weld_tol * 2.0).max(1e-9);
        let weld_sq = weld_tol * weld_tol;
        let cell_of = |p: DVec3| -> (i64, i64, i64) {
            (
                (p.x / cell).clamp(-1e15, 1e15).floor() as i64,
                (p.y / cell).clamp(-1e15, 1e15).floor() as i64,
                (p.z / cell).clamp(-1e15, 1e15).floor() as i64,
            )
        };
        let mut grid: HashMap<(i64, i64, i64), Vec<(DVec3, usize)>> =
            HashMap::with_capacity(unique_pts.len());
        for (p, ti) in unique_pts {
            let (cx, cy, cz) = cell_of(p);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(bucket) = grid.get(&(cx + dx, cy + dy, cz + dz)) {
                            for &(q, q_ti) in bucket {
                                if p.distance_squared(q) <= weld_sq {
                                    uf.union(q_ti, ti);
                                }
                            }
                        }
                    }
                }
            }
            grid.entry((cx, cy, cz)).or_default().push((p, ti));
        }
    }

    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut order = Vec::new();
    for ti in 0..n {
        let root = uf.find(ti);
        if !groups.contains_key(&root) {
            order.push(root);
        }
        groups.entry(root).or_default().push(ti);
    }

    order
        .into_iter()
        .map(|root| {
            let tri_indices = groups.remove(&root).expect("root exists");
            let mut shell_tris = Vec::with_capacity(tri_indices.len());
            let mut bounds = tri_bounds(tris[tri_indices[0]].map(|v| positions[v as usize]));
            for &ti in &tri_indices {
                let pts = tris[ti].map(|v| positions[v as usize]);
                bounds = aabb_union(bounds, tri_bounds(pts));
                shell_tris.push(pts);
            }
            ShellData {
                tri_indices,
                tris: shell_tris,
                bounds,
                bvh: None,
            }
        })
        .collect()
}

/// Returns the triangles belonging to the physically connected 3D cluster that reaches both
/// `center_a` and `center_b`, or `None` when `center_a` and `center_b` belong to separate
/// non-touching clusters.
fn connecting_cluster_triangles(
    positions: &[DVec3],
    valid_tris: &[ValidTri],
    center_a: DVec3,
    center_b: DVec3,
    touch_tol: f64,
) -> Option<Vec<ValidTri>> {
    let raw_tris: Vec<[u32; 3]> = valid_tris.iter().map(|t| t.idx).collect();
    let mut shells = build_shells(positions, &raw_tris, 1e-7);
    if shells.len() <= 1 {
        return Some(valid_tris.to_vec());
    }

    let k = shells.len();
    let mut uf = UnionFind::new(k);
    for i in 0..k {
        let (head, tail) = shells.split_at_mut(i + 1);
        let sa = &mut head[i];
        for (offset, sb) in tail.iter_mut().enumerate() {
            let j = i + 1 + offset;
            if uf.find(i) == uf.find(j) {
                continue;
            }
            if shells_touch(sa, sb, touch_tol) {
                uf.union(i, j);
            }
        }
    }

    let mut cluster_map: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for i in 0..k {
        let root = uf.find(i);
        if !cluster_map.contains_key(&root) {
            roots.push(root);
        }
        cluster_map.entry(root).or_default().push(i);
    }
    if roots.len() == 1 {
        return Some(valid_tris.to_vec());
    }

    let clusters: Vec<Vec<usize>> = roots
        .into_iter()
        .map(|r| cluster_map.remove(&r).expect("cluster root exists"))
        .collect();
    let ca = cluster_for_point(center_a, &clusters, &mut shells);
    let cb = cluster_for_point(center_b, &clusters, &mut shells);
    if ca != cb {
        return None;
    }

    let mut out = Vec::new();
    for &si in &clusters[ca] {
        for &ti in &shells[si].tri_indices {
            out.push(valid_tris[ti]);
        }
    }
    Some(out)
}

fn cluster_for_point(p: DVec3, clusters: &[Vec<usize>], shells: &mut [ShellData]) -> usize {
    let mut best_inside: Option<(usize, f64)> = None;
    let mut best_any: Option<(usize, f64)> = None;
    for (ci, shell_ids) in clusters.iter().enumerate() {
        let mut inside = false;
        let mut min_dist_sq = f64::INFINITY;
        for &si in shell_ids {
            let shell = &mut shells[si];
            if !inside
                && aabb_contains_point(shell.bounds, p, 1e-6)
                && solid_angle_winding(p, &shell.tris).abs() > 0.5
            {
                inside = true;
            }
            let bvh = shell
                .bvh
                .get_or_insert_with(|| ShellBvh::build(&shell.tris));
            min_dist_sq = min_dist_sq.min(bvh.min_distance_sq(&shell.tris, p));
        }
        if inside && best_inside.is_none_or(|(_, d)| min_dist_sq < d) {
            best_inside = Some((ci, min_dist_sq));
        }
        if best_any.is_none_or(|(_, d)| min_dist_sq < d) {
            best_any = Some((ci, min_dist_sq));
        }
    }
    best_inside
        .or(best_any)
        .map(|(ci, _)| ci)
        .expect("clusters is non-empty")
}

/// Returns true if two 3D shells physically touch, intersect, or one is enclosed inside the other.
fn shells_touch(a: &mut ShellData, b: &mut ShellData, tol: f64) -> bool {
    if !aabb_overlaps(a.bounds, b.bounds, tol) {
        return false;
    }
    let overlap = Aabb {
        min: a.bounds.min.max(b.bounds.min) - DVec3::splat(tol),
        max: a.bounds.max.min(b.bounds.max) + DVec3::splat(tol),
    };
    let (smaller, larger) = if a.tris.len() <= b.tris.len() {
        (&*a, b)
    } else {
        (&*b, a)
    };
    let larger_bvh = larger
        .bvh
        .get_or_insert_with(|| ShellBvh::build(&larger.tris));
    for &tri in &smaller.tris {
        let tb = tri_bounds(tri);
        if !aabb_overlaps(tb, overlap, 0.0) {
            continue;
        }
        if larger_bvh.any_intersecting(&larger.tris, tri, tb, tol) {
            return true;
        }
    }
    // Check full containment (no intersecting triangles, e.g., inner hole shell inside outer).
    if let Some(&first_s) = smaller.tris.first() {
        let p = first_s[0];
        if aabb_contains_point(larger.bounds, p, tol)
            && (solid_angle_winding(p, &larger.tris).abs() - 1.0).abs() < 0.05
        {
            return true;
        }
    }
    if let Some(&first_l) = larger.tris.first() {
        let p = first_l[0];
        if aabb_contains_point(smaller.bounds, p, tol)
            && (solid_angle_winding(p, &smaller.tris).abs() - 1.0).abs() < 0.05
        {
            return true;
        }
    }
    false
}

/// Generalized winding number of `p` with respect to a triangle mesh via Van Oosterom &
/// Strackee's exact solid-angle formula: `±1.0` strictly inside a closed mesh, `0.0` outside.
fn solid_angle_winding(p: DVec3, tris: &[[DVec3; 3]]) -> f64 {
    let mut sum = 0.0;
    for &[a, b, c] in tris {
        let va = a - p;
        let vb = b - p;
        let vc = c - p;
        let la = va.length();
        let lb = vb.length();
        let lc = vc.length();
        if la <= 1e-12 || lb <= 1e-12 || lc <= 1e-12 {
            return 1.0;
        }
        let num = va.dot(vb.cross(vc));
        let den = la * lb * lc + va.dot(vb) * lc + vb.dot(vc) * la + vc.dot(va) * lb;
        sum += 2.0 * num.atan2(den);
    }
    sum / (4.0 * PI)
}

/// Returns true if two 3D triangles intersect or touch within `tol` (handles transverse
/// intersections, edge/vertex contacts and coplanar overlaps).
fn triangles_intersect(t1: [DVec3; 3], t2: [DVec3; 3], tol: f64) -> bool {
    let n2_raw = (t2[1] - t2[0]).cross(t2[2] - t2[0]);
    let Some(n2) = n2_raw.try_normalize() else {
        return false;
    };
    let d1 = [0, 1, 2].map(|i| (t1[i] - t2[0]).dot(n2));
    if (d1[0] > tol && d1[1] > tol && d1[2] > tol) || (d1[0] < -tol && d1[1] < -tol && d1[2] < -tol)
    {
        return false;
    }

    let n1_raw = (t1[1] - t1[0]).cross(t1[2] - t1[0]);
    let Some(n1) = n1_raw.try_normalize() else {
        return false;
    };
    let d2 = [0, 1, 2].map(|i| (t2[i] - t1[0]).dot(n1));
    if (d2[0] > tol && d2[1] > tol && d2[2] > tol) || (d2[0] < -tol && d2[1] < -tol && d2[2] < -tol)
    {
        return false;
    }

    let frame2 = Frame::new(t2[0], n2);
    let q2 = [
        frame2.project(t2[0]),
        frame2.project(t2[1]),
        frame2.project(t2[2]),
    ];
    for i in 0..3 {
        let j = (i + 1) % 3;
        if segment_intersects_triangle(t1[i], t1[j], d1[i], d1[j], t2[0], n2, frame2, q2, tol) {
            return true;
        }
    }

    let frame1 = Frame::new(t1[0], n1);
    let q1 = [
        frame1.project(t1[0]),
        frame1.project(t1[1]),
        frame1.project(t1[2]),
    ];
    for i in 0..3 {
        let j = (i + 1) % 3;
        if segment_intersects_triangle(t2[i], t2[j], d2[i], d2[j], t1[0], n1, frame1, q1, tol) {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn segment_intersects_triangle(
    p0: DVec3,
    p1: DVec3,
    d0: f64,
    d1: f64,
    tri_origin: DVec3,
    normal: DVec3,
    frame: Frame,
    q: [DVec2; 3],
    tol: f64,
) -> bool {
    if (d0 > tol && d1 > tol) || (d0 < -tol && d1 < -tol) {
        return false;
    }
    let denom = d0 - d1;
    if denom.abs() <= 1e-12 {
        // Segment is parallel to the triangle plane and within `tol` of it.
        return segment_overlaps_triangle_2d(frame.project(p0), frame.project(p1), q, tol);
    }
    let s = (d0 / denom).clamp(0.0, 1.0);
    let hit = p0 + (p1 - p0) * s;
    if (hit - tri_origin).dot(normal).abs() > tol {
        return false;
    }
    point_in_or_near_triangle_2d(frame.project(hit), q, tol)
}

fn point_in_or_near_triangle_2d(p: DVec2, q: [DVec2; 3], tol: f64) -> bool {
    let area2 = (q[1] - q[0]).perp_dot(q[2] - q[0]);
    if area2.abs() <= 1e-24 {
        return false;
    }
    let s = area2.signum();
    let e0 = s * (q[1] - q[0]).perp_dot(p - q[0]) >= 0.0;
    let e1 = s * (q[2] - q[1]).perp_dot(p - q[1]) >= 0.0;
    let e2 = s * (q[0] - q[2]).perp_dot(p - q[2]) >= 0.0;
    if e0 && e1 && e2 {
        return true;
    }
    let tol_sq = tol * tol;
    for i in 0..3 {
        if dist_point_to_segment_sq_2d(p, q[i], q[(i + 1) % 3]) <= tol_sq {
            return true;
        }
    }
    false
}

fn segment_overlaps_triangle_2d(s0: DVec2, s1: DVec2, q: [DVec2; 3], tol: f64) -> bool {
    if point_in_or_near_triangle_2d(s0, q, tol) || point_in_or_near_triangle_2d(s1, q, tol) {
        return true;
    }
    for i in 0..3 {
        if segments_intersect_2d(s0, s1, q[i], q[(i + 1) % 3], tol) {
            return true;
        }
    }
    false
}

fn segments_intersect_2d(a: DVec2, b: DVec2, c: DVec2, d: DVec2, tol: f64) -> bool {
    if !aabb2_overlaps(a.min(b), a.max(b), c.min(d), c.max(d), tol) {
        return false;
    }
    let tol_sq = tol * tol;
    if dist_point_to_segment_sq_2d(a, c, d) <= tol_sq
        || dist_point_to_segment_sq_2d(b, c, d) <= tol_sq
        || dist_point_to_segment_sq_2d(c, a, b) <= tol_sq
        || dist_point_to_segment_sq_2d(d, a, b) <= tol_sq
    {
        return true;
    }
    let ab = b - a;
    let cd = d - c;
    let c1 = ab.perp_dot(c - a);
    let c2 = ab.perp_dot(d - a);
    let c3 = cd.perp_dot(a - c);
    let c4 = cd.perp_dot(b - c);
    (c1 * c2 <= 0.0) && (c3 * c4 <= 0.0) && (c1 != 0.0 || c2 != 0.0 || c3 != 0.0 || c4 != 0.0)
}

fn dist_point_to_segment_sq_2d(p: DVec2, a: DVec2, b: DVec2) -> f64 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    let t = if len_sq > 0.0 {
        ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance_squared(a + ab * t)
}

fn closest_point_on_triangle([a, b, c]: [DVec3; 3], p: DVec3) -> DVec3 {
    let (ab, ac) = (b - a, c - a);
    let ap = p - a;
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

// ---------------------------------------------------------------------------
// 2D planar boolean union for overlapping slice loops (Item 2)
// ---------------------------------------------------------------------------

fn aabb2_overlaps(min_a: DVec2, max_a: DVec2, min_b: DVec2, max_b: DVec2, pad: f64) -> bool {
    min_a.x - pad <= max_b.x
        && max_a.x + pad >= min_b.x
        && min_a.y - pad <= max_b.y
        && max_a.y + pad >= min_b.y
}

/// Resolves any overlapping or nested loops on a slicing plane into their exact positive-winding
/// planar union (CCW outer boundaries and CW true holes), so partially overlapping shells are
/// merged rather than under-measured.
fn resolve_overlapping_loops(loops: Vec<Loop2D>) -> Vec<Loop2D> {
    if loops.len() <= 1 {
        return loops;
    }
    let mut any_overlap = false;
    'check: for i in 0..loops.len() {
        for j in (i + 1)..loops.len() {
            if aabb2_overlaps(loops[i].min, loops[i].max, loops[j].min, loops[j].max, 1e-7) {
                any_overlap = true;
                break 'check;
            }
        }
    }
    if !any_overlap {
        return loops;
    }
    union_loops_2d(&loops)
}

struct RawEdge2D {
    a: DVec2,
    b: DVec2,
    min: DVec2,
    max: DVec2,
}

fn point_project_on_segment(p: DVec2, a: DVec2, b: DVec2, tol: f64) -> Option<f64> {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= 1e-24 {
        return None;
    }
    let t = (p - a).dot(ab) / len_sq;
    let t_eps = tol / len_sq.sqrt();
    if !(-t_eps..=1.0 + t_eps).contains(&t) {
        return None;
    }
    let tc = t.clamp(0.0, 1.0);
    let closest = a + ab * tc;
    (p.distance_squared(closest) <= tol * tol).then_some(tc)
}

/// Exact winding number of `p` against `loops` (Sunday's algorithm).
fn winding_number_loops(p: DVec2, loops: &[Vec<DVec2>]) -> i32 {
    let mut wn = 0i32;
    for pts in loops {
        let n = pts.len();
        for i in 0..n {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            if a.y <= p.y {
                if b.y > p.y && (b - a).perp_dot(p - a) > 0.0 {
                    wn += 1;
                }
            } else if b.y <= p.y && (b - a).perp_dot(p - a) < 0.0 {
                wn -= 1;
            }
        }
    }
    wn
}

/// Positive clockwise angle in `(0, TAU]` from `back` to `out`.
fn cw_angle(back: DVec2, out: DVec2) -> f64 {
    let mut a = (-back.perp_dot(out)).atan2(back.dot(out));
    if a <= 0.0 {
        a += TAU;
    }
    a
}

fn union_loops_2d(loops: &[Loop2D]) -> Vec<Loop2D> {
    // The loop with largest |area| is necessarily an outer boundary, setting the positive sign.
    let outer_sign = loops
        .iter()
        .max_by(|a, b| a.signed_area.abs().total_cmp(&b.signed_area.abs()))
        .map_or(1.0, |l| l.signed_area.signum());

    let norm_loops: Vec<Vec<DVec2>> = loops
        .iter()
        .map(|l| {
            let mut pts = l.points.clone();
            if outer_sign < 0.0 {
                pts.reverse();
            }
            pts
        })
        .collect();

    let bb_min = loops.iter().map(|l| l.min).reduce(DVec2::min).unwrap();
    let bb_max = loops.iter().map(|l| l.max).reduce(DVec2::max).unwrap();
    let scale = (bb_max - bb_min).length().max(1e-6);
    let weld_tol = (scale * 1e-8).max(1e-9);
    let split_tol = weld_tol * 2.0;

    let mut raw_edges = Vec::new();
    for pts in &norm_loops {
        let n = pts.len();
        for i in 0..n {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            if a.distance(b) <= weld_tol * 0.1 {
                continue;
            }
            raw_edges.push(RawEdge2D {
                a,
                b,
                min: a.min(b),
                max: a.max(b),
            });
        }
    }
    if raw_edges.is_empty() {
        return Vec::new();
    }

    // Split every raw edge at all edge-edge intersections and nearby vertices.
    let mut splits: Vec<Vec<f64>> = vec![vec![0.0, 1.0]; raw_edges.len()];
    for i in 0..raw_edges.len() {
        for j in (i + 1)..raw_edges.len() {
            let ei = &raw_edges[i];
            let ej = &raw_edges[j];
            if !aabb2_overlaps(ei.min, ei.max, ej.min, ej.max, split_tol) {
                continue;
            }
            if let Some(t) = point_project_on_segment(ej.a, ei.a, ei.b, split_tol) {
                splits[i].push(t);
            }
            if let Some(t) = point_project_on_segment(ej.b, ei.a, ei.b, split_tol) {
                splits[i].push(t);
            }
            if let Some(u) = point_project_on_segment(ei.a, ej.a, ej.b, split_tol) {
                splits[j].push(u);
            }
            if let Some(u) = point_project_on_segment(ei.b, ej.a, ej.b, split_tol) {
                splits[j].push(u);
            }

            let d1 = ei.b - ei.a;
            let d2 = ej.b - ej.a;
            let cross = d1.perp_dot(d2);
            let len1 = d1.length();
            let len2 = d2.length();
            if cross.abs() > 1e-12 * len1 * len2 {
                let diff = ej.a - ei.a;
                let t = diff.perp_dot(d2) / cross;
                let u = diff.perp_dot(d1) / cross;
                let t_eps = split_tol / len1.max(1e-12);
                let u_eps = split_tol / len2.max(1e-12);
                if (-t_eps..=1.0 + t_eps).contains(&t) && (-u_eps..=1.0 + u_eps).contains(&u) {
                    splits[i].push(t.clamp(0.0, 1.0));
                    splits[j].push(u.clamp(0.0, 1.0));
                }
            }
        }
    }

    // Weld split endpoints into a canonical planar vertex set and accumulate edge multiplicities.
    let cell = (weld_tol * 2.0).max(1e-9);
    let weld_sq = weld_tol * weld_tol;
    let cell_of = |p: DVec2| -> (i64, i64) {
        (
            (p.x / cell).clamp(-1e15, 1e15).floor() as i64,
            (p.y / cell).clamp(-1e15, 1e15).floor() as i64,
        )
    };
    let mut verts: Vec<DVec2> = Vec::new();
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut intern = |p: DVec2| -> usize {
        let (cx, cy) = cell_of(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(bucket) = grid.get(&(cx + dx, cy + dy)) {
                    for &idx in bucket {
                        if verts[idx].distance_squared(p) <= weld_sq {
                            return idx;
                        }
                    }
                }
            }
        }
        let idx = verts.len();
        verts.push(p);
        grid.entry((cx, cy)).or_default().push(idx);
        idx
    };

    let mut edge_weights: HashMap<(usize, usize), i32> = HashMap::new();
    for (ei, ts) in raw_edges.iter().zip(splits.iter_mut()) {
        ts.sort_by(f64::total_cmp);
        let mut prev_v = intern(ei.a);
        for &t in ts.iter().skip(1) {
            let curr_v = intern(ei.a.lerp(ei.b, t));
            if curr_v == prev_v {
                continue;
            }
            let (key, sign) = if prev_v < curr_v {
                ((prev_v, curr_v), 1)
            } else {
                ((curr_v, prev_v), -1)
            };
            *edge_weights.entry(key).or_insert(0) += sign;
            prev_v = curr_v;
        }
    }

    // Opposite coincident edges (weight 0) have equal winding on both sides and cancel out.
    let mut undirected_edges: Vec<(usize, usize)> = edge_weights
        .into_iter()
        .filter_map(|(k, w)| (w != 0).then_some(k))
        .collect();
    undirected_edges.sort_unstable();

    // Keep only boundary edges separating `{W > 0}` (solid on left) from `{W <= 0}` (outside/hole).
    let mut boundary_edges: Vec<(usize, usize)> = Vec::new();
    for (idx, &(u, v)) in undirected_edges.iter().enumerate() {
        let pa = verts[u];
        let pb = verts[v];
        let edge = pb - pa;
        let len = edge.length();
        if len <= weld_tol * 0.5 {
            continue;
        }
        let mid = (pa + pb) * 0.5;
        let left_normal = DVec2::new(-edge.y, edge.x) / len;
        let mut clearance_sq = f64::INFINITY;
        for (other_idx, &(ou, ov)) in undirected_edges.iter().enumerate() {
            if other_idx == idx {
                continue;
            }
            clearance_sq = clearance_sq.min(dist_point_to_segment_sq_2d(mid, verts[ou], verts[ov]));
        }
        let clearance = clearance_sq.sqrt();
        let max_step = if clearance.is_finite() && clearance > 0.0 {
            (len * 0.1).min(clearance * 0.4)
        } else {
            len * 0.1
        };
        let min_step = (weld_tol * 4.0).min(max_step);
        let delta = (clearance * 0.25)
            .min(len * 0.1)
            .max(min_step)
            .max(1e-12 * scale.max(1.0));
        let w_left = winding_number_loops(mid + left_normal * delta, &norm_loops);
        let w_right = winding_number_loops(mid - left_normal * delta, &norm_loops);
        match (w_left > 0, w_right > 0) {
            (true, false) => boundary_edges.push((u, v)),
            (false, true) => boundary_edges.push((v, u)),
            _ => {}
        }
    }

    if boundary_edges.is_empty() {
        return Vec::new();
    }

    // Trace boundary edges into simple closed loops (keeping solid on the left at pinch vertices).
    let mut outgoing: HashMap<usize, Vec<usize>> = HashMap::new();
    for (idx, &(u, _)) in boundary_edges.iter().enumerate() {
        outgoing.entry(u).or_default().push(idx);
    }

    let mut used = vec![false; boundary_edges.len()];
    let mut result = Vec::new();
    for start_idx in 0..boundary_edges.len() {
        if used[start_idx] {
            continue;
        }
        used[start_idx] = true;
        let (start_v, mut curr_v) = boundary_edges[start_idx];
        let mut prev_v = start_v;
        let mut pts = vec![verts[start_v]];
        let mut closed = false;
        let mut guard = 0usize;
        while guard <= boundary_edges.len() {
            guard += 1;
            if curr_v == start_v {
                closed = true;
                break;
            }
            pts.push(verts[curr_v]);
            let Some(cands) = outgoing.get(&curr_v) else {
                break;
            };
            let back = verts[prev_v] - verts[curr_v];
            let mut best_next: Option<(usize, f64)> = None;
            for &ei in cands {
                if used[ei] {
                    continue;
                }
                let out = verts[boundary_edges[ei].1] - verts[curr_v];
                let angle = cw_angle(back, out);
                if best_next.is_none_or(|(_, best_a)| angle < best_a) {
                    best_next = Some((ei, angle));
                }
            }
            let Some((next_ei, _)) = best_next else {
                break;
            };
            used[next_ei] = true;
            prev_v = curr_v;
            curr_v = boundary_edges[next_ei].1;
        }
        if closed {
            let cleaned = clean_loop_points(pts.into_iter());
            if cleaned.len() >= 3 {
                let signed_area = signed_area_2d(&cleaned);
                if signed_area.abs() > 1e-10 {
                    let min = cleaned.iter().copied().reduce(DVec2::min).unwrap();
                    let max = cleaned.iter().copied().reduce(DVec2::max).unwrap();
                    result.push(Loop2D {
                        points: cleaned,
                        signed_area,
                        min,
                        max,
                    });
                }
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use dentcraft_case::Material;
    use glam::DQuat;

    use super::*;
    use crate::testutil::Lcg;

    /// Builds a watertight, outward-wound manifold mesh of two boxes joined along the X axis by a
    /// cylinder of radius `r` (with optional axial taper factor at the midpoint and `rings`
    /// segments along the cylinder length).
    ///
    /// - Left box: `x in [-(half_cyl + box_len), -half_cyl]`, `y, z in [-half_box, half_box]`
    /// - Cylinder: `x in [-half_cyl, +half_cyl]`, radius `r` (at `x = 0`: `r * mid_scale`)
    /// - Right box: `x in [+half_cyl, +(half_cyl + box_len)]`, `y, z in [-half_box, half_box]`
    fn boxes_with_cylinder(
        half_box: f64,
        box_len: f64,
        half_cyl: f64,
        radius: f64,
        mid_scale: f64,
        segments: usize,
        cyl_rings: usize,
    ) -> (TriMesh, DVec3, DVec3) {
        assert!(half_box > radius);
        assert!(segments >= 12 && cyl_rings >= 1);
        let mut positions = Vec::new();
        let mut triangles = Vec::new();

        // Point on the square perimeter `max(|y|, |z|) = half_box` at angle `theta`.
        let sq_yz = |theta: f64| -> (f64, f64) {
            let (s, c) = theta.sin_cos();
            let scale = half_box / c.abs().max(s.abs());
            (c * scale, s * scale)
        };

        let push_ring =
            |positions: &mut Vec<DVec3>, x: f64, f: &dyn Fn(f64) -> (f64, f64)| -> u32 {
                let start = positions.len() as u32;
                for i in 0..segments {
                    let theta = TAU * i as f64 / segments as f64;
                    let (y, z) = f(theta);
                    positions.push(DVec3::new(x, y, z));
                }
                start
            };

        // Connects ring `a` to ring `b` with outward normals when advancing along +X on side walls
        // (and along the transition annuli between box and cylinder).
        let stitch_rings = |triangles: &mut Vec<[u32; 3]>, a: u32, b: u32| {
            let n = segments as u32;
            for i in 0..n {
                let j = (i + 1) % n;
                let (a0, a1, b0, b1) = (a + i, a + j, b + i, b + j);
                triangles.push([a0, a1, b1]);
                triangles.push([a0, b1, b0]);
            }
        };

        let x_left_outer = -(half_cyl + box_len);
        let x_left_inner = -half_cyl;
        let x_right_inner = half_cyl;
        let x_right_outer = half_cyl + box_len;

        // Left cap centre
        let left_center = positions.len() as u32;
        positions.push(DVec3::new(x_left_outer, 0.0, 0.0));

        // Left box outer & inner square rings
        let r_left_outer = push_ring(&mut positions, x_left_outer, &sq_yz);
        let r_left_inner = push_ring(&mut positions, x_left_inner, &sq_yz);

        // Cylinder rings from x_left_inner to x_right_inner
        let mut cyl_ring_starts = Vec::with_capacity(cyl_rings + 1);
        for k in 0..=cyl_rings {
            let u = k as f64 / cyl_rings as f64;
            let x = x_left_inner + (x_right_inner - x_left_inner) * u;
            // Smooth waist reaching `mid_scale` at u = 0.5, 1.0 at both ends.
            let bulge = (1.0 - (2.0 * u - 1.0).powi(2)).max(0.0);
            let r_here = radius * (1.0 + (mid_scale - 1.0) * bulge);
            let ring = push_ring(&mut positions, x, &|theta| {
                let (s, c) = theta.sin_cos();
                (r_here * c, r_here * s)
            });
            cyl_ring_starts.push(ring);
        }

        // Right box inner & outer square rings
        let r_right_inner = push_ring(&mut positions, x_right_inner, &sq_yz);
        let r_right_outer = push_ring(&mut positions, x_right_outer, &sq_yz);

        // Right cap centre
        let right_center = positions.len() as u32;
        positions.push(DVec3::new(x_right_outer, 0.0, 0.0));

        // Left cap (normal -X): looking from -X, +theta is CW, so fan (center, i+1, i)
        let n = segments as u32;
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.push([left_center, r_left_outer + j, r_left_outer + i]);
        }
        // Left box side walls (normal radially outward)
        stitch_rings(&mut triangles, r_left_outer, r_left_inner);
        // Left box inner annulus (x = -half_cyl, normal +X, shrinking from square to circle)
        stitch_rings(&mut triangles, r_left_inner, cyl_ring_starts[0]);
        // Cylinder wall (normal radially outward)
        for pair in cyl_ring_starts.windows(2) {
            stitch_rings(&mut triangles, pair[0], pair[1]);
        }
        // Right box inner annulus (x = +half_cyl, normal -X, growing from circle to square)
        stitch_rings(
            &mut triangles,
            *cyl_ring_starts.last().unwrap(),
            r_right_inner,
        );
        // Right box side walls (normal radially outward)
        stitch_rings(&mut triangles, r_right_inner, r_right_outer);
        // Right cap (normal +X)
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.push([right_center, r_right_outer + i, r_right_outer + j]);
        }

        let mesh = TriMesh::new(positions, triangles);
        let center_a = DVec3::new(-(half_cyl + box_len * 0.5), 0.0, 0.0);
        let center_b = DVec3::new(half_cyl + box_len * 0.5, 0.0, 0.0);
        (mesh, center_a, center_b)
    }

    fn box_mesh(min: DVec3, max: DVec3) -> TriMesh {
        let positions = (0..8)
            .map(|i| {
                DVec3::new(
                    if i & 1 == 0 { min.x } else { max.x },
                    if (i >> 1) & 1 == 0 { min.y } else { max.y },
                    if (i >> 2) & 1 == 0 { min.z } else { max.z },
                )
            })
            .collect();
        let quads = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let triangles = quads
            .iter()
            .flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]])
            .collect();
        TriMesh::new(positions, triangles)
    }

    fn cylinder_mesh(x0: f64, x1: f64, radius: f64, segments: usize) -> TriMesh {
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        let c0 = 0u32;
        positions.push(DVec3::new(x0, 0.0, 0.0));
        let r0 = 1u32;
        for i in 0..segments {
            let (s, c) = (TAU * i as f64 / segments as f64).sin_cos();
            positions.push(DVec3::new(x0, radius * c, radius * s));
        }
        let r1 = positions.len() as u32;
        for i in 0..segments {
            let (s, c) = (TAU * i as f64 / segments as f64).sin_cos();
            positions.push(DVec3::new(x1, radius * c, radius * s));
        }
        let c1 = positions.len() as u32;
        positions.push(DVec3::new(x1, 0.0, 0.0));
        let n = segments as u32;
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.push([c0, r0 + j, r0 + i]);
            triangles.push([r0 + i, r0 + j, r1 + j]);
            triangles.push([r0 + i, r1 + j, r1 + i]);
            triangles.push([c1, r1 + i, r1 + j]);
        }
        TriMesh::new(positions, triangles)
    }

    fn combine(meshes: &[&TriMesh]) -> TriMesh {
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for mesh in meshes {
            let base = positions.len() as u32;
            positions.extend_from_slice(&mesh.positions);
            triangles.extend(
                mesh.triangles
                    .iter()
                    .map(|&[a, b, c]| [a + base, b + base, c + base]),
            );
        }
        TriMesh::new(positions, triangles)
    }

    fn transform(mesh: &TriMesh, rot: DQuat, shift: DVec3) -> TriMesh {
        TriMesh::new(
            mesh.positions.iter().map(|&p| rot * p + shift).collect(),
            mesh.triangles.clone(),
        )
    }

    #[test]
    fn two_boxes_joined_by_cylinder_matches_pi_r_squared_within_two_percent() {
        for radius in [1.2, 1.7, 2.5] {
            let (mesh, a, b) = boxes_with_cylinder(4.5, 4.0, 2.0, radius, 1.0, 48, 4);
            assert!(mesh.is_closed(), "synthetic bridge must be watertight");
            assert!(mesh.signed_volume() > 0.0, "outward winding");

            let expected = PI * radius * radius;
            let result = measure_connector_area(&mesh, a, b).unwrap();
            let rel_err = (result.min_area_mm2 - expected).abs() / expected;
            assert!(
                rel_err < 0.02,
                "r={radius}: got {:.4} mm², expected {:.4} mm² ({:.2}% error)",
                result.min_area_mm2,
                expected,
                rel_err * 100.0
            );
            assert_eq!(result.closed_slices, result.total_slices);
            assert_eq!(result.min_slice.loops.len(), 1);
        }
    }

    #[test]
    fn measurement_is_invariant_under_non_axis_aligned_rotation_and_translation() {
        let radius = 1.8;
        let expected = PI * radius * radius;
        let (mesh, a, b) = boxes_with_cylinder(4.0, 4.0, 2.0, radius, 1.0, 48, 4);
        let rot = DQuat::from_axis_angle(DVec3::new(0.3, -0.7, 0.6).normalize(), 1.13);
        let shift = DVec3::new(125.0, -42.5, 310.25);
        let moved = transform(&mesh, rot, shift);
        let moved_a = rot * a + shift;
        let moved_b = rot * b + shift;

        let result = measure_connector_area(&moved, moved_a, moved_b).unwrap();
        let rel_err = (result.min_area_mm2 - expected).abs() / expected;
        assert!(
            rel_err < 0.02,
            "rotated: got {:.4} mm², expected {:.4} mm²",
            result.min_area_mm2,
            expected
        );
    }

    #[test]
    fn overlapping_composite_boxes_and_cylinder_matches_pi_r_squared() {
        let radius = 1.9;
        let expected = PI * radius * radius;
        let left = box_mesh(DVec3::new(-6.0, -4.0, -4.0), DVec3::new(-2.0, 4.0, 4.0));
        let right = box_mesh(DVec3::new(2.0, -4.0, -4.0), DVec3::new(6.0, 4.0, 4.0));
        // Cylinder extends 0.5 mm inside each box (overlapping shells).
        let cyl = cylinder_mesh(-2.5, 2.5, radius, 48);
        let mesh = combine(&[&left, &cyl, &right]);

        let result =
            measure_connector_area(&mesh, DVec3::new(-4.0, 0.0, 0.0), DVec3::new(4.0, 0.0, 0.0))
                .unwrap();
        let rel_err = (result.min_area_mm2 - expected).abs() / expected;
        assert!(
            rel_err < 0.02,
            "composite: got {:.4} mm², expected {:.4} mm²",
            result.min_area_mm2,
            expected
        );
    }

    #[test]
    fn hourglass_connector_finds_narrowest_waist() {
        let radius: f64 = 2.0;
        let mid_scale: f64 = 0.65;
        let expected = PI * (radius * mid_scale).powi(2);
        let (mesh, a, b) = boxes_with_cylinder(4.5, 4.0, 2.0, radius, mid_scale, 48, 24);
        let result = measure_connector_area(&mesh, a, b).unwrap();
        let rel_err = (result.min_area_mm2 - expected).abs() / expected;
        assert!(
            rel_err < 0.02,
            "waist: got {:.4} mm², expected {:.4} mm²",
            result.min_area_mm2,
            expected
        );
        assert!((result.min_slice.t - 0.5).abs() < 0.05);
    }

    #[test]
    fn distant_arch_geometry_on_same_plane_is_ignored() {
        let radius = 1.75;
        let expected = PI * radius * radius;
        let (bridge, a, b) = boxes_with_cylinder(4.0, 4.0, 2.0, radius, 1.0, 48, 4);
        // Simulate a tooth on the opposite side of the arch intersected by the same infinite plane.
        let across_arch = box_mesh(DVec3::new(-4.0, 30.0, -4.0), DVec3::new(4.0, 40.0, 4.0));
        let mesh = combine(&[&bridge, &across_arch]);

        let result = measure_connector_area(&mesh, a, b).unwrap();
        let rel_err = (result.min_area_mm2 - expected).abs() / expected;
        assert!(
            rel_err < 0.02,
            "got {:.4} mm², expected {:.4} mm²",
            result.min_area_mm2,
            expected
        );
    }

    #[test]
    fn hollow_tube_subtracts_inner_hole_area() {
        let outer_r = 2.5;
        let inner_r = 1.0;
        let expected = PI * (outer_r * outer_r - inner_r * inner_r);
        let outer = cylinder_mesh(-4.0, 4.0, outer_r, 48);
        let mut inner = cylinder_mesh(-4.0, 4.0, inner_r, 48);
        inner.flip_orientation();
        let tube = combine(&[&outer, &inner]);

        let result =
            measure_connector_area(&tube, DVec3::new(-4.0, 0.0, 0.0), DVec3::new(4.0, 0.0, 0.0))
                .unwrap();
        let rel_err = (result.min_area_mm2 - expected).abs() / expected;
        assert!(
            rel_err < 0.02,
            "hollow tube: got {:.4} mm², expected {:.4} mm²",
            result.min_area_mm2,
            expected
        );
    }

    #[test]
    fn classifies_green_amber_red_against_material_minimum() {
        let min = Material::zirconia().min_connector_area; // 9.0 mm²
        assert_eq!(
            classify_connector_area(8.99, min),
            ConnectorStatus::BelowMinimum
        );
        assert_eq!(
            classify_connector_area(0.0, min),
            ConnectorStatus::BelowMinimum
        );
        assert_eq!(
            classify_connector_area(f64::NAN, min),
            ConnectorStatus::BelowMinimum
        );
        assert_eq!(classify_connector_area(9.0, min), ConnectorStatus::Marginal);
        assert_eq!(classify_connector_area(9.8, min), ConnectorStatus::Marginal);
        assert_eq!(classify_connector_area(9.91, min), ConnectorStatus::Ok);
        assert_eq!(classify_connector_area(12.0, min), ConnectorStatus::Ok);

        // End-to-end check on synthetic geometry with three radii for zirconia (min 9.0 mm²):
        // r = 1.4 -> ~6.16 mm² (Red), r = 1.73 -> ~9.40 mm² (Amber), r = 2.0 -> ~12.57 mm² (Green).
        let cases = [
            (1.4, ConnectorStatus::BelowMinimum),
            (1.73, ConnectorStatus::Marginal),
            (2.0, ConnectorStatus::Ok),
        ];
        for (radius, want) in cases {
            let (mesh, a, b) = boxes_with_cylinder(4.5, 4.0, 2.0, radius, 1.0, 48, 4);
            let check = check_connector_area(&mesh, a, b, min).unwrap();
            assert_eq!(check.status, want, "r={radius}, area={:.3}", check.area_mm2);
            assert_eq!(check.min_area_mm2, min);
        }
    }

    #[test]
    fn handles_degenerate_inputs_duplicate_vertices_zero_area_and_open_boundaries() {
        let a = DVec3::new(-4.0, 0.0, 0.0);
        let b = DVec3::new(4.0, 0.0, 0.0);

        // Empty mesh.
        assert_eq!(
            measure_connector_area(&TriMesh::default(), a, b),
            Err(DesignError::EmptyRegion)
        );

        // Only zero-area triangles.
        let flat = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::X * 2.0],
            vec![[0, 1, 2], [0, 0, 1]],
        );
        assert_eq!(
            measure_connector_area(&flat, a, b),
            Err(DesignError::DegenerateRegion)
        );

        // Invalid indices and non-finite positions.
        let bad_idx = TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::Y], vec![[0, 1, 99]]);
        assert_eq!(
            measure_connector_area(&bad_idx, a, b),
            Err(DesignError::InvalidMesh)
        );
        let bad_pos = TriMesh::new(vec![DVec3::NAN, DVec3::X, DVec3::Y], vec![[0, 1, 2]]);
        assert_eq!(
            measure_connector_area(&bad_pos, a, b),
            Err(DesignError::InvalidMesh)
        );

        // Coincident or non-finite unit centres.
        let (mesh, ca, cb) = boxes_with_cylinder(4.0, 4.0, 2.0, 1.8, 1.0, 48, 4);
        assert_eq!(
            measure_connector_area(&mesh, ca, ca),
            Err(DesignError::InvalidAxis)
        );
        assert_eq!(
            measure_connector_area(&mesh, DVec3::NAN, cb),
            Err(DesignError::InvalidAxis)
        );

        // Invalid parameters.
        assert!(matches!(
            measure_connector_area_with_params(
                &mesh,
                ca,
                cb,
                &ConnectorMeasureParams {
                    samples: 0,
                    ..Default::default()
                },
            ),
            Err(DesignError::InvalidParameter(_))
        ));
        assert!(matches!(
            check_connector_area(&mesh, ca, cb, -1.0),
            Err(DesignError::InvalidParameter(_))
        ));

        // Unwelded mesh (every triangle has 3 duplicate vertices) + mixed zero-area triangles.
        let mut unwelded_pos = Vec::with_capacity(mesh.triangles.len() * 3 + 3);
        let mut unwelded_tris = Vec::with_capacity(mesh.triangles.len() + 1);
        for &[i0, i1, i2] in &mesh.triangles {
            let base = unwelded_pos.len() as u32;
            unwelded_pos.push(mesh.positions[i0 as usize]);
            unwelded_pos.push(mesh.positions[i1 as usize]);
            unwelded_pos.push(mesh.positions[i2 as usize]);
            unwelded_tris.push([base, base + 1, base + 2]);
        }
        let dbase = unwelded_pos.len() as u32;
        unwelded_pos.extend_from_slice(&[DVec3::ZERO, DVec3::X, DVec3::X * 2.0]);
        unwelded_tris.push([dbase, dbase + 1, dbase + 2]);
        let unwelded = TriMesh::new(unwelded_pos, unwelded_tris);

        let expected = PI * 1.8 * 1.8;
        let res = measure_connector_area(&unwelded, ca, cb).unwrap();
        assert!(
            (res.min_area_mm2 - expected).abs() / expected < 0.02,
            "unwelded got {:.4}, expected {:.4}",
            res.min_area_mm2,
            expected
        );

        // Open boundary: remove one longitudinal strip of triangles from a cylinder so no slice
        // forms a closed loop.
        let mut open = cylinder_mesh(-4.0, 4.0, 2.0, 32);
        open.triangles.retain(|t| {
            let c = (open.positions[t[0] as usize]
                + open.positions[t[1] as usize]
                + open.positions[t[2] as usize])
                / 3.0;
            !(c.y > 1.5 && c.z.abs() < 0.5)
        });
        let open_check = check_connector_area(&open, a, b, 9.0).unwrap();
        assert_eq!(open_check.area_mm2, 0.0);
        assert_eq!(open_check.status, ConnectorStatus::BelowMinimum);

        // Disconnected boxes with a gap in the middle -> 0 mm² (Red).
        let left = box_mesh(DVec3::new(-6.0, -4.0, -4.0), DVec3::new(-2.0, 4.0, 4.0));
        let right = box_mesh(DVec3::new(2.0, -4.0, -4.0), DVec3::new(6.0, 4.0, 4.0));
        let gap = combine(&[&left, &right]);
        let gap_check = check_connector_area(&gap, a, b, 9.0).unwrap();
        assert_eq!(gap_check.area_mm2, 0.0);
        assert_eq!(gap_check.status, ConnectorStatus::BelowMinimum);
    }

    #[test]
    fn laterally_offset_separated_units_report_zero_area() {
        // Exact failing case from review #1: 0.5 mm apart in X and laterally offset in Y so
        // their projections onto `center_b - center_a` overlap even though they never touch.
        let box_a = box_mesh(DVec3::new(-2.5, -4.0, -4.0), DVec3::new(2.5, 4.0, 4.0));
        let box_b = box_mesh(DVec3::new(3.0, 0.0, -4.0), DVec3::new(8.0, 8.0, 4.0));
        let center_a = box_a.bounds().unwrap().center();
        let center_b = box_b.bounds().unwrap().center();
        let min = Material::zirconia().min_connector_area;

        assert!(!meshes_touch(&box_a, &box_b).unwrap());

        // Single combined-mesh API.
        let combined = combine(&[&box_a, &box_b]);
        let check_combined = check_connector_area(&combined, center_a, center_b, min).unwrap();
        assert_eq!(check_combined.area_mm2, 0.0);
        assert_eq!(check_combined.measurement.closed_slices, 0);
        assert_eq!(check_combined.status, ConnectorStatus::BelowMinimum);

        // Two-unit API.
        let check_units = check_units_connector_area(&box_a, &box_b, min).unwrap();
        assert_eq!(check_units.area_mm2, 0.0);
        assert_eq!(check_units.measurement.closed_slices, 0);
        assert_eq!(check_units.status, ConnectorStatus::BelowMinimum);

        // Rotated so even the world-space AABBs of the two separated boxes overlap, yet the
        // physical boxes remain 0.5 mm apart.
        let rot = DQuat::from_rotation_z(0.65);
        let rot_a = transform(&box_a, rot, DVec3::ZERO);
        let rot_b = transform(&box_b, rot, DVec3::ZERO);
        assert!(aabb_overlaps(
            rot_a.bounds().unwrap(),
            rot_b.bounds().unwrap(),
            0.0
        ));
        assert!(!meshes_touch(&rot_a, &rot_b).unwrap());
        let rot_check = check_units_connector_area(&rot_a, &rot_b, min).unwrap();
        assert_eq!(rot_check.area_mm2, 0.0);
        assert_eq!(rot_check.status, ConnectorStatus::BelowMinimum);

        // Shifting box B so it overlaps box A by 0.5 mm makes them physically connected.
        let touching_b = box_mesh(DVec3::new(2.0, 0.0, -4.0), DVec3::new(7.0, 8.0, 4.0));
        assert!(meshes_touch(&box_a, &touching_b).unwrap());
        let touch_check = check_units_connector_area(&box_a, &touching_b, min).unwrap();
        assert!(touch_check.area_mm2 > 0.0);
        assert_eq!(
            touch_check.measurement.closed_slices,
            touch_check.measurement.total_slices
        );
    }

    #[test]
    fn partially_overlapping_loops_measure_union_area() {
        // Exact failing case from review #2: two 2 × 2 mm bars offset 1 mm in y.
        // Overlap is 1 × 2 = 2 mm², so true union cross-section is 4 + 4 - 2 = 6.0 mm².
        let bar1 = box_mesh(DVec3::new(-4.0, -1.0, -1.0), DVec3::new(4.0, 1.0, 1.0));
        let bar2 = box_mesh(DVec3::new(-4.0, 0.0, -1.0), DVec3::new(4.0, 2.0, 1.0));
        let bars = combine(&[&bar1, &bar2]);
        let res =
            measure_connector_area(&bars, DVec3::new(-4.0, 0.5, 0.0), DVec3::new(4.0, 0.5, 0.0))
                .unwrap();
        assert!(
            (res.min_area_mm2 - 6.0).abs() < 1e-6,
            "two 2x2 bars offset 1 mm in y: got {:.6} mm², expected 6.0 mm²",
            res.min_area_mm2
        );
        assert_eq!(res.closed_slices, res.total_slices);

        // Two 2 × 2 mm bars offset 1 mm in both y and z (L-shaped union: 4 + 4 - 1 = 7.0 mm²).
        let bar3 = box_mesh(DVec3::new(-4.0, 0.0, 0.0), DVec3::new(4.0, 2.0, 2.0));
        let l_bars = combine(&[&bar1, &bar3]);
        let l_res = measure_connector_area(
            &l_bars,
            DVec3::new(-4.0, 0.5, 0.5),
            DVec3::new(4.0, 0.5, 0.5),
        )
        .unwrap();
        assert!(
            (l_res.min_area_mm2 - 7.0).abs() < 1e-6,
            "L-overlapping bars: got {:.6} mm², expected 7.0 mm²",
            l_res.min_area_mm2
        );

        // Two 2 × 2 mm bars kissing along y = 1 with zero overlap (union = 8.0 mm²).
        let bar4 = box_mesh(DVec3::new(-4.0, 1.0, -1.0), DVec3::new(4.0, 3.0, 1.0));
        let kiss = combine(&[&bar1, &bar4]);
        let kiss_res =
            measure_connector_area(&kiss, DVec3::new(-4.0, 1.0, 0.0), DVec3::new(4.0, 1.0, 0.0))
                .unwrap();
        assert!(
            (kiss_res.min_area_mm2 - 8.0).abs() < 1e-6,
            "kissing bars: got {:.6} mm², expected 8.0 mm²",
            kiss_res.min_area_mm2
        );

        // Two overlapping cylinders of radius r = 2.0 mm offset by r = 2.0 mm in y.
        // Lens overlap = r² (2π/3 - √3/2), union = 2πr² - lens.
        let r: f64 = 2.0;
        let cyl_a = cylinder_mesh(-4.0, 4.0, r, 64);
        let cyl_b = transform(&cyl_a, DQuat::IDENTITY, DVec3::new(0.0, r, 0.0));
        let lens = r * r * (2.0 * PI / 3.0 - 3.0_f64.sqrt() / 2.0);
        let expected_cyl_union = 2.0 * PI * r * r - lens;
        let cyls = combine(&[&cyl_a, &cyl_b]);
        let cyl_res = measure_connector_area(
            &cyls,
            DVec3::new(-4.0, 0.5 * r, 0.0),
            DVec3::new(4.0, 0.5 * r, 0.0),
        )
        .unwrap();
        let rel_err = (cyl_res.min_area_mm2 - expected_cyl_union).abs() / expected_cyl_union;
        assert!(
            rel_err < 0.02,
            "overlapping cylinders: got {:.4} mm², expected {:.4} mm² ({:.2}% err)",
            cyl_res.min_area_mm2,
            expected_cyl_union,
            rel_err * 100.0
        );
    }

    #[test]
    fn noisy_cylinder_connector_matches_pi_r_squared() {
        let mut rng = Lcg::new(0xC044_EC70_0001);
        for radius in [1.4, 1.85, 2.3] {
            let (mut mesh, a, b) = boxes_with_cylinder(4.5, 4.0, 2.0, radius, 1.0, 64, 24);
            // Add scan-like ±20 µm noise along radial/surface directions while keeping the mesh
            // watertight.
            let normals = mesh.vertex_normals();
            for (pos, n) in mesh.positions.iter_mut().zip(&normals) {
                let jitter = (rng.unit() * 2.0 - 1.0) * 0.02;
                *pos += *n * jitter;
            }
            let rot = rng.rotation();
            let shift = DVec3::new(-38.0, 17.5, 92.25);
            let moved = transform(&mesh, rot, shift);
            let moved_a = rot * a + shift;
            let moved_b = rot * b + shift;

            let expected = PI * radius * radius;
            let result = measure_connector_area(&moved, moved_a, moved_b).unwrap();
            let rel_err = (result.min_area_mm2 - expected).abs() / expected;
            assert!(
                rel_err < 0.02,
                "noisy r={radius}: got {:.4} mm², expected {:.4} mm² ({:.2}% err)",
                result.min_area_mm2,
                expected,
                rel_err * 100.0
            );
            assert_eq!(result.closed_slices, result.total_slices);
        }
    }

    #[test]
    fn crown_like_non_prismatic_noisy_connector_finds_true_minimum() {
        // Builds a closed, smooth, bulbous double-crown bridge whose connector has a concave
        // kidney-shaped (non-circular, non-prismatic) cross-section, a curved non-coaxial
        // centreline, an off-centre bottleneck at x = 0.6 mm (t = 0.55), and ±15 µm scan-like
        // noise under an arbitrary 3D rotation.
        //
        // For y(θ) = y_c + a cos θ, z(θ) = z_c + b sin θ + k cos(2θ), Cavalieri's principle gives
        // exact cross-section area π · a · b independent of concavity k and centre shift (y_c, z_c).
        let x_min = 0.6_f64;
        let a_min = 1.45_f64;
        let b_min = 2.10_f64;
        let expected_min = PI * a_min * b_min;

        let sections = 80usize;
        let segments = 64usize;
        let x_start = -9.5_f64;
        let x_end = 9.5_f64;

        let profile = |x: f64| -> (f64, f64, f64, f64, f64) {
            let dome = if x < -7.5 {
                let s = ((-7.5 - x) / 2.0).clamp(0.0, 0.99);
                (1.0 - s * s).sqrt()
            } else if x > 7.5 {
                let s = ((x - 7.5) / 2.0).clamp(0.0, 0.99);
                (1.0 - s * s).sqrt()
            } else {
                1.0
            };
            let u = (x - x_min) / 3.0;
            let flare = (u * u).min(1.8);
            let a = (a_min + 1.8 * flare) * dome;
            let b = (b_min + 1.5 * flare) * dome;
            let k = 0.45 * b * (-0.3 * flare).exp();
            let yc = 0.6 * (x / 6.0).sin();
            let zc = 0.45 * (x / 4.0).cos();
            (a, b, k, yc, zc)
        };

        let mut positions = Vec::new();
        let mut triangles = Vec::new();

        let (_, _, _, yc0, zc0) = profile(x_start);
        let left_pole = positions.len() as u32;
        positions.push(DVec3::new(x_start, yc0, zc0));

        let mut rings = Vec::with_capacity(sections - 1);
        for s in 1..sections {
            let frac = s as f64 / sections as f64;
            let x = x_start + (x_end - x_start) * frac;
            let (a, b, k, yc, zc) = profile(x);
            let start = positions.len() as u32;
            for i in 0..segments {
                let theta = TAU * i as f64 / segments as f64;
                let y = yc + a * theta.cos();
                let z = zc + b * theta.sin() + k * (2.0 * theta).cos();
                positions.push(DVec3::new(x, y, z));
            }
            rings.push(start);
        }

        let (_, _, _, yc1, zc1) = profile(x_end);
        let right_pole = positions.len() as u32;
        positions.push(DVec3::new(x_end, yc1, zc1));

        let n = segments as u32;
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.push([left_pole, rings[0] + j, rings[0] + i]);
        }
        for pair in rings.windows(2) {
            let (ra, rb) = (pair[0], pair[1]);
            for i in 0..n {
                let j = (i + 1) % n;
                triangles.push([ra + i, ra + j, rb + j]);
                triangles.push([ra + i, rb + j, rb + i]);
            }
        }
        let last_ring = *rings.last().unwrap();
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.push([right_pole, last_ring + i, last_ring + j]);
        }

        let mut mesh = TriMesh::new(positions, triangles);
        assert!(mesh.is_closed(), "crown-like bridge must be watertight");
        assert!(mesh.signed_volume() > 0.0, "outward winding");

        let mut rng = Lcg::new(0xB41D_6E02);
        let normals = mesh.vertex_normals();
        for (pos, norm) in mesh.positions.iter_mut().zip(&normals) {
            let jitter = (rng.unit() * 2.0 - 1.0) * 0.015;
            *pos += *norm * jitter;
        }

        let center_a = DVec3::new(-6.0, 0.0, 0.0);
        let center_b = DVec3::new(6.0, 0.0, 0.0);
        let rot = rng.rotation();
        let shift = DVec3::new(42.0, -18.5, 11.2);
        let moved = transform(&mesh, rot, shift);
        let moved_a = rot * center_a + shift;
        let moved_b = rot * center_b + shift;

        let result = measure_connector_area(&moved, moved_a, moved_b).unwrap();
        let rel_err = (result.min_area_mm2 - expected_min).abs() / expected_min;
        assert!(
            rel_err < 0.02,
            "crown-like noisy connector: got {:.4} mm², expected {:.4} mm² ({:.2}% err)",
            result.min_area_mm2,
            expected_min,
            rel_err * 100.0
        );
        let expected_t = (x_min - center_a.x) / (center_b.x - center_a.x);
        assert!(
            (result.min_slice.t - expected_t).abs() < 0.06,
            "expected bottleneck near t={expected_t:.2}, got t={:.2}",
            result.min_slice.t
        );
        assert_eq!(result.closed_slices, result.total_slices);
    }
}
