//! The Sculpt step: free-form brush refinement of a tooth's crown with live 3D brush preview,
//! fixed margin band and inner surface, painted region protection and per-stroke undo/redo.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;

use dentcraft_case::Fdi;
use dentcraft_design::{
    BrushKind, BrushParams, Crown, DEFAULT_MARGIN_BAND_MM, FalloffCurve, InnerSurface, SculptMask,
    StrokeSample, apply_stroke_with_adjacency, resample_stroke,
};
use dentcraft_mesh::{Bvh, VertexAdjacency};
use dentcraft_render::{DrawItem, MeshData, MeshId, Overlay};
use glam::{DVec3, Vec3};

use crate::theme::Palette;
use crate::tools::{Pointer, Tool, rgb};

/// Name of the sculpt viewport tool.
pub const SCULPT: &str = "Sculpt";
/// Allowed brush radius range, in millimetres.
pub const RADIUS_RANGE: RangeInclusive<f64> = 0.3..=5.0;
/// Allowed brush strength range.
pub const STRENGTH_RANGE: RangeInclusive<f64> = 0.02..=1.0;
/// Step size (mm) when resizing the brush with `[` / `]`.
pub const RADIUS_STEP_MM: f64 = 0.2;
/// Renderer id of the live sculpted crown mesh, clear of all other step ids.
const MESH: MeshId = MeshId(u64::MAX - 4);
/// Maximum number of strokes kept in the per-tooth undo stack.
const UNDO_CAP: usize = 200;
/// Number of segments around the 3D brush ring overlay.
const RING_POINTS: usize = 40;
/// Maximum grab displacement from a single drag, in multiples of the brush radius.
const MAX_GRAB_RADII: f64 = 3.0;

/// Active brush or mask-painting mode in the Sculpt step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SculptMode {
    Brush(BrushKind),
    Mask,
}

impl Default for SculptMode {
    fn default() -> Self {
        Self::Brush(BrushKind::Add)
    }
}

impl SculptMode {
    pub const ALL: [Self; 7] = [
        Self::Brush(BrushKind::Add),
        Self::Brush(BrushKind::Remove),
        Self::Brush(BrushKind::Smooth),
        Self::Brush(BrushKind::Flatten),
        Self::Brush(BrushKind::Grab),
        Self::Brush(BrushKind::Crease),
        Self::Mask,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Brush(k) => k.label(),
            Self::Mask => "Mask",
        }
    }

    /// Tooltip describing the brush and its keyboard shortcut.
    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Brush(BrushKind::Add) => {
                "Add material along the surface normal (A) · Hold Shift to remove"
            }
            Self::Brush(BrushKind::Remove) => {
                "Remove material along the surface normal (R, or hold Shift with Add)"
            }
            Self::Brush(BrushKind::Smooth) => "Smooth surface roughness and curvature (S)",
            Self::Brush(BrushKind::Flatten) => "Flatten surface toward the local average plane (L)",
            Self::Brush(BrushKind::Grab) => {
                "Grab and drag the surface smoothly with the cursor (G)"
            }
            Self::Brush(BrushKind::Crease) => "Carve a sharp groove or developmental fissure (C)",
            Self::Mask => "Paint protected area on the crown (M) · Hold Shift to erase mask",
        }
    }
}

/// What the Sculpt step's wizard card shows for the active tooth.
#[derive(Clone, Debug, PartialEq)]
pub struct SculptCard {
    pub tooth: Fdi,
    pub has_crown: bool,
    pub busy: Option<&'static str>,
    pub mode: SculptMode,
    pub radius_mm: f64,
    pub strength: f64,
    pub falloff: FalloffCurve,
    pub protect_selected: bool,
    pub masked_vertices: usize,
    pub can_undo: bool,
    pub undo_label: Option<String>,
    pub can_redo: bool,
    pub redo_label: Option<String>,
    pub can_reset: bool,
    pub stroke_count: usize,
}

#[derive(Clone, Debug)]
struct StrokeUndo {
    label: String,
    /// `(vertex_index, position_before, position_after)` for vertices displaced by the stroke.
    changes: Vec<(u32, DVec3, DVec3)>,
}

struct ToothSculpt {
    /// Upstream crown (from Contacts or Anatomy) this sculpt session started from.
    upstream: Arc<Crown>,
    /// Live mutable sculpted crown.
    crown: Crown,
    /// Shared snapshot published to the scene objects and STL exporter.
    published: Arc<Crown>,
    /// Acceleration structure for cursor raycasts against `crown.mesh`.
    bvh: Bvh,
    /// One-ring topology cached once per crown (topology never changes during sculpting).
    adjacency: VertexAdjacency,
    /// Fixed margin/inner lock plus user-painted protected region.
    mask: SculptMask,
    /// Render mesh with vertex colours showing fixed margin band and painted protection mask.
    render: Arc<MeshData>,
    undo: Vec<StrokeUndo>,
    redo: Vec<StrokeUndo>,
}

impl ToothSculpt {
    fn new(upstream: Arc<Crown>, inner: Option<&InnerSurface>, protect_selected: bool) -> Self {
        let crown = (*upstream).clone();
        let bvh = Bvh::build(&crown.mesh);
        let adjacency = crown.mesh.vertex_adjacency();
        let mut mask = SculptMask::for_crown(&crown, inner, DEFAULT_MARGIN_BAND_MM);
        mask.protect_selected = protect_selected;
        let render = build_render_mesh(&crown, &mask);
        let published = upstream.clone();
        Self {
            upstream,
            crown,
            published,
            bvh,
            adjacency,
            mask,
            render,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    fn is_modified(&self) -> bool {
        self.crown.mesh.positions != self.upstream.mesh.positions
    }

    fn refresh_render(&mut self) {
        self.render = build_render_mesh(&self.crown, &self.mask);
    }

    fn commit_geometry_change(&mut self, label: String, before: &[DVec3]) -> bool {
        let changes: Vec<(u32, DVec3, DVec3)> = before
            .iter()
            .zip(&self.crown.mesh.positions)
            .enumerate()
            .filter_map(|(i, (&a, &b))| (a != b).then_some((i as u32, a, b)))
            .collect();
        if changes.is_empty() {
            return false;
        }
        self.bvh = Bvh::build(&self.crown.mesh);
        self.published = Arc::new(self.crown.clone());
        self.refresh_render();
        self.redo.clear();
        self.undo.push(StrokeUndo { label, changes });
        if self.undo.len() > UNDO_CAP {
            let excess = self.undo.len() - UNDO_CAP;
            self.undo.drain(..excess);
        }
        true
    }

    fn undo(&mut self) -> bool {
        let Some(entry) = self.undo.pop() else {
            return false;
        };
        for &(v, before, _) in &entry.changes {
            if let Some(pos) = self.crown.mesh.positions.get_mut(v as usize) {
                *pos = before;
            }
        }
        self.redo.push(entry);
        self.bvh = Bvh::build(&self.crown.mesh);
        self.published = Arc::new(self.crown.clone());
        self.refresh_render();
        true
    }

    fn redo(&mut self) -> bool {
        let Some(entry) = self.redo.pop() else {
            return false;
        };
        for &(v, _, after) in &entry.changes {
            if let Some(pos) = self.crown.mesh.positions.get_mut(v as usize) {
                *pos = after;
            }
        }
        self.undo.push(entry);
        self.bvh = Bvh::build(&self.crown.mesh);
        self.published = Arc::new(self.crown.clone());
        self.refresh_render();
        true
    }

    fn reset_to_upstream(&mut self) -> bool {
        if !self.is_modified() {
            return false;
        }
        let before = self.crown.mesh.positions.clone();
        self.crown
            .mesh
            .positions
            .clone_from(&self.upstream.mesh.positions);
        self.commit_geometry_change("Reset sculpt".to_owned(), &before)
    }
}

enum ActiveStrokeKind {
    Surface {
        brush: BrushKind,
        last_stamp: DVec3,
        last_normal: DVec3,
    },
    Grab {
        anchor: DVec3,
        normal: DVec3,
        plane_normal: DVec3,
    },
    Mask {
        erase: bool,
        last_stamp: DVec3,
    },
}

struct ActiveStroke {
    tooth: Fdi,
    label: String,
    start_positions: Vec<DVec3>,
    kind: ActiveStrokeKind,
}

struct Shared {
    tooth: Option<Fdi>,
    mode: SculptMode,
    radius_mm: f64,
    strength: f64,
    falloff: FalloffCurve,
    protect_selected: bool,
    shift: bool,
    /// Hover hit on the active crown: `(surface_point, outward_normal)`.
    hover: Option<(DVec3, DVec3)>,
    active_stroke: Option<ActiveStroke>,
    teeth: BTreeMap<Fdi, ToothSculpt>,
}

impl Default for Shared {
    fn default() -> Self {
        let defaults = BrushParams::default();
        Self {
            tooth: None,
            mode: SculptMode::default(),
            radius_mm: defaults.radius_mm,
            strength: defaults.strength,
            falloff: defaults.falloff,
            protect_selected: true,
            shift: false,
            hover: None,
            active_stroke: None,
            teeth: BTreeMap::new(),
        }
    }
}

impl Shared {
    fn active_state(&self) -> Option<&ToothSculpt> {
        self.teeth.get(&self.tooth?)
    }

    fn active_state_mut(&mut self) -> Option<&mut ToothSculpt> {
        let tooth = self.tooth?;
        self.teeth.get_mut(&tooth)
    }

    fn raycast_crown(&self, ray: (DVec3, DVec3)) -> Option<(DVec3, DVec3)> {
        let state = self.active_state()?;
        let hit = state.bvh.raycast(&state.crown.mesh, ray.0, ray.1)?;
        let normal = state
            .crown
            .mesh
            .triangle_cross(hit.triangle as usize)
            .try_normalize()
            .unwrap_or_else(|| (-ray.1).normalize_or_zero());
        Some((hit.point, normal))
    }

    fn brush_params(&self, kind: BrushKind) -> BrushParams {
        BrushParams {
            kind,
            radius_mm: self.radius_mm,
            strength: self.strength,
            falloff: self.falloff,
        }
    }

    fn stamp_spacing(&self) -> f64 {
        (self.radius_mm * 0.25).max(0.05)
    }

    fn click(&mut self, pointer: &Pointer) {
        let Some(ray) = pointer.ray else { return };
        let Some((point, normal)) = self.raycast_crown(ray) else {
            return;
        };
        self.hover = Some((point, normal));
        let shift = self.shift;
        match self.mode {
            SculptMode::Mask => {
                let radius = self.radius_mm;
                if let Some(state) = self.active_state_mut()
                    && state.mask.paint(&state.crown.mesh, point, radius, shift) > 0
                {
                    state.refresh_render();
                }
            }
            SculptMode::Brush(BrushKind::Grab) => {
                // Grab needs a drag vector; a stationary click changes nothing.
            }
            SculptMode::Brush(kind) => {
                let effective = kind.effective(shift);
                let params = self.brush_params(effective);
                let label = format!("{} brush", effective.label());
                if let Some(state) = self.active_state_mut() {
                    let before = state.crown.mesh.positions.clone();
                    apply_stroke_with_adjacency(
                        &mut state.crown.mesh,
                        &params,
                        &[StrokeSample::at(point, normal)],
                        &state.mask,
                        Some(&state.adjacency),
                    );
                    state.commit_geometry_change(label, &before);
                }
            }
        }
    }

    fn stroke_start(&mut self, pointer: &Pointer, shift: bool) -> bool {
        self.shift = shift;
        let Some(tooth) = self.tooth else {
            return false;
        };
        let Some(ray) = pointer.ray else {
            return false;
        };
        let Some((point, normal)) = self.raycast_crown(ray) else {
            return false;
        };
        self.hover = Some((point, normal));

        match self.mode {
            SculptMode::Mask => {
                let radius = self.radius_mm;
                if let Some(state) = self.teeth.get_mut(&tooth)
                    && state.mask.paint(&state.crown.mesh, point, radius, shift) > 0
                {
                    state.refresh_render();
                }
                self.active_stroke = Some(ActiveStroke {
                    tooth,
                    label: String::new(),
                    start_positions: Vec::new(),
                    kind: ActiveStrokeKind::Mask {
                        erase: shift,
                        last_stamp: point,
                    },
                });
                true
            }
            SculptMode::Brush(BrushKind::Grab) => {
                let Some(state) = self.teeth.get(&tooth) else {
                    return false;
                };
                let plane_normal = ray.1.try_normalize().unwrap_or(normal);
                self.active_stroke = Some(ActiveStroke {
                    tooth,
                    label: "Grab brush".to_owned(),
                    start_positions: state.crown.mesh.positions.clone(),
                    kind: ActiveStrokeKind::Grab {
                        anchor: point,
                        normal,
                        plane_normal,
                    },
                });
                true
            }
            SculptMode::Brush(kind) => {
                let effective = kind.effective(shift);
                let params = self.brush_params(effective);
                let Some(state) = self.teeth.get_mut(&tooth) else {
                    return false;
                };
                let start_positions = state.crown.mesh.positions.clone();
                apply_stroke_with_adjacency(
                    &mut state.crown.mesh,
                    &params,
                    &[StrokeSample::at(point, normal)],
                    &state.mask,
                    Some(&state.adjacency),
                );
                state.bvh = Bvh::build(&state.crown.mesh);
                state.refresh_render();
                self.active_stroke = Some(ActiveStroke {
                    tooth,
                    label: format!("{} brush", effective.label()),
                    start_positions,
                    kind: ActiveStrokeKind::Surface {
                        brush: effective,
                        last_stamp: point,
                        last_normal: normal,
                    },
                });
                true
            }
        }
    }

    fn stroke_move(&mut self, pointer: &Pointer, shift: bool) {
        self.shift = shift;
        let Some(ray) = pointer.ray else { return };
        let spacing = self.stamp_spacing();
        let radius = self.radius_mm;
        let strength = self.strength;
        let falloff = self.falloff;

        let Some(stroke) = self.active_stroke.as_mut() else {
            return;
        };
        let tooth = stroke.tooth;

        match &mut stroke.kind {
            ActiveStrokeKind::Grab {
                anchor,
                normal,
                plane_normal,
            } => {
                let denom = ray.1.dot(*plane_normal);
                if denom.abs() < 1e-6 {
                    return;
                }
                let t = (*anchor - ray.0).dot(*plane_normal) / denom;
                if !t.is_finite() || t <= 0.0 {
                    return;
                }
                let target = ray.0 + ray.1 * t;
                let delta = (target - *anchor).clamp_length_max(radius * MAX_GRAB_RADII);
                self.hover = Some((*anchor + delta, *normal));
                let params = BrushParams {
                    kind: BrushKind::Grab,
                    radius_mm: radius,
                    strength,
                    falloff,
                };
                if let Some(state) = self.teeth.get_mut(&tooth) {
                    state
                        .crown
                        .mesh
                        .positions
                        .copy_from_slice(&stroke.start_positions);
                    apply_stroke_with_adjacency(
                        &mut state.crown.mesh,
                        &params,
                        &[StrokeSample::grab(*anchor, *normal, delta)],
                        &state.mask,
                        Some(&state.adjacency),
                    );
                    state.refresh_render();
                }
            }
            ActiveStrokeKind::Surface {
                brush,
                last_stamp,
                last_normal,
            } => {
                let Some(state) = self.teeth.get_mut(&tooth) else {
                    return;
                };
                let Some(hit) = state.bvh.raycast(&state.crown.mesh, ray.0, ray.1) else {
                    return;
                };
                let normal = state
                    .crown
                    .mesh
                    .triangle_cross(hit.triangle as usize)
                    .try_normalize()
                    .unwrap_or(*last_normal);
                self.hover = Some((hit.point, normal));
                if hit.point.distance(*last_stamp) < spacing {
                    return;
                }
                let samples = resample_stroke(
                    &[
                        StrokeSample::at(*last_stamp, *last_normal),
                        StrokeSample::at(hit.point, normal),
                    ],
                    spacing,
                );
                let params = BrushParams {
                    kind: *brush,
                    radius_mm: radius,
                    strength,
                    falloff,
                };
                // Skip index 0 because `last_stamp` was already stamped.
                if samples.len() > 1 {
                    apply_stroke_with_adjacency(
                        &mut state.crown.mesh,
                        &params,
                        &samples[1..],
                        &state.mask,
                        Some(&state.adjacency),
                    );
                    state.bvh = Bvh::build(&state.crown.mesh);
                    state.refresh_render();
                }
                *last_stamp = hit.point;
                *last_normal = normal;
            }
            ActiveStrokeKind::Mask { erase, last_stamp } => {
                let Some(state) = self.teeth.get_mut(&tooth) else {
                    return;
                };
                let Some(hit) = state.bvh.raycast(&state.crown.mesh, ray.0, ray.1) else {
                    return;
                };
                let normal = state
                    .crown
                    .mesh
                    .triangle_cross(hit.triangle as usize)
                    .try_normalize()
                    .unwrap_or_else(|| (-ray.1).normalize_or_zero());
                self.hover = Some((hit.point, normal));
                if hit.point.distance(*last_stamp) < spacing {
                    return;
                }
                let samples = resample_stroke(
                    &[
                        StrokeSample::at(*last_stamp, normal),
                        StrokeSample::at(hit.point, normal),
                    ],
                    spacing,
                );
                let mut changed = 0;
                for sample in samples.iter().skip(1) {
                    changed += state
                        .mask
                        .paint(&state.crown.mesh, sample.center, radius, *erase);
                }
                if changed > 0 {
                    state.refresh_render();
                }
                *last_stamp = hit.point;
            }
        }
    }

    fn stroke_end(&mut self) {
        let Some(stroke) = self.active_stroke.take() else {
            return;
        };
        if matches!(stroke.kind, ActiveStrokeKind::Mask { .. }) {
            return;
        }
        if let Some(state) = self.teeth.get_mut(&stroke.tooth) {
            state.commit_geometry_change(stroke.label, &stroke.start_positions);
        }
    }

    fn cancel_stroke(&mut self) -> bool {
        let Some(stroke) = self.active_stroke.take() else {
            return false;
        };
        if !matches!(stroke.kind, ActiveStrokeKind::Mask { .. })
            && let Some(state) = self.teeth.get_mut(&stroke.tooth)
        {
            state.crown.mesh.positions = stroke.start_positions;
            state.bvh = Bvh::build(&state.crown.mesh);
            state.refresh_render();
        }
        true
    }

    fn ring_color(&self, palette: &Palette) -> [f32; 3] {
        match self.mode {
            SculptMode::Mask => {
                if self.shift {
                    rgb(palette.danger)
                } else {
                    rgb(palette.accent)
                }
            }
            SculptMode::Brush(kind) => match kind.effective(self.shift) {
                BrushKind::Add => rgb(palette.accent),
                BrushKind::Remove => rgb(palette.danger),
                BrushKind::Smooth => [0.35, 0.78, 0.68],
                BrushKind::Flatten => [0.70, 0.76, 0.84],
                BrushKind::Grab => [0.88, 0.68, 0.32],
                BrushKind::Crease => [0.76, 0.48, 0.86],
            },
        }
    }
}

/// Builds a vertex-coloured render mesh for `crown`: free vertices keep alpha 0 (crown ivory),
/// the always-fixed margin band and inner surface get a subtle slate tint, and painted protected
/// vertices get a blue mask tint (dimmed when `protect_selected` is toggled off).
fn build_render_mesh(crown: &Crown, mask: &SculptMask) -> Arc<MeshData> {
    let n = crown.mesh.positions.len();
    let mut colors = vec![[0.0_f32; 4]; n];
    let mask_alpha = if mask.protect_selected { 0.55 } else { 0.18 };
    for (v, color) in colors.iter_mut().enumerate() {
        if mask.fixed.get(v).copied().unwrap_or(false) {
            *color = [0.42, 0.56, 0.64, 0.34];
        } else if mask.protected.get(v).copied().unwrap_or(false) {
            *color = [0.23, 0.53, 0.93, mask_alpha];
        }
    }
    Arc::new(
        MeshData::with_colors(&crown.mesh, &colors)
            .unwrap_or_else(|_| MeshData::from_mesh(&crown.mesh)),
    )
}

/// Tangent-plane brush ring points around `center` perpendicular to `normal`.
fn brush_ring_points(center: DVec3, normal: DVec3, radius_mm: f64) -> Vec<Vec3> {
    let n = normal.try_normalize().unwrap_or(DVec3::Z);
    let hint = if n.z.abs() < 0.9 { DVec3::Z } else { DVec3::X };
    let u = n.cross(hint).normalize_or_zero();
    let v = n.cross(u);
    (0..RING_POINTS)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / RING_POINTS as f64;
            (center + (u * angle.cos() + v * angle.sin()) * radius_mm).as_vec3()
        })
        .collect()
}

/// Viewport tool of the Sculpt step: draws the live crown with protection/margin shading and the
/// 3D brush ring, and claims primary drags that start on the crown surface.
pub struct SculptTool {
    shared: Rc<RefCell<Shared>>,
}

impl Tool for SculptTool {
    fn name(&self) -> &'static str {
        SCULPT
    }

    fn picks_surface(&self) -> bool {
        true
    }

    fn set_shift(&mut self, shift: bool) {
        self.shared.borrow_mut().shift = shift;
    }

    fn hover(&mut self, pointer: Option<&Pointer>) {
        let mut s = self.shared.borrow_mut();
        s.hover = pointer
            .and_then(|p| p.ray)
            .and_then(|ray| s.raycast_crown(ray));
    }

    fn click(&mut self, pointer: &Pointer) {
        self.shared.borrow_mut().click(pointer);
    }

    fn stroke_start(&mut self, pointer: &Pointer, shift: bool) -> bool {
        self.shared.borrow_mut().stroke_start(pointer, shift)
    }

    fn stroke_move(&mut self, pointer: &Pointer, shift: bool) {
        self.shared.borrow_mut().stroke_move(pointer, shift);
    }

    fn stroke_end(&mut self, _pointer: &Pointer, _shift: bool) {
        self.shared.borrow_mut().stroke_end();
    }

    fn cancel(&mut self) -> bool {
        self.shared.borrow_mut().cancel_stroke()
    }

    fn meshes(&self, palette: &Palette) -> Vec<(DrawItem, Arc<MeshData>)> {
        let s = self.shared.borrow();
        let Some(state) = s.active_state() else {
            return Vec::new();
        };
        vec![(
            DrawItem {
                mesh: MESH,
                color: rgb(palette.crown),
                opacity: 1.0,
                visible: true,
                vertex_colors: true,
                clip: false,
            },
            state.render.clone(),
        )]
    }

    fn overlays(&self, palette: &Palette) -> Vec<Overlay> {
        let s = self.shared.borrow();
        let Some((center, normal)) = s.hover else {
            return Vec::new();
        };
        if s.active_state().is_none() {
            return Vec::new();
        }
        let color = s.ring_color(palette);
        vec![
            Overlay::Polyline {
                points: brush_ring_points(center, normal, s.radius_mm),
                closed: true,
                color,
                width_px: 2.0,
            },
            Overlay::Points {
                points: vec![center.as_vec3()],
                color,
                radius_px: 2.5,
                outline: None,
            },
        ]
    }
}

/// App-side state of the Sculpt step.
#[derive(Default)]
pub struct SculptStep {
    shared: Rc<RefCell<Shared>>,
}

impl SculptStep {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets the open case's sculpted crowns and stroke history, keeping brush settings.
    pub fn reset(&mut self) {
        let mut s = self.shared.borrow_mut();
        s.tooth = None;
        s.hover = None;
        s.active_stroke = None;
        s.teeth.clear();
    }

    pub fn tool(&self) -> Box<dyn Tool> {
        Box::new(SculptTool {
            shared: self.shared.clone(),
        })
    }

    /// Syncs the active tooth and ensures its sculpt state tracks the latest upstream crown.
    pub fn update(
        &mut self,
        tooth: Option<Fdi>,
        upstream: Option<Arc<Crown>>,
        inner: Option<&InnerSurface>,
    ) {
        let mut s = self.shared.borrow_mut();
        if s.tooth != tooth {
            s.cancel_stroke();
            s.hover = None;
            s.tooth = tooth;
        }
        let Some(tooth) = tooth else { return };
        let Some(upstream) = upstream else {
            s.teeth.remove(&tooth);
            return;
        };
        let needs_init = s
            .teeth
            .get(&tooth)
            .is_none_or(|state| !Arc::ptr_eq(&state.upstream, &upstream));
        if needs_init {
            if s.active_stroke.as_ref().is_some_and(|st| st.tooth == tooth) {
                s.active_stroke = None;
            }
            let protect = s.protect_selected;
            s.teeth
                .insert(tooth, ToothSculpt::new(upstream, inner, protect));
        }
    }

    /// The sculpted crown of `tooth` when it matches `upstream` and has been sculpted.
    pub fn crown(&self, tooth: Fdi, upstream: &Arc<Crown>) -> Option<Arc<Crown>> {
        let s = self.shared.borrow();
        let state = s.teeth.get(&tooth)?;
        (Arc::ptr_eq(&state.upstream, upstream) && state.is_modified())
            .then(|| state.published.clone())
    }

    /// Builds the Sculpt wizard card for `tooth`.
    pub fn card(
        &self,
        tooth: Fdi,
        has_crown: bool,
        upstream_busy: Option<&'static str>,
    ) -> SculptCard {
        let s = self.shared.borrow();
        let state = s.teeth.get(&tooth);
        SculptCard {
            tooth,
            has_crown: has_crown && state.is_some(),
            busy: upstream_busy,
            mode: s.mode,
            radius_mm: s.radius_mm,
            strength: s.strength,
            falloff: s.falloff,
            protect_selected: s.protect_selected,
            masked_vertices: state.map_or(0, |st| st.mask.protected_count()),
            can_undo: state.is_some_and(|st| !st.undo.is_empty()),
            undo_label: state.and_then(|st| st.undo.last().map(|u| u.label.clone())),
            can_redo: state.is_some_and(|st| !st.redo.is_empty()),
            redo_label: state.and_then(|st| st.redo.last().map(|r| r.label.clone())),
            can_reset: state.is_some_and(ToothSculpt::is_modified),
            stroke_count: state.map_or(0, |st| st.undo.len()),
        }
    }

    pub fn set_mode(&mut self, mode: SculptMode) {
        self.shared.borrow_mut().mode = mode;
    }

    pub fn set_radius(&mut self, radius_mm: f64) {
        let r =
            ((radius_mm * 10.0).round() / 10.0).clamp(*RADIUS_RANGE.start(), *RADIUS_RANGE.end());
        self.shared.borrow_mut().radius_mm = r;
    }

    pub fn adjust_radius(&mut self, delta_mm: f64) {
        let current = self.shared.borrow().radius_mm;
        self.set_radius(current + delta_mm);
    }

    pub fn set_strength(&mut self, strength: f64) {
        let v = ((strength * 100.0).round() / 100.0)
            .clamp(*STRENGTH_RANGE.start(), *STRENGTH_RANGE.end());
        self.shared.borrow_mut().strength = v;
    }

    pub fn set_falloff(&mut self, falloff: FalloffCurve) {
        self.shared.borrow_mut().falloff = falloff;
    }

    pub fn set_protect_selected(&mut self, on: bool) {
        let mut s = self.shared.borrow_mut();
        s.protect_selected = on;
        for state in s.teeth.values_mut() {
            state.mask.protect_selected = on;
            state.refresh_render();
        }
    }

    pub fn clear_mask(&mut self, tooth: Fdi) {
        let mut s = self.shared.borrow_mut();
        if let Some(state) = s.teeth.get_mut(&tooth)
            && state.mask.protected_count() > 0
        {
            state.mask.clear_protected();
            state.refresh_render();
        }
    }

    pub fn invert_mask(&mut self, tooth: Fdi) {
        let mut s = self.shared.borrow_mut();
        if let Some(state) = s.teeth.get_mut(&tooth) {
            state.mask.invert_protected();
            state.refresh_render();
        }
    }

    pub fn undo(&mut self, tooth: Fdi) -> bool {
        let mut s = self.shared.borrow_mut();
        s.cancel_stroke();
        s.teeth.get_mut(&tooth).is_some_and(ToothSculpt::undo)
    }

    pub fn redo(&mut self, tooth: Fdi) -> bool {
        let mut s = self.shared.borrow_mut();
        s.cancel_stroke();
        s.teeth.get_mut(&tooth).is_some_and(ToothSculpt::redo)
    }

    pub fn undo_label(&self, tooth: Fdi) -> Option<String> {
        self.shared
            .borrow()
            .teeth
            .get(&tooth)
            .and_then(|st| st.undo.last().map(|u| u.label.clone()))
    }

    pub fn redo_label(&self, tooth: Fdi) -> Option<String> {
        self.shared
            .borrow()
            .teeth
            .get(&tooth)
            .and_then(|st| st.redo.last().map(|r| r.label.clone()))
    }

    pub fn reset_tooth(&mut self, tooth: Fdi) {
        let mut s = self.shared.borrow_mut();
        s.cancel_stroke();
        if let Some(state) = s.teeth.get_mut(&tooth) {
            state.reset_to_upstream();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_design::synthetic::crown_template;
    use dentcraft_design::{
        CrownParams, InnerSurfaceParams, StumpParams, auto_placement, build_crown, inner_surface,
        prepared_stump,
    };
    use glam::Vec2;

    fn test_crown() -> (InnerSurface, Arc<Crown>) {
        let die = prepared_stump(&StumpParams {
            segments: 72,
            ..Default::default()
        })
        .unwrap();
        let inner = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: 0.15,
                ..Default::default()
            },
        )
        .unwrap();
        let (template, cervical) = crown_template(4.0, 5.5, 48, 12).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap();
        (inner, Arc::new(crown))
    }

    fn pointer_ray(origin: DVec3, dir: DVec3) -> Pointer {
        Pointer {
            pixel: Vec2::ZERO,
            hit: None,
            ray: Some((origin, dir.normalize())),
        }
    }

    fn tooth() -> Fdi {
        Fdi::new(36).unwrap()
    }

    #[test]
    fn add_stroke_and_shift_remove_round_trip_with_per_stroke_undo_redo() {
        let (inner, base) = test_crown();
        let mut step = SculptStep::new();
        step.update(Some(tooth()), Some(base.clone()), Some(&inner));
        step.set_radius(1.5);
        step.set_strength(0.25);
        let mut tool = step.tool();

        let top = base
            .mesh
            .positions
            .iter()
            .copied()
            .max_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();
        let top_ray = pointer_ray(top + DVec3::Z * 10.0, -DVec3::Z);

        // Stroke 1: Add at occlusal top.
        assert!(tool.stroke_start(&top_ray, false));
        tool.stroke_end(&top_ray, false);
        let after_add = step.crown(tooth(), &base).expect("crown modified");
        let max_z_after_add = after_add
            .mesh
            .positions
            .iter()
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            max_z_after_add > top.z + 0.15,
            "Add should raise occlusal top: {} -> {max_z_after_add}",
            top.z
        );
        assert_eq!(step.undo_label(tooth()).as_deref(), Some("Add brush"));

        // Stroke 2: Hold Shift with Add -> Remove lowers it back.
        assert!(tool.stroke_start(&top_ray, true));
        tool.stroke_end(&top_ray, true);
        let after_remove = step.crown(tooth(), &base).unwrap_or_else(|| base.clone());
        let max_z_after_remove = after_remove
            .mesh
            .positions
            .iter()
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(max_z_after_remove < max_z_after_add - 0.15);
        assert_eq!(step.undo_label(tooth()).as_deref(), Some("Remove brush"));

        // Undo stroke 2 -> back to after_add.
        assert!(step.undo(tooth()));
        assert_eq!(
            step.crown(tooth(), &base).unwrap().mesh.positions,
            after_add.mesh.positions
        );
        assert_eq!(step.redo_label(tooth()).as_deref(), Some("Remove brush"));

        // Undo stroke 1 -> back to unsculpted base.
        assert!(step.undo(tooth()));
        assert!(step.crown(tooth(), &base).is_none());
        assert!(!step.undo(tooth()));

        // Redo stroke 1 -> back to after_add.
        assert!(step.redo(tooth()));
        assert_eq!(
            step.crown(tooth(), &base).unwrap().mesh.positions,
            after_add.mesh.positions
        );

        // Reset sculpt is also undoable.
        step.reset_tooth(tooth());
        assert!(step.crown(tooth(), &base).is_none());
        assert!(step.undo(tooth()));
        assert_eq!(
            step.crown(tooth(), &base).unwrap().mesh.positions,
            after_add.mesh.positions
        );
    }

    #[test]
    fn protect_selected_masks_painted_region_and_margin_always_stays_fixed() {
        let (inner, base) = test_crown();
        let mut step = SculptStep::new();
        step.update(Some(tooth()), Some(base.clone()), Some(&inner));
        step.set_radius(2.0);
        step.set_strength(0.3);
        let mut tool = step.tool();

        let top = base
            .mesh
            .positions
            .iter()
            .copied()
            .max_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();
        let top_ray = pointer_ray(top + DVec3::Z * 10.0, -DVec3::Z);

        // Paint mask over the occlusal top (protect_selected is ON by default).
        step.set_mode(SculptMode::Mask);
        tool.click(&top_ray);
        let card = step.card(tooth(), true, None);
        assert!(card.protect_selected);
        assert!(card.masked_vertices > 0);

        // Sculpting inside the painted mask moves nothing while protect_selected is on.
        step.set_mode(SculptMode::Brush(BrushKind::Add));
        step.set_radius(1.0);
        tool.click(&top_ray);
        assert!(
            step.crown(tooth(), &base).is_none(),
            "protected region should block Add"
        );

        // Disabling Protect selected area allows editing the painted region.
        step.set_protect_selected(false);
        tool.click(&top_ray);
        let sculpted = step.crown(tooth(), &base).expect("unprotected top moved");
        for &v in &base.margin_vertices {
            assert_eq!(
                sculpted.mesh.positions[v as usize],
                base.mesh.positions[v as usize]
            );
        }
        for v in 0..inner.mesh.positions.len() {
            assert_eq!(sculpted.mesh.positions[v], base.mesh.positions[v]);
        }
    }

    #[test]
    fn grab_drag_moves_surface_and_escape_cancels_in_progress_stroke() {
        let (inner, base) = test_crown();
        let mut step = SculptStep::new();
        step.update(Some(tooth()), Some(base.clone()), Some(&inner));
        step.set_mode(SculptMode::Brush(BrushKind::Grab));
        step.set_radius(2.0);
        step.set_strength(1.0);
        let mut tool = step.tool();

        let top = base
            .mesh
            .positions
            .iter()
            .copied()
            .max_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();
        let start_ray = pointer_ray(top + DVec3::Z * 10.0, -DVec3::Z);
        let moved_ray = pointer_ray(top + DVec3::new(0.8, 0.0, 10.0), -DVec3::Z);

        // Missed ray does not claim the stroke (lets the viewport orbit).
        let miss_ray = pointer_ray(DVec3::new(50.0, 50.0, 10.0), -DVec3::Z);
        assert!(!tool.stroke_start(&miss_ray, false));

        // Start grab, drag, then cancel with Escape -> crown returns untouched.
        assert!(tool.stroke_start(&start_ray, false));
        tool.stroke_move(&moved_ray, false);
        assert!(tool.cancel());
        assert!(step.crown(tooth(), &base).is_none());

        // Start grab, drag, and release -> commits one undoable stroke.
        assert!(tool.stroke_start(&start_ray, false));
        tool.stroke_move(&moved_ray, false);
        tool.stroke_end(&moved_ray, false);
        let grabbed = step.crown(tooth(), &base).expect("grab committed");
        let max_x_before = base
            .mesh
            .positions
            .iter()
            .map(|p| p.x)
            .fold(f64::NEG_INFINITY, f64::max);
        let max_x_after = grabbed
            .mesh
            .positions
            .iter()
            .map(|p| p.x)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(max_x_after > max_x_before + 0.3);
        assert_eq!(step.undo_label(tooth()).as_deref(), Some("Grab brush"));
    }

    #[test]
    fn upstream_crown_replacement_resets_stale_sculpt_state() {
        let (inner, base1) = test_crown();
        let base2 = Arc::new((*base1).clone());
        let mut step = SculptStep::new();
        step.update(Some(tooth()), Some(base1.clone()), Some(&inner));
        let mut tool = step.tool();
        let top = base1
            .mesh
            .positions
            .iter()
            .copied()
            .max_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();
        tool.click(&pointer_ray(top + DVec3::Z * 10.0, -DVec3::Z));
        assert!(step.crown(tooth(), &base1).is_some());

        // New upstream Arc<Crown> replaces stale sculpt state.
        step.update(Some(tooth()), Some(base2.clone()), Some(&inner));
        assert!(step.crown(tooth(), &base2).is_none());
        assert!(!step.card(tooth(), true, None).can_undo);
    }
}
