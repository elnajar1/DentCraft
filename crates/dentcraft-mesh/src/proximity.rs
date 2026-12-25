//! Accurate distance, ray and mesh-to-mesh proximity queries on top of parry3d (Apache-2.0,
//! dimforge). Build once per mesh, query many times.

use glam::DVec3;
use parry3d_f64::math::{Pose, Vector};
use parry3d_f64::query::{PointQuery, Ray, RayCast};
use parry3d_f64::shape::TriMesh as ParryMesh;

use crate::{ClosestPoint, RayHit, TriMesh};

fn to_parry(v: DVec3) -> Vector {
    Vector::new(v.x, v.y, v.z)
}

fn from_parry(v: Vector) -> DVec3 {
    DVec3::new(v.x, v.y, v.z)
}

/// A mesh prepared for repeated proximity queries (a BVH built once by parry3d).
///
/// Unlike [`crate::Bvh`] it owns its own copy of the geometry, so queries do not need the source
/// mesh. Rebuild after editing the mesh.
pub struct MeshProximity {
    shape: ParryMesh,
}

impl std::fmt::Debug for MeshProximity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeshProximity")
            .field("triangles", &self.shape.indices().len())
            .finish()
    }
}

impl MeshProximity {
    /// Builds the query structure. `None` for a mesh without triangles or whose triangles
    /// parry rejects.
    pub fn build(mesh: &TriMesh) -> Option<Self> {
        if mesh.is_empty() {
            return None;
        }
        let vertices = mesh.positions.iter().map(|p| to_parry(*p)).collect();
        let shape = ParryMesh::new(vertices, mesh.triangles.clone()).ok()?;
        Some(Self { shape })
    }

    /// The surface point nearest to `p`, whether `p` is inside or outside the mesh.
    pub fn closest_point(&self, p: DVec3) -> Option<ClosestPoint> {
        let proj = self.shape.project_local_point(to_parry(p), false);
        let id = proj.subshape;
        let point = from_parry(proj.point);
        Some(ClosestPoint {
            triangle: id,
            point,
            distance: (point - p).length(),
        })
    }

    /// Distance from `p` to the mesh surface, in mm.
    pub fn distance(&self, p: DVec3) -> f64 {
        self.closest_point(p).map_or(f64::INFINITY, |c| c.distance)
    }

    /// First surface hit along the ray `origin + t * dir`, `t >= 0`.
    pub fn raycast(&self, origin: DVec3, dir: DVec3) -> Option<RayHit> {
        let ray = Ray::new(to_parry(origin), to_parry(dir));
        let hit = self
            .shape
            .cast_local_ray_and_get_normal(&ray, f64::MAX, false)?;
        let t = hit.time_of_impact;
        let point = origin + dir * t;
        let triangle = hit.subshape;
        let tri = self.shape.triangle(triangle);
        let barycentric = barycentric(
            point,
            from_parry(tri.a),
            from_parry(tri.b),
            from_parry(tri.c),
        );
        Some(RayHit {
            triangle,
            t,
            point,
            barycentric,
        })
    }

    /// Smallest distance between the two surfaces, in mm; 0 when they touch or intersect.
    pub fn distance_to(&self, other: &MeshProximity) -> f64 {
        parry3d_f64::query::distance(&Pose::IDENTITY, &self.shape, &Pose::IDENTITY, &other.shape)
            .map(|d| d.distance)
            .unwrap_or(f64::INFINITY)
    }
}

fn barycentric(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> DVec3 {
    let (v0, v1, v2) = (b - a, c - a, p - a);
    let (d00, d01, d11) = (v0.dot(v0), v0.dot(v1), v1.dot(v1));
    let (d20, d21) = (v2.dot(v0), v2.dot(v1));
    let denom = d00 * d11 - d01 * d01;
    if denom.abs() < f64::EPSILON {
        return DVec3::new(1.0, 0.0, 0.0);
    }
    let v = (d11 * d20 - d01 * d21) / denom;
    let w = (d00 * d21 - d01 * d20) / denom;
    DVec3::new(1.0 - v - w, v, w)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Bvh;
    use crate::tests::cube;
    use std::time::Instant;

    const TOL: f64 = 1e-4;

    fn shifted(mesh: &TriMesh, d: DVec3) -> TriMesh {
        TriMesh::new(
            mesh.positions.iter().map(|p| *p + d).collect(),
            mesh.triangles.clone(),
        )
    }

    #[test]
    fn empty_and_degenerate_meshes() {
        assert!(MeshProximity::build(&TriMesh::default()).is_none());
        // A zero-area triangle must not panic.
        let flat = TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::X * 2.0], vec![[0, 1, 2]]);
        if let Some(q) = MeshProximity::build(&flat) {
            assert!(q.distance(DVec3::new(1.0, 1.0, 0.0)).is_finite());
        }
    }

    #[test]
    fn open_boundary_mesh_distances_and_rays() {
        // One open triangle: every edge is a boundary.
        let tri = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
            ],
            vec![[0, 1, 2]],
        );
        let q = MeshProximity::build(&tri).unwrap();
        // Above the interior, from either side.
        assert!((q.distance(DVec3::new(0.5, 0.5, 1.0)) - 1.0).abs() < TOL);
        assert!((q.distance(DVec3::new(0.5, 0.5, -1.0)) - 1.0).abs() < TOL);
        // Beyond the open edge, the nearest point is on the boundary.
        let beyond = q.closest_point(DVec3::new(2.0, 2.0, 0.0)).unwrap();
        assert!((beyond.distance - 2f64.sqrt()).abs() < TOL);
        assert!((beyond.point - DVec3::new(1.0, 1.0, 0.0)).length() < TOL);
        // Off a vertex.
        assert!((q.distance(DVec3::new(3.0, 0.0, 0.0)) - 1.0).abs() < TOL);
        // Rays hit the interior from both sides and miss past the boundary.
        let hit = q.raycast(DVec3::new(0.5, 0.5, 1.0), -DVec3::Z).unwrap();
        assert!((hit.t - 1.0).abs() < TOL);
        let back = q.raycast(DVec3::new(0.5, 0.5, -1.0), DVec3::Z).unwrap();
        assert!((back.t - 1.0).abs() < TOL);
        assert!(q.raycast(DVec3::new(1.5, 1.5, 1.0), -DVec3::Z).is_none());
        // Mesh to mesh across an open sheet.
        let above = MeshProximity::build(&shifted(&tri, DVec3::new(0.0, 0.0, 0.75))).unwrap();
        assert!((q.distance_to(&above) - 0.75).abs() < TOL);

        // A cube with its top face removed: a ray from inside escapes through the opening.
        let cube = cube(2.0);
        let b = cube.bounds().unwrap();
        let open_top: Vec<[u32; 3]> = cube
            .triangles
            .iter()
            .copied()
            .filter(|t| {
                !t.iter()
                    .all(|&i| (cube.positions[i as usize].z - b.max.z).abs() < TOL)
            })
            .collect();
        assert_eq!(open_top.len(), cube.triangles.len() - 2);
        let q = MeshProximity::build(&TriMesh::new(cube.positions.clone(), open_top)).unwrap();
        let c = b.center();
        assert!(q.raycast(c, DVec3::Z).is_none());
        let floor = q.raycast(c, -DVec3::Z).unwrap();
        assert!((floor.t - (c.z - b.min.z)).abs() < TOL);
        // The removed lid no longer bounds the distance: the nearest surface is a wall.
        assert!((q.distance(c + DVec3::Z * 0.5) - (c.z - b.min.z).min(b.max.x - c.x)).abs() < TOL);
    }

    #[test]
    fn unwelded_duplicate_vertices_match_welded_mesh() {
        let welded = cube(2.0);
        // Give every triangle its own three vertices.
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for t in &welded.triangles {
            let base = positions.len() as u32;
            positions.extend(t.iter().map(|&i| welded.positions[i as usize]));
            triangles.push([base, base + 1, base + 2]);
        }
        let soup = TriMesh::new(positions, triangles);
        let (qw, qs) = (
            MeshProximity::build(&welded).unwrap(),
            MeshProximity::build(&soup).unwrap(),
        );
        let b = welded.bounds().unwrap();
        let c = b.center();
        for p in [
            DVec3::new(c.x, c.y, b.max.z + 0.7),
            DVec3::new(b.max.x + 0.3, b.max.y + 0.4, c.z),
            b.max + DVec3::new(1.0, 2.0, 2.0),
            c + DVec3::new(0.2, 0.1, 0.0),
        ] {
            let (dw, ds) = (qw.distance(p), qs.distance(p));
            assert!(
                ds.is_finite() && (dw - ds).abs() < TOL,
                "{p:?}: {dw} vs {ds}"
            );
        }
        // A ray through a shared edge of the soup still hits the surface.
        let hit = qs
            .raycast(DVec3::new(c.x, c.y, b.max.z + 2.0), -DVec3::Z)
            .unwrap();
        assert!((hit.t - 2.0).abs() < TOL);
        let apart =
            MeshProximity::build(&shifted(&soup, DVec3::new(b.size().x + 0.25, 0.0, 0.0))).unwrap();
        assert!((qs.distance_to(&apart) - 0.25).abs() < TOL);
        assert!(qs.distance_to(&qw) < TOL);
    }

    #[test]
    fn zero_area_triangle_does_not_disturb_neighbours() {
        // A real triangle plus a collinear (zero-area) one and a repeated-vertex one.
        let mesh = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
                DVec3::new(5.0, 0.0, 0.0),
                DVec3::new(6.0, 0.0, 0.0),
                DVec3::new(7.0, 0.0, 0.0),
            ],
            vec![[0, 1, 2], [3, 4, 5], [0, 0, 1]],
        );
        let q = MeshProximity::build(&mesh).expect("degenerate triangles must not reject the mesh");
        assert!((q.distance(DVec3::new(0.5, 0.5, 1.0)) - 1.0).abs() < TOL);
        let d = q.distance(DVec3::new(6.0, 1.0, 0.0));
        assert!((d - 1.0).abs() < TOL, "{d}");
        let hit = q.raycast(DVec3::new(0.5, 0.5, 1.0), -DVec3::Z).unwrap();
        assert!(hit.t.is_finite() && hit.barycentric.is_finite());
        assert!((hit.t - 1.0).abs() < TOL);
        // A mesh made only of a zero-area triangle stays finite.
        let flat = TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::X * 2.0], vec![[0, 1, 2]]);
        if let Some(q) = MeshProximity::build(&flat) {
            assert!((q.distance(DVec3::new(1.0, 1.0, 0.0)) - 1.0).abs() < TOL);
        }
    }

    #[test]
    fn point_distance_to_cube_faces_edges_corners() {
        let q = MeshProximity::build(&cube(2.0)).unwrap();
        let bounds = cube(2.0).bounds().unwrap();
        let (lo, hi) = (bounds.min, bounds.max);
        let size = hi - lo;
        // Above a face centre.
        let c = bounds.center();
        assert!((q.distance(DVec3::new(c.x, c.y, hi.z + 0.7)) - 0.7).abs() < TOL);
        // Beside an edge: 3-4-5 triangle in the plane perpendicular to the edge.
        let e = DVec3::new(hi.x + 0.3, hi.y + 0.4, c.z);
        assert!((q.distance(e) - 0.5).abs() < TOL);
        // Off a corner.
        let k = hi + DVec3::new(1.0, 2.0, 2.0);
        assert!((q.distance(k) - 3.0).abs() < TOL);
        // Inside: distance to the nearest wall.
        let inside = lo + size * 0.5 + DVec3::new(size.x * 0.25, 0.0, 0.0);
        assert!((q.distance(inside) - size.x * 0.25).abs() < TOL);
        let cp = q.closest_point(k).unwrap();
        assert!((cp.point - hi).length() < TOL);
    }

    #[test]
    fn raycast_matches_known_hits_off_axis() {
        let q = MeshProximity::build(&cube(2.0)).unwrap();
        let b = cube(2.0).bounds().unwrap();
        let c = b.center();
        let dir = DVec3::new(0.1, -0.05, -1.0);
        let origin = DVec3::new(c.x, c.y, b.max.z + 2.0);
        let hit = q.raycast(origin, dir).unwrap();
        let t = 2.0 / 1.0;
        assert!((hit.t - t).abs() < TOL);
        assert!((hit.point.z - b.max.z).abs() < TOL);
        assert!(((hit.barycentric.x + hit.barycentric.y + hit.barycentric.z) - 1.0).abs() < TOL);
        assert!(q.raycast(origin, DVec3::Z).is_none());
    }

    #[test]
    fn mesh_to_mesh_distance_and_overlap() {
        let a = cube(2.0);
        let size = a.bounds().unwrap().size();
        let qa = MeshProximity::build(&a).unwrap();
        let apart =
            MeshProximity::build(&shifted(&a, DVec3::new(size.x + 0.25, 0.0, 0.0))).unwrap();
        assert!((qa.distance_to(&apart) - 0.25).abs() < TOL);
        let diagonal =
            MeshProximity::build(&shifted(&a, DVec3::new(size.x + 0.3, size.y + 0.4, 0.0)))
                .unwrap();
        assert!((qa.distance_to(&diagonal) - 0.5).abs() < TOL);
        let overlap = MeshProximity::build(&shifted(&a, size * 0.5)).unwrap();
        assert!(qa.distance_to(&overlap) < TOL);
    }

    #[test]
    fn sphere_distance_is_true_3d_off_grid() {
        let r = 5.0;
        let sphere = TriMesh::uv_sphere(r, 256, 128);
        let q = MeshProximity::build(&sphere).unwrap();
        let dir = DVec3::new(0.3, -0.5, 0.8).normalize();
        // The tessellated surface lies just inside the true sphere; allow the sagitta.
        let d = q.distance(dir * (r + 2.0));
        assert!((d - 2.0).abs() < 2e-3, "{d}");
    }

    /// Prints speed of the hand-written BVH against parry on 200k triangles; run with
    /// `cargo test -p dentcraft-mesh --release bench_200k -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_200k() {
        let sphere = TriMesh::uv_sphere(10.0, 448, 224);
        println!("triangles: {}", sphere.triangle_count());
        let pts: Vec<DVec3> = (0..20_000)
            .map(|i| {
                let f = i as f64;
                DVec3::new((f * 0.7).sin(), (f * 1.3).cos(), (f * 0.37).sin() * 0.9).normalize()
                    * (8.0 + (f * 0.11).sin().abs() * 6.0)
            })
            .collect();
        let t = Instant::now();
        let bvh = Bvh::build(&sphere);
        println!("hand BVH build: {:?}", t.elapsed());
        let t = Instant::now();
        let q = MeshProximity::build(&sphere).unwrap();
        println!("parry build: {:?}", t.elapsed());
        let t = Instant::now();
        let a: Vec<f64> = pts
            .iter()
            .map(|p| bvh.closest_point(&sphere, *p).unwrap().distance)
            .collect();
        println!("hand BVH 20k closest-point: {:?}", t.elapsed());
        let t = Instant::now();
        let b: Vec<f64> = pts.iter().map(|p| q.distance(*p)).collect();
        println!("parry 20k closest-point: {:?}", t.elapsed());
        for (x, y) in a.iter().zip(&b) {
            assert!((x - y).abs() < 1e-6, "{x} vs {y}");
        }
    }
}
