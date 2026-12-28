//! Local 2D cross-section profile of a scan across the margin line (`G1a`).

use dentcraft_mesh::{Bvh, TriMesh, slice_plane};
use glam::{DVec2, DVec3};

/// A 2D cross-section of a scan across the margin at a cursor point.
///
/// Coordinates are in millimetres relative to the section origin (`cursor`):
/// `+x` points radially outward across the margin (away from the preparation centre),
/// and `+y` points along the occlusal axis.
#[derive(Clone, Debug, PartialEq)]
pub struct MarginSection {
    /// Scan profile segments in 2D section coordinates, clipped to `[-half_extent_mm, half_extent_mm]²`.
    pub segments: Vec<[DVec2; 2]>,
    /// Closest point on the current margin curve projected into the section plane, when within
    /// the section window.
    pub margin_point: Option<DVec2>,
    /// Snapped ridge candidate projected into the section plane, when requested and within
    /// the section window.
    pub snapped_point: Option<DVec2>,
    /// Half-width and half-height of the square section window, in millimetres.
    pub half_extent_mm: f64,
    /// Unit outward (+X) direction of the section plane in world space.
    pub radial: DVec3,
    /// Unit occlusal (+Y) direction of the section plane in world space.
    pub axis: DVec3,
}

impl MarginSection {
    /// Projects a 3D world point relative to `origin` into this section's 2D frame, returning
    /// `None` if it lies outside the section window or further than `half_extent_mm` out of
    /// the cutting plane.
    pub fn project_in_window(&self, origin: DVec3, point: DVec3) -> Option<DVec2> {
        if !point.is_finite() || !origin.is_finite() {
            return None;
        }
        let d = point - origin;
        let normal = self.radial.cross(self.axis);
        if d.dot(normal).abs() > self.half_extent_mm {
            return None;
        }
        let xy = DVec2::new(d.dot(self.radial), d.dot(self.axis));
        (xy.x.abs() <= self.half_extent_mm && xy.y.abs() <= self.half_extent_mm).then_some(xy)
    }
}

/// Computes a 2D cross-section of `mesh` across `margin` at `cursor`, oriented vertically by
/// `axis` (+Y occlusal) and horizontally outward across the margin (+X away from the
/// preparation centre).
///
/// When `margin` has at least three finite points, the cutting plane runs perpendicular to
/// the margin's local horizontal tangent at the point on `margin` nearest to `cursor`, and
/// `margin_point` marks that nearest margin point when it falls inside the section window.
/// Without a margin (e.g. before initial detection), the outward direction comes from the
/// scan normal at `cursor` projected perpendicular to `axis`.
///
/// Returns `None` for empty meshes, non-finite inputs, a zero `axis`, or non-positive
/// `half_extent_mm`.
pub fn margin_section(
    mesh: &TriMesh,
    bvh: &Bvh,
    cursor: DVec3,
    axis: DVec3,
    margin: &[DVec3],
    half_extent_mm: f64,
) -> Option<MarginSection> {
    if mesh.is_empty()
        || !cursor.is_finite()
        || !axis.is_finite()
        || !half_extent_mm.is_finite()
        || half_extent_mm <= 0.0
    {
        return None;
    }
    let axis = axis.try_normalize()?;
    let (radial, nearest_margin) = margin_frame(mesh, bvh, cursor, axis, margin);
    let segments = slice_plane(mesh, bvh, cursor, radial, axis, half_extent_mm);
    let mut section = MarginSection {
        segments,
        margin_point: None,
        snapped_point: None,
        half_extent_mm,
        radial,
        axis,
    };
    if let Some(m) = nearest_margin {
        section.margin_point = section.project_in_window(cursor, m);
    }
    Some(section)
}

/// Picks the unit outward radial vector perpendicular to `axis` and, when `margin` has at
/// least three finite points, the closest point on the closed margin polyline to `cursor`.
fn margin_frame(
    mesh: &TriMesh,
    bvh: &Bvh,
    cursor: DVec3,
    axis: DVec3,
    margin: &[DVec3],
) -> (DVec3, Option<DVec3>) {
    if margin.len() >= 3 && margin.iter().all(|p| p.is_finite()) {
        let n = margin.len();
        let mut best_dist2 = f64::INFINITY;
        let mut best_point = margin[0];
        let mut best_seg = 0usize;
        for i in 0..n {
            let a = margin[i];
            let b = margin[(i + 1) % n];
            let ab = b - a;
            let len2 = ab.length_squared();
            let t = if len2 > 0.0 {
                ((cursor - a).dot(ab) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let q = a + ab * t;
            let d2 = q.distance_squared(cursor);
            if d2 < best_dist2 {
                best_dist2 = d2;
                best_point = q;
                best_seg = i;
            }
        }
        let centroid = margin.iter().copied().sum::<DVec3>() / n as f64;
        // Span two segments around `best_seg` to damp single-segment mesh zig-zag.
        let prev = margin[(best_seg + n - 1) % n];
        let next = margin[(best_seg + 2) % n];
        let seg_tan = margin[(best_seg + 1) % n] - margin[best_seg];
        let smooth_tan = next - prev;
        let radial = smooth_tan
            .reject_from_normalized(axis)
            .try_normalize()
            .or_else(|| seg_tan.reject_from_normalized(axis).try_normalize())
            .and_then(|t| t.cross(axis).try_normalize())
            .map(|mut r| {
                if (best_point - centroid).dot(r) < 0.0 {
                    r = -r;
                }
                r
            })
            .or_else(|| {
                (best_point - centroid)
                    .reject_from_normalized(axis)
                    .try_normalize()
            });
        if let Some(r) = radial {
            return (r, Some(best_point));
        }
    }
    let from_normal = bvh
        .closest_point(mesh, cursor)
        .and_then(|hit| {
            let n = mesh.triangle_cross(hit.triangle as usize);
            n.reject_from_normalized(axis).try_normalize()
        })
        .unwrap_or_else(|| axis.any_orthonormal_vector());
    (from_normal, None)
}
