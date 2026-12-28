//! Local planar cross-sections of a triangle mesh.

use glam::{DVec2, DVec3};

use crate::{Aabb, Bvh, TriMesh};

/// Intersects `mesh` with the plane through `origin` spanned by `right` (+X) and `up` (+Y),
/// returning 2D segments in that plane clipped to `[-half_extent, half_extent]²`.
///
/// `right` and `up` need not be unit length or strictly orthogonal: `up` is normalized first,
/// then `right` is orthonormalized against it. Empty meshes, non-finite inputs, collinear
/// frame vectors, zero-area/coplanar triangles, and non-positive `half_extent` return an
/// empty list (or omit the degenerate triangles).
pub fn slice_plane(
    mesh: &TriMesh,
    bvh: &Bvh,
    origin: DVec3,
    right: DVec3,
    up: DVec3,
    half_extent: f64,
) -> Vec<[DVec2; 2]> {
    if mesh.is_empty()
        || !origin.is_finite()
        || !right.is_finite()
        || !up.is_finite()
        || !half_extent.is_finite()
        || half_extent <= 0.0
    {
        return Vec::new();
    }
    let Some(v) = up.try_normalize() else {
        return Vec::new();
    };
    let Some(u) = right.reject_from_normalized(v).try_normalize() else {
        return Vec::new();
    };
    let normal = u.cross(v);
    let reach = half_extent * std::f64::consts::SQRT_2 + 1e-6;
    let query = Aabb {
        min: origin - DVec3::splat(reach),
        max: origin + DVec3::splat(reach),
    };
    let eps = 1e-12;
    let mut segments = Vec::new();
    let mut on_plane_edges = std::collections::HashSet::<(u32, u32)>::new();
    bvh.query_aabb(query, |tri_idx| {
        let tri = mesh.triangle(tri_idx as usize);
        if tri.iter().any(|p| !p.is_finite()) {
            return;
        }
        if mesh.triangle_cross(tri_idx as usize).length_squared() <= 1e-24 {
            return;
        }
        let d = tri.map(|p| (p - origin).dot(normal));
        let pos = d.iter().filter(|&&x| x > eps).count();
        let neg = d.iter().filter(|&&x| x < -eps).count();
        let zero = 3 - pos - neg;
        if pos == 3 || neg == 3 || zero == 3 || (zero == 1 && (pos == 2 || neg == 2)) {
            return;
        }
        if zero == 2 {
            let verts = mesh.triangles[tri_idx as usize];
            let mut pair = [0u32; 2];
            let mut k = 0usize;
            for (&dist, &v) in d.iter().zip(&verts) {
                if dist.abs() <= eps {
                    pair[k] = v;
                    k += 1;
                }
            }
            let edge = (pair[0].min(pair[1]), pair[0].max(pair[1]));
            if !on_plane_edges.insert(edge) {
                return;
            }
        }
        let mut pts = [DVec3::ZERO; 2];
        let mut count = 0usize;
        let mut push = |q: DVec3| {
            if count == 0 || (count == 1 && q.distance_squared(pts[0]) > 1e-18) {
                pts[count] = q;
                count += 1;
            }
        };
        for &(i, j) in &[(0usize, 1usize), (1, 2), (2, 0)] {
            if d[i].abs() <= eps {
                push(tri[i]);
            } else if (d[i] > eps && d[j] < -eps) || (d[i] < -eps && d[j] > eps) {
                let t = d[i] / (d[i] - d[j]);
                push(tri[i] + (tri[j] - tri[i]) * t);
            }
        }
        if count < 2 {
            return;
        }
        let a = DVec2::new((pts[0] - origin).dot(u), (pts[0] - origin).dot(v));
        let b = DVec2::new((pts[1] - origin).dot(u), (pts[1] - origin).dot(v));
        if let Some(clipped) = clip_segment_square(a, b, half_extent)
            && clipped[0].distance_squared(clipped[1]) > 1e-14
        {
            segments.push(clipped);
        }
    });
    segments
}

/// Liang-Barsky clipping of the 2D segment `[a, b]` to `[-half, half]²`.
fn clip_segment_square(a: DVec2, b: DVec2, half: f64) -> Option<[DVec2; 2]> {
    let d = b - a;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let checks = [
        (-d.x, a.x + half),
        (d.x, half - a.x),
        (-d.y, a.y + half),
        (d.y, half - a.y),
    ];
    for (p, q) in checks {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    (t0 <= t1).then_some([a + d * t0, a + d * t1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slicing_a_sphere_through_its_centre_gives_a_circle() {
        let radius = 5.0;
        let mesh = TriMesh::uv_sphere(radius, 64, 32);
        let bvh = Bvh::build(&mesh);
        let segs = slice_plane(&mesh, &bvh, DVec3::ZERO, DVec3::X, DVec3::Z, 6.0);
        assert!(segs.len() >= 32, "only {} segments", segs.len());
        let mut total_length = 0.0;
        for [a, b] in &segs {
            assert!(
                (a.length() - radius).abs() < 0.05,
                "endpoint {a} off circle of radius {radius}"
            );
            assert!(
                (b.length() - radius).abs() < 0.05,
                "endpoint {b} off circle of radius {radius}"
            );
            total_length += a.distance(*b);
        }
        let expected = std::f64::consts::TAU * radius;
        assert!(
            (total_length - expected).abs() < 0.5,
            "circumference {total_length} vs {expected}"
        );
    }

    #[test]
    fn slicing_clips_segments_to_the_local_window() {
        // Large triangle lying in the XY plane, sliced by the XZ plane (y = 0).
        let mesh = TriMesh::new(
            vec![
                DVec3::new(-10.0, -5.0, 0.0),
                DVec3::new(10.0, -5.0, 0.0),
                DVec3::new(0.0, 5.0, 0.0),
            ],
            vec![[0, 1, 2]],
        );
        let bvh = Bvh::build(&mesh);
        let segs = slice_plane(&mesh, &bvh, DVec3::ZERO, DVec3::X, DVec3::Z, 1.5);
        assert_eq!(segs.len(), 1);
        let [a, b] = segs[0];
        assert!((a.x.abs() - 1.5).abs() < 1e-9 && (b.x.abs() - 1.5).abs() < 1e-9);
        assert!(a.y.abs() < 1e-9 && b.y.abs() < 1e-9);
        assert!((a.distance(b) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn slicing_rejects_degenerate_and_empty_inputs() {
        let empty = TriMesh::default();
        let ebvh = Bvh::build(&empty);
        assert!(slice_plane(&empty, &ebvh, DVec3::ZERO, DVec3::X, DVec3::Z, 2.0).is_empty());

        // Zero-area triangle and duplicate vertices.
        let deg = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::X,
                DVec3::X * 2.0,
                DVec3::ZERO,
                DVec3::ZERO,
            ],
            vec![[0, 1, 2], [0, 3, 4]],
        );
        let dbvh = Bvh::build(&deg);
        assert!(slice_plane(&deg, &dbvh, DVec3::ZERO, DVec3::X, DVec3::Z, 2.0).is_empty());

        let mesh = crate::tests::cube(2.0);
        let bvh = Bvh::build(&mesh);
        // Parallel right & up, non-positive extent, non-finite inputs.
        assert!(slice_plane(&mesh, &bvh, DVec3::ONE, DVec3::Z, DVec3::Z, 2.0).is_empty());
        assert!(slice_plane(&mesh, &bvh, DVec3::ONE, DVec3::X, DVec3::Z, 0.0).is_empty());
        assert!(slice_plane(&mesh, &bvh, DVec3::ONE, DVec3::X, DVec3::Z, -1.0).is_empty());
        assert!(slice_plane(&mesh, &bvh, DVec3::NAN, DVec3::X, DVec3::Z, 2.0).is_empty());
        assert!(slice_plane(&mesh, &bvh, DVec3::ONE, DVec3::X, DVec3::Z, f64::NAN).is_empty());
    }
}
