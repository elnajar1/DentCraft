//! Region-only visibility and a draft-centred insertion-axis search.

use std::f64::consts::TAU;

use dentcraft_mesh::TriMesh;
use glam::DVec3;
use rayon::prelude::*;

use crate::{
    DesignError,
    geometry::{Frame, Region, unit_axis},
};

/// Shared scan-noise threshold for visibility classification and margin seating.
#[derive(Clone, Copy, Debug)]
pub struct UndercutParams {
    /// Minimum horizontal shadow depth in mm counted in area and axis ranking.
    pub min_undercut_depth: f64,
}

impl Default for UndercutParams {
    fn default() -> Self {
        Self {
            min_undercut_depth: 0.03,
        }
    }
}

impl UndercutParams {
    pub(crate) fn validate(self) -> Result<(), DesignError> {
        if !self.min_undercut_depth.is_finite() || !(0.0..=1.0).contains(&self.min_undercut_depth) {
            return Err(DesignError::InvalidParameter(
                "min_undercut_depth must be in [0, 1] mm",
            ));
        }
        Ok(())
    }
}

/// Block-out distances for vertices used by the requested region.
#[derive(Clone, Debug)]
pub struct UndercutMap {
    /// Original mesh vertex indices, sorted ascending, including vertices of zero-area faces.
    pub vertices: Vec<u32>,
    /// Horizontal surveyor depth in mm, perpendicular to the insertion axis.
    /// Zero for visible points; shadowed depths are resolved to 1 µm and capped
    /// at 1 mm. Raw depths below the classification threshold are retained.
    /// Indexed in parallel with `vertices`.
    pub horizontal_depths: Vec<f64>,
    /// Sum of areas in mm² of nondegenerate region triangles with occluded centroids.
    pub undercut_area: f64,
}

/// The best sampled direction, with metrics recomputed using every region triangle.
#[derive(Clone, Copy, Debug)]
pub struct AxisResult {
    /// Margin seating obstruction when a margin was supplied; `None` for the
    /// legacy region-only search. Uses all region vertices, edges and centroids.
    pub margin_overhang: Option<crate::MarginOverhang>,
    /// Unit insertion direction, pointing away from the preparation.
    pub axis: DVec3,
    /// Occluded centroid area in mm².
    pub undercut_area: f64,
    /// Angle in degrees from the normalized initial axis.
    pub tilt_deg: f64,
    /// Area-weighted fifth percentile of axial-wall draft angles, in degrees.
    /// Zero if there are no walls within 60 degrees of perpendicular to this axis.
    pub min_draft_deg: f64,
}

/// One prepared abutment of a bridge: its preparation triangles on the jaw scan and optionally its
/// traced margin curve.
#[derive(Clone, Copy, Debug)]
pub struct AbutmentRef<'a> {
    pub region: &'a [u32],
    pub margin: Option<&'a [DVec3]>,
}

/// Result of a common bridge insertion-axis search across one or more abutments.
#[derive(Clone, Debug)]
pub struct CommonAxisResult {
    /// Shared unit insertion direction pointing away from the preparations.
    pub axis: DVec3,
    /// Sum of occluded centroid areas across all abutments (mm²).
    pub total_undercut_area: f64,
    /// Worst-case (minimum) fifth-percentile axial wall draft across abutments (degrees).
    pub min_draft_deg: f64,
    /// Maximum margin overhang depth across abutments with margins (mm), or `None` when no
    /// abutment supplied a margin.
    pub max_margin_overhang_mm: Option<f64>,
    /// Angle in degrees from the normalized initial axis.
    pub tilt_deg: f64,
    /// Per-abutment metrics evaluated at the chosen shared `axis`, in input order.
    pub per_abutment: Vec<AxisResult>,
}

/// Area-weighted unit normal, or `None` for invalid indices, nonfinite geometry,
/// an empty/zero-area region, or cancelling normals. Duplicate triangle indices count once.
pub fn average_normal(mesh: &TriMesh, region: &[u32]) -> Option<DVec3> {
    let mut indices = region.to_vec();
    indices.sort_unstable();
    indices.dedup();
    let mut sum = DVec3::ZERO;
    let mut total = 0.0;
    for i in indices {
        let t = mesh.triangles.get(i as usize)?;
        let [a, b, c] = t.map(|v| mesh.positions.get(v as usize).copied());
        let n = (b? - a?).cross(c? - a?);
        if !n.is_finite() {
            return None;
        }
        sum += n;
        total += n.length();
    }
    if sum.length() <= total * 1e-12 {
        None
    } else {
        unit_axis(sum).ok()
    }
}

/// Cast along `axis` against only the prep region. Axes are normalized; empty,
/// all-degenerate and invalid regions, and zero/nonfinite axes, return errors.
/// Duplicate faces count once; isolated zero-area faces do not occlude or add area.
/// Hits within `max(1e-9 mm, region_diagonal * 1e-8)` and tangent-wall hits are ignored.
/// Shadowed points are displaced along their horizontal outward normal, then
/// bracketed and bisected to 1 µm resolution (capped at 1 mm). The default
/// classification threshold is 0.03 mm horizontally; raw depths are retained.
/// Edge hits must cover a four-point projected neighbourhood at four times that
/// tolerance, so a straight wall touching a chamfer silhouette is not classified as blocked.
pub fn undercut_map(
    mesh: &TriMesh,
    region: &[u32],
    axis: DVec3,
) -> Result<UndercutMap, DesignError> {
    undercut_map_with_params(mesh, region, axis, &UndercutParams::default())
}

/// Visibility map with an explicit horizontal noise threshold.
pub fn undercut_map_with_params(
    mesh: &TriMesh,
    region: &[u32],
    axis: DVec3,
    params: &UndercutParams,
) -> Result<UndercutMap, DesignError> {
    params.validate()?;
    let axis = unit_axis(axis)?;
    let mut prep = Region::new(mesh, region)?;
    prep.min_undercut_depth = params.min_undercut_depth;
    // Normals, like occlusion, depend only on the selected preparation patch.
    let mut normals = vec![DVec3::ZERO; mesh.positions.len()];
    let mut faces = region.to_vec();
    faces.sort_unstable();
    faces.dedup();
    for face in faces {
        let cross = mesh.triangle_cross(face as usize);
        for v in mesh.triangles[face as usize] {
            normals[v as usize] += cross;
        }
    }
    let horizontal_depths = prep
        .vertices
        .par_iter()
        .map(|&i| prep.horizontal_depth(mesh.positions[i as usize], axis, normals[i as usize]))
        .collect();
    let undercut_area = samples(&prep.mesh)
        .par_iter()
        .map(|s| {
            if prep.is_undercut(s.point, axis, s.normal) {
                s.area
            } else {
                0.0
            }
        })
        .collect::<Vec<_>>()
        .into_iter()
        .sum::<f64>()
        .max(0.0);
    Ok(UndercutMap {
        vertices: prep.vertices,
        horizontal_depths,
        undercut_area,
    })
}

/// Search a cone of `max_tilt_deg` (0 through 90 degrees) around `initial`, or
/// the region's average normal when omitted. Minimize occluded area, then maximize
/// the fifth-percentile wall draft, then minimize tilt. This is a sampled search,
/// not a global-optimum guarantee for arbitrary nonconvex preparations.
///
/// A deterministic equal-area spiral and five local refinements evaluate up to
/// 2048 stratified area-weighted centroid samples in parallel. The returned metrics
/// use every triangle. Area ties allow relative roundoff of 1e-10 of region area;
/// draft ties allow 1e-8 degrees. The supplied initial axis is always considered.
/// Each batch tries its best-draft direction first: if it has zero undercut, it
/// already attains the area lower bound and the other ray casts can be skipped.
pub fn best_insertion_axis(
    mesh: &TriMesh,
    region: &[u32],
    initial: Option<DVec3>,
    max_tilt_deg: f64,
) -> Result<AxisResult, DesignError> {
    best_insertion_axis_with_params(
        mesh,
        region,
        initial,
        max_tilt_deg,
        &UndercutParams::default(),
    )
}

/// Axis search with an explicit horizontal noise threshold.
pub fn best_insertion_axis_with_params(
    mesh: &TriMesh,
    region: &[u32],
    initial: Option<DVec3>,
    max_tilt_deg: f64,
    params: &UndercutParams,
) -> Result<AxisResult, DesignError> {
    search(mesh, region, None, initial, max_tilt_deg, params)
}

/// Search with margin seating as the first objective, then occluded area,
/// draft and tilt. Invalid projected polygons are excluded. Overhang ties allow
/// only the region's geometric roundoff tolerance, not the scan-noise threshold.
/// The initial axis and a deterministic cone sampling are refined locally;
/// this is not proof of feasibility or infeasibility over the entire cone.
pub fn best_insertion_axis_with_margin(
    mesh: &TriMesh,
    region: &[u32],
    margin: &[DVec3],
    initial: Option<DVec3>,
    max_tilt_deg: f64,
) -> Result<AxisResult, DesignError> {
    best_insertion_axis_with_margin_and_params(
        mesh,
        region,
        margin,
        initial,
        max_tilt_deg,
        &UndercutParams::default(),
    )
}

/// Margin-aware search with an explicit visibility noise threshold.
pub fn best_insertion_axis_with_margin_and_params(
    mesh: &TriMesh,
    region: &[u32],
    margin: &[DVec3],
    initial: Option<DVec3>,
    max_tilt_deg: f64,
    params: &UndercutParams,
) -> Result<AxisResult, DesignError> {
    search(mesh, region, Some(margin), initial, max_tilt_deg, params)
}

/// Search one shared insertion axis for all abutments of a bridge.
///
/// Objective order matches [`best_insertion_axis_with_margin`]:
/// 1. Minimize the worst-case (maximum) margin overhang depth across abutments that supply a
///    margin, rejecting directions where any margin projection is invalid.
/// 2. Minimize total occluded undercut area summed across all abutments.
/// 3. Maximize the worst-case (minimum) fifth-percentile axial-wall draft across abutments.
/// 4. Minimize tilt from `initial` (or the average of abutment normals when omitted).
pub fn best_common_insertion_axis(
    mesh: &TriMesh,
    abutments: &[AbutmentRef<'_>],
    initial: Option<DVec3>,
    max_tilt_deg: f64,
) -> Result<CommonAxisResult, DesignError> {
    best_common_insertion_axis_with_params(
        mesh,
        abutments,
        initial,
        max_tilt_deg,
        &UndercutParams::default(),
    )
}

/// Common bridge insertion-axis search with an explicit horizontal noise threshold.
pub fn best_common_insertion_axis_with_params(
    mesh: &TriMesh,
    abutments: &[AbutmentRef<'_>],
    initial: Option<DVec3>,
    max_tilt_deg: f64,
    params: &UndercutParams,
) -> Result<CommonAxisResult, DesignError> {
    params.validate()?;
    if !max_tilt_deg.is_finite() || !(0.0..=90.0).contains(&max_tilt_deg) {
        return Err(DesignError::InvalidParameter(
            "max_tilt_deg must be in [0, 90]",
        ));
    }
    if abutments.is_empty() {
        return Err(DesignError::EmptyRegion);
    }
    struct Prepared<'a> {
        region: Region,
        margin: Option<&'a [DVec3]>,
        all: Vec<Sample>,
        sampled: Vec<Sample>,
        average: Option<DVec3>,
    }
    let mut preps = Vec::with_capacity(abutments.len());
    let mut normal_sum = DVec3::ZERO;
    for a in abutments {
        let mut region = Region::new(mesh, a.region)?;
        region.min_undercut_depth = params.min_undercut_depth;
        let all = samples(&region.mesh);
        let sampled = stratified(&all, 2048);
        let average = average_normal(mesh, a.region);
        if let Some(n) = average {
            normal_sum += n;
        }
        preps.push(Prepared {
            region,
            margin: a.margin,
            all,
            sampled,
            average,
        });
    }
    let mean_normal = (normal_sum.length_squared() > 1e-24).then(|| normal_sum.normalize());
    let initial = unit_axis(initial.or(mean_normal).ok_or(DesignError::InvalidAxis)?)?;
    let total_area: f64 = preps
        .iter()
        .flat_map(|p| p.all.iter())
        .map(|s| s.area)
        .sum();
    let area_tolerance = total_area * 1e-10;
    let margin_tolerance = preps
        .iter()
        .map(|p| p.region.tolerance)
        .fold(0.0_f64, f64::max);
    let any_margin = preps.iter().any(|p| p.margin.is_some());
    let limit = max_tilt_deg.to_radians();
    let frame = Frame::new(DVec3::ZERO, initial);
    let mut directions = vec![initial];
    if let Some(n) = mean_normal.filter(|n| n.dot(initial) >= limit.cos()) {
        directions.push(n);
    }
    for p in &preps {
        if let Some(n) = p.average.filter(|n| n.dot(initial) >= limit.cos()) {
            directions.push(n);
        }
    }
    if limit > 0.0 {
        for i in 1..=96 {
            let angle = (1.0 - (1.0 - limit.cos()) * i as f64 / 96.0).acos();
            directions.push(direction(frame, angle, i as f64 * 2.399_963_229_728_653));
        }
    }
    let evaluate_common = |axis: DVec3, full: bool| -> AxisResult {
        let mut total_undercut = 0.0;
        let mut min_draft = f64::INFINITY;
        for p in &preps {
            let set = if full { &p.all } else { &p.sampled };
            let r = evaluate(&p.region, set, axis, initial);
            total_undercut += r.undercut_area;
            min_draft = min_draft.min(r.min_draft_deg);
        }
        AxisResult {
            margin_overhang: None,
            axis,
            undercut_area: total_undercut,
            tilt_deg: axis.dot(initial).clamp(-1.0, 1.0).acos().to_degrees(),
            min_draft_deg: if min_draft.is_finite() {
                min_draft
            } else {
                0.0
            },
        }
    };
    let choose_batch = |dirs: &[DVec3]| -> Result<AxisResult, DesignError> {
        if any_margin {
            let measured: Vec<_> = dirs
                .par_iter()
                .filter_map(|&axis| {
                    let mut max_depth = 0.0_f64;
                    for p in &preps {
                        if let Some(margin) = p.margin {
                            let m =
                                crate::margin_overhang::measure(&p.region, margin, axis).ok()?;
                            max_depth = max_depth.max(m.depth);
                        }
                    }
                    Some((axis, max_depth))
                })
                .collect();
            let minimum = measured
                .iter()
                .map(|&(_, d)| d)
                .fold(f64::INFINITY, f64::min);
            measured
                .par_iter()
                .filter(|&&(_, d)| d <= minimum + margin_tolerance)
                .map(|&(axis, _)| evaluate_common(axis, false))
                .collect::<Vec<_>>()
                .into_iter()
                .reduce(|a, b| prefer(a, b, area_tolerance))
                .ok_or(DesignError::InvalidMargin)
        } else {
            dirs.par_iter()
                .map(|&axis| evaluate_common(axis, false))
                .collect::<Vec<_>>()
                .into_iter()
                .reduce(|a, b| prefer(a, b, area_tolerance))
                .ok_or(DesignError::InvalidAxis)
        }
    };

    let mut best = choose_batch(&directions)?;
    let mut step = limit / 5.0;
    for _ in 0..5 {
        if step == 0.0 {
            break;
        }
        let frame = Frame::new(DVec3::ZERO, best.axis);
        let mut dirs = vec![best.axis];
        for radius in [0.5, 1.0] {
            for i in 0..16 {
                let d = direction(frame, step * radius, TAU * i as f64 / 16.0);
                if d.dot(initial) >= limit.cos() - 1e-14 {
                    dirs.push(d);
                }
            }
        }
        best = choose_batch(&dirs)?;
        step *= 0.35;
    }

    let mut per_abutment = Vec::with_capacity(preps.len());
    let mut total_undercut_area = 0.0;
    let mut min_draft_deg = f64::INFINITY;
    let mut max_margin_overhang_mm: Option<f64> = None;
    for p in &preps {
        let mut r = evaluate(&p.region, &p.all, best.axis, initial);
        if let Some(margin) = p.margin {
            let m = crate::margin_overhang::measure(&p.region, margin, best.axis)?;
            max_margin_overhang_mm =
                Some(max_margin_overhang_mm.map_or(m.depth, |cur| cur.max(m.depth)));
            r.margin_overhang = Some(m);
        }
        total_undercut_area += r.undercut_area;
        min_draft_deg = min_draft_deg.min(r.min_draft_deg);
        per_abutment.push(r);
    }
    Ok(CommonAxisResult {
        axis: best.axis,
        total_undercut_area,
        min_draft_deg: if min_draft_deg.is_finite() {
            min_draft_deg
        } else {
            0.0
        },
        max_margin_overhang_mm,
        tilt_deg: best.axis.dot(initial).clamp(-1.0, 1.0).acos().to_degrees(),
        per_abutment,
    })
}

fn search(
    mesh: &TriMesh,
    region: &[u32],
    margin: Option<&[DVec3]>,
    initial: Option<DVec3>,
    max_tilt_deg: f64,
    params: &UndercutParams,
) -> Result<AxisResult, DesignError> {
    params.validate()?;
    if !max_tilt_deg.is_finite() || !(0.0..=90.0).contains(&max_tilt_deg) {
        return Err(DesignError::InvalidParameter(
            "max_tilt_deg must be in [0, 90]",
        ));
    }
    let mut prep = Region::new(mesh, region)?;
    prep.min_undercut_depth = params.min_undercut_depth;
    let average = average_normal(mesh, region);
    let initial = unit_axis(initial.or(average).ok_or(DesignError::InvalidAxis)?)?;
    let all = samples(&prep.mesh);
    let sampled = stratified(&all, 2048);
    let area_tolerance = all.iter().map(|s| s.area).sum::<f64>() * 1e-10;
    let limit = max_tilt_deg.to_radians();
    let frame = Frame::new(DVec3::ZERO, initial);
    let mut directions = vec![initial];
    if let Some(normal) = average.filter(|n| n.dot(initial) >= limit.cos()) {
        directions.push(normal);
    }
    if limit > 0.0 {
        for i in 1..=96 {
            let angle = (1.0 - (1.0 - limit.cos()) * i as f64 / 96.0).acos();
            directions.push(direction(frame, angle, i as f64 * 2.399_963_229_728_653));
        }
    }
    let choose_batch = |directions: &[DVec3]| {
        if let Some(margin) = margin {
            choose_margin(&prep, &sampled, directions, initial, area_tolerance, margin)
        } else {
            Ok(choose(&prep, &sampled, directions, initial, area_tolerance))
        }
    };
    let mut best = choose_batch(&directions)?;
    let mut step = limit / 5.0;
    for _ in 0..5 {
        if step == 0.0 {
            break;
        }
        let frame = Frame::new(DVec3::ZERO, best.axis);
        let mut directions = vec![best.axis];
        for radius in [0.5, 1.0] {
            for i in 0..16 {
                let d = direction(frame, step * radius, TAU * i as f64 / 16.0);
                if d.dot(initial) >= limit.cos() - 1e-14 {
                    directions.push(d);
                }
            }
        }
        best = choose_batch(&directions)?;
        step *= 0.35;
    }
    let mut result = evaluate(&prep, &all, best.axis, initial);
    result.margin_overhang = best.margin_overhang;
    Ok(result)
}

fn choose_margin(
    prep: &Region,
    samples: &[Sample],
    directions: &[DVec3],
    initial: DVec3,
    tolerance: f64,
    margin: &[DVec3],
) -> Result<AxisResult, DesignError> {
    let measured: Vec<_> = directions
        .par_iter()
        .filter_map(|&axis| {
            crate::margin_overhang::measure(prep, margin, axis)
                .ok()
                .map(|m| (axis, m))
        })
        .collect();
    let minimum = measured
        .iter()
        .map(|(_, m)| m.depth)
        .fold(f64::INFINITY, f64::min);
    // Only tied seating candidates need the substantially more expensive ray casts.
    measured
        .par_iter()
        .filter(|(_, m)| m.depth <= minimum + prep.tolerance)
        .map(|&(axis, m)| {
            let mut result = evaluate(prep, samples, axis, initial);
            result.margin_overhang = Some(m);
            result
        })
        .collect::<Vec<_>>()
        .into_iter()
        .reduce(|a, b| prefer(a, b, tolerance))
        .ok_or(DesignError::InvalidMargin)
}

#[derive(Clone, Copy)]
struct Sample {
    point: DVec3,
    normal: DVec3,
    area: f64,
}

fn samples(mesh: &TriMesh) -> Vec<Sample> {
    (0..mesh.triangles.len())
        .map(|i| {
            let [a, b, c] = mesh.triangle(i);
            let cross = mesh.triangle_cross(i);
            Sample {
                point: a + ((b - a) + (c - a)) / 3.0,
                normal: cross.normalize(),
                area: cross.length() * 0.5,
            }
        })
        .collect()
}

fn stratified(all: &[Sample], count: usize) -> Vec<Sample> {
    if all.len() <= count {
        return all.to_vec();
    }
    let weight = all.iter().map(|s| s.area).sum::<f64>() / count as f64;
    let mut result: Vec<Sample> = Vec::with_capacity(count);
    let (mut index, mut accumulated) = (0, all[0].area);
    for i in 0..count {
        let target = (i as f64 + 0.5) * weight;
        while accumulated < target && index + 1 < all.len() {
            index += 1;
            accumulated += all[index].area;
        }
        result.push(Sample {
            area: weight,
            ..all[index]
        });
    }
    result
}

fn direction(frame: Frame, angle: f64, azimuth: f64) -> DVec3 {
    (frame.w * angle.cos() + (frame.u * azimuth.cos() + frame.v * azimuth.sin()) * angle.sin())
        .normalize()
}

fn evaluate(prep: &Region, samples: &[Sample], axis: DVec3, initial: DVec3) -> AxisResult {
    let mut result = draft_metrics(samples, axis, initial);
    result.undercut_area = samples
        .par_iter()
        .map(|s| {
            if prep.is_undercut(s.point, axis, s.normal) {
                s.area
            } else {
                0.0
            }
        })
        .collect::<Vec<_>>()
        .into_iter()
        .sum::<f64>()
        .max(0.0);
    result
}

fn draft_metrics(samples: &[Sample], axis: DVec3, initial: DVec3) -> AxisResult {
    let mut walls = Vec::with_capacity(samples.len());
    for s in samples {
        let cosine = s.normal.dot(axis).clamp(-1.0, 1.0);
        if cosine.abs() <= 3.0_f64.sqrt() / 2.0 {
            walls.push((cosine, s.area));
        }
    }
    walls.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let target = walls.iter().map(|s| s.1).sum::<f64>() * 0.05;
    let mut accumulated = 0.0;
    let mut draft = 0.0;
    for (cosine, weight) in walls {
        accumulated += weight;
        if accumulated >= target {
            draft = cosine.asin().to_degrees();
            break;
        }
    }
    AxisResult {
        margin_overhang: None,
        axis,
        undercut_area: 0.0,
        tilt_deg: axis.dot(initial).clamp(-1.0, 1.0).acos().to_degrees(),
        min_draft_deg: if draft == 0.0 { 0.0 } else { draft },
    }
}

fn choose(
    prep: &Region,
    samples: &[Sample],
    directions: &[DVec3],
    initial: DVec3,
    tolerance: f64,
) -> AxisResult {
    let metrics: Vec<_> = directions
        .par_iter()
        .map(|&d| draft_metrics(samples, d, initial))
        .collect();
    let best_draft = metrics
        .iter()
        .copied()
        .reduce(|a, b| prefer(a, b, tolerance))
        .unwrap();
    let baseline = evaluate(prep, samples, best_draft.axis, initial);
    if baseline.undercut_area == 0.0 {
        return baseline;
    }
    // Early rejection is valid because occluded area is a sum of positive weights.
    // Indexed collection plus serial selection keeps approximate ties deterministic.
    metrics
        .par_iter()
        .map(|&metric| {
            if metric.axis == baseline.axis {
                return baseline;
            }
            let mut result = metric;
            for sample in samples {
                if prep.is_undercut(sample.point, metric.axis, sample.normal) {
                    result.undercut_area += sample.area;
                    if result.undercut_area > baseline.undercut_area + tolerance {
                        break;
                    }
                }
            }
            result
        })
        .collect::<Vec<_>>()
        .into_iter()
        .fold(baseline, |best, next| prefer(best, next, tolerance))
}

fn prefer(best: AxisResult, next: AxisResult, tolerance: f64) -> AxisResult {
    if next.undercut_area < best.undercut_area - tolerance
        || ((next.undercut_area - best.undercut_area).abs() <= tolerance
            && (next.min_draft_deg > best.min_draft_deg + 1e-8
                || ((next.min_draft_deg - best.min_draft_deg).abs() <= 1e-8
                    && next.tilt_deg < best.tilt_deg)))
    {
        next
    } else {
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StumpParams, prepared_stump};
    use glam::DQuat;

    #[test]
    fn tapered_stump_is_reachable_and_draft_centred() {
        let die = prepared_stump(&StumpParams::default()).unwrap();
        let map = undercut_map(&die.mesh, &die.region, DVec3::Z).unwrap();
        assert_eq!(map.undercut_area, 0.0);
        assert!(map.horizontal_depths.iter().all(|&d| d == 0.0));
        assert!(
            average_normal(&die.mesh, &die.region)
                .unwrap()
                .distance(DVec3::Z)
                < 1e-12
        );
        let result = best_insertion_axis(&die.mesh, &die.region, None, 20.0).unwrap();
        assert!(result.axis.distance(DVec3::Z) < 0.01);
        assert_eq!(result.undercut_area, 0.0);
        assert!((result.min_draft_deg - 6.0).abs() < 0.01);
    }

    #[test]
    fn tilted_stump_search_finds_its_axis() {
        let die = prepared_stump(&StumpParams {
            tilt_deg: 15.0,
            ..Default::default()
        })
        .unwrap();
        assert!(
            undercut_map(&die.mesh, &die.region, DVec3::Z)
                .unwrap()
                .undercut_area
                > 0.0
        );
        let result = best_insertion_axis(&die.mesh, &die.region, Some(DVec3::Z), 30.0).unwrap();
        let error = result
            .axis
            .dot(die.axis)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        eprintln!(
            "tilted stump: axis error {error:.6} deg, draft {:.6} deg",
            result.min_draft_deg
        );
        assert!(error < 2.0, "{result:?}, error={error}");
        assert_eq!(result.undercut_area, 0.0);
        assert!((result.tilt_deg - 15.0).abs() < 2.0);
    }

    #[test]
    fn divergent_stump_is_undercut_with_analytic_base_depth() {
        let params = StumpParams {
            top_radius: 3.5,
            top_chamfer: 0.01,
            ..Default::default()
        };
        let die = prepared_stump(&params).unwrap();
        for angle in [0.0_f64, 2.5, 5.0, 7.5, 10.0] {
            for azimuth in 0..8 {
                let axis = DQuat::from_rotation_z(azimuth as f64 * TAU / 8.0)
                    * DQuat::from_rotation_x(angle.to_radians())
                    * DVec3::Z;
                assert!(
                    undercut_map(&die.mesh, &die.region, axis)
                        .unwrap()
                        .undercut_area
                        > 0.0
                );
            }
        }
        let map = undercut_map(&die.mesh, &die.region, DVec3::Z).unwrap();
        for p in &die.margin {
            let i = map
                .vertices
                .iter()
                .position(|&i| die.mesh.positions[i as usize] == *p)
                .unwrap();
            assert!(
                (map.horizontal_depths[i] - (params.top_radius - params.base_radius)).abs() < 0.01,
                "{}",
                map.horizontal_depths[i]
            );
        }
        assert!(
            best_insertion_axis(&die.mesh, &die.region, None, 10.0)
                .unwrap()
                .undercut_area
                > 0.0
        );
    }

    #[test]
    fn nonunit_axes_and_degenerate_open_regions() {
        let die = prepared_stump(&StumpParams::default()).unwrap();
        let a = undercut_map(&die.mesh, &die.region, DVec3::Z).unwrap();
        let b = undercut_map(&die.mesh, &die.region, DVec3::Z * 7.0).unwrap();
        assert_eq!(a.horizontal_depths, b.horizontal_depths);
        assert!(matches!(
            undercut_map(&die.mesh, &[], DVec3::Z),
            Err(DesignError::EmptyRegion)
        ));
        assert!(matches!(
            undercut_map(&die.mesh, &die.region, DVec3::ZERO),
            Err(DesignError::InvalidAxis)
        ));
        let mesh = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::X],
            vec![[0, 1, 2], [0, 1, 3]],
        );
        assert!(average_normal(&mesh, &[1]).is_none());
        assert!(matches!(
            undercut_map(&mesh, &[1], DVec3::Z),
            Err(DesignError::DegenerateRegion)
        ));
        let map = undercut_map(&mesh, &[0, 1, 0], DVec3::Z).unwrap();
        assert_eq!(map.vertices, vec![0, 1, 2, 3]);
        assert_eq!(map.undercut_area, 0.0);
        assert_eq!(average_normal(&mesh, &[0, 0, 1]), Some(DVec3::Z));
        assert!(matches!(
            best_insertion_axis(&mesh, &[0], None, 91.0),
            Err(DesignError::InvalidParameter(_))
        ));
        let result = best_insertion_axis(&mesh, &[0], Some(DVec3::Z * 2.0), 0.0).unwrap();
        assert_eq!(result.axis, DVec3::Z);
        assert_eq!(result.min_draft_deg, 0.0);
    }

    #[test]
    fn straight_walls_do_not_count_as_undercuts() {
        let die = prepared_stump(&StumpParams {
            top_radius: 3.0,
            tilt_deg: 15.0,
            ..Default::default()
        })
        .unwrap();
        let map = undercut_map(&die.mesh, &die.region, die.axis).unwrap();
        assert_eq!(map.undercut_area, 0.0);
        assert!(map.horizontal_depths.iter().all(|&d| d == 0.0));
    }

    #[test]
    fn only_region_faces_occlude_and_area_counts_once() {
        let mesh = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::X,
                DVec3::new(1.0, 1.0, 0.0),
                DVec3::Y,
                DVec3::new(-1.0, -1.0, 2.0),
                DVec3::new(2.0, -1.0, 2.0),
                DVec3::new(2.0, 2.0, 2.0),
                DVec3::new(-1.0, 2.0, 2.0),
            ],
            vec![[0, 1, 2], [0, 2, 3], [4, 5, 6], [4, 6, 7]],
        );
        let exposed = undercut_map(&mesh, &[0, 1], DVec3::Z).unwrap();
        assert_eq!(exposed.undercut_area, 0.0);
        assert!(exposed.horizontal_depths.iter().all(|&d| d == 0.0));
        let blocked = undercut_map(&mesh, &[0, 1, 2, 3, 0], DVec3::Z * 5.0).unwrap();
        assert_eq!(blocked.undercut_area, 1.0);
        for &depth in &blocked.horizontal_depths[..4] {
            assert!((depth - 1.0).abs() < 1e-12);
        }
        assert!(blocked.horizontal_depths[4..].iter().all(|&d| d == 0.0));
        assert!(average_normal(&TriMesh::default(), &[]).is_none());
        assert!(matches!(
            undercut_map(&TriMesh::default(), &[], DVec3::Z),
            Err(DesignError::EmptyRegion)
        ));
    }

    #[test]
    fn pruned_selection_matches_exhaustive_area_then_draft_ranking() {
        for top_radius in [2.6, 3.5] {
            let die = prepared_stump(&StumpParams {
                top_radius,
                segments: 96,
                wall_steps: 2,
                ..Default::default()
            })
            .unwrap();
            let prep = Region::new(&die.mesh, &die.region).unwrap();
            let samples = samples(&prep.mesh);
            let directions: Vec<_> = [-12.0_f64, -5.0, 0.0, 3.0, 15.0]
                .iter()
                .map(|a| DQuat::from_rotation_x(a.to_radians()) * DVec3::Z)
                .collect();
            let tolerance = samples.iter().map(|s| s.area).sum::<f64>() * 1e-10;
            let brute = directions
                .iter()
                .map(|&d| evaluate(&prep, &samples, d, DVec3::Z))
                .reduce(|a, b| prefer(a, b, tolerance))
                .unwrap();
            let pruned = choose(&prep, &samples, &directions, DVec3::Z, tolerance);
            assert_eq!(brute.axis, pruned.axis);
            assert!((brute.undercut_area - pruned.undercut_area).abs() < tolerance);
            assert_eq!(brute.min_draft_deg, pruned.min_draft_deg);
        }
    }

    #[test]
    fn horizontal_threshold_is_configurable_and_validated() {
        let die = prepared_stump(&StumpParams {
            top_radius: 3.05,
            ..Default::default()
        })
        .unwrap();
        let sensitive = UndercutParams {
            min_undercut_depth: 0.0,
        };
        let insensitive = UndercutParams {
            min_undercut_depth: 0.06,
        };
        let a = undercut_map_with_params(&die.mesh, &die.region, die.axis, &sensitive).unwrap();
        let b = undercut_map_with_params(&die.mesh, &die.region, die.axis, &insensitive).unwrap();
        assert!(a.undercut_area > 0.0);
        assert_eq!(b.undercut_area, 0.0);
        assert_eq!(a.horizontal_depths, b.horizontal_depths);
        assert_eq!(
            best_insertion_axis_with_params(
                &die.mesh,
                &die.region,
                Some(die.axis),
                0.0,
                &insensitive
            )
            .unwrap()
            .undercut_area,
            0.0
        );
        for depth in [-0.01, f64::NAN, 1.01] {
            assert!(
                undercut_map_with_params(
                    &die.mesh,
                    &die.region,
                    die.axis,
                    &UndercutParams {
                        min_undercut_depth: depth
                    }
                )
                .is_err()
            );
        }
    }

    #[test]
    fn parallel_metrics_are_bit_deterministic() {
        let die = prepared_stump(&StumpParams {
            segments: 96,
            wall_steps: 1,
            top_radius: 3.1,
            ..Default::default()
        })
        .unwrap();
        let run = |threads| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap()
                .install(|| {
                    let map = undercut_map(&die.mesh, &die.region, die.axis).unwrap();
                    let best =
                        best_insertion_axis(&die.mesh, &die.region, Some(die.axis), 5.0).unwrap();
                    (
                        map.undercut_area.to_bits(),
                        best.axis.to_array().map(f64::to_bits),
                        best.undercut_area.to_bits(),
                        best.min_draft_deg.to_bits(),
                    )
                })
        };
        let reference = run(1);
        for threads in [3, 4] {
            assert_eq!(reference, run(threads));
        }
        let normal = unit_axis(DVec3::new(-0.0, 0.0, 1.0)).unwrap();
        assert_eq!(normal.x.to_bits(), 0.0_f64.to_bits());
        assert_eq!(normal.y.to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn common_bridge_axis_compromises_between_two_tilted_abutments() {
        // Two abutments 16 mm apart, tilted +8° and -8° in the XZ plane with 10° wall taper,
        // so +Z (the bisector) has zero undercut on both while either individual axis undercuts
        // the opposite abutment.
        let left = prepared_stump(&StumpParams {
            base_radius: 3.0,
            top_radius: 2.1, // ~10° taper over 5 mm height
            height: 5.0,
            tilt_deg: 8.0,
            ..Default::default()
        })
        .unwrap();
        let right = prepared_stump(&StumpParams {
            base_radius: 3.0,
            top_radius: 2.1,
            height: 5.0,
            tilt_deg: -8.0,
            ..Default::default()
        })
        .unwrap();
        let shift = DVec3::new(16.0, 0.0, 0.0);
        let mut positions = left.mesh.positions.clone();
        let v_off = positions.len() as u32;
        let t_off = left.mesh.triangles.len() as u32;
        positions.extend(right.mesh.positions.iter().map(|&p| p + shift));
        let mut triangles = left.mesh.triangles.clone();
        triangles.extend(
            right
                .mesh
                .triangles
                .iter()
                .map(|&[a, b, c]| [a + v_off, b + v_off, c + v_off]),
        );
        let combined = TriMesh::new(positions, triangles);
        let right_region: Vec<u32> = right.region.iter().map(|&t| t + t_off).collect();
        let right_margin: Vec<DVec3> = right.margin.iter().map(|&p| p + shift).collect();

        let abutments = [
            AbutmentRef {
                region: &left.region,
                margin: Some(&left.margin),
            },
            AbutmentRef {
                region: &right_region,
                margin: Some(&right_margin),
            },
        ];
        let res = best_common_insertion_axis(&combined, &abutments, None, 30.0).unwrap();
        assert_eq!(res.per_abutment.len(), 2);
        assert!(
            res.total_undercut_area < 1e-6,
            "expected zero total undercut, got {}",
            res.total_undercut_area
        );
        assert!(
            res.axis.angle_between(DVec3::Z).to_degrees() < 2.0,
            "expected near-bisector +Z, got {}",
            res.axis
        );
        assert!(res.max_margin_overhang_mm.unwrap() < 1e-6);

        // Degenerate inputs are rejected cleanly.
        assert!(matches!(
            best_common_insertion_axis(&combined, &[], None, 30.0),
            Err(DesignError::EmptyRegion)
        ));
        assert!(matches!(
            best_common_insertion_axis(&combined, &abutments, Some(DVec3::NAN), 30.0),
            Err(DesignError::InvalidAxis)
        ));
        assert!(matches!(
            best_common_insertion_axis(&combined, &abutments, None, 95.0),
            Err(DesignError::InvalidParameter(_))
        ));
    }

    #[test]
    #[ignore]
    fn perf_axis_50k() {
        let die = prepared_stump(&StumpParams {
            segments: 256,
            wall_steps: 96,
            tilt_deg: 15.0,
            ..Default::default()
        })
        .unwrap();
        let start = std::time::Instant::now();
        let result = best_insertion_axis(&die.mesh, &die.region, Some(DVec3::Z), 30.0).unwrap();
        eprintln!("axis {} triangles: {:?}", die.region.len(), start.elapsed());
        assert_eq!(result.undercut_area, 0.0);
        assert!(result.axis.dot(die.axis).acos().to_degrees() < 2.0);
        assert!(start.elapsed().as_secs_f64() < 0.5);
    }
}
