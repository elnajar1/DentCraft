//! Compactly supported contact adjustment, in mm, of crowns made by `build_crown`.
//!
//! Signed distances use the closest triangle's outward normal, for both closed
//! teeth and open scans: the back side is negative. This is a local oriented
//! surface distance, not a winding-number solid classification. Open scan edges
//! and inconsistent winding consequently cannot define a global inside/outside.
//! Supply consistently outward-oriented scans covering the contact region.

use dentcraft_mesh::{Aabb, Bvh, TriMesh};
use glam::DVec3;
use rayon::prelude::*;

use super::{
    Crown, CrownParams, Polar, check_crossings, check_faces, face_samples, validate_surface,
};
use crate::{DesignError, InnerSurface, geometry::unit_axis};

/// Residual distance accepted by the contact solver, in millimetres.
pub const CONTACT_TOLERANCE_MM: f64 = 0.001;

/// How contact adaptation modifies the outer crown surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AdaptMode {
    /// Smoothly deform a neighbourhood around the contact so morphology is preserved.
    #[default]
    ShapePreserving,
    /// Trim only the intersecting or over-close region directly to the target distance.
    PlainCut,
}

/// Scan within this distance (mm) of the preparation is not a neighbour.
pub const NEIGHBOUR_EXCLUDE_MM: f64 = 1.5;
/// Scan farther than this (mm) outside the crown's bounds is ignored.
pub const NEIGHBOUR_KEEP_MM: f64 = 6.0;
/// The margin polygon, projected onto the occlusal plane, is grown by this much (mm) when
/// excluding what belongs to the prepared tooth itself (root/stump wall and gum cuff).
pub const NEIGHBOUR_MARGIN_GROW_MM: f64 = 0.8;
/// A neighbour triangle is at least this high, in mm along the insertion axis above the
/// margin's lowest point minus this much (excludes deep gum and model base plate).
pub const NEIGHBOUR_BELOW_MARGIN_MM: f64 = 1.0;
/// Along the mesial (or distal) direction a neighbour starts at most this far (mm) behind the
/// crown's own extreme.
pub const NEIGHBOUR_BEHIND_EXTREME_MM: f64 = 1.5;
/// Along the mesial (or distal) direction a neighbour reaches at most this far (mm) beyond the
/// crown's own extreme.
pub const NEIGHBOUR_BEYOND_EXTREME_MM: f64 = 4.0;
/// Buccolingual slack (mm) added to the crown's half-depth when selecting proximal neighbours.
pub const NEIGHBOUR_BESIDE_CROWN_MM: f64 = 1.0;

/// Positions and triangles of one part of a cropped scan.
type CroppedPart = (Vec<DVec3>, Vec<[u32; 3]>);

fn crop_scan(
    scan: &TriMesh,
    bounds: &Aabb,
    keep: f64,
    exclude: Option<(&TriMesh, &Bvh)>,
    classify: impl Fn(DVec3) -> Option<usize>,
) -> [Option<TriMesh>; 2] {
    let (lo, hi) = (
        bounds.min - DVec3::splat(keep),
        bounds.max + DVec3::splat(keep),
    );
    let mut parts: [CroppedPart; 2] = Default::default();
    let mut map = [vec![u32::MAX; scan.positions.len()], vec![]];
    map[1] = map[0].clone();
    for (i, tri) in scan.triangles.iter().enumerate() {
        let [a, b, c] = tri.map(|v| scan.positions[v as usize]);
        let centre = (a + b + c) / 3.0;
        if centre.cmplt(lo).any()
            || centre.cmpgt(hi).any()
            || scan.triangle_cross(i).length_squared() < 1e-24
        {
            continue;
        }
        if let Some((mesh, bvh)) = exclude
            && bvh
                .closest_point(mesh, centre)
                .is_some_and(|h| h.distance < NEIGHBOUR_EXCLUDE_MM)
        {
            continue;
        }
        if let Some(k) = classify(centre) {
            let (positions, triangles) = &mut parts[k];
            let tri = tri.map(|v| {
                let slot = &mut map[k][v as usize];
                if *slot == u32::MAX {
                    *slot = positions.len() as u32;
                    positions.push(scan.positions[v as usize]);
                }
                *slot
            });
            triangles.push(tri);
        }
    }
    parts.map(|(positions, triangles)| {
        (!triangles.is_empty()).then(|| TriMesh::new(positions, triangles))
    })
}

/// Whether the 2-D point `q` lies inside `ring` or within `grow` of its boundary. Fewer than
/// three vertices exclude nothing.
pub fn inside_grown(ring: &[(f64, f64)], q: (f64, f64), grow: f64) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        if (a.1 > q.1) != (b.1 > q.1) && q.0 < (b.0 - a.0) * (q.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
        let ab = (b.0 - a.0, b.1 - a.1);
        let len2 = ab.0 * ab.0 + ab.1 * ab.1;
        if len2 > 0.0 {
            let t = (((q.0 - a.0) * ab.0 + (q.1 - a.1) * ab.1) / len2).clamp(0.0, 1.0);
            let dx = a.0 + t * ab.0 - q.0;
            let dy = a.1 + t * ab.1 - q.1;
            if dx * dx + dy * dy <= grow * grow {
                return true;
            }
        }
    }
    inside
}

/// Crops the mesial and distal neighbour teeth from a jaw `scan` around a prepared tooth.
///
/// A triangle qualifies when it is near `crown`, away from the preparation (`region`), above
/// deep gum and the model base ([`NEIGHBOUR_BELOW_MARGIN_MM`] below the margin's highest point
/// along `axis`), outside the `margin` polygon grown by [`NEIGHBOUR_MARGIN_GROW_MM`] in the
/// occlusal plane, and within the crown's mesial or distal band. A side with no such triangle
/// returns `None`.
pub fn crop_neighbours(
    scan: &TriMesh,
    region: &[u32],
    margin: &[DVec3],
    axis: DVec3,
    mesial: DVec3,
    crown: &TriMesh,
) -> [Option<TriMesh>; 2] {
    let (Some(axis), Some(bounds)) = (axis.try_normalize(), crown.bounds()) else {
        return [None, None];
    };
    let mesial = mesial - axis * mesial.dot(axis);
    let Some(mesial) = mesial.try_normalize() else {
        return [None, None];
    };
    let lateral = axis.cross(mesial);
    let flat = |p: DVec3| (p.dot(mesial), p.dot(lateral));
    let ring: Vec<_> = margin.iter().map(|&p| flat(p)).collect();
    let floor = margin
        .iter()
        .map(|p| p.dot(axis))
        .fold(f64::NEG_INFINITY, f64::max)
        - NEIGHBOUR_BELOW_MARGIN_MM;
    let extent = |d: DVec3| {
        crown
            .positions
            .iter()
            .map(|p| p.dot(d))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            })
    };
    let (u_min, u_max) = extent(mesial);
    let (v_min, v_max) = extent(lateral);
    let (v_centre, v_half) = ((v_min + v_max) / 2.0, (v_max - v_min) / 2.0);
    let band = |c: DVec3, extreme: f64, sign: f64| {
        let d = (c.dot(mesial) - extreme) * sign;
        (-NEIGHBOUR_BEHIND_EXTREME_MM..=NEIGHBOUR_BEYOND_EXTREME_MM).contains(&d)
            && (c.dot(lateral) - v_centre).abs() <= v_half + NEIGHBOUR_BESIDE_CROWN_MM
    };
    let prep = TriMesh::new(
        scan.positions.clone(),
        region
            .iter()
            .filter_map(|&t| scan.triangles.get(t as usize).copied())
            .collect(),
    );
    let bvh = Bvh::build(&prep);
    let exclude = (!prep.triangles.is_empty()).then_some((&prep, &bvh));
    crop_scan(scan, &bounds, NEIGHBOUR_KEEP_MM, exclude, |c| {
        if c.dot(axis) < floor || inside_grown(&ring, flat(c), NEIGHBOUR_MARGIN_GROW_MM) {
            None
        } else if band(c, u_max, 1.0) {
            Some(0)
        } else if band(c, u_min, -1.0) {
            Some(1)
        } else {
            None
        }
    })
}

/// Crops the part of the antagonist scan near the crown's bounding box.
pub fn antagonist_near(scan: &TriMesh, bounds: &Aabb) -> Option<TriMesh> {
    let [near, _] = crop_scan(scan, bounds, NEIGHBOUR_KEEP_MM, None, |_| Some(0));
    near
}

/// Contact distances and bounded deformation controls, all in mm.
#[derive(Clone, Copy, Debug)]
pub struct AdaptParams {
    /// Desired minimum proximal signed distance; negative means light contact.
    pub proximal_contact: f64,
    /// Lower bound on antagonist distance; negative means into occlusion.
    pub occlusal_clearance: f64,
    /// Compact smoothstep falloff radius in original Euclidean coordinates.
    pub influence_radius: f64,
    /// Maximum total displacement of any vertex from its input position.
    pub max_move: f64,
    /// Whether to deform smoothly around contacts or plain-cut only the over-close area.
    pub mode: AdaptMode,
}

impl Default for AdaptParams {
    fn default() -> Self {
        Self {
            proximal_contact: -0.02,
            occlusal_clearance: 0.0,
            influence_radius: 1.5,
            max_move: 1.0,
            mode: AdaptMode::ShapePreserving,
        }
    }
}

/// A spherical brush region protecting crown vertices from contact adaptation
/// and disc trimming.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExclusionSphere {
    /// Centre of the sphere in scan coordinates (mm).
    pub center: DVec3,
    /// Radius of the sphere in mm (must be finite and positive).
    pub radius: f64,
}

/// Returns a per-vertex mask over `mesh.positions` marking every vertex inside
/// any [`ExclusionSphere`]. Rejects non-finite coordinates or non-positive radii.
pub fn exclusion_mask(
    mesh: &TriMesh,
    regions: &[ExclusionSphere],
) -> Result<Vec<bool>, DesignError> {
    for region in regions {
        if !region.center.is_finite() || !region.radius.is_finite() || region.radius <= 0.0 {
            return Err(DesignError::InvalidParameter("exclusion brush region"));
        }
    }
    if regions.is_empty() {
        return Ok(vec![false; mesh.positions.len()]);
    }
    Ok(mesh
        .positions
        .par_iter()
        .map(|&p| {
            p.is_finite()
                && regions
                    .iter()
                    .any(|r| p.distance_squared(r.center) <= r.radius * r.radius)
        })
        .collect())
}

/// An interproximal cutting disc plane that trims a crown along `-normal`.
///
/// Non-excluded outer points within `radius` of the disc axis and extending past
/// `center - normal * gap` are pushed back along `-normal` so that
/// `(p - center).dot(normal) <= -gap`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CuttingDisc {
    /// Centre of the disc in scan coordinates (mm).
    pub center: DVec3,
    /// Outward plane normal pointing toward the trimmed / neighbour side.
    pub normal: DVec3,
    /// Active radius of the disc in mm (must be positive).
    pub radius: f64,
    /// Requested clearance behind the disc plane in mm (`>= 0.0`).
    pub gap: f64,
    /// Maximum vertex displacement allowed during the trim in mm (`>= 0.0`).
    pub max_move: f64,
}

impl CuttingDisc {
    /// Creates a cutting disc with a 2.0 mm maximum displacement bound.
    pub fn new(center: DVec3, normal: DVec3, radius: f64, gap: f64) -> Self {
        Self {
            center,
            normal,
            radius,
            gap,
            max_move: 2.0,
        }
    }
}

/// Result of trimming a crown with an interproximal [`CuttingDisc`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiscTrimReport {
    /// Maximum signed excursion `(p - center)·normal` among non-excluded outer
    /// points inside the disc cylinder after trimming (negative means behind the
    /// plane). `None` if no non-excluded outer point lay inside the disc cylinder.
    pub max_excursion: Option<f64>,
    /// Minimum clearance from the trimmed crown (inside the disc cylinder) to the
    /// disc plane, equal to `-max_excursion` (positive means behind the plane).
    pub min_clearance: Option<f64>,
    /// Original area (mm²) of outer triangles incident to moved vertices.
    pub moved_area: f64,
    /// Maximum vertex displacement applied during the trim (mm).
    pub max_displacement: f64,
    /// False if a thickness constraint prevented reaching `disc.gap` everywhere
    /// inside the disc cylinder.
    pub thickness_ok: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct AdaptReport {
    /// Minimum sampled outer-surface distance; None when no mesial scan is given.
    pub mesial_contact: Option<f64>,
    /// Minimum sampled outer-surface distance; None when no distal scan is given.
    pub distal_contact: Option<f64>,
    /// Minimum sampled outer-surface distance; None when no antagonist is given.
    pub min_occlusal_distance: Option<f64>,
    /// Original area (mm²) of outer triangles incident to moved vertices.
    pub moved_area: f64,
    /// False if a thickness constraint left an unmet contact. The returned mesh
    /// still respects the crown builder's 1 µm thickness tolerance. Inspect the
    /// distances for residual contact error, including unreachable/max_move cases.
    pub thickness_ok: bool,
    /// Largest distance (mm) still missing to a target because the full move
    /// would fold the crown; None when no fold limit left a contact unmet. A
    /// thickness limit can apply as well, see `thickness_ok`.
    pub fold_shortfall: Option<f64>,
}

/// User-facing note for [`AdaptReport::fold_shortfall`].
pub fn fold_shortfall_note(shortfall: f64) -> String {
    format!(
        "Contacts adapted only partly: the full move would fold the crown. {shortfall:.3} mm \
         remains to the target \u{2014} inspect the distance map and adjust the crown placement \
         or the target."
    )
}

fn distance(point: DVec3, other: &TriMesh, bvh: &Bvh) -> (f64, DVec3) {
    let Some(hit) = bvh.closest_point(other, point) else {
        return (f64::NAN, DVec3::ZERO);
    };
    let normal = other
        .triangle_cross(hit.triangle as usize)
        .normalize_or_zero();
    let delta = point - hit.point;
    let sign = if delta.dot(normal) < 0.0 { -1.0 } else { 1.0 };
    let gradient = if hit.distance > 1e-12 {
        delta * (sign / hit.distance)
    } else {
        normal
    };
    (hit.distance * sign, gradient)
}

/// Signed 3D distance (mm) from `point` to `other`, using the closest triangle's outward normal
/// for the sign (negative on the back side).
///
/// `other_bvh` must have been built on unmodified `other`. Returns `NaN` when `point` is
/// non-finite or `other_bvh` is empty.
pub fn signed_distance_at(point: DVec3, other: &TriMesh, other_bvh: &Bvh) -> f64 {
    if !point.is_finite() {
        return f64::NAN;
    }
    distance(point, other, other_bvh).0
}

/// Distances in the order of `vertices`. Uses closest-face normal signs (see
/// module documentation). `other_bvh` must have been built on unmodified `other`.
/// This infallible API returns NaN for an invalid index/nonfinite query or an
/// empty/invalid other mesh; an empty vertex selection returns an empty vector.
pub fn signed_distance_map(
    crown: &TriMesh,
    vertices: &[u32],
    other: &TriMesh,
    other_bvh: &Bvh,
) -> Vec<f64> {
    if validate_mesh(other).is_err() {
        return vec![f64::NAN; vertices.len()];
    }
    vertices
        .par_iter()
        .map(|&v| {
            crown.positions.get(v as usize).map_or(f64::NAN, |&p| {
                if p.is_finite() {
                    distance(p, other, other_bvh).0
                } else {
                    f64::NAN
                }
            })
        })
        .collect()
}

fn validate_mesh(mesh: &TriMesh) -> Result<(), DesignError> {
    if mesh.positions.is_empty() || mesh.triangles.is_empty() {
        return Err(DesignError::EmptyRegion);
    }
    if mesh.positions.iter().any(|p| !p.is_finite())
        || mesh
            .triangles
            .iter()
            .flatten()
            .any(|&v| v as usize >= mesh.positions.len())
    {
        return Err(DesignError::InvalidMesh);
    }
    for i in 0..mesh.triangles.len() {
        let area = mesh.triangle_cross(i).length_squared();
        if !area.is_finite() || area < 1e-24 {
            return Err(DesignError::DegenerateRegion);
        }
    }
    Ok(())
}

struct Kernel {
    point: DVec3,
    amplitude: f64,
}

struct KernelTree {
    lo: DVec3,
    hi: DVec3,
    amplitude: f64,
    children: Option<Box<[KernelTree; 2]>>,
    range: std::ops::Range<usize>,
}

impl KernelTree {
    fn build(seeds: &mut [Kernel], offset: usize) -> Self {
        let mut node = Self {
            lo: DVec3::INFINITY,
            hi: DVec3::NEG_INFINITY,
            amplitude: 0.0,
            children: None,
            range: offset..offset + seeds.len(),
        };
        for seed in seeds.iter() {
            node.lo = node.lo.min(seed.point);
            node.hi = node.hi.max(seed.point);
            node.amplitude = node.amplitude.max(seed.amplitude);
        }
        if seeds.len() > 8 {
            let axis = (node.hi - node.lo).max_position();
            let mid = seeds.len() / 2;
            seeds.select_nth_unstable_by(mid, |a, b| a.point[axis].total_cmp(&b.point[axis]));
            let (a, b) = seeds.split_at_mut(mid);
            node.children = Some(Box::new([
                Self::build(a, offset),
                Self::build(b, offset + mid),
            ]));
        }
        node
    }

    fn bound(&self, point: DVec3, radius: f64) -> f64 {
        self.amplitude * falloff(point.distance(point.clamp(self.lo, self.hi)) / radius)
    }

    fn query(&self, point: DVec3, radius: f64, seeds: &[Kernel], best: &mut f64) {
        if self.bound(point, radius) <= *best {
            return;
        }
        if let Some(children) = &self.children {
            let (first, second) =
                if children[0].bound(point, radius) >= children[1].bound(point, radius) {
                    (0, 1)
                } else {
                    (1, 0)
                };
            children[first].query(point, radius, seeds, best);
            children[second].query(point, radius, seeds, best);
        } else {
            for seed in &seeds[self.range.clone()] {
                *best = best.max(seed.amplitude * falloff(point.distance(seed.point) / radius));
            }
        }
    }
}

fn falloff(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

// Maximum of compact C1 kernels in original Euclidean coordinates. A spatial
// tree prunes kernels whose upper bound cannot improve the current value.
// Unlike graph-path distances, this field stays continuous across skinny faces.
fn spread(values: &mut [f64], original: &TriMesh, locked: &[bool], radius: f64) {
    let mut seeds: Vec<_> = values
        .iter()
        .enumerate()
        .filter(|&(v, a)| !locked[v] && *a > 0.00001)
        .map(|(v, &amplitude)| Kernel {
            point: original.positions[v],
            amplitude,
        })
        .collect();
    if seeds.is_empty() {
        values.fill(0.0);
        return;
    }
    let tree = KernelTree::build(&mut seeds, 0);
    values.par_iter_mut().enumerate().for_each(|(v, a)| {
        if locked[v] {
            *a = 0.0;
        } else {
            tree.query(original.positions[v], radius, &seeds, a);
        }
    });
}
struct Thickness<'a> {
    inner: &'a InnerSurface,
    bvh: Bvh,
    margin: Vec<DVec3>,
    axis: DVec3,
    params: &'a CrownParams,
    cache: Vec<Option<ThicknessFace>>,
}

#[derive(Clone, Copy)]
struct ThicknessFace {
    positions: [DVec3; 3],
    normals: [DVec3; 3],
    result: (f64, f64),
}

impl Thickness<'_> {
    // Identical quadrature and normal interpolation to the crown builder.
    fn measure(&mut self, outer: &TriMesh) -> (f64, f64) {
        let normals = outer.vertex_normals();
        self.cache.resize(outer.triangles.len(), None);
        outer
            .triangles
            .par_iter()
            .zip(self.cache.par_iter_mut())
            .map(|(tri, cache)| {
                let p = tri.map(|v| outer.positions[v as usize]);
                let n = tri.map(|v| normals[v as usize]);
                if let Some(cached) = cache
                    && cached.positions == p
                    && cached.normals == n
                {
                    return cached.result;
                }
                let mut minimum = f64::INFINITY;
                let mut deficit = 0.0_f64;
                for w in face_samples(p) {
                    let point = p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
                    let normal = (n[0] * w[0] + n[1] * w[1] + n[2] * w[2]).normalize();
                    let hit = self.bvh.closest_point(&self.inner.mesh, point).unwrap();
                    let inside = self
                        .bvh
                        .raycast(&self.inner.mesh, point + self.axis * 1e-8, self.axis)
                        .is_some();
                    let d = if inside { -hit.distance } else { hit.distance };
                    minimum = minimum.min(d);
                    deficit = deficit.max(
                        self.params
                            .required_thickness(hit.point, normal, self.axis, &self.margin)
                            - d,
                    );
                }
                let result = (minimum, deficit);
                *cache = Some(ThicknessFace {
                    positions: p,
                    normals: n,
                    result,
                });
                result
            })
            .reduce(|| (f64::INFINITY, 0.0), |a, b| (a.0.min(b.0), a.1.max(b.1)))
    }
}

#[derive(Clone, Copy)]
struct ScanFace {
    positions: [DVec3; 3],
    corrections: [f64; 3],
    minimum: f64,
}

struct Scan<'a> {
    mesh: &'a TriMesh,
    bvh: Bvh,
    target: f64,
    grow: bool,
    /// A fold refused the full last step toward the target (thickness may bind sooner).
    fold_limited: bool,
    faces: Vec<Option<ScanFace>>,
    vertices: Vec<(DVec3, (f64, DVec3))>,
}

struct ContactField {
    queries: Vec<(f64, DVec3)>,
    amounts: Vec<f64>,
    minimum: f64,
}

impl Scan<'_> {
    fn inspect(&mut self, outer: &TriMesh, locked: &[bool]) -> ContactField {
        self.vertices
            .resize(outer.positions.len(), (DVec3::NAN, (f64::NAN, DVec3::ZERO)));
        self.vertices
            .par_iter_mut()
            .zip(&outer.positions)
            .for_each(|(cached, &p)| {
                if cached.0 != p {
                    *cached = (p, distance(p, self.mesh, &self.bvh));
                }
            });
        let queries: Vec<_> = self.vertices.iter().map(|v| v.1).collect();
        let mut amounts: Vec<_> = queries
            .iter()
            .enumerate()
            .map(|(v, q)| {
                if locked[v] {
                    0.0
                } else {
                    (self.target - q.0).max(0.0)
                }
            })
            .collect();
        self.faces.resize(outer.triangles.len(), None);
        // Cache validity depends on positions only: the other scan and target
        // stay fixed, and closest-point gradients do not use crown normals.
        self.faces
            .par_iter_mut()
            .zip(&outer.triangles)
            .for_each(|(cache, tri)| {
                let p = tri.map(|v| outer.positions[v as usize]);
                if cache.is_some_and(|c| c.positions == p) {
                    return;
                }
                let mut corrections = [0.0_f64; 3];
                let mut minimum = f64::INFINITY;
                for w in face_samples(p) {
                    let point = p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
                    let (d, gradient) = distance(point, self.mesh, &self.bvh);
                    minimum = minimum.min(d);
                    let missing = self.target - d;
                    if missing <= 0.0001 {
                        continue;
                    }
                    let slopes = tri.map(|v| queries[v as usize].1.dot(gradient).max(0.0));
                    let covered: f64 = (0..3)
                        .map(|i| w[i] * amounts[tri[i] as usize] * slopes[i])
                        .sum();
                    let denominator: f64 = (0..3)
                        .filter(|&i| !locked[tri[i] as usize])
                        .map(|i| (w[i] * slopes[i]).powi(2))
                        .sum();
                    if denominator > 1e-12 {
                        for i in 0..3 {
                            if locked[tri[i] as usize] {
                                continue;
                            }
                            corrections[i] = corrections[i]
                                .max((missing - covered).max(0.0) * w[i] * slopes[i] / denominator);
                        }
                    }
                }
                *cache = Some(ScanFace {
                    positions: p,
                    corrections,
                    minimum,
                });
            });
        let mut minimum = f64::INFINITY;
        for (tri, cache) in outer.triangles.iter().zip(&self.faces) {
            let face = cache.unwrap();
            minimum = minimum.min(face.minimum);
            for (&vertex, &correction) in tri.iter().zip(&face.corrections) {
                let v = vertex as usize;
                if !locked[v] {
                    amounts[v] = amounts[v].max((self.target - queries[v].0).max(0.0) + correction);
                }
            }
        }
        ContactField {
            queries,
            amounts,
            minimum,
        }
    }

    fn proposal(
        &mut self,
        outer: &TriMesh,
        original: &TriMesh,
        locked: &[bool],
        adapt: &AdaptParams,
    ) -> Vec<DVec3> {
        let ContactField {
            queries,
            mut amounts,
            minimum,
        } = self.inspect(outer, locked);
        let growing =
            self.grow && adapt.mode == AdaptMode::ShapePreserving && minimum > self.target + 0.0001;
        if growing
            && let Some((v, q)) = queries
                .iter()
                .enumerate()
                .filter(|(v, _)| !locked[*v])
                .min_by(|a, b| a.1.0.total_cmp(&b.1.0))
            && q.0 - self.target <= adapt.max_move
        {
            amounts[v] = q.0 - self.target;
        }
        if adapt.mode == AdaptMode::ShapePreserving {
            spread(&mut amounts, original, locked, adapt.influence_radius);
        }
        amounts
            .into_iter()
            .zip(queries)
            .enumerate()
            .map(|(v, (a, q))| {
                if locked[v] || a <= 0.00001 {
                    DVec3::ZERO
                } else {
                    q.1 * a.min(adapt.max_move) * if growing { -1.0 } else { 1.0 }
                }
            })
            .collect()
    }
}

fn face_valid(mesh: &TriMesh, index: usize, reference: DVec3, polar: Polar) -> bool {
    let cross = mesh.triangle_cross(index);
    let [a, b, c] = mesh.triangle(index);
    cross.is_finite()
        && cross.length_squared() >= 1e-24
        && cross.dot(reference) > 0.0
        && cross.dot((a + b + c) / 3.0 - polar.origin + polar.z * 0.01) > 0.0
}

struct OuterSetup<'a> {
    offset: usize,
    inner_edges: Vec<[u32; 2]>,
    edges: Vec<[u32; 2]>,
    outer: TriMesh,
    original: TriMesh,
    locked: Vec<bool>,
    has_user_excluded: bool,
    reference: Vec<DVec3>,
    polar: Polar,
    thickness: Thickness<'a>,
    initial_min: f64,
}

fn prepare_outer<'a>(
    crown: &Crown,
    inner: &'a InnerSurface,
    params: &'a CrownParams,
    excluded: &[bool],
) -> Result<OuterSetup<'a>, DesignError> {
    if [
        params.margin_thickness,
        params.min_wall,
        params.min_occlusal,
        params.thickness_ramp,
    ]
    .iter()
    .any(|v| !v.is_finite() || *v <= 0.0)
        || params.margin_thickness > params.min_wall.min(params.min_occlusal)
    {
        return Err(DesignError::InvalidParameter("crown thicknesses"));
    }
    validate_mesh(&crown.mesh)?;
    validate_mesh(&inner.mesh)?;
    if !excluded.is_empty() && excluded.len() != crown.mesh.positions.len() {
        return Err(DesignError::InvalidParameter("excluded vertex mask length"));
    }
    let axis = unit_axis(inner.axis)?;
    let inner_edges = validate_surface(&inner.mesh, &inner.boundary)?;
    let offset = inner.mesh.positions.len();
    if crown.mesh.positions.len() <= offset
        || crown.mesh.positions[..offset] != inner.mesh.positions
        || !crown.mesh.triangles.starts_with(&inner.mesh.triangles)
        || crown.margin_vertices != inner.boundary
        || !crown.mesh.is_closed()
        || !crown.mesh.is_consistently_oriented()
        || crown.mesh.signed_volume() <= 0.0
        || !crown.radial_pole.is_finite()
    {
        return Err(DesignError::InvalidCrownSurface);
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
    let loops = outer.boundary_loops();
    if loops.len() != 1 {
        return Err(DesignError::InvalidCrownSurface);
    }
    let edges = validate_surface(&outer, &loops[0])?;
    let original = outer.clone();
    let mut locked = vec![false; outer.positions.len()];
    for &v in &loops[0] {
        locked[v as usize] = true;
    }
    let mut has_user_excluded = false;
    if !excluded.is_empty() {
        for (v, is_locked) in locked.iter_mut().enumerate() {
            if excluded[offset + v] {
                if !*is_locked {
                    has_user_excluded = true;
                }
                *is_locked = true;
            }
        }
    }
    let reference: Vec<_> = (0..outer.triangles.len())
        .map(|i| outer.triangle_cross(i))
        .collect();
    let polar = Polar {
        origin: crown.radial_pole,
        x: DVec3::X,
        y: DVec3::Y,
        z: axis,
    };
    check_faces(&outer, &reference, polar)?;
    let mut thickness = Thickness {
        inner,
        bvh: Bvh::build(&inner.mesh),
        margin: inner
            .boundary
            .iter()
            .map(|&v| inner.mesh.positions[v as usize])
            .collect(),
        axis,
        params,
        cache: Vec::new(),
    };
    let initial = thickness.measure(&outer);
    if initial.1 > 0.001 {
        return Err(DesignError::CrownThickness {
            deficit: initial.1,
            reason: "crown is too thin before contacts",
        });
    }
    Ok(OuterSetup {
        offset,
        inner_edges,
        edges,
        outer,
        original,
        locked,
        has_user_excluded,
        reference,
        polar,
        thickness,
        initial_min: initial.0,
    })
}

struct GuardedStep {
    accepted_min: f64,
    thickness_blocked: bool,
    /// A fold refused (part of) the full proposed move.
    fold_limited: bool,
    progress: f64,
}

#[allow(clippy::too_many_arguments)]
fn apply_guarded_step(
    outer: &mut TriMesh,
    previous: &[DVec3],
    proposed: &mut [DVec3],
    locked: &[bool],
    reference: &[DVec3],
    polar: Polar,
    thickness: &mut Thickness<'_>,
    current_min: f64,
    local_damping: bool,
) -> GuardedStep {
    let mut thickness_blocked = false;
    let mut fold_limited = false;
    if local_damping {
        for _ in 0..10 {
            outer.positions.copy_from_slice(proposed);
            let mut bad_vertex = vec![false; previous.len()];
            let mut any_bad_face = false;
            for (f, &ref_n) in reference.iter().enumerate() {
                if !face_valid(outer, f, ref_n, polar) {
                    any_bad_face = true;
                    for &v in &outer.triangles[f] {
                        if !locked[v as usize] {
                            bad_vertex[v as usize] = true;
                        }
                    }
                }
            }
            fold_limited |= any_bad_face;
            if !any_bad_face {
                let measured = thickness.measure(outer);
                if measured.1 <= 0.001 {
                    let progress = previous
                        .iter()
                        .zip(&outer.positions)
                        .map(|(a, b)| a.distance(*b))
                        .fold(0.0, f64::max);
                    return GuardedStep {
                        accepted_min: measured.0,
                        thickness_blocked,
                        fold_limited,
                        progress,
                    };
                }
                thickness_blocked = true;
                for (f, cache) in thickness.cache.iter().enumerate() {
                    if cache.is_some_and(|c| c.result.1 > 0.001) {
                        for &v in &outer.triangles[f] {
                            if !locked[v as usize] {
                                bad_vertex[v as usize] = true;
                            }
                        }
                    }
                }
            }
            let mut damped = false;
            for v in 0..previous.len() {
                if bad_vertex[v] && proposed[v] != previous[v] {
                    let mid = previous[v].lerp(proposed[v], 0.5);
                    proposed[v] = if mid.distance(previous[v]) < 1e-5 {
                        previous[v]
                    } else {
                        mid
                    };
                    damped = true;
                }
            }
            if !damped {
                break;
            }
        }
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    let mut alpha = 1.0;
    let mut accepted_min = current_min;
    // First try the whole field; bisect only when a safety constraint binds.
    for _ in 0..13 {
        for v in 0..previous.len() {
            outer.positions[v] = if proposed[v] == previous[v] {
                previous[v]
            } else {
                previous[v].lerp(proposed[v], alpha)
            };
        }
        let valid_faces = check_faces(outer, reference, polar).is_ok();
        let measured = if valid_faces {
            thickness.measure(outer)
        } else {
            (0.0, f64::INFINITY)
        };
        if valid_faces && measured.1 <= 0.001 {
            lo = alpha;
            accepted_min = measured.0;
            if alpha == 1.0 {
                break;
            }
        } else {
            if valid_faces {
                thickness_blocked = true;
            }
            fold_limited |= !valid_faces;
            hi = alpha;
        }
        alpha = (lo + hi) * 0.5;
    }
    let mut progress = 0.0_f64;
    for v in 0..previous.len() {
        outer.positions[v] = if lo == 0.0 || proposed[v] == previous[v] {
            previous[v]
        } else {
            previous[v].lerp(proposed[v], lo)
        };
        progress = progress.max(previous[v].distance(outer.positions[v]));
    }
    GuardedStep {
        accepted_min,
        thickness_blocked,
        fold_limited,
        progress,
    }
}

fn moved_outer_area(original: &TriMesh, outer: &TriMesh) -> f64 {
    original
        .triangles
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.iter()
                .any(|&v| original.positions[v as usize] != outer.positions[v as usize])
        })
        .map(|(i, _)| original.triangle_cross(i).length() * 0.5)
        .sum()
}

/// Adapt the outer cap, preserving inner and cervical vertices bit-for-bit.
/// Input must be an unmodified `build_crown` assembly for this `inner` (or an
/// earlier adaptation), with its `radial_pole`. Invalid inputs/errors leave the entire crown unchanged.
/// Unreachable or conflicting contacts retain their measured residual distances.
/// A conservative line search stops at the first thickness/fold constraint;
/// this does not promise a global optimum for mutually incompatible scans.
#[allow(clippy::too_many_arguments)]
pub fn adapt_to_neighbours(
    crown: &mut Crown,
    inner: &InnerSurface,
    params: &CrownParams,
    adapt: &AdaptParams,
    mesial: Option<&TriMesh>,
    distal: Option<&TriMesh>,
    antagonist: Option<&TriMesh>,
) -> Result<AdaptReport, DesignError> {
    adapt_to_neighbours_with_exclusions(
        crown,
        inner,
        params,
        adapt,
        &[],
        mesial,
        distal,
        antagonist,
    )
}

/// Like [`adapt_to_neighbours`], additionally preserving every vertex marked
/// `true` in `excluded` bit-for-bit. `excluded` may be empty (no extra
/// exclusions) or have length equal to `crown.mesh.positions.len()`.
#[allow(clippy::too_many_arguments)]
pub fn adapt_to_neighbours_with_exclusions(
    crown: &mut Crown,
    inner: &InnerSurface,
    params: &CrownParams,
    adapt: &AdaptParams,
    excluded: &[bool],
    mesial: Option<&TriMesh>,
    distal: Option<&TriMesh>,
    antagonist: Option<&TriMesh>,
) -> Result<AdaptReport, DesignError> {
    if !adapt.proximal_contact.is_finite()
        || !adapt.occlusal_clearance.is_finite()
        || !adapt.influence_radius.is_finite()
        || adapt.influence_radius <= 0.0
        || !adapt.max_move.is_finite()
        || adapt.max_move < 0.0
    {
        return Err(DesignError::InvalidParameter("contact adaptation controls"));
    }
    for scan in [mesial, distal, antagonist].into_iter().flatten() {
        validate_mesh(scan)?;
    }
    let OuterSetup {
        offset,
        inner_edges,
        edges,
        mut outer,
        original,
        locked,
        has_user_excluded,
        reference,
        polar,
        mut thickness,
        initial_min,
    } = prepare_outer(crown, inner, params, excluded)?;

    let mut scans: Vec<_> = [mesial, distal, antagonist]
        .into_iter()
        .enumerate()
        .map(|(i, mesh)| {
            mesh.map(|mesh| Scan {
                mesh,
                bvh: Bvh::build(mesh),
                target: if i == 2 {
                    adapt.occlusal_clearance
                } else {
                    adapt.proximal_contact
                },
                grow: i != 2 && adapt.mode == AdaptMode::ShapePreserving,
                fold_limited: false,
                faces: Vec::new(),
                vertices: Vec::new(),
            })
        })
        .collect();

    let local_damping = has_user_excluded || adapt.mode == AdaptMode::PlainCut;
    let mut thickness_ok = true;
    let mut minimum = initial_min;
    for _ in 0..8 {
        let mut progress = 0.0_f64;
        for scan in scans.iter_mut().flatten() {
            scan.fold_limited = false;
            let moves = scan.proposal(&outer, &original, &locked, adapt);
            let previous = outer.positions.clone();
            let mut proposed: Vec<_> = previous
                .iter()
                .zip(&moves)
                .zip(&original.positions)
                .map(|((&p, &d), &start)| {
                    if d == DVec3::ZERO {
                        p
                    } else {
                        start + (p + d - start).clamp_length_max(adapt.max_move)
                    }
                })
                .collect();
            if previous
                .iter()
                .zip(&proposed)
                .all(|(a, b)| a.distance(*b) < 1e-7)
            {
                continue;
            }
            let step = apply_guarded_step(
                &mut outer,
                &previous,
                &mut proposed,
                &locked,
                &reference,
                polar,
                &mut thickness,
                minimum,
                local_damping,
            );
            if step.thickness_blocked {
                thickness_ok = false;
            }
            scan.fold_limited |= step.fold_limited;
            minimum = step.accepted_min;
            progress = progress.max(step.progress);
        }
        if progress < 0.0001 {
            break;
        }
    }
    check_faces(&outer, &reference, polar)?;
    check_crossings(&outer, &inner.mesh, &thickness.bvh, &edges, &inner_edges)?;
    let distances: Vec<_> = scans
        .iter_mut()
        .map(|s| s.as_mut().map(|s| s.inspect(&outer, &locked).minimum))
        .collect();
    // (distance still missing to the target, stopped by a fold) per scan.
    let residuals: Vec<_> = scans
        .iter()
        .flatten()
        .zip(distances.iter().flatten())
        .map(|(s, d)| {
            let missing = if s.grow {
                (d - s.target).abs()
            } else {
                s.target - d
            };
            (missing, s.fold_limited)
        })
        .collect();
    if residuals.iter().all(|r| r.0 <= CONTACT_TOLERANCE_MM) {
        thickness_ok = true;
    }
    let fold_shortfall = residuals
        .iter()
        .filter(|r| r.1 && r.0 > CONTACT_TOLERANCE_MM)
        .map(|r| r.0)
        .reduce(f64::max);
    let moved_area = moved_outer_area(&original, &outer);
    // Commit only after every geometric check succeeds.
    let mut result = crown.mesh.clone();
    result.positions[offset..].copy_from_slice(&outer.positions);
    if result.signed_volume() <= 0.0 {
        return Err(DesignError::CrownIntersection);
    }
    crown.mesh = result;
    crown.report.min_thickness = minimum;
    Ok(AdaptReport {
        mesial_contact: distances[0],
        distal_contact: distances[1],
        min_occlusal_distance: distances[2],
        moved_area,
        thickness_ok,
        fold_shortfall,
    })
}

/// Trim a crown's outer surface against an interproximal cutting disc plane.
///
/// Non-excluded outer vertices within `disc.radius` of the disc axis and past
/// `disc.center - normal * disc.gap` are pushed along `-normal` so that every
/// trimmed point satisfies `(p - disc.center)·normal <= -disc.gap`, leaving
/// at least `disc.gap` clearance behind the disc plane. Inner, cervical and
/// `excluded` vertices remain bit-for-bit unchanged. Minimum thickness and
/// fold-free surface validity are enforced; invalid inputs leave `crown`
/// unchanged.
pub fn trim_with_disc(
    crown: &mut Crown,
    inner: &InnerSurface,
    params: &CrownParams,
    disc: &CuttingDisc,
    excluded: &[bool],
) -> Result<DiscTrimReport, DesignError> {
    if !disc.center.is_finite()
        || !disc.radius.is_finite()
        || disc.radius <= 0.0
        || !disc.gap.is_finite()
        || disc.gap < 0.0
        || !disc.max_move.is_finite()
        || disc.max_move < 0.0
    {
        return Err(DesignError::InvalidParameter("cutting disc controls"));
    }
    let normal = unit_axis(disc.normal)?;
    let OuterSetup {
        offset,
        inner_edges,
        edges,
        mut outer,
        original,
        locked,
        reference,
        polar,
        mut thickness,
        initial_min,
        ..
    } = prepare_outer(crown, inner, params, excluded)?;

    let rim = (disc.radius * 0.15).clamp(0.25, 1.0);
    let mut thickness_ok = true;
    let mut minimum = initial_min;

    for _ in 0..4 {
        let previous = outer.positions.clone();
        let mut proposed = previous.clone();
        let mut any_move = false;
        for v in 0..previous.len() {
            if locked[v] {
                continue;
            }
            let p = previous[v];
            let rel = p - disc.center;
            let along = rel.dot(normal);
            let excess = along + disc.gap;
            if excess <= 0.00001 {
                continue;
            }
            let radial = (rel - normal * along).length();
            let weight = if radial <= disc.radius {
                1.0
            } else if radial < disc.radius + rim {
                falloff((radial - disc.radius) / rim)
            } else {
                0.0
            };
            if weight <= 0.0 {
                continue;
            }
            let target_pos = p - normal * (excess * weight);
            let start = original.positions[v];
            let clamped = start + (target_pos - start).clamp_length_max(disc.max_move);
            if clamped.distance(p) >= 1e-7 {
                proposed[v] = clamped;
                any_move = true;
            }
        }
        if !any_move {
            break;
        }
        let step = apply_guarded_step(
            &mut outer,
            &previous,
            &mut proposed,
            &locked,
            &reference,
            polar,
            &mut thickness,
            minimum,
            true,
        );
        if step.thickness_blocked {
            thickness_ok = false;
        }
        minimum = step.accepted_min;
        if step.progress < 0.0001 {
            break;
        }
    }

    check_faces(&outer, &reference, polar)?;
    check_crossings(&outer, &inner.mesh, &thickness.bvh, &edges, &inner_edges)?;

    // Measure worst signed excursion across unlocked outer vertices and
    // triangle interiors inside the active disc cylinder.
    let mut max_excursion = f64::NEG_INFINITY;
    for (v, &p) in outer.positions.iter().enumerate() {
        if locked[v] {
            continue;
        }
        let rel = p - disc.center;
        let along = rel.dot(normal);
        let radial = (rel - normal * along).length();
        if radial <= disc.radius {
            max_excursion = max_excursion.max(along);
        }
    }
    for tri in &outer.triangles {
        if tri.iter().any(|&v| locked[v as usize]) {
            continue;
        }
        let p = tri.map(|v| outer.positions[v as usize]);
        for w in face_samples(p) {
            let pt = p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
            let rel = pt - disc.center;
            let along = rel.dot(normal);
            let radial = (rel - normal * along).length();
            if radial <= disc.radius {
                max_excursion = max_excursion.max(along);
            }
        }
    }
    let max_excursion = max_excursion.is_finite().then_some(max_excursion);
    if max_excursion.is_none_or(|e| e <= -disc.gap + CONTACT_TOLERANCE_MM) {
        thickness_ok = true;
    }

    let moved_area = moved_outer_area(&original, &outer);
    let max_displacement = original
        .positions
        .iter()
        .zip(&outer.positions)
        .map(|(a, b)| a.distance(*b))
        .fold(0.0, f64::max);

    let mut result = crown.mesh.clone();
    result.positions[offset..].copy_from_slice(&outer.positions);
    if result.signed_volume() <= 0.0 {
        return Err(DesignError::CrownIntersection);
    }
    crown.mesh = result;
    crown.report.min_thickness = minimum;
    Ok(DiscTrimReport {
        max_excursion,
        min_clearance: max_excursion.map(|e| -e),
        moved_area,
        max_displacement,
        thickness_ok,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_distance_at_measures_both_sides_and_handles_degenerate_inputs() {
        // Plane z = 0 with outward normal +Z.
        let plane = TriMesh::new(
            vec![
                DVec3::new(-4.0, -4.0, 0.0),
                DVec3::new(4.0, -4.0, 0.0),
                DVec3::new(4.0, 4.0, 0.0),
                DVec3::new(-4.0, 4.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let bvh = Bvh::build(&plane);
        assert!(
            (signed_distance_at(DVec3::new(0.5, -0.25, 0.35), &plane, &bvh) - 0.35).abs() < 1e-12
        );
        assert!(
            (signed_distance_at(DVec3::new(-0.5, 0.75, -0.15), &plane, &bvh) + 0.15).abs() < 1e-12
        );
        assert!(signed_distance_at(DVec3::NAN, &plane, &bvh).is_nan());
        let empty = TriMesh::default();
        let empty_bvh = Bvh::build(&empty);
        assert!(signed_distance_at(DVec3::ZERO, &empty, &empty_bvh).is_nan());
    }
}
