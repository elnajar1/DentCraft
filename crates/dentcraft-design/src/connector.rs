//! Bridge connector cross-section area measurement and material-minimum checks.
//!
//! Slices connected or merged bridge geometry with planes perpendicular to the line between
//! neighbouring unit centres across the connector region, computes the smallest closed
//! cross-section area (mm²), and classifies it against a material's minimum connector area.

use std::collections::HashMap;

use dentcraft_mesh::TriMesh;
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
/// Only closed loops contribute; open boundaries yield zero area. When a plane intersects
/// unrelated distant geometry (such as the opposite side of a dental arch), only the closed
/// cross-section region closest to the centre-to-centre line within the connector neighbourhood is
/// measured.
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

    if mesh.triangles.is_empty() {
        return Err(DesignError::EmptyRegion);
    }

    let mut proj = vec![0.0_f64; mesh.positions.len()];
    let mut projected = vec![false; mesh.positions.len()];
    let mut valid_tris = Vec::with_capacity(mesh.triangles.len());

    for &tri in &mesh.triangles {
        let mut pts = [DVec3::ZERO; 3];
        let mut ds = [0.0_f64; 3];
        for (slot, &v) in tri.iter().enumerate() {
            let p = *mesh
                .positions
                .get(v as usize)
                .ok_or(DesignError::InvalidMesh)?;
            if !p.is_finite() {
                return Err(DesignError::InvalidMesh);
            }
            if !projected[v as usize] {
                proj[v as usize] = (p - center_a).dot(axis);
                projected[v as usize] = true;
            }
            pts[slot] = p;
            ds[slot] = proj[v as usize];
        }
        let cross_len_sq = (pts[1] - pts[0]).cross(pts[2] - pts[0]).length_squared();
        if !cross_len_sq.is_finite() {
            return Err(DesignError::InvalidMesh);
        }
        if cross_len_sq <= 1e-24 {
            continue;
        }
        let d_min = ds[0].min(ds[1]).min(ds[2]);
        let d_max = ds[0].max(ds[1]).max(ds[2]);
        valid_tris.push(ValidTri {
            idx: tri,
            d_min,
            d_max,
        });
    }

    if valid_tris.is_empty() {
        return Err(DesignError::DegenerateRegion);
    }

    let snap_tol = (span_mm * 1e-6).clamp(1e-7, 1e-4);
    let max_offset = span_mm.max(15.0);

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
            &valid_tris,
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

    let (area_mm2, selected_indices) = select_connector_region(&loops, max_offset);
    let loops_3d = selected_indices
        .into_iter()
        .map(|i| {
            loops[i]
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

#[cfg(test)]
mod tests {
    use std::f64::consts::{PI, TAU};

    use dentcraft_case::Material;
    use glam::DQuat;

    use super::*;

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
}
