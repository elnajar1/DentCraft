//! Pontic base shaping against a gingiva scan patch (ovate, modified ridge-lap, sanitary).
//!
//! Geometry runs in `f64` (`DVec3`), distances are millimetres. The tissue-facing
//! (cervical) side of a pontic is shaped to follow the underlying gingiva ridge at a
//! chosen true 3D signed clearance (negative values press slightly into the tissue;
//! positive values leave a cleansable gap), according to the selected [`PonticBaseType`]:
//!
//! - [`PonticBaseType::Ovate`]: convex, egg-shaped underside that seats at `clearance`
//!   over its apical contact pad and curves smoothly occlusally toward the emergence rim.
//! - [`PonticBaseType::ModifiedRidgeLap`]: contacts the facial slope and ridge crest at
//!   `clearance` for natural emergence and relieves smoothly toward the lingual side for
//!   flossing.
//! - [`PonticBaseType::Sanitary`]: hygienic pontic kept clear of the ridge by
//!   `sanitary_gap + clearance` (default 2.0 mm) with a gently rounded convex underside.

use std::collections::{HashMap, HashSet, VecDeque};

use dentcraft_mesh::{Bvh, TriMesh, fill_holes};
use glam::{DVec2, DVec3};
use rayon::prelude::*;
use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

use crate::{
    CrownPlacement, DesignError,
    geometry::{Frame, unit_axis},
};

/// Minimum allowed gingiva clearance in millimetres (negative means slight tissue pressure).
pub const PONTIC_CLEARANCE_MIN_MM: f64 = -0.3;
/// Maximum allowed gingiva clearance in millimetres.
pub const PONTIC_CLEARANCE_MAX_MM: f64 = 0.5;
/// Default hygienic clearance for a sanitary pontic, in millimetres.
pub const SANITARY_GAP_MM: f64 = 2.0;

/// Smooth convex lift (mm) at the outer emergence rim of an ovate pontic base.
const OVATE_RELIEF_MM: f64 = 0.5;
/// Smooth lingual relief (mm) at the lingual margin of a modified ridge-lap pontic base.
const LINGUAL_RELIEF_MM: f64 = 0.8;
/// Gentle convex edge rounding (mm) at the perimeter of a sanitary pontic base.
const SANITARY_EDGE_RELIEF_MM: f64 = 0.3;

/// Maximum target edge length (mm) on the adapted tissue-facing base.
const TARGET_BASE_EDGE_MM: f64 = 0.35;
/// Adaptive refinement threshold (mm) on triangle midpoints and centroids.
const ADAPTIVE_ERROR_MM: f64 = 0.015;
/// Minimum dot product between a gingiva face normal and the occlusal axis for a face to count
/// as ridge tissue rather than a steep neighbouring tooth wall (~70° max ridge slope).
const MIN_TISSUE_NORMAL_DOT: f64 = 0.35;
/// Safety cap on vertices during conformal refinement.
const MAX_VERTICES: usize = 80_000;
/// Lateral margin (mm) kept around the pontic's cervical footprint when cropping the gingiva patch.
pub const GINGIVA_LATERAL_PAD_MM: f64 = 0.4;

/// Style of the pontic's cervical / tissue-facing base.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PonticBaseType {
    /// Convex, egg-shaped tissue surface seating onto or gently into the ridge.
    Ovate,
    /// Follows the facial ridge slope and crest at `clearance` and relieves toward the
    /// lingual side for cleansability.
    #[default]
    ModifiedRidgeLap,
    /// Hygienic / sanitary pontic kept clear of the ridge (~2 mm gap) for cleansability.
    Sanitary,
}

impl PonticBaseType {
    pub const ALL: [Self; 3] = [Self::Ovate, Self::ModifiedRidgeLap, Self::Sanitary];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ovate => "Ovate",
            Self::ModifiedRidgeLap => "Modified ridge-lap",
            Self::Sanitary => "Sanitary",
        }
    }
}

/// Parameters controlling how a pontic's cervical/tissue base is shaped against the gingiva scan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PonticBaseParams {
    pub base_type: PonticBaseType,
    /// Target true 3D signed distance to the gingiva scan in millimetres (default `0.0`,
    /// range `-0.3..=0.5`; negative values press gently into tissue).
    pub clearance: f64,
    /// Base hygienic clearance for [`PonticBaseType::Sanitary`] in millimetres (default `2.0`).
    /// Added to `clearance`, so default `clearance = 0.0` leaves a 2.0 mm gap.
    pub sanitary_gap: f64,
    /// Direction pointing occlusally (away from the gingiva toward the biting surface).
    pub occlusal: DVec3,
    /// Optional facial/buccal direction (projected perpendicular to `occlusal`), used by
    /// [`PonticBaseType::ModifiedRidgeLap`] to keep contact on the facial aspect and relieve
    /// the lingual slope.
    pub facial: Option<DVec3>,
    /// Axial height (mm) above the adapted base over which side-wall deformation blends smoothly
    /// back into the untouched coronal anatomy (default `2.0`).
    pub blend_height: f64,
}

impl Default for PonticBaseParams {
    fn default() -> Self {
        Self {
            base_type: PonticBaseType::ModifiedRidgeLap,
            clearance: 0.0,
            sanitary_gap: SANITARY_GAP_MM,
            occlusal: DVec3::Z,
            facial: None,
            blend_height: 2.0,
        }
    }
}

impl PonticBaseParams {
    /// Effective target clearance at the tissue contact zone, in millimetres.
    pub fn effective_clearance(&self) -> f64 {
        match self.base_type {
            PonticBaseType::Sanitary => self.sanitary_gap + self.clearance,
            PonticBaseType::Ovate | PonticBaseType::ModifiedRidgeLap => self.clearance,
        }
    }
}

/// Summary measurements of the adapted pontic base, in millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PonticBaseReport {
    /// Minimum true 3D signed distance from the tissue-facing base to the gingiva scan.
    pub min_distance: f64,
    /// Maximum true 3D signed distance across the contact zone of the tissue-facing base.
    pub max_contact_distance: f64,
    /// Mean true 3D signed distance across the contact zone of the tissue-facing base.
    pub mean_contact_distance: f64,
    /// Effective target clearance used at the contact zone (mm).
    pub target_clearance: f64,
    /// Maximum clearance shortfall across the tissue-facing base (mm): the largest amount by
    /// which any sample falls below its profile target (e.g. ceiling clamp or solver fallback).
    pub max_shortfall: f64,
    /// Number of base vertices where the height solver used a bounded fallback or hit the
    /// occlusal ceiling clamp instead of reaching the target clearance.
    pub clamped_vertices: usize,
    /// Number of tissue-facing base triangles adapted to the ridge.
    pub base_triangles: usize,
}

/// A watertight pontic mesh whose cervical/tissue side has been shaped against the gingiva scan.
#[derive(Clone, Debug)]
pub struct PonticBase {
    pub mesh: TriMesh,
    /// Triangle indices of `mesh` forming the tissue-facing pontic base.
    pub base_triangles: Vec<u32>,
    pub report: PonticBaseReport,
}

/// Additional positive clearance (mm) added by the base type's profile at normalized
/// mesiodistal/buccolingual coordinates `(nx, ny)` in `[-1, 1]²` (`+ny` = facial).
/// Returns `0.0` across the primary ridge-following contact zone.
pub fn pontic_base_profile_relief(base_type: PonticBaseType, nx: f64, ny: f64) -> f64 {
    match base_type {
        PonticBaseType::Ovate => {
            let r = (nx * nx + ny * ny).sqrt();
            OVATE_RELIEF_MM * smoothstep(((r - 0.5) / 0.5).clamp(0.0, 1.0))
        }
        PonticBaseType::ModifiedRidgeLap => {
            if ny < 0.0 {
                LINGUAL_RELIEF_MM * smoothstep((-ny).clamp(0.0, 1.0))
            } else {
                0.0
            }
        }
        PonticBaseType::Sanitary => {
            let r = (nx * nx + ny * ny).sqrt();
            SANITARY_EDGE_RELIEF_MM * smoothstep(((r - 0.6) / 0.4).clamp(0.0, 1.0))
        }
    }
}

/// Shapes the cervical/tissue side of `pontic` to follow `gingiva` according to `params`.
///
/// Accepts both closed pontic meshes and open anatomical crown templates (closing an open
/// cervical boundary first so the returned mesh is closed and consistently oriented).
/// Degenerate zero-area triangles and duplicate vertices are cleaned before shaping.
pub fn pontic_base(
    gingiva: &TriMesh,
    pontic: &TriMesh,
    params: &PonticBaseParams,
) -> Result<PonticBase, DesignError> {
    let (w, facial) = validate_params(params)?;
    let gingiva_field = GingivaField::new(gingiva, w)?;
    let mut mesh = clean_pontic_mesh(pontic)?;

    let frame = build_frame(&mesh, w, facial);
    let cap_start = close_open_boundaries(&mut mesh, frame);

    let BaseClassification {
        mut is_base,
        bounds_z,
    } = classify_base_triangles(&mesh, cap_start, frame)?;
    // Build the occlusal ceiling BVH from strictly upward-facing coronal triangles so rim rays
    // can never graze a vertical side wall or hit the base itself under floating-point rotation.
    let occlusal_tris: Vec<u32> = (0..mesh.triangles.len())
        .filter(|&i| !is_base[i] && mesh.triangle_cross(i).dot(frame.w) > 1e-12)
        .map(|i| i as u32)
        .collect();
    let occlusal_mesh = mesh.extract_triangles(&occlusal_tris);
    let occlusal_bvh = Bvh::build(&occlusal_mesh);
    let lateral = LateralExtent::from_mesh(&mesh, frame);
    let target_edge = (lateral.span() / 24.0).clamp(0.20, TARGET_BASE_EDGE_MM);
    refine_base_by_length(&mut mesh, &mut is_base, target_edge);

    let base_verts = collect_base_vertices(&mesh, &is_base);
    if base_verts.is_empty() {
        return Err(DesignError::DegenerateRegion);
    }

    let z_orig: Vec<f64> = mesh.positions.iter().map(|&p| frame.height(p)).collect();
    let ray_top = bounds_z.1.max(gingiva_field.max_height(frame)) + 10.0;
    let pontic_height = (bounds_z.1 - bounds_z.0).max(0.5);
    let min_thick = (0.25 * pontic_height).clamp(0.1, 0.5);

    // Drop disconnected elevated surfaces (such as the occlusal cap of an adjacent abutment
    // separated from the ridge by its filtered vertical walls) that do not lie under the base.
    let gingiva_field = gingiva_field.restrict_to_base_hits(&mesh, &base_verts, frame, ray_top)?;

    let seed_heights =
        compute_gingiva_seed_heights(&mesh, &base_verts, frame, &gingiva_field, ray_top)?;

    let solver = HeightSolver {
        frame,
        lateral,
        gingiva: &gingiva_field,
        occlusal_mesh: &occlusal_mesh,
        occlusal_bvh: &occlusal_bvh,
        params,
        ray_top,
        z_max_pontic: bounds_z.1,
        min_thick,
    };

    let solved_base: Vec<(usize, f64, bool)> = base_verts
        .par_iter()
        .map(|&v| {
            let p = mesh.positions[v];
            let xy = frame.project(p);
            let (h, clamped) = solver.solve_xy(xy, seed_heights[v]);
            (v, h, clamped)
        })
        .collect();

    let mut is_base_vert = vec![false; mesh.positions.len()];
    let mut clamped_vert = vec![false; mesh.positions.len()];
    for &(v, h, clamped) in &solved_base {
        is_base_vert[v] = true;
        clamped_vert[v] = clamped;
        let xy = frame.project(mesh.positions[v]);
        mesh.positions[v] = frame.lift(xy, h);
    }

    blend_side_walls(
        &mut mesh,
        &is_base,
        &is_base_vert,
        &z_orig,
        frame,
        bounds_z,
        params.blend_height,
    );

    // Targeted adaptive subdivision on any base triangle whose edge midpoints or centroid
    // still deviate from the analytical target distance (e.g., over sharp ridge crests or noise).
    adaptive_refine_base(&mut mesh, &mut is_base, &mut clamped_vert, &solver);

    let clamped_vertices = clamped_vert.iter().filter(|&&c| c).count();
    let report = measure_report(&mesh, &is_base, &solver, clamped_vertices);
    let base_triangles = is_base
        .iter()
        .enumerate()
        .filter_map(|(i, &b)| b.then_some(i as u32))
        .collect();
    Ok(PonticBase {
        mesh,
        base_triangles,
        report,
    })
}

/// Crops the tissue-facing triangles of `jaw` lying beneath the cervical footprint of `pontic`
/// along `occlusal`, excluding steep neighbouring tooth walls.
pub fn crop_gingiva_patch(
    jaw: &TriMesh,
    pontic: &TriMesh,
    occlusal: DVec3,
    lateral_pad: f64,
) -> Option<TriMesh> {
    let w = occlusal.try_normalize()?;
    if pontic.positions.is_empty() || jaw.triangles.is_empty() {
        return None;
    }
    let helper = if w.x.abs() < 0.8 { DVec3::X } else { DVec3::Y };
    let u = (helper - w * helper.dot(w)).normalize();
    let v = w.cross(u);

    let (mut w_lo, mut w_hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &p in &pontic.positions {
        w_lo = w_lo.min(p.dot(w));
        w_hi = w_hi.max(p.dot(w));
    }

    // Use the cervical rim (open boundary loop or lower 25% band) so wider coronal proximal
    // bulges do not pull neighbouring abutment teeth into the gingiva patch.
    let loops = pontic.boundary_loops();
    let cervical: Vec<DVec3> = if !loops.is_empty() {
        loops
            .into_iter()
            .flatten()
            .filter_map(|idx| pontic.positions.get(idx as usize).copied())
            .collect()
    } else {
        let cutoff = w_lo + 0.25 * (w_hi - w_lo).max(1e-6);
        pontic
            .positions
            .iter()
            .copied()
            .filter(|p| p.dot(w) <= cutoff)
            .collect()
    };
    let footprint = if cervical.is_empty() {
        &pontic.positions[..]
    } else {
        &cervical[..]
    };

    let (mut u_lo, mut u_hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut v_lo, mut v_hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &p in footprint {
        u_lo = u_lo.min(p.dot(u));
        u_hi = u_hi.max(p.dot(u));
        v_lo = v_lo.min(p.dot(v));
        v_hi = v_hi.max(p.dot(v));
    }
    u_lo -= lateral_pad;
    u_hi += lateral_pad;
    v_lo -= lateral_pad;
    v_hi += lateral_pad;
    let z_lo = w_lo - 10.0;
    let z_hi = w_hi + 2.0;

    let mut positions = Vec::new();
    let mut triangles = Vec::new();
    let mut remap = vec![u32::MAX; jaw.positions.len()];
    for (i, tri) in jaw.triangles.iter().enumerate() {
        let cross = jaw.triangle_cross(i);
        let len2 = cross.length_squared();
        if len2 < 1e-24 || (cross.dot(w) / len2.sqrt()).abs() < MIN_TISSUE_NORMAL_DOT {
            continue;
        }
        let [a, b, c] = tri.map(|idx| jaw.positions[idx as usize]);
        let tri_u_lo = a.dot(u).min(b.dot(u)).min(c.dot(u));
        let tri_u_hi = a.dot(u).max(b.dot(u)).max(c.dot(u));
        let tri_v_lo = a.dot(v).min(b.dot(v)).min(c.dot(v));
        let tri_v_hi = a.dot(v).max(b.dot(v)).max(c.dot(v));
        let tri_w_lo = a.dot(w).min(b.dot(w)).min(c.dot(w));
        let tri_w_hi = a.dot(w).max(b.dot(w)).max(c.dot(w));
        if tri_u_hi < u_lo
            || tri_u_lo > u_hi
            || tri_v_hi < v_lo
            || tri_v_lo > v_hi
            || tri_w_hi < z_lo
            || tri_w_lo > z_hi
        {
            continue;
        }
        let mapped = tri.map(|idx| {
            let slot = &mut remap[idx as usize];
            if *slot == u32::MAX {
                *slot = positions.len() as u32;
                positions.push(jaw.positions[idx as usize]);
            }
            *slot
        });
        triangles.push(mapped);
    }
    (!triangles.is_empty()).then(|| TriMesh::new(positions, triangles))
}

/// Where a pontic goes along its arch, for [`place_pontic_template`].
#[derive(Clone, Copy, Debug)]
pub struct PonticGap<'a> {
    /// The pontic tooth's index along its arch, increasing from the patient's right to left
    /// (`Fdi::arch_index`).
    pub arch_index: u8,
    /// `true` in the lower arch, where the template's +X runs against increasing `arch_index`.
    pub lower_arch: bool,
    /// `(arch_index, centre)` of the bridge neighbours with a designed mesh or margin, ordered by
    /// arch index.
    pub neighbours: &'a [(u8, DVec3)],
    /// The template's +X direction from the jaw frame, when one is known.
    pub frame_x_hint: Option<DVec3>,
}

/// Places a crown `template` (cervical centroid at the origin, occlusal +Z, mesial +X) in the
/// edentulous gap over `jaw`: centred between two neighbours (or offset 8 mm from a single one,
/// or at the jaw's centre without any), its mesiodistal axis along the span between them, seated
/// on the ridge crest under that point along `occlusal`. `adjust` applies the user's rotation and
/// offset to the automatic placement. Returns `(placed_mesh, facial_direction)`.
pub fn place_pontic_template(
    template: &TriMesh,
    jaw: &TriMesh,
    occlusal: DVec3,
    gap: &PonticGap<'_>,
    adjust: impl FnOnce(CrownPlacement) -> CrownPlacement,
) -> (TriMesh, DVec3) {
    let w = occlusal.try_normalize().unwrap_or(DVec3::Z);
    let neighbours = gap.neighbours;
    let span_hint = if neighbours.len() >= 2 {
        let (t0, p0) = neighbours[0];
        let (t1, p1) = neighbours[1];
        let mut d = p1 - p0;
        if t1 < t0 {
            d = -d;
        }
        // `d` runs in increasing arch index (patient right to left). In the upper arch that
        // matches template +X (mesial in Q1, distal in Q2); in the lower arch (Q3 and Q4) the
        // occlusal axis points the opposite way, so template +X is the reverse span.
        let d = if gap.lower_arch { -d } else { d };
        (d - w * d.dot(w)).try_normalize()
    } else {
        None
    };
    let mut x = gap.frame_x_hint.or(span_hint).unwrap_or_else(|| {
        let helper = if w.x.abs() < 0.8 { DVec3::X } else { DVec3::Y };
        (helper - w * helper.dot(w)).normalize()
    });
    if let (Some(sh), Some(fh)) = (span_hint, gap.frame_x_hint) {
        // Align the mesiodistal axis with the span between abutments, keeping the facial sign.
        x = if sh.dot(fh) < 0.0 { -sh } else { sh };
    }
    let anchor = if neighbours.len() >= 2 {
        (neighbours[0].1 + neighbours[1].1) * 0.5
    } else if let Some(&(neighbour, only)) = neighbours.first() {
        // Direction along the span of increasing arch index (patient right to left): matches
        // template +X in the upper arch and -X in the lower arch.
        let arch_dir = if gap.lower_arch { -x } else { x };
        let sign = if gap.arch_index < neighbour {
            -1.0
        } else {
            1.0
        };
        only + arch_dir * (sign * 8.0)
    } else {
        jaw.bounds().map_or(DVec3::ZERO, |b| b.center())
    };
    // Seat the cervical origin near the ridge crest below `anchor`.
    let jaw_max_w = jaw
        .positions
        .iter()
        .map(|&p| p.dot(w))
        .fold(f64::NEG_INFINITY, f64::max);
    let origin = if jaw_max_w.is_finite() {
        let ray_origin = anchor + w * ((jaw_max_w - anchor.dot(w)).max(0.0) + 10.0);
        match Bvh::build(jaw).raycast(jaw, ray_origin, -w) {
            Some(hit) => hit.point,
            None => anchor,
        }
    } else {
        anchor
    };
    let placement = adjust(CrownPlacement {
        origin,
        occlusal: w,
        mesial: x,
        scale: DVec3::ONE,
    });
    let z = placement.occlusal.normalize_or_zero();
    let x = (placement.mesial - z * placement.mesial.dot(z))
        .try_normalize()
        .unwrap_or(x);
    let y = z.cross(x).normalize_or_zero();
    let mut mesh = template.clone();
    for p in &mut mesh.positions {
        let s = *p * placement.scale;
        *p = placement.origin + x * s.x + y * s.y + z * s.z;
    }
    (mesh, y)
}

fn smoothstep(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

fn validate_params(params: &PonticBaseParams) -> Result<(DVec3, Option<DVec3>), DesignError> {
    let w = unit_axis(params.occlusal)?;
    if !params.clearance.is_finite()
        || !(PONTIC_CLEARANCE_MIN_MM..=PONTIC_CLEARANCE_MAX_MM).contains(&params.clearance)
    {
        return Err(DesignError::InvalidParameter(
            "clearance must be finite and within -0.3..=0.5 mm",
        ));
    }
    if !params.sanitary_gap.is_finite() || !(0.5..=6.0).contains(&params.sanitary_gap) {
        return Err(DesignError::InvalidParameter(
            "sanitary_gap must be finite and within 0.5..=6.0 mm",
        ));
    }
    if !params.blend_height.is_finite() || !(0.0..=10.0).contains(&params.blend_height) {
        return Err(DesignError::InvalidParameter(
            "blend_height must be finite and within 0.0..=10.0 mm",
        ));
    }
    let facial = match params.facial {
        Some(f) => {
            if !f.is_finite() {
                return Err(DesignError::InvalidParameter(
                    "facial direction must be finite",
                ));
            }
            let proj = f - w * f.dot(w);
            let unit = proj.try_normalize().ok_or(DesignError::InvalidParameter(
                "facial direction must not be parallel to occlusal",
            ))?;
            Some(unit)
        }
        None => None,
    };
    Ok((w, facial))
}

fn validate_raw_mesh(mesh: &TriMesh) -> Result<(), DesignError> {
    if mesh.positions.is_empty() || mesh.triangles.is_empty() {
        return Err(DesignError::EmptyRegion);
    }
    for tri in &mesh.triangles {
        for &v in tri {
            let p = mesh
                .positions
                .get(v as usize)
                .ok_or(DesignError::InvalidMesh)?;
            if !p.is_finite() {
                return Err(DesignError::InvalidMesh);
            }
        }
    }
    Ok(())
}

fn clean_pontic_mesh(pontic: &TriMesh) -> Result<TriMesh, DesignError> {
    validate_raw_mesh(pontic)?;
    let mut mesh = pontic.clone();
    mesh.weld(1e-9);
    mesh.remove_degenerate_triangles(1e-12);
    mesh.remove_unreferenced_vertices();
    if mesh.triangles.is_empty() {
        return Err(DesignError::DegenerateRegion);
    }
    Ok(mesh)
}

/// Angle-weighted pseudo-normal signed distance field over the cleaned gingiva patch
/// (Bærentzen & Aanæs 2005).
struct GingivaField {
    mesh: TriMesh,
    bvh: Bvh,
    tri_normals: Vec<DVec3>,
    vertex_normals: Vec<DVec3>,
    edge_normals: HashMap<(u32, u32), DVec3>,
}

impl GingivaField {
    fn new(gingiva: &TriMesh, occlusal: DVec3) -> Result<Self, DesignError> {
        validate_raw_mesh(gingiva)?;
        let mut mesh = gingiva.clone();
        mesh.weld(1e-9);
        mesh.remove_degenerate_triangles(1e-12);
        mesh.remove_unreferenced_vertices();
        if mesh.triangles.is_empty() {
            return Err(DesignError::DegenerateRegion);
        }
        // If an open gingiva sheet is wound facing away from the occlusal direction, orient
        // the working copy toward +occlusal so positive signed distances lie above the ridge.
        if !mesh.is_closed() {
            let avg_n: DVec3 = (0..mesh.triangles.len())
                .map(|i| mesh.triangle_cross(i))
                .sum();
            if avg_n.dot(occlusal) < 0.0 {
                mesh.flip_orientation();
            }
        }

        // Ignore faces nearly parallel to the occlusal axis (or facing away) so vertical walls
        // of neighbouring abutment teeth do not act as gingiva tissue.
        let tissue_tris: Vec<u32> = (0..mesh.triangles.len())
            .filter(|&i| {
                mesh.triangle_cross(i).normalize_or_zero().dot(occlusal) >= MIN_TISSUE_NORMAL_DOT
            })
            .map(|i| i as u32)
            .collect();
        if tissue_tris.is_empty() {
            return Err(DesignError::NoSurfaceSamples);
        }
        let mesh = if tissue_tris.len() < mesh.triangles.len() {
            mesh.extract_triangles(&tissue_tris)
        } else {
            mesh
        };

        Ok(Self::from_clean_tissue(mesh, occlusal))
    }

    fn from_clean_tissue(mesh: TriMesh, occlusal: DVec3) -> Self {
        let tri_normals: Vec<DVec3> = (0..mesh.triangles.len())
            .map(|i| mesh.triangle_cross(i).normalize_or_zero())
            .collect();
        let mut vertex_normals = vec![DVec3::ZERO; mesh.positions.len()];
        let mut edge_normals: HashMap<(u32, u32), DVec3> =
            HashMap::with_capacity(mesh.triangles.len() * 3 / 2);

        for (i, &tri) in mesh.triangles.iter().enumerate() {
            let n = tri_normals[i];
            let pts = tri.map(|v| mesh.positions[v as usize]);
            for k in 0..3 {
                let a = pts[k];
                let b = pts[(k + 1) % 3];
                let c = pts[(k + 2) % 3];
                let e1 = (b - a).normalize_or_zero();
                let e2 = (c - a).normalize_or_zero();
                let angle = e1.dot(e2).clamp(-1.0, 1.0).acos();
                vertex_normals[tri[k] as usize] += n * angle;

                let u = tri[k];
                let v = tri[(k + 1) % 3];
                let key = if u < v { (u, v) } else { (v, u) };
                *edge_normals.entry(key).or_insert(DVec3::ZERO) += n;
            }
        }
        for vn in &mut vertex_normals {
            *vn = vn.try_normalize().unwrap_or(occlusal);
        }
        for en in edge_normals.values_mut() {
            *en = en.try_normalize().unwrap_or(occlusal);
        }

        let bvh = Bvh::build(&mesh);
        Self {
            mesh,
            bvh,
            tri_normals,
            vertex_normals,
            edge_normals,
        }
    }

    /// Retains only the connected tissue components that are actually hit by downward rays from
    /// the pontic's base vertices. When vertical walls of an adjacent tooth were removed above,
    /// its occlusal top cap becomes a separate component outside the pontic footprint and is
    /// discarded here.
    fn restrict_to_base_hits(
        self,
        pontic: &TriMesh,
        base_verts: &[usize],
        frame: Frame,
        ray_top: f64,
    ) -> Result<Self, DesignError> {
        let components = self.mesh.connected_components();
        if components.len() <= 1 {
            return Ok(self);
        }
        let mut tri_comp = vec![0usize; self.mesh.triangles.len()];
        for (c, tris) in components.iter().enumerate() {
            for &t in tris {
                tri_comp[t as usize] = c;
            }
        }
        let hit_tris: Vec<u32> = base_verts
            .par_iter()
            .filter_map(|&v| {
                let xy = frame.project(pontic.positions[v]);
                let origin = frame.lift(xy, ray_top);
                self.bvh
                    .raycast(&self.mesh, origin, -frame.w)
                    .map(|hit| hit.triangle)
            })
            .collect();
        if hit_tris.is_empty() {
            return Err(DesignError::NoSurfaceSamples);
        }
        let mut keep_comp = vec![false; components.len()];
        for t in hit_tris {
            keep_comp[tri_comp[t as usize]] = true;
        }
        if keep_comp.iter().all(|&k| k) {
            return Ok(self);
        }
        let kept: Vec<u32> = (0..self.mesh.triangles.len())
            .filter(|&i| keep_comp[tri_comp[i]])
            .map(|i| i as u32)
            .collect();
        let submesh = self.mesh.extract_triangles(&kept);
        Ok(Self::from_clean_tissue(submesh, frame.w))
    }

    fn max_height(&self, frame: Frame) -> f64 {
        self.mesh
            .positions
            .iter()
            .map(|&p| frame.height(p))
            .fold(f64::NEG_INFINITY, f64::max)
    }

    /// Highest intersection along `-w` at lateral coordinates `xy`, or `None` if the ray
    /// misses the gingiva patch.
    fn ray_height(&self, frame: Frame, xy: DVec2, ray_top: f64) -> Option<f64> {
        let origin = frame.lift(xy, ray_top);
        let hit = self.bvh.raycast(&self.mesh, origin, -frame.w)?;
        Some(frame.height(hit.point))
    }

    /// True 3D signed distance from `point` to the gingiva mesh using the angle-weighted
    /// pseudo-normal at the closest point.
    fn signed_distance(&self, point: DVec3) -> f64 {
        let Some(hit) = self.bvh.closest_point(&self.mesh, point) else {
            return f64::NAN;
        };
        if hit.distance <= 1e-12 {
            return 0.0;
        }
        let t_idx = hit.triangle as usize;
        let tri = self.mesh.triangles[t_idx];
        let [a, b, c] = tri.map(|v| self.mesh.positions[v as usize]);
        let v0 = b - a;
        let v1 = c - a;
        let v2 = hit.point - a;
        let d00 = v0.dot(v0);
        let d01 = v0.dot(v1);
        let d11 = v1.dot(v1);
        let d20 = v2.dot(v0);
        let d21 = v2.dot(v1);
        let denom = d00 * d11 - d01 * d01;
        let (bu, bv, bw) = if denom.abs() > 1e-24 {
            let bv = (d11 * d20 - d01 * d21) / denom;
            let bw = (d00 * d21 - d01 * d20) / denom;
            (1.0 - bv - bw, bv, bw)
        } else {
            (1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0)
        };
        const EPS: f64 = 1e-5;
        let edge_key = |u: u32, v: u32| if u < v { (u, v) } else { (v, u) };
        let pseudo_n = if bv < EPS && bw < EPS {
            self.vertex_normals[tri[0] as usize]
        } else if bu < EPS && bw < EPS {
            self.vertex_normals[tri[1] as usize]
        } else if bu < EPS && bv < EPS {
            self.vertex_normals[tri[2] as usize]
        } else if bw < EPS {
            self.edge_normals
                .get(&edge_key(tri[0], tri[1]))
                .copied()
                .unwrap_or(self.tri_normals[t_idx])
        } else if bu < EPS {
            self.edge_normals
                .get(&edge_key(tri[1], tri[2]))
                .copied()
                .unwrap_or(self.tri_normals[t_idx])
        } else if bv < EPS {
            self.edge_normals
                .get(&edge_key(tri[2], tri[0]))
                .copied()
                .unwrap_or(self.tri_normals[t_idx])
        } else {
            self.tri_normals[t_idx]
        };
        let sign = if (point - hit.point).dot(pseudo_n) < 0.0 {
            -1.0
        } else {
            1.0
        };
        hit.distance * sign
    }
}

/// Right-handed local frame `(u = mesiodistal, v = facial, w = occlusal)` centered on the pontic.
fn build_frame(pontic: &TriMesh, w: DVec3, facial: Option<DVec3>) -> Frame {
    let origin = pontic.bounds().map_or(DVec3::ZERO, |b| b.center());
    match facial {
        Some(v) => {
            let u = v.cross(w).normalize();
            Frame { origin, u, v, w }
        }
        None => Frame::new(origin, w),
    }
}

#[derive(Clone, Copy)]
struct LateralExtent {
    center: DVec2,
    half: DVec2,
}

impl LateralExtent {
    fn from_mesh(mesh: &TriMesh, frame: Frame) -> Self {
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = DVec2::splat(f64::NEG_INFINITY);
        for &p in &mesh.positions {
            let q = frame.project(p);
            lo = lo.min(q);
            hi = hi.max(q);
        }
        let center = (lo + hi) * 0.5;
        let half = ((hi - lo) * 0.5).max(DVec2::splat(1e-6));
        Self { center, half }
    }

    fn normalize(self, xy: DVec2) -> (f64, f64) {
        let d = (xy - self.center) / self.half;
        (d.x, d.y)
    }

    fn span(self) -> f64 {
        (self.half.x * 2.0).max(self.half.y * 2.0)
    }
}

#[derive(Clone, Copy)]
struct CdtVertex {
    point: Point2<f64>,
    index: u32,
}

impl HasPosition for CdtVertex {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.point
    }
}

/// Closes any open boundary loops (such as the cervical opening of an anatomical crown template).
/// Returns the first triangle index of newly created cap triangles.
fn close_open_boundaries(mesh: &mut TriMesh, frame: Frame) -> usize {
    let cap_start = mesh.triangles.len();
    let loops = mesh.boundary_loops();
    if loops.is_empty() {
        return cap_start;
    }
    let mut unclosed = false;
    for hole in &loops {
        if !cap_loop_2d(mesh, hole, frame) {
            unclosed = true;
        }
    }
    if unclosed {
        fill_holes(mesh, usize::MAX);
    }
    cap_start
}

/// Attempts to cap one boundary loop by 2D constrained Delaunay triangulation in `(u, v)`
/// with a regular interior grid at `TARGET_BASE_EDGE_MM` spacing. Returns `false` if the
/// projected loop is not a simple polygon.
fn cap_loop_2d(mesh: &mut TriMesh, hole: &[u32], frame: Frame) -> bool {
    if hole.len() < 3 {
        return false;
    }
    let poly: Vec<DVec2> = hole
        .iter()
        .map(|&v| frame.project(mesh.positions[v as usize]))
        .collect();
    let area2 = signed_area2(&poly);
    if !area2.is_finite() || area2.abs() < 1e-8 || has_self_intersection(&poly) {
        return false;
    }
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = DVec2::splat(f64::NEG_INFINITY);
    for &p in &poly {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let n = hole.len();
    let mut vertices: Vec<CdtVertex> = hole
        .iter()
        .zip(&poly)
        .map(|(&index, &p)| CdtVertex {
            point: Point2::new(p.x, p.y),
            index,
        })
        .collect();
    let avg_z = hole
        .iter()
        .map(|&v| frame.height(mesh.positions[v as usize]))
        .sum::<f64>()
        / n as f64;
    let span = (hi.x - lo.x).max(hi.y - lo.y);
    let step = (span / 24.0).clamp(0.25, TARGET_BASE_EDGE_MM);
    let clearance = step * 0.45;
    let mut added_positions = Vec::new();
    let base_idx = mesh.positions.len() as u32;
    let nx = ((hi.x - lo.x) / step).ceil() as usize;
    let ny = ((hi.y - lo.y) / step).ceil() as usize;
    if nx <= 64 && ny <= 64 {
        for iy in 1..ny {
            let y = lo.y + iy as f64 * step;
            for ix in 1..nx {
                let x = lo.x + ix as f64 * step;
                let q = DVec2::new(x, y);
                if point_in_polygon(q, &poly) && distance_to_polygon_edges(q, &poly) > clearance {
                    let index = base_idx + added_positions.len() as u32;
                    added_positions.push(frame.lift(q, avg_z));
                    vertices.push(CdtVertex {
                        point: Point2::new(q.x, q.y),
                        index,
                    });
                }
            }
        }
    }
    let edges: Vec<[usize; 2]> = (0..n).map(|i| [i, (i + 1) % n]).collect();
    let mut conflict = false;
    let Ok(cdt) =
        ConstrainedDelaunayTriangulation::<CdtVertex>::try_bulk_load_cdt(vertices, edges, |_| {
            conflict = true;
        })
    else {
        return false;
    };
    if conflict {
        return false;
    }
    let mut cap_tris = Vec::new();
    for face in cdt.inner_faces() {
        let v = face.vertices().map(|vh| *vh.data());
        let center = (DVec2::new(v[0].point.x, v[0].point.y)
            + DVec2::new(v[1].point.x, v[1].point.y)
            + DVec2::new(v[2].point.x, v[2].point.y))
            / 3.0;
        if point_in_polygon(center, &poly) {
            // Loop edges follow the adjacent mesh triangles; cap triangles must reverse them.
            // Spade finite faces are CCW in (u, v): reverse when the loop is CCW (area2 > 0).
            let tri = if area2 > 0.0 {
                [v[0].index, v[2].index, v[1].index]
            } else {
                [v[0].index, v[1].index, v[2].index]
            };
            cap_tris.push(tri);
        }
    }
    if cap_tris.is_empty() {
        return false;
    }
    mesh.positions.extend(added_positions);
    mesh.triangles.extend(cap_tris);
    true
}

fn signed_area2(poly: &[DVec2]) -> f64 {
    let n = poly.len();
    let mut sum = 0.0;
    for i in 0..n {
        sum += poly[i].perp_dot(poly[(i + 1) % n]);
    }
    sum
}

fn has_self_intersection(poly: &[DVec2]) -> bool {
    let n = poly.len();
    for i in 0..n {
        let a1 = poly[i];
        let a2 = poly[(i + 1) % n];
        if a1.distance_squared(a2) < 1e-18 {
            return true;
        }
        for j in (i + 2)..n {
            if i == 0 && j + 1 == n {
                continue;
            }
            if segments_intersect(a1, a2, poly[j], poly[(j + 1) % n]) {
                return true;
            }
        }
    }
    false
}

fn segments_intersect(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> bool {
    let ab = b - a;
    let cd = d - c;
    let o1 = ab.perp_dot(c - a);
    let o2 = ab.perp_dot(d - a);
    let o3 = cd.perp_dot(a - c);
    let o4 = cd.perp_dot(b - c);
    (o1 > 0.0) != (o2 > 0.0) && (o3 > 0.0) != (o4 > 0.0)
}

fn point_in_polygon(q: DVec2, poly: &[DVec2]) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

fn distance_to_polygon_edges(q: DVec2, poly: &[DVec2]) -> f64 {
    let n = poly.len();
    let mut best = f64::INFINITY;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let ab = b - a;
        let len2 = ab.length_squared();
        let d = if len2 > 1e-24 {
            let t = ((q - a).dot(ab) / len2).clamp(0.0, 1.0);
            q.distance(a + ab * t)
        } else {
            q.distance(a)
        };
        best = best.min(d);
    }
    best
}

struct BaseClassification {
    is_base: Vec<bool>,
    bounds_z: (f64, f64),
}

/// Identifies the tissue-facing base triangles of the closed pontic mesh.
fn classify_base_triangles(
    mesh: &TriMesh,
    cap_start: usize,
    frame: Frame,
) -> Result<BaseClassification, DesignError> {
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    for &p in &mesh.positions {
        let z = frame.height(p);
        z_min = z_min.min(z);
        z_max = z_max.max(z);
    }
    let h = (z_max - z_min).max(1e-6);
    let bvh = Bvh::build(mesh);
    let eps = (h * 1e-4).max(1e-5);
    let mut is_base = vec![false; mesh.triangles.len()];

    if cap_start < mesh.triangles.len() {
        for slot in &mut is_base[cap_start..] {
            *slot = true;
        }
    } else {
        for threshold in [-0.5_f64, -0.15_f64] {
            let mut found = false;
            for (i, slot) in is_base.iter_mut().enumerate() {
                let n = mesh.triangle_cross(i).normalize_or_zero();
                if n.dot(frame.w) >= threshold {
                    continue;
                }
                let [a, b, c] = mesh.triangle(i);
                let centroid = (a + b + c) / 3.0;
                if frame.height(centroid) > z_min + 0.6 * h {
                    continue;
                }
                if bvh
                    .raycast(mesh, centroid - frame.w * eps, -frame.w)
                    .is_none()
                {
                    *slot = true;
                    found = true;
                }
            }
            if found {
                break;
            }
        }
    }

    if !is_base.iter().any(|&b| b) {
        return Err(DesignError::DegenerateRegion);
    }
    Ok(BaseClassification {
        is_base,
        bounds_z: (z_min, z_max),
    })
}

fn collect_base_vertices(mesh: &TriMesh, is_base: &[bool]) -> Vec<usize> {
    let mut seen = vec![false; mesh.positions.len()];
    let mut out = Vec::new();
    for (i, &base) in is_base.iter().enumerate() {
        if !base {
            continue;
        }
        for &v in &mesh.triangles[i] {
            let idx = v as usize;
            if !seen[idx] {
                seen[idx] = true;
                out.push(idx);
            }
        }
    }
    out
}

/// Conformally splits any edge belonging to a base triangle that is longer than `target_edge`.
/// Adjacent non-base triangles sharing a split rim edge are split too so the mesh stays watertight.
fn refine_base_by_length(mesh: &mut TriMesh, is_base: &mut Vec<bool>, target_edge: f64) {
    for _ in 0..6 {
        let mut marked: HashSet<(u32, u32)> = HashSet::new();
        for (i, &base) in is_base.iter().enumerate() {
            if !base {
                continue;
            }
            let t = mesh.triangles[i];
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let edge = if a < b { (a, b) } else { (b, a) };
                if mesh.positions[a as usize].distance(mesh.positions[b as usize]) > target_edge {
                    marked.insert(edge);
                }
            }
        }
        if marked.is_empty() || mesh.positions.len() + marked.len() > MAX_VERTICES {
            break;
        }
        split_marked_edges(mesh, is_base, &marked);
    }
}

/// Conformal 8-case triangle split for a set of undirected edges. Returns the newly added
/// vertex indices in creation order.
fn split_marked_edges(
    mesh: &mut TriMesh,
    is_base: &mut Vec<bool>,
    marked: &HashSet<(u32, u32)>,
) -> Vec<u32> {
    let mut midpoints: HashMap<(u32, u32), u32> = HashMap::with_capacity(marked.len());
    let mut created = Vec::with_capacity(marked.len());
    let mut sorted_edges: Vec<(u32, u32)> = marked.iter().copied().collect();
    sorted_edges.sort_unstable();
    for (a, b) in sorted_edges {
        let mid = (mesh.positions[a as usize] + mesh.positions[b as usize]) * 0.5;
        let idx = mesh.positions.len() as u32;
        mesh.positions.push(mid);
        midpoints.insert((a, b), idx);
        created.push(idx);
    }

    let mut new_tris = Vec::with_capacity(mesh.triangles.len() + marked.len() * 2);
    let mut new_base = Vec::with_capacity(new_tris.capacity());
    let lookup = |a: u32, b: u32| {
        let key = if a < b { (a, b) } else { (b, a) };
        midpoints.get(&key).copied()
    };

    for (i, &t) in mesh.triangles.iter().enumerate() {
        let base = is_base[i];
        let [a, b, c] = t;
        let m = [lookup(a, b), lookup(b, c), lookup(c, a)];
        let mut push = |tri: [u32; 3]| {
            new_tris.push(tri);
            new_base.push(base);
        };
        match m {
            [None, None, None] => push(t),
            [Some(m0), None, None] => {
                push([a, m0, c]);
                push([m0, b, c]);
            }
            [None, Some(m1), None] => {
                push([b, m1, a]);
                push([m1, c, a]);
            }
            [None, None, Some(m2)] => {
                push([c, m2, b]);
                push([m2, a, b]);
            }
            [Some(m0), Some(m1), None] => {
                push([a, m0, m1]);
                push([a, m1, c]);
                push([m0, b, m1]);
            }
            [None, Some(m1), Some(m2)] => {
                push([b, m1, m2]);
                push([b, m2, a]);
                push([m1, c, m2]);
            }
            [Some(m0), None, Some(m2)] => {
                push([c, m2, m0]);
                push([c, m0, b]);
                push([m2, a, m0]);
            }
            [Some(m0), Some(m1), Some(m2)] => {
                push([a, m0, m2]);
                push([m0, b, m1]);
                push([m1, c, m2]);
                push([m0, m1, m2]);
            }
        }
    }
    mesh.triangles = new_tris;
    *is_base = new_base;
    created
}

/// Computes initial gingiva height seeds for every base vertex by downward raycast, propagating
/// from hitting neighbours when an outer vertex extends slightly past a narrow gingiva patch.
fn compute_gingiva_seed_heights(
    mesh: &TriMesh,
    base_verts: &[usize],
    frame: Frame,
    gingiva: &GingivaField,
    ray_top: f64,
) -> Result<Vec<f64>, DesignError> {
    let mut heights = vec![f64::NAN; mesh.positions.len()];
    let hits: Vec<(usize, Option<f64>)> = base_verts
        .par_iter()
        .map(|&v| {
            let xy = frame.project(mesh.positions[v]);
            (v, gingiva.ray_height(frame, xy, ray_top))
        })
        .collect();
    let mut hit_count = 0usize;
    let mut queue = VecDeque::new();
    for (v, h) in hits {
        if let Some(h) = h {
            heights[v] = h;
            hit_count += 1;
            queue.push_back(v);
        }
    }
    if hit_count == 0 {
        return Err(DesignError::NoSurfaceSamples);
    }
    if hit_count < base_verts.len() {
        let adj = mesh.vertex_adjacency();
        let is_base_set: HashSet<usize> = base_verts.iter().copied().collect();
        while let Some(v) = queue.pop_front() {
            let h = heights[v];
            for &nb in adj.neighbors(v as u32) {
                let nb = nb as usize;
                if is_base_set.contains(&nb) && !heights[nb].is_finite() {
                    heights[nb] = h;
                    queue.push_back(nb);
                }
            }
        }
        // Fallback for any disconnected base component without a direct hit.
        for &v in base_verts {
            if !heights[v].is_finite() {
                let p = mesh.positions[v];
                let h = gingiva
                    .bvh
                    .closest_point(&gingiva.mesh, p)
                    .map_or_else(|| frame.height(p), |cp| frame.height(cp.point));
                heights[v] = h;
            }
        }
    }
    Ok(heights)
}

struct HeightSolver<'a> {
    frame: Frame,
    lateral: LateralExtent,
    gingiva: &'a GingivaField,
    occlusal_mesh: &'a TriMesh,
    occlusal_bvh: &'a Bvh,
    params: &'a PonticBaseParams,
    ray_top: f64,
    z_max_pontic: f64,
    min_thick: f64,
}

impl HeightSolver<'_> {
    fn target_distance(&self, xy: DVec2) -> f64 {
        let (nx, ny) = self.lateral.normalize(xy);
        self.params.effective_clearance()
            + pontic_base_profile_relief(self.params.base_type, nx, ny)
    }

    /// Returns `(solved_height, clamped_or_fallback)`.
    fn solve_xy(&self, xy: DVec2, seed_h: f64) -> (f64, bool) {
        let target_d = self.target_distance(xy);
        let (h_target, fallback) = self.solve_signed_distance(xy, seed_h, target_d);
        let ceiling = self
            .occlusal_bvh
            .raycast(
                self.occlusal_mesh,
                self.frame.lift(xy, self.ray_top),
                -self.frame.w,
            )
            .or_else(|| {
                let inset = xy.lerp(self.lateral.center, 0.02);
                self.occlusal_bvh.raycast(
                    self.occlusal_mesh,
                    self.frame.lift(inset, self.ray_top),
                    -self.frame.w,
                )
            })
            .map_or(self.z_max_pontic, |hit| self.frame.height(hit.point));
        let max_h = ceiling - self.min_thick;
        if h_target > max_h + 1e-6 {
            (max_h, true)
        } else {
            (h_target.min(max_h), fallback)
        }
    }

    /// Solves `signed_distance(lift(xy, h)) == target_d` along the occlusal axis. Returns
    /// `(height, used_fallback)`; when the expanding search cannot bracket `target_d`, falls
    /// back to a bounded axial height (`h0 + max(target_d, 0)` upward, or closest bracket sample
    /// downward) rather than letting the vertex rise unboundedly.
    fn solve_signed_distance(&self, xy: DVec2, h0: f64, target_d: f64) -> (f64, bool) {
        let sd = |h: f64| self.gingiva.signed_distance(self.frame.lift(xy, h));
        let s0 = sd(h0);
        if !s0.is_finite() {
            return (h0 + target_d.max(0.0), true);
        }
        if (s0 - target_d).abs() < 1e-5 {
            return (h0, false);
        }
        if s0 < target_d {
            let max_rise = (target_d.max(0.0) * 4.0 + 2.0).min(15.0);
            let mut lo = h0;
            let mut step = (target_d - s0).max(0.05);
            let mut hi = (h0 + step).min(h0 + max_rise);
            let mut s_hi = sd(hi);
            let mut prev_s = s0;
            for _ in 0..16 {
                if !s_hi.is_finite() || s_hi >= target_d || hi >= h0 + max_rise - 1e-9 {
                    break;
                }
                if s_hi <= prev_s + 1e-5 {
                    break;
                }
                prev_s = s_hi;
                lo = hi;
                step *= 2.0;
                hi = (h0 + step).min(h0 + max_rise);
                s_hi = sd(hi);
            }
            if !s_hi.is_finite() || s_hi < target_d {
                return (h0 + target_d.max(0.0), true);
            }
            for _ in 0..28 {
                let mid = 0.5 * (lo + hi);
                if sd(mid) < target_d {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            (0.5 * (lo + hi), false)
        } else {
            let mut hi = h0;
            let mut step = (s0 - target_d).max(0.05);
            let mut lo = h0 - step;
            let mut s_lo = sd(lo);
            let mut best_h = h0;
            let mut best_err = (s0 - target_d).abs();
            for _ in 0..16 {
                let err = (s_lo - target_d).abs();
                if err < best_err {
                    best_err = err;
                    best_h = lo;
                }
                if !s_lo.is_finite() || s_lo <= target_d || h0 - lo > 10.0 {
                    break;
                }
                let prev = s_lo;
                hi = lo;
                step *= 2.0;
                lo = h0 - step;
                s_lo = sd(lo);
                if s_lo > prev + 1e-5 {
                    break;
                }
            }
            if !s_lo.is_finite() || s_lo > target_d {
                return (best_h, true);
            }
            for _ in 0..28 {
                let mid = 0.5 * (lo + hi);
                if sd(mid) > target_d {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            (0.5 * (lo + hi), false)
        }
    }
}

/// Smoothly blends cervical side-wall vertices from the deformed base rim back into the
/// untouched coronal anatomy while preserving strictly monotonic axial ordering (no folds).
fn blend_side_walls(
    mesh: &mut TriMesh,
    is_base: &[bool],
    is_base_vert: &[bool],
    z_orig: &[f64],
    frame: Frame,
    bounds_z: (f64, f64),
    blend_height: f64,
) {
    let mut is_rim = vec![false; mesh.positions.len()];
    for (i, &base) in is_base.iter().enumerate() {
        if base {
            continue;
        }
        for &v in &mesh.triangles[i] {
            if is_base_vert[v as usize] {
                is_rim[v as usize] = true;
            }
        }
    }
    struct RimSample {
        xy: DVec2,
        z_orig: f64,
        dz: f64,
    }
    let rim: Vec<RimSample> = is_rim
        .iter()
        .enumerate()
        .filter(|&(_, &r)| r)
        .map(|(v, _)| {
            let p = mesh.positions[v];
            RimSample {
                xy: frame.project(p),
                z_orig: z_orig[v],
                dz: frame.height(p) - z_orig[v],
            }
        })
        .collect();
    if rim.is_empty() {
        return;
    }

    let h_total = (bounds_z.1 - bounds_z.0).max(0.5);
    let top_lock = bounds_z.1 - 0.1 * h_total;

    let updates: Vec<(usize, f64)> = (0..mesh.positions.len())
        .into_par_iter()
        .filter(|&v| !is_base_vert[v])
        .filter_map(|v| {
            let p = mesh.positions[v];
            let xy = frame.project(p);
            let z0 = z_orig[v];
            // Inverse-distance-weighted blend of the 4 closest rim vertices in (u, v).
            let mut closest = [(f64::INFINITY, 0usize); 4];
            for (idx, r) in rim.iter().enumerate() {
                let d2 = xy.distance_squared(r.xy);
                if d2 < closest[3].0 {
                    closest[3] = (d2, idx);
                    let mut k = 3;
                    while k > 0 && closest[k].0 < closest[k - 1].0 {
                        closest.swap(k, k - 1);
                        k -= 1;
                    }
                }
            }
            let mut w_sum = 0.0;
            let mut z_seam_orig = 0.0;
            let mut dz_seam = 0.0;
            for &(d2, idx) in &closest {
                if !d2.is_finite() {
                    continue;
                }
                let wt = 1.0 / (d2 + 1e-6);
                w_sum += wt;
                z_seam_orig += wt * rim[idx].z_orig;
                dz_seam += wt * rim[idx].dz;
            }
            if w_sum <= 0.0 {
                return None;
            }
            z_seam_orig /= w_sum;
            dz_seam /= w_sum;

            let z_seam_new = z_seam_orig + dz_seam;
            let effective_blend = blend_height.max(if dz_seam > 0.0 { 1.8 * dz_seam } else { 0.0 });
            if effective_blend <= 1e-6 {
                return (z0 < z_seam_new).then_some((v, z_seam_new));
            }
            let z_blend_top = (z_seam_orig + effective_blend)
                .min(top_lock)
                .max(z_seam_new + 0.1);
            if z0 >= z_blend_top {
                return None;
            }
            let z_new = if z0 <= z_seam_orig {
                z0 + dz_seam
            } else if z_blend_top - z_seam_orig > 1.6 * dz_seam.max(0.0) {
                let s = ((z0 - z_seam_orig) / (z_blend_top - z_seam_orig)).clamp(0.0, 1.0);
                z0 + dz_seam * (1.0 - smoothstep(s))
            } else {
                let s =
                    ((z0 - z_seam_orig) / (z_blend_top - z_seam_orig).max(1e-6)).clamp(0.0, 1.0);
                z_seam_new + s * (z_blend_top - z_seam_new)
            };
            ((z_new - z0).abs() > 1e-9).then_some((v, z_new))
        })
        .collect();

    for (v, z_new) in updates {
        let xy = frame.project(mesh.positions[v]);
        mesh.positions[v] = frame.lift(xy, z_new);
    }
}

/// Refines any base triangle whose edge midpoints or centroid deviate from the target distance
/// by more than [`ADAPTIVE_ERROR_MM`] and snaps the newly added vertices onto the target surface.
fn adaptive_refine_base(
    mesh: &mut TriMesh,
    is_base: &mut Vec<bool>,
    clamped_vert: &mut Vec<bool>,
    solver: &HeightSolver<'_>,
) {
    for _ in 0..3 {
        let bad_tris: Vec<usize> = is_base
            .par_iter()
            .enumerate()
            .filter_map(|(i, &base)| {
                if !base {
                    return None;
                }
                let t = mesh.triangles[i];
                if clamped_vert[t[0] as usize]
                    && clamped_vert[t[1] as usize]
                    && clamped_vert[t[2] as usize]
                {
                    return None;
                }
                let [a, b, c] = mesh.triangle(i);
                let samples = [
                    (a + b) * 0.5,
                    (b + c) * 0.5,
                    (c + a) * 0.5,
                    (a + b + c) / 3.0,
                ];
                let bad = samples.iter().any(|&p| {
                    let xy = solver.frame.project(p);
                    let target = solver.target_distance(xy);
                    let actual = solver.gingiva.signed_distance(p);
                    actual.is_finite() && (actual - target).abs() > ADAPTIVE_ERROR_MM
                });
                bad.then_some(i)
            })
            .collect();
        if bad_tris.is_empty() {
            break;
        }
        let mut marked = HashSet::new();
        for i in bad_tris {
            let t = mesh.triangles[i];
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                if clamped_vert[a as usize] && clamped_vert[b as usize] {
                    continue;
                }
                let edge = if a < b { (a, b) } else { (b, a) };
                if mesh.positions[a as usize].distance(mesh.positions[b as usize]) > 0.03 {
                    marked.insert(edge);
                }
            }
        }
        if marked.is_empty() || mesh.positions.len() + marked.len() > MAX_VERTICES {
            break;
        }
        let created = split_marked_edges(mesh, is_base, &marked);
        clamped_vert.resize(mesh.positions.len(), false);
        let snapped: Vec<(u32, f64, bool)> = created
            .par_iter()
            .map(|&idx| {
                let p = mesh.positions[idx as usize];
                let xy = solver.frame.project(p);
                let seed = solver
                    .gingiva
                    .ray_height(solver.frame, xy, solver.ray_top)
                    .unwrap_or_else(|| solver.frame.height(p));
                let (h, clamped) = solver.solve_xy(xy, seed);
                (idx, h, clamped)
            })
            .collect();
        for (idx, h, clamped) in snapped {
            clamped_vert[idx as usize] = clamped;
            let xy = solver.frame.project(mesh.positions[idx as usize]);
            mesh.positions[idx as usize] = solver.frame.lift(xy, h);
        }
    }
}

fn measure_report(
    mesh: &TriMesh,
    is_base: &[bool],
    solver: &HeightSolver<'_>,
    clamped_vertices: usize,
) -> PonticBaseReport {
    let base_indices: Vec<usize> = is_base
        .iter()
        .enumerate()
        .filter_map(|(i, &b)| b.then_some(i))
        .collect();
    let per_tri: Vec<(f64, f64, f64, usize, f64)> = base_indices
        .par_iter()
        .map(|&i| {
            let [a, b, c] = mesh.triangle(i);
            let samples = [
                a,
                b,
                c,
                (a + b) * 0.5,
                (b + c) * 0.5,
                (c + a) * 0.5,
                (a + b + c) / 3.0,
            ];
            let mut min_d = f64::INFINITY;
            let mut max_c = f64::NEG_INFINITY;
            let mut sum_c = 0.0;
            let mut cnt_c = 0usize;
            let mut max_s = 0.0_f64;
            for p in samples {
                let d = solver.gingiva.signed_distance(p);
                if !d.is_finite() {
                    continue;
                }
                min_d = min_d.min(d);
                let (nx, ny) = solver.lateral.normalize(solver.frame.project(p));
                let relief = pontic_base_profile_relief(solver.params.base_type, nx, ny);
                let target = solver.params.effective_clearance() + relief;
                max_s = max_s.max((target - d).max(0.0));
                if relief < 1e-6 {
                    max_c = max_c.max(d);
                    sum_c += d;
                    cnt_c += 1;
                }
            }
            (min_d, max_c, sum_c, cnt_c, max_s)
        })
        .collect();

    let mut min_distance = f64::INFINITY;
    let mut max_contact_distance = f64::NEG_INFINITY;
    let mut sum_contact = 0.0;
    let mut count_contact = 0usize;
    let mut max_shortfall = 0.0_f64;
    for (mn, mx, s, c, ms) in per_tri {
        min_distance = min_distance.min(mn);
        max_contact_distance = max_contact_distance.max(mx);
        sum_contact += s;
        count_contact += c;
        max_shortfall = max_shortfall.max(ms);
    }
    let mean_contact_distance = if count_contact > 0 {
        sum_contact / count_contact as f64
    } else {
        min_distance
    };
    if !max_contact_distance.is_finite() {
        max_contact_distance = min_distance;
    }
    PonticBaseReport {
        min_distance,
        max_contact_distance,
        mean_contact_distance,
        target_clearance: solver.params.effective_clearance(),
        max_shortfall,
        clamped_vertices,
        base_triangles: base_indices.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Lcg;
    use dentcraft_anatomy::{CrownParams as AnatomyParams, crown};
    use dentcraft_case::Fdi;
    use glam::DMat4;

    /// Synthetic edentulous alveolar ridge: curved across buccolingual (Y) and gently
    /// undulating mesiodistally (X), wound CCW seen from +Z.
    fn synthetic_ridge(
        half_x: f64,
        half_y: f64,
        nx: usize,
        ny: usize,
        arch_drop: f64,
        noise_amp: f64,
    ) -> TriMesh {
        let mut rng = Lcg::new(0x5EED_CAFE_1234);
        let mut positions = Vec::with_capacity((nx + 1) * (ny + 1));
        for iy in 0..=ny {
            let fy = iy as f64 / ny as f64 * 2.0 - 1.0;
            let y = fy * half_y;
            for ix in 0..=nx {
                let fx = ix as f64 / nx as f64 * 2.0 - 1.0;
                let x = fx * half_x;
                // Smooth convex ridge crest along y = 0, sloping down facially and lingually,
                // with a gentle saddle undulation along the mesiodistal span.
                let ridge_z = 0.6 - arch_drop * fy * fy + 0.25 * (fx * std::f64::consts::PI).cos();
                let noise = if noise_amp > 0.0 {
                    (rng.unit() * 2.0 - 1.0) * noise_amp
                } else {
                    0.0
                };
                positions.push(DVec3::new(x, y, ridge_z + noise));
            }
        }
        let cols = (nx + 1) as u32;
        let mut triangles = Vec::with_capacity(nx * ny * 2);
        for iy in 0..ny as u32 {
            for ix in 0..nx as u32 {
                let a = iy * cols + ix;
                let b = a + 1;
                let c = a + cols + 1;
                let d = a + cols;
                triangles.push([a, b, c]);
                triangles.push([a, c, d]);
            }
        }
        TriMesh::new(positions, triangles)
    }

    /// The gingiva patch under a pontic covers its footprint plus the pad, keeps only
    /// tissue-facing triangles, and is `None` for degenerate input.
    #[test]
    fn crop_gingiva_patch_keeps_the_ridge_under_the_footprint_and_rejects_degenerate_input() {
        let ridge = synthetic_ridge(15.0, 10.0, 60, 40, 1.2, 0.0);
        let pontic = crown(Fdi::new(15).unwrap(), &AnatomyParams::default()).mesh;
        let patch = crop_gingiva_patch(&ridge, &pontic, DVec3::Z, GINGIVA_LATERAL_PAD_MM).unwrap();
        assert!(patch.triangle_count() > 0 && patch.triangle_count() < ridge.triangle_count());
        let footprint = pontic.bounds().unwrap();
        // Every kept triangle overlaps the padded footprint (plus one ridge cell).
        let cell = 30.0 / 60.0;
        for tri in &patch.triangles {
            let c = tri
                .map(|v| patch.positions[v as usize])
                .iter()
                .sum::<DVec3>()
                / 3.0;
            assert!(
                c.x >= footprint.min.x - GINGIVA_LATERAL_PAD_MM - cell,
                "{c}"
            );
            assert!(
                c.x <= footprint.max.x + GINGIVA_LATERAL_PAD_MM + cell,
                "{c}"
            );
        }

        // A vertical wall is not tissue; empty meshes and a zero axis give no patch.
        let wall = TriMesh::new(
            vec![
                DVec3::new(-5.0, 0.0, -5.0),
                DVec3::new(5.0, 0.0, -5.0),
                DVec3::new(5.0, 0.0, 5.0),
            ],
            vec![[0, 1, 2]],
        );
        assert!(crop_gingiva_patch(&wall, &pontic, DVec3::Z, 0.4).is_none());
        assert!(crop_gingiva_patch(&TriMesh::default(), &pontic, DVec3::Z, 0.4).is_none());
        assert!(crop_gingiva_patch(&ridge, &TriMesh::default(), DVec3::Z, 0.4).is_none());
        assert!(crop_gingiva_patch(&ridge, &pontic, DVec3::ZERO, 0.4).is_none());
    }

    /// The template sits on the ridge crest midway between two neighbours with +X along their
    /// span (reversed in the lower arch), 8 mm away from a single neighbour, and degenerate input
    /// (empty jaw or template, zero axis, coincident neighbours) gives finite placements.
    #[test]
    fn place_pontic_template_seats_between_neighbours_and_handles_degenerate_input() {
        let ridge = synthetic_ridge(15.0, 10.0, 60, 40, 1.2, 0.0);
        let unit = TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::Y], vec![[0, 1, 2]]);
        let neighbours = [
            (10, DVec3::new(-8.0, 0.0, 5.0)),
            (12, DVec3::new(8.0, 0.0, 5.0)),
        ];
        let gap = |lower_arch: bool, neighbours| PonticGap {
            arch_index: 11,
            lower_arch,
            neighbours,
            frame_x_hint: None,
        };
        let close = |a: DVec3, b: DVec3| (a - b).length() < 1e-9;

        // Upper arch: origin on the crest under the midpoint (z = 0.6 + 0.25), +X along the span.
        let (placed, facial) =
            place_pontic_template(&unit, &ridge, DVec3::Z, &gap(false, &neighbours), |p| p);
        let origin = placed.positions[0];
        assert!(close(origin, DVec3::new(0.0, 0.0, 0.85)), "{origin}");
        assert!(close(placed.positions[1] - origin, DVec3::X));
        assert!(close(facial, DVec3::Y) && close(placed.positions[2] - origin, DVec3::Y));
        // Lower arch: the same span maps to template -X; the axis is normalized.
        let (placed, facial) = place_pontic_template(
            &unit,
            &ridge,
            DVec3::Z * 3.0,
            &gap(true, &neighbours),
            |p| p,
        );
        assert!(close(placed.positions[1] - placed.positions[0], -DVec3::X));
        assert!(close(facial, -DVec3::Y));
        // `adjust` moves the automatic placement.
        let (placed, _) =
            place_pontic_template(&unit, &ridge, DVec3::Z, &gap(false, &neighbours), |p| {
                CrownPlacement {
                    origin: p.origin + DVec3::Z,
                    ..p
                }
            });
        assert!(close(placed.positions[0], DVec3::new(0.0, 0.0, 1.85)));

        // One neighbour at a higher arch index: the pontic sits 8 mm towards lower indices.
        let single = [(12, DVec3::new(8.0, 0.0, 5.0))];
        let (placed, _) =
            place_pontic_template(&unit, &ridge, DVec3::Z, &gap(false, &single), |p| p);
        assert!(
            (placed.positions[0].x - 0.0).abs() < 1e-9,
            "{}",
            placed.positions[0]
        );
        let below = [(10, DVec3::new(-8.0, 0.0, 5.0))];
        let (placed, _) =
            place_pontic_template(&unit, &ridge, DVec3::Z, &gap(false, &below), |p| p);
        assert!(
            (placed.positions[0].x - 0.0).abs() < 1e-9,
            "{}",
            placed.positions[0]
        );

        // Degenerate input.
        let coincident = [
            (10, DVec3::new(1.0, 2.0, 5.0)),
            (12, DVec3::new(1.0, 2.0, 5.0)),
        ];
        let none: &[(u8, DVec3)] = &[];
        let cases = [
            (&TriMesh::default(), DVec3::Z, none),
            (&ridge, DVec3::ZERO, &neighbours[..]),
            (&ridge, DVec3::Z, &coincident[..]),
            (&ridge, DVec3::new(f64::NAN, 0.0, 1.0), none),
        ];
        for (jaw, axis, neighbours) in cases {
            let (placed, facial) =
                place_pontic_template(&unit, jaw, axis, &gap(false, neighbours), |p| p);
            assert_eq!(placed.positions.len(), 3);
            assert!(placed.positions.iter().all(|p| p.is_finite()), "{axis}");
            assert!((facial.length() - 1.0).abs() < 1e-9, "{axis}: {facial}");
        }
        // No jaw and no neighbours: the template stays at the origin.
        let (placed, _) = place_pontic_template(
            &unit,
            &TriMesh::default(),
            DVec3::Z,
            &gap(false, &[]),
            |p| p,
        );
        assert!(close(placed.positions[0], DVec3::ZERO));
        let (empty, _) = place_pontic_template(
            &TriMesh::default(),
            &ridge,
            DVec3::Z,
            &gap(false, &[]),
            |p| p,
        );
        assert!(empty.positions.is_empty());
    }

    /// Closed rectangular pontic block `[−hx, hx] × [−hy, hy] × [z_lo, z_hi]`, outward CCW.
    fn closed_block(hx: f64, hy: f64, z_lo: f64, z_hi: f64) -> TriMesh {
        let positions = vec![
            DVec3::new(-hx, -hy, z_lo),
            DVec3::new(hx, -hy, z_lo),
            DVec3::new(hx, hy, z_lo),
            DVec3::new(-hx, hy, z_lo),
            DVec3::new(-hx, -hy, z_hi),
            DVec3::new(hx, -hy, z_hi),
            DVec3::new(hx, hy, z_hi),
            DVec3::new(-hx, hy, z_hi),
        ];
        let triangles = vec![
            // Bottom (-Z)
            [0, 3, 2],
            [0, 2, 1],
            // Top (+Z)
            [4, 5, 6],
            [4, 6, 7],
            // -Y
            [0, 1, 5],
            [0, 5, 4],
            // +Y
            [2, 3, 7],
            [2, 7, 6],
            // -X
            [0, 4, 7],
            [0, 7, 3],
            // +X
            [1, 2, 6],
            [1, 6, 5],
        ];
        TriMesh::new(positions, triangles)
    }

    /// Measures true 3D signed distance to `gingiva` for every vertex, edge midpoint and centroid
    /// of every downward-facing triangle on the adapted pontic, comparing against the expected
    /// profile distance.
    fn assert_base_matches_profile(
        gingiva: &TriMesh,
        result: &PonticBase,
        params: &PonticBaseParams,
        tol: f64,
    ) {
        assert!(result.mesh.is_closed(), "pontic mesh must remain closed");
        assert!(
            result.mesh.is_consistently_oriented(),
            "pontic mesh must remain consistently oriented"
        );
        assert_eq!(result.mesh.non_manifold_edge_count(), 0);

        let w = params.occlusal.normalize();
        let field = GingivaField::new(gingiva, w).unwrap();
        let facial = params.facial.map(|f| (f - w * f.dot(w)).normalize());
        let frame = build_frame(&result.mesh, w, facial);
        let lateral = LateralExtent::from_mesh(&result.mesh, frame);

        let mut max_err = 0.0_f64;
        let mut checked = 0usize;
        for &tri_idx in &result.base_triangles {
            let [a, b, c] = result.mesh.triangle(tri_idx as usize);
            let centroid = (a + b + c) / 3.0;
            for p in [
                a,
                b,
                c,
                (a + b) * 0.5,
                (b + c) * 0.5,
                (c + a) * 0.5,
                centroid,
            ] {
                let actual = field.signed_distance(p);
                let (nx, ny) = lateral.normalize(frame.project(p));
                let expected = params.effective_clearance()
                    + pontic_base_profile_relief(params.base_type, nx, ny);
                let err = (actual - expected).abs();
                max_err = max_err.max(err);
                checked += 1;
            }
        }
        assert!(checked > 20, "expected base samples, got {checked}");
        assert!(
            max_err <= tol,
            "base max 3D distance error {max_err:.5} mm exceeded {tol:.5} mm for {:?}",
            params.base_type
        );
        if params.base_type == PonticBaseType::Sanitary {
            // Every vertex of the entire sanitary pontic must clear the gingiva by the gap.
            let min_all = result
                .mesh
                .positions
                .iter()
                .map(|&p| field.signed_distance(p))
                .fold(f64::INFINITY, f64::min);
            assert!(
                min_all >= params.effective_clearance() - tol,
                "sanitary pontic vertex dipped to {min_all:.4} mm < {:.4} mm",
                params.effective_clearance()
            );
        }
    }

    #[test]
    fn ovate_and_modified_ridge_lap_follow_curved_ridge_across_clearance_range() {
        let ridge = synthetic_ridge(10.0, 8.0, 48, 40, 1.5, 0.0);
        // Pontic hovering above the ridge as well as overlapping it.
        let pontic = closed_block(3.5, 3.0, 1.5, 9.0);
        for base_type in [PonticBaseType::Ovate, PonticBaseType::ModifiedRidgeLap] {
            for clearance in [-0.3, -0.15, 0.0, 0.25, 0.5] {
                let params = PonticBaseParams {
                    base_type,
                    clearance,
                    occlusal: DVec3::Z,
                    facial: Some(DVec3::Y),
                    ..PonticBaseParams::default()
                };
                let built = pontic_base(&ridge, &pontic, &params).unwrap();
                assert_base_matches_profile(&ridge, &built, &params, 0.05);
                assert!(
                    (built.report.min_distance - clearance).abs() <= 0.05,
                    "{base_type:?} clearance {clearance}: min_distance {}",
                    built.report.min_distance
                );
                assert!(
                    (built.report.mean_contact_distance - clearance).abs() <= 0.05,
                    "{base_type:?} clearance {clearance}: mean_contact {}",
                    built.report.mean_contact_distance
                );
                // Top face at z = 9.0 must stay untouched.
                let top_z = built
                    .mesh
                    .positions
                    .iter()
                    .map(|p| p.z)
                    .fold(f64::NEG_INFINITY, f64::max);
                assert!((top_z - 9.0).abs() < 1e-12, "top moved to {top_z}");
            }
        }
    }

    #[test]
    fn modified_ridge_lap_contacts_facial_side_and_relieves_lingual_side() {
        let ridge = synthetic_ridge(10.0, 8.0, 48, 40, 1.2, 0.0);
        let pontic = closed_block(3.5, 3.0, 0.2, 8.5);
        let params = PonticBaseParams {
            base_type: PonticBaseType::ModifiedRidgeLap,
            clearance: 0.0,
            occlusal: DVec3::Z,
            facial: Some(DVec3::Y),
            ..PonticBaseParams::default()
        };
        let built = pontic_base(&ridge, &pontic, &params).unwrap();
        let field = GingivaField::new(&ridge, DVec3::Z).unwrap();

        let (mut facial_max, mut lingual_max) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for i in 0..built.mesh.triangles.len() {
            if built.mesh.triangle_cross(i).normalize_or_zero().z >= -0.5 {
                continue;
            }
            let [a, b, c] = built.mesh.triangle(i);
            let p = (a + b + c) / 3.0;
            let d = field.signed_distance(p);
            if p.y >= 0.5 {
                facial_max = facial_max.max(d);
            } else if p.y <= -2.0 {
                lingual_max = lingual_max.max(d);
            }
        }
        assert!(
            facial_max.abs() <= 0.05,
            "facial contact error too high: {facial_max}"
        );
        assert!(
            lingual_max >= 0.4,
            "lingual side must be relieved for flossing, got {lingual_max}"
        );
    }

    #[test]
    fn ovate_base_is_convex_with_apical_contact_and_perimeter_lift() {
        let ridge = synthetic_ridge(10.0, 8.0, 48, 40, 1.0, 0.0);
        let pontic = closed_block(3.5, 3.0, 0.0, 8.5);
        let params = PonticBaseParams {
            base_type: PonticBaseType::Ovate,
            clearance: -0.1,
            occlusal: DVec3::Z,
            facial: Some(DVec3::Y),
            ..PonticBaseParams::default()
        };
        let built = pontic_base(&ridge, &pontic, &params).unwrap();
        let field = GingivaField::new(&ridge, DVec3::Z).unwrap();

        let mut center_dists = Vec::new();
        let mut rim_dists = Vec::new();
        for i in 0..built.mesh.triangles.len() {
            if built.mesh.triangle_cross(i).normalize_or_zero().z >= -0.5 {
                continue;
            }
            let [a, b, c] = built.mesh.triangle(i);
            let p = (a + b + c) / 3.0;
            let r = ((p.x / 3.5).powi(2) + (p.y / 3.0).powi(2)).sqrt();
            let d = field.signed_distance(p);
            if r <= 0.4 {
                center_dists.push(d);
            } else if r >= 0.85 {
                rim_dists.push(d);
            }
        }
        assert!(!center_dists.is_empty() && !rim_dists.is_empty());
        let mean = |xs: &[f64]| xs.iter().sum::<f64>() / xs.len() as f64;
        assert!(
            (mean(&center_dists) - (-0.1)).abs() <= 0.05,
            "center mean {}",
            mean(&center_dists)
        );
        assert!(
            mean(&rim_dists) > mean(&center_dists) + 0.25,
            "ovate perimeter {} must curve occlusally above apex {}",
            mean(&rim_dists),
            mean(&center_dists)
        );
    }

    #[test]
    fn sanitary_pontic_leaves_requested_hygienic_gap() {
        let ridge = synthetic_ridge(10.0, 8.0, 48, 40, 1.5, 0.0);
        // Test starting submerged into the ridge AND starting well above it.
        for z_lo in [-0.5, 3.5] {
            let pontic = closed_block(3.5, 3.0, z_lo, 9.5);
            for (sanitary_gap, clearance) in [(2.0, 0.0), (2.0, 0.3), (2.5, 0.0)] {
                let params = PonticBaseParams {
                    base_type: PonticBaseType::Sanitary,
                    clearance,
                    sanitary_gap,
                    occlusal: DVec3::Z,
                    facial: Some(DVec3::Y),
                    ..PonticBaseParams::default()
                };
                let built = pontic_base(&ridge, &pontic, &params).unwrap();
                let expected_gap = sanitary_gap + clearance;
                assert_base_matches_profile(&ridge, &built, &params, 0.05);
                assert!(
                    built.report.min_distance >= expected_gap - 0.05,
                    "sanitary gap violated: min {} < target {}",
                    built.report.min_distance,
                    expected_gap
                );
                assert!(
                    (built.report.mean_contact_distance - expected_gap).abs() <= 0.05,
                    "sanitary underside {} vs target {}",
                    built.report.mean_contact_distance,
                    expected_gap
                );
            }
        }
    }

    #[test]
    fn steep_walls_non_grid_aligned_orientation_and_scan_noise_stay_accurate() {
        // Steep ridge (arch_drop = 4.5 over half_y = 6 -> slope up to ~55 degrees) + scan noise.
        let mut ridge = synthetic_ridge(10.0, 6.0, 56, 48, 4.5, 0.025);
        let mut pontic = closed_block(3.2, 2.8, 0.5, 9.5);
        let mut rng = Lcg::new(0x1234_ABCD_9876);
        let rot = rng.rotation();
        let shift = DVec3::new(17.3, -9.4, 22.1);
        let xform = DMat4::from_rotation_translation(rot, shift);
        ridge.transform(&xform);
        pontic.transform(&xform);

        let occlusal = rot * DVec3::Z;
        let facial = rot * DVec3::Y;

        for (base_type, clearance) in [
            (PonticBaseType::ModifiedRidgeLap, 0.0),
            (PonticBaseType::Ovate, -0.2),
            (PonticBaseType::ModifiedRidgeLap, 0.4),
            (PonticBaseType::Sanitary, 0.0),
        ] {
            let params = PonticBaseParams {
                base_type,
                clearance,
                occlusal,
                facial: Some(facial),
                ..PonticBaseParams::default()
            };
            let built = pontic_base(&ridge, &pontic, &params).unwrap();
            assert_base_matches_profile(&ridge, &built, &params, 0.05);
        }
    }

    #[test]
    fn open_crown_template_closes_watertightly_and_follows_ridge() {
        let ridge = synthetic_ridge(12.0, 10.0, 48, 40, 1.5, 0.0);
        let template = crown(Fdi::new(15).unwrap(), &AnatomyParams::default());
        assert!(!template.mesh.is_closed(), "CrownTemplate starts open");
        let mut pontic = template.mesh.clone();
        // Lift the tooth so its cervical line hovers slightly above the ridge crest.
        for p in &mut pontic.positions {
            p.z += 1.2;
        }
        let max_z_before = pontic
            .positions
            .iter()
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);

        for (base_type, clearance) in [
            (PonticBaseType::Ovate, 0.0),
            (PonticBaseType::ModifiedRidgeLap, -0.15),
            (PonticBaseType::Sanitary, 0.0),
        ] {
            let params = PonticBaseParams {
                base_type,
                clearance,
                occlusal: DVec3::Z,
                facial: Some(DVec3::Y),
                ..PonticBaseParams::default()
            };
            let built = pontic_base(&ridge, &pontic, &params).unwrap();
            assert_base_matches_profile(&ridge, &built, &params, 0.05);
            let max_z_after = built
                .mesh
                .positions
                .iter()
                .map(|p| p.z)
                .fold(f64::NEG_INFINITY, f64::max);
            assert!(
                (max_z_after - max_z_before).abs() < 1e-12,
                "occlusal cusp moved: {max_z_before} -> {max_z_after}"
            );
        }
    }

    #[test]
    fn degenerate_and_invalid_inputs_are_handled_or_rejected() {
        let ridge = synthetic_ridge(10.0, 8.0, 20, 20, 1.0, 0.0);
        let pontic = closed_block(3.0, 3.0, 1.0, 8.0);
        let params = PonticBaseParams::default();

        // Empty meshes.
        assert_eq!(
            pontic_base(&TriMesh::default(), &pontic, &params).unwrap_err(),
            DesignError::EmptyRegion
        );
        assert_eq!(
            pontic_base(&ridge, &TriMesh::default(), &params).unwrap_err(),
            DesignError::EmptyRegion
        );

        // Non-finite vertex and bad index.
        let mut bad_nan = pontic.clone();
        bad_nan.positions[0].x = f64::NAN;
        assert_eq!(
            pontic_base(&ridge, &bad_nan, &params).unwrap_err(),
            DesignError::InvalidMesh
        );
        let mut bad_idx = ridge.clone();
        bad_idx.triangles[0][1] = 999_999;
        assert_eq!(
            pontic_base(&bad_idx, &pontic, &params).unwrap_err(),
            DesignError::InvalidMesh
        );

        // All zero-area triangles.
        let zero_area = TriMesh::new(vec![DVec3::ZERO, DVec3::X, DVec3::X * 2.0], vec![[0, 1, 2]]);
        assert_eq!(
            pontic_base(&zero_area, &pontic, &params).unwrap_err(),
            DesignError::DegenerateRegion
        );
        assert_eq!(
            pontic_base(&ridge, &zero_area, &params).unwrap_err(),
            DesignError::DegenerateRegion
        );

        // Invalid parameters.
        for bad_clearance in [-0.31, 0.51, f64::NAN, f64::INFINITY] {
            let p = PonticBaseParams {
                clearance: bad_clearance,
                ..params
            };
            assert!(matches!(
                pontic_base(&ridge, &pontic, &p),
                Err(DesignError::InvalidParameter(_))
            ));
        }
        assert_eq!(
            pontic_base(
                &ridge,
                &pontic,
                &PonticBaseParams {
                    occlusal: DVec3::ZERO,
                    ..params
                }
            )
            .unwrap_err(),
            DesignError::InvalidAxis
        );
        assert!(matches!(
            pontic_base(
                &ridge,
                &pontic,
                &PonticBaseParams {
                    facial: Some(DVec3::Z),
                    ..params
                }
            ),
            Err(DesignError::InvalidParameter(_))
        ));

        // Disjoint gingiva patch (nowhere under the pontic).
        let mut far_ridge = ridge.clone();
        for p in &mut far_ridge.positions {
            p.x += 100.0;
        }
        assert_eq!(
            pontic_base(&far_ridge, &pontic, &params).unwrap_err(),
            DesignError::NoSurfaceSamples
        );

        // Duplicate-vertex triangle soup + extra zero-area triangle still succeeds and closes.
        let mut soup = TriMesh::default();
        for i in 0..pontic.triangle_count() {
            let base = soup.positions.len() as u32;
            soup.positions.extend_from_slice(&pontic.triangle(i));
            soup.triangles.push([base, base + 1, base + 2]);
        }
        // Append a degenerate collinear triangle.
        let deg_base = soup.positions.len() as u32;
        soup.positions
            .extend_from_slice(&[DVec3::ZERO, DVec3::X, DVec3::X * 2.0]);
        soup.triangles.push([deg_base, deg_base + 1, deg_base + 2]);

        let built = pontic_base(&ridge, &soup, &params).unwrap();
        assert_base_matches_profile(&ridge, &built, &params, 0.05);
    }

    #[test]
    fn steep_neighbouring_wall_does_not_pull_base_into_a_fin() {
        let ridge = synthetic_ridge(10.0, 8.0, 48, 40, 1.5, 0.0);
        let pontic = closed_block(3.5, 3.0, 1.5, 9.0);

        // Case 1: separate tall (7 mm) and short (3 mm) abutment blocks 0.5 mm from the pontic.
        let mut ridge_with_abutments = ridge.clone();
        let mut tall_abutment = closed_block(2.5, 3.5, -1.0, 7.5);
        for p in &mut tall_abutment.positions {
            p.x += 6.5; // -X wall sits at x = 4.0 (0.5 mm from pontic +X wall at 3.5)
        }
        ridge_with_abutments.merge(&tall_abutment);
        let mut short_abutment = closed_block(2.5, 3.5, -1.0, 3.5);
        for p in &mut short_abutment.positions {
            p.x -= 6.5; // +X wall sits at x = -4.0 (0.5 mm from pontic -X wall at -3.5)
        }
        ridge_with_abutments.merge(&short_abutment);

        // Case 2: continuous jaw mesh where the ridge itself steps steeply up 7 mm at x = 4.0.
        let mut continuous_wall = synthetic_ridge(10.0, 8.0, 80, 40, 1.5, 0.0);
        for p in &mut continuous_wall.positions {
            if p.x > 4.01 {
                p.z += 7.0;
            }
        }

        for (label, gingiva) in [
            ("abutment blocks", &ridge_with_abutments),
            ("continuous steep wall", &continuous_wall),
        ] {
            for (base_type, clearance, max_expected_z) in [
                (PonticBaseType::Sanitary, 0.0, 3.6),
                (PonticBaseType::ModifiedRidgeLap, 0.5, 2.6),
            ] {
                let params = PonticBaseParams {
                    base_type,
                    clearance,
                    occlusal: DVec3::Z,
                    facial: Some(DVec3::Y),
                    ..PonticBaseParams::default()
                };
                let built = pontic_base(gingiva, &pontic, &params).unwrap();
                assert_base_matches_profile(&ridge, &built, &params, 0.05);
                let max_base_z = built
                    .base_triangles
                    .iter()
                    .flat_map(|&ti| built.mesh.triangle(ti as usize))
                    .map(|p| p.z)
                    .fold(f64::NEG_INFINITY, f64::max);
                assert!(
                    max_base_z <= max_expected_z,
                    "{label} {base_type:?} formed a fin: max_base_z = {max_base_z:.3} > {max_expected_z}"
                );
                assert!(
                    built.report.base_triangles < 6_000,
                    "{label} {base_type:?} exploded to {} base triangles",
                    built.report.base_triangles
                );
                assert!(
                    built.report.max_shortfall <= 0.05,
                    "{label} {base_type:?} unexpected shortfall {:.4}",
                    built.report.max_shortfall
                );
                assert_eq!(built.report.clamped_vertices, 0, "{label} {base_type:?}");
            }
        }
    }

    #[test]
    fn solver_fallback_is_bounded_and_shortfall_is_reported() {
        // Direct solver test: a vertical wall 0.5 mm away keeps signed distance <= 0.5 mm at
        // every height, so target_d = 2.0 cannot be reached; the fallback must stay at h0 + target.
        let floor_and_wall = TriMesh::new(
            vec![
                DVec3::new(-5.0, -5.0, 0.0),
                DVec3::new(4.0, -5.0, 0.0),
                DVec3::new(4.0, 5.0, 0.0),
                DVec3::new(-5.0, 5.0, 0.0),
                DVec3::new(4.0, -5.0, 20.0),
                DVec3::new(4.0, 5.0, 20.0),
            ],
            vec![
                [0, 1, 2],
                [0, 2, 3], // floor (+Z)
                [1, 4, 5],
                [1, 5, 2], // vertical wall (-X, facing x = 3.5)
            ],
        );
        let field = GingivaField::from_clean_tissue(floor_and_wall, DVec3::Z);
        let pontic = closed_block(3.5, 3.0, 1.5, 9.0);
        let frame = Frame {
            origin: DVec3::ZERO,
            u: DVec3::X,
            v: DVec3::Y,
            w: DVec3::Z,
        };
        let lateral = LateralExtent::from_mesh(&pontic, frame);
        let occlusal_bvh = Bvh::build(&pontic);
        let params = PonticBaseParams {
            base_type: PonticBaseType::Sanitary,
            clearance: 0.0,
            occlusal: DVec3::Z,
            facial: Some(DVec3::Y),
            ..PonticBaseParams::default()
        };
        let solver = HeightSolver {
            frame,
            lateral,
            gingiva: &field,
            occlusal_mesh: &pontic,
            occlusal_bvh: &occlusal_bvh,
            params: &params,
            ray_top: 25.0,
            z_max_pontic: 9.0,
            min_thick: 0.5,
        };
        let (h, fallback) = solver.solve_signed_distance(DVec2::new(3.5, 0.0), 0.0, 2.0);
        assert!(fallback, "unreachable target must report fallback");
        assert!(
            (h - 2.0).abs() < 1e-9,
            "fallback must be bounded at seed + target (2.0), got {h}"
        );

        // End-to-end test: a short pontic cannot leave a 2.0 mm sanitary gap without hitting the
        // occlusal ceiling clamp; the report must disclose the shortfall without exploding triangles.
        let ridge = synthetic_ridge(10.0, 8.0, 32, 24, 1.0, 0.0);
        let short_pontic = closed_block(3.5, 3.0, 1.0, 2.5);
        let built = pontic_base(&ridge, &short_pontic, &params).unwrap();
        assert!(built.mesh.is_closed());
        assert!(built.mesh.is_consistently_oriented());
        assert!(
            built.report.clamped_vertices > 0,
            "expected clamped vertices on short pontic"
        );
        assert!(
            built.report.max_shortfall > 0.5,
            "expected > 0.5 mm shortfall on short pontic, got {:.4}",
            built.report.max_shortfall
        );
        assert!(
            built.report.base_triangles < 6_000,
            "shortfall must not cause triangle explosion: {}",
            built.report.base_triangles
        );
    }
}
