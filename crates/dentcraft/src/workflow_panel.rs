//! The floating current-step wizard, with scrolling parameters and fixed navigation.

use dentcraft_case::{Case, ContactAdaptMode, Fdi, PonticBaseKind};
use dentcraft_workflow::{Session, StepId, StepStatus};
use eframe::egui::{
    self, Align, CornerRadius, CursorIcon, FontId, Layout, Margin, Rect, RichText, Sense, Stroke,
    Ui, Vec2, vec2,
};

use crate::anatomy_step::{AnatomyParam, NUDGE_MM};
use crate::app::group_thousands;
use crate::chart::{ON_FILL, kind_color};
use crate::connectors_step::{
    ConnectorRowState, ConnectorsCard, RED_SUMMARY_NOTE, status_color, status_label,
};
use crate::contacts_step::{
    BRUSH_MAX_RADIUS_MM, BRUSH_MIN_RADIUS_MM, ContactParam, ContactsCard, ContactsSubTool,
    DISC_MAX_GAP_MM, DISC_MAX_RADIUS_MM, DISC_MIN_GAP_MM, DISC_MIN_RADIUS_MM, MAP_MAX_MM,
    MAP_MIN_MM, NO_ANTAGONIST, THIN_WARNING, distance_color,
};
use crate::export_step::{ExportCard, format_bytes};
use crate::i18n::tr;
use crate::inner_step::InnerParam;
use crate::pontic_step::{self, CLEARANCE_RANGE, PonticBaseCard};
use crate::theme::{Palette, RADIUS_SM, SIZE_SMALL};
use crate::widgets::{self, Icon, paint_icon, small_button};

/// Shown on every step whose design tools are not built yet.
pub const NOT_YET_NOTE: &str = "Design tools for this step arrive in DentCraft 0.2.";
/// Why the Scans step cannot be completed yet.
pub const NEEDS_RESTORATION: &str = "Add a restoration in the tooth chart to continue.";
pub const NEEDS_JAW_SCAN: &str = "Import an upper or lower jaw scan to continue.";

/// What the user asked the session to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StepAction {
    /// Copy current step parameters, with one undo, to its other or selected teeth.
    ApplyParameters(crate::step_parameters::Scope),
    Next,
    Back,
    Skip,
    GoTo(usize),
    /// Work on this tooth of step `usize` (a chip click).
    Tooth(usize, Fdi),
    /// Propose the margin again from the last click.
    DetectAgain,
    /// Shift the current tooth's margin up or down along the axis by `f64` mm (`G1e`).
    NudgeMargin(f64),
    /// Remove the current tooth's margin.
    ClearMargin,
    /// Run insertion axis, inner surface, anatomy and contacts with defaults (`GEd`).
    DesignWithDefaults,
    /// Stop an active one-click "Design with defaults" run.
    CancelAutoDesign,
    /// Trace the current tooth's margin by hand, point by point.
    TraceByHand,
    /// Trace the current tooth's margin with magnetic curvature-ridge snapping (`G1c`).
    MagneticTrace,
    /// Toggle magnetic ridge snapping while tracing (`G1c`).
    SetMagnetic(bool),
    /// Store the hand-traced margin.
    FinishTrace,
    /// Remove the last waypoint of the hand trace.
    UndoPoint,
    /// Drop the hand-traced margin in progress.
    CancelTrace,
    /// Find the jaw's occlusal plane and midline.
    AutoOrient,
    /// Remove the jaw's orientation.
    ResetOrient,
    /// Search the current tooth's best insertion axis again.
    BestAxis,
    /// Set the current tooth's insertion axis to the reversed view direction.
    AxisFromView,
    /// Toggle sharing one insertion axis across all abutments of a bridge (`G2c`).
    SetBridgeCommonAxis(bool),
    /// Set an inner-surface parameter of the current tooth; `true` while its value is dragged.
    SetInner(InnerParam, f64, bool),
    /// A drag of an inner-surface parameter ended.
    EndInnerDrag,
    /// Remove the current tooth's inner-surface overrides.
    ResetInner,
    /// Remove a single inner-surface parameter override of the current tooth.
    ResetInnerParam(InnerParam),
    /// Turn the section view on or off.
    ToggleSection,
    /// Set an anatomy slider of the current tooth (shown units); `true` while it is dragged.
    SetAnatomy(AnatomyParam, f64, bool),
    /// A drag of an anatomy slider ended.
    EndAnatomyDrag,
    /// Move the current tooth's crown along offset axis `usize` (mesial, facial, occlusal) by
    /// the millimetres given.
    NudgeAnatomy(usize, f64),
    /// Put the current tooth's crown back to the library shape and automatic placement.
    ResetAnatomy,
    /// Pick the pontic's tissue-facing base style.
    SetPonticBaseKind(PonticBaseKind),
    /// Set the pontic's gingiva clearance in millimetres; `true` while it is dragged.
    SetPonticClearance(f64, bool),
    /// A drag of the pontic clearance slider ended.
    EndPonticDrag,
    /// Put the current pontic's base settings back to defaults.
    ResetPonticBase,
    /// Set a contact target of the current tooth in millimetres; `true` while it is dragged.
    SetContact(ContactParam, f64, bool),
    /// A drag of a contact slider ended.
    EndContactDrag,
    /// Choose shape-preserving or plain-cut contact adaptation (`G6a`).
    SetContactMode(ContactAdaptMode),
    /// Switch the interactive viewport tool inside the Contacts step.
    SetContactsSubTool(ContactsSubTool),
    /// Toggle the exclude brush between Paint (`false`) and Erase (`true`) (`G6c`).
    SetExcludeBrushErase(bool),
    /// Set the exclude brush radius in mm (`G6c`).
    SetExcludeBrushRadius(f64),
    /// Clear all painted exclusion regions on the current tooth (`G6c`).
    ClearContactExclusions,
    /// Place the interproximal cutting disc on the mesial (`true`) or distal (`false`) side (`G6d`).
    PlaceContactDisc(bool),
    /// Remove the current tooth's interproximal cutting disc (`G6d`).
    RemoveContactDisc,
    /// Reverse which side of the cutting disc is trimmed (`G6d`).
    FlipContactDisc,
    /// Align the cutting disc plane parallel to the tooth's insertion axis (`G6d`).
    AlignContactDiscAxis,
    /// Set the cutting disc gap in mm (`G6d`); `true` while dragged.
    SetContactDiscGap(f64, bool),
    /// Set the cutting disc radius in mm (`G6d`); `true` while dragged.
    SetContactDiscRadius(f64, bool),
    /// Adapt the current tooth's crown to its neighbours and antagonist.
    AdaptContacts,
    MapReference(crate::contacts_step::MapReference),
    /// Simplify the crowns before writing them (or not).
    SetSimplify(bool),
    /// Rotate exported meshes so each unit's insertion axis aligns with +Z for CAM.
    SetAxisZ(bool),
    /// Pick a folder and write every ready crown into it as STL.
    ExportStl,
    /// Save the open case's ready restorations and JSON sidecars into one ZIP archive.
    ExportZip,
    /// Pick one or more ready `.dentcraft` case files (plus the open case if ready) and bundle
    /// them into one ZIP archive.
    ExportMultiZip,
    /// Open the last export's folder in the system's file browser.
    OpenExportFolder,
}

/// What the Anatomy step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct AnatomyCard {
    pub tooth: Fdi,
    pub pontic: bool,
    pub has_margin: bool,
    pub has_axis: bool,
    /// The tooth's inner surface could not be computed.
    pub inner_failed: bool,
    /// Slider values in [`AnatomyParam::ALL`] order, in shown units.
    pub values: [f64; 6],
    /// Offset along mesial, facial and occlusal, in millimetres.
    pub offset: [f64; 3],
    /// The anatomy differs from the library shape and automatic placement.
    pub adjusted: bool,
    /// Minimum thickness (mm) and thickened area (mm²) of the shown crown.
    pub report: Option<(f64, f64)>,
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    /// Where the crowns come from: the tooth library's folder name or "DentCraft parametric".
    pub library: String,
    /// The tooth library could not be loaded.
    pub library_error: Option<String>,
    /// A note on the tooth's crown: a placement adjustment, the parametric fallback although the
    /// library serves it (and why), or a cervical ledge reduced for a thin material.
    pub library_note: Option<String>,
    pub error: Option<String>,
}

/// Shown for a pontic in the Anatomy step.
pub const PONTIC_NOTE: &str = "Pontics arrive with bridges";

/// What the Inner surface step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct InnerCard {
    pub tooth: Fdi,
    pub has_margin: bool,
    pub has_axis: bool,
    /// Parameter values in [`InnerParam::ALL`] order, in millimetres.
    pub values: [f64; 4],
    /// Material-clamped `[min, max]` ranges in [`InnerParam::ALL`] order, in millimetres.
    pub ranges: [std::ops::RangeInclusive<f64>; 4],
    /// Whether each parameter differs from the material default.
    pub param_overridden: [bool; 4],
    /// The tooth overrides the material.
    pub overridden: bool,
    pub section: bool,
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    pub error: Option<String>,
}

/// Shown for a tooth without an insertion axis in the Inner surface step.
pub const INNER_NEEDS_AXIS: &str = "Set the insertion axis first";

/// What the Insertion axis step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisCard {
    pub tooth: Fdi,
    pub has_margin: bool,
    /// Number of abutments in this tooth's connected bridge (0 for a single unit).
    pub bridge_abutments: usize,
    /// Whether the bridge abutments share one common insertion axis (`G2c`).
    pub bridge_common: bool,
    /// Angle between the axis and the jaw's occlusal direction.
    pub tilt_deg: Option<f64>,
    /// Undercut area and minimum draft of the shown axis.
    pub undercut_mm2: Option<f64>,
    pub min_draft_deg: Option<f64>,
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    pub error: Option<String>,
}

impl AxisCard {
    /// True when the best/current axis leaves essentially zero undercut inside the margin (`G2a`).
    pub fn is_clear(&self) -> bool {
        self.has_margin
            && self.busy.is_none()
            && self.error.is_none()
            && self
                .undercut_mm2
                .is_some_and(|a| a < crate::axis_step::UNDERCUT_CLEAR_MM2)
    }
}

/// Shown for a tooth without a margin in the Insertion axis step.
pub const AXIS_NEEDS_MARGIN: &str = "Trace the margin first";

/// What the Orientation step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct OrientCard {
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    pub error: Option<String>,
    /// A gentle note, such as an estimated front of the arch.
    pub note: Option<String>,
    /// The case has an orientation.
    pub has_frame: bool,
}

/// What the Margin step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct MarginCard {
    pub tooth: Fdi,
    /// Length of the margin, once there is one.
    pub length_mm: Option<f64>,
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    pub error: Option<String>,
    pub can_detect_again: bool,
    /// Waypoints placed so far, while the margin is traced by hand.
    pub waypoints: Option<usize>,
    /// A hand-traced margin is ready to be stored.
    pub can_finish: bool,
    /// What to do next, such as tracing by hand after detection failed (not an error).
    pub note: Option<String>,
    /// A waypoint of the hand trace can be removed with Undo.
    pub can_undo_point: bool,
    /// Magnetic ridge snapping is active while tracing (`G1c`).
    pub magnetic: bool,
    /// Number of extra guide points placed after automatic detection (`G1b`).
    pub guides: usize,
    /// Clicking off the margin on the scan adds a guide point and re-runs detection (`G1b`).
    pub can_guide: bool,
}

/// Hint shown while the margin is traced by hand.
pub const MANUAL_HINT: &str = "Click 4\u{2013}8 points along the finish line around the tooth. The line follows the edge between them.";

/// Hint shown while magnetic tracing is active (`G1c`).
pub const MAGNETIC_HINT: &str = "Click along the finish line: each segment snaps to the sharpest ridge. Hold Ctrl to suspend snapping.";

/// Hint shown until the tooth has a margin.
pub const MARGIN_HINT: &str = "Click the top of the preparation";

/// Call to action shown while the case has no restoration.
pub const ADD_RESTORATION: &str = "Add a restoration in Case setup from the toolbar.";

/// Why the active step cannot be completed yet: the Scans step needs a jaw scan and a
/// restoration to design.
pub fn blocker(step: StepId, has_jaw_scan: bool, has_units: bool) -> Option<&'static str> {
    if step != StepId::Scans {
        None
    } else if !has_jaw_scan {
        Some(NEEDS_JAW_SCAN)
    } else if !has_units {
        Some(NEEDS_RESTORATION)
    } else {
        None
    }
}

pub struct WorkflowView<'a> {
    pub session: &'a Session,
    pub case: &'a Case,
    pub has_jaw_scan: bool,
    pub error: Option<&'a str>,
    /// Tooth the per-tooth step works on.
    pub tooth: Option<Fdi>,
    /// The Margin step's card, when that step is active.
    pub margin: Option<MarginCard>,
    /// Teeth whose margin detection failed and that wait for a hand trace.
    pub needs_trace: &'a [Fdi],
    /// Teeth whose results in the steps with tools are current in this session.
    pub results: &'a ToothResults,
    /// The Orientation step's card, when that step is active.
    pub orient: Option<OrientCard>,
    /// The Insertion axis step's card, when that step is active.
    pub axis: Option<AxisCard>,
    /// The Inner surface step's card, when that step is active.
    pub inner: Option<InnerCard>,
    /// The Anatomy step's card, when that step is active.
    pub anatomy: Option<AnatomyCard>,
    /// The Pontic base step's card, when that step is active.
    pub pontic: Option<PonticBaseCard>,
    /// The Occlusion & contacts step's card, when that step is active.
    pub contacts: Option<ContactsCard>,
    /// The Connectors step's card, when that step is active.
    pub connectors: Option<ConnectorsCard>,
    /// The Finish & export step's card, when that step is active.
    pub export: Option<ExportCard>,
    /// Live stage label when one-click "Design with defaults" is running (`GEd`).
    pub auto_design: Option<&'a str>,
    /// Whether "Design with defaults" can be started from the current step and tooth.
    pub can_auto_design: bool,
}

/// Fixed rectangles keep scrolling content from moving navigation or leaking clicks.
pub fn wizard_rect(viewport: Rect) -> Rect {
    let top = viewport.top() + crate::toolbar::INSET + crate::toolbar::HEIGHT + 10.0;
    Rect::from_min_max(
        egui::pos2(viewport.right() - 320.0, top),
        egui::pos2(viewport.right() - 10.0, viewport.bottom() - 64.0),
    )
}

impl WorkflowView<'_> {
    pub fn show(self, ui: &mut Ui, viewport: Rect) -> Option<StepAction> {
        let panel = wizard_rect(viewport);
        crate::toolbar::floating_panel(ui, panel, ui.scope_id().with("wizard_panel"));
        let p = widgets::palette(ui);
        let content = panel.shrink(12.0);
        let mut action = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
            ui.set_clip_rect(content);
            let (done, total) = self.session.progress();
            let label = if self.session.is_finished() {
                format!("{total} of {total} steps complete")
            } else {
                format!("Step {} of {total}", self.session.current_index() + 1)
            };
            ui.label(RichText::new(label).size(SIZE_SMALL).color(p.text_dim));
            progress_bar(ui, done as f32 / total.max(1) as f32, &p);
            ui.add_space(8.0);
            let body_height = (content.bottom() - 42.0 - ui.cursor().top()).max(1.0);
            egui::ScrollArea::vertical()
                .id_salt("wizard_body")
                .max_height(body_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(step) = self.session.current() {
                        action = active_card(
                            ui,
                            &self,
                            self.session.current_index(),
                            step.id,
                            &step.teeth,
                            &p,
                        );
                    } else {
                        finished_card(ui, total, &p);
                    }
                });
        });
        let footer = Rect::from_min_max(
            egui::pos2(content.left(), content.bottom() - 32.0),
            content.max,
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
            ui.set_clip_rect(footer);
            if let Some(a) = navigation(
                ui,
                self.session,
                self.has_jaw_scan,
                !self.case.units.is_empty(),
            ) {
                action = Some(a);
            }
        });
        action
    }
}

/// Shared by the wizard and context menu so both obey the same workflow gates.
pub fn navigation(
    ui: &mut Ui,
    session: &Session,
    has_jaw_scan: bool,
    has_units: bool,
) -> Option<StepAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        if small_button(ui, "Back", session.current_index() > 0, false).clicked() {
            action = Some(StepAction::Back);
        }
        let step = session.current();
        if step.is_some_and(|s| s.id.is_optional())
            && small_button(ui, "Skip", true, false).clicked()
        {
            action = Some(StepAction::Skip);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let why = step.and_then(|s| blocker(s.id, has_jaw_scan, has_units));
            if small_button(
                ui,
                crate::toolbar::next_label(session),
                step.is_some() && why.is_none(),
                true,
            )
            .on_disabled_hover_text(why.unwrap_or("Every step is done"))
            .clicked()
            {
                action = Some(StepAction::Next);
            }
        });
    });
    action
}

pub fn reachable(session: &Session, index: usize) -> bool {
    session.status(index) == StepStatus::Active || session.clone().go_to(index).is_ok()
}

fn progress_bar(ui: &mut Ui, fraction: f32, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(rect, radius, p.border);
    if fraction > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * fraction.clamp(0.0, 1.0)).max(6.0));
        ui.painter().rect_filled(fill, radius, p.accent);
    }
}

/// How a tooth chip is drawn.
#[derive(Clone, Copy, Debug, Default)]
struct ChipMark {
    /// The tooth the active step works on.
    current: bool,
    /// The step's work on this tooth is done.
    done: bool,
    /// A click picks the tooth.
    clickable: bool,
    /// Margin detection failed on this tooth and it waits for a hand trace.
    needs_trace: bool,
}

/// Teeth whose result in a step with tools exists in this session and still matches the case.
/// The steps keep these results in memory only; an earlier change (margin, axis, material)
/// makes a result stale, and a stale result is left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToothResults {
    /// The Inner surface step built the tooth's inner surface.
    pub inner_surface: Vec<Fdi>,
    /// The Anatomy step built the tooth's crown.
    pub crown: Vec<Fdi>,
    /// The Occlusion & contacts step adapted the tooth's crown, or kept it as built.
    pub contacts: Vec<Fdi>,
}

/// Whether the step has per-tooth tools, so its chips pick the tooth to work on.
fn has_tooth_tools(id: StepId) -> bool {
    matches!(
        id,
        StepId::Margin
            | StepId::InsertionAxis
            | StepId::InnerSurface
            | StepId::Anatomy
            | StepId::PonticBase
            | StepId::Occlusion
    )
}

fn chip_mark(
    id: StepId,
    status: StepStatus,
    tooth: Fdi,
    case: &Case,
    results: &ToothResults,
    current: Option<Fdi>,
    needs_trace: &[Fdi],
) -> ChipMark {
    let tools = has_tooth_tools(id);
    ChipMark {
        needs_trace: id == StepId::Margin && needs_trace.contains(&tooth),
        current: tools && status == StepStatus::Active && current == Some(tooth),
        done: match id {
            StepId::Margin => case
                .design
                .teeth
                .get(&tooth)
                .is_some_and(|d| d.margin.is_some()),
            StepId::InsertionAxis => case
                .design
                .teeth
                .get(&tooth)
                .is_some_and(|d| d.insertion_axis.is_some()),
            StepId::InnerSurface => results.inner_surface.contains(&tooth),
            StepId::Anatomy => results.crown.contains(&tooth),
            StepId::Occlusion => results.contacts.contains(&tooth),
            _ => false,
        },
        clickable: tools && status != StepStatus::Pending,
    }
}

fn chip_font() -> FontId {
    FontId::proportional(SIZE_SMALL - 1.0)
}

/// Room for the tick of a done chip.
const CHIP_TICK: f32 = 10.0;

/// A small chip with a tooth number, tinted with its restoration colour, ringed when it is the
/// current tooth and ticked when its work is done. Returns true when a clickable chip was clicked.
fn tooth_chip(
    ui: &mut Ui,
    step: StepId,
    tooth: Fdi,
    case: &Case,
    mark: ChipMark,
    p: &Palette,
) -> bool {
    // Solid restoration fills with dark numbers read at 4.5:1 or better in both themes.
    let (tint, ink) = case
        .unit(tooth)
        .map_or((p.panel_header, p.text), |u| (kind_color(u.kind), ON_FILL));
    let galley = ui
        .painter()
        .layout_no_wrap(tooth.to_string(), chip_font(), ink);
    let tick = if mark.done { CHIP_TICK } else { 0.0 };
    let size = vec2(galley.size().x + 10.0 + tick, 16.0);
    let sense = if mark.clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut response) = ui.allocate_exact_size(size, sense);
    let radius = CornerRadius::same(RADIUS_SM);
    ui.painter().rect_filled(rect, radius, tint);
    if mark.current || mark.needs_trace {
        // A tooth waiting for its hand trace is ringed in the warning colour.
        let colour = if mark.needs_trace { p.danger } else { p.accent };
        ui.painter().rect_stroke(
            rect.expand(1.5),
            radius,
            Stroke::new(1.5, colour),
            egui::StrokeKind::Outside,
        );
    }
    let text_at = rect.center() - galley.size() * 0.5 - vec2(tick * 0.5, 0.0);
    ui.painter().galley(text_at, galley, ink);
    if mark.done {
        let at = Rect::from_center_size(
            egui::pos2(rect.right() - 3.0 - CHIP_TICK * 0.5, rect.center().y),
            Vec2::splat(9.0),
        );
        paint_icon(ui.painter(), Icon::Check, at, ink);
    }
    if let Some(unit) = case.unit(tooth) {
        let done = if mark.done {
            match step {
                StepId::Margin => " · margin done".to_owned(),
                StepId::InsertionAxis => " · axis set".to_owned(),
                StepId::InnerSurface => " · inner surface built".to_owned(),
                StepId::Anatomy => " · crown built".to_owned(),
                StepId::Occlusion => " · contacts done".to_owned(),
                _ => " · done".to_owned(),
            }
        } else if mark.needs_trace {
            format!(" · {}", tr!("margin-needs-trace"))
        } else {
            String::new()
        };
        response = response.on_hover_text(format!("{tooth} · {}{done}", unit.kind.label()));
    }
    mark.clickable && response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn active_card(
    ui: &mut Ui,
    view: &WorkflowView<'_>,
    index: usize,
    id: StepId,
    teeth: &[Fdi],
    p: &Palette,
) -> Option<StepAction> {
    let session = view.session;
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new(id.title()).heading().color(p.text));
        if id.is_optional() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("Optional").size(SIZE_SMALL).color(p.text_dim));
            });
        }
    });
    ui.label(RichText::new(id.summary()).color(p.text_dim));
    if !teeth.is_empty() {
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            ui.label(RichText::new("Teeth").size(SIZE_SMALL).color(p.text_dim));
            ui.add_space(2.0);
            for &tooth in teeth {
                let mark = chip_mark(
                    id,
                    StepStatus::Active,
                    tooth,
                    view.case,
                    view.results,
                    view.tooth,
                    view.needs_trace,
                );
                if tooth_chip(ui, id, tooth, view.case, mark, p) {
                    action = Some(StepAction::Tooth(index, tooth));
                }
            }
        });
    }
    ui.add_space(4.0);
    let has_units = !view.case.units.is_empty();
    if !has_units {
        ui.label(RichText::new(ADD_RESTORATION).color(p.accent).strong());
        ui.add_space(4.0);
    }
    if let Some(card) = view.margin.as_ref().filter(|_| id == StepId::Margin) {
        if let Some(a) = margin_section(ui, card, view.case, p) {
            action = Some(a);
        }
    } else if let Some(card) = view.orient.as_ref().filter(|_| id == StepId::Orient) {
        if let Some(a) = orient_section(ui, card, p) {
            action = Some(a);
        }
    } else if let Some(card) = view.axis.as_ref().filter(|_| id == StepId::InsertionAxis) {
        let margin_step = session
            .steps()
            .iter()
            .position(|s| s.id == StepId::Margin && s.teeth.contains(&card.tooth));
        if let Some(a) = axis_section(ui, card, margin_step, p) {
            action = Some(a);
        }
    } else if let Some(card) = view.inner.as_ref().filter(|_| id == StepId::InnerSurface) {
        let step = |want: StepId| {
            session
                .steps()
                .iter()
                .position(|s| s.id == want && s.teeth.contains(&card.tooth))
        };
        let (margin_step, axis_step) = (step(StepId::Margin), step(StepId::InsertionAxis));
        if let Some(a) = inner_section(ui, card, margin_step, axis_step, p) {
            action = Some(a);
        }
    } else if let Some(card) = view.anatomy.as_ref().filter(|_| id == StepId::Anatomy) {
        let step = |want: StepId| {
            session
                .steps()
                .iter()
                .position(|s| s.id == want && s.teeth.contains(&card.tooth))
        };
        let steps = [
            step(StepId::Margin),
            step(StepId::InsertionAxis),
            step(StepId::InnerSurface),
        ];
        if let Some(a) = anatomy_section(ui, card, steps, p) {
            action = Some(a);
        }
    } else if let Some(card) = view.pontic.as_ref().filter(|_| id == StepId::PonticBase) {
        if let Some(a) = pontic_base_section(ui, card, p) {
            action = Some(a);
        }
    } else if let Some(card) = view.contacts.as_ref().filter(|_| id == StepId::Occlusion) {
        let anatomy_step = session
            .steps()
            .iter()
            .position(|s| s.id == StepId::Anatomy && s.teeth.contains(&card.tooth));
        if let Some(a) = contacts_section(ui, card, anatomy_step, p) {
            action = Some(a);
        }
    } else if let Some(card) = view
        .connectors
        .as_ref()
        .filter(|_| id == StepId::Connectors)
    {
        connectors_section(ui, card, p);
    } else if let Some(card) = view.export.as_ref().filter(|_| id == StepId::Finish) {
        if let Some(a) = export_section(ui, card, p) {
            action = Some(a);
        }
    } else {
        let note = if id == StepId::Scans {
            if view.has_jaw_scan {
                "Jaw scan loaded. Check each scan's role in Case setup (toolbar)."
            } else {
                NEEDS_JAW_SCAN
            }
        } else {
            NOT_YET_NOTE
        };
        note_box(ui, note, p);
    }
    if let Some(stage) = view.auto_design {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(p.panel)
            .stroke(Stroke::new(1.0, p.accent))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    ui.label(
                        RichText::new(format!("Design with defaults: {stage}"))
                            .size(SIZE_SMALL)
                            .color(p.text)
                            .strong(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_button(ui, "Cancel", true, false)
                            .on_hover_text("Stop automatic design and keep work completed so far")
                            .clicked()
                        {
                            action = Some(StepAction::CancelAutoDesign);
                        }
                    });
                });
            });
    } else if view.can_auto_design {
        ui.add_space(6.0);
        if small_button(ui, "Design with defaults", true, true)
            .on_hover_text(
                "Run insertion axis, inner surface, anatomy and contacts using the active material's defaults",
            )
            .clicked()
        {
            action = Some(StepAction::DesignWithDefaults);
        }
    }
    let targets = crate::step_parameters::targets(view.case, session, view.tooth, None);
    if !targets.is_empty() {
        ui.add_space(6.0);
        if small_button(
            ui,
            &format!("Apply to {} other teeth", targets.len()),
            true,
            false,
        )
        .on_hover_text(format!(
                "Copy {} from the current tooth, then review changed teeth with Next. Undo reverts the whole group.",
            crate::step_parameters::label(id).unwrap_or("settings")
        ))
        .clicked()
        {
            action = Some(StepAction::ApplyParameters(
                crate::step_parameters::Scope::Step,
            ));
        }
    }
    if let Some(error) = view.error {
        ui.label(
            RichText::new(error)
                .size(SIZE_SMALL)
                .color(p.text_dim)
                .italics(),
        );
    }
    action
}

/// The Margin step's tooth, hint, length, busy state, error and commands.
fn margin_section(ui: &mut Ui, card: &MarginCard, case: &Case, p: &Palette) -> Option<StepAction> {
    let mut action = None;
    let has_margin = case
        .design
        .teeth
        .get(&card.tooth)
        .is_some_and(|d| d.margin.is_some());
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Tooth {}", card.tooth))
                        .strong()
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(busy) = card.busy {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    } else if let Some(length) = card.length_mm {
                        ui.label(
                            RichText::new(format!("{} mm", widgets::fmt_mm(length, 2)))
                                .color(p.text)
                                .strong(),
                        );
                        ui.label(RichText::new("Length").size(SIZE_SMALL).color(p.text_dim));
                    }
                });
            });
            let hint = if card.waypoints.is_some() {
                if card.magnetic {
                    MAGNETIC_HINT
                } else {
                    MANUAL_HINT
                }
            } else if has_margin && card.can_guide {
                "Drag a point along the surface. Click the scan to add a guide point, or click the line to add a handle."
            } else if has_margin {
                "Drag a point along the surface. Click the line to add a point; Delete removes one."
            } else {
                MARGIN_HINT
            };
            if let Some(note) = &card.note {
                // Detection failed: the one sentence on what to do replaces the hint.
                ui.label(RichText::new(note).size(SIZE_SMALL).color(p.text).strong());
            } else {
                ui.label(RichText::new(hint).size(SIZE_SMALL).color(p.text_dim));
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
            if let Some(count) = card.waypoints {
                let noun = if count == 1 { "waypoint" } else { "waypoints" };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{count} {noun}"))
                            .size(SIZE_SMALL)
                            .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut mag = card.magnetic;
                        if ui
                            .checkbox(&mut mag, "Magnetic snap")
                            .on_hover_text(
                                "Snap each traced segment to the strongest curvature ridge nearby (hold Ctrl to suspend)",
                            )
                            .changed()
                        {
                            action = Some(StepAction::SetMagnetic(mag));
                        }
                    });
                });
            } else if card.guides > 0 {
                let noun = if card.guides == 1 {
                    "guide point"
                } else {
                    "guide points"
                };
                ui.label(
                    RichText::new(format!("{} {noun}", card.guides))
                        .size(SIZE_SMALL)
                        .color(p.text),
                );
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                if card.waypoints.is_some() {
                    if small_button(ui, &tr!("margin-close"), card.can_finish, true)
                        .on_hover_text(tr!("margin-close-tip"))
                        .clicked()
                    {
                        action = Some(StepAction::FinishTrace);
                    }
                    if small_button(ui, &tr!("margin-undo-point"), card.can_undo_point, false)
                        .on_hover_text(tr!("margin-undo-point-tip"))
                        .clicked()
                    {
                        action = Some(StepAction::UndoPoint);
                    }
                    if small_button(ui, "Cancel", true, false)
                        .on_hover_text("Drop the trace (Escape)")
                        .clicked()
                    {
                        action = Some(StepAction::CancelTrace);
                    }
                } else {
                    if small_button(ui, "Magnetic trace", true, false)
                        .on_hover_text(
                            "Trace segments that snap to the sharpest curvature ridge (hold Ctrl to suspend)",
                        )
                        .clicked()
                    {
                        action = Some(StepAction::MagneticTrace);
                    }
                    if small_button(ui, "Trace by hand", true, false)
                        .on_hover_text(
                            "Click points along the finish line; the line follows the edge between them",
                        )
                        .clicked()
                    {
                        action = Some(StepAction::TraceByHand);
                    }
                }
                if small_button(ui, "Detect again", card.can_detect_again, false)
                    .on_hover_text("Propose the margin again from the last click")
                    .on_disabled_hover_text(MARGIN_HINT)
                    .clicked()
                {
                    action = Some(StepAction::DetectAgain);
                }
                if small_button(ui, "Clear", has_margin, false)
                    .on_hover_text("Remove this tooth's margin")
                    .clicked()
                {
                    action = Some(StepAction::ClearMargin);
                }
            });
            if has_margin && card.waypoints.is_none() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        RichText::new("Shift line")
                            .size(SIZE_SMALL)
                            .color(p.text_dim),
                    );
                    let step = crate::margin_step::MARGIN_NUDGE_MM;
                    if small_button(ui, "\u{2212}0.05 mm", card.busy.is_none(), false)
                        .on_hover_text("Move the whole margin down 0.05 mm (-)")
                        .clicked()
                    {
                        action = Some(StepAction::NudgeMargin(-step));
                    }
                    if small_button(ui, "+0.05 mm", card.busy.is_none(), false)
                        .on_hover_text("Move the whole margin up 0.05 mm (+)")
                        .clicked()
                    {
                        action = Some(StepAction::NudgeMargin(step));
                    }
                });
            }
        });
    action
}

/// The Insertion axis step's tooth, values, undercut legend, busy state, error and commands.
fn axis_section(
    ui: &mut Ui,
    card: &AxisCard,
    margin_step: Option<usize>,
    p: &Palette,
) -> Option<StepAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Tooth {}", card.tooth))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = card.busy {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            if !card.has_margin {
                ui.label(
                    RichText::new(AXIS_NEEDS_MARGIN)
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                if let Some(index) = margin_step
                    && small_button(ui, "Margin step", true, true)
                        .on_hover_text("Open the Margin step on this tooth")
                        .clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
                return;
            }
            let value = |ui: &mut Ui, name: &str, text: Option<String>| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let text = text.unwrap_or_else(|| "\u{2013}".to_owned());
                        ui.label(RichText::new(text).color(p.text).strong());
                    });
                });
            };
            let degrees = |d: f64| format!("{}\u{b0}", widgets::fmt_mm(d, 1));
            value(ui, "Tilt from occlusal", card.tilt_deg.map(degrees));
            value(
                ui,
                "Undercut area",
                card.undercut_mm2
                    .map(|a| format!("{} mm\u{b2}", widgets::fmt_mm(a, 2))),
            );
            value(ui, "Min draft", card.min_draft_deg.map(degrees));
            undercut_legend(ui, p);
            if card.is_clear() {
                ui.label(
                    RichText::new("No undercuts inside the margin \u{2014} ready to continue.")
                        .size(SIZE_SMALL)
                        .color(p.accent)
                        .strong(),
                );
            }
            ui.label(
                RichText::new("Drag the arrow tip to tilt the axis.")
                    .size(SIZE_SMALL)
                    .color(p.text_dim),
            );
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
            if card.bridge_abutments >= 2 {
                let mut shared = card.bridge_common;
                if ui
                    .checkbox(
                        &mut shared,
                        format!("One axis for bridge ({} abutments)", card.bridge_abutments),
                    )
                    .on_hover_text(
                        "Share one insertion axis across all abutments (uncheck for 5-axis milling or printing)",
                    )
                    .changed()
                {
                    action = Some(StepAction::SetBridgeCommonAxis(shared));
                }
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if small_button(ui, "Best axis", card.busy.is_none(), true)
                    .on_hover_text("Find the axis with the least undercut and the most draft")
                    .clicked()
                {
                    action = Some(StepAction::BestAxis);
                }
                if small_button(ui, "From view", true, false)
                    .on_hover_text("Insert along the direction you are looking from")
                    .clicked()
                {
                    action = Some(StepAction::AxisFromView);
                }
            });
        });
    action
}

/// The Inner surface step's tooth, parameters, section toggle, busy state, error and commands.
fn inner_section(
    ui: &mut Ui,
    card: &InnerCard,
    margin_step: Option<usize>,
    axis_step: Option<usize>,
    p: &Palette,
) -> Option<StepAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Tooth {}", card.tooth))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = card.busy {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            let missing = if !card.has_margin {
                Some((AXIS_NEEDS_MARGIN, "Margin step", margin_step))
            } else if !card.has_axis {
                Some((INNER_NEEDS_AXIS, "Insertion axis step", axis_step))
            } else {
                None
            };
            if let Some((hint, button, index)) = missing {
                ui.label(RichText::new(hint).size(SIZE_SMALL).color(p.text_dim));
                if let Some(index) = index
                    && small_button(ui, button, true, true).clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
                return;
            }
            for (idx, (param, &value)) in InnerParam::ALL.into_iter().zip(&card.values).enumerate()
            {
                let edited = card.param_overridden[idx];
                ui.horizontal(|ui| {
                    let label = if edited {
                        RichText::new(format!("• {}", param.name()))
                            .size(SIZE_SMALL)
                            .color(p.accent)
                            .strong()
                    } else {
                        RichText::new(param.name())
                            .size(SIZE_SMALL)
                            .color(p.text_dim)
                    };
                    ui.label(label);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if edited
                            && small_button(ui, "\u{21ba}", true, false)
                                .on_hover_text(format!(
                                    "Reset {} to material default",
                                    param.name().to_lowercase()
                                ))
                                .clicked()
                        {
                            action = Some(StepAction::ResetInnerParam(param));
                        }
                        let mut v = value;
                        let step = 10f64.powi(-(param.decimals() as i32));
                        let r = ui.add(
                            egui::DragValue::new(&mut v)
                                .range(card.ranges[idx].clone())
                                .speed(step)
                                .fixed_decimals(param.decimals())
                                .suffix(" mm"),
                        );
                        if r.changed() {
                            action = Some(StepAction::SetInner(param, v, r.dragged()));
                        } else if r.drag_stopped() {
                            action = Some(StepAction::EndInnerDrag);
                        }
                    });
                });
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
                if let Some(index) = axis_step
                    && small_button(ui, "Insertion axis step", true, false)
                        .on_hover_text("Open the Insertion axis step on this tooth")
                        .clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if small_button(ui, "Reset to material", card.overridden, false)
                    .on_hover_text("Use the material's cement gap and seal")
                    .clicked()
                {
                    action = Some(StepAction::ResetInner);
                }
                let mut on = card.section;
                if ui
                    .checkbox(&mut on, "Section")
                    .on_hover_text("Cut the view through the preparation along the axis")
                    .changed()
                {
                    action = Some(StepAction::ToggleSection);
                }
            });
        });
    action
}

/// The Anatomy step's card. `steps` are the indices of the Margin, Insertion axis and Inner
/// surface steps for the tooth, for the buttons to a missing step.
fn anatomy_section(
    ui: &mut Ui,
    card: &AnatomyCard,
    steps: [Option<usize>; 3],
    p: &Palette,
) -> Option<StepAction> {
    let mut action = None;
    let [margin_step, axis_step, inner_step] = steps;
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Tooth {}", card.tooth))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = card.busy.filter(|_| !card.pontic) {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            ui.label(
                RichText::new(format!("Crowns from: {}", card.library))
                    .size(SIZE_SMALL)
                    .color(p.text_dim),
            );
            if let Some(error) = &card.library_error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
            if let Some(note) = &card.library_note {
                ui.label(RichText::new(note).size(SIZE_SMALL).color(p.accent));
            }
            if card.pontic {
                ui.label(
                    RichText::new(PONTIC_NOTE)
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                return;
            }
            let missing = if !card.has_margin {
                Some((AXIS_NEEDS_MARGIN, "Margin step", margin_step))
            } else if !card.has_axis {
                Some((INNER_NEEDS_AXIS, "Insertion axis step", axis_step))
            } else {
                None
            };
            if let Some((hint, button, index)) = missing {
                ui.label(RichText::new(hint).size(SIZE_SMALL).color(p.text_dim));
                if let Some(index) = index
                    && small_button(ui, button, true, true).clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
                return;
            }
            ui.spacing_mut().slider_width = (ui.available_width() - 150.0).max(60.0);
            for (param, &value) in AnatomyParam::ALL.into_iter().zip(&card.values) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(param.name())
                            .size(SIZE_SMALL)
                            .color(p.text_dim),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut v = value;
                        let r = ui.add(
                            egui::Slider::new(&mut v, param.range())
                                .step_by(1.0)
                                .fixed_decimals(0)
                                .suffix(param.unit()),
                        );
                        if r.changed() {
                            action = Some(StepAction::SetAnatomy(param, v, r.dragged()));
                        } else if r.drag_stopped() {
                            action = Some(StepAction::EndAnatomyDrag);
                        }
                    });
                });
            }
            let axes = [
                ("Mesial", "Distal", "Mesial"),
                ("Facial", "Lingual", "Facial"),
                ("Occlusal", "Cervical", "Occlusal"),
            ];
            for (axis, ((name, minus, plus), &value)) in axes.iter().zip(&card.offset).enumerate() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{name} offset"))
                            .size(SIZE_SMALL)
                            .color(p.text_dim),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_button(ui, "+", true, false)
                            .on_hover_text(format!("{plus} {NUDGE_MM:.1} mm"))
                            .clicked()
                        {
                            action = Some(StepAction::NudgeAnatomy(axis, NUDGE_MM));
                        }
                        ui.label(
                            RichText::new(format!("{} mm", widgets::fmt_signed(value, 1)))
                                .size(SIZE_SMALL)
                                .color(p.text),
                        );
                        if small_button(ui, "\u{2212}", true, false)
                            .on_hover_text(format!("{minus} {NUDGE_MM:.1} mm"))
                            .clicked()
                        {
                            action = Some(StepAction::NudgeAnatomy(axis, -NUDGE_MM));
                        }
                    });
                });
            }
            if let Some((thickness, area)) = card.report {
                let rows = [
                    (
                        "Min thickness",
                        format!("{} mm", widgets::fmt_mm(thickness, 3)),
                    ),
                    (
                        "Thickened",
                        format!("{} mm\u{b2}", widgets::fmt_mm(area, 1)),
                    ),
                ];
                for (name, text) in rows {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(text).color(p.text).strong());
                        });
                    });
                }
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
                if card.inner_failed
                    && let Some(index) = inner_step
                    && small_button(ui, "Inner surface step", true, false)
                        .on_hover_text("Open the Inner surface step on this tooth")
                        .clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
            }
            if small_button(ui, "Reset", card.adjusted, false)
                .on_hover_text("Back to the library shape and the automatic placement")
                .clicked()
            {
                action = Some(StepAction::ResetAnatomy);
            }
        });
    action
}

/// The Pontic base step's card: base type, gingiva clearance, measured distances and Reset.
fn pontic_base_section(ui: &mut Ui, card: &PonticBaseCard, p: &Palette) -> Option<StepAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Tooth {}", card.tooth))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = card.busy {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Base type").size(SIZE_SMALL).color(p.text_dim));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt(("pontic_base_type", card.tooth))
                        .selected_text(card.kind.label())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for kind in PonticBaseKind::ALL {
                                if ui
                                    .selectable_label(kind == card.kind, kind.label())
                                    .clicked()
                                {
                                    action = Some(StepAction::SetPonticBaseKind(kind));
                                }
                            }
                        });
                });
            });
            ui.label(
                RichText::new(pontic_step::base_type_hint(card.kind))
                    .size(SIZE_SMALL)
                    .color(p.text_dim),
            );
            ui.spacing_mut().slider_width = (ui.available_width() - 150.0).max(60.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Gingiva clearance")
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut v = card.clearance;
                    let r = ui
                        .add(
                            egui::Slider::new(&mut v, CLEARANCE_RANGE)
                                .step_by(0.01)
                                .fixed_decimals(2)
                                .suffix(" mm"),
                        )
                        .on_hover_text(
                            "Signed distance to the gingiva: negative presses slightly into tissue, positive leaves a gap",
                        );
                    if r.changed() {
                        action = Some(StepAction::SetPonticClearance(v, r.dragged()));
                    } else if r.drag_stopped() {
                        action = Some(StepAction::EndPonticDrag);
                    }
                });
            });
            if card.kind == PonticBaseKind::Sanitary {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Target gap").size(SIZE_SMALL).color(p.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} mm", widgets::fmt_mm(card.target_gap, 2)))
                                .color(p.text)
                                .strong(),
                        );
                    });
                });
            }
            if let Some(report) = &card.report {
                let mean_label = if card.kind == PonticBaseKind::Sanitary {
                    "Underside mean"
                } else {
                    "Contact mean"
                };
                for (name, val) in [
                    ("Min distance", report.min_distance),
                    (mean_label, report.mean_contact_distance),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{} mm", widgets::fmt_signed(val, 3)))
                                    .color(p.text)
                                    .strong(),
                            );
                        });
                    });
                }
                if report.max_shortfall > 0.05 {
                    ui.label(
                        RichText::new(format!(
                            "Shortfall: {} mm below target",
                            widgets::fmt_mm(report.max_shortfall, 2)
                        ))
                        .size(SIZE_SMALL)
                        .color(p.danger),
                    );
                }
            }
            if !card.has_jaw_scan {
                ui.label(
                    RichText::new("Load a jaw scan for this arch to shape the pontic base.")
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
            if small_button(ui, "Reset", card.adjusted, false)
                .on_hover_text("Back to default pontic base type and 0.00 mm clearance")
                .clicked()
            {
                action = Some(StepAction::ResetPonticBase);
            }
        });
    action
}

/// The Occlusion & contacts step's card. `anatomy_step` is the Anatomy step's index for the
/// tooth, for the button to a missing crown.
fn contacts_section(
    ui: &mut Ui,
    card: &ContactsCard,
    anatomy_step: Option<usize>,
    p: &Palette,
) -> Option<StepAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Tooth {}", card.tooth))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = card.busy {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            if !card.has_crown {
                ui.label(
                    RichText::new("This tooth has no crown yet.")
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                if let Some(index) = anatomy_step
                    && small_button(ui, "Anatomy step", true, true).clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("Mode").size(SIZE_SMALL).color(p.text_dim));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_button(
                        ui,
                        "Plain cut",
                        true,
                        card.mode == ContactAdaptMode::PlainCut,
                    )
                    .on_hover_text(
                        "Trim only the intersecting or over-close area directly to the target",
                    )
                    .clicked()
                    {
                        action = Some(StepAction::SetContactMode(ContactAdaptMode::PlainCut));
                    }
                    if small_button(
                        ui,
                        "Shape-preserving",
                        true,
                        card.mode == ContactAdaptMode::ShapePreserving,
                    )
                    .on_hover_text(
                        "Smoothly deform surrounding morphology around each contact",
                    )
                    .clicked()
                    {
                        action = Some(StepAction::SetContactMode(
                            ContactAdaptMode::ShapePreserving,
                        ));
                    }
                });
            });
            ui.spacing_mut().slider_width = (ui.available_width() - 150.0).max(60.0);
            for (param, &value) in ContactParam::ALL.into_iter().zip(&card.values) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(param.name())
                            .size(SIZE_SMALL)
                            .color(p.text_dim),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut v = value;
                        let r = ui.add(
                            egui::Slider::new(&mut v, param.range())
                                .step_by(0.01)
                                .fixed_decimals(2)
                                .suffix(" mm"),
                        );
                        if r.changed() {
                            action = Some(StepAction::SetContact(param, v, r.dragged()));
                        } else if r.drag_stopped() {
                            action = Some(StepAction::EndContactDrag);
                        }
                    });
                });
            }
            if !card.antagonist {
                ui.label(
                    RichText::new(NO_ANTAGONIST)
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
            }
            if small_button(ui, "Adapt", card.busy.is_none(), true)
                .on_hover_text("Adapt the crown to its neighbours and the antagonist")
                .clicked()
            {
                action = Some(StepAction::AdaptContacts);
            }
            if card.outdated {
                ui.label(
                    RichText::new("Outdated \u{2014} press Adapt")
                        .size(SIZE_SMALL)
                        .color(p.accent),
                );
            }
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (tool, label, tip) in [
                    (
                        ContactsSubTool::Inspect,
                        "Inspect",
                        "Inspect the distance map and orbit freely",
                    ),
                    (
                        ContactsSubTool::ExcludeBrush,
                        "Exclude brush",
                        "Paint regions on the crown that adaptation must not change",
                    ),
                    (
                        ContactsSubTool::CuttingDisc,
                        "Cutting disc",
                        "Place and drag an interproximal cutting disc plane",
                    ),
                ] {
                    if small_button(ui, label, true, card.sub_tool == tool)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        action = Some(StepAction::SetContactsSubTool(tool));
                    }
                }
            });
            match card.sub_tool {
                ContactsSubTool::Inspect => {
                    if card.exclusion_count > 0 {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} excluded region{} (green)",
                                    card.exclusion_count,
                                    if card.exclusion_count == 1 { "" } else { "s" }
                                ))
                                .size(SIZE_SMALL)
                                .color(p.text_dim),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if small_button(ui, "Clear", true, false)
                                    .on_hover_text("Clear painted exclusion regions")
                                    .clicked()
                                {
                                    action = Some(StepAction::ClearContactExclusions);
                                }
                            });
                        });
                    }
                    if let Some(disc) = card.disc {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Cutting disc active (gap {} mm)",
                                    widgets::fmt_mm(disc.gap, 2)
                                ))
                                .size(SIZE_SMALL)
                                .color(p.text_dim),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if small_button(ui, "Remove", true, false)
                                    .on_hover_text("Remove the interproximal cutting disc")
                                    .clicked()
                                {
                                    action = Some(StepAction::RemoveContactDisc);
                                }
                            });
                        });
                    }
                }
                ContactsSubTool::ExcludeBrush => {
                    ui.label(
                        RichText::new(
                            "Drag on the crown to exclude regions (hold Shift to erase).",
                        )
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if small_button(ui, "Paint", true, !card.brush_erase)
                            .on_hover_text("Mark crown regions to protect from adaptation")
                            .clicked()
                        {
                            action = Some(StepAction::SetExcludeBrushErase(false));
                        }
                        if small_button(ui, "Erase", true, card.brush_erase)
                            .on_hover_text("Remove painted exclusion marks")
                            .clicked()
                        {
                            action = Some(StepAction::SetExcludeBrushErase(true));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if small_button(ui, "Clear", card.exclusion_count > 0, false)
                                .on_hover_text("Remove all painted exclusion regions on this tooth")
                                .clicked()
                            {
                                action = Some(StepAction::ClearContactExclusions);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Brush radius")
                                .size(SIZE_SMALL)
                                .color(p.text_dim),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let mut r = card.brush_radius;
                            if ui
                                .add(
                                    egui::Slider::new(
                                        &mut r,
                                        BRUSH_MIN_RADIUS_MM..=BRUSH_MAX_RADIUS_MM,
                                    )
                                    .step_by(0.1)
                                    .fixed_decimals(1)
                                    .suffix(" mm"),
                                )
                                .changed()
                            {
                                action = Some(StepAction::SetExcludeBrushRadius(r));
                            }
                        });
                    });
                    if card.exclusion_count > 0 {
                        ui.label(
                            RichText::new(format!(
                                "{} protected region{} painted (shown in green)",
                                card.exclusion_count,
                                if card.exclusion_count == 1 { "" } else { "s" }
                            ))
                            .size(SIZE_SMALL)
                            .color(p.text_dim),
                        );
                    }
                }
                ContactsSubTool::CuttingDisc => {
                    ui.label(
                        RichText::new(
                            "Drag the disc centre to slide the plane, or the arrow tip to tilt it.",
                        )
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                        if small_button(ui, "Mesial", true, false)
                            .on_hover_text("Place the cutting disc at the mesial contact")
                            .clicked()
                        {
                            action = Some(StepAction::PlaceContactDisc(true));
                        }
                        if small_button(ui, "Distal", true, false)
                            .on_hover_text("Place the cutting disc at the distal contact")
                            .clicked()
                        {
                            action = Some(StepAction::PlaceContactDisc(false));
                        }
                        if card.disc.is_some() {
                            if small_button(ui, "Flip", true, false)
                                .on_hover_text("Reverse which side of the disc plane is trimmed")
                                .clicked()
                            {
                                action = Some(StepAction::FlipContactDisc);
                            }
                            if small_button(ui, "Align axis", true, false)
                                .on_hover_text("Align the disc plane parallel to the insertion axis")
                                .clicked()
                            {
                                action = Some(StepAction::AlignContactDiscAxis);
                            }
                            if small_button(ui, "Remove", true, false)
                                .on_hover_text("Remove the interproximal cutting disc")
                                .clicked()
                            {
                                action = Some(StepAction::RemoveContactDisc);
                            }
                        }
                    });
                    if let Some(disc) = card.disc {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Disc gap")
                                    .size(SIZE_SMALL)
                                    .color(p.text_dim),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let mut g = disc.gap;
                                let r = ui.add(
                                    egui::Slider::new(&mut g, DISC_MIN_GAP_MM..=DISC_MAX_GAP_MM)
                                        .step_by(0.01)
                                        .fixed_decimals(2)
                                        .suffix(" mm"),
                                );
                                if r.changed() {
                                    action = Some(StepAction::SetContactDiscGap(g, r.dragged()));
                                } else if r.drag_stopped() {
                                    action = Some(StepAction::EndContactDrag);
                                }
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Disc radius")
                                    .size(SIZE_SMALL)
                                    .color(p.text_dim),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let mut rad = disc.radius;
                                let r = ui.add(
                                    egui::Slider::new(
                                        &mut rad,
                                        DISC_MIN_RADIUS_MM..=DISC_MAX_RADIUS_MM,
                                    )
                                    .step_by(0.5)
                                    .fixed_decimals(1)
                                    .suffix(" mm"),
                                );
                                if r.changed() {
                                    action =
                                        Some(StepAction::SetContactDiscRadius(rad, r.dragged()));
                                } else if r.drag_stopped() {
                                    action = Some(StepAction::EndContactDrag);
                                }
                            });
                        });
                        if small_button(ui, "Trim with disc", card.busy.is_none(), true)
                            .on_hover_text("Apply contact adaptation and trim along the disc plane")
                            .clicked()
                        {
                            action = Some(StepAction::AdaptContacts);
                        }
                    }
                }
            }
            if let Some(report) = &card.report {
                let mm = |v: Option<f64>, none: &str| {
                    v.map_or_else(
                        || none.to_owned(),
                        |v| format!("{} mm", widgets::fmt_mm(v, 3)),
                    )
                };
                let mut rows = vec![
                    ("Mesial contact", mm(report.mesial, "no neighbour"), report.mesial.is_some_and(|v| ContactParam::Proximal.needs_review(v, card.values[0]))),
                    ("Distal contact", mm(report.distal, "no neighbour"), report.distal.is_some_and(|v| ContactParam::Proximal.needs_review(v, card.values[0]))),
                    (
                        "Min occlusal distance",
                        mm(report.occlusal, "no antagonist"),
                        report.occlusal.is_some_and(|v| ContactParam::Occlusal.needs_review(v, card.values[1])),
                    ),
                ];
                if let Some(disc_clear) = report.disc_clearance {
                    let review = card.disc.is_some_and(|d| {
                        disc_clear < d.gap - dentcraft_design::CONTACT_TOLERANCE_MM
                    });
                    rows.push((
                        "Disc clearance",
                        format!("{} mm", widgets::fmt_mm(disc_clear, 3)),
                        review,
                    ));
                }
                rows.push((
                    "Moved area",
                    format!("{} mm\u{b2}", widgets::fmt_mm(report.moved_area, 1)),
                    false,
                ));
                for (name, text, review) in rows {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if review {
                                ui.label(RichText::new(format!("Review · {text}")).color(p.danger).strong())
                                    .on_hover_text("The measured distance is outside the selected target. Inspect this surface in the distance map.");
                            } else {
                                ui.label(RichText::new(text).color(p.text).strong());
                            }
                        });
                    });
                }
                if !report.thickness_ok {
                    ui.label(RichText::new(THIN_WARNING).size(SIZE_SMALL).color(p.danger));
                }
            }
            egui::ComboBox::from_label("Map reference")
                .selected_text(card.reference.label())
                .show_ui(ui, |ui| {
                    for reference in crate::contacts_step::MapReference::OPTIONS {
                        if ui
                            .selectable_label(reference == card.reference, reference.label())
                            .clicked()
                        {
                            action = Some(StepAction::MapReference(reference));
                        }
                    }
                });
            match card.map_available {
                Some(true) => distance_legend(ui, p),
                Some(false) => {
                    ui.weak("No reference surface near this crown");
                }
                None => {}
            }
            if let Some(note) = &card.note {
                ui.label(RichText::new(note).size(SIZE_SMALL).color(p.text_dim));
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
        });
    action
}

/// The Connectors step's card: per-connector cross-section area vs the material minimum with a
/// green / amber / red indicator. Red warnings stay visible and never block continuing.
fn connectors_section(ui: &mut Ui, card: &ConnectorsCard, p: &Palette) {
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Material minimum")
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(busy) = card.busy {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{} mm\u{b2}",
                                widgets::fmt_mm(card.min_area_mm2, 1)
                            ))
                            .color(p.text)
                            .strong(),
                        );
                    }
                });
            });
            ui.label(
                RichText::new(&card.material_name)
                    .size(SIZE_SMALL)
                    .color(p.text_dim),
            );
            if card.rows.is_empty() {
                ui.label(
                    RichText::new("No connectors defined in this case.")
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
            }
            for row in &card.rows {
                let state_color = status_color(row.state, p);
                let border_color = match row.state {
                    ConnectorRowState::Measured(
                        dentcraft_design::ConnectorStatus::BelowMinimum,
                    )
                    | ConnectorRowState::Error => p.danger.gamma_multiply(0.55),
                    ConnectorRowState::Measured(dentcraft_design::ConnectorStatus::Marginal) => {
                        p.warning.gamma_multiply(0.45)
                    }
                    _ => p.border,
                };
                egui::Frame::new()
                    .fill(p.panel_header)
                    .stroke(Stroke::new(1.0, border_color))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 4.0, state_color);
                            ui.label(
                                RichText::new(format!(
                                    "Connector {}\u{2013}{}",
                                    row.connector.a, row.connector.b
                                ))
                                .strong()
                                .color(p.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(status_label(row.state))
                                        .size(SIZE_SMALL)
                                        .color(state_color)
                                        .strong(),
                                );
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Min area").size(SIZE_SMALL).color(p.text_dim));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "(min {} mm\u{b2})",
                                        widgets::fmt_mm(row.min_area_mm2, 1)
                                    ))
                                    .size(SIZE_SMALL)
                                    .color(p.text_dim),
                                );
                                let area_text = match row.area_mm2 {
                                    Some(area) => {
                                        format!("{} mm\u{b2}", widgets::fmt_mm(area, 1))
                                    }
                                    None => "\u{2013}".to_owned(),
                                };
                                ui.label(
                                    RichText::new(area_text)
                                        .color(if row.area_mm2.is_some() {
                                            state_color
                                        } else {
                                            p.text_dim
                                        })
                                        .strong(),
                                );
                            });
                        });
                        if let Some(note) = &row.note {
                            let note_color = match row.state {
                                ConnectorRowState::Measured(
                                    dentcraft_design::ConnectorStatus::BelowMinimum,
                                )
                                | ConnectorRowState::Error => p.danger,
                                ConnectorRowState::Measured(
                                    dentcraft_design::ConnectorStatus::Marginal,
                                ) => p.warning,
                                _ => p.text_dim,
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(note).size(SIZE_SMALL).color(note_color),
                                )
                                .wrap(),
                            );
                        }
                    });
            }
            if card.has_below_minimum() {
                egui::Frame::new()
                    .fill(p.danger.gamma_multiply(0.08))
                    .stroke(Stroke::new(1.0, p.danger.gamma_multiply(0.5)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
                            paint_icon(
                                ui.painter(),
                                Icon::Warning,
                                Rect::from_center_size(rect.center(), vec2(12.0, 12.0)),
                                p.danger,
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(RED_SUMMARY_NOTE)
                                        .size(SIZE_SMALL)
                                        .color(p.text),
                                )
                                .wrap(),
                            );
                        });
                    });
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
        });
}

/// The Finish & export step's card: every unit's crown, the options and the export.
fn export_section(ui: &mut Ui, card: &ExportCard, p: &Palette) -> Option<StepAction> {
    let mut action = None;
    let busy = card.busy.is_some();
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            if card.rows.is_empty() {
                ui.label(
                    RichText::new("The case has no restorations.")
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
            }
            for row in &card.rows {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} {}", row.tooth, row.kind.label()))
                            .strong()
                            .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (text, color) = match (&row.result, row.crown) {
                            (Some(Ok(_)), _) => ("Written", p.accent),
                            (Some(Err(_)), _) => ("Failed", p.danger),
                            (None, Some(_)) => ("Ready", p.text),
                            (None, None) => ("Missing crown", p.text_dim),
                        };
                        ui.label(RichText::new(text).size(SIZE_SMALL).color(color));
                    });
                });
                match row.crown {
                    Some((triangles, thickness)) => {
                        let mut text = format!(
                            "{} triangles \u{b7} min {} mm",
                            group_thousands(triangles),
                            widgets::fmt_mm(thickness, 2)
                        );
                        if let Some(Ok((written, bytes))) = &row.result {
                            text = format!(
                                "{} triangles written \u{b7} {}",
                                group_thousands(*written),
                                format_bytes(*bytes)
                            );
                        }
                        ui.label(RichText::new(text).size(SIZE_SMALL).color(p.text_dim));
                    }
                    None => {
                        if let Some(index) = row.anatomy_step
                            && small_button(ui, "Anatomy step", true, false)
                                .on_hover_text("Build this tooth's crown in the Anatomy step")
                                .clicked()
                        {
                            action = Some(StepAction::Tooth(index, row.tooth));
                        }
                    }
                }
                if let Some(Err(error)) = &row.result {
                    ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
                }
            }
            ui.add_space(2.0);
            let mut simplify = card.simplify;
            if ui
                .add_enabled(
                    !busy,
                    egui::Checkbox::new(&mut simplify, "Simplify (max error 0.002 mm)"),
                )
                .on_hover_text("Fewer triangles; the margin stays exactly where it is")
                .changed()
            {
                action = Some(StepAction::SetSimplify(simplify));
            }
            let mut axis_z = card.axis_z;
            if ui
                .add_enabled(
                    !busy,
                    egui::Checkbox::new(&mut axis_z, "Align insertion axis to +Z (CAM)"),
                )
                .on_hover_text(
                    "Rotate exported meshes so the insertion axis is +Z (0, 0, 1) for CAM",
                )
                .changed()
            {
                action = Some(StepAction::SetAxisZ(axis_z));
            }
            let ready = card.rows.iter().any(|r| r.crown.is_some());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                if small_button(ui, "Export ZIP\u{2026}", ready && !busy, true)
                    .on_hover_text("Save per-unit STLs and open JSON metadata into one ZIP archive")
                    .on_disabled_hover_text("No crown is built yet")
                    .clicked()
                {
                    action = Some(StepAction::ExportZip);
                }
                if small_button(ui, "Export STL\u{2026}", ready && !busy, false)
                    .on_hover_text("Choose a folder and write one STL per crown")
                    .on_disabled_hover_text("No crown is built yet")
                    .clicked()
                {
                    action = Some(StepAction::ExportStl);
                }
                if small_button(ui, "Multi-case ZIP\u{2026}", !busy, false)
                    .on_hover_text(
                        "Bundle one or more ready .dentcraft cases into a single ZIP archive",
                    )
                    .clicked()
                {
                    action = Some(StepAction::ExportMultiZip);
                }
            });
            if let Some(text) = &card.busy {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    ui.label(RichText::new(text).size(SIZE_SMALL).color(p.text_dim));
                });
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
            for warning in &card.warnings {
                ui.label(
                    RichText::new(format!("Warning: {warning}"))
                        .size(SIZE_SMALL)
                        .color(p.danger),
                );
            }
            if let Some(summary) = &card.summary {
                ui.label(RichText::new(summary).size(SIZE_SMALL).color(p.text));
                if card.folder.is_some()
                    && small_button(ui, "Open folder", true, false)
                        .on_hover_text("Show the files in the file browser")
                        .clicked()
                {
                    action = Some(StepAction::OpenExportFolder);
                }
            }
        });
    action
}

/// A gradient bar of the undercut colour map with its range.
fn undercut_legend(ui: &mut Ui, p: &Palette) {
    use crate::axis_step::MAX_UNDERCUT_MM;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Undercut 0 \u{2013} {MAX_UNDERCUT_MM} mm"))
                .size(SIZE_SMALL)
                .color(p.text_dim),
        );
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
        let steps = 24;
        for i in 0..steps {
            let t = i as f32 / (steps - 1) as f32;
            let [r, g, b, _] = dentcraft_render::colormap::sequential(t, 0.0, 1.0);
            let byte = |c: f32| (c * 255.0).round() as u8;
            let x0 = rect.left() + rect.width() * i as f32 / steps as f32;
            let x1 = rect.left() + rect.width() * (i + 1) as f32 / steps as f32;
            ui.painter().rect_filled(
                Rect::from_min_max(
                    egui::pos2(x0, rect.top()),
                    egui::pos2(x1 + 0.5, rect.bottom()),
                ),
                0.0,
                egui::Color32::from_rgb(byte(r), byte(g), byte(b)),
            );
        }
    });
}

/// A colour bar for the contacts step's distance map, [`MAP_MIN_MM`] to [`MAP_MAX_MM`].
fn distance_legend(ui: &mut Ui, p: &Palette) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "Distance {} \u{2013} {} mm",
                widgets::fmt_signed(MAP_MIN_MM, 1),
                widgets::fmt_signed(MAP_MAX_MM, 1)
            ))
            .size(SIZE_SMALL)
            .color(p.text_dim),
        );
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
        let steps = 24;
        for i in 0..steps {
            let t = (i as f64 + 0.5) / steps as f64;
            let [r, g, b, _] = distance_color(MAP_MIN_MM + t * (MAP_MAX_MM - MAP_MIN_MM));
            let byte = |c: f32| (c * 255.0).round() as u8;
            let x0 = rect.left() + rect.width() * i as f32 / steps as f32;
            let x1 = rect.left() + rect.width() * (i + 1) as f32 / steps as f32;
            ui.painter().rect_filled(
                Rect::from_min_max(
                    egui::pos2(x0, rect.top()),
                    egui::pos2(x1 + 0.5, rect.bottom()),
                ),
                0.0,
                egui::Color32::from_rgb(byte(r), byte(g), byte(b)),
            );
        }
    });
}

/// The Orientation step's hint, busy state, error and commands.
fn orient_section(ui: &mut Ui, card: &OrientCard, p: &Palette) -> Option<StepAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            if let Some(busy) = card.busy {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                });
            } else {
                let hint = if card.has_frame {
                    "Blue arrow: biting direction. Red arrow: towards the front teeth."
                } else {
                    "Find the occlusal plane and midline of the jaw so every view lines up."
                };
                ui.label(RichText::new(hint).size(SIZE_SMALL).color(p.text_dim));
            }
            if let Some(error) = &card.error {
                ui.label(RichText::new(error).size(SIZE_SMALL).color(p.danger));
            }
            if let Some(note) = &card.note {
                ui.label(RichText::new(note).size(SIZE_SMALL).color(p.text_dim));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if small_button(ui, "Auto orient", card.busy.is_none(), true)
                    .on_hover_text("Find the occlusal plane and midline from the jaw scan")
                    .clicked()
                {
                    action = Some(StepAction::AutoOrient);
                }
                if small_button(ui, "Reset", card.has_frame, false)
                    .on_hover_text("Remove the orientation")
                    .clicked()
                {
                    action = Some(StepAction::ResetOrient);
                }
            });
        });
    action
}

fn note_box(ui: &mut Ui, text: &str, p: &Palette) {
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(SIZE_SMALL).color(p.text_dim));
        });
}

fn finished_card(ui: &mut Ui, total: usize, p: &Palette) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 14.0, p.accent);
        paint_icon(
            ui.painter(),
            Icon::Check,
            Rect::from_center_size(rect.center(), Vec2::splat(14.0)),
            p.on_primary,
        );
        ui.label(RichText::new("Design complete").heading().color(p.text));
    });
    ui.label(
        RichText::new(format!(
            "All {total} steps are done or skipped. Use Expert mode to revisit a step."
        ))
        .color(p.text_dim),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fdi(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    /// Whether `tooth` shows done in step `id`, active on `tooth`.
    fn done(id: StepId, case: &Case, results: &ToothResults, tooth: Fdi) -> bool {
        chip_mark(
            id,
            StepStatus::Active,
            tooth,
            case,
            results,
            Some(tooth),
            &[],
        )
        .done
    }

    #[test]
    fn chip_mark_inner_surface_is_done_once_the_surface_is_built() {
        let case = Case::new("test");
        let results = ToothResults {
            inner_surface: vec![fdi(36)],
            ..ToothResults::default()
        };
        assert!(done(StepId::InnerSurface, &case, &results, fdi(36)));
        assert!(!done(StepId::InnerSurface, &case, &results, fdi(46)));
        // The surface alone does not finish the later steps.
        assert!(!done(StepId::Anatomy, &case, &results, fdi(36)));
        assert!(!done(StepId::Occlusion, &case, &results, fdi(36)));
    }

    #[test]
    fn chip_mark_anatomy_is_done_once_the_crown_is_built() {
        let case = Case::new("test");
        let results = ToothResults {
            crown: vec![fdi(36)],
            ..ToothResults::default()
        };
        assert!(done(StepId::Anatomy, &case, &results, fdi(36)));
        assert!(!done(StepId::Anatomy, &case, &results, fdi(46)));
        assert!(!done(StepId::InnerSurface, &case, &results, fdi(36)));
        assert!(!done(StepId::Occlusion, &case, &results, fdi(36)));
    }

    #[test]
    fn chip_mark_occlusion_is_done_once_the_contacts_are_settled() {
        let case = Case::new("test");
        let results = ToothResults {
            crown: vec![fdi(36), fdi(46)],
            contacts: vec![fdi(36)],
            ..ToothResults::default()
        };
        assert!(done(StepId::Occlusion, &case, &results, fdi(36)));
        assert!(
            !done(StepId::Occlusion, &case, &results, fdi(46)),
            "crown only"
        );
        // Steps without per-tooth results never show a tooth done.
        assert!(!done(StepId::PonticBase, &case, &results, fdi(36)));
    }

    #[test]
    fn chip_mark_clears_when_an_earlier_change_makes_the_result_stale() {
        use crate::anatomy_step::{AnatomyStep, LibrarySource};
        use crate::contacts_step::ContactsStep;
        use crate::inner_step::InnerStep;
        use dentcraft_design::{Crown, CrownReport, InnerSurface};
        use glam::DVec3;
        use std::sync::Arc;

        let tooth = fdi(36);
        let mut case = Case::new("test");
        case.set_unit(tooth, dentcraft_case::RestorationKind::Crown);
        let d = case.design.teeth.entry(tooth).or_default();
        d.margin = Some(vec![DVec3::X, DVec3::Y, -DVec3::X]);
        d.insertion_axis = Some(DVec3::Z);
        let surface = Arc::new(InnerSurface {
            mesh: dentcraft_mesh::TriMesh::default(),
            boundary: vec![],
            target_gaps: vec![],
            axis: DVec3::Z,
        });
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
        let mut inner = InnerStep::new(None);
        let mut anatomy = AnatomyStep::new(None, LibrarySource::default());
        let contacts = ContactsStep::new(None);
        let build = |case: &Case, inner: &mut InnerStep, anatomy: &mut AnatomyStep| {
            inner.set_built_for_test(&case.design, &case.material, tooth, surface.clone());
            anatomy.set_built_for_test(case, tooth, crown.clone(), false);
        };
        let marks = |case: &Case, inner: &InnerStep, anatomy: &AnatomyStep| {
            let results = crate::app::tooth_results(&[tooth], case, &[], inner, anatomy, &contacts);
            [StepId::Margin, StepId::InnerSurface, StepId::Anatomy]
                .map(|id| done(id, case, &results, tooth))
        };
        build(&case, &mut inner, &mut anatomy);
        assert_eq!(marks(&case, &inner, &anatomy), [true, true, true]);

        type Edit = (&'static str, fn(&mut Case));
        let edits: [Edit; 3] = [
            ("new margin", |c| {
                let d = c.design.teeth.get_mut(&fdi(36)).unwrap();
                d.margin.as_mut().unwrap().push(DVec3::NEG_Y);
            }),
            ("new axis", |c| {
                let d = c.design.teeth.get_mut(&fdi(36)).unwrap();
                d.insertion_axis = Some(DVec3::new(0.0, 0.1, 1.0));
            }),
            ("new material", |c| c.material.cement_gap = 0.08),
        ];
        for (what, edit) in edits {
            let mut changed = case.clone();
            edit(&mut changed);
            assert_eq!(
                marks(&changed, &inner, &anatomy),
                [true, false, false],
                "{what} clears the marks"
            );
            // Building again for the changed case brings the marks back.
            build(&changed, &mut inner, &mut anatomy);
            assert_eq!(
                marks(&changed, &inner, &anatomy),
                [true, true, true],
                "{what}"
            );
            build(&case, &mut inner, &mut anatomy);
        }
    }

    #[test]
    fn wizard_and_expert_fit_small_and_large_windows() {
        for size in [vec2(960.0, 546.0), vec2(1600.0, 946.0)] {
            let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), size);
            let wizard = wizard_rect(viewport);
            let expert = crate::toolbar::expert_rect(viewport);
            let toolbar = crate::toolbar::toolbar_layout(viewport).0;
            let views = crate::toolbar::view_cluster_layout(viewport).0;
            for panel in [wizard, expert] {
                assert!(viewport.contains_rect(panel));
                assert!(!panel.intersects(toolbar));
                assert!(!panel.intersects(views));
                assert!(!panel.intersects(crate::viewport::gizmo_rect(viewport)));
            }
            assert!(!wizard.intersects(expert));
        }
    }

    #[test]
    fn expert_navigation_preserves_step_dependencies_after_going_back() {
        let mut case = Case::new("test");
        case.set_unit(
            Fdi::new(16).unwrap(),
            dentcraft_case::RestorationKind::Crown,
        );
        let mut session = Session::for_case(&case);
        assert!(reachable(&session, 0));
        assert!(!reachable(&session, 1));
        session.complete().unwrap();
        session.complete().unwrap();
        session.back().unwrap();
        assert!(reachable(&session, 0));
        assert!(reachable(&session, 1));
        assert!(!reachable(&session, 2));
        session.complete().unwrap();
        assert!(reachable(&session, 2));
        assert!(!reachable(&session, 3));
    }

    #[test]
    fn long_step_content_keeps_navigation_clickable_and_blocks_the_scene() {
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(960.0, 546.0));
        let panel = wizard_rect(viewport);
        for (pos, expect_next, expect_scene) in [
            (panel.right_bottom() - vec2(35.0, 29.0), true, false),
            (panel.left_top() + vec2(3.0, 3.0), false, false),
            (viewport.center() - vec2(100.0, 0.0), false, true),
        ] {
            let ctx = egui::Context::default();
            let mut case = Case::new("test");
            case.set_unit(
                Fdi::new(16).unwrap(),
                dentcraft_case::RestorationKind::Crown,
            );
            let session = Session::for_case(&case);
            let error = "A long step message that must scroll. ".repeat(100);
            let mut action = None;
            let mut scene_clicked = false;
            for events in [
                vec![egui::Event::PointerMoved(pos)],
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            ] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(viewport),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        scene_clicked |= ui
                            .interact(
                                viewport,
                                ui.scope_id().with("scene"),
                                Sense::click_and_drag(),
                            )
                            .clicked();
                        action = action.or(WorkflowView {
                            session: &session,
                            case: &case,
                            has_jaw_scan: true,
                            error: Some(&error),
                            tooth: None,
                            margin: None,
                            needs_trace: &[],
                            results: &ToothResults::default(),
                            orient: None,
                            axis: None,
                            inner: None,
                            anatomy: None,
                            pontic: None,
                            contacts: None,
                            connectors: None,
                            export: None,
                            auto_design: None,
                            can_auto_design: false,
                        }
                        .show(ui, viewport));
                    },
                );
                output.textures_delta.clear();
            }
            assert_eq!(action == Some(StepAction::Next), expect_next);
            assert_eq!(scene_clicked, expect_scene);
        }
    }

    #[test]
    fn only_the_scans_step_needs_a_jaw_scan() {
        assert!(blocker(StepId::Scans, false, true).is_some());
        assert!(blocker(StepId::Scans, true, false).is_some());
        assert!(blocker(StepId::Scans, true, true).is_none());
        assert_eq!(blocker(StepId::Scans, true, false), Some(NEEDS_RESTORATION));
        for id in StepId::ALL.into_iter().filter(|id| *id != StepId::Scans) {
            assert!(blocker(id, false, false).is_none(), "{id:?}");
        }
    }

    #[test]
    fn axis_card_reports_clear_only_when_ready_and_below_threshold() {
        let mut card = AxisCard {
            tooth: Fdi::new(36).unwrap(),
            has_margin: true,
            bridge_abutments: 0,
            bridge_common: true,
            tilt_deg: Some(2.0),
            undercut_mm2: Some(0.0),
            min_draft_deg: Some(6.0),
            busy: None,
            error: None,
        };
        assert!(card.is_clear());
        card.undercut_mm2 = Some(0.05);
        assert!(!card.is_clear());
        card.undercut_mm2 = Some(0.0);
        card.busy = Some("Mapping undercuts…");
        assert!(!card.is_clear());
        card.busy = None;
        card.error = Some("failed".to_owned());
        assert!(!card.is_clear());
    }

    #[test]
    fn pontic_base_step_renders_visible_parameters() {
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 800.0));
        let mut case = Case::new("bridge");
        let pontic = Fdi::new(15).unwrap();
        case.set_unit(
            Fdi::new(14).unwrap(),
            dentcraft_case::RestorationKind::Crown,
        );
        case.set_unit(pontic, dentcraft_case::RestorationKind::Pontic);
        case.set_unit(
            Fdi::new(16).unwrap(),
            dentcraft_case::RestorationKind::Crown,
        );
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::PonticBase {
            session.complete().unwrap();
        }
        let ctx = egui::Context::default();
        let card = PonticBaseCard {
            tooth: pontic,
            kind: PonticBaseKind::Sanitary,
            clearance: 0.0,
            target_gap: dentcraft_design::SANITARY_GAP_MM,
            adjusted: true,
            has_jaw_scan: false,
            report: None,
            busy: None,
            error: None,
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(viewport),
                ..Default::default()
            },
            |ui| {
                WorkflowView {
                    session: &session,
                    case: &case,
                    has_jaw_scan: false,
                    error: None,
                    tooth: Some(pontic),
                    margin: None,
                    needs_trace: &[],
                    results: &ToothResults::default(),
                    orient: None,
                    axis: None,
                    inner: None,
                    anatomy: None,
                    pontic: Some(card.clone()),
                    contacts: None,
                    connectors: None,
                    export: None,
                    auto_design: None,
                    can_auto_design: false,
                }
                .show(ui, viewport);
            },
        );
        output.textures_delta.clear();
        assert!(has_tooth_tools(StepId::PonticBase));
    }

    #[test]
    fn red_connector_is_visible_and_never_blocks_next() {
        let mut case = Case::new("bridge");
        let t14 = Fdi::new(14).unwrap();
        let t15 = Fdi::new(15).unwrap();
        let t16 = Fdi::new(16).unwrap();
        case.set_unit(t14, dentcraft_case::RestorationKind::Crown);
        case.set_unit(t15, dentcraft_case::RestorationKind::Pontic);
        case.set_unit(t16, dentcraft_case::RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::Connectors {
            session.complete().unwrap();
        }
        assert!(blocker(StepId::Connectors, true, true).is_none());

        let card = ConnectorsCard {
            material_name: case.material.name.clone(),
            min_area_mm2: case.material.min_connector_area,
            rows: vec![
                crate::connectors_step::ConnectorRow {
                    connector: dentcraft_case::Connector::new(t16, t15),
                    area_mm2: Some(11.2),
                    min_area_mm2: case.material.min_connector_area,
                    state: ConnectorRowState::Measured(dentcraft_design::ConnectorStatus::Ok),
                    note: None,
                    min_loops: Vec::new(),
                },
                crate::connectors_step::ConnectorRow {
                    connector: dentcraft_case::Connector::new(t15, t14),
                    area_mm2: Some(6.4),
                    min_area_mm2: case.material.min_connector_area,
                    state: ConnectorRowState::Measured(
                        dentcraft_design::ConnectorStatus::BelowMinimum,
                    ),
                    note: Some(crate::connectors_step::RAISE_CONNECTOR_NOTE.to_owned()),
                    min_loops: Vec::new(),
                },
            ],
            busy: None,
            error: None,
        };
        assert!(card.has_below_minimum());

        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(960.0, 546.0));
        let panel = wizard_rect(viewport);
        let next_pos = panel.right_bottom() - vec2(35.0, 29.0);
        let ctx = egui::Context::default();
        let mut action = None;
        for events in [
            vec![egui::Event::PointerMoved(next_pos)],
            vec![egui::Event::PointerButton {
                pos: next_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos: next_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    events,
                    ..Default::default()
                },
                |ui| {
                    action = action.or(WorkflowView {
                        session: &session,
                        case: &case,
                        has_jaw_scan: true,
                        error: None,
                        tooth: None,
                        margin: None,
                        needs_trace: &[],
                        results: &ToothResults::default(),
                        orient: None,
                        axis: None,
                        inner: None,
                        anatomy: None,
                        pontic: None,
                        contacts: None,
                        connectors: Some(card.clone()),
                        export: None,
                        auto_design: None,
                        can_auto_design: false,
                    }
                    .show(ui, viewport));
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(action, Some(StepAction::Next));
    }
}
