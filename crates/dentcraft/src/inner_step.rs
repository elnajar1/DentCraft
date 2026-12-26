//! The Inner surface step: the restoration's fitting surface over the preparation, offset by the
//! cement gap, sealed at the margin, optionally compensated for a milling bur, bordered so the
//! margin is never a knife edge, and with editable gap / no-gap zones painted on the die.
//!
//! Parameters are the material's defaults overridden per tooth; every change is an undoable edit
//! of the overrides. The surface is computed on a worker whenever the margin, axis, parameters or
//! painted zones change (latest request wins) and drawn as its own translucent mesh alongside the
//! crown border collar. The Section toggle cuts the view through the preparation so the gap and
//! border show.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_case::{Design, Fdi, GapZoneStroke, InnerSurfaceOverrides, Material, ToothDesign};
use dentcraft_design::{
    CrownBorder, DesignError, GapZone, GapZoneEdit, GapZoneMap, InnerSurface, InnerSurfaceParams,
    MarginTracer, classify_gap_zone, crown_border_mesh, gap_zone_map, inner_surface,
};
use dentcraft_mesh::TriMesh;
use dentcraft_render::{Camera, ClipPlane, DrawItem, MeshData, MeshId, Overlay};
use eframe::egui;
use glam::DVec3;

use crate::axis_step::{prep_region, region_centroid, region_seed};
use crate::history::{EditGroup, History};
use crate::i18n::tr;
use crate::margin_step::{MarginStep, arch_scan};
use crate::objects::SceneObject;
use crate::theme::Palette;
use crate::tools::{Pointer, ScanColors, Tool, rgb};
use crate::workflow_panel::InnerCard;

/// Name of the inner surface tool.
pub const INNER: &str = "Inner surface";
/// Undo label of "Reset to material".
pub const RESET_LABEL: &str = "Reset inner surface to material";
/// Renderer id of the inner surface mesh, clear of the scans' ids.
const MESH: MeshId = MeshId(u64::MAX - 1);
/// Renderer id of the crown border preview mesh.
const BORDER_MESH: MeshId = MeshId(u64::MAX - 4);
/// Opacity of the drawn inner surface.
const OPACITY: f32 = 0.65;
/// Opacity of the drawn crown border collar.
const BORDER_OPACITY: f32 = 0.85;
/// Default elevation angle (degrees) when an angled border bevel is added.
pub const DEFAULT_BORDER_ANGLE_DEG: f64 = 45.0;
/// Default milling tool diameter (mm) when enabling tool compensation on a non-milled preset.
pub const DEFAULT_TOOL_DIAMETER_MM: f64 = 1.2;
/// Default radius (mm) of the gap-zone paint brush.
pub const DEFAULT_BRUSH_RADIUS_MM: f64 = 0.6;
/// Allowed brush radius range (mm).
pub const BRUSH_RADIUS_RANGE: RangeInclusive<f64> = 0.2..=2.0;
/// Die vertex colour for the cement-gap zone (cool cyan-blue).
pub const GAP_ZONE_COLOR: [f32; 4] = [0.22, 0.68, 0.88, 0.72];
/// Die vertex colour for the no-gap (margin seal) zone (warm amber-orange).
pub const NO_GAP_ZONE_COLOR: [f32; 4] = [0.92, 0.56, 0.24, 0.72];

/// Active paint brush mode for editing gap / no-gap zones on the die.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrushMode {
    #[default]
    Off,
    /// Paint cement-gap zone (`Shift` inverts to no-gap).
    Gap,
    /// Paint no-gap (seal) zone (`Shift` inverts to gap).
    NoGap,
}

impl BrushMode {
    /// Target zone for a dab (`Some(true)` = Gap, `Some(false)` = NoGap), respecting `shift`.
    pub fn effective_with_gap(self, shift: bool) -> Option<bool> {
        match self {
            Self::Off => None,
            Self::Gap => Some(!shift),
            Self::NoGap => Some(shift),
        }
    }
}

/// One editable numeric inner-surface parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InnerParam {
    CementGap,
    SealGap,
    SealWidth,
    TransitionWidth,
    BorderWidth,
    BorderAngledLength,
    BorderAngle,
    ToolDiameter,
}

impl InnerParam {
    pub const ALL: [Self; 8] = [
        Self::CementGap,
        Self::SealGap,
        Self::SealWidth,
        Self::TransitionWidth,
        Self::BorderWidth,
        Self::BorderAngledLength,
        Self::BorderAngle,
        Self::ToolDiameter,
    ];

    pub const GAP_PARAMS: [Self; 4] = [
        Self::CementGap,
        Self::SealGap,
        Self::SealWidth,
        Self::TransitionWidth,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::CementGap => "Cement gap",
            Self::SealGap => "Seal gap",
            Self::SealWidth => "Seal width",
            Self::TransitionWidth => "Transition width",
            Self::BorderWidth => "Border width",
            Self::BorderAngledLength => "Angled border",
            Self::BorderAngle => "Border angle",
            Self::ToolDiameter => "Tool diameter",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::BorderAngle => "\u{b0}",
            _ => " mm",
        }
    }

    /// Decimals shown and kept: micrometres for gaps, hundredths for widths/lengths/bur,
    /// whole degrees for the border angle.
    pub fn decimals(self) -> usize {
        match self {
            Self::CementGap | Self::SealGap => 3,
            Self::SealWidth
            | Self::TransitionWidth
            | Self::BorderWidth
            | Self::BorderAngledLength
            | Self::ToolDiameter => 2,
            Self::BorderAngle => 0,
        }
    }

    /// Values the panel accepts for `material`.
    pub fn range_for(self, material: &Material) -> RangeInclusive<f64> {
        match self {
            Self::CementGap => {
                let (lo, hi) = material.cement_gap_bounds();
                lo..=hi
            }
            Self::SealGap => 0.0..=0.1,
            Self::SealWidth => {
                let (lo, hi) = material.margin_seal_width_bounds();
                lo..=hi
            }
            Self::TransitionWidth => 0.0..=2.0,
            Self::BorderWidth => {
                let (lo, hi) = material.border_width_bounds();
                lo..=hi
            }
            Self::BorderAngledLength => 0.0..=1.0,
            Self::BorderAngle => 0.0..=75.0,
            Self::ToolDiameter => 0.0..=3.0,
        }
    }

    /// The material default for this parameter.
    pub fn default_for(self, material: &Material) -> f64 {
        let base = InnerSurfaceParams::default();
        match self {
            Self::CementGap => material.cement_gap,
            Self::SealGap => base.seal_gap,
            Self::SealWidth => material.margin_seal_width,
            Self::TransitionWidth => base.transition_width,
            Self::BorderWidth => material.min_border_width,
            Self::BorderAngledLength => 0.0,
            Self::BorderAngle => DEFAULT_BORDER_ANGLE_DEG,
            Self::ToolDiameter => material.tool_diameter.unwrap_or(0.0),
        }
    }

    /// Resolved value of this parameter for `material` and `overrides`.
    pub fn resolved(self, material: &Material, overrides: &InnerSurfaceOverrides) -> f64 {
        let raw = match self {
            Self::CementGap => overrides.cement_gap,
            Self::SealGap => overrides.seal_gap,
            Self::SealWidth => overrides.seal_width,
            Self::TransitionWidth => overrides.transition_width,
            Self::BorderWidth => overrides.border_width,
            Self::BorderAngledLength => overrides.border_angled_length,
            Self::BorderAngle => overrides.border_angle_deg,
            Self::ToolDiameter => overrides.tool_diameter,
        }
        .unwrap_or_else(|| self.default_for(material));
        let r = self.range_for(material);
        raw.clamp(*r.start(), *r.end())
    }

    /// The parameter's value in `params` (for parameters carried by [`InnerSurfaceParams`]).
    #[cfg(test)]
    pub fn get(self, params: &InnerSurfaceParams) -> f64 {
        match self {
            Self::CementGap => params.cement_gap,
            Self::SealGap => params.seal_gap,
            Self::SealWidth => params.margin_seal_width,
            Self::TransitionWidth => params.transition_width,
            Self::ToolDiameter => params.tool_diameter,
            Self::BorderWidth => CrownBorder::default().horizontal_width,
            Self::BorderAngledLength => 0.0,
            Self::BorderAngle => DEFAULT_BORDER_ANGLE_DEG,
        }
    }

    fn slot(self, o: &mut InnerSurfaceOverrides) -> &mut Option<f64> {
        match self {
            Self::CementGap => &mut o.cement_gap,
            Self::SealGap => &mut o.seal_gap,
            Self::SealWidth => &mut o.seal_width,
            Self::TransitionWidth => &mut o.transition_width,
            Self::BorderWidth => &mut o.border_width,
            Self::BorderAngledLength => &mut o.border_angled_length,
            Self::BorderAngle => &mut o.border_angle_deg,
            Self::ToolDiameter => &mut o.tool_diameter,
        }
    }

    fn is_overridden(self, o: &InnerSurfaceOverrides) -> bool {
        match self {
            Self::CementGap => o.cement_gap.is_some(),
            Self::SealGap => o.seal_gap.is_some(),
            Self::SealWidth => o.seal_width.is_some(),
            Self::TransitionWidth => o.transition_width.is_some(),
            Self::BorderWidth => o.border_width.is_some(),
            Self::BorderAngledLength => o.border_angled_length.is_some(),
            Self::BorderAngle => o.border_angle_deg.is_some(),
            Self::ToolDiameter => o.tool_diameter.is_some(),
        }
    }

    /// `value` rounded to the shown decimals and clamped to `material`'s allowed range.
    fn round_for(self, material: &Material, value: f64) -> f64 {
        let scale = 10f64.powi(self.decimals() as i32);
        let r = self.range_for(material);
        ((value * scale).round() / scale).clamp(*r.start(), *r.end())
    }
}

/// The inner-surface parameters of a tooth: the material's cement gap, seal width and milling
/// tool diameter (the algorithm's defaults for the rest), overridden by the tooth's own values
/// and painted gap-zone strokes.
pub fn resolve(material: &Material, overrides: &InnerSurfaceOverrides) -> InnerSurfaceParams {
    let base = InnerSurfaceParams::default();
    InnerSurfaceParams {
        cement_gap: overrides.cement_gap.unwrap_or(material.cement_gap),
        seal_gap: overrides.seal_gap.unwrap_or(base.seal_gap),
        margin_seal_width: overrides.seal_width.unwrap_or(material.margin_seal_width),
        transition_width: overrides.transition_width.unwrap_or(base.transition_width),
        tool_diameter: InnerParam::ToolDiameter.resolved(material, overrides),
        gap_zones: gap_zone_edits(&overrides.gap_zones),
        ..base
    }
}

/// The crown margin border of a tooth: horizontal width clamped to the material's allowed bounds
/// (never below `material.min_border_width`), plus the optional angled bevel.
pub fn resolve_border(material: &Material, overrides: &InnerSurfaceOverrides) -> CrownBorder {
    CrownBorder {
        horizontal_width: InnerParam::BorderWidth.resolved(material, overrides),
        angled_length: InnerParam::BorderAngledLength.resolved(material, overrides),
        angle_deg: InnerParam::BorderAngle.resolved(material, overrides),
    }
}

fn gap_zone_edits(strokes: &[GapZoneStroke]) -> Vec<GapZoneEdit> {
    strokes
        .iter()
        .map(|s| GapZoneEdit {
            center: DVec3::from_array(s.center),
            radius: s.radius,
            with_gap: s.with_gap,
        })
        .collect()
}

/// Undo label of setting `param` to `value` ("Set cement gap 0.040 mm").
pub fn edit_label(param: InnerParam, value: f64) -> String {
    format!(
        "Set {} {:.*}{}",
        param.name().to_lowercase(),
        param.decimals(),
        value,
        param.unit()
    )
}

/// Drops `tooth`'s entry when nothing is left in it.
fn prune(design: &mut Design, tooth: Fdi) {
    if design.teeth.get(&tooth) == Some(&ToothDesign::default()) {
        design.teeth.remove(&tooth);
    }
}

/// Sets `param` of `tooth` to `value` (rounded and clamped) and records the edit. A value equal to
/// the material's default removes the override. Edits in the same open `group` (a drag) merge.
pub fn set_param(
    design: &mut Design,
    history: &mut History,
    material: &Material,
    tooth: Fdi,
    param: InnerParam,
    value: f64,
    group: Option<EditGroup>,
) {
    let value = param.round_for(material, value);
    let default = param.default_for(material);
    let before = design.clone();
    let overrides = &mut design.teeth.entry(tooth).or_default().inner_surface;
    *param.slot(overrides) = ((value - default).abs() > 1e-9).then_some(value);
    prune(design, tooth);
    history.record(&edit_label(param, value), before, design, group);
}

/// Turns milling tool compensation on or off for `tooth`, using the material's bur diameter
/// (or [`DEFAULT_TOOL_DIAMETER_MM`] for printed/cast presets) when turning on.
pub fn set_tool_compensation(
    design: &mut Design,
    history: &mut History,
    material: &Material,
    tooth: Fdi,
    enabled: bool,
) {
    let value = if enabled {
        material.tool_diameter.unwrap_or(DEFAULT_TOOL_DIAMETER_MM)
    } else {
        0.0
    };
    let default = InnerParam::ToolDiameter.default_for(material);
    let before = design.clone();
    let overrides = &mut design.teeth.entry(tooth).or_default().inner_surface;
    overrides.tool_diameter = ((value - default).abs() > 1e-9).then_some(value);
    prune(design, tooth);
    let label = if enabled {
        "Enable tool compensation"
    } else {
        "Disable tool compensation"
    };
    history.record(label, before, design, None);
}

/// Appends one brush dab to `tooth`'s painted gap-zone strokes; dabs in the same `group` merge
/// into one undo step.
pub fn paint_gap_zone(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    stroke: GapZoneStroke,
    group: Option<EditGroup>,
) {
    if !stroke.radius.is_finite()
        || stroke.radius <= 0.0
        || stroke.center.iter().any(|v| !v.is_finite())
    {
        return;
    }
    let before = design.clone();
    design
        .teeth
        .entry(tooth)
        .or_default()
        .inner_surface
        .gap_zones
        .push(stroke);
    let label = if stroke.with_gap {
        "Paint gap zone"
    } else {
        "Paint no-gap zone"
    };
    history.record(label, before, design, group);
}

/// Removes all brush-painted gap-zone strokes of `tooth` as one undoable edit.
pub fn clear_gap_zones(design: &mut Design, history: &mut History, tooth: Fdi) {
    let before = design.clone();
    if let Some(t) = design.teeth.get_mut(&tooth) {
        t.inner_surface.gap_zones.clear();
    }
    prune(design, tooth);
    history.record("Clear painted gap zones", before, design, None);
}

/// Removes one parameter override of `tooth`, restoring it to the material's default.
pub fn reset_param(design: &mut Design, history: &mut History, tooth: Fdi, param: InnerParam) {
    let before = design.clone();
    if let Some(t) = design.teeth.get_mut(&tooth) {
        *param.slot(&mut t.inner_surface) = None;
    }
    prune(design, tooth);
    let label = format!("Reset {} to material", param.name().to_lowercase());
    history.record(&label, before, design, None);
}

/// Removes every override (including painted zones) of `tooth`, back to the material's values.
pub fn reset_params(design: &mut Design, history: &mut History, tooth: Fdi) {
    let before = design.clone();
    if let Some(t) = design.teeth.get_mut(&tooth) {
        t.inner_surface = InnerSurfaceOverrides::default();
    }
    prune(design, tooth);
    history.record(RESET_LABEL, before, design, None);
}

/// The section plane through `centre` that contains `axis` and faces the camera: its normal is the
/// direction towards the camera (`toward_camera`) made perpendicular to the axis, so the half
/// nearer the camera is cut away. Looking along the axis, `up` (the camera's up) stands in.
pub fn section_plane(
    centre: DVec3,
    axis: DVec3,
    toward_camera: DVec3,
    up: DVec3,
) -> Option<ClipPlane> {
    let axis = axis.try_normalize()?;
    let flat = |v: DVec3| (v - axis * v.dot(axis)).try_normalize();
    let normal = flat(toward_camera)
        .filter(|n| n.dot(toward_camera.normalize_or_zero()) > 1e-3)
        .or_else(|| flat(-up))?;
    Some(ClipPlane {
        point: centre.as_vec3(),
        normal: normal.as_vec3(),
    })
}

/// Builds per-vertex die colours for the gap / no-gap zones from a cached [`GapZoneMap`].
fn zone_mesh_colors(
    scan: MeshId,
    mesh: &TriMesh,
    map: &GapZoneMap,
    seal_width: f64,
    strokes: &[GapZoneStroke],
) -> Option<ScanColors> {
    let edits = gap_zone_edits(strokes);
    let mut colors = vec![[0.0_f32; 4]; mesh.positions.len()];
    for (&v, &dist) in map.vertices.iter().zip(&map.distances) {
        let i = v as usize;
        if let Some(&pos) = mesh.positions.get(i) {
            let zone = classify_gap_zone(pos, dist, seal_width, &edits);
            colors[i] = match zone {
                GapZone::Gap => GAP_ZONE_COLOR,
                GapZone::NoGap => NO_GAP_ZONE_COLOR,
            };
        }
    }
    let data = MeshData::with_colors(mesh, &colors).ok()?;
    Some(ScanColors {
        scan,
        data: Arc::new(data),
    })
}

/// Everything the surface depends on: the tooth, its stored margin, its axis, parameters and
/// painted gap-zone strokes.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    tooth: Fdi,
    margin: Vec<DVec3>,
    axis: DVec3,
    params: [f64; 8],
    gap_zones: Vec<GapZoneStroke>,
}

impl Key {
    /// The key of `tooth` in `design`, once it has a margin and an axis.
    pub fn of(design: &Design, material: &Material, tooth: Fdi) -> Option<Key> {
        let t = design.teeth.get(&tooth)?;
        let overrides = &t.inner_surface;
        let resolved = resolve(material, overrides);
        let border = resolve_border(material, overrides);
        Some(Key {
            tooth,
            margin: t.margin.clone()?,
            axis: t.insertion_axis?,
            params: [
                resolved.cement_gap,
                resolved.seal_gap,
                resolved.margin_seal_width,
                resolved.transition_width,
                border.horizontal_width,
                border.angled_length,
                border.angle_deg,
                resolved.tool_diameter,
            ],
            gap_zones: overrides.gap_zones.clone(),
        })
    }

    fn params(&self) -> InnerSurfaceParams {
        InnerSurfaceParams {
            cement_gap: self.params[InnerParam::CementGap.index()],
            seal_gap: self.params[InnerParam::SealGap.index()],
            margin_seal_width: self.params[InnerParam::SealWidth.index()],
            transition_width: self.params[InnerParam::TransitionWidth.index()],
            tool_diameter: self.params[InnerParam::ToolDiameter.index()],
            gap_zones: gap_zone_edits(&self.gap_zones),
            ..InnerSurfaceParams::default()
        }
    }

    fn border(&self) -> CrownBorder {
        CrownBorder {
            horizontal_width: self.params[InnerParam::BorderWidth.index()],
            angled_length: self.params[InnerParam::BorderAngledLength.index()],
            angle_deg: self.params[InnerParam::BorderAngle.index()],
        }
    }
}

/// The preparation found inside a margin, with cached surface distances for live zone colouring.
pub(crate) struct Prep {
    tooth: Fdi,
    margin: Vec<DVec3>,
    scan: MeshId,
    mesh: Arc<TriMesh>,
    /// Triangles of the jaw scan inside the margin.
    pub(crate) region: Vec<u32>,
    pub(crate) centroid: DVec3,
    /// Cached per-vertex distances from `margin` for fast live zone recolouring.
    zone_map: Option<GapZoneMap>,
}

/// Requests sent from [`InnerTool`] to [`InnerStep`].
#[derive(Clone, Copy, Debug)]
enum BrushRequest {
    Dab { point: DVec3, with_gap: bool },
    End,
}

/// State shared by the tool and the step.
#[derive(Default)]
struct Shared {
    mesh: Option<Arc<MeshData>>,
    border_mesh: Option<Arc<MeshData>>,
    /// The surface the mesh shows, for the Anatomy step.
    surface: Option<Arc<InnerSurface>>,
    /// Centre and axis of the section, while the Section toggle is on.
    section: Option<(DVec3, DVec3)>,
    /// Die colours showing the gap / no-gap zones.
    zone_colors: Option<ScanColors>,
    show_zones: bool,
    /// Active brush state for editing gap / no-gap zones on the die.
    brush: BrushMode,
    brush_radius: f64,
    shift: bool,
    hover: Option<DVec3>,
    axis: Option<DVec3>,
    last_dab: Option<DVec3>,
    requests: Vec<BrushRequest>,
}

impl Shared {
    fn queue_dab(&mut self, point: DVec3, force: bool) {
        let Some(with_gap) = self.brush.effective_with_gap(self.shift) else {
            return;
        };
        if !force
            && self
                .last_dab
                .is_some_and(|prev| prev.distance(point) < self.brush_radius * 0.25)
        {
            return;
        }
        self.last_dab = Some(point);
        self.requests.push(BrushRequest::Dab { point, with_gap });
    }
}

/// The viewport tool of the Inner surface step: draws the inner surface, crown border, die gap
/// zones, section cut and gap-zone paint brush.
pub struct InnerTool {
    shared: Rc<RefCell<Shared>>,
}

impl Tool for InnerTool {
    fn name(&self) -> &'static str {
        INNER
    }

    fn picks_surface(&self) -> bool {
        self.shared.borrow().brush != BrushMode::Off
    }

    fn drags_surface(&self) -> bool {
        self.shared.borrow().brush != BrushMode::Off
    }

    fn set_modifiers(&mut self, shift: bool) {
        self.shared.borrow_mut().shift = shift;
    }

    fn hover(&mut self, pointer: Option<&Pointer>) {
        self.shared.borrow_mut().hover = pointer.and_then(|p| p.hit).map(|h| h.point);
    }

    fn click(&mut self, pointer: &Pointer) {
        let Some(hit) = pointer.hit else { return };
        let mut s = self.shared.borrow_mut();
        if s.brush != BrushMode::Off {
            s.queue_dab(hit.point, true);
            s.last_dab = None;
            s.requests.push(BrushRequest::End);
        }
    }

    fn stroke_start(&mut self, pointer: &Pointer) {
        let Some(hit) = pointer.hit else { return };
        let mut s = self.shared.borrow_mut();
        s.last_dab = None;
        s.queue_dab(hit.point, true);
    }

    fn stroke(&mut self, pointer: &Pointer) {
        let Some(hit) = pointer.hit else { return };
        let mut s = self.shared.borrow_mut();
        s.hover = Some(hit.point);
        s.queue_dab(hit.point, false);
    }

    fn stroke_end(&mut self, _pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        s.last_dab = None;
        s.requests.push(BrushRequest::End);
    }

    fn cancel(&mut self) -> bool {
        let mut s = self.shared.borrow_mut();
        if s.brush != BrushMode::Off {
            s.brush = BrushMode::Off;
            s.last_dab = None;
            true
        } else {
            false
        }
    }

    fn overlays(&self, _palette: &Palette) -> Vec<Overlay> {
        let s = self.shared.borrow();
        let (Some(with_gap), Some(center)) = (s.brush.effective_with_gap(s.shift), s.hover) else {
            return Vec::new();
        };
        let axis = s.axis.and_then(|a| a.try_normalize()).unwrap_or(DVec3::Z);
        let u = axis.any_orthonormal_vector();
        let v = axis.cross(u);
        let r = s.brush_radius;
        let segments = 32;
        let points = (0..segments)
            .map(|i| {
                let a = TAU * i as f64 / segments as f64;
                (center + (u * a.cos() + v * a.sin()) * r).as_vec3()
            })
            .collect();
        let c = if with_gap {
            GAP_ZONE_COLOR
        } else {
            NO_GAP_ZONE_COLOR
        };
        vec![Overlay::Polyline {
            points,
            closed: true,
            color: [c[0], c[1], c[2]],
            width_px: 2.0,
        }]
    }

    fn vertex_colors(&self) -> Option<ScanColors> {
        let s = self.shared.borrow();
        s.show_zones.then(|| s.zone_colors.clone()).flatten()
    }

    fn meshes(&self, palette: &Palette) -> Vec<(DrawItem, Arc<MeshData>)> {
        let s = self.shared.borrow();
        let mut out = Vec::new();
        if let Some(m) = s.mesh.clone() {
            out.push((
                DrawItem {
                    mesh: MESH,
                    color: rgb(palette.inner_surface),
                    opacity: OPACITY,
                    visible: true,
                    vertex_colors: false,
                    clip: true,
                },
                m,
            ));
        }
        if let Some(b) = s.border_mesh.clone() {
            out.push((
                DrawItem {
                    mesh: BORDER_MESH,
                    color: rgb(palette.accent),
                    opacity: BORDER_OPACITY,
                    visible: true,
                    vertex_colors: false,
                    clip: true,
                },
                b,
            ));
        }
        out
    }

    fn clip_plane(&self, camera: &Camera) -> Option<ClipPlane> {
        let (centre, axis) = self.shared.borrow().section?;
        let toward = -camera.forward().as_dvec3();
        section_plane(centre, axis, toward, camera.up().as_dvec3())
    }
}

struct Job {
    key: Key,
    scan: MeshId,
    mesh: Arc<TriMesh>,
    tracer: Arc<MarginTracer>,
    seed: DVec3,
    prep: Option<Arc<Prep>>,
}

struct Outcome {
    key: Key,
    prep: Arc<Prep>,
    mesh: Arc<MeshData>,
    border_mesh: Option<Arc<MeshData>>,
    zone_colors: Option<ScanColors>,
    surface: Arc<InnerSurface>,
}

/// One line for a failed computation.
pub fn describe(e: DesignError) -> String {
    match e {
        DesignError::MarginUndercut { depth, sector_deg } => {
            format!(
                "The margin is undercut by {} mm along this axis at azimuth {sector_deg:.1} degrees",
                crate::widgets::fmt_mm(depth, 3)
            )
        }
        e => {
            let text = e.to_string();
            let mut chars = text.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

fn run(job: Job) -> Result<Outcome, String> {
    let params = job.key.params();
    let prep = match job.prep {
        Some(p) => p,
        None => {
            let region = prep_region(&job.tracer, &job.key.margin, job.seed)?;
            let centroid = region_centroid(&job.mesh, &region);
            let zone_map = gap_zone_map(
                &job.mesh,
                &region,
                &job.key.margin,
                params.margin_seal_width,
                &params.gap_zones,
            )
            .ok();
            Arc::new(Prep {
                tooth: job.key.tooth,
                margin: job.key.margin.clone(),
                scan: job.scan,
                mesh: job.mesh.clone(),
                region,
                centroid,
                zone_map,
            })
        }
    };
    let surface = inner_surface(
        &job.mesh,
        &prep.region,
        &job.key.margin,
        job.key.axis,
        &params,
    )
    .map_err(describe)?;
    let border_mesh = crown_border_mesh(&surface, &job.key.border())
        .ok()
        .map(|bm| Arc::new(MeshData::from_mesh(&bm.mesh)));
    let zone_colors = prep.zone_map.as_ref().and_then(|map| {
        zone_mesh_colors(
            prep.scan,
            &prep.mesh,
            map,
            params.margin_seal_width,
            &job.key.gap_zones,
        )
    });
    Ok(Outcome {
        key: job.key,
        prep,
        mesh: Arc::new(MeshData::from_mesh(&surface.mesh)),
        border_mesh,
        zone_colors,
        surface: Arc::new(surface),
    })
}

/// What the step needs from the app for one frame.
pub struct StepFrame<'a> {
    pub design: &'a mut Design,
    pub history: &'a mut History,
    pub material: &'a Material,
    pub objects: &'a [SceneObject],
    /// The Margin step, whose tracers find the preparation.
    pub margin: &'a mut MarginStep,
    /// Tooth being worked on, when the step is active.
    pub tooth: Option<Fdi>,
}

/// The app side of the Inner surface step: worker jobs, the shown surface, crown border,
/// gap-zone colours / brush and section toggle.
pub struct InnerStep {
    shared: Rc<RefCell<Shared>>,
    /// What the surface should be computed for now.
    wanted: Option<Key>,
    /// What the shown surface was computed for.
    shown: Option<Key>,
    /// The last job for this key failed: do not retry it.
    failed: Option<Key>,
    running: bool,
    prep: Option<Arc<Prep>>,
    section: bool,
    show_zones: bool,
    brush_radius: f64,
    tx: Sender<Result<Outcome, (Key, String)>>,
    rx: Receiver<Result<Outcome, (Key, String)>>,
    next_group: u64,
    /// The parameter being dragged and its edit group.
    drag: Option<(InnerParam, EditGroup)>,
    /// Open undo group for an active gap-zone brush stroke.
    paint_group: Option<EditGroup>,
    error: Option<String>,
    repaint: Option<egui::Context>,
    /// The latest surface computed for each tooth and what it was computed from.
    built: BTreeMap<Fdi, (Key, Arc<InnerSurface>)>,
}

impl InnerStep {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        let (tx, rx) = channel();
        let shared = Rc::new(RefCell::new(Shared {
            show_zones: true,
            brush_radius: DEFAULT_BRUSH_RADIUS_MM,
            ..Shared::default()
        }));
        Self {
            shared,
            wanted: None,
            shown: None,
            failed: None,
            running: false,
            prep: None,
            section: false,
            show_zones: true,
            brush_radius: DEFAULT_BRUSH_RADIUS_MM,
            tx,
            rx,
            next_group: 1,
            drag: None,
            paint_group: None,
            error: None,
            repaint,
            built: BTreeMap::new(),
        }
    }

    /// The latest inner surface computed for `tooth`, while its margin, axis and parameters in
    /// the case are still the ones it was computed from. Kept for every tooth, so the viewport
    /// shows the inner surfaces of teeth other than the step's.
    pub fn built(
        &self,
        design: &Design,
        material: &Material,
        tooth: Fdi,
    ) -> Option<Arc<InnerSurface>> {
        let (key, surface) = self.built.get(&tooth)?;
        (Key::of(design, material, tooth).as_ref() == Some(key)).then(|| surface.clone())
    }

    /// Forgets the open case's surface, jobs and error; keeps the Section and zone toggles.
    pub fn reset(&mut self) {
        let section = self.section;
        let show_zones = self.show_zones;
        let brush_radius = self.brush_radius;
        *self = Self::new(self.repaint.take());
        self.section = section;
        self.show_zones = show_zones;
        self.brush_radius = brush_radius;
        let mut s = self.shared.borrow_mut();
        s.show_zones = show_zones;
        s.brush_radius = brush_radius;
    }

    pub fn tool(&self) -> Box<dyn Tool> {
        Box::new(InnerTool {
            shared: self.shared.clone(),
        })
    }

    /// A job is running or the shown surface is out of date.
    pub fn busy(&self) -> bool {
        self.running || (self.wanted.is_some() && self.wanted != self.shown && !self.stuck())
    }

    /// The up-to-date inner surface of `tooth`, once computed.
    pub fn surface(&self, tooth: Fdi) -> Option<Arc<InnerSurface>> {
        let current = self.shown.as_ref().is_some_and(|k| k.tooth == tooth);
        if !current || self.wanted != self.shown {
            return None;
        }
        self.shared.borrow().surface.clone()
    }

    /// The preparation the up-to-date inner surface of `tooth` was computed on.
    pub(crate) fn prep(&self, tooth: Fdi) -> Option<Arc<Prep>> {
        self.surface(tooth)?;
        self.prep.clone().filter(|p| p.tooth == tooth)
    }

    /// The wanted surface failed and waits for a change.
    fn stuck(&self) -> bool {
        self.wanted.is_some() && self.failed == self.wanted
    }

    pub fn set_section(&mut self, on: bool) {
        self.section = on;
    }

    pub fn toggle_section(&mut self) {
        self.section = !self.section;
    }

    pub fn set_show_zones(&mut self, on: bool) {
        self.show_zones = on;
        self.shared.borrow_mut().show_zones = on;
    }

    pub fn set_brush_mode(&mut self, mode: BrushMode) {
        let mut s = self.shared.borrow_mut();
        s.brush = mode;
        s.last_dab = None;
        if mode != BrushMode::Off {
            self.show_zones = true;
            s.show_zones = true;
        }
    }

    pub fn set_brush_radius(&mut self, radius: f64) {
        let radius = ((radius * 100.0).round() / 100.0)
            .clamp(*BRUSH_RADIUS_RANGE.start(), *BRUSH_RADIUS_RANGE.end());
        self.brush_radius = radius;
        self.shared.borrow_mut().brush_radius = radius;
    }

    /// What the step panel shows for `tooth`.
    pub fn card(&self, design: &Design, material: &Material, tooth: Fdi) -> InnerCard {
        let stored = design.teeth.get(&tooth);
        let overrides = stored.map(|t| t.inner_surface.clone()).unwrap_or_default();
        let current = self.wanted.as_ref().is_some_and(|k| k.tooth == tooth);
        let values = InnerParam::ALL.map(|p| p.resolved(material, &overrides));
        let tool_enabled = values[InnerParam::ToolDiameter.index()] > 0.0;
        let brush = self.shared.borrow().brush;
        InnerCard {
            tooth,
            has_margin: stored.is_some_and(|t| t.margin.is_some()),
            has_axis: stored.is_some_and(|t| t.insertion_axis.is_some()),
            values,
            ranges: InnerParam::ALL.map(|p| p.range_for(material)),
            param_overridden: InnerParam::ALL.map(|p| p.is_overridden(&overrides)),
            overridden: !overrides.is_empty(),
            tool_enabled,
            show_zones: self.show_zones,
            brush,
            brush_radius: self.brush_radius,
            painted_strokes: overrides.gap_zones.len(),
            section: self.section,
            busy: (current && self.busy()).then_some("Computing inner surface\u{2026}"),
            error: self.error.clone().filter(|_| current),
        }
    }

    /// Sets `param` of `tooth`; `dragging` merges the changes of one drag into one undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn set_param(
        &mut self,
        design: &mut Design,
        history: &mut History,
        material: &Material,
        tooth: Fdi,
        param: InnerParam,
        value: f64,
        dragging: bool,
    ) {
        let group = if dragging {
            match self.drag {
                Some((p, g)) if p == param => Some(g),
                _ => {
                    self.next_group += 1;
                    let g = EditGroup(self.next_group);
                    self.drag = Some((param, g));
                    Some(g)
                }
            }
        } else {
            self.end_drag(history);
            None
        };
        set_param(design, history, material, tooth, param, value, group);
    }

    /// A parameter drag ended.
    pub fn end_drag(&mut self, history: &mut History) {
        if self.drag.take().is_some() {
            history.end_group();
        }
    }

    /// Recomputes live die zone colours immediately from the cached `Prep` distances.
    fn refresh_zone_colors(&self, design: &Design, material: &Material, tooth: Fdi) {
        let Some(prep) = self.prep.as_ref().filter(|p| p.tooth == tooth) else {
            return;
        };
        let Some(map) = prep.zone_map.as_ref() else {
            return;
        };
        let overrides = design
            .teeth
            .get(&tooth)
            .map(|t| &t.inner_surface)
            .cloned()
            .unwrap_or_default();
        let seal_width = InnerParam::SealWidth.resolved(material, &overrides);
        let colors = zone_mesh_colors(prep.scan, &prep.mesh, map, seal_width, &overrides.gap_zones);
        self.shared.borrow_mut().zone_colors = colors;
    }

    /// Runs one frame: drains brush strokes, follows stored margin/axis/parameters, starts and
    /// finishes worker jobs.
    pub fn update(&mut self, f: StepFrame<'_>) {
        // Drain gap-zone brush strokes queued by InnerTool.
        let requests: Vec<BrushRequest> = std::mem::take(&mut self.shared.borrow_mut().requests);
        if let Some(tooth) = f.tooth
            && !requests.is_empty()
        {
            let mut painted_any = false;
            for req in requests {
                match req {
                    BrushRequest::Dab { point, with_gap } => {
                        let group = *self.paint_group.get_or_insert_with(|| {
                            self.next_group += 1;
                            EditGroup(self.next_group)
                        });
                        paint_gap_zone(
                            f.design,
                            f.history,
                            tooth,
                            GapZoneStroke {
                                center: point.to_array(),
                                radius: self.brush_radius,
                                with_gap,
                            },
                            Some(group),
                        );
                        painted_any = true;
                    }
                    BrushRequest::End => {
                        if self.paint_group.take().is_some() {
                            f.history.end_group();
                        }
                    }
                }
            }
            if painted_any {
                self.refresh_zone_colors(f.design, f.material, tooth);
            }
        } else if self.paint_group.take().is_some() {
            f.history.end_group();
        }

        while let Ok(message) = self.rx.try_recv() {
            self.running = false;
            match message {
                Ok(o) => {
                    self.prep = Some(o.prep);
                    self.built
                        .insert(o.key.tooth, (o.key.clone(), o.surface.clone()));
                    if Some(&o.key) == self.wanted.as_ref() {
                        self.error = None;
                        let mut shared = self.shared.borrow_mut();
                        shared.mesh = Some(o.mesh);
                        shared.border_mesh = o.border_mesh;
                        shared.zone_colors = o.zone_colors;
                        shared.surface = Some(o.surface);
                        drop(shared);
                        self.shown = Some(o.key);
                    }
                }
                Err((key, e)) => {
                    if Some(&key) == self.wanted.as_ref() {
                        self.error = Some(e);
                        self.failed = Some(key);
                    }
                }
            }
        }
        let wanted = f.tooth.and_then(|t| Key::of(f.design, f.material, t));
        if wanted.as_ref().map(|k| k.tooth) != self.shown.as_ref().map(|k| k.tooth) {
            // Another tooth (or none): drop the other tooth's surface now.
            self.shown = None;
            let mut shared = self.shared.borrow_mut();
            shared.mesh = None;
            shared.border_mesh = None;
            shared.zone_colors = None;
            shared.surface = None;
        }
        let key_changed = wanted != self.wanted;
        if key_changed {
            self.error = None;
            self.wanted = wanted;
        }
        if self
            .prep
            .as_ref()
            .zip(self.wanted.as_ref())
            .is_some_and(|(p, k)| p.tooth != k.tooth || p.margin != k.margin)
        {
            self.prep = None;
        }
        if key_changed && let Some(tooth) = f.tooth {
            self.refresh_zone_colors(f.design, f.material, tooth);
        }
        {
            let mut shared = self.shared.borrow_mut();
            shared.axis = self.wanted.as_ref().map(|k| k.axis);
            shared.section = self
                .section
                .then(|| self.prep.as_ref().zip(self.wanted.as_ref()))
                .flatten()
                .map(|(p, k)| (p.centroid, k.axis));
        }
        let Some(key) = self.wanted.clone() else {
            return;
        };
        // Wait for an active brush drag to finish before kicking off a heavy worker rebuild.
        if self.paint_group.is_some()
            || self.running
            || self.shown.as_ref() == Some(&key)
            || self.stuck()
        {
            return;
        }
        let Some(scan) = arch_scan(f.objects, key.tooth) else {
            self.error = Some(tr!("error-no-jaw-tooth"));
            self.failed = Some(key);
            return;
        };
        let tracer = match f.margin.tracer(scan, f.objects) {
            Ok(Some(t)) => t,
            Ok(None) => return,
            Err(e) => {
                self.error = Some(tr!("error-scan-unusable", reason = e.to_string()));
                self.failed = Some(key);
                return;
            }
        };
        let Some(loaded) = f
            .objects
            .iter()
            .find(|o| o.id == scan)
            .and_then(|o| o.loaded())
        else {
            return;
        };
        let Some(seed) = region_seed(&key.margin, key.axis, &loaded.bvh, &loaded.mesh) else {
            self.error = Some(tr!("error-no-preparation"));
            self.failed = Some(key);
            return;
        };
        let job = Job {
            key,
            scan,
            mesh: tracer.mesh().clone(),
            tracer,
            seed,
            prep: self.prep.clone(),
        };
        self.running = true;
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let key = job.key.clone();
        crate::crash::spawn_worker(
            "inner surface",
            move || run(job),
            move |result| {
                let _ = tx.send(result.and_then(|r| r).map_err(|e| (key, e)));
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

    fn design_with(tooth: Fdi) -> Design {
        let mut design = Design::default();
        let d = design.teeth.entry(tooth).or_default();
        d.margin = Some(vec![DVec3::X, DVec3::Y, -DVec3::X]);
        d.insertion_axis = Some(DVec3::Z);
        design
    }

    #[test]
    fn parameters_are_the_material_overridden_by_the_tooth() {
        let material = Material::zirconia();
        let base = resolve(&material, &InnerSurfaceOverrides::default());
        assert_eq!(base.cement_gap, material.cement_gap);
        assert_eq!(base.margin_seal_width, material.margin_seal_width);
        assert_eq!(base.seal_gap, InnerSurfaceParams::default().seal_gap);
        assert_eq!(
            base.transition_width,
            InnerSurfaceParams::default().transition_width
        );
        assert_eq!(base.tool_diameter, material.tool_diameter.unwrap());
        assert_eq!(base.grid_step, InnerSurfaceParams::default().grid_step);
        let border = resolve_border(&material, &InnerSurfaceOverrides::default());
        assert_eq!(border.horizontal_width, material.min_border_width);
        assert_eq!(border.angled_length, 0.0);

        let over = InnerSurfaceOverrides {
            cement_gap: Some(0.07),
            seal_gap: Some(0.01),
            seal_width: None,
            transition_width: Some(1.2),
            border_width: Some(0.35),
            border_angled_length: Some(0.25),
            border_angle_deg: Some(30.0),
            tool_diameter: Some(1.0),
            gap_zones: vec![GapZoneStroke {
                center: [1.0, 2.0, 3.0],
                radius: 0.5,
                with_gap: false,
            }],
        };
        let p = resolve(&material, &over);
        assert_eq!(
            InnerParam::GAP_PARAMS.map(|q| q.get(&p)),
            [0.07, 0.01, material.margin_seal_width, 1.2]
        );
        assert_eq!(p.tool_diameter, 1.0);
        assert_eq!(p.gap_zones.len(), 1);
        let b = resolve_border(&material, &over);
        assert_eq!(
            b,
            CrownBorder {
                horizontal_width: 0.35,
                angled_length: 0.25,
                angle_deg: 30.0,
            }
        );
    }

    #[test]
    fn a_parameter_edit_stores_an_override_and_undoes() {
        let tooth = t(36);
        let material = Material::zirconia();
        let mut design = design_with(tooth);
        let mut history = History::default();
        let mut step = InnerStep::new(None);
        step.set_param(
            &mut design,
            &mut history,
            &material,
            tooth,
            InnerParam::CementGap,
            0.04,
            false,
        );
        assert_eq!(history.undo_label(), Some("Set cement gap 0.040 mm"));
        assert_eq!(design.teeth[&tooth].inner_surface.cement_gap, Some(0.04));
        assert_eq!(material.cement_gap, 0.05, "the material is untouched");
        // A drag is one undo step, named for its last value.
        for v in [0.81, 0.86, 0.9] {
            step.set_param(
                &mut design,
                &mut history,
                &material,
                tooth,
                InnerParam::SealWidth,
                v,
                true,
            );
        }
        step.end_drag(&mut history);
        assert_eq!(history.undo_label(), Some("Set seal width 0.90 mm"));
        assert_eq!(
            history.undo(&mut design).as_deref(),
            Some("Set seal width 0.90 mm")
        );
        assert_eq!(design.teeth[&tooth].inner_surface.seal_width, None);
        // Setting the material's own value removes the override.
        set_param(
            &mut design,
            &mut history,
            &material,
            tooth,
            InnerParam::CementGap,
            material.cement_gap,
            None,
        );
        assert!(design.teeth[&tooth].inner_surface.is_empty());
        history.undo(&mut design);
        reset_params(&mut design, &mut history, tooth);
        assert_eq!(history.undo_label(), Some(RESET_LABEL));
        assert!(design.teeth[&tooth].inner_surface.is_empty());
        history.undo(&mut design);
        assert_eq!(design.teeth[&tooth].inner_surface.cement_gap, Some(0.04));
        // Values are rounded to the shown decimals and clamped to the range.
        set_param(
            &mut design,
            &mut history,
            &material,
            tooth,
            InnerParam::TransitionWidth,
            9.0,
            None,
        );
        assert_eq!(history.undo_label(), Some("Set transition width 2.00 mm"));
    }

    #[test]
    fn border_width_and_tool_compensation_respect_material_limits() {
        let tooth = t(36);
        let zirconia = Material::zirconia();
        let emax = Material::lithium_disilicate();
        let resin = Material::printed_resin();
        let mut design = design_with(tooth);
        let mut history = History::default();

        // Border width clamps to material minimum (0.2 for zirconia, 0.3 for lithium disilicate).
        set_param(
            &mut design,
            &mut history,
            &zirconia,
            tooth,
            InnerParam::BorderWidth,
            0.05,
            None,
        );
        // Clamped to 0.20 (the zirconia default) -> no override stored.
        assert_eq!(design.teeth[&tooth].inner_surface.border_width, None);
        assert_eq!(
            resolve_border(&zirconia, &design.teeth[&tooth].inner_surface).horizontal_width,
            0.2
        );
        set_param(
            &mut design,
            &mut history,
            &emax,
            tooth,
            InnerParam::BorderWidth,
            0.1,
            None,
        );
        assert_eq!(
            resolve_border(&emax, &design.teeth[&tooth].inner_surface).horizontal_width,
            0.3
        );
        set_param(
            &mut design,
            &mut history,
            &emax,
            tooth,
            InnerParam::BorderWidth,
            0.45,
            None,
        );
        assert_eq!(design.teeth[&tooth].inner_surface.border_width, Some(0.45));

        // Tool compensation toggle for milled zirconia vs printed resin.
        set_tool_compensation(&mut design, &mut history, &zirconia, tooth, false);
        assert_eq!(design.teeth[&tooth].inner_surface.tool_diameter, Some(0.0));
        set_tool_compensation(&mut design, &mut history, &zirconia, tooth, true);
        assert_eq!(design.teeth[&tooth].inner_surface.tool_diameter, None);

        set_tool_compensation(&mut design, &mut history, &resin, tooth, true);
        assert_eq!(
            design.teeth[&tooth].inner_surface.tool_diameter,
            Some(DEFAULT_TOOL_DIAMETER_MM)
        );
        set_tool_compensation(&mut design, &mut history, &resin, tooth, false);
        assert_eq!(design.teeth[&tooth].inner_surface.tool_diameter, None);
    }

    #[test]
    fn gap_zone_brush_paints_inverts_with_shift_and_undoes() {
        assert_eq!(BrushMode::Off.effective_with_gap(false), None);
        assert_eq!(BrushMode::Gap.effective_with_gap(false), Some(true));
        assert_eq!(BrushMode::Gap.effective_with_gap(true), Some(false));
        assert_eq!(BrushMode::NoGap.effective_with_gap(false), Some(false));
        assert_eq!(BrushMode::NoGap.effective_with_gap(true), Some(true));

        let tooth = t(36);
        let mut design = design_with(tooth);
        let mut history = History::default();
        let group = EditGroup(99);
        paint_gap_zone(
            &mut design,
            &mut history,
            tooth,
            GapZoneStroke {
                center: [0.0, 0.0, 5.0],
                radius: 0.6,
                with_gap: false,
            },
            Some(group),
        );
        paint_gap_zone(
            &mut design,
            &mut history,
            tooth,
            GapZoneStroke {
                center: [0.5, 0.0, 5.0],
                radius: 0.6,
                with_gap: false,
            },
            Some(group),
        );
        history.end_group();
        assert_eq!(design.teeth[&tooth].inner_surface.gap_zones.len(), 2);
        assert_eq!(history.undo_label(), Some("Paint no-gap zone"));

        // Undo reverts the entire stroke in one step.
        history.undo(&mut design);
        assert!(design.teeth[&tooth].inner_surface.gap_zones.is_empty());
        history.redo(&mut design);
        assert_eq!(design.teeth[&tooth].inner_surface.gap_zones.len(), 2);

        clear_gap_zones(&mut design, &mut history, tooth);
        assert!(design.teeth[&tooth].inner_surface.gap_zones.is_empty());
        history.undo(&mut design);
        assert_eq!(design.teeth[&tooth].inner_surface.gap_zones.len(), 2);
    }

    #[test]
    fn sliders_clamp_to_material_range_and_reset_individually() {
        let tooth = t(36);
        let zirconia = Material::zirconia();
        let resin = Material::printed_resin();
        let mut design = design_with(tooth);
        let mut history = History::default();
        let step = InnerStep::new(None);

        // Zirconia clamps cement gap to 0.02..=0.15 mm; printed resin allows up to 0.20 mm.
        set_param(
            &mut design,
            &mut history,
            &zirconia,
            tooth,
            InnerParam::CementGap,
            0.005,
            None,
        );
        assert_eq!(design.teeth[&tooth].inner_surface.cement_gap, Some(0.02));
        set_param(
            &mut design,
            &mut history,
            &zirconia,
            tooth,
            InnerParam::CementGap,
            0.19,
            None,
        );
        assert_eq!(design.teeth[&tooth].inner_surface.cement_gap, Some(0.15));
        set_param(
            &mut design,
            &mut history,
            &resin,
            tooth,
            InnerParam::CementGap,
            0.19,
            None,
        );
        assert_eq!(design.teeth[&tooth].inner_surface.cement_gap, Some(0.19));

        // Override seal width too, then reset only cement gap; seal width stays overridden.
        set_param(
            &mut design,
            &mut history,
            &resin,
            tooth,
            InnerParam::SealWidth,
            1.1,
            None,
        );
        let card = step.card(&design, &resin, tooth);
        assert!(card.param_overridden[InnerParam::CementGap.index()]);
        assert!(!card.param_overridden[InnerParam::SealGap.index()]);
        assert!(card.param_overridden[InnerParam::SealWidth.index()]);
        assert!(!card.param_overridden[InnerParam::TransitionWidth.index()]);
        assert_eq!(card.ranges[0], 0.04..=0.20);

        reset_param(&mut design, &mut history, tooth, InnerParam::CementGap);
        assert_eq!(history.undo_label(), Some("Reset cement gap to material"));
        assert_eq!(design.teeth[&tooth].inner_surface.cement_gap, None);
        assert_eq!(design.teeth[&tooth].inner_surface.seal_width, Some(1.1));
        let card = step.card(&design, &resin, tooth);
        assert!(!card.param_overridden[InnerParam::CementGap.index()]);
        assert!(card.param_overridden[InnerParam::SealWidth.index()]);

        // Undo restores the cement-gap override.
        history.undo(&mut design);
        assert_eq!(design.teeth[&tooth].inner_surface.cement_gap, Some(0.19));
    }

    #[test]
    fn the_section_plane_contains_the_axis_and_faces_the_camera() {
        let centre = DVec3::new(1.0, 2.0, 3.0);
        let axis = DVec3::new(0.0, 0.3, 1.0).normalize();
        let toward = DVec3::new(0.2, -1.0, 0.4).normalize();
        let plane = section_plane(centre, axis, toward, DVec3::Z).unwrap();
        let n = plane.normal.as_dvec3();
        assert!((n.length() - 1.0).abs() < 1e-6);
        assert!(n.dot(axis).abs() < 1e-6, "the axis lies in the plane");
        assert!(n.dot(toward) > 0.5, "the cut-away side faces the camera");
        assert!(plane.point.as_dvec3().distance(centre) < 1e-6);
        // Looking straight down the axis: the camera's up stands in.
        let plane = section_plane(centre, axis, axis, DVec3::X).unwrap();
        let n = plane.normal.as_dvec3();
        assert!(n.dot(axis).abs() < 1e-6 && n.dot(DVec3::X) < -0.99);
        assert!(section_plane(centre, DVec3::ZERO, toward, DVec3::Z).is_none());
    }

    #[test]
    fn the_surface_is_recomputed_when_margin_axis_or_parameters_change() {
        let tooth = t(36);
        let material = Material::zirconia();
        let mut design = design_with(tooth);
        let mut history = History::default();
        let key = Key::of(&design, &material, tooth).unwrap();
        let mut step = InnerStep::new(None);
        let mut margin = MarginStep::new(None);
        let frame = |d: &mut Design, h: &mut History, m: &mut MarginStep, s: &mut InnerStep| {
            s.update(StepFrame {
                design: d,
                history: h,
                material: &material,
                objects: &[],
                margin: m,
                tooth: Some(tooth),
            });
        };
        frame(&mut design, &mut history, &mut margin, &mut step);
        assert_eq!(step.wanted.as_ref(), Some(&key));
        // No scan to compute on: the key fails once and is not retried.
        assert!(step.error.is_some() && !step.busy());
        // Pretend the surface was computed for this key.
        step.failed = None;
        step.error = None;
        step.shown = Some(key.clone());
        frame(&mut design, &mut history, &mut margin, &mut step);
        assert!(!step.busy(), "nothing changed");
        // Another tooth's edit changes nothing.
        design.teeth.entry(t(37)).or_default().insertion_axis = Some(DVec3::X);
        frame(&mut design, &mut history, &mut margin, &mut step);
        assert!(!step.busy() && step.error.is_none());
        let edits: [fn(&mut ToothDesign); 6] = [
            |d| d.margin.as_mut().unwrap().push(DVec3::NEG_Y),
            |d| d.insertion_axis = Some(DVec3::new(0.0, 0.1, 1.0)),
            |d| d.inner_surface.cement_gap = Some(0.08),
            |d| d.inner_surface.border_width = Some(0.3),
            |d| d.inner_surface.tool_diameter = Some(0.0),
            |d| {
                d.inner_surface.gap_zones.push(GapZoneStroke {
                    center: [0.0, 0.0, 0.0],
                    radius: 0.5,
                    with_gap: false,
                });
            },
        ];
        for edit in edits {
            let mut changed = design.clone();
            edit(changed.teeth.get_mut(&tooth).unwrap());
            frame(&mut changed, &mut history, &mut margin, &mut step);
            assert_ne!(step.wanted.as_ref(), Some(&key));
            // No scan: the new key is tried (and fails) instead of keeping the old surface.
            assert_eq!(step.failed, step.wanted);
            step.failed = None;
            step.shown = Some(key.clone());
            frame(&mut design, &mut history, &mut margin, &mut step);
            assert!(!step.busy());
        }
        // No margin or no axis: nothing to compute.
        design.teeth.get_mut(&tooth).unwrap().insertion_axis = None;
        frame(&mut design, &mut history, &mut margin, &mut step);
        assert!(step.wanted.is_none() && !step.busy());
    }
}
