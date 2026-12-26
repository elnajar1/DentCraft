//! The Occlusion & contacts step: the tooth's crown adapted to its mesial and distal neighbours
//! and to the antagonist, coloured by its distance to them.
//!
//! The neighbours come from the tooth's own jaw scan: the triangles that belong to another tooth
//! beside the crown — near the crown, away from the preparation, above the gum and model base
//! under it, outside the margin polygon grown by [`MARGIN_GROW_MM`] and within a mesial (or
//! distal) band of the crown ([`neighbours`]). A side with no such triangle reports "no
//! neighbour" instead of failing. The antagonist is the opposing
//! jaw's scan, when one is loaded. The contact targets are an undoable part of the tooth's design
//! ([`ContactDesign`]); "Adapt" (run once automatically for each new crown from the Anatomy step)
//! deforms a copy of the Anatomy step's crown on a worker. The adapted crown is kept with what it
//! was made from: the Anatomy crown, the contact targets and the two scans. While all of them
//! still match, it replaces the Anatomy crown in this step and in the export
//! ([`ContactsStep::adapted`]); otherwise the Anatomy crown is used as is.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_case::{
    Arch, Case, ContactAdaptMode, ContactDesign, ContactDisc, Design, ExclusionBrushDab, Fdi,
    ScanRole,
};
use dentcraft_design::{
    AdaptMode, AdaptParams, Crown, CrownParams as BuildParams, CuttingDisc, DesignError,
    ExclusionSphere, InnerSurface, adapt_to_neighbours_with_exclusions, exclusion_mask,
    signed_distance_map, trim_with_disc,
};
use dentcraft_mesh::{Aabb, Bvh, TriMesh};
use dentcraft_render::{DrawItem, MeshData, MeshId, Overlay, colormap};
use eframe::egui;
use glam::DVec3;

use crate::axis_step::axis_from_ray;
use crate::history::{EditGroup, History};
use crate::inner_step::{Prep, describe};
use crate::objects::SceneObject;
use crate::orient_step::arrow_points;
use crate::theme::Palette;
use crate::tools::{Pointer, Tool, WorldLabel, rgb};

/// Interactive tool mode inside the Occlusion & contacts step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContactsSubTool {
    /// Inspect the distance map and orbit freely.
    #[default]
    Inspect,
    /// Paint or erase protected regions that contact adaptation must not change (`G6c`).
    ExcludeBrush,
    /// Place, drag and apply an interproximal cutting disc plane (`G6d`).
    CuttingDisc,
}

/// What the last adaptation of a crown to its neighbours and antagonist reached, in mm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactReport {
    pub mesial: Option<f64>,
    pub distal: Option<f64>,
    pub occlusal: Option<f64>,
    /// Minimum clearance behind the interproximal cutting disc plane, when applied.
    pub disc_clearance: Option<f64>,
    /// Area of the moved outer surface, mm².
    pub moved_area: f64,
    pub thickness_ok: bool,
}

/// [`ContactReport`] as one line for logs: each distance in mm, or which side had nothing to
/// adapt to.
pub fn report_line(report: &ContactReport) -> String {
    let mm =
        |v: Option<f64>, none: &str| v.map_or_else(|| none.to_owned(), |v| format!("{v:.3} mm"));
    let mut line = format!(
        "mesial contact {}, distal contact {}, occlusal {}",
        mm(report.mesial, "none (no neighbour)"),
        mm(report.distal, "none (no neighbour)"),
        mm(report.occlusal, "none (no antagonist)")
    );
    if let Some(disc) = report.disc_clearance {
        line.push_str(&format!(", disc clearance {disc:.3} mm"));
    }
    line
}

/// What the step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ContactsCard {
    pub reference: MapReference,
    pub map_available: Option<bool>,
    pub tooth: Fdi,
    /// The Anatomy step has a current crown for the tooth.
    pub has_crown: bool,
    /// Adaptation mode: shape-preserving or plain cut (`G6a`).
    pub mode: ContactAdaptMode,
    /// Values in [`ContactParam::ALL`] order, in millimetres.
    pub values: [f64; 2],
    /// Active interactive sub-tool in the viewport.
    pub sub_tool: ContactsSubTool,
    /// Exclude brush radius in mm (`G6c`).
    pub brush_radius: f64,
    /// Whether the exclude brush currently erases instead of painting.
    pub brush_erase: bool,
    /// Number of painted exclusion dabs stored for this tooth.
    pub exclusion_count: usize,
    /// Active interproximal cutting disc, when placed (`G6d`).
    pub disc: Option<ContactDisc>,
    /// The report of the current adapted crown.
    pub report: Option<ContactReport>,
    /// The tooth was adapted, but its crown, targets, exclusions, disc or scans changed since.
    pub outdated: bool,
    /// An opposing-jaw scan is loaded.
    pub antagonist: bool,
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    /// Recoverable fallback note when adaptation would fold the crown.
    pub note: Option<String>,
    pub error: Option<String>,
}

/// Name of the contacts tool.
pub const CONTACTS: &str = "Contacts";
/// Exclude brush radius bounds and default, in mm (`G6c`).
pub const BRUSH_MIN_RADIUS_MM: f64 = 0.5;
pub const BRUSH_MAX_RADIUS_MM: f64 = 4.0;
pub const BRUSH_DEFAULT_RADIUS_MM: f64 = 1.5;
/// Interproximal cutting disc radius bounds and default, in mm (`G6d`).
pub const DISC_MIN_RADIUS_MM: f64 = 2.0;
pub const DISC_MAX_RADIUS_MM: f64 = 12.0;
pub const DISC_DEFAULT_RADIUS_MM: f64 = 5.5;
/// Interproximal cutting disc gap bounds and default, in mm (`G6d`).
pub const DISC_MIN_GAP_MM: f64 = 0.0;
pub const DISC_MAX_GAP_MM: f64 = 0.5;
pub const DISC_DEFAULT_GAP_MM: f64 = 0.05;
/// Length of the disc's normal tilt handle arrow, in mm.
const DISC_ARROW_MM: f64 = 4.5;
/// Emerald protection tint for painted exclusion regions, distinct from the red/white/blue map.
pub const EXCLUSION_TINT: [f32; 3] = [0.20, 0.76, 0.46];
/// Scan within this distance (mm) of the preparation is not a neighbour.
pub const EXCLUDE_MM: f64 = 1.5;
/// Scan farther than this (mm) outside the crown's bounds is ignored.
pub const KEEP_MM: f64 = 6.0;
/// The margin polygon, projected onto the occlusal plane, is grown by this much (mm) when
/// excluding what belongs to the prepared tooth itself: its root or stump wall below the
/// margin and the gum cuff under the crown, which all sit inside the crown's footprint.
/// Tuned on the synthetic case `scratch/case/prep-neighbours.dentcraft`: 0.8 mm takes in a
/// root that flares outward by 3° below the margin while staying clear of a neighbour tooth
/// whose facing wall is 0.3 mm from the crown.
pub const MARGIN_GROW_MM: f64 = 0.8;
/// A neighbour triangle is at least this high, in mm along the tooth's insertion axis above
/// the margin's lowest point minus this much: anything lower is deep gum or the model's base
/// plate under the crown, not another tooth. The 1 mm slack keeps a neighbour whose own
/// gumline dips slightly below the prepared tooth's margin.
pub const BELOW_MARGIN_MM: f64 = 1.0;
/// A neighbour stands beside the crown: along the mesial (or distal) direction it reaches
/// from this far behind the crown's own extreme, in mm. The 1.5 mm slack covers the crown
/// being slightly smaller than the space, and the 0.28 mm an adaptation moves it.
pub const BEHIND_EXTREME_MM: f64 = 1.5;
/// A neighbour reaches at most this far (mm) beyond the crown's mesial (or distal) extreme:
/// a facing wall 0.3 mm away sits at +0.3, and 4 mm still takes in the neighbour's whole
/// facing surface without reaching past it to the tooth after next.
pub const BEYOND_EXTREME_MM: f64 = 4.0;
/// A neighbour also has to sit within the crown's buccolingual extent: at most the crown's
/// half-depth plus this slack (mm), so buccal or lingual walls of the scan that merely pass
/// beside the crown are not mistaken for a proximal neighbour.
pub const BESIDE_CROWN_MM: f64 = 1.0;
/// Range of the distance colour map, in mm: penetration red, contact white, gap blue.
pub const MAP_MIN_MM: f64 = -0.1;
pub const MAP_MAX_MM: f64 = 0.3;
/// Shown when the adaptation stopped at the material's minimum thickness.
pub const THIN_WARNING: &str = "Occlusion needs a thinner crown than the material allows \u{2014} reduce the antagonist contact or adjust the prep";
/// Shown when there is no opposing-jaw scan.
pub const NO_ANTAGONIST: &str = "No opposing-jaw scan: occlusion is skipped";
/// Shown when contact adaptation would fold or intersect the crown and the original crown is kept.
pub const FOLD_FALLBACK_NOTE: &str = "Contact adaptation would fold the crown \u{2014} keeping the original crown; inspect the distance map.";
/// Renderer id of the crown mesh, clear of the other steps' ids.
const MESH: MeshId = MeshId(u64::MAX - 3);
/// First edit group of this step's drags, clear of the other steps' groups.
const FIRST_GROUP: u64 = 1 << 41;

/// Reference surface for the viewport distance map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MapReference {
    #[default]
    All,
    Antagonist,
    Mesial,
    Distal,
}

impl MapReference {
    pub const OPTIONS: [Self; 4] = [Self::All, Self::Antagonist, Self::Mesial, Self::Distal];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All surfaces",
            Self::Antagonist => "Antagonist",
            Self::Mesial => "Mesial",
            Self::Distal => "Distal",
        }
    }
}

/// One parameter of the step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactParam {
    Proximal,
    Occlusal,
}

impl ContactParam {
    pub fn needs_review(self, measured: f64, target: f64) -> bool {
        let tolerance = dentcraft_design::CONTACT_TOLERANCE_MM;
        match self {
            Self::Proximal => (measured - target).abs() > tolerance,
            Self::Occlusal => measured < target - tolerance,
        }
    }
    pub const ALL: [Self; 2] = [Self::Proximal, Self::Occlusal];

    pub fn name(self) -> &'static str {
        match self {
            Self::Proximal => "Proximal contact",
            Self::Occlusal => "Occlusal clearance",
        }
    }

    pub fn range(self) -> std::ops::RangeInclusive<f64> {
        -0.2..=0.3
    }

    fn slot(self, c: &mut ContactDesign) -> &mut f64 {
        match self {
            Self::Proximal => &mut c.proximal_contact,
            Self::Occlusal => &mut c.occlusal_clearance,
        }
    }

    pub fn get(self, c: &ContactDesign) -> f64 {
        match self {
            Self::Proximal => c.proximal_contact,
            Self::Occlusal => c.occlusal_clearance,
        }
    }
}

/// Converts the persisted adaptation mode to the `dentcraft-design` geometry enum.
pub fn adapt_mode_to_design(mode: ContactAdaptMode) -> AdaptMode {
    match mode {
        ContactAdaptMode::ShapePreserving => AdaptMode::ShapePreserving,
        ContactAdaptMode::PlainCut => AdaptMode::PlainCut,
    }
}

/// Converts persisted brush dabs into `dentcraft-design` exclusion spheres, skipping invalid ones.
pub fn to_exclusion_spheres(dabs: &[ExclusionBrushDab]) -> Vec<ExclusionSphere> {
    dabs.iter()
        .filter_map(|d| {
            let center = DVec3::from_array(d.center);
            (center.is_finite() && d.radius.is_finite() && d.radius > 0.0).then_some(
                ExclusionSphere {
                    center,
                    radius: d.radius,
                },
            )
        })
        .collect()
}

/// Converts a persisted cutting disc into a `dentcraft-design` [`CuttingDisc`].
pub fn to_cutting_disc(disc: &ContactDisc) -> Option<CuttingDisc> {
    let center = DVec3::from_array(disc.center);
    let normal = DVec3::from_array(disc.normal).try_normalize()?;
    (center.is_finite()
        && disc.radius.is_finite()
        && disc.radius > 0.0
        && disc.gap.is_finite()
        && disc.gap >= 0.0)
        .then(|| CuttingDisc::new(center, normal, disc.radius, disc.gap))
}

/// Closest-point parameter `t` along line `origin_point + t * axis` to cursor ray
/// `(ray_origin, ray_dir)`. Returns `None` when the ray is parallel to `axis` or inputs are invalid.
pub fn slide_along_line(
    origin_point: DVec3,
    axis: DVec3,
    ray_origin: DVec3,
    ray_dir: DVec3,
) -> Option<f64> {
    let axis = axis.try_normalize()?;
    let ray_dir = ray_dir.try_normalize()?;
    let b = axis.dot(ray_dir);
    let denom = 1.0 - b * b;
    if !denom.is_finite() || denom < 1e-4 {
        return None;
    }
    let w = origin_point - ray_origin;
    let t = (b * w.dot(ray_dir) - w.dot(axis)) / denom;
    t.is_finite().then_some(t)
}

/// Places an interproximal cutting disc on the crown's mesial (`mesial_side = true`) or distal
/// (`false`) extreme, oriented perpendicular to `axis` and pointing outward toward the neighbour.
pub fn default_disc_for_crown(
    crown: &TriMesh,
    mesial: DVec3,
    axis: DVec3,
    mesial_side: bool,
    gap: f64,
    radius: f64,
) -> Option<ContactDisc> {
    let mut dir = mesial;
    if let Some(ax) = axis.try_normalize() {
        let projected = dir - ax * dir.dot(ax);
        if projected.length_squared() > 1e-12 {
            dir = projected;
        }
    }
    let mut dir = dir.try_normalize()?;
    if !mesial_side {
        dir = -dir;
    }
    let peak = crown
        .positions
        .iter()
        .copied()
        .filter(|p| p.is_finite())
        .max_by(|a, b| a.dot(dir).total_cmp(&b.dot(dir)))?;
    Some(ContactDisc {
        center: peak.to_array(),
        normal: dir.to_array(),
        radius: radius.clamp(DISC_MIN_RADIUS_MM, DISC_MAX_RADIUS_MM),
        gap: gap.clamp(DISC_MIN_GAP_MM, DISC_MAX_GAP_MM),
    })
}

/// Blends the emerald exclusion tint over a vertex's base distance-map colour.
pub fn tint_excluded(base: [f32; 4]) -> [f32; 4] {
    let mix = 0.65;
    [
        base[0] * (1.0 - mix) + EXCLUSION_TINT[0] * mix,
        base[1] * (1.0 - mix) + EXCLUSION_TINT[1] * mix,
        base[2] * (1.0 - mix) + EXCLUSION_TINT[2] * mix,
        1.0,
    ]
}

fn build_colored_mesh(
    mesh: &TriMesh,
    distances: &[f64],
    exclusions: &[ExclusionBrushDab],
) -> Result<MeshData, String> {
    let spheres = to_exclusion_spheres(exclusions);
    let mask = exclusion_mask(mesh, &spheres).map_err(describe)?;
    let colors: Vec<[f32; 4]> = distances
        .iter()
        .enumerate()
        .map(|(i, &d)| {
            let base = if d.is_finite() {
                distance_color(d)
            } else {
                [0.65, 0.65, 0.65, 1.0]
            };
            if mask.get(i).copied().unwrap_or(false) {
                tint_excluded(base)
            } else {
                base
            }
        })
        .collect();
    MeshData::with_colors(mesh, &colors).map_err(|e| e.to_string())
}

fn cleanup_empty_tooth(design: &mut Design, tooth: Fdi) {
    if design
        .teeth
        .get(&tooth)
        .is_some_and(|t| *t == Default::default())
    {
        design.teeth.remove(&tooth);
    }
}

/// Sets the adaptation mode (shape-preserving vs plain cut) of `tooth` and records an undo step.
pub fn set_mode(design: &mut Design, history: &mut History, tooth: Fdi, mode: ContactAdaptMode) {
    let before = design.clone();
    design.teeth.entry(tooth).or_default().contacts.mode = mode;
    cleanup_empty_tooth(design, tooth);
    let label = match mode {
        ContactAdaptMode::ShapePreserving => "Set contact adaptation: shape-preserving",
        ContactAdaptMode::PlainCut => "Set contact adaptation: plain cut",
    };
    history.record(label, before, design, None);
}

/// Paints or erases an exclusion brush dab on `tooth`.
pub fn apply_brush_dab(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    point: DVec3,
    radius: f64,
    erase: bool,
    group: Option<EditGroup>,
) {
    if !point.is_finite() || !radius.is_finite() {
        return;
    }
    let radius = radius.clamp(BRUSH_MIN_RADIUS_MM, BRUSH_MAX_RADIUS_MM);
    let before = design.clone();
    if erase {
        if let Some(td) = design.teeth.get_mut(&tooth) {
            td.contacts.exclusions.retain(|dab| {
                let c = DVec3::from_array(dab.center);
                c.distance(point) > radius + dab.radius * 0.5
            });
        }
    } else {
        design
            .teeth
            .entry(tooth)
            .or_default()
            .contacts
            .exclusions
            .push(ExclusionBrushDab {
                center: point.to_array(),
                radius,
            });
    }
    cleanup_empty_tooth(design, tooth);
    let label = if erase {
        "Erase excluded region"
    } else {
        "Exclude region from contacts"
    };
    history.record(label, before, design, group);
}

/// Clears all painted exclusion regions on `tooth`.
pub fn clear_exclusions(design: &mut Design, history: &mut History, tooth: Fdi) {
    let before = design.clone();
    if let Some(td) = design.teeth.get_mut(&tooth) {
        td.contacts.exclusions.clear();
    }
    cleanup_empty_tooth(design, tooth);
    history.record("Clear excluded regions", before, design, None);
}

/// Sets or removes the interproximal cutting disc on `tooth`.
pub fn set_disc(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    disc: Option<ContactDisc>,
    label: &str,
    group: Option<EditGroup>,
) {
    let before = design.clone();
    design.teeth.entry(tooth).or_default().contacts.disc = disc;
    cleanup_empty_tooth(design, tooth);
    history.record(label, before, design, group);
}

/// Undo label of setting `param` to `value` mm ("Set proximal contact −0.05 mm").
pub fn edit_label(param: ContactParam, value: f64) -> String {
    format!(
        "Set {} {} mm",
        param.name().to_lowercase(),
        crate::widgets::fmt_signed(value, 2)
    )
}

/// Sets `param` of `tooth` to `value` mm (rounded to 0.01 mm, clamped) and records the edit.
/// Edits in the same open `group` (a drag) merge.
pub fn set_param(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    param: ContactParam,
    value: f64,
    group: Option<EditGroup>,
) {
    let range = param.range();
    let value = ((value * 100.0).round() / 100.0).clamp(*range.start(), *range.end());
    let before = design.clone();
    *param.slot(&mut design.teeth.entry(tooth).or_default().contacts) = value;
    if design
        .teeth
        .get(&tooth)
        .is_some_and(|t| *t == Default::default())
    {
        design.teeth.remove(&tooth);
    }
    history.record(&edit_label(param, value), before, design, group);
}

/// Colour of a signed distance (mm): red at [`MAP_MIN_MM`] and below (penetration), white at
/// contact (0), blue at [`MAP_MAX_MM`] and above (gap). The two sides are scaled separately so
/// that white sits exactly at contact.
pub fn distance_color(d: f64) -> [f32; 4] {
    let t = if d.is_nan() {
        0.0
    } else if d < 0.0 {
        0.5 + 0.5 * (d / MAP_MIN_MM).min(1.0)
    } else {
        0.5 - 0.5 * (d / MAP_MAX_MM).min(1.0)
    };
    colormap::diverging(t as f32, 0.0, 1.0)
}

/// The triangles of `scan` whose centroids lie within `keep` mm of `bounds`, not within
/// [`EXCLUDE_MM`] of `exclude`, sorted by `classify` into the mesial part (0), the distal
/// part (1) or none. Zero-area triangles are dropped.
/// Positions and triangles of one part of a cropped scan.
type Part = (Vec<DVec3>, Vec<[u32; 3]>);

fn crop(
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
    let mut parts: [Part; 2] = Default::default();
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
                .is_some_and(|h| h.distance < EXCLUDE_MM)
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

/// Whether the 2-D point `q` lies inside `ring` or within `grow` of its boundary: inside the
/// polygon grown by `grow`, which need not be convex. Fewer than three vertices exclude
/// nothing.
fn inside_grown(ring: &[(f64, f64)], q: (f64, f64), grow: f64) -> bool {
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

/// The mesial and distal neighbours of a preparation in its jaw `scan`: the triangles that
/// belong to another tooth beside the crown, never to the prepared tooth itself or the gum
/// under it. A triangle qualifies when it is near the crown, away from the preparation
/// (`region`, its triangles in `scan`), above deep gum and the model base ([`BELOW_MARGIN_MM`]
/// below the margin's lowest point along the insertion `axis`), outside the `margin` polygon
/// grown by [`MARGIN_GROW_MM`] in the occlusal plane, and within the crown's mesial (or
/// distal) band: from [`BEHIND_EXTREME_MM`] behind to [`BEYOND_EXTREME_MM`] beyond the crown's
/// extreme along `mesial`, and within the crown's half-depth plus [`BESIDE_CROWN_MM`]
/// buccolingually. `crown` is the crown to adapt; a side with no such triangle is `None`.
pub fn neighbours(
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
        - BELOW_MARGIN_MM;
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
        (-BEHIND_EXTREME_MM..=BEYOND_EXTREME_MM).contains(&d)
            && (c.dot(lateral) - v_centre).abs() <= v_half + BESIDE_CROWN_MM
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
    crop(scan, &bounds, KEEP_MM, exclude, |c| {
        if c.dot(axis) < floor || inside_grown(&ring, flat(c), MARGIN_GROW_MM) {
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

/// The part of the antagonist scan near the crown.
pub fn antagonist_near(scan: &TriMesh, bounds: &Aabb) -> Option<TriMesh> {
    let [near, _] = crop(scan, bounds, KEEP_MM, None, |_| Some(0));
    near
}

/// What an adapted crown was made from.
#[derive(Clone)]
struct Stamp {
    base: Arc<Crown>,
    contacts: ContactDesign,
    jaw: MeshId,
    antagonist: Option<MeshId>,
}

impl PartialEq for Stamp {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.base, &o.base)
            && self.contacts == o.contacts
            && self.jaw == o.jaw
            && self.antagonist == o.antagonist
    }
}

/// The crown the view shows and the scans its colours were measured against.
#[derive(Clone)]
struct Shown {
    reference: MapReference,
    tooth: Fdi,
    crown: Arc<Crown>,
    jaw: MeshId,
    antagonist: Option<MeshId>,
}

impl PartialEq for Shown {
    fn eq(&self, o: &Self) -> bool {
        self.tooth == o.tooth
            && self.reference == o.reference
            && Arc::ptr_eq(&self.crown, &o.crown)
            && self.jaw == o.jaw
            && self.antagonist == o.antagonist
    }
}

struct Adapted {
    stamp: Stamp,
    crown: Arc<Crown>,
    report: ContactReport,
}

struct Job {
    shown: Shown,
    adapt: Option<(Stamp, Arc<InnerSurface>, BuildParams)>,
    exclusions: Vec<ExclusionBrushDab>,
    jaw: Arc<TriMesh>,
    antagonist: Option<Arc<TriMesh>>,
    prep: Arc<Prep>,
    mesial: DVec3,
    /// The tooth's stored margin polygon and insertion axis, for choosing the neighbours.
    margin: Vec<DVec3>,
    axis: DVec3,
}

struct Outcome {
    map_available: bool,
    shown: Shown,
    mesh: Arc<MeshData>,
    distances: Vec<f64>,
    exclusions: Vec<ExclusionBrushDab>,
    adapted: Option<Adapted>,
    note: Option<(Stamp, String)>,
}

type Message = Result<Outcome, (Fdi, Option<Shown>, String)>;

/// Outcome of attempting to adapt `base` to its neighbours and antagonist.
enum AdaptOutcome {
    Adapted(Adapted),
    Folded { stamp: Stamp, note: String },
}

fn adapt_result_to_outcome(
    stamp: Stamp,
    crown: Crown,
    result: Result<dentcraft_design::AdaptReport, DesignError>,
) -> Result<AdaptOutcome, String> {
    match result {
        Ok(r) => Ok(AdaptOutcome::Adapted(Adapted {
            stamp,
            crown: Arc::new(crown),
            report: ContactReport {
                mesial: r.mesial_contact,
                distal: r.distal_contact,
                occlusal: r.min_occlusal_distance,
                disc_clearance: None,
                moved_area: r.moved_area,
                thickness_ok: r.thickness_ok,
            },
        })),
        Err(DesignError::CrownIntersection) => Ok(AdaptOutcome::Folded {
            stamp,
            note: FOLD_FALLBACK_NOTE.to_owned(),
        }),
        Err(e) => Err(describe(e)),
    }
}

fn adapt_or_fallback(
    stamp: Stamp,
    surface: &InnerSurface,
    params: &BuildParams,
    mesial: Option<&TriMesh>,
    distal: Option<&TriMesh>,
    antagonist: Option<&TriMesh>,
) -> Result<AdaptOutcome, String> {
    let mut crown = (*stamp.base).clone();
    let spheres = to_exclusion_spheres(&stamp.contacts.exclusions);
    let excluded = exclusion_mask(&crown.mesh, &spheres).map_err(describe)?;
    let adapt = AdaptParams {
        proximal_contact: stamp.contacts.proximal_contact,
        occlusal_clearance: stamp.contacts.occlusal_clearance,
        mode: adapt_mode_to_design(stamp.contacts.mode),
        ..AdaptParams::default()
    };
    let result = adapt_to_neighbours_with_exclusions(
        &mut crown, surface, params, &adapt, &excluded, mesial, distal, antagonist,
    );
    let mut outcome = adapt_result_to_outcome(stamp.clone(), crown, result)?;
    if let Some(disc) = stamp.contacts.disc.as_ref().and_then(to_cutting_disc) {
        let (mut disc_crown, mut report) = match outcome {
            AdaptOutcome::Adapted(a) => ((*a.crown).clone(), a.report),
            AdaptOutcome::Folded { .. } => {
                // Adaptation folded and fell back to base; still try the cutting disc on base.
                (
                    (*stamp.base).clone(),
                    ContactReport {
                        mesial: None,
                        distal: None,
                        occlusal: None,
                        disc_clearance: None,
                        moved_area: 0.0,
                        thickness_ok: true,
                    },
                )
            }
        };
        match trim_with_disc(&mut disc_crown, surface, params, &disc, &excluded) {
            Ok(dr) => {
                report.disc_clearance = dr.min_clearance;
                report.moved_area = report.moved_area.max(dr.moved_area);
                report.thickness_ok = report.thickness_ok && dr.thickness_ok;
                outcome = AdaptOutcome::Adapted(Adapted {
                    stamp,
                    crown: Arc::new(disc_crown),
                    report,
                });
            }
            Err(DesignError::CrownIntersection) => {
                outcome = AdaptOutcome::Folded {
                    stamp,
                    note: FOLD_FALLBACK_NOTE.to_owned(),
                };
            }
            Err(e) => return Err(describe(e)),
        }
    }
    Ok(outcome)
}

fn run(job: Job) -> Result<Outcome, String> {
    let bounds = job
        .shown
        .crown
        .mesh
        .bounds()
        .ok_or_else(|| "The crown is empty".to_owned())?;
    let [mesial, distal] = neighbours(
        &job.jaw,
        &job.prep.region,
        &job.margin,
        job.axis,
        job.mesial,
        &job.shown.crown.mesh,
    );
    let antagonist = job
        .antagonist
        .as_deref()
        .and_then(|a| antagonist_near(a, &bounds));
    let mut shown = job.shown;
    let mut adapted = None;
    let mut note = None;
    if let Some((stamp, surface, params)) = job.adapt {
        match adapt_or_fallback(
            stamp,
            &surface,
            &params,
            mesial.as_ref(),
            distal.as_ref(),
            antagonist.as_ref(),
        )? {
            AdaptOutcome::Adapted(a) => {
                shown.crown = a.crown.clone();
                adapted = Some(a);
            }
            AdaptOutcome::Folded {
                stamp,
                note: message,
            } => {
                shown.crown = stamp.base.clone();
                note = Some((stamp, message));
            }
        }
    }
    let mesh = &shown.crown.mesh;
    let all: Vec<u32> = (0..mesh.positions.len() as u32).collect();
    let mut nearest = vec![f64::NAN; all.len()];
    let mut map_available = false;
    for (reference, other) in [
        (MapReference::Mesial, mesial.as_ref()),
        (MapReference::Distal, distal.as_ref()),
        (MapReference::Antagonist, antagonist.as_ref()),
    ] {
        if shown.reference != MapReference::All && shown.reference != reference {
            continue;
        }
        let Some(other) = other else { continue };
        map_available = true;
        let bvh = Bvh::build(other);
        for (n, d) in nearest
            .iter_mut()
            .zip(signed_distance_map(mesh, &all, other, &bvh))
        {
            if n.is_nan() || d < *n {
                *n = d;
            }
        }
    }
    let mesh_data = build_colored_mesh(mesh, &nearest, &job.exclusions)?;
    Ok(Outcome {
        map_available,
        shown,
        mesh: Arc::new(mesh_data),
        distances: nearest,
        exclusions: job.exclusions,
        adapted,
        note,
    })
}

enum ToolRequest {
    BrushDab {
        point: DVec3,
        radius: f64,
        erase: bool,
        dragging: bool,
    },
    UpdateDisc {
        disc: ContactDisc,
        dragging: bool,
    },
    EndEdit,
}

struct ToolShared {
    mesh: Option<Arc<MeshData>>,
    pick_crown: Option<(Arc<Crown>, Bvh)>,
    sub_tool: ContactsSubTool,
    brush_radius: f64,
    brush_erase: bool,
    shift_held: bool,
    brush_hover: Option<(DVec3, DVec3)>,
    last_stroke_point: Option<DVec3>,
    disc: Option<ContactDisc>,
    disc_slide_grab: Option<(DVec3, DVec3, f64)>,
    requests: Vec<ToolRequest>,
}

impl Default for ToolShared {
    fn default() -> Self {
        Self {
            mesh: None,
            pick_crown: None,
            sub_tool: ContactsSubTool::Inspect,
            brush_radius: BRUSH_DEFAULT_RADIUS_MM,
            brush_erase: false,
            shift_held: false,
            brush_hover: None,
            last_stroke_point: None,
            disc: None,
            disc_slide_grab: None,
            requests: Vec::new(),
        }
    }
}

impl ToolShared {
    fn effective_erase(&self) -> bool {
        self.brush_erase ^ self.shift_held
    }

    fn set_pick_crown(&mut self, crown: Option<&Arc<Crown>>) {
        match (crown, &self.pick_crown) {
            (Some(c), Some((cur, _))) if Arc::ptr_eq(c, cur) => {}
            (Some(c), _) => {
                let bvh = Bvh::build(&c.mesh);
                self.pick_crown = Some((c.clone(), bvh));
            }
            (None, _) => {
                self.pick_crown = None;
                self.brush_hover = None;
            }
        }
    }

    fn raycast_crown(&self, pointer: &Pointer) -> Option<(DVec3, DVec3)> {
        let (origin, dir) = pointer.ray?;
        let (crown, bvh) = self.pick_crown.as_ref()?;
        let hit = bvh.raycast(&crown.mesh, origin, dir)?;
        let normal = crown
            .mesh
            .triangle_cross(hit.triangle as usize)
            .normalize_or_zero();
        Some((hit.point, normal))
    }
}

fn circle_points(center: DVec3, normal: DVec3, radius: f64, segments: usize) -> Vec<glam::Vec3> {
    let n = normal.normalize_or_zero();
    let u = n.any_orthonormal_vector();
    let v = n.cross(u);
    (0..segments)
        .map(|i| {
            let a = TAU * i as f64 / segments as f64;
            (center + (u * a.cos() + v * a.sin()) * radius).as_vec3()
        })
        .collect()
}

/// The viewport tool of the step: draws the crown coloured by distance, supports the exclude
/// paint brush (`G6c`) and draggable interproximal cutting disc (`G6d`).
pub struct ContactsTool {
    shared: Rc<RefCell<ToolShared>>,
    color_override: Rc<RefCell<Option<Arc<MeshData>>>>,
}

impl Tool for ContactsTool {
    fn name(&self) -> &'static str {
        CONTACTS
    }

    fn picks_surface(&self) -> bool {
        self.shared.borrow().sub_tool == ContactsSubTool::ExcludeBrush
    }

    fn hover(&mut self, pointer: Option<&Pointer>) {
        let mut s = self.shared.borrow_mut();
        if s.sub_tool == ContactsSubTool::ExcludeBrush {
            s.brush_hover = pointer.and_then(|p| s.raycast_crown(p));
        } else {
            s.brush_hover = None;
        }
    }

    fn captures_drag(&self, pointer: &Pointer) -> bool {
        let s = self.shared.borrow();
        s.sub_tool == ContactsSubTool::ExcludeBrush && s.raycast_crown(pointer).is_some()
    }

    fn click(&mut self, pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        if s.sub_tool != ContactsSubTool::ExcludeBrush {
            return;
        }
        if let Some((point, normal)) = s.raycast_crown(pointer) {
            s.brush_hover = Some((point, normal));
            let radius = s.brush_radius;
            let erase = s.effective_erase();
            s.requests.push(ToolRequest::BrushDab {
                point,
                radius,
                erase,
                dragging: false,
            });
        }
    }

    fn stroke_start(&mut self, pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        if s.sub_tool != ContactsSubTool::ExcludeBrush {
            return;
        }
        if let Some((point, normal)) = s.raycast_crown(pointer) {
            s.brush_hover = Some((point, normal));
            s.last_stroke_point = Some(point);
            let radius = s.brush_radius;
            let erase = s.effective_erase();
            s.requests.push(ToolRequest::BrushDab {
                point,
                radius,
                erase,
                dragging: true,
            });
        }
    }

    fn stroke(&mut self, pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        if s.sub_tool != ContactsSubTool::ExcludeBrush {
            return;
        }
        if let Some((point, normal)) = s.raycast_crown(pointer) {
            s.brush_hover = Some((point, normal));
            let spacing = (s.brush_radius * 0.25).max(0.15);
            if s.last_stroke_point
                .is_none_or(|prev| prev.distance(point) >= spacing)
            {
                s.last_stroke_point = Some(point);
                let radius = s.brush_radius;
                let erase = s.effective_erase();
                s.requests.push(ToolRequest::BrushDab {
                    point,
                    radius,
                    erase,
                    dragging: true,
                });
            }
        }
    }

    fn stroke_end(&mut self, _pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        s.last_stroke_point = None;
        s.requests.push(ToolRequest::EndEdit);
    }

    fn handles(&self) -> Vec<DVec3> {
        let s = self.shared.borrow();
        if s.sub_tool == ContactsSubTool::ExcludeBrush {
            return Vec::new();
        }
        let Some(disc) = s.disc else {
            return Vec::new();
        };
        let center = DVec3::from_array(disc.center);
        let Some(normal) = DVec3::from_array(disc.normal).try_normalize() else {
            return Vec::new();
        };
        vec![center, center + normal * DISC_ARROW_MM]
    }

    fn drag_start(&mut self, handle: usize, pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        if handle == 0
            && let (Some(disc), Some((ro, rd))) = (s.disc, pointer.ray)
            && let Some(normal) = DVec3::from_array(disc.normal).try_normalize()
        {
            let center = DVec3::from_array(disc.center);
            if let Some(t0) = slide_along_line(center, normal, ro, rd) {
                s.disc_slide_grab = Some((center, normal, t0));
            }
        }
    }

    fn drag(&mut self, handle: usize, pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        let (Some(mut disc), Some((ro, rd))) = (s.disc, pointer.ray) else {
            return;
        };
        match handle {
            0 => {
                if let Some((start_center, normal, t0)) = s.disc_slide_grab
                    && let Some(t) = slide_along_line(start_center, normal, ro, rd)
                {
                    let new_center = start_center + normal * (t - t0);
                    disc.center = new_center.to_array();
                    s.disc = Some(disc);
                    s.requests.push(ToolRequest::UpdateDisc {
                        disc,
                        dragging: true,
                    });
                }
            }
            1 => {
                let center = DVec3::from_array(disc.center);
                if let Some(normal) = axis_from_ray(center, DISC_ARROW_MM, ro, rd) {
                    disc.normal = normal.to_array();
                    s.disc = Some(disc);
                    s.requests.push(ToolRequest::UpdateDisc {
                        disc,
                        dragging: true,
                    });
                }
            }
            _ => {}
        }
    }

    fn drag_end(&mut self, _handle: usize, _pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        s.disc_slide_grab = None;
        s.requests.push(ToolRequest::EndEdit);
    }

    fn overlays(&self, palette: &Palette) -> Vec<Overlay> {
        let s = self.shared.borrow();
        let mut out = Vec::new();
        if s.sub_tool == ContactsSubTool::ExcludeBrush
            && let Some((point, normal)) = s.brush_hover
        {
            let color = if s.effective_erase() {
                rgb(palette.danger)
            } else {
                EXCLUSION_TINT
            };
            let lifted = point + normal.normalize_or_zero() * 0.03;
            out.push(Overlay::Polyline {
                points: circle_points(lifted, normal, s.brush_radius, 32),
                closed: true,
                color,
                width_px: 2.0,
            });
        }
        if let Some(disc) = s.disc
            && let Some(normal) = DVec3::from_array(disc.normal).try_normalize()
        {
            let center = DVec3::from_array(disc.center);
            let accent = rgb(palette.accent);
            let u = normal.any_orthonormal_vector();
            let v = normal.cross(u);
            out.push(Overlay::Polyline {
                points: circle_points(center, normal, disc.radius, 48),
                closed: true,
                color: accent,
                width_px: 2.5,
            });
            out.push(Overlay::Polyline {
                points: vec![
                    (center - u * disc.radius).as_vec3(),
                    (center + u * disc.radius).as_vec3(),
                ],
                closed: false,
                color: accent,
                width_px: 1.2,
            });
            out.push(Overlay::Polyline {
                points: vec![
                    (center - v * disc.radius).as_vec3(),
                    (center + v * disc.radius).as_vec3(),
                ],
                closed: false,
                color: accent,
                width_px: 1.2,
            });
            if disc.gap > 0.005 {
                let cut_center = center - normal * disc.gap;
                out.push(Overlay::Polyline {
                    points: circle_points(cut_center, normal, disc.radius, 48),
                    closed: true,
                    color: [0.95, 0.68, 0.24],
                    width_px: 1.5,
                });
            }
            let tip = center + normal * DISC_ARROW_MM;
            out.push(Overlay::Polyline {
                points: arrow_points(
                    center.as_vec3(),
                    normal.as_vec3(),
                    u.as_vec3(),
                    DISC_ARROW_MM as f32,
                ),
                closed: false,
                color: accent,
                width_px: 2.5,
            });
            if s.sub_tool != ContactsSubTool::ExcludeBrush {
                out.push(Overlay::Points {
                    points: vec![center.as_vec3(), tip.as_vec3()],
                    color: accent,
                    radius_px: 6.0,
                    outline: Some([1.0; 3]),
                });
            }
        }
        out
    }

    fn labels(&self) -> Vec<WorldLabel> {
        let s = self.shared.borrow();
        let Some(disc) = s.disc else {
            return Vec::new();
        };
        let center = DVec3::from_array(disc.center);
        let normal = DVec3::from_array(disc.normal).normalize_or_zero();
        vec![WorldLabel {
            anchor: center + normal * DISC_ARROW_MM,
            text: format!("Disc \u{b7} gap {:.2} mm", disc.gap),
        }]
    }

    fn meshes(&self, palette: &Palette) -> Vec<(DrawItem, Arc<MeshData>)> {
        let item = DrawItem {
            mesh: MESH,
            color: rgb(palette.crown),
            opacity: 1.0,
            visible: true,
            vertex_colors: true,
            clip: false,
        };
        let mesh = self
            .color_override
            .borrow()
            .clone()
            .or_else(|| self.shared.borrow().mesh.clone());
        mesh.map(|m| (item, m)).into_iter().collect()
    }
}

/// What the step needs from the app for one frame.
pub struct StepFrame<'a> {
    pub case: &'a mut Case,
    pub history: &'a mut History,
    pub objects: &'a [SceneObject],
    /// Tooth being worked on, when the step is active.
    pub tooth: Option<Fdi>,
    /// The Anatomy step's current crown of the tooth and its mesial direction.
    pub placed: Option<(Arc<Crown>, DVec3)>,
    pub surface: Option<Arc<InnerSurface>>,
    pub prep: Option<Arc<Prep>>,
    /// The tooth's jaw scan, shared with the margin tracer.
    pub jaw: Option<(MeshId, Arc<TriMesh>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragKind {
    Param(ContactParam),
    Brush,
    Disc,
    DiscGap,
    DiscRadius,
}

/// The app side of the step: worker jobs, the adapted crowns and the shown distance map.
pub struct ContactsStep {
    pub reference: MapReference,
    map_available: bool,
    shared: Rc<RefCell<ToolShared>>,
    color_override: Rc<RefCell<Option<Arc<MeshData>>>>,
    wanted: Option<Shown>,
    shown: Option<Shown>,
    shown_distances: Option<Vec<f64>>,
    shown_exclusions: Vec<ExclusionBrushDab>,
    failed: Option<Shown>,
    /// Kind of the running job: true while adapting.
    running: Option<bool>,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    adapted: BTreeMap<Fdi, Adapted>,
    /// The Anatomy crown each tooth was last adapted from automatically.
    auto: BTreeMap<Fdi, Arc<Crown>>,
    /// "Adapt" was pressed.
    adapt_requested: bool,
    /// Teeth whose last adaptation fell back to the un-adapted crown because it would fold.
    notes: BTreeMap<Fdi, (Stamp, String)>,
    /// The last adaptation of the tooth failed.
    error: Option<(Fdi, String)>,
    /// The opposing jaw's mesh, copied once.
    antagonist: Option<(MeshId, Arc<TriMesh>)>,
    next_group: u64,
    drag: Option<(DragKind, EditGroup)>,
    repaint: Option<egui::Context>,
}

/// The loaded scan of the jaw opposite `tooth`'s.
pub(crate) fn antagonist_scan(objects: &[SceneObject], tooth: Fdi) -> Option<&SceneObject> {
    let role = match tooth.arch() {
        Arch::Upper => ScanRole::Lower,
        Arch::Lower => ScanRole::Upper,
    };
    objects
        .iter()
        .find(|o| o.role == role && o.loaded().is_some())
}

impl ContactsStep {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        let (tx, rx) = channel();
        Self {
            shared: Rc::default(),
            color_override: Rc::default(),
            reference: MapReference::All,
            map_available: false,
            wanted: None,
            shown: None,
            shown_distances: None,
            shown_exclusions: Vec::new(),
            failed: None,
            running: None,
            tx,
            rx,
            adapted: BTreeMap::new(),
            auto: BTreeMap::new(),
            adapt_requested: false,
            notes: BTreeMap::new(),
            error: None,
            antagonist: None,
            next_group: FIRST_GROUP,
            drag: None,
            repaint,
        }
    }

    /// Forgets the open case's crowns, jobs and error.
    pub fn reset(&mut self) {
        *self = Self::new(self.repaint.take());
    }

    pub fn tool(&self) -> Box<dyn Tool> {
        Box::new(ContactsTool {
            shared: self.shared.clone(),
            color_override: self.color_override.clone(),
        })
    }

    /// Updates whether the Shift modifier is held (inverts the exclude brush between Paint/Erase).
    pub fn set_shift_held(&self, shift: bool) {
        self.shared.borrow_mut().shift_held = shift;
    }

    /// Switches the active interactive sub-tool in the Contacts step.
    pub fn set_sub_tool(&mut self, sub_tool: ContactsSubTool) {
        let mut s = self.shared.borrow_mut();
        s.sub_tool = sub_tool;
        if sub_tool != ContactsSubTool::ExcludeBrush {
            s.brush_hover = None;
            s.last_stroke_point = None;
        }
    }

    /// Sets whether the exclude brush erases instead of painting.
    pub fn set_brush_erase(&mut self, erase: bool) {
        self.shared.borrow_mut().brush_erase = erase;
    }

    /// Sets the exclude brush radius in millimetres.
    pub fn set_brush_radius(&mut self, radius: f64) {
        if radius.is_finite() {
            self.shared.borrow_mut().brush_radius =
                radius.clamp(BRUSH_MIN_RADIUS_MM, BRUSH_MAX_RADIUS_MM);
        }
    }

    /// Replaces the drawn crown with a viewport colour map when the user toggles one.
    pub fn set_color_override(&mut self, mesh: Option<Arc<MeshData>>) {
        *self.color_override.borrow_mut() = mesh;
    }

    /// A job is running or the shown map is out of date.
    pub fn busy(&self) -> bool {
        self.running.is_some()
            || (self.wanted.is_some() && self.wanted != self.shown && self.failed != self.wanted)
    }

    fn stamp(case: &Case, objects: &[SceneObject], tooth: Fdi, base: &Arc<Crown>) -> Option<Stamp> {
        Some(Stamp {
            base: base.clone(),
            contacts: case
                .design
                .teeth
                .get(&tooth)
                .map(|t| t.contacts.clone())
                .unwrap_or_default(),
            jaw: crate::margin_step::arch_scan(objects, tooth)?,
            antagonist: antagonist_scan(objects, tooth).map(|o| o.id),
        })
    }

    /// The adapted crown of `tooth`, while it was made from `base` (the Anatomy step's current
    /// crown), the tooth's current contact targets and the loaded scans.
    pub fn adapted(
        &self,
        case: &Case,
        objects: &[SceneObject],
        tooth: Fdi,
        base: &Arc<Crown>,
    ) -> Option<Arc<Crown>> {
        self.current(case, objects, tooth, base)
            .map(|a| a.crown.clone())
    }

    /// The contact adaptation report of `tooth`, while it was made from `base`, the tooth's
    /// current contact targets and the loaded scans.
    pub fn report(
        &self,
        case: &Case,
        objects: &[SceneObject],
        tooth: Fdi,
        base: &Arc<Crown>,
    ) -> Option<ContactReport> {
        self.current(case, objects, tooth, base).map(|a| a.report)
    }

    fn current(
        &self,
        case: &Case,
        objects: &[SceneObject],
        tooth: Fdi,
        base: &Arc<Crown>,
    ) -> Option<&Adapted> {
        let stamp = Self::stamp(case, objects, tooth, base)?;
        self.adapted.get(&tooth).filter(|a| a.stamp == stamp)
    }

    /// Asks for the current tooth's crown to be adapted again.
    pub fn request_adapt(&mut self) {
        self.adapt_requested = true;
    }

    /// What the step panel shows for `tooth`; `base` is the Anatomy step's current crown and
    /// `upstream` what the earlier steps are busy with.
    pub fn card(
        &self,
        case: &Case,
        objects: &[SceneObject],
        tooth: Fdi,
        base: Option<&Arc<Crown>>,
        upstream: Option<&'static str>,
    ) -> ContactsCard {
        let contacts = case
            .design
            .teeth
            .get(&tooth)
            .map(|t| t.contacts.clone())
            .unwrap_or_default();
        let current_stamp = base.and_then(|b| Self::stamp(case, objects, tooth, b));
        let current = base.and_then(|b| self.current(case, objects, tooth, b));
        let note = current_stamp.as_ref().and_then(|stamp| {
            self.notes
                .get(&tooth)
                .filter(|(s, _)| s == stamp)
                .map(|(_, text)| text.clone())
        });
        let busy = upstream.or(match self.running {
            Some(true) => Some("Adapting crown\u{2026}"),
            Some(false) => Some("Measuring distances\u{2026}"),
            None => None,
        });
        let s = self.shared.borrow();
        ContactsCard {
            reference: self.reference,
            map_available: self
                .shown
                .as_ref()
                .filter(|s| s.tooth == tooth && s.reference == self.reference)
                .map(|_| self.map_available),
            tooth,
            has_crown: base.is_some(),
            mode: contacts.mode,
            values: ContactParam::ALL.map(|p| p.get(&contacts)),
            sub_tool: s.sub_tool,
            brush_radius: s.brush_radius,
            brush_erase: s.brush_erase,
            exclusion_count: contacts.exclusions.len(),
            disc: contacts.disc,
            report: current.map(|a| a.report),
            outdated: current.is_none() && self.adapted.contains_key(&tooth),
            antagonist: antagonist_scan(objects, tooth).is_some(),
            busy,
            note,
            error: self
                .error
                .as_ref()
                .filter(|(t, _)| *t == tooth)
                .map(|(_, e)| e.clone()),
        }
    }

    fn drag_group(
        &mut self,
        kind: DragKind,
        dragging: bool,
        history: &mut History,
    ) -> Option<EditGroup> {
        if dragging {
            match self.drag {
                Some((k, g)) if k == kind => Some(g),
                _ => {
                    self.end_drag(history);
                    self.next_group += 1;
                    let g = EditGroup(self.next_group);
                    self.drag = Some((kind, g));
                    Some(g)
                }
            }
        } else {
            self.end_drag(history);
            None
        }
    }

    /// Sets `param` of `tooth`; `dragging` merges the changes of one drag into one undo step.
    pub fn set_param(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        param: ContactParam,
        value: f64,
        dragging: bool,
    ) {
        let group = self.drag_group(DragKind::Param(param), dragging, history);
        set_param(design, history, tooth, param, value, group);
    }

    /// Sets the adaptation mode (plain cut vs shape-preserving) for `tooth`.
    pub fn set_mode(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        mode: ContactAdaptMode,
    ) {
        self.end_drag(history);
        set_mode(design, history, tooth, mode);
    }

    /// Clears all painted exclusion regions on `tooth`.
    pub fn clear_exclusions(&mut self, design: &mut Design, history: &mut History, tooth: Fdi) {
        self.end_drag(history);
        clear_exclusions(design, history, tooth);
    }

    /// Places an interproximal cutting disc on the mesial (`true`) or distal (`false`) side of
    /// `tooth`'s crown, preserving the current disc's gap/radius if one already existed.
    pub fn place_disc(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        crown: &TriMesh,
        mesial: DVec3,
        mesial_side: bool,
    ) {
        self.end_drag(history);
        let existing = design.teeth.get(&tooth).and_then(|t| t.contacts.disc);
        let gap = existing.map_or(DISC_DEFAULT_GAP_MM, |d| d.gap);
        let radius = existing.map_or(DISC_DEFAULT_RADIUS_MM, |d| d.radius);
        let axis = design
            .teeth
            .get(&tooth)
            .and_then(|t| t.insertion_axis)
            .unwrap_or(DVec3::ZERO);
        if let Some(disc) = default_disc_for_crown(crown, mesial, axis, mesial_side, gap, radius) {
            let label = if mesial_side {
                "Place mesial cutting disc"
            } else {
                "Place distal cutting disc"
            };
            set_disc(design, history, tooth, Some(disc), label, None);
            self.set_sub_tool(ContactsSubTool::CuttingDisc);
        }
    }

    /// Removes the cutting disc from `tooth`.
    pub fn remove_disc(&mut self, design: &mut Design, history: &mut History, tooth: Fdi) {
        self.end_drag(history);
        set_disc(design, history, tooth, None, "Remove cutting disc", None);
    }

    /// Reverses which side of the cutting disc is trimmed.
    pub fn flip_disc(&mut self, design: &mut Design, history: &mut History, tooth: Fdi) {
        self.end_drag(history);
        let Some(mut disc) = design.teeth.get(&tooth).and_then(|t| t.contacts.disc) else {
            return;
        };
        disc.normal = (-DVec3::from_array(disc.normal)).to_array();
        set_disc(
            design,
            history,
            tooth,
            Some(disc),
            "Flip cutting disc side",
            None,
        );
    }

    /// Aligns the cutting disc plane parallel to the tooth's insertion axis.
    pub fn align_disc_to_axis(&mut self, design: &mut Design, history: &mut History, tooth: Fdi) {
        self.end_drag(history);
        let Some(mut disc) = design.teeth.get(&tooth).and_then(|t| t.contacts.disc) else {
            return;
        };
        let Some(axis) = design
            .teeth
            .get(&tooth)
            .and_then(|t| t.insertion_axis)
            .and_then(|a| a.try_normalize())
        else {
            return;
        };
        let n = DVec3::from_array(disc.normal);
        let projected = n - axis * n.dot(axis);
        if let Some(aligned) = projected.try_normalize() {
            disc.normal = aligned.to_array();
            set_disc(
                design,
                history,
                tooth,
                Some(disc),
                "Align cutting disc to insertion axis",
                None,
            );
        }
    }

    /// Sets the requested clearance behind the cutting disc plane, in mm.
    pub fn set_disc_gap(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        gap: f64,
        dragging: bool,
    ) {
        let Some(mut disc) = design.teeth.get(&tooth).and_then(|t| t.contacts.disc) else {
            return;
        };
        let gap = ((gap * 100.0).round() / 100.0).clamp(DISC_MIN_GAP_MM, DISC_MAX_GAP_MM);
        disc.gap = gap;
        let group = self.drag_group(DragKind::DiscGap, dragging, history);
        set_disc(
            design,
            history,
            tooth,
            Some(disc),
            &format!("Set disc gap {gap:.2} mm"),
            group,
        );
    }

    /// Sets the active radius of the cutting disc, in mm.
    pub fn set_disc_radius(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        radius: f64,
        dragging: bool,
    ) {
        let Some(mut disc) = design.teeth.get(&tooth).and_then(|t| t.contacts.disc) else {
            return;
        };
        let radius = ((radius * 10.0).round() / 10.0).clamp(DISC_MIN_RADIUS_MM, DISC_MAX_RADIUS_MM);
        disc.radius = radius;
        let group = self.drag_group(DragKind::DiscRadius, dragging, history);
        set_disc(
            design,
            history,
            tooth,
            Some(disc),
            &format!("Set disc radius {radius:.1} mm"),
            group,
        );
    }

    /// A slider, brush or disc drag ended.
    pub fn end_drag(&mut self, history: &mut History) {
        if self.drag.take().is_some() {
            history.end_group();
        }
    }

    /// Runs one frame: drains viewport brush/disc edits, adapts the crown once per new Anatomy
    /// crown (and on request) and keeps the distance map of the shown crown up to date.
    pub fn update(&mut self, f: StepFrame<'_>) {
        // Apply any interactive brush dabs or cutting disc drags emitted by ContactsTool.
        let requests = std::mem::take(&mut self.shared.borrow_mut().requests);
        if let Some(tooth) = f.tooth {
            for req in requests {
                match req {
                    ToolRequest::BrushDab {
                        point,
                        radius,
                        erase,
                        dragging,
                    } => {
                        let group = self.drag_group(DragKind::Brush, dragging, f.history);
                        apply_brush_dab(
                            &mut f.case.design,
                            f.history,
                            tooth,
                            point,
                            radius,
                            erase,
                            group,
                        );
                    }
                    ToolRequest::UpdateDisc { disc, dragging } => {
                        let group = self.drag_group(DragKind::Disc, dragging, f.history);
                        set_disc(
                            &mut f.case.design,
                            f.history,
                            tooth,
                            Some(disc),
                            "Move cutting disc",
                            group,
                        );
                    }
                    ToolRequest::EndEdit => self.end_drag(f.history),
                }
            }
        }
        while let Ok(message) = self.rx.try_recv() {
            self.running = None;
            match message {
                Ok(o) => {
                    self.map_available = o.map_available;
                    if let Some(a) = o.adapted {
                        self.error = self.error.take().filter(|(t, _)| *t != o.shown.tooth);
                        self.notes.remove(&o.shown.tooth);
                        self.adapted.insert(o.shown.tooth, a);
                    } else if let Some(note) = o.note {
                        self.error = self.error.take().filter(|(t, _)| *t != o.shown.tooth);
                        self.adapted.remove(&o.shown.tooth);
                        self.notes.insert(o.shown.tooth, note);
                    }
                    self.shared.borrow_mut().mesh = Some(o.mesh);
                    self.shown_distances = Some(o.distances);
                    self.shown_exclusions = o.exclusions;
                    self.shown = Some(o.shown);
                }
                Err((tooth, shown, e)) => {
                    self.error = Some((tooth, e));
                    if shown.is_some() {
                        self.failed = shown;
                    }
                }
            }
        }
        let inputs = f.tooth.zip(f.placed).zip(f.jaw);
        let Some(((tooth, (base, mesial)), (jaw_id, jaw))) = inputs else {
            self.wanted = None;
            self.shown = None;
            self.shown_distances = None;
            self.shown_exclusions.clear();
            let mut s = self.shared.borrow_mut();
            s.mesh = None;
            s.disc = None;
            s.set_pick_crown(None);
            return;
        };
        let Some(stamp) = Self::stamp(f.case, f.objects, tooth, &base) else {
            return;
        };
        let antagonist = match antagonist_scan(f.objects, tooth) {
            Some(o) => {
                if self.antagonist.as_ref().is_none_or(|(id, _)| *id != o.id)
                    && let Some(l) = o.loaded()
                {
                    self.antagonist = Some((o.id, Arc::new(l.mesh.clone())));
                }
                self.antagonist.as_ref().map(|(_, m)| m.clone())
            }
            None => None,
        };
        let crown = self
            .adapted
            .get(&tooth)
            .filter(|a| a.stamp == stamp)
            .map_or(base.clone(), |a| a.crown.clone());
        {
            let mut s = self.shared.borrow_mut();
            s.set_pick_crown(Some(&crown));
            s.disc = stamp.contacts.disc;
        }
        let wanted = Shown {
            reference: self.reference,
            tooth,
            crown,
            jaw: jaw_id,
            antagonist: stamp.antagonist,
        };
        if self.shown.as_ref().is_some_and(|s| s != &wanted) {
            self.shown = None;
            self.shown_distances = None;
            self.shown_exclusions.clear();
            self.shared.borrow_mut().mesh = None;
        } else if self.shown.as_ref() == Some(&wanted)
            && self.shown_exclusions != stamp.contacts.exclusions
            && let Some(distances) = self.shown_distances.as_deref()
            && let Ok(recolored) =
                build_colored_mesh(&wanted.crown.mesh, distances, &stamp.contacts.exclusions)
        {
            // Immediate visual feedback while painting or erasing exclusions.
            self.shared.borrow_mut().mesh = Some(Arc::new(recolored));
            self.shown_exclusions = stamp.contacts.exclusions.clone();
        }
        self.wanted = Some(wanted.clone());
        if self.running.is_some() {
            return;
        }
        let auto = self.auto.get(&tooth).is_none_or(|b| !Arc::ptr_eq(b, &base));
        let exclusions = stamp.contacts.exclusions.clone();
        let adapt = if auto || self.adapt_requested {
            let (Some(surface), Some(_)) = (f.surface.clone(), f.prep.as_ref()) else {
                return; // The inner surface is on its way.
            };
            self.adapt_requested = false;
            self.auto.insert(tooth, base.clone());
            let m = &f.case.material;
            let params = BuildParams::new(m.min_occlusal_thickness, m.min_wall_thickness);
            Some((stamp, surface, params))
        } else if self.shown.as_ref() != Some(&wanted) && self.failed.as_ref() != Some(&wanted) {
            None
        } else {
            return;
        };
        let Some(prep) = f.prep else {
            return;
        };
        let tooth_design = f.case.design.teeth.get(&tooth);
        let margin = tooth_design
            .and_then(|t| t.margin.clone())
            .unwrap_or_default();
        let axis = tooth_design
            .and_then(|t| t.insertion_axis)
            .unwrap_or(DVec3::ZERO);
        self.running = Some(adapt.is_some());
        let job = Job {
            shown: wanted,
            adapt,
            exclusions,
            jaw,
            antagonist,
            prep,
            mesial,
            margin,
            axis,
        };
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let tooth = job.shown.tooth;
        let shown = job.adapt.is_none().then(|| job.shown.clone());
        crate::crash::spawn_worker(
            "contacts",
            move || run(job),
            move |result| {
                let _ = tx.send(result.and_then(|r| r).map_err(|e| (tooth, shown, e)));
                if let Some(ctx) = repaint {
                    ctx.request_repaint();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_design::synthetic::{ToothParams, crown_template, prepared_tooth, rounded_box};
    use dentcraft_design::{
        InnerSurfaceParams, adapt_to_neighbours, auto_placement, build_crown, inner_surface,
    };

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn moved(mut mesh: TriMesh, by: DVec3) -> TriMesh {
        for p in &mut mesh.positions {
            *p += by;
        }
        mesh
    }

    /// Clear gap between the crown and each neighbour box, mm.
    const GAP: f64 = 0.3;
    /// Half-extents of the neighbour boxes (mesial, buccolingual, occlusal), mm.
    const BOX: DVec3 = DVec3::new(2.0, 3.0, 4.0);
    /// Height of the boxes' centres, mm.
    const BOX_CENTRE_Z: f64 = 10.0;

    /// The scene of the neighbour tests: a preparation on the origin along +Z (margin radius 4
    /// at height 8) with its base plate and root below the margin and a gum band around the
    /// root, a crown on it, and two rounded-box teeth [`GAP`] mm from the crown's mesial and
    /// distal extremes (±X), merged into one jaw scan.
    struct Scene {
        scan: TriMesh,
        region: Vec<u32>,
        margin: Vec<DVec3>,
        axis: DVec3,
        crown: Crown,
        inner: InnerSurface,
        params: BuildParams,
        /// The crown's outer extremes along the mesial axis: [distal, mesial].
        sides: [f64; 2],
    }

    fn scene() -> Scene {
        let die = prepared_tooth(&ToothParams {
            segments: 128,
            wall_steps: 24,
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
        let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
        let params = BuildParams::new(0.8, 0.5);
        let mut placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        placement.scale.x *= 1.35;
        placement.scale.y *= 1.35;
        placement.scale.z *= 1.12;
        let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        let outer = &crown.mesh.positions[inner.mesh.positions.len()..];
        let left = outer.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let right = outer.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        let mut scan = die.mesh.clone();
        gum_band(&mut scan, 4.5, 6.4, 7.9);
        for centre in [right + GAP + BOX.x, left - GAP - BOX.x] {
            scan.merge(&moved(
                rounded_box(BOX, 0.5, 16).unwrap(),
                DVec3::new(centre, 0.0, BOX_CENTRE_Z),
            ));
        }
        Scene {
            scan,
            region: die.region.clone(),
            margin: die.margin.clone(),
            axis: die.axis,
            crown,
            inner,
            params,
            sides: [left, right],
        }
    }

    /// A gum band (open tube) of `radius` around the root from `z0` up to `z1`, like a gingiva
    /// cuff whose crest sits just below the margin.
    fn gum_band(scan: &mut TriMesh, radius: f64, z0: f64, z1: f64) {
        let n = 128;
        let base = scan.positions.len() as u32;
        for z in [z0, z1] {
            for i in 0..n {
                let a = TAU * i as f64 / n as f64;
                scan.positions
                    .push(DVec3::new(radius * a.cos(), radius * a.sin(), z));
            }
        }
        for i in 0..n as u32 {
            let a = base + i;
            let b = base + (i + 1) % n as u32;
            let (c, d) = (b + n as u32, a + n as u32);
            scan.triangles.extend([[a, b, c], [a, c, d]]);
        }
    }

    #[test]
    fn neighbours_are_only_the_teeth_beside_the_crown() {
        let s = scene();
        let [mesial, distal] = neighbours(
            &s.scan,
            &s.region,
            &s.margin,
            s.axis,
            DVec3::X,
            &s.crown.mesh,
        );
        for (part, facing, [lo, hi]) in [
            (
                mesial.as_ref(),
                s.sides[1] + GAP,
                [s.sides[1] + GAP, s.sides[1] + GAP + 2.0 * BOX.x],
            ),
            (
                distal.as_ref(),
                s.sides[0] - GAP,
                [s.sides[0] - GAP - 2.0 * BOX.x, s.sides[0] - GAP],
            ),
        ] {
            let part = part.expect("the neighbour tooth is found");
            assert!(
                part.positions.iter().any(|p| (p.x - facing).abs() < 0.01),
                "its facing wall, {GAP} mm from the crown"
            );
            for p in &part.positions {
                assert!(
                    p.x >= lo - 0.01
                        && p.x <= hi + 0.01
                        && p.y.abs() <= BOX.y + 0.01
                        && (p.z - BOX_CENTRE_Z).abs() <= BOX.z + 0.01,
                    "{p:?} is not part of the neighbour box"
                );
            }
        }
        // Each side's triangles lie beyond the crown's extreme on that side: nothing of the
        // preparation, its root, the plate or the gum band survived.
        let (m, d) = (mesial.unwrap(), distal.unwrap());
        assert!(m.positions.iter().all(|p| p.x > 0.0));
        assert!(d.positions.iter().all(|p| p.x < 0.0));
    }

    #[test]
    fn the_scene_adapts_to_light_contacts_on_both_sides() {
        let s = scene();
        let [mesial, distal] = neighbours(
            &s.scan,
            &s.region,
            &s.margin,
            s.axis,
            DVec3::X,
            &s.crown.mesh,
        );
        let mut crown = s.crown.clone();
        let report = adapt_to_neighbours(
            &mut crown,
            &s.inner,
            &s.params,
            &AdaptParams::default(),
            mesial.as_ref(),
            distal.as_ref(),
            None,
        )
        .unwrap();
        assert!(
            (report.mesial_contact.unwrap() + 0.02).abs() <= 0.005,
            "{report:?}"
        );
        assert!(
            (report.distal_contact.unwrap() + 0.02).abs() <= 0.005,
            "{report:?}"
        );
    }

    #[test]
    fn a_side_without_a_neighbour_reports_no_neighbour() {
        let s = scene();
        let mut far = s.crown.mesh.clone();
        for p in &mut far.positions {
            p.x += 100.0;
        }
        assert!(
            neighbours(&s.scan, &s.region, &s.margin, s.axis, DVec3::X, &far)
                .iter()
                .all(Option::is_none),
            "nothing near the far crown"
        );
        // A missing neighbour is not an error for the adaptation itself.
        let mut crown = s.crown.clone();
        let report = adapt_to_neighbours(
            &mut crown,
            &s.inner,
            &s.params,
            &AdaptParams::default(),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(report.mesial_contact.is_none() && report.distal_contact.is_none());
        let empty = TriMesh::new(vec![], vec![]);
        let far_bounds = Aabb {
            min: DVec3::splat(100.0),
            max: DVec3::splat(101.0),
        };
        assert!(antagonist_near(&empty, &far_bounds).is_none());
    }

    #[test]
    fn the_grown_margin_takes_the_cuff_and_leaves_the_neighbour() {
        let square = [(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)];
        assert!(inside_grown(&square, (2.0, 2.0), 0.8), "well inside");
        assert!(inside_grown(&square, (4.5, 2.0), 0.8), "0.5 mm outside");
        assert!(!inside_grown(&square, (5.0, 2.0), 0.8), "1.0 mm outside");
        assert!(inside_grown(&square, (2.0, -0.7), 0.8), "below an edge");
        assert!(!inside_grown(&square, (10.0, 10.0), 0.8), "far away");
        assert!(!inside_grown(&[], (2.0, 2.0), 0.8), "no margin");
        assert!(!inside_grown(&square[..2], (2.0, 2.0), 0.8), "degenerate");
    }

    #[test]
    fn the_colour_map_is_white_at_contact_red_inside_and_blue_outside() {
        let white = distance_color(0.0);
        assert!(white[0] > 0.8 && white[1] > 0.8 && white[2] > 0.8);
        let red = distance_color(-0.2);
        assert!(red[0] > red[2]);
        let blue = distance_color(0.5);
        assert!(blue[2] > blue[0]);
        assert_eq!(distance_color(MAP_MIN_MM), red);
    }

    #[test]
    fn the_defaults_match_the_adaptation_defaults() {
        let c = ContactDesign::default();
        let a = AdaptParams::default();
        assert_eq!(c.proximal_contact, a.proximal_contact);
        assert_eq!(c.occlusal_clearance, a.occlusal_clearance);
    }

    #[test]
    fn residual_review_distinguishes_proximal_contact_from_occlusal_clearance() {
        assert!(ContactParam::Proximal.needs_review(-11.710, -0.02));
        assert!(ContactParam::Proximal.needs_review(0.05, -0.02));
        assert!(!ContactParam::Proximal.needs_review(-0.0205, -0.02));
        assert!(!ContactParam::Occlusal.needs_review(0.05, 0.0));
        assert!(ContactParam::Occlusal.needs_review(-0.015, 0.0));
    }

    #[test]
    fn a_parameter_edit_is_one_labelled_undo_step() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = ContactsStep::new(None);
        for v in [-0.03, -0.04, -0.05] {
            step.set_param(
                &mut design,
                &mut history,
                t(36),
                ContactParam::Proximal,
                v,
                true,
            );
        }
        step.end_drag(&mut history);
        assert_eq!(design.teeth[&t(36)].contacts.proximal_contact, -0.05);
        assert_eq!(
            history.undo_label(),
            Some(edit_label(ContactParam::Proximal, -0.05).as_str())
        );
        assert_eq!(
            edit_label(ContactParam::Proximal, -0.05),
            "Set proximal contact -0.05 mm"
        );
        history.undo(&mut design);
        assert!(
            design.teeth.is_empty(),
            "back to the default, the entry goes"
        );
    }

    #[test]
    fn fold_fallback_keeps_original_crown_with_note_and_clears_error() {
        let base = Arc::new(Crown {
            mesh: TriMesh::new(vec![], vec![]),
            margin_vertices: vec![],
            report: dentcraft_design::CrownReport {
                min_thickness: 0.5,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let stamp = Stamp {
            base: base.clone(),
            contacts: ContactDesign::default(),
            jaw: MeshId(1),
            antagonist: None,
        };
        let outcome = adapt_result_to_outcome(
            stamp.clone(),
            (*base).clone(),
            Err(DesignError::CrownIntersection),
        )
        .expect("fold should fall back instead of returning an error");
        let AdaptOutcome::Folded {
            stamp: folded_stamp,
            note,
        } = outcome
        else {
            panic!("expected Folded fallback");
        };
        assert!(folded_stamp == stamp);
        assert_eq!(note, FOLD_FALLBACK_NOTE);

        // Non-fold errors still surface as errors.
        let err = adapt_result_to_outcome(
            stamp.clone(),
            (*base).clone(),
            Err(DesignError::InvalidCrownSurface),
        );
        assert!(err.is_err());

        // Receiving a Folded outcome clears any prior error, drops any stale adaptation,
        // keeps the distance map, and exposes the note on the card.
        let mut step = ContactsStep::new(None);
        step.error = Some((t(36), "old error".to_owned()));
        step.auto.insert(t(36), base.clone());
        let shown = Shown {
            reference: MapReference::All,
            tooth: t(36),
            crown: base.clone(),
            jaw: MeshId(1),
            antagonist: None,
        };
        let empty_mesh = Arc::new(TriMesh::new(vec![], vec![]));
        let mesh = Arc::new(MeshData::from_mesh(&empty_mesh));
        step.tx
            .send(Ok(Outcome {
                map_available: true,
                shown: shown.clone(),
                mesh,
                distances: vec![],
                exclusions: vec![],
                adapted: None,
                note: Some((stamp.clone(), note.clone())),
            }))
            .unwrap();
        let mut case = Case::new("test");
        let mut history = History::default();
        let objects = vec![crate::objects::SceneObject {
            id: MeshId(1),
            name: "lower.stl".to_owned(),
            path: std::path::PathBuf::from("lower.stl"),
            role: ScanRole::Lower,
            color: [200, 200, 200],
            visible: true,
            opacity: 1.0,
            auto_hidden: false,
            state: crate::objects::ObjectState::Ready(Box::new(crate::loader::Loaded {
                mesh: (*empty_mesh).clone(),
                bvh: Bvh::build(&empty_mesh),
                render: Arc::new(MeshData::from_mesh(&empty_mesh)),
            })),
        }];
        step.update(StepFrame {
            case: &mut case,
            history: &mut history,
            objects: &objects,
            tooth: Some(t(36)),
            placed: Some((base.clone(), DVec3::X)),
            surface: None,
            prep: None,
            jaw: Some((MeshId(1), empty_mesh)),
        });
        assert!(step.adapted(&case, &objects, t(36), &base).is_none());
        let card = step.card(&case, &objects, t(36), Some(&base), None);
        assert_eq!(card.error, None);
        assert_eq!(card.note.as_deref(), Some(FOLD_FALLBACK_NOTE));
        assert_eq!(card.map_available, Some(true));

        // Changing a contact target invalidates the stamp and clears the stale note.
        case.design
            .teeth
            .entry(t(36))
            .or_default()
            .contacts
            .proximal_contact = -0.05;
        let updated = step.card(&case, &objects, t(36), Some(&base), None);
        assert_eq!(updated.note, None);
    }

    #[test]
    fn mode_exclusions_and_cutting_disc_are_undoable() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = ContactsStep::new(None);
        let tooth = t(36);

        // G6a: adaptation mode toggle.
        step.set_mode(&mut design, &mut history, tooth, ContactAdaptMode::PlainCut);
        assert_eq!(
            design.teeth[&tooth].contacts.mode,
            ContactAdaptMode::PlainCut
        );
        history.undo(&mut design);
        assert!(design.teeth.is_empty());

        // G6c: paint stroke merges into one undo step, erase removes touched dabs, clear empties.
        let group = step.drag_group(DragKind::Brush, true, &mut history);
        apply_brush_dab(
            &mut design,
            &mut history,
            tooth,
            DVec3::new(1.0, 0.0, 0.0),
            1.5,
            false,
            group,
        );
        apply_brush_dab(
            &mut design,
            &mut history,
            tooth,
            DVec3::new(3.0, 0.0, 0.0),
            1.5,
            false,
            group,
        );
        step.end_drag(&mut history);
        assert_eq!(design.teeth[&tooth].contacts.exclusions.len(), 2);
        apply_brush_dab(
            &mut design,
            &mut history,
            tooth,
            DVec3::new(1.0, 0.0, 0.0),
            1.0,
            true,
            None,
        );
        assert_eq!(design.teeth[&tooth].contacts.exclusions.len(), 1);
        step.clear_exclusions(&mut design, &mut history, tooth);
        assert!(design.teeth.is_empty());
        history.undo(&mut design);
        assert_eq!(design.teeth[&tooth].contacts.exclusions.len(), 1);

        // G6d: placing, flipping, aligning, adjusting and removing cutting disc.
        let crown = TriMesh::new(
            vec![
                DVec3::new(-4.0, 0.0, 2.0),
                DVec3::new(4.5, 0.0, 2.0),
                DVec3::new(0.0, 3.0, 5.0),
            ],
            vec![[0, 1, 2]],
        );
        design.teeth.entry(tooth).or_default().insertion_axis = Some(DVec3::Z);
        step.place_disc(&mut design, &mut history, tooth, &crown, DVec3::X, true);
        let placed = design.teeth[&tooth].contacts.disc.unwrap();
        assert_eq!(placed.center, [4.5, 0.0, 2.0]);
        assert_eq!(placed.normal, [1.0, 0.0, 0.0]);
        step.flip_disc(&mut design, &mut history, tooth);
        assert_eq!(
            design.teeth[&tooth].contacts.disc.unwrap().normal,
            [-1.0, 0.0, 0.0]
        );
        step.set_disc_gap(&mut design, &mut history, tooth, 0.12, false);
        assert!((design.teeth[&tooth].contacts.disc.unwrap().gap - 0.12).abs() < 1e-9);
        step.set_disc_radius(&mut design, &mut history, tooth, 7.0, false);
        assert!((design.teeth[&tooth].contacts.disc.unwrap().radius - 7.0).abs() < 1e-9);
        step.remove_disc(&mut design, &mut history, tooth);
        assert!(design.teeth[&tooth].contacts.disc.is_none());
    }

    #[test]
    fn slide_along_line_tracks_ray_and_rejects_parallel() {
        let t =
            slide_along_line(DVec3::ZERO, DVec3::X, DVec3::new(3.0, 5.0, 0.0), -DVec3::Y).unwrap();
        assert!((t - 3.0).abs() < 1e-9, "{t}");
        let tilted = slide_along_line(
            DVec3::ZERO,
            DVec3::X,
            DVec3::new(0.0, 5.0, 0.0),
            DVec3::new(1.0, -1.0, 0.0),
        )
        .unwrap();
        assert!((tilted - 5.0).abs() < 1e-9, "{tilted}");
        assert!(slide_along_line(DVec3::ZERO, DVec3::X, DVec3::ZERO, DVec3::X).is_none());
        assert!(slide_along_line(DVec3::ZERO, DVec3::ZERO, DVec3::ZERO, DVec3::Y).is_none());
    }

    #[test]
    fn exclusion_tint_is_green_and_distinct_from_distance_map() {
        let red = distance_color(-0.1);
        let tinted = tint_excluded(red);
        assert!(tinted[1] > tinted[0] && tinted[1] > tinted[2], "{tinted:?}");
    }
}
