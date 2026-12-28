//! Pre-export quality checks for restorations.
//!
//! Pure geometric checks in `f64` (millimetres and mm²) run before exporting a restoration:
//! watertightness, single connected component, self-intersections, minimum wall thickness by
//! inward ray-casting, bridge connector area (when provided), and margin fit against the case
//! margin.

use std::collections::HashMap;

use dentcraft_mesh::{Aabb, Bvh, TriMesh};
use glam::DVec3;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::Crown;

/// Default material minimum wall thickness in millimetres (monolithic zirconia).
pub const DEFAULT_MIN_THICKNESS_MM: f64 = 0.5;
/// Default material minimum connector cross-section in mm² (monolithic zirconia).
pub const DEFAULT_MIN_CONNECTOR_AREA_MM2: f64 = 9.0;
/// Target maximum margin fit deviation in millimetres (50 µm).
pub const MARGIN_FIT_PASS_MM: f64 = 0.05;
/// Margin gap above which margin fit fails, in millimetres: equal to the pass target (50 µm),
/// so any open margin beyond it is a failure, not a warning.
pub const MARGIN_FIT_FAIL_MM: f64 = MARGIN_FIT_PASS_MM;
/// Cervical thickness ramp distance from the margin line, matching `CrownParams::thickness_ramp`.
pub const CERVICAL_RAMP_MM: f64 = 1.0;

/// Without an inner surface, a ray that leaves the solid within this distance (1 µm) has met a face
/// next to its own, at a sliver or a sharp edge, not an opposite wall.
const MIN_RAY_MM: f64 = 1e-3;

/// Pass / warn / fail / block outcome of one quality check.
///
/// `Fail` can be overridden by the user ("Export anyway"); `Block` cannot: export is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    /// Below a hard limit (e.g. the material's thickness floor): export is not allowed.
    Block,
}

impl CheckStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::Warn => "Warn",
            Self::Fail => "Fail",
            Self::Block => "Block",
        }
    }
}

/// Which quality check produced a [`QualityCheck`] entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    Watertight,
    SingleComponent,
    SelfIntersections,
    MinThickness,
    ConnectorArea,
    MarginFit,
}

impl CheckKind {
    /// The snake_case key this check has in saved files (the same as its serde name).
    pub fn key(self) -> &'static str {
        match self {
            Self::Watertight => "watertight",
            Self::SingleComponent => "single_component",
            Self::SelfIntersections => "self_intersections",
            Self::MinThickness => "min_thickness",
            Self::ConnectorArea => "connector_area",
            Self::MarginFit => "margin_fit",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Watertight => "Watertight",
            Self::SingleComponent => "Single component",
            Self::SelfIntersections => "Self-intersections",
            Self::MinThickness => "Min thickness",
            Self::ConnectorArea => "Connector area",
            Self::MarginFit => "Margin fit",
        }
    }
}

/// Result of one pre-export quality check.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QualityCheck {
    pub kind: CheckKind,
    pub status: CheckStatus,
    pub measured: f64,
    pub limit: f64,
    pub unit: String,
    pub detail: String,
}

/// Complete pre-export quality report for one restoration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QualityReport {
    pub checks: Vec<QualityCheck>,
}

impl QualityReport {
    /// Worst status across all checks (`Pass` when empty).
    pub fn status(&self) -> CheckStatus {
        self.checks
            .iter()
            .map(|c| c.status)
            .max()
            .unwrap_or(CheckStatus::Pass)
    }

    /// Whether any check failed or blocked.
    pub fn has_failures(&self) -> bool {
        self.status() >= CheckStatus::Fail
    }

    /// Whether any check blocks export outright (no override allowed).
    pub fn is_blocked(&self) -> bool {
        self.status() == CheckStatus::Block
    }

    pub fn has_warnings(&self) -> bool {
        self.checks.iter().any(|c| c.status == CheckStatus::Warn)
    }

    pub fn count(&self, status: CheckStatus) -> usize {
        self.checks.iter().filter(|c| c.status == status).count()
    }

    pub fn check(&self, kind: CheckKind) -> Option<&QualityCheck> {
        self.checks.iter().find(|c| c.kind == kind)
    }

    /// Short one-line summary, e.g. `"All 5 checks passed"` or `"1 failed, 1 warn (5 checks)"`.
    pub fn summary_line(&self) -> String {
        let blocked = self.count(CheckStatus::Block);
        let fails = self.count(CheckStatus::Fail);
        let warns = self.count(CheckStatus::Warn);
        let total = self.checks.len();
        if blocked > 0 {
            format!("{blocked} blocked, {fails} failed, {warns} warn ({total} checks)")
        } else if fails == 0 && warns == 0 {
            format!("All {total} checks passed")
        } else if fails > 0 && warns > 0 {
            format!("{fails} failed, {warns} warn ({total} checks)")
        } else if fails > 0 {
            format!("{fails} failed ({total} checks)")
        } else {
            format!("{warns} warn ({total} checks)")
        }
    }
}

/// Limits and optional restoration context for [`check_restoration`].
#[derive(Clone, Debug)]
pub struct QualityInput<'a> {
    /// Material minimum wall thickness in millimetres.
    pub min_thickness_mm: f64,
    /// Hard thickness floor in millimetres (see `Material::min_thickness_floor`): a measured
    /// minimum below it blocks export with no override. `None` for materials without one.
    pub min_thickness_floor_mm: Option<f64>,
    /// Material minimum connector cross-section area in mm².
    pub min_connector_area_mm2: f64,
    /// Margin fit target threshold in millimetres (above this warns).
    pub margin_fit_pass_mm: f64,
    /// Margin fit failure threshold in millimetres (above this fails).
    pub margin_fit_fail_mm: f64,
    /// Distance from the margin line over which the crown intentionally tapers to its ledge.
    pub cervical_ramp_mm: f64,
    /// Optional intaglio surface. When provided, inward rays from outer surface samples are cast
    /// directly against this surface.
    pub inner_surface: Option<&'a TriMesh>,
    /// Optional restoration margin vertices (e.g. from [`crown_margin_points`]).
    pub restoration_margin: Option<&'a [DVec3]>,
    /// Optional case margin line to measure margin fit against.
    pub case_margin: Option<&'a [DVec3]>,
    /// Measured bridge connector cross-section areas in mm², when provided by bridge code.
    pub connector_areas_mm2: &'a [f64],
}

impl Default for QualityInput<'_> {
    fn default() -> Self {
        Self {
            min_thickness_mm: DEFAULT_MIN_THICKNESS_MM,
            min_thickness_floor_mm: None,
            min_connector_area_mm2: DEFAULT_MIN_CONNECTOR_AREA_MM2,
            margin_fit_pass_mm: MARGIN_FIT_PASS_MM,
            margin_fit_fail_mm: MARGIN_FIT_FAIL_MM,
            cervical_ramp_mm: CERVICAL_RAMP_MM,
            inner_surface: None,
            restoration_margin: None,
            case_margin: None,
            connector_areas_mm2: &[],
        }
    }
}

/// Extracts the 3D margin points of `crown` from its stored margin vertex indices.
pub fn crown_margin_points(crown: &Crown) -> Vec<DVec3> {
    crown
        .margin_vertices
        .iter()
        .filter_map(|&v| crown.mesh.positions.get(v as usize).copied())
        .filter(|p| p.is_finite())
        .collect()
}

/// Runs all applicable pre-export quality checks on `mesh`.
pub fn check_restoration(mesh: &TriMesh, input: &QualityInput<'_>) -> QualityReport {
    let bvh = if mesh_indices_valid(mesh) {
        Bvh::build(mesh)
    } else {
        Bvh::default()
    };
    let mut checks = Vec::with_capacity(6);
    checks.push(check_watertight(mesh));
    checks.push(check_single_component(mesh));
    checks.push(check_self_intersections(mesh, &bvh));
    let thickness_margin = input
        .case_margin
        .filter(|m| !m.is_empty())
        .or(input.restoration_margin);
    checks.push(check_min_thickness(
        mesh,
        &bvh,
        input.inner_surface,
        thickness_margin,
        input.min_thickness_mm,
        input.min_thickness_floor_mm,
        input.cervical_ramp_mm,
    ));
    if !input.connector_areas_mm2.is_empty() {
        checks.push(check_connector_area(
            input.connector_areas_mm2,
            input.min_connector_area_mm2,
        ));
    }
    if let Some(case_margin) = input.case_margin.filter(|m| !m.is_empty()) {
        checks.push(check_margin_fit(
            mesh,
            &bvh,
            input.restoration_margin,
            case_margin,
            input.margin_fit_pass_mm,
            input.margin_fit_fail_mm,
        ));
    }
    QualityReport { checks }
}

/// Checks that `mesh` is non-empty, closed (no open or non-manifold edges), consistently
/// oriented and has positive enclosed volume.
pub fn check_watertight(mesh: &TriMesh) -> QualityCheck {
    if mesh.is_empty() {
        return QualityCheck {
            kind: CheckKind::Watertight,
            status: CheckStatus::Fail,
            measured: 0.0,
            limit: 0.0,
            unit: "edges".into(),
            detail: "empty mesh".into(),
        };
    }
    if !mesh_indices_valid(mesh) {
        return QualityCheck {
            kind: CheckKind::Watertight,
            status: CheckStatus::Fail,
            measured: 0.0,
            limit: 0.0,
            unit: "edges".into(),
            detail: "invalid mesh geometry".into(),
        };
    }
    let edges = mesh.edge_map();
    if edges.is_empty() {
        return QualityCheck {
            kind: CheckKind::Watertight,
            status: CheckStatus::Fail,
            measured: 0.0,
            limit: 0.0,
            unit: "edges".into(),
            detail: "no valid surface triangles".into(),
        };
    }
    let open = edges.values().filter(|t| t.len() == 1).count();
    let non_manifold = edges.values().filter(|t| t.len() > 2).count();
    let bad = open + non_manifold;
    if bad > 0 {
        let detail = if open > 0 && non_manifold > 0 {
            format!("{open} open, {non_manifold} non-manifold edges (limit 0)")
        } else if open > 0 {
            let s = if open == 1 { "" } else { "s" };
            format!("{open} open edge{s} (limit 0)")
        } else {
            let s = if non_manifold == 1 { "" } else { "s" };
            format!("{non_manifold} non-manifold edge{s} (limit 0)")
        };
        return QualityCheck {
            kind: CheckKind::Watertight,
            status: CheckStatus::Fail,
            measured: bad as f64,
            limit: 0.0,
            unit: "edges".into(),
            detail,
        };
    }
    if !mesh.is_consistently_oriented() {
        return QualityCheck {
            kind: CheckKind::Watertight,
            status: CheckStatus::Fail,
            measured: 0.0,
            limit: 0.0,
            unit: "edges".into(),
            detail: "inconsistent triangle orientation".into(),
        };
    }
    let volume = mesh.signed_volume();
    if !volume.is_finite() || volume <= 0.0 {
        return QualityCheck {
            kind: CheckKind::Watertight,
            status: CheckStatus::Fail,
            measured: 0.0,
            limit: 0.0,
            unit: "edges".into(),
            detail: "inverted orientation (non-positive volume)".into(),
        };
    }
    QualityCheck {
        kind: CheckKind::Watertight,
        status: CheckStatus::Pass,
        measured: 0.0,
        limit: 0.0,
        unit: "edges".into(),
        detail: "closed (0 open edges)".into(),
    }
}

/// Checks that `mesh` consists of a single connected component.
pub fn check_single_component(mesh: &TriMesh) -> QualityCheck {
    let count = mesh.connected_components().len();
    let status = if count == 1 {
        CheckStatus::Pass
    } else {
        CheckStatus::Fail
    };
    let noun = if count == 1 {
        "component"
    } else {
        "components"
    };
    QualityCheck {
        kind: CheckKind::SingleComponent,
        status,
        measured: count as f64,
        limit: 1.0,
        unit: "components".into(),
        detail: format!("{count} {noun} (limit 1)"),
    }
}

/// Checks that `mesh` has no self-intersecting triangle pairs.
pub fn check_self_intersections(mesh: &TriMesh, bvh: &Bvh) -> QualityCheck {
    let count = bvh.self_intersecting_pairs(mesh).len();
    let status = if count == 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::Fail
    };
    let noun = if count == 1 { "pair" } else { "pairs" };
    QualityCheck {
        kind: CheckKind::SelfIntersections,
        status,
        measured: count as f64,
        limit: 0.0,
        unit: "pairs".into(),
        detail: format!("{count} intersecting {noun} (limit 0)"),
    }
}

/// Samples points on the outer surface of `mesh` (interior points, vertices and edge midpoints of
/// each face) and measures the wall there as the smaller of a ray cast inward along the face normal
/// and the closest-point distance to the inner surface, checking the minimum thickness against
/// `min_thickness_mm`. A measured minimum below `floor_mm` is [`CheckStatus::Block`].
///
/// With an `inner_surface`, the faces of `mesh` that are its triangles (same corners, same winding)
/// are the intaglio and are not measured. Contact with the intaglio counts as a zero wall except
/// along the intaglio's own open edge, where the crown closes by design.
///
/// Without a usable `inner_surface` the intaglio cannot be told from the outer wall, so every face is
/// measured, by the ray to the opposite wall alone (on an incline that overstates the wall), and the
/// worst status is an overridable [`CheckStatus::Fail`] that names the missing inner surface, never
/// a block.
///
/// Cervical band: within `cervical_ramp_mm` of the margin the crown intentionally tapers to its
/// ledge (`ledge + (full - ledge) * smoothstep(d / ramp)`, see `CrownParams`), so a sample there
/// must reach `limit * smoothstep(d / ramp)` and the floor scales the same way, where `d` is the
/// smaller of the outer point's and the hit point's distance to the margin. The rim itself
/// (`d = 0`) therefore never fails, but a genuinely thin wall inside the band still does.
///
/// Without a usable `margin` the tapered rim cannot be told from a thin wall, so every sample counts
/// at the full limit and the worst status is an overridable [`CheckStatus::Fail`] that names the
/// missing margin line, never a block.
pub fn check_min_thickness(
    mesh: &TriMesh,
    mesh_bvh: &Bvh,
    inner_surface: Option<&TriMesh>,
    margin: Option<&[DVec3]>,
    min_thickness_mm: f64,
    floor_mm: Option<f64>,
    cervical_ramp_mm: f64,
) -> QualityCheck {
    let limit = if min_thickness_mm.is_finite() {
        min_thickness_mm.max(0.0)
    } else {
        DEFAULT_MIN_THICKNESS_MM
    };
    if mesh.is_empty() || !mesh_indices_valid(mesh) {
        return QualityCheck {
            kind: CheckKind::MinThickness,
            status: CheckStatus::Fail,
            measured: 0.0,
            limit,
            unit: "mm".into(),
            detail: format!("empty or invalid mesh (min {limit:.2} mm)"),
        };
    }

    let inner = inner_surface.filter(|m| !m.is_empty() && mesh_indices_valid(m));
    let inner_bvh = inner.map(Bvh::build);
    let inner_rim = inner.map(open_edges).unwrap_or_default();
    let ramp = if cervical_ramp_mm.is_finite() {
        cervical_ramp_mm.max(0.0)
    } else {
        0.0
    };
    let margin_line = margin.filter(|m| m.len() >= 2 && m.iter().all(|p| p.is_finite()));
    let margin_distance = |p: DVec3| match margin_line {
        Some(line) if ramp > 0.0 => polyline_distance(p, line),
        _ => f64::INFINITY,
    };
    // Fraction of the full requirement at a point: smoothstep over the cervical band, 1 outside.
    let band_factor = |d: f64| {
        if d >= ramp {
            1.0
        } else {
            let t = (d / ramp).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
    };

    let diag = mesh.bounds().map_or(1.0, |b| b.diagonal()).max(1e-6);
    let eps = (diag * 1e-6).clamp(1e-7, 1e-4);
    let max_travel = diag * 2.0;

    let worst = (0..mesh.triangles.len())
        .into_par_iter()
        .map(|f| {
            let tri = mesh.triangles[f];
            if tri[0] == tri[1] || tri[1] == tri[2] || tri[0] == tri[2] {
                return WallSample::none();
            }
            let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
            let cross = (b - a).cross(c - a);
            let len = cross.length();
            if !len.is_finite() || len < 1e-12 {
                return WallSample::none();
            }
            let normal = cross / len;
            let centroid = (a + b + c) / 3.0;

            // The restoration's own intaglio faces are not outer wall. They are recognised by their
            // corners, not by the closest inner face: where the intaglio folds, that is another one.
            if let (Some(inner_mesh), Some(ibvh)) = (inner, &inner_bvh)
                && contains_triangle(inner_mesh, ibvh, [a, b, c])
            {
                return WallSample::none();
            }

            // Vertices and edge midpoints as well as interior points: a thin spot at a corner of
            // a coarse triangle is otherwise never sampled.
            let samples = [
                centroid,
                a * 0.6 + b * 0.2 + c * 0.2,
                a * 0.2 + b * 0.6 + c * 0.2,
                a * 0.2 + b * 0.2 + c * 0.6,
                a,
                b,
                c,
                (a + b) * 0.5,
                (b + c) * 0.5,
                (c + a) * 0.5,
            ];
            let mut local = WallSample::none();
            for p in samples {
                let d_p = margin_distance(p);
                // The ray along the face normal overstates the wall on an incline, so with an inner
                // surface the true 3D distance to its closest point is measured too.
                let (ray, closest) = if let (Some(inner_mesh), Some(ibvh)) = (inner, &inner_bvh) {
                    (
                        ibvh.raycast(inner_mesh, p - normal * eps, -normal)
                            .map(|h| (eps + h.t, h.point)),
                        ibvh.closest_point(inner_mesh, p)
                            .map(|cp| (cp.distance, cp.point)),
                    )
                } else {
                    (
                        raycast_opposite_wall(mesh, mesh_bvh, f, p, normal, eps, max_travel),
                        None,
                    )
                };
                for (thickness, hit_point) in [ray, closest].into_iter().flatten() {
                    if !thickness.is_finite() {
                        continue;
                    }
                    // The crown closes on the intaglio's open edge: that contact is not a wall.
                    if thickness <= eps
                        && inner_rim
                            .iter()
                            .any(|&[a, b]| segment_distance(p, a, b) <= eps)
                    {
                        continue;
                    }
                    let d = d_p.min(margin_distance(hit_point));
                    let factor = band_factor(d);
                    // At the rim itself the requirement is zero: nothing to compare against.
                    if factor <= 0.0 {
                        continue;
                    }
                    let sample = WallSample {
                        ratio: thickness / factor,
                        thickness,
                        factor,
                        margin_distance: d,
                    };
                    if sample.ratio < local.ratio {
                        local = sample;
                    }
                }
            }
            local
        })
        .reduce(
            WallSample::none,
            |a, b| if b.ratio < a.ratio { b } else { a },
        );

    if !worst.ratio.is_finite() {
        return QualityCheck {
            kind: CheckKind::MinThickness,
            status: CheckStatus::Warn,
            measured: 0.0,
            limit,
            unit: "mm".into(),
            detail: format!("could not measure (no inward hits, min {limit:.2} mm)"),
        };
    }
    let measured = worst.thickness;
    let in_band = worst.factor < 1.0;
    let location = if in_band {
        format!(
            " at {:.2} mm from the margin, inside the {ramp:.1} mm cervical band",
            worst.margin_distance
        )
    } else {
        String::new()
    };

    let pass_tol = 0.002_f64.min(limit * 0.01);
    let warn_tol = 0.02_f64.min(limit * 0.1);
    if margin_line.is_some()
        && inner.is_some()
        && let Some(floor) = floor_mm.filter(|f| f.is_finite() && *f > 0.0)
        && worst.ratio < floor - pass_tol
    {
        let local_floor = floor * worst.factor;
        let comma = if in_band { "," } else { "" };
        let floor_text = if in_band {
            format!("the {local_floor:.3} mm floor there ({floor:.2} mm outside the band)")
        } else {
            format!("the {floor:.2} mm floor")
        };
        return QualityCheck {
            kind: CheckKind::MinThickness,
            status: CheckStatus::Block,
            measured,
            limit: local_floor,
            unit: "mm".into(),
            detail: format!(
                "{measured:.3} mm{location}{comma} is below {floor_text} for this material; export is \
                 not allowed. Thicken the restoration before exporting."
            ),
        };
    }
    let status = if worst.ratio >= limit - pass_tol {
        CheckStatus::Pass
    } else if worst.ratio >= limit - warn_tol {
        CheckStatus::Warn
    } else {
        CheckStatus::Fail
    };
    let local_limit = limit * worst.factor;
    let mut detail = if in_band {
        format!(
            "{measured:.3} mm{location} (min {local_limit:.3} mm there, {limit:.2} mm outside \
             the band)"
        )
    } else if status == CheckStatus::Fail && margin_line.is_none() {
        format!(
            "{measured:.3} mm (min {limit:.2} mm), but the margin line is missing, so this may be \
             the thin rim at the margin. Check again with the tooth's margin line."
        )
    } else {
        format!("{measured:.3} mm (min {limit:.2} mm)")
    };
    if status == CheckStatus::Fail && inner.is_none() {
        if !detail.ends_with('.') {
            detail.push('.');
        }
        detail.push_str(
            " The inner surface is missing, so this may not be a real thin wall. Check again with \
             the crown's inner surface (--inner on the command line).",
        );
    }
    QualityCheck {
        kind: CheckKind::MinThickness,
        status,
        measured,
        limit: local_limit,
        unit: "mm".into(),
        detail,
    }
}

/// The thinnest wall relative to its local requirement, found by [`check_min_thickness`].
#[derive(Clone, Copy)]
struct WallSample {
    /// Thickness over the cervical band factor: compared directly with the full limit and floor.
    ratio: f64,
    thickness: f64,
    /// Fraction of the full requirement at this sample (1 outside the cervical band).
    factor: f64,
    margin_distance: f64,
}

impl WallSample {
    fn none() -> Self {
        Self {
            ratio: f64::INFINITY,
            thickness: f64::INFINITY,
            factor: 1.0,
            margin_distance: f64::INFINITY,
        }
    }
}

/// Checks bridge connector cross-section areas (mm²) against the material minimum.
pub fn check_connector_area(areas_mm2: &[f64], min_area_mm2: f64) -> QualityCheck {
    let limit = if min_area_mm2.is_finite() {
        min_area_mm2.max(0.0)
    } else {
        DEFAULT_MIN_CONNECTOR_AREA_MM2
    };
    if areas_mm2.is_empty() || areas_mm2.iter().any(|a| !a.is_finite() || *a < 0.0) {
        return QualityCheck {
            kind: CheckKind::ConnectorArea,
            status: CheckStatus::Fail,
            measured: 0.0,
            limit,
            unit: "mm²".into(),
            detail: format!("invalid connector area (min {limit:.1} mm²)"),
        };
    }
    let measured = areas_mm2.iter().copied().fold(f64::INFINITY, f64::min);
    let status = if measured >= limit - 0.01 {
        CheckStatus::Pass
    } else if measured >= limit * 0.95 {
        CheckStatus::Warn
    } else {
        CheckStatus::Fail
    };
    QualityCheck {
        kind: CheckKind::ConnectorArea,
        status,
        measured,
        limit,
        unit: "mm²".into(),
        detail: format!("{measured:.2} mm² (min {limit:.1} mm²)"),
    }
}

/// Checks the maximum distance between the restoration's margin line and the case margin.
///
/// When `restoration_margin` is provided, computes the symmetric maximum point-to-polyline
/// distance between the two closed loops, and a failure says whether the restoration stops short of
/// the case margin or goes past it at the worst point. Otherwise measures the maximum distance from
/// each `case_margin` point to the closest point on `mesh`, with no direction.
pub fn check_margin_fit(
    mesh: &TriMesh,
    mesh_bvh: &Bvh,
    restoration_margin: Option<&[DVec3]>,
    case_margin: &[DVec3],
    pass_mm: f64,
    fail_mm: f64,
) -> QualityCheck {
    let pass_limit = if pass_mm.is_finite() {
        pass_mm.max(0.0)
    } else {
        MARGIN_FIT_PASS_MM
    };
    let fail_limit = if fail_mm.is_finite() {
        fail_mm.max(pass_limit)
    } else {
        MARGIN_FIT_FAIL_MM.max(pass_limit)
    };
    if case_margin.is_empty() || case_margin.iter().any(|p| !p.is_finite()) {
        return QualityCheck {
            kind: CheckKind::MarginFit,
            status: CheckStatus::Warn,
            measured: 0.0,
            limit: pass_limit,
            unit: "mm".into(),
            detail: "case margin missing or invalid".into(),
        };
    }

    let (measured, side) = match restoration_margin.filter(|m| !m.is_empty()) {
        Some(rest) if rest.iter().all(|p| p.is_finite()) => {
            // Pairs of a point on the case margin and the matching one on the restoration margin.
            let (case_point, rest_point) = rest
                .iter()
                .map(|&p| (closest_on_polyline(p, case_margin), p))
                .chain(
                    case_margin
                        .iter()
                        .map(|&p| (p, closest_on_polyline(p, rest))),
                )
                .max_by(|a, b| a.0.distance(a.1).total_cmp(&b.0.distance(b.1)))
                .expect("both margins have points");
            (
                case_point.distance(rest_point),
                margin_side(mesh, case_margin, case_point, rest_point),
            )
        }
        _ => {
            if mesh.is_empty() || !mesh_indices_valid(mesh) {
                return QualityCheck {
                    kind: CheckKind::MarginFit,
                    status: CheckStatus::Fail,
                    measured: 0.0,
                    limit: pass_limit,
                    unit: "mm".into(),
                    detail: format!("empty or invalid mesh (max {pass_limit:.2} mm)"),
                };
            }
            // The nearest surface point need not be on the crown's edge, so it gives no direction.
            let measured = case_margin
                .iter()
                .filter_map(|&p| mesh_bvh.closest_point(mesh, p).map(|cp| cp.distance))
                .fold(0.0_f64, f64::max);
            (measured, None)
        }
    };

    let status = if measured <= pass_limit {
        CheckStatus::Pass
    } else if measured <= fail_limit {
        CheckStatus::Warn
    } else {
        CheckStatus::Fail
    };
    let detail = match status {
        CheckStatus::Pass => format!("{measured:.3} mm (max {pass_limit:.2} mm)"),
        CheckStatus::Warn => {
            format!("{measured:.3} mm (target {pass_limit:.2} mm, fail > {fail_limit:.2} mm)")
        }
        CheckStatus::Fail | CheckStatus::Block => match side {
            Some(MarginSide::Short) => format!(
                "The restoration margin does not reach the margin line (gap {measured:.3} mm). An \
                 open margin leads to cement washout and secondary caries. Correct the margin \
                 before exporting."
            ),
            Some(MarginSide::Past) => format!(
                "The restoration margin goes past the margin line by {measured:.3} mm. An \
                 overextended margin traps plaque and irritates the gum. Trim the margin back to \
                 the line before exporting."
            ),
            None => format!(
                "The restoration margin is {measured:.3} mm away from the margin line. A margin \
                 that is open or overextended leads to caries and gum irritation. Correct the \
                 margin before exporting."
            ),
        },
    };
    QualityCheck {
        kind: CheckKind::MarginFit,
        status,
        measured,
        limit: pass_limit,
        unit: "mm".into(),
        detail,
    }
}

/// Where the restoration margin lies relative to the case margin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MarginSide {
    /// Towards the crown or inside the loop: the margin line is left uncovered.
    Short,
    /// Down the root or outside the loop: an overhang.
    Past,
}

/// Side of the case margin on which `rest_point` lies next to `case_point` (a point of the
/// `case_margin` loop). The restoration `mesh` stands on the crown side of the loop, which orients
/// the loop's mean plane. `None` when the loop has no plane, the mesh is not clearly on one side of
/// it, or the offset is as much inwards as down (or outwards as up).
fn margin_side(
    mesh: &TriMesh,
    case_margin: &[DVec3],
    case_point: DVec3,
    rest_point: DVec3,
) -> Option<MarginSide> {
    let offset = rest_point - case_point;
    let distance = offset.length();
    let segments = || {
        case_margin
            .iter()
            .zip(case_margin.iter().cycle().skip(1))
            .map(|(&a, &b)| (a, b))
    };
    let center = case_margin.iter().sum::<DVec3>() / case_margin.len() as f64;
    // Newell's normal: the loop runs counter-clockwise about it.
    let normal = segments()
        .map(|(a, b)| (a - center).cross(b - center))
        .sum::<DVec3>()
        .try_normalize()?;
    let body = mesh.positions.iter().sum::<DVec3>() / mesh.positions.len() as f64;
    let height = (body - center).dot(normal);
    // Also false for an empty or non-finite mesh.
    let clearly_on_one_side = height.abs() > distance;
    if !clearly_on_one_side {
        return None;
    }
    let up = normal * height.signum();
    let outward = segments()
        .filter(|&(a, b)| segment_distance(case_point, a, b) <= 1e-6)
        .map(|(a, b)| (b - a).cross(normal).normalize_or_zero())
        .sum::<DVec3>()
        .normalize_or_zero();
    let past = offset.dot(outward) - offset.dot(up);
    if past > 0.5 * distance {
        Some(MarginSide::Past)
    } else if past < -0.5 * distance {
        Some(MarginSide::Short)
    } else {
        None
    }
}

/// Whether `mesh` has the triangle `corners`, in the same cyclic order. Corners match within 1 µm,
/// which covers a file's rounding.
fn contains_triangle(mesh: &TriMesh, bvh: &Bvh, corners: [DVec3; 3]) -> bool {
    const TOLERANCE_MM: f64 = 1e-3;
    let centroid = (corners[0] + corners[1] + corners[2]) / 3.0;
    let query = Aabb {
        min: centroid - DVec3::splat(TOLERANCE_MM),
        max: centroid + DVec3::splat(TOLERANCE_MM),
    };
    let mut found = false;
    bvh.query_aabb(query, |triangle| {
        let t = mesh.triangle(triangle as usize);
        found |=
            (0..3).any(|k| (0..3).all(|i| corners[i].distance(t[(i + k) % 3]) <= TOLERANCE_MM));
    });
    found
}

/// Edges of `mesh` used by a single triangle.
fn open_edges(mesh: &TriMesh) -> Vec<[DVec3; 2]> {
    let mut uses: HashMap<[u32; 2], u32> = HashMap::new();
    for t in &mesh.triangles {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *uses.entry([a.min(b), a.max(b)]).or_default() += 1;
        }
    }
    uses.into_iter()
        .filter(|&(_, count)| count == 1)
        .map(|(edge, _)| edge.map(|v| mesh.positions[v as usize]))
        .collect()
}

/// First exit through the opposite wall along the inward normal. `None` when the ray starts outside
/// the solid, which the winding of the first face met shows (at a sharp edge the normal of one face
/// can point out through the other), or leaves it within [`MIN_RAY_MM`].
fn raycast_opposite_wall(
    mesh: &TriMesh,
    bvh: &Bvh,
    source_triangle: usize,
    point: DVec3,
    normal: DVec3,
    eps: f64,
    max_travel: f64,
) -> Option<(f64, DVec3)> {
    let dir = -normal;
    let mut travel = eps;
    for _ in 0..8 {
        let hit = bvh.raycast(mesh, point + dir * travel, dir)?;
        travel += hit.t;
        if hit.triangle as usize != source_triangle {
            let facing = mesh
                .triangle_cross(hit.triangle as usize)
                .normalize_or_zero()
                .dot(dir);
            // Leaving an outward-wound solid, the face normal runs along the ray.
            if facing > 0.05 {
                return (travel > MIN_RAY_MM).then_some((travel, hit.point));
            }
            if facing < -0.05 {
                return None;
            }
        }
        travel += eps;
        if travel > max_travel {
            break;
        }
    }
    None
}

fn mesh_indices_valid(mesh: &TriMesh) -> bool {
    mesh.positions.iter().all(|p| p.is_finite())
        && mesh
            .triangles
            .iter()
            .flatten()
            .all(|&v| (v as usize) < mesh.positions.len())
}

fn polyline_distance(p: DVec3, line: &[DVec3]) -> f64 {
    p.distance(closest_on_polyline(p, line))
}

/// The point of the closed, non-empty polyline `line` nearest to `p`.
fn closest_on_polyline(p: DVec3, line: &[DVec3]) -> DVec3 {
    line.iter()
        .zip(line.iter().cycle().skip(1))
        .map(|(&a, &b)| {
            let q = closest_on_segment(p, a, b);
            (q.distance_squared(p), q)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(DVec3::INFINITY, |(_, q)| q)
}

fn segment_distance(p: DVec3, a: DVec3, b: DVec3) -> f64 {
    p.distance(closest_on_segment(p, a, b))
}

fn closest_on_segment(p: DVec3, a: DVec3, b: DVec3) -> DVec3 {
    let edge = b - a;
    let len2 = edge.length_squared();
    if len2 < 1e-24 {
        a
    } else {
        a + edge * ((p - a).dot(edge) / len2).clamp(0.0, 1.0)
    }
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

    /// Closed axis-aligned box `[0, sx] × [0, sy] × [0, sz]`, wound outward (CCW).
    fn box_mesh(sx: f64, sy: f64, sz: f64) -> TriMesh {
        let positions = (0..8)
            .map(|i| {
                DVec3::new(
                    if (i & 1) != 0 { sx } else { 0.0 },
                    if ((i >> 1) & 1) != 0 { sy } else { 0.0 },
                    if ((i >> 2) & 1) != 0 { sz } else { 0.0 },
                )
            })
            .collect();
        let quads = [
            [0, 2, 3, 1], // -Z
            [4, 5, 7, 6], // +Z
            [0, 1, 5, 4], // -Y
            [2, 6, 7, 3], // +Y
            [0, 4, 6, 2], // -X
            [1, 3, 7, 5], // +X
        ];
        let triangles = quads
            .iter()
            .flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]])
            .collect();
        TriMesh::new(positions, triangles)
    }

    #[test]
    fn closed_box_passes_all_checks() {
        let mesh = box_mesh(2.0, 2.0, 2.0);
        let report = check_restoration(&mesh, &QualityInput::default());
        assert_eq!(report.status(), CheckStatus::Pass, "{report:?}");
        assert!(!report.has_failures());
        assert_eq!(report.checks.len(), 4);
        let thick = report.check(CheckKind::MinThickness).unwrap();
        assert!((thick.measured - 2.0).abs() < 1e-6, "{thick:?}");
        assert_eq!(thick.limit, DEFAULT_MIN_THICKNESS_MM);
    }

    #[test]
    fn open_box_fails_watertight() {
        let mut mesh = box_mesh(2.0, 2.0, 2.0);
        // Remove the +X face (last 2 triangles).
        mesh.triangles.truncate(10);
        let report = check_restoration(&mesh, &QualityInput::default());
        assert_eq!(report.status(), CheckStatus::Fail);
        let wt = report.check(CheckKind::Watertight).unwrap();
        assert_eq!(wt.status, CheckStatus::Fail);
        assert_eq!(wt.measured, 4.0);
        assert_eq!(wt.limit, 0.0);
        assert_eq!(
            report.check(CheckKind::SingleComponent).unwrap().status,
            CheckStatus::Pass
        );
        assert_eq!(
            report.check(CheckKind::SelfIntersections).unwrap().status,
            CheckStatus::Pass
        );
        assert_eq!(
            report.check(CheckKind::MinThickness).unwrap().status,
            CheckStatus::Pass
        );
    }

    #[test]
    fn thin_plate_fails_thickness_including_tilted() {
        let mut plate = box_mesh(10.0, 10.0, 0.2);
        let rot = DQuat::from_axis_angle(DVec3::new(0.4, -0.7, 0.5).normalize(), 0.63);
        for mesh in [plate.clone(), {
            for p in &mut plate.positions {
                *p = rot * *p + DVec3::new(3.0, -2.0, 5.0);
            }
            plate
        }] {
            let report = check_restoration(&mesh, &QualityInput::default());
            assert_eq!(report.status(), CheckStatus::Fail);
            assert_eq!(
                report.check(CheckKind::Watertight).unwrap().status,
                CheckStatus::Pass
            );
            let thick = report.check(CheckKind::MinThickness).unwrap();
            assert_eq!(thick.status, CheckStatus::Fail, "{thick:?}");
            assert!((thick.measured - 0.2).abs() < 1e-5, "{thick:?}");
            assert_eq!(thick.limit, DEFAULT_MIN_THICKNESS_MM);
        }
    }

    #[test]
    fn borderline_thickness_warns() {
        let plate = box_mesh(10.0, 10.0, 0.49);
        let report = check_restoration(&plate, &QualityInput::default());
        assert_eq!(
            report.check(CheckKind::MinThickness).unwrap().status,
            CheckStatus::Warn
        );
        assert!(!report.has_failures());
        assert!(report.has_warnings());
    }

    #[test]
    fn thickness_below_the_material_floor_blocks_export() {
        let zirconia = dentcraft_case::Material::zirconia();
        let margin = far_margin();
        let input = QualityInput {
            restoration_margin: Some(&margin),
            min_thickness_mm: zirconia.min_wall_thickness,
            min_thickness_floor_mm: zirconia.min_thickness_floor(),
            ..QualityInput::default()
        };
        let inner = plane_at(0.0);
        let input = QualityInput {
            inner_surface: Some(&inner),
            ..input
        };
        let blocked = check_restoration(&plane_at(0.39), &input);
        let thick = blocked.check(CheckKind::MinThickness).unwrap();
        assert_eq!(thick.status, CheckStatus::Block, "{thick:?}");
        assert_eq!(thick.limit, 0.4);
        assert!(blocked.is_blocked() && blocked.has_failures());
        assert_eq!(blocked.status(), CheckStatus::Block);

        // Between the floor and the material minimum: an overridable failure.
        let failed = check_restoration(&plane_at(0.45), &input);
        let thick = failed.check(CheckKind::MinThickness).unwrap();
        assert_eq!(thick.status, CheckStatus::Fail, "{thick:?}");
        assert!(failed.has_failures() && !failed.is_blocked());
    }

    /// A known margin line more than the cervical ramp away from every test shape near the origin.
    fn far_margin() -> Vec<DVec3> {
        [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]
            .map(|(x, y)| DVec3::new(x, y, -20.0))
            .to_vec()
    }

    /// For lithium disilicate the floor equals the minimum wall (1.0 mm), so a wall inside the pass
    /// tolerance, which the crown builder accepts, must pass rather than block.
    #[test]
    fn a_wall_within_tolerance_of_the_floor_passes() {
        let emax = dentcraft_case::Material::lithium_disilicate();
        assert_eq!(emax.min_wall_thickness, 1.0);
        assert_eq!(emax.min_thickness_floor(), Some(1.0));
        let margin = far_margin();
        for (thickness, status) in [
            (1.0 - 0.001, CheckStatus::Pass),
            (1.0 - 0.003, CheckStatus::Block),
        ] {
            let plate = plane_at(thickness);
            let check = check_min_thickness(
                &plate,
                &Bvh::build(&plate),
                Some(&plane_at(0.0)),
                Some(&margin),
                emax.min_wall_thickness,
                emax.min_thickness_floor(),
                CERVICAL_RAMP_MM,
            );
            assert_eq!(check.status, status, "{check:?}");
        }
    }

    /// Rigid motion with no grid-aligned axis, so the thickness tests do not ride on axis cases.
    fn skew(mut mesh: TriMesh) -> TriMesh {
        let rot = DQuat::from_axis_angle(DVec3::new(0.3, 0.8, -0.5).normalize(), 0.71);
        for p in &mut mesh.positions {
            *p = rot * *p + DVec3::new(-4.0, 1.5, 7.0);
        }
        mesh
    }

    /// The wall check alone, against a 0.5 mm minimum, no floor and no cervical ramp.
    fn wall_check(mesh: &TriMesh, inner: Option<&TriMesh>) -> QualityCheck {
        check_min_thickness(mesh, &Bvh::build(mesh), inner, None, 0.5, None, 0.0)
    }

    /// Square plane `[-5, 15]²` at `z`, facing +z.
    fn plane_at(z: f64) -> TriMesh {
        let positions = [(-5.0, -5.0), (15.0, -5.0), (15.0, 15.0), (-5.0, 15.0)]
            .map(|(x, y)| DVec3::new(x, y, z))
            .to_vec();
        TriMesh::new(positions, vec![[0, 1, 2], [0, 2, 3]])
    }

    /// Input A from the review: a coarse triangle whose corner is 0.3 mm above the base while its
    /// other corners and every interior sample sit at 0.5 mm or more.
    #[test]
    fn thickness_finds_a_thin_corner_of_a_coarse_triangle() {
        let (a1, b1, c1) = (
            DVec3::new(0.0, 0.0, 0.3),
            DVec3::new(10.0, 0.0, 0.8),
            DVec3::new(0.0, 10.0, 0.8),
        );
        // Against an explicit intaglio: the outer triangle alone over a flat inner surface.
        let outer = skew(TriMesh::new(vec![a1, b1, c1], vec![[0, 1, 2]]));
        let inner = skew(plane_at(0.0));
        let check = wall_check(&outer, Some(&inner));
        assert!((check.measured - 0.3).abs() < 1e-6, "{check:?}");
        assert_eq!(check.status, CheckStatus::Fail);

        // As a closed 10 mm square block whose top corner at the origin is lowered to 0.3 mm,
        // measured against its own opposite wall. Every edge is near 90°, so the true wall is
        // thinnest at that corner.
        let mut positions = box_mesh(10.0, 10.0, 0.8).positions;
        positions[4].z = 0.3;
        // The box's +Z quad split through the lowered corner, so both top triangles reach it.
        let triangles = box_mesh(10.0, 10.0, 0.8).triangles;
        let top = triangles.iter().position(|t| *t == [4, 5, 7]).unwrap();
        assert_eq!(triangles[top + 1], [4, 7, 6]);
        let block = skew(TriMesh::new(positions, triangles));
        assert_eq!(check_watertight(&block).status, CheckStatus::Pass);
        let check = wall_check(&block, None);
        // The ray alone, along the normal of the slightly tilted top, reads up to 0.3 · √1.005.
        assert!(
            check.measured > 0.3 - 1e-6 && check.measured < 0.3008,
            "{check:?}"
        );
        assert_eq!(check.status, CheckStatus::Fail);
    }

    /// A groove whose two 45° inclines meet 0.4 mm above a flat base and rise to flat tops, extruded
    /// 4 mm. No edge is acute, so the valley is the thinnest wall. It is off-centre so the nearest
    /// base samples (x = 0 and 0.6) see 0.7 mm above them.
    fn incline_over_flat_reduction() -> TriMesh {
        let profile = [
            (-3.0, 0.0),
            (3.0, 0.0),
            (3.0, 2.0),
            (1.9, 2.0),
            (0.3, 0.4),
            (-1.8, 2.5),
            (-3.0, 2.5),
        ];
        // Fanned from the valley, which sees every other profile vertex.
        let cap = [[4, 0, 1], [4, 1, 2], [4, 2, 3], [4, 5, 6], [4, 6, 0]];
        extrude(&profile, &cap, 4.0)
    }

    /// Solid of a counter-clockwise `(x, z)` profile extruded over `y` in `[0, depth]`. `cap`
    /// triangulates the profile, counter-clockwise, and is reversed on the far end.
    fn extrude(profile: &[(f64, f64)], cap: &[[u32; 3]], depth: f64) -> TriMesh {
        let n = profile.len() as u32;
        let positions = [0.0, depth]
            .iter()
            .flat_map(|&y| profile.iter().map(move |&(x, z)| DVec3::new(x, y, z)))
            .collect();
        let mut triangles: Vec<[u32; 3]> = cap.to_vec();
        triangles.extend(cap.iter().map(|&[a, b, c]| [c + n, b + n, a + n]));
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.extend([[i, j + n, j], [i, i + n, j + n]]);
        }
        TriMesh::new(positions, triangles)
    }

    /// Input B from the review: the ray along the incline normal travels 0.4·√2 ≈ 0.566 mm to the
    /// base, but the wall is 0.4 mm thick at the valley. Only the closest point of a given inner
    /// surface finds that: without one the ray is all there is.
    #[test]
    fn thickness_on_an_incline_is_the_true_distance_not_the_ray_length() {
        let groove = incline_over_flat_reduction();
        assert_eq!(check_watertight(&groove).status, CheckStatus::Pass);
        let check = wall_check(&skew(groove.clone()), None);
        assert!(
            (check.measured - 0.4 * 2.0_f64.sqrt()).abs() < 1e-6,
            "{check:?}"
        );

        // The two inclines alone over an explicit intaglio at the base.
        let inclines = TriMesh::new(
            groove.positions.clone(),
            groove
                .triangles
                .iter()
                .copied()
                .filter(|t| {
                    let [a, b, c] = t.map(|v| groove.positions[v as usize]);
                    let n = (b - a).cross(c - a).normalize();
                    n.z > 0.1 && n.z < 0.9
                })
                .collect(),
        );
        assert_eq!(inclines.triangles.len(), 4);
        let check = wall_check(&skew(inclines), Some(&skew(plane_at(0.0))));
        assert!((check.measured - 0.4).abs() < 1e-6, "{check:?}");
    }

    /// The inner-surface path reports the actual wall, not just a status.
    #[test]
    fn thickness_against_an_inner_surface_matches_a_known_value() {
        for (z, status) in [(0.7, CheckStatus::Pass), (0.45, CheckStatus::Fail)] {
            let outer = skew(plane_at(z));
            let inner = skew(plane_at(0.0));
            let check = wall_check(&outer, Some(&inner));
            assert!((check.measured - z).abs() < 1e-6, "{check:?}");
            assert_eq!(check.status, status);
        }
    }

    #[test]
    fn disjoint_boxes_fail_single_component() {
        let mut mesh = box_mesh(2.0, 2.0, 2.0);
        let mut other = box_mesh(2.0, 2.0, 2.0);
        for p in &mut other.positions {
            *p += DVec3::new(5.0, 0.0, 0.0);
        }
        mesh.merge(&other);
        let report = check_restoration(&mesh, &QualityInput::default());
        let comp = report.check(CheckKind::SingleComponent).unwrap();
        assert_eq!(comp.status, CheckStatus::Fail);
        assert_eq!(comp.measured, 2.0);
        assert_eq!(comp.limit, 1.0);
    }

    #[test]
    fn pinched_box_fails_self_intersections() {
        let mut mesh = box_mesh(2.0, 2.0, 2.0);
        mesh.positions[7].z = -1.0;
        let report = check_restoration(&mesh, &QualityInput::default());
        let si = report.check(CheckKind::SelfIntersections).unwrap();
        assert_eq!(si.status, CheckStatus::Fail);
        assert!(si.measured > 0.0);
        assert_eq!(si.limit, 0.0);
    }

    #[test]
    fn connector_area_pass_warn_and_fail() {
        let pass = check_connector_area(&[12.0, 10.5], 9.0);
        assert_eq!(pass.status, CheckStatus::Pass);
        assert_eq!(pass.measured, 10.5);
        assert_eq!(pass.limit, 9.0);

        let warn = check_connector_area(&[8.7], 9.0);
        assert_eq!(warn.status, CheckStatus::Warn);

        let fail = check_connector_area(&[12.0, 6.5], 9.0);
        assert_eq!(fail.status, CheckStatus::Fail);
        assert_eq!(fail.measured, 6.5);
    }

    #[test]
    fn margin_fit_pass_warn_and_fail() {
        let mesh = box_mesh(2.0, 2.0, 2.0);
        let bvh = Bvh::build(&mesh);
        let square = vec![
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::new(2.0, 0.0, 0.0),
            DVec3::new(2.0, 2.0, 0.0),
            DVec3::new(0.0, 2.0, 0.0),
        ];

        let exact = check_margin_fit(
            &mesh,
            &bvh,
            Some(&square),
            &square,
            MARGIN_FIT_PASS_MM,
            MARGIN_FIT_FAIL_MM,
        );
        assert_eq!(exact.status, CheckStatus::Pass);
        assert!(exact.measured < 1e-12);

        // Owner spec: any gap above 0.05 mm fails (no warn band).
        let shifted_small: Vec<DVec3> = square.iter().map(|&p| p + DVec3::Z * 0.08).collect();
        let small = check_margin_fit(
            &mesh,
            &bvh,
            Some(&shifted_small),
            &square,
            MARGIN_FIT_PASS_MM,
            MARGIN_FIT_FAIL_MM,
        );
        assert_eq!(small.status, CheckStatus::Fail);
        assert!((small.measured - 0.08).abs() < 1e-12);
        assert!(
            small
                .detail
                .contains("does not reach the margin line (gap 0.080 mm)"),
            "{}",
            small.detail
        );

        let shifted_fail: Vec<DVec3> = square.iter().map(|&p| p + DVec3::Z * 0.25).collect();
        let fail = check_margin_fit(
            &mesh,
            &bvh,
            Some(&shifted_fail),
            &square,
            MARGIN_FIT_PASS_MM,
            MARGIN_FIT_FAIL_MM,
        );
        assert_eq!(fail.status, CheckStatus::Fail);
        assert!((fail.measured - 0.25).abs() < 1e-12);

        // Without restoration_margin, measures directly against the mesh surface.
        let against_mesh = check_margin_fit(
            &mesh,
            &bvh,
            None,
            &square,
            MARGIN_FIT_PASS_MM,
            MARGIN_FIT_FAIL_MM,
        );
        assert_eq!(against_mesh.status, CheckStatus::Pass);
        assert!(against_mesh.measured < 1e-12);
    }

    /// Oval, wavy margin loop (8 × 6 mm, ±0.4 mm in height) in a tilted frame, moved outwards by
    /// `outward` and up the crown by `up`.
    fn tilted_margin(outward: f64, up: f64) -> Vec<DVec3> {
        let points = (0..120)
            .map(|i| {
                let (sin, cos) = (std::f64::consts::TAU * i as f64 / 120.0).sin_cos();
                let normal = DVec3::new(3.0 * cos, 4.0 * sin, 0.0).normalize();
                let wave = 0.4 * (2.0 * sin * cos);
                DVec3::new(4.0 * cos, 3.0 * sin, wave + up) + normal * outward
            })
            .collect();
        skew(TriMesh::new(points, vec![])).positions
    }

    /// The failure says which side of the margin line the crown edge is on, on a tilted, wavy oval
    /// whichever way the loop runs, and neither side when that cannot be told.
    #[test]
    fn margin_fit_failure_names_the_side_of_the_margin_line() {
        const SHORT: &str = "does not reach the margin line (gap";
        const PAST: &str = "goes past the margin line by";
        const NEUTRAL: &str = "away from the margin line";
        let body = |z: f64| {
            let mut body = box_mesh(6.0, 4.0, 6.0);
            for p in &mut body.positions {
                *p += DVec3::new(-3.0, -2.0, z);
            }
            skew(body)
        };
        let crown = body(0.0);
        let check = |mesh: &TriMesh, rest: Option<&[DVec3]>, line: &[DVec3]| {
            let (pass, fail) = (MARGIN_FIT_PASS_MM, MARGIN_FIT_FAIL_MM);
            check_margin_fit(mesh, &Bvh::build(mesh), rest, line, pass, fail)
        };
        let line = tilted_margin(0.0, 0.0);
        let reversed: Vec<DVec3> = line.iter().rev().copied().collect();
        for (outward, up, text) in [
            (0.0, 0.2, SHORT),
            (-0.2, 0.0, SHORT),
            (-0.1, 0.2, SHORT),
            (0.0, -0.2, PAST),
            (0.2, 0.0, PAST),
            (0.2, -0.1, PAST),
            // As far outwards as up: neither short nor past.
            (0.2, 0.2, NEUTRAL),
        ] {
            let rest = tilted_margin(outward, up);
            for line in [&line, &reversed] {
                let fit = check(&crown, Some(&rest), line);
                assert_eq!(fit.status, CheckStatus::Fail, "{fit:?}");
                assert!(fit.detail.contains(text), "({outward}, {up}) {fit:?}");
                // The wave tilts the line by up to 15°, so the true distance is a little less than
                // the move.
                let moved = outward.hypot(up);
                assert!(
                    fit.measured > 0.95 * moved && fit.measured < moved + 1e-9,
                    "{fit:?}"
                );
                assert!(
                    fit.detail.contains(&format!("{:.3} mm", fit.measured)),
                    "{fit:?}"
                );
            }
        }
        let passing = check(&crown, Some(&tilted_margin(0.02, 0.02)), &line);
        assert_eq!(passing.status, CheckStatus::Pass, "{passing:?}");

        // Only one point of the edge runs past the line: the worst point decides.
        let mut rest = line.clone();
        rest[30] = tilted_margin(0.0, -0.3)[30];
        let one = check(&crown, Some(&rest), &line);
        assert!(one.detail.contains(PAST), "{one:?}");

        // No direction: no crown edge given, a crown centred on the margin plane, or a margin with
        // no plane.
        let low = tilted_margin(0.0, -0.2);
        let above = check(&body(3.0), None, &line);
        let centred = check(&body(-3.0), Some(&low), &line);
        let flat = check(&crown, Some(&low[..1]), &line[..1]);
        for fit in [above, centred, flat] {
            assert_eq!(fit.status, CheckStatus::Fail, "{fit:?}");
            assert!(fit.detail.contains(NEUTRAL), "{fit:?}");
        }
    }

    /// Rectangle `[x0, x1] × [y0, y1]` at height `z`, facing +z.
    fn rect(x0: f64, x1: f64, y0: f64, y1: f64, z: f64) -> TriMesh {
        let positions = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
            .map(|(x, y)| DVec3::new(x, y, z))
            .to_vec();
        TriMesh::new(positions, vec![[0, 1, 2], [0, 2, 3]])
    }

    /// Zirconia limits (0.5 mm wall, 0.4 mm floor) with the default 1.0 mm cervical band.
    fn zirconia_check(
        outer: &TriMesh,
        inner: Option<&TriMesh>,
        margin: Option<&[DVec3]>,
    ) -> QualityCheck {
        let zirconia = dentcraft_case::Material::zirconia();
        check_min_thickness(
            outer,
            &Bvh::build(outer),
            inner,
            margin,
            zirconia.min_wall_thickness,
            zirconia.min_thickness_floor(),
            CERVICAL_RAMP_MM,
        )
    }

    /// Inside the cervical band the requirement is `limit * smoothstep(d / ramp)`: a 0.15 mm wall
    /// 0.8 mm from the margin (0.448 mm required, 0.358 mm floor) blocks, while the same wall
    /// 0.3 mm from the margin (0.108 mm required) passes.
    #[test]
    fn a_thin_wall_inside_the_cervical_band_still_blocks() {
        let zirconia = dentcraft_case::Material::zirconia();
        assert_eq!(zirconia.min_wall_thickness, 0.5);
        assert_eq!(zirconia.min_thickness_floor(), Some(0.4));
        let inner = skew(plane_at(0.0));
        let margin = skew(TriMesh::new(
            vec![DVec3::new(0.0, -5.0, 0.0), DVec3::new(0.0, 15.0, 0.0)],
            vec![],
        ))
        .positions;

        let far = zirconia_check(
            &skew(rect(0.75, 0.8, 0.0, 10.0, 0.15)),
            Some(&inner),
            Some(&margin),
        );
        assert_eq!(far.status, CheckStatus::Block, "{far:?}");
        assert!((far.measured - 0.15).abs() < 1e-6, "{far:?}");
        // The floor at 0.8 mm: 0.4 · smoothstep(0.8) = 0.4 · 0.896.
        assert!((far.limit - 0.4 * 0.896).abs() < 1e-6, "{far:?}");
        assert!(far.detail.contains("cervical band"), "{}", far.detail);
        assert!(
            far.detail.contains("0.80 mm from the margin"),
            "{}",
            far.detail
        );

        let near = zirconia_check(
            &skew(rect(0.3, 0.35, 0.0, 10.0, 0.15)),
            Some(&inner),
            Some(&margin),
        );
        assert_eq!(near.status, CheckStatus::Pass, "{near:?}");
        assert!(near.detail.contains("cervical band"), "{}", near.detail);
    }

    /// Intaglio facing down at z = 0 that doubles back on itself between x = 1 and x = 2, so three
    /// layers coincide there and the middle one faces up.
    fn folded_intaglio() -> TriMesh {
        let positions = [-5.0, 2.0, 1.0, 15.0]
            .iter()
            .flat_map(|&x| [DVec3::new(x, -5.0, 0.0), DVec3::new(x, 15.0, 0.0)])
            .collect();
        let triangles = [0, 2, 4]
            .iter()
            .flat_map(|&i| [[i, i + 1, i + 3], [i, i + 3, i + 2]])
            .collect();
        TriMesh::new(positions, triangles)
    }

    /// The folded intaglio with an outer surface above it, moved by `place` and checked against
    /// that intaglio.
    fn check_over_folded_intaglio(outer: &TriMesh, place: fn(TriMesh) -> TriMesh) -> QualityCheck {
        let inner = folded_intaglio();
        let mut crown = inner.clone();
        crown.merge(outer);
        zirconia_check(
            &place(crown),
            Some(&place(inner)),
            Some(&place(TriMesh::new(far_margin(), vec![])).positions),
        )
    }

    /// Intaglio faces of a sound crown are not measured against the intaglio they belong to, even
    /// where it is folded and the closest inner face is not the face itself.
    #[test]
    fn a_folded_intaglio_does_not_block_a_sound_wall() {
        let check = check_over_folded_intaglio(&plane_at(0.6), skew);
        assert_eq!(check.status, CheckStatus::Pass, "{check:?}");
        assert!((check.measured - 0.6).abs() < 1e-6, "{check:?}");
    }

    /// An outer wall that reaches or crosses the intaglio blocks, at zero distance too.
    #[test]
    fn a_pierced_wall_blocks() {
        // A flat outer wall at 0.6 mm with one vertex pulled down to `z`.
        let dented = |z: f64| {
            let mut outer = plane_at(0.6);
            outer.positions.push(DVec3::new(6.0, 5.0, z));
            outer.triangles = vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];
            outer
        };
        // An outer wall lying on the intaglio: the same corners, wound the other way.
        let mut touching = folded_intaglio();
        touching.triangles = vec![[0, 3, 1], [0, 2, 3]];
        for (outer, measured) in [(dented(-0.1), 0.1), (dented(0.0), 0.0), (touching, 0.0)] {
            // Unmoved, the contact distance is exactly zero; skewed, it is a rounding error.
            for place in [skew, |mesh| mesh] {
                let check = check_over_folded_intaglio(&outer, place);
                assert_eq!(check.status, CheckStatus::Block, "{check:?}");
                assert!((check.measured - measured).abs() < 1e-6, "{check:?}");
            }
        }
    }

    /// Block with a cavity open on +x whose floor and roof each carry a ridge, the two crests 1 µm
    /// apart. The solid is at least 2 mm thick apart from the cavity's back wall, `back` mm.
    fn block_with_near_touching_intaglio(back: f64) -> TriMesh {
        let x = -2.0 - back;
        let profile = [
            (x, -4.0),
            (4.0, -4.0),
            (4.0, -2.0),
            (2.0, -2.0),
            (0.0, 0.0),
            (-2.0, -1.4),
            (-2.0, 2.0),
            (0.001, 0.0),
            (2.0, 1.4),
            (4.0, 1.4),
            (4.0, 5.0),
            (x, 5.0),
        ];
        let cap = [
            [0, 1, 2],
            [0, 2, 3],
            [0, 3, 4],
            [0, 4, 5],
            [0, 5, 6],
            [0, 6, 11],
            [11, 6, 7],
            [11, 7, 8],
            [11, 8, 9],
            [11, 9, 10],
        ];
        skew(extrude(&profile, &cap, 8.0))
    }

    /// Without a separate inner surface, the air between two intaglio faces that nearly touch is not
    /// a wall, while a wall of the same solid that really is 0.3 mm still fails.
    #[test]
    fn a_near_touching_intaglio_is_not_a_wall_without_an_inner_surface() {
        let margin = skew(TriMesh::new(far_margin(), vec![])).positions;
        for (back, status) in [(2.0, CheckStatus::Pass), (0.3, CheckStatus::Fail)] {
            let solid = block_with_near_touching_intaglio(back);
            assert_eq!(check_watertight(&solid).status, CheckStatus::Pass);
            assert_eq!(
                check_self_intersections(&solid, &Bvh::build(&solid)).status,
                CheckStatus::Pass
            );
            let check = zirconia_check(&solid, None, Some(&margin));
            assert_eq!(check.status, status, "{check:?}");
            assert!((check.measured - back).abs() < 1e-6, "{check:?}");
        }
    }

    /// Without an inner surface the check never blocks, however thin the wall and even with the margin
    /// known: it fails and names what is missing. The same wall with its inner surface blocks.
    #[test]
    fn a_thin_wall_without_an_inner_surface_fails_but_never_blocks() {
        let margin = skew(TriMesh::new(far_margin(), vec![])).positions;
        for wall in [0.3, 0.02] {
            let plate = skew(box_mesh(10.0, 10.0, wall));
            // An empty inner surface is no inner surface.
            for inner in [None, Some(&TriMesh::default())] {
                for margin in [Some(&margin[..]), None] {
                    let check = zirconia_check(&plate, inner, margin);
                    assert_eq!(check.status, CheckStatus::Fail, "{check:?}");
                    assert!((check.measured - wall).abs() < 1e-6, "{check:?}");
                    assert!(
                        check.detail.contains(". The inner surface is missing")
                            && check.detail.contains("--inner"),
                        "{}",
                        check.detail
                    );
                    assert_eq!(
                        check.detail.contains("margin line is missing"),
                        margin.is_none(),
                        "{}",
                        check.detail
                    );
                }
            }
            let check = zirconia_check(
                &skew(plane_at(wall)),
                Some(&skew(plane_at(0.0))),
                Some(&margin),
            );
            assert_eq!(check.status, CheckStatus::Block, "{check:?}");
        }
    }

    /// A fold 0.6 µm wide on a sound 2 mm block: a ray from one flank leaves through the other at
    /// once, which is not a wall.
    #[test]
    fn a_ray_that_leaves_at_once_is_not_a_wall() {
        let half_width = 3e-4;
        let profile = [
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 2.0),
            (2.0 + half_width, 2.0),
            (2.0, 2.0 + 4.0 * half_width),
            (2.0 - half_width, 2.0),
            (0.0, 2.0),
        ];
        let cap = [[0, 1, 3], [1, 2, 3], [3, 4, 5], [0, 3, 5], [0, 5, 6]];
        let solid = extrude(&profile, &cap, 4.0);
        assert_eq!(check_watertight(&solid).status, CheckStatus::Pass);
        let check = wall_check(&solid, None);
        assert_eq!(check.status, CheckStatus::Pass, "{check:?}");
        assert!(check.measured > 1.9, "{check:?}");
    }

    /// At an 80° crest the inward normal of one flank points out through the other. Such a ray starts
    /// in the air, so the tip of the opposite crest it clips 0.3 mm on is not a wall there.
    #[test]
    fn a_ray_that_starts_in_the_air_is_not_a_wall() {
        // Cavity open on +x, its floor and roof each carrying a crest. No wall is under 2 mm.
        let profile = [
            (-6.0, -6.0),
            (4.0, -6.0),
            (4.0, -3.0),
            (2.517, -3.0),
            (0.0, 0.0),
            (-2.517, -3.0),
            (-4.0, -3.0),
            (-4.0, 3.0),
            (-2.94, 3.0),
            (-0.23, -0.23),
            (2.48, 3.0),
            (4.0, 3.0),
            (4.0, 6.0),
            (-6.0, 6.0),
        ];
        let cap = [
            [0, 1, 2],
            [0, 2, 3],
            [0, 3, 5],
            [3, 4, 5],
            [0, 5, 6],
            [0, 6, 7],
            [0, 7, 13],
            [13, 7, 8],
            [13, 8, 10],
            [8, 9, 10],
            [13, 10, 11],
            [13, 11, 12],
        ];
        let solid = skew(extrude(&profile, &cap, 8.0));
        assert_eq!(check_watertight(&solid).status, CheckStatus::Pass);
        assert_eq!(
            check_self_intersections(&solid, &Bvh::build(&solid)).status,
            CheckStatus::Pass
        );
        let check = wall_check(&solid, None);
        assert_eq!(check.status, CheckStatus::Pass, "{check:?}");
    }

    /// The rim closes on the margin at zero thickness by design: with the margin known it neither
    /// blocks nor fails.
    #[test]
    fn the_crown_rim_alone_does_not_block() {
        let (crown, inner, margin) = built_test_crown();
        let check = zirconia_check(&crown.mesh, Some(&inner.mesh), Some(&margin));
        assert_eq!(check.status, CheckStatus::Pass, "{check:?}");
    }

    /// Without a margin line the rim looks like a thin wall: an overridable failure that names the
    /// missing margin, not a block. An empty case margin counts as missing.
    #[test]
    fn a_crown_without_a_margin_line_fails_and_names_the_margin() {
        let (crown, inner, _) = built_test_crown();
        for margin in [None, Some(&[][..])] {
            let check = zirconia_check(&crown.mesh, Some(&inner.mesh), margin);
            assert_eq!(check.status, CheckStatus::Fail, "{check:?}");
            assert!(check.detail.contains("margin line is missing"), "{check:?}");
        }
    }

    /// Deterministic noise in `[-1, 1]` for vertex `i`, component `k`.
    fn noise(i: usize, k: u64) -> f64 {
        let mut h = (i as u64 * 3 + k + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((h ^ (h >> 31)) as f64 / u64::MAX as f64) * 2.0 - 1.0
    }

    /// Tilted dome shell of the given wall over a 4 mm half sphere, closed by an annulus at its base,
    /// with every vertex moved by up to `amplitude` on each axis. Returns the shell, its inner
    /// layer alone and the inner base circle (the margin).
    fn noisy_dome(wall: f64, amplitude: f64) -> (TriMesh, TriMesh, Vec<DVec3>) {
        const RINGS: usize = 8;
        const SEGMENTS: usize = 48;
        let radius = 4.0;
        let (rings, segments) = (RINGS as u32, SEGMENTS as u32);
        let mut positions = Vec::new();
        for r in [radius + wall, radius] {
            for i in 0..RINGS {
                let polar = std::f64::consts::FRAC_PI_2 * (1.0 - i as f64 / RINGS as f64);
                for j in 0..SEGMENTS {
                    let turn = std::f64::consts::TAU * j as f64 / SEGMENTS as f64;
                    positions.push(
                        DVec3::new(
                            polar.sin() * turn.cos(),
                            polar.sin() * turn.sin(),
                            polar.cos(),
                        ) * r,
                    );
                }
            }
            positions.push(DVec3::Z * r);
        }
        let layer = rings * segments + 1;
        let mut triangles = Vec::new();
        for j in 0..segments {
            let k = (j + 1) % segments;
            for i in 0..rings - 1 {
                let (a, b) = (i * segments + j, i * segments + k);
                let (c, d) = (a + segments, b + segments);
                triangles.extend([[a, b, d], [a, d, c]]);
                triangles.extend([[a, d, b], [a, c, d]].map(|t| t.map(|v| v + layer)));
            }
            let (a, b, top) = (
                (rings - 1) * segments + j,
                (rings - 1) * segments + k,
                layer - 1,
            );
            triangles.push([a, b, top]);
            triangles.push([a + layer, top + layer, b + layer]);
            triangles.extend([[j, j + layer, k + layer], [j, k + layer, k]]);
        }
        for (i, p) in positions.iter_mut().enumerate() {
            *p += DVec3::new(noise(i, 0), noise(i, 1), noise(i, 2)) * amplitude;
        }
        let shell = skew(TriMesh::new(positions, triangles));
        let margin = shell.positions[layer as usize..][..SEGMENTS].to_vec();
        let intaglio = shell.triangles.iter().copied();
        let inner = TriMesh::new(
            shell.positions.clone(),
            intaglio.filter(|t| t.iter().all(|&v| v >= layer)).collect(),
        );
        (shell, inner, margin)
    }

    /// Scan-like noise of ±10 µm per axis on both walls of a curved shell: the measured minimum
    /// stays within the noise of the true wall, so a sound wall passes and one below the floor blocks,
    /// or fails when the inner surface is not given.
    #[test]
    fn thickness_of_a_noisy_shell_stays_within_the_noise() {
        const AMPLITUDE: f64 = 0.01;
        // Each wall moves by at most √3 × the amplitude; the flat facets add under 5 µm.
        let slack = 2.0 * 3.0_f64.sqrt() * AMPLITUDE + 0.005;
        for (wall, status) in [(0.56, CheckStatus::Pass), (0.35, CheckStatus::Block)] {
            let (shell, inner, margin) = noisy_dome(wall, AMPLITUDE);
            assert_eq!(check_watertight(&shell).status, CheckStatus::Pass);
            for (inner, status) in [
                (Some(&inner), status),
                (None, status.min(CheckStatus::Fail)),
            ] {
                let check = zirconia_check(&shell, inner, Some(&margin));
                assert_eq!(check.status, status, "{check:?}");
                // The reported wall is the worst one outside the cervical band here.
                assert!(
                    check.measured < wall && check.measured > wall - slack,
                    "{check:?}"
                );
            }
        }
    }

    /// A crown built from the synthetic die with the default parameters, its intaglio and the
    /// die margin.
    fn built_test_crown() -> (Crown, crate::InnerSurface, Vec<DVec3>) {
        let die = prepared_stump(&StumpParams {
            segments: 96,
            ..Default::default()
        })
        .unwrap();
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
        let crown = build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap();
        (crown, inner, die.margin)
    }

    #[test]
    fn built_crown_passes_quality_checks() {
        let (crown, inner, die_margin) = built_test_crown();
        let crown_margin = crown_margin_points(&crown);
        let report = check_restoration(
            &crown.mesh,
            &QualityInput {
                min_thickness_mm: 0.5,
                inner_surface: Some(&inner.mesh),
                restoration_margin: Some(&crown_margin),
                case_margin: Some(&die_margin),
                ..QualityInput::default()
            },
        );
        assert_eq!(report.checks.len(), 5);
        assert_eq!(report.status(), CheckStatus::Pass, "{report:?}");
    }

    #[test]
    fn degenerate_inputs_are_handled_safely() {
        let empty = TriMesh::default();
        let report = check_restoration(&empty, &QualityInput::default());
        assert_eq!(report.status(), CheckStatus::Fail);
        assert_eq!(
            report.check(CheckKind::Watertight).unwrap().status,
            CheckStatus::Fail
        );
        assert_eq!(
            report.check(CheckKind::SingleComponent).unwrap().status,
            CheckStatus::Fail
        );
        assert_eq!(
            report.check(CheckKind::MinThickness).unwrap().status,
            CheckStatus::Fail
        );

        let zero_area = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::X * 2.0],
            vec![[0, 1, 2], [0, 0, 1]],
        );
        let report = check_restoration(&zero_area, &QualityInput::default());
        assert_eq!(
            report.check(CheckKind::Watertight).unwrap().status,
            CheckStatus::Fail
        );
        assert_eq!(
            report.check(CheckKind::SelfIntersections).unwrap().status,
            CheckStatus::Pass
        );
    }
}
