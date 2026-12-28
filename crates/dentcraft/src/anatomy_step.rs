//! The Anatomy step: a library crown placed over the tooth's inner surface and thickened to the
//! material's minimums. The user scales and wears its shape, turns it about the insertion axis and
//! nudges it; every change is an undoable edit of the tooth's [`AnatomyDesign`]. The crown is
//! built on a worker whenever the inner surface or the anatomy changes (latest request wins) and
//! drawn as its own opaque mesh; the inner surface is hidden in this step.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_anatomy::{
    CrownParams as ShapeParams, CrownTemplate, RadialRepair, ToothLibrary, crown,
};
use dentcraft_case::{
    AnatomyDesign, Arch, Case, Design, Fdi, JawFrame, Material, RestorationKind, ToothDesign,
    ToothType,
};
use dentcraft_design::{
    Crown, CrownBuildLimit, CrownDragMode, CrownParams as BuildParams, CrownPlacement, CrownReport,
    CrownTransform, DesignError, DragView, InnerSurface, RotationDrag, auto_placement, build_crown,
    drag_transform, ray_plane_intersection, view_plane_nudge,
};
use dentcraft_mesh::Bvh;
use dentcraft_render::{DrawItem, MeshData, MeshId};
use eframe::egui;
use glam::DVec3;

use crate::history::{EditGroup, History};
use crate::inner_step::describe;
use crate::theme::Palette;
use crate::tools::{DragContext, Tool, WorldLabel, rgb};
use crate::workflow_panel::AnatomyCard;

/// Name of the anatomy tool.
pub const ANATOMY: &str = "Anatomy";
/// Undo label of "Reset".
pub const RESET_LABEL: &str = "Reset crown anatomy";
/// Distance one panel offset nudge moves the crown, in millimetres.
pub const NUDGE_MM: f64 = 0.1;
/// Distance one arrow-key nudge moves the crown on the view plane, in millimetres.
pub const ARROW_NUDGE_MM: f64 = 0.05;
/// Renderer id of the crown mesh, clear of the scans' and the inner surface's ids.
const MESH: MeshId = MeshId(u64::MAX - 2);
/// First edit group of this step's drags, clear of the other steps' groups.
const FIRST_GROUP: u64 = 1 << 40;

/// One slider of the Anatomy step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnatomyParam {
    Width,
    Depth,
    Height,
    CuspHeight,
    Wear,
    Rotation,
}

impl AnatomyParam {
    pub const ALL: [Self; 6] = [
        Self::Width,
        Self::Depth,
        Self::Height,
        Self::CuspHeight,
        Self::Wear,
        Self::Rotation,
    ];

    /// Panel label.
    pub fn name(self) -> &'static str {
        match self {
            Self::Width => "Width (MD)",
            Self::Depth => "Depth (BL)",
            Self::Height => "Height",
            Self::CuspHeight => "Cusp height",
            Self::Wear => "Wear",
            Self::Rotation => "Rotation",
        }
    }

    /// Unit shown after the value.
    pub fn unit(self) -> &'static str {
        match self {
            Self::Rotation => "°",
            _ => " %",
        }
    }

    /// Values the panel accepts, in shown units (percent or degrees).
    pub fn range(self) -> RangeInclusive<f64> {
        match self {
            Self::Width | Self::Depth | Self::Height => 50.0..=200.0,
            Self::CuspHeight => 30.0..=200.0,
            Self::Wear => 0.0..=100.0,
            Self::Rotation => -90.0..=90.0,
        }
    }

    /// Shown units per stored unit: factors show as percent, the rotation as degrees.
    fn scale(self) -> f64 {
        match self {
            Self::Rotation => 1.0,
            _ => 100.0,
        }
    }

    fn slot(self, a: &mut AnatomyDesign) -> &mut f64 {
        match self {
            Self::Width => &mut a.mesiodistal,
            Self::Depth => &mut a.buccolingual,
            Self::Height => &mut a.height,
            Self::CuspHeight => &mut a.cusp_height,
            Self::Wear => &mut a.wear,
            Self::Rotation => &mut a.rotation_deg,
        }
    }

    /// The parameter's value in `a`, in shown units.
    pub fn get(self, a: &AnatomyDesign) -> f64 {
        *self.slot(&mut a.clone()) * self.scale()
    }

    /// `value` (shown units) rounded to whole units and clamped to the range.
    fn round(self, value: f64) -> f64 {
        let r = self.range();
        value.round().clamp(*r.start(), *r.end())
    }
}

/// Undo label of setting `param` to `value` in shown units ("Set crown width 105 %").
pub fn edit_label(param: AnatomyParam, value: f64) -> String {
    let what = match param {
        AnatomyParam::Width => "crown width",
        AnatomyParam::Depth => "crown depth",
        AnatomyParam::Height => "crown height",
        AnatomyParam::CuspHeight => "cusp height",
        AnatomyParam::Wear => "wear",
        AnatomyParam::Rotation => {
            return format!("Rotate crown {}°", crate::widgets::fmt_mm(value, 0));
        }
    };
    format!("Set {what} {value:.0} %")
}

/// The library template's shape factors for an anatomy design.
pub fn shape_params(a: &AnatomyDesign) -> ShapeParams {
    ShapeParams {
        mesiodistal: a.mesiodistal,
        buccolingual: a.buccolingual,
        height: a.height,
        wear: a.wear,
        cusp_height: a.cusp_height,
    }
}

/// +1 where the template's +X is the tooth's mesial direction (quadrants 1 and 3), -1 where the
/// template is mirrored and its +X is distal (quadrants 2 and 4).
fn template_sign(tooth: Fdi) -> f64 {
    if tooth.quadrant().is_multiple_of(2) {
        -1.0
    } else {
        1.0
    }
}

/// The direction the template's +X should take (the `mesial` of a [`CrownPlacement`]), from the
/// jaw's forward direction and the tooth's insertion axis.
///
/// Up (towards the skull) is the axis for a lower tooth and its reverse for an upper one, and
/// the patient's right is `forward × up`. The tooth's mesial direction is towards the midline
/// (left for a right-side tooth, right for a left-side one) for incisors, forward for premolars
/// and molars, and halfway between for canines, which sit at the corner of the arch. Teeth of
/// quadrants 2 and 4 use mirrored templates, so their template +X is the distal direction.
/// `None` when the directions are degenerate (forward along the axis).
pub fn template_x_hint(tooth: Fdi, axis: DVec3, forward: DVec3) -> Option<DVec3> {
    let forward = forward.try_normalize()?;
    let up = if tooth.arch() == Arch::Upper {
        -axis
    } else {
        axis
    };
    let right = forward.cross(up).try_normalize()?;
    let right_side = matches!(tooth.quadrant(), 1 | 4 | 5 | 8);
    let midline = if right_side { -right } else { right };
    let mesial = match tooth.tooth_type() {
        ToothType::Incisor => midline,
        ToothType::Canine => midline + forward,
        ToothType::Premolar | ToothType::Molar => forward,
    };
    (mesial * template_sign(tooth)).try_normalize()
}

/// `v` turned by `angle` radians about the unit `axis` (right-handed).
fn rotate(v: DVec3, axis: DVec3, angle: f64) -> DVec3 {
    let (s, c) = angle.sin_cos();
    v * c + axis.cross(v) * s + axis * axis.dot(v) * (1.0 - c)
}

/// The user's rotation and offset applied to an automatic placement. The crown turns by
/// `rotation_deg` about the placement's occlusal axis through its origin (counter-clockwise seen
/// from the occlusal side), then moves by `offset` along the tooth's mesial, facial and occlusal
/// directions. The default anatomy returns `p` unchanged.
pub fn adjust(p: CrownPlacement, tooth: Fdi, a: &AnatomyDesign) -> CrownPlacement {
    let z = p.occlusal.normalize_or_zero();
    let mesial = rotate(p.mesial, z, a.rotation_deg.to_radians());
    let x = (mesial - z * mesial.dot(z)).normalize_or_zero();
    let [m, f, o] = a.offset;
    let origin = p.origin + x * (m * template_sign(tooth)) + z.cross(x) * f + z * o;
    CrownPlacement {
        origin,
        mesial,
        ..p
    }
}

/// Drops `tooth`'s entry when nothing is left in it.
fn prune(design: &mut Design, tooth: Fdi) {
    if design
        .teeth
        .get(&tooth)
        .is_some_and(|t| *t == Default::default())
    {
        design.teeth.remove(&tooth);
    }
}

/// Sets `param` of `tooth` to `value` (shown units, rounded and clamped) and records the edit.
/// Edits in the same open `group` (a drag) merge.
pub fn set_param(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    param: AnatomyParam,
    value: f64,
    group: Option<EditGroup>,
) {
    let value = param.round(value);
    let before = design.clone();
    *param.slot(&mut design.teeth.entry(tooth).or_default().anatomy) = value / param.scale();
    prune(design, tooth);
    history.record(&edit_label(param, value), before, design, group);
}

/// Undo label of moving the crown by `delta` mm along offset axis `axis` (0 mesial, 1 facial,
/// 2 occlusal).
pub fn nudge_label(axis: usize, delta: f64) -> String {
    let names = [
        ["mesially", "distally"],
        ["facially", "lingually"],
        ["occlusally", "cervically"],
    ];
    let name = names[axis.min(2)][usize::from(delta < 0.0)];
    format!("Move crown {name} {:.1} mm", delta.abs())
}

/// Moves the crown of `tooth` by `delta` mm along offset axis `axis` and records the edit.
pub fn nudge(design: &mut Design, history: &mut History, tooth: Fdi, axis: usize, delta: f64) {
    let before = design.clone();
    let offset = &mut design.teeth.entry(tooth).or_default().anatomy.offset[axis.min(2)];
    *offset = ((*offset + delta) * 1000.0).round() / 1000.0;
    prune(design, tooth);
    history.record(&nudge_label(axis, delta), before, design, None);
}

/// Puts the crown of `tooth` back to the library shape and the automatic placement.
pub fn reset(design: &mut Design, history: &mut History, tooth: Fdi) {
    let before = design.clone();
    if let Some(t) = design.teeth.get_mut(&tooth) {
        t.anatomy = AnatomyDesign::default();
    }
    prune(design, tooth);
    history.record(RESET_LABEL, before, design, None);
}

/// Turns "Keep minimum thickness" on or off for `tooth` and records the edit.
pub fn set_keep_min_thickness(design: &mut Design, history: &mut History, tooth: Fdi, on: bool) {
    let before = design.clone();
    design
        .teeth
        .entry(tooth)
        .or_default()
        .anatomy
        .keep_min_thickness = on;
    prune(design, tooth);
    let label = if on {
        "Keep minimum thickness"
    } else {
        "Allow below minimum thickness"
    };
    history.record(label, before, design, None);
}

/// Undo label of a direct viewport crown drag in `mode`.
pub fn drag_label(mode: CrownDragMode) -> &'static str {
    match mode {
        CrownDragMode::Move => "Move crown",
        CrownDragMode::Rotate => "Rotate crown",
        CrownDragMode::ScaleUniform => "Scale crown",
        CrownDragMode::ScaleDirectional => "Scale crown along direction",
    }
}

/// Applies a world-space [`CrownTransform`] (translation, rotation about the insertion axis
/// through the crown's current position, and local-axis scale) to `start`, keeping the crown's
/// world origin fixed when rotating and clamping to the Anatomy step's parameter limits.
pub fn apply_transform_to_anatomy(
    start: AnatomyDesign,
    mesial: DVec3,
    facial: DVec3,
    occlusal: DVec3,
    transform: CrownTransform,
) -> AnatomyDesign {
    let z = occlusal.normalize_or_zero();
    let m_axis = mesial.normalize_or_zero();
    let f_axis = facial.normalize_or_zero();
    if z == DVec3::ZERO || m_axis == DVec3::ZERO || f_axis == DVec3::ZERO {
        return start;
    }
    let round_mm = |v: f64| ((v * 1000.0).round() / 1000.0) + 0.0;
    let round_deg = |v: f64| ((v * 10.0).round() / 10.0) + 0.0;
    let new_rot =
        round_deg((start.rotation_deg + transform.rotation_rad.to_degrees()).clamp(-90.0, 90.0));
    let delta_rad = (new_rot - start.rotation_deg).to_radians();

    let [m0, f0, o0] = start.offset;
    let world_offset = m_axis * m0 + f_axis * f0 + z * o0 + transform.translation;
    let m_new = rotate(m_axis, z, delta_rad);
    let f_new = rotate(f_axis, z, delta_rad);
    let offset = [
        round_mm(world_offset.dot(m_new)),
        round_mm(world_offset.dot(f_new)),
        round_mm(world_offset.dot(z)),
    ];

    let s = transform.scale;
    let (mesiodistal, buccolingual, height) =
        if (s.x - s.y).abs() < 1e-12 && (s.y - s.z).abs() < 1e-12 {
            let min_base = start.mesiodistal.min(start.buccolingual).min(start.height);
            let max_base = start.mesiodistal.max(start.buccolingual).max(start.height);
            let lo = if min_base > 0.0 { 0.5 / min_base } else { 1.0 };
            let hi = if max_base > 0.0 { 2.0 / max_base } else { 1.0 };
            let factor = if lo <= hi { s.x.clamp(lo, hi) } else { s.x };
            (
                round_mm((start.mesiodistal * factor).clamp(0.5, 2.0)),
                round_mm((start.buccolingual * factor).clamp(0.5, 2.0)),
                round_mm((start.height * factor).clamp(0.5, 2.0)),
            )
        } else {
            (
                round_mm((start.mesiodistal * s.x).clamp(0.5, 2.0)),
                round_mm((start.buccolingual * s.y).clamp(0.5, 2.0)),
                round_mm((start.height * s.z).clamp(0.5, 2.0)),
            )
        };
    AnatomyDesign {
        mesiodistal,
        buccolingual,
        height,
        rotation_deg: new_rot,
        offset,
        ..start
    }
}

/// Everything the crown depends on.
#[derive(Clone)]
struct Key {
    tooth: Fdi,
    surface: Arc<InnerSurface>,
    anatomy: AnatomyDesign,
    forward: Option<DVec3>,
    min_occlusal: f64,
    min_wall: f64,
}

impl PartialEq for Key {
    fn eq(&self, o: &Self) -> bool {
        self.tooth == o.tooth
            && Arc::ptr_eq(&self.surface, &o.surface)
            && self.anatomy == o.anatomy
            && self.forward == o.forward
            && self.min_occlusal == o.min_occlusal
            && self.min_wall == o.min_wall
    }
}

/// What a crown was built from in the case: the tooth's design, the material and the jaw frame.
/// A crown whose stamp no longer matches the case is out of date.
#[derive(Clone, Debug, PartialEq)]
struct Stamp {
    tooth: Option<ToothDesign>,
    material: Material,
    jaw: Option<JawFrame>,
}

impl Stamp {
    fn of(case: &Case, tooth: Fdi) -> Self {
        // The contact targets and pontic base do not shape this crown: later steps adapt a copy.
        // Nor do the margin's handles, only the margin itself.
        let tooth = case
            .design
            .teeth
            .get(&tooth)
            .map(|t| ToothDesign {
                contacts: Default::default(),
                margin_controls: Vec::new(),
                pontic_base: Default::default(),
                ..t.clone()
            })
            .filter(|t| *t != ToothDesign::default());
        Self {
            tooth,
            material: case.material.clone(),
            jaw: case.design.jaw_frame,
        }
    }
}

/// Placement frame of the built crown in world space, used for viewport drags and arrow nudges.
#[derive(Clone, Copy, Debug)]
struct CrownFrame {
    pivot: DVec3,
    mesial: DVec3,
    facial: DVec3,
    occlusal: DVec3,
    radius: f64,
    /// `AnatomyDesign::rotation_deg` this frame's `mesial`/`facial` axes were built for.
    rotation_deg: f64,
}

impl CrownFrame {
    fn rotated_by(self, delta_rad: f64, translation: DVec3) -> Self {
        Self {
            pivot: self.pivot + translation,
            mesial: rotate(self.mesial, self.occlusal, delta_rad),
            facial: rotate(self.facial, self.occlusal, delta_rad),
            rotation_deg: self.rotation_deg + delta_rad.to_degrees(),
            ..self
        }
    }

    /// `(mesial, facial, occlusal)` rotated to match `rotation_deg`, so nudges and drags stay
    /// aligned with the current design even before a pending rebuild finishes.
    fn axes_at_rotation(self, rotation_deg: f64) -> (DVec3, DVec3, DVec3) {
        let z = self.occlusal.normalize_or_zero();
        let delta_rad = (rotation_deg - self.rotation_deg).to_radians();
        (
            rotate(self.mesial, z, delta_rad),
            rotate(self.facial, z, delta_rad),
            z,
        )
    }
}

struct Outcome {
    key: Key,
    stamp: Stamp,
    mesh: Arc<MeshData>,
    crown: Arc<Crown>,
    bvh: Arc<Bvh>,
    inner_vertices: usize,
    frame: CrownFrame,
    /// The tooth's mesial direction as placed, perpendicular to the crown's occlusal axis.
    mesial: DVec3,
    /// Whether the crown was built from the loaded tooth library rather than the parametric tooth.
    used_library: bool,
    /// A placement adjustment or a fallback from the user's library.
    note: Option<String>,
}

/// Whether a library fit should try the next lifted or turned placement: every failure an
/// axial lift can clear, plus outlines a rotation about the insertion axis may resolve.
fn is_fit_retryable(e: &DesignError) -> bool {
    retries_with_lift(e)
        || matches!(
            e,
            DesignError::UnsupportedCrownOutline | DesignError::InvalidCrownSurface
        )
}

/// The world placement frame of `built`, placed at `p`, for viewport drags and arrow nudges.
fn frame_of(built: &Crown, p: CrownPlacement, tooth: Fdi, rotation_deg: f64) -> CrownFrame {
    let z = p.occlusal.normalize_or_zero();
    let template_x = (p.mesial - z * p.mesial.dot(z)).normalize_or_zero();
    let bounds = built.mesh.bounds();
    CrownFrame {
        pivot: bounds.map_or(p.origin, |b| b.center()),
        mesial: (template_x * template_sign(tooth)).normalize_or_zero(),
        facial: z.cross(template_x).normalize_or_zero(),
        occlusal: z,
        radius: bounds.map_or(4.0, |b| (b.size().length() * 0.25).max(3.5)),
        rotation_deg,
    }
}

fn run(key: Key, stamp: Stamp, source: &LibrarySource) -> Result<Outcome, String> {
    let params = shape_params(&key.anatomy);
    let (built, frame, note, used_library) = if source.serves(key.tooth) {
        let attempt = template_for(source, key.tooth, &params).and_then(|(template, repair)| {
            let (built, frame, fit_note) = fit(&key, &template, true).map_err(describe)?;
            let note = match (fit_note, repair.note()) {
                (Some(a), Some(b)) => Some(format!("{a} {b}")),
                (a, b) => a.or(b),
            };
            Ok((built, frame, note, true))
        });
        match attempt {
            Ok(fitted) => fitted,
            // A library tooth whose shape the fit cannot follow on this preparation: design the
            // crown from DentCraft's parametric tooth as the last resort, and say so.
            Err(reason) => {
                let (built, frame, _) =
                    fit(&key, &crown(key.tooth, &params), false).map_err(describe)?;
                let note = format!(
                    "The library's tooth {} could not be fitted here ({}), so this crown uses \
                     DentCraft's parametric tooth.",
                    key.tooth,
                    reason.trim_end_matches('.').to_lowercase()
                );
                (built, frame, Some(note), false)
            }
        }
    } else {
        let (template, _) = template_for(source, key.tooth, &params)?;
        let (built, frame, note) = fit(&key, &template, false).map_err(describe)?;
        (built, frame, note, false)
    };
    let bvh = Arc::new(Bvh::build(&built.mesh));
    let inner_vertices = key.surface.mesh.positions.len();
    let mesial = frame.mesial;
    let note = match (note, build_params(&key).1) {
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (a, b) => a.or(b),
    };
    Ok(Outcome {
        mesh: Arc::new(MeshData::from_mesh(&built.mesh)),
        crown: Arc::new(built),
        bvh,
        inner_vertices,
        frame,
        mesial,
        used_library,
        note,
        stamp,
        key,
    })
}

/// Whether a rigid-seating build failure should be retried with an axial lift. The retries are
/// bounded by their fixed number and each build's own counted limits, never by the clock; a
/// build stopped by its time limit is not retried.
fn retries_with_lift(err: &DesignError) -> bool {
    matches!(
        err,
        DesignError::CrownIntersection
            | DesignError::CrownThickness { .. }
            | DesignError::CrownBuildBudget {
                limit: CrownBuildLimit::Work { .. }
                    | CrownBuildLimit::FaceSize
                    | CrownBuildLimit::Displacement,
                ..
            }
    )
}

/// The crown build parameters for the key's material, and a note when its minimum is thinner
/// than the cervical ledge and the ledge was reduced to fit it.
fn build_params(key: &Key) -> (BuildParams, Option<String>) {
    let (params, reduced) = BuildParams::with_capped_ledge(key.min_occlusal, key.min_wall, None);
    let note = reduced.map(|requested| {
        format!(
            "Cervical ledge reduced from {requested:.2} to {:.2} mm to match the material \
             minimum.",
            params.margin_thickness
        )
    });
    (params, note)
}

/// Places `template` on the key's inner surface and builds the crown, with its world placement
/// frame.
fn fit(
    key: &Key,
    template: &CrownTemplate,
    preserve_dimensions: bool,
) -> Result<(Crown, CrownFrame, Option<String>), DesignError> {
    let inner = &*key.surface;
    let axis = inner.axis.normalize_or_zero();
    let hint = key
        .forward
        .and_then(|f| template_x_hint(key.tooth, inner.axis, f));
    let base = auto_placement(inner, &template.mesh, &template.cervical, inner.axis, hint);
    let rigid = if preserve_dimensions {
        dentcraft_design::original_size_placement(
            inner,
            &template.mesh,
            &template.cervical,
            inner.axis,
            hint,
            key.min_occlusal,
        )
    } else {
        base
    };
    let relief = if preserve_dimensions {
        base.origin - rigid.origin
    } else {
        DVec3::ZERO
    };
    let placement = adjust(rigid, key.tooth, &key.anatomy);
    let (mut params, _) = build_params(key);
    params.keep_min_thickness = key.anatomy.keep_min_thickness;
    let try_build = |candidate: CrownPlacement| {
        build_crown(
            inner,
            &template.mesh,
            &template.cervical,
            candidate,
            &params,
        )
        .map(|built| {
            let frame = frame_of(&built, candidate, key.tooth, key.anatomy.rotation_deg);
            (built, frame)
        })
    };

    let first_err = match try_build(placement) {
        Ok((built, frame)) => return Ok((built, frame, None)),
        Err(e) if !preserve_dimensions || !is_fit_retryable(&e) => return Err(e),
        Err(e) => e,
    };

    // Tier 2: retain library dimensions and relax only axial translation — first back toward
    // the margin plane when deeply seated, then up to 2 mm higher for short or steep crowns.
    let mut lift_base = placement.origin;
    if relief.dot(axis) > 0.0 {
        for fraction in [0.25, 0.5, 0.75, 1.0] {
            let mut candidate = placement;
            candidate.origin += relief * fraction;
            match try_build(candidate) {
                Ok((built, frame)) => {
                    let lift = (candidate.origin - placement.origin).dot(axis).max(0.0);
                    let note = (lift > 0.01).then(|| {
                        format!(
                            "Library dimensions retained. Raised {lift:.2} mm to avoid a \
                             cervical fold; check occlusion."
                        )
                    });
                    return Ok((built, frame, note));
                }
                Err(e) if !is_fit_retryable(&e) => return Err(e),
                Err(_) => {}
            }
        }
        lift_base = placement.origin + relief;
    }
    for extra in [0.5, 1.0, 2.0] {
        let mut candidate = placement;
        candidate.origin = lift_base + axis * extra;
        match try_build(candidate) {
            Ok((built, frame)) => {
                let lift = (candidate.origin - placement.origin).dot(axis).max(0.0);
                let note = format!(
                    "Library dimensions retained. Raised {lift:.2} mm to avoid a cervical fold; \
                     check occlusion."
                );
                return Ok((built, frame, Some(note)));
            }
            Err(e) if !is_fit_retryable(&e) => return Err(e),
            Err(_) => {}
        }
    }

    // Tier 3: retain library dimensions and allow a bounded rotation around the insertion axis
    // (canines at arch corners often sit rotated relative to the nominal 45° hint).
    for deg in [-15.0_f64, 15.0, -30.0, 30.0] {
        let mut candidate = placement;
        candidate.origin = lift_base;
        candidate.mesial = rotate(candidate.mesial, axis, deg.to_radians());
        match try_build(candidate) {
            Ok((built, frame)) => {
                let lift = (candidate.origin - placement.origin).dot(axis).max(0.0);
                let note = if lift > 0.01 {
                    format!(
                        "Library dimensions retained. Raised {lift:.2} mm and turned {deg:+.0}° \
                         to fit the preparation; check alignment and occlusion."
                    )
                } else {
                    format!(
                        "Library dimensions retained. Turned {deg:+.0}° to fit the preparation; \
                         check alignment."
                    )
                };
                return Ok((built, frame, Some(note)));
            }
            Err(e) if !is_fit_retryable(&e) => return Err(e),
            Err(_) => {}
        }
    }

    // Never resize the library anatomy: keep library dimensions with rigid seating only, and
    // let `run` fall back to the parametric tooth with a note when rigid placement cannot fit.
    Err(first_err)
}

#[derive(Clone, Copy, Debug)]
enum DragRequest {
    Set {
        anatomy: AnatomyDesign,
        mode: CrownDragMode,
    },
    End,
}

struct ActiveDrag {
    mode: CrownDragMode,
    start_hit: DVec3,
    rotation: Option<RotationDrag>,
    start_anatomy: AnatomyDesign,
    start_frame: CrownFrame,
    preview_base: Option<(Arc<Crown>, usize)>,
    label: Option<(DVec3, String)>,
}

fn drag_view(frame: &CrownFrame, ctx: &DragContext) -> DragView {
    DragView {
        pivot: frame.pivot,
        axes: [frame.mesial, frame.facial, frame.occlusal],
        view_right: ctx.view_right,
        view_up: ctx.view_up,
        view_forward: ctx.view_forward,
        reference_radius: frame.radius,
    }
}

#[derive(Default)]
struct Shared {
    mesh: Option<Arc<MeshData>>,
    /// A colour-mapped crown drawn in place of `mesh` while a viewport colour map is on.
    color_override: Option<Arc<MeshData>>,
    preview: Option<Arc<MeshData>>,
    pick: Option<(Arc<Crown>, Arc<Bvh>, usize)>,
    frame: Option<CrownFrame>,
    anatomy: AnatomyDesign,
    active_drag: Option<ActiveDrag>,
    requests: Vec<DragRequest>,
}

fn preview_mesh(
    crown: &Crown,
    inner_vertices: usize,
    frame: &CrownFrame,
    transform: CrownTransform,
) -> Option<Arc<MeshData>> {
    let mut mesh = crown.mesh.clone();
    let axes = [frame.mesial, frame.facial, frame.occlusal];
    for p in mesh.positions.iter_mut().skip(inner_vertices) {
        *p = transform.apply_point(*p, frame.pivot, axes).ok()?;
    }
    Some(Arc::new(MeshData::from_mesh(&mesh)))
}

/// The viewport tool of the Anatomy step: draws the crown and lets the user move, rotate and
/// scale it directly by dragging in the viewport.
pub struct AnatomyTool {
    shared: Rc<RefCell<Shared>>,
}

impl Tool for AnatomyTool {
    fn name(&self) -> &'static str {
        ANATOMY
    }

    fn picks_surface(&self) -> bool {
        false
    }

    fn wants_surface_drag(&self, ray: (DVec3, DVec3)) -> bool {
        let s = self.shared.borrow();
        let Some((crown, bvh, _)) = &s.pick else {
            return false;
        };
        bvh.raycast(&crown.mesh, ray.0, ray.1).is_some()
    }

    fn surface_drag_start(&mut self, ctx: &DragContext) {
        let mut s = self.shared.borrow_mut();
        let Some(frame) = s.frame else { return };
        let (mesial, facial, occlusal) = frame.axes_at_rotation(s.anatomy.rotation_deg);
        let start_frame = CrownFrame {
            mesial,
            facial,
            occlusal,
            rotation_deg: s.anatomy.rotation_deg,
            ..frame
        };
        let Some(start_hit) =
            ray_plane_intersection(ctx.ray.0, ctx.ray.1, start_frame.pivot, ctx.view_forward)
        else {
            return;
        };
        let mode = CrownDragMode::from_modifiers(ctx.ctrl, ctx.shift);
        let view = drag_view(&start_frame, ctx);
        let rotation = (mode == CrownDragMode::Rotate)
            .then(|| RotationDrag::start(start_hit, &view))
            .flatten();
        let preview_base = s.pick.as_ref().map(|(c, _, n)| (c.clone(), *n));
        s.active_drag = Some(ActiveDrag {
            mode,
            start_hit,
            rotation,
            start_anatomy: s.anatomy,
            start_frame,
            preview_base,
            label: None,
        });
    }

    fn surface_drag(&mut self, ctx: &DragContext) {
        let mut guard = self.shared.borrow_mut();
        let s = &mut *guard;
        let current_anatomy = s.anatomy;
        let pick_base = s.pick.as_ref().map(|(c, _, n)| (c.clone(), *n));
        let Some(active) = s.active_drag.as_mut() else {
            return;
        };
        let Some(curr_hit) = ray_plane_intersection(
            ctx.ray.0,
            ctx.ray.1,
            active.start_frame.pivot,
            ctx.view_forward,
        ) else {
            return;
        };
        let new_mode = CrownDragMode::from_modifiers(ctx.ctrl, ctx.shift);
        if new_mode != active.mode {
            // Re-anchor smoothly when modifiers change mid-drag.
            let delta_rad =
                (current_anatomy.rotation_deg - active.start_anatomy.rotation_deg).to_radians();
            let f0 = active.start_frame;
            let [m0, fa0, o0] = active.start_anatomy.offset;
            let [m1, fa1, o1] = current_anatomy.offset;
            let m_new = rotate(f0.mesial, f0.occlusal, delta_rad);
            let fa_new = rotate(f0.facial, f0.occlusal, delta_rad);
            let w0 = f0.mesial * m0 + f0.facial * fa0 + f0.occlusal * o0;
            let w1 = m_new * m1 + fa_new * fa1 + f0.occlusal * o1;
            active.start_frame = f0.rotated_by(delta_rad, w1 - w0);
            let reanchor_hit = ray_plane_intersection(
                ctx.ray.0,
                ctx.ray.1,
                active.start_frame.pivot,
                ctx.view_forward,
            )
            .unwrap_or(curr_hit);
            active.start_hit = reanchor_hit;
            active.start_anatomy = current_anatomy;
            active.mode = new_mode;
            let reanchor_view = drag_view(&active.start_frame, ctx);
            active.rotation = (new_mode == CrownDragMode::Rotate)
                .then(|| RotationDrag::start(reanchor_hit, &reanchor_view))
                .flatten();
            active.preview_base = pick_base;
            active.label = None;
            return;
        }
        let view = drag_view(&active.start_frame, ctx);
        let Ok(delta_transform) = (match active.mode {
            CrownDragMode::Rotate => {
                let Some(rot) = active.rotation.as_mut() else {
                    return;
                };
                let Some(angle) = rot.update(curr_hit, &view) else {
                    return;
                };
                CrownTransform::rotate(angle)
            }
            mode => drag_transform(mode, active.start_hit, curr_hit, &view),
        }) else {
            return;
        };
        let next = apply_transform_to_anatomy(
            active.start_anatomy,
            active.start_frame.mesial,
            active.start_frame.facial,
            active.start_frame.occlusal,
            delta_transform,
        );
        let eff = CrownTransform {
            translation: if active.mode == CrownDragMode::Move {
                delta_transform.translation
            } else {
                DVec3::ZERO
            },
            rotation_rad: (next.rotation_deg - active.start_anatomy.rotation_deg).to_radians(),
            scale: DVec3::new(
                next.mesiodistal / active.start_anatomy.mesiodistal.max(1e-6),
                next.buccolingual / active.start_anatomy.buccolingual.max(1e-6),
                next.height / active.start_anatomy.height.max(1e-6),
            ),
        };
        let anchor = active.start_frame.pivot + eff.translation;
        let text = match active.mode {
            CrownDragMode::Move => format!("Move {:.2} mm", eff.translation.length()),
            CrownDragMode::Rotate => format!(
                "Rotate {:+.1}\u{b0}",
                next.rotation_deg - active.start_anatomy.rotation_deg
            ),
            CrownDragMode::ScaleUniform => format!("Scale {:.0}%", eff.scale.x * 100.0),
            CrownDragMode::ScaleDirectional => {
                let prod = eff.scale.x * eff.scale.y * eff.scale.z;
                format!("Scale {:.0}%", prod * 100.0)
            }
        };
        active.label = Some((anchor, text));
        let preview = active
            .preview_base
            .as_ref()
            .and_then(|(c, inner_n)| preview_mesh(c, *inner_n, &active.start_frame, eff));
        let mode = active.mode;
        s.preview = preview;
        s.anatomy = next;
        s.requests.push(DragRequest::Set {
            anatomy: next,
            mode,
        });
    }

    fn surface_drag_end(&mut self) {
        let mut s = self.shared.borrow_mut();
        s.active_drag = None;
        s.requests.push(DragRequest::End);
    }

    fn labels(&self) -> Vec<WorldLabel> {
        self.shared
            .borrow()
            .active_drag
            .as_ref()
            .and_then(|d| d.label.clone())
            .map(|(anchor, text)| WorldLabel { anchor, text })
            .into_iter()
            .collect()
    }

    fn meshes(&self, palette: &Palette) -> Vec<(DrawItem, Arc<MeshData>)> {
        let s = self.shared.borrow();
        // A drag preview shows the moving crown; otherwise a colour map replaces the plain crown.
        let (vertex_colors, mesh) = match (&s.preview, &s.color_override) {
            (Some(preview), _) => (false, Some(preview.clone())),
            (None, Some(colored)) => (true, Some(colored.clone())),
            (None, None) => (false, s.mesh.clone()),
        };
        let item = DrawItem {
            mesh: MESH,
            color: rgb(palette.crown),
            opacity: 1.0,
            visible: true,
            vertex_colors,
            clip: false,
        };
        mesh.map(|m| (item, m)).into_iter().collect()
    }
}

/// What the step needs from the app for one frame.
pub struct StepFrame<'a> {
    pub case: &'a mut Case,
    pub history: &'a mut History,
    /// Tooth being worked on, when the step is active.
    pub tooth: Option<Fdi>,
    /// The tooth's current inner surface, once computed.
    pub surface: Option<Arc<InnerSurface>>,
}

/// Where the Anatomy step's crown templates come from: the user's tooth library, or DentCraft's
/// parametric crowns.
#[derive(Clone, Default)]
pub struct LibrarySource {
    library: Option<Arc<ToothLibrary>>,
    /// The library folder's name; `None` for the parametric crowns.
    name: Option<String>,
    /// Why the library could not be loaded.
    error: Option<String>,
}

/// Display label when DentCraft's built-in parametric tooth anatomy is used.
pub const PARAMETRIC_LIBRARY_LABEL: &str = "DentCraft parametric";

struct BuiltCrown {
    stamp: Stamp,
    crown: Arc<Crown>,
    mesial: DVec3,
    used_library: bool,
}

impl LibrarySource {
    /// Loads the library in `dir`; no folder means the parametric crowns.
    pub fn load(dir: Option<&Path>) -> Self {
        let Some(dir) = dir else {
            return Self::default();
        };
        let name = dir
            .file_name()
            .map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into());
        match ToothLibrary::load(dir) {
            Ok(library) => Self {
                library: Some(Arc::new(library)),
                name: Some(name),
                error: None,
            },
            Err(e) => Self {
                library: None,
                name: Some(name),
                error: Some(format!(
                    "The tooth library {} could not be loaded: {e}",
                    dir.display()
                )),
            },
        }
    }

    /// Whether the library has its own tooth for `tooth`.
    fn serves(&self, tooth: Fdi) -> bool {
        self.library.as_ref().is_some_and(|l| l.serves(tooth))
    }

    /// What the card calls the source of the crowns.
    pub fn label(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| PARAMETRIC_LIBRARY_LABEL.into())
    }

    /// Builds the crown template for `tooth` from the user's library when available, else parametric.
    pub(crate) fn template(
        &self,
        tooth: Fdi,
        params: &ShapeParams,
    ) -> Result<CrownTemplate, String> {
        template_for(self, tooth, params).map(|(template, _)| template)
    }
}

/// The crown template of `tooth`: from the library when it serves the tooth, else parametric.
fn template_for(
    source: &LibrarySource,
    tooth: Fdi,
    params: &ShapeParams,
) -> Result<(CrownTemplate, RadialRepair), String> {
    if let Some(error) = &source.error {
        return Err(error.clone());
    }
    match source
        .library
        .as_deref()
        .map(|l| l.crown_with_repair(tooth, params))
    {
        Some(Ok(Some(template))) => Ok(template),
        Some(Err(e)) => Err(format!(
            "The tooth library could not build tooth {tooth}: {e}"
        )),
        Some(Ok(None)) | None => Ok((crown(tooth, params), RadialRepair::default())),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragKind {
    Slider(AnatomyParam),
    Viewport(CrownDragMode),
}

/// The app side of the Anatomy step: worker jobs, the shown crown and its report.
pub struct AnatomyStep {
    shared: Rc<RefCell<Shared>>,
    wanted: Option<Key>,
    shown: Option<Key>,
    /// The last job for this key failed: do not retry it.
    failed: Option<Key>,
    running: bool,
    report: Option<CrownReport>,
    tx: Sender<Result<Outcome, (Key, String)>>,
    rx: Receiver<Result<Outcome, (Key, String)>>,
    next_group: u64,
    /// The active slider or viewport drag and its edit group.
    drag: Option<(DragKind, EditGroup)>,
    error: Option<String>,
    library: LibrarySource,
    repaint: Option<egui::Context>,
    /// The latest crown built for each tooth and what it was built from, for the export.
    built: BTreeMap<Fdi, BuiltCrown>,
    /// Teeth whose first crown was built, so the view has framed it once.
    framed: BTreeSet<Fdi>,
    /// Teeth whose latest crown fell back from the library to the parametric tooth, and why.
    notes: BTreeMap<Fdi, String>,
    /// A tooth's first crown was built since the app last asked: the view should take it in.
    new_crown: bool,
}

impl AnatomyStep {
    pub fn new(repaint: Option<egui::Context>, library: LibrarySource) -> Self {
        let (tx, rx) = channel();
        Self {
            shared: Rc::default(),
            wanted: None,
            shown: None,
            failed: None,
            running: false,
            report: None,
            tx,
            rx,
            next_group: FIRST_GROUP,
            drag: None,
            error: None,
            library,
            repaint,
            built: BTreeMap::new(),
            framed: BTreeSet::new(),
            notes: BTreeMap::new(),
            new_crown: false,
        }
    }

    /// Display label for the active tooth library (folder name or parametric fallback).
    pub fn library_label(&self) -> String {
        self.library.label()
    }

    /// Loaded user tooth library, if one was configured.
    pub fn tooth_library(&self) -> Option<Arc<ToothLibrary>> {
        self.library.library.clone()
    }

    /// The loaded tooth library source, shared with the Pontic base step.
    pub(crate) fn library_source(&self) -> LibrarySource {
        self.library.clone()
    }

    /// Display label for the tooth library supplying `tooth`: the loaded library's folder name
    /// only when it serves `tooth` (and the current crown did not fall back to parametric), or
    /// `"DentCraft parametric"` otherwise.
    pub fn library_label_for(&self, case: &Case, tooth: Fdi) -> String {
        if !self.library.serves(tooth) {
            return PARAMETRIC_LIBRARY_LABEL.into();
        }
        if let Some(built) = self.built.get(&tooth)
            && built.stamp == Stamp::of(case, tooth)
            && !built.used_library
        {
            return PARAMETRIC_LIBRARY_LABEL.into();
        }
        self.library.label()
    }

    /// Whether a tooth's first crown was built since the last call, so the view can take it in.
    pub fn take_new_crown(&mut self) -> bool {
        std::mem::take(&mut self.new_crown)
    }

    /// The latest crown built for `tooth`, while the case still matches what it was built from.
    /// This is the library crown before the Occlusion step's adaptation; the app's export takes
    /// the adapted crown when that one is current.
    pub fn crown(&self, case: &Case, tooth: Fdi) -> Option<Arc<Crown>> {
        self.placed(case, tooth).map(|(c, _)| c)
    }

    /// [`Self::crown`] with the tooth's mesial direction as placed.
    pub fn placed(&self, case: &Case, tooth: Fdi) -> Option<(Arc<Crown>, DVec3)> {
        let built = self.built.get(&tooth)?;
        (built.stamp == Stamp::of(case, tooth)).then(|| (built.crown.clone(), built.mesial))
    }

    #[cfg(test)]
    pub(crate) fn set_built_for_test(
        &mut self,
        case: &Case,
        tooth: Fdi,
        crown: Arc<Crown>,
        used_library: bool,
    ) {
        self.built.insert(
            tooth,
            BuiltCrown {
                stamp: Stamp::of(case, tooth),
                crown,
                mesial: DVec3::Y,
                used_library,
            },
        );
    }

    /// Forgets the open case's crown, jobs and error.
    pub fn reset(&mut self) {
        *self = Self::new(self.repaint.take(), self.library.clone());
    }

    pub fn tool(&self) -> Box<dyn Tool> {
        Box::new(AnatomyTool {
            shared: self.shared.clone(),
        })
    }

    /// Replaces the drawn crown with a colour-mapped version while a viewport colour map is on.
    pub fn set_color_override(&mut self, mesh: Option<Arc<MeshData>>) {
        self.shared.borrow_mut().color_override = mesh;
    }

    /// A job is running or the shown crown is out of date.
    pub fn busy(&self) -> bool {
        self.running || (self.wanted.is_some() && self.wanted != self.shown && !self.stuck())
    }

    fn stuck(&self) -> bool {
        self.wanted.is_some() && self.failed == self.wanted
    }

    /// What the step panel shows for `tooth`. `inner_busy` and `inner_error` are the Inner
    /// surface step's state for the same tooth.
    pub fn card(
        &self,
        case: &Case,
        tooth: Fdi,
        inner_busy: bool,
        inner_error: Option<String>,
    ) -> AnatomyCard {
        let stored = case.design.teeth.get(&tooth);
        let anatomy = stored.map(|t| t.anatomy).unwrap_or_default();
        let current = self.wanted.as_ref().is_some_and(|k| k.tooth == tooth);
        let shown = self.shown.as_ref().is_some_and(|k| k.tooth == tooth);
        let busy = if inner_busy {
            Some("Computing inner surface…")
        } else if current && self.busy() {
            Some("Building crown…")
        } else {
            None
        };
        AnatomyCard {
            tooth,
            pontic: case
                .units
                .iter()
                .any(|u| u.tooth == tooth && u.kind == RestorationKind::Pontic),
            has_margin: stored.is_some_and(|t| t.margin.is_some()),
            has_axis: stored.is_some_and(|t| t.insertion_axis.is_some()),
            inner_failed: inner_error.is_some(),
            values: AnatomyParam::ALL.map(|p| p.get(&anatomy)),
            offset: anatomy.offset,
            keep_min_thickness: anatomy.keep_min_thickness,
            adjusted: !anatomy.is_default(),
            report: self
                .report
                .filter(|_| shown)
                .map(|r| (r.min_thickness, r.thickened_area)),
            busy,
            library: self.library.label(),
            library_error: self.library.error.clone(),
            library_note: self.notes.get(&tooth).cloned(),
            error: inner_error.or_else(|| self.error.clone().filter(|_| current)),
        }
    }

    fn group_for(&mut self, history: &mut History, kind: DragKind) -> EditGroup {
        match self.drag {
            Some((k, g)) if k == kind => g,
            _ => {
                self.end_drag(history);
                self.next_group += 1;
                let g = EditGroup(self.next_group);
                self.drag = Some((kind, g));
                g
            }
        }
    }

    /// Sets `param` of `tooth`; `dragging` merges the changes of one drag into one undo step.
    pub fn set_param(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        param: AnatomyParam,
        value: f64,
        dragging: bool,
    ) {
        let group = if dragging {
            Some(self.group_for(history, DragKind::Slider(param)))
        } else {
            self.end_drag(history);
            None
        };
        set_param(design, history, tooth, param, value, group);
    }

    /// Nudges the crown of `tooth` by `(dx_steps, dy_steps)` arrow steps of [`ARROW_NUDGE_MM`]
    /// on the camera's view plane `(view_right, view_up)`.
    #[allow(clippy::too_many_arguments)]
    pub fn nudge_view_plane(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        view_right: DVec3,
        view_up: DVec3,
        dx_steps: f64,
        dy_steps: f64,
    ) {
        let Some(frame) = self.shared.borrow().frame else {
            return;
        };
        let Some(delta) = view_plane_nudge(view_right, view_up, dx_steps, dy_steps, ARROW_NUDGE_MM)
        else {
            return;
        };
        let Ok(transform) = CrownTransform::translate(delta) else {
            return;
        };
        let before = design.clone();
        let current = design
            .teeth
            .get(&tooth)
            .map(|t| t.anatomy)
            .unwrap_or_default();
        let (mesial, facial, occlusal) = frame.axes_at_rotation(current.rotation_deg);
        let next = apply_transform_to_anatomy(current, mesial, facial, occlusal, transform);
        design.teeth.entry(tooth).or_default().anatomy = next;
        prune(design, tooth);
        history.record(
            &format!("Nudge crown {ARROW_NUDGE_MM:.2} mm"),
            before,
            design,
            None,
        );
    }

    /// A slider or viewport drag ended.
    pub fn end_drag(&mut self, history: &mut History) {
        if self.drag.take().is_some() {
            history.end_group();
        }
    }

    /// Runs one frame: drains viewport drag edits, follows the inner surface and the anatomy,
    /// starts and finishes jobs.
    pub fn update(&mut self, f: StepFrame<'_>) {
        let requests = std::mem::take(&mut self.shared.borrow_mut().requests);
        for request in requests {
            match request {
                DragRequest::Set { anatomy, mode } => {
                    if let Some(tooth) = f.tooth {
                        let group = Some(self.group_for(f.history, DragKind::Viewport(mode)));
                        let before = f.case.design.clone();
                        f.case.design.teeth.entry(tooth).or_default().anatomy = anatomy;
                        prune(&mut f.case.design, tooth);
                        f.history
                            .record(drag_label(mode), before, &f.case.design, group);
                    }
                }
                DragRequest::End => self.end_drag(f.history),
            }
        }
        while let Ok(message) = self.rx.try_recv() {
            self.running = false;
            match message {
                Ok(o) => {
                    match &o.note {
                        Some(note) => self.notes.insert(o.key.tooth, note.clone()),
                        None => self.notes.remove(&o.key.tooth),
                    };
                    // Kept even when no longer wanted: the stamp tells the export if it is current.
                    self.built.insert(
                        o.key.tooth,
                        BuiltCrown {
                            stamp: o.stamp,
                            crown: o.crown.clone(),
                            mesial: o.mesial,
                            used_library: o.used_library,
                        },
                    );
                    if Some(&o.key) == self.wanted.as_ref() {
                        self.new_crown |= self.framed.insert(o.key.tooth);
                        self.error = None;
                        let mut s = self.shared.borrow_mut();
                        s.mesh = Some(o.mesh);
                        s.preview = None;
                        s.pick = Some((o.crown.clone(), o.bvh, o.inner_vertices));
                        s.frame = Some(o.frame);
                        drop(s);
                        self.report = Some(o.crown.report);
                        self.shown = Some(o.key);
                    }
                }
                Err((key, e)) => {
                    if Some(&key) == self.wanted.as_ref() {
                        self.error = Some(e);
                        self.failed = Some(key);
                        self.shared.borrow_mut().preview = None;
                    }
                }
            }
        }
        let design = &f.case.design;
        let material = &f.case.material;
        let current_anatomy = f
            .tooth
            .and_then(|t| design.teeth.get(&t).map(|d| d.anatomy))
            .unwrap_or_default();
        self.shared.borrow_mut().anatomy = current_anatomy;
        let wanted = f.tooth.zip(f.surface).map(|(tooth, surface)| Key {
            tooth,
            surface,
            anatomy: current_anatomy,
            forward: design.jaw_frame.map(|j| DVec3::from_array(j.forward)),
            min_occlusal: material.min_occlusal_thickness,
            min_wall: material.min_wall_thickness,
        });
        if wanted.as_ref().map(|k| k.tooth) != self.shown.as_ref().map(|k| k.tooth) {
            // Another tooth (or no surface): drop the other crown now.
            self.shown = None;
            self.report = None;
            let mut s = self.shared.borrow_mut();
            s.mesh = None;
            s.preview = None;
            s.pick = None;
            s.frame = None;
            s.active_drag = None;
        }
        if wanted != self.wanted {
            self.error = None;
            self.wanted = wanted;
        }
        if self.shown == self.wanted {
            let mut s = self.shared.borrow_mut();
            if s.active_drag.is_none() {
                s.preview = None;
            }
        }
        let Some(key) = self.wanted.clone() else {
            return;
        };
        if self.running || self.shown.as_ref() == Some(&key) || self.stuck() {
            return;
        }
        self.running = true;
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        // The surface in the key was computed from the case as it is this frame.
        let stamp = Stamp::of(f.case, key.tooth);
        let k = key.clone();
        let source = self.library.clone();
        crate::crash::spawn_worker(
            "anatomy",
            move || run(key, stamp, &source),
            move |result| {
                let _ = tx.send(result.and_then(|r| r).map_err(|e| (k, e)));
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

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn close(a: DVec3, b: DVec3) -> bool {
        a.distance(b) < 1e-9
    }

    #[test]
    fn a_built_crown_is_offered_only_while_the_case_matches_it() {
        let mut case = Case::new("x");
        let tooth = t(36);
        let crown = Arc::new(Crown {
            mesh: dentcraft_mesh::TriMesh::default(),
            margin_vertices: vec![],
            radial_pole: DVec3::ZERO,
            report: CrownReport {
                min_thickness: 0.5,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let mut step = AnatomyStep::new(None, LibrarySource::default());
        step.set_built_for_test(&case, tooth, crown.clone(), false);
        assert!(step.crown(&case, tooth).is_some());
        assert!(step.crown(&case, t(46)).is_none());
        case.design
            .teeth
            .entry(tooth)
            .or_default()
            .anatomy
            .mesiodistal = 1.05;
        assert!(step.crown(&case, tooth).is_none(), "anatomy changed");
        step.set_built_for_test(&case, tooth, crown, false);
        assert!(step.crown(&case, tooth).is_some());
        case.design
            .teeth
            .entry(tooth)
            .or_default()
            .contacts
            .proximal_contact = -0.05;
        assert!(step.crown(&case, tooth).is_some());
        case.material.min_wall_thickness += 0.1;
        assert!(step.crown(&case, tooth).is_none(), "material changed");
    }

    #[test]
    fn the_design_maps_onto_the_template_parameters() {
        assert_eq!(
            shape_params(&AnatomyDesign::default()),
            ShapeParams::default()
        );
        let a = AnatomyDesign {
            mesiodistal: 1.05,
            buccolingual: 0.9,
            height: 1.1,
            wear: 0.3,
            cusp_height: 0.8,
            rotation_deg: 12.0,
            offset: [0.1, 0.2, 0.3],
            keep_min_thickness: true,
        };
        assert_eq!(
            shape_params(&a),
            ShapeParams {
                mesiodistal: 1.05,
                buccolingual: 0.9,
                height: 1.1,
                wear: 0.3,
                cusp_height: 0.8,
            }
        );
        // Shown values: factors as percent, the rotation in degrees.
        assert_eq!(
            AnatomyParam::ALL.map(|p| (p.get(&a) * 1e6).round() / 1e6),
            [105.0, 90.0, 110.0, 80.0, 30.0, 12.0]
        );
    }

    #[test]
    fn rotation_and_offset_move_the_placement() {
        let p = CrownPlacement {
            origin: DVec3::new(1.0, 2.0, 3.0),
            occlusal: DVec3::Z,
            mesial: DVec3::X,
            scale: DVec3::new(1.1, 0.9, 1.2),
        };
        let same = adjust(p, t(36), &AnatomyDesign::default());
        assert_eq!(
            (same.origin, same.mesial, same.occlusal, same.scale),
            (p.origin, p.mesial, p.occlusal, p.scale)
        );
        let a = AnatomyDesign {
            rotation_deg: 90.0,
            offset: [0.5, 0.25, -1.0],
            ..AnatomyDesign::default()
        };
        // Quadrant 3: template +X is mesial. Turned 90° counter-clockwise from above, mesial is
        // +Y and facial (occlusal × mesial) is -X.
        let q = adjust(p, t(36), &a);
        assert!(close(q.mesial, DVec3::Y), "{:?}", q.mesial);
        assert_eq!((q.occlusal, q.scale), (p.occlusal, p.scale));
        let expected = p.origin + DVec3::Y * 0.5 - DVec3::X * 0.25 - DVec3::Z;
        assert!(close(q.origin, expected), "{:?}", q.origin);
        // Quadrant 4: the template is mirrored, its +X is distal, so mesial is the other way.
        let q = adjust(p, t(46), &a);
        let expected = p.origin - DVec3::Y * 0.5 - DVec3::X * 0.25 - DVec3::Z;
        assert!(close(q.origin, expected), "{:?}", q.origin);
    }

    #[test]
    fn the_mesial_hint_follows_the_quadrant_and_the_jaw_frame() {
        // Patient faces +Y with the skull at +Z, so the patient's right is +X. The hint is the
        // template's +X; occlusal × hint must be the tooth's facial direction.
        let forward = DVec3::Y;
        let cases = [
            // (tooth, insertion axis, facial)
            (36, DVec3::Z, -DVec3::X),
            (46, DVec3::Z, DVec3::X),
            (16, -DVec3::Z, DVec3::X),
            (26, -DVec3::Z, -DVec3::X),
            (11, -DVec3::Z, DVec3::Y),
            (21, -DVec3::Z, DVec3::Y),
            (31, DVec3::Z, DVec3::Y),
            (41, DVec3::Z, DVec3::Y),
        ];
        for (code, axis, facial) in cases {
            let hint = template_x_hint(t(code), axis, forward).unwrap();
            assert!(close(axis.cross(hint), facial), "{code}: {hint:?}");
        }
        // Posteriors point forward (mesially) in quadrants 1 and 3.
        assert!(close(
            template_x_hint(t(36), DVec3::Z, forward).unwrap(),
            DVec3::Y
        ));
        // A canine sits at the corner: halfway between forward and the midline.
        let h = template_x_hint(t(33), DVec3::Z, forward).unwrap();
        assert!(close(h, DVec3::new(1.0, 1.0, 0.0).normalize()), "{h:?}");
        assert!(template_x_hint(t(36), DVec3::Z, DVec3::Z).is_none());
        assert!(template_x_hint(t(36), DVec3::Z, DVec3::ZERO).is_none());
    }

    #[test]
    fn a_slider_drag_is_one_undo_step() {
        let tooth = t(36);
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = AnatomyStep::new(None, LibrarySource::default());
        for v in [101.0, 103.4, 105.0] {
            step.set_param(
                &mut design,
                &mut history,
                tooth,
                AnatomyParam::Width,
                v,
                true,
            );
        }
        step.end_drag(&mut history);
        assert_eq!(history.undo_label(), Some("Set crown width 105 %"));
        assert_eq!(design.teeth[&tooth].anatomy.mesiodistal, 1.05);
        step.set_param(
            &mut design,
            &mut history,
            tooth,
            AnatomyParam::Rotation,
            5.2,
            false,
        );
        assert_eq!(history.undo_label(), Some("Rotate crown 5°"));
        assert_eq!(design.teeth[&tooth].anatomy.rotation_deg, 5.0);
        history.undo(&mut design);
        assert_eq!(
            history.undo(&mut design).as_deref(),
            Some("Set crown width 105 %")
        );
        assert!(
            design.teeth.is_empty(),
            "back to the identity: no entry left"
        );
        // Clamped to the range; a drag of another slider is its own step.
        step.set_param(
            &mut design,
            &mut history,
            tooth,
            AnatomyParam::CuspHeight,
            10.0,
            true,
        );
        step.set_param(
            &mut design,
            &mut history,
            tooth,
            AnatomyParam::Wear,
            40.0,
            true,
        );
        step.end_drag(&mut history);
        assert_eq!(history.undo_label(), Some("Set wear 40 %"));
        history.undo(&mut design);
        assert_eq!(history.undo_label(), Some("Set cusp height 30 %"));
        // Nudges and reset.
        nudge(&mut design, &mut history, tooth, 0, -NUDGE_MM);
        nudge(&mut design, &mut history, tooth, 0, -NUDGE_MM);
        nudge(&mut design, &mut history, tooth, 0, -NUDGE_MM);
        assert_eq!(history.undo_label(), Some("Move crown distally 0.1 mm"));
        assert_eq!(design.teeth[&tooth].anatomy.offset, [-0.3, 0.0, 0.0]);
        reset(&mut design, &mut history, tooth);
        assert_eq!(history.undo_label(), Some(RESET_LABEL));
        assert!(design.teeth.is_empty());
        history.undo(&mut design);
        assert_eq!(design.teeth[&tooth].anatomy.cusp_height, 0.3);
    }

    /// An open dome (one boundary loop, wound outward), tip on +Z, in the template frame.
    fn dome() -> dentcraft_mesh::TriMesh {
        let (rows, cols) = (10, 40);
        let mut positions = Vec::new();
        for r in 0..rows {
            let phi = std::f64::consts::FRAC_PI_2 * r as f64 / rows as f64;
            for c in 0..cols {
                let th = std::f64::consts::TAU * c as f64 / cols as f64;
                positions.push(DVec3::new(
                    3.5 * phi.cos() * th.cos(),
                    4.5 * phi.cos() * th.sin(),
                    7.0 * phi.sin(),
                ));
            }
        }
        let top = positions.len() as u32;
        positions.push(DVec3::new(0.0, 0.0, 7.0));
        let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
        let mut triangles = Vec::new();
        for c in 0..cols {
            for r in 0..rows - 1 {
                triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
                triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
            }
            triangles.push([v(rows - 1, c), v(rows - 1, c + 1), top]);
        }
        dentcraft_mesh::TriMesh::new(positions, triangles)
    }

    #[test]
    fn a_tooth_library_serves_its_teeth_and_the_rest_stay_parametric() {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-anatomy-step-library-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dome();
        std::fs::write(
            dir.join("tooth.stl"),
            dentcraft_io::write_stl_binary(&source),
        )
        .unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [ { "file": "tooth.stl", "serves": [11], "occlusal": [0, 0, 1],
                "facial": [0, 1, 0], "cervical": [0, 4.5, 0] } ] }"#,
        )
        .unwrap();
        let lib = LibrarySource::load(Some(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(lib.error, None);
        assert_eq!(lib.label(), dir.file_name().unwrap().to_string_lossy());
        let params = ShapeParams::default();
        // 11 comes from the library's own dome, 36 from the parametric crown.
        let (served, _) = template_for(&lib, t(11), &params).unwrap();
        assert_eq!(served.mesh.vertex_count(), source.vertex_count());
        let (other, _) = template_for(&lib, t(36), &params).unwrap();
        assert_eq!(
            other.mesh.vertex_count(),
            crown(t(36), &params).mesh.vertex_count()
        );
        assert_ne!(other.mesh.vertex_count(), source.vertex_count());
        // Without a library every tooth is parametric.
        let none = LibrarySource::default();
        assert_eq!(none.label(), "DentCraft parametric");
        assert_eq!(
            template_for(&none, t(11), &params)
                .unwrap()
                .0
                .mesh
                .vertex_count(),
            crown(t(11), &params).mesh.vertex_count()
        );
        // A library that cannot be loaded is a plain error, not a silent fallback.
        let broken = LibrarySource::load(Some(&dir));
        let err = template_for(&broken, t(11), &params).err().unwrap();
        assert!(err.contains("could not be loaded"), "{err}");
    }

    #[test]
    fn viewport_drags_move_rotate_scale_and_coalesce_into_one_undo_step() {
        let tooth = t(36);
        let mut case = Case::new("drag");
        let mut history = History::default();
        let mut step = AnatomyStep::new(None, LibrarySource::default());
        let mut tool = step.tool();

        let sphere = dentcraft_mesh::TriMesh::uv_sphere(4.0, 16, 8);
        let bvh = Arc::new(Bvh::build(&sphere));
        let crown = Arc::new(Crown {
            mesh: sphere,
            margin_vertices: vec![],
            radial_pole: DVec3::ZERO,
            report: CrownReport {
                min_thickness: 0.6,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let frame = CrownFrame {
            pivot: DVec3::ZERO,
            mesial: DVec3::X,
            facial: DVec3::Y,
            occlusal: DVec3::Z,
            radius: 4.0,
            rotation_deg: 0.0,
        };
        {
            let mut s = step.shared.borrow_mut();
            s.pick = Some((crown, bvh, 0));
            s.frame = Some(frame);
        }

        // Ray-picking distinguishes hits on the crown from background rays.
        assert!(tool.wants_surface_drag((DVec3::new(0.0, 0.0, 30.0), -DVec3::Z)));
        assert!(!tool.wants_surface_drag((DVec3::new(20.0, 0.0, 30.0), -DVec3::Z)));

        let drag_ctx = |x: f64, y: f64, ctrl: bool, shift: bool| DragContext {
            ray: (DVec3::new(x, y, 30.0), -DVec3::Z),
            view_right: DVec3::X,
            view_up: DVec3::Y,
            view_forward: -DVec3::Z,
            ctrl,
            shift,
        };
        let pump = |step: &mut AnatomyStep, case: &mut Case, history: &mut History| {
            step.update(StepFrame {
                case,
                history,
                tooth: Some(tooth),
                surface: None,
            });
            // Keep synthetic frame populated because surface is None in this unit test.
            step.shared.borrow_mut().frame = Some(frame);
        };

        // 1. Plain drag moves on the view plane as one coalesced undo step.
        tool.surface_drag_start(&drag_ctx(0.0, 0.0, false, false));
        tool.surface_drag(&drag_ctx(0.8, -0.2, false, false));
        pump(&mut step, &mut case, &mut history);
        tool.surface_drag(&drag_ctx(1.5, -0.5, false, false));
        pump(&mut step, &mut case, &mut history);
        tool.surface_drag_end();
        pump(&mut step, &mut case, &mut history);
        assert_eq!(case.design.teeth[&tooth].anatomy.offset, [1.5, -0.5, 0.0]);
        assert_eq!(history.undo_label(), Some("Move crown"));
        history.undo(&mut case.design);
        assert!(
            case.design.teeth.is_empty(),
            "whole move drag undone at once"
        );

        // 2. Ctrl+drag rotates around the insertion axis while keeping an offset crown in place.
        case.design.teeth.entry(tooth).or_default().anatomy.offset = [2.0, 0.0, 0.0];
        pump(&mut step, &mut case, &mut history);
        let base_placement = CrownPlacement {
            origin: DVec3::ZERO,
            occlusal: DVec3::Z,
            mesial: DVec3::X,
            scale: DVec3::ONE,
        };
        let origin_before =
            adjust(base_placement, tooth, &case.design.teeth[&tooth].anatomy).origin;
        tool.surface_drag_start(&drag_ctx(4.0, 0.0, true, false));
        tool.surface_drag(&drag_ctx(0.0, 4.0, true, false));
        pump(&mut step, &mut case, &mut history);
        tool.surface_drag_end();
        pump(&mut step, &mut case, &mut history);
        let after_rot = case.design.teeth[&tooth].anatomy;
        assert!((after_rot.rotation_deg - 90.0).abs() < 1e-6);
        assert!(close(
            adjust(base_placement, tooth, &after_rot).origin,
            origin_before
        ));
        assert_eq!(history.undo_label(), Some("Rotate crown"));
        history.undo(&mut case.design);
        case.design.teeth.clear();
        pump(&mut step, &mut case, &mut history);

        // 3. Shift+drag scales uniformly.
        tool.surface_drag_start(&drag_ctx(4.0, 0.0, false, true));
        tool.surface_drag(&drag_ctx(5.0, 0.0, false, true));
        pump(&mut step, &mut case, &mut history);
        tool.surface_drag_end();
        pump(&mut step, &mut case, &mut history);
        let uni = case.design.teeth[&tooth].anatomy;
        assert!(uni.mesiodistal > 1.2);
        assert_eq!(uni.mesiodistal, uni.buccolingual);
        assert_eq!(uni.mesiodistal, uni.height);
        assert_eq!(history.undo_label(), Some("Scale crown"));
        history.undo(&mut case.design);
        pump(&mut step, &mut case, &mut history);

        // 4. Ctrl+Shift+drag scales along the drag direction (+X -> mesiodistal only).
        tool.surface_drag_start(&drag_ctx(4.0, 0.0, true, true));
        tool.surface_drag(&drag_ctx(5.0, 0.0, true, true));
        pump(&mut step, &mut case, &mut history);
        tool.surface_drag_end();
        pump(&mut step, &mut case, &mut history);
        let dir = case.design.teeth[&tooth].anatomy;
        assert!(dir.mesiodistal > 1.2);
        assert_eq!(dir.buccolingual, 1.0);
        assert_eq!(dir.height, 1.0);
        assert_eq!(history.undo_label(), Some("Scale crown along direction"));
    }

    #[test]
    fn ctrl_drag_rotation_past_180_degrees_does_not_flip_crown() {
        let tooth = t(36);
        let mut case = Case::new("rot-unwrap");
        let mut history = History::default();
        let mut step = AnatomyStep::new(None, LibrarySource::default());
        let mut tool = step.tool();

        let sphere = dentcraft_mesh::TriMesh::uv_sphere(4.0, 16, 8);
        let bvh = Arc::new(Bvh::build(&sphere));
        let crown = Arc::new(Crown {
            mesh: sphere,
            margin_vertices: vec![],
            radial_pole: DVec3::ZERO,
            report: CrownReport {
                min_thickness: 0.6,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let frame = CrownFrame {
            pivot: DVec3::ZERO,
            mesial: DVec3::X,
            facial: DVec3::Y,
            occlusal: DVec3::Z,
            radius: 4.0,
            rotation_deg: 0.0,
        };
        {
            let mut s = step.shared.borrow_mut();
            s.pick = Some((crown, bvh, 0));
            s.frame = Some(frame);
        }

        let ray_at_deg = |deg: f64| {
            let (s, c) = deg.to_radians().sin_cos();
            DragContext {
                ray: (DVec3::new(4.0 * c, 4.0 * s, 30.0), -DVec3::Z),
                view_right: DVec3::X,
                view_up: DVec3::Y,
                view_forward: -DVec3::Z,
                ctrl: true,
                shift: false,
            }
        };
        let pump = |step: &mut AnatomyStep, case: &mut Case, history: &mut History| {
            step.update(StepFrame {
                case,
                history,
                tooth: Some(tooth),
                surface: None,
            });
            step.shared.borrow_mut().frame = Some(frame);
        };

        // Sweep CCW from 0° past 180° to 260°: crown reaches +90° and stays there.
        tool.surface_drag_start(&ray_at_deg(0.0));
        for deg in [45.0, 90.0, 135.0, 170.0, 190.0, 210.0, 260.0] {
            tool.surface_drag(&ray_at_deg(deg));
            pump(&mut step, &mut case, &mut history);
            let expected = deg.min(90.0);
            let actual = case.design.teeth[&tooth].anatomy.rotation_deg;
            assert!(
                (actual - expected).abs() < 1e-6,
                "CCW sweep at {deg}°: expected {expected}°, got {actual}°"
            );
        }
        tool.surface_drag_end();
        pump(&mut step, &mut case, &mut history);

        // Reset and sweep CW past -180° to -240°: crown reaches -90° and stays there.
        case.design.teeth.clear();
        pump(&mut step, &mut case, &mut history);
        tool.surface_drag_start(&ray_at_deg(0.0));
        for deg in [-45.0, -90.0, -150.0, -190.0, -240.0] {
            tool.surface_drag(&ray_at_deg(deg));
            pump(&mut step, &mut case, &mut history);
            let expected = deg.max(-90.0);
            let actual = case.design.teeth[&tooth].anatomy.rotation_deg;
            assert!(
                (actual - expected).abs() < 1e-6,
                "CW sweep at {deg}°: expected {expected}°, got {actual}°"
            );
        }
        tool.surface_drag_end();
        pump(&mut step, &mut case, &mut history);
    }

    #[test]
    fn arrow_nudge_moves_005_mm_on_view_plane_and_keep_min_thickness_toggles() {
        let tooth = t(36);
        let mut case = Case::new("nudge");
        let mut history = History::default();
        let mut step = AnatomyStep::new(None, LibrarySource::default());
        step.shared.borrow_mut().frame = Some(CrownFrame {
            pivot: DVec3::ZERO,
            mesial: DVec3::X,
            facial: DVec3::Y,
            occlusal: DVec3::Z,
            radius: 4.0,
            rotation_deg: 0.0,
        });

        // Default keep_min_thickness is on.
        assert!(step.card(&case, tooth, false, None).keep_min_thickness);

        // Arrow keys nudge 0.05 mm on the view plane.
        step.nudge_view_plane(
            &mut case.design,
            &mut history,
            tooth,
            DVec3::X,
            DVec3::Z,
            1.0,
            -1.0,
        );
        assert_eq!(case.design.teeth[&tooth].anatomy.offset, [0.05, 0.0, -0.05]);
        assert_eq!(history.undo_label(), Some("Nudge crown 0.05 mm"));
        history.undo(&mut case.design);
        assert!(case.design.teeth.is_empty());

        // Toggle keep minimum thickness off and undo back to default on.
        set_keep_min_thickness(&mut case.design, &mut history, tooth, false);
        assert!(!step.card(&case, tooth, false, None).keep_min_thickness);
        assert_eq!(history.undo_label(), Some("Allow below minimum thickness"));
        history.undo(&mut case.design);
        assert!(step.card(&case, tooth, false, None).keep_min_thickness);
        assert!(case.design.teeth.is_empty());
    }

    #[test]
    fn keep_min_thickness_toggle_reaches_built_crown() {
        let tooth = t(36);
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-anatomy-step-keep-min-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("tooth.stl"),
            dentcraft_io::write_stl_binary(&dome()),
        )
        .unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [ { "file": "tooth.stl", "serves": [36], "occlusal": [0, 0, 1],
                "facial": [0, 1, 0], "cervical": [0, 4.5, 0] } ] }"#,
        )
        .unwrap();
        let lib = LibrarySource::load(Some(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(lib.error, None);

        let die = dentcraft_design::prepared_stump(&dentcraft_design::StumpParams {
            segments: 96,
            wall_steps: 12,
            ..Default::default()
        })
        .unwrap();
        let surface = Arc::new(
            dentcraft_design::inner_surface(
                &die.mesh,
                &die.region,
                &die.margin,
                die.axis,
                &dentcraft_design::InnerSurfaceParams {
                    grid_step: 0.1,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let mut case = Case::new("toggle-wiring");
        case.material = Material::lithium_disilicate();
        let td = case.design.teeth.entry(tooth).or_default();
        td.margin = Some(die.margin);
        td.insertion_axis = Some(die.axis);

        let mut history = History::default();
        let mut step = AnatomyStep::new(None, lib);
        let pump_until_ready = |step: &mut AnatomyStep, case: &mut Case, history: &mut History| {
            step.update(StepFrame {
                case,
                history,
                tooth: Some(tooth),
                surface: Some(surface.clone()),
            });
            assert!(step.busy(), "expected anatomy worker job to start");
            let msg = step.rx.recv().expect("anatomy worker finished");
            step.tx.send(msg).unwrap();
            step.update(StepFrame {
                case,
                history,
                tooth: Some(tooth),
                surface: Some(surface.clone()),
            });
            assert!(!step.busy(), "expected anatomy worker to be idle");
        };

        // Default keep_min_thickness = true thickens the crown to Lithium disilicate minimums.
        pump_until_ready(&mut step, &mut case, &mut history);
        assert_eq!(step.card(&case, tooth, false, None).error, None);
        let with_min = step
            .crown(&case, tooth)
            .expect("crown built with keep_min_thickness on");
        assert!(
            with_min.report.thickened_area > 0.0,
            "expected thickening with keep_min_thickness on: {:?}",
            with_min.report
        );

        // Turning keep_min_thickness off reaches build_crown and skips thickening.
        set_keep_min_thickness(&mut case.design, &mut history, tooth, false);
        pump_until_ready(&mut step, &mut case, &mut history);
        assert_eq!(step.card(&case, tooth, false, None).error, None);
        let without_min = step
            .crown(&case, tooth)
            .expect("crown built with keep_min_thickness off");
        assert_eq!(without_min.report.thickened_area, 0.0);
        assert_eq!(without_min.report.max_thickening, 0.0);
        assert!(
            without_min.mesh.signed_volume() < with_min.mesh.signed_volume(),
            "un-thickened crown should have smaller volume than thickened crown"
        );
    }

    #[test]
    fn arrow_nudge_derives_axes_from_current_rotation_while_rebuild_pending() {
        let base_placement = CrownPlacement {
            origin: DVec3::ZERO,
            occlusal: DVec3::Z,
            mesial: DVec3::X,
            scale: DVec3::ONE,
        };

        // 1. Crown was built at 0°, user rotated to 90° (with an existing offset), and nudges +X
        //    before the rebuild updates `frame`.
        let tooth = t(36);
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = AnatomyStep::new(None, LibrarySource::default());
        step.shared.borrow_mut().frame = Some(CrownFrame {
            pivot: DVec3::ZERO,
            mesial: DVec3::X,
            facial: DVec3::Y,
            occlusal: DVec3::Z,
            radius: 4.0,
            rotation_deg: 0.0,
        });
        design.teeth.entry(tooth).or_default().anatomy = AnatomyDesign {
            rotation_deg: 90.0,
            offset: [1.0, 0.0, 0.0],
            ..AnatomyDesign::default()
        };
        let before = adjust(base_placement, tooth, &design.teeth[&tooth].anatomy).origin;
        step.nudge_view_plane(
            &mut design,
            &mut history,
            tooth,
            DVec3::X,
            DVec3::Y,
            1.0,
            0.0,
        );
        let after = adjust(base_placement, tooth, &design.teeth[&tooth].anatomy).origin;
        assert!(
            close(after - before, DVec3::new(ARROW_NUDGE_MM, 0.0, 0.0)),
            "expected +{ARROW_NUDGE_MM} along +X, got {:?}",
            after - before
        );

        // 2. Crown was built at 90°, user undid back to 0°, and nudges +X before rebuild finishes.
        let mut design = Design::default();
        step.shared.borrow_mut().frame = Some(CrownFrame {
            pivot: DVec3::ZERO,
            mesial: DVec3::Y,
            facial: -DVec3::X,
            occlusal: DVec3::Z,
            radius: 4.0,
            rotation_deg: 90.0,
        });
        let before = adjust(base_placement, tooth, &AnatomyDesign::default()).origin;
        step.nudge_view_plane(
            &mut design,
            &mut history,
            tooth,
            DVec3::X,
            DVec3::Y,
            1.0,
            0.0,
        );
        let after = adjust(base_placement, tooth, &design.teeth[&tooth].anatomy).origin;
        assert!(
            close(after - before, DVec3::new(ARROW_NUDGE_MM, 0.0, 0.0)),
            "after undo, expected +{ARROW_NUDGE_MM} along +X, got {:?}",
            after - before
        );

        // 3. Mirrored quadrant (46): built at 0° (mesial = -X, facial = +Y), rotated to 90°.
        let mirrored_tooth = t(46);
        let mut design = Design::default();
        step.shared.borrow_mut().frame = Some(CrownFrame {
            pivot: DVec3::ZERO,
            mesial: -DVec3::X,
            facial: DVec3::Y,
            occlusal: DVec3::Z,
            radius: 4.0,
            rotation_deg: 0.0,
        });
        design
            .teeth
            .entry(mirrored_tooth)
            .or_default()
            .anatomy
            .rotation_deg = 90.0;
        let before = adjust(
            base_placement,
            mirrored_tooth,
            &design.teeth[&mirrored_tooth].anatomy,
        )
        .origin;
        step.nudge_view_plane(
            &mut design,
            &mut history,
            mirrored_tooth,
            DVec3::X,
            DVec3::Y,
            1.0,
            0.0,
        );
        let after = adjust(
            base_placement,
            mirrored_tooth,
            &design.teeth[&mirrored_tooth].anatomy,
        )
        .origin;
        assert!(
            close(after - before, DVec3::new(ARROW_NUDGE_MM, 0.0, 0.0)),
            "mirrored quadrant expected +{ARROW_NUDGE_MM} along +X, got {:?}",
            after - before
        );
    }

    #[test]
    fn lift_retry_covers_folds_and_thickness_budget_stops() {
        assert!(retries_with_lift(&DesignError::CrownIntersection));
        assert!(retries_with_lift(&DesignError::CrownThickness {
            deficit: 0.25,
            reason: "round limit",
        }));
        for limit in [
            CrownBuildLimit::Work { allowed: 1 },
            CrownBuildLimit::FaceSize,
            CrownBuildLimit::Displacement,
        ] {
            assert!(retries_with_lift(&DesignError::CrownBuildBudget {
                stage: "thickness correction",
                limit,
            }));
        }
        assert!(!retries_with_lift(&DesignError::InvalidCrownSurface));
        assert!(!retries_with_lift(&DesignError::UnsupportedCrownOutline));
        assert!(!retries_with_lift(&DesignError::CrownBuildBudget {
            stage: "thickness correction",
            limit: CrownBuildLimit::Time,
        }));
    }

    #[test]
    fn library_cervical_fold_clears_with_axial_lift_and_keeps_library_crown() {
        // Gently scalloped die paired with a tall, cervically flared library cap:
        // deep rigid seating leaves the cervical band unable to reach the
        // required thickness, while an axial lift clears it and retains the
        // library crown with a note.
        let mut die = dentcraft_design::prepared_stump(&dentcraft_design::StumpParams {
            base_radius: 3.4,
            top_radius: 2.8,
            height: 2.5,
            margin_height: 3.0,
            plate_half_width: 7.0,
            segments: 96,
            wall_steps: 12,
            ..Default::default()
        })
        .unwrap();
        let scallop = |p: &mut DVec3| {
            let r = (p.x * p.x + p.y * p.y).sqrt();
            if r > 1e-12 {
                let scale = (r / 3.4).min(1.0);
                p.z += 1.0 * (p.x / r) * scale;
            }
            if r > 3.4 + 1e-6 {
                p.z -= (r - 3.4) * 0.5;
            }
        };
        die.mesh.positions.iter_mut().for_each(scallop);
        die.margin.iter_mut().for_each(scallop);
        let inner = Arc::new(
            dentcraft_design::inner_surface(
                &die.mesh,
                &die.region,
                &die.margin,
                die.axis,
                &dentcraft_design::InnerSurfaceParams {
                    grid_step: 0.1,
                    ..Default::default()
                },
            )
            .unwrap(),
        );

        let (mut mesh, _) = dentcraft_design::synthetic::crown_template(3.4, 13.8, 64, 48).unwrap();
        for p in &mut mesh.positions {
            let flare = if p.z <= 0.46 {
                1.0 + 0.65 * (p.z / 0.46).clamp(0.0, 1.0)
            } else {
                let u = ((p.z - 0.46) / 4.04).clamp(0.0, 1.0);
                1.0 + 0.65 * (1.0 - u * u * (3.0 - 2.0 * u))
            };
            p.x *= flare;
            p.y *= flare;
        }
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-anatomy-step-lift-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("tooth35.stl"),
            dentcraft_io::write_stl_binary(&mesh),
        )
        .unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [ { "file": "tooth35.stl", "serves": [35], "occlusal": [0, 0, 1],
                "facial": [0, 1, 0], "cervical": [0, 3.4, 0] } ] }"#,
        )
        .unwrap();
        let lib = LibrarySource::load(Some(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(lib.error, None);

        let tooth = t(35);
        let (template, _) = template_for(&lib, tooth, &ShapeParams::default()).unwrap();
        let deep = dentcraft_design::original_size_placement(
            &inner,
            &template.mesh,
            &template.cervical,
            inner.axis,
            None,
            1.0,
        );
        let unlifted = build_crown(
            &inner,
            &template.mesh,
            &template.cervical,
            deep,
            &BuildParams::new(1.0, 0.6),
        );
        assert!(
            unlifted.as_ref().is_err_and(retries_with_lift),
            "fixture must fail at unlifted deep seating with a retryable fold/budget error, got {unlifted:?}"
        );

        let key = Key {
            tooth,
            surface: inner,
            anatomy: AnatomyDesign::default(),
            forward: None,
            min_occlusal: 1.0,
            min_wall: 0.6,
        };
        let stamp = Stamp::of(&Case::new("lift-test"), tooth);
        let outcome = run(key, stamp, &lib).unwrap();
        let note = outcome
            .note
            .as_deref()
            .expect("expected a lift note when deep seating folded");
        assert!(
            note.contains("Raised") && note.contains("cervical fold"),
            "expected lift note, got: {note}"
        );
        assert!(
            !note.contains("parametric"),
            "should keep the library crown via lift rather than falling back: {note}"
        );
    }

    fn dome_sized(rx: f64, ry: f64, height: f64) -> dentcraft_mesh::TriMesh {
        let mut m = dome();
        for p in &mut m.positions {
            p.x *= rx / 3.5;
            p.y *= ry / 4.5;
            p.z *= height / 7.0;
        }
        m
    }

    /// An open dome with an asymmetric, unevenly-sampled cervical outline (42 facial + 6 lingual
    /// columns, ovoid in XY) so the cervical vertex mean differs from the area centroid.
    fn asymmetric_dome(rx: f64, ry: f64, height: f64) -> dentcraft_mesh::TriMesh {
        let rows = 10;
        let facial = 42;
        let lingual = 6;
        let cols = facial + lingual;
        let angles: Vec<f64> =
            (0..facial)
                .map(|i| std::f64::consts::PI * i as f64 / facial as f64)
                .chain((0..lingual).map(|i| {
                    std::f64::consts::PI + std::f64::consts::PI * i as f64 / lingual as f64
                }))
                .collect();
        let mut positions = Vec::new();
        for r in 0..rows {
            let phi = std::f64::consts::FRAC_PI_2 * r as f64 / rows as f64;
            for &th in &angles {
                let ovoid = 1.0 + 0.12 * th.sin();
                positions.push(DVec3::new(
                    rx * ovoid * phi.cos() * th.cos(),
                    ry * phi.cos() * th.sin(),
                    height * phi.sin(),
                ));
            }
        }
        let top = positions.len() as u32;
        positions.push(DVec3::new(0.0, 0.0, height));
        let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
        let mut triangles = Vec::new();
        for c in 0..cols {
            for r in 0..rows - 1 {
                triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
                triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
            }
            triangles.push([v(rows - 1, c), v(rows - 1, c + 1), top]);
        }
        dentcraft_mesh::TriMesh::new(positions, triangles)
    }

    fn synthetic_inner() -> Arc<InnerSurface> {
        let die = dentcraft_design::prepared_stump(&dentcraft_design::StumpParams {
            segments: 96,
            ..Default::default()
        })
        .unwrap();
        let inner = dentcraft_design::inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &dentcraft_design::InnerSurfaceParams {
                grid_step: 0.1,
                ..Default::default()
            },
        )
        .unwrap();
        Arc::new(inner)
    }

    /// A material thinner than the default 0.08 mm cervical ledge must still design: the ledge
    /// is capped at the material minimum, and the step says so.
    #[test]
    fn thin_material_below_the_default_ledge_designs_a_crown() {
        let tooth = t(16);
        let key = Key {
            tooth,
            surface: synthetic_inner(),
            anatomy: AnatomyDesign::default(),
            forward: Some(DVec3::Y),
            min_occlusal: 0.05,
            min_wall: 0.05,
        };
        let outcome = run(
            key,
            Stamp::of(&Case::new("test"), tooth),
            &LibrarySource::default(),
        )
        .unwrap_or_else(|e| panic!("0.05 mm material failed: {e}"));
        assert!(outcome.crown.mesh.is_closed());
        assert!(outcome.crown.mesh.signed_volume() > 0.0);
        let note = outcome.note.expect("expected a reduced-ledge note");
        assert!(
            note.contains("ledge") && note.contains("0.05"),
            "unexpected note: {note}"
        );
    }

    #[test]
    fn library_teeth_13_16_33_fit_without_falling_back_to_parametric() {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-anatomy-step-13-16-33-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cols = 48;

        // 13 & 33: tall scalloped canine-like open crown with an asymmetric cervical outline and a
        // lingual overhang directly above the locked cervical line requiring > 1 mm of repair.
        let mut canine = asymmetric_dome(3.5, 4.0, 10.0);
        for p in &mut canine.positions {
            let xf = (p.x / 3.5).clamp(-1.0, 1.0);
            p.z += 2.2 * xf * xf * (1.0 - (p.z / 10.0).clamp(0.0, 1.0));
        }
        for c in 44..=46 {
            let base_z = canine.positions[c].z;
            canine.positions[cols + c].z = base_z - 1.15;
            canine.positions[cols + c].y -= 0.2;
        }
        std::fs::write(
            dir.join("canine.stl"),
            dentcraft_io::write_stl_binary(&canine),
        )
        .unwrap();

        // 16: realistic 1:1 molar-like open crown with an asymmetric cervical outline and a local
        // lingual overhang directly above the locked cervical line that fits at 1:1 scale.
        let mut molar = asymmetric_dome(4.6, 4.8, 7.5);
        for c in 44..=46 {
            let base_z = molar.positions[c].z;
            molar.positions[cols + c].z = base_z - 1.15;
            molar.positions[cols + c].y -= 0.2;
        }
        std::fs::write(
            dir.join("molar16.stl"),
            dentcraft_io::write_stl_binary(&molar),
        )
        .unwrap();

        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [
                { "file": "canine.stl", "serves": [13, 33], "occlusal": [0, 0, 1],
                  "facial": [0, 1, 0], "cervical": [0, 4.0, 0] },
                { "file": "molar16.stl", "serves": [16], "occlusal": [0, 0, 1],
                  "facial": [0, 1, 0], "cervical": [0, 4.8, 0] }
            ] }"#,
        )
        .unwrap();

        let lib = LibrarySource::load(Some(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(lib.error, None);

        let inner = synthetic_inner();
        let inner_verts = inner.mesh.vertex_count();
        let case = Case::new("test");
        for code in [13, 16, 33] {
            let tooth = t(code);
            let key = Key {
                tooth,
                surface: Arc::clone(&inner),
                anatomy: AnatomyDesign::default(),
                forward: Some(DVec3::Y),
                min_occlusal: 1.0,
                min_wall: 0.6,
            };
            let outcome = run(key, Stamp::of(&case, tooth), &lib)
                .unwrap_or_else(|e| panic!("tooth {code} failed: {e}"));
            assert!(outcome.crown.mesh.is_closed(), "{code}: not closed");
            assert!(
                outcome.crown.mesh.signed_volume() > 0.0,
                "{code}: negative volume"
            );
            // Must use the compact library mesh (~480 cap vertices), not the ~9k-vertex parametric
            // crown, keep 1:1 library dimensions, and report the local repair amount.
            assert!(
                outcome.crown.mesh.vertex_count() < inner_verts + 2_000,
                "{code}: unexpectedly large mesh ({} verts), fell back to parametric? note={:?}",
                outcome.crown.mesh.vertex_count(),
                outcome.note
            );
            let note = outcome
                .note
                .as_deref()
                .unwrap_or_else(|| panic!("{code}: expected repair note"));
            assert!(
                !note.contains("parametric") && !note.contains("scaled"),
                "{code}: unexpected note: {note}"
            );
            assert!(
                note.contains("smoothed locally") && note.contains("mm"),
                "{code}: repair amount missing from note: {note}"
            );
            if code == 16 {
                let bounds = outcome.crown.mesh.bounds().unwrap().size();
                assert!(
                    bounds.x > 8.0 && bounds.y > 8.0,
                    "molar 16 did not retain 1:1 library width: {bounds:?}"
                );
            }
        }
    }

    #[test]
    fn oversized_library_tooth_falls_back_to_parametric_instead_of_resizing() {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-anatomy-step-no-resize-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        // A clean, radially valid open crown whose 14 mm cervical diameter and 6.8 mm waist fold
        // across the axis if forced onto the 6 mm preparation at 1:1 scale. Rigid 1:1 placement
        // cannot fit it and library dimensions must never be resized to force a fit, so `run` must
        // fall back to DentCraft's parametric tooth with a note.
        let cols = 40;
        let rings: &[(f64, f64)] = &[
            (7.0, 0.0),
            (4.5, 0.2),
            (3.6, 0.3),
            (3.2, 0.4),
            (6.1, 1.5),
            (9.0, 2.6),
            (8.0, 3.6),
            (7.0, 4.5),
            (4.5, 4.8),
            (2.0, 4.95),
        ];
        let mut positions = Vec::new();
        for &(r, z) in rings {
            for c in 0..cols {
                let th = std::f64::consts::TAU * c as f64 / cols as f64;
                positions.push(DVec3::new(r * th.cos(), r * th.sin(), z));
            }
        }
        let top = positions.len() as u32;
        positions.push(DVec3::new(0.0, 0.0, 5.0));
        let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
        let mut triangles = Vec::new();
        for c in 0..cols {
            for r in 0..rings.len() - 1 {
                triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
                triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
            }
            triangles.push([v(rings.len() - 1, c), v(rings.len() - 1, c + 1), top]);
        }
        let oversized = dentcraft_mesh::TriMesh::new(positions, triangles);
        std::fs::write(
            dir.join("wide16.stl"),
            dentcraft_io::write_stl_binary(&oversized),
        )
        .unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [
                { "file": "wide16.stl", "serves": [16], "occlusal": [0, 0, 1],
                  "facial": [0, 1, 0], "cervical": [0, 7.0, 0] }
            ] }"#,
        )
        .unwrap();

        let lib = LibrarySource::load(Some(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(lib.error, None);

        // Confirm the library tooth itself loads and passes radial certification cleanly.
        let tooth = t(16);
        let (template, repair) = template_for(&lib, tooth, &ShapeParams::default()).unwrap();
        assert_eq!(repair, RadialRepair::default());

        let inner = synthetic_inner();
        let inner_verts = inner.mesh.vertex_count();
        let case = Case::new("test");
        let key = Key {
            tooth,
            surface: Arc::clone(&inner),
            anatomy: AnatomyDesign::default(),
            forward: Some(DVec3::Y),
            min_occlusal: 1.0,
            min_wall: 0.6,
        };
        assert!(
            fit(&key, &template, true).is_err(),
            "rigid 1:1 fit must reject the oversized library tooth instead of scaling it"
        );
        let outcome = run(key, Stamp::of(&case, tooth), &lib).unwrap();
        assert!(outcome.crown.mesh.is_closed());
        assert!(outcome.crown.mesh.signed_volume() > 0.0);
        assert!(
            outcome.crown.mesh.vertex_count() > inner_verts + 5_000,
            "expected parametric fallback rather than a resized library crown"
        );
        let note = outcome.note.expect("expected parametric fallback note");
        assert!(
            note.contains("16") && note.contains("parametric") && !note.contains("scaled"),
            "unexpected fallback note: {note}"
        );
    }

    #[test]
    fn unrepairable_library_tooth_falls_back_to_parametric_with_a_note() {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-anatomy-step-fallback-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        // Deeply inverted crown whose upper wall collapses far below the cervix: exceeds the
        // radial repair budget so the anatomy step must fall back to parametric with a note.
        let mut broken = dome_sized(3.5, 4.5, 7.0);
        for r in 4..=8 {
            for c in 0..40 {
                broken.positions[r * 40 + c].z -= 9.0;
            }
        }
        std::fs::write(
            dir.join("broken13.stl"),
            dentcraft_io::write_stl_binary(&broken),
        )
        .unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [
                { "file": "broken13.stl", "serves": [13], "occlusal": [0, 0, 1],
                  "facial": [0, 1, 0], "cervical": [0, 4.5, 0] }
            ] }"#,
        )
        .unwrap();

        let lib = LibrarySource::load(Some(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(lib.error, None);

        let inner = synthetic_inner();
        let inner_verts = inner.mesh.vertex_count();
        let case = Case::new("test");
        let tooth = t(13);
        let key = Key {
            tooth,
            surface: Arc::clone(&inner),
            anatomy: AnatomyDesign::default(),
            forward: Some(DVec3::Y),
            min_occlusal: 1.0,
            min_wall: 0.6,
        };
        let outcome = run(key, Stamp::of(&case, tooth), &lib).unwrap();
        assert!(outcome.crown.mesh.is_closed());
        assert!(outcome.crown.mesh.signed_volume() > 0.0);
        assert!(
            outcome.crown.mesh.vertex_count() > inner_verts + 5_000,
            "expected parametric crown mesh"
        );
        let note = outcome.note.expect("expected parametric fallback note");
        assert!(
            note.contains("13") && note.contains("parametric"),
            "unexpected fallback note: {note}"
        );
    }
}
