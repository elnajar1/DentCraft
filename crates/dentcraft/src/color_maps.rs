//! Toggleable viewport colour maps available from Anatomy onward (`Tools GEa`):
//!
//! - **Wall thickness**: outer-to-inner crown distance in mm, coloured against the crown builder's
//!   per-location required thickness (`CrownParams::required_thickness`: 0.08 mm cervical ramp,
//!   wall minimum on axial walls, occlusal minimum on occlusal surfaces).
//! - **Proximal contacts**: signed distance to the mesial and distal neighbour teeth in mm.
//! - **Occlusal clearance**: signed distance to the opposing jaw scan in mm.
//!
//! Each map runs on a background worker (`crash::spawn_worker`), caches per-tooth vertex colours
//! together with the picking and reference BVHs, displays a compact floating legend in mm, and
//! evaluates the true 3D distance directly at the pointer hit point when hovering a coloured crown.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_case::Fdi;
use dentcraft_design::{
    Crown, CrownParams, CrownThicknessQuery, InnerSurface, THICKNESS_TOLERANCE_MM,
    signed_distance_at, signed_distance_map,
};
use dentcraft_mesh::{Bvh, RayHit, TriMesh};
use dentcraft_render::{ClipPlane, MeshData, MeshId, colormap};
use dentcraft_workflow::{Session, StepId};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use glam::DVec3;

use crate::contacts_step::{MAP_MAX_MM, MAP_MIN_MM, antagonist_near, distance_color, neighbours};
use crate::i18n::{tr, tr_logical};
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

    pub fn label(self) -> String {
        crate::i18n::message(match self {
            Self::Thickness => "map-thickness",
            Self::Contacts => "map-contacts",
            Self::Occlusion => "map-occlusion",
        })
    }

    pub fn description_logical(self) -> String {
        crate::i18n::message_logical(match self {
            Self::Thickness => "map-thickness-tip",
            Self::Contacts => "map-contacts-tip",
            Self::Occlusion => "map-occlusion-tip",
        })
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

fn sanitized_min_occlusal(min_occlusal_mm: f64, min_wall_mm: f64) -> f64 {
    if min_occlusal_mm.is_finite() && min_occlusal_mm > 0.0 {
        min_occlusal_mm
    } else {
        sanitized_min_wall(min_wall_mm)
    }
}

fn sanitized_crown_params(min_occlusal_mm: f64, min_wall_mm: f64) -> CrownParams {
    let min_wall = sanitized_min_wall(min_wall_mm);
    let min_occlusal = sanitized_min_occlusal(min_occlusal_mm, min_wall);
    CrownParams::with_capped_ledge(min_occlusal, min_wall, None).0
}

fn thickness_scale_max_mm(min_wall_mm: f64, min_occlusal_mm: f64) -> f64 {
    let wall = sanitized_min_wall(min_wall_mm);
    let occlusal = sanitized_min_occlusal(min_occlusal_mm, wall);
    thickness_max_mm(wall.max(occlusal))
}

fn red_band_color(thickness_mm: f64, threshold_mm: f64) -> [f32; 4] {
    let t = (thickness_mm / threshold_mm).clamp(0.0, 1.0) as f32;
    let lo = [180.0 / 255.0, 4.0 / 255.0, 38.0 / 255.0];
    let hi = [224.0 / 255.0, 44.0 / 255.0, 44.0 / 255.0];
    [
        lo[0] + (hi[0] - lo[0]) * t,
        lo[1] + (hi[1] - lo[1]) * t,
        lo[2] + (hi[2] - lo[2]) * t,
        1.0,
    ]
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
        red_band_color(thickness_mm, min)
    } else {
        let max = thickness_max_mm(min);
        let u = ((thickness_mm - min) / (max - min)).clamp(0.0, 1.0) as f32;
        colormap::sequential(0.88 - 0.63 * u, 0.0, 1.0)
    }
}

/// Vertex or swatch colour for `thickness_mm` evaluated against a local `required_mm` (from
/// `CrownParams::required_thickness`) with upper colour-ramp bound `max_mm`.
///
/// Regions falling below `required_mm` beyond the crown builder's 1 µm tolerance
/// ([`THICKNESS_TOLERANCE_MM`]) are marked red; compliant regions transition across the
/// sequential green-teal-blue ramp up to `max_mm`.
pub fn thickness_color_against(thickness_mm: f64, required_mm: f64, max_mm: f64) -> [f32; 4] {
    if !thickness_mm.is_finite() {
        return UNMAPPED_COLOR;
    }
    let req = sanitized_min_wall(required_mm);
    if thickness_mm < req - THICKNESS_TOLERANCE_MM {
        red_band_color(thickness_mm, req)
    } else {
        let hi = max_mm.max(req + 0.1);
        let u = ((thickness_mm - req) / (hi - req)).clamp(0.0, 1.0) as f32;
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
    min_occlusal_mm: f64,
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
        let same_wall = (self.min_wall_mm - o.min_wall_mm).abs() < 1e-9;
        let same_occlusal = (self.min_occlusal_mm - o.min_occlusal_mm).abs() < 1e-9;
        self.kind == o.kind
            && self.tooth == o.tooth
            && Arc::ptr_eq(&self.crown, &o.crown)
            && same_inner
            && same_wall
            && same_occlusal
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
    pub min_occlusal_mm: f64,
}

struct ToothJob {
    key: ToothKey,
    jaw: Option<Arc<TriMesh>>,
    antagonist: Option<Arc<TriMesh>>,
    prep_region: Vec<u32>,
}

struct ThicknessRef {
    inner: Arc<InnerSurface>,
    query: CrownThicknessQuery,
    params: CrownParams,
    scale_max_mm: f64,
}

enum HoverReference {
    None,
    Thickness(Box<ThicknessRef>),
    SignedSurfaces(Vec<(TriMesh, Bvh)>),
}

struct ToothOutcome {
    key: ToothKey,
    mesh: Arc<MeshData>,
    #[cfg(test)]
    values: Vec<f64>,
    bvh: Arc<Bvh>,
    reference: HoverReference,
    available: bool,
}

/// Value under the pointer when hovering a coloured crown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoverReadout {
    pub kind: ColorMapKind,
    pub tooth: Fdi,
    pub pixel: Pos2,
    /// Exact 3D scalar value measured at the hovered surface point in millimetres,
    /// or `None` when no reference surface is available.
    pub value_mm: Option<f64>,
    /// Local required minimum thickness at the hovered point (from
    /// `CrownParams::required_thickness`), in millimetres.
    pub required_mm: f64,
    /// Upper bound of the thickness colour scale, in millimetres.
    pub scale_max_mm: f64,
    /// The hovered point lies on the crown's closing ledge, which meets the inner surface at zero
    /// distance by construction: its value is shown without a below-minimum verdict.
    pub ledge: bool,
}

impl HoverReadout {
    /// Whether this readout falls below the local required thickness beyond the 1 µm tolerance.
    pub fn below_min(&self) -> bool {
        self.kind == ColorMapKind::Thickness
            && !self.ledge
            && self
                .value_mm
                .is_some_and(|v| v < sanitized_min_wall(self.required_mm) - THICKNESS_TOLERANCE_MM)
    }

    /// Colour of the pill's swatch.
    fn swatch_color(&self) -> [f32; 4] {
        match (self.kind, self.value_mm) {
            (ColorMapKind::Thickness, Some(v)) => {
                // The closing ledge has no verdict, so it never takes the below-minimum red band.
                let v = if self.ledge {
                    v.max(sanitized_min_wall(self.required_mm))
                } else {
                    v
                };
                thickness_color_against(v, self.required_mm, self.scale_max_mm)
            }
            (_, Some(v)) => color_for(self.kind, v, self.required_mm),
            (_, None) => UNMAPPED_COLOR,
        }
    }

    /// Short text for the floating pill next to the pointer.
    pub fn pill_text(&self, multi_tooth: bool) -> String {
        let tooth = self.tooth.to_string();
        match (self.kind, self.value_mm) {
            (ColorMapKind::Thickness, Some(v)) => {
                let value = widgets::fmt_mm(v, 2);
                let req = sanitized_min_wall(self.required_mm);
                if self.below_min() {
                    let min = widgets::fmt_mm(req, 2);
                    if multi_tooth {
                        tr!(
                            "map-readout-thickness-below-tooth",
                            tooth = tooth,
                            value = value,
                            min = min
                        )
                    } else {
                        tr!("map-readout-thickness-below", value = value, min = min)
                    }
                } else if multi_tooth {
                    tr!("map-readout-thickness-tooth", tooth = tooth, value = value)
                } else {
                    tr!("map-readout-thickness", value = value)
                }
            }
            (ColorMapKind::Thickness, None) => {
                if multi_tooth {
                    tr!("map-readout-thickness-none-tooth", tooth = tooth)
                } else {
                    tr!("map-readout-thickness-none")
                }
            }
            (ColorMapKind::Contacts, Some(v)) => {
                let value = widgets::fmt_signed(v, 2);
                if multi_tooth {
                    tr!("map-readout-contact-tooth", tooth = tooth, value = value)
                } else {
                    tr!("map-readout-contact", value = value)
                }
            }
            (ColorMapKind::Contacts, None) => {
                if multi_tooth {
                    tr!("map-readout-no-neighbour-tooth", tooth = tooth)
                } else {
                    tr!("map-readout-no-neighbour")
                }
            }
            (ColorMapKind::Occlusion, Some(v)) => {
                let value = widgets::fmt_signed(v, 2);
                if multi_tooth {
                    tr!("map-readout-occlusion-tooth", tooth = tooth, value = value)
                } else {
                    tr!("map-readout-occlusion", value = value)
                }
            }
            (ColorMapKind::Occlusion, None) => {
                if multi_tooth {
                    tr!("map-readout-no-antagonist-tooth", tooth = tooth)
                } else {
                    tr!("map-readout-no-antagonist")
                }
            }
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
    let params = sanitized_crown_params(job.key.min_occlusal_mm, job.key.min_wall_mm);
    let scale_max = thickness_scale_max_mm(job.key.min_wall_mm, job.key.min_occlusal_mm);
    let (values, colors, reference, available) = match job.key.kind {
        ColorMapKind::Thickness => match &job.key.inner {
            Some(inner) => match CrownThicknessQuery::new(&job.key.crown, inner) {
                Some(query) => {
                    let measurements = query.vertex_measurements(&job.key.crown, inner, &params);
                    let values: Vec<f64> = measurements.iter().map(|m| m.thickness).collect();
                    let colors: Vec<[f32; 4]> = measurements
                        .iter()
                        .map(|m| thickness_color_against(m.thickness, m.required, scale_max))
                        .collect();
                    let available = values.iter().any(|v| v.is_finite());
                    let reference = HoverReference::Thickness(Box::new(ThicknessRef {
                        inner: inner.clone(),
                        query,
                        params,
                        scale_max_mm: scale_max,
                    }));
                    (values, colors, reference, available)
                }
                None => (
                    vec![f64::NAN; n],
                    vec![UNMAPPED_COLOR; n],
                    HoverReference::None,
                    false,
                ),
            },
            None => (
                vec![f64::NAN; n],
                vec![UNMAPPED_COLOR; n],
                HoverReference::None,
                false,
            ),
        },
        ColorMapKind::Contacts => {
            let mut nearest = vec![f64::NAN; n];
            let mut surfaces = Vec::new();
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
                for other in [mesial, distal].into_iter().flatten() {
                    available = true;
                    let bvh = Bvh::build(&other);
                    for (dst, d) in nearest
                        .iter_mut()
                        .zip(signed_distance_map(crown_mesh, &all, &other, &bvh))
                    {
                        if d.is_finite() && (dst.is_nan() || d < *dst) {
                            *dst = d;
                        }
                    }
                    surfaces.push((other, bvh));
                }
            }
            let colors = nearest
                .iter()
                .map(|&v| color_for(ColorMapKind::Contacts, v, job.key.min_wall_mm))
                .collect();
            let reference = if surfaces.is_empty() {
                HoverReference::None
            } else {
                HoverReference::SignedSurfaces(surfaces)
            };
            (nearest, colors, reference, available)
        }
        ColorMapKind::Occlusion => {
            let mut values = vec![f64::NAN; n];
            let mut surfaces = Vec::new();
            let mut available = false;
            if let Some(antagonist) = job.antagonist.as_deref()
                && let Some(bounds) = crown_mesh.bounds()
                && let Some(near) = antagonist_near(antagonist, &bounds)
            {
                available = true;
                let bvh = Bvh::build(&near);
                let all: Vec<u32> = (0..n as u32).collect();
                values = signed_distance_map(crown_mesh, &all, &near, &bvh);
                surfaces.push((near, bvh));
            }
            let colors = values
                .iter()
                .map(|&v| color_for(ColorMapKind::Occlusion, v, job.key.min_wall_mm))
                .collect();
            let reference = if surfaces.is_empty() {
                HoverReference::None
            } else {
                HoverReference::SignedSurfaces(surfaces)
            };
            (values, colors, reference, available)
        }
    };
    #[cfg(not(test))]
    let _ = values;
    let mesh = MeshData::with_colors(crown_mesh, &colors).map_err(|e| e.to_string())?;
    let bvh = Bvh::build(crown_mesh);
    Ok(ToothOutcome {
        key: job.key,
        mesh: Arc::new(mesh),
        #[cfg(test)]
        values,
        bvh: Arc::new(bvh),
        reference,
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
    pub fn status_note(&self) -> Option<String> {
        let kind = self.active?;
        if self.busy() {
            return Some(tr!("map-status-computing"));
        }
        if self.wanted.is_empty() {
            return Some(tr!("map-status-no-crown"));
        }
        let any_available = self.wanted.iter().any(|(&tooth, key)| {
            self.cached
                .get(&(tooth, kind))
                .is_some_and(|o| &o.key == key && o.available)
        });
        if any_available {
            return None;
        }
        Some(tr!(match kind {
            ColorMapKind::Thickness => "map-status-no-inner",
            ColorMapKind::Contacts => "map-status-no-neighbour",
            ColorMapKind::Occlusion => "map-status-no-antagonist",
        }))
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
                min_occlusal_mm: input.min_occlusal_mm,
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

    /// Picks the nearest visible mapped crown under `(origin, dir)` and evaluates the exact 3D
    /// distance at `hit.point` against the reference surface's BVH.
    pub fn hover_readout(
        &self,
        pixel: Pos2,
        ray: (DVec3, DVec3),
        clip: Option<ClipPlane>,
        is_visible: impl Fn(Fdi) -> bool,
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
            let default_scale =
                thickness_scale_max_mm(outcome.key.min_wall_mm, outcome.key.min_occlusal_mm);
            let (value_mm, required_mm, scale_max_mm, ledge) = match &outcome.reference {
                HoverReference::Thickness(t) => match t.query.measure_surface_point(
                    &outcome.key.crown,
                    &t.inner,
                    &t.params,
                    &hit,
                ) {
                    Some(m) => (
                        m.thickness.is_finite().then_some(m.thickness),
                        m.required,
                        t.scale_max_mm,
                        m.ledge,
                    ),
                    None => (None, t.params.min_wall, t.scale_max_mm, false),
                },
                HoverReference::SignedSurfaces(surfaces) => {
                    let mut nearest = f64::NAN;
                    for (ref_mesh, ref_bvh) in surfaces {
                        let d = signed_distance_at(hit.point, ref_mesh, ref_bvh);
                        if d.is_finite() && (nearest.is_nan() || d < nearest) {
                            nearest = d;
                        }
                    }
                    (
                        nearest.is_finite().then_some(nearest),
                        outcome.key.min_wall_mm,
                        default_scale,
                        false,
                    )
                }
                HoverReference::None => (None, outcome.key.min_wall_mm, default_scale, false),
            };
            best = Some((
                t_dist,
                HoverReadout {
                    kind,
                    tooth,
                    pixel,
                    value_mm,
                    required_mm,
                    scale_max_mm,
                    ledge,
                },
            ));
        }
        best.map(|(_, r)| r)
    }
}

/// Rectangle of the floating colour-map legend at the bottom-centre of the clear viewport,
/// staying clear of the toolbar, objects panel, wizard panel, view cluster, gizmo and Expert strip.
pub fn legend_rect(viewport: Rect, expert: bool, has_note: bool) -> Rect {
    let (left_bound, right_bound) = if crate::i18n::is_rtl() {
        (
            crate::workflow_panel::wizard_rect(viewport).right() + 10.0,
            viewport.right() - crate::objects_panel::WIDTH - toolbar::INSET - 10.0,
        )
    } else {
        (
            viewport.left() + crate::objects_panel::WIDTH + toolbar::INSET + 10.0,
            crate::workflow_panel::wizard_rect(viewport).left() - 10.0,
        )
    };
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
    min_occlusal_mm: f64,
) -> bool {
    let Some(kind) = maps.active() else {
        return false;
    };
    let wall = sanitized_min_wall(min_wall_mm);
    let occlusal = sanitized_min_occlusal(min_occlusal_mm, wall);
    let has_occlusal_band = (occlusal - wall).abs() > 1e-3;
    let note = maps.status_note();
    let panel = legend_rect(viewport, expert, note.is_some());
    toolbar::floating_panel(ui, panel, ui.scope_id().with("color_map_legend"));
    let p = widgets::palette(ui);
    let mut close = false;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(panel.shrink(8.0))
            .layout(widgets::panel_layout()),
        |ui| {
            ui.set_clip_rect(panel.shrink(4.0));
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(kind.label())
                        .size(SIZE_SMALL)
                        .strong()
                        .color(p.text),
                );
                ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, 18.0)
                        .on_hover_text(tr!("map-hide"))
                        .clicked()
                    {
                        close = true;
                    }
                    if kind == ColorMapKind::Thickness {
                        let label = if has_occlusal_band {
                            tr!(
                                "map-min-range",
                                min = widgets::fmt_mm(wall.min(occlusal), 1),
                                max = widgets::fmt_mm(wall.max(occlusal), 1)
                            )
                        } else {
                            tr!("map-min-single", val = widgets::fmt_mm(wall, 2))
                        };
                        let tip = tr_logical!(
                            "map-min-tip",
                            wall = widgets::fmt_mm(wall, 2),
                            occlusal = widgets::fmt_mm(occlusal, 2)
                        );
                        let resp =
                            ui.label(RichText::new(label).size(SIZE_SMALL - 0.5).color(p.danger));
                        let _ = widgets::hover_tooltip(resp, &tip);
                    }
                });
            });

            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
            let steps = 48usize;
            let painter = ui.painter();
            let (lo, hi, tick_val) = match kind {
                ColorMapKind::Thickness => (0.0, thickness_scale_max_mm(wall, occlusal), wall),
                ColorMapKind::Contacts | ColorMapKind::Occlusion => (MAP_MIN_MM, MAP_MAX_MM, 0.0),
            };
            for i in 0..steps {
                let t = (i as f64 + 0.5) / steps as f64;
                let value = lo + t * (hi - lo);
                let color = match kind {
                    ColorMapKind::Thickness => {
                        rgba_to_color32(thickness_color_against(value, wall, hi))
                    }
                    ColorMapKind::Contacts | ColorMapKind::Occlusion => {
                        rgba_to_color32(color_for(kind, value, wall))
                    }
                };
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
            let occ_tick_x = if kind == ColorMapKind::Thickness && has_occlusal_band {
                let occ_frac = ((occlusal - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
                let x = bar.left() + bar.width() * occ_frac;
                painter.vline(
                    x,
                    bar.top() - 1.0..=bar.bottom() + 1.0,
                    Stroke::new(1.5, p.danger),
                );
                Some(x)
            } else {
                None
            };

            let (ticks, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
            let painter = ui.painter();
            let font = FontId::proportional(SIZE_SMALL - 1.0);
            let (lo_label, mid_label, hi_label, mid_color) = match kind {
                ColorMapKind::Thickness => (
                    "0.0".to_owned(),
                    if has_occlusal_band {
                        format!(
                            "{}\u{2013}{}",
                            widgets::fmt_mm(wall.min(occlusal), 1),
                            widgets::fmt_mm(wall.max(occlusal), 1)
                        )
                    } else {
                        widgets::fmt_mm(tick_val, 1)
                    },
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
            let mid_anchor = occ_tick_x.map_or(tick_x, |x| (tick_x + x) * 0.5);
            let mid_x = mid_anchor.clamp(ticks.left() + 30.0, ticks.right() - 48.0);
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
        },
    );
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
    let dot_color = rgba_to_color32(readout.swatch_color());
    let (dot_cx, text_x) = if crate::i18n::is_rtl() {
        (pill.right() - pad_x - swatch * 0.5, pill.left() + pad_x)
    } else {
        (
            pill.left() + pad_x + swatch * 0.5,
            pill.left() + pad_x + swatch + 6.0,
        )
    };
    let dot_center = pos2(dot_cx, pill.center().y);
    painter.circle_filled(dot_center, swatch * 0.5, dot_color);
    painter.circle_stroke(dot_center, swatch * 0.5, Stroke::new(1.0, p.border));
    painter.galley(pos2(text_x, pill.top() + pad_y), galley, p.text);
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

    fn is_red_rgba8(c: [u8; 4]) -> bool {
        c[0] > 175 && c[1] < 65 && c[2] < 65 && c[3] == 255
    }

    fn is_non_red_rgba8(c: [u8; 4]) -> bool {
        (c[1] > c[0] || c[2] > c[0]) && c[3] == 255
    }

    fn transform_mesh(mut mesh: TriMesh, rot: glam::DQuat, shift: DVec3) -> TriMesh {
        for p in &mut mesh.positions {
            *p = rot * *p + shift;
        }
        mesh
    }

    /// Open hemisphere (`z >= 0`) of `radius`, with vertical walls at the equator.
    fn open_hemisphere(radius: f64, segments: u32, rings: u32) -> TriMesh {
        use std::f64::consts::{FRAC_PI_2, TAU};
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

    fn install_outcome(maps: &mut ColorMaps, outcome: ToothOutcome) {
        let tooth = outcome.key.tooth;
        let kind = outcome.key.kind;
        maps.set_active(Some(kind));
        maps.wanted.insert(tooth, outcome.key.clone());
        maps.cached.insert((tooth, kind), outcome);
    }

    #[test]
    fn hover_readout_measures_surface_point_and_respects_visibility_and_clip() {
        let tooth = fdi(36);
        // Sloped triangle over a horizontal inner plane z = 0: height at (x, y) is 0.4 + 0.2*x + 0.4*y.
        let inner_mesh = TriMesh::new(
            vec![
                DVec3::new(-2.0, -2.0, 0.0),
                DVec3::new(4.0, -2.0, 0.0),
                DVec3::new(4.0, 4.0, 0.0),
                DVec3::new(-2.0, 4.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let inner = Arc::new(InnerSurface {
            mesh: inner_mesh,
            boundary: vec![],
            target_gaps: vec![],
            axis: DVec3::Z,
        });
        let outer_mesh = TriMesh::new(
            vec![
                DVec3::new(0.0, 0.0, 0.4),
                DVec3::new(2.0, 0.0, 0.8),
                DVec3::new(0.0, 2.0, 1.2),
            ],
            vec![[0, 1, 2]],
        );
        let crown = Arc::new(Crown {
            mesh: outer_mesh,
            margin_vertices: vec![],
            report: CrownReport {
                min_thickness: 0.4,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let outcome = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown,
                inner: Some(inner),
                min_wall_mm: 0.5,
                min_occlusal_mm: 0.5,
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
        let mut maps = ColorMaps::new(None);
        install_outcome(&mut maps, outcome);

        // Ray straight down through (0.5, 0.5): hits (0.5, 0.5, 0.70), exact distance 0.70 mm to z = 0.
        let ray = (DVec3::new(0.5, 0.5, 5.0), -DVec3::Z);
        let hit = maps
            .hover_readout(pos2(100.0, 100.0), ray, None, |_| true)
            .expect("hits crown triangle");
        assert_eq!(hit.tooth, tooth);
        assert!((hit.value_mm.unwrap() - 0.70).abs() < 1e-6);
        assert!(!hit.below_min());
        assert_eq!(hit.pill_text(false), "Thickness 0.70 mm");

        // Hidden tooth is ignored.
        assert!(
            maps.hover_readout(pos2(100.0, 100.0), ray, None, |_| false)
                .is_none()
        );

        // Clipped triangle is ignored.
        let clip = Some(ClipPlane {
            point: glam::Vec3::new(0.0, 0.0, -1.0),
            normal: glam::Vec3::Z,
        });
        assert!(
            maps.hover_readout(pos2(100.0, 100.0), ray, clip, |_| true)
                .is_none()
        );

        // Near corner 0: hits (0.05, 0.05, 0.43), below 0.50 mm min.
        let thin_ray = (DVec3::new(0.05, 0.05, 5.0), -DVec3::Z);
        let thin = maps
            .hover_readout(pos2(100.0, 100.0), thin_ray, None, |_| true)
            .unwrap();
        assert!((thin.value_mm.unwrap() - 0.43).abs() < 1e-6);
        assert!(thin.below_min());
        assert!(thin.pill_text(false).contains("min"));
    }

    #[test]
    fn hover_readout_measures_true_distance_at_centroids_and_edge_midpoints_on_coarse_mesh() {
        let tooth = fdi(36);
        let rot = glam::DQuat::from_euler(glam::EulerRot::XYZ, 0.73, -0.51, 1.12);
        let shift = DVec3::new(9.5, -6.2, 4.1);
        let r_in = 4.0;
        let nominal = 0.80;
        let inner_mesh = transform_mesh(TriMesh::uv_sphere(r_in, 96, 48), rot, shift);
        // Coarse 24 x 12 outer sphere: flat face centroids sit ~0.073 mm closer to the inner sphere
        // than the vertex average (~0.80 mm), exposing any vertex-blended hover readout.
        let outer_mesh = transform_mesh(TriMesh::uv_sphere(r_in + nominal, 24, 12), rot, shift);
        let inner_bvh = Bvh::build(&inner_mesh);
        let inner = Arc::new(InnerSurface {
            mesh: inner_mesh.clone(),
            boundary: vec![],
            target_gaps: vec![],
            axis: rot * DVec3::Z,
        });
        let crown = Arc::new(Crown {
            mesh: outer_mesh.clone(),
            margin_vertices: vec![],
            report: CrownReport {
                min_thickness: nominal,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let outcome = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown: crown.clone(),
                inner: Some(inner),
                min_wall_mm: 0.5,
                min_occlusal_mm: 0.7,
                jaw: None,
                antagonist: None,
                mesial: rot * DVec3::X,
                margin: vec![],
                axis: rot * DVec3::Z,
            },
            jaw: None,
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        let vertex_values = outcome.values.clone();
        let mut maps = ColorMaps::new(None);
        install_outcome(&mut maps, outcome);

        let mut max_analytical_err = 0.0_f64;
        let mut max_blend_bias = 0.0_f64;
        let mut checked = 0usize;
        for tri in outer_mesh.triangles.iter().step_by(5) {
            let p = tri.map(|v| outer_mesh.positions[v as usize]);
            let vv = tri.map(|v| vertex_values[v as usize]);
            let samples = [
                ((p[0] + p[1]) * 0.5, (vv[0] + vv[1]) * 0.5),
                ((p[1] + p[2]) * 0.5, (vv[1] + vv[2]) * 0.5),
                ((p[2] + p[0]) * 0.5, (vv[2] + vv[0]) * 0.5),
                ((p[0] + p[1] + p[2]) / 3.0, (vv[0] + vv[1] + vv[2]) / 3.0),
            ];
            for (pt, blended) in samples {
                let outward = (pt - shift).normalize();
                let ray = (pt + outward * 6.0, -outward);
                let hit = maps
                    .hover_readout(pos2(50.0, 50.0), ray, None, |_| true)
                    .expect("ray hits coarse outer triangle");
                let measured = hit.value_mm.expect("finite thickness");
                let exact_bvh = inner_bvh.closest_point(&inner_mesh, pt).unwrap().distance;
                let analytical = (pt - shift).length() - r_in;
                assert!(
                    (measured - exact_bvh).abs() < 1e-6,
                    "hover {measured:.6} != exact BVH {exact_bvh:.6}"
                );
                max_analytical_err = max_analytical_err.max((measured - analytical).abs());
                max_blend_bias = max_blend_bias.max(blended - measured);
                checked += 1;
            }
        }
        assert!(checked > 100);
        assert!(
            max_analytical_err < 0.01,
            "coarse hover max analytical error {max_analytical_err:.5} mm exceeded 0.01 mm"
        );
        assert!(
            max_blend_bias > 0.05,
            "expected coarse centroid vertex blend to overestimate by > 0.05 mm, got {max_blend_bias:.4}"
        );

        // Also check Occlusion hover at centroids and edge midpoints against a curved antagonist
        // sphere (non-linear distance field inside coarse triangles).
        let unshifted_outer = TriMesh::uv_sphere(4.8, 24, 12);
        let unshifted_crown = Arc::new(Crown {
            mesh: unshifted_outer.clone(),
            margin_vertices: vec![],
            report: CrownReport {
                min_thickness: nominal,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let ant_center = DVec3::new(0.0, 0.0, 8.0);
        let ant_mesh = transform_mesh(
            TriMesh::uv_sphere(3.0, 64, 32),
            glam::DQuat::IDENTITY,
            ant_center,
        );
        let ant_bvh = Bvh::build(&ant_mesh);
        let occ_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Occlusion,
                tooth,
                crown: unshifted_crown.clone(),
                inner: None,
                min_wall_mm: 0.5,
                min_occlusal_mm: 0.7,
                jaw: None,
                antagonist: Some(MeshId(2)),
                mesial: DVec3::X,
                margin: vec![],
                axis: DVec3::Z,
            },
            jaw: None,
            antagonist: Some(Arc::new(ant_mesh.clone())),
            prep_region: vec![],
        })
        .unwrap();
        let mut occ_maps = ColorMaps::new(None);
        install_outcome(&mut occ_maps, occ_out);
        for tri in unshifted_outer.triangles.iter().filter(|t| {
            t.iter()
                .all(|&v| unshifted_outer.positions[v as usize].z > 3.0)
        }) {
            let p = tri.map(|v| unshifted_outer.positions[v as usize]);
            for pt in [(p[0] + p[1]) * 0.5, (p[0] + p[1] + p[2]) / 3.0] {
                let outward = pt.normalize();
                let hit = occ_maps
                    .hover_readout(
                        pos2(50.0, 50.0),
                        (pt + outward * 6.0, -outward),
                        None,
                        |_| true,
                    )
                    .unwrap();
                let expected = signed_distance_at(pt, &ant_mesh, &ant_bvh);
                assert!(
                    (hit.value_mm.unwrap() - expected).abs() < 1e-6,
                    "occlusion hover {} != exact {}",
                    hit.value_mm.unwrap(),
                    expected
                );
            }
        }
    }

    #[test]
    fn thickness_map_and_hover_are_accurate_on_noisy_steep_shell() {
        let tooth = fdi(36);
        let rot = glam::DQuat::from_euler(glam::EulerRot::XYZ, -0.62, 0.84, -0.35);
        let shift = DVec3::new(-3.4, 7.2, 1.9);
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next_noise = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let u = (seed >> 11) as f64 / (1u64 << 53) as f64;
            (u * 2.0 - 1.0) * 0.03
        };
        let mut inner_mesh = open_hemisphere(4.0, 48, 16);
        for p in &mut inner_mesh.positions {
            let dir = p.normalize();
            *p += dir * next_noise();
        }
        let mut outer_mesh = open_hemisphere(4.8, 24, 12);
        for p in &mut outer_mesh.positions {
            let dir = p.normalize();
            *p += dir * next_noise();
        }
        let inner_mesh = transform_mesh(inner_mesh, rot, shift);
        let outer_mesh = transform_mesh(outer_mesh, rot, shift);
        let inner_bvh = Bvh::build(&inner_mesh);
        let inner = Arc::new(InnerSurface {
            mesh: inner_mesh.clone(),
            boundary: vec![],
            target_gaps: vec![],
            axis: rot * DVec3::Z,
        });
        let crown = Arc::new(Crown {
            mesh: outer_mesh.clone(),
            margin_vertices: vec![],
            report: CrownReport {
                min_thickness: 0.7,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let outcome = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown,
                inner: Some(inner),
                min_wall_mm: 0.5,
                min_occlusal_mm: 0.7,
                jaw: None,
                antagonist: None,
                mesial: rot * DVec3::X,
                margin: vec![],
                axis: rot * DVec3::Z,
            },
            jaw: None,
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        for (&p, &v) in outer_mesh.positions.iter().zip(&outcome.values) {
            let exact = inner_bvh.closest_point(&inner_mesh, p).unwrap().distance;
            assert!((v - exact).abs() < 1e-9);
        }
        let mut maps = ColorMaps::new(None);
        install_outcome(&mut maps, outcome);
        let outer_bvh = Bvh::build(&outer_mesh);
        for tri in outer_mesh.triangles.iter().step_by(4) {
            let p = tri.map(|v| outer_mesh.positions[v as usize]);
            let centroid = (p[0] + p[1] + p[2]) / 3.0;
            // Nudge edge midpoints 1e-5 toward the face centroid so rays aimed at open equator
            // boundary edges cannot slip past the open silhouette by a floating-point ULP.
            for pt in [
                ((p[0] + p[1]) * 0.5).lerp(centroid, 1e-5),
                ((p[1] + p[2]) * 0.5).lerp(centroid, 1e-5),
                ((p[2] + p[0]) * 0.5).lerp(centroid, 1e-5),
                centroid,
            ] {
                let outward = (pt - shift).normalize();
                let ray = (pt + outward * 6.0, -outward);
                let ray_hit = outer_bvh.raycast(&outer_mesh, ray.0, ray.1).unwrap();
                assert!(
                    ray_hit.point.distance(pt) < 1e-6,
                    "ray missed target point by {}",
                    ray_hit.point.distance(pt)
                );
                let hit = maps
                    .hover_readout(pos2(80.0, 80.0), ray, None, |_| true)
                    .expect("hits noisy steep hemisphere");
                let exact = inner_bvh.closest_point(&inner_mesh, pt).unwrap().distance;
                assert!(
                    (hit.value_mm.unwrap() - exact).abs() < 1e-6,
                    "noisy hover {} != exact {exact}",
                    hit.value_mm.unwrap()
                );
            }
        }
    }

    #[test]
    fn hover_readout_uses_axis_ray_sign_rule_on_penetrated_built_crown() {
        use dentcraft_design::synthetic::{ToothParams, crown_template, prepared_tooth};
        use dentcraft_design::{InnerSurfaceParams, auto_placement, build_crown, inner_surface};

        let tooth = fdi(36);
        let die = prepared_tooth(&ToothParams {
            segments: 96,
            wall_steps: 20,
            ..Default::default()
        })
        .unwrap();
        let inner = Arc::new(
            inner_surface(
                &die.mesh,
                &die.region,
                &die.margin,
                die.axis,
                &InnerSurfaceParams {
                    grid_step: 0.08,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let (template, cervical) = crown_template(4.0, 5.5, 48, 16).unwrap();
        let params = CrownParams::new(0.7, 0.5);
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let mut crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();

        // First verify hovering the intaglio face of the valid crown from below reports positive
        // thickness (not 0 mm against itself).
        let valid_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown: Arc::new(crown.clone()),
                inner: Some(inner.clone()),
                min_wall_mm: params.min_wall,
                min_occlusal_mm: params.min_occlusal,
                jaw: None,
                antagonist: None,
                mesial: DVec3::X,
                margin: die.margin.clone(),
                axis: die.axis,
            },
            jaw: None,
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        let mut valid_maps = ColorMaps::new(None);
        install_outcome(&mut valid_maps, valid_out);
        let inner_top = inner
            .mesh
            .positions
            .iter()
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);
        let intaglio_hit = valid_maps
            .hover_readout(
                pos2(60.0, 60.0),
                (DVec3::new(0.0, 0.0, inner_top - 2.0), DVec3::Z),
                None,
                |_| true,
            )
            .expect("hits intaglio face");
        assert!(
            intaglio_hit.value_mm.unwrap() >= params.min_occlusal - 0.01,
            "intaglio hover should report full occlusal thickness, got {:?}",
            intaglio_hit.value_mm
        );

        // Push the top outer vertex inside the die so an outer face penetrates below inner.mesh.
        let offset = inner.mesh.positions.len();
        let (top_local, _) = crown.mesh.positions[offset..]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.z.total_cmp(&b.1.z))
            .unwrap();
        let top_v = (offset + top_local) as u32;
        crown.mesh.positions[top_v as usize].z = inner_top - 0.5;
        let top_p = crown.mesh.positions[top_v as usize];
        // Pick an outer triangle incident to the sunken vertex and aim near the sunken corner.
        let sunken_tri = crown
            .mesh
            .triangles
            .iter()
            .find(|t| t.contains(&top_v) && t.iter().all(|&v| v as usize >= offset))
            .copied()
            .unwrap();
        let other = sunken_tri
            .iter()
            .filter(|&&v| v != top_v)
            .map(|&v| crown.mesh.positions[v as usize])
            .fold(DVec3::ZERO, |a, b| a + b)
            * 0.5;
        let target = top_p.lerp(other, 0.05);

        let pen_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown: Arc::new(crown),
                inner: Some(inner),
                min_wall_mm: params.min_wall,
                min_occlusal_mm: params.min_occlusal,
                jaw: None,
                antagonist: None,
                mesial: DVec3::X,
                margin: die.margin,
                axis: die.axis,
            },
            jaw: None,
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        let mut pen_maps = ColorMaps::new(None);
        install_outcome(&mut pen_maps, pen_out);
        let pen_hit = pen_maps
            .hover_readout(
                pos2(60.0, 60.0),
                (DVec3::new(target.x, target.y, inner_top - 2.0), DVec3::Z),
                None,
                |_| true,
            )
            .expect("hits sunken outer triangle");
        assert!(
            pen_hit.value_mm.unwrap() < 0.0,
            "penetrated outer hover must be negative, got {:?}",
            pen_hit.value_mm
        );
        assert!(pen_hit.below_min());
    }

    #[test]
    fn thickness_map_colors_against_required_thickness_cervical_wall_and_occlusal() {
        use dentcraft_design::synthetic::{ToothParams, crown_template, prepared_tooth};
        use dentcraft_design::{InnerSurfaceParams, auto_placement, build_crown, inner_surface};

        let tooth = fdi(36);
        let die = prepared_tooth(&ToothParams {
            segments: 96,
            wall_steps: 20,
            ..Default::default()
        })
        .unwrap();
        let inner = Arc::new(
            inner_surface(
                &die.mesh,
                &die.region,
                &die.margin,
                die.axis,
                &InnerSurfaceParams {
                    grid_step: 0.08,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let (template, cervical) = crown_template(4.0, 5.5, 48, 16).unwrap();
        // 3Y zirconia: 0.5 mm wall, 0.7 mm occlusal, 0.08 mm cervical ramp.
        let params = CrownParams::new(0.7, 0.5);
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown =
            Arc::new(build_crown(&inner, &template, &cervical, placement, &params).unwrap());
        let built_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown,
                inner: Some(inner.clone()),
                min_wall_mm: params.min_wall,
                min_occlusal_mm: params.min_occlusal,
                jaw: None,
                antagonist: None,
                mesial: DVec3::X,
                margin: die.margin,
                axis: die.axis,
            },
            jaw: None,
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        let offset = inner.mesh.positions.len();
        let colors = built_out.mesh.colors.as_ref().unwrap();
        // Valid built crown has NO red cervical ring (or any red vertex on the outer cap).
        let red_outer: Vec<usize> = (offset..colors.len())
            .filter(|&i| is_red_rgba8(colors[i]))
            .collect();
        assert!(
            red_outer.is_empty(),
            "valid crown should have no red outer vertices, found {}",
            red_outer.len()
        );
        // Confirm cervical vertices thinner than min_wall (0.5 mm) exist and were drawn non-red.
        let cervical_thin_but_valid = (offset..built_out.values.len())
            .filter(|&i| built_out.values[i] < 0.40 && is_non_red_rgba8(colors[i]))
            .count();
        assert!(
            cervical_thin_but_valid > 0,
            "expected valid cervical ramp vertices (< 0.40 mm) coloured non-red"
        );

        // 3Y zirconia shell of uniform 0.60 mm thickness: above 0.50 mm wall minimum, below 0.70 mm
        // occlusal minimum. Occlusal vertices must be red; lateral wall vertices must be non-red.
        let shell_inner = Arc::new(InnerSurface {
            mesh: open_hemisphere(4.0, 64, 24),
            boundary: vec![],
            target_gaps: vec![],
            axis: DVec3::Z,
        });
        let shell_outer = open_hemisphere(4.6, 48, 16);
        let shell_crown = Arc::new(Crown {
            mesh: shell_outer.clone(),
            margin_vertices: vec![],
            report: CrownReport {
                min_thickness: 0.60,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let shell_out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown: shell_crown,
                inner: Some(shell_inner),
                min_wall_mm: 0.5,
                min_occlusal_mm: 0.7,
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
        let shell_colors = shell_out.mesh.colors.as_ref().unwrap();
        // Pole (index 0, normal +Z): 0.60 mm < 0.70 mm occlusal min -> red.
        assert!(
            is_red_rgba8(shell_colors[0]),
            "0.60 mm occlusal vertex should be red for 0.70 mm occlusal min, got {:?}",
            shell_colors[0]
        );
        // Equator vertices (z ~ 0, normal horizontal): 0.60 mm > 0.50 mm wall min -> non-red.
        let wall_idx = shell_outer
            .positions
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.z.total_cmp(&b.1.z))
            .unwrap()
            .0;
        assert!(
            is_non_red_rgba8(shell_colors[wall_idx]),
            "0.60 mm axial wall vertex should be non-red for 0.50 mm wall min, got {:?}",
            shell_colors[wall_idx]
        );

        let mut shell_maps = ColorMaps::new(None);
        install_outcome(&mut shell_maps, shell_out);
        let occ_hover = shell_maps
            .hover_readout(
                pos2(40.0, 40.0),
                (DVec3::new(0.05, 0.05, 8.0), -DVec3::Z),
                None,
                |_| true,
            )
            .unwrap();
        assert!(occ_hover.below_min());
        assert!(occ_hover.pill_text(false).contains("0.70 mm min"));

        let wall_hover = shell_maps
            .hover_readout(
                pos2(40.0, 40.0),
                (DVec3::new(8.0, 0.05, 0.15), -DVec3::X),
                None,
                |_| true,
            )
            .unwrap();
        assert!(!wall_hover.below_min());
    }

    #[test]
    fn hovering_the_closing_ledge_of_a_valid_crown_is_not_below_min() {
        use dentcraft_design::synthetic::{ToothParams, crown_template, prepared_tooth};
        use dentcraft_design::{InnerSurfaceParams, auto_placement, build_crown, inner_surface};

        let tooth = fdi(36);
        let die = prepared_tooth(&ToothParams {
            segments: 96,
            wall_steps: 20,
            ..Default::default()
        })
        .unwrap();
        let inner = Arc::new(
            inner_surface(
                &die.mesh,
                &die.region,
                &die.margin,
                die.axis,
                &InnerSurfaceParams {
                    grid_step: 0.08,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let (template, cervical) = crown_template(4.0, 5.5, 48, 16).unwrap();
        // 3Y zirconia: 0.5 mm wall, 0.7 mm occlusal, 0.08 mm cervical ramp.
        let params = CrownParams::new(0.7, 0.5);
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown =
            Arc::new(build_crown(&inner, &template, &cervical, placement, &params).unwrap());
        let offset = inner.mesh.positions.len() as u32;
        let ledge: Vec<[u32; 3]> = crown
            .mesh
            .triangles
            .iter()
            .copied()
            .filter(|t| {
                let outer = t.iter().filter(|&&v| v >= offset).count();
                outer > 0 && outer < 3
            })
            .collect();
        assert!(!ledge.is_empty());
        let out = compute_tooth_map(ToothJob {
            key: ToothKey {
                kind: ColorMapKind::Thickness,
                tooth,
                crown: crown.clone(),
                inner: Some(inner.clone()),
                min_wall_mm: params.min_wall,
                min_occlusal_mm: params.min_occlusal,
                jaw: None,
                antagonist: None,
                mesial: DVec3::X,
                margin: die.margin,
                axis: die.axis,
            },
            jaw: None,
            antagonist: None,
            prep_region: vec![],
        })
        .unwrap();
        let mut maps = ColorMaps::new(None);
        install_outcome(&mut maps, out);

        // Hover every ledge triangle at its centroid, from just outside along its face normal.
        let mut thin = 0;
        for t in &ledge {
            let [a, b, c] = t.map(|v| crown.mesh.positions[v as usize]);
            let centroid = (a + b + c) / 3.0;
            let Some(n) = (b - a).cross(c - a).try_normalize() else {
                continue;
            };
            let readout = maps
                .hover_readout(pos2(40.0, 40.0), (centroid + n * 0.01, -n), None, |_| true)
                .unwrap();
            let v = readout.value_mm.unwrap();
            if v < 0.08 - THICKNESS_TOLERANCE_MM {
                thin += 1;
            }
            assert!(
                !readout.below_min(),
                "ledge hover flagged: {}",
                readout.pill_text(false)
            );
            assert!(!readout.pill_text(false).contains("min"));
            // The swatch stays off the red band too, down to the margin itself (0 mm).
            for value in [v, 0.0, -1e-9] {
                let at = HoverReadout {
                    value_mm: Some(value),
                    ..readout
                };
                let meets =
                    thickness_color_against(at.required_mm, at.required_mm, at.scale_max_mm);
                assert_eq!(at.swatch_color(), meets, "ledge swatch at {value} mm");
            }
        }
        // The ledge reads thinner than the 0.08 mm margin requirement, so the rule is exercised.
        assert!(thin > 0, "no ledge hover read below 0.08 mm");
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
                min_occlusal_mm: 0.7,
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
                min_occlusal_mm: 0.7,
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
                min_occlusal_mm: 0.7,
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
