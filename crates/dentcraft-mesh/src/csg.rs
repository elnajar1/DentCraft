//! Mesh booleans (union, difference, intersection) on [`TriMesh`].
//!
//! With the `manifold` cargo feature (default) the operations run on the Manifold library
//! (Apache-2.0), which guarantees a closed, consistently oriented result for valid input. Without
//! the feature, `union` falls back to plain concatenation of the two meshes (no intersection
//! handling) and `difference` / `intersection` return [`CsgError::Unavailable`].

use crate::TriMesh;

/// A boolean operation on two solids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsgOp {
    Union,
    Difference,
    Intersection,
}

/// Why a boolean could not be computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CsgError {
    /// An input is not a valid closed, consistently oriented solid.
    InvalidInput(String),
    /// The operation needs the `manifold` feature, which is disabled in this build.
    Unavailable,
}

impl std::fmt::Display for CsgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CsgError::InvalidInput(why) => write!(f, "boolean input is not a closed solid: {why}"),
            CsgError::Unavailable => {
                write!(f, "this build has no boolean engine (feature `manifold`)")
            }
        }
    }
}

impl std::error::Error for CsgError {}

/// Inputs must be welded (shared vertex indices), closed and consistently oriented, else
/// [`CsgError::InvalidInput`]. An empty mesh is the empty solid (union identity, empty intersection).
impl TriMesh {
    /// Union of two closed solids.
    pub fn union(&self, other: &TriMesh) -> Result<TriMesh, CsgError> {
        boolean(self, other, CsgOp::Union)
    }

    /// `self` minus `other`.
    pub fn difference(&self, other: &TriMesh) -> Result<TriMesh, CsgError> {
        boolean(self, other, CsgOp::Difference)
    }

    /// Volume shared by both solids.
    pub fn intersection(&self, other: &TriMesh) -> Result<TriMesh, CsgError> {
        boolean(self, other, CsgOp::Intersection)
    }
}

#[cfg(feature = "manifold")]
fn to_manifold(mesh: &TriMesh) -> Result<manifold_csg::Manifold, CsgError> {
    let props: Vec<f64> = mesh
        .positions
        .iter()
        .flat_map(|p| [p.x, p.y, p.z])
        .collect();
    let tris: Vec<u64> = mesh
        .triangles
        .iter()
        .flatten()
        .map(|&i| u64::from(i))
        .collect();
    manifold_csg::Manifold::from_mesh_f64(&props, 3, &tris)
        .map_err(|e| CsgError::InvalidInput(e.to_string()))
}

#[cfg(feature = "manifold")]
fn boolean(a: &TriMesh, b: &TriMesh, op: CsgOp) -> Result<TriMesh, CsgError> {
    use glam::DVec3;
    let (ma, mb) = (to_manifold(a)?, to_manifold(b)?);
    let result = match op {
        CsgOp::Union => ma.union(&mb),
        CsgOp::Difference => ma.difference(&mb),
        CsgOp::Intersection => ma.intersection(&mb),
    };
    let (props, n_props, tris) = result.to_mesh_f64();
    let positions = props
        .chunks_exact(n_props)
        .map(|v| DVec3::new(v[0], v[1], v[2]))
        .collect();
    let triangles = tris
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| [t[0] as u32, t[1] as u32, t[2] as u32])
        .collect();
    Ok(TriMesh::new(positions, triangles))
}

#[cfg(not(feature = "manifold"))]
fn boolean(a: &TriMesh, b: &TriMesh, op: CsgOp) -> Result<TriMesh, CsgError> {
    match op {
        CsgOp::Union => {
            let mut out = a.clone();
            out.merge(b);
            Ok(out)
        }
        _ => Err(CsgError::Unavailable),
    }
}

#[cfg(all(test, feature = "manifold"))]
mod tests {
    use super::*;
    use glam::DVec3;

    fn cuboid(min: DVec3, max: DVec3) -> TriMesh {
        let p = |x: bool, y: bool, z: bool| {
            DVec3::new(
                if x { max.x } else { min.x },
                if y { max.y } else { min.y },
                if z { max.z } else { min.z },
            )
        };
        let positions = vec![
            p(false, false, false),
            p(true, false, false),
            p(true, true, false),
            p(false, true, false),
            p(false, false, true),
            p(true, false, true),
            p(true, true, true),
            p(false, true, true),
        ];
        let triangles = vec![
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        TriMesh::new(positions, triangles)
    }

    fn a() -> TriMesh {
        cuboid(DVec3::ZERO, DVec3::splat(10.0))
    }
    fn b() -> TriMesh {
        cuboid(DVec3::new(5.0, 3.0, 2.0), DVec3::new(15.0, 13.0, 8.0))
    }

    fn assert_solid(m: &TriMesh, volume: f64) {
        assert!(m.is_closed());
        assert!(m.is_consistently_oriented());
        assert_eq!(m.connected_components().len(), 1);
        let v = m.signed_volume();
        assert!(
            (v - volume).abs() / volume < 0.005,
            "volume {v} vs {volume}"
        );
    }

    #[test]
    fn input_boxes_are_valid() {
        assert_solid(&a(), 1000.0);
        assert_solid(&b(), 600.0);
    }

    #[test]
    fn union_of_overlapping_boxes() {
        // overlap 5 x 7 x 6 = 210
        assert_solid(&a().union(&b()).unwrap(), 1000.0 + 600.0 - 210.0);
    }

    #[test]
    fn difference_of_overlapping_boxes() {
        assert_solid(&a().difference(&b()).unwrap(), 1000.0 - 210.0);
    }

    #[test]
    fn intersection_of_overlapping_boxes() {
        assert_solid(&a().intersection(&b()).unwrap(), 210.0);
    }

    #[test]
    fn disjoint_union_has_two_components_and_empty_intersection() {
        let far = cuboid(DVec3::splat(50.0), DVec3::splat(60.0));
        let u = a().union(&far).unwrap();
        assert_eq!(u.connected_components().len(), 2);
        assert!(a().intersection(&far).unwrap().is_empty());
    }

    #[test]
    fn degenerate_input_is_an_error_not_a_panic() {
        let open = TriMesh::new(a().positions, a().triangles[..10].to_vec());
        assert!(matches!(open.union(&b()), Err(CsgError::InvalidInput(_))));
    }

    #[test]
    fn empty_mesh_is_the_empty_solid() {
        let empty = TriMesh::new(vec![], vec![]);
        assert_solid(&empty.union(&a()).unwrap(), 1000.0);
        assert_solid(&a().union(&empty).unwrap(), 1000.0);
        assert_solid(&a().difference(&empty).unwrap(), 1000.0);
        assert!(empty.difference(&a()).unwrap().is_empty());
        assert!(a().intersection(&empty).unwrap().is_empty());
        assert!(empty.intersection(&a()).unwrap().is_empty());
        assert!(empty.union(&empty).unwrap().is_empty());
    }

    #[test]
    fn unwelded_duplicate_vertices_are_invalid_input() {
        let welded = a();
        let positions: Vec<DVec3> = welded
            .triangles
            .iter()
            .flat_map(|t| t.map(|i| welded.positions[i as usize]))
            .collect();
        let triangles = (0..welded.triangles.len() as u32)
            .map(|t| [3 * t, 3 * t + 1, 3 * t + 2])
            .collect();
        let unwelded = TriMesh::new(positions, triangles);
        for op in [CsgOp::Union, CsgOp::Difference, CsgOp::Intersection] {
            assert!(
                matches!(boolean(&unwelded, &b(), op), Err(CsgError::InvalidInput(_))),
                "{op:?}"
            );
            assert!(
                matches!(boolean(&b(), &unwelded, op), Err(CsgError::InvalidInput(_))),
                "{op:?}"
            );
        }
    }

    #[test]
    fn zero_area_sliver_still_gives_a_valid_solid() {
        // T-vertex m splits edge 0-1; collinear sliver [0, 1, m] keeps the box closed and oriented.
        let mut box_ = a();
        let m = box_.positions.len() as u32;
        box_.positions
            .push((box_.positions[0] + box_.positions[1]) / 2.0);
        let front = box_.triangles.iter().position(|t| *t == [0, 1, 5]).unwrap();
        box_.triangles[front] = [0, m, 5];
        box_.triangles.push([m, 1, 5]);
        box_.triangles.push([0, 1, m]);
        assert_eq!(box_.triangle_cross(box_.triangle_count() - 1).length(), 0.0);
        assert_solid(&box_, 1000.0);
        assert_solid(&box_.union(&b()).unwrap(), 1000.0 + 600.0 - 210.0);
        assert_solid(&box_.difference(&b()).unwrap(), 1000.0 - 210.0);
        assert_solid(&box_.intersection(&b()).unwrap(), 210.0);
    }
}
