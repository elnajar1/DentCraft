//! Per-vertex and point-sampled wall thickness measurement (outer to inner surface distance, in mm).

use dentcraft_mesh::{Bvh, RayHit, TriMesh};
use glam::DVec3;
use rayon::prelude::*;

use crate::{Crown, CrownParams, InnerSurface, geometry::unit_axis};

/// Builder thickness tolerance (mm), matching [`crate::build_crown`] and
/// [`crate::adapt_to_neighbours`].
pub const THICKNESS_TOLERANCE_MM: f64 = 0.001;

/// Result of measuring crown wall thickness at a single 3D point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThicknessSample {
    /// Signed 3D distance (mm) to the reference surface (negative when inside the die
    /// along the insertion axis).
    pub thickness: f64,
    /// Closest point on the reference surface, used to evaluate
    /// [`CrownParams::required_thickness`].
    pub contact: DVec3,
}

/// Measured wall thickness paired with the crown builder's required minimum at the same location.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThicknessMeasurement {
    /// Signed 3D wall thickness in millimetres (negative when penetrating the die).
    pub thickness: f64,
    /// Local required minimum thickness in millimetres from [`CrownParams::required_thickness`].
    pub required: f64,
    /// Measured on the cervical stitch (closing ledge) joining the inner margin to the outer cap.
    /// The ledge meets the inner surface at zero distance by construction, so, as in
    /// [`crate::CrownReport::min_thickness`], it carries no below-minimum verdict.
    pub ledge: bool,
}

impl ThicknessMeasurement {
    /// Whether `thickness` falls below `required` beyond the builder's 1 µm tolerance. Always
    /// `false` on the closing ledge (see [`Self::ledge`]).
    pub fn is_below_required(self) -> bool {
        !self.ledge
            && self.thickness.is_finite()
            && self.required.is_finite()
            && self.thickness < self.required - THICKNESS_TOLERANCE_MM
    }
}

fn triangles_in_bounds(mesh: &TriMesh) -> bool {
    mesh.triangles
        .iter()
        .flatten()
        .all(|&v| (v as usize) < mesh.positions.len())
}

fn inner_is_queryable(mesh: &TriMesh) -> bool {
    !mesh.positions.is_empty()
        && !mesh.triangles.is_empty()
        && mesh.positions.iter().all(|p| p.is_finite())
        && triangles_in_bounds(mesh)
}

fn margin_polyline(inner: &InnerSurface) -> Vec<DVec3> {
    if inner.boundary.len() < 2 {
        return Vec::new();
    }
    let mut pts = Vec::with_capacity(inner.boundary.len());
    for &v in &inner.boundary {
        let Some(&p) = inner.mesh.positions.get(v as usize) else {
            return Vec::new();
        };
        if !p.is_finite() {
            return Vec::new();
        }
        pts.push(p);
    }
    pts
}

fn required_at(
    params: &CrownParams,
    contact: DVec3,
    normal: DVec3,
    axis: Option<DVec3>,
    margin: &[DVec3],
) -> f64 {
    let Some(axis) = axis else {
        return params.min_wall;
    };
    let normal = normal.try_normalize().unwrap_or(DVec3::ZERO);
    let line = if params.thickness_ramp.is_finite() && params.thickness_ramp > 0.0 {
        margin
    } else {
        &[]
    };
    let req = params.required_thickness(contact, normal, axis, line);
    if req.is_finite() {
        req
    } else {
        params.min_wall
    }
}

fn interpolated_normal(mesh: &TriMesh, normals: &[DVec3], triangle: usize, point: DVec3) -> DVec3 {
    let tri = mesh.triangles[triangle];
    let p = tri.map(|v| mesh.positions[v as usize]);
    let v0 = p[1] - p[0];
    let v1 = p[2] - p[0];
    let v2 = point - p[0];
    let d00 = v0.dot(v0);
    let d01 = v0.dot(v1);
    let d11 = v1.dot(v1);
    let d20 = v2.dot(v0);
    let d21 = v2.dot(v1);
    let denom = d00 * d11 - d01 * d01;
    let face = || {
        mesh.triangle_cross(triangle)
            .try_normalize()
            .unwrap_or(DVec3::Z)
    };
    if !denom.is_finite() || denom.abs() < 1e-24 {
        return face();
    }
    let b1 = ((d11 * d20 - d01 * d21) / denom).clamp(0.0, 1.0);
    let b2 = ((d00 * d21 - d01 * d20) / denom).clamp(0.0, 1.0);
    let b0 = (1.0 - b1 - b2).clamp(0.0, 1.0);
    let n = tri.map(|v| normals[v as usize]);
    (n[0] * b0 + n[1] * b1 + n[2] * b2)
        .try_normalize()
        .unwrap_or_else(face)
}

/// Signed 3D wall thickness at `point` against `inner` (`inner_bvh` built on unmodified `inner`).
///
/// When `axis` is `Some(dir)` (a non-zero finite vector), points from which a ray in `+dir` hits
/// `inner` are classified as inside the die and given a negative thickness, matching
/// [`crate::build_crown`]. Returns `None` when `point` is non-finite or `inner_bvh` is empty.
pub fn signed_wall_thickness_at(
    point: DVec3,
    inner: &TriMesh,
    inner_bvh: &Bvh,
    axis: Option<DVec3>,
) -> Option<ThicknessSample> {
    if !point.is_finite() {
        return None;
    }
    let hit = inner_bvh.closest_point(inner, point)?;
    let mut thickness = hit.distance;
    if let Some(axis) = axis.and_then(|a| unit_axis(a).ok())
        && inner_bvh
            .raycast(inner, point + axis * 1e-8, axis)
            .is_some()
    {
        thickness = -thickness;
    }
    Some(ThicknessSample {
        thickness,
        contact: hit.point,
    })
}

struct BuiltCap {
    offset: usize,
    outer: TriMesh,
    outer_bvh: Bvh,
    outer_normals: Vec<DVec3>,
    outer_queryable: bool,
}

/// Reusable BVH index for exact per-vertex and surface-point thickness and requirement queries
/// on one crown against its [`InnerSurface`].
pub struct CrownThicknessQuery {
    inner_bvh: Bvh,
    built: Option<BuiltCap>,
    crown_normals: Vec<DVec3>,
    axis: Option<DVec3>,
    margin: Vec<DVec3>,
}

impl CrownThicknessQuery {
    /// Builds the spatial index for `crown` against `inner`. Returns `None` when `crown` has no
    /// vertices or `inner.mesh` cannot be queried.
    pub fn new(crown: &Crown, inner: &InnerSurface) -> Option<Self> {
        let n = crown.mesh.positions.len();
        if n == 0 || !inner_is_queryable(&inner.mesh) {
            return None;
        }
        let inner_bvh = Bvh::build(&inner.mesh);
        let offset = inner.mesh.positions.len();
        let has_inner_prefix = n > offset && crown.mesh.positions[..offset] == inner.mesh.positions;
        let (built, crown_normals) = if has_inner_prefix {
            let outer = TriMesh::new(
                crown.mesh.positions[offset..].to_vec(),
                crown
                    .mesh
                    .triangles
                    .iter()
                    .filter(|t| {
                        t.iter()
                            .all(|&v| (v as usize) >= offset && (v as usize) < n)
                    })
                    .map(|t| t.map(|v| v - offset as u32))
                    .collect(),
            );
            let outer_queryable = inner_is_queryable(&outer);
            let outer_bvh = if outer_queryable {
                Bvh::build(&outer)
            } else {
                Bvh::default()
            };
            let outer_normals = outer.vertex_normals();
            (
                Some(BuiltCap {
                    offset,
                    outer,
                    outer_bvh,
                    outer_normals,
                    outer_queryable,
                }),
                Vec::new(),
            )
        } else {
            let normals = if triangles_in_bounds(&crown.mesh) {
                crown.mesh.vertex_normals()
            } else {
                vec![DVec3::Z; n]
            };
            (None, normals)
        };
        let axis = unit_axis(inner.axis).ok();
        let margin = margin_polyline(inner);
        Some(Self {
            inner_bvh,
            built,
            crown_normals,
            axis,
            margin,
        })
    }

    /// Per-vertex wall thickness and local required minimum across every vertex of `crown.mesh`.
    pub fn vertex_measurements(
        &self,
        crown: &Crown,
        inner: &InnerSurface,
        params: &CrownParams,
    ) -> Vec<ThicknessMeasurement> {
        let n = crown.mesh.positions.len();
        if let Some(cap) = &self.built {
            let inner_values: Vec<ThicknessMeasurement> = if cap.outer_queryable {
                inner
                    .mesh
                    .positions
                    .par_iter()
                    .map(|&p| {
                        if let Some(outer_hit) = cap.outer_bvh.closest_point(&cap.outer, p) {
                            let outer_normal = interpolated_normal(
                                &cap.outer,
                                &cap.outer_normals,
                                outer_hit.triangle as usize,
                                outer_hit.point,
                            );
                            let required =
                                required_at(params, p, outer_normal, self.axis, &self.margin);
                            ThicknessMeasurement {
                                thickness: outer_hit.distance,
                                required,
                                ledge: false,
                            }
                        } else {
                            ThicknessMeasurement {
                                thickness: f64::NAN,
                                required: params.min_wall,
                                ledge: false,
                            }
                        }
                    })
                    .collect()
            } else {
                vec![
                    ThicknessMeasurement {
                        thickness: f64::NAN,
                        required: params.min_wall,
                        ledge: false,
                    };
                    cap.offset
                ]
            };
            let outer_values: Vec<ThicknessMeasurement> = cap
                .outer
                .positions
                .par_iter()
                .zip(&cap.outer_normals)
                .map(|(&p, &normal)| {
                    if let Some(sample) =
                        signed_wall_thickness_at(p, &inner.mesh, &self.inner_bvh, self.axis)
                    {
                        let required =
                            required_at(params, sample.contact, normal, self.axis, &self.margin);
                        ThicknessMeasurement {
                            thickness: sample.thickness,
                            required,
                            ledge: false,
                        }
                    } else {
                        ThicknessMeasurement {
                            thickness: f64::NAN,
                            required: params.min_wall,
                            ledge: false,
                        }
                    }
                })
                .collect();
            let mut values = Vec::with_capacity(n);
            values.extend_from_slice(&inner_values);
            values.extend_from_slice(&outer_values);
            values
        } else {
            crown
                .mesh
                .positions
                .par_iter()
                .zip(&self.crown_normals)
                .map(|(&p, &normal)| {
                    if let Some(sample) =
                        signed_wall_thickness_at(p, &inner.mesh, &self.inner_bvh, None)
                    {
                        let required =
                            required_at(params, sample.contact, normal, self.axis, &self.margin);
                        ThicknessMeasurement {
                            thickness: sample.thickness,
                            required,
                            ledge: false,
                        }
                    } else {
                        ThicknessMeasurement {
                            thickness: f64::NAN,
                            required: params.min_wall,
                            ledge: false,
                        }
                    }
                })
                .collect()
        }
    }

    /// Exact 3D wall thickness and local required minimum at a raycast hit point on `crown.mesh`.
    pub fn measure_surface_point(
        &self,
        crown: &Crown,
        inner: &InnerSurface,
        params: &CrownParams,
        hit: &RayHit,
    ) -> Option<ThicknessMeasurement> {
        if !hit.point.is_finite() {
            return None;
        }
        let &tri = crown.mesh.triangles.get(hit.triangle as usize)?;
        if tri
            .iter()
            .any(|&v| (v as usize) >= crown.mesh.positions.len())
        {
            return None;
        }
        let face_normal = || {
            crown
                .mesh
                .triangle_cross(hit.triangle as usize)
                .try_normalize()
                .unwrap_or(DVec3::Z)
        };
        if let Some(cap) = &self.built {
            if tri.iter().all(|&v| (v as usize) < cap.offset) {
                if !cap.outer_queryable {
                    return None;
                }
                let outer_hit = cap.outer_bvh.closest_point(&cap.outer, hit.point)?;
                let outer_normal = interpolated_normal(
                    &cap.outer,
                    &cap.outer_normals,
                    outer_hit.triangle as usize,
                    outer_hit.point,
                );
                let required =
                    required_at(params, hit.point, outer_normal, self.axis, &self.margin);
                return Some(ThicknessMeasurement {
                    thickness: outer_hit.distance,
                    required,
                    ledge: false,
                });
            }
            let sample =
                signed_wall_thickness_at(hit.point, &inner.mesh, &self.inner_bvh, self.axis)?;
            let outer_face = tri.iter().all(|&v| (v as usize) >= cap.offset);
            let normal = if outer_face {
                let n = tri.map(|v| cap.outer_normals[v as usize - cap.offset]);
                (n[0] * hit.barycentric.x + n[1] * hit.barycentric.y + n[2] * hit.barycentric.z)
                    .try_normalize()
                    .unwrap_or_else(face_normal)
            } else {
                face_normal()
            };
            let required = required_at(params, sample.contact, normal, self.axis, &self.margin);
            Some(ThicknessMeasurement {
                thickness: sample.thickness,
                required,
                // Mixed inner/outer indices: a cervical stitch triangle of the closing ledge.
                ledge: !outer_face,
            })
        } else {
            let sample = signed_wall_thickness_at(hit.point, &inner.mesh, &self.inner_bvh, None)?;
            let n = tri.map(|v| self.crown_normals[v as usize]);
            let normal =
                (n[0] * hit.barycentric.x + n[1] * hit.barycentric.y + n[2] * hit.barycentric.z)
                    .try_normalize()
                    .unwrap_or_else(face_normal);
            let required = required_at(params, sample.contact, normal, self.axis, &self.margin);
            Some(ThicknessMeasurement {
                thickness: sample.thickness,
                required,
                ledge: false,
            })
        }
    }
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

    /// Brute-force 3D point-to-mesh distance oracle for independent verification on noisy meshes.
    fn brute_force_distance(mesh: &TriMesh, point: DVec3) -> f64 {
        mesh.triangles
            .iter()
            .map(|tri| {
                let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
                closest_on_triangle_oracle(a, b, c, point).distance(point)
            })
            .fold(f64::INFINITY, f64::min)
    }

    fn closest_on_triangle_oracle(a: DVec3, b: DVec3, c: DVec3, p: DVec3) -> DVec3 {
        let ab = b - a;
        let ac = c - a;
        let ap = p - a;
        let d1 = ab.dot(ap);
        let d2 = ac.dot(ap);
        if d1 <= 0.0 && d2 <= 0.0 {
            return a;
        }
        let bp = p - b;
        let d3 = ab.dot(bp);
        let d4 = ac.dot(bp);
        if d3 >= 0.0 && d4 <= d3 {
            return b;
        }
        let vc = d1 * d4 - d3 * d2;
        if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
            return a + ab * (d1 / (d1 - d3));
        }
        let cp = p - c;
        let d5 = ab.dot(cp);
        let d6 = ac.dot(cp);
        if d6 >= 0.0 && d5 <= d6 {
            return c;
        }
        let vb = d5 * d2 - d1 * d6;
        if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
            return a + ac * (d2 / (d2 - d6));
        }
        let va = d3 * d6 - d5 * d4;
        if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
            return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
        }
        let denom = 1.0 / (va + vb + vc);
        a + ab * (vb * denom) + ac * (vc * denom)
    }

    #[test]
    fn coarse_shell_centroids_and_edge_midpoints_match_true_distance_not_vertex_blend() {
        let mut rng = Lcg::new(314);
        let rot = rng.rotation();
        let shift = DVec3::new(-6.2, 4.7, 9.3);
        let r_in = 4.0;
        let nominal = 0.80;
        let inner = transform(TriMesh::uv_sphere(r_in, 96, 48), rot, shift);
        // Coarse 24 x 12 outer mesh where flat triangle interiors sit ~0.073 mm closer to the
        // inner sphere than the vertices.
        let outer = transform(TriMesh::uv_sphere(r_in + nominal, 24, 12), rot, shift);
        let inner_bvh = Bvh::build(&inner);
        let vertex_values = wall_thickness_map(&outer, &inner, &inner_bvh);
        let mut max_err = 0.0_f64;
        let mut max_blend_overestimate = 0.0_f64;
        for tri in &outer.triangles {
            let p = tri.map(|v| outer.positions[v as usize]);
            let v_vals = tri.map(|v| vertex_values[v as usize]);
            let samples = [
                ((p[0] + p[1]) * 0.5, (v_vals[0] + v_vals[1]) * 0.5),
                ((p[1] + p[2]) * 0.5, (v_vals[1] + v_vals[2]) * 0.5),
                ((p[2] + p[0]) * 0.5, (v_vals[2] + v_vals[0]) * 0.5),
                (
                    (p[0] + p[1] + p[2]) / 3.0,
                    (v_vals[0] + v_vals[1] + v_vals[2]) / 3.0,
                ),
            ];
            for (pt, blended) in samples {
                let sample = signed_wall_thickness_at(pt, &inner, &inner_bvh, None).unwrap();
                let analytical = (pt - shift).length() - r_in;
                max_err = max_err.max((sample.thickness - analytical).abs());
                max_blend_overestimate = max_blend_overestimate.max(blended - sample.thickness);
            }
        }
        assert!(
            max_err < 0.01,
            "coarse shell interior max error {max_err:.5} mm exceeded 0.01 mm"
        );
        assert!(
            max_blend_overestimate > 0.05,
            "expected vertex blend to overestimate coarse centroid by > 0.05 mm, got {max_blend_overestimate:.4}"
        );
    }

    #[test]
    fn noisy_steep_walled_shell_matches_true_3d_distance_at_vertices_midpoints_and_centroids() {
        let mut rng = Lcg::new(2026);
        let rot = rng.rotation();
        let shift = DVec3::new(7.1, -5.8, 2.4);
        let r_in = 4.0;
        let nominal = 0.75;
        let noise_amp = 0.025;
        let mut inner = open_hemisphere(r_in, 48, 16);
        for p in &mut inner.positions {
            let dir = p.normalize();
            *p += dir * ((rng.unit() * 2.0 - 1.0) * noise_amp);
        }
        let mut outer = open_hemisphere(r_in + nominal, 24, 12);
        for p in &mut outer.positions {
            let dir = p.normalize();
            *p += dir * ((rng.unit() * 2.0 - 1.0) * noise_amp);
        }
        let inner = transform(inner, rot, shift);
        let outer = transform(outer, rot, shift);
        let inner_bvh = Bvh::build(&inner);

        let vmap = wall_thickness_map(&outer, &inner, &inner_bvh);
        for (&p, &d) in outer.positions.iter().zip(&vmap) {
            let exact = brute_force_distance(&inner, p);
            assert!(
                (d - exact).abs() < 1e-9,
                "vertex distance {d} differed from exact {exact}"
            );
        }
        for tri in outer.triangles.iter().step_by(3) {
            let p = tri.map(|v| outer.positions[v as usize]);
            for pt in [
                (p[0] + p[1]) * 0.5,
                (p[1] + p[2]) * 0.5,
                (p[2] + p[0]) * 0.5,
                (p[0] + p[1] + p[2]) / 3.0,
            ] {
                let sample = signed_wall_thickness_at(pt, &inner, &inner_bvh, None).unwrap();
                let exact = brute_force_distance(&inner, pt);
                assert!(
                    (sample.thickness - exact).abs() < 1e-9,
                    "interior distance {} differed from exact {exact}",
                    sample.thickness
                );
            }
        }
    }

    #[test]
    fn crown_thickness_map_handles_all_degenerate_branches() {
        let report = crate::CrownReport {
            min_thickness: 0.0,
            thickened_area: 0.0,
            max_thickening: 0.0,
        };
        let valid_inner_mesh = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
            ],
            vec![[0, 1, 2]],
        );
        let valid_inner = InnerSurface {
            mesh: valid_inner_mesh.clone(),
            boundary: vec![0, 1, 2],
            target_gaps: vec![0.0; 3],
            axis: DVec3::Z,
        };

        // 1. Empty crown -> empty result.
        let empty_crown = Crown {
            mesh: TriMesh::default(),
            margin_vertices: vec![],
            radial_pole: DVec3::ZERO,
            report,
        };
        assert!(crown_thickness_map(&empty_crown, &valid_inner).is_empty());
        assert!(CrownThicknessQuery::new(&empty_crown, &valid_inner).is_none());

        // 2. Unqueryable inner surface (empty, non-finite vertex, or out-of-bounds triangle index).
        let outer_only = Crown {
            mesh: TriMesh::new(
                vec![
                    DVec3::new(0.2, 0.2, 0.8),
                    DVec3::new(1.0, 0.2, 0.8),
                    DVec3::new(0.2, 1.0, 0.8),
                ],
                vec![[0, 1, 2]],
            ),
            margin_vertices: vec![],
            radial_pole: DVec3::ZERO,
            report,
        };
        for bad_mesh in [
            TriMesh::default(),
            TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::NAN], vec![[0, 1, 2]]),
            TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::Y], vec![[0, 1, 99]]),
        ] {
            let bad_inner = InnerSurface {
                mesh: bad_mesh,
                boundary: vec![],
                target_gaps: vec![],
                axis: DVec3::Z,
            };
            let vals = crown_thickness_map(&outer_only, &bad_inner);
            assert_eq!(vals.len(), outer_only.mesh.positions.len());
            assert!(vals.iter().all(|v| v.is_nan()));
            assert!(CrownThicknessQuery::new(&outer_only, &bad_inner).is_none());
        }

        // 3. Missing inner prefix (standalone crown mesh) falls back to wall_thickness_map.
        let standalone_vals = crown_thickness_map(&outer_only, &valid_inner);
        assert_eq!(standalone_vals.len(), 3);
        assert!(standalone_vals.iter().all(|&v| (v - 0.8).abs() < 1e-12));
        let q_standalone = CrownThicknessQuery::new(&outer_only, &valid_inner).unwrap();
        let m_standalone = q_standalone.vertex_measurements(
            &outer_only,
            &valid_inner,
            &CrownParams::new(0.7, 0.5),
        );
        assert!(
            m_standalone
                .iter()
                .all(|m| (m.thickness - 0.8).abs() < 1e-12)
        );

        // 4. Inner prefix present, extra outer vertices present, but NO outer-only triangles (empty outer cap).
        let mut empty_cap_positions = valid_inner_mesh.positions.clone();
        empty_cap_positions.extend([DVec3::new(0.2, 0.2, 0.9), DVec3::new(1.0, 0.2, 0.9)]);
        // Only the inner triangle and one stitch triangle (none with all vertices >= 3).
        let empty_cap_crown = Crown {
            mesh: TriMesh::new(empty_cap_positions, vec![[0, 1, 2], [0, 1, 3]]),
            margin_vertices: vec![0, 1, 2],
            radial_pole: DVec3::ZERO,
            report,
        };
        let empty_cap_vals = crown_thickness_map(&empty_cap_crown, &valid_inner);
        assert_eq!(empty_cap_vals.len(), 5);
        assert!(empty_cap_vals[..3].iter().all(|v| v.is_nan()));
        assert!(empty_cap_vals[3..].iter().all(|&v| (v - 0.9).abs() < 1e-12));
        let q_empty_cap = CrownThicknessQuery::new(&empty_cap_crown, &valid_inner).unwrap();
        let m_empty_cap = q_empty_cap.vertex_measurements(
            &empty_cap_crown,
            &valid_inner,
            &CrownParams::new(0.7, 0.5),
        );
        assert!(m_empty_cap[..3].iter().all(|m| m.thickness.is_nan()));
        assert!(
            m_empty_cap[3..]
                .iter()
                .all(|m| (m.thickness - 0.9).abs() < 1e-12)
        );
    }

    #[test]
    fn crown_thickness_query_matches_builder_required_thickness_across_cervical_wall_and_occlusal()
    {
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
        // 3Y zirconia: 0.7 mm occlusal, 0.5 mm wall, 0.08 mm margin ledge.
        let params = CrownParams::new(0.7, 0.5);
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let mut crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();

        let query = CrownThicknessQuery::new(&crown, &inner).unwrap();
        let measurements = query.vertex_measurements(&crown, &inner, &params);
        let offset = inner.mesh.positions.len();
        // A valid built crown has no vertex below the builder's requirement (no false red cervical ring).
        let below: Vec<_> = measurements
            .iter()
            .enumerate()
            .filter(|(_, m)| m.is_below_required())
            .collect();
        assert!(
            below.is_empty(),
            "valid built crown had {} vertices below required thickness, first: {:?}",
            below.len(),
            below.first()
        );
        // Cervical vertices have required thickness near margin_thickness (0.08 mm) and actual < 0.5 mm.
        assert!(
            measurements[offset..]
                .iter()
                .any(|m| m.thickness < params.min_wall && m.required < 0.15)
        );
        // Occlusal vertices have required thickness at min_occlusal (0.70 mm).
        assert!(
            measurements[offset..]
                .iter()
                .any(|m| (m.required - params.min_occlusal).abs() < 1e-3)
        );

        // Thin the top occlusal vertex to 0.60 mm (above 0.50 mm wall, below 0.70 mm occlusal).
        let (top_idx, _) = crown.mesh.positions[offset..]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.z.total_cmp(&b.1.z))
            .unwrap();
        let top_p = crown.mesh.positions[offset + top_idx];
        let inner_bvh = Bvh::build(&inner.mesh);
        let hit = inner_bvh.closest_point(&inner.mesh, top_p).unwrap();
        let dir = (top_p - hit.point).normalize();
        crown.mesh.positions[offset + top_idx] = hit.point + dir * 0.60;

        let thinned_query = CrownThicknessQuery::new(&crown, &inner).unwrap();
        let thinned = thinned_query.vertex_measurements(&crown, &inner, &params);
        let m = thinned[offset + top_idx];
        assert!(
            (m.thickness - 0.60).abs() < 0.02,
            "expected ~0.60 mm thickness, got {}",
            m.thickness
        );
        assert!(
            m.required > 0.68,
            "expected occlusal required ~0.70 mm, got {}",
            m.required
        );
        assert!(
            m.is_below_required(),
            "0.60 mm occlusal should be flagged below 0.70 mm min"
        );
    }

    #[test]
    fn closing_ledge_surface_points_carry_no_below_required_verdict() {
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
        // 3Y zirconia: 0.7 mm occlusal, 0.5 mm wall, 0.08 mm margin ledge.
        let params = CrownParams::new(0.7, 0.5);
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        let query = CrownThicknessQuery::new(&crown, &inner).unwrap();
        let offset = inner.mesh.positions.len() as u32;
        let at_centroid = |i: usize| {
            let t = crown.mesh.triangles[i];
            let point = t
                .iter()
                .map(|&v| crown.mesh.positions[v as usize])
                .sum::<DVec3>()
                / 3.0;
            let hit = RayHit {
                triangle: i as u32,
                t: 0.0,
                point,
                barycentric: DVec3::splat(1.0 / 3.0),
            };
            query
                .measure_surface_point(&crown, &inner, &params, &hit)
                .unwrap()
        };
        let mut thin_ledge = 0;
        let mut ledge_count = 0;
        for (i, t) in crown.mesh.triangles.iter().enumerate() {
            let outer = t.iter().filter(|&&v| v >= offset).count();
            if outer == 0 || outer == 3 {
                continue;
            }
            ledge_count += 1;
            let m = at_centroid(i);
            if m.thickness < m.required - THICKNESS_TOLERANCE_MM {
                thin_ledge += 1;
            }
            assert!(
                !m.is_below_required(),
                "ledge triangle {i} flagged below required: {m:?}"
            );
        }
        assert!(ledge_count > 0, "built crown has no stitch triangles");
        // The ledge really is thinner than the cervical requirement, so the rule is exercised.
        assert!(
            thin_ledge > 0,
            "no ledge centroid thinner than its requirement"
        );
        // Outer cap faces of the valid crown keep their verdict and are not below it.
        for (i, t) in crown.mesh.triangles.iter().enumerate() {
            if t.iter().all(|&v| v >= offset) {
                assert!(!at_centroid(i).is_below_required(), "outer face {i}");
            }
        }
    }
}
