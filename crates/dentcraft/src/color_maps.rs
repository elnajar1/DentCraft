//! Toggleable viewport colour maps available from Anatomy onward (`Tools GEa`):
//!
//! - **Wall thickness**: outer-to-inner crown distance in mm, with regions at or below the
//!   material's minimum wall thickness marked red.
//! - **Proximal contacts**: signed distance to the mesial and distal neighbour teeth in mm.
//! - **Occlusal clearance**: signed distance to the opposing jaw scan in mm.
//!
//! Each map runs on a background worker (`crash::spawn_worker`), caches per-tooth vertex colours
//! and a picking BVH, displays a compact floating legend in mm, and reports the interpolated value
//! under the pointer when hovering a coloured crown.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_case::Fdi;
use dentcraft_design::{Crown, InnerSurface, crown_thickness_map, signed_distance_map};
use dentcraft_mesh::{Bvh, RayHit, TriMesh};
use dentcraft_render::{ClipPlane, MeshData, MeshId, colormap};
use dentcraft_workflow::{Session, StepId};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use glam::DVec3;

use crate::contacts_step::{MAP_MAX_MM, MAP_MIN_MM, antagonist_near, distance_color, neighbours};
use crate::objects::SceneObject;
use crate::theme::{RADIUS_LG, SIZE_BODY, SIZE_SMALL};
use crate::toolbar;
use crate::widgets::{self, Icon};

/// Neutral grey for vertices without a reference surface (e.g. no antagonist or no neighbour).
const UNMAPPED_COLOR: [f32; 4] = [0.65, 0.65, 0.65, 1.0];
/// Width of the floating colour-map legend.
const LEGEND_WIDTH: f32 = 244.0;
/// Height of the floating colour-map legend.
const LEGEND_HEIGHT: f32 = 66.0;
/// Extra height when the legend also shows a one-line status note.
const LEGEND_NOTE_HEIGHT: f32 = 16.0;

/// Which viewport colour map is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ColorMapKind {
    Thickness,
    Contacts,
    Occlusion,
}

impl ColorMapKind {
    pub const ALL: [Self; 3] = [Self::Thickness, Self::Contacts, Self::Occlusion];

    pub fn label(self) -> &'static str {
        match self {
            Self::Thickness => "Wall thickness",
            Self::Contacts => "Proximal contacts",
            Self::Occlusion => "Occlusal clearance",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Thickness => "Outer to inner crown wall thickness (material minimum in red)",
            Self::Contacts => "Signed distance from the crown to mesial and distal neighbours",
            Self::Occlusion => "Signed occlusal clearance from the crown to the antagonist",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Thickness => Icon::Inner,
            Self::Contacts => Icon::Contacts,
            Self::Occlusion => Icon::Anatomy,
        }
    }
}

/// Colour maps can be toggled once the workflow has reached Anatomy (or any later step, including
/// after the final step) and at least one crown is built.
pub fn can_toggle(session: &Session, has_crown: bool) -> bool {
    has_crown && session.current().is_none_or(|s| s.id >= StepId::Anatomy)
}

/// Upper bound of the thickness legend in millimetres, scaled cleanly from the material minimum.
pub fn thickness_max_mm(min_wall_mm: f64) -> f64 {
    let min = sanitized_min_wall(min_wall_mm);
    (min * 3.0).max(2.0)
}

fn sanitized_min_wall(min_wall_mm: f64) -> f64 {
    if min_wall_mm.is_finite() && min_wall_mm > 0.0 {
        min_wall_mm
    } else {
        0.5
    }
}

/// Vertex colour (sRGB RGBA, 0..1) for a wall `thickness_mm` relative to `min_wall_mm`.
///
/// Values at or below `min_wall_mm` are marked red; values above `min_wall_mm` transition across
/// a colour-blind-safe sequential ramp (yellow-green through teal to cool blue). Non-finite
/// values return neutral grey.
pub fn thickness_color(thickness_mm: f64, min_wall_mm: f64) -> [f32; 4] {
    if !thickness_mm.is_finite() {
        return UNMAPPED_COLOR;
    }
    let min = sanitized_min_wall(min_wall_mm);
    if thickness_mm <= min {
        // Keep the entire below-minimum band unmistakably red, darkening slightly toward 0 mm.
        let t = (thickness_mm / min).clamp(0.0, 1.0) as f32;
        let lo = [180.0 / 255.0, 4.0 / 255.0, 38.0 / 255.0];
        let hi = [224.0 / 255.0, 44.0 / 255.0, 44.0 / 255.0];
        [
            lo[0] + (hi[0] - lo[0]) * t,
            lo[1] + (hi[1] - lo[1]) * t,
            lo[2] + (hi[2] - lo[2]) * t,
            1.0,
        ]
    } else {
        let max = thickness_max_mm(min);
        let u = ((thickness_mm - min) / (max - min)).clamp(0.0, 1.0) as f32;
        colormap::sequential(0.88 - 0.63 * u, 0.0, 1.0)
    }
}

/// Colour of a scalar measurement `value_mm` (mm) for `kind`.
pub fn color_for(kind: ColorMapKind, value_mm: f64, min_wall_mm: f64) -> [f32; 4] {
    match kind {
        ColorMapKind::Thickness => thickness_color(value_mm, min_wall_mm),
        ColorMapKind::Contacts | ColorMapKind::Occlusion => {
            if value_mm.is_finite() {
                distance_color(value_mm)
            } else {
                UNMAPPED_COLOR
            }
        }
    }
}

fn rgba_to_color32(c: [f32; 4]) -> Color32 {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgb(byte(c[0]), byte(c[1]), byte(c[2]))
}

/// Everything one tooth's colour map depends on; used for cache invalidation.
#[derive(Clone)]
struct ToothKey {
    kind: ColorMapKind,
    tooth: Fdi,
    crown: Arc<Crown>,
    inner: Option<Arc<InnerSurface>>,
    min_wall_mm: f64,
    jaw: Option<MeshId>,
    antagonist: Option<MeshId>,
    mesial: DVec3,
    margin: Vec<DVec3>,
    axis: DVec3,
}

impl PartialEq for ToothKey {
    fn eq(&self, o: &Self) -> bool {
        let same_inner = match (&self.inner, &o.inner) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let same_min = (self.min_wall_mm - o.min_wall_mm).abs() < 1e-9;
        self.kind == o.kind
            && self.tooth == o.tooth
            && Arc::ptr_eq(&self.crown, &o.crown)
            && same_inner
            && same_min
            && self.jaw == o.jaw
            && self.antagonist == o.antagonist
            && self.mesial == o.mesial
            && self.margin == o.margin
            && self.axis == o.axis
    }
}

/// Per-frame description of one built crown supplied by the app.
pub struct ToothInput {
    pub tooth: Fdi,
    pub crown: Arc<Crown>,
    pub inner: Option<Arc<InnerSurface>>,
    pub prep_region: Vec<u32>,
    pub mesial: DVec3,
    pub margin: Vec<DVec3>,
    pub axis: DVec3,
    pub jaw: Option<MeshId>,
    pub antagonist: Option<MeshId>,
    pub min_wall_mm: f64,
}

struct ToothJob {
    key: ToothKey,
    jaw: Option<Arc<TriMesh>>,
    antagonist: Option<Arc<TriMesh>>,
    prep_region: Vec<u32>,
}

struct ToothOutcome {
    key: ToothKey,
    mesh: Arc<MeshData>,
    values: Arc<Vec<f64>>,
    bvh: Arc<Bvh>,
    available: bool,
}

/// Value under the pointer when hovering a coloured crown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoverReadout {
    pub kind: ColorMapKind,
    pub tooth: Fdi,
    pub pixel: Pos2,
    /// Interpolated scalar value in millimetres, or `None` when the surface is unmapped.
    pub value_mm: Option<f64>,
    pub min_wall_mm: f64,
}

impl HoverReadout {
    /// Whether this readout is below the material minimum wall thickness.
    pub fn below_min(&self) -> bool {
        self.kind == ColorMapKind::Thickness
            && self
                .value_mm
                .is_some_and(|v| v <= sanitized_min_wall(self.min_wall_mm))
    }

    /// Short text for the floating pill next to the pointer.
    pub fn pill_text(&self, multi_tooth: bool) -> String {
        let prefix = if multi_tooth {
            format!("{} \u{b7} ", self.tooth)
        } else {
            String::new()
        };
        match (self.kind, self.value_mm) {
            (ColorMapKind::Thickness, Some(v)) => {
                let min = sanitized_min_wall(self.min_wall_mm);
                if v <= min {
                    format!(
                        "{prefix}Thickness {} mm (< {} mm min)",
                        widgets::fmt_mm(v, 2),
                        widgets::fmt_mm(min, 2)
                    )
                } else {
                    format!("{prefix}Thickness {} mm", widgets::fmt_mm(v, 2))
                }
            }
            (ColorMapKind::Thickness, None) => format!("{prefix}Thickness \u{2014}"),
            (ColorMapKind::Contacts, Some(v)) => {
                format!("{prefix}Contact {} mm", widgets::fmt_signed(v, 2))
            }
            (ColorMapKind::Contacts, None) => format!("{prefix}No neighbour"),
            (ColorMapKind::Occlusion, Some(v)) => {
                format!("{prefix}Occlusion {} mm", widgets::fmt_signed(v, 2))
            }
            (ColorMapKind::Occlusion, None) => format!("{prefix}No antagonist"),
        }
    }

    /// One-line readout for the status bar.
    pub fn status_text(&self) -> String {
        self.pill_text(true)
    }
}

fn compute_tooth_map(job: ToothJob) -> Result<ToothOutcome, String> {
    let crown_mesh = &job.key.crown.mesh;
    let n = crown_mesh.positions.len();
    let (values, available) = match job.key.kind {
        ColorMapKind::Thickness => match &job.key.inner {
            Some(inner) => {
                let values = crown_thickness_map(&job.key.crown, inner);
                let available = values.iter().any(|v| v.is_finite());
                (values, available)
            }
            None => (vec![f64::NAN; n], false),
        },
        ColorMapKind::Contacts => {
            let mut nearest = vec![f64::NAN; n];
            let mut available = false;
            if let Some(jaw) = job.jaw.as_deref()
                && crown_mesh.bounds().is_some()
            {
                let [mesial, distal] = neighbours(
                    jaw,
                    &job.prep_region,
                    &job.key.margin,
                    job.key.axis,
                    job.key.mesial,
                    crown_mesh,
                );
                let all: Vec<u32> = (0..n as u32).collect();
                for other in [mesial.as_ref(), distal.as_ref()].into_iter().flatten() {
                    available = true;
                    let bvh = Bvh::build(other);
                    for (dst, d) in nearest
                        .iter_mut()
                        .zip(signed_distance_map(crown_mesh, &all, other, &bvh))
                    {
                        if d.is_finite() && (dst.is_nan() || d < *dst) {
                            *dst = d;
                        }
                    }
                }
            }
            (nearest, available)
        }
        ColorMapKind::Occlusion => {
            let mut values = vec![f64::NAN; n];
            let mut available = false;
            if let Some(antagonist) = job.antagonist.as_deref()
                && let Some(bounds) = crown_mesh.bounds()
                && let Some(near) = antagonist_near(antagonist, &bounds)
            {
                available = true;
                let bvh = Bvh::build(&near);
                let all: Vec<u32> = (0..n as u32).collect();
                values = signed_distance_map(crown_mesh, &all, &near, &bvh);
            }
            (values, available)
        }
    };
    let colors: Vec<[f32; 4]> = values
        .iter()
        .map(|&v| color_for(job.key.kind, v, job.key.min_wall_mm))
        .collect();
    let mesh = MeshData::with_colors(crown_mesh, &colors).map_err(|e| e.to_string())?;
    let bvh = Bvh::build(crown_mesh);
    Ok(ToothOutcome {
        key: job.key,
        mesh: Arc::new(mesh),
        values: Arc::new(values),
        bvh: Arc::new(bvh),
        available,
    })
}

/// Raycast respecting an optional section clip plane, returning `(hit, total_t_from_origin)`.
fn raycast_clipped(
    mesh: &TriMesh,
    bvh: &Bvh,
    origin: DVec3,
    dir: DVec3,
    clip: Option<ClipPlane>,
) -> Option<(RayHit, f64)> {
    let mut start = origin;
    let mut t_offset = 0.0;
    if let Some(plane) = clip {
        let n = plane.normal.as_dvec3();
        let distance = (origin - plane.point.as_dvec3()).dot(n);
        let slope = dir.dot(n);
        if distance > 0.0 {
            if slope >= 0.0 {
                return None;
            }
            t_offset = -distance / slope;
            start += dir * t_offset;
        }
    }
    let hit = bvh.raycast(mesh, start, dir)?;
    if clip.is_some_and(|p| (hit.point - p.point.as_dvec3()).dot(p.normal.as_dvec3()) > 1e-8) {
        return None;
    }
    Some((hit, t_offset + hit.t))
}

fn interpolate_value(values: &[f64], tri: [u32; 3], bary: DVec3) -> Option<f64> {
    let weights = [bary.x, bary.y, bary.z];
    let mut sum = 0.0;
    let mut wsum = 0.0;
    for (&v, &w) in tri.iter().zip(&weights) {
        let val = *values.get(v as usize)?;
        if val.is_finite() {
            sum += val * w;
            wsum += w;
        }
    }
    (wsum > 1e-6).then_some(sum / wsum)
}

type Message = Result<ToothOutcome, ToothKey>;

/// Manages toggleable viewport colour maps across all built crowns.
pub struct ColorMaps {
    active: Option<ColorMapKind>,
    cached: BTreeMap<(Fdi, ColorMapKind), ToothOutcome>,
    wanted: BTreeMap<Fdi, ToothKey>,
    failed: BTreeMap<(Fdi, ColorMapKind), ToothKey>,
    running: Option<ToothKey>,
    scan_cache: BTreeMap<MeshId, Arc<TriMesh>>,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    repaint: Option<egui::Context>,
}

impl ColorMaps {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        let (tx, rx) = channel();
        Self {
            active: None,
            cached: BTreeMap::new(),
            wanted: BTreeMap::new(),
            failed: BTreeMap::new(),
            running: None,
            scan_cache: BTreeMap::new(),
            tx,
            rx,
            repaint,
        }
    }

    /// Clears cached colour maps and turns off any active map (e.g. when opening another case).
    pub fn reset(&mut self) {
        *self = Self::new(self.repaint.take());
    }

    pub fn active(&self) -> Option<ColorMapKind> {
        self.active
    }

    pub fn set_active(&mut self, kind: Option<ColorMapKind>) {
        self.active = kind;
    }

    /// Toggles `kind`: clicking the already-active map turns it off, otherwise switches to it.
    pub fn toggle(&mut self, kind: ColorMapKind) {
        self.active = if self.active == Some(kind) {
            None
        } else {
            Some(kind)
        };
    }

    /// Whether a colour-map worker is running or a wanted tooth still needs computing.
    pub fn busy(&self) -> bool {
        let Some(kind) = self.active else {
            return false;
        };
        self.running.is_some()
            || self
                .wanted
                .iter()
                .any(|(&tooth, key)| !self.is_done(tooth, kind, key))
    }

    fn is_done(&self, tooth: Fdi, kind: ColorMapKind, key: &ToothKey) -> bool {
        self.cached
            .get(&(tooth, kind))
            .is_some_and(|o| &o.key == key)
            || self.failed.get(&(tooth, kind)).is_some_and(|k| k == key)
    }

    /// Coloured mesh for `tooth` matching the active colour map, once computed.
    pub fn mesh(&self, tooth: Fdi) -> Option<Arc<MeshData>> {
        let kind = self.active?;
        let key = self.wanted.get(&tooth)?;
        self.cached
            .get(&(tooth, kind))
            .filter(|o| &o.key == key)
            .map(|o| o.mesh.clone())
    }

    /// Number of crowns currently tracked by the active colour map.
    pub fn crown_count(&self) -> usize {
        self.wanted.len()
    }

    /// Short note shown under the legend when computing or when no reference surface exists.
    pub fn status_note(&self) -> Option<&'static str> {
        let kind = self.active?;
        if self.busy() {
            return Some("Computing colour map\u{2026}");
        }
        if self.wanted.is_empty() {
            return Some("No crown built yet");
        }
        let any_available = self.wanted.iter().any(|(&tooth, key)| {
            self.cached
                .get(&(tooth, kind))
                .is_some_and(|o| &o.key == key && o.available)
        });
        if any_available {
            return None;
        }
        Some(match kind {
            ColorMapKind::Thickness => "Inner surface unavailable",
            ColorMapKind::Contacts => "No neighbour surface near crown",
            ColorMapKind::Occlusion => "No opposing-jaw scan",
        })
    }

    fn scan_mesh(&mut self, id: MeshId, objects: &[SceneObject]) -> Option<Arc<TriMesh>> {
        if let Some(mesh) = self.scan_cache.get(&id) {
            return Some(mesh.clone());
        }
        let loaded = objects.iter().find(|o| o.id == id)?.loaded()?;
        let mesh = Arc::new(loaded.mesh.clone());
        self.scan_cache.insert(id, mesh.clone());
        Some(mesh)
    }

    /// Polls finished worker jobs, updates the wanted set, and launches the next pending tooth.
    pub fn update(&mut self, allowed: bool, inputs: Vec<ToothInput>, objects: &[SceneObject]) {
        let mut received = false;
        while let Ok(message) = self.rx.try_recv() {
            received = true;
            self.running = None;
            match message {
                Ok(outcome) => {
                    let k = (outcome.key.tooth, outcome.key.kind);
                    self.failed.remove(&k);
                    self.cached.insert(k, outcome);
                }
                Err(key) => {
                    self.failed.insert((key.tooth, key.kind), key);
                }
            }
        }
        if received && let Some(ctx) = &self.repaint {
            ctx.request_repaint();
        }
        let live_scans: BTreeSet<MeshId> = objects
            .iter()
            .filter(|o| o.loaded().is_some())
            .map(|o| o.id)
            .collect();
        self.scan_cache.retain(|id, _| live_scans.contains(id));

        let Some(kind) = self.active.filter(|_| allowed) else {
            self.wanted.clear();
            return;
        };

        let mut next_wanted = BTreeMap::new();
        let mut by_tooth: BTreeMap<Fdi, ToothInput> = BTreeMap::new();
        for input in inputs {
            let key = ToothKey {
                kind,
                tooth: input.tooth,
                crown: input.crown.clone(),
                inner: input.inner.clone(),
                min_wall_mm: input.min_wall_mm,
                jaw: input.jaw,
                antagonist: input.antagonist,
                mesial: input.mesial,
                margin: input.margin.clone(),
                axis: input.axis,
            };
            next_wanted.insert(input.tooth, key);
            by_tooth.insert(input.tooth, input);
        }
        // Drop cached entries for teeth that no longer have a crown or whose crown changed.
        self.cached.retain(|&(tooth, _), outcome| {
            next_wanted
                .get(&tooth)
                .is_some_and(|k| Arc::ptr_eq(&outcome.key.crown, &k.crown))
        });
        self.failed.retain(|&(tooth, _), key| {
            next_wanted
                .get(&tooth)
                .is_some_and(|k| Arc::ptr_eq(&key.crown, &k.crown))
        });
        self.wanted = next_wanted;

        if self.running.is_some() {
            return;
        }
        let pending = self
            .wanted
            .iter()
            .find(|&(&tooth, key)| !self.is_done(tooth, kind, key))
            .map(|(&tooth, key)| (tooth, key.clone()));
        let Some((tooth, key)) = pending else {
            return;
        };
        let Some(input) = by_tooth.remove(&tooth) else {
            return;
        };
        let jaw = match kind {
            ColorMapKind::Contacts => key.jaw.and_then(|id| self.scan_mesh(id, objects)),
            _ => None,
        };
        let antagonist = match kind {
            ColorMapKind::Occlusion => key.antagonist.and_then(|id| self.scan_mesh(id, objects)),
            _ => None,
        };
        let job = ToothJob {
            key: key.clone(),
            jaw,
            antagonist,
            prep_region: input.prep_region,
        };
        self.running = Some(key.clone());
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        crate::crash::spawn_worker(
            "color map",
            move || compute_tooth_map(job),
            move |result| {
                let message = match result {
                    Ok(Ok(outcome)) => Ok(outcome),
                    Ok(Err(_)) | Err(_) => Err(key),
                };
                let _ = tx.send(message);
                if let Some(ctx) = repaint {
                    ctx.request_repaint();
                }
            },
        );
    }

    /// Picks the nearest visible mapped crown under `(origin, dir)` and returns its interpolated
    /// scalar readout in millimetres.
    pub fn hover_readout(
        &self,
        pixel: Pos2,
        ray: (DVec3, DVec3),
        clip: Option<ClipPlane>,
        is_visible: impl Fn(Fdi) -> bool,
        min_wall_mm: f64,
    ) -> Option<HoverReadout> {
        let kind = self.active?;
        let (origin, dir) = ray;
        let mut best: Option<(f64, HoverReadout)> = None;
        for (&tooth, key) in &self.wanted {
            if !is_visible(tooth) {
                continue;
            }
            let Some(outcome) = self.cached.get(&(tooth, kind)).filter(|o| &o.key == key) else {
                continue;
            };
            let mesh = &outcome.key.crown.mesh;
            let Some((hit, t_dist)) = raycast_clipped(mesh, &outcome.bvh, origin, dir, clip) else {
                continue;
            };
            if best.as_ref().is_some_and(|(d, _)| t_dist >= *d) {
                continue;
            }
            let tri = mesh.triangles[hit.triangle as usize];
            let value_mm = interpolate_value(&outcome.values, tri, hit.barycentric);
            best = Some((
                t_dist,
                HoverReadout {
                    kind,
                    tooth,
                    pixel,
                    value_mm,
                    min_wall_mm,
                },
            ));
        }
        best.map(|(_, r)| r)
    }
}

/// Rectangle of the floating colour-map legend at the bottom-centre of the clear viewport,
/// staying clear of the toolbar, objects panel, wizard panel, view cluster, gizmo and Expert strip.
pub fn legend_rect(viewport: Rect, expert: bool, has_note: bool) -> Rect {
    let left_bound = viewport.left() + crate::objects_panel::WIDTH + toolbar::INSET + 10.0;
    let right_bound = crate::workflow_panel::wizard_rect(viewport).left() - 10.0;
    let corridor = (right_bound - left_bound).max(0.0);
    let width = LEGEND_WIDTH.min(corridor.max(180.0));
    let height = LEGEND_HEIGHT + if has_note { LEGEND_NOTE_HEIGHT } else { 0.0 };
    let center_x = if corridor >= width {
        (left_bound + right_bound) * 0.5
    } else {
        viewport.center().x
    };
    let bottom = if expert {
        toolbar::expert_rect(viewport).top() - 8.0
    } else {
        viewport.bottom() - toolbar::INSET
    };
    let min_x = (center_x - width * 0.5)
        .max(viewport.left() + toolbar::INSET)
        .min(viewport.right() - toolbar::INSET - width);
    let min_y = (bottom - height).max(viewport.top() + toolbar::INSET + toolbar::HEIGHT + 8.0);
    Rect::from_min_size(pos2(min_x, min_y), vec2(width, height))
}

/// Draws the compact floating colour-map legend over `viewport`. Returns `true` when the user
/// clicks the close button to turn the colour map off.
pub fn show_legend(
    ui: &mut Ui,
    viewport: Rect,
    expert: bool,
    maps: &ColorMaps,
    min_wall_mm: f64,
) -> bool {
    let Some(kind) = maps.active() else {
        return false;
    };
    let note = maps.status_note();
    let panel = legend_rect(viewport, expert, note.is_some());
    toolbar::floating_panel(ui, panel, ui.scope_id().with("color_map_legend"));
    let p = widgets::palette(ui);
    let mut close = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(panel.shrink(8.0)), |ui| {
        ui.set_clip_rect(panel.shrink(4.0));
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(kind.label())
                    .size(SIZE_SMALL)
                    .strong()
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Close, 18.0)
                    .on_hover_text("Hide colour map")
                    .clicked()
                {
                    close = true;
                }
                if kind == ColorMapKind::Thickness {
                    let min = sanitized_min_wall(min_wall_mm);
                    ui.label(
                        RichText::new(format!("Min {} mm", widgets::fmt_mm(min, 2)))
                            .size(SIZE_SMALL - 0.5)
                            .color(p.danger),
                    );
                }
            });
        });

        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
        let steps = 48usize;
        let painter = ui.painter();
        let (lo, hi, tick_val) = match kind {
            ColorMapKind::Thickness => {
                let min = sanitized_min_wall(min_wall_mm);
                (0.0, thickness_max_mm(min), min)
            }
            ColorMapKind::Contacts | ColorMapKind::Occlusion => (MAP_MIN_MM, MAP_MAX_MM, 0.0),
        };
        for i in 0..steps {
            let t = (i as f64 + 0.5) / steps as f64;
            let value = lo + t * (hi - lo);
            let color = rgba_to_color32(color_for(kind, value, min_wall_mm));
            let x0 = bar.left() + bar.width() * i as f32 / steps as f32;
            let x1 = bar.left() + bar.width() * (i + 1) as f32 / steps as f32;
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, bar.top()), pos2(x1 + 0.5, bar.bottom())),
                0.0,
                color,
            );
        }
        painter.rect_stroke(bar, 0.0, Stroke::new(1.0, p.border), StrokeKind::Inside);

        let tick_frac = ((tick_val - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
        let tick_x = bar.left() + bar.width() * tick_frac;
        painter.vline(
            tick_x,
            bar.top() - 1.0..=bar.bottom() + 1.0,
            Stroke::new(1.5, p.text),
        );

        let (ticks, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
        let painter = ui.painter();
        let font = FontId::proportional(SIZE_SMALL - 1.0);
        let (lo_label, mid_label, hi_label, mid_color) = match kind {
            ColorMapKind::Thickness => (
                "0.0".to_owned(),
                widgets::fmt_mm(tick_val, 1),
                format!("{} mm", widgets::fmt_mm(hi, 1)),
                p.danger,
            ),
            ColorMapKind::Contacts | ColorMapKind::Occlusion => (
                widgets::fmt_signed(lo, 1),
                "0.0".to_owned(),
                format!("{} mm", widgets::fmt_signed(hi, 1)),
                p.text,
            ),
        };
        painter.text(
            pos2(ticks.left(), ticks.center().y),
            Align2::LEFT_CENTER,
            lo_label,
            font.clone(),
            p.text_dim,
        );
        let mid_x = tick_x.clamp(ticks.left() + 26.0, ticks.right() - 48.0);
        painter.text(
            pos2(mid_x, ticks.center().y),
            Align2::CENTER_CENTER,
            mid_label,
            font.clone(),
            mid_color,
        );
        painter.text(
            pos2(ticks.right(), ticks.center().y),
            Align2::RIGHT_CENTER,
            hi_label,
            font,
            p.text_dim,
        );

        if let Some(note) = note {
            ui.label(RichText::new(note).size(SIZE_SMALL - 0.5).color(p.text_dim));
        }
    });
    close
}

/// Paints the hover readout pill near the pointer inside `viewport`.
pub fn paint_hover_readout(ui: &Ui, viewport: Rect, readout: &HoverReadout, multi_tooth: bool) {
    let p = widgets::palette(ui);
    let painter = ui.painter_at(viewport);
    let text = readout.pill_text(multi_tooth);
    let galley = painter.layout_no_wrap(text, FontId::proportional(SIZE_BODY), p.text);
    let swatch = 8.0;
    let pad_x = 9.0;
    let pad_y = 4.0;
    let size = vec2(
        pad_x * 2.0 + swatch + 6.0 + galley.size().x,
        galley.size().y + pad_y * 2.0,
    );
    let margin = 8.0;
    let preferred = readout.pixel + vec2(14.0, -size.y - 12.0);
    let x = preferred.x.clamp(
        viewport.left() + margin,
        (viewport.right() - margin - size.x).max(viewport.left() + margin),
    );
    let y = preferred.y.clamp(
        viewport.top() + margin,
        (viewport.bottom() - margin - size.y).max(viewport.top() + margin),
    );
    let pill = Rect::from_min_size(pos2(x, y), size);
    let border = if readout.below_min() {
        p.danger
    } else {
        p.accent
    };
    painter.rect(
        pill,
        CornerRadius::same(RADIUS_LG),
        p.panel_header,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let dot_color = match readout.value_mm {
        Some(v) => rgba_to_color32(color_for(readout.kind, v, readout.min_wall_mm)),
        None => rgba_to_color32(UNMAPPED_COLOR),
    };
    let dot_center = pos2(pill.left() + pad_x + swatch * 0.5, pill.center().y);
    painter.circle_filled(dot_center, swatch * 0.5, dot_color);
    painter.circle_stroke(dot_center, swatch * 0.5, Stroke::new(1.0, p.border));
    painter.galley(
        pos2(pill.left() + pad_x + swatch + 6.0, pill.top() + pad_y),
        galley,
        p.text,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_case::{Case, RestorationKind};
    use dentcraft_design::CrownReport;

    fn fdi(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    #[test]
    fn can_toggle_only_from_anatomy_onward_and_when_a_crown_exists() {
        let mut case = Case::new("test");
        case.set_unit(fdi(36), RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while let Some(step) = session.current() {
            let expected = step.id >= StepId::Anatomy;
            assert_eq!(can_toggle(&session, true), expected, "{:?}", step.id);
            assert!(!can_toggle(&session, false), "no crown at {:?}", step.id);
            session.complete().unwrap();
        }
        assert!(session.is_finished());
        assert!(can_toggle(&session, true));
        assert!(!can_toggle(&session, false));
    }

    #[test]
    fn thickness_color_marks_material_minimum_red_and_safe_walls_non_red() {
        let min = 0.5;
        for thin in [-0.1, 0.0, 0.25, 0.49, 0.5] {
            let c = thickness_color(thin, min);
            assert!(
                c[0] > 0.70 && c[1] < 0.25 && c[2] < 0.25 && c[3] == 1.0,
                "thin {thin} mm should be red, got {c:?}"
            );
        }
        for safe in [0.51, 0.8, 1.2, 2.0, 4.0] {
            let c = thickness_color(safe, min);
            assert!(
                c[1] > c[0] || c[2] > c[0],
                "safe {safe} mm should not be red, got {c:?}"
            );
            assert_eq!(c[3], 1.0);
        }
        assert_eq!(thickness_color(f64::NAN, min), UNMAPPED_COLOR);
        assert_eq!(thickness_color(f64::INFINITY, min), UNMAPPED_COLOR);
        // Degenerate material minimum falls back safely without NaN.
        let fallback = thickness_color(0.3, 0.0);
        assert!(fallback.iter().all(|v| v.is_finite()));
        assert!(fallback[0] > 0.70);
    }

    #[test]
    fn legend_stays_inside_viewport_and_clear_of_all_other_panels() {
        for size in [vec2(960.0, 546.0), vec2(1600.0, 946.0)] {
            let viewport = Rect::from_min_size(pos2(0.0, 32.0), size);
            let toolbar_rect = toolbar::toolbar_layout(viewport).0;
            let wizard = crate::workflow_panel::wizard_rect(viewport);
            let views = toolbar::view_cluster_layout(viewport).0;
            let gizmo = crate::viewport::gizmo_rect(viewport);
            let expert = toolbar::expert_rect(viewport);
            let objects = Rect::from_min_size(
                crate::objects_panel::origin(viewport),
                vec2(crate::objects_panel::WIDTH, 220.0),
            );
            for has_note in [false, true] {
                for expert_on in [false, true] {
                    let legend = legend_rect(viewport, expert_on, has_note);
                    assert!(
                        viewport.contains_rect(legend),
                        "legend {legend:?} outside {viewport:?}"
                    );
                    assert!(!legend.intersects(toolbar_rect));
                    assert!(!legend.intersects(wizard));
                    assert!(!legend.intersects(views));
                    assert!(!legend.intersects(gizmo));
                    assert!(!legend.intersects(objects));
                    if expert_on {
                        assert!(!legend.intersects(expert));
                    }
                }
            }
        }
    }

    #[test]
    fn hover_readout_interpolates_barycentrically_and_respects_visibility_and_clip() {
        let tooth = fdi(36);
        let mesh = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
            ],
            vec![[0, 1, 2]],
        );
        let crown = Arc::new(Crown {
            mesh: mesh.clone(),
            margin_vertices: vec![],
            report: CrownReport {
                min_thickness: 0.4,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let key = ToothKey {
            kind: ColorMapKind::Thickness,
            tooth,
            crown: crown.clone(),
            inner: None,
            min_wall_mm: 0.5,
            jaw: None,
            antagonist: None,
            mesial: DVec3::X,
            margin: vec![],
            axis: DVec3::Z,
        };
        let values = vec![0.4, 0.8, 1.2];
        let outcome = ToothOutcome {
            key: key.clone(),
            mesh: Arc::new(MeshData::from_mesh(&mesh)),
            values: Arc::new(values),
            bvh: Arc::new(Bvh::build(&mesh)),
            available: true,
        };
        let mut maps = ColorMaps::new(None);
        maps.set_active(Some(ColorMapKind::Thickness));
        maps.wanted.insert(tooth, key);
        maps.cached
            .insert((tooth, ColorMapKind::Thickness), outcome);

        // Ray straight down through (0.5, 0.5, 0.0): barycentric (0.5, 0.25, 0.25).
        // Expected value: 0.5*0.4 + 0.25*0.8 + 0.25*1.2 = 0.70 mm.
        let ray = (DVec3::new(0.5, 0.5, 5.0), -DVec3::Z);
        let hit = maps
            .hover_readout(pos2(100.0, 100.0), ray, None, |_| true, 0.5)
            .expect("hits crown triangle");
        assert_eq!(hit.tooth, tooth);
        assert!((hit.value_mm.unwrap() - 0.70).abs() < 1e-6);
        assert!(!hit.below_min());
        assert_eq!(hit.pill_text(false), "Thickness 0.70 mm");

        // Hidden tooth is ignored.
        assert!(
            maps.hover_readout(pos2(100.0, 100.0), ray, None, |_| false, 0.5)
                .is_none()
        );

        // Clipped triangle is ignored.
        let clip = Some(ClipPlane {
            point: glam::Vec3::new(0.0, 0.0, -1.0),
            normal: glam::Vec3::Z,
        });
        assert!(
            maps.hover_readout(pos2(100.0, 100.0), ray, clip, |_| true, 0.5)
                .is_none()
        );

        // Near corner 0 (value 0.40 <= 0.50 min) flags below_min.
        let thin_ray = (DVec3::new(0.05, 0.05, 5.0), -DVec3::Z);
        let thin = maps
            .hover_readout(pos2(100.0, 100.0), thin_ray, None, |_| true, 0.5)
            .unwrap();
        assert!(thin.below_min());
        assert!(thin.pill_text(false).contains("min"));
    }

    #[test]
    fn compute_tooth_map_measures_thickness_contacts_and_occlusion() {
        let tooth = fdi(36);
        let inner_mesh = TriMesh::uv_sphere(4.0, 64, 32);
        let outer_mesh = TriMesh::uv_sphere(4.8, 48, 24);
        let inner = Arc::new(InnerSurface {
            mesh: inner_mesh,
            boundary: vec![],
            target_gaps: vec![],
            axis: DVec3::Z,
        });
        let crown = Arc::new(Crown {
            mesh: outer_mesh.clone(),
            margin_vertices: vec![],
            report: CrownReport {
                min_thickness: 0.8,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        // Wall thickness on concentric shell: every vertex ~0.80 mm.
        let thickness_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown: crown.clone(),
                inner: Some(inner),
                min_wall_mm: 0.5,
                jaw: None,
                antagonist: None,
                mesial: DVec3::X,
                margin: vec![],
                axis: DVec3::Z,
            },
            jaw: None,
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        assert!(thickness_out.available);
        assert!(
            thickness_out
                .values
                .iter()
                .all(|&v| (v - 0.80).abs() < 0.01)
        );
        assert!(thickness_out.mesh.colors.is_some());

        // Occlusion against a plane 0.2 mm above the sphere's top (z = 5.0, normal -Z).
        let antagonist = Arc::new(TriMesh::new(
            vec![
                DVec3::new(-10.0, -10.0, 5.0),
                DVec3::new(-10.0, 10.0, 5.0),
                DVec3::new(10.0, 10.0, 5.0),
                DVec3::new(10.0, -10.0, 5.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        ));
        let occ_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Occlusion,
                tooth,
                crown: crown.clone(),
                inner: None,
                min_wall_mm: 0.5,
                jaw: None,
                antagonist: Some(MeshId(2)),
                mesial: DVec3::X,
                margin: vec![],
                axis: DVec3::Z,
            },
            jaw: None,
            antagonist: Some(antagonist),
            prep_region: vec![],
        })
        .unwrap();
        assert!(occ_out.available);
        let min_occ = occ_out.values.iter().copied().fold(f64::INFINITY, f64::min);
        assert!((min_occ - 0.20).abs() < 0.01, "min_occ = {min_occ}");

        // Proximal contact against a mesial wall 0.15 mm beyond the sphere's +X extreme (x = 4.95, normal -X).
        let jaw = Arc::new(TriMesh::new(
            vec![
                DVec3::new(4.95, -2.0, -2.0),
                DVec3::new(4.95, -2.0, 2.0),
                DVec3::new(4.95, 2.0, 2.0),
                DVec3::new(4.95, 2.0, -2.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        ));
        let contact_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Contacts,
                tooth,
                crown,
                inner: None,
                min_wall_mm: 0.5,
                jaw: Some(MeshId(1)),
                antagonist: None,
                mesial: DVec3::X,
                margin: vec![
                    DVec3::new(-2.0, -2.0, -3.0),
                    DVec3::new(2.0, -2.0, -3.0),
                    DVec3::new(2.0, 2.0, -3.0),
                    DVec3::new(-2.0, 2.0, -3.0),
                ],
                axis: DVec3::Z,
            },
            jaw: Some(jaw),
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        assert!(contact_out.available);
        let min_contact = contact_out
            .values
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        assert!(
            (min_contact - 0.15).abs() < 0.01,
            "min_contact = {min_contact}"
        );
    }
}
