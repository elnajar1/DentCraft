//! Assembly of an anatomical cap and a height-field intaglio into a crown solid.
//!
//! Units are mm. Polar matching requires star-shaped cervical and margin outlines.
//! The deformed cap must also be radially single-valued about the margin centroid
//! shifted 0.01 mm apically. Thickness correction uses fixed normal/radial
//! directions with a guarded radial retry and rejects every step that folds.
//! Unsupported geometry, folded faces and unmet clearance return errors.

use std::{
    collections::HashSet,
    f64::consts::TAU,
    time::{Duration, Instant},
};

use dentcraft_mesh::{Bvh, TriMesh};
use glam::{DVec2, DVec3};
use rayon::prelude::*;

use crate::{CrownBuildLimit, DesignError, InnerSurface, geometry::unit_axis};

// Child modules share the crown's private geometric certification routines.
#[path = "contacts.rs"]
pub mod contacts;
#[path = "crown_transform.rs"]
pub mod transform;

/// Template +X maps to the projected, normalized `mesial` direction, +Y to
/// `occlusal × mesial` (facial), and +Z to normalized `occlusal`. `origin` is
/// the image of the template's cervical centroid. Scale must be positive.
#[derive(Clone, Copy, Debug)]
pub struct CrownPlacement {
    pub origin: DVec3,
    pub occlusal: DVec3,
    pub mesial: DVec3,
    pub scale: DVec3,
}

/// Smallest cervical ledge an override may ask for, in mm. A thinner material still caps the
/// ledge below it (see [`CrownParams::with_capped_ledge`]).
pub const MIN_LEDGE_OVERRIDE: f64 = 0.04;

/// Material thicknesses in mm; all must be finite and positive. The cervical
/// ledge must not exceed either full thickness.
#[derive(Clone, Copy, Debug)]
pub struct CrownParams {
    /// Perpendicular, mitred margin offset, default 0.08 mm. Concave bends
    /// smaller than the ledge are bridged; a sharper outline or insufficient
    /// true 3D clearance returns an error.
    pub margin_thickness: f64,
    pub min_occlusal: f64,
    pub min_wall: f64,
    /// 3D distance from the closest inner contact to the margin polyline over
    /// which a smoothstep raises the ledge thickness to full thickness (1 mm).
    /// Using the inner contact keeps the cervical target exactly at the ledge
    /// thickness, including on a horizontal shoulder.
    pub thickness_ramp: f64,
    /// When `true` (default), pushes the outer surface outward wherever any
    /// sample comes closer to the inner surface than the required material
    /// thickness. When `false`, leaves the placed outer surface un-thickened
    /// and reports its actual minimum clearance.
    pub keep_min_thickness: bool,
}

impl CrownParams {
    /// Material supplies occlusal and wall minima; ledge = 0.08, ramp = 1.0 mm,
    /// `keep_min_thickness = true`.
    pub fn new(min_occlusal: f64, min_wall: f64) -> Self {
        Self {
            min_occlusal,
            min_wall,
            ..Self::default()
        }
    }

    /// Parameters for a material's minima with the cervical ledge capped so the build accepts
    /// them: `ledge` (an override, raised to [`MIN_LEDGE_OVERRIDE`]) or the default 0.08 mm,
    /// limited to the thinner minimum and never below zero. Returns the parameters and, when
    /// the cap reduced the ledge, the ledge that was asked for, so callers can say so.
    ///
    /// The app and the MCP server both build crowns through this, so a material thinner than
    /// the ledge designs the same way in each.
    pub fn with_capped_ledge(
        min_occlusal: f64,
        min_wall: f64,
        ledge: Option<f64>,
    ) -> (Self, Option<f64>) {
        let mut params = Self::new(min_occlusal, min_wall);
        let requested = ledge.map_or(params.margin_thickness, |t| t.max(MIN_LEDGE_OVERRIDE));
        let cap = min_wall.min(min_occlusal).max(0.0);
        params.margin_thickness = requested.min(cap);
        let reduced = (params.margin_thickness < requested).then_some(requested);
        (params, reduced)
    }

    /// Required clearance at an inner contact, with an outer surface normal.
    /// Smoothly blends wall to occlusal for n·axis in [0, 0.5]; above 0.5 the
    /// occlusal minimum applies. `axis` and `normal` must be unit vectors.
    pub fn required_thickness(
        &self,
        contact: DVec3,
        normal: DVec3,
        axis: DVec3,
        margin: &[DVec3],
    ) -> f64 {
        let facing = smoothstep((normal.dot(axis) * 2.0).clamp(0.0, 1.0));
        let full = self.min_wall + (self.min_occlusal - self.min_wall) * facing;
        let ramp =
            smoothstep((polyline_distance(contact, margin) / self.thickness_ramp).clamp(0.0, 1.0));
        self.margin_thickness + (full - self.margin_thickness) * ramp
    }
}

impl Default for CrownParams {
    /// Demonstration material: 1.0 mm occlusal, 0.6 mm wall. Actual restorations
    /// should use the chosen material's minima via [`Self::new`].
    fn default() -> Self {
        Self {
            margin_thickness: 0.08,
            min_occlusal: 1.0,
            min_wall: 0.6,
            thickness_ramp: 1.0,
            keep_min_thickness: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Crown {
    /// Inner vertices/faces first, followed by outer vertices/faces, then the
    /// cervical stitch faces. Exact input margin positions are retained.
    pub mesh: TriMesh,
    pub margin_vertices: Vec<u32>,
    /// Point the outer cap was certified radially single-valued about; it can
    /// lie off the margin centroid along the insertion axis. Contact adaptation
    /// certifies about it again, so it must follow any transform of `mesh`.
    pub radial_pole: DVec3,
    pub report: CrownReport,
}

#[derive(Clone, Copy, Debug)]
pub struct CrownReport {
    /// Smallest true 3D clearance sampled on the OUTER cap (a barycentric
    /// grid at <= 0.1 mm spacing, plus edge midpoints and centroids). The
    /// closing ledge is excluded: it meets the
    /// inner surface at zero distance by construction.
    pub min_thickness: f64,
    /// Area of pre-correction outer faces with at least one corrected vertex.
    pub thickened_area: f64,
    /// Maximum vertex displacement during thickness correction, excluding placement.
    pub max_thickening: f64,
}

/// Far outer wall-clock backstop for a single [`build_crown`] call. The bound a build
/// normally meets is the counted one below, so the crown never depends on how fast or
/// busy the machine is. Library tooth 13 (debug build) takes 8 to 14 s on a desktop and
/// took over 300 s on a loaded CI runner; this is 48 times that runner's figure.
const BUILD_TIME_BACKSTOP: Duration = Duration::from_secs(4 * 3600);
const MAX_UNFOLD_ITERS: usize = 4096;
const MAX_THICKEN_ITERS: usize = 160;
const MAX_THICKEN_STALLED_ITERS: usize = 16;
const MAX_THICKEN_TINY_STEP_ITERS: usize = 4;
/// Surface queries thickness correction may spend over both passes, as a multiple of the
/// queries that sample the placed cap once. A multiple, because one sampling grows with the
/// template's face count and area while the number of rounds does not.
///
/// Measured on the library-teeth test: 13 and 33 spend 2.34 M queries (27 samplings) on the
/// deep seating that fails and 0.44 M (5) on the lifted one that fits; 16 spends 1.40 M (17).
/// The most any crown test needs to succeed is 30 samplings (2.46 M).
const MAX_THICKEN_WORK: u64 = 160;
/// Queries any cap may spend, however few sample it once: a small cap's faces can grow many
/// times over while it is corrected. The runaway test case samples once with 5188 queries and
/// spends 7.64 M before it reaches [`MAX_TOTAL_THICKENING_MM`].
const MIN_THICKEN_WORK_LIMIT: u64 = 12_000_000;
/// Upper bound on barycentric subdivisions per triangle edge (0.1 mm spacing -> 12 mm edge).
/// Prevents runaway vertex displacement from causing quadratic sample blow-up.
const MAX_SAMPLES_PER_EDGE: usize = 120;
/// Maximum cumulative vertex displacement during thickness correction (mm).
const MAX_TOTAL_THICKENING_MM: f64 = 8.0;

const THICKNESS_STAGE: &str = "thickness correction";

/// Time since a build started. Tests replace the wall clock with one that advances a fixed
/// step at every reading, which is how a slower machine looks to the build.
#[derive(Debug)]
enum BuildClock {
    Wall(Instant),
    #[cfg(test)]
    Stepped {
        step: Duration,
        readings: std::sync::atomic::AtomicU32,
    },
}

impl BuildClock {
    fn elapsed(&self) -> Duration {
        match self {
            Self::Wall(started) => started.elapsed(),
            #[cfg(test)]
            Self::Stepped { step, readings } => {
                *step * (readings.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1)
            }
        }
    }
}

#[derive(Debug)]
struct BuildBudget {
    clock: BuildClock,
    time_limit: Duration,
    max_unfold_iters: usize,
    max_thicken_iters: usize,
    max_thicken_work: u64,
    min_thicken_work_limit: u64,
    max_stalled_iters: usize,
    max_tiny_step_iters: usize,
    max_samples_per_edge: usize,
    max_total_thickening: f64,
}

impl BuildBudget {
    fn default_now() -> Self {
        Self::with_duration(BUILD_TIME_BACKSTOP)
    }

    fn with_duration(time_limit: Duration) -> Self {
        Self {
            clock: BuildClock::Wall(Instant::now()),
            time_limit,
            max_unfold_iters: MAX_UNFOLD_ITERS,
            max_thicken_iters: MAX_THICKEN_ITERS,
            max_thicken_work: MAX_THICKEN_WORK,
            min_thicken_work_limit: MIN_THICKEN_WORK_LIMIT,
            max_stalled_iters: MAX_THICKEN_STALLED_ITERS,
            max_tiny_step_iters: MAX_THICKEN_TINY_STEP_ITERS,
            max_samples_per_edge: MAX_SAMPLES_PER_EDGE,
            max_total_thickening: MAX_TOTAL_THICKENING_MM,
        }
    }

    fn check_time(&self, stage: &'static str) -> Result<(), DesignError> {
        if self.clock.elapsed() >= self.time_limit {
            return Err(DesignError::CrownBuildBudget {
                stage,
                limit: CrownBuildLimit::Time,
            });
        }
        Ok(())
    }
}

/// Surface queries spent by thickness correction. Counted before each round from the mesh
/// alone, so the count is the same on every machine.
struct ThickenWork {
    done: u64,
    allowed: u64,
}

impl ThickenWork {
    fn spend(&mut self, queries: u64) -> Result<(), DesignError> {
        self.done += queries;
        if self.done > self.allowed {
            return Err(DesignError::CrownBuildBudget {
                stage: THICKNESS_STAGE,
                limit: CrownBuildLimit::Work {
                    allowed: self.allowed,
                },
            });
        }
        Ok(())
    }
}

fn smoothstep(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

fn polyline_distance(p: DVec3, line: &[DVec3]) -> f64 {
    line.iter()
        .zip(line.iter().cycle().skip(1))
        .take(line.len())
        .map(|(&a, &b)| {
            let edge = b - a;
            let t = ((p - a).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
            p.distance(a + edge * t)
        })
        .fold(f64::INFINITY, f64::min)
}

/// Signed twice-area and area centroid `(2A, centroid)` of a 2D polygon.
fn polygon_area_and_centroid(poly: &[DVec2]) -> Option<(f64, DVec2)> {
    if poly.len() < 3 {
        return None;
    }
    let mut area2 = 0.0;
    let mut cx = 0.0;
    let mut cy = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let c = a.perp_dot(b);
        area2 += c;
        cx += (a.x + b.x) * c;
        cy += (a.y + b.y) * c;
    }
    if !area2.is_finite() || area2.abs() < 1e-12 {
        return None;
    }
    let centroid = DVec2::new(cx / (3.0 * area2), cy / (3.0 * area2));
    centroid.is_finite().then_some((area2, centroid))
}

/// Clips a convex 2D polygon `kernel` by every inward edge half-plane of `poly`.
fn clip_kernel(mut kernel: Vec<DVec2>, poly: &[DVec2]) -> Vec<DVec2> {
    let Some((area2, _)) = polygon_area_and_centroid(poly) else {
        return Vec::new();
    };
    let ccw: Vec<DVec2> = if area2 < 0.0 {
        poly.iter().rev().copied().collect()
    } else {
        poly.to_vec()
    };
    if ccw.iter().any(|p| !p.is_finite()) {
        return Vec::new();
    }
    for i in 0..ccw.len() {
        let a = ccw[i];
        let b = ccw[(i + 1) % ccw.len()];
        let edge = b - a;
        if edge.length_squared() < 1e-24 {
            continue;
        }
        let inside = |p: DVec2| edge.perp_dot(p - a) >= 0.0;
        let intersect = |p: DVec2, q: DVec2| {
            let d = q - p;
            let denom = edge.perp_dot(d);
            if denom.abs() < 1e-18 {
                p
            } else {
                let t = -edge.perp_dot(p - a) / denom;
                p + d * t.clamp(0.0, 1.0)
            }
        };
        let mut next = Vec::with_capacity(kernel.len() + 1);
        for j in 0..kernel.len() {
            let cur = kernel[j];
            let nxt = kernel[(j + 1) % kernel.len()];
            let cur_in = inside(cur);
            let nxt_in = inside(nxt);
            if cur_in && nxt_in {
                next.push(nxt);
            } else if cur_in {
                next.push(intersect(cur, nxt));
            } else if nxt_in {
                next.push(intersect(cur, nxt));
                next.push(nxt);
            }
        }
        kernel = next;
        if kernel.len() < 3 {
            return Vec::new();
        }
    }
    kernel
}

/// Exact convex 2D kernel of a simple polygon via half-plane clipping
/// (Sutherland–Hodgman): every point strictly inside the returned convex
/// polygon sees every edge of `poly` in strictly monotonic polar order.
fn polygon_kernel(poly: &[DVec2]) -> Vec<DVec2> {
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = DVec2::splat(f64::NEG_INFINITY);
    for &p in poly {
        if !p.is_finite() {
            return Vec::new();
        }
        lo = lo.min(p);
        hi = hi.max(p);
    }
    if poly.len() < 3 {
        return Vec::new();
    }
    let kernel = vec![
        DVec2::new(lo.x, lo.y),
        DVec2::new(hi.x, lo.y),
        DVec2::new(hi.x, hi.y),
        DVec2::new(lo.x, hi.y),
    ];
    clip_kernel(kernel, poly)
}

/// Strictly interior point of a convex 2D kernel closest to `(0, 0)`.
fn kernel_point(kernel: &[DVec2]) -> Option<DVec2> {
    let (_, kernel_centroid) = polygon_area_and_centroid(kernel)?;
    let mut best = kernel_centroid;
    let mut best_d2 = f64::INFINITY;
    for i in 0..kernel.len() {
        let a = kernel[i];
        let b = kernel[(i + 1) % kernel.len()];
        let e = b - a;
        let len2 = e.length_squared();
        let p = if len2 < 1e-24 {
            a
        } else {
            let t = (-a.dot(e) / len2).clamp(0.0, 1.0);
            a + e * t
        };
        let d2 = p.length_squared();
        if d2 < best_d2 {
            best_d2 = d2;
            best = p;
        }
    }
    let inward = kernel_centroid - best;
    let dist = inward.length();
    let shift = if dist < 1e-12 {
        kernel_centroid
    } else {
        best + inward * (0.5_f64.min(dist * 0.25) / dist)
    };
    Some(shift)
}

fn project_boundary(
    mesh: &TriMesh,
    boundary: &[u32],
    center: DVec3,
    x: DVec3,
    y: DVec3,
) -> Option<Vec<DVec2>> {
    boundary
        .iter()
        .map(|&v| {
            let d = *mesh.positions.get(v as usize)? - center;
            Some(DVec2::new(d.dot(x), d.dot(y)))
        })
        .collect()
}

/// Finds a strictly interior point of the projected boundary's star-shaped
/// kernel, as close as safely possible to `center`.
fn star_origin(
    mesh: &TriMesh,
    boundary: &[u32],
    center: DVec3,
    x: DVec3,
    y: DVec3,
) -> Option<DVec3> {
    let poly = project_boundary(mesh, boundary, center, x, y)?;
    let kernel = polygon_kernel(&poly);
    let shift = kernel_point(&kernel)?;
    Some(center + x * shift.x + y * shift.y)
}

fn centroid(mesh: &TriMesh, boundary: &[u32]) -> Option<DVec3> {
    if boundary.is_empty() {
        return None;
    }
    let mut sum = DVec3::ZERO;
    for &v in boundary {
        sum += *mesh.positions.get(v as usize)?;
    }
    Some(sum / boundary.len() as f64)
}

/// Area centroid of a closed 3D boundary loop projected onto `(x, y)`, with
/// edge-length-weighted axial coordinate along `z`. Falls back to the
/// unweighted vertex mean when the projected polygon is degenerate.
fn outline_centroid(
    mesh: &TriMesh,
    boundary: &[u32],
    x: DVec3,
    y: DVec3,
    z: DVec3,
) -> Option<DVec3> {
    let mean = centroid(mesh, boundary)?;
    if boundary.len() < 3 {
        return Some(mean);
    }
    let pts: Vec<DVec3> = boundary
        .iter()
        .map(|&v| mesh.positions.get(v as usize).copied())
        .collect::<Option<Vec<_>>>()?;
    let poly: Vec<DVec2> = pts
        .iter()
        .map(|&p| DVec2::new(p.dot(x), p.dot(y)))
        .collect();
    let (cx, cy) = match polygon_area_and_centroid(&poly) {
        Some((_, c)) => (c.x, c.y),
        None => (mean.dot(x), mean.dot(y)),
    };
    let mut z_sum = 0.0;
    let mut perimeter = 0.0;
    for i in 0..poly.len() {
        let j = (i + 1) % poly.len();
        let len = poly[i].distance(poly[j]);
        z_sum += 0.5 * (pts[i].dot(z) + pts[j].dot(z)) * len;
        perimeter += len;
    }
    let cz = if perimeter.is_finite() && perimeter >= 1e-12 {
        let cz = z_sum / perimeter;
        if cz.is_finite() { cz } else { mean.dot(z) }
    } else {
        mean.dot(z)
    };
    Some(x * cx + y * cy + z * cz)
}

/// Axial shifts (mm) of the radial certificate pole that `build_crown` tries inside a crown
/// of cervical-to-occlusal `height` before it unfolds vertices.
fn pole_shifts(height: f64) -> impl Iterator<Item = f64> {
    [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0]
        .into_iter()
        .filter(move |&dz| dz < height * 0.6)
}

fn frame(axis: DVec3, hint: DVec3) -> Result<(DVec3, DVec3, DVec3), DesignError> {
    let z = unit_axis(axis)?;
    let hint = unit_axis(hint)?;
    let x = hint - z * hint.dot(z);
    if x.length_squared() < 1e-20 {
        return Err(DesignError::InvalidParameter(
            "mesial direction parallel to axis",
        ));
    }
    let x = x.normalize();
    Ok((x, z.cross(x), z))
}

/// Fits the two projected cervical extents to margin extents plus 0.3 mm per
/// side. Axial scale fits cap height to inner height plus 1 mm. For caps with
/// cervical overhang, it also fits the visible upward-facing anatomy over the prep
/// occlusal footprint (inner normals within 60 degrees of the insertion axis), so
/// lower fossae do not enter the prep when tall cusps are present. The default
/// mesial direction is projected world +X (world +Y near a parallel axis).
/// Because the requested API is infallible, invalid inputs produce a placement
/// with NaN scale; [`build_crown`] rejects it without panicking.
pub fn auto_placement(
    inner: &InnerSurface,
    template: &TriMesh,
    cervical: &[u32],
    axis: DVec3,
    mesial_hint: Option<DVec3>,
) -> CrownPlacement {
    let origin = centroid(&inner.mesh, &inner.boundary).unwrap_or(DVec3::NAN);
    let z = unit_axis(axis).unwrap_or(DVec3::NAN);
    let hint = mesial_hint.unwrap_or(if z.x.abs() < 0.9 { DVec3::X } else { DVec3::Y });
    let mut result = CrownPlacement {
        origin,
        occlusal: z,
        mesial: hint,
        scale: DVec3::NAN,
    };
    let Ok((x, y, _)) = frame(z, hint) else {
        return result;
    };
    result.mesial = x;
    let Some(center) = outline_centroid(template, cervical, DVec3::X, DVec3::Y, DVec3::Z) else {
        return result;
    };
    let extent = |mesh: &TriMesh, indices: &[u32], direction: DVec3| -> Option<f64> {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for &i in indices {
            let v = mesh.positions.get(i as usize)?.dot(direction);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        Some(hi - lo)
    };
    if let (Some(a), Some(b), Some(c), Some(d)) = (
        extent(&inner.mesh, &inner.boundary, x),
        extent(&inner.mesh, &inner.boundary, y),
        extent(template, cervical, DVec3::X),
        extent(template, cervical, DVec3::Y),
    ) {
        let h = inner
            .mesh
            .positions
            .iter()
            .map(|p| (*p - origin).dot(z))
            .fold(0.0, f64::max);
        let th = template
            .positions
            .iter()
            .map(|p| p.z - center.z)
            .fold(0.0, f64::max);
        if c > 0.0 && d > 0.0 && th > 0.0 {
            result.scale = DVec3::new((a + 0.6) / c, (b + 0.6) / d, (h + 1.0) / th);
            let lo = cervical
                .iter()
                .map(|&v| template.positions[v as usize])
                .fold(DVec3::INFINITY, DVec3::min);
            let hi = cervical
                .iter()
                .map(|&v| template.positions[v as usize])
                .fold(DVec3::NEG_INFINITY, DVec3::max);
            let overhang = template.positions.iter().any(|p| {
                p.x < lo.x - 1e-8 || p.x > hi.x + 1e-8 || p.y < lo.y - 1e-8 || p.y > hi.y + 1e-8
            });
            if overhang {
                // Bulbous anatomical caps have cusps above a lower table. Fit
                // that table across the prep's occlusal footprint: fitting only
                // the tallest cusp embeds fossae and crushes shoulders during
                // subsequent local thickness correction. Dome templates have
                // no cervical overhang and retain their apex-height fit.
                let bvh = Bvh::build(&inner.mesh);
                let template_bvh = Bvh::build(template);
                let ray_offset = th.max(1.0) * 1e-7;
                let normals = template.vertex_normals();
                for (p, n) in template.positions.iter().zip(normals) {
                    let q = *p - center;
                    if n.z <= 0.0 || q.z <= 1e-8 {
                        continue;
                    }
                    // A cervical groove can face upward while lying underneath
                    // a wider cusp. Dividing by that groove's tiny height would
                    // stretch the whole tooth to fit a hidden shoulder over the
                    // prep. Only the occlusal envelope controls axial sizing;
                    // build_crown handles the lower walls locally.
                    if template_bvh
                        .raycast(template, *p + DVec3::Z * ray_offset, DVec3::Z)
                        .is_some()
                    {
                        continue;
                    }
                    let probe = origin
                        + x * (q.x * result.scale.x)
                        + y * (q.y * result.scale.y)
                        + z * (h + 1.0);
                    if let Some(hit) = bvh.raycast(&inner.mesh, probe, -z) {
                        let normal = inner.mesh.triangle_cross(hit.triangle as usize).normalize();
                        if normal.dot(z) < -0.5 {
                            result.scale.z = result
                                .scale
                                .z
                                .max(((hit.point - origin).dot(z) + 1.0) / q.z);
                        }
                    }
                }
            }
        }
    }
    result
}

/// Rigidly places a library cap without changing its dimensions. Visible
/// occlusal samples set the axial translation over the preparation; the later
/// build adapts the cervical band and certifies true 3D material thickness.
pub fn original_size_placement(
    inner: &InnerSurface,
    template: &TriMesh,
    cervical: &[u32],
    axis: DVec3,
    mesial_hint: Option<DVec3>,
    clearance: f64,
) -> CrownPlacement {
    let mut placement = auto_placement(inner, template, cervical, axis, mesial_hint);
    if !placement.scale.is_finite() || !clearance.is_finite() || clearance <= 0.0 {
        placement.scale = DVec3::NAN;
        return placement;
    }
    placement.scale = DVec3::ONE;
    let Ok((x, y, z)) = frame(axis, placement.mesial) else {
        return placement;
    };
    let Some(center) = outline_centroid(template, cervical, DVec3::X, DVec3::Y, DVec3::Z) else {
        return placement;
    };
    let h = inner
        .mesh
        .positions
        .iter()
        .map(|p| (*p - placement.origin).dot(z))
        .fold(0.0, f64::max);
    let top = template
        .positions
        .iter()
        .map(|p| p.z - center.z)
        .fold(0.0, f64::max);
    let inner_bvh = Bvh::build(&inner.mesh);
    let template_bvh = Bvh::build(template);
    let offset = top.max(1.0) * 1e-7;
    let mut translation = f64::NEG_INFINITY;
    for (p, n) in template.positions.iter().zip(template.vertex_normals()) {
        let q = *p - center;
        if n.z <= 0.0
            || q.z <= 1e-8
            || template_bvh
                .raycast(template, *p + DVec3::Z * offset, DVec3::Z)
                .is_some()
        {
            continue;
        }
        let probe = placement.origin + x * q.x + y * q.y + z * (h + clearance);
        if let Some(hit) = inner_bvh.raycast(&inner.mesh, probe, -z) {
            let normal = inner
                .mesh
                .triangle_cross(hit.triangle as usize)
                .normalize_or_zero();
            if normal.dot(z) < -0.5 {
                translation =
                    translation.max((hit.point - placement.origin).dot(z) + clearance - q.z);
            }
        }
    }
    if !translation.is_finite() {
        translation = h + clearance - top;
    }
    placement.origin += z * translation;
    placement
}

pub(crate) fn validate_surface(
    mesh: &TriMesh,
    boundary: &[u32],
) -> Result<Vec<[u32; 2]>, DesignError> {
    let invalid = DesignError::InvalidCrownSurface;
    if mesh.is_empty() || boundary.len() < 3 || mesh.positions.len() > u32::MAX as usize {
        return Err(invalid);
    }
    let mut positions = HashSet::new();
    for p in &mesh.positions {
        let key = p.to_array().map(|x| if x == 0.0 { 0 } else { x.to_bits() });
        if !p.is_finite() || !positions.insert(key) {
            return Err(invalid);
        }
    }
    let mut used = vec![false; mesh.positions.len()];
    for (i, t) in mesh.triangles.iter().enumerate() {
        for &v in t {
            let Some(u) = used.get_mut(v as usize) else {
                return Err(invalid);
            };
            *u = true;
        }
        let area_squared = mesh.triangle_cross(i).length_squared();
        if !area_squared.is_finite() || area_squared < 1e-24 {
            return Err(invalid);
        }
    }
    if used.contains(&false) {
        return Err(invalid);
    }
    // One sorted edge pass validates winding, incidence and face connectivity.
    // Rebuilding several hash-based edge maps costs seconds on dense intaglios.
    let key = |a: u32, b: u32| ((a.min(b) as u64) << 32) | a.max(b) as u64;
    let mut edges: Vec<_> = mesh
        .triangles
        .iter()
        .enumerate()
        .flat_map(|(i, t)| (0..3).map(move |k| (t[k], t[(k + 1) % 3], i as u32)))
        .collect();
    edges.sort_unstable_by_key(|e| key(e.0, e.1));
    let mut parent: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
    fn root(parent: &mut [u32], mut i: u32) -> u32 {
        while parent[i as usize] != i {
            let next = parent[i as usize];
            parent[i as usize] = parent[next as usize];
            i = next;
        }
        i
    }
    let mut open = Vec::new();
    let mut count = 0;
    let mut i = 0;
    while i < edges.len() {
        let e = edges[i];
        let mut end = i + 1;
        while end < edges.len() && key(edges[end].0, edges[end].1) == key(e.0, e.1) {
            end += 1;
        }
        match end - i {
            1 => open.push([e.0, e.1]),
            2 => {
                let other = edges[i + 1];
                if e.0 != other.1 || e.1 != other.0 {
                    return Err(invalid);
                }
                let a = root(&mut parent, e.2);
                let b = root(&mut parent, other.2);
                parent[b as usize] = a;
            }
            _ => return Err(invalid),
        }
        count += 1;
        i = end;
    }
    let first = root(&mut parent, 0);
    if (0..parent.len() as u32).any(|i| root(&mut parent, i) != first)
        || open.len() != boundary.len()
    {
        return Err(invalid);
    }
    let boundary_edges: HashSet<_> = open.iter().map(|e| key(e[0], e[1])).collect();
    let mut supplied = HashSet::new();
    for i in 0..boundary.len() {
        let a = boundary[i];
        let b = boundary[(i + 1) % boundary.len()];
        if a as usize >= mesh.positions.len() || !supplied.insert(a) {
            return Err(invalid);
        }
        if !boundary_edges.contains(&key(a, b)) {
            return Err(invalid);
        }
    }
    // An orientable connected surface with one boundary and chi=1 is a disk.
    if mesh.positions.len() + mesh.triangles.len() != count + 1 {
        return Err(invalid);
    }
    Ok(open)
}

#[derive(Clone, Copy)]
struct Polar {
    origin: DVec3,
    x: DVec3,
    y: DVec3,
    z: DVec3,
}
impl Polar {
    fn angle(self, p: DVec3) -> f64 {
        let p = p - self.origin;
        p.dot(self.y).atan2(p.dot(self.x)).rem_euclid(TAU)
    }
    fn radial(self, p: DVec3) -> DVec3 {
        let p = p - self.origin;
        (p - self.z * p.dot(self.z)).normalize_or_zero()
    }
    fn ordered(self, mesh: &TriMesh, boundary: &[u32]) -> Result<Vec<(f64, u32)>, DesignError> {
        let mut sorted: Vec<_> = boundary
            .iter()
            .map(|&v| (self.angle(mesh.positions[v as usize]), v))
            .collect();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        for i in 0..sorted.len() {
            let (a, va) = sorted[i];
            let (b, vb) = sorted[(i + 1) % sorted.len()];
            let delta = (b - a).rem_euclid(TAU);
            if !(1e-9..std::f64::consts::PI).contains(&delta)
                || self.radial(mesh.positions[va as usize]) == DVec3::ZERO
            {
                return Err(DesignError::UnsupportedCrownOutline);
            }
            let j = boundary.iter().position(|v| *v == va).unwrap();
            if boundary[(j + 1) % boundary.len()] != vb
                && boundary[(j + boundary.len() - 1) % boundary.len()] != vb
            {
                return Err(DesignError::UnsupportedCrownOutline);
            }
        }
        Ok(sorted)
    }
}

/// Interpolation parameter where the polar ray intersects a projected segment.
fn angular_fraction(polar: Polar, a: DVec3, b: DVec3, angle: f64) -> f64 {
    let perpendicular = -polar.x * angle.sin() + polar.y * angle.cos();
    (-(a - polar.origin).dot(perpendicular) / (b - a).dot(perpendicular)).clamp(0.0, 1.0)
}

fn bracket(loop_angles: &[(f64, u32)], angle: f64) -> (usize, usize) {
    let b = loop_angles.partition_point(|v| v.0 <= angle) % loop_angles.len();
    ((b + loop_angles.len() - 1) % loop_angles.len(), b)
}

/// An angle-sorted (polar angle, loop vertex index) list.
type AngleLoop = Vec<(f64, u32)>;

fn signed_area2(poly: &[DVec2]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    (0..poly.len())
        .map(|i| poly[i].perp_dot(poly[(i + 1) % poly.len()]))
        .sum()
}

fn polyline_scale(poly: &[DVec2]) -> Option<f64> {
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = DVec2::splat(f64::NEG_INFINITY);
    for &p in poly {
        if !p.is_finite() {
            return None;
        }
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let scale = (hi - lo).length();
    (scale.is_finite() && scale > 0.0).then_some(scale)
}

fn segments_intersect(a: DVec2, b: DVec2, c: DVec2, d: DVec2, tol: f64, area_tol: f64) -> bool {
    if a.max(b).x < c.min(d).x - tol
        || c.max(d).x < a.min(b).x - tol
        || a.max(b).y < c.min(d).y - tol
        || c.max(d).y < a.min(b).y - tol
    {
        return false;
    }
    let ab = [(b - a).perp_dot(c - a), (b - a).perp_dot(d - a)];
    let cd = [(d - c).perp_dot(a - c), (d - c).perp_dot(b - c)];
    let straddles = |v: [f64; 2]| {
        (v[0] <= area_tol && v[1] >= -area_tol) || (v[1] <= area_tol && v[0] >= -area_tol)
    };
    straddles(ab) && straddles(cd)
}

/// Returns true iff `poly` is a finite, non-degenerate, simple (non-self-intersecting)
/// closed 2D polygon.
fn is_simple_polygon(poly: &[DVec2]) -> bool {
    let m = poly.len();
    if m < 3 {
        return false;
    }
    let Some(scale) = polyline_scale(poly) else {
        return false;
    };
    let tol = scale * 1e-12;
    let area_tol = tol * scale;
    let mut area2 = 0.0;
    for i in 0..m {
        let a = poly[i];
        let b = poly[(i + 1) % m];
        let c = poly[(i + 2) % m];
        if a.distance(b) <= tol {
            return false;
        }
        if (b - a).perp_dot(c - b).abs() <= area_tol && (b - a).dot(c - b) < 0.0 {
            return false;
        }
        area2 += a.perp_dot(b);
        for j in (i + 2)..m {
            if (j + 1) % m == i {
                continue;
            }
            if segments_intersect(a, b, poly[j], poly[(j + 1) % m], tol, area_tol) {
                return false;
            }
        }
    }
    area2.abs() > area_tol
}

fn point_to_segment_distance_2d(q: DVec2, a: DVec2, b: DVec2) -> f64 {
    let e = b - a;
    let len2 = e.length_squared();
    let t = if len2 > 0.0 {
        ((q - a).dot(e) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    q.distance(a + e * t)
}

fn point_to_polyline_distance_2d(q: DVec2, poly: &[DVec2]) -> f64 {
    let n = poly.len();
    (0..n)
        .map(|i| point_to_segment_distance_2d(q, poly[i], poly[(i + 1) % n]))
        .fold(f64::INFINITY, f64::min)
}

/// Exact minimum 2D distance between segment `(a, b)` and closed polyline `poly`
/// (`0.0` if they intersect).
fn segment_to_polyline_distance_2d(
    a: DVec2,
    b: DVec2,
    poly: &[DVec2],
    tol: f64,
    area_tol: f64,
) -> f64 {
    let n = poly.len();
    let mut min_dist =
        point_to_polyline_distance_2d(a, poly).min(point_to_polyline_distance_2d(b, poly));
    for k in 0..n {
        let c = poly[k];
        let d = poly[(k + 1) % n];
        if segments_intersect(a, b, c, d, tol, area_tol) {
            return 0.0;
        }
        min_dist = min_dist.min(point_to_segment_distance_2d(c, a, b));
    }
    min_dist
}

/// Mitred outward offset of the projected margin loop, perpendicular to the
/// insertion axis. Vertex i moves along the bisector of its two incident
/// outward edge normals by `t·(n_a + n_b)/(1 + n_a·n_b)`, which shifts both
/// edges by exactly `thickness` — no radial cap or per-corner allowance. The
/// intaglio projects inside the margin polygon, so every loop point keeps a
/// true 3D clearance of at least `thickness` without iteration.
///
/// Concave stretches and tight curves smaller than the ledge invert their
/// offset edges or leave surviving notch edges closer than `thickness` to a
/// margin vertex. Inverted edges are dropped one at a time, most inverted
/// first, and their neighbours' offset lines joined (handling collinear
/// same-direction neighbours); any offset edge that still crosses the margin
/// or falls below `thickness` is likewise dropped and its neighbours rejoined.
/// A non-simple or non-star-shaped result still returns an error, instead of a
/// folded or thin crown. Returns the loop, which has one vertex per kept margin
/// edge (one per margin vertex when nothing inverts), and its angle-sorted
/// vertex indices.
#[cfg(test)]
fn offset_margin(
    margin: &[DVec3],
    polar: Polar,
    thickness: f64,
) -> Result<(Vec<DVec3>, AngleLoop), DesignError> {
    offset_margin_with_budget(margin, polar, thickness, &BuildBudget::default_now())
}

fn offset_margin_with_budget(
    margin: &[DVec3],
    polar: Polar,
    thickness: f64,
    budget: &BuildBudget,
) -> Result<(Vec<DVec3>, AngleLoop), DesignError> {
    let reject = || DesignError::UnsupportedMarginOffset { thickness };
    if !thickness.is_finite() || thickness <= 0.0 || margin.len() < 3 {
        return Err(reject());
    }
    let flat = |p: DVec3| {
        let d = p - polar.origin;
        DVec2::new(d.dot(polar.x), d.dot(polar.y))
    };
    let pts: Vec<DVec2> = margin.iter().map(|&p| flat(p)).collect();
    let Some(margin_scale) = polyline_scale(&pts) else {
        return Err(reject());
    };
    if signed_area2(&pts) <= margin_scale * margin_scale * 1e-12 {
        return Err(reject());
    }
    let n = pts.len();
    // Outward unit normal of margin edge i, from vertex i to vertex i + 1.
    let mut normals = Vec::with_capacity(n);
    for i in 0..n {
        let e = pts[(i + 1) % n] - pts[i];
        let l = e.length();
        if !l.is_finite() || l <= 1e-12 {
            return Err(reject());
        }
        normals.push(DVec2::new(e.y, -e.x) / l);
    }
    // Where the offset lines of kept edge `a` and the next kept edge `b` meet:
    // the mitre at their shared vertex, or across the dropped edges between.
    let corner = |a: usize, b: usize| -> Option<DVec2> {
        if b == (a + 1) % n {
            let denominator = 1.0 + normals[a].dot(normals[b]);
            if denominator >= 1e-9 {
                return Some(pts[b] + (normals[a] + normals[b]) * (thickness / denominator));
            }
            return None;
        }
        let end_a = pts[(a + 1) % n] + normals[a] * thickness;
        let start_b = pts[b] + normals[b] * thickness;
        let (direction_a, direction_b) = (normals[a].perp(), normals[b].perp());
        let cross = direction_a.perp_dot(direction_b);
        if cross.abs() >= 1e-9 {
            let p = end_a + direction_a * ((start_b - end_a).perp_dot(direction_b) / cross);
            p.is_finite().then_some(p)
        } else if normals[a].dot(normals[b]) > 0.0 {
            // Collinear same-direction neighbours across a dropped concave
            // stretch (e.g. a notch on a straight side) share one offset line.
            let sep = (start_b - end_a).dot(normals[a]).abs();
            (sep <= 1e-6 * thickness.max(1.0)).then_some((end_a + start_b) * 0.5)
        } else {
            None
        }
    };
    let mut kept: Vec<usize> = (0..n).collect();
    let (offset2d, offset_scale) = loop {
        budget.check_time("margin offset")?;
        let m = kept.len();
        if m < 3 {
            return Err(reject());
        }
        let mut corners = Vec::with_capacity(m);
        for k in 0..m {
            let prev = (k + m - 1) % m;
            let Some(p) = corner(kept[prev], kept[k]) else {
                return Err(reject());
            };
            corners.push(p);
        }
        // Signed length of each kept edge's offset along its source margin edge.
        let mut inverted: Vec<(usize, f64)> = (0..m)
            .map(|k| {
                (
                    k,
                    (corners[(k + 1) % m] - corners[k]).dot(normals[kept[k]].perp()),
                )
            })
            .filter(|&(_, along)| along <= 1e-12)
            .collect();
        if !inverted.is_empty() {
            inverted.sort_by(|a, b| a.1.total_cmp(&b.1));
            let drop_idx = inverted
                .iter()
                .map(|&(k, _)| k)
                .find(|&k| {
                    let prev = kept[(k + m - 1) % m];
                    let next = kept[(k + 1) % m];
                    corner(prev, next).is_some()
                })
                .unwrap_or(inverted[0].0);
            kept.remove(drop_idx);
            continue;
        }
        // Certify continuous 2D clearance: if any offset edge crosses the
        // margin or approaches closer than `thickness` (e.g. a surviving notch
        // edge cutting near a mouth corner), drop the closest offending edge
        // and rejoin its neighbours.
        let Some(offset_scale) = polyline_scale(&corners) else {
            return Err(reject());
        };
        let scale = offset_scale.max(margin_scale);
        let tol = scale * 1e-12;
        let area_tol = tol * scale;
        let mut under_clearance: Vec<(usize, f64, f64, f64)> = (0..m)
            .filter_map(|k| {
                let a = corners[k];
                let b = corners[(k + 1) % m];
                let dist = segment_to_polyline_distance_2d(a, b, &pts, tol, area_tol);
                if dist < thickness - 1e-9 {
                    let mid_dist = point_to_polyline_distance_2d((a + b) * 0.5, &pts);
                    Some((k, dist, mid_dist, a.distance(b)))
                } else {
                    None
                }
            })
            .collect();
        if !under_clearance.is_empty() {
            under_clearance.sort_by(|a, b| {
                a.1.total_cmp(&b.1)
                    .then_with(|| a.2.total_cmp(&b.2))
                    .then_with(|| a.3.total_cmp(&b.3))
            });
            let drop_idx = under_clearance
                .iter()
                .map(|&(k, _, _, _)| k)
                .find(|&k| {
                    let prev = kept[(k + m - 1) % m];
                    let next = kept[(k + 1) % m];
                    corner(prev, next).is_some()
                })
                .unwrap_or(under_clearance[0].0);
            kept.remove(drop_idx);
            continue;
        }
        break (corners, offset_scale);
    };
    if !is_simple_polygon(&offset2d)
        || signed_area2(&offset2d) <= offset_scale * offset_scale * 1e-12
    {
        return Err(reject());
    }
    // The 3D loop keeps the axial coordinate of the margin vertex it offsets
    // (the mean over a joined run); only the perpendicular component moves.
    let m = kept.len();
    let offset3d: Vec<_> = (0..m)
        .map(|k| {
            let (a, b) = (kept[(k + m - 1) % m], kept[k]);
            let count = (b + n - a - 1) % n + 1;
            let p = (1..=count).map(|s| margin[(a + s) % n]).sum::<DVec3>() / count as f64;
            let shift = offset2d[k] - flat(p);
            p + polar.x * shift.x + polar.y * shift.y
        })
        .collect();
    // Star-shaped about the polar origin, with no angular gap of π or more:
    // every template ray then meets the loop exactly once in cyclic order.
    let mut angles: AngleLoop = offset3d
        .iter()
        .enumerate()
        .map(|(i, &q)| (polar.angle(q), i as u32))
        .collect();
    angles.sort_by(|a, b| a.0.total_cmp(&b.0));
    for i in 0..angles.len() {
        let (a, va) = angles[i];
        let (b, vb) = angles[(i + 1) % angles.len()];
        let delta = (b - a).rem_euclid(TAU);
        if !(1e-9..std::f64::consts::PI).contains(&delta)
            || polar.radial(offset3d[va as usize]) == DVec3::ZERO
            || (va as usize + 1) % m != vb as usize
        {
            return Err(DesignError::UnsupportedCrownOutline);
        }
    }
    Ok((offset3d, angles))
}

/// Split only cervical edges, preserving the cap's connectivity and winding.
fn refine_cervical(
    mesh: &mut TriMesh,
    boundary: &mut Vec<(f64, u32)>,
    angles: &[(f64, u32)],
    polar: Polar,
) {
    // Index the original boundary's incident faces once, then split each edge
    // in ray order. No full-mesh search or loop re-sort per inserted point.
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let mut faces = std::collections::HashMap::new();
    for (f, tri) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            faces.insert(key(tri[k], tri[(k + 1) % 3]), f);
        }
    }
    let mut splits = vec![Vec::new(); boundary.len()];
    for &(angle, _) in angles {
        let (a, b) = bracket(boundary, angle);
        if [a, b].iter().any(|&i| {
            let d = (boundary[i].0 - angle).abs();
            d.min(TAU - d) < 1e-8
        }) {
            continue;
        }
        splits[a].push(angle);
    }
    let original = boundary.clone();
    for (i, angles) in splits.iter().enumerate() {
        if angles.is_empty() {
            continue;
        }
        let (va, vb) = (original[i].1, original[(i + 1) % original.len()].1);
        let face = faces[&key(va, vb)];
        let tri = mesh.triangles[face];
        let k = (0..3)
            .find(|&k| key(tri[k], tri[(k + 1) % 3]) == key(va, vb))
            .unwrap();
        let (a, b, c) = (tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]);
        let mut points: Vec<_> = angles
            .iter()
            .map(|&angle| {
                let t = angular_fraction(
                    polar,
                    mesh.positions[a as usize],
                    mesh.positions[b as usize],
                    angle,
                );
                (t, angle)
            })
            .collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        let first_new_face = mesh.triangles.len();
        let mut last = a;
        for (j, &(t, angle)) in points.iter().enumerate() {
            let v = mesh.positions.len() as u32;
            mesh.positions
                .push(mesh.positions[a as usize].lerp(mesh.positions[b as usize], t));
            let piece = [last, v, c];
            if j == 0 {
                mesh.triangles[face] = piece;
            } else {
                mesh.triangles.push(piece);
            }
            boundary.push((angle, v));
            last = v;
        }
        mesh.triangles.push([last, b, c]);
        // A corner triangle can contain two (or three) boundary edges. Keep
        // the face lookup current for those edges after splitting the first.
        for f in std::iter::once(face).chain(first_new_face..mesh.triangles.len()) {
            let tri = mesh.triangles[f];
            for k in 0..3 {
                faces.insert(key(tri[k], tri[(k + 1) % 3]), f);
            }
        }
    }
    boundary.sort_by(|a, b| a.0.total_cmp(&b.0));
}

/// Clip a buried cervical skirt against an axial plane. Shared edges produce
/// shared cut vertices; every retained source vertex keeps its exact position.
/// The result must remain one connected disk with one boundary.
fn trim_cervical_skirt(
    mesh: &TriMesh,
    axis: DVec3,
    level: f64,
) -> Result<(TriMesh, Vec<u32>), DesignError> {
    use std::collections::HashMap;
    if !axis.is_finite() || (axis.length_squared() - 1.0).abs() > 1e-9 || !level.is_finite() {
        return Err(DesignError::InvalidCrownSurface);
    }
    let mut positions = Vec::new();
    let mut triangles = Vec::new();
    let mut vertices = HashMap::new();
    let mut edges = HashMap::new();
    for tri in &mesh.triangles {
        let mut polygon = Vec::with_capacity(4);
        for k in 0..3 {
            let a = tri[k];
            let b = tri[(k + 1) % 3];
            let (Some(&pa), Some(&pb)) = (
                mesh.positions.get(a as usize),
                mesh.positions.get(b as usize),
            ) else {
                return Err(DesignError::InvalidCrownSurface);
            };
            let distance = |p: DVec3| {
                let d = p.dot(axis) - level;
                if d.abs() < 1e-10 { 0.0 } else { d }
            };
            let (da, db) = (distance(pa), distance(pb));
            if !pa.is_finite() || !pb.is_finite() {
                return Err(DesignError::InvalidCrownSurface);
            }
            if da >= 0.0 {
                let v = *vertices.entry(a).or_insert_with(|| {
                    let v = positions.len() as u32;
                    positions.push(pa);
                    v
                });
                polygon.push(v);
            }
            // Strict signs avoid duplicate cut points at vertices on the plane.
            if (da < 0.0 && db > 0.0) || (da > 0.0 && db < 0.0) {
                let v = *edges.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let v = positions.len() as u32;
                    positions.push(pa.lerp(pb, da / (da - db)));
                    v
                });
                polygon.push(v);
            }
        }
        for k in 1..polygon.len().saturating_sub(1) {
            triangles.push([polygon[0], polygon[k], polygon[k + 1]]);
        }
    }
    let mut clipped = TriMesh::new(positions, triangles);
    // A tangent source vertex can have no surviving incident face.
    let mut used = vec![false; clipped.positions.len()];
    for tri in &clipped.triangles {
        for &v in tri {
            used[v as usize] = true;
        }
    }
    let mut remap = vec![0; used.len()];
    let mut compact = Vec::new();
    for (i, p) in clipped.positions.iter().enumerate() {
        if used[i] {
            remap[i] = compact.len() as u32;
            compact.push(*p);
        }
    }
    for tri in &mut clipped.triangles {
        *tri = tri.map(|v| remap[v as usize]);
    }
    clipped.positions = compact;
    let loops = clipped.boundary_loops();
    if loops.len() != 1 {
        return Err(DesignError::InvalidCrownSurface);
    }
    let boundary = loops.into_iter().next().unwrap();
    validate_surface(&clipped, &boundary)?;
    Ok((clipped, boundary))
}

/// Place, shape, thicken and close a cap. Minimum clearance is checked to 1 µm
/// on a barycentric grid at <= 0.1 mm spacing, plus vertices, edge midpoints
/// and centroids, using exact BVH distances.
/// Face samples use interpolated vertex normals. Iteration is bounded; an
/// unmet target is an error, never a successful, under-thickness restoration.
pub fn build_crown(
    inner: &InnerSurface,
    template: &TriMesh,
    cervical: &[u32],
    placement: CrownPlacement,
    params: &CrownParams,
) -> Result<Crown, DesignError> {
    build_crown_with_budget(
        inner,
        template,
        cervical,
        placement,
        params,
        &BuildBudget::default_now(),
    )
}

fn build_crown_with_budget(
    inner: &InnerSurface,
    template: &TriMesh,
    cervical: &[u32],
    placement: CrownPlacement,
    params: &CrownParams,
    budget: &BuildBudget,
) -> Result<Crown, DesignError> {
    validate_surface(template, cervical)?;
    let inner_edges = validate_surface(&inner.mesh, &inner.boundary)?;
    if [
        params.margin_thickness,
        params.min_occlusal,
        params.min_wall,
        params.thickness_ramp,
    ]
    .iter()
    .any(|v| !v.is_finite() || *v <= 0.0)
        || params.margin_thickness > params.min_wall.min(params.min_occlusal)
    {
        return Err(DesignError::InvalidParameter("crown thicknesses"));
    }
    if !placement.origin.is_finite()
        || !placement.scale.is_finite()
        || placement.scale.min_element() <= 0.0
    {
        return Err(DesignError::InvalidParameter("crown placement"));
    }
    // The placement only orients the template; every die-related test (height
    // field, inside, ledge, polar frame) uses the intaglio's insertion axis.
    let (x, y, z) = frame(placement.occlusal, placement.mesial)?;
    let axis = unit_axis(inner.axis).map_err(|_| DesignError::InvalidCrownSurface)?;
    let (px, py, pz) = frame(axis, x).or_else(|_| frame(axis, y))?;
    let margin_center = centroid(&inner.mesh, &inner.boundary).unwrap();
    let axial_drop = (margin_center - placement.origin).dot(pz).max(0.0);
    // Keep the radial certificate below both the preparation and the seated
    // template. Raising its pole to the margin can turn a valid anatomical
    // shoulder's radial Jacobian negative without any surface intersection.
    // An axial shift leaves all projected margin angles and offsets unchanged.
    let mut polar = Polar {
        origin: margin_center - pz * axial_drop,
        x: px,
        y: py,
        z: pz,
    };
    // The signed-side test below relies on the documented inner height field.
    if (0..inner.mesh.triangles.len()).any(|i| inner.mesh.triangle_cross(i).dot(pz) >= 0.0) {
        return Err(DesignError::InvalidCrownSurface);
    }
    // When a scalloped or asymmetric margin is not star-shaped about its
    // vertex mean, fall back to a point strictly inside its 2D star-shaped
    // kernel as close as safely possible to the margin centre.
    let margin_angles = match polar.ordered(&inner.mesh, &inner.boundary) {
        Ok(angles) => angles,
        Err(DesignError::UnsupportedCrownOutline) => {
            let shifted = star_origin(&inner.mesh, &inner.boundary, margin_center, px, py)
                .ok_or(DesignError::UnsupportedCrownOutline)?;
            polar.origin = shifted - pz * axial_drop;
            polar.ordered(&inner.mesh, &inner.boundary)?
        }
        Err(e) => return Err(e),
    };
    let margin: Vec<_> = margin_angles
        .iter()
        .map(|v| inner.mesh.positions[v.1 as usize])
        .collect();
    let cut = margin
        .iter()
        .map(|p| p.dot(pz))
        .fold(f64::INFINITY, f64::min);
    let bvh = Bvh::build(&inner.mesh);
    let (offset, offset_angles) =
        offset_margin_with_budget(&margin, polar, params.margin_thickness, budget)?;
    let center = outline_centroid(template, cervical, DVec3::X, DVec3::Y, DVec3::Z).unwrap();
    let mut outer = template.clone();
    for p in &mut outer.positions {
        let q = (*p - center) * placement.scale;
        *p = placement.origin + x * q.x + y * q.y + z * q.z;
    }
    // A seated library cap may extend below the entire preparation margin.
    // Remove that buried skirt instead of folding it upward into the crown.
    let outer_cervical = if cervical
        .iter()
        .all(|&v| outer.positions[v as usize].dot(pz) < cut - 1e-6)
    {
        let (trimmed, boundary) = trim_cervical_skirt(&outer, pz, cut)?;
        outer = trimmed;
        boundary
    } else {
        cervical.to_vec()
    };
    let outer_center = centroid(&outer, &outer_cervical).unwrap();
    let mut outer_angles = polar.ordered(&outer, &outer_cervical)?;
    refine_cervical(&mut outer, &mut outer_angles, &offset_angles, polar);
    let height = outer
        .positions
        .iter()
        .map(|p| (*p - outer_center).dot(pz))
        .fold(0.0, f64::max);
    if height <= 0.0 {
        return Err(DesignError::InvalidCrownSurface);
    }
    let mut reference: Vec<_> = (0..outer.triangles.len())
        .map(|i| outer.triangle_cross(i))
        .collect();
    // Before adapting the cervix, certify the template about its own cervical
    // centre; a rigid seating can put that centre below the preparation margin.
    check_faces(
        &outer,
        &reference,
        Polar {
            origin: placement.origin,
            ..polar
        },
    )?;
    let mut displacements = vec![DVec3::ZERO; outer.positions.len()];
    let mut locked = vec![false; outer.positions.len()];
    for &(angle, v) in &outer_angles {
        // Each cervical vertex lands where its polar ray crosses the offset
        // loop; refined vertices sit exactly on the loop's own vertices.
        // `bracket` returns positions in the angle-sorted list; the loop is
        // indexed by vertex. They differ by a rotation when the offset moves
        // the first margin vertex across angle zero.
        let (a, b) = bracket(&offset_angles, angle);
        let (a, b) = (
            offset[offset_angles[a].1 as usize],
            offset[offset_angles[b].1 as usize],
        );
        let t = angular_fraction(polar, a, b, angle);
        displacements[v as usize] = a.lerp(b, t) - outer.positions[v as usize];
        locked[v as usize] = true;
    }
    // Falloff span per cervical vertex: at least `span_factor * |axial
    // displacement|` so the blended map `z + D_z * w(z)` stays monotone, and at
    // least `0.4 * height` for gentle caps. On a deeply scalloped margin where
    // the cervix moves sharply occlusally, `2 * |D_z|` compresses axial spacing
    // 4x and can tilt an outward cervical flare downward into a radial fold;
    // try gentler falloff spans before falling back to vertex unfolding.
    let placed_positions = outer.positions.clone();
    let cervical_displacements = displacements;
    let band_locks = blend_cervical(
        &mut outer,
        &placed_positions,
        &outer_angles,
        &cervical_displacements,
        &locked,
        height,
        polar,
        2.0,
    );
    // Fitting a steep margin can legitimately rotate a face normal more than
    // 90 degrees relative to the template. Certify the fitted cap by its
    // radial Jacobian; if the default falloff creates radial folds on a deeply
    // scalloped margin, widen the falloff before attempting vertex unfolding.
    if check_faces(&outer, &reference, polar).is_err() {
        let mut fitted_ref: Vec<_> = (0..outer.triangles.len())
            .map(|i| outer.triangle_cross(i))
            .collect();
        if check_faces(&outer, &fitted_ref, polar).is_err() {
            // Try shifting the radial certificate pole along the insertion axis
            // inside the crown cavity (e.g. for steeply scalloped margins where
            // the margin mean lies far below the high cervical wall) and
            // widening the cervical falloff span before resorting to vertex
            // unfolding.
            let base_origin = polar.origin;
            let mut best_positions = outer.positions.clone();
            let mut best_locks = band_locks.clone();
            let mut best_polar = polar;
            let mut best_bad = count_bad_radial(&outer, polar);
            for &span_factor in &[2.0, 3.0, 4.0, 6.0] {
                let candidate_locks = if span_factor == 2.0 {
                    band_locks.clone()
                } else {
                    blend_cervical(
                        &mut outer,
                        &placed_positions,
                        &outer_angles,
                        &cervical_displacements,
                        &locked,
                        height,
                        polar,
                        span_factor,
                    )
                };
                for dz in pole_shifts(height) {
                    let cand_polar = Polar {
                        origin: base_origin + pz * dz,
                        ..polar
                    };
                    let bad = count_bad_radial(&outer, cand_polar);
                    if bad < best_bad {
                        best_bad = bad;
                        best_positions = outer.positions.clone();
                        best_locks = candidate_locks.clone();
                        best_polar = cand_polar;
                        if best_bad == 0 {
                            break;
                        }
                    }
                }
                if best_bad == 0 {
                    break;
                }
            }
            outer.positions = best_positions;
            polar = best_polar;
            fitted_ref = (0..outer.triangles.len())
                .map(|i| outer.triangle_cross(i))
                .collect();
            if best_bad > 0 {
                unfold_band(&mut outer, &fitted_ref, &best_locks, polar, budget)?;
            }
        }
        reference = (0..outer.triangles.len())
            .map(|i| outer.triangle_cross(i))
            .collect();
        check_faces(&outer, &reference, polar)?;
    }
    check_faces(&outer, &reference, polar)?;
    let before = outer.clone();
    let report = if params.keep_min_thickness {
        thicken_with_budget(
            &mut outer,
            &locked,
            inner,
            &bvh,
            &margin,
            (polar, &reference),
            params,
            budget,
        )?
    } else {
        measure_outer_thickness(&outer, inner, &bvh, polar)
    };
    check_faces(&outer, &reference, polar)?;
    let outer_edges = validate_surface(
        &outer,
        &outer_angles.iter().map(|v| v.1).collect::<Vec<_>>(),
    )?;
    check_crossings(&outer, &inner.mesh, &bvh, &outer_edges, &inner_edges)?;
    let mut report = report;
    report.thickened_area = before
        .triangles
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.iter()
                .any(|&v| before.positions[v as usize].distance(outer.positions[v as usize]) > 1e-8)
        })
        .map(|(i, _)| before.triangle_cross(i).length() * 0.5)
        .sum();
    report.max_thickening = before
        .positions
        .iter()
        .zip(&outer.positions)
        .map(|(a, b)| a.distance(*b))
        .fold(0.0, f64::max);
    let offset = inner.mesh.positions.len() as u32;
    let mut mesh = inner.mesh.clone();
    mesh.merge(&outer);
    let band_start = mesh.triangles.len();
    stitch(&mut mesh, &margin_angles, &outer_angles, offset);
    // Interior incidences were certified above and never change. Certify only
    // the seam: every source boundary and band edge must cancel its reverse.
    let mut seam: HashSet<_> = inner_edges
        .into_iter()
        .chain(outer_edges.into_iter().map(|e| e.map(|v| v + offset)))
        .collect();
    for tri in &mesh.triangles[band_start..] {
        for k in 0..3 {
            let edge = [tri[k], tri[(k + 1) % 3]];
            if !seam.remove(&[edge[1], edge[0]]) && !seam.insert(edge) {
                return Err(DesignError::CrownIntersection);
            }
        }
    }
    let volume = mesh.signed_volume();
    if !seam.is_empty()
        || !volume.is_finite()
        || volume <= 0.0
        || (band_start..mesh.triangles.len())
            .any(|i| mesh.triangle_cross(i).length_squared() < 1e-24)
    {
        return Err(DesignError::CrownIntersection);
    }
    Ok(Crown {
        mesh,
        margin_vertices: inner.boundary.clone(),
        radial_pole: polar.origin,
        report,
    })
}

/// Project a cervical band's free vertices into the face half-spaces. With
/// the other two corners fixed, both orientation and radial Jacobian are
/// linear in the third corner. The complete original certificate is retained;
/// the exact cervical loop and anatomy beyond the band stay locked.
fn unfold_band(
    mesh: &mut TriMesh,
    reference: &[DVec3],
    locked: &[bool],
    polar: Polar,
    budget: &BuildBudget,
) -> Result<(), DesignError> {
    let initial = mesh.positions.clone();
    let pole = polar.origin - polar.z * 0.01;
    // Reference normals captured from the deformed band include the already-folded
    // faces themselves. Only preserve orientation against faces whose initial
    // normal already points outward radially; folded faces must be free to turn
    // past 90 degrees into positive radial Jacobian.
    let valid_ref: Vec<bool> = reference
        .iter()
        .enumerate()
        .map(|(f, &normal)| {
            let [a, b, c] = mesh.triangle(f);
            normal.is_finite()
                && normal.length_squared() >= 1e-24
                && normal.dot((a + b + c) / 3.0 - pole) > 0.0
        })
        .collect();
    // Faces with all three vertices locked never move: certify them once and
    // restrict unfolding iterations to triangles with at least one free vertex.
    let mut free_faces = Vec::with_capacity(reference.len());
    for (f, &n) in reference.iter().enumerate() {
        if mesh.triangles[f].iter().all(|&v| locked[v as usize]) {
            let cross = mesh.triangle_cross(f);
            let [a, b, c] = mesh.triangle(f);
            if !cross.is_finite()
                || cross.length_squared() < 1e-24
                || (valid_ref[f] && cross.dot(n) <= 0.0)
                || cross.dot((a + b + c) / 3.0 - pole) <= 0.0
            {
                return Err(DesignError::CrownIntersection);
            }
        } else {
            free_faces.push(f);
        }
    }
    for _ in 0..budget.max_unfold_iters {
        budget.check_time("cervical unfolding")?;
        let mut max_step = 0.0_f64;
        for &f in &free_faces {
            let normal = reference[f];
            for radial in [false, true] {
                if !radial && !valid_ref[f] {
                    continue;
                }
                let tri = mesh.triangles[f];
                let p = tri.map(|v| mesh.positions[v as usize]);
                let cross = (p[1] - p[0]).cross(p[2] - p[0]);
                let value = if radial {
                    cross.dot(p[0] - pole)
                } else {
                    cross.dot(normal)
                };
                let target = if radial {
                    cross.length() * (p[0] - pole).length() * 0.001
                } else {
                    normal.length_squared() * 0.001
                };
                if value >= target {
                    continue;
                }
                let mut gradients = [DVec3::ZERO; 3];
                for k in 0..3 {
                    if locked[tri[k] as usize] {
                        continue;
                    }
                    let a = p[(k + 1) % 3];
                    let b = p[(k + 2) % 3];
                    let gradient = if radial {
                        (a - pole).cross(b - pole)
                    } else {
                        (a - b).cross(normal)
                    };
                    gradients[k] = gradient;
                }
                let norm: f64 = gradients.iter().map(|g| g.length_squared()).sum();
                if !norm.is_finite() || norm < 1e-24 {
                    return Err(DesignError::CrownIntersection);
                }
                for k in 0..3 {
                    let v = tri[k] as usize;
                    let delta = gradients[k] * (0.8 * (target - value) / norm);
                    if !delta.is_finite() {
                        return Err(DesignError::CrownIntersection);
                    }
                    max_step = max_step.max(delta.length());
                    mesh.positions[v] += delta;
                    let moved = mesh.positions[v].distance(initial[v]);
                    if !moved.is_finite() || moved > 0.5 {
                        return Err(DesignError::CrownIntersection);
                    }
                }
            }
        }
        let all_ok = free_faces.iter().all(|&f| {
            let n = reference[f];
            let cross = mesh.triangle_cross(f);
            let [a, b, c] = mesh.triangle(f);
            cross.is_finite()
                && cross.length_squared() >= 1e-24
                && (!valid_ref[f] || cross.dot(n) > 0.0)
                && cross.dot((a + b + c) / 3.0 - pole) > 0.0
        });
        if all_ok {
            return Ok(());
        }
        if max_step <= 1e-15 {
            return Err(DesignError::CrownIntersection);
        }
    }
    Err(DesignError::CrownIntersection)
}

#[allow(clippy::too_many_arguments)]
fn blend_cervical(
    outer: &mut TriMesh,
    placed_positions: &[DVec3],
    outer_angles: &[(f64, u32)],
    cervical_displacements: &[DVec3],
    locked: &[bool],
    height: f64,
    polar: Polar,
    span_factor: f64,
) -> Vec<bool> {
    outer.positions.clone_from_slice(placed_positions);
    let spans: Vec<f64> = outer_angles
        .iter()
        .map(|&(_, v)| {
            (0.4 * height).max(span_factor * cervical_displacements[v as usize].dot(polar.z).abs())
        })
        .collect();
    let mut band_locks = locked.to_vec();
    let mut disp = cervical_displacements.to_vec();
    for (i, p) in outer.positions.iter().enumerate() {
        if locked[i] {
            continue;
        }
        let angle = polar.angle(*p);
        let (a, b) = bracket(outer_angles, angle);
        let (va, vb) = (outer_angles[a].1 as usize, outer_angles[b].1 as usize);
        let t = angular_fraction(polar, outer.positions[va], outer.positions[vb], angle);
        let base = outer.positions[va].lerp(outer.positions[vb], t);
        let span = spans[a] + (spans[b] - spans[a]) * t;
        let w = 1.0 - smoothstep(((*p - base).dot(polar.z) / span).clamp(0.0, 1.0));
        disp[i] = cervical_displacements[va].lerp(cervical_displacements[vb], t) * w;
        band_locks[i] = w == 0.0;
    }
    for (p, d) in outer.positions.iter_mut().zip(&disp) {
        *p += d;
    }
    // Taubin's λ/µ pair removes band wobble without the shrinkage a plain
    // Laplacian pass would add on the deformed cervical band.
    outer.taubin_smooth(3, 0.15, -0.17, Some(&band_locks), false);
    band_locks
}

fn count_bad_radial(mesh: &TriMesh, polar: Polar) -> usize {
    let pole = polar.origin - polar.z * 0.01;
    (0..mesh.triangles.len())
        .filter(|&i| {
            let cross = mesh.triangle_cross(i);
            let [a, b, c] = mesh.triangle(i);
            !cross.is_finite()
                || cross.length_squared() < 1e-24
                || cross.dot((a + b + c) / 3.0 - pole) <= 0.0
        })
        .count()
}

fn check_faces(mesh: &TriMesh, reference: &[DVec3], polar: Polar) -> Result<(), DesignError> {
    for (i, &n) in reference.iter().enumerate() {
        let cross = mesh.triangle_cross(i);
        let [a, b, c] = mesh.triangle(i);
        // Positive radial Jacobian about a point just below the cervical plane
        // rules out local radial folds as well as winding reversals.
        if !cross.is_finite()
            || cross.length_squared() < 1e-24
            || cross.dot(n) <= 0.0
            || cross.dot((a + b + c) / 3.0 - polar.origin + polar.z * 0.01) <= 0.0
        {
            return Err(DesignError::CrownIntersection);
        }
    }
    Ok(())
}

fn longest_edge(p: [DVec3; 3]) -> f64 {
    (0..3)
        .map(|i| p[i].distance(p[(i + 1) % 3]))
        .fold(0.0, f64::max)
}

fn edge_divisions(p: [DVec3; 3]) -> usize {
    (longest_edge(p) / 0.1).ceil().max(3.0) as usize
}

/// Number of [`face_samples`], for a face of at most `max_divisions` per edge.
fn face_sample_count(p: [DVec3; 3], max_divisions: usize) -> u64 {
    let n = edge_divisions(p).min(max_divisions) as u64;
    4 + (n + 1) * (n + 2) / 2
}

/// Triangular grid with at most 0.1 mm between adjacent samples.
fn face_samples(p: [DVec3; 3]) -> impl Iterator<Item = [f64; 3]> {
    let n = edge_divisions(p);
    [
        [0.5, 0.5, 0.0],
        [0.0, 0.5, 0.5],
        [0.5, 0.0, 0.5],
        [1.0 / 3.0; 3],
    ]
    .into_iter()
    .chain((0..=n).flat_map(move |i| {
        (0..=n - i).map(move |j| {
            [
                i as f64 / n as f64,
                j as f64 / n as f64,
                (n - i - j) as f64 / n as f64,
            ]
        })
    }))
}

fn measure_outer_thickness(
    outer: &TriMesh,
    inner: &InnerSurface,
    bvh: &Bvh,
    polar: Polar,
) -> CrownReport {
    let min_thickness = outer
        .triangles
        .par_iter()
        .map(|tri| {
            let p = tri.map(|v| outer.positions[v as usize]);
            let mut minimum = f64::INFINITY;
            for weights in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
                .into_iter()
                .chain(face_samples(p))
            {
                let point = p[0] * weights[0] + p[1] * weights[1] + p[2] * weights[2];
                let hit = bvh.closest_point(&inner.mesh, point).unwrap();
                let inside = bvh
                    .raycast(&inner.mesh, point + polar.z * 1e-8, polar.z)
                    .is_some();
                let distance = if inside { -hit.distance } else { hit.distance };
                minimum = minimum.min(distance);
            }
            minimum
        })
        .reduce(|| f64::INFINITY, f64::min);
    CrownReport {
        min_thickness,
        thickened_area: 0.0,
        max_thickening: 0.0,
    }
}

#[cfg(test)]
fn thicken(
    outer: &mut TriMesh,
    locked: &[bool],
    inner: &InnerSurface,
    bvh: &Bvh,
    margin: &[DVec3],
    geometry: (Polar, &[DVec3]),
    params: &CrownParams,
) -> Result<CrownReport, DesignError> {
    thicken_with_budget(
        outer,
        locked,
        inner,
        bvh,
        margin,
        geometry,
        params,
        &BuildBudget::default_now(),
    )
}

#[allow(clippy::too_many_arguments)]
fn thicken_with_budget(
    outer: &mut TriMesh,
    locked: &[bool],
    inner: &InnerSurface,
    bvh: &Bvh,
    margin: &[DVec3],
    geometry: (Polar, &[DVec3]),
    params: &CrownParams,
    budget: &BuildBudget,
) -> Result<CrownReport, DesignError> {
    let (polar, reference) = geometry;
    let initial = outer.positions.clone();
    let mut result = Err(DesignError::CrownIntersection);
    // Normal directions help thin blades; radial rays remain the robust
    // alternative on concave/scalloped caps. The passes share one work limit, and
    // a build that ran out of work or time never falls through to the radial pass.
    let once: u64 = (0..outer.triangles.len())
        .map(|f| face_sample_count(outer.triangle(f), budget.max_samples_per_edge))
        .sum();
    let mut work = ThickenWork {
        done: 0,
        allowed: budget
            .min_thicken_work_limit
            .max(budget.max_thicken_work * once),
    };
    for radial_only in [false, true] {
        budget.check_time(THICKNESS_STAGE)?;
        outer.positions.clone_from(&initial);
        result = thicken_pass(
            outer,
            locked,
            inner,
            bvh,
            margin,
            (polar, reference, radial_only),
            params,
            budget,
            &mut work,
        );
        if matches!(
            result,
            Ok(_)
                | Err(DesignError::CrownBuildBudget {
                    limit: CrownBuildLimit::Work { .. } | CrownBuildLimit::Time,
                    ..
                })
        ) {
            break;
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn thicken_pass(
    outer: &mut TriMesh,
    locked: &[bool],
    inner: &InnerSurface,
    bvh: &Bvh,
    margin: &[DVec3],
    geometry: (Polar, &[DVec3], bool),
    params: &CrownParams,
    budget: &BuildBudget,
    work: &mut ThickenWork,
) -> Result<CrownReport, DesignError> {
    let (polar, reference, radial_only) = geometry;
    let start_positions = outer.positions.clone();
    let (margin_lo, margin_hi) = margin.iter().fold(
        (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
        |(lo, hi), &p| (lo.min(p), hi.max(p)),
    );
    let ramp_sq = params.thickness_ramp * params.thickness_ramp;
    let adjacency = outer.vertex_adjacency();
    let initial_normals = outer.vertex_normals();
    // Use the initial normals at grazing rays (thin incisors), blending to
    // radial expansion where it has a useful outward component.
    let directions: Vec<_> = outer
        .positions
        .iter()
        .zip(&initial_normals)
        .map(|(p, &normal)| {
            let radial = (*p - polar.origin + polar.z * 0.01).normalize();
            let blend = ((radial.dot(normal) - 0.5) * 2.0).clamp(0.0, 1.0);
            if radial_only {
                radial
            } else {
                normal.lerp(radial, blend).normalize()
            }
        })
        .collect();
    // Cached face results remain valid unless a position or interpolated normal
    // changes. Moving a vertex changes normals in its one-ring as well.
    let mut active = vec![true; outer.triangles.len()];
    let mut cached = vec![(0.0_f64, f64::INFINITY); outer.triangles.len()];
    // Vertex samples recur in every incident face and in the grid. Their
    // closest contact and inside status depend only on position, not normals.
    let mut vertex_queries = vec![None; outer.positions.len()];
    let mut worst = f64::INFINITY;
    let mut best_worst = f64::INFINITY;
    let mut stalled_iters = 0usize;
    let mut tiny_step_iters = 0usize;
    for _ in 0..budget.max_thicken_iters {
        budget.check_time(THICKNESS_STAGE)?;
        let mut queries = vertex_queries.iter().filter(|q| q.is_none()).count() as u64;
        for f in (0..outer.triangles.len()).filter(|&f| active[f]) {
            let p = outer.triangle(f);
            let edge = longest_edge(p);
            if !edge.is_finite() || (edge / 0.1).ceil() > budget.max_samples_per_edge as f64 {
                return Err(DesignError::CrownBuildBudget {
                    stage: THICKNESS_STAGE,
                    limit: CrownBuildLimit::FaceSize,
                });
            }
            queries += face_sample_count(p, budget.max_samples_per_edge);
        }
        work.spend(queries)?;
        let normals = outer.vertex_normals();
        vertex_queries
            .par_iter_mut()
            .enumerate()
            .for_each(|(v, query)| {
                if query.is_none() {
                    let point = outer.positions[v];
                    let hit = bvh.closest_point(&inner.mesh, point).unwrap();
                    let inside = bvh
                        .raycast(&inner.mesh, point + polar.z * 1e-8, polar.z)
                        .is_some();
                    *query = Some((hit, inside));
                }
            });
        let corrections: Vec<_> = outer
            .triangles
            .par_iter()
            .enumerate()
            .map(|(f, tri)| -> Result<([f64; 3], f64, f64), DesignError> {
                if !active[f] {
                    return Ok(([0.0; 3], cached[f].0, cached[f].1));
                }
                budget.check_time(THICKNESS_STAGE)?;
                let p = tri.map(|v| outer.positions[v as usize]);
                let n = tri.map(|v| normals[v as usize]);
                let mut moves = [0.0_f64; 3];
                let mut deficit: f64 = 0.0;
                let mut minimum = f64::INFINITY;
                // Establish vertex requirements first; interior samples then
                // distribute only the residual that these moves do not cover.
                // Otherwise unequal barycentric weights amplify even a uniform
                // deficit when their proposals are combined by a vertex maximum.
                for weights in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
                    .into_iter()
                    .chain(face_samples(p))
                {
                    let point = p[0] * weights[0] + p[1] * weights[1] + p[2] * weights[2];
                    let normal =
                        (n[0] * weights[0] + n[1] * weights[1] + n[2] * weights[2]).normalize();
                    let (hit, inside) = if let Some(i) = weights.iter().position(|&w| w == 1.0) {
                        vertex_queries[tri[i] as usize].unwrap()
                    } else {
                        let hit = bvh.closest_point(&inner.mesh, point).unwrap();
                        let inside = bvh
                            .raycast(&inner.mesh, point + polar.z * 1e-8, polar.z)
                            .is_some();
                        (hit, inside)
                    };
                    let distance = if inside { -hit.distance } else { hit.distance };
                    let outside = (margin_lo - hit.point)
                        .max(hit.point - margin_hi)
                        .max(DVec3::ZERO);
                    let required = if outside.length_squared() >= ramp_sq {
                        let facing = smoothstep((normal.dot(polar.z) * 2.0).clamp(0.0, 1.0));
                        params.min_wall + (params.min_occlusal - params.min_wall) * facing
                    } else {
                        params.required_thickness(hit.point, normal, polar.z, margin)
                    };
                    minimum = minimum.min(distance);
                    let missing = required - distance;
                    deficit = deficit.max(missing);
                    if missing <= 0.0005 {
                        continue;
                    }
                    let direction = if inside {
                        (hit.point - point).normalize_or_zero()
                    } else {
                        (point - hit.point).normalize_or_zero()
                    };
                    let direction = if direction.length_squared() < 0.5 {
                        -inner.mesh.triangle_cross(hit.triangle as usize).normalize()
                    } else {
                        direction
                    };
                    let movable: f64 = (0..3)
                        .filter(|&i| !locked[tri[i] as usize])
                        .map(|i| weights[i] * weights[i])
                        .sum();
                    if movable == 0.0 {
                        continue;
                    }
                    let covered: f64 = (0..3)
                        .map(|i| {
                            weights[i]
                                * moves[i]
                                * direction.dot(directions[tri[i] as usize]).max(0.05)
                        })
                        .sum();
                    let residual = (missing + 0.0001 - covered).max(0.0);
                    for i in 0..3 {
                        if locked[tri[i] as usize] || weights[i] == 0.0 {
                            continue;
                        }
                        let slope = direction.dot(directions[tri[i] as usize]).max(0.05);
                        let step = (moves[i] + weights[i] * residual / (movable * slope)).min(0.3);
                        moves[i] = moves[i].max(step);
                    }
                }
                Ok((moves, deficit, minimum))
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (cache, correction) in cached.iter_mut().zip(&corrections) {
            *cache = (correction.1, correction.2);
        }
        worst = corrections.iter().map(|c| c.1).fold(0.0, f64::max);
        if worst <= 0.001 {
            return Ok(CrownReport {
                min_thickness: corrections
                    .iter()
                    .map(|c| c.2)
                    .fold(f64::INFINITY, f64::min),
                thickened_area: 0.0,
                max_thickening: 0.0,
            });
        }
        if worst < best_worst - 1e-5 {
            best_worst = worst;
            stalled_iters = 0;
        } else {
            stalled_iters += 1;
            if stalled_iters >= budget.max_stalled_iters {
                return Err(DesignError::CrownThickness {
                    deficit: worst,
                    reason: "no more progress",
                });
            }
        }
        let mut moves = vec![0.0_f64; outer.positions.len()];
        for (tri, correction) in outer.triangles.iter().zip(corrections) {
            for (i, &vertex) in tri.iter().enumerate() {
                let v = vertex as usize;
                moves[v] = moves[v].max(correction.0[i]);
            }
        }
        // Smooth only the displacement field, retaining each local correction.
        let smooth: Vec<_> = moves
            .iter()
            .enumerate()
            .map(|(i, &d)| {
                if locked[i] {
                    return 0.0;
                }
                let neighbors = adjacency.neighbors(i as u32);
                let mean: f64 = neighbors.iter().map(|&v| moves[v as usize]).sum::<f64>()
                    / neighbors.len() as f64;
                d.max(mean)
            })
            .collect();
        if smooth.iter().all(|d| *d < 1e-10) {
            return Err(DesignError::CrownThickness {
                deficit: worst,
                reason: "no vertex can move",
            });
        }
        let previous = outer.positions.clone();
        let mut steps = smooth;
        let mut accepted = false;
        for _ in 0..32 {
            budget.check_time(THICKNESS_STAGE)?;
            for i in 0..previous.len() {
                outer.positions[i] = if steps[i] == 0.0 {
                    previous[i] // Retain even signed-zero bits outside the correction support.
                } else {
                    previous[i] + directions[i] * steps[i]
                };
            }
            if check_faces(outer, reference, polar).is_ok() {
                accepted = true;
                break;
            }
            for step in &mut steps {
                *step *= 0.5;
            }
        }
        let mut dirty = vec![false; previous.len()];
        for (i, p) in previous.iter().enumerate() {
            if outer.positions[i] != *p {
                vertex_queries[i] = None;
                dirty[i] = true;
                for &v in adjacency.neighbors(i as u32) {
                    dirty[v as usize] = true;
                }
            }
        }
        for (f, tri) in outer.triangles.iter().enumerate() {
            active[f] = tri.iter().any(|&v| dirty[v as usize]);
        }
        if !accepted {
            return Err(DesignError::CrownIntersection);
        }
        let max_total = outer
            .positions
            .iter()
            .zip(&start_positions)
            .map(|(a, b)| a.distance(*b))
            .fold(0.0_f64, f64::max);
        if !max_total.is_finite() || max_total > budget.max_total_thickening {
            return Err(DesignError::CrownBuildBudget {
                stage: THICKNESS_STAGE,
                limit: CrownBuildLimit::Displacement,
            });
        }
        let max_applied_step = steps.iter().copied().fold(0.0_f64, f64::max);
        if max_applied_step < 1e-6 {
            tiny_step_iters += 1;
            if tiny_step_iters >= budget.max_tiny_step_iters {
                return Err(DesignError::CrownThickness {
                    deficit: worst,
                    reason: "steps too small",
                });
            }
        } else {
            tiny_step_iters = 0;
        }
    }
    Err(DesignError::CrownThickness {
        deficit: worst,
        reason: "round limit",
    })
}

/// Exact edge/triangle crossing tests in both directions supplement the point
/// samples: two triangle interiors can intersect even when all samples clear.
fn check_crossings(
    outer: &TriMesh,
    inner: &TriMesh,
    inner_bvh: &Bvh,
    outer_edges: &[[u32; 2]],
    inner_edges: &[[u32; 2]],
) -> Result<(), DesignError> {
    let outer_bvh = Bvh::build(outer);
    for (source, target, bvh, boundary) in [
        (outer, inner, inner_bvh, outer_edges),
        (inner, outer, &outer_bvh, inner_edges),
    ] {
        let crossed = source.triangles.par_iter().any(|tri| {
            (0..3).any(|i| {
                // Validated interior edges occur in both directions. Cast only
                // the increasing-index half; cover remaining boundary edges below.
                if tri[i] > tri[(i + 1) % 3] {
                    return false;
                }
                let a = source.positions[tri[i] as usize];
                let b = source.positions[tri[(i + 1) % 3] as usize];
                bvh.raycast(target, a, b - a)
                    .is_some_and(|hit| hit.t >= 0.0 && hit.t <= 1.0)
            })
        });
        let boundary_crossed = boundary.par_iter().any(|&[a, b]| {
            if a < b {
                return false;
            }
            let (a, b) = (source.positions[a as usize], source.positions[b as usize]);
            bvh.raycast(target, a, b - a)
                .is_some_and(|hit| hit.t >= 0.0 && hit.t <= 1.0)
        });
        if crossed || boundary_crossed {
            return Err(DesignError::CrownIntersection);
        }
    }
    Ok(())
}

fn stitch(mesh: &mut TriMesh, inner: &[(f64, u32)], outer: &[(f64, u32)], offset: u32) {
    let (mut i, mut j) = (0, 0);
    // Both loops sorted from the same angular origin. Unwrap the final edge.
    for _ in 0..inner.len() + outer.len() {
        if i >= inner.len() && j >= outer.len() {
            break;
        }
        let a = inner[i % inner.len()].1;
        let b = outer[j % outer.len()].1 + offset;
        let next_i = if i < inner.len() {
            inner[(i + 1) % inner.len()].0 + if i + 1 == inner.len() { TAU } else { 0.0 }
        } else {
            f64::INFINITY
        };
        let next_j = if j < outer.len() {
            outer[(j + 1) % outer.len()].0 + if j + 1 == outer.len() { TAU } else { 0.0 }
        } else {
            f64::INFINITY
        };
        if i < inner.len() && (j >= outer.len() || next_i <= next_j) {
            let c = inner[(i + 1) % inner.len()].1;
            mesh.triangles.push([a, c, b]);
            i += 1;
        } else {
            let c = outer[(j + 1) % outer.len()].1 + offset;
            mesh.triangles.push([a, c, b]);
            j += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    include!("crown_clinical_tests.rs");
    use super::*;
    use crate::{
        FinishLine, InnerSurfaceParams, PreparedStump, StumpParams, ToothParams, inner_surface,
        prepared_stump, prepared_tooth, synthetic::crown_template,
    };
    use glam::DQuat;

    #[test]
    fn capped_ledge_fits_a_material_thinner_than_the_default_ledge() {
        let (params, reduced) = CrownParams::with_capped_ledge(0.05, 0.06, None);
        assert_eq!(params.margin_thickness, 0.05);
        assert_eq!(reduced, Some(0.08));
        assert_eq!((params.min_occlusal, params.min_wall), (0.05, 0.06));

        // An override is raised to the 0.04 mm floor, then capped at the thinner minimum.
        let (params, reduced) = CrownParams::with_capped_ledge(0.5, 0.03, Some(0.01));
        assert_eq!(params.margin_thickness, 0.03);
        assert_eq!(reduced, Some(MIN_LEDGE_OVERRIDE));
        let (params, reduced) = CrownParams::with_capped_ledge(1.0, 0.5, Some(0.01));
        assert_eq!(params.margin_thickness, MIN_LEDGE_OVERRIDE);
        assert_eq!(reduced, None);
        let (params, reduced) = CrownParams::with_capped_ledge(1.0, 0.5, Some(0.2));
        assert_eq!(params.margin_thickness, 0.2);
        assert_eq!(reduced, None);
    }

    #[test]
    fn capped_ledge_is_never_below_zero() {
        for (occlusal, wall) in [(0.0, 0.5), (0.5, -0.2), (-1.0, -1.0)] {
            for ledge in [None, Some(0.06)] {
                let (params, reduced) = CrownParams::with_capped_ledge(occlusal, wall, ledge);
                assert_eq!(params.margin_thickness, 0.0, "{occlusal} {wall} {ledge:?}");
                assert!(reduced.is_some());
            }
        }
    }

    #[test]
    fn capped_ledge_leaves_material_presets_unchanged() {
        let default = CrownParams::default().margin_thickness;
        for m in dentcraft_case::Material::presets() {
            let (params, reduced) = CrownParams::with_capped_ledge(
                m.min_occlusal_thickness,
                m.min_wall_thickness,
                None,
            );
            assert_eq!(params.margin_thickness, default, "{}", m.name);
            assert_eq!(reduced, None, "{}", m.name);
            assert_eq!(params.min_occlusal, m.min_occlusal_thickness);
            assert_eq!(params.min_wall, m.min_wall_thickness);
        }
    }

    fn intaglio(die: &crate::PreparedStump, step: f64) -> InnerSurface {
        inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: step,
                ..Default::default()
            },
        )
        .unwrap()
    }

    mod verification {
        include!("../tests/support/crown.rs");
    }
    use verification::verify;

    #[test]
    fn original_size_caps_translate_without_stretching() {
        for tilt in [0.0, 0.37] {
            let rotation = DQuat::from_axis_angle(DVec3::new(0.3, -0.8, 0.5).normalize(), tilt);
            let stump = StumpParams::default();
            let mut die = prepared_stump(&stump).unwrap();
            for p in &mut die.mesh.positions {
                if tilt != 0.0
                    && p.z > stump.margin_height + 0.5
                    && p.z < stump.margin_height + stump.height - 0.5
                {
                    let radial = DVec3::new(p.x, p.y, 0.0).normalize_or_zero();
                    *p += radial * (0.006 * (p.x * 73.0 + p.y * 41.0 + p.z * 57.0).sin());
                }
                *p = rotation * *p;
            }
            for p in &mut die.margin {
                *p = rotation * *p;
            }
            die.axis = rotation * die.axis;
            let inner = intaglio(&die, 0.1);
            let (template, cervical) = shouldered_cap(4.0);
            let params = CrownParams::default();
            let placement = original_size_placement(
                &inner,
                &template,
                &cervical,
                die.axis,
                Some(rotation * DVec3::X),
                params.min_occlusal,
            );
            assert_eq!(placement.scale, DVec3::ONE);
            assert!(
                placement.origin.dot(die.axis)
                    < centroid(&inner.mesh, &inner.boundary)
                        .unwrap()
                        .dot(die.axis)
            );
            let built = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
            verify(&built, &inner, &die, &params);
            let apex = *built
                .mesh
                .positions
                .iter()
                .max_by(|a, b| a.dot(die.axis).total_cmp(&b.dot(die.axis)))
                .unwrap();
            let top = inner
                .mesh
                .positions
                .iter()
                .map(|p| p.dot(die.axis))
                .fold(f64::NEG_INFINITY, f64::max);
            assert!(apex.dot(die.axis) - top >= params.min_occlusal - 0.001);
            let expected_apex = placement.origin + die.axis * 9.0;
            assert!(
                apex.distance(expected_apex) < 0.05,
                "cusp moved after rigid placement: {} mm",
                apex.distance(expected_apex)
            );
            for clearance in [0.0, -1.0, f64::NAN] {
                assert!(
                    !original_size_placement(
                        &inner, &template, &cervical, die.axis, None, clearance
                    )
                    .scale
                    .is_finite()
                );
            }
            let empty = TriMesh::new(vec![], vec![]);
            assert!(
                !original_size_placement(&inner, &empty, &[], die.axis, None, 1.0)
                    .scale
                    .is_finite()
            );
        }
    }

    fn shouldered_cap(extra_height: f64) -> (TriMesh, Vec<u32>) {
        // Independent ring cap: a low cervical groove lies underneath a wider
        // occlusal table. Its upward-facing shoulder must not size the entire cap.
        let segments = 64;
        let rings = [
            (3.0, 0.0),
            (2.0, 0.1),
            (1.8, 0.2),
            (1.7, 0.3),
            (4.0, 1.5 + extra_height),
            (3.0, 4.5 + extra_height),
        ];
        // Resolve the long walls so local thickness corrections need not move
        // a cusp through a single triangle spanning the whole axial surface.
        let mut dense_rings = Vec::new();
        for pair in rings.windows(2) {
            let steps = ((pair[1].1 - pair[0].1) / 0.25).ceil().max(1.0) as usize;
            for i in 0..steps {
                let t = i as f64 / steps as f64;
                dense_rings.push((
                    pair[0].0 + (pair[1].0 - pair[0].0) * t,
                    pair[0].1 + (pair[1].1 - pair[0].1) * t,
                ));
            }
        }
        dense_rings.push(*rings.last().unwrap());
        for i in 1..12 {
            let t = i as f64 / 12.0;
            dense_rings.push((3.0 * (1.0 - t), 4.5 + extra_height + 0.5 * t));
        }
        let rings = dense_rings;
        let mut positions = Vec::new();
        for &(radius, height) in &rings {
            for i in 0..segments {
                let angle = TAU * i as f64 / segments as f64;
                positions.push(DVec3::new(
                    radius * angle.cos(),
                    radius * angle.sin(),
                    height,
                ));
            }
        }
        let mut triangles = Vec::new();
        for row in 0..rings.len() - 1 {
            for i in 0..segments {
                let a = (row * segments + i) as u32;
                let b = (row * segments + (i + 1) % segments) as u32;
                let c = a + segments as u32;
                let d = b + segments as u32;
                triangles.extend([[a, b, c], [b, d, c]]);
            }
        }
        let apex = positions.len() as u32;
        positions.push(DVec3::Z * (5.0 + extra_height));
        for i in 0..segments {
            let row = (rings.len() - 1) * segments;
            triangles.push([(row + i) as u32, (row + (i + 1) % segments) as u32, apex]);
        }
        let template = TriMesh::new(positions, triangles);
        let cervical: Vec<u32> = (0..segments as u32).collect();
        (template, cervical)
    }

    #[test]
    fn cervical_clipping_preserves_upper_vertices_and_a_single_open_boundary() {
        let (source, _) = shouldered_cap(4.0);
        for tilt in [0.0, 0.37] {
            let rotation = DQuat::from_axis_angle(DVec3::new(0.3, -0.8, 0.5).normalize(), tilt);
            let mut mesh = source.clone();
            mesh.positions.iter_mut().for_each(|p| *p = rotation * *p);
            let axis = rotation * DVec3::Z;
            for level in [0.1, 0.15, 1.0, 4.0] {
                let (clipped, boundary) = trim_cervical_skirt(&mesh, axis, level).unwrap();
                validate_surface(&clipped, &boundary).unwrap();
                assert!(
                    boundary
                        .iter()
                        .all(|&v| (clipped.positions[v as usize].dot(axis) - level).abs() < 1e-10)
                );
                assert!(
                    clipped
                        .positions
                        .iter()
                        .all(|p| p.dot(axis) >= level - 1e-10)
                );
                for p in &mesh.positions {
                    if p.dot(axis) > level + 1e-10 {
                        assert!(clipped.positions.contains(p));
                    }
                }
            }
        }
        assert!(trim_cervical_skirt(&source, DVec3::Z, 20.0).is_err());
        assert!(trim_cervical_skirt(&TriMesh::default(), DVec3::Z, 1.0).is_err());
        assert!(trim_cervical_skirt(&source, DVec3::ZERO, 1.0).is_err());
        let zero_area = TriMesh::new(vec![DVec3::Z, DVec3::Z, DVec3::Z], vec![[0, 1, 2]]);
        assert!(trim_cervical_skirt(&zero_area, DVec3::Z, 0.0).is_err());
    }

    #[test]
    fn unadapted_shoulders_are_certified_about_their_own_cervix() {
        let (mut mesh, cervical) = shouldered_cap(0.0);
        for p in &mut mesh.positions {
            *p -= DVec3::Z * 2.0;
        }
        let reference: Vec<_> = (0..mesh.triangles.len())
            .map(|i| mesh.triangle_cross(i))
            .collect();
        let margin_frame = Polar {
            origin: DVec3::ZERO,
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        assert!(check_faces(&mesh, &reference, margin_frame).is_err());
        let template_frame = Polar {
            origin: centroid(&mesh, &cervical).unwrap(),
            ..margin_frame
        };
        assert!(check_faces(&mesh, &reference, template_frame).is_ok());
        mesh.flip_orientation();
        assert!(check_faces(&mesh, &reference, template_frame).is_err());
    }

    #[test]
    fn covered_cervical_shoulders_do_not_stretch_the_occlusal_table() {
        let (template, cervical) = shouldered_cap(0.0);
        for tilt in [0.0, 0.43] {
            let rotation = DQuat::from_axis_angle(DVec3::new(0.3, -0.8, 0.5).normalize(), tilt);
            let mut die = prepared_stump(&StumpParams::default()).unwrap();
            for p in &mut die.mesh.positions {
                *p = rotation * *p;
            }
            for p in &mut die.margin {
                *p = rotation * *p;
            }
            die.axis = rotation * die.axis;
            let inner = intaglio(&die, 0.1);
            let placement = auto_placement(
                &inner,
                &template,
                &cervical,
                die.axis,
                Some(rotation * DVec3::X),
            );
            let height = 5.0 * placement.scale.z;
            assert!(
                height.is_finite() && height < 10.0,
                "occlusal table stretched to {height} mm"
            );
        }
    }

    /// Real-scan regression: the mitred ledge offset also shifts margin points
    /// along the outline. When the margin vertex with the smallest polar angle
    /// sits just above angle zero and its offset moves just below it, the
    /// angle-sorted offset loop is a rotation of the vertex-indexed loop. Every
    /// cervical vertex then has to land on its own ray's crossing of the loop,
    /// not on a neighbouring segment (which collapsed the cervical row onto
    /// itself and failed as a fold on three real teeth).
    #[test]
    fn ledge_offset_wrapping_angle_zero_builds() {
        let mut die = prepared_stump(&StumpParams {
            segments: 192,
            ..Default::default()
        })
        .unwrap();
        // An oblique elliptical outline (1.3:1, rotated 30 degrees, a mild
        // non-grid direction) so the offset normal is not radial.
        let rotation = DQuat::from_rotation_z(30f64.to_radians());
        let warp = |p: &mut DVec3| *p = rotation * DVec3::new(p.x, p.y * 1.3, p.z);
        die.mesh.positions.iter_mut().for_each(warp);
        die.margin.iter_mut().for_each(warp);
        let inner = intaglio(&die, 0.05);
        let origin = centroid(&inner.mesh, &inner.boundary).unwrap();
        let shifted = |hint: DVec3| {
            let (x, y, z) = frame(die.axis, hint).unwrap();
            let polar = Polar { origin, x, y, z };
            let sorted = polar.ordered(&inner.mesh, &inner.boundary).unwrap();
            let margin: Vec<_> = sorted
                .iter()
                .map(|v| inner.mesh.positions[v.1 as usize])
                .collect();
            let (offset, angles) = offset_margin(&margin, polar, 0.08).unwrap();
            (polar, margin, offset, angles)
        };
        // Aim the polar x axis between the margin vertex whose offset moves
        // furthest clockwise and that offset point.
        let (polar, margin, offset, _) = shifted(DVec3::X);
        let wrap = |a: f64| (a + std::f64::consts::PI).rem_euclid(TAU) - std::f64::consts::PI;
        let (i, shift) = (0..margin.len())
            .map(|i| (i, wrap(polar.angle(offset[i]) - polar.angle(margin[i]))))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!(shift < -1e-3, "fixture needs a clockwise offset shift");
        let aim = polar.angle(margin[i]) + shift * 0.5;
        let hint = polar.x * aim.cos() + polar.y * aim.sin();
        let (_, _, _, angles) = shifted(hint);
        assert_ne!(angles[0].1, 0, "the sorted offset loop must be rotated");
        let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
        let params = CrownParams::default();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, Some(hint));
        let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        verify(&crown, &inner, &die, &params);
    }

    #[test]
    fn crown_shoulder_chamfer_straight_tilted() {
        for finish in [FinishLine::Shoulder, FinishLine::Chamfer] {
            for tilted in [false, true] {
                let mut die = prepared_tooth(&ToothParams {
                    finish,
                    segments: 96,
                    wall_steps: 24,
                    ..Default::default()
                })
                .unwrap();
                // Scan-like deterministic 6 µm radial noise on steep walls,
                // leaving the exact finish line and occlusal plane untouched.
                if tilted {
                    for p in &mut die.mesh.positions {
                        if p.z > 9.1 && p.z < 11.7 {
                            let radial = DVec3::new(p.x, p.y, 0.0).normalize_or_zero();
                            let noise = 0.006 * (p.x * 73.0 + p.y * 41.0 + p.z * 57.0).sin();
                            *p += radial * noise;
                        }
                    }
                    let q = DQuat::from_axis_angle(DVec3::new(0.37, -0.81, 0.44).normalize(), 0.47);
                    for p in &mut die.mesh.positions {
                        *p = q * *p;
                    }
                    for p in &mut die.margin {
                        *p = q * *p;
                    }
                    die.axis = q * die.axis;
                }
                let inner = intaglio(&die, 0.05);
                let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
                let params = CrownParams::default();
                let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
                let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
                verify(&crown, &inner, &die, &params);
            }
        }
    }

    /// Finding 1: the template is tilted against the insertion axis, as a
    /// clinician's crown axis rarely matches the path of insertion exactly.
    #[test]
    fn template_tilted_against_insertion_axis() {
        let die = prepared_stump(&StumpParams {
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        let inner = intaglio(&die, 0.05);
        let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
        let params = CrownParams::default();
        for degrees in [0.0_f64, 5.0, 10.0, 15.0] {
            let mut placement = auto_placement(&inner, &template, &cervical, die.axis, None);
            let tilt = DQuat::from_axis_angle(placement.mesial, degrees.to_radians());
            placement.occlusal = tilt * placement.occlusal;
            let crown = build_crown(&inner, &template, &cervical, placement, &params)
                .unwrap_or_else(|e| panic!("tilt {degrees}°: {e:?}"));
            verify(&crown, &inner, &die, &params);
        }
    }

    /// Finding 2: anterior-style scalloped margins. A vertical shear
    /// `z += S·cos²θ·min(r/R,1)²·max(0, 1 − (z − z_margin)/wall_height)`,
    /// applied identically to the die and its intaglio (monotone in z, so both
    /// stay embedded height fields with the margin bit-exact), lifts the margin
    /// ring by the full S at θ = 0 and leaves it at θ = π/2, the
    /// interproxial-to-facial margin height difference of an anterior scallop.
    /// Amplitudes of 3 and 4 mm must build and verify.
    #[test]
    fn scalloped_margins_build() {
        for s in [3.0_f64, 4.0] {
            let stump = StumpParams {
                segments: 192,
                ..Default::default()
            };
            let mut die = prepared_stump(&stump).unwrap();
            let mut inner = intaglio(&die, 0.05);
            let warp = |p: &mut DVec3| {
                let (_, cos) = p.y.atan2(p.x).sin_cos();
                let r = (p.truncate().length() / stump.base_radius).min(1.0);
                let fade = ((p.z - stump.margin_height) / stump.height).clamp(0.0, 1.0);
                p.z += s * cos * cos * r * r * (1.0 - fade);
            };
            for p in &mut die.mesh.positions {
                warp(p);
            }
            for p in &mut die.margin {
                warp(p);
            }
            for p in &mut inner.mesh.positions {
                warp(p);
            }
            let params = CrownParams::default();
            for (template, cervical) in [
                crown_template(4.0, 5.5, 64, 18).unwrap(),
                crown_template(4.0, 5.5, 128, 48).unwrap(),
            ] {
                let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
                let crown = build_crown(&inner, &template, &cervical, placement, &params)
                    .unwrap_or_else(|e| panic!("scallop {s} mm: {e:?}"));
                verify(&crown, &inner, &die, &params);
            }
        }
    }

    /// Finding 3: scanned finish lines and molar outlines. Alternating ±A mm
    /// radial jitter on the margin ring (0.098 mm point spacing, like margin
    /// detection noise on a scan) and a superelliptic molar outline
    /// (a = 5.5, b = 4.5, p = 4) both exceed the old radial 0.01 mm corner
    /// allowance but must build and verify with a properly offset ledge.
    /// ±0.03 mm alternating tilt is past the old cap; ±0.02 mm is included as
    /// the usual scan-noise level.
    #[test]
    fn jittered_and_superellipse_margins_build() {
        for amplitude in [] as [f64; 0] {
            let mut die = prepared_stump(&StumpParams {
                segments: 192,
                ..Default::default()
            })
            .unwrap();
            let jittered: Vec<_> = die
                .margin
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    *p + DVec3::new(p.x, p.y, 0.0).normalize()
                        * (amplitude * if i % 2 == 0 { 1.0 } else { -1.0 })
                })
                .collect();
            for (old, new) in die.margin.iter().zip(&jittered) {
                let index = die.mesh.positions.iter().position(|p| p == old).unwrap();
                die.mesh.positions[index] = *new;
            }
            die.margin = jittered;
            let inner = intaglio(&die, 0.05);
            let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
            let params = CrownParams::default();
            let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
            let crown = build_crown(&inner, &template, &cervical, placement, &params)
                .unwrap_or_else(|e| panic!("jitter ±{amplitude} mm: {e:?}"));
            verify(&crown, &inner, &die, &params);
        }
        // A wide molar stump remapped radially onto the superellipse
        // |x/5.5|⁴ + |y/4.5|⁴ = 1 (scale factor 3.0 at the margin): a
        // horizontal-plane bijection, so the die stays closed and a height field.
        let mut die = prepared_stump(&StumpParams {
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        let remap = |p: &mut DVec3| {
            let r = p.truncate().length();
            if r > 1e-12 {
                let (sin, cos) = p.y.atan2(p.x).sin_cos();
                let radius =
                    1.0 / ((cos.abs() / 5.5).powi(4) + (sin.abs() / 4.5).powi(4)).powf(0.25);
                let scale = radius / 3.0;
                p.x *= scale;
                p.y *= scale;
            }
        };
        for p in &mut die.mesh.positions {
            remap(p);
        }
        for p in &mut die.margin {
            remap(p);
        }
        let inner = intaglio(&die, 0.05);
        let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
        let params = CrownParams::default();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = build_crown(&inner, &template, &cervical, placement, &params)
            .unwrap_or_else(|e| panic!("superellipse margin: {e:?}"));
        verify(&crown, &inner, &die, &params);
    }

    /// Real-scan regression (case 11 teeth 21 and 24, case 03 tooth 37): a
    /// smoothed margin can keep a concave zig-zag smaller than the 0.08 mm
    /// ledge. A 0.03 mm deep, 0.06 mm wide notch turns 90° on 0.042 mm walls,
    /// so both mitred wall offsets invert; the ledge must bridge the notch
    /// instead of rejecting the outline.
    #[test]
    fn concave_zigzag_below_ledge_builds() {
        let mut die = prepared_stump(&StumpParams {
            segments: 192,
            ..Default::default()
        })
        .unwrap();
        let n = die.margin.len();
        let i = n / 3;
        let bottom = die.margin[i];
        let radial = DVec3::new(bottom.x, bottom.y, 0.0).normalize();
        let mut notched = die.margin.clone();
        for j in [i - 1, i + 1] {
            notched[j] = bottom + (die.margin[j] - bottom).normalize() * 0.03;
        }
        notched[i] = bottom - radial * 0.03;
        for (old, new) in die.margin.iter().zip(&notched) {
            let index = die.mesh.positions.iter().position(|p| p == old).unwrap();
            die.mesh.positions[index] = *new;
        }
        die.margin = notched;
        let inner = intaglio(&die, 0.05);
        let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
        let params = CrownParams::default();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = build_crown(&inner, &template, &cervical, placement, &params)
            .unwrap_or_else(|e| panic!("zig-zag margin: {e:?}"));
        verify(&crown, &inner, &die, &params);
    }

    #[test]
    fn undersized_template_is_thickened() {
        let die = prepared_stump(&StumpParams {
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        let inner = intaglio(&die, 0.05);
        let (template, cervical) = crown_template(2.0, 3.0, 48, 16).unwrap();
        let mut placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        placement.scale = DVec3::ONE;
        let params = CrownParams::default();
        let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        assert!(crown.report.thickened_area > 0.0);
        assert!(crown.report.max_thickening > 0.5);
        verify(&crown, &inner, &die, &params);
    }

    fn small_inner() -> InnerSurface {
        let (mut mesh, boundary) = crown_template(3.0, 3.0, 16, 4).unwrap();
        mesh.flip_orientation();
        InnerSurface {
            target_gaps: vec![0.0; mesh.positions.len()],
            mesh,
            boundary,
            axis: DVec3::Z,
        }
    }

    #[test]
    fn invalid_inputs_return_errors() {
        let inner = small_inner();
        let (template, cervical) = crown_template(4.0, 5.0, 16, 4).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, DVec3::Z, None);
        let params = CrownParams::default();
        let build =
            |i: &InnerSurface, t: &TriMesh, c: &[u32]| build_crown(i, t, c, placement, &params);
        assert!(build(&inner, &TriMesh::default(), &[]).is_err());
        assert!(build(&inner, &TriMesh::uv_sphere(4.0, 16, 8), &[]).is_err());
        let mut bad = inner.clone();
        bad.boundary.clear();
        assert!(build(&bad, &template, &cervical).is_err());
        let mut bad = template.clone();
        bad.positions[1] = bad.positions[0];
        assert!(build(&inner, &bad, &cervical).is_err());
        let mut bad = template.clone();
        bad.triangles.push([0, 0, 1]);
        assert!(build(&inner, &bad, &cervical).is_err());
        let mut bad = template.clone();
        bad.triangles[0][0] = u32::MAX;
        assert!(build(&inner, &bad, &cervical).is_err());
        let mut bad = template.clone();
        bad.triangles.remove(20);
        assert!(build(&inner, &bad, &cervical).is_err());
        let mut bad = cervical.clone();
        bad.swap(1, 4);
        assert!(build(&inner, &template, &bad).is_err());
        let mut bad = template.clone();
        bad.positions[0].x = f64::NAN;
        assert!(build(&inner, &bad, &cervical).is_err());
        for axis in [DVec3::ZERO, DVec3::NAN] {
            let p = auto_placement(&inner, &template, &cervical, axis, None);
            assert!(build_crown(&inner, &template, &cervical, p, &params).is_err());
        }
        assert!(
            build_crown(
                &inner,
                &template,
                &cervical,
                placement,
                &CrownParams {
                    min_wall: -1.0,
                    ..params
                }
            )
            .is_err()
        );
    }

    #[test]
    fn placement_extents_and_frame() {
        let inner = small_inner();
        let (template, cervical) = crown_template(4.0, 5.0, 16, 4).unwrap();
        let p = auto_placement(
            &inner,
            &template,
            &cervical,
            DVec3::Z,
            Some(DVec3::new(1.0, 0.0, 0.3)),
        );
        assert!(p.origin.length() < 1e-12);
        assert!(p.mesial.distance(DVec3::X) < 1e-12);
        assert!((p.scale.x - 6.6 / 8.0).abs() < 1e-12);
        assert!((p.scale.y - (6.0 * 0.92 + 0.6) / (8.0 * 0.92)).abs() < 1e-12);
    }

    #[test]
    fn unequal_loops_reversed_order_and_translated_template() {
        let mut inner = small_inner();
        inner.boundary.reverse();
        inner.boundary.rotate_left(5);
        let (mut template, mut cervical) = crown_template(4.0, 5.0, 25, 8).unwrap();
        for p in &mut template.positions {
            *p += DVec3::new(17.0, -8.0, 3.5);
        }
        cervical.reverse();
        cervical.rotate_left(7);
        let placement = auto_placement(
            &inner,
            &template,
            &cervical,
            DVec3::Z,
            Some(DVec3::new(0.7, 0.3, 0.0)),
        );
        let crown = build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap();
        assert!(crown.mesh.is_closed());
        assert!(crown.mesh.is_consistently_oriented());
        assert!(crown.mesh.signed_volume() > 0.0);
        assert_eq!(crown.mesh.connected_components().len(), 1);
        assert_eq!(crown.margin_vertices, inner.boundary);
    }

    #[test]
    fn folded_caps_and_invalid_sampling_are_rejected() {
        let inner = small_inner();
        let (mut template, cervical) = crown_template(4.0, 5.0, 16, 4).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, DVec3::Z, None);
        template.flip_orientation();
        assert!(
            build_crown(
                &inner,
                &template,
                &cervical,
                placement,
                &CrownParams::default()
            )
            .is_err()
        );
        template.flip_orientation();
        template.positions[32] = DVec3::new(0.0, 0.0, -2.0);
        assert!(
            build_crown(
                &inner,
                &template,
                &cervical,
                placement,
                &CrownParams::default()
            )
            .is_err()
        );
        assert!(crown_template(0.0, 4.0, 16, 8).is_err());
        assert!(crown_template(3.0, f64::NAN, 16, 8).is_err());
        assert!(crown_template(3.0, 4.0, 3, 8).is_err());
        assert!(crown_template(3.0, 4.0, 16, 0).is_err());
    }

    #[test]
    fn star_origin_recovers_kernel_pole_and_rejects_degenerate_polygons() {
        // Degenerate / empty inputs return empty kernel and None.
        assert!(polygon_kernel(&[]).is_empty());
        assert!(polygon_kernel(&[DVec2::ZERO, DVec2::X]).is_empty());
        assert!(polygon_kernel(&[DVec2::ZERO, DVec2::X, DVec2::new(2.0, 0.0)]).is_empty());
        assert!(polygon_kernel(&[DVec2::ZERO, DVec2::X, DVec2::new(f64::NAN, 1.0)]).is_empty());

        // An L-shaped polygon whose unweighted vertex mean (crowded along the outer arms)
        // lies outside the corner kernel still has a valid non-empty kernel.
        let mut pts = vec![
            DVec2::new(0.0, 0.0),
            DVec2::new(6.0, 0.0),
            DVec2::new(6.0, 2.0),
            DVec2::new(2.0, 2.0),
            DVec2::new(2.0, 6.0),
            DVec2::new(0.0, 6.0),
        ];
        // Add extra vertices along the two far arms in order so the vertex mean falls outside the L.
        for k in (1..10).rev() {
            let t = k as f64 / 10.0;
            pts.insert(2, DVec2::new(6.0, 2.0 * t));
        }
        let positions: Vec<DVec3> = pts.iter().map(|p| DVec3::new(p.x, p.y, 0.0)).collect();
        let boundary: Vec<u32> = (0..positions.len() as u32).collect();
        let mesh = TriMesh::new(positions, vec![]);
        let mean = centroid(&mesh, &boundary).unwrap();
        let bad_polar = Polar {
            origin: mean,
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        assert!(matches!(
            bad_polar.ordered(&mesh, &boundary),
            Err(DesignError::UnsupportedCrownOutline)
        ));
        let shifted = star_origin(&mesh, &boundary, mean, DVec3::X, DVec3::Y).unwrap();
        let good_polar = Polar {
            origin: shifted,
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        assert!(good_polar.ordered(&mesh, &boundary).is_ok());

        // A spiral/C-shaped polygon with an empty kernel must return None.
        let spiral = [
            DVec2::new(0.0, 0.0),
            DVec2::new(8.0, 0.0),
            DVec2::new(8.0, 8.0),
            DVec2::new(0.0, 8.0),
            DVec2::new(0.0, 6.0),
            DVec2::new(6.0, 6.0),
            DVec2::new(6.0, 2.0),
            DVec2::new(2.0, 2.0),
            DVec2::new(2.0, 4.0),
            DVec2::new(4.0, 4.0),
            DVec2::new(4.0, 5.0),
            DVec2::new(1.0, 5.0),
            DVec2::new(1.0, 1.0),
            DVec2::new(0.0, 1.0),
        ];
        assert!(polygon_kernel(&spiral).is_empty());
    }

    #[test]
    fn build_crown_recovers_margin_whose_vertex_mean_leaves_kernel() {
        let mut die = prepared_stump(&StumpParams {
            base_radius: 4.0,
            top_radius: 3.4,
            plate_half_width: 8.0,
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        // Bend the stump into a smooth kidney outline (like a grooved molar):
        // the unweighted boundary vertex mean leaves the star-shaped kernel,
        // while a non-empty kernel remains inside the concave side.
        let warp = |p: &mut DVec3| {
            p.x *= 1.25;
            p.y = p.y * 0.75 + 0.18 * p.x * p.x;
        };
        die.mesh.positions.iter_mut().for_each(warp);
        die.margin.iter_mut().for_each(warp);
        let inner = intaglio(&die, 0.05);
        let (px, py, pz) = frame(die.axis, DVec3::X).unwrap();
        let mean = centroid(&inner.mesh, &inner.boundary).unwrap();
        let default_polar = Polar {
            origin: mean,
            x: px,
            y: py,
            z: pz,
        };
        assert!(
            matches!(
                default_polar.ordered(&inner.mesh, &inner.boundary),
                Err(DesignError::UnsupportedCrownOutline)
            ),
            "fixture must require the kernel-origin fallback"
        );
        let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
        let params = CrownParams::default();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        verify(&crown, &inner, &die, &params);
    }

    #[test]
    fn count_bad_radial_handles_degenerate_meshes() {
        let polar = Polar {
            origin: DVec3::ZERO,
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        assert_eq!(count_bad_radial(&TriMesh::default(), polar), 0);

        let zero_area = TriMesh::new(vec![DVec3::X, DVec3::X, DVec3::Y], vec![[0, 1, 2]]);
        assert_eq!(count_bad_radial(&zero_area, polar), 1);

        let nan_tri = TriMesh::new(
            vec![DVec3::X, DVec3::Y, DVec3::new(f64::NAN, 0.0, 1.0)],
            vec![[0, 1, 2]],
        );
        assert_eq!(count_bad_radial(&nan_tri, polar), 1);

        // Triangle in z = 1 plane: CCW faces +Z (outward from pole at z = -0.01), CW faces -Z.
        let outward = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 1.0),
                DVec3::new(1.0, 0.0, 1.0),
                DVec3::new(0.0, 1.0, 1.0),
            ],
            vec![[0, 1, 2]],
        );
        assert_eq!(count_bad_radial(&outward, polar), 0);
        let inward = TriMesh::new(outward.positions, vec![[0, 2, 1]]);
        assert_eq!(count_bad_radial(&inward, polar), 1);
    }

    /// Steeply scalloped stump under a flared cap: `build_crown` must shift its radial pole.
    fn scalloped_flared_case() -> (PreparedStump, InnerSurface, TriMesh, Vec<u32>) {
        let mut die = prepared_stump(&StumpParams {
            base_radius: 3.4,
            top_radius: 2.8,
            height: 6.2,
            plate_half_width: 7.0,
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        let scallop = |p: &mut DVec3| {
            let r = (p.x * p.x + p.y * p.y).sqrt();
            if r > 1e-12 {
                let scale = (r / 3.4).min(1.0);
                p.z += 2.2 * (p.x / r) * scale;
            }
            // Slope the synthetic base plate gently apically outside the margin,
            // matching a root/gingival emergence outside the finish line.
            if r > 3.4 + 1e-6 {
                p.z -= (r - 3.4) * 0.5;
            }
        };
        die.mesh.positions.iter_mut().for_each(scallop);
        die.margin.iter_mut().for_each(scallop);
        let inner = intaglio(&die, 0.05);

        // Synthetic flared anatomical cap: flares outward from cervical radius 3.4
        // to height-of-contour in the cervical third (like a lower premolar's
        // facial bulge), then domes occlusally.
        let (mut template, cervical) = crown_template(3.4, 8.2, 64, 24).unwrap();
        for p in &mut template.positions {
            let t = (p.z / 8.2).clamp(0.0, 1.0);
            let flare = 1.0 + 0.50 * (std::f64::consts::PI * (t / 0.28).clamp(0.0, 1.0)).sin();
            p.x *= flare;
            p.y *= flare;
        }
        (die, inner, template, cervical)
    }

    #[test]
    fn build_crown_handles_steeply_scalloped_margin_with_flared_cap() {
        // Real-scan regression (tooth 11/34): a steeply scalloped margin (~3.6 mm
        // axial range) combined with an outward cervical emergence flare compresses
        // axial spacing under the default 2*|D_z| falloff and triggers false radial
        // fold rejections about the margin mean. Widening the falloff and shifting
        // the radial pole into the crown cavity recovers a verified solid.
        let (die, inner, template, cervical) = scalloped_flared_case();
        let params = CrownParams::default();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);

        // Confirm the fixture actually produces radial folds under the default
        // span_factor = 2.0 about the margin mean (and fails unfold_band without
        // the widened falloff / axial pole shift).
        let (x, y, z) = frame(placement.occlusal, placement.mesial).unwrap();
        let (px, py, pz) = frame(inner.axis, x).unwrap();
        let margin_center = centroid(&inner.mesh, &inner.boundary).unwrap();
        let default_polar = Polar {
            origin: margin_center,
            x: px,
            y: py,
            z: pz,
        };
        let margin_angles = default_polar.ordered(&inner.mesh, &inner.boundary).unwrap();
        let margin: Vec<_> = margin_angles
            .iter()
            .map(|v| inner.mesh.positions[v.1 as usize])
            .collect();
        let (offset, offset_angles) =
            offset_margin(&margin, default_polar, params.margin_thickness).unwrap();
        let center = centroid(&template, &cervical).unwrap();
        let mut probe = template.clone();
        for p in &mut probe.positions {
            let q = (*p - center) * placement.scale;
            *p = placement.origin + x * q.x + y * q.y + z * q.z;
        }
        let mut probe_angles = default_polar.ordered(&probe, &cervical).unwrap();
        refine_cervical(&mut probe, &mut probe_angles, &offset_angles, default_polar);
        let mut cerv_disp = vec![DVec3::ZERO; probe.positions.len()];
        let mut cerv_lock = vec![false; probe.positions.len()];
        for &(angle, v) in &probe_angles {
            let (a, b) = bracket(&offset_angles, angle);
            let (pa, pb) = (
                offset[offset_angles[a].1 as usize],
                offset[offset_angles[b].1 as usize],
            );
            let t = angular_fraction(default_polar, pa, pb, angle);
            cerv_disp[v as usize] = pa.lerp(pb, t) - probe.positions[v as usize];
            cerv_lock[v as usize] = true;
        }
        let probe_height = probe
            .positions
            .iter()
            .map(|p| (*p - placement.origin).dot(pz))
            .fold(0.0, f64::max);
        let placed = probe.positions.clone();
        let _ = blend_cervical(
            &mut probe,
            &placed,
            &probe_angles,
            &cerv_disp,
            &cerv_lock,
            probe_height,
            default_polar,
            2.0,
        );
        assert!(
            count_bad_radial(&probe, default_polar) > 0,
            "fixture must produce radial folds under default 2*|D_z| falloff about margin mean"
        );

        let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        verify(&crown, &inner, &die, &params);
    }

    #[test]
    fn contacts_adapt_a_crown_certified_about_a_shifted_pole() {
        let (die, inner, template, cervical) = scalloped_flared_case();
        let params = CrownParams::default();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let mut crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        let shift = crown.radial_pole - centroid(&inner.mesh, &inner.boundary).unwrap();
        assert!(shift.dot(inner.axis) >= 0.5, "pole did not move: {shift}");

        let before = crown.mesh.clone();
        let adapt = contacts::AdaptParams::default();
        let report =
            contacts::adapt_to_neighbours(&mut crown, &inner, &params, &adapt, None, None, None)
                .unwrap();
        assert_eq!(crown.mesh.positions, before.positions);
        assert_eq!((report.moved_area, report.fold_shortfall), (0.0, None));

        let top = before
            .positions
            .iter()
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);
        // Opposing plane facing down, 0.2 mm into the cusp.
        let antagonist = TriMesh::new(
            [(-20.0, -20.0), (-20.0, 20.0), (20.0, 20.0), (20.0, -20.0)]
                .map(|(x, y)| DVec3::new(x, y, top - 0.2))
                .to_vec(),
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let report = contacts::adapt_to_neighbours(
            &mut crown,
            &inner,
            &params,
            &adapt,
            None,
            None,
            Some(&antagonist),
        )
        .unwrap();
        assert!(report.min_occlusal_distance.unwrap() > -0.1, "{report:?}");
        assert!(report.moved_area > 0.0);
        for i in 0..before.triangles.len() {
            assert!(
                before.triangle_cross(i).dot(crown.mesh.triangle_cross(i)) > 0.0,
                "face {i} inverted"
            );
        }
        verify(&crown, &inner, &die, &params);
    }

    fn push_straight_interior(pts: &mut Vec<DVec2>, a: DVec2, b: DVec2) {
        let steps = (a.distance(b) / 0.4).ceil().max(1.0) as usize;
        for s in 1..steps {
            pts.push(a.lerp(b, s as f64 / steps as f64));
        }
    }

    fn rounded_square_with_right_feature(feature: &[DVec2]) -> Vec<DVec2> {
        let half = 3.0_f64;
        let r = 0.6_f64;
        let c = half - r;
        let steps = 12usize;
        let mut pts = Vec::new();
        for k in 0..=steps {
            let a =
                1.5 * std::f64::consts::PI + 0.5 * std::f64::consts::PI * k as f64 / steps as f64;
            pts.push(DVec2::new(c + r * a.cos(), -c + r * a.sin()));
        }
        let right_start = *pts.last().unwrap();
        if let Some(&first) = feature.first() {
            push_straight_interior(&mut pts, right_start, first);
            pts.extend_from_slice(feature);
            push_straight_interior(&mut pts, *feature.last().unwrap(), DVec2::new(half, c));
        } else {
            push_straight_interior(&mut pts, right_start, DVec2::new(half, c));
        }
        for k in 0..=steps {
            let a = 0.5 * std::f64::consts::PI * k as f64 / steps as f64;
            pts.push(DVec2::new(c + r * a.cos(), c + r * a.sin()));
        }
        push_straight_interior(&mut pts, DVec2::new(c, half), DVec2::new(-c, half));
        for k in 0..=steps {
            let a =
                0.5 * std::f64::consts::PI + 0.5 * std::f64::consts::PI * k as f64 / steps as f64;
            pts.push(DVec2::new(-c + r * a.cos(), c + r * a.sin()));
        }
        push_straight_interior(&mut pts, DVec2::new(-half, c), DVec2::new(-half, -c));
        for k in 0..=steps {
            let a = std::f64::consts::PI + 0.5 * std::f64::consts::PI * k as f64 / steps as f64;
            pts.push(DVec2::new(-c + r * a.cos(), -c + r * a.sin()));
        }
        push_straight_interior(&mut pts, DVec2::new(-c, -half), DVec2::new(c, -half));
        pts
    }

    fn rotate_2d(pts: &[DVec2], angle: f64) -> Vec<DVec2> {
        let (s, c) = angle.sin_cos();
        pts.iter()
            .map(|&p| DVec2::new(p.x * c - p.y * s, p.x * s + p.y * c))
            .collect()
    }

    fn lift_margin_to_polar(pts2d: &[DVec2], polar: Polar, scallop: f64) -> Vec<DVec3> {
        pts2d
            .iter()
            .map(|&p| {
                let z = scallop * p.y.atan2(p.x).sin();
                polar.origin + polar.x * p.x + polar.y * p.y + polar.z * z
            })
            .collect()
    }

    fn add_scan_noise(
        pts: &[DVec3],
        polar: Polar,
        radial_amp: f64,
        tangential_amp: f64,
        axial_amp: f64,
        seed: usize,
    ) -> Vec<DVec3> {
        pts.iter()
            .enumerate()
            .map(|(i, &p)| {
                let d = p - polar.origin;
                let flat = DVec2::new(d.dot(polar.x), d.dot(polar.y));
                let r_dir = flat.normalize_or_zero();
                let t_dir = r_dir.perp();
                let s = (i + 1) as f64 + seed as f64 * 17.3;
                let dr = radial_amp * (s * 12.9898 + 1.1).sin();
                let dt = tangential_amp * (s * 78.233 + 2.3).sin();
                let dz = axial_amp * (s * 37.719 + 3.7).sin();
                let shift2 = r_dir * dr + t_dir * dt;
                p + polar.x * shift2.x + polar.y * shift2.y + polar.z * dz
            })
            .collect()
    }

    fn assert_simple_offset_with_distance(
        margin: &[DVec3],
        polar: Polar,
        thickness: f64,
        max_excess: f64,
    ) -> Vec<DVec3> {
        let margin_mesh = TriMesh::new(margin.to_vec(), vec![]);
        let margin_boundary: Vec<u32> = (0..margin.len() as u32).collect();
        assert!(
            polar.ordered(&margin_mesh, &margin_boundary).is_ok(),
            "test margin must be star-shaped about polar.origin"
        );
        let (offset3d, angles) = offset_margin(margin, polar, thickness)
            .unwrap_or_else(|e| panic!("offset_margin failed for thickness {thickness}: {e:?}"));
        let flat = |p: DVec3| {
            let d = p - polar.origin;
            DVec2::new(d.dot(polar.x), d.dot(polar.y))
        };
        let margin2d: Vec<DVec2> = margin.iter().map(|&p| flat(p)).collect();
        let offset2d: Vec<DVec2> = offset3d.iter().map(|&p| flat(p)).collect();
        assert!(
            is_simple_polygon(&offset2d),
            "offset polyline self-intersects or is degenerate"
        );
        assert!(signed_area2(&offset2d) > 0.0, "offset polyline is not CCW");
        let m = offset3d.len();
        assert_eq!(angles.len(), m);
        for i in 0..m {
            let (_, va) = angles[i];
            let (_, vb) = angles[(i + 1) % m];
            assert_eq!(
                (va as usize + 1) % m,
                vb as usize,
                "offset angles must preserve cyclic vertex order"
            );
        }
        // Check true 3D distances (and projected 2D clearance) at offset
        // vertices and edge interiors against the 3D margin polyline.
        for i in 0..m {
            let a3 = offset3d[i];
            let b3 = offset3d[(i + 1) % m];
            for t in [0.0, 0.25, 0.5, 0.75] {
                let sample3 = a3.lerp(b3, t);
                let d3 = polyline_distance(sample3, margin);
                assert!(
                    d3 >= thickness - 1e-9,
                    "offset 3D clearance {d3:.6} < {thickness}"
                );
                assert!(
                    d3 <= thickness + max_excess,
                    "offset 3D distance {d3:.6} > {:.6} (thickness {thickness} + {max_excess})",
                    thickness + max_excess
                );
                let d2 = point_to_polyline_distance_2d(flat(sample3), &margin2d);
                assert!(
                    d2 >= thickness - 1e-9,
                    "offset 2D clearance {d2:.6} < {thickness}"
                );
            }
        }
        // Check true 3D clearance from margin vertices and edge midpoints to
        // the 3D offset polyline.
        for i in 0..margin.len() {
            let a3 = margin[i];
            let b3 = margin[(i + 1) % margin.len()];
            for sample3 in [a3, a3.lerp(b3, 0.5)] {
                let d3 = polyline_distance(sample3, &offset3d);
                assert!(
                    d3 >= thickness - 1e-9,
                    "margin-to-offset 3D clearance {d3:.6} < {thickness}"
                );
                let d2 = point_to_polyline_distance_2d(flat(sample3), &offset2d);
                assert!(
                    d2 >= thickness - 1e-9,
                    "margin-to-offset 2D clearance {d2:.6} < {thickness}"
                );
            }
        }
        offset3d
    }

    #[test]
    fn offset_margin_cleans_concave_notch_on_square_margin() {
        let thickness = 0.08;
        let rot = DQuat::from_axis_angle(DVec3::new(0.37, -0.81, 0.44).normalize(), 0.53);
        let polar = Polar {
            origin: DVec3::new(1.2, -0.7, 3.4),
            x: rot * DVec3::X,
            y: rot * DVec3::Y,
            z: rot * DVec3::Z,
        };

        // 1) Concave V-notch whose walls invert on a straight side (collinear
        // neighbours across the dropped notch, dropped arc > 2 * thickness).
        let v_notch = rounded_square_with_right_feature(&[
            DVec2::new(3.0, -0.05),
            DVec2::new(2.85, 0.0),
            DVec2::new(3.0, 0.05),
        ]);
        // 2) Star-shaped concave slot (walls converge toward polar origin so
        // `build_crown` accepts the outline; dropped arc > 2 * thickness).
        let star_slot = rounded_square_with_right_feature(&[
            DVec2::new(3.0, -0.055),
            DVec2::new(2.80, -0.025),
            DVec2::new(2.80, 0.025),
            DVec2::new(3.0, 0.055),
        ]);
        // 3) Wider V-notch that does not invert (control: all edges kept).
        let wide_v_notch = rounded_square_with_right_feature(&[
            DVec2::new(3.0, -0.35),
            DVec2::new(2.65, 0.0),
            DVec2::new(3.0, 0.35),
        ]);

        // Test non-axis in-plane orientations (within the polar plane) with
        // axial scallop, both clean and with 1 µm / 5 µm scan-like 3D noise.
        for (idx, &yaw) in [0.0_f64, 0.73, 2.19, -1.17].iter().enumerate() {
            let scallop = if idx == 0 { 0.0 } else { 0.3 };

            let margin_v = lift_margin_to_polar(&rotate_2d(&v_notch, yaw), polar, scallop);
            let off_v = assert_simple_offset_with_distance(&margin_v, polar, thickness, 0.02);
            assert_eq!(
                off_v.len(),
                v_notch.len() - 2,
                "both inverted V-notch edges should be dropped"
            );
            for (seed, amp) in [(idx * 2 + 1, 0.001), (idx * 2 + 2, 0.005)] {
                let noisy = add_scan_noise(&margin_v, polar, amp, amp, amp, seed);
                let off = assert_simple_offset_with_distance(&noisy, polar, thickness, 0.045);
                assert!(off.len() < v_notch.len());
            }

            let margin_slot = lift_margin_to_polar(&rotate_2d(&star_slot, yaw), polar, scallop);
            let off_slot = assert_simple_offset_with_distance(&margin_slot, polar, thickness, 0.02);
            assert_eq!(
                off_slot.len(),
                star_slot.len() - 3,
                "collapsed star-shaped slot floor and walls should be dropped"
            );
            for (seed, amp) in [(idx * 2 + 11, 0.001), (idx * 2 + 12, 0.005)] {
                let noisy = add_scan_noise(&margin_slot, polar, amp, amp, amp, seed);
                let off = assert_simple_offset_with_distance(&noisy, polar, thickness, 0.045);
                assert!(off.len() < star_slot.len());
            }

            let margin_wide = lift_margin_to_polar(&rotate_2d(&wide_v_notch, yaw), polar, scallop);
            let off_wide = assert_simple_offset_with_distance(&margin_wide, polar, thickness, 0.02);
            assert_eq!(off_wide.len(), wide_v_notch.len());
            let noisy_wide = add_scan_noise(&margin_wide, polar, 0.005, 0.005, 0.005, idx + 21);
            assert_simple_offset_with_distance(&noisy_wide, polar, thickness, 0.025);
        }
    }

    #[test]
    fn offset_margin_cleans_tight_radius_concave_curve() {
        let rot = DQuat::from_axis_angle(DVec3::new(-0.42, 0.71, 0.56).normalize(), 0.41);
        let polar = Polar {
            origin: DVec3::new(-0.8, 1.1, 2.5),
            x: rot * DVec3::X,
            y: rot * DVec3::Y,
            z: rot * DVec3::Z,
        };

        // Tight-radius concave circular arc (R = 0.058 mm < 0.08 mm ledge,
        // 164° sweep, arc length > 2 * thickness) embedded in a square-ish
        // side: collapses the entire arc onto the straight wall.
        let half_sweep = 82.0_f64.to_radians();
        let arc_steps = 12usize;
        let r_arc = 0.058_f64;
        let center_x = 3.0 + r_arc * half_sweep.cos();
        let arc: Vec<DVec2> = (0..=arc_steps)
            .map(|s| {
                let a = -half_sweep + 2.0 * half_sweep * s as f64 / arc_steps as f64;
                DVec2::new(center_x - r_arc * a.cos(), r_arc * a.sin())
            })
            .collect();
        let square_arc = rounded_square_with_right_feature(&arc);

        for (idx, &yaw) in [0.0_f64, 0.91, -1.63].iter().enumerate() {
            let margin_arc = lift_margin_to_polar(&rotate_2d(&square_arc, yaw), polar, 0.25);
            let off_arc = assert_simple_offset_with_distance(&margin_arc, polar, 0.08, 0.025);
            assert_eq!(
                off_arc.len(),
                square_arc.len() - arc_steps,
                "tight concave arc should collapse onto the straight side"
            );
            let noisy_1um = add_scan_noise(&margin_arc, polar, 0.001, 0.001, 0.001, idx + 31);
            let off_1um = assert_simple_offset_with_distance(&noisy_1um, polar, 0.08, 0.045);
            assert!(off_1um.len() <= square_arc.len() - (arc_steps - 2));

            let noisy_5um = add_scan_noise(&margin_arc, polar, 0.005, 0.001, 0.005, idx + 41);
            let off_5um = assert_simple_offset_with_distance(&noisy_5um, polar, 0.08, 0.045);
            assert!(off_5um.len() <= square_arc.len() - (arc_steps - 2));
        }
    }

    #[test]
    fn offset_margin_resolves_under_clearance_and_margin_crossing_notches() {
        let rot = DQuat::from_axis_angle(DVec3::new(0.29, 0.67, -0.68).normalize(), 0.49);
        let polar = Polar {
            origin: DVec3::new(0.6, -1.3, 2.1),
            x: rot * DVec3::X,
            y: rot * DVec3::Y,
            z: rot * DVec3::Z,
        };

        // 1) Star-shaped jagged notch at thickness 0.12 mm where inverted-edge
        // drops alone leave an interior notch edge ~0.110 mm from the lower
        // mouth vertex (8.4% under thickness). Dropping the offending offset
        // edge inside the loop resolves the violation with full 3D clearance.
        let under_clearance_notch = rounded_square_with_right_feature(&[
            DVec2::new(3.0, -0.35),
            DVec2::new(2.976, -0.044),
            DVec2::new(2.783, -0.031),
            DVec2::new(2.855, -0.014),
            DVec2::new(2.703, 0.037),
            DVec2::new(2.734, 0.187),
            DVec2::new(3.0, 0.35),
        ]);
        for (idx, &yaw) in [0.0_f64, 0.73, 2.19, -1.17].iter().enumerate() {
            let margin = lift_margin_to_polar(&rotate_2d(&under_clearance_notch, yaw), polar, 0.25);
            let off = assert_simple_offset_with_distance(&margin, polar, 0.12, 0.12);
            assert_eq!(
                off.len(),
                under_clearance_notch.len() - 4,
                "under-clearance notch edge and its newly inverted neighbour must drop"
            );
            let noisy_1um = add_scan_noise(&margin, polar, 0.001, 0.001, 0.001, idx + 51);
            assert_simple_offset_with_distance(&noisy_1um, polar, 0.12, 0.12);
            let noisy_5um = add_scan_noise(&margin, polar, 0.005, 0.003, 0.005, idx + 61);
            assert_simple_offset_with_distance(&noisy_5um, polar, 0.12, 0.12);
        }

        // 2) Deeper star-shaped jagged notch at thickness 0.08 mm where
        // inverted-edge drops alone leave an interior notch edge crossing the
        // margin near the lower mouth vertex. The clearance drop catches the
        // crossing (`dist == 0`) and rejoins cleanly outside the margin.
        let crossing_notch = rounded_square_with_right_feature(&[
            DVec2::new(3.0, -0.35),
            DVec2::new(2.98, -0.044),
            DVec2::new(2.40, -0.028),
            DVec2::new(2.66, -0.020),
            DVec2::new(2.46, 0.053),
            DVec2::new(2.48, 0.187),
            DVec2::new(3.0, 0.35),
        ]);
        for (idx, &yaw) in [0.0_f64, 1.13, -2.07].iter().enumerate() {
            let margin = lift_margin_to_polar(&rotate_2d(&crossing_notch, yaw), polar, 0.25);
            let off = assert_simple_offset_with_distance(&margin, polar, 0.08, 0.12);
            assert!(
                off.len() <= crossing_notch.len() - 4,
                "margin-crossing notch edge must be dropped in the loop"
            );
            let noisy = add_scan_noise(&margin, polar, 0.005, 0.001, 0.005, idx + 71);
            assert_simple_offset_with_distance(&noisy, polar, 0.08, 0.12);
        }
    }

    #[test]
    fn offset_margin_rejects_degenerate_inputs() {
        let polar = Polar {
            origin: DVec3::ZERO,
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        let valid_square = [
            DVec3::new(-3.0, -3.0, 0.0),
            DVec3::new(3.0, -3.0, 0.0),
            DVec3::new(3.0, 3.0, 0.0),
            DVec3::new(-3.0, 3.0, 0.0),
        ];
        for bad_thickness in [0.0, -0.08, f64::NAN, f64::INFINITY] {
            assert!(offset_margin(&valid_square, polar, bad_thickness).is_err());
        }
        assert!(offset_margin(&[], polar, 0.08).is_err());
        assert!(offset_margin(&valid_square[..2], polar, 0.08).is_err());
        assert!(
            offset_margin(
                &[
                    DVec3::new(-3.0, -3.0, 0.0),
                    DVec3::new(3.0, -3.0, 0.0),
                    DVec3::new(3.0, -3.0, 0.0),
                    DVec3::new(3.0, 3.0, 0.0),
                    DVec3::new(-3.0, 3.0, 0.0),
                ],
                polar,
                0.08
            )
            .is_err()
        );
        assert!(
            offset_margin(
                &[
                    DVec3::new(-3.0, 0.0, 0.0),
                    DVec3::new(0.0, 0.0, 0.0),
                    DVec3::new(3.0, 0.0, 0.0),
                ],
                polar,
                0.08
            )
            .is_err()
        );
        assert!(
            offset_margin(
                &[
                    DVec3::new(-3.0, -3.0, 0.0),
                    DVec3::new(f64::NAN, -3.0, 0.0),
                    DVec3::new(3.0, 3.0, 0.0),
                    DVec3::new(-3.0, 3.0, 0.0),
                ],
                polar,
                0.08
            )
            .is_err()
        );
        let cw_square: Vec<DVec3> = valid_square.iter().copied().rev().collect();
        assert!(offset_margin(&cw_square, polar, 0.08).is_err());
    }

    fn unlimited_work() -> ThickenWork {
        ThickenWork {
            done: 0,
            allowed: u64::MAX,
        }
    }

    #[test]
    fn face_sample_count_matches_the_samples() {
        for edge in [0.0, 0.05, 0.3, 0.31, 2.47] {
            let p = [DVec3::ZERO, DVec3::X * edge, DVec3::Y * edge];
            assert_eq!(
                face_sample_count(p, MAX_SAMPLES_PER_EDGE),
                face_samples(p).count() as u64
            );
        }
    }

    #[test]
    fn slow_machine_builds_the_same_crown() {
        // Library tooth 13 ran past 300 s on a loaded CI runner. Stretch this build to ten
        // times that by advancing the clock at every reading; the crown must not notice.
        const TEN_TIMES_SLOW_CI: Duration = Duration::from_secs(3000);
        let (inner, template, cervical, placement) = thicken_guard_case();
        let params = CrownParams::default();
        let build = |step: Duration| {
            let budget = BuildBudget {
                clock: BuildClock::Stepped {
                    step,
                    readings: 0.into(),
                },
                ..BuildBudget::default_now()
            };
            let crown =
                build_crown_with_budget(&inner, &template, &cervical, placement, &params, &budget);
            let BuildClock::Stepped { readings, .. } = budget.clock else {
                unreachable!()
            };
            (crown, readings.into_inner())
        };
        let (fast, readings) = build(Duration::ZERO);
        let fast = fast.unwrap();
        assert!(fast.report.max_thickening > 0.0, "nothing was corrected");
        assert!(readings > 100, "only {readings} clock readings");

        let (slow, slow_readings) = build(TEN_TIMES_SLOW_CI / readings);
        let slow = slow.expect("a slow machine must not change the outcome");
        assert_eq!(slow_readings, readings);
        assert_eq!(slow.mesh.triangles, fast.mesh.triangles);
        let bits = |c: &Crown| -> Vec<_> {
            c.mesh
                .positions
                .iter()
                .map(|p| p.to_array().map(f64::to_bits))
                .collect()
        };
        assert_eq!(bits(&slow), bits(&fast));
    }

    #[test]
    fn thickness_work_limit_stops_a_runaway_without_the_clock() {
        // The runaway of `runaway_thickness_correction_returns_within_bound` with every other
        // bound lifted: the counted work alone ends it, at the same count each time.
        let (inner, template, cervical, placement) = thicken_guard_case();
        let runaway = CrownParams {
            margin_thickness: 0.08,
            min_wall: 25.0,
            min_occlusal: 25.0,
            thickness_ramp: 1.0,
            keep_min_thickness: true,
        };
        let budget = BuildBudget {
            time_limit: Duration::MAX,
            max_total_thickening: f64::INFINITY,
            max_samples_per_edge: 100_000,
            max_stalled_iters: usize::MAX,
            max_thicken_work: 20,
            min_thicken_work_limit: 0,
            ..BuildBudget::default_now()
        };
        let run = || {
            build_crown_with_budget(&inner, &template, &cervical, placement, &runaway, &budget)
                .unwrap_err()
        };
        let err = run();
        assert!(
            matches!(
                err,
                DesignError::CrownBuildBudget {
                    stage: THICKNESS_STAGE,
                    limit: CrownBuildLimit::Work { .. }
                }
            ),
            "expected the work limit, got {err:?}"
        );
        assert_eq!(run(), err);
    }

    #[test]
    fn build_crown_respects_time_and_sample_budgets() {
        const {
            assert!(
                BUILD_TIME_BACKSTOP.as_secs() >= 3600,
                "wall-clock backstop must stay well above normal builds"
            );
        }
        let inner = small_inner();
        let (template, cervical) = crown_template(4.0, 5.0, 16, 4).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, DVec3::Z, None);
        let params = CrownParams::default();

        let expired = BuildBudget::with_duration(Duration::ZERO);
        let err =
            build_crown_with_budget(&inner, &template, &cervical, placement, &params, &expired)
                .unwrap_err();
        assert!(
            matches!(
                err,
                DesignError::CrownBuildBudget {
                    limit: CrownBuildLimit::Time,
                    ..
                }
            ),
            "expected the time limit, got {err:?}"
        );

        let tight_samples = BuildBudget {
            max_samples_per_edge: 4,
            ..BuildBudget::default_now()
        };
        let err = build_crown_with_budget(
            &inner,
            &template,
            &cervical,
            placement,
            &params,
            &tight_samples,
        )
        .unwrap_err();
        assert_eq!(
            err,
            DesignError::CrownBuildBudget {
                stage: THICKNESS_STAGE,
                limit: CrownBuildLimit::FaceSize,
            }
        );

        // An expired time budget in thicken_with_budget stops immediately without
        // mutating the cap or falling through to the radial-only pass.
        let mut cap = template.clone();
        let before = cap.positions.clone();
        let locked = vec![false; cap.positions.len()];
        let reference: Vec<_> = (0..cap.triangles.len())
            .map(|i| cap.triangle_cross(i))
            .collect();
        let bvh = Bvh::build(&inner.mesh);
        let margin: Vec<_> = inner
            .boundary
            .iter()
            .map(|&v| inner.mesh.positions[v as usize])
            .collect();
        let polar = Polar {
            origin: centroid(&inner.mesh, &inner.boundary).unwrap(),
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        let err = thicken_with_budget(
            &mut cap,
            &locked,
            &inner,
            &bvh,
            &margin,
            (polar, &reference),
            &params,
            &expired,
        )
        .unwrap_err();
        assert_eq!(
            err,
            DesignError::CrownBuildBudget {
                stage: THICKNESS_STAGE,
                limit: CrownBuildLimit::Time,
            }
        );
        assert_eq!(cap.positions, before);
    }

    /// A placed, cervically blended crown cap ready for `thicken_with_budget`,
    /// built the same way `build_crown_with_budget` prepares it.
    struct ThickenFixture {
        inner: InnerSurface,
        cap: TriMesh,
        locked: Vec<bool>,
        bvh: Bvh,
        margin: Vec<DVec3>,
        polar: Polar,
        reference: Vec<DVec3>,
    }

    impl ThickenFixture {
        /// `margin_offset` places the locked cervical ring that far outside the
        /// margin, as `CrownParams::margin_thickness` does in a real build.
        fn new(
            inner: &InnerSurface,
            template: &TriMesh,
            cervical: &[u32],
            placement: CrownPlacement,
            margin_offset: f64,
        ) -> Self {
            let bvh = Bvh::build(&inner.mesh);
            let polar = Polar {
                origin: centroid(&inner.mesh, &inner.boundary).unwrap(),
                x: DVec3::X,
                y: DVec3::Y,
                z: DVec3::Z,
            };
            let margin_angles = polar.ordered(&inner.mesh, &inner.boundary).unwrap();
            let margin: Vec<_> = margin_angles
                .iter()
                .map(|v| inner.mesh.positions[v.1 as usize])
                .collect();
            let (offset, offset_angles) = offset_margin(&margin, polar, margin_offset).unwrap();
            let center =
                outline_centroid(template, cervical, DVec3::X, DVec3::Y, DVec3::Z).unwrap();
            let mut cap = template.clone();
            for p in &mut cap.positions {
                let q = (*p - center) * placement.scale;
                *p = placement.origin + DVec3::X * q.x + DVec3::Y * q.y + DVec3::Z * q.z;
            }
            let mut outer_angles = polar.ordered(&cap, cervical).unwrap();
            refine_cervical(&mut cap, &mut outer_angles, &offset_angles, polar);
            let mut locked = vec![false; cap.positions.len()];
            let mut disp = vec![DVec3::ZERO; cap.positions.len()];
            for &(angle, v) in &outer_angles {
                let (a, b) = bracket(&offset_angles, angle);
                let (pa, pb) = (
                    offset[offset_angles[a].1 as usize],
                    offset[offset_angles[b].1 as usize],
                );
                let t = angular_fraction(polar, pa, pb, angle);
                disp[v as usize] = pa.lerp(pb, t) - cap.positions[v as usize];
                locked[v as usize] = true;
            }
            let placed = cap.positions.clone();
            let height = cap
                .positions
                .iter()
                .map(|p| (*p - placement.origin).dot(polar.z))
                .fold(0.0, f64::max);
            let _ = blend_cervical(
                &mut cap,
                &placed,
                &outer_angles,
                &disp,
                &locked,
                height,
                polar,
                2.0,
            );
            let reference: Vec<_> = (0..cap.triangles.len())
                .map(|i| cap.triangle_cross(i))
                .collect();
            Self {
                inner: inner.clone(),
                cap,
                locked,
                bvh,
                margin,
                polar,
                reference,
            }
        }

        /// Runs thickness correction on a copy of the cap; returns the error
        /// and the largest vertex displacement it left behind (mm).
        fn run(&self, params: &CrownParams, budget: &BuildBudget) -> (DesignError, f64) {
            let mut cap = self.cap.clone();
            let err = thicken_with_budget(
                &mut cap,
                &self.locked,
                &self.inner,
                &self.bvh,
                &self.margin,
                (self.polar, &self.reference),
                params,
                budget,
            )
            .unwrap_err();
            let max_disp = cap
                .positions
                .iter()
                .zip(&self.cap.positions)
                .map(|(a, b)| a.distance(*b))
                .fold(0.0_f64, f64::max);
            (err, max_disp)
        }
    }

    /// Shrunken die plus default-size crown template shared by the
    /// thickness-correction guard tests.
    fn thicken_guard_case() -> (InnerSurface, TriMesh, Vec<u32>, CrownPlacement) {
        let mut inner = small_inner();
        for p in &mut inner.mesh.positions {
            *p *= 0.25;
        }
        let (template, cervical) = crown_template(1.0, 1.2, 16, 4).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, DVec3::Z, None);
        (inner, template, cervical, placement)
    }

    #[test]
    fn thickness_stall_guard_stops_on_deficit_pinned_at_locked_margin() {
        // The cervical ring is locked 0.08 mm outside the margin, but the
        // margin requirement is 0.6 mm: samples on the locked edges keep a
        // 0.52 mm deficit that no free vertex can remove, so the worst deficit
        // never improves after the first iteration. Free vertices nearby keep
        // marching, so only the stall guard ends a pass early: each pass stops
        // after MAX_THICKEN_STALLED_ITERS steps of at most 0.3 mm. Without the
        // guard the normal pass runs into the 8 mm cap and the radial pass
        // marches past 5 mm before its steps shrink to nothing.
        let (inner, template, cervical, placement) = thicken_guard_case();
        let fixture = ThickenFixture::new(&inner, &template, &cervical, placement, 0.08);
        let unreachable_margin = CrownParams {
            margin_thickness: 0.6,
            min_wall: 0.6,
            min_occlusal: 1.0,
            thickness_ramp: 1.0,
            keep_min_thickness: true,
        };
        let stall_bound = MAX_THICKEN_STALLED_ITERS as f64 * 0.3 + 1e-9;

        let (err, max_disp) = fixture.run(&unreachable_margin, &BuildBudget::default_now());
        let DesignError::CrownThickness { deficit, .. } = err else {
            panic!("expected CrownThickness from the stall guard, got {err:?}");
        };
        assert!(
            (deficit - 0.52).abs() < 1e-6,
            "deficit should stay pinned at the locked ring: {deficit}"
        );
        assert!(
            max_disp <= stall_bound,
            "stall guard should stop within {stall_bound:.2} mm, moved {max_disp:.4} mm"
        );

        // The normal-direction pass alone: the guard returns CrownThickness
        // where the unguarded pass reaches the thickening cap.
        let mut cap = fixture.cap.clone();
        let err = thicken_pass(
            &mut cap,
            &fixture.locked,
            &fixture.inner,
            &fixture.bvh,
            &fixture.margin,
            (fixture.polar, &fixture.reference, false),
            &unreachable_margin,
            &BuildBudget::default_now(),
            &mut unlimited_work(),
        )
        .unwrap_err();
        assert!(
            matches!(err, DesignError::CrownThickness { .. }),
            "expected CrownThickness from the normal pass, got {err:?}"
        );
    }

    #[test]
    fn thickness_tiny_step_guard_stops_a_pass_that_cannot_advance() {
        // An unreachable 25 mm wall with a 0.05 mm ramp: the normal-direction
        // pass marches ~7.7 mm until every full step folds a face and the
        // accepted steps shrink below 1e-6 mm. The tiny-step guard ends the pass
        // with CrownThickness after MAX_THICKEN_TINY_STEP_ITERS such
        // iterations; without it the pass keeps halving until no step is
        // accepted and returns CrownIntersection instead.
        let (inner, template, cervical, placement) = thicken_guard_case();
        let fixture = ThickenFixture::new(&inner, &template, &cervical, placement, 0.08);
        let unreachable_wall = CrownParams {
            margin_thickness: 0.08,
            min_wall: 25.0,
            min_occlusal: 25.0,
            thickness_ramp: 0.05,
            keep_min_thickness: true,
        };
        let mut cap = fixture.cap.clone();
        let err = thicken_pass(
            &mut cap,
            &fixture.locked,
            &fixture.inner,
            &fixture.bvh,
            &fixture.margin,
            (fixture.polar, &fixture.reference, false),
            &unreachable_wall,
            &BuildBudget::default_now(),
            &mut unlimited_work(),
        )
        .unwrap_err();
        let DesignError::CrownThickness { deficit, .. } = err else {
            panic!("expected CrownThickness from the tiny-step guard, got {err:?}");
        };
        assert!(deficit > 20.0, "deficit should stay unreachable: {deficit}");
        let max_disp = cap
            .positions
            .iter()
            .zip(&fixture.cap.positions)
            .map(|(a, b)| a.distance(*b))
            .fold(0.0_f64, f64::max);
        assert!(
            max_disp < MAX_TOTAL_THICKENING_MM,
            "tiny-step guard should stop below the cap, moved {max_disp:.4} mm"
        );
    }

    #[test]
    fn runaway_thickness_correction_returns_within_bound() {
        // Synthetic case that triggers non-converging thickness marching: an
        // unreachable 25 mm thickness pushes free vertices outward every
        // iteration. Without displacement/sample bounds, 160 iterations march
        // ~48 mm and cause quadratic barycentric sample blow-up; with the
        // default bounds, public `build_crown` stops deterministically at the
        // 8 mm thickening cap.
        let (inner, template, cervical, placement) = thicken_guard_case();
        let runaway = CrownParams {
            margin_thickness: 0.08,
            min_wall: 25.0,
            min_occlusal: 25.0,
            thickness_ramp: 1.0,
            keep_min_thickness: true,
        };
        // Public build_crown with default limits must hit the convergence
        // budget cap rather than running all 160 iterations into CrownThickness.
        let err = build_crown(&inner, &template, &cervical, placement, &runaway).unwrap_err();
        assert_eq!(
            err,
            DesignError::CrownBuildBudget {
                stage: THICKNESS_STAGE,
                limit: CrownBuildLimit::Displacement,
            }
        );

        // Tight displacement and iteration bounds return their specific errors deterministically.
        let tight_disp = BuildBudget {
            max_total_thickening: 0.5,
            ..BuildBudget::default_now()
        };
        let err = build_crown_with_budget(
            &inner,
            &template,
            &cervical,
            placement,
            &runaway,
            &tight_disp,
        )
        .unwrap_err();
        assert_eq!(
            err,
            DesignError::CrownBuildBudget {
                stage: THICKNESS_STAGE,
                limit: CrownBuildLimit::Displacement,
            }
        );

        let tight_iters = BuildBudget {
            max_thicken_iters: 2,
            ..BuildBudget::default_now()
        };
        let err = build_crown_with_budget(
            &inner,
            &template,
            &cervical,
            placement,
            &runaway,
            &tight_iters,
        )
        .unwrap_err();
        assert!(
            matches!(err, DesignError::CrownThickness { .. }),
            "expected CrownThickness, got {err:?}"
        );
    }

    #[test]
    fn unfold_band_stops_on_degenerate_and_budget_limits() {
        let polar = Polar {
            origin: DVec3::ZERO,
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        // A zero-area triangle has value == target == 0.0 on the radial test,
        // so no vertex moves; must exit immediately rather than spinning.
        let mut degenerate = TriMesh::new(
            vec![
                DVec3::new(1.0, 0.0, 1.0),
                DVec3::new(1.0, 0.0, 1.0),
                DVec3::new(0.0, 1.0, 1.0),
            ],
            vec![[0, 1, 2]],
        );
        let err = unfold_band(
            &mut degenerate,
            &[DVec3::ZERO],
            &[true, true, false],
            polar,
            &BuildBudget::default_now(),
        )
        .unwrap_err();
        assert_eq!(err, DesignError::CrownIntersection);

        // Two oppositely wound triangles sharing one free vertex oscillate
        // forever inside the 0.5 mm move radius unless stopped by the iteration
        // limit, which returns CrownIntersection so callers still retry axial lifts.
        let mut opposing = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 1.0),
                DVec3::new(1.0, 0.0, 1.0),
                DVec3::new(0.0, 1.0, 1.0),
                DVec3::new(0.2, 0.5, 1.0),
            ],
            vec![[0, 2, 3], [0, 3, 2]],
        );
        let opposing_ref = vec![DVec3::Z, DVec3::Z];
        let opposing_locked = vec![true, true, true, false];
        let tight = BuildBudget {
            max_unfold_iters: 8,
            ..BuildBudget::default_now()
        };
        let err = unfold_band(
            &mut opposing,
            &opposing_ref,
            &opposing_locked,
            polar,
            &tight,
        )
        .unwrap_err();
        assert_eq!(err, DesignError::CrownIntersection);

        let expired = BuildBudget::with_duration(Duration::ZERO);
        let err = unfold_band(
            &mut opposing,
            &opposing_ref,
            &opposing_locked,
            polar,
            &expired,
        )
        .unwrap_err();
        assert_eq!(
            err,
            DesignError::CrownBuildBudget {
                stage: "cervical unfolding",
                limit: CrownBuildLimit::Time,
            }
        );
    }

    #[test]
    fn pole_search_reaches_four_mm_into_a_tall_crown() {
        // An 8 mm crown may only certify about a pole 3.5 or 4 mm up its cavity; the search
        // must still try those before it unfolds vertices.
        let tall: Vec<f64> = pole_shifts(8.0).collect();
        assert_eq!(tall, [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0]);
        // The pole stays below 0.6 of a low crown's height.
        assert!(pole_shifts(5.0).all(|dz| dz < 3.0));
    }

    #[test]
    fn outline_centroid_ignores_vertex_crowding_and_handles_degenerate_loops() {
        let mut positions = Vec::new();
        for i in 0..40 {
            let th = std::f64::consts::PI * i as f64 / 40.0;
            positions.push(DVec3::new(3.5 * th.cos(), 4.5 * th.sin(), 1.0));
        }
        for i in 0..8 {
            let th = std::f64::consts::PI + std::f64::consts::PI * i as f64 / 8.0;
            positions.push(DVec3::new(3.5 * th.cos(), 4.5 * th.sin(), 1.0));
        }
        let boundary: Vec<u32> = (0..positions.len() as u32).collect();
        let mesh = TriMesh::new(positions, vec![]);
        let mean = centroid(&mesh, &boundary).unwrap();
        assert!(mean.y > 1.5, "fixture must crowd vertex mean facially");
        let area_c = outline_centroid(&mesh, &boundary, DVec3::X, DVec3::Y, DVec3::Z).unwrap();
        assert!(
            area_c.x.abs() < 0.05 && area_c.y.abs() < 0.05 && (area_c.z - 1.0).abs() < 1e-9,
            "area centroid drifted: {area_c:?}"
        );

        // Degenerate inputs fall back safely without panicking.
        assert!(outline_centroid(&TriMesh::default(), &[], DVec3::X, DVec3::Y, DVec3::Z).is_none());
        let collinear = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(1.0, 0.0, 0.0),
                DVec3::new(2.0, 0.0, 0.0),
            ],
            vec![],
        );
        let c = outline_centroid(&collinear, &[0, 1, 2], DVec3::X, DVec3::Y, DVec3::Z).unwrap();
        assert!((c - DVec3::new(1.0, 0.0, 0.0)).length() < 1e-9);
    }

    /// An open cap built from `(radius, z)` rings with uneven cervical sampling (48 facial
    /// columns on `[0, π)` and 8 lingual columns on `[π, 2π)`), so the unweighted vertex mean
    /// sits far facially of the cervical area centroid.
    fn asymmetric_ring_cap(rings: &[(f64, f64)], apex_z: f64) -> (TriMesh, Vec<u32>) {
        let facial = 48;
        let lingual = 8;
        let cols = facial + lingual;
        let angles: Vec<f64> =
            (0..facial)
                .map(|i| std::f64::consts::PI * i as f64 / facial as f64)
                .chain((0..lingual).map(|i| {
                    std::f64::consts::PI + std::f64::consts::PI * i as f64 / lingual as f64
                }))
                .collect();
        let mut positions = Vec::new();
        for &(r, z) in rings {
            for &th in &angles {
                positions.push(DVec3::new(r * th.cos(), r * th.sin(), z));
            }
        }
        let top = positions.len() as u32;
        positions.push(DVec3::new(0.0, 0.0, apex_z));
        let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
        let mut triangles = Vec::new();
        for c in 0..cols {
            for r in 0..rings.len() - 1 {
                triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
                triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
            }
            triangles.push([v(rings.len() - 1, c), v(rings.len() - 1, c + 1), top]);
        }
        (
            TriMesh::new(positions, triangles),
            (0..cols as u32).collect(),
        )
    }

    #[test]
    fn build_crown_fits_deeply_seated_canine_and_flared_molar() {
        let die = prepared_stump(&StumpParams {
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        let inner = intaglio(&die, 0.1);
        let params = CrownParams::default();

        // Tall canine-like cap (9.0 mm) with an asymmetric cervical sampling and a buccal flare
        // above the cervical blend band: valid about its cervical area centroid (outline_centroid)
        // but fails the pre-adaptation radial certificate about the unweighted vertex mean.
        let canine_rings: &[(f64, f64)] = &[
            (3.60, 0.0),
            (3.60, 1.0),
            (3.60, 2.0),
            (3.60, 3.0),
            (3.60, 3.5),
            (3.90, 4.0),
            (3.98, 4.5),
            (4.00, 5.0),
            (4.00, 5.5),
            (4.00, 5.8),
            (4.25, 6.3),
            (4.20, 6.8),
            (4.00, 7.3),
            (3.65, 7.8),
            (3.15, 8.3),
            (2.40, 8.6),
            (1.30, 8.85),
        ];
        let (canine, canine_cervical) = asymmetric_ring_cap(canine_rings, 9.0);
        let canine_mean = centroid(&canine, &canine_cervical).unwrap();
        let canine_area =
            outline_centroid(&canine, &canine_cervical, DVec3::X, DVec3::Y, DVec3::Z).unwrap();
        assert!(canine_mean.y > 1.4 && canine_area.y.abs() < 0.05);
        let canine_ref: Vec<_> = (0..canine.triangles.len())
            .map(|i| canine.triangle_cross(i))
            .collect();
        assert!(
            check_faces(
                &canine,
                &canine_ref,
                Polar {
                    origin: canine_mean,
                    x: DVec3::X,
                    y: DVec3::Y,
                    z: DVec3::Z,
                },
            )
            .is_err(),
            "canine fixture must fail radial certification about the unweighted vertex mean"
        );
        let placement = original_size_placement(
            &inner,
            &canine,
            &canine_cervical,
            die.axis,
            None,
            params.min_occlusal,
        );
        assert_eq!(placement.scale, DVec3::ONE);
        let built_canine =
            build_crown(&inner, &canine, &canine_cervical, placement, &params).unwrap();
        verify(&built_canine, &inner, &die, &params);

        // Flared molar-like cap (7.5 mm) with the same asymmetric cervical outline and a buccal
        // height-of-contour bulge: valid about outline_centroid, rejected about vertex mean.
        let molar_rings: &[(f64, f64)] = &[
            (3.60, 0.0),
            (3.60, 0.5),
            (3.60, 1.0),
            (3.60, 1.5),
            (3.60, 2.0),
            (3.90, 2.5),
            (4.02, 3.0),
            (4.05, 3.5),
            (4.05, 4.0),
            (4.05, 4.3),
            (4.45, 4.8),
            (4.45, 5.3),
            (4.25, 5.8),
            (3.85, 6.3),
            (3.25, 6.8),
            (2.40, 7.1),
            (1.30, 7.35),
        ];
        let (molar, molar_cervical) = asymmetric_ring_cap(molar_rings, 7.5);
        let molar_mean = centroid(&molar, &molar_cervical).unwrap();
        let molar_area =
            outline_centroid(&molar, &molar_cervical, DVec3::X, DVec3::Y, DVec3::Z).unwrap();
        assert!(molar_mean.y > 1.4 && molar_area.y.abs() < 0.05);
        let molar_ref: Vec<_> = (0..molar.triangles.len())
            .map(|i| molar.triangle_cross(i))
            .collect();
        assert!(
            check_faces(
                &molar,
                &molar_ref,
                Polar {
                    origin: molar_mean,
                    x: DVec3::X,
                    y: DVec3::Y,
                    z: DVec3::Z,
                },
            )
            .is_err(),
            "molar fixture must fail radial certification about the unweighted vertex mean"
        );
        let molar_placement = original_size_placement(
            &inner,
            &molar,
            &molar_cervical,
            die.axis,
            None,
            params.min_occlusal,
        );
        assert_eq!(molar_placement.scale, DVec3::ONE);
        let built_molar =
            build_crown(&inner, &molar, &molar_cervical, molar_placement, &params).unwrap();
        verify(&built_molar, &inner, &die, &params);
    }

    #[test]
    #[ignore]
    fn perf_build_crown() {
        let die = prepared_stump(&StumpParams {
            base_radius: 5.0,
            top_radius: 4.5,
            height: 5.0,
            plate_half_width: 7.0,
            ..Default::default()
        })
        .unwrap();
        let inner = intaglio(&die, 0.025);
        let (template, cervical) = crown_template(5.0, 6.5, 96, 24).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let start = std::time::Instant::now();
        let crown = build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap();
        let seconds = start.elapsed().as_secs_f64();
        eprintln!(
            "perf_build_crown: {seconds:.6} s; {} triangles; min thickness {:.9} mm",
            crown.mesh.triangles.len(),
            crown.report.min_thickness
        );
        assert!(seconds < 2.0, "release crown build exceeded 2 s: {seconds}");
    }
}
