//! The Margin line step. One click on a preparation proposes the margin; handles along it reshape
//! it. The viewport tool ([`MarginTool`]) and the app-side step ([`MarginStep`]) share a
//! [`Shared`] state: the tool queues requests there, the step drains them every frame, runs the
//! tracer on worker threads (latest request wins, a frame never waits) and records the results in
//! the case's design with undo.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_case::{Arch, Design, Fdi, MarginControl, ScanRole, ToothDesign};
use dentcraft_design::{
    DesignError, Margin, MarginSection, MarginTracer, RIDGE_SNAP_RADIUS_MM, TraceWaypoint,
    margin_section,
};
use dentcraft_mesh::TriMesh;
use dentcraft_render::{MeshId, Overlay};
use eframe::egui;
use glam::{DVec2, DVec3};

use crate::history::{EditGroup, History};
use crate::i18n::{tr, tr_logical};
use crate::margin_edit::{control_points, curve_length, default_control_count, insertion_index};
use crate::objects::SceneObject;
use crate::theme::{Palette, RADIUS_LG, SIZE_SMALL};
use crate::tools::{Pointer, SurfaceHit, Tool, rgb};
use crate::widgets;
use crate::workflow_panel::MarginCard;

/// Name of the margin tool.
pub const MARGIN: &str = "Margin";
/// World distance, in millimetres, within which the pointer is on a control point or the curve.
const NEAR: f64 = 0.5;
/// Tighter distance to the curve when extra clicks elsewhere on the scan add detection guide
/// points (`G1b`).
const CURVE_INSERT_NEAR: f64 = 0.25;
/// Half-width of the 2D section bubble window in millimetres (`G1a`, 3.0 mm total span).
const SECTION_HALF_EXTENT_MM: f64 = 1.5;
/// Maximum chord (mm) for synchronous hover preview of magnetic segments (`G1c`).
const PREVIEW_MAX_CHORD_MM: f64 = 15.0;
/// A margin keeps at least this many control points.
const MIN_CONTROLS: usize = 3;
/// Step size, in millimetres, when nudging the whole margin up or down (`G1e`).
pub const MARGIN_NUDGE_MM: f64 = 0.05;
/// Shown when automatic detection used a fallback pass and the margin needs visual checking.
#[cfg(test)]
const FALLBACK_NOTE: &str =
    "Check this margin: it was found with a fallback search and may sit above the finish line.";

/// An edit of the margin, named for the Undo tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Detect,
    /// Re-detection constrained through one or more user guide points (`G1b`).
    Guide,
    Move,
    Nudge,
    Insert,
    Delete,
    Clear,
    /// A margin traced by hand through waypoints.
    Manual,
}

/// How the Margin step finds the margin of the current tooth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Automatic detection from a click on the preparation.
    #[default]
    Auto,
    /// The tooth has a margin; its control points can be edited.
    Edit,
    /// The margin is traced by hand through waypoints.
    Manual,
}

impl Mode {
    /// The mode of a tooth outside manual tracing.
    fn settled(has_margin: bool) -> Self {
        if has_margin { Self::Edit } else { Self::Auto }
    }

    /// Done: manual tracing ends with the margin stored.
    fn done(self) -> Self {
        if self == Self::Manual {
            Self::Edit
        } else {
            self
        }
    }

    /// Escape: manual tracing is dropped, back to what the tooth had. `false` when there was
    /// no manual trace to cancel.
    fn escape(self, has_margin: bool) -> (Self, bool) {
        if self == Self::Manual {
            (Self::settled(has_margin), true)
        } else {
            (self, false)
        }
    }
}

/// The margin of a plausible tooth is this long, in millimetres.
const MARGIN_LENGTH_MM: std::ops::RangeInclusive<f64> = dentcraft_design::PROPOSAL_MARGIN_LENGTH_MM;
/// ... and its centroid is at most this far from the click, in millimetres.
const MAX_SEED_OFFSET_MM: f64 = 8.0;

/// Whether a detected margin looks like the margin of the tooth clicked at `seed`.
fn plausible(margin: &[DVec3], seed: DVec3) -> bool {
    if margin.len() < 3 {
        return false;
    }
    let centroid = margin.iter().sum::<DVec3>() / margin.len() as f64;
    MARGIN_LENGTH_MM.contains(&curve_length(margin))
        && centroid.distance(seed) <= MAX_SEED_OFFSET_MM
}

/// Shown in the step when automatic detection found nothing usable; manual tracing starts at
/// the same time. A note on what to do, not an error (logical order for `wrapped_label`).
fn trace_note() -> String {
    tr_logical!("margin-trace-note")
}

/// The note for a hand trace that starts from `kept` points of a partial detection: how many
/// were kept, and that clicks add more along the finish line. No points kept: `trace_note`.
fn trace_note_for(kept: usize) -> String {
    if kept == 0 {
        trace_note()
    } else {
        tr_logical!("margin-trace-note-kept", count = kept)
    }
}

/// A detected margin that is not plausible but lies around the clicked tooth seeds the hand
/// trace: these points of it, else none. Usable when its centroid is near the click and it is
/// neither a speck nor a loop around several teeth.
fn starting_points(margin: &[DVec3], seed: DVec3) -> Vec<DVec3> {
    if margin.len() < 3 {
        return Vec::new();
    }
    let centroid = margin.iter().sum::<DVec3>() / margin.len() as f64;
    let length = curve_length(margin);
    if centroid.distance(seed) > MAX_SEED_OFFSET_MM || !(4.0..=60.0).contains(&length) {
        return Vec::new();
    }
    control_points(margin, default_control_count(length))
}

impl Edit {
    pub fn label(self, tooth: Fdi) -> String {
        match self {
            Self::Detect => format!("Detect margin {tooth}"),
            Self::Guide => format!("Guide margin {tooth}"),
            Self::Move => "Move margin point".to_owned(),
            Self::Nudge => format!("Shift margin {tooth}"),
            Self::Insert => "Insert margin point".to_owned(),
            Self::Delete => "Delete margin point".to_owned(),
            Self::Clear => format!("Clear margin {tooth}"),
            Self::Manual => format!("Trace margin {tooth}"),
        }
    }
}

/// Shifts every margin control point by `delta_mm` along `axis` (normalized). Returns `None` for
/// fewer than [`MIN_CONTROLS`] points, a zero/non-finite shift, or a degenerate axis.
pub fn nudge_controls(controls: &[DVec3], axis: DVec3, delta_mm: f64) -> Option<Vec<DVec3>> {
    if controls.len() < MIN_CONTROLS || !delta_mm.is_finite() || delta_mm == 0.0 {
        return None;
    }
    if !axis.is_finite() || axis.length_squared() <= 1e-24 {
        return None;
    }
    let offset = axis.normalize() * delta_mm;
    Some(controls.iter().map(|&p| p + offset).collect())
}

/// What the tool asks the step to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Propose a margin around the preparation clicked at `seed` on scene object `object`.
    Propose { object: usize, seed: DVec3 },
    /// Re-run automatic detection through all accumulated guide points (`G1b`).
    ProposeGuides { object: usize, guides: Vec<DVec3> },
    /// Trace the margin through `controls`.
    Trace {
        object: Option<usize>,
        controls: Vec<DVec3>,
        edit: Edit,
    },
    /// Trace the margin through waypoints with per-waypoint magnetic/free snapping (`G1c`).
    TraceMixed {
        object: Option<usize>,
        waypoints: Vec<TraceWaypoint>,
        edit: Edit,
    },
    /// A handle drag ended.
    DragEnd,
}

/// State shared by the tool and the step.
#[derive(Debug, Default)]
pub struct Shared {
    tooth: Option<Fdi>,
    controls: Vec<DVec3>,
    /// Parallel to `controls`: whether each control stays pinned where placed instead of
    /// snapping to the nearest ridge on subsequent edits (drag, insert, delete, nudge).
    control_pinned: Vec<bool>,
    /// Parallel to `controls`: whether the segment arriving at each control follows the ridge
    /// (`false` when Ctrl suspended snapping during a drag).
    control_snap_segment: Vec<bool>,
    curve: Vec<DVec3>,
    hovered: Option<usize>,
    /// Last dragged or clicked control, which Delete removes when none is hovered.
    selected: Option<usize>,
    requests: Vec<Request>,
    mode: Mode,
    /// Seed that produced the current detected margin; enables extra clicks to add guide
    /// points and re-run detection (`G1b`).
    detect_seed: Option<DVec3>,
    /// Extra guide points added after a detection (`G1b`).
    guides: Vec<DVec3>,
    /// Manual mode: whether magnetic ridge snapping is active (`G1c`; Ctrl suspends it).
    magnetic: bool,
    /// Manual mode: the clicked points, in loop order.
    waypoints: Vec<DVec3>,
    /// Manual mode: whether each waypoint and incoming segment snaps to the ridge (`G1c`).
    waypoint_magnetic: Vec<bool>,
    /// Manual mode: the loop traced through the waypoints, not yet stored.
    manual_curve: Vec<DVec3>,
    /// Manual mode: the clicked waypoints in click order, which Undo removes from the end.
    placed: Vec<DVec3>,
    /// Done was asked for; the step stores the trace once the worker is idle.
    finish_requested: bool,
    /// Live pointer position in viewport coordinates, for the 2D section bubble (`G1a`).
    hover_pixel: Option<glam::Vec2>,
    /// Live surface hit under the pointer (hovering or dragging), for the section bubble and
    /// magnetic preview (`G1a`/`G1c`).
    hover_hit: Option<SurfaceHit>,
    /// Whether Ctrl is currently held (suspends magnetic snapping).
    hover_ctrl: bool,
    /// Whether an existing margin handle is currently being dragged along the surface.
    dragging_handle: bool,
    /// Live ridge-snapped target under the cursor in magnetic trace mode (`G1c`), paired with
    /// the surface hit it was computed for so clicks never reuse an outdated snap.
    hover_snap: Option<(SurfaceHit, DVec3)>,
    /// Live preview segment(s) from neighbouring waypoints to the cursor in magnetic trace mode.
    live_preview: Vec<Vec<DVec3>>,
}

impl Shared {
    /// The tooth has a stored margin.
    fn has_margin(&self) -> bool {
        self.curve.len() >= 3
    }

    /// Replaces the edit-mode control points and resets their per-control snap flags.
    fn set_controls(&mut self, controls: Vec<DVec3>) {
        let n = controls.len();
        self.controls = controls;
        self.control_pinned = vec![false; n];
        self.control_snap_segment = vec![true; n];
    }

    /// Replaces the edit-mode control points with the ones stored with an edited margin.
    fn restore_controls(&mut self, stored: &[MarginControl]) {
        self.controls = stored.iter().map(|c| c.point).collect();
        self.control_pinned = stored.iter().map(|c| c.pinned).collect();
        self.control_snap_segment = stored.iter().map(|c| c.snap_segment).collect();
    }

    /// The edit-mode control points as they are stored with the margin.
    fn stored_controls(&mut self) -> Vec<MarginControl> {
        self.sync_control_flags();
        self.controls
            .iter()
            .enumerate()
            .map(|(i, &point)| MarginControl {
                point,
                pinned: self.control_pinned[i],
                snap_segment: self.control_snap_segment[i],
            })
            .collect()
    }

    /// Keeps per-control snap flags aligned with `controls` (e.g. after direct test setup).
    fn sync_control_flags(&mut self) {
        let n = self.controls.len();
        self.control_pinned.resize(n, false);
        self.control_snap_segment.resize(n, true);
    }

    /// Builds mixed-trace waypoints for `controls`, pinning dragged/nudged controls (or all
    /// controls when `all_pinned` is true).
    fn edit_waypoints(&mut self, all_pinned: bool) -> Vec<TraceWaypoint> {
        self.sync_control_flags();
        self.controls
            .iter()
            .enumerate()
            .map(|(i, &point)| TraceWaypoint {
                point,
                snap_point: !all_pinned && !self.control_pinned[i],
                snap_segment: self.control_snap_segment[i],
            })
            .collect()
    }

    /// Starts a manual trace through `waypoints` (with magnetic ridge snapping enabled when
    /// `magnetic` is true).
    fn enter_manual_with(&mut self, waypoints: Vec<DVec3>, magnetic: bool) {
        self.leave_manual(Mode::Manual);
        self.magnetic = magnetic;
        self.waypoint_magnetic = vec![true; waypoints.len()];
        self.waypoints = waypoints;
    }

    /// Sets `mode` and drops the manual trace state.
    fn leave_manual(&mut self, mode: Mode) {
        self.mode = mode;
        self.magnetic = false;
        self.waypoints.clear();
        self.waypoint_magnetic.clear();
        self.manual_curve.clear();
        self.placed.clear();
        self.live_preview.clear();
        self.hover_snap = None;
        self.finish_requested = false;
        self.selected = None;
        self.hovered = None;
    }

    /// Escape in manual mode: drops the trace in progress. False in any other mode.
    fn cancel_manual(&mut self) -> bool {
        let (mode, cancelled) = self.mode.escape(self.has_margin());
        if cancelled {
            self.leave_manual(mode);
        }
        cancelled
    }

    /// Asks for a trace through the waypoints; fewer than three have no loop yet.
    /// Plain manual tracing stays on the ridge-following `Trace` path (matching `--margin-points`);
    /// magnetic mode and traces containing Ctrl-free waypoints use `TraceMixed`.
    fn trace_waypoints(&mut self, object: Option<usize>) {
        if self.waypoints.len() >= 3 {
            let has_free = self.waypoint_magnetic.iter().any(|&m| !m);
            if !self.magnetic && !has_free {
                self.requests.push(Request::Trace {
                    object,
                    controls: self.waypoints.clone(),
                    edit: Edit::Manual,
                });
            } else {
                let waypoints: Vec<TraceWaypoint> = self
                    .waypoints
                    .iter()
                    .enumerate()
                    .map(|(i, &point)| {
                        let snap = self.waypoint_magnetic.get(i).copied().unwrap_or(true);
                        TraceWaypoint {
                            point,
                            snap_point: snap,
                            snap_segment: snap,
                        }
                    })
                    .collect();
                self.requests.push(Request::TraceMixed {
                    object,
                    waypoints,
                    edit: Edit::Manual,
                });
            }
        } else {
            self.manual_curve.clear();
        }
    }

    /// A surface click in manual mode: on the first waypoint of a loop it closes the margin
    /// (stores the trace); on another waypoint it selects it; elsewhere it adds one: appended
    /// up to three, then at the best position along the loop. When magnetic tracing is active
    /// and `ctrl` is not held, the waypoint snaps to the strongest ridge nearby (`G1c`).
    fn click_manual(&mut self, hit: SurfaceHit, ctrl: bool) {
        let live_snap = self.magnetic && !ctrl;
        let placed_pt = if live_snap {
            self.hover_snap
                .filter(|(snap_hit, _)| *snap_hit == hit)
                .map_or(hit.point, |(_, pt)| pt)
        } else {
            hit.point
        };
        if let Some(i) = nearest(&self.waypoints, hit.point, NEAR)
            .or_else(|| nearest(&self.waypoints, placed_pt, NEAR))
        {
            if i == 0 && self.waypoints.len() >= 3 {
                self.finish_requested = true;
            }
            self.selected = Some(i);
            return;
        }
        let i = if self.waypoints.len() < 3 {
            self.waypoints.len()
        } else {
            insertion_index(&self.waypoints, placed_pt)
        };
        self.waypoints.insert(i, placed_pt);
        if self.waypoint_magnetic.len() < self.waypoints.len() - 1 {
            self.waypoint_magnetic
                .resize(self.waypoints.len() - 1, true);
        }
        // Plain manual tracing follows the ridge; magnetic tracing follows the ridge unless
        // Ctrl suspends snapping.
        self.waypoint_magnetic.insert(i, !self.magnetic || !ctrl);
        self.placed.push(placed_pt);
        self.selected = Some(i);
        self.live_preview.clear();
        self.trace_waypoints(Some(hit.object));
    }

    /// Undo in manual mode: removes the waypoint placed last (the last one in the loop when
    /// that one has moved or came from detection). False when there is none to remove.
    fn undo_manual(&mut self) -> bool {
        if self.mode != Mode::Manual || self.waypoints.is_empty() {
            return false;
        }
        let i = loop {
            match self.placed.pop() {
                Some(p) => {
                    if let Some(i) = self.waypoints.iter().position(|w| *w == p) {
                        break i;
                    }
                }
                None => break self.waypoints.len() - 1,
            }
        };
        self.waypoints.remove(i);
        if i < self.waypoint_magnetic.len() {
            self.waypoint_magnetic.remove(i);
        }
        self.live_preview.clear();
        self.hovered = None;
        self.selected = None;
        self.finish_requested = false;
        self.trace_waypoints(None);
        true
    }

    /// Delete in manual mode: the hovered, else the selected, else the last waypoint.
    fn delete_manual(&mut self) {
        let n = self.waypoints.len();
        if n == 0 {
            return;
        }
        let i = self.hovered.or(self.selected).unwrap_or(n - 1).min(n - 1);
        self.waypoints.remove(i);
        if i < self.waypoint_magnetic.len() {
            self.waypoint_magnetic.remove(i);
        }
        self.live_preview.clear();
        self.hovered = None;
        self.selected = None;
        self.trace_waypoints(None);
    }
}

/// Shortest 3D distance from `p` to a closed polyline `curve`, or infinity for fewer than two points.
fn distance_to_closed_curve(curve: &[DVec3], p: DVec3) -> f64 {
    if curve.len() < 2 {
        return f64::INFINITY;
    }
    closest_on_closed_curve(curve, p).distance(p)
}

/// The point of a closed polyline `curve` closest to `p`; `p` itself for fewer than two points.
fn closest_on_closed_curve(curve: &[DVec3], p: DVec3) -> DVec3 {
    if curve.len() < 2 {
        return p;
    }
    let n = curve.len();
    let mut best = (f64::INFINITY, p);
    for i in 0..n {
        let a = curve[i];
        let b = curve[(i + 1) % n];
        let ab = b - a;
        let len2 = ab.length_squared();
        let t = if len2 > 0.0 {
            ((p - a).dot(ab) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let q = a + ab * t;
        let d2 = p.distance_squared(q);
        if d2 < best.0 {
            best = (d2, q);
        }
    }
    best.1
}

/// Index of the point of `points` nearest to `p` within `radius`.
fn nearest(points: &[DVec3], p: DVec3, radius: f64) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .map(|(i, q)| (i, q.distance(p)))
        .filter(|(_, d)| *d <= radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The viewport tool of the Margin step.
pub struct MarginTool {
    shared: Rc<RefCell<Shared>>,
}

impl Tool for MarginTool {
    fn name(&self) -> &'static str {
        MARGIN
    }

    fn uses_ctrl(&self) -> bool {
        true
    }

    fn hover(&mut self, pointer: Option<&Pointer>) {
        let mut s = self.shared.borrow_mut();
        s.hover_pixel = pointer.map(|p| p.pixel);
        s.hover_hit = pointer.and_then(|p| p.hit);
        s.hover_ctrl = pointer.is_some_and(|p| p.ctrl);
        if pointer.is_none() {
            s.hover_snap = None;
            s.live_preview.clear();
        }
        let points = if s.mode == Mode::Manual {
            &s.waypoints
        } else {
            &s.controls
        };
        s.hovered = pointer
            .and_then(|p| p.hit)
            .and_then(|h| nearest(points, h.point, NEAR));
    }

    fn click(&mut self, pointer: &Pointer) {
        let Some(hit) = pointer.hit else { return };
        let mut s = self.shared.borrow_mut();
        if s.tooth.is_none() {
            return;
        }
        if s.mode == Mode::Manual {
            s.click_manual(hit, pointer.ctrl);
        } else if s.controls.is_empty() {
            s.requests.push(Request::Propose {
                object: hit.object,
                seed: hit.point,
            });
        } else if let Some(i) = nearest(&s.controls, hit.point, NEAR) {
            s.selected = Some(i);
        } else {
            let curve_radius = if s.detect_seed.is_some() {
                CURVE_INSERT_NEAR
            } else {
                NEAR
            };
            if distance_to_closed_curve(&s.curve, hit.point) <= curve_radius {
                s.sync_control_flags();
                let i = insertion_index(&s.controls, hit.point);
                let seg_snap = s
                    .control_snap_segment
                    .get(i % s.controls.len())
                    .copied()
                    .unwrap_or(true);
                s.controls.insert(i, hit.point);
                // Snaps to the ridge like the trace around it; only a drag pins it.
                s.control_pinned.insert(i, false);
                s.control_snap_segment.insert(i, seg_snap);
                s.selected = Some(i);
                let waypoints = s.edit_waypoints(false);
                s.requests.push(Request::TraceMixed {
                    object: Some(hit.object),
                    waypoints,
                    edit: Edit::Insert,
                });
            } else if s.detect_seed.is_some() {
                // After a detection, extra clicks on the scan add guide points and re-run
                // detection through all guide points (`G1b`).
                s.guides.push(hit.point);
                let guides = s.guides.clone();
                s.requests.push(Request::ProposeGuides {
                    object: hit.object,
                    guides,
                });
            }
        }
    }

    fn handles(&self) -> Vec<DVec3> {
        let s = self.shared.borrow();
        if s.mode == Mode::Manual {
            s.waypoints.clone()
        } else {
            s.controls.clone()
        }
    }

    fn drag_start(&mut self, handle: usize, pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        s.selected = Some(handle);
        s.dragging_handle = true;
        s.hover_pixel = Some(pointer.pixel);
        s.hover_hit = pointer.hit;
        s.hover_ctrl = pointer.ctrl;
    }

    fn drag(&mut self, handle: usize, pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        s.hover_pixel = Some(pointer.pixel);
        s.hover_hit = pointer.hit;
        s.hover_ctrl = pointer.ctrl;
        let Some(hit) = pointer.hit else { return };
        if s.mode == Mode::Manual {
            let ridge_follow = !s.magnetic || !pointer.ctrl;
            match s.waypoints.get_mut(handle) {
                Some(w) if *w != hit.point => *w = hit.point,
                _ => return,
            }
            if handle < s.waypoint_magnetic.len() {
                s.waypoint_magnetic[handle] = ridge_follow;
            }
            s.live_preview.clear();
            s.trace_waypoints(Some(hit.object));
            return;
        }
        s.sync_control_flags();
        let Some(c) = s.controls.get_mut(handle) else {
            return;
        };
        if *c == hit.point {
            return;
        }
        *c = hit.point;
        s.control_pinned[handle] = true;
        let n = s.controls.len();
        let next = (handle + 1) % n;
        // Keep control points anchored at their surface positions while dragging so ridge
        // capture never fights the cursor; Ctrl also suspends ridge attraction on the two
        // adjacent segments.
        s.control_snap_segment[handle] = !pointer.ctrl;
        s.control_snap_segment[next] = !pointer.ctrl;
        let waypoints = s.edit_waypoints(true);
        s.requests.push(Request::TraceMixed {
            object: Some(hit.object),
            waypoints,
            edit: Edit::Move,
        });
    }

    fn drag_end(&mut self, _handle: usize, _pointer: &Pointer) {
        let mut s = self.shared.borrow_mut();
        s.dragging_handle = false;
        s.requests.push(Request::DragEnd);
    }

    fn cancel(&mut self) -> bool {
        self.shared.borrow_mut().cancel_manual()
    }

    fn confirm(&mut self) {
        let mut s = self.shared.borrow_mut();
        s.finish_requested = s.mode == Mode::Manual;
    }

    fn delete(&mut self) {
        let mut s = self.shared.borrow_mut();
        if s.mode == Mode::Manual {
            s.delete_manual();
            return;
        }
        let n = s.controls.len();
        if n <= MIN_CONTROLS {
            return;
        }
        s.sync_control_flags();
        let i = s.hovered.or(s.selected).unwrap_or(n - 1).min(n - 1);
        s.controls.remove(i);
        s.control_pinned.remove(i);
        s.control_snap_segment.remove(i);
        s.hovered = None;
        s.selected = None;
        let waypoints = s.edit_waypoints(false);
        s.requests.push(Request::TraceMixed {
            object: None,
            waypoints,
            edit: Edit::Delete,
        });
    }

    fn overlays(&self, palette: &Palette) -> Vec<Overlay> {
        let s = self.shared.borrow();
        let accent = rgb(palette.accent);
        let mut out = Vec::new();
        if s.mode == Mode::Manual {
            if s.manual_curve.len() >= 3 {
                out.push(Overlay::Polyline {
                    points: s.manual_curve.iter().map(|p| p.as_vec3()).collect(),
                    closed: true,
                    color: accent,
                    width_px: 2.5,
                });
            }
            for seg in &s.live_preview {
                if seg.len() >= 2 {
                    out.push(Overlay::Polyline {
                        points: seg.iter().map(|p| p.as_vec3()).collect(),
                        closed: false,
                        color: accent,
                        width_px: 2.0,
                    });
                }
            }
            if s.waypoints.len() >= 2 {
                out.push(Overlay::Polyline {
                    points: s.waypoints.iter().map(|p| p.as_vec3()).collect(),
                    closed: false,
                    color: [1.0; 3],
                    width_px: 1.0,
                });
            }
            if !s.waypoints.is_empty() {
                out.push(Overlay::Points {
                    points: s.waypoints.iter().map(|p| p.as_vec3()).collect(),
                    color: accent,
                    radius_px: 5.0,
                    outline: Some([1.0; 3]),
                });
            }
            if let Some((_, snap)) = s.hover_snap {
                out.push(Overlay::Points {
                    points: vec![snap.as_vec3()],
                    color: [1.0; 3],
                    radius_px: 5.5,
                    outline: Some(accent),
                });
            }
            if let Some(p) = s.hovered.or(s.selected).and_then(|i| s.waypoints.get(i)) {
                out.push(Overlay::Points {
                    points: vec![p.as_vec3()],
                    color: [1.0; 3],
                    radius_px: 7.0,
                    outline: Some(accent),
                });
            }
            return out;
        }
        if s.curve.len() >= 2 {
            out.push(Overlay::Polyline {
                points: s.curve.iter().map(|p| p.as_vec3()).collect(),
                closed: true,
                color: accent,
                width_px: 2.5,
            });
        }
        if !s.controls.is_empty() {
            out.push(Overlay::Points {
                points: s.controls.iter().map(|p| p.as_vec3()).collect(),
                color: accent,
                radius_px: 5.0,
                outline: Some([1.0; 3]),
            });
        }
        if !s.guides.is_empty() {
            out.push(Overlay::Points {
                points: s.guides.iter().map(|p| p.as_vec3()).collect(),
                color: [1.0, 0.85, 0.25],
                radius_px: 6.0,
                outline: Some([0.1, 0.1, 0.1]),
            });
        }
        if let Some(p) = s.hovered.or(s.selected).and_then(|i| s.controls.get(i)) {
            out.push(Overlay::Points {
                points: vec![p.as_vec3()],
                color: [1.0; 3],
                radius_px: 7.0,
                outline: Some(accent),
            });
        }
        out
    }
}

/// Sets (or with `None` clears) the margin of `tooth` and records the edit as `label`. Edits in
/// the same open `group` merge into one undo step.
pub fn set_margin(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    margin: Option<Vec<DVec3>>,
    label: &str,
    group: Option<EditGroup>,
) {
    set_edited_margin(design, history, tooth, margin, Vec::new(), label, group);
}

/// [`set_margin`] for a margin edited through `controls`, stored with it so that undo, another
/// tooth or a reload brings back the same handles and pins.
fn set_edited_margin(
    design: &mut Design,
    history: &mut History,
    tooth: Fdi,
    margin: Option<Vec<DVec3>>,
    controls: Vec<MarginControl>,
    label: &str,
    group: Option<EditGroup>,
) {
    let before = design.clone();
    match margin {
        Some(points) => {
            let t = design.teeth.entry(tooth).or_default();
            t.margin = Some(points);
            t.margin_controls = controls;
        }
        None => {
            if let Some(t) = design.teeth.get_mut(&tooth) {
                t.margin = None;
                t.margin_controls.clear();
                if *t == ToothDesign::default() {
                    design.teeth.remove(&tooth);
                }
            }
        }
    }
    history.record(label, before, design, group);
}

/// The tooth after (`forward`) or before `current` in a step's `teeth`; `None` when the step is
/// to be left.
pub fn neighbour_tooth(teeth: &[Fdi], current: Option<Fdi>, forward: bool) -> Option<Fdi> {
    let i = teeth.iter().position(|t| Some(*t) == current)?;
    if forward {
        teeth.get(i + 1).copied()
    } else {
        i.checked_sub(1).map(|j| teeth[j])
    }
}

/// The scan a tooth's preparation is on: the jaw scan of its arch.
pub fn arch_scan(objects: &[SceneObject], tooth: Fdi) -> Option<MeshId> {
    let role = match tooth.arch() {
        Arch::Upper => ScanRole::Upper,
        Arch::Lower => ScanRole::Lower,
    };
    objects
        .iter()
        .find(|o| o.role == role && o.loaded().is_some())
        .map(|o| o.id)
}

/// The loaded scan nearest to `p`, and the point on it.
pub fn nearest_scan(objects: &[SceneObject], p: DVec3) -> Option<(MeshId, DVec3)> {
    objects
        .iter()
        .filter_map(|o| {
            let l = o.loaded()?;
            let c = l.bvh.closest_point(&l.mesh, p)?;
            Some((o.id, c.point, c.distance))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(id, point, _)| (id, point))
}

enum Slot {
    Building,
    /// The tracer and the scan's own occlusal direction, when one can be found.
    Ready(Arc<MarginTracer>, Option<DVec3>),
    Failed(String),
}

#[derive(Clone, Debug)]
enum JobKind {
    /// `axis` is the jaw frame's occlusal direction, once the jaw is oriented.
    Propose {
        seed: DVec3,
        axis: Option<DVec3>,
    },
    /// Automatic detection constrained to pass through every guide point (`G1b`).
    ProposeGuides {
        seed: DVec3,
        guides: Vec<DVec3>,
        axis: Option<DVec3>,
    },
    Trace(Vec<DVec3>),
    /// Mixed magnetic / free waypoint trace (`G1c`).
    TraceMixed(Vec<TraceWaypoint>),
}

#[derive(Clone, Debug)]
struct Job {
    tooth: Fdi,
    scan: MeshId,
    kind: JobKind,
    edit: Edit,
    group: Option<EditGroup>,
    /// The handles this edit traces through, stored with its margin. Empty for a detection or
    /// a hand trace.
    controls: Vec<MarginControl>,
}

enum Message {
    Tracer(MeshId, Result<(MarginTracer, Option<DVec3>), String>),
    /// The traced margin and the detection pass that found it (`MarginTracer::propose_pass`;
    /// 0 for a trace).
    Job(Job, Result<(Margin, usize), String>),
}

/// What the step needs from the app for one frame.
pub struct StepFrame<'a> {
    pub design: &'a mut Design,
    pub history: &'a mut History,
    pub objects: &'a [SceneObject],
    /// Tooth being worked on.
    pub tooth: Option<Fdi>,
    /// The jaw frame's occlusal direction, once the jaw is oriented.
    pub axis: Option<DVec3>,
}

/// Cache key for the live magnetic hover preview (`G1c`).
type PreviewKey = (MeshId, [u64; 3], bool, usize);
/// Cache key for the 2D section bubble (`G1a`).
type SectionKey = (MeshId, [u64; 3], usize, bool, bool);

/// A margin curve produced by guided re-detection paired with the guide points that produced it.
struct GuidedCurve {
    curve: Vec<DVec3>,
    guides: Vec<DVec3>,
}

/// The app side of the Margin step: tracers, worker jobs and undoable edits.
pub struct MarginStep {
    shared: Rc<RefCell<Shared>>,
    tracers: HashMap<MeshId, Slot>,
    waiting: VecDeque<Job>,
    running: bool,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    /// The stored curve and handles (and their tooth) the controls were derived from or last
    /// written.
    synced: (Option<Fdi>, Option<Vec<DVec3>>, Vec<MarginControl>),
    /// Scan the current tooth's margin was last traced on.
    scan: Option<MeshId>,
    seeds: HashMap<Fdi, (MeshId, DVec3)>,
    /// Margins stored by a fallback detection pass, per tooth: the card asks to check the
    /// stored curve while it is still this one (no edit, hand trace or first-pass detection).
    fallback: HashMap<Fdi, Vec<DVec3>>,
    /// Curves produced by guided re-detection, paired with the guide points that produced them,
    /// so undo/redo keeps `Shared::guides` aligned with the stored margin (`G1b`).
    guided_curves: HashMap<Fdi, Vec<GuidedCurve>>,
    /// Teeth whose detection failed and that wait for a hand trace, with the starting
    /// waypoints kept from the failed detection (empty when it had nothing usable).
    needs_trace: HashMap<Fdi, Vec<DVec3>>,
    /// What to do next, shown in the step (not an error).
    note: Option<String>,
    /// Teeth with a `--margin-points` trace on its way, stored as soon as it is traced.
    scripted: std::collections::HashSet<Fdi>,
    next_group: u64,
    /// The open drag's group, and whether the drag has ended.
    drag: Option<(EditGroup, bool)>,
    error: Option<String>,
    repaint: Option<egui::Context>,
    /// Last live hover preview key so stationary frames skip re-tracing.
    preview_key: Option<PreviewKey>,
    /// Cached 2D section profile for the pointer bubble (`G1a`).
    section_cache: Option<(SectionKey, Option<MarginSection>)>,
}

impl MarginStep {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        let (tx, rx) = channel();
        Self {
            shared: Rc::default(),
            tracers: HashMap::new(),
            waiting: VecDeque::new(),
            running: false,
            tx,
            rx,
            synced: (None, None, Vec::new()),
            scan: None,
            seeds: HashMap::new(),
            fallback: HashMap::new(),
            guided_curves: HashMap::new(),
            needs_trace: HashMap::new(),
            note: None,
            scripted: Default::default(),
            next_group: 1,
            drag: None,
            error: None,
            repaint,
            preview_key: None,
            section_cache: None,
        }
    }

    /// Forgets the open case's tracers, jobs and seeds.
    pub fn reset(&mut self) {
        *self = Self::new(self.repaint.take());
    }

    /// A tool for the viewport that shares this step's state.
    pub fn tool(&self) -> Box<dyn Tool> {
        Box::new(MarginTool {
            shared: self.shared.clone(),
        })
    }

    /// A tracer is being built or a job is waiting or running.
    pub fn busy(&self) -> bool {
        self.running
            || !self.waiting.is_empty()
            || self.tracers.values().any(|s| matches!(s, Slot::Building))
    }

    /// What the step panel shows for `tooth`.
    pub fn card(&self, tooth: Fdi) -> MarginCard {
        let s = self.shared.borrow();
        let building = self.tracers.values().any(|s| matches!(s, Slot::Building));
        let fallback = s.tooth == Some(tooth)
            && s.mode != Mode::Manual
            && self.fallback.get(&tooth) == Some(&s.curve);
        MarginCard {
            tooth,
            length_mm: (s.tooth == Some(tooth))
                .then(|| match s.mode {
                    Mode::Manual => &s.manual_curve,
                    _ => &s.curve,
                })
                .filter(|c| c.len() >= 3)
                .map(|c| curve_length(c)),
            waypoints: (s.mode == Mode::Manual).then_some(s.waypoints.len()),
            can_finish: s.mode == Mode::Manual
                && s.manual_curve.len() >= 3
                && !self.busy()
                && s.waypoints.len() >= 3,
            busy: if building {
                Some(tr!("margin-busy-preparing"))
            } else if self.busy() {
                Some(tr!("margin-busy-tracing"))
            } else {
                None
            },
            error: self
                .error
                .clone()
                .or_else(|| fallback.then(|| tr_logical!("margin-fallback-note"))),
            can_detect_again: s.mode == Mode::Manual || self.seeds.contains_key(&tooth),
            note: (s.mode == Mode::Manual && s.tooth == Some(tooth))
                .then(|| self.note.clone())
                .flatten(),
            can_undo_point: s.mode == Mode::Manual && !s.waypoints.is_empty(),
            magnetic: s.mode == Mode::Manual && s.magnetic,
            guides: if s.tooth == Some(tooth) && s.mode != Mode::Manual {
                s.guides.len()
            } else {
                0
            },
            can_guide: s.tooth == Some(tooth) && s.mode == Mode::Edit && s.detect_seed.is_some(),
        }
    }

    /// Teeth whose margin detection failed and that still wait for a hand trace, in order.
    pub fn needs_trace(&self) -> Vec<Fdi> {
        let mut teeth: Vec<Fdi> = self.needs_trace.keys().copied().collect();
        teeth.sort();
        teeth
    }

    /// Undo while tracing by hand: removes the last waypoint. False outside manual tracing or
    /// without waypoints, when Undo goes to the case history instead.
    pub fn undo_point(&mut self) -> bool {
        self.preview_key = None;
        self.shared.borrow_mut().undo_manual()
    }

    /// Starts tracing the margin by hand (the "Trace by hand" button).
    pub fn trace_by_hand(&mut self) {
        self.waiting.retain(|j| j.edit != Edit::Manual);
        self.preview_key = None;
        self.shared
            .borrow_mut()
            .enter_manual_with(Vec::new(), false);
        self.error = None;
    }

    /// Starts magnetic tracing, where each segment snaps to the strongest curvature ridge nearby
    /// and holding Ctrl suspends snapping (`G1c`).
    pub fn magnetic_trace(&mut self) {
        self.waiting.retain(|j| j.edit != Edit::Manual);
        self.preview_key = None;
        self.shared.borrow_mut().enter_manual_with(Vec::new(), true);
        self.error = None;
        self.note = None;
    }

    /// Toggles magnetic ridge snapping during manual tracing (`G1c`).
    pub fn set_magnetic(&mut self, on: bool) {
        self.preview_key = None;
        let mut s = self.shared.borrow_mut();
        s.magnetic = on;
        if !on {
            s.hover_snap = None;
            s.live_preview.clear();
        }
    }

    /// Starts a manual trace of `tooth` through `points` on `scan` (the `--margin-points` flag).
    pub fn trace_points(&mut self, tooth: Fdi, scan: MeshId, points: Vec<DVec3>) {
        self.trace_by_hand();
        {
            let mut s = self.shared.borrow_mut();
            s.tooth = Some(tooth);
            s.waypoints = points.clone();
        }
        // A scripted trace has nobody to close it, and the run may leave the Margin step before
        // it is traced: it is stored as soon as it is.
        self.scripted.insert(tooth);
        self.synced.0 = Some(tooth);
        self.push(Job {
            tooth,
            scan,
            kind: JobKind::Trace(points),
            edit: Edit::Manual,
            group: None,
            controls: Vec::new(),
        });
    }

    /// Done: the manual trace is stored once the worker has traced the latest waypoints.
    pub fn finish_trace(&mut self) {
        let mut s = self.shared.borrow_mut();
        s.finish_requested = s.mode == Mode::Manual;
    }

    /// Cancel: the manual trace in progress is dropped.
    pub fn cancel_trace(&mut self) {
        self.waiting.retain(|j| j.edit != Edit::Manual);
        self.shared.borrow_mut().cancel_manual();
    }

    /// Stores the finished manual trace as one undoable edit and returns to edit mode.
    fn commit_manual(&mut self, design: &mut Design, history: &mut History) {
        if !self.shared.borrow().finish_requested {
            return;
        }
        if self.running || self.waiting.iter().any(|j| j.edit == Edit::Manual) {
            return;
        }
        let mut s = self.shared.borrow_mut();
        s.finish_requested = false;
        let (Some(tooth), true) = (s.tooth, s.mode == Mode::Manual && s.manual_curve.len() >= 3)
        else {
            return;
        };
        let curve = std::mem::take(&mut s.manual_curve);
        let label = Edit::Manual.label(tooth);
        set_margin(design, history, tooth, Some(curve.clone()), &label, None);
        self.needs_trace.remove(&tooth);
        self.note = None;
        let mode = s.mode.done();
        s.leave_manual(mode);
        s.detect_seed = None;
        s.guides.clear();
        s.set_controls(control_points(
            &curve,
            default_control_count(curve_length(&curve)),
        ));
        s.curve = curve.clone();
        self.synced = (Some(tooth), Some(curve), Vec::new());
    }

    /// Proposes a margin for `tooth` from `seed` on `scan`.
    /// `axis` is the jaw frame's occlusal direction; without one the proposal uses the scan's.
    pub fn propose(&mut self, tooth: Fdi, scan: MeshId, seed: DVec3, axis: Option<DVec3>) {
        self.seeds.insert(tooth, (scan, seed));
        self.error = None;
        self.note = None;
        self.waiting.retain(|j| j.edit != Edit::Manual);
        {
            let mut s = self.shared.borrow_mut();
            s.leave_manual(Mode::Auto);
            s.guides.clear();
        }
        self.push(Job {
            tooth,
            scan,
            kind: JobKind::Propose { seed, axis },
            edit: Edit::Detect,
            group: None,
            controls: Vec::new(),
        });
    }

    /// Re-runs automatic margin detection for `tooth` constrained through `guides` (`G1b`).
    pub fn propose_guides(
        &mut self,
        tooth: Fdi,
        scan: MeshId,
        guides: Vec<DVec3>,
        axis: Option<DVec3>,
    ) {
        let seed = self
            .seeds
            .get(&tooth)
            .map(|&(_, s)| s)
            .or_else(|| self.shared.borrow().detect_seed);
        let Some(seed) = seed else {
            return;
        };
        self.error = None;
        self.note = None;
        self.push(Job {
            tooth,
            scan,
            kind: JobKind::ProposeGuides { seed, guides, axis },
            edit: Edit::Guide,
            group: None,
            controls: Vec::new(),
        });
    }

    /// Proposes again from the last seed of `tooth` (clearing any extra guide points).
    pub fn detect_again(&mut self, tooth: Fdi, axis: Option<DVec3>) {
        self.waiting.retain(|j| j.edit != Edit::Manual);
        {
            let mut s = self.shared.borrow_mut();
            s.leave_manual(Mode::Auto);
            s.guides.clear();
        }
        self.error = None;
        if let Some(&(scan, seed)) = self.seeds.get(&tooth) {
            self.propose(tooth, scan, seed, axis);
        }
    }

    /// Shifts the current tooth's margin control points along `axis` by `delta_mm` and re-traces
    /// the margin onto the scan surface (`G1e`). Returns `true` when a re-trace was queued.
    pub fn nudge(
        &mut self,
        tooth: Fdi,
        delta_mm: f64,
        axis: Option<DVec3>,
        objects: &[SceneObject],
    ) -> bool {
        let Some(scan) = self.scan.or_else(|| arch_scan(objects, tooth)) else {
            return false;
        };
        let dir = axis
            .filter(|a| a.is_finite() && a.length_squared() > 1e-24)
            .or_else(|| match self.tracers.get(&scan) {
                Some(Slot::Ready(_, Some(o))) => Some(*o),
                _ => None,
            })
            .unwrap_or(DVec3::Z);
        let (waypoints, controls) = {
            let mut s = self.shared.borrow_mut();
            if s.mode != Mode::Edit || s.tooth != Some(tooth) {
                return false;
            }
            let Some(next) = nudge_controls(&s.controls, dir, delta_mm) else {
                return false;
            };
            s.controls = next;
            s.sync_control_flags();
            s.control_pinned.fill(true);
            (s.edit_waypoints(true), s.stored_controls())
        };
        self.error = None;
        self.push(Job {
            tooth,
            scan,
            kind: JobKind::TraceMixed(waypoints),
            edit: Edit::Nudge,
            group: None,
            controls,
        });
        true
    }

    /// Clears the margin of `tooth`.
    pub fn clear(&mut self, design: &mut Design, history: &mut History, tooth: Fdi) {
        self.waiting.retain(|j| j.tooth != tooth);
        set_margin(
            design,
            history,
            tooth,
            None,
            &Edit::Clear.label(tooth),
            None,
        );
        {
            let mut s = self.shared.borrow_mut();
            if s.tooth == Some(tooth) {
                s.detect_seed = None;
                s.guides.clear();
            }
        }
        self.error = None;
    }

    /// Latest wins: a new job replaces a waiting one for the same tooth.
    fn push(&mut self, job: Job) {
        self.waiting.retain(|j| j.tooth != job.tooth);
        self.waiting.push_back(job);
    }

    /// Returns the guide points that produced `curve` for `tooth`, if any.
    fn guides_for(&self, tooth: Fdi, curve: &[DVec3]) -> Option<Vec<DVec3>> {
        self.guided_curves
            .get(&tooth)?
            .iter()
            .rev()
            .find(|g| g.curve == curve)
            .map(|g| g.guides.clone())
    }

    /// Re-derives the controls when the stored margin of the current tooth is not the one they
    /// came from (undo, redo, case load, another tooth): the handles stored with an edited
    /// margin, else evenly spaced ones. Returns true when it did.
    fn sync(&mut self, design: &Design, tooth: Option<Fdi>) -> bool {
        let saved = tooth.and_then(|t| design.teeth.get(&t));
        let stored = saved.and_then(|t| t.margin.clone());
        let handles = saved.map(|t| t.margin_controls.clone()).unwrap_or_default();
        if self.synced.0 == tooth && self.synced.1 == stored && self.synced.2 == handles {
            return false;
        }
        let mut s = self.shared.borrow_mut();
        if self.synced.0 != tooth {
            self.error = None;
            self.note = None;
            self.scan = None;
            self.preview_key = None;
            self.section_cache = None;
            s.detect_seed = None;
            s.guides.clear();
            s.leave_manual(Mode::settled(stored.is_some()));
            // A tooth waiting for its hand trace opens straight in tracing mode.
            if let Some(start) = tooth
                .filter(|_| stored.is_none())
                .and_then(|t| self.needs_trace.get(&t))
            {
                s.enter_manual_with(start.clone(), true);
                s.trace_waypoints(None);
                self.note = Some(trace_note_for(start.len()));
            }
        } else if s.mode != Mode::Manual {
            s.mode = Mode::settled(stored.is_some());
            if stored.is_none() {
                s.detect_seed = None;
                s.guides.clear();
            } else if s.detect_seed.is_some() {
                s.guides = stored
                    .as_ref()
                    .and_then(|c| tooth.and_then(|t| self.guides_for(t, c)))
                    .unwrap_or_default();
            } else {
                s.guides.clear();
            }
        }
        s.tooth = tooth;
        s.curve = stored.clone().unwrap_or_default();
        if s.has_margin() && handles.len() >= MIN_CONTROLS {
            s.restore_controls(&handles);
        } else {
            let controls = control_points(&s.curve, default_control_count(curve_length(&s.curve)));
            s.set_controls(controls);
        }
        s.hovered = None;
        s.selected = None;
        self.synced = (tooth, stored, handles);
        true
    }

    /// Runs one frame: re-derives the controls, takes the tool's requests, starts and finishes
    /// worker jobs.
    pub fn update(&mut self, f: StepFrame<'_>) {
        self.sync(f.design, f.tooth);
        let requests = std::mem::take(&mut self.shared.borrow_mut().requests);
        for request in requests {
            let Some(tooth) = f.tooth else { continue };
            let object_id = |o: Option<usize>| o.and_then(|i| f.objects.get(i)).map(|o| o.id);
            match request {
                Request::Propose { object, seed } => {
                    if let Some(scan) = object_id(Some(object)) {
                        self.propose(tooth, scan, seed, f.axis);
                    }
                }
                Request::ProposeGuides { object, guides } => {
                    if let Some(scan) = object_id(Some(object))
                        .or(self.scan)
                        .or_else(|| arch_scan(f.objects, tooth))
                    {
                        self.propose_guides(tooth, scan, guides, f.axis);
                    }
                }
                Request::Trace {
                    object,
                    controls,
                    edit,
                } => {
                    let Some(scan) = object_id(object)
                        .or(self.scan)
                        .or_else(|| arch_scan(f.objects, tooth))
                    else {
                        continue;
                    };
                    let group = (edit == Edit::Move).then(|| match self.drag {
                        Some((g, false)) => g,
                        _ => {
                            let g = EditGroup(self.next_group);
                            self.next_group += 1;
                            self.drag = Some((g, false));
                            g
                        }
                    });
                    self.push(Job {
                        tooth,
                        scan,
                        kind: JobKind::Trace(controls),
                        edit,
                        group,
                        controls: Vec::new(),
                    });
                }
                Request::TraceMixed {
                    object,
                    waypoints,
                    edit,
                } => {
                    let Some(scan) = object_id(object)
                        .or(self.scan)
                        .or_else(|| arch_scan(f.objects, tooth))
                    else {
                        continue;
                    };
                    let group = (edit == Edit::Move).then(|| match self.drag {
                        Some((g, false)) => g,
                        _ => {
                            let g = EditGroup(self.next_group);
                            self.next_group += 1;
                            self.drag = Some((g, false));
                            g
                        }
                    });
                    let controls = self.shared.borrow_mut().stored_controls();
                    self.push(Job {
                        tooth,
                        scan,
                        kind: JobKind::TraceMixed(waypoints),
                        edit,
                        group,
                        controls,
                    });
                }
                Request::DragEnd => {
                    if let Some((_, ended)) = &mut self.drag {
                        *ended = true;
                    }
                }
            }
        }
        if let Some(scan) = f.tooth.and_then(|t| arch_scan(f.objects, t)) {
            self.ensure_tracer(scan, f.objects);
        }
        while let Ok(message) = self.rx.try_recv() {
            match message {
                Message::Tracer(scan, result) => {
                    let slot = match result {
                        Ok((t, occlusal)) => Slot::Ready(Arc::new(t), occlusal),
                        Err(e) => Slot::Failed(e),
                    };
                    self.tracers.insert(scan, slot);
                    self.preview_key = None;
                    self.section_cache = None;
                }
                Message::Job(job, result) => {
                    self.running = false;
                    self.record(job, result, f.design, f.history);
                }
            }
        }
        self.update_hover_preview(f.objects);
        self.start_next(f.objects);
        self.commit_manual(f.design, f.history);
        self.close_drag(f.history);
    }

    /// Updates the live magnetic snap point and preview segment under the cursor (`G1c`).
    fn update_hover_preview(&mut self, objects: &[SceneObject]) {
        let (mode, magnetic, hit, ctrl, waypoints) = {
            let s = self.shared.borrow();
            (
                s.mode,
                s.magnetic,
                s.hover_hit,
                s.hover_ctrl,
                s.waypoints.clone(),
            )
        };
        if mode != Mode::Manual {
            return;
        }
        let Some(hit) = hit else {
            let mut s = self.shared.borrow_mut();
            s.hover_snap = None;
            s.live_preview.clear();
            self.preview_key = None;
            return;
        };
        let Some(scan) = objects.get(hit.object).map(|o| o.id) else {
            let mut s = self.shared.borrow_mut();
            s.hover_snap = None;
            s.live_preview.clear();
            self.preview_key = None;
            return;
        };
        let snap_active = magnetic && !ctrl;
        let key: PreviewKey = (
            scan,
            [
                hit.point.x.to_bits(),
                hit.point.y.to_bits(),
                hit.point.z.to_bits(),
            ],
            snap_active,
            waypoints.len(),
        );
        if self.preview_key == Some(key) {
            return;
        }
        let Some(Slot::Ready(tracer, _)) = self.tracers.get(&scan) else {
            let mut s = self.shared.borrow_mut();
            s.hover_snap = None;
            s.live_preview.clear();
            self.preview_key = None;
            return;
        };
        self.preview_key = Some(key);
        let snapped = if snap_active {
            tracer.snap_to_ridge(hit.point, RIDGE_SNAP_RADIUS_MM).ok()
        } else {
            None
        };
        let target = snapped.unwrap_or(hit.point);
        let mut preview = Vec::new();
        if !waypoints.is_empty() {
            let anchors: Vec<DVec3> = if waypoints.len() < 3 {
                vec![*waypoints.last().unwrap()]
            } else {
                let idx = insertion_index(&waypoints, target);
                let prev = waypoints[(idx + waypoints.len() - 1) % waypoints.len()];
                let next = waypoints[idx % waypoints.len()];
                vec![prev, next]
            };
            for anchor in anchors {
                if anchor.distance(target) <= PREVIEW_MAX_CHORD_MM {
                    if let Ok(seg) = tracer.trace_segment(anchor, target, snap_active) {
                        preview.push(seg);
                    }
                } else {
                    preview.push(vec![anchor, target]);
                }
            }
        }
        let mut s = self.shared.borrow_mut();
        s.hover_snap = snapped.map(|pt| (hit, pt));
        s.live_preview = preview;
    }

    /// Paints the small 2D cross-section bubble near the pointer showing the scan profile across
    /// the margin under the cursor, with the current margin point marked (`G1a`).
    pub fn paint_section_bubble(
        &mut self,
        ui: &egui::Ui,
        viewport: egui::Rect,
        objects: &[SceneObject],
        axis: Option<DVec3>,
    ) {
        let (pixel, hit, mode, magnetic, ctrl, dragging, curve) = {
            let s = self.shared.borrow();
            if s.tooth.is_none() {
                return;
            }
            let curve = if s.mode == Mode::Manual {
                s.manual_curve.clone()
            } else {
                s.curve.clone()
            };
            (
                s.hover_pixel,
                s.hover_hit,
                s.mode,
                s.magnetic,
                s.hover_ctrl,
                s.dragging_handle,
                curve,
            )
        };
        let (Some(pixel), Some(hit)) = (pixel, hit) else {
            return;
        };
        let Some(obj) = objects.get(hit.object) else {
            return;
        };
        let Some(loaded) = obj.loaded() else {
            return;
        };
        let scan = obj.id;
        let show_snap = mode == Mode::Manual && magnetic && !ctrl;
        let key: SectionKey = (
            scan,
            [
                hit.point.x.to_bits(),
                hit.point.y.to_bits(),
                hit.point.z.to_bits(),
            ],
            curve.len(),
            show_snap,
            dragging,
        );
        let section = if let Some((k, cached)) = &self.section_cache
            && *k == key
        {
            cached.clone()
        } else {
            let up = axis
                .filter(|a| a.is_finite() && a.length_squared() > 1e-24)
                .or_else(|| match self.tracers.get(&scan) {
                    Some(Slot::Ready(_, Some(o))) => Some(*o),
                    _ => None,
                })
                .unwrap_or(DVec3::Z);
            let mut computed = match self.tracers.get(&scan) {
                Some(Slot::Ready(tracer, _)) => {
                    tracer.section_at(hit.point, up, &curve, SECTION_HALF_EXTENT_MM, show_snap)
                }
                _ => margin_section(
                    &loaded.mesh,
                    &loaded.bvh,
                    hit.point,
                    up,
                    &curve,
                    SECTION_HALF_EXTENT_MM,
                ),
            };
            if dragging && let Some(sec) = &mut computed {
                sec.margin_point = Some(DVec2::ZERO);
            }
            self.section_cache = Some((key, computed.clone()));
            computed
        };
        let Some(section) = section else {
            return;
        };
        if section.segments.is_empty() {
            return;
        }
        paint_bubble(
            ui,
            viewport,
            egui::pos2(pixel.x, pixel.y),
            &section,
            mode == Mode::Manual && magnetic,
            ctrl,
        );
    }

    /// Finishes a job (`finish`) and remembers whether a stored detection came from a fallback
    /// pass.
    fn record(
        &mut self,
        job: Job,
        result: Result<(Margin, usize), String>,
        design: &mut Design,
        history: &mut History,
    ) {
        let tooth = job.tooth;
        let proposed = match (&job.kind, &result) {
            (JobKind::Propose { .. } | JobKind::ProposeGuides { .. }, Ok((m, pass))) => {
                Some((m.points.clone(), *pass > 0))
            }
            _ => None,
        };
        self.finish(job, result.map(|(m, _)| m), design, history);
        if let Some((points, fallback)) = proposed {
            let stored = design.teeth.get(&tooth).and_then(|t| t.margin.as_ref());
            if stored == Some(&points) {
                if fallback {
                    self.fallback.insert(tooth, points);
                } else {
                    self.fallback.remove(&tooth);
                }
            }
        }
    }

    fn finish(
        &mut self,
        job: Job,
        result: Result<Margin, String>,
        design: &mut Design,
        history: &mut History,
    ) {
        if job.edit == Edit::Manual && self.scripted.remove(&job.tooth) {
            match result {
                Ok(m) if m.points.len() >= 3 => {
                    let label = Edit::Manual.label(job.tooth);
                    set_margin(design, history, job.tooth, Some(m.points), &label, None);
                    self.needs_trace.remove(&job.tooth);
                    let mut s = self.shared.borrow_mut();
                    if s.tooth == Some(job.tooth) {
                        s.leave_manual(Mode::Edit);
                    }
                }
                Ok(_) => self.error = Some(tr_logical!("error-no-margin-there")),
                Err(e) => self.error = Some(e),
            }
            return;
        }
        if job.edit == Edit::Manual {
            // A preview of the hand-traced loop; Done stores it.
            let mut s = self.shared.borrow_mut();
            if s.mode != Mode::Manual || s.waypoints.len() < 3 || s.tooth != Some(job.tooth) {
                return;
            }
            match result {
                Ok(m) if m.points.len() >= 3 => {
                    s.manual_curve = m.points;
                    self.scan = Some(job.scan);
                    self.section_cache = None;
                    self.error = None;
                }
                Ok(_) => {
                    s.manual_curve.clear();
                    self.error = Some(tr_logical!("error-no-margin-there"));
                }
                Err(e) => {
                    s.manual_curve.clear();
                    self.error = Some(e);
                }
            }
            return;
        }
        if let JobKind::Propose { seed, .. } = job.kind {
            // A failed or implausible detection hands over to tracing by hand.
            let found = result.as_ref().is_ok_and(|m| plausible(&m.points, seed));
            if !found {
                let start = match &result {
                    Ok(m) => starting_points(&m.points, seed),
                    Err(_) => Vec::new(),
                };
                // Tracing by hand is the way on: a note, not an error, unless the scan itself
                // can't be traced.
                match result {
                    Err(e) if e != trace_note() => {
                        self.error = Some(e);
                        self.note = None;
                    }
                    _ => {
                        self.error = None;
                        self.note = Some(trace_note_for(start.len()));
                    }
                }
                self.needs_trace.insert(job.tooth, start.clone());
                if self.synced.0 == Some(job.tooth) {
                    self.scan = Some(job.scan);
                    let mut s = self.shared.borrow_mut();
                    s.enter_manual_with(start, true);
                    s.trace_waypoints(None);
                }
                return;
            }
        }
        if let JobKind::ProposeGuides { seed, guides, .. } = &job.kind {
            let found = result.as_ref().is_ok_and(|m| plausible(&m.points, *seed));
            if !found {
                // Keep the existing margin intact and roll back to the guide prefix before the
                // failing guide, dropping any queued guide jobs built on top of it.
                let msg = match result {
                    Err(e) => e,
                    Ok(_) => user_message(&job.kind, &DesignError::InvalidMargin),
                };
                self.error = Some(msg);
                let mut s = self.shared.borrow_mut();
                if s.tooth == Some(job.tooth) && s.guides.starts_with(guides) {
                    s.guides.truncate(guides.len().saturating_sub(1));
                }
                self.waiting.retain(|j| {
                    !(j.tooth == job.tooth
                        && matches!(
                            &j.kind,
                            JobKind::ProposeGuides { guides: q, .. } if q.starts_with(guides)
                        ))
                });
                return;
            }
        }
        let margin = match result {
            Ok(m) if m.points.len() >= 3 => m.points,
            Ok(_) => {
                self.error = Some(tr_logical!("error-no-margin-there"));
                return;
            }
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        self.error = None;
        self.note = None;
        self.needs_trace.remove(&job.tooth);
        self.section_cache = None;
        match &job.kind {
            JobKind::Propose { .. } => {
                if let Some(entries) = self.guided_curves.get_mut(&job.tooth) {
                    entries.retain(|g| g.curve != margin);
                }
            }
            JobKind::ProposeGuides { guides, .. } => {
                self.guided_curves
                    .entry(job.tooth)
                    .or_default()
                    .push(GuidedCurve {
                        curve: margin.clone(),
                        guides: guides.clone(),
                    });
            }
            JobKind::Trace(_) | JobKind::TraceMixed(_) => {}
        }
        // A handle the trace snapped to the ridge moves onto the margin with it: left where it
        // was clicked, the next drag or nudge would trace through that point.
        let mut controls = job.controls;
        for c in controls.iter_mut().filter(|c| !c.pinned) {
            c.point = closest_on_closed_curve(&margin, c.point);
        }
        let label = job.edit.label(job.tooth);
        set_edited_margin(
            design,
            history,
            job.tooth,
            Some(margin.clone()),
            controls.clone(),
            &label,
            job.group,
        );
        if self.synced.0 == Some(job.tooth) {
            self.scan = Some(job.scan);
            let mut s = self.shared.borrow_mut();
            s.curve = margin.clone();
            s.mode = Mode::Edit;
            match &job.kind {
                JobKind::Propose { seed, .. } => {
                    s.detect_seed = Some(*seed);
                    s.guides.clear();
                    s.set_controls(control_points(
                        &margin,
                        default_control_count(curve_length(&margin)),
                    ));
                    s.selected = None;
                    s.hovered = None;
                }
                JobKind::ProposeGuides { seed, guides, .. } => {
                    s.detect_seed = Some(*seed);
                    s.guides = guides.clone();
                    s.set_controls(control_points(
                        &margin,
                        default_control_count(curve_length(&margin)),
                    ));
                    s.selected = None;
                    s.hovered = None;
                }
                JobKind::Trace(_) | JobKind::TraceMixed(_) => {
                    s.guides.clear();
                    s.sync_control_flags();
                    for i in 0..s.controls.len() {
                        if !s.control_pinned[i] {
                            s.controls[i] = closest_on_closed_curve(&margin, s.controls[i]);
                        }
                    }
                }
            }
            self.synced.1 = Some(margin);
            self.synced.2 = controls;
        }
    }

    /// Closes the drag's undo group once it has ended and its last trace has been recorded.
    fn close_drag(&mut self, history: &mut History) {
        if let Some((group, true)) = self.drag {
            let pending = self.running || self.waiting.iter().any(|j| j.group == Some(group));
            if !pending {
                history.end_group();
                self.drag = None;
            }
        }
    }

    /// The tracer of `scan`, building it on a worker when there is none: `Ok(None)` while it is
    /// being built.
    pub fn tracer(
        &mut self,
        scan: MeshId,
        objects: &[SceneObject],
    ) -> Result<Option<Arc<MarginTracer>>, String> {
        self.ensure_tracer(scan, objects);
        match self.tracers.get(&scan) {
            Some(Slot::Ready(t, _)) => Ok(Some(t.clone())),
            Some(Slot::Failed(e)) => Err(e.clone()),
            Some(Slot::Building) => Ok(None),
            None => Err(tr_logical!("error-scan-unloaded")),
        }
    }

    fn ensure_tracer(&mut self, scan: MeshId, objects: &[SceneObject]) {
        if self.tracers.contains_key(&scan) {
            return;
        }
        let Some(mesh) = objects
            .iter()
            .find(|o| o.id == scan)
            .and_then(|o| o.loaded())
            .map(|l| Arc::new(l.mesh.clone()))
        else {
            return;
        };
        self.tracers.insert(scan, Slot::Building);
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let work = move || {
            // The scan's occlusal direction is computed once per scan, with its tracer.
            let occlusal = dentcraft_design::occlusal_direction(&mesh).ok();
            MarginTracer::new(mesh).map(|t| (t, occlusal)).map_err(|e| {
                eprintln!("dentcraft: margin tracer: {e}");
                tr_logical!("margin-err-unusable")
            })
        };
        crate::crash::spawn_worker("margin tracer", work, move |result| {
            let _ = tx.send(Message::Tracer(scan, result.and_then(|r| r)));
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }

    fn start_next(&mut self, objects: &[SceneObject]) {
        if self.running {
            return;
        }
        let Some(job) = self.waiting.front() else {
            return;
        };
        let scan = job.scan;
        self.ensure_tracer(scan, objects);
        let (tracer, occlusal) = match self.tracers.get(&scan) {
            Some(Slot::Ready(t, occlusal)) => (t.clone(), *occlusal),
            Some(Slot::Building) => return,
            Some(Slot::Failed(e)) => {
                self.error = Some(e.clone());
                self.waiting.pop_front();
                return;
            }
            None => {
                self.error = Some(tr_logical!("error-scan-unloaded"));
                self.waiting.pop_front();
                return;
            }
        };
        let Some(job) = self.waiting.pop_front() else {
            return;
        };
        self.running = true;
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let sent = job.clone();
        let work = move || {
            let traced = match &job.kind {
                JobKind::Propose { seed, axis } => {
                    match proposal_axis(tracer.mesh(), *axis, occlusal, *seed) {
                        Some(axis) => tracer.propose_pass(*seed, axis).inspect(|(_, pass)| {
                            if *pass > 0 {
                                eprintln!(
                                    "dentcraft: margin {:?} on {}: found by fallback pass {pass}",
                                    job.edit, job.tooth
                                );
                            }
                        }),
                        None => Err(DesignError::InvalidAxis),
                    }
                }
                JobKind::ProposeGuides { seed, guides, axis } => {
                    match proposal_axis(tracer.mesh(), *axis, occlusal, *seed) {
                        Some(axis) => tracer
                            .propose_pass_with_guides(*seed, guides, axis)
                            .inspect(|(_, pass)| {
                                if *pass > 0 {
                                    eprintln!(
                                        "dentcraft: margin {:?} on {}: found by pass {pass}",
                                        job.edit, job.tooth
                                    );
                                }
                            }),
                        None => Err(DesignError::InvalidAxis),
                    }
                }
                JobKind::Trace(controls) => tracer.trace(controls).map(|m| (m, 0)),
                JobKind::TraceMixed(waypoints) => tracer.trace_mixed(waypoints).map(|m| (m, 0)),
            };
            traced.map_err(|e| {
                // The technical reason goes to the log; the panel shows what to do next.
                eprintln!("dentcraft: margin {:?} on {}: {e}", job.edit, job.tooth);
                user_message(&job.kind, &e)
            })
        };
        crate::crash::spawn_worker("margin", work, move |result| {
            let _ = tx.send(Message::Job(sent, result.and_then(|r| r)));
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }
}

/// The direction out of the preparation for a proposal: the jaw frame's occlusal direction when
/// the jaw is oriented, else the scan's own (`scan_occlusal`), else the area-weighted mean
/// normal of the surface within 3 mm of the seed. Never the camera's view direction: from a
/// facial view that is horizontal and no margin can be found around it.
pub fn proposal_axis(
    mesh: &TriMesh,
    jaw: Option<DVec3>,
    scan_occlusal: Option<DVec3>,
    seed: DVec3,
) -> Option<DVec3> {
    let valid = |a: DVec3| (a.is_finite() && a.length_squared() > 1e-24).then(|| a.normalize());
    if let Some(axis) = jaw
        .and_then(valid)
        .or_else(|| scan_occlusal.and_then(valid))
    {
        return Some(axis);
    }
    let sum: DVec3 = (0..mesh.triangles.len())
        .filter(|&i| {
            let [a, b, c] = mesh.triangle(i);
            ((a + b + c) / 3.0).distance_squared(seed) <= 3.0 * 3.0
        })
        .map(|i| mesh.triangle_cross(i))
        .sum();
    valid(sum)
}

/// A short sentence for the panel (logical order), with the next thing to try. Internal reasons
/// stay in the log.
fn user_message(kind: &JobKind, error: &DesignError) -> String {
    match (kind, error) {
        (
            _,
            DesignError::EmptyRegion | DesignError::DegenerateRegion | DesignError::InvalidMesh,
        ) => tr_logical!("margin-err-unusable"),
        (JobKind::Propose { .. }, _) => trace_note(),
        (JobKind::ProposeGuides { .. }, _) => tr_logical!("margin-err-guide"),
        (JobKind::Trace(_) | JobKind::TraceMixed(_), _) => tr_logical!("margin-err-trace"),
    }
}

/// Computes the screen rectangle of the 2D section bubble next to `pointer`, flipped away from
/// viewport edges so it stays inside `viewport` without covering the cursor (`G1a`).
pub fn bubble_rect(pointer: egui::Pos2, viewport: egui::Rect, size: egui::Vec2) -> egui::Rect {
    let margin = 8.0;
    let gap = 20.0;
    let mut x = pointer.x + gap;
    if x + size.x > viewport.right() - margin {
        x = pointer.x - gap - size.x;
    }
    let mut y = pointer.y - size.y - gap;
    if y < viewport.top() + margin {
        y = pointer.y + gap;
    }
    let min_x = viewport.left() + margin;
    let max_x = (viewport.right() - margin - size.x).max(min_x);
    let min_y = viewport.top() + margin;
    let max_y = (viewport.bottom() - margin - size.y).max(min_y);
    egui::Rect::from_min_size(
        egui::pos2(x.clamp(min_x, max_x), y.clamp(min_y, max_y)),
        size,
    )
}

/// Draws the 2D cross-section bubble near `pointer` (`G1a`).
fn paint_bubble(
    ui: &egui::Ui,
    viewport: egui::Rect,
    pointer: egui::Pos2,
    section: &MarginSection,
    magnetic_mode: bool,
    ctrl: bool,
) {
    let p = widgets::palette(ui);
    let size = egui::vec2(146.0, 158.0);
    let rect = bubble_rect(pointer, viewport, size);
    let painter = ui.painter_at(viewport);
    let snap_active = magnetic_mode && !ctrl;
    let border = if snap_active { p.accent } else { p.border };
    painter.rect(
        rect,
        egui::CornerRadius::same(RADIUS_LG),
        p.panel_header.gamma_multiply(0.95),
        egui::Stroke::new(1.25, border),
        egui::StrokeKind::Inside,
    );

    let plot = egui::Rect::from_min_size(rect.min + egui::vec2(9.0, 8.0), egui::vec2(128.0, 124.0));
    painter.rect_filled(plot, egui::CornerRadius::same(6), p.panel);
    // Faint centre crosshair at the cursor position (0, 0).
    let cross_stroke = egui::Stroke::new(0.75, p.border);
    painter.line_segment(
        [
            egui::pos2(plot.left(), plot.center().y),
            egui::pos2(plot.right(), plot.center().y),
        ],
        cross_stroke,
    );
    painter.line_segment(
        [
            egui::pos2(plot.center().x, plot.top()),
            egui::pos2(plot.center().x, plot.bottom()),
        ],
        cross_stroke,
    );

    let half = section.half_extent_mm as f32;
    let to_screen = |q: DVec2| {
        egui::pos2(
            plot.center().x + (q.x as f32 / half) * (plot.width() * 0.5),
            plot.center().y - (q.y as f32 / half) * (plot.height() * 0.5),
        )
    };
    let profile_stroke = egui::Stroke::new(1.75, p.text);
    let plot_painter = painter.with_clip_rect(plot);
    for &[a, b] in &section.segments {
        plot_painter.line_segment([to_screen(a), to_screen(b)], profile_stroke);
    }
    // Subtle ring at the pointer position (0, 0).
    plot_painter.circle_stroke(plot.center(), 3.5, egui::Stroke::new(1.1, p.text_dim));
    // Snapped ridge target when magnetic snapping is active.
    if let Some(sp) = section.snapped_point {
        plot_painter.circle_stroke(to_screen(sp), 4.5, egui::Stroke::new(1.5, p.accent));
    }
    // Current margin point marked prominently.
    if let Some(mp) = section.margin_point {
        let pos = to_screen(mp);
        plot_painter.circle_filled(pos, 5.0, p.accent);
        plot_painter.circle_stroke(pos, 5.0, egui::Stroke::new(1.5, egui::Color32::WHITE));
    }

    let font = egui::FontId::proportional(SIZE_SMALL - 1.0);
    let span = format!("{:.1}", 2.0 * section.half_extent_mm);
    let scale_text = tr!("margin-bubble-section", span = span);
    let rtl = crate::i18n::is_rtl();
    let (scale_x, scale_align, badge_x, badge_align) = if rtl {
        (
            rect.right() - 10.0,
            egui::Align2::RIGHT_CENTER,
            rect.left() + 10.0,
            egui::Align2::LEFT_CENTER,
        )
    } else {
        (
            rect.left() + 10.0,
            egui::Align2::LEFT_CENTER,
            rect.right() - 10.0,
            egui::Align2::RIGHT_CENTER,
        )
    };
    painter.text(
        egui::pos2(scale_x, rect.bottom() - 12.0),
        scale_align,
        scale_text,
        font.clone(),
        p.text_dim,
    );
    if magnetic_mode {
        let (badge, color) = if ctrl {
            (tr!("margin-bubble-free"), p.text_dim)
        } else {
            (tr!("margin-bubble-snap"), p.accent)
        };
        painter.text(
            egui::pos2(badge_x, rect.bottom() - 12.0),
            badge_align,
            badge,
            font,
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proposal_axis_never_comes_from_the_view() {
        // A quad tilted 45 degrees about X, facing +Y+Z, with a far triangle facing -Z.
        let mesh = TriMesh::new(
            vec![
                DVec3::new(-1.0, -1.0, 1.0),
                DVec3::new(1.0, -1.0, 1.0),
                DVec3::new(1.0, 1.0, -1.0),
                DVec3::new(-1.0, 1.0, -1.0),
                DVec3::new(20.0, 0.0, 0.0),
                DVec3::new(21.0, 1.0, 0.0),
                DVec3::new(21.0, 0.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3], [4, 5, 6]],
        );
        let seed = DVec3::ZERO;
        let jaw = DVec3::new(0.0, 0.0, 2.0);
        let scan = DVec3::new(0.0, 3.0, 0.0);
        assert_eq!(
            proposal_axis(&mesh, Some(jaw), Some(scan), seed),
            Some(DVec3::Z)
        );
        assert_eq!(proposal_axis(&mesh, None, Some(scan), seed), Some(DVec3::Y));
        // No direction at all: the surface around the seed decides; the far triangle is ignored.
        let patch = proposal_axis(&mesh, None, None, seed).unwrap();
        assert!((patch - DVec3::new(0.0, 1.0, 1.0).normalize()).length() < 1e-12);
        assert_eq!(
            proposal_axis(&mesh, Some(DVec3::ZERO), None, seed),
            Some(patch)
        );
        assert_eq!(proposal_axis(&mesh, None, None, DVec3::splat(50.0)), None);
    }

    #[test]
    fn a_proposal_without_a_jaw_frame_uses_the_scan_direction() {
        // Without a jaw frame the app used to propose along the camera's view direction, which
        // is horizontal in a facial view: the projection degenerated and nothing was found.
        let die =
            dentcraft_design::prepared_tooth(&dentcraft_design::ToothParams::default()).unwrap();
        let occlusal = dentcraft_design::occlusal_direction(&die.mesh).ok();
        let top = die.axis * 12.0;
        let tracer = MarginTracer::new(Arc::new(die.mesh.clone())).unwrap();
        let axis = proposal_axis(&die.mesh, None, occlusal, top).unwrap();
        assert!(axis.dot(die.axis) > 0.9, "axis {axis}");
        let margin = tracer.propose(top, axis).unwrap();
        assert!(margin.points.len() > 100);
        let facial = die.axis.any_orthonormal_vector();
        assert!(tracer.propose(top, facial).is_err());
    }

    #[test]
    fn failures_read_as_a_next_step_not_an_internal_error() {
        let propose = JobKind::Propose {
            seed: DVec3::ZERO,
            axis: None,
        };
        let trace = JobKind::Trace(Vec::new());
        for kind in [&propose, &trace] {
            for error in [
                DesignError::InvalidMargin,
                DesignError::InvalidAxis,
                DesignError::EmptyRegion,
            ] {
                let text = user_message(kind, &error);
                assert!(!text.contains(&error.to_string()), "{text}");
                assert!(!text.contains("polygon"), "{text}");
                assert!(text.ends_with('.'), "{text}");
            }
        }
        assert_eq!(
            user_message(&propose, &DesignError::InvalidMargin),
            trace_note()
        );
    }

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn ring(radius: f64, n: usize) -> Vec<DVec3> {
        (0..n)
            .map(|i| {
                let a = std::f64::consts::TAU * i as f64 / n as f64;
                DVec3::new(radius * a.cos(), radius * a.sin(), 8.0)
            })
            .collect()
    }

    #[test]
    fn next_and_back_walk_the_teeth_of_a_step() {
        let teeth = [t(24), t(26), t(21)];
        assert_eq!(neighbour_tooth(&teeth, Some(t(24)), true), Some(t(26)));
        assert_eq!(neighbour_tooth(&teeth, Some(t(26)), true), Some(t(21)));
        assert_eq!(neighbour_tooth(&teeth, Some(t(21)), true), None, "leave");
        assert_eq!(neighbour_tooth(&teeth, Some(t(26)), false), Some(t(24)));
        assert_eq!(neighbour_tooth(&teeth, Some(t(24)), false), None, "leave");
        assert_eq!(neighbour_tooth(&teeth, None, true), None);
        assert_eq!(neighbour_tooth(&teeth, Some(t(36)), false), None);
        assert_eq!(neighbour_tooth(&[], Some(t(24)), true), None);
    }

    #[test]
    fn controls_are_rederived_when_the_stored_curve_changes() {
        let mut step = MarginStep::new(None);
        let mut design = Design::default();
        let tooth = t(36);
        // No margin: no controls.
        assert!(step.sync(&design, Some(tooth)));
        assert!(step.shared.borrow().controls.is_empty());
        assert!(!step.sync(&design, Some(tooth)), "unchanged");

        // A stored curve (case load, redo) gives evenly spaced controls on it.
        let curve = ring(4.0, 252);
        design.teeth.entry(tooth).or_default().margin = Some(curve.clone());
        assert!(step.sync(&design, Some(tooth)));
        let n = default_control_count(curve_length(&curve));
        {
            let s = step.shared.borrow();
            assert_eq!(s.controls.len(), n);
            assert_eq!(s.curve, curve);
            let on_ring = |c: &DVec3| (c.truncate().length() - 4.0).abs() < 1e-3 && c.z == 8.0;
            assert!(s.controls.iter().all(on_ring), "controls lie on the curve");
        }
        // The user's own control edits survive frames where the store did not change.
        step.shared.borrow_mut().controls.pop();
        assert!(!step.sync(&design, Some(tooth)));
        assert_eq!(step.shared.borrow().controls.len(), n - 1);

        // Undo back to no margin clears them; another tooth starts from its own store.
        design.teeth.clear();
        assert!(step.sync(&design, Some(tooth)));
        assert!(step.shared.borrow().controls.is_empty());
        design.teeth.entry(t(37)).or_default().margin = Some(curve);
        assert!(step.sync(&design, Some(t(37))));
        assert_eq!(step.shared.borrow().controls.len(), n);
        assert_eq!(step.shared.borrow().tooth, Some(t(37)));
    }

    #[test]
    fn a_drag_is_one_undo_step_and_edits_have_their_labels() {
        let tooth = t(24);
        let mut design = Design::default();
        let mut history = History::default();
        let detected = ring(4.0, 40);
        let label = Edit::Detect.label(tooth);
        set_margin(
            &mut design,
            &mut history,
            tooth,
            Some(detected.clone()),
            &label,
            None,
        );
        assert_eq!(history.undo_label(), Some("Detect margin 24"));

        // Three trace results of one drag, then the release.
        let group = Some(EditGroup(7));
        for r in [4.1, 4.2, 4.3] {
            let label = Edit::Move.label(tooth);
            set_margin(
                &mut design,
                &mut history,
                tooth,
                Some(ring(r, 40)),
                &label,
                group,
            );
        }
        history.end_group();
        assert_eq!(history.undo_label(), Some("Move margin point"));
        let inserted = ring(4.3, 41);
        let label = Edit::Insert.label(tooth);
        set_margin(
            &mut design,
            &mut history,
            tooth,
            Some(inserted),
            &label,
            None,
        );
        assert_eq!(history.undo_label(), Some("Insert margin point"));
        history.undo(&mut design);
        assert_eq!(design.teeth[&tooth].margin, Some(ring(4.3, 40)));
        // One undo takes the whole drag back.
        assert_eq!(
            history.undo(&mut design).as_deref(),
            Some("Move margin point")
        );
        assert_eq!(design.teeth[&tooth].margin, Some(detected));

        // Clearing removes the tooth entry, so the design is empty again.
        set_margin(
            &mut design,
            &mut history,
            tooth,
            None,
            &Edit::Clear.label(tooth),
            None,
        );
        assert_eq!(history.undo_label(), Some("Clear margin 24"));
        assert!(design.is_empty());
        assert_eq!(Edit::Delete.label(tooth), "Delete margin point");
    }

    #[test]
    fn the_tool_proposes_inserts_and_deletes_through_requests() {
        use crate::tools::SurfaceHit;
        let step = MarginStep::new(None);
        let mut tool = step.tool();
        let at = |point| Pointer {
            pixel: glam::Vec2::ZERO,
            hit: Some(SurfaceHit { object: 0, point }),
            ray: None,
            ctrl: false,
        };
        let seed = DVec3::new(0.0, 0.0, 12.0);
        // No tooth: clicks do nothing.
        tool.click(&at(seed));
        assert!(step.shared.borrow().requests.is_empty());
        let curve = ring(4.0, 252);
        {
            let mut s = step.shared.borrow_mut();
            s.tooth = Some(t(36));
        }
        tool.click(&at(seed));
        assert_eq!(
            step.shared.borrow_mut().requests.pop(),
            Some(Request::Propose { object: 0, seed })
        );
        {
            let mut s = step.shared.borrow_mut();
            s.controls = control_points(&curve, 16);
            s.curve = curve.clone();
        }
        // A click on the curve between two controls inserts one there.
        let between = curve[8];
        tool.click(&at(between));
        let s = step.shared.borrow_mut().requests.pop();
        match s {
            Some(Request::TraceMixed {
                waypoints, edit, ..
            }) => {
                assert_eq!(edit, Edit::Insert);
                assert_eq!(waypoints.len(), 17);
                assert_eq!(waypoints[1].point, between);
            }
            other => panic!("{other:?}"),
        }
        // A click away from the curve does nothing.
        tool.click(&at(DVec3::new(0.0, 0.0, 12.0)));
        assert!(step.shared.borrow().requests.is_empty());
        // Delete removes the selected control, down to three.
        tool.delete();
        assert_eq!(step.shared.borrow().controls.len(), 16);
        step.shared.borrow_mut().controls.truncate(3);
        tool.delete();
        assert_eq!(step.shared.borrow().controls.len(), 3);
    }

    fn pointer(point: DVec3) -> Pointer {
        use crate::tools::SurfaceHit;
        Pointer {
            pixel: glam::Vec2::ZERO,
            hit: Some(SurfaceHit { object: 0, point }),
            ray: None,
            ctrl: false,
        }
    }

    fn pointer_ctrl(point: DVec3, ctrl: bool) -> Pointer {
        use crate::tools::SurfaceHit;
        Pointer {
            pixel: glam::Vec2::ZERO,
            hit: Some(SurfaceHit { object: 0, point }),
            ray: None,
            ctrl,
        }
    }

    fn job(kind: JobKind, edit: Edit) -> Job {
        Job {
            tooth: t(33),
            scan: MeshId(1),
            kind,
            edit,
            group: None,
            controls: Vec::new(),
        }
    }

    fn margin_of(points: Vec<DVec3>) -> Result<Margin, String> {
        Ok(Margin {
            points,
            vertices: Vec::new(),
        })
    }

    fn propose_job() -> Job {
        let seed = DVec3::new(0.0, 0.0, 12.0);
        job(JobKind::Propose { seed, axis: None }, Edit::Detect)
    }

    #[test]
    fn a_failed_or_implausible_detection_switches_to_manual_tracing() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        assert_eq!(step.shared.borrow().mode, Mode::Auto);

        // A detection failure: the panel text asks for points, and manual mode starts.
        let kind = JobKind::Propose {
            seed: DVec3::ZERO,
            axis: None,
        };
        let text = user_message(&kind, &DesignError::InvalidMargin);
        step.finish(propose_job(), Err(text), &mut design, &mut history);
        assert_eq!(step.shared.borrow().mode, Mode::Manual);
        assert_eq!(step.error, None, "a note, not an error");
        assert_eq!(step.card(t(33)).note, Some(trace_note()));
        assert!(design.is_empty());

        // Too short (6.3 mm), too long (59.7 mm), and far from the click are all implausible.
        let far = ring(4.0, 40).into_iter().map(|p| p + DVec3::X * 30.0);
        for points in [ring(1.0, 40), ring(9.5, 40), far.collect()] {
            step.shared.borrow_mut().leave_manual(Mode::Auto);
            step.finish(propose_job(), margin_of(points), &mut design, &mut history);
            assert_eq!(step.shared.borrow().mode, Mode::Manual);
            assert!(design.is_empty(), "nothing stored");
        }

        // A plausible margin (25 mm, 4 mm from the click) is stored and edited as before.
        step.shared.borrow_mut().leave_manual(Mode::Auto);
        step.finish(
            propose_job(),
            margin_of(ring(4.0, 40)),
            &mut design,
            &mut history,
        );
        assert_eq!(step.shared.borrow().mode, Mode::Edit);
        assert_eq!(history.undo_label(), Some("Detect margin 33"));
    }

    #[test]
    fn a_fallback_detection_asks_to_check_the_margin_until_it_is_replaced() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        let detected = |radius, pass| Ok((margin_of(ring(radius, 40)).unwrap(), pass));
        let note = |step: &MarginStep| step.card(t(33)).error;

        // A first-pass detection carries no note; a fallback one does.
        step.record(propose_job(), detected(4.0, 0), &mut design, &mut history);
        assert_eq!(note(&step), None);
        step.record(propose_job(), detected(4.2, 2), &mut design, &mut history);
        assert_eq!(note(&step).as_deref(), Some(FALLBACK_NOTE));
        // On another tooth's card it does not show.
        assert_eq!(step.card(t(34)).error, None);

        // An edit of the curve drops the note.
        let moved = job(JobKind::Trace(ring(4.4, 8)), Edit::Move);
        step.record(moved, detected(4.4, 0), &mut design, &mut history);
        assert_eq!(note(&step), None);

        // A later first-pass detection of the same tooth replaces the fallback one.
        step.record(propose_job(), detected(4.2, 1), &mut design, &mut history);
        assert_eq!(note(&step).as_deref(), Some(FALLBACK_NOTE));
        step.record(propose_job(), detected(4.0, 0), &mut design, &mut history);
        assert_eq!(note(&step), None);

        // A fallback result that is not stored (implausible) leaves no note either.
        step.shared.borrow_mut().leave_manual(Mode::Auto);
        step.record(propose_job(), detected(1.0, 3), &mut design, &mut history);
        assert_eq!(note(&step), None);
        // The implausible loop still seeds the hand trace, and the note counts its points.
        let kept = step.shared.borrow().waypoints.len();
        assert!(kept >= 3);
        assert_eq!(step.card(t(33)).note, Some(trace_note_for(kept)));
        step.trace_by_hand();
        assert_eq!(note(&step), None);
    }

    #[test]
    fn done_stores_one_undoable_trace_and_returns_to_editing() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        let mut tool = step.tool();
        step.trace_by_hand();
        let points = ring(4.0, 40);
        for p in [points[0], points[10], points[20], points[30]] {
            tool.click(&pointer(p));
        }
        assert_eq!(step.shared.borrow().waypoints.len(), 4);
        // Traces are requested from the third waypoint on.
        assert_eq!(step.shared.borrow().requests.len(), 2);
        step.shared.borrow_mut().requests.clear();
        // Done before any trace arrived stores nothing.
        step.finish_trace();
        step.commit_manual(&mut design, &mut history);
        assert!(design.is_empty());
        assert_eq!(step.shared.borrow().mode, Mode::Manual);

        // The worker's result becomes the preview; Done then stores it.
        let traced = job(JobKind::Trace(points.clone()), Edit::Manual);
        step.finish(traced, margin_of(points.clone()), &mut design, &mut history);
        assert!(design.is_empty(), "the preview is not stored");
        assert_eq!(step.card(t(33)).waypoints, Some(4));
        step.finish_trace();
        step.commit_manual(&mut design, &mut history);
        assert_eq!(design.teeth[&t(33)].margin, Some(points));
        assert_eq!(history.undo_label(), Some("Trace margin 33"));
        {
            let s = step.shared.borrow();
            assert_eq!(s.mode, Mode::Edit);
            assert!(s.waypoints.is_empty() && !s.controls.is_empty());
        }
        assert_eq!(
            history.undo(&mut design).as_deref(),
            Some("Trace margin 33")
        );
        assert!(design.is_empty());
        assert_eq!(Mode::Manual.done(), Mode::Edit);
        assert_eq!(Mode::Auto.done(), Mode::Auto);
    }

    #[test]
    fn detect_again_and_escape_leave_manual_mode() {
        let mut design = Design::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        let mut tool = step.tool();
        // Detect again returns to automatic even without a stored click.
        step.trace_by_hand();
        assert_eq!(step.shared.borrow().mode, Mode::Manual);
        step.detect_again(t(33), None);
        assert_eq!(step.shared.borrow().mode, Mode::Auto);

        // Escape drops the trace in progress; a second Escape leaves the tool.
        step.trace_by_hand();
        tool.click(&pointer(DVec3::ZERO));
        assert!(tool.cancel());
        {
            let s = step.shared.borrow();
            assert_eq!(s.mode, Mode::Auto);
            assert!(s.waypoints.is_empty());
        }
        assert!(!tool.cancel());

        // With a stored margin, Escape returns to editing it, untouched.
        design.teeth.entry(t(33)).or_default().margin = Some(ring(4.0, 40));
        step.sync(&design, Some(t(33)));
        assert_eq!(step.shared.borrow().mode, Mode::Edit);
        step.trace_by_hand();
        tool.click(&pointer(DVec3::ZERO));
        assert!(tool.cancel());
        assert_eq!(step.shared.borrow().mode, Mode::Edit);
        assert_eq!(step.shared.borrow().curve, ring(4.0, 40));
        assert_eq!(Mode::Manual.escape(false), (Mode::Auto, true));
        assert_eq!(Mode::Edit.escape(true), (Mode::Edit, false));
    }

    #[test]
    fn a_failed_detection_waits_for_a_hand_trace_that_closes_and_undoes() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(16)));
        let mut tool = step.tool();
        let fail = Err(trace_note());
        let job16 = |kind| Job {
            tooth: t(16),
            ..job(kind, Edit::Detect)
        };
        step.finish(job16(propose_job().kind), fail, &mut design, &mut history);
        // Tracing mode with the one-sentence note; the tooth is marked as needing a trace.
        let card = step.card(t(16));
        assert_eq!(step.shared.borrow().mode, Mode::Manual);
        assert_eq!((card.note, card.error), (Some(trace_note()), None));
        assert_eq!(step.needs_trace(), vec![t(16)]);

        // Another tooth is not blocked; coming back reopens the trace.
        step.sync(&design, Some(t(17)));
        assert_eq!(step.shared.borrow().mode, Mode::Auto);
        assert_eq!(step.card(t(17)).note, None);
        step.sync(&design, Some(t(16)));
        assert_eq!(step.shared.borrow().mode, Mode::Manual);

        // Clicks add points; Undo removes the last one placed.
        let p = |x, y| DVec3::new(x, y, 12.0);
        for q in [p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0), p(0.0, 10.0)] {
            tool.click(&pointer(q));
        }
        assert_eq!(step.shared.borrow().waypoints.len(), 4);
        assert!(step.card(t(16)).can_undo_point);
        assert!(step.undo_point());
        assert_eq!(
            step.shared.borrow().waypoints,
            vec![p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0)]
        );

        // A click on the first point closes the loop: the traced loop is stored.
        step.shared.borrow_mut().manual_curve = ring(4.0, 40);
        tool.click(&pointer(p(0.1, 0.0)));
        step.commit_manual(&mut design, &mut history);
        assert_eq!(design.teeth[&t(16)].margin, Some(ring(4.0, 40)));
        assert_eq!(step.shared.borrow().mode, Mode::Edit);
        assert!(step.needs_trace().is_empty());
        assert!(!step.undo_point(), "Undo goes back to the case history");

        // A detection that found a loop around the tooth, though implausible, seeds the trace.
        step.clear(&mut design, &mut history, t(16));
        step.sync(&design, Some(t(16)));
        step.finish(
            job16(propose_job().kind),
            margin_of(ring(1.2, 40)),
            &mut design,
            &mut history,
        );
        assert_eq!(step.shared.borrow().mode, Mode::Manual);
        assert!(step.shared.borrow().waypoints.len() >= 3);
    }

    #[test]
    fn a_partial_detection_prefills_the_trace_and_the_note_counts_the_points() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        // A loop around the tooth that is too small to be plausible (about 7.5 mm).
        step.finish(
            propose_job(),
            margin_of(ring(1.2, 40)),
            &mut design,
            &mut history,
        );
        let kept = step.shared.borrow().waypoints.len();
        assert!(kept >= 3);
        assert_eq!(step.shared.borrow().mode, Mode::Manual);
        let card = step.card(t(33));
        assert_eq!(card.error, None);
        assert_eq!(card.note, Some(trace_note_for(kept)));
        assert_ne!(card.note, Some(trace_note()));
        assert!(card.note.unwrap().contains(&kept.to_string()));
        // Escape cancels, Enter would store: nothing is a dead end.
        let mut tool = step.tool();
        assert!(tool.cancel());
        assert_ne!(step.shared.borrow().mode, Mode::Manual);
    }

    #[test]
    fn a_total_failure_opens_an_empty_trace_with_the_plain_note() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        step.finish(propose_job(), Err(trace_note()), &mut design, &mut history);
        assert_eq!(step.shared.borrow().mode, Mode::Manual);
        assert!(step.shared.borrow().waypoints.is_empty());
        assert_eq!(step.card(t(33)).note, Some(trace_note()));
    }

    #[test]
    fn a_scripted_trace_is_stored_even_after_the_step_is_left() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.trace_points(t(33), MeshId(1), ring(4.0, 6));
        // The run moves on to another step: the Margin step has no tooth any more.
        step.sync(&design, None);
        let traced = job(JobKind::Trace(ring(4.0, 6)), Edit::Manual);
        step.finish(traced, margin_of(ring(4.0, 40)), &mut design, &mut history);
        assert_eq!(design.teeth[&t(33)].margin, Some(ring(4.0, 40)));
        assert_eq!(history.undo_label(), Some("Trace margin 33"));
    }

    #[test]
    fn waypoints_are_appended_then_inserted_along_the_loop() {
        let mut step = MarginStep::new(None);
        step.sync(&Design::default(), Some(t(33)));
        let mut tool = step.tool();
        step.trace_by_hand();
        let p = |x, y| DVec3::new(x, y, 0.0);
        for q in [p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0)] {
            tool.click(&pointer(q));
        }
        // The first three keep the click order; the fourth lands on the closing side.
        tool.click(&pointer(p(0.0, 10.0)));
        // A point beside the first side goes between its ends.
        tool.click(&pointer(p(5.0, -1.0)));
        let order = step.shared.borrow().waypoints.clone();
        assert_eq!(
            order,
            vec![
                p(0.0, 0.0),
                p(5.0, -1.0),
                p(10.0, 0.0),
                p(10.0, 10.0),
                p(0.0, 10.0)
            ]
        );
        // Clicking on a waypoint selects it, and Delete removes it and re-traces.
        step.shared.borrow_mut().requests.clear();
        tool.click(&pointer(p(10.0, 10.0)));
        assert_eq!(step.shared.borrow().selected, Some(3));
        tool.delete();
        assert_eq!(step.shared.borrow().waypoints.len(), 4);
        assert!(!step.shared.borrow().waypoints.contains(&p(10.0, 10.0)));
        assert_eq!(step.shared.borrow().requests.len(), 1);
        assert_eq!(Edit::Manual.label(t(33)), "Trace margin 33");
    }

    #[test]
    fn nudge_controls_shifts_along_normalized_axis_and_rejects_degenerate_inputs() {
        let pts = ring(4.0, 6);
        let up = nudge_controls(&pts, DVec3::new(0.0, 0.0, 3.0), MARGIN_NUDGE_MM).unwrap();
        for (a, b) in pts.iter().zip(&up) {
            assert!((b.z - (a.z + MARGIN_NUDGE_MM)).abs() < 1e-12);
            assert!((b.x - a.x).abs() < 1e-12);
            assert!((b.y - a.y).abs() < 1e-12);
        }
        assert!(nudge_controls(&pts[..2], DVec3::Z, MARGIN_NUDGE_MM).is_none());
        assert!(nudge_controls(&pts, DVec3::ZERO, MARGIN_NUDGE_MM).is_none());
        assert!(nudge_controls(&pts, DVec3::NAN, MARGIN_NUDGE_MM).is_none());
        assert!(nudge_controls(&pts, DVec3::Z, 0.0).is_none());
        assert!(nudge_controls(&pts, DVec3::Z, f64::NAN).is_none());
    }

    #[test]
    fn nudge_queues_trace_job_and_accumulates_shifts_in_edit_mode() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        set_margin(
            &mut design,
            &mut history,
            t(33),
            Some(ring(4.0, 24)),
            "init",
            None,
        );
        step.sync(&design, Some(t(33)));
        step.scan = Some(MeshId(1));
        let before_z = step.shared.borrow().controls[0].z;
        assert!(step.nudge(t(33), MARGIN_NUDGE_MM, Some(DVec3::Z), &[]));
        assert!(step.nudge(t(33), MARGIN_NUDGE_MM, Some(DVec3::Z), &[]));
        let after_z = step.shared.borrow().controls[0].z;
        assert!((after_z - (before_z + 2.0 * MARGIN_NUDGE_MM)).abs() < 1e-12);
        assert_eq!(step.waiting.len(), 1);
        assert_eq!(step.waiting[0].edit, Edit::Nudge);
        // Manual mode ignores nudge.
        step.trace_by_hand();
        assert!(!step.nudge(t(33), MARGIN_NUDGE_MM, Some(DVec3::Z), &[]));
    }

    #[test]
    fn extra_clicks_after_detection_add_guide_points_and_rerun_detection() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        let mut tool = step.tool();

        // First detection succeeds.
        step.finish(
            propose_job(),
            margin_of(ring(4.0, 40)),
            &mut design,
            &mut history,
        );
        assert_eq!(step.shared.borrow().mode, Mode::Edit);
        assert!(step.card(t(33)).can_guide);
        assert_eq!(step.card(t(33)).guides, 0);

        // An extra click off the curve adds a guide point and requests guided re-detection.
        let g1 = DVec3::new(4.8, 0.0, 7.6);
        tool.click(&pointer(g1));
        assert_eq!(
            step.shared.borrow_mut().requests.pop(),
            Some(Request::ProposeGuides {
                object: 0,
                guides: vec![g1],
            })
        );

        // A second click accumulates both guide points.
        let g2 = DVec3::new(-4.8, 0.0, 7.6);
        tool.click(&pointer(g2));
        assert_eq!(
            step.shared.borrow_mut().requests.pop(),
            Some(Request::ProposeGuides {
                object: 0,
                guides: vec![g1, g2],
            })
        );
        assert_eq!(step.card(t(33)).guides, 2);

        // If a guided re-detection fails, the existing margin stays intact and the bad guide
        // is rolled back.
        let seed = DVec3::new(0.0, 0.0, 12.0);
        let fail_job = job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g1, g2],
                axis: None,
            },
            Edit::Guide,
        );
        step.finish(
            fail_job,
            Err("guide failed".to_owned()),
            &mut design,
            &mut history,
        );
        assert_eq!(design.teeth[&t(33)].margin, Some(ring(4.0, 40)));
        assert_eq!(step.card(t(33)).guides, 1);

        // A successful guided detection records an undoable Guide edit.
        let ok_job = job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g1],
                axis: None,
            },
            Edit::Guide,
        );
        step.finish(ok_job, margin_of(ring(4.1, 40)), &mut design, &mut history);
        assert_eq!(history.undo_label(), Some("Guide margin 33"));
        assert_eq!(step.card(t(33)).guides, 1);
    }

    #[test]
    fn magnetic_trace_records_per_segment_snapping_and_ctrl_suspends_it() {
        let mut step = MarginStep::new(None);
        step.sync(&Design::default(), Some(t(33)));
        let mut tool = step.tool();
        step.magnetic_trace();
        assert!(step.card(t(33)).magnetic);

        let p = |x, y| DVec3::new(x, y, 8.0);
        tool.click(&pointer_ctrl(p(4.0, 0.0), false));
        tool.click(&pointer_ctrl(p(0.0, 4.0), true)); // Ctrl suspends snapping on this waypoint/segment
        tool.click(&pointer_ctrl(p(-4.0, 0.0), false));

        match step.shared.borrow_mut().requests.pop() {
            Some(Request::TraceMixed {
                waypoints, edit, ..
            }) => {
                assert_eq!(edit, Edit::Manual);
                assert_eq!(waypoints.len(), 3);
                assert!(waypoints[0].snap_point && waypoints[0].snap_segment);
                assert!(!waypoints[1].snap_point && !waypoints[1].snap_segment);
                assert!(waypoints[2].snap_point && waypoints[2].snap_segment);
            }
            other => panic!("expected TraceMixed, got {other:?}"),
        }
    }

    #[test]
    fn dragging_an_existing_margin_point_keeps_it_anchored_and_respects_ctrl() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        set_margin(
            &mut design,
            &mut history,
            t(33),
            Some(ring(4.0, 40)),
            "init",
            None,
        );
        step.sync(&design, Some(t(33)));
        let mut tool = step.tool();
        let target = DVec3::new(4.3, 0.2, 7.8);
        tool.drag_start(0, &pointer_ctrl(target, false));
        tool.drag(0, &pointer_ctrl(target, true));
        match step.shared.borrow_mut().requests.pop() {
            Some(Request::TraceMixed {
                waypoints, edit, ..
            }) => {
                assert_eq!(edit, Edit::Move);
                assert_eq!(waypoints[0].point, target);
                assert!(!waypoints[0].snap_point);
                // With Ctrl held, segments entering handle 0 and leaving handle 0 (index 1)
                // suspend ridge snapping while distant segments stay magnetic.
                assert!(!waypoints[0].snap_segment);
                assert!(!waypoints[1].snap_segment);
                assert!(waypoints[2].snap_segment);
            }
            other => panic!("expected TraceMixed, got {other:?}"),
        }
        tool.drag_end(0, &pointer_ctrl(target, false));
        assert!(!step.shared.borrow().dragging_handle);
    }

    #[test]
    fn section_bubble_stays_inside_viewport_without_covering_pointer() {
        let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 32.0), egui::vec2(960.0, 546.0));
        let size = egui::vec2(146.0, 158.0);
        for ptr in [
            egui::pos2(480.0, 300.0),
            egui::pos2(940.0, 50.0),
            egui::pos2(20.0, 560.0),
            egui::pos2(940.0, 560.0),
        ] {
            let rect = bubble_rect(ptr, viewport, size);
            assert!(viewport.contains_rect(rect), "ptr {ptr:?}: rect {rect:?}");
            assert!(
                !rect.contains(ptr),
                "bubble covered pointer {ptr:?}: {rect:?}"
            );
        }
    }

    #[test]
    fn undoing_guided_detection_clears_undone_guide_before_next_click() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        let mut tool = step.tool();

        // Plain detection succeeds.
        step.finish(
            propose_job(),
            margin_of(ring(4.0, 40)),
            &mut design,
            &mut history,
        );
        let seed = DVec3::new(0.0, 0.0, 12.0);
        let g1 = DVec3::new(4.8, 0.0, 7.6);
        let g2 = DVec3::new(-4.8, 0.0, 7.6);
        let g3 = DVec3::new(0.0, 4.8, 7.6);

        // Add guide g1 and finish guided detection.
        tool.click(&pointer(g1));
        step.shared.borrow_mut().requests.clear();
        let job_g1 = job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g1],
                axis: None,
            },
            Edit::Guide,
        );
        step.finish(job_g1, margin_of(ring(4.1, 40)), &mut design, &mut history);
        assert_eq!(step.card(t(33)).guides, 1);

        // Undo (Ctrl+Z) returns to plain detection: g1 must not stay active.
        assert_eq!(
            history.undo(&mut design).as_deref(),
            Some("Guide margin 33")
        );
        assert!(step.sync(&design, Some(t(33))));
        assert_eq!(step.card(t(33)).guides, 0);
        assert!(step.shared.borrow().guides.is_empty());
        assert!(step.card(t(33)).can_guide);

        // The next guide click sends only [g2], not [g1, g2].
        tool.click(&pointer(g2));
        assert_eq!(
            step.shared.borrow_mut().requests.pop(),
            Some(Request::ProposeGuides {
                object: 0,
                guides: vec![g2],
            })
        );

        // Multi-guide undo restores the previous guide set ([g2]), not the undone one (g3).
        let job_g2 = job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g2],
                axis: None,
            },
            Edit::Guide,
        );
        step.finish(job_g2, margin_of(ring(4.2, 40)), &mut design, &mut history);
        tool.click(&pointer(g3));
        step.shared.borrow_mut().requests.clear();
        let job_g23 = job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g2, g3],
                axis: None,
            },
            Edit::Guide,
        );
        step.finish(job_g23, margin_of(ring(4.3, 40)), &mut design, &mut history);
        assert_eq!(step.card(t(33)).guides, 2);

        history.undo(&mut design);
        assert!(step.sync(&design, Some(t(33))));
        assert_eq!(step.shared.borrow().guides, vec![g2]);
        assert_eq!(step.card(t(33)).guides, 1);
    }

    #[test]
    fn dragged_point_stays_pinned_after_insert_delete_and_nudge() {
        let die =
            dentcraft_design::prepared_tooth(&dentcraft_design::ToothParams::default()).unwrap();
        let tracer = MarginTracer::new(Arc::new(die.mesh.clone())).unwrap();
        let base = tracer.propose(die.axis * 12.0, die.axis).unwrap();

        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        step.scan = Some(MeshId(1));
        let mut tool = step.tool();

        step.finish(propose_job(), Ok(base), &mut design, &mut history);
        let original = step.shared.borrow().controls[0];
        let target_approx = original - die.axis * 0.3;
        let dragged_pt = *die
            .mesh
            .positions
            .iter()
            .min_by(|a, b| {
                a.distance_squared(target_approx)
                    .total_cmp(&b.distance_squared(target_approx))
            })
            .unwrap();
        assert!(
            (original.z - dragged_pt.z) >= 0.25,
            "drag target must sit down on the root wall: {original} -> {dragged_pt}"
        );

        let min_dist = |curve: &[DVec3], p: DVec3| {
            curve
                .iter()
                .map(|q| q.distance(p))
                .fold(f64::INFINITY, f64::min)
        };

        // 1. Drag handle 0 down 0.3 mm onto the root wall.
        tool.drag_start(0, &pointer(original));
        tool.drag(0, &pointer(dragged_pt));
        let move_wps = match step.shared.borrow_mut().requests.pop() {
            Some(Request::TraceMixed {
                waypoints,
                edit: Edit::Move,
                ..
            }) => waypoints,
            other => panic!("expected Move TraceMixed, got {other:?}"),
        };
        tool.drag_end(0, &pointer(dragged_pt));
        let moved = tracer.trace_mixed(&move_wps).unwrap();
        assert!(
            min_dist(&moved.points, dragged_pt) <= 0.08,
            "dragged point missed root target"
        );
        step.finish(
            job(JobKind::TraceMixed(move_wps), Edit::Move),
            Ok(moved),
            &mut design,
            &mut history,
        );

        // 2. Insert a handle on the curve elsewhere: the dragged point must stay on the root.
        let insert_pt = {
            let s = step.shared.borrow();
            *s.curve
                .iter()
                .filter(|p| p.distance(dragged_pt) > 2.0)
                .max_by(|a, b| {
                    let da = s
                        .controls
                        .iter()
                        .map(|c| c.distance(**a))
                        .fold(f64::INFINITY, f64::min);
                    let db = s
                        .controls
                        .iter()
                        .map(|c| c.distance(**b))
                        .fold(f64::INFINITY, f64::min);
                    da.total_cmp(&db)
                })
                .unwrap()
        };
        tool.click(&pointer(insert_pt));
        let insert_wps = match step.shared.borrow_mut().requests.pop() {
            Some(Request::TraceMixed {
                waypoints,
                edit: Edit::Insert,
                ..
            }) => waypoints,
            other => panic!("expected Insert TraceMixed, got {other:?}"),
        };
        let dragged_wp = insert_wps
            .iter()
            .find(|w| w.point == dragged_pt)
            .expect("dragged control preserved in insert waypoints");
        assert!(
            !dragged_wp.snap_point,
            "dragged control must stay pinned on Insert"
        );
        let inserted = tracer.trace_mixed(&insert_wps).unwrap();
        assert!(
            min_dist(&inserted.points, dragged_pt) <= 0.08,
            "Insert pulled dragged point back toward shoulder (dist {:.4} mm)",
            min_dist(&inserted.points, dragged_pt)
        );
        step.finish(
            job(JobKind::TraceMixed(insert_wps), Edit::Insert),
            Ok(inserted),
            &mut design,
            &mut history,
        );

        // 3. Delete a different handle: the dragged point must still stay on the root.
        {
            let mut s = step.shared.borrow_mut();
            let other_idx = s
                .controls
                .iter()
                .position(|c| *c != dragged_pt && c.distance(dragged_pt) > 2.0)
                .unwrap();
            s.selected = Some(other_idx);
            s.hovered = None;
        }
        tool.delete();
        let delete_wps = match step.shared.borrow_mut().requests.pop() {
            Some(Request::TraceMixed {
                waypoints,
                edit: Edit::Delete,
                ..
            }) => waypoints,
            other => panic!("expected Delete TraceMixed, got {other:?}"),
        };
        assert!(
            !delete_wps
                .iter()
                .find(|w| w.point == dragged_pt)
                .unwrap()
                .snap_point,
            "dragged control must stay pinned on Delete"
        );
        let deleted = tracer.trace_mixed(&delete_wps).unwrap();
        assert!(
            min_dist(&deleted.points, dragged_pt) <= 0.08,
            "Delete pulled dragged point back toward shoulder"
        );
        step.finish(
            job(JobKind::TraceMixed(delete_wps), Edit::Delete),
            Ok(deleted),
            &mut design,
            &mut history,
        );

        // 4. Nudge down 0.05 mm: must use TraceMixed with controls pinned, not snap back to ridge.
        assert!(step.nudge(t(33), -MARGIN_NUDGE_MM, Some(die.axis), &[]));
        let nudge_job = step.waiting.pop_front().expect("nudge job queued");
        assert_eq!(nudge_job.edit, Edit::Nudge);
        let nudge_wps = match nudge_job.kind {
            JobKind::TraceMixed(wps) => wps,
            other => panic!("expected Nudge TraceMixed, got {other:?}"),
        };
        assert!(nudge_wps.iter().all(|w| !w.snap_point));
        let nudged = tracer.trace_mixed(&nudge_wps).unwrap();
        let nudged_target = dragged_pt - die.axis * MARGIN_NUDGE_MM;
        assert!(
            min_dist(&nudged.points, nudged_target) <= 0.08,
            "Nudge pulled dragged point back toward shoulder (dist {:.4} mm)",
            min_dist(&nudged.points, nudged_target)
        );
    }

    /// The step on a synthetic preparation, driven frame by frame through [`MarginStep::update`]
    /// with its real worker, as the app does.
    struct Bench {
        die: dentcraft_design::PreparedStump,
        tracer: Arc<MarginTracer>,
        design: Design,
        history: History,
        step: MarginStep,
        tool: Box<dyn Tool>,
    }

    impl Bench {
        fn new() -> Self {
            let die = dentcraft_design::prepared_tooth(&dentcraft_design::ToothParams::default())
                .unwrap();
            let tracer = Arc::new(MarginTracer::new(Arc::new(die.mesh.clone())).unwrap());
            let step = MarginStep::new(None);
            let tool = step.tool();
            let mut bench = Self {
                die,
                tracer,
                design: Design::default(),
                history: History::default(),
                step,
                tool,
            };
            bench.open(33);
            bench
        }

        /// Shows `tooth`, with the scan its margin is traced on.
        fn open(&mut self, tooth: u8) {
            self.step
                .tracers
                .insert(MeshId(1), Slot::Ready(self.tracer.clone(), None));
            self.frame(tooth);
            self.step.scan = Some(MeshId(1));
        }

        fn frame(&mut self, tooth: u8) {
            self.step.update(StepFrame {
                design: &mut self.design,
                history: &mut self.history,
                objects: &[],
                tooth: Some(t(tooth)),
                axis: Some(self.die.axis),
            });
        }

        /// Runs frames until the queued edit is stored.
        fn settle(&mut self) {
            let start = std::time::Instant::now();
            self.frame(33);
            while self.step.busy() {
                assert!(start.elapsed().as_secs() < 120, "the trace never finished");
                std::thread::sleep(std::time::Duration::from_millis(2));
                self.frame(33);
            }
            assert_eq!(self.step.error, None);
        }

        fn detect(&mut self) {
            let (seed, axis) = (self.die.axis * 12.0, self.die.axis);
            self.step.propose(t(33), MeshId(1), seed, Some(axis));
            self.settle();
        }

        /// Drags handle `i` to `to` as one undo step.
        fn drag(&mut self, i: usize, to: DVec3) {
            let from = self.step.shared.borrow().controls[i];
            self.tool.drag_start(i, &pointer(from));
            self.tool.drag(i, &pointer(to));
            self.tool.drag_end(i, &pointer(to));
            self.settle();
            assert_eq!(self.history.undo_label(), Some("Move margin point"));
        }

        /// Drags handle 0 about 0.3 mm down onto the root wall and returns where it went.
        fn drag_down(&mut self) -> DVec3 {
            let from = self.step.shared.borrow().controls[0];
            let near = from - self.die.axis * 0.3;
            let to = *self
                .die
                .mesh
                .positions
                .iter()
                .min_by(|a, b| {
                    a.distance_squared(near)
                        .total_cmp(&b.distance_squared(near))
                })
                .unwrap();
            assert!(from.z - to.z >= 0.25, "{from} -> {to} is not on the root");
            self.drag(0, to);
            self.assert_through(to, "the drag");
            to
        }

        /// The margin point farthest from every handle.
        fn between_handles(&self) -> DVec3 {
            let s = self.step.shared.borrow();
            let gap = |p: &DVec3| {
                s.controls
                    .iter()
                    .map(|c| c.distance(*p))
                    .fold(f64::INFINITY, f64::min)
            };
            *s.curve
                .iter()
                .max_by(|a, b| gap(a).total_cmp(&gap(b)))
                .unwrap()
        }

        fn insert(&mut self, at: DVec3) {
            let n = self.step.shared.borrow().controls.len();
            self.tool.click(&pointer(at));
            assert_eq!(self.step.shared.borrow().controls.len(), n + 1);
            self.settle();
            assert_eq!(self.history.undo_label(), Some("Insert margin point"));
        }

        fn delete_far_from(&mut self, p: DVec3) {
            {
                let mut s = self.step.shared.borrow_mut();
                let i = s.controls.iter().position(|c| c.distance(p) > 3.0);
                s.selected = Some(i.unwrap());
                s.hovered = None;
            }
            self.tool.delete();
            self.settle();
            assert_eq!(self.history.undo_label(), Some("Delete margin point"));
        }

        fn undo(&mut self) {
            self.history.undo(&mut self.design).unwrap();
            self.settle();
        }

        fn redo(&mut self) {
            self.history.redo(&mut self.design).unwrap();
            self.settle();
        }

        fn margin(&self) -> &[DVec3] {
            self.design.teeth[&t(33)].margin.as_deref().unwrap()
        }

        fn assert_through(&self, p: DVec3, after: &str) {
            let d = distance_to_closed_curve(self.margin(), p);
            assert!(d <= 1e-6, "{after} left the dragged point {d:.4} mm off");
        }

        /// Largest distance from the margin to the shoulder edge (r = 4, z = 8).
        fn worst_off_edge(&self) -> f64 {
            let m = self.margin();
            (0..m.len())
                .flat_map(|i| [m[i], m[i].lerp(m[(i + 1) % m.len()], 0.5)])
                .map(|p| (p.x.hypot(p.y) - 4.0).hypot(p.z - 8.0))
                .fold(0.0, f64::max)
        }
    }

    #[test]
    fn dragged_point_stays_pinned_after_undo_and_redo() {
        let mut b = Bench::new();
        b.detect();
        let detected = b.margin().to_vec();
        let dragged = b.drag_down();
        b.insert(b.between_handles());
        b.assert_through(dragged, "Insert");
        b.undo();
        b.assert_through(dragged, "Undo");
        b.delete_far_from(dragged);
        b.assert_through(dragged, "Undo then Delete");

        // Back past the drag there is no pin left; redo brings the drag's pin back.
        b.undo();
        b.undo();
        assert_eq!(b.margin(), detected);
        assert!(!b.step.shared.borrow().control_pinned.contains(&true));
        b.redo();
        b.insert(b.between_handles());
        b.assert_through(dragged, "Redo then Insert");
    }

    #[test]
    fn dragged_point_stays_pinned_after_a_tooth_switch() {
        let mut b = Bench::new();
        b.detect();
        let dragged = b.drag_down();
        b.open(37);
        assert!(b.step.shared.borrow().controls.is_empty());
        b.open(33);
        b.insert(b.between_handles());
        b.assert_through(dragged, "a tooth switch then Insert");
    }

    #[test]
    fn dragged_point_stays_pinned_after_save_and_reload() {
        let mut b = Bench::new();
        b.detect();
        let dragged = b.drag_down();

        let dir = std::env::temp_dir().join(format!("dentcraft-margin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("case.dentcraft");
        let mut case = dentcraft_case::Case::new("margin");
        case.design = b.design.clone();
        case.save(&path).unwrap();
        b.design = dentcraft_case::Case::load(&path).unwrap().design;
        std::fs::remove_dir_all(&dir).unwrap();
        b.history.clear();
        b.step.reset();
        b.tool = b.step.tool();

        b.open(33);
        b.insert(b.between_handles());
        b.assert_through(dragged, "a reload then Insert");
    }

    #[test]
    fn a_handle_inserted_off_the_line_snaps_to_the_ridge() {
        let mut b = Bench::new();
        // A margin traced by hand: clicks up to 0.5 mm off it insert a handle.
        let n = b.die.margin.len();
        let clicks: Vec<DVec3> = (0..6).map(|k| b.die.margin[k * n / 6]).collect();
        let traced = b.tracer.trace(&clicks).unwrap().points;
        set_margin(
            &mut b.design,
            &mut b.history,
            t(33),
            Some(traced),
            "Trace margin",
            None,
        );
        b.settle();
        assert!(b.worst_off_edge() <= 0.05);

        let on_line = b.between_handles();
        let inward = -DVec3::new(on_line.x, on_line.y, 0.0).normalize();
        let click = b.tracer.snap_to_ridge(on_line + inward * 0.4, 0.0).unwrap();
        let off = distance_to_closed_curve(b.margin(), click);
        assert!((0.35..NEAR).contains(&off), "clicked {off:.3} mm off");
        b.insert(click);
        let err = b.worst_off_edge();
        assert!(err <= 0.05, "Insert left a {err:.4} mm kink");

        // The handle sits on the line now, so dragging another one does not trace the click.
        let far = {
            let s = b.step.shared.borrow();
            (0..s.controls.len())
                .max_by(|&i, &j| {
                    s.controls[i]
                        .distance(click)
                        .total_cmp(&s.controls[j].distance(click))
                })
                .unwrap()
        };
        let edge = b.step.shared.borrow().controls[far];
        let to = *b
            .margin()
            .iter()
            .filter(|p| **p != edge)
            .min_by(|p, q| p.distance(edge).total_cmp(&q.distance(edge)))
            .unwrap();
        b.drag(far, to);
        let err = b.worst_off_edge();
        assert!(err <= 0.05, "a later drag left a {err:.4} mm kink");
    }

    #[test]
    fn plain_trace_by_hand_follows_the_ridge_matching_cli() {
        let die =
            dentcraft_design::prepared_tooth(&dentcraft_design::ToothParams::default()).unwrap();
        let tracer = MarginTracer::new(Arc::new(die.mesh.clone())).unwrap();
        let n = die.margin.len();
        let clicks: Vec<DVec3> = (0..4)
            .map(|k| {
                let m = die.margin[k * n / 4];
                let outward = (m - die.axis * m.dot(die.axis)).normalize();
                m - outward * 0.25
            })
            .collect();

        let mut step = MarginStep::new(None);
        step.sync(&Design::default(), Some(t(33)));
        let mut tool = step.tool();
        step.trace_by_hand();
        assert!(!step.card(t(33)).magnetic);
        for &c in &clicks {
            tool.click(&pointer(c));
        }

        let traced_controls = match step.shared.borrow_mut().requests.pop() {
            Some(Request::Trace {
                controls,
                edit: Edit::Manual,
                ..
            }) => controls,
            other => panic!("plain Trace by hand must use Request::Trace, got {other:?}"),
        };
        let gui_margin = tracer.trace(&traced_controls).unwrap();
        let cli_margin = tracer.trace(&clicks).unwrap();
        assert_eq!(gui_margin.points, cli_margin.points);
        for p in &gui_margin.points {
            let r = (p.x * p.x + p.y * p.y).sqrt();
            let err = (r - 4.0).hypot(p.z - 8.0);
            assert!(
                err <= 0.05,
                "plain manual trace strayed {err:.4} mm from the shoulder edge"
            );
        }
    }

    #[test]
    fn margin_tool_claims_ctrl_modifier_for_expert_mode() {
        let step = MarginStep::new(None);
        assert!(step.tool().uses_ctrl());
    }

    #[test]
    fn failed_guide_rollback_removes_failing_guide_not_later_queued_guide() {
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = MarginStep::new(None);
        step.sync(&design, Some(t(33)));
        let mut tool = step.tool();

        step.finish(
            propose_job(),
            margin_of(ring(4.0, 40)),
            &mut design,
            &mut history,
        );
        let seed = DVec3::new(0.0, 0.0, 12.0);
        let g1 = DVec3::new(4.8, 0.0, 7.6);
        let g2 = DVec3::new(-4.8, 0.0, 7.6);
        let g3 = DVec3::new(0.0, 4.8, 7.6);

        // Two quick clicks: job [g1] runs while [g1, g2] is queued.
        tool.click(&pointer(g1));
        tool.click(&pointer(g2));
        step.shared.borrow_mut().requests.clear();
        step.push(job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g1, g2],
                axis: None,
            },
            Edit::Guide,
        ));
        assert_eq!(step.shared.borrow().guides, vec![g1, g2]);

        // Job [g1] fails: rollback restores [] (not [g1]) and drops queued [g1, g2].
        let fail_g1 = job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g1],
                axis: None,
            },
            Edit::Guide,
        );
        step.finish(
            fail_g1,
            Err("guide 1 failed".to_owned()),
            &mut design,
            &mut history,
        );
        assert!(
            step.shared.borrow().guides.is_empty(),
            "failing g1 must be removed, got {:?}",
            step.shared.borrow().guides
        );
        assert_eq!(step.card(t(33)).guides, 0);
        assert!(
            step.waiting.is_empty(),
            "stale queued [g1, g2] job must be dropped"
        );

        // If g1 succeeded, then [g1, g2] fails while [g1, g2, g3] is queued, rollback restores [g1].
        step.finish(
            job(
                JobKind::ProposeGuides {
                    seed,
                    guides: vec![g1],
                    axis: None,
                },
                Edit::Guide,
            ),
            margin_of(ring(4.1, 40)),
            &mut design,
            &mut history,
        );
        tool.click(&pointer(g2));
        tool.click(&pointer(g3));
        step.shared.borrow_mut().requests.clear();
        step.push(job(
            JobKind::ProposeGuides {
                seed,
                guides: vec![g1, g2, g3],
                axis: None,
            },
            Edit::Guide,
        ));
        step.finish(
            job(
                JobKind::ProposeGuides {
                    seed,
                    guides: vec![g1, g2],
                    axis: None,
                },
                Edit::Guide,
            ),
            Err("guide 2 failed".to_owned()),
            &mut design,
            &mut history,
        );
        assert_eq!(step.shared.borrow().guides, vec![g1]);
        assert!(step.waiting.is_empty());
    }

    #[test]
    fn magnetic_click_ignores_stale_hover_snap_from_another_hit() {
        let mut step = MarginStep::new(None);
        step.sync(&Design::default(), Some(t(33)));
        let mut tool = step.tool();
        step.magnetic_trace();

        let p_jaw = DVec3::new(4.0, 0.0, 8.0);
        let p_snapped = DVec3::new(4.2, 0.0, 8.0);
        let p_other_scan = DVec3::new(-3.0, 2.0, 7.5);
        let p_other_point = DVec3::new(0.0, 4.0, 8.0);
        let jaw_hit = SurfaceHit {
            object: 0,
            point: p_jaw,
        };
        step.shared.borrow_mut().hover_snap = Some((jaw_hit, p_snapped));

        // Clicking a different scan (whose tracer was never built) must not reuse jaw's snap.
        tool.click(&Pointer {
            pixel: glam::Vec2::ZERO,
            hit: Some(SurfaceHit {
                object: 1,
                point: p_other_scan,
            }),
            ray: None,
            ctrl: false,
        });
        assert_eq!(step.shared.borrow().waypoints, vec![p_other_scan]);

        // Clicking a different point on the same scan must not reuse the outdated snap either.
        tool.click(&Pointer {
            pixel: glam::Vec2::ZERO,
            hit: Some(SurfaceHit {
                object: 0,
                point: p_other_point,
            }),
            ray: None,
            ctrl: false,
        });
        assert_eq!(
            step.shared.borrow().waypoints,
            vec![p_other_scan, p_other_point]
        );

        // Clicking the exact hit the snap was computed for uses the snapped point.
        tool.click(&Pointer {
            pixel: glam::Vec2::ZERO,
            hit: Some(jaw_hit),
            ray: None,
            ctrl: false,
        });
        assert_eq!(
            step.shared.borrow().waypoints,
            vec![p_other_scan, p_other_point, p_snapped]
        );

        // Hovering an object with no ready tracer clears any previous hover_snap.
        step.shared.borrow_mut().hover_hit = Some(SurfaceHit {
            object: 1,
            point: p_other_scan,
        });
        step.update_hover_preview(&[]);
        assert!(step.shared.borrow().hover_snap.is_none());
    }
}
