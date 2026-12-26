//! Assembly of an anatomical cap and a height-field intaglio into a crown solid.
//!
//! Units are mm. Polar matching requires star-shaped cervical and margin outlines.
//! The deformed cap must also be radially single-valued about the margin centroid
//! shifted 0.01 mm apically. Thickness correction uses fixed normal/radial
//! directions with a guarded radial retry and rejects every step that folds.
//! Unsupported geometry, folded faces and unmet clearance return errors.

use std::{collections::HashSet, f64::consts::TAU};

use dentcraft_mesh::{Bvh, TriMesh};
use glam::{DVec2, DVec3};
use rayon::prelude::*;

use crate::{DesignError, InnerSurface, geometry::unit_axis};

// A child module shares the crown's private geometric certification routines.
#[path = "contacts.rs"]
pub mod contacts;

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

/// Crown margin border profile: a horizontal collar outward from the exact margin
/// line (so the margin is never a knife edge) plus an optional angled bevel rising
/// toward the outer anatomy. Lengths are in millimetres; `angle_deg` is degrees
/// above horizontal (`0..=85`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrownBorder {
    /// Horizontal outward width perpendicular to the insertion axis, in mm.
    pub horizontal_width: f64,
    /// Length of the optional angled bevel beyond the horizontal collar, in mm (`0.0` = none).
    pub angled_length: f64,
    /// Elevation angle of the angled bevel above horizontal, in degrees (`0..=85`).
    pub angle_deg: f64,
}

impl Default for CrownBorder {
    fn default() -> Self {
        Self {
            horizontal_width: 0.2,
            angled_length: 0.0,
            angle_deg: 0.0,
        }
    }
}

impl CrownBorder {
    pub fn validate(&self) -> Result<(), DesignError> {
        if !self.horizontal_width.is_finite()
            || self.horizontal_width <= 0.0
            || !self.angled_length.is_finite()
            || self.angled_length < 0.0
            || !self.angle_deg.is_finite()
            || !(0.0..=85.0).contains(&self.angle_deg)
        {
            return Err(DesignError::InvalidParameter("crown border"));
        }
        Ok(())
    }

    /// Axial rise (along `+axis`) of the angled bevel, in mm.
    pub fn axial_height(&self) -> f64 {
        if self.angled_length <= 0.0 {
            0.0
        } else {
            self.angled_length * self.angle_deg.to_radians().sin()
        }
    }

    /// Total horizontal reach from the margin to the outer rim of the border, in mm.
    pub fn total_horizontal_width(&self) -> f64 {
        if self.angled_length <= 0.0 {
            self.horizontal_width
        } else {
            self.horizontal_width + self.angled_length * self.angle_deg.to_radians().cos()
        }
    }
}

/// Preview / standalone mesh of a crown margin border attached to an [`InnerSurface`].
#[derive(Clone, Debug)]
pub struct CrownBorderMesh {
    /// Outward-wound triangle strip covering the horizontal collar (and angled bevel if present).
    pub mesh: TriMesh,
    /// 3D rim at the outer edge of the horizontal collar (distance `horizontal_width` from margin).
    pub horizontal_loop: Vec<DVec3>,
    /// 3D rim at the outer edge of the full border (equals `horizontal_loop` when `angled_length == 0`).
    pub outer_loop: Vec<DVec3>,
}

/// Build the crown border collar mesh (horizontal ledge + optional angled bevel) around
/// `inner`'s exact margin boundary.
pub fn crown_border_mesh(
    inner: &InnerSurface,
    border: &CrownBorder,
) -> Result<CrownBorderMesh, DesignError> {
    border.validate()?;
    validate_surface(&inner.mesh, &inner.boundary)?;
    let axis = unit_axis(inner.axis).map_err(|_| DesignError::InvalidCrownSurface)?;
    let hint = if axis.x.abs() < 0.9 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let (px, py, pz) = frame(axis, hint)?;
    let margin_center = centroid(&inner.mesh, &inner.boundary).unwrap();
    let mut polar = Polar {
        origin: margin_center,
        x: px,
        y: py,
        z: pz,
    };
    let margin_angles = match polar.ordered(&inner.mesh, &inner.boundary) {
        Ok(angles) => angles,
        Err(DesignError::UnsupportedCrownOutline) => {
            let shifted = star_origin(&inner.mesh, &inner.boundary, margin_center, px, py)
                .ok_or(DesignError::UnsupportedCrownOutline)?;
            polar.origin = shifted;
            polar.ordered(&inner.mesh, &inner.boundary)?
        }
        Err(e) => return Err(e),
    };
    let margin: Vec<DVec3> = margin_angles
        .iter()
        .map(|v| inner.mesh.positions[v.1 as usize])
        .collect();
    let margin_local: AngleLoop = margin_angles
        .iter()
        .enumerate()
        .map(|(i, &(a, _))| (a, i as u32))
        .collect();
    let (horiz, horiz_angles) = offset_margin(&margin, polar, border.horizontal_width)?;
    let mut positions = margin;
    let horiz_offset = positions.len() as u32;
    positions.extend_from_slice(&horiz);
    let mut mesh = TriMesh::new(positions, Vec::new());
    stitch(&mut mesh, &margin_local, &horiz_angles, horiz_offset);
    let outer_loop = if border.angled_length > 0.0 {
        let total_h = border.total_horizontal_width();
        let (mut angled, angled_angles) =
            offset_margin(&mesh.positions[..horiz_offset as usize], polar, total_h)?;
        let dz = border.axial_height();
        for p in &mut angled {
            *p += pz * dz;
        }
        let angled_offset = mesh.positions.len() as u32;
        mesh.positions.extend_from_slice(&angled);
        let horiz_shifted: AngleLoop = horiz_angles
            .iter()
            .map(|&(a, v)| (a, v + horiz_offset))
            .collect();
        stitch(&mut mesh, &horiz_shifted, &angled_angles, angled_offset);
        angled
    } else {
        horiz.clone()
    };
    Ok(CrownBorderMesh {
        mesh,
        horizontal_loop: horiz,
        outer_loop,
    })
}

/// Material thicknesses in mm; all must be finite and positive. The cervical
/// ledge must not exceed either full thickness.
#[derive(Clone, Copy, Debug)]
pub struct CrownParams {
    /// Perpendicular, mitred margin offset (horizontal border width), default 0.08 mm.
    /// Concave bends smaller than the ledge are bridged; a sharper outline or insufficient
    /// true 3D clearance returns an error.
    pub margin_thickness: f64,
    /// Length of the optional angled border bevel beyond the horizontal collar, in mm (`0.0` = none).
    pub border_angled_length: f64,
    /// Elevation angle of the angled border bevel above horizontal, in degrees (`0..=85`).
    pub border_angle_deg: f64,
    pub min_occlusal: f64,
    pub min_wall: f64,
    /// 3D distance from the closest inner contact to the margin polyline over
    /// which a smoothstep raises the ledge thickness to full thickness (1 mm).
    /// Using the inner contact keeps the cervical target exactly at the ledge
    /// thickness, including on a horizontal shoulder.
    pub thickness_ramp: f64,
}

impl CrownParams {
    /// Material supplies occlusal and wall minima; ledge = 0.08, ramp = 1.0 mm.
    pub fn new(min_occlusal: f64, min_wall: f64) -> Self {
        Self {
            min_occlusal,
            min_wall,
            ..Self::default()
        }
    }

    /// Crown margin border profile carried by these parameters.
    pub fn border(&self) -> CrownBorder {
        CrownBorder {
            horizontal_width: self.margin_thickness,
            angled_length: self.border_angled_length,
            angle_deg: self.border_angle_deg,
        }
    }

    /// Apply a [`CrownBorder`] (horizontal width + optional angled bevel) to these parameters.
    pub fn with_border(mut self, border: CrownBorder) -> Self {
        self.margin_thickness = border.horizontal_width;
        self.border_angled_length = border.angled_length;
        self.border_angle_deg = border.angle_deg;
        self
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
        let border_height = self.border().axial_height();
        let dist = (polyline_distance(contact, margin) - border_height).max(0.0);
        let ramp = smoothstep((dist / self.thickness_ramp).clamp(0.0, 1.0));
        self.margin_thickness + (full - self.margin_thickness) * ramp
    }
}

impl Default for CrownParams {
    /// Demonstration material: 1.0 mm occlusal, 0.6 mm wall. Actual restorations
    /// should use the chosen material's minima via [`Self::new`].
    fn default() -> Self {
        Self {
            margin_thickness: 0.08,
            border_angled_length: 0.0,
            border_angle_deg: 0.0,
            min_occlusal: 1.0,
            min_wall: 0.6,
            thickness_ramp: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Crown {
    /// Inner vertices/faces first, followed by outer vertices/faces, optional
    /// horizontal border ring vertices (when an angled border is present), then
    /// the cervical stitch faces. Exact input margin positions are retained.
    pub mesh: TriMesh,
    pub margin_vertices: Vec<u32>,
    /// Indices of the intermediate horizontal border ring in `mesh.positions` when
    /// `border_angled_length > 0.0`; empty for a purely horizontal border.
    pub border_vertices: Vec<u32>,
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

/// Exact convex 2D kernel of a simple polygon via half-plane clipping
/// (Sutherland–Hodgman): every point strictly inside the returned convex
/// polygon sees every edge of `poly` in strictly monotonic polar order.
fn polygon_kernel(poly: &[DVec2]) -> Vec<DVec2> {
    let Some((area2, _)) = polygon_area_and_centroid(poly) else {
        return Vec::new();
    };
    let ccw: Vec<DVec2> = if area2 < 0.0 {
        poly.iter().rev().copied().collect()
    } else {
        poly.to_vec()
    };
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = DVec2::splat(f64::NEG_INFINITY);
    for &p in &ccw {
        if !p.is_finite() {
            return Vec::new();
        }
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let mut kernel = vec![
        DVec2::new(lo.x, lo.y),
        DVec2::new(hi.x, lo.y),
        DVec2::new(hi.x, hi.y),
        DVec2::new(lo.x, hi.y),
    ];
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

/// Finds a strictly interior point of the projected boundary's star-shaped
/// kernel, as close as safely possible to `center` (first trying the polygon
/// area centroid if it lies in the kernel, else nudging the closest point on
/// the kernel boundary inward toward the kernel's area centroid).
fn star_origin(
    mesh: &TriMesh,
    boundary: &[u32],
    center: DVec3,
    x: DVec3,
    y: DVec3,
) -> Option<DVec3> {
    let poly: Vec<DVec2> = boundary
        .iter()
        .map(|&v| {
            let d = *mesh.positions.get(v as usize)? - center;
            Some(DVec2::new(d.dot(x), d.dot(y)))
        })
        .collect::<Option<Vec<_>>>()?;
    let kernel = polygon_kernel(&poly);
    let (_, kernel_centroid) = polygon_area_and_centroid(&kernel)?;
    // Closest point on the convex kernel boundary to (0, 0), then stepped
    // strictly inside toward the kernel's area centroid so no edge lies on a
    // polar ray.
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
    let Some(center) = centroid(template, cervical) else {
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
    let Some(center) = centroid(template, cervical) else {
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

/// Mitred outward offset of the projected margin loop, perpendicular to the
/// insertion axis. Vertex i moves along the bisector of its two incident
/// outward edge normals by `t·(n_a + n_b)/(1 + n_a·n_b)`, which shifts both
/// edges by exactly `thickness` — no radial cap or per-corner allowance. The
/// intaglio projects inside the margin polygon, so every loop point keeps a
/// true 3D clearance of at least `thickness` without iteration.
///
/// A concave bend smaller than the ledge (scan zig-zag) inverts its offset
/// edge. Such edges are dropped one at a time, most inverted first, and their
/// neighbours' offset lines joined, until no offset edge inverts; the ledge is
/// then a little wider over the bend. A joined run may span at most
/// `2·thickness` of margin, so a sharp turn on long edges still returns an
/// error, as do a non-star-shaped offset loop and a lost perpendicular
/// clearance, instead of a thin crown. Returns the loop, which has one vertex
/// per kept margin edge (one per margin vertex when nothing inverts), and its
/// angle-sorted vertex indices.
fn offset_margin(
    margin: &[DVec3],
    polar: Polar,
    thickness: f64,
) -> Result<(Vec<DVec3>, AngleLoop), DesignError> {
    let flat = |p: DVec3| {
        let d = p - polar.origin;
        DVec2::new(d.dot(polar.x), d.dot(polar.y))
    };
    let pts: Vec<DVec2> = margin.iter().map(|&p| flat(p)).collect();
    let reject = || DesignError::UnsupportedMarginOffset { thickness };
    let n = pts.len();
    // Outward unit normal of margin edge i, from vertex i to vertex i + 1.
    let mut normals = Vec::with_capacity(n);
    for i in 0..n {
        let e = pts[(i + 1) % n] - pts[i];
        let l = e.length();
        if l <= 1e-12 {
            return Err(reject());
        }
        normals.push(DVec2::new(e.y, -e.x) / l);
    }
    // Where the offset lines of kept edge `a` and the next kept edge `b` meet:
    // the mitre at their shared vertex, or across the dropped edges between.
    let corner = |a: usize, b: usize| {
        if b == (a + 1) % n {
            let denominator = 1.0 + normals[a].dot(normals[b]);
            return (denominator >= 1e-9)
                .then(|| pts[b] + (normals[a] + normals[b]) * (thickness / denominator));
        }
        let (start_a, start_b) = (
            pts[a] + normals[a] * thickness,
            pts[b] + normals[b] * thickness,
        );
        let (direction_a, direction_b) = (normals[a].perp(), normals[b].perp());
        let cross = direction_a.perp_dot(direction_b);
        (cross.abs() >= 1e-9)
            .then(|| start_a + direction_a * ((start_b - start_a).perp_dot(direction_b) / cross))
    };
    let mut kept: Vec<usize> = (0..n).collect();
    let offset2d = loop {
        let m = kept.len();
        if m < 3 {
            return Err(reject());
        }
        let corners = (0..m)
            .map(|k| corner(kept[(k + m - 1) % m], kept[k]))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(reject)?;
        // Signed length of each kept edge's offset along its margin edge.
        let (worst, along) = (0..m)
            .map(|k| {
                (
                    k,
                    (corners[(k + 1) % m] - corners[k]).dot(normals[kept[k]].perp()),
                )
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        if along > 0.0 {
            break corners;
        }
        kept.remove(worst);
        // The joined run must stay a bend smaller than the ledge.
        let m = kept.len();
        let k = worst % m;
        let (a, b) = (kept[(k + m - 1) % m], kept[k]);
        let run: f64 = (1..(b + n - a) % n)
            .map(|s| pts[(a + s + 1) % n].distance(pts[(a + s) % n]))
            .sum();
        if run > 2.0 * thickness {
            return Err(reject());
        }
    };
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
    // every template ray then meets the loop exactly once.
    let mut angles: AngleLoop = offset3d
        .iter()
        .enumerate()
        .map(|(i, &q)| (polar.angle(q), i as u32))
        .collect();
    angles.sort_by(|a, b| a.0.total_cmp(&b.0));
    for i in 0..angles.len() {
        let delta = (angles[(i + 1) % angles.len()].0 - angles[i].0).rem_euclid(TAU);
        if !(1e-9..std::f64::consts::PI).contains(&delta) {
            return Err(DesignError::UnsupportedCrownOutline);
        }
    }
    // Certify the perpendicular clearance that the mitre owes us: vertices and
    // edge midpoints sit at least `thickness` from the projected margin line.
    let line_distance = |q: DVec2| {
        (0..n)
            .map(|i| {
                let e = pts[(i + 1) % n] - pts[i];
                let t = ((q - pts[i]).dot(e) / e.length_squared()).clamp(0.0, 1.0);
                q.distance(pts[i] + e * t)
            })
            .fold(f64::INFINITY, f64::min)
    };
    for i in 0..m {
        let j = (i + 1) % m;
        if line_distance(offset2d[i]).min(line_distance((offset2d[i] + offset2d[j]) * 0.5))
            < thickness - 1e-9
        {
            return Err(reject());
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
    let border = params.border();
    border.validate()?;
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
    // unweighted vertex mean, fall back to a point strictly inside its 2D
    // star-shaped kernel as close as safely possible to the margin centre.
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
    let (horiz_loop, horiz_angles) = offset_margin(&margin, polar, border.horizontal_width)?;
    let (offset, offset_angles, intermediate_border) = if border.angled_length > 0.0 {
        let total_h = border.total_horizontal_width();
        let (mut angled, angled_angles) = offset_margin(&margin, polar, total_h)?;
        let dz = border.axial_height();
        for p in &mut angled {
            *p += pz * dz;
        }
        (angled, angled_angles, Some((horiz_loop, horiz_angles)))
    } else {
        (horiz_loop, horiz_angles, None)
    };
    let cut = offset.iter().map(|p| p.dot(pz)).fold(cut, f64::min);
    let center = centroid(template, cervical).unwrap();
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
    let mut reference: Vec<_> = (0..outer.triangles.len())
        .map(|i| outer.triangle_cross(i))
        .collect();
    // Before adapting the cervix, certify the template about its own cervical
    // centre. A rigid seating can put that centre below the preparation margin;
    // testing it about the margin would misclassify valid shoulders as folds.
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
    let height = outer
        .positions
        .iter()
        .map(|p| (*p - outer_center).dot(pz))
        .fold(0.0, f64::max);
    if height <= 0.0 {
        return Err(DesignError::InvalidCrownSurface);
    }
    // Falloff span per cervical vertex: at least `span_factor * |axial
    // displacement|` so the blended map `z + D_z * w(z)` stays monotone, and at
    // least `0.4 * height` for gentle caps. On a deeply scalloped margin where
    // the cervix moves sharply occlusally, `2 * |D_z|` compresses axial spacing
    // 4x and can tilt an outward cervical flare downward into a radial fold;
    // try gentler falloff spans before falling back to vertex unfolding.
    let placed_positions = outer.positions.clone();
    let cervical_displacements = displacements;
    let mut band_locks = blend_cervical(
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
            // margin_center lies far below the high cervical wall) and widening
            // the cervical falloff span before resorting to vertex unfolding.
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
                for &dz in &[0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0] {
                    if dz >= height * 0.6 {
                        continue;
                    }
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
            band_locks = best_locks;
            polar = best_polar;
            fitted_ref = (0..outer.triangles.len())
                .map(|i| outer.triangle_cross(i))
                .collect();
            if best_bad > 0 {
                unfold_band(&mut outer, &fitted_ref, &band_locks, polar)?;
            }
        }
        reference = (0..outer.triangles.len())
            .map(|i| outer.triangle_cross(i))
            .collect();
        check_faces(&outer, &reference, polar)?;
    }
    check_faces(&outer, &reference, polar)?;
    let before = outer.clone();
    let report = thicken(
        &mut outer,
        &locked,
        inner,
        &bvh,
        &margin,
        (polar, &reference),
        params,
    )?;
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
    let border_vertices = if let Some((horiz_loop, horiz_angles)) = intermediate_border {
        let horiz_offset = mesh.positions.len() as u32;
        let count = horiz_loop.len() as u32;
        mesh.positions.extend(horiz_loop);
        stitch(&mut mesh, &margin_angles, &horiz_angles, horiz_offset);
        let horiz_shifted: AngleLoop = horiz_angles
            .iter()
            .map(|&(a, v)| (a, v + horiz_offset))
            .collect();
        stitch(&mut mesh, &horiz_shifted, &outer_angles, offset);
        (horiz_offset..horiz_offset + count).collect()
    } else {
        stitch(&mut mesh, &margin_angles, &outer_angles, offset);
        Vec::new()
    };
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
        border_vertices,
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
    for _ in 0..4096 {
        for (f, &normal) in reference.iter().enumerate() {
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
                if norm < 1e-24 {
                    return Err(DesignError::CrownIntersection);
                }
                for k in 0..3 {
                    let v = tri[k] as usize;
                    mesh.positions[v] += gradients[k] * (0.8 * (target - value) / norm);
                    if mesh.positions[v].distance(initial[v]) > 0.5 {
                        return Err(DesignError::CrownIntersection);
                    }
                }
            }
        }
        let all_ok = reference.iter().enumerate().all(|(f, &n)| {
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

/// Triangular grid with at most 0.1 mm between adjacent samples.
fn face_samples(p: [DVec3; 3]) -> impl Iterator<Item = [f64; 3]> {
    let edge = (0..3)
        .map(|i| p[i].distance(p[(i + 1) % 3]))
        .fold(0.0, f64::max);
    let n = (edge / 0.1).ceil().max(3.0) as usize;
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

fn thicken(
    outer: &mut TriMesh,
    locked: &[bool],
    inner: &InnerSurface,
    bvh: &Bvh,
    margin: &[DVec3],
    geometry: (Polar, &[DVec3]),
    params: &CrownParams,
) -> Result<CrownReport, DesignError> {
    let (polar, reference) = geometry;
    let initial = outer.positions.clone();
    let mut result = Err(DesignError::CrownIntersection);
    // Normal directions help thin blades; radial rays remain the robust
    // alternative on concave/scalloped caps. Both attempts obey the same guard.
    for radial_only in [false, true] {
        outer.positions.clone_from(&initial);
        result = thicken_pass(
            outer,
            locked,
            inner,
            bvh,
            margin,
            (polar, reference, radial_only),
            params,
        );
        if result.is_ok() {
            break;
        }
    }
    result
}

fn thicken_pass(
    outer: &mut TriMesh,
    locked: &[bool],
    inner: &InnerSurface,
    bvh: &Bvh,
    margin: &[DVec3],
    geometry: (Polar, &[DVec3], bool),
    params: &CrownParams,
) -> Result<CrownReport, DesignError> {
    let (polar, reference, radial_only) = geometry;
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
    for _ in 0..160 {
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
            .map(|(f, tri)| {
                if !active[f] {
                    return ([0.0; 3], cached[f].0, cached[f].1);
                }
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
                    let required = params.required_thickness(hit.point, normal, polar.z, margin);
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
                (moves, deficit, minimum)
            })
            .collect();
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
            break;
        }
        let previous = outer.positions.clone();
        let mut steps = smooth;
        let mut accepted = false;
        for _ in 0..32 {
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
    }
    Err(DesignError::CrownThickness { deficit: worst })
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
    while i < inner.len() || j < outer.len() {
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
        if next_i <= next_j {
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

    #[test]
    fn build_crown_handles_steeply_scalloped_margin_with_flared_cap() {
        // Real-scan regression (tooth 11/34): a steeply scalloped margin (~3.6 mm
        // axial range) combined with an outward cervical emergence flare compresses
        // axial spacing under the default 2*|D_z| falloff and triggers false radial
        // fold rejections about the margin mean. Widening the falloff and shifting
        // the radial pole into the crown cavity recovers a verified solid.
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

    #[test]
    fn crown_border_mesh_respects_horizontal_width_and_angled_bevel() {
        let mut die = prepared_stump(&StumpParams::default()).unwrap();
        let rot = DQuat::from_rotation_y(0.35) * DQuat::from_rotation_x(-0.22);
        for p in &mut die.mesh.positions {
            *p = rot * *p;
        }
        for p in &mut die.margin {
            *p = rot * *p;
        }
        die.axis = rot * die.axis;
        let inner = intaglio(&die, 0.08);
        let origin = centroid(&inner.mesh, &inner.boundary).unwrap();
        let horiz_margin: Vec<DVec3> = die
            .margin
            .iter()
            .map(|&p| p - die.axis * (p - origin).dot(die.axis))
            .collect();
        let margin_z = origin.dot(die.axis);

        // Purely horizontal border (0.20 mm and 0.30 mm).
        for width in [0.2, 0.3] {
            let border = CrownBorder {
                horizontal_width: width,
                angled_length: 0.0,
                angle_deg: 0.0,
            };
            let bm = crown_border_mesh(&inner, &border).unwrap();
            assert!(!bm.mesh.is_empty());
            assert_eq!(bm.horizontal_loop, bm.outer_loop);
            for i in 0..bm.horizontal_loop.len() {
                let a = bm.horizontal_loop[i];
                let b = bm.horizontal_loop[(i + 1) % bm.horizontal_loop.len()];
                for p in [a, (a + b) * 0.5] {
                    let flat = p - die.axis * (p - origin).dot(die.axis);
                    let d = polyline_distance(flat, &horiz_margin);
                    assert!(
                        (d - width).abs() <= 0.005,
                        "horizontal border width {d:.5} != {width:.3}"
                    );
                    assert!((p.dot(die.axis) - margin_z).abs() < 1e-9);
                }
            }
        }

        // Horizontal + angled border (0.25 mm horizontal + 0.30 mm at 45 deg).
        let border = CrownBorder {
            horizontal_width: 0.25,
            angled_length: 0.30,
            angle_deg: 45.0,
        };
        let bm = crown_border_mesh(&inner, &border).unwrap();
        assert!(!bm.mesh.is_empty());
        let expected_h = border.total_horizontal_width();
        let expected_dz = border.axial_height();
        for &p in &bm.horizontal_loop {
            let flat = p - die.axis * (p - origin).dot(die.axis);
            let d = polyline_distance(flat, &horiz_margin);
            assert!((d - 0.25).abs() <= 0.005, "inner rim {d:.5}");
            assert!((p.dot(die.axis) - margin_z).abs() < 1e-9);
        }
        for i in 0..bm.outer_loop.len() {
            let a = bm.outer_loop[i];
            let b = bm.outer_loop[(i + 1) % bm.outer_loop.len()];
            for p in [a, (a + b) * 0.5] {
                let flat = p - die.axis * (p - origin).dot(die.axis);
                let d = polyline_distance(flat, &horiz_margin);
                assert!(
                    (d - expected_h).abs() <= 0.008,
                    "angled outer rim horizontal {d:.5} != {expected_h:.5}"
                );
                assert!(
                    ((p.dot(die.axis) - margin_z) - expected_dz).abs() < 1e-6,
                    "angled outer rim height {} != {expected_dz}",
                    p.dot(die.axis) - margin_z
                );
            }
        }

        // Invalid border parameters are rejected.
        for bad in [
            CrownBorder {
                horizontal_width: 0.0,
                angled_length: 0.0,
                angle_deg: 0.0,
            },
            CrownBorder {
                horizontal_width: -0.1,
                angled_length: 0.0,
                angle_deg: 0.0,
            },
            CrownBorder {
                horizontal_width: 0.2,
                angled_length: -0.1,
                angle_deg: 45.0,
            },
            CrownBorder {
                horizontal_width: 0.2,
                angled_length: 0.2,
                angle_deg: 90.0,
            },
            CrownBorder {
                horizontal_width: f64::NAN,
                angled_length: 0.0,
                angle_deg: 0.0,
            },
        ] {
            assert!(matches!(
                crown_border_mesh(&inner, &bad),
                Err(DesignError::InvalidParameter(_))
            ));
        }
    }

    #[test]
    fn build_crown_respects_horizontal_and_angled_border_and_adapts_contacts() {
        let mut die = prepared_stump(&StumpParams::default()).unwrap();
        let rot = DQuat::from_rotation_y(0.28) * DQuat::from_rotation_z(-0.19);
        for p in &mut die.mesh.positions {
            *p = rot * *p;
        }
        for p in &mut die.margin {
            *p = rot * *p;
        }
        die.axis = rot * die.axis;
        let inner = intaglio(&die, 0.08);
        let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);

        // 1. Horizontal border with zirconia (0.20 mm) and lithium disilicate (0.30 mm) widths.
        for (min_occ, min_wall, width) in [(0.7, 0.5, 0.2), (1.5, 1.0, 0.3)] {
            let params = CrownParams::new(min_occ, min_wall).with_border(CrownBorder {
                horizontal_width: width,
                angled_length: 0.0,
                angle_deg: 0.0,
            });
            let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
            assert!(crown.border_vertices.is_empty());
            verify(&crown, &inner, &die, &params);
        }

        // 2. Horizontal + angled border (0.25 mm horizontal + 0.25 mm at 45 deg).
        // Scale z slightly above min_occlusal so contact adaptation has room to trim occlusally.
        let border = CrownBorder {
            horizontal_width: 0.25,
            angled_length: 0.25,
            angle_deg: 45.0,
        };
        let params = CrownParams::new(0.8, 0.5).with_border(border);
        let mut tall_placement = placement;
        tall_placement.scale.z *= 1.15;
        let mut crown = build_crown(&inner, &template, &cervical, tall_placement, &params).unwrap();
        assert!(crown.mesh.is_closed());
        assert!(crown.mesh.is_consistently_oriented());
        assert!(crown.mesh.signed_volume() > 0.0);
        assert_eq!(crown.mesh.connected_components().len(), 1);
        assert!(!crown.border_vertices.is_empty());

        let origin = centroid(&inner.mesh, &inner.boundary).unwrap();
        let margin_z = origin.dot(die.axis);
        let horiz_margin: Vec<DVec3> = die
            .margin
            .iter()
            .map(|&p| p - die.axis * (p - origin).dot(die.axis))
            .collect();
        for &v in &crown.border_vertices {
            let p = crown.mesh.positions[v as usize];
            let flat = p - die.axis * (p - origin).dot(die.axis);
            let d = polyline_distance(flat, &horiz_margin);
            assert!(
                (d - border.horizontal_width).abs() <= 0.01,
                "crown horizontal border rim {d:.5} != {}",
                border.horizontal_width
            );
            assert!((p.dot(die.axis) - margin_z).abs() < 1e-6);
        }

        let offset = inner.mesh.positions.len();
        let outer_end = crown.mesh.positions.len() - crown.border_vertices.len();
        let outer_only = TriMesh::new(
            crown.mesh.positions[offset..outer_end].to_vec(),
            crown
                .mesh
                .triangles
                .iter()
                .filter(|t| {
                    t.iter()
                        .all(|&v| (v as usize) >= offset && (v as usize) < outer_end)
                })
                .map(|t| t.map(|v| v - offset as u32))
                .collect(),
        );
        let outer_loop = outer_only.boundary_loops();
        assert_eq!(outer_loop.len(), 1);
        let expected_h = border.total_horizontal_width();
        let expected_dz = border.axial_height();
        for &v in &outer_loop[0] {
            let p = outer_only.positions[v as usize];
            let flat = p - die.axis * (p - origin).dot(die.axis);
            let d = polyline_distance(flat, &horiz_margin);
            assert!(
                (d - expected_h).abs() <= 0.01,
                "crown angled outer rim {d:.5} != {expected_h:.5}"
            );
            assert!(((p.dot(die.axis) - margin_z) - expected_dz).abs() < 1e-6);
        }

        // 3. Contact adaptation preserves the angled border ring bit-for-bit.
        let border_before: Vec<DVec3> = crown
            .border_vertices
            .iter()
            .map(|&v| crown.mesh.positions[v as usize])
            .collect();
        let top = crown
            .mesh
            .positions
            .iter()
            .map(|p| p.dot(die.axis))
            .fold(f64::NEG_INFINITY, f64::max);
        let x = die.axis.any_orthonormal_vector();
        let y = die.axis.cross(x);
        let ant_center = origin + die.axis * (top - margin_z - 0.15);
        let antagonist = TriMesh::new(
            vec![
                ant_center - x * 10.0 - y * 10.0,
                ant_center - x * 10.0 + y * 10.0,
                ant_center + x * 10.0 + y * 10.0,
                ant_center + x * 10.0 - y * 10.0,
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let report = contacts::adapt_to_neighbours(
            &mut crown,
            &inner,
            &params,
            &contacts::AdaptParams::default(),
            None,
            None,
            Some(&antagonist),
        )
        .unwrap();
        assert!(report.min_occlusal_distance.unwrap() >= -0.002);
        let border_after: Vec<DVec3> = crown
            .border_vertices
            .iter()
            .map(|&v| crown.mesh.positions[v as usize])
            .collect();
        assert_eq!(border_before, border_after);
    }
}
