//! Per-vertex wall thickness measurement (outer to inner surface distance, in mm).

use dentcraft_mesh::{Bvh, TriMesh};
use rayon::prelude::*;

use crate::{Crown, InnerSurface, geometry::unit_axis};

fn inner_is_queryable(mesh: &TriMesh) -> bool {
    !mesh.positions.is_empty()
        && !mesh.triangles.is_empty()
        && mesh.positions.iter().all(|p| p.is_finite())
        && mesh
            .triangles
            .iter()
            .flatten()
            .all(|&v| (v as usize) < mesh.positions.len())
}

/// True 3D wall thickness (mm) at every vertex of `outer`: the Euclidean distance from each
/// vertex of `outer` to the nearest point on `inner`.
///
/// `inner_bvh` must have been built on unmodified `inner`. An empty `outer` returns an empty
/// vector. An empty or malformed `inner` (or a non-finite vertex in `outer`) yields `NaN` for
/// the affected entries. Degenerate zero-area triangles, duplicate vertices and open boundaries
/// are handled without panicking.
pub fn wall_thickness_map(outer: &TriMesh, inner: &TriMesh, inner_bvh: &Bvh) -> Vec<f64> {
    if outer.positions.is_empty() {
        return Vec::new();
    }
    if !inner_is_queryable(inner) {
        return vec![f64::NAN; outer.positions.len()];
    }
    outer
        .positions
        .par_iter()
        .map(|&p| {
            if p.is_finite() {
                inner_bvh
                    .closest_point(inner, p)
                    .map_or(f64::NAN, |hit| hit.distance)
            } else {
                f64::NAN
            }
        })
        .collect()
}

/// Per-vertex wall thickness (mm) for every vertex of `crown.mesh` against `inner`.
///
/// For a standard [`crate::build_crown`] solid (where `inner.mesh` vertices occupy the prefix
/// `0..offset` and the outer cap occupies `offset..`), outer vertices measure their signed 3D
/// distance to `inner.mesh` (negative when an outer point falls inside the die along
/// `inner.axis`, matching the crown builder's thickness check) and inner vertices measure their
/// distance to the outer cap so the intaglio side and cervical seam also carry true thickness.
///
/// For a standalone mesh that does not start with `inner.mesh.positions`, falls back to
/// [`wall_thickness_map`] across all vertices of `crown.mesh`.
pub fn crown_thickness_map(crown: &Crown, inner: &InnerSurface) -> Vec<f64> {
    let n = crown.mesh.positions.len();
    if n == 0 {
        return Vec::new();
    }
    if !inner_is_queryable(&inner.mesh) {
        return vec![f64::NAN; n];
    }
    let inner_bvh = Bvh::build(&inner.mesh);
    let offset = inner.mesh.positions.len();
    let has_inner_prefix = n > offset && crown.mesh.positions[..offset] == inner.mesh.positions;
    if !has_inner_prefix {
        return wall_thickness_map(&crown.mesh, &inner.mesh, &inner_bvh);
    }
    let outer = TriMesh::new(
        crown.mesh.positions[offset..].to_vec(),
        crown
            .mesh
            .triangles
            .iter()
            .filter(|t| t.iter().all(|&v| v as usize >= offset))
            .map(|t| t.map(|v| v - offset as u32))
            .collect(),
    );
    let axis = unit_axis(inner.axis).ok();
    let mut outer_values = wall_thickness_map(&outer, &inner.mesh, &inner_bvh);
    if let Some(axis) = axis {
        outer_values
            .par_iter_mut()
            .zip(&outer.positions)
            .for_each(|(d, &p)| {
                if d.is_finite()
                    && inner_bvh
                        .raycast(&inner.mesh, p + axis * 1e-8, axis)
                        .is_some()
                {
                    *d = -*d;
                }
            });
    }
    let inner_values = if inner_is_queryable(&outer) {
        let outer_bvh = Bvh::build(&outer);
        wall_thickness_map(&inner.mesh, &outer, &outer_bvh)
    } else {
        vec![f64::NAN; offset]
    };
    let mut values = Vec::with_capacity(n);
    values.extend_from_slice(&inner_values);
    values.extend_from_slice(&outer_values);
    values
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{FRAC_PI_2, TAU};

    use glam::{DQuat, DVec3};

    use super::*;
    use crate::synthetic::{ToothParams, crown_template, prepared_tooth};
    use crate::testutil::Lcg;
    use crate::{CrownParams, InnerSurfaceParams, auto_placement, build_crown, inner_surface};

    fn transform(mut mesh: TriMesh, rot: DQuat, shift: DVec3) -> TriMesh {
        for p in &mut mesh.positions {
            *p = rot * *p + shift;
        }
        mesh
    }

    /// Open hemisphere (`z >= 0`) of `radius`, with vertical walls at the equator.
    fn open_hemisphere(radius: f64, segments: u32, rings: u32) -> TriMesh {
        let mut positions = vec![DVec3::Z * radius];
        for ring in 1..=rings {
            let theta = FRAC_PI_2 * ring as f64 / rings as f64;
            for s in 0..segments {
                let phi = TAU * s as f64 / segments as f64;
                positions.push(
                    DVec3::new(
                        theta.sin() * phi.cos(),
                        theta.sin() * phi.sin(),
                        theta.cos(),
                    ) * radius,
                );
            }
        }
        let ring_v = |ring: u32, s: u32| 1 + (ring - 1) * segments + s % segments;
        let mut triangles = Vec::new();
        for s in 0..segments {
            triangles.push([0, ring_v(1, s), ring_v(1, s + 1)]);
        }
        for ring in 1..rings {
            for s in 0..segments {
                let (a, b) = (ring_v(ring, s), ring_v(ring, s + 1));
                let (c, d) = (ring_v(ring + 1, s), ring_v(ring + 1, s + 1));
                triangles.push([a, c, d]);
                triangles.push([a, d, b]);
            }
        }
        TriMesh::new(positions, triangles)
    }

    #[test]
    fn concentric_spherical_shell_thickness_is_within_0_01_mm() {
        let mut rng = Lcg::new(42);
        let rot = rng.rotation();
        let shift = DVec3::new(12.3, -7.4, 5.1);
        for (r_in, expected) in [(4.0, 0.40), (4.0, 0.80), (4.0, 1.20), (3.5, 2.00)] {
            let inner = transform(TriMesh::uv_sphere(r_in, 96, 48), rot, shift);
            let outer = transform(TriMesh::uv_sphere(r_in + expected, 64, 32), rot, shift);
            let bvh = Bvh::build(&inner);
            let map = wall_thickness_map(&outer, &inner, &bvh);
            assert_eq!(map.len(), outer.positions.len());
            let max_err = map
                .iter()
                .map(|&d| (d - expected).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                max_err < 0.01,
                "thickness {expected} mm: max error {max_err:.5} mm exceeded 0.01 mm"
            );
        }
    }

    #[test]
    fn open_steep_walled_shell_thickness_is_within_0_01_mm() {
        let mut rng = Lcg::new(99);
        let rot = rng.rotation();
        let shift = DVec3::new(-4.5, 8.2, -3.1);
        let r_in = 4.0;
        let expected = 0.75;
        let inner = transform(open_hemisphere(r_in, 96, 32), rot, shift);
        let outer = transform(open_hemisphere(r_in + expected, 64, 24), rot, shift);
        assert!(!inner.is_closed() && !outer.is_closed());
        let bvh = Bvh::build(&inner);
        let map = wall_thickness_map(&outer, &inner, &bvh);
        assert_eq!(map.len(), outer.positions.len());
        let max_err = map
            .iter()
            .map(|&d| (d - expected).abs())
            .fold(0.0_f64, f64::max);
        assert!(
            max_err < 0.01,
            "open hemisphere thickness {expected} mm: max error {max_err:.5} mm"
        );
    }

    #[test]
    fn tilted_planar_slab_thickness_is_exact() {
        let mut rng = Lcg::new(7);
        let rot = rng.rotation();
        let shift = DVec3::new(3.0, -2.0, 9.0);
        let expected = 0.65;
        let plate = |z: f64, half: f64| {
            transform(
                TriMesh::new(
                    vec![
                        DVec3::new(-half, -half, z),
                        DVec3::new(half, -half, z),
                        DVec3::new(half, half, z),
                        DVec3::new(-half, half, z),
                        DVec3::new(0.0, 0.0, z),
                    ],
                    vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]],
                ),
                rot,
                shift,
            )
        };
        let inner = plate(0.0, 6.0);
        let outer = plate(expected, 4.0);
        let bvh = Bvh::build(&inner);
        let map = wall_thickness_map(&outer, &inner, &bvh);
        assert_eq!(map.len(), 5);
        for &d in &map {
            assert!((d - expected).abs() < 1e-9, "got {d}, expected {expected}");
        }
    }

    #[test]
    fn crown_thickness_map_covers_built_crown_and_flags_inside_penetration() {
        let die = prepared_tooth(&ToothParams {
            segments: 96,
            wall_steps: 20,
            ..Default::default()
        })
        .unwrap();
        let inner = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: 0.08,
                ..Default::default()
            },
        )
        .unwrap();
        let (template, cervical) = crown_template(4.0, 5.5, 48, 16).unwrap();
        let params = CrownParams::new(0.8, 0.5);
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let mut crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        let values = crown_thickness_map(&crown, &inner);
        assert_eq!(values.len(), crown.mesh.positions.len());
        assert!(values.iter().all(|v| v.is_finite() && *v > 0.0));
        let offset = inner.mesh.positions.len();
        let min_outer = values[offset..]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        assert!(
            min_outer >= params.margin_thickness - 0.01,
            "outer min {min_outer:.4} below ledge {}",
            params.margin_thickness
        );
        // Pushing the top occlusal vertex down inside the die produces a negative thickness.
        let (top_idx, _) = crown.mesh.positions[offset..]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.z.total_cmp(&b.1.z))
            .unwrap();
        let inner_top = inner
            .mesh
            .positions
            .iter()
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);
        crown.mesh.positions[offset + top_idx].z = inner_top - 0.5;
        let penetrated = crown_thickness_map(&crown, &inner);
        assert!(
            penetrated[offset + top_idx] < 0.0,
            "expected negative thickness inside die, got {}",
            penetrated[offset + top_idx]
        );
    }

    #[test]
    fn degenerate_inputs_do_not_panic() {
        let valid = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
            ],
            vec![[0, 1, 2]],
        );
        let valid_bvh = Bvh::build(&valid);
        let empty = TriMesh::default();
        let empty_bvh = Bvh::build(&empty);

        // Empty outer -> empty result.
        assert!(wall_thickness_map(&empty, &valid, &valid_bvh).is_empty());

        // Empty inner -> NaN per outer vertex.
        let nan_map = wall_thickness_map(&valid, &empty, &empty_bvh);
        assert_eq!(nan_map.len(), valid.positions.len());
        assert!(nan_map.iter().all(|v| v.is_nan()));

        // Duplicate vertices get identical finite distances.
        let dup_outer = TriMesh::new(
            vec![
                DVec3::new(0.5, 0.5, 1.0),
                DVec3::new(0.5, 0.5, 1.0),
                DVec3::NAN,
            ],
            vec![[0, 1, 2]],
        );
        let dup_map = wall_thickness_map(&dup_outer, &valid, &valid_bvh);
        assert!((dup_map[0] - 1.0).abs() < 1e-12);
        assert_eq!(dup_map[0], dup_map[1]);
        assert!(dup_map[2].is_nan());

        // Zero-area triangle in inner mesh still yields finite distance without panicking.
        let zero_area = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::X,
                DVec3::X * 2.0,
                DVec3::new(0.0, 2.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 1, 3]],
        );
        let zero_bvh = Bvh::build(&zero_area);
        let m = wall_thickness_map(&dup_outer, &zero_area, &zero_bvh);
        assert!((m[0] - 1.0).abs() < 1e-12);

        // Out-of-bounds triangle index in inner yields NaN instead of panicking.
        let bad_inner = TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::Y], vec![[0, 1, 99]]);
        let bad_map = wall_thickness_map(&valid, &bad_inner, &empty_bvh);
        assert!(bad_map.iter().all(|v| v.is_nan()));
    }
}
