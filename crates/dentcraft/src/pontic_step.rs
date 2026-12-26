//! The Pontic base step: shapes a pontic's cervical/tissue side against the gingiva scan under
//! the gap, using a chosen base style (ovate, modified ridge-lap or sanitary) and signed gingiva
//! clearance. Every parameter change is an undoable edit of the tooth's [`PonticBaseDesign`].
//! Geometry runs on a worker via [`dentcraft_design::pontic_base`] (latest request wins) and is
//! rendered as an opaque tooth mesh.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_anatomy::CrownTemplate;
use dentcraft_case::{
    AnatomyDesign, Arch, Case, Design, Fdi, JawFrame, PonticBaseDesign, PonticBaseKind, ToothDesign,
};
use dentcraft_design::{
    Crown, CrownPlacement, CrownReport, PONTIC_CLEARANCE_MAX_MM, PONTIC_CLEARANCE_MIN_MM,
    PonticBaseParams, PonticBaseReport, PonticBaseType, pontic_base,
};
use dentcraft_mesh::{Bvh, TriMesh};
use dentcraft_render::{DrawItem, MeshData, MeshId};
use eframe::egui;
use glam::DVec3;

use crate::anatomy_step::{self, AnatomyStep, LibrarySource};
use crate::history::{EditGroup, History};
use crate::inner_step::describe;
use crate::margin_step::arch_scan;
use crate::objects::SceneObject;
use crate::theme::Palette;
use crate::tools::{Tool, rgb};

/// Name of the pontic base tool.
pub const PONTIC_BASE: &str = "Pontic base";
/// Undo label of "Reset".
pub const RESET_LABEL: &str = "Reset pontic base";
/// Clearance range accepted by the UI slider, in millimetres.
pub const CLEARANCE_RANGE: RangeInclusive<f64> = PONTIC_CLEARANCE_MIN_MM..=PONTIC_CLEARANCE_MAX_MM;
/// Lateral margin (mm) kept around the pontic's cervical footprint when cropping the gingiva patch.
const GINGIVA_LATERAL_PAD_MM: f64 = 0.4;
/// Minimum `|normal · occlusal|` for a jaw triangle to count as ridge tissue rather than a steep
/// neighbouring tooth wall (~70° max ridge slope).
const MIN_TISSUE_NORMAL_DOT: f64 = 0.35;
/// Renderer id of the pontic mesh, clear of scans and the other steps' ids.
const MESH: MeshId = MeshId(u64::MAX - 4);
/// First edit group of this step's drags, clear of the other steps' groups.
const FIRST_GROUP: u64 = 1 << 42;

/// Maps the case model's [`PonticBaseKind`] to the design algorithm's [`PonticBaseType`].
pub fn to_base_type(kind: PonticBaseKind) -> PonticBaseType {
    match kind {
        PonticBaseKind::Ovate => PonticBaseType::Ovate,
        PonticBaseKind::ModifiedRidgeLap => PonticBaseType::ModifiedRidgeLap,
        PonticBaseKind::Sanitary => PonticBaseType::Sanitary,
    }
}

/// Short clinical explanation shown beneath the base type selector.
pub fn base_type_hint(kind: PonticBaseKind) -> &'static str {
    match kind {
        PonticBaseKind::Ovate => "Convex underside seating gently onto the ridge.",
        PonticBaseKind::ModifiedRidgeLap => {
            "Contacts the facial ridge slope; relieved lingually for flossing."
        }
        PonticBaseKind::Sanitary => "Hygienic ~2 mm gap above the ridge for cleansability.",
    }
}

/// Effective target clearance at the tissue-facing underside, in millimetres.
pub fn effective_gap(design: PonticBaseDesign) -> f64 {
    PonticBaseParams {
        base_type: to_base_type(design.kind),
        clearance: design.clearance,
        ..PonticBaseParams::default()
    }
    .effective_clearance()
}

/// Undo label of setting the pontic base type.
pub fn kind_label(kind: PonticBaseKind) -> String {
    format!("Set pontic base type {}", kind.label().to_lowercase())
}

/// Undo label of setting the pontic clearance ("Set pontic clearance −0.10 mm").
pub fn clearance_label(value: f64) -> String {
    format!(
        "Set pontic clearance {} mm",
        crate::widgets::fmt_signed(value, 2)
    )
}

fn prune(design: &mut Design, tooth: Fdi) {
    if design
        .teeth
        .get(&tooth)
        .is_some_and(|t| *t == ToothDesign::default())
    {
        design.teeth.remove(&tooth);
    }
}

/// Sets the pontic base style of `tooth` and records the edit.
pub fn set_kind(design: &mut Design, history: &mut History, tooth: Fdi, kind: PonticBaseKind) {
    let before = design.clone();
    design.teeth.entry(tooth).or_default().pontic_base.kind = kind;
    prune(design, tooth);
    history.record(&kind_label(kind), before, design, None);
}

/// Sets the pontic clearance of `tooth` (rounded to 0.01 mm and clamped to `-0.3..=0.5 mm`)
/// and records the edit. Edits in the same open `group` (a drag) merge.
pub fn set_clearance(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    value: f64,
    group: Option<EditGroup>,
) {
    let value =
        ((value * 100.0).round() / 100.0).clamp(*CLEARANCE_RANGE.start(), *CLEARANCE_RANGE.end());
    let before = design.clone();
    design.teeth.entry(tooth).or_default().pontic_base.clearance = value;
    prune(design, tooth);
    history.record(&clearance_label(value), before, design, group);
}

/// Resets the pontic base settings of `tooth` to the defaults.
pub fn reset(design: &mut Design, history: &mut History, tooth: Fdi) {
    let before = design.clone();
    if let Some(t) = design.teeth.get_mut(&tooth) {
        t.pontic_base = PonticBaseDesign::default();
    }
    prune(design, tooth);
    history.record(RESET_LABEL, before, design, None);
}

/// What the Pontic base step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct PonticBaseCard {
    pub tooth: Fdi,
    pub kind: PonticBaseKind,
    pub clearance: f64,
    /// Effective target clearance at the tissue underside (`clearance` or `2.0 + clearance` for
    /// sanitary), in millimetres.
    pub target_gap: f64,
    /// Whether the settings differ from the defaults.
    pub adjusted: bool,
    /// A jaw scan for this pontic's arch is loaded.
    pub has_jaw_scan: bool,
    /// The front of the arch is a guess and no abutment pair corrects it. Set by the app.
    pub facing_unsure: bool,
    /// Measured distances of the shaped pontic base, once computed.
    pub report: Option<PonticBaseReport>,
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    pub error: Option<String>,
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

/// `(tooth, centroid)` of units connected to (or adjacent to) `tooth` that already have a built
/// anatomy crown or traced margin, ordered by [`Fdi::arch_index`].
pub fn neighbour_anchors(case: &Case, anatomy: &AnatomyStep, tooth: Fdi) -> Vec<(Fdi, DVec3)> {
    let mut neighbours: Vec<Fdi> = case
        .connectors
        .iter()
        .filter_map(|c| {
            if c.a == tooth {
                Some(c.b)
            } else if c.b == tooth {
                Some(c.a)
            } else {
                None
            }
        })
        .collect();
    if neighbours.is_empty() {
        neighbours = case
            .units
            .iter()
            .filter(|u| u.tooth != tooth && u.tooth.is_adjacent(tooth))
            .map(|u| u.tooth)
            .collect();
    }
    neighbours.sort_by_key(|t| t.arch_index());
    neighbours
        .into_iter()
        .filter_map(|n| {
            if let Some(b) = anatomy.crown(case, n).and_then(|c| c.mesh.bounds()) {
                return Some((n, b.center()));
            }
            let margin = case.design.teeth.get(&n)?.margin.as_ref()?;
            (!margin.is_empty()).then(|| {
                (
                    n,
                    margin.iter().copied().sum::<DVec3>() / margin.len() as f64,
                )
            })
        })
        .collect()
}

/// Places an anatomical crown template in the edentulous gap over `jaw` when no Anatomy-step
/// pontic mesh exists yet. Returns `(placed_mesh, facial_direction)`.
pub fn place_pontic_template(
    template: &CrownTemplate,
    tooth: Fdi,
    anatomy: &AnatomyDesign,
    jaw: &TriMesh,
    occlusal: DVec3,
    forward: Option<DVec3>,
    neighbours: &[(Fdi, DVec3)],
) -> (TriMesh, DVec3) {
    let w = occlusal.try_normalize().unwrap_or(DVec3::Z);
    let hint_from_frame = forward.and_then(|f| anatomy_step::template_x_hint(tooth, w, f));
    let span_hint = if neighbours.len() >= 2 {
        let (t0, p0) = neighbours[0];
        let (t1, p1) = neighbours[1];
        let mut d = p1 - p0;
        if t1.arch_index() < t0.arch_index() {
            d = -d;
        }
        // `d` runs in increasing `Fdi::arch_index` (patient right to left). In the upper arch
        // that matches template +X (mesial in Q1, distal in Q2); in the lower arch (Q3 and Q4)
        // the occlusal axis points the opposite way, so template +X is the reverse span.
        let d = if tooth.arch() == Arch::Lower { -d } else { d };
        (d - w * d.dot(w)).try_normalize()
    } else {
        None
    };
    // The tooth numbers of two abutments say which way the span runs, so it beats the frame,
    // whose front may be a guess.
    let x = span_hint.or(hint_from_frame).unwrap_or_else(|| {
        let helper = if w.x.abs() < 0.8 { DVec3::X } else { DVec3::Y };
        (helper - w * helper.dot(w)).normalize()
    });
    let anchor = if neighbours.len() >= 2 {
        (neighbours[0].1 + neighbours[1].1) * 0.5
    } else if let Some(&(neighbour, only)) = neighbours.first() {
        // Direction along the span of increasing `arch_index` (patient right to left):
        // matches template +X in the upper arch and -X in the lower arch.
        let arch_dir = if tooth.arch() == Arch::Lower { -x } else { x };
        let sign = if tooth.arch_index() < neighbour.arch_index() {
            -1.0
        } else {
            1.0
        };
        only + arch_dir * (sign * 8.0)
    } else {
        jaw.bounds().map_or(DVec3::ZERO, |b| b.center())
    };
    // Seat the cervical origin near the ridge crest below `anchor`.
    let bvh = Bvh::build(jaw);
    let jaw_max_w = jaw
        .positions
        .iter()
        .map(|&p| p.dot(w))
        .fold(f64::NEG_INFINITY, f64::max);
    let origin = if jaw_max_w.is_finite() {
        let ray_origin = anchor + w * ((jaw_max_w - anchor.dot(w)).max(0.0) + 10.0);
        match bvh.raycast(jaw, ray_origin, -w) {
            Some(hit) => hit.point,
            None => anchor,
        }
    } else {
        anchor
    };
    let placement = anatomy_step::adjust(
        CrownPlacement {
            origin,
            occlusal: w,
            mesial: x,
            scale: DVec3::ONE,
        },
        tooth,
        anatomy,
    );
    let z = placement.occlusal.normalize_or_zero();
    let x = (placement.mesial - z * placement.mesial.dot(z))
        .try_normalize()
        .unwrap_or(x);
    let y = z.cross(x).normalize_or_zero();
    let mut mesh = template.mesh.clone();
    for p in &mut mesh.positions {
        let s = *p * placement.scale;
        *p = placement.origin + x * s.x + y * s.y + z * s.z;
    }
    (mesh, y)
}

/// What a built pontic base depends on in the case.
#[derive(Clone, Debug, PartialEq)]
struct Stamp {
    pontic_base: PonticBaseDesign,
    anatomy: AnatomyDesign,
    jaw_frame: Option<JawFrame>,
    jaw: MeshId,
    /// Neighbouring abutments (tooth + quantized centroid) used to locate the edentulous gap.
    neighbours: Vec<(Fdi, [i64; 3])>,
    has_anatomy_crown: bool,
}

fn quantize(p: DVec3) -> [i64; 3] {
    [
        (p.x * 1000.0).round() as i64,
        (p.y * 1000.0).round() as i64,
        (p.z * 1000.0).round() as i64,
    ]
}

#[derive(Clone)]
struct Key {
    tooth: Fdi,
    stamp: Stamp,
    base_crown: Option<Arc<Crown>>,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        let same_crown = match (&self.base_crown, &other.base_crown) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.tooth == other.tooth && self.stamp == other.stamp && same_crown
    }
}

struct Job {
    key: Key,
    jaw: Arc<TriMesh>,
    occlusal: Option<DVec3>,
    forward: Option<DVec3>,
    neighbours: Vec<(Fdi, DVec3)>,
    source: LibrarySource,
}

struct Outcome {
    key: Key,
    report: PonticBaseReport,
    crown: Arc<Crown>,
    mesh: Arc<MeshData>,
}

fn run(job: Job) -> Result<Outcome, String> {
    let tooth = job.key.tooth;
    let occlusal = job
        .occlusal
        .unwrap_or_else(|| dentcraft_design::occlusal_direction(&job.jaw).unwrap_or(DVec3::Z));
    let (input_pontic, facial) = match &job.key.base_crown {
        Some(crown) => {
            let facial = job
                .forward
                .and_then(|f| anatomy_step::template_x_hint(tooth, occlusal, f))
                .map(|x| occlusal.cross(x).normalize_or_zero())
                .filter(|v| v.length_squared() > 0.5);
            (crown.mesh.clone(), facial)
        }
        None => {
            let shape = anatomy_step::shape_params(&job.key.stamp.anatomy);
            let template = job.source.template(tooth, &shape)?;
            let (placed, y) = place_pontic_template(
                &template,
                tooth,
                &job.key.stamp.anatomy,
                &job.jaw,
                occlusal,
                job.forward,
                &job.neighbours,
            );
            (placed, Some(y))
        }
    };
    let patch = crop_gingiva_patch(&job.jaw, &input_pontic, occlusal, GINGIVA_LATERAL_PAD_MM)
        .ok_or_else(|| "No gingiva scan surface found under the pontic gap.".to_owned())?;
    let design = job.key.stamp.pontic_base;
    let params = PonticBaseParams {
        base_type: to_base_type(design.kind),
        clearance: design.clearance,
        occlusal,
        facial,
        ..PonticBaseParams::default()
    };
    let built = pontic_base(&patch, &input_pontic, &params).map_err(describe)?;
    let mesh = Arc::new(MeshData::from_mesh(&built.mesh));
    let crown = Arc::new(Crown {
        mesh: built.mesh,
        margin_vertices: Vec::new(),
        report: CrownReport {
            min_thickness: 0.0,
            thickened_area: 0.0,
            max_thickening: 0.0,
        },
    });
    Ok(Outcome {
        key: job.key,
        report: built.report,
        crown,
        mesh,
    })
}

/// Viewport tool of the Pontic base step: renders the shaped pontic mesh.
pub struct PonticTool {
    mesh: Rc<RefCell<Option<Arc<MeshData>>>>,
}

impl Tool for PonticTool {
    fn name(&self) -> &'static str {
        PONTIC_BASE
    }

    fn picks_surface(&self) -> bool {
        false
    }

    fn meshes(&self, palette: &Palette) -> Vec<(DrawItem, Arc<MeshData>)> {
        let item = DrawItem {
            mesh: MESH,
            color: rgb(palette.crown),
            opacity: 1.0,
            visible: true,
            vertex_colors: false,
            clip: false,
        };
        self.mesh
            .borrow()
            .clone()
            .map(|m| (item, m))
            .into_iter()
            .collect()
    }
}

/// Inputs needed from the app for one frame of the Pontic base step.
pub struct StepFrame<'a> {
    pub case: &'a Case,
    /// Pontic tooth currently active in the PonticBase step.
    pub tooth: Option<Fdi>,
    /// Placed anatomy crown for this pontic, if already built.
    pub base_crown: Option<Arc<Crown>>,
    /// Jaw scan for the pontic's arch, shared with the margin tracer.
    pub jaw: Option<(MeshId, Arc<TriMesh>)>,
    /// Occlusal direction at this tooth, when known from the jaw frame.
    pub occlusal: Option<DVec3>,
    /// `(tooth, centroid)` of neighbouring abutment crowns or margins, for locating the gap.
    pub neighbours: Vec<(Fdi, DVec3)>,
    /// Tooth library source shared with the Anatomy step.
    pub library: LibrarySource,
    /// The jaw is being oriented: the pontic waits for its frame to know which way to face.
    pub orienting: bool,
}

/// The app side of the Pontic base step: worker jobs, shaped pontics and reports.
pub struct PonticStep {
    mesh: Rc<RefCell<Option<Arc<MeshData>>>>,
    wanted: Option<Key>,
    shown: Option<Key>,
    failed: Option<Key>,
    running: bool,
    tx: Sender<Result<Outcome, (Key, String)>>,
    rx: Receiver<Result<Outcome, (Key, String)>>,
    built: BTreeMap<Fdi, (Stamp, Arc<Crown>, PonticBaseReport)>,
    next_group: u64,
    drag: Option<EditGroup>,
    error: Option<String>,
    repaint: Option<egui::Context>,
}

impl PonticStep {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        let (tx, rx) = channel();
        Self {
            mesh: Rc::default(),
            wanted: None,
            shown: None,
            failed: None,
            running: false,
            tx,
            rx,
            built: BTreeMap::new(),
            next_group: FIRST_GROUP,
            drag: None,
            error: None,
            repaint,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.repaint.take());
    }

    pub fn tool(&self) -> Box<dyn Tool> {
        Box::new(PonticTool {
            mesh: self.mesh.clone(),
        })
    }

    pub fn busy(&self) -> bool {
        self.running || (self.wanted.is_some() && self.wanted != self.shown && !self.stuck())
    }

    fn stuck(&self) -> bool {
        self.wanted.is_some() && self.failed == self.wanted
    }

    /// Sets the gingiva clearance of `tooth`; `dragging` merges one drag into a single undo edit.
    pub fn set_clearance(
        &mut self,
        design: &mut Design,
        history: &mut History,
        tooth: Fdi,
        value: f64,
        dragging: bool,
    ) {
        let group = if dragging {
            Some(match self.drag {
                Some(g) => g,
                None => {
                    self.next_group += 1;
                    let g = EditGroup(self.next_group);
                    self.drag = Some(g);
                    g
                }
            })
        } else {
            self.end_drag(history);
            None
        };
        set_clearance(design, history, tooth, value, group);
    }

    pub fn end_drag(&mut self, history: &mut History) {
        if self.drag.take().is_some() {
            history.end_group();
        }
    }

    /// The latest shaped pontic mesh for `tooth` wrapped as a [`Crown`], while its settings,
    /// jaw scan and neighbouring abutment positions still match.
    pub fn crown(
        &self,
        case: &Case,
        objects: &[SceneObject],
        tooth: Fdi,
        neighbours: &[(Fdi, DVec3)],
    ) -> Option<Arc<Crown>> {
        let jaw = arch_scan(objects, tooth)?;
        let (stamp, crown, _) = self.built.get(&tooth)?;
        let stored = case.design.teeth.get(&tooth);
        let pontic_base = stored.map(|t| t.pontic_base).unwrap_or_default();
        let anatomy = stored.map(|t| t.anatomy).unwrap_or_default();
        let quantized: Vec<(Fdi, [i64; 3])> =
            neighbours.iter().map(|&(t, p)| (t, quantize(p))).collect();
        (stamp.jaw == jaw
            && stamp.pontic_base == pontic_base
            && stamp.anatomy == anatomy
            && stamp.jaw_frame == case.design.jaw_frame
            && stamp.neighbours == quantized)
            .then(|| crown.clone())
    }

    #[cfg(test)]
    pub(crate) fn set_built_for_test(
        &mut self,
        case: &Case,
        objects: &[SceneObject],
        tooth: Fdi,
        neighbours: &[(Fdi, DVec3)],
        crown: Arc<Crown>,
    ) {
        let jaw = arch_scan(objects, tooth).expect("test scene must have a jaw scan for tooth");
        let stored = case.design.teeth.get(&tooth);
        let stamp = Stamp {
            pontic_base: stored.map(|t| t.pontic_base).unwrap_or_default(),
            anatomy: stored.map(|t| t.anatomy).unwrap_or_default(),
            jaw_frame: case.design.jaw_frame,
            jaw,
            neighbours: neighbours.iter().map(|&(t, p)| (t, quantize(p))).collect(),
            has_anatomy_crown: false,
        };
        let report = PonticBaseReport {
            min_distance: 0.0,
            max_contact_distance: 0.0,
            mean_contact_distance: 0.0,
            target_clearance: 0.0,
            max_shortfall: 0.0,
            clamped_vertices: 0,
            base_triangles: 0,
        };
        self.built.insert(tooth, (stamp, crown, report));
    }

    /// What the Pontic base step panel shows for `tooth`.
    pub fn card(
        &self,
        case: &Case,
        objects: &[SceneObject],
        tooth: Fdi,
        neighbours: &[(Fdi, DVec3)],
    ) -> PonticBaseCard {
        let stored = case.design.teeth.get(&tooth);
        let design = stored.map(|t| t.pontic_base).unwrap_or_default();
        let anatomy = stored.map(|t| t.anatomy).unwrap_or_default();
        let has_jaw_scan = arch_scan(objects, tooth).is_some();
        let current = self.wanted.as_ref().is_some_and(|k| k.tooth == tooth);
        let quantized: Vec<(Fdi, [i64; 3])> =
            neighbours.iter().map(|&(t, p)| (t, quantize(p))).collect();
        let report = self.built.get(&tooth).and_then(|(stamp, _, r)| {
            (stamp.pontic_base == design
                && stamp.anatomy == anatomy
                && stamp.jaw_frame == case.design.jaw_frame
                && Some(stamp.jaw) == arch_scan(objects, tooth)
                && stamp.neighbours == quantized)
                .then_some(*r)
        });
        PonticBaseCard {
            tooth,
            kind: design.kind,
            clearance: design.clearance,
            target_gap: effective_gap(design),
            adjusted: !design.is_default(),
            has_jaw_scan,
            facing_unsure: false,
            report,
            busy: (current && self.busy()).then_some("Shaping pontic base\u{2026}"),
            error: self.error.clone().filter(|_| current),
        }
    }

    /// Runs one frame: drains finished jobs and starts a new shaping job whenever parameters change.
    pub fn update(&mut self, f: StepFrame<'_>) {
        while let Ok(message) = self.rx.try_recv() {
            self.running = false;
            match message {
                Ok(o) => {
                    self.built.insert(
                        o.key.tooth,
                        (o.key.stamp.clone(), o.crown.clone(), o.report),
                    );
                    if Some(&o.key) == self.wanted.as_ref() {
                        self.error = None;
                        *self.mesh.borrow_mut() = Some(o.mesh);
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

        let wanted = f.tooth.zip(f.jaw.as_ref()).map(|(tooth, (jaw_id, _))| {
            let stored = f.case.design.teeth.get(&tooth);
            Key {
                tooth,
                stamp: Stamp {
                    pontic_base: stored.map(|t| t.pontic_base).unwrap_or_default(),
                    anatomy: stored.map(|t| t.anatomy).unwrap_or_default(),
                    jaw_frame: f.case.design.jaw_frame,
                    jaw: *jaw_id,
                    neighbours: f
                        .neighbours
                        .iter()
                        .map(|&(t, p)| (t, quantize(p)))
                        .collect(),
                    has_anatomy_crown: f.base_crown.is_some(),
                },
                base_crown: f.base_crown.clone(),
            }
        });

        if wanted.as_ref().map(|k| k.tooth) != self.shown.as_ref().map(|k| k.tooth) {
            self.shown = None;
            *self.mesh.borrow_mut() = None;
        }
        if wanted != self.wanted {
            self.error = None;
            self.wanted = wanted;
        }
        let Some(key) = self.wanted.clone() else {
            return;
        };
        if f.orienting || self.running || self.shown.as_ref() == Some(&key) || self.stuck() {
            return;
        }
        let Some((_, jaw)) = f.jaw else {
            return;
        };
        let forward = f
            .case
            .design
            .jaw_frame
            .map(|j| DVec3::from_array(j.forward));
        self.running = true;
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let k = key.clone();
        let job = Job {
            key,
            jaw,
            occlusal: f.occlusal,
            forward,
            neighbours: f.neighbours,
            source: f.library,
        };
        crate::crash::spawn_worker(
            "pontic_base",
            move || run(job),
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
    use dentcraft_anatomy::{CrownParams as ShapeParams, crown};

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn ridge_mesh() -> TriMesh {
        let (nx, ny) = (32, 24);
        let mut positions = Vec::with_capacity((nx + 1) * (ny + 1));
        for iy in 0..=ny {
            let fy = iy as f64 / ny as f64 * 2.0 - 1.0;
            for ix in 0..=nx {
                let fx = ix as f64 / nx as f64 * 2.0 - 1.0;
                let z = 0.5 - 1.2 * fy * fy;
                positions.push(DVec3::new(fx * 15.0, fy * 10.0, z));
            }
        }
        let cols = (nx + 1) as u32;
        let mut triangles = Vec::with_capacity(nx * ny * 2);
        for iy in 0..ny as u32 {
            for ix in 0..nx as u32 {
                let a = iy * cols + ix;
                triangles.push([a, a + 1, a + cols + 1]);
                triangles.push([a, a + cols + 1, a + cols]);
            }
        }
        TriMesh::new(positions, triangles)
    }

    #[test]
    fn parameter_edits_clamp_round_merge_drags_and_undo() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = PonticStep::new(None);
        let tooth = t(15);

        set_kind(&mut design, &mut history, tooth, PonticBaseKind::Ovate);
        assert_eq!(design.teeth[&tooth].pontic_base.kind, PonticBaseKind::Ovate);

        // Dragging merges into one undoable edit and clamps to [-0.3, 0.5].
        step.set_clearance(&mut design, &mut history, tooth, -0.123, true);
        step.set_clearance(&mut design, &mut history, tooth, -0.9, true);
        step.end_drag(&mut history);
        assert_eq!(design.teeth[&tooth].pontic_base.clearance, -0.3);

        history.undo(&mut design).unwrap();
        assert_eq!(design.teeth[&tooth].pontic_base.clearance, 0.0);
        assert_eq!(design.teeth[&tooth].pontic_base.kind, PonticBaseKind::Ovate);

        reset(&mut design, &mut history, tooth);
        assert!(!design.teeth.contains_key(&tooth));
    }

    #[test]
    fn effective_gap_matches_base_type() {
        let def = PonticBaseDesign::default();
        assert_eq!(def.kind, PonticBaseKind::ModifiedRidgeLap);
        assert_eq!(effective_gap(def), 0.0);
        assert_eq!(
            effective_gap(PonticBaseDesign {
                kind: PonticBaseKind::Sanitary,
                clearance: 0.0,
            }),
            dentcraft_design::SANITARY_GAP_MM
        );
        assert!(
            (effective_gap(PonticBaseDesign {
                kind: PonticBaseKind::Sanitary,
                clearance: 0.25,
            }) - 2.25)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn place_and_crop_build_watertight_pontic_on_synthetic_ridge() {
        let jaw = ridge_mesh();
        let tooth = t(15);
        let template = crown(tooth, &ShapeParams::default());
        let neighbours = [
            (t(16), DVec3::new(-8.0, 0.0, 2.0)),
            (t(14), DVec3::new(8.0, 0.0, 2.0)),
        ];
        let (placed, facial) = place_pontic_template(
            &template,
            tooth,
            &AnatomyDesign::default(),
            &jaw,
            DVec3::Z,
            Some(DVec3::X),
            &neighbours,
        );
        let patch = crop_gingiva_patch(&jaw, &placed, DVec3::Z, GINGIVA_LATERAL_PAD_MM).unwrap();
        let built = pontic_base(
            &patch,
            &placed,
            &PonticBaseParams {
                base_type: PonticBaseType::Sanitary,
                clearance: 0.0,
                occlusal: DVec3::Z,
                facial: Some(facial),
                ..PonticBaseParams::default()
            },
        )
        .unwrap();
        assert!(built.mesh.is_closed());
        assert!(built.report.min_distance >= 1.95);
    }

    #[test]
    fn crop_gingiva_patch_excludes_neighbouring_abutment_wall() {
        let mut jaw = ridge_mesh();
        // Add a 7 mm tall abutment block 0.5 mm away from a 7 × 6 × 7.5 mm pontic block.
        let wall_block = TriMesh::new(
            vec![
                DVec3::new(4.0, -3.5, -1.0),
                DVec3::new(9.0, -3.5, -1.0),
                DVec3::new(9.0, 3.5, -1.0),
                DVec3::new(4.0, 3.5, -1.0),
                DVec3::new(4.0, -3.5, 7.5),
                DVec3::new(9.0, -3.5, 7.5),
                DVec3::new(9.0, 3.5, 7.5),
                DVec3::new(4.0, 3.5, 7.5),
            ],
            vec![
                [0, 3, 2],
                [0, 2, 1],
                [4, 5, 6],
                [4, 6, 7],
                [0, 1, 5],
                [0, 5, 4],
                [2, 3, 7],
                [2, 7, 6],
                [0, 4, 7],
                [0, 7, 3],
                [1, 2, 6],
                [1, 6, 5],
            ],
        );
        jaw.merge(&wall_block);
        let pontic = TriMesh::new(
            vec![
                DVec3::new(-3.5, -3.0, 1.5),
                DVec3::new(3.5, -3.0, 1.5),
                DVec3::new(3.5, 3.0, 1.5),
                DVec3::new(-3.5, 3.0, 1.5),
                DVec3::new(-3.5, -3.0, 9.0),
                DVec3::new(3.5, -3.0, 9.0),
                DVec3::new(3.5, 3.0, 9.0),
                DVec3::new(-3.5, 3.0, 9.0),
            ],
            vec![
                [0, 3, 2],
                [0, 2, 1],
                [4, 5, 6],
                [4, 6, 7],
                [0, 1, 5],
                [0, 5, 4],
                [2, 3, 7],
                [2, 7, 6],
                [0, 4, 7],
                [0, 7, 3],
                [1, 2, 6],
                [1, 6, 5],
            ],
        );

        let patch = crop_gingiva_patch(&jaw, &pontic, DVec3::Z, GINGIVA_LATERAL_PAD_MM).unwrap();
        let max_patch_z = patch
            .positions
            .iter()
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            max_patch_z < 2.0,
            "cropped patch pulled in abutment wall up to z = {max_patch_z}"
        );

        let built = pontic_base(
            &patch,
            &pontic,
            &PonticBaseParams {
                base_type: PonticBaseType::Sanitary,
                clearance: 0.0,
                occlusal: DVec3::Z,
                facial: Some(DVec3::Y),
                ..PonticBaseParams::default()
            },
        )
        .unwrap();
        let max_base_z = built
            .base_triangles
            .iter()
            .flat_map(|&ti| built.mesh.triangle(ti as usize))
            .map(|p| p.z)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            max_base_z < 3.6,
            "sanitary base formed a fin at z = {max_base_z}"
        );
        assert!(built.report.min_distance >= 1.95);
    }

    #[test]
    fn place_pontic_template_without_jaw_frame_orients_lower_teeth_facially() {
        // Patient frame: +Z occlusal (up for lower arch), +Y anterior (forward), +X patient right.
        let flat_jaw = TriMesh::new(
            vec![
                DVec3::new(-30.0, -30.0, 0.0),
                DVec3::new(30.0, -30.0, 0.0),
                DVec3::new(30.0, 30.0, 0.0),
                DVec3::new(-30.0, 30.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );

        // Quadrant 4 (lower right): 45 between 46 (arch_index 2, distal) and 44 (arch_index 4, mesial).
        // Facial (buccal) points toward patient right (+X).
        let q4_neighbours = [
            (t(46), DVec3::new(15.0, -8.0, 2.0)),
            (t(44), DVec3::new(15.0, 8.0, 2.0)),
        ];
        let tpl45 = crown(t(45), &ShapeParams::default());
        let (placed45, facial45_no_frame) = place_pontic_template(
            &tpl45,
            t(45),
            &AnatomyDesign::default(),
            &flat_jaw,
            DVec3::Z,
            None,
            &q4_neighbours,
        );
        let (_, facial45_with_frame) = place_pontic_template(
            &tpl45,
            t(45),
            &AnatomyDesign::default(),
            &flat_jaw,
            DVec3::Z,
            Some(DVec3::Y),
            &q4_neighbours,
        );
        assert!(
            (facial45_no_frame - DVec3::X).length() < 1e-9,
            "tooth 45 without jaw frame must face +X (buccal), got {facial45_no_frame:?}"
        );
        assert!((facial45_no_frame - facial45_with_frame).length() < 1e-9);

        // Verify modified ridge-lap contacts facial (+X) and relieves lingual (-X) on tooth 45.
        let built45 = pontic_base(
            &flat_jaw,
            &placed45,
            &PonticBaseParams {
                base_type: PonticBaseType::ModifiedRidgeLap,
                clearance: 0.0,
                occlusal: DVec3::Z,
                facial: Some(facial45_no_frame),
                ..PonticBaseParams::default()
            },
        )
        .unwrap();
        let mut facial_max_z = f64::NEG_INFINITY;
        let mut lingual_max_z = f64::NEG_INFINITY;
        for &ti in &built45.base_triangles {
            let [a, b, c] = built45.mesh.triangle(ti as usize);
            let p = (a + b + c) / 3.0;
            if p.x > 15.5 {
                facial_max_z = facial_max_z.max(p.z);
            } else if p.x < 13.5 {
                lingual_max_z = lingual_max_z.max(p.z);
            }
        }
        assert!(
            facial_max_z.abs() <= 0.05,
            "tooth 45 facial contact expected ~0, got {facial_max_z}"
        );
        assert!(
            lingual_max_z >= 0.4,
            "tooth 45 lingual side must be relieved, got {lingual_max_z}"
        );

        // Quadrant 3 (lower left): 35 between 34 (arch_index 11, mesial) and 36 (arch_index 13, distal).
        // Facial (buccal) points toward patient left (-X).
        let q3_neighbours = [
            (t(34), DVec3::new(-15.0, 8.0, 2.0)),
            (t(36), DVec3::new(-15.0, -8.0, 2.0)),
        ];
        let tpl35 = crown(t(35), &ShapeParams::default());
        let (_, facial35_no_frame) = place_pontic_template(
            &tpl35,
            t(35),
            &AnatomyDesign::default(),
            &flat_jaw,
            DVec3::Z,
            None,
            &q3_neighbours,
        );
        let (_, facial35_with_frame) = place_pontic_template(
            &tpl35,
            t(35),
            &AnatomyDesign::default(),
            &flat_jaw,
            DVec3::Z,
            Some(DVec3::Y),
            &q3_neighbours,
        );
        assert!(
            (facial35_no_frame - (-DVec3::X)).length() < 1e-9,
            "tooth 35 without jaw frame must face -X (buccal), got {facial35_no_frame:?}"
        );
        assert!((facial35_no_frame - facial35_with_frame).length() < 1e-9);
    }

    #[test]
    fn a_guessed_front_does_not_turn_a_pontic_between_two_abutments() {
        let flat = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X * 30.0, DVec3::Y * 30.0],
            vec![[0, 1, 2]],
        );
        let abutments = [
            (t(46), DVec3::new(15.0, -8.0, 2.0)),
            (t(44), DVec3::new(15.0, 8.0, 2.0)),
        ];
        let (_, facial) = place_pontic_template(
            &crown(t(45), &ShapeParams::default()),
            t(45),
            &AnatomyDesign::default(),
            &flat,
            DVec3::Z,
            Some(-DVec3::Y),
            &abutments,
        );
        assert!(facial.dot(DVec3::X) > 0.99, "faces {facial}");
    }

    #[test]
    fn crown_and_card_invalidate_when_neighbour_anchors_move() {
        use std::path::PathBuf;
        use std::time::Duration;

        use dentcraft_case::{RestorationKind, ScanRole};

        use crate::loader::Loaded;
        use crate::objects::{ObjectState, STONE};

        let jaw = ridge_mesh();
        let jaw_id = MeshId(1);
        let objects = vec![SceneObject {
            id: jaw_id,
            name: "upper".to_owned(),
            path: PathBuf::from("upper.stl"),
            role: ScanRole::Upper,
            color: STONE,
            visible: true,
            opacity: 1.0,
            auto_hidden: false,
            state: ObjectState::Ready(Box::new(Loaded {
                bvh: Bvh::build(&jaw),
                render: Arc::new(MeshData::from_mesh(&jaw)),
                mesh: jaw.clone(),
            })),
        }];
        let mut case = Case::new("bridge");
        let pontic = t(15);
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(pontic, RestorationKind::Pontic);
        case.set_unit(t(16), RestorationKind::Crown);

        let old_neighbours = vec![
            (t(16), DVec3::new(-8.0, 0.0, 2.0)),
            (t(14), DVec3::new(8.0, 0.0, 2.0)),
        ];
        let moved_neighbours = vec![
            (t(16), DVec3::new(-6.0, 0.0, 2.0)),
            (t(14), DVec3::new(8.0, 0.0, 2.0)),
        ];

        // Use a lightweight box crown so the worker completes rapidly even under heavy debug
        // test parallelism while still exercising the full StepFrame/Stamp/worker pipeline.
        let base_crown = Some(Arc::new(Crown {
            mesh: TriMesh::new(
                vec![
                    DVec3::new(-3.5, -3.0, 1.5),
                    DVec3::new(3.5, -3.0, 1.5),
                    DVec3::new(3.5, 3.0, 1.5),
                    DVec3::new(-3.5, 3.0, 1.5),
                    DVec3::new(-3.5, -3.0, 9.0),
                    DVec3::new(3.5, -3.0, 9.0),
                    DVec3::new(3.5, 3.0, 9.0),
                    DVec3::new(-3.5, 3.0, 9.0),
                ],
                vec![
                    [0, 3, 2],
                    [0, 2, 1],
                    [4, 5, 6],
                    [4, 6, 7],
                    [0, 1, 5],
                    [0, 5, 4],
                    [2, 3, 7],
                    [2, 7, 6],
                    [0, 4, 7],
                    [0, 7, 3],
                    [1, 2, 6],
                    [1, 6, 5],
                ],
            ),
            margin_vertices: Vec::new(),
            report: CrownReport {
                min_thickness: 0.0,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        }));

        let jaw_arc = Arc::new(jaw);
        let mut step = PonticStep::new(None);
        for _ in 0..3_000 {
            step.update(StepFrame {
                case: &case,
                tooth: Some(pontic),
                base_crown: base_crown.clone(),
                jaw: Some((jaw_id, jaw_arc.clone())),
                occlusal: Some(DVec3::Z),
                neighbours: old_neighbours.clone(),
                library: LibrarySource::default(),
                orienting: false,
            });
            if !step.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(step.error, None, "pontic worker failed");
        assert!(
            step.crown(&case, &objects, pontic, &old_neighbours)
                .is_some(),
            "pontic crown should be ready for the original abutment anchors"
        );
        assert!(
            step.card(&case, &objects, pontic, &old_neighbours)
                .report
                .is_some()
        );
        assert!(
            step.crown(&case, &objects, pontic, &moved_neighbours)
                .is_none(),
            "moving an abutment anchor must invalidate the cached pontic crown"
        );
        assert!(
            step.card(&case, &objects, pontic, &moved_neighbours)
                .report
                .is_none(),
            "moving an abutment anchor must invalidate the cached pontic report"
        );
    }

    #[test]
    fn place_pontic_template_single_neighbour_offsets_away_from_neighbour_in_odd_and_even_quadrants()
     {
        // Patient frame: +Z superior (up), +Y anterior (forward), +X patient right.
        let flat_jaw = TriMesh::new(
            vec![
                DVec3::new(-40.0, -40.0, 0.0),
                DVec3::new(40.0, -40.0, 0.0),
                DVec3::new(40.0, 40.0, 0.0),
                DVec3::new(-40.0, 40.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );

        // Two-pontic bridge layout in every quadrant:
        // x4 (mesial abutment, y = +8) - x5 (pontic, y = 0) - x6 (pontic, y = -8) - x7 (distal abutment, y = -16).
        // Each pontic has only one abutment neighbour (on either the mesial or distal side).
        let cases = [
            // Quadrant 1 (odd, upper right, occlusal = -Z)
            (
                15u8,
                14u8,
                -DVec3::Z,
                DVec3::new(15.0, 8.0, -2.0),
                DVec3::new(15.0, 0.0, 0.0),
            ),
            (
                16u8,
                17u8,
                -DVec3::Z,
                DVec3::new(15.0, -16.0, -2.0),
                DVec3::new(15.0, -8.0, 0.0),
            ),
            // Quadrant 2 (even, upper left, occlusal = -Z)
            (
                25u8,
                24u8,
                -DVec3::Z,
                DVec3::new(-15.0, 8.0, -2.0),
                DVec3::new(-15.0, 0.0, 0.0),
            ),
            (
                26u8,
                27u8,
                -DVec3::Z,
                DVec3::new(-15.0, -16.0, -2.0),
                DVec3::new(-15.0, -8.0, 0.0),
            ),
            // Quadrant 3 (odd, lower left, occlusal = +Z)
            (
                35u8,
                34u8,
                DVec3::Z,
                DVec3::new(-15.0, 8.0, 2.0),
                DVec3::new(-15.0, 0.0, 0.0),
            ),
            (
                36u8,
                37u8,
                DVec3::Z,
                DVec3::new(-15.0, -16.0, 2.0),
                DVec3::new(-15.0, -8.0, 0.0),
            ),
            // Quadrant 4 (even, lower right, occlusal = +Z)
            (
                45u8,
                44u8,
                DVec3::Z,
                DVec3::new(15.0, 8.0, 2.0),
                DVec3::new(15.0, 0.0, 0.0),
            ),
            (
                46u8,
                47u8,
                DVec3::Z,
                DVec3::new(15.0, -16.0, 2.0),
                DVec3::new(15.0, -8.0, 0.0),
            ),
        ];

        for (pontic_code, neighbour_code, occlusal, neighbour_pos, expected_gap) in cases {
            let pontic = t(pontic_code);
            let neighbour = t(neighbour_code);
            let tpl = crown(pontic, &ShapeParams::default());
            let (placed, _) = place_pontic_template(
                &tpl,
                pontic,
                &AnatomyDesign::default(),
                &flat_jaw,
                occlusal,
                Some(DVec3::Y),
                &[(neighbour, neighbour_pos)],
            );
            let center = placed.bounds().expect("placed pontic bounds").center();
            assert!(
                (center.x - expected_gap.x).abs() < 1.0 && (center.y - expected_gap.y).abs() < 1.0,
                "pontic {pontic_code} from single neighbour {neighbour_code} landed at ({:.2}, {:.2}), expected near ({:.2}, {:.2})",
                center.x,
                center.y,
                expected_gap.x,
                expected_gap.y,
            );
        }
    }
}
