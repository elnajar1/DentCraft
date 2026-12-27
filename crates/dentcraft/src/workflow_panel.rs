//! The floating current-step wizard, with scrolling parameters and fixed navigation.

use dentcraft_case::{Case, Fdi, PonticBaseKind};
use dentcraft_workflow::{Session, StepId, StepStatus};
use eframe::egui::{
    self, Align, CornerRadius, CursorIcon, FontId, Margin, Rect, RichText, Sense, Stroke, Ui, Vec2,
    vec2,
};

use crate::anatomy_step::{AnatomyParam, NUDGE_MM};
use crate::app::group_thousands;
use crate::chart::{ON_FILL, kind_color};
use crate::connectors_step::{ConnectorRowState, ConnectorsCard, status_color, status_label};
use crate::contacts_step::{ContactParam, ContactsCard, MAP_MAX_MM, MAP_MIN_MM, distance_color};
use crate::export_step::{ExportCard, format_bytes};
use crate::i18n::{self, tr, tr_logical};
use crate::inner_step::InnerParam;
use crate::pontic_step::{self, CLEARANCE_RANGE, PonticBaseCard};
use crate::theme::{Palette, RADIUS_SM, SIZE_BODY, SIZE_SMALL};
use crate::widgets::{
    self, Icon, compact_button, hover_tooltip, paint_icon, small_button, wrapped_label,
    wrapped_label_italics, wrapped_label_strong,
};

/// Why the Scans step cannot be completed yet.
pub const NEEDS_RESTORATION: &str = "Add a restoration in the tooth chart to continue.";
pub const NEEDS_JAW_SCAN: &str = "Import an upper or lower jaw scan to continue.";

/// The four high-level stages shown in Guided mode over the existing workflow steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuidedStage {
    Scans,
    Margin,
    AutoDesign,
    CheckAndExport,
}

impl GuidedStage {
    pub const ALL: [Self; 4] = [
        Self::Scans,
        Self::Margin,
        Self::AutoDesign,
        Self::CheckAndExport,
    ];

    /// 0-based stage index (`0..4`).
    pub fn index(self) -> usize {
        self as usize
    }

    /// Fluent message id for the stage's display title.
    pub fn title_id(self) -> &'static str {
        match self {
            Self::Scans => "guided-stage-scans",
            Self::Margin => "guided-stage-margin",
            Self::AutoDesign => "guided-stage-auto",
            Self::CheckAndExport => "guided-stage-check",
        }
    }

    /// Stage title in the current interface language.
    pub fn title(self) -> String {
        crate::i18n::message(self.title_id())
    }

    /// Logical (un-reordered) stage title, for interpolation into another translated message.
    fn raw_title(self) -> String {
        crate::i18n::message_logical(self.title_id())
    }

    /// Numbered stage label ready to draw: `"1. Scans"` in LTR, `"المسح .1"` (visual LTR order,
    /// reading right-to-left with the number at the right) in Arabic.
    pub fn numbered_label(self) -> String {
        if i18n::is_rtl() {
            crate::bidi::reorder_line(&format!("{}. {}", self.index() + 1, self.raw_title()))
        } else {
            format!("{}. {}", self.index() + 1, self.title())
        }
    }
}

/// Maps every workflow step to one of the four Guided mode stages.
pub fn stage_for_step(step: StepId) -> GuidedStage {
    match step {
        StepId::Scans | StepId::Orient => GuidedStage::Scans,
        StepId::Margin => GuidedStage::Margin,
        StepId::InsertionAxis
        | StepId::InnerSurface
        | StepId::Anatomy
        | StepId::PonticBase
        | StepId::Sculpt => GuidedStage::AutoDesign,
        StepId::Occlusion | StepId::Connectors | StepId::Thickness | StepId::Finish => {
            GuidedStage::CheckAndExport
        }
    }
}

/// Current Guided stage for `view`: while automatic design is running, stays on
/// [`GuidedStage::AutoDesign`] until it finishes and lands on [`GuidedStage::CheckAndExport`].
pub fn stage_for_view(view: &WorkflowView<'_>, active: Option<StepId>) -> Option<GuidedStage> {
    if view.auto_design.is_some() {
        Some(GuidedStage::AutoDesign)
    } else {
        active.map(stage_for_step)
    }
}

/// The single primary (filled) button shown in Guided mode at any moment; all other buttons are
/// secondary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuidedPrimary {
    /// Footer Next / Start / Finish button.
    FooterNext,
    /// Orientation step's "Auto orient" button before the jaw is oriented.
    AutoOrient,
    /// Margin step's "Close margin" button while tracing by hand.
    CloseMargin,
    /// One-click "Design automatically" button (runs `auto_design`).
    DesignAutomatically,
    /// Cancel button while automatic design is running.
    CancelAutoDesign,
    /// Jump to a missing prerequisite step (Margin / Insertion axis / Anatomy).
    GoToPrerequisite,
    /// Contacts step's "Adapt" button when the adaptation is outdated.
    AdaptContacts,
    /// Finish & export step's "Export STL…" button before files have been exported.
    ExportStl,
}

/// Technical dental CAD terms given a single plain-language tooltip sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TechnicalTerm {
    MarginLine,
    InsertionAxis,
    Undercut,
    Draft,
    CementGap,
    Seal,
    Antagonist,
    ProximalContact,
    OcclusalClearance,
}

impl TechnicalTerm {
    #[cfg(test)]
    pub const ALL: [Self; 9] = [
        Self::MarginLine,
        Self::InsertionAxis,
        Self::Undercut,
        Self::Draft,
        Self::CementGap,
        Self::Seal,
        Self::Antagonist,
        Self::ProximalContact,
        Self::OcclusalClearance,
    ];

    pub fn tooltip_id(self) -> &'static str {
        match self {
            Self::MarginLine => "term-margin-line-tip",
            Self::InsertionAxis => "term-insertion-axis-tip",
            Self::Undercut => "term-undercut-tip",
            Self::Draft => "term-draft-tip",
            Self::CementGap => "term-cement-gap-tip",
            Self::Seal => "term-seal-tip",
            Self::Antagonist => "term-antagonist-tip",
            Self::ProximalContact => "term-proximal-contact-tip",
            Self::OcclusalClearance => "term-occlusal-clearance-tip",
        }
    }

    #[cfg(test)]
    pub fn english_name(self) -> &'static str {
        match self {
            Self::MarginLine => "Margin line",
            Self::InsertionAxis => "Insertion axis",
            Self::Undercut => "Undercut",
            Self::Draft => "Draft",
            Self::CementGap => "Cement gap",
            Self::Seal => "Seal",
            Self::Antagonist => "Antagonist",
            Self::ProximalContact => "Proximal contact",
            Self::OcclusalClearance => "Occlusal clearance",
        }
    }

    /// Logical (un-reordered) tooltip sentence, for [`hover_tooltip`].
    pub fn tooltip_logical(self) -> String {
        crate::i18n::message_logical(self.tooltip_id())
    }
}

/// Localized title of `id` in the current interface language.
pub fn step_title(id: StepId) -> String {
    match id {
        StepId::Scans => tr!("step-title-scans"),
        StepId::Orient => tr!("step-title-orient"),
        StepId::Margin => tr!("step-title-margin"),
        StepId::InsertionAxis => tr!("step-title-axis"),
        StepId::InnerSurface => tr!("step-title-inner"),
        StepId::Anatomy => tr!("step-title-anatomy"),
        StepId::PonticBase => tr!("step-title-pontic"),
        StepId::Occlusion => tr!("step-title-occlusion"),
        StepId::Sculpt => tr!("step-title-sculpt"),
        StepId::Connectors => tr!("step-title-connectors"),
        StepId::Thickness => tr!("step-title-thickness"),
        StepId::Finish => tr!("step-title-finish"),
    }
}

fn step_summary_logical(id: StepId) -> String {
    match id {
        StepId::Scans => tr_logical!("step-summary-scans"),
        StepId::Orient => tr_logical!("step-summary-orient"),
        StepId::Margin => tr_logical!("step-summary-margin"),
        StepId::InsertionAxis => tr_logical!("step-summary-axis"),
        StepId::InnerSurface => tr_logical!("step-summary-inner"),
        StepId::Anatomy => tr_logical!("step-summary-anatomy"),
        StepId::PonticBase => tr_logical!("step-summary-pontic"),
        StepId::Occlusion => tr_logical!("step-summary-occlusion"),
        StepId::Sculpt => tr_logical!("step-summary-sculpt"),
        StepId::Connectors => tr_logical!("step-summary-connectors"),
        StepId::Thickness => tr_logical!("step-summary-thickness"),
        StepId::Finish => tr_logical!("step-summary-finish"),
    }
}

fn step_term(id: StepId) -> Option<TechnicalTerm> {
    match id {
        StepId::Margin => Some(TechnicalTerm::MarginLine),
        StepId::InsertionAxis => Some(TechnicalTerm::InsertionAxis),
        StepId::InnerSurface => Some(TechnicalTerm::CementGap),
        StepId::Occlusion => Some(TechnicalTerm::Antagonist),
        _ => None,
    }
}

pub fn localized_blocker(msg: &'static str) -> String {
    if msg == NEEDS_JAW_SCAN {
        tr!("workflow-needs-jaw-scan")
    } else if msg == NEEDS_RESTORATION {
        tr!("workflow-needs-restoration")
    } else if msg == MARGIN_HINT {
        tr!("margin-hint")
    } else {
        msg.to_owned()
    }
}

/// Logical (un-reordered) form of [`localized_blocker`], for [`wrapped_label`].
pub fn localized_blocker_logical(msg: &'static str) -> String {
    if msg == NEEDS_JAW_SCAN {
        tr_logical!("workflow-needs-jaw-scan")
    } else if msg == NEEDS_RESTORATION {
        tr_logical!("workflow-needs-restoration")
    } else if msg == MARGIN_HINT {
        tr_logical!("margin-hint")
    } else {
        msg.to_owned()
    }
}

/// Whether every tooth of the Margin step has a margin traced (and there is at least one).
pub fn all_margin_teeth_ready(case: &Case, session: &Session) -> bool {
    let Some(margin_step) = session.steps().iter().find(|s| s.id == StepId::Margin) else {
        return false;
    };
    !margin_step.teeth.is_empty()
        && margin_step
            .teeth
            .iter()
            .all(|t| case.design.teeth.get(t).is_some_and(|d| d.margin.is_some()))
}

/// In Guided mode on the Margin step, blocks Next until the active tooth has a margin.
/// Expert mode leaves Next always enabled on Margin.
pub fn guided_margin_blocker(
    guided: bool,
    step: StepId,
    case: &Case,
    tooth: Option<Fdi>,
) -> Option<&'static str> {
    if !guided || step != StepId::Margin {
        return None;
    }
    let has_margin = tooth.is_some_and(|t| {
        case.design
            .teeth
            .get(&t)
            .is_some_and(|d| d.margin.is_some())
    });
    (!has_margin).then_some(MARGIN_HINT)
}

/// The active working step for `session`: the current step if it has tools, or the next
/// working step after it (so a saved session that was on an unimplemented step opens cleanly on
/// the next step that works).
fn effective_step(session: &Session) -> Option<(usize, &dentcraft_workflow::PlannedStep)> {
    let current = session.current()?;
    if current.id.has_tools() {
        return Some((session.current_index(), current));
    }
    session
        .steps()
        .iter()
        .enumerate()
        .skip(session.current_index() + 1)
        .find(|(_, s)| s.id.has_tools())
}

fn can_show_auto_design(view: &WorkflowView<'_>, id: StepId) -> bool {
    if view.auto_design.is_some()
        || !view.can_auto_design
        || !matches!(
            id,
            StepId::Margin | StepId::InsertionAxis | StepId::InnerSurface | StepId::Anatomy
        )
        || (id == StepId::Margin && view.margin.as_ref().is_some_and(|c| c.waypoints.is_some()))
    {
        return false;
    }
    if view.guided {
        all_margin_teeth_ready(view.case, view.session)
    } else {
        true
    }
}

/// Which single button is the primary (filled) action in Guided mode for `view` on `step`.
pub fn guided_primary(view: &WorkflowView<'_>, step: StepId) -> GuidedPrimary {
    if view.auto_design.is_some() {
        return GuidedPrimary::CancelAutoDesign;
    }
    if can_show_auto_design(view, step) {
        return GuidedPrimary::DesignAutomatically;
    }
    match step {
        StepId::Scans
        | StepId::PonticBase
        | StepId::Connectors
        | StepId::Sculpt
        | StepId::Thickness => GuidedPrimary::FooterNext,
        StepId::Orient => {
            if view.orient.as_ref().is_some_and(|c| !c.has_frame) {
                GuidedPrimary::AutoOrient
            } else {
                GuidedPrimary::FooterNext
            }
        }
        StepId::Margin => {
            if view.margin.as_ref().is_some_and(|c| c.waypoints.is_some()) {
                GuidedPrimary::CloseMargin
            } else {
                GuidedPrimary::FooterNext
            }
        }
        StepId::InsertionAxis => {
            let missing_with_jump = view.axis.as_ref().is_some_and(|c| {
                !c.has_margin
                    && view
                        .session
                        .steps()
                        .iter()
                        .any(|s| s.id == StepId::Margin && s.teeth.contains(&c.tooth))
            });
            if missing_with_jump {
                GuidedPrimary::GoToPrerequisite
            } else {
                GuidedPrimary::FooterNext
            }
        }
        StepId::InnerSurface => {
            let missing_with_jump = view.inner.as_ref().is_some_and(|c| {
                let want = if !c.has_margin {
                    Some(StepId::Margin)
                } else if !c.has_axis {
                    Some(StepId::InsertionAxis)
                } else {
                    None
                };
                want.is_some_and(|w| {
                    view.session
                        .steps()
                        .iter()
                        .any(|s| s.id == w && s.teeth.contains(&c.tooth))
                })
            });
            if missing_with_jump {
                GuidedPrimary::GoToPrerequisite
            } else {
                GuidedPrimary::FooterNext
            }
        }
        StepId::Anatomy => {
            let missing_with_jump = view.anatomy.as_ref().is_some_and(|c| {
                if c.pontic {
                    return false;
                }
                let want = if !c.has_margin {
                    Some(StepId::Margin)
                } else if !c.has_axis {
                    Some(StepId::InsertionAxis)
                } else {
                    None
                };
                want.is_some_and(|w| {
                    view.session
                        .steps()
                        .iter()
                        .any(|s| s.id == w && s.teeth.contains(&c.tooth))
                })
            });
            if missing_with_jump {
                GuidedPrimary::GoToPrerequisite
            } else {
                GuidedPrimary::FooterNext
            }
        }
        StepId::Occlusion => {
            if let Some(card) = &view.contacts {
                if !card.has_crown {
                    let has_anatomy = view
                        .session
                        .steps()
                        .iter()
                        .any(|s| s.id == StepId::Anatomy && s.teeth.contains(&card.tooth));
                    if has_anatomy {
                        return GuidedPrimary::GoToPrerequisite;
                    }
                } else if card.outdated {
                    return GuidedPrimary::AdaptContacts;
                }
            }
            GuidedPrimary::FooterNext
        }
        StepId::Finish => {
            if view.export.as_ref().is_some_and(|c| c.summary.is_none()) {
                GuidedPrimary::ExportStl
            } else {
                GuidedPrimary::FooterNext
            }
        }
    }
}

struct RenderCtx<'a> {
    p: &'a Palette,
    guided: bool,
    primary: Option<GuidedPrimary>,
    primary_count: &'a mut usize,
}

impl RenderCtx<'_> {
    fn is_primary(&self, slot: GuidedPrimary, expert_default: bool) -> bool {
        if self.guided {
            self.primary == Some(slot)
        } else {
            expert_default
        }
    }

    fn button(&mut self, ui: &mut Ui, text: &str, enabled: bool, primary: bool) -> egui::Response {
        if primary && enabled {
            *self.primary_count += 1;
        }
        if self.guided {
            widgets::filled_button(ui, text, enabled, primary)
        } else {
            small_button(ui, text, enabled, primary)
        }
    }
}

/// Collapses numeric parameters under a closed "More" section in Guided mode; renders directly in
/// Expert mode.
fn more_section(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    guided: bool,
    p: &Palette,
    add: impl FnOnce(&mut Ui),
) {
    if guided {
        widgets::collapsing(
            ui,
            id_salt,
            RichText::new(tr!("workflow-more"))
                .size(SIZE_SMALL)
                .color(p.text_dim),
            false,
            add,
        );
    } else {
        add(ui);
    }
}

struct SliderSpec<'a> {
    label: &'a str,
    tooltip: Option<String>,
    range: std::ops::RangeInclusive<f64>,
    step_by: f64,
    decimals: usize,
    suffix: &'a str,
}

/// Stacked two-line slider row: full-width label above a full-width slider and value box so
/// labels never clip or collide with the slider at 1200×760 in either language.
fn slider_row(
    ui: &mut Ui,
    spec: SliderSpec<'_>,
    value: f64,
    p: &Palette,
) -> (f64, bool, bool, bool) {
    let mut lbl = ui.label(RichText::new(spec.label).size(SIZE_SMALL).color(p.text_dim));
    if let Some(tip) = &spec.tooltip {
        lbl = hover_tooltip(lbl, tip);
    }
    let _ = lbl;
    let mut v = value;
    let avail = ui.available_width();
    let prev = ui.spacing().slider_width;
    ui.spacing_mut().slider_width = (avail - 92.0).max(70.0);
    let mut resp = ui.add(
        egui::Slider::new(&mut v, spec.range)
            .step_by(spec.step_by)
            .fixed_decimals(spec.decimals)
            .suffix(spec.suffix),
    );
    if let Some(tip) = spec.tooltip {
        resp = hover_tooltip(resp, &tip);
    }
    ui.spacing_mut().slider_width = prev;
    (v, resp.changed(), resp.dragged(), resp.drag_stopped())
}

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
    pub busy: Option<String>,
    /// Where the crowns come from: the tooth library's folder name or "DentCraft parametric".
    pub library: String,
    /// The tooth library could not be loaded.
    pub library_error: Option<String>,
    /// A note on the tooth's crown: a placement adjustment, the parametric fallback although the
    /// library serves it (and why), or a cervical ledge reduced for a thin material.
    pub library_note: Option<String>,
    pub error: Option<String>,
}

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
    pub busy: Option<String>,
    pub error: Option<String>,
}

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
    pub busy: Option<String>,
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

/// What the Orientation step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct OrientCard {
    /// What the step is busy with.
    pub busy: Option<String>,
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
    pub busy: Option<String>,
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

/// Hint shown until the tooth has a margin (English key for [`guided_margin_blocker`]).
pub const MARGIN_HINT: &str = "Click the top of the preparation";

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
    /// Show the simplified four-stage Guided panel instead of the full Expert step panel.
    pub guided: bool,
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
/// Anchored at the right edge in LTR and at the left edge in RTL.
pub fn wizard_rect(viewport: Rect) -> Rect {
    let top = viewport.top() + crate::toolbar::INSET + crate::toolbar::HEIGHT + 10.0;
    let (left, right) = if i18n::is_rtl() {
        (viewport.left() + 10.0, viewport.left() + 320.0)
    } else {
        (viewport.right() - 320.0, viewport.right() - 10.0)
    };
    Rect::from_min_max(
        egui::pos2(left, top),
        egui::pos2(right, viewport.bottom() - 64.0),
    )
}

impl WorkflowView<'_> {
    pub fn show(self, ui: &mut Ui, viewport: Rect) -> Option<StepAction> {
        self.show_inner(ui, viewport).0
    }

    #[cfg(test)]
    fn show_counting(&self, ui: &mut Ui, viewport: Rect) -> (Option<StepAction>, usize) {
        self.show_inner(ui, viewport)
    }

    fn show_inner(&self, ui: &mut Ui, viewport: Rect) -> (Option<StepAction>, usize) {
        let panel = wizard_rect(viewport);
        crate::toolbar::floating_panel(ui, panel, ui.scope_id().with("wizard_panel"));
        let p = widgets::palette(ui);
        let content = panel.shrink(12.0);
        let mut action = None;
        let mut primary_count = 0usize;
        let active = effective_step(self.session);
        let active_id = active.map(|(_, s)| s.id);
        let primary = if self.guided {
            active_id.map(|id| guided_primary(self, id))
        } else {
            None
        };
        let mut ctx = RenderCtx {
            p: &p,
            guided: self.guided,
            primary,
            primary_count: &mut primary_count,
        };
        let (done, total) = self.session.working_progress();
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(content)
                .layout(widgets::panel_layout()),
            |ui| {
                ui.set_clip_rect(content);
                if ctx.guided {
                    let stage = stage_for_view(self, active_id);
                    guided_stage_header(ui, stage, ctx.p);
                } else {
                    let label = if let Some((idx, _)) = active {
                        let current_pos = self
                            .session
                            .steps()
                            .iter()
                            .take(idx)
                            .filter(|s| s.id.has_tools())
                            .count()
                            + 1;
                        tr!(
                            "workflow-step-progress",
                            current = current_pos,
                            total = total
                        )
                    } else {
                        tr!("workflow-steps-complete", total = total)
                    };
                    ui.label(RichText::new(label).size(SIZE_SMALL).color(ctx.p.text_dim));
                    progress_bar(ui, done as f32 / total.max(1) as f32, ctx.p);
                }
                ui.add_space(8.0);
                let body_height = (content.bottom() - 42.0 - ui.cursor().top()).max(1.0);
                egui::ScrollArea::vertical()
                    .id_salt("wizard_body")
                    .max_height(body_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.with_layout(widgets::panel_layout(), |ui| {
                            if let Some((index, step)) = active {
                                action =
                                    active_card(ui, self, index, step.id, &step.teeth, &mut ctx);
                            } else {
                                let count = if ctx.guided {
                                    GuidedStage::ALL.len()
                                } else {
                                    total
                                };
                                finished_card(ui, count, ctx.guided, ctx.p);
                            }
                        });
                    });
            },
        );
        let margin_blocker =
            active_id.and_then(|id| guided_margin_blocker(self.guided, id, self.case, self.tooth));
        let footer = Rect::from_min_max(
            egui::pos2(content.left(), content.bottom() - 32.0),
            content.max,
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(footer)
                .layout(widgets::panel_layout()),
            |ui| {
                ui.set_clip_rect(footer);
                if let Some(a) = navigation_with(
                    ui,
                    self.session,
                    self.has_jaw_scan,
                    !self.case.units.is_empty(),
                    margin_blocker,
                    &mut ctx,
                ) {
                    action = Some(a);
                }
            },
        );
        (action, primary_count)
    }
}

/// Shared by the wizard and context menu so both obey the same workflow gates.
pub fn navigation(
    ui: &mut Ui,
    session: &Session,
    has_jaw_scan: bool,
    has_units: bool,
) -> Option<StepAction> {
    let p = widgets::palette(ui);
    let mut ignored = 0;
    let mut ctx = RenderCtx {
        p: &p,
        guided: false,
        primary: None,
        primary_count: &mut ignored,
    };
    navigation_with(ui, session, has_jaw_scan, has_units, None, &mut ctx)
}

fn navigation_with(
    ui: &mut Ui,
    session: &Session,
    has_jaw_scan: bool,
    has_units: bool,
    margin_blocker: Option<&'static str>,
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let mut action = None;
    let active = effective_step(session);
    ui.horizontal(|ui| {
        if ctx
            .button(
                ui,
                &tr!("workflow-back"),
                session.previous_working_index().is_some(),
                false,
            )
            .clicked()
        {
            action = Some(StepAction::Back);
        }
        if active.is_some_and(|(_, s)| s.id.is_optional())
            && ctx.button(ui, &tr!("workflow-skip"), true, false).clicked()
        {
            action = Some(StepAction::Skip);
        }
        ui.with_layout(widgets::end_layout(Align::Center), |ui| {
            let why = active
                .and_then(|(_, s)| blocker(s.id, has_jaw_scan, has_units))
                .or(margin_blocker);
            let next_primary = active.is_some()
                && why.is_none()
                && ctx.is_primary(GuidedPrimary::FooterNext, true);
            let disabled_tip = why
                .map(localized_blocker)
                .unwrap_or_else(|| tr!("workflow-all-done"));
            if ctx
                .button(
                    ui,
                    &crate::toolbar::next_label_localized(session),
                    active.is_some() && why.is_none(),
                    next_primary,
                )
                .on_disabled_hover_text(disabled_tip)
                .clicked()
            {
                action = Some(StepAction::Next);
            }
        });
    });
    action
}

fn guided_stage_header(ui: &mut Ui, stage: Option<GuidedStage>, p: &Palette) {
    let total = GuidedStage::ALL.len();
    let label = match stage {
        Some(s) => tr!(
            "guided-stage-progress",
            current = s.index() + 1,
            total = total,
            stage = s.raw_title()
        ),
        None => tr!("guided-stages-complete", total = total),
    };
    ui.label(RichText::new(label).size(SIZE_SMALL).color(p.text_dim));
    let (bar_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    let gap = 4.0;
    let seg_w = ((bar_rect.width() - gap * (total - 1) as f32) / total as f32).max(4.0);
    let radius = CornerRadius::same(3);
    let rtl = i18n::is_rtl();
    for s in GuidedStage::ALL {
        let i = s.index();
        let x = if rtl {
            bar_rect.right() - (i + 1) as f32 * seg_w - i as f32 * gap
        } else {
            bar_rect.left() + i as f32 * (seg_w + gap)
        };
        let seg = Rect::from_min_size(egui::pos2(x, bar_rect.top()), vec2(seg_w, 6.0));
        let reached = stage.is_none_or(|cur| i <= cur.index());
        ui.painter()
            .rect_filled(seg, radius, if reached { p.accent } else { p.border });
    }
    ui.add_space(4.0);
    let col_w = ((ui.available_width() - 6.0) * 0.5).max(80.0);
    for row in GuidedStage::ALL.chunks(2) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for &s in row {
                let is_current = stage == Some(s);
                let is_done = stage.is_none_or(|cur| s.index() < cur.index());
                let text = s.numbered_label();
                let rt = RichText::new(text).size(SIZE_SMALL);
                let rt = if is_current {
                    rt.color(p.accent).strong()
                } else if is_done {
                    rt.color(p.text)
                } else {
                    rt.color(p.text_dim)
                };
                ui.allocate_ui_with_layout(
                    vec2(col_w, 15.0),
                    widgets::row_layout(Align::Center),
                    |ui| {
                        ui.label(rt);
                    },
                );
            }
        });
    }
}

pub fn reachable(session: &Session, index: usize) -> bool {
    session.status(index) == StepStatus::Active || session.clone().go_to(index).is_ok()
}

fn progress_bar(ui: &mut Ui, fraction: f32, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(rect, radius, p.border);
    if fraction > 0.0 {
        let w = (rect.width() * fraction.clamp(0.0, 1.0)).max(6.0);
        let fill = if i18n::is_rtl() {
            Rect::from_min_max(egui::pos2(rect.right() - w, rect.top()), rect.max)
        } else {
            Rect::from_min_size(rect.min, vec2(w, rect.height()))
        };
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
    let rtl = i18n::is_rtl();
    let shift = if rtl { tick * 0.5 } else { -tick * 0.5 };
    let text_at = rect.center() - galley.size() * 0.5 + vec2(shift, 0.0);
    ui.painter().galley(text_at, galley, ink);
    if mark.done {
        let tick_x = if rtl {
            rect.left() + 3.0 + CHIP_TICK * 0.5
        } else {
            rect.right() - 3.0 - CHIP_TICK * 0.5
        };
        let at = Rect::from_center_size(egui::pos2(tick_x, rect.center().y), Vec2::splat(9.0));
        paint_icon(ui.painter(), Icon::Check, at, ink);
    }
    if let Some(unit) = case.unit(tooth) {
        let id = if mark.done {
            match step {
                StepId::Margin => "chip-hover-margin-done",
                StepId::InsertionAxis => "chip-hover-axis-done",
                StepId::InnerSurface => "chip-hover-inner-done",
                StepId::Anatomy => "chip-hover-anatomy-done",
                StepId::Occlusion => "chip-hover-contacts-done",
                _ => "chip-hover-done",
            }
        } else if mark.needs_trace {
            "chip-hover-needs-trace"
        } else {
            "chip-hover"
        };
        let tip = tr!(
            id,
            tooth = tooth.to_string(),
            kind = i18n::restoration_logical(unit.kind)
        );
        response = response.on_hover_text(tip);
    }
    mark.clickable && response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn active_card(
    ui: &mut Ui,
    view: &WorkflowView<'_>,
    index: usize,
    id: StepId,
    teeth: &[Fdi],
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let p = ctx.p;
    let session = view.session;
    let mut action = None;
    let term_tip = step_term(id).map(TechnicalTerm::tooltip_logical);
    ui.horizontal(|ui| {
        let mut title = ui.label(RichText::new(step_title(id)).heading().color(p.text));
        if let Some(tip) = &term_tip {
            title = hover_tooltip(title, tip);
        }
        let _ = title;
        if id.is_optional() {
            ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                ui.label(
                    RichText::new(tr!("workflow-optional"))
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
            });
        }
    });
    let mut summary = wrapped_label(
        ui,
        &step_summary_logical(id),
        FontId::proportional(SIZE_BODY),
        p.text_dim,
    );
    if let Some(tip) = &term_tip {
        summary = hover_tooltip(summary, tip);
    }
    let _ = summary;
    if !teeth.is_empty() {
        ui.add_space(2.0);
        widgets::horizontal_wrapped(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            ui.label(
                RichText::new(tr!("workflow-teeth"))
                    .size(SIZE_SMALL)
                    .color(p.text_dim),
            );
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
        wrapped_label_strong(
            ui,
            &tr_logical!("workflow-add-restoration"),
            FontId::proportional(SIZE_BODY),
            p.accent,
        );
        ui.add_space(4.0);
    }
    if let Some(card) = view.margin.as_ref().filter(|_| id == StepId::Margin) {
        if let Some(a) = margin_section(ui, card, view.case, ctx) {
            action = Some(a);
        }
    } else if let Some(card) = view.orient.as_ref().filter(|_| id == StepId::Orient) {
        if let Some(a) = orient_section(ui, card, ctx) {
            action = Some(a);
        }
    } else if let Some(card) = view.axis.as_ref().filter(|_| id == StepId::InsertionAxis) {
        let margin_step = session
            .steps()
            .iter()
            .position(|s| s.id == StepId::Margin && s.teeth.contains(&card.tooth));
        if let Some(a) = axis_section(ui, card, margin_step, ctx) {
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
        if let Some(a) = inner_section(ui, card, margin_step, axis_step, ctx) {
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
        if let Some(a) = anatomy_section(ui, card, steps, ctx) {
            action = Some(a);
        }
    } else if let Some(card) = view.pontic.as_ref().filter(|_| id == StepId::PonticBase) {
        if let Some(a) = pontic_base_section(ui, card, ctx) {
            action = Some(a);
        }
    } else if let Some(card) = view.contacts.as_ref().filter(|_| id == StepId::Occlusion) {
        let anatomy_step = session
            .steps()
            .iter()
            .position(|s| s.id == StepId::Anatomy && s.teeth.contains(&card.tooth));
        if let Some(a) = contacts_section(ui, card, anatomy_step, ctx) {
            action = Some(a);
        }
    } else if let Some(card) = view
        .connectors
        .as_ref()
        .filter(|_| id == StepId::Connectors)
    {
        connectors_section(ui, card, p);
    } else if let Some(card) = view.export.as_ref().filter(|_| id == StepId::Finish) {
        if let Some(a) = export_section(ui, card, ctx) {
            action = Some(a);
        }
    } else if id == StepId::Scans {
        let note = if view.has_jaw_scan {
            tr_logical!("workflow-scans-ready")
        } else {
            tr_logical!("workflow-needs-jaw-scan")
        };
        note_box(ui, &note, p);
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
                ui.spacing_mut().item_spacing.y = 6.0;
                let banner = if ctx.guided {
                    tr_logical!("auto-design-running-guided", stage = stage)
                } else {
                    tr_logical!("auto-design-running-expert", stage = stage)
                };
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    wrapped_label_strong(ui, &banner, FontId::proportional(SIZE_SMALL), p.text);
                });
                ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                    let is_primary = ctx.is_primary(GuidedPrimary::CancelAutoDesign, false);
                    if hover_tooltip(
                        ctx.button(ui, &tr!("auto-design-cancel"), true, is_primary),
                        &tr_logical!("auto-design-cancel-tip"),
                    )
                    .clicked()
                    {
                        action = Some(StepAction::CancelAutoDesign);
                    }
                });
            });
    } else if can_show_auto_design(view, id) {
        ui.add_space(6.0);
        let label = if ctx.guided {
            tr!("auto-design-start-guided")
        } else {
            tr!("auto-design-start-expert")
        };
        let is_primary = ctx.is_primary(GuidedPrimary::DesignAutomatically, true);
        if hover_tooltip(
            ctx.button(ui, &label, true, is_primary),
            &tr_logical!("auto-design-tip"),
        )
        .clicked()
        {
            action = Some(StepAction::DesignWithDefaults);
        }
    }
    if !ctx.guided {
        let targets = crate::step_parameters::targets(view.case, session, view.tooth, None);
        if !targets.is_empty() {
            ui.add_space(6.0);
            let tip = tr_logical!(
                "step-apply-other-teeth-tip",
                what = crate::step_parameters::label_logical(id)
            );
            if hover_tooltip(
                ctx.button(
                    ui,
                    &tr!("step-apply-other-teeth", count = targets.len()),
                    true,
                    false,
                ),
                &tip,
            )
            .clicked()
            {
                action = Some(StepAction::ApplyParameters(
                    crate::step_parameters::Scope::Step,
                ));
            }
        }
    }
    if let Some(error) = view.error {
        wrapped_label_italics(ui, error, FontId::proportional(SIZE_SMALL), p.text_dim);
    }
    action
}

/// The Margin step's tooth, hint, length, busy state, error and commands.
fn margin_section(
    ui: &mut Ui,
    card: &MarginCard,
    case: &Case,
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let p = ctx.p;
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
                    RichText::new(tr!("tooth-menu-title", tooth = card.tooth.to_string()))
                        .strong()
                        .color(p.text),
                );
                ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                    if let Some(busy) = &card.busy {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    } else if let Some(length) = card.length_mm {
                        ui.label(
                            RichText::new(format!("{} mm", widgets::fmt_mm(length, 2)))
                                .color(p.text)
                                .strong(),
                        );
                        let lbl = ui.label(
                            RichText::new(tr!("margin-length"))
                                .size(SIZE_SMALL)
                                .color(p.text_dim),
                        );
                        let _ = hover_tooltip(lbl, &TechnicalTerm::MarginLine.tooltip_logical());
                    }
                });
            });
            let hint = if card.waypoints.is_some() {
                if card.magnetic {
                    tr_logical!("margin-magnetic-hint")
                } else {
                    tr_logical!("margin-manual-hint")
                }
            } else if has_margin && card.can_guide {
                tr_logical!("margin-drag-guide-hint")
            } else if has_margin {
                tr_logical!("margin-drag-hint")
            } else {
                tr_logical!("margin-hint")
            };
            if let Some(note) = &card.note {
                // Detection failed: the one sentence on what to do replaces the hint.
                wrapped_label_strong(ui, note, FontId::proportional(SIZE_SMALL), p.text);
            } else {
                wrapped_label(ui, &hint, FontId::proportional(SIZE_SMALL), p.text_dim);
            }
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
            }
            if let Some(count) = card.waypoints {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr!("margin-waypoints", count = count))
                            .size(SIZE_SMALL)
                            .color(p.text),
                    );
                    ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                        let mut mag = card.magnetic;
                        if hover_tooltip(
                            widgets::checkbox(
                                ui,
                                &mut mag,
                                RichText::new(tr!("margin-magnetic-snap")).size(SIZE_SMALL),
                            ),
                            &tr_logical!("margin-magnetic-snap-tip"),
                        )
                        .changed()
                        {
                            action = Some(StepAction::SetMagnetic(mag));
                        }
                    });
                });
            } else if card.guides > 0 {
                ui.label(
                    RichText::new(tr!("margin-guides", count = card.guides))
                        .size(SIZE_SMALL)
                        .color(p.text),
                );
            }
            widgets::horizontal_wrapped(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                if card.waypoints.is_some() {
                    let close_primary = ctx.is_primary(GuidedPrimary::CloseMargin, true);
                    if hover_tooltip(
                        ctx.button(ui, &tr!("margin-close"), card.can_finish, close_primary),
                        &tr_logical!("margin-close-tip"),
                    )
                    .clicked()
                    {
                        action = Some(StepAction::FinishTrace);
                    }
                    if hover_tooltip(
                        ctx.button(ui, &tr!("margin-undo-point"), card.can_undo_point, false),
                        &tr_logical!("margin-undo-point-tip"),
                    )
                    .clicked()
                    {
                        action = Some(StepAction::UndoPoint);
                    }
                    if hover_tooltip(
                        ctx.button(ui, &tr!("auto-design-cancel"), true, false),
                        &tr_logical!("margin-cancel-tip"),
                    )
                    .clicked()
                    {
                        action = Some(StepAction::CancelTrace);
                    }
                } else {
                    if hover_tooltip(
                        ctx.button(ui, &tr!("margin-magnetic-trace"), true, false),
                        &tr_logical!("margin-magnetic-trace-tip"),
                    )
                    .clicked()
                    {
                        action = Some(StepAction::MagneticTrace);
                    }
                    if hover_tooltip(
                        ctx.button(ui, &tr!("margin-trace-hand"), true, false),
                        &tr_logical!("margin-trace-hand-tip"),
                    )
                    .clicked()
                    {
                        action = Some(StepAction::TraceByHand);
                    }
                }
                if hover_tooltip(
                    ctx.button(
                        ui,
                        &tr!("margin-detect-again"),
                        card.can_detect_again,
                        false,
                    ),
                    &tr_logical!("margin-detect-again-tip"),
                )
                .on_disabled_hover_text(tr!("margin-hint"))
                .clicked()
                {
                    action = Some(StepAction::DetectAgain);
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("margin-clear"), has_margin, false),
                    &tr_logical!("margin-clear-tip"),
                )
                .clicked()
                {
                    action = Some(StepAction::ClearMargin);
                }
            });
            if has_margin && card.waypoints.is_none() {
                more_section(ui, ("margin_more", card.tooth), ctx.guided, p, |ui| {
                    widgets::horizontal_wrapped(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                        let lbl = ui.label(
                            RichText::new(tr!("margin-shift-line"))
                                .size(SIZE_SMALL)
                                .color(p.text_dim),
                        );
                        let _ = hover_tooltip(lbl, &TechnicalTerm::MarginLine.tooltip_logical());
                        let step = crate::margin_step::MARGIN_NUDGE_MM;
                        if hover_tooltip(
                            ctx.button(ui, "\u{2212}0.05 mm", card.busy.is_none(), false),
                            &tr_logical!("margin-nudge-down-tip"),
                        )
                        .clicked()
                        {
                            action = Some(StepAction::NudgeMargin(-step));
                        }
                        if hover_tooltip(
                            ctx.button(ui, "+0.05 mm", card.busy.is_none(), false),
                            &tr_logical!("margin-nudge-up-tip"),
                        )
                        .clicked()
                        {
                            action = Some(StepAction::NudgeMargin(step));
                        }
                    });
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
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let p = ctx.p;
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
                    RichText::new(tr!("tooth-menu-title", tooth = card.tooth.to_string()))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = &card.busy {
                    ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            if !card.has_margin {
                let lbl = wrapped_label(
                    ui,
                    &tr_logical!("axis-needs-margin"),
                    FontId::proportional(SIZE_SMALL),
                    p.text_dim,
                );
                let _ = hover_tooltip(lbl, &TechnicalTerm::MarginLine.tooltip_logical());
                if let Some(index) = margin_step {
                    let is_primary = ctx.is_primary(GuidedPrimary::GoToPrerequisite, true);
                    if hover_tooltip(
                        ctx.button(ui, &tr!("axis-margin-step"), true, is_primary),
                        &TechnicalTerm::MarginLine.tooltip_logical(),
                    )
                    .clicked()
                    {
                        action = Some(StepAction::Tooth(index, card.tooth));
                    }
                }
                return;
            }
            undercut_legend(ui, p);
            if card.is_clear() {
                let lbl = wrapped_label_strong(
                    ui,
                    &tr_logical!("axis-clear-note"),
                    FontId::proportional(SIZE_SMALL),
                    p.accent,
                );
                let _ = hover_tooltip(lbl, &TechnicalTerm::Undercut.tooltip_logical());
            }
            let lbl = wrapped_label(
                ui,
                &tr_logical!("axis-drag-hint"),
                FontId::proportional(SIZE_SMALL),
                p.text_dim,
            );
            let _ = hover_tooltip(lbl, &TechnicalTerm::InsertionAxis.tooltip_logical());
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
            }
            more_section(ui, ("axis_more", card.tooth), ctx.guided, p, |ui| {
                let value = |ui: &mut Ui, name: String, tip: String, text: Option<String>| {
                    ui.horizontal(|ui| {
                        let _ = hover_tooltip(
                            ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim)),
                            &tip,
                        );
                        ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                            let text = text.unwrap_or_else(|| "\u{2013}".to_owned());
                            let _ = hover_tooltip(
                                ui.label(
                                    RichText::new(text).size(SIZE_SMALL).color(p.text).strong(),
                                ),
                                &tip,
                            );
                        });
                    });
                };
                let degrees = |d: f64| format!("{}\u{b0}", widgets::fmt_mm(d, 1));
                value(
                    ui,
                    tr!("axis-tilt"),
                    TechnicalTerm::InsertionAxis.tooltip_logical(),
                    card.tilt_deg.map(degrees),
                );
                value(
                    ui,
                    tr!("axis-undercut-area"),
                    TechnicalTerm::Undercut.tooltip_logical(),
                    card.undercut_mm2
                        .map(|a| format!("{} mm\u{b2}", widgets::fmt_mm(a, 2))),
                );
                value(
                    ui,
                    tr!("axis-min-draft"),
                    TechnicalTerm::Draft.tooltip_logical(),
                    card.min_draft_deg.map(degrees),
                );
                if card.bridge_abutments >= 2 {
                    let mut shared = card.bridge_common;
                    if hover_tooltip(
                        widgets::checkbox(
                            ui,
                            &mut shared,
                            tr!("axis-bridge-common", count = card.bridge_abutments),
                        ),
                        &tr_logical!("axis-bridge-common-tip"),
                    )
                    .changed()
                    {
                        action = Some(StepAction::SetBridgeCommonAxis(shared));
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let best_primary = !ctx.guided;
                if hover_tooltip(
                    ctx.button(ui, &tr!("axis-best"), card.busy.is_none(), best_primary),
                    &tr_logical!("axis-best-tip"),
                )
                .clicked()
                {
                    action = Some(StepAction::BestAxis);
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("axis-from-view"), true, false),
                    &tr_logical!("axis-from-view-tip"),
                )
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
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let p = ctx.p;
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
                    RichText::new(tr!("tooth-menu-title", tooth = card.tooth.to_string()))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = &card.busy {
                    ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            let missing = if !card.has_margin {
                Some((
                    tr_logical!("axis-needs-margin"),
                    tr!("axis-margin-step"),
                    margin_step,
                ))
            } else if !card.has_axis {
                Some((
                    tr_logical!("inner-needs-axis"),
                    tr!("inner-axis-step"),
                    axis_step,
                ))
            } else {
                None
            };
            if let Some((hint, button, index)) = missing {
                wrapped_label(ui, &hint, FontId::proportional(SIZE_SMALL), p.text_dim);
                if let Some(index) = index {
                    let is_primary = ctx.is_primary(GuidedPrimary::GoToPrerequisite, true);
                    if ctx.button(ui, &button, true, is_primary).clicked() {
                        action = Some(StepAction::Tooth(index, card.tooth));
                    }
                }
                return;
            }
            more_section(ui, ("inner_more", card.tooth), ctx.guided, p, |ui| {
                for (idx, (param, &value)) in
                    InnerParam::ALL.into_iter().zip(&card.values).enumerate()
                {
                    let edited = card.param_overridden[idx];
                    let tip = match param {
                        InnerParam::CementGap => TechnicalTerm::CementGap.tooltip_logical(),
                        InnerParam::SealGap
                        | InnerParam::SealWidth
                        | InnerParam::TransitionWidth => TechnicalTerm::Seal.tooltip_logical(),
                    };
                    ui.horizontal(|ui| {
                        let label = if edited {
                            RichText::new(tr!(
                                "inner-param-overridden",
                                param = param.label_logical()
                            ))
                            .size(SIZE_SMALL)
                            .color(p.accent)
                            .strong()
                        } else {
                            RichText::new(param.label())
                                .size(SIZE_SMALL)
                                .color(p.text_dim)
                        };
                        let _ = hover_tooltip(ui.label(label), &tip);
                        ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                            if edited {
                                let reset_param = if i18n::language() == i18n::Language::English {
                                    param.name().to_lowercase()
                                } else {
                                    param.label_logical()
                                };
                                let reset_tip =
                                    tr_logical!("inner-reset-param-tip", param = reset_param);
                                if hover_tooltip(compact_button(ui, "\u{21ba}", true), &reset_tip)
                                    .clicked()
                                {
                                    action = Some(StepAction::ResetInnerParam(param));
                                }
                            }
                            let mut v = value;
                            let step = 10f64.powi(-(param.decimals() as i32));
                            let r = hover_tooltip(
                                ui.add(
                                    egui::DragValue::new(&mut v)
                                        .range(card.ranges[idx].clone())
                                        .speed(step)
                                        .fixed_decimals(param.decimals())
                                        .suffix(" mm"),
                                ),
                                &tip,
                            );
                            if r.changed() {
                                action = Some(StepAction::SetInner(param, v, r.dragged()));
                            } else if r.drag_stopped() {
                                action = Some(StepAction::EndInnerDrag);
                            }
                        });
                    });
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("inner-reset"), card.overridden, false),
                    &tr_logical!("inner-reset-tip"),
                )
                .clicked()
                {
                    action = Some(StepAction::ResetInner);
                }
            });
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
                if let Some(index) = axis_step
                    && hover_tooltip(
                        ctx.button(ui, &tr!("inner-axis-step"), true, false),
                        &tr_logical!("inner-axis-step-tip"),
                    )
                    .clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
            }
            let mut on = card.section;
            if hover_tooltip(
                widgets::checkbox(ui, &mut on, tr!("inner-section")),
                &tr_logical!("inner-section-tip"),
            )
            .changed()
            {
                action = Some(StepAction::ToggleSection);
            }
        });
    action
}

/// The Anatomy step's card. `steps` are the indices of the Margin, Insertion axis and Inner
/// surface steps for the tooth, for the buttons to a missing step.
fn anatomy_section(
    ui: &mut Ui,
    card: &AnatomyCard,
    steps: [Option<usize>; 3],
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let p = ctx.p;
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
                    RichText::new(tr!("tooth-menu-title", tooth = card.tooth.to_string()))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = card.busy.as_ref().filter(|_| !card.pontic) {
                    ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            wrapped_label(
                ui,
                &tr_logical!("anatomy-crowns-from", library = card.library.as_str()),
                FontId::proportional(SIZE_SMALL),
                p.text_dim,
            );
            if let Some(error) = &card.library_error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
            }
            if let Some(note) = &card.library_note {
                wrapped_label(ui, note, FontId::proportional(SIZE_SMALL), p.accent);
            }
            if card.pontic {
                wrapped_label(
                    ui,
                    &tr_logical!("anatomy-pontic-note"),
                    FontId::proportional(SIZE_SMALL),
                    p.text_dim,
                );
                return;
            }
            let missing = if !card.has_margin {
                Some((
                    tr_logical!("axis-needs-margin"),
                    tr!("axis-margin-step"),
                    margin_step,
                ))
            } else if !card.has_axis {
                Some((
                    tr_logical!("inner-needs-axis"),
                    tr!("inner-axis-step"),
                    axis_step,
                ))
            } else {
                None
            };
            if let Some((hint, button, index)) = missing {
                wrapped_label(ui, &hint, FontId::proportional(SIZE_SMALL), p.text_dim);
                if let Some(index) = index {
                    let is_primary = ctx.is_primary(GuidedPrimary::GoToPrerequisite, true);
                    if ctx.button(ui, &button, true, is_primary).clicked() {
                        action = Some(StepAction::Tooth(index, card.tooth));
                    }
                }
                return;
            }
            if let Some((thickness, area)) = card.report {
                let rows = [
                    (
                        tr!("anatomy-min-thickness"),
                        format!("{} mm", widgets::fmt_mm(thickness, 3)),
                    ),
                    (
                        tr!("anatomy-thickened"),
                        format!("{} mm\u{b2}", widgets::fmt_mm(area, 1)),
                    ),
                ];
                for (name, text) in rows {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                        ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                            ui.label(RichText::new(text).size(SIZE_SMALL).color(p.text).strong());
                        });
                    });
                }
            }
            more_section(ui, ("anatomy_more", card.tooth), ctx.guided, p, |ui| {
                for (param, &value) in AnatomyParam::ALL.into_iter().zip(&card.values) {
                    let name = param.name();
                    let (v, changed, dragged, stopped) = slider_row(
                        ui,
                        SliderSpec {
                            label: &name,
                            tooltip: None,
                            range: param.range(),
                            step_by: 1.0,
                            decimals: 0,
                            suffix: param.unit(),
                        },
                        value,
                        p,
                    );
                    if changed {
                        action = Some(StepAction::SetAnatomy(param, v, dragged));
                    } else if stopped {
                        action = Some(StepAction::EndAnatomyDrag);
                    }
                }
                let step = format!("{NUDGE_MM:.1}");
                let axes = [
                    (
                        tr!("anatomy-offset-mesial"),
                        tr_logical!("anatomy-dir-distal"),
                        tr_logical!("anatomy-dir-mesial"),
                    ),
                    (
                        tr!("anatomy-offset-facial"),
                        tr_logical!("anatomy-dir-lingual"),
                        tr_logical!("anatomy-dir-facial"),
                    ),
                    (
                        tr!("anatomy-offset-occlusal"),
                        tr_logical!("anatomy-dir-cervical"),
                        tr_logical!("anatomy-dir-occlusal"),
                    ),
                ];
                for (axis, ((name, minus, plus), &value)) in
                    axes.iter().zip(&card.offset).enumerate()
                {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                        ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                            if compact_button(ui, "+", true)
                                .on_hover_text(tr!(
                                    "anatomy-nudge-tip",
                                    direction = plus.as_str(),
                                    step = step.as_str()
                                ))
                                .clicked()
                            {
                                action = Some(StepAction::NudgeAnatomy(axis, NUDGE_MM));
                            }
                            ui.label(
                                RichText::new(format!("{} mm", widgets::fmt_signed(value, 1)))
                                    .size(SIZE_SMALL)
                                    .color(p.text),
                            );
                            if compact_button(ui, "\u{2212}", true)
                                .on_hover_text(tr!(
                                    "anatomy-nudge-tip",
                                    direction = minus.as_str(),
                                    step = step.as_str()
                                ))
                                .clicked()
                            {
                                action = Some(StepAction::NudgeAnatomy(axis, -NUDGE_MM));
                            }
                        });
                    });
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("anatomy-reset"), card.adjusted, false),
                    &tr_logical!("anatomy-reset-tip"),
                )
                .clicked()
                {
                    action = Some(StepAction::ResetAnatomy);
                }
            });
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
                if card.inner_failed
                    && let Some(index) = inner_step
                    && hover_tooltip(
                        ctx.button(ui, &tr!("anatomy-inner-step"), true, false),
                        &tr_logical!("anatomy-inner-step-tip"),
                    )
                    .clicked()
                {
                    action = Some(StepAction::Tooth(index, card.tooth));
                }
            }
        });
    action
}

/// The Pontic base step's card: base type, gingiva clearance, measured distances and Reset.
fn pontic_base_section(
    ui: &mut Ui,
    card: &PonticBaseCard,
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let p = ctx.p;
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
                    RichText::new(tr!("tooth-menu-title", tooth = card.tooth.to_string()))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = &card.busy {
                    ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!("pontic-base-type"))
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt(("pontic_base_type", card.tooth))
                        .selected_text(i18n::pontic_base_kind(card.kind))
                        .width(146.0)
                        .show_ui(ui, |ui| {
                            ui.with_layout(widgets::panel_layout(), |ui| {
                                for kind in PonticBaseKind::ALL {
                                    if ui
                                        .selectable_label(
                                            kind == card.kind,
                                            i18n::pontic_base_kind(kind),
                                        )
                                        .clicked()
                                    {
                                        action = Some(StepAction::SetPonticBaseKind(kind));
                                    }
                                }
                            });
                        });
                });
            });
            wrapped_label(
                ui,
                &pontic_step::base_type_hint(card.kind),
                FontId::proportional(SIZE_SMALL),
                p.text_dim,
            );
            more_section(ui, ("pontic_more", card.tooth), ctx.guided, p, |ui| {
                let label = tr!("pontic-gingiva-clearance");
                let (v, changed, dragged, stopped) = slider_row(
                    ui,
                    SliderSpec {
                        label: &label,
                        tooltip: Some(tr_logical!("pontic-clearance-tip")),
                        range: CLEARANCE_RANGE,
                        step_by: 0.01,
                        decimals: 2,
                        suffix: " mm",
                    },
                    card.clearance,
                    p,
                );
                if changed {
                    action = Some(StepAction::SetPonticClearance(v, dragged));
                } else if stopped {
                    action = Some(StepAction::EndPonticDrag);
                }
                if card.kind == PonticBaseKind::Sanitary {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr!("pontic-target-gap"))
                                .size(SIZE_SMALL)
                                .color(p.text_dim),
                        );
                        ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} mm",
                                    widgets::fmt_mm(card.target_gap, 2)
                                ))
                                .size(SIZE_SMALL)
                                .color(p.text)
                                .strong(),
                            );
                        });
                    });
                }
                if let Some(report) = &card.report {
                    let mean_label = if card.kind == PonticBaseKind::Sanitary {
                        tr!("pontic-underside-mean")
                    } else {
                        tr!("pontic-contact-mean")
                    };
                    for (name, val) in [
                        (tr!("pontic-min-distance"), report.min_distance),
                        (mean_label, report.mean_contact_distance),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                            ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{} mm", widgets::fmt_signed(val, 3)))
                                        .size(SIZE_SMALL)
                                        .color(p.text)
                                        .strong(),
                                );
                            });
                        });
                    }
                    if report.max_shortfall > 0.05 {
                        wrapped_label(
                            ui,
                            &tr_logical!(
                                "pontic-shortfall",
                                amount = widgets::fmt_mm(report.max_shortfall, 2)
                            ),
                            FontId::proportional(SIZE_SMALL),
                            p.danger,
                        );
                    }
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("pontic-reset"), card.adjusted, false),
                    &tr_logical!("pontic-reset-tip"),
                )
                .clicked()
                {
                    action = Some(StepAction::ResetPonticBase);
                }
            });
            if !card.has_jaw_scan {
                wrapped_label(
                    ui,
                    &tr_logical!("pontic-needs-jaw-scan"),
                    FontId::proportional(SIZE_SMALL),
                    p.text_dim,
                );
            }
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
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
    ctx: &mut RenderCtx<'_>,
) -> Option<StepAction> {
    let p = ctx.p;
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
                    RichText::new(tr!("tooth-menu-title", tooth = card.tooth.to_string()))
                        .strong()
                        .color(p.text),
                );
                if let Some(busy) = &card.busy {
                    ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                        ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    });
                }
            });
            if !card.has_crown {
                wrapped_label(
                    ui,
                    &tr_logical!("contact-no-crown"),
                    FontId::proportional(SIZE_SMALL),
                    p.text_dim,
                );
                if let Some(index) = anatomy_step {
                    let is_primary = ctx.is_primary(GuidedPrimary::GoToPrerequisite, true);
                    if ctx
                        .button(ui, &tr!("contact-anatomy-step"), true, is_primary)
                        .clicked()
                    {
                        action = Some(StepAction::Tooth(index, card.tooth));
                    }
                }
                return;
            }
            more_section(ui, ("contacts_more", card.tooth), ctx.guided, p, |ui| {
                for (param, &value) in ContactParam::ALL.into_iter().zip(&card.values) {
                    let name = param.label();
                    let tip = match param {
                        ContactParam::Proximal => TechnicalTerm::ProximalContact.tooltip_logical(),
                        ContactParam::Occlusal => {
                            TechnicalTerm::OcclusalClearance.tooltip_logical()
                        }
                    };
                    let (v, changed, dragged, stopped) = slider_row(
                        ui,
                        SliderSpec {
                            label: &name,
                            tooltip: Some(tip),
                            range: param.range(),
                            step_by: 0.01,
                            decimals: 2,
                            suffix: " mm",
                        },
                        value,
                        p,
                    );
                    if changed {
                        action = Some(StepAction::SetContact(param, v, dragged));
                    } else if stopped {
                        action = Some(StepAction::EndContactDrag);
                    }
                }
            });
            if !card.antagonist {
                let lbl = wrapped_label(
                    ui,
                    &tr_logical!("contact-no-antagonist-note"),
                    FontId::proportional(SIZE_SMALL),
                    p.text_dim,
                );
                let _ = hover_tooltip(lbl, &TechnicalTerm::Antagonist.tooltip_logical());
            }
            let adapt_primary = ctx.is_primary(GuidedPrimary::AdaptContacts, true);
            if hover_tooltip(
                ctx.button(
                    ui,
                    &tr!("contact-adapt"),
                    card.busy.is_none(),
                    adapt_primary,
                ),
                &tr_logical!("contact-adapt-tip"),
            )
            .clicked()
            {
                action = Some(StepAction::AdaptContacts);
            }
            if card.outdated {
                wrapped_label(
                    ui,
                    &tr_logical!("contact-outdated"),
                    FontId::proportional(SIZE_SMALL),
                    p.accent,
                );
            }
            if let Some(report) = &card.report {
                let no_neighbour = tr_logical!("contact-no-neighbour");
                let no_antagonist = tr_logical!("contact-no-antagonist");
                let mm = |v: Option<f64>, none: &str| {
                    v.map_or_else(
                        || none.to_owned(),
                        |v| format!("{} mm", widgets::fmt_mm(v, 3)),
                    )
                };
                let rows = [
                    (
                        tr!("contact-mesial"),
                        Some(TechnicalTerm::ProximalContact.tooltip_logical()),
                        mm(report.mesial, &no_neighbour),
                        report.mesial.is_none(),
                        report.mesial.is_some_and(|v| {
                            ContactParam::Proximal.needs_review(v, card.values[0])
                        }),
                    ),
                    (
                        tr!("contact-distal"),
                        Some(TechnicalTerm::ProximalContact.tooltip_logical()),
                        mm(report.distal, &no_neighbour),
                        report.distal.is_none(),
                        report.distal.is_some_and(|v| {
                            ContactParam::Proximal.needs_review(v, card.values[0])
                        }),
                    ),
                    (
                        tr!("contact-min-occlusal"),
                        Some(TechnicalTerm::OcclusalClearance.tooltip_logical()),
                        mm(report.occlusal, &no_antagonist),
                        report.occlusal.is_none(),
                        report.occlusal.is_some_and(|v| {
                            ContactParam::Occlusal.needs_review(v, card.values[1])
                        }),
                    ),
                    (
                        tr!("contact-moved-area"),
                        None,
                        format!("{} mm\u{b2}", widgets::fmt_mm(report.moved_area, 1)),
                        false,
                        false,
                    ),
                ];
                for (name, tip, logical_text, is_localized_none, review) in rows {
                    ui.horizontal(|ui| {
                        let mut lbl =
                            ui.label(RichText::new(name).size(SIZE_SMALL).color(p.text_dim));
                        if let Some(t) = &tip {
                            lbl = hover_tooltip(lbl, t);
                        }
                        let _ = lbl;
                        ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                            if review {
                                let lbl = ui.label(
                                    RichText::new(tr!(
                                        "contact-review-value",
                                        value = logical_text.as_str()
                                    ))
                                    .size(SIZE_SMALL)
                                    .color(p.danger)
                                    .strong(),
                                );
                                let _ = hover_tooltip(lbl, &tr_logical!("contact-review-tip"));
                            } else {
                                let display = if is_localized_none {
                                    crate::bidi::reorder(&logical_text)
                                } else {
                                    logical_text
                                };
                                let mut val = ui.label(
                                    RichText::new(display)
                                        .size(SIZE_SMALL)
                                        .color(p.text)
                                        .strong(),
                                );
                                if let Some(t) = &tip {
                                    val = hover_tooltip(val, t);
                                }
                                let _ = val;
                            }
                        });
                    });
                }
                if !report.thickness_ok {
                    wrapped_label(
                        ui,
                        &tr_logical!("contact-thin-warning"),
                        FontId::proportional(SIZE_SMALL),
                        p.danger,
                    );
                }
            }
            let lbl = ui.label(
                RichText::new(tr!("contact-map-ref"))
                    .size(SIZE_SMALL)
                    .color(p.text_dim),
            );
            let _ = hover_tooltip(lbl, &TechnicalTerm::Antagonist.tooltip_logical());
            egui::ComboBox::from_id_salt(("contacts_map_ref", card.tooth))
                .selected_text(card.reference.label())
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    ui.with_layout(widgets::panel_layout(), |ui| {
                        for reference in crate::contacts_step::MapReference::OPTIONS {
                            let resp =
                                ui.selectable_label(reference == card.reference, reference.label());
                            let resp = if reference
                                == crate::contacts_step::MapReference::Antagonist
                            {
                                hover_tooltip(resp, &TechnicalTerm::Antagonist.tooltip_logical())
                            } else {
                                resp
                            };
                            if resp.clicked() {
                                action = Some(StepAction::MapReference(reference));
                            }
                        }
                    });
                });
            match card.map_available {
                Some(true) => distance_legend(ui, p),
                Some(false) => {
                    wrapped_label(
                        ui,
                        &tr_logical!("contact-no-reference"),
                        FontId::proportional(SIZE_SMALL),
                        p.text_dim,
                    );
                }
                None => {}
            }
            if let Some(note) = &card.note {
                wrapped_label(ui, note, FontId::proportional(SIZE_SMALL), p.text_dim);
            }
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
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
                    RichText::new(tr!("connectors-material-min"))
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                    if let Some(busy) = &card.busy {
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
                wrapped_label(
                    ui,
                    &tr_logical!("connectors-empty"),
                    FontId::proportional(SIZE_SMALL),
                    p.text_dim,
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
                                RichText::new(tr!(
                                    "connectors-row-title",
                                    a = row.connector.a.to_string(),
                                    b = row.connector.b.to_string()
                                ))
                                .strong()
                                .color(p.text),
                            );
                            ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(status_label(row.state))
                                        .size(SIZE_SMALL)
                                        .color(state_color)
                                        .strong(),
                                );
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr!("connectors-min-area"))
                                    .size(SIZE_SMALL)
                                    .color(p.text_dim),
                            );
                            ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(tr!(
                                        "connectors-min-area-value",
                                        area = widgets::fmt_mm(row.min_area_mm2, 1)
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
                            wrapped_label(ui, note, FontId::proportional(SIZE_SMALL), note_color);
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
                            wrapped_label(
                                ui,
                                &tr_logical!("connector-red-summary"),
                                FontId::proportional(SIZE_SMALL),
                                p.text,
                            );
                        });
                    });
            }
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
            }
        });
}

/// The Finish & export step's card: every unit's crown, the options and the export.
fn export_section(ui: &mut Ui, card: &ExportCard, ctx: &mut RenderCtx<'_>) -> Option<StepAction> {
    let p = ctx.p;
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
                wrapped_label(
                    ui,
                    &tr_logical!("export-no-restorations"),
                    FontId::proportional(SIZE_SMALL),
                    p.text_dim,
                );
            }
            for row in &card.rows {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr!(
                            "export-row-title",
                            tooth = row.tooth.to_string(),
                            kind = i18n::restoration_logical(row.kind)
                        ))
                        .strong()
                        .color(p.text),
                    );
                    ui.with_layout(widgets::end_layout(Align::Center), |ui| {
                        let (text, color) = match (&row.result, row.crown) {
                            (Some(Ok(_)), _) => (tr!("export-status-written"), p.accent),
                            (Some(Err(_)), _) => (tr!("export-status-failed"), p.danger),
                            (None, Some(_)) => (tr!("export-status-ready"), p.text),
                            (None, None) => (tr!("export-status-missing-crown"), p.text_dim),
                        };
                        ui.label(RichText::new(text).size(SIZE_SMALL).color(color));
                    });
                });
                match row.crown {
                    Some((triangles, thickness)) => {
                        let text = if let Some(Ok((written, bytes))) = &row.result {
                            tr_logical!(
                                "export-crown-written",
                                triangles = group_thousands(*written),
                                size = format_bytes(*bytes)
                            )
                        } else {
                            tr_logical!(
                                "export-crown-info",
                                triangles = group_thousands(triangles),
                                thickness = widgets::fmt_mm(thickness, 2)
                            )
                        };
                        wrapped_label(ui, &text, FontId::proportional(SIZE_SMALL), p.text_dim);
                    }
                    None => {
                        if let Some(index) = row.anatomy_step
                            && hover_tooltip(
                                ctx.button(ui, &tr!("contact-anatomy-step"), true, false),
                                &tr_logical!("export-anatomy-tip"),
                            )
                            .clicked()
                        {
                            action = Some(StepAction::Tooth(index, row.tooth));
                        }
                    }
                }
                if let Some(Err(error)) = &row.result {
                    wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
                }
            }
            ui.add_space(2.0);
            more_section(ui, "export_more", ctx.guided, p, |ui| {
                let mut simplify = card.simplify;
                if hover_tooltip(
                    ui.add_enabled_ui(!busy, |ui| {
                        widgets::checkbox(ui, &mut simplify, tr!("export-simplify"))
                    })
                    .inner,
                    &tr_logical!("export-simplify-tip"),
                )
                .changed()
                {
                    action = Some(StepAction::SetSimplify(simplify));
                }
                let mut axis_z = card.axis_z;
                if hover_tooltip(
                    ui.add_enabled_ui(!busy, |ui| {
                        widgets::checkbox(ui, &mut axis_z, tr!("export-axis-z"))
                    })
                    .inner,
                    &tr_logical!("export-axis-z-tip"),
                )
                .changed()
                {
                    action = Some(StepAction::SetAxisZ(axis_z));
                }
            });
            let ready = card.rows.iter().any(|r| r.crown.is_some());
            let zip_primary = !ctx.guided;
            let export_primary = ctx.is_primary(GuidedPrimary::ExportStl, false);
            widgets::horizontal_wrapped(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                if hover_tooltip(
                    ctx.button(ui, &tr!("export-zip"), ready && !busy, zip_primary),
                    &tr_logical!("export-zip-tip"),
                )
                .on_disabled_hover_text(tr!("export-stl-disabled"))
                .clicked()
                {
                    action = Some(StepAction::ExportZip);
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("export-stl"), ready && !busy, export_primary),
                    &tr_logical!("export-stl-tip"),
                )
                .on_disabled_hover_text(tr!("export-stl-disabled"))
                .clicked()
                {
                    action = Some(StepAction::ExportStl);
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("export-multi-zip"), !busy, false),
                    &tr_logical!("export-multi-zip-tip"),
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
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
            }
            for warning in &card.warnings {
                wrapped_label(
                    ui,
                    &tr_logical!("export-warning", warning = warning.as_str()),
                    FontId::proportional(SIZE_SMALL),
                    p.danger,
                );
            }
            if let Some(summary) = &card.summary {
                wrapped_label(ui, summary, FontId::proportional(SIZE_SMALL), p.text);
                if card.folder.is_some()
                    && hover_tooltip(
                        ctx.button(ui, &tr!("export-open-folder"), true, false),
                        &tr_logical!("export-open-folder-tip"),
                    )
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
        let lbl = ui.label(
            RichText::new(tr!("axis-undercut-legend", max = MAX_UNDERCUT_MM))
                .size(SIZE_SMALL)
                .color(p.text_dim),
        );
        let _ = hover_tooltip(lbl, &TechnicalTerm::Undercut.tooltip_logical());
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
            RichText::new(tr!(
                "contact-distance-legend",
                min = widgets::fmt_signed(MAP_MIN_MM, 1),
                max = widgets::fmt_signed(MAP_MAX_MM, 1)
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
fn orient_section(ui: &mut Ui, card: &OrientCard, ctx: &mut RenderCtx<'_>) -> Option<StepAction> {
    let p = ctx.p;
    let mut action = None;
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            if let Some(busy) = &card.busy {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    ui.label(RichText::new(busy).size(SIZE_SMALL).color(p.text_dim));
                });
            } else {
                let hint = if card.has_frame {
                    tr_logical!("orient-hint-framed")
                } else {
                    tr_logical!("orient-hint-unframed")
                };
                wrapped_label(ui, &hint, FontId::proportional(SIZE_SMALL), p.text_dim);
            }
            if let Some(error) = &card.error {
                wrapped_label(ui, error, FontId::proportional(SIZE_SMALL), p.danger);
            }
            if let Some(note) = &card.note {
                wrapped_label(ui, note, FontId::proportional(SIZE_SMALL), p.text_dim);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let auto_primary = ctx.is_primary(GuidedPrimary::AutoOrient, true);
                if hover_tooltip(
                    ctx.button(ui, &tr!("orient-auto"), card.busy.is_none(), auto_primary),
                    &tr_logical!("orient-auto-tip"),
                )
                .clicked()
                {
                    action = Some(StepAction::AutoOrient);
                }
                if hover_tooltip(
                    ctx.button(ui, &tr!("orient-reset"), card.has_frame, false),
                    &tr_logical!("orient-reset-tip"),
                )
                .clicked()
                {
                    action = Some(StepAction::ResetOrient);
                }
            });
        });
    action
}

fn note_box(ui: &mut Ui, logical_text: &str, p: &Palette) {
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            wrapped_label(
                ui,
                logical_text,
                FontId::proportional(SIZE_SMALL),
                p.text_dim,
            );
        });
}

fn finished_card(ui: &mut Ui, total: usize, guided: bool, p: &Palette) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 14.0, p.accent);
        paint_icon(
            ui.painter(),
            Icon::Check,
            Rect::from_center_size(rect.center(), Vec2::splat(14.0)),
            p.on_primary,
        );
        ui.label(
            RichText::new(tr!("workflow-complete-title"))
                .heading()
                .color(p.text),
        );
    });
    let body = if guided {
        tr_logical!("workflow-complete-body-guided", total = total)
    } else {
        tr_logical!("workflow-complete-body", total = total)
    };
    wrapped_label(ui, &body, FontId::proportional(SIZE_BODY), p.text_dim);
}

#[cfg(test)]
mod tests {
    use super::*;

    static EMPTY_RESULTS: ToothResults = ToothResults {
        inner_surface: Vec::new(),
        crown: Vec::new(),
        contacts: Vec::new(),
    };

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
                            guided: false,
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
        card.busy = Some("Mapping undercuts…".to_owned());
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
                    guided: false,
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
                        guided: false,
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

    #[test]
    fn stage_mapping_covers_every_step_and_auto_design_lands_on_check() {
        use dentcraft_case::RestorationKind;

        // Every StepId maps to one of the four stages, and all four stages are covered.
        let mut seen = std::collections::HashSet::new();
        for step in StepId::ALL {
            let stage = stage_for_step(step);
            seen.insert(stage);
            match step {
                StepId::Scans | StepId::Orient => assert_eq!(stage, GuidedStage::Scans),
                StepId::Margin => assert_eq!(stage, GuidedStage::Margin),
                StepId::InsertionAxis
                | StepId::InnerSurface
                | StepId::Anatomy
                | StepId::PonticBase
                | StepId::Sculpt => assert_eq!(stage, GuidedStage::AutoDesign),
                StepId::Occlusion | StepId::Connectors | StepId::Thickness | StepId::Finish => {
                    assert_eq!(stage, GuidedStage::CheckAndExport)
                }
            }
        }
        assert_eq!(seen.len(), GuidedStage::ALL.len());

        // Drive automatic design through `navigate_session_to_step` and `handle_auto_design_finish`
        // (app.rs's `Decision::Finish` handling) for Crown, Veneer, and Coping.
        for (kind, expected_landing) in [
            (RestorationKind::Crown, StepId::Occlusion),
            (RestorationKind::Veneer, StepId::Finish),
            (RestorationKind::Coping, StepId::Finish),
        ] {
            let mut case = Case::new("auto-stage");
            let tooth = Fdi::new(36).unwrap();
            case.set_unit(tooth, kind);
            let mut session = Session::for_case(&case);
            while session.current().unwrap().id != StepId::Margin {
                session.complete_working().unwrap();
            }

            let mut run = crate::auto_design::AutoDesign::start(tooth, false, false, false);
            let has_anatomy_step = session
                .steps()
                .iter()
                .any(|s| s.id == StepId::Anatomy && s.teeth.contains(&tooth));
            let has_contacts_step = session
                .steps()
                .iter()
                .any(|s| s.id == StepId::Occlusion && s.teeth.contains(&tooth));
            let mut finished = false;
            for _ in 0..32 {
                let current_step = session.current().map(|s| s.id);
                let running_view = WorkflowView {
                    session: &session,
                    case: &case,
                    guided: true,
                    has_jaw_scan: true,
                    error: None,
                    tooth: Some(tooth),
                    margin: None,
                    needs_trace: &[],
                    results: &EMPTY_RESULTS,
                    orient: None,
                    axis: None,
                    inner: None,
                    anatomy: None,
                    pontic: None,
                    contacts: None,
                    connectors: None,
                    export: None,
                    auto_design: Some("Designing…"),
                    can_auto_design: false,
                };
                assert_eq!(
                    stage_for_view(&running_view, current_step),
                    Some(GuidedStage::AutoDesign),
                    "{kind:?}: running auto-design must stay on AutoDesign stage"
                );
                match run.poll(crate::auto_design::Snapshot {
                    current_step,
                    busy: false,
                    ready: current_step == Some(run.stage.step()),
                    failed: false,
                    has_anatomy_step,
                    has_contacts_step,
                }) {
                    crate::auto_design::Decision::GoTo(step) => {
                        crate::app::navigate_session_to_step(&mut session, step);
                    }
                    crate::auto_design::Decision::Finish => {
                        // Veneer/Coping finish on Anatomy/InnerSurface (still AutoDesign) until
                        // app.rs's Decision::Finish handling advances to CheckAndExport.
                        if !has_contacts_step {
                            assert_eq!(
                                stage_for_step(session.current().unwrap().id),
                                GuidedStage::AutoDesign
                            );
                        }
                        crate::app::handle_auto_design_finish(&mut session, true);
                        finished = true;
                        break;
                    }
                    crate::auto_design::Decision::Wait => {}
                    crate::auto_design::Decision::Abort => panic!("unexpected abort"),
                }
            }
            assert!(
                finished,
                "{kind:?}: auto-design did not reach Decision::Finish"
            );
            assert_eq!(session.current().unwrap().id, expected_landing, "{kind:?}");
            let landed = WorkflowView {
                session: &session,
                case: &case,
                guided: true,
                has_jaw_scan: true,
                error: None,
                tooth: Some(tooth),
                margin: None,
                needs_trace: &[],
                results: &EMPTY_RESULTS,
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
            };
            assert_eq!(
                stage_for_view(&landed, session.current().map(|s| s.id)),
                Some(GuidedStage::CheckAndExport),
                "{kind:?}: must land on CheckAndExport after Decision::Finish"
            );
        }
    }

    #[test]
    fn guided_mode_has_exactly_one_primary_button_per_stage() {
        use dentcraft_case::RestorationKind;

        let tooth = Fdi::new(36).unwrap();
        let mut case = Case::new("crown");
        case.set_unit(tooth, RestorationKind::Crown);
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));

        let render = |view: WorkflowView<'_>| -> usize {
            let ctx = egui::Context::default();
            let mut count = 0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    ..Default::default()
                },
                |ui| {
                    count = view.show_counting(ui, viewport).1;
                },
            );
            output.textures_delta.clear();
            count
        };

        let make_session = |target: StepId| {
            let mut s = Session::for_case(&case);
            while s.current().unwrap().id != target {
                s.complete().unwrap();
            }
            s
        };

        // Stage 1: Scans (Scans + Orient before & after frame).
        let s_scans = make_session(StepId::Scans);
        fn base_view<'a>(session: &'a Session, case: &'a Case, tooth: Fdi) -> WorkflowView<'a> {
            WorkflowView {
                session,
                case,
                guided: true,
                has_jaw_scan: true,
                error: None,
                tooth: Some(tooth),
                margin: None,
                needs_trace: &[],
                results: &EMPTY_RESULTS,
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
        }
        assert_eq!(
            guided_primary(&base_view(&s_scans, &case, tooth), StepId::Scans),
            GuidedPrimary::FooterNext
        );
        assert_eq!(render(base_view(&s_scans, &case, tooth)), 1, "Scans stage");

        let s_orient = make_session(StepId::Orient);
        let orient_unframed = WorkflowView {
            orient: Some(OrientCard {
                busy: None,
                error: None,
                note: None,
                has_frame: false,
            }),
            ..base_view(&s_orient, &case, tooth)
        };
        assert_eq!(
            guided_primary(&orient_unframed, StepId::Orient),
            GuidedPrimary::AutoOrient
        );
        assert_eq!(render(orient_unframed), 1, "Orient before framing");

        let orient_framed = WorkflowView {
            orient: Some(OrientCard {
                busy: None,
                error: None,
                note: None,
                has_frame: true,
            }),
            ..base_view(&s_orient, &case, tooth)
        };
        assert_eq!(
            guided_primary(&orient_framed, StepId::Orient),
            GuidedPrimary::FooterNext
        );
        assert_eq!(render(orient_framed), 1, "Orient after framing");

        // Stage 2: Margin (before margin, hand trace, and after margin -> "Design automatically").
        let s_margin = make_session(StepId::Margin);
        let margin_card = |waypoints: Option<usize>| MarginCard {
            tooth,
            length_mm: Some(24.0),
            busy: None,
            error: None,
            can_detect_again: true,
            waypoints,
            can_finish: waypoints.is_some(),
            note: None,
            can_undo_point: false,
            magnetic: false,
            guides: 0,
            can_guide: false,
        };
        let margin_tracing = WorkflowView {
            margin: Some(margin_card(Some(5))),
            ..base_view(&s_margin, &case, tooth)
        };
        assert_eq!(
            guided_primary(&margin_tracing, StepId::Margin),
            GuidedPrimary::CloseMargin
        );
        assert_eq!(render(margin_tracing), 1, "Margin hand trace");

        let mut case_with_margin = case.clone();
        case_with_margin
            .design
            .teeth
            .entry(tooth)
            .or_default()
            .margin = Some(vec![glam::DVec3::ZERO, glam::DVec3::X, glam::DVec3::Y]);
        let margin_ready = WorkflowView {
            margin: Some(margin_card(None)),
            can_auto_design: true,
            ..base_view(&s_margin, &case_with_margin, tooth)
        };
        assert_eq!(
            guided_primary(&margin_ready, StepId::Margin),
            GuidedPrimary::DesignAutomatically
        );
        assert_eq!(render(margin_ready), 1, "Margin ready for automatic design");

        // Stage 3: Automatic design (running + individual steps).
        let s_axis = make_session(StepId::InsertionAxis);
        let axis_running = WorkflowView {
            axis: Some(AxisCard {
                tooth,
                has_margin: true,
                bridge_abutments: 0,
                bridge_common: false,
                tilt_deg: Some(2.0),
                undercut_mm2: Some(0.0),
                min_draft_deg: Some(6.0),
                busy: None,
                error: None,
            }),
            auto_design: Some("Finding insertion axis…"),
            ..base_view(&s_axis, &case, tooth)
        };
        assert_eq!(
            guided_primary(&axis_running, StepId::InsertionAxis),
            GuidedPrimary::CancelAutoDesign
        );
        assert_eq!(render(axis_running), 1, "AutoDesign running");

        let axis_idle = WorkflowView {
            axis: Some(AxisCard {
                tooth,
                has_margin: true,
                bridge_abutments: 0,
                bridge_common: false,
                tilt_deg: Some(2.0),
                undercut_mm2: Some(0.0),
                min_draft_deg: Some(6.0),
                busy: None,
                error: None,
            }),
            can_auto_design: true,
            ..base_view(&s_axis, &case_with_margin, tooth)
        };
        assert_eq!(
            guided_primary(&axis_idle, StepId::InsertionAxis),
            GuidedPrimary::DesignAutomatically
        );
        assert_eq!(render(axis_idle), 1, "AutoDesign idle on InsertionAxis");

        let s_inner = make_session(StepId::InnerSurface);
        let inner_view = WorkflowView {
            inner: Some(InnerCard {
                tooth,
                has_margin: true,
                has_axis: true,
                values: [0.05, 0.0, 0.5, 0.5],
                ranges: [0.02..=0.15, 0.0..=0.1, 0.2..=1.5, 0.0..=2.0],
                param_overridden: [false; 4],
                overridden: false,
                section: false,
                busy: None,
                error: None,
            }),
            can_auto_design: true,
            ..base_view(&s_inner, &case_with_margin, tooth)
        };
        assert_eq!(render(inner_view), 1, "AutoDesign on InnerSurface");

        // Stage 4: Check and export (Contacts adapted, Contacts outdated, Export before & after).
        let s_contacts = make_session(StepId::Occlusion);
        let contacts_card = |outdated: bool| ContactsCard {
            reference: crate::contacts_step::MapReference::All,
            map_available: Some(true),
            tooth,
            has_crown: true,
            values: [-0.02, 0.0],
            report: Some(crate::contacts_step::ContactReport {
                mesial: Some(-0.02),
                distal: Some(-0.02),
                occlusal: Some(0.01),
                moved_area: 12.4,
                thickness_ok: true,
            }),
            outdated,
            antagonist: true,
            busy: None,
            note: None,
            error: None,
        };
        let check_ready = WorkflowView {
            contacts: Some(contacts_card(false)),
            ..base_view(&s_contacts, &case, tooth)
        };
        assert_eq!(
            guided_primary(&check_ready, StepId::Occlusion),
            GuidedPrimary::FooterNext
        );
        assert_eq!(render(check_ready), 1, "Check stage after auto-design");

        let check_outdated = WorkflowView {
            contacts: Some(contacts_card(true)),
            ..base_view(&s_contacts, &case, tooth)
        };
        assert_eq!(
            guided_primary(&check_outdated, StepId::Occlusion),
            GuidedPrimary::AdaptContacts
        );
        assert_eq!(render(check_outdated), 1, "Check stage when outdated");

        let s_finish = make_session(StepId::Finish);
        let export_row = crate::export_step::ExportRow {
            tooth,
            kind: RestorationKind::Crown,
            crown: Some((12_000, 0.8)),
            anatomy_step: Some(5),
            result: None,
        };
        let export_before = WorkflowView {
            export: Some(ExportCard {
                rows: vec![export_row.clone()],
                simplify: true,
                axis_z: false,
                busy: None,
                summary: None,
                warnings: Vec::new(),
                error: None,
                folder: None,
            }),
            ..base_view(&s_finish, &case, tooth)
        };
        assert_eq!(
            guided_primary(&export_before, StepId::Finish),
            GuidedPrimary::ExportStl
        );
        assert_eq!(render(export_before), 1, "Export before writing STL");

        let export_after = WorkflowView {
            export: Some(ExportCard {
                rows: vec![export_row],
                simplify: true,
                axis_z: false,
                busy: None,
                summary: Some("Exported 1 crown".to_owned()),
                warnings: Vec::new(),
                error: None,
                folder: Some(std::path::PathBuf::from("out")),
            }),
            ..base_view(&s_finish, &case, tooth)
        };
        assert_eq!(
            guided_primary(&export_after, StepId::Finish),
            GuidedPrimary::FooterNext
        );
        assert_eq!(render(export_after), 1, "Export after writing STL");
    }

    #[test]
    fn saved_case_on_unimplemented_step_renders_next_working_step_in_both_modes() {
        use dentcraft_case::RestorationKind;

        let tooth = Fdi::new(36).unwrap();
        let mut case = Case::new("saved-on-thickness");
        case.set_unit(tooth, RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::Thickness {
            session.complete().unwrap();
        }
        // Raw session sitting on Minimum thickness (no tools yet) resolves to Finish & export.
        let (_, effective) = effective_step(&session).expect("next working step exists");
        assert_eq!(effective.id, StepId::Finish);

        // Rendering in both Guided and Expert mode shows Finish & export, never Minimum thickness.
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));
        for guided in [true, false] {
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    ..Default::default()
                },
                |ui| {
                    WorkflowView {
                        session: &session,
                        case: &case,
                        guided,
                        has_jaw_scan: true,
                        error: None,
                        tooth: Some(tooth),
                        margin: None,
                        needs_trace: &[],
                        results: &EMPTY_RESULTS,
                        orient: None,
                        axis: None,
                        inner: None,
                        anatomy: None,
                        pontic: None,
                        contacts: None,
                        connectors: None,
                        export: Some(ExportCard {
                            rows: Vec::new(),
                            simplify: true,
                            axis_z: false,
                            busy: None,
                            summary: None,
                            warnings: Vec::new(),
                            error: None,
                            folder: None,
                        }),
                        auto_design: None,
                        can_auto_design: false,
                    }
                    .show(ui, viewport);
                },
            );
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect_texts(&clipped.shape, clipped.clip_rect, &mut texts);
            }
            output.textures_delta.clear();
            assert!(
                texts.iter().any(|(t, _, _)| t == "Finish & export"),
                "guided={guided}: expected Finish & export, got {:?}",
                texts.iter().map(|(t, _, _)| t).collect::<Vec<_>>()
            );
            assert!(
                !texts
                    .iter()
                    .any(|(t, _, _)| t.contains("Minimum thickness") || t.contains("0.2")),
                "guided={guided}: unimplemented step leaked into panel"
            );
        }
    }

    fn collect_texts(shape: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect, Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                out.push((text.galley.text().to_owned(), rect, clip));
            }
            egui::Shape::Vec(children) => {
                for child in children {
                    collect_texts(child, clip, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn guided_two_crowns_keeps_next_primary_until_every_margin_exists() {
        use dentcraft_case::RestorationKind;

        let t14 = Fdi::new(14).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut case = Case::new("two-crowns");
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t16, RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::Margin {
            session.complete_working().unwrap();
        }
        let ring = vec![glam::DVec3::ZERO, glam::DVec3::X, glam::DVec3::Y];
        case.design.teeth.entry(t14).or_default().margin = Some(ring.clone());

        let margin_card = MarginCard {
            tooth: t14,
            length_mm: Some(22.0),
            busy: None,
            error: None,
            can_detect_again: true,
            waypoints: None,
            can_finish: false,
            note: None,
            can_undo_point: false,
            magnetic: false,
            guides: 0,
            can_guide: false,
        };
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));
        let partial = WorkflowView {
            session: &session,
            case: &case,
            guided: true,
            has_jaw_scan: true,
            error: None,
            tooth: Some(t14),
            margin: Some(margin_card.clone()),
            needs_trace: &[],
            results: &EMPTY_RESULTS,
            orient: None,
            axis: None,
            inner: None,
            anatomy: None,
            pontic: None,
            contacts: None,
            connectors: None,
            export: None,
            auto_design: None,
            can_auto_design: true,
        };
        assert!(!all_margin_teeth_ready(&case, &session));
        assert_eq!(
            guided_primary(&partial, StepId::Margin),
            GuidedPrimary::FooterNext
        );
        let ctx = egui::Context::default();
        let mut count = 0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(viewport),
                ..Default::default()
            },
            |ui| {
                count = partial.show_counting(ui, viewport).1;
            },
        );
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        output.textures_delta.clear();
        assert_eq!(count, 1);
        assert!(
            !texts.iter().any(|(t, _, _)| t == "Design automatically"),
            "must not offer Design automatically while tooth 16 has no margin"
        );

        // Once both 14 and 16 have margins, Design automatically becomes the primary button.
        case.design.teeth.entry(t16).or_default().margin = Some(ring);
        let ready = WorkflowView {
            session: &session,
            case: &case,
            guided: true,
            has_jaw_scan: true,
            error: None,
            tooth: Some(t14),
            margin: Some(margin_card),
            needs_trace: &[],
            results: &EMPTY_RESULTS,
            orient: None,
            axis: None,
            inner: None,
            anatomy: None,
            pontic: None,
            contacts: None,
            connectors: None,
            export: None,
            auto_design: None,
            can_auto_design: true,
        };
        assert!(all_margin_teeth_ready(&case, &session));
        assert_eq!(
            guided_primary(&ready, StepId::Margin),
            GuidedPrimary::DesignAutomatically
        );
        let ctx = egui::Context::default();
        let mut count = 0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(viewport),
                ..Default::default()
            },
            |ui| {
                count = ready.show_counting(ui, viewport).1;
            },
        );
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        output.textures_delta.clear();
        assert_eq!(count, 1);
        assert!(texts.iter().any(|(t, _, _)| t == "Design automatically"));
    }

    #[test]
    fn guided_margin_without_margin_disables_next_while_expert_allows_it() {
        use dentcraft_case::RestorationKind;

        let tooth = Fdi::new(36).unwrap();
        let mut case = Case::new("no-margin-yet");
        case.set_unit(tooth, RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::Margin {
            session.complete_working().unwrap();
        }

        assert_eq!(
            guided_margin_blocker(true, StepId::Margin, &case, Some(tooth)),
            Some(MARGIN_HINT)
        );
        assert_eq!(
            localized_blocker(MARGIN_HINT),
            "Click the top of the preparation"
        );
        assert_eq!(
            guided_margin_blocker(false, StepId::Margin, &case, Some(tooth)),
            None
        );

        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));
        let panel = wizard_rect(viewport);
        let next_pos = panel.right_bottom() - vec2(35.0, 29.0);
        let card = MarginCard {
            tooth,
            length_mm: None,
            busy: None,
            error: None,
            can_detect_again: false,
            waypoints: None,
            can_finish: false,
            note: None,
            can_undo_point: false,
            magnetic: false,
            guides: 0,
            can_guide: false,
        };

        for (guided, expect_action, expect_primary) in
            [(true, None, 0), (false, Some(StepAction::Next), 1)]
        {
            let ctx = egui::Context::default();
            let mut action = None;
            let mut primary_count = 0;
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
                        let view = WorkflowView {
                            session: &session,
                            case: &case,
                            guided,
                            has_jaw_scan: true,
                            error: None,
                            tooth: Some(tooth),
                            margin: Some(card.clone()),
                            needs_trace: &[],
                            results: &EMPTY_RESULTS,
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
                        };
                        let (a, count) = view.show_counting(ui, viewport);
                        action = action.or(a);
                        primary_count = count;
                    },
                );
                output.textures_delta.clear();
            }
            assert_eq!(action, expect_action, "guided={guided}");
            assert_eq!(primary_count, expect_primary, "guided={guided}");
        }
    }

    #[test]
    fn no_contacts_or_guided_label_is_cut_off_at_1200x760() {
        use dentcraft_case::RestorationKind;

        let tooth = Fdi::new(36).unwrap();
        let tooth2 = Fdi::new(35).unwrap();
        let mut case = Case::new("crown");
        case.set_unit(tooth, RestorationKind::Crown);
        case.design.teeth.entry(tooth).or_default().margin =
            Some(vec![glam::DVec3::ZERO, glam::DVec3::X, glam::DVec3::Y]);
        // Central viewport inside a 1200x760 window (32px top bar + 22px status bar).
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));

        let make_session = |target: StepId| {
            let mut s = Session::for_case(&case);
            while s.current().unwrap().id != target {
                s.complete().unwrap();
            }
            s
        };

        let render_texts = |view: &WorkflowView<'_>| -> Vec<(String, Rect, Rect)> {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx, crate::theme::ThemeKind::Dark);
            let _ = crate::bidi::install_arabic_font(&ctx);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    ..Default::default()
                },
                |ui| {
                    let _ = view.show_counting(ui, viewport);
                },
            );
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect_texts(&clipped.shape, clipped.clip_rect, &mut texts);
            }
            output.textures_delta.clear();
            texts
        };

        let assert_no_clip = |label: &str, texts: &[(String, Rect, Rect)]| {
            for (text, rect, clip) in texts {
                assert!(
                    rect.left() >= clip.left() - 1.0 && rect.right() <= clip.right() + 1.0,
                    "{label}: label `{text}` ({rect:?}) clipped horizontally by {clip:?}"
                );
            }
        };

        let s_margin = make_session(StepId::Margin);
        let s_axis = make_session(StepId::InsertionAxis);
        let s_inner = make_session(StepId::InnerSurface);
        let s_anatomy = make_session(StepId::Anatomy);
        let s_contacts = make_session(StepId::Occlusion);
        let s_export = make_session(StepId::Finish);

        let margin_traced = MarginCard {
            tooth,
            length_mm: Some(24.15),
            busy: None,
            error: None,
            can_detect_again: true,
            waypoints: None,
            can_finish: false,
            note: None,
            can_undo_point: false,
            magnetic: false,
            guides: 2,
            can_guide: true,
        };
        let margin_hand = MarginCard {
            tooth,
            length_mm: None,
            busy: None,
            error: None,
            can_detect_again: false,
            waypoints: Some(5),
            can_finish: true,
            note: None,
            can_undo_point: true,
            magnetic: true,
            guides: 0,
            can_guide: false,
        };
        let axis_card = AxisCard {
            tooth,
            has_margin: true,
            bridge_abutments: 2,
            bridge_common: true,
            tilt_deg: Some(2.4),
            undercut_mm2: Some(0.0),
            min_draft_deg: Some(6.2),
            busy: None,
            error: None,
        };
        let inner_card = InnerCard {
            tooth,
            has_margin: true,
            has_axis: true,
            values: [0.05, 0.0, 0.5, 0.5],
            ranges: [0.02..=0.15, 0.0..=0.1, 0.2..=1.5, 0.0..=2.0],
            param_overridden: [true, true, true, true],
            overridden: true,
            section: false,
            busy: None,
            error: None,
        };
        let anatomy_card = AnatomyCard {
            tooth,
            pontic: false,
            has_margin: true,
            has_axis: true,
            inner_failed: false,
            values: [100.0, 100.0, 100.0, 100.0, 0.0, 0.0],
            offset: [0.1, -0.2, 0.0],
            adjusted: true,
            report: Some((0.82, 12.4)),
            busy: None,
            library: crate::anatomy_step::PARAMETRIC_LIBRARY_LABEL.to_owned(),
            library_error: None,
            library_note: None,
            error: None,
        };
        let contacts_card = ContactsCard {
            reference: crate::contacts_step::MapReference::All,
            map_available: Some(true),
            tooth,
            has_crown: true,
            values: [-0.02, 0.0],
            report: Some(crate::contacts_step::ContactReport {
                mesial: Some(-0.02),
                distal: Some(-0.02),
                occlusal: Some(0.0),
                moved_area: 14.2,
                thickness_ok: true,
            }),
            outdated: false,
            antagonist: true,
            busy: None,
            note: None,
            error: None,
        };
        let export_card = ExportCard {
            rows: vec![
                crate::export_step::ExportRow {
                    tooth,
                    kind: RestorationKind::Crown,
                    crown: Some((12_400, 0.82)),
                    anatomy_step: Some(5),
                    result: None,
                },
                crate::export_step::ExportRow {
                    tooth: tooth2,
                    kind: RestorationKind::Crown,
                    crown: None,
                    anatomy_step: Some(5),
                    result: None,
                },
                crate::export_step::ExportRow {
                    tooth: Fdi::new(34).unwrap(),
                    kind: RestorationKind::Coping,
                    crown: Some((8_200, 0.65)),
                    anatomy_step: None,
                    result: Some(Ok((8_200, 410_000))),
                },
            ],
            simplify: true,
            axis_z: false,
            busy: None,
            summary: Some("Exported 1 crown".to_owned()),
            warnings: Vec::new(),
            error: None,
            folder: Some(std::path::PathBuf::from("out")),
        };

        fn make_view<'a>(
            session: &'a Session,
            case: &'a Case,
            guided: bool,
            tooth: Fdi,
        ) -> WorkflowView<'a> {
            WorkflowView {
                session,
                case,
                guided,
                has_jaw_scan: true,
                error: None,
                tooth: Some(tooth),
                margin: None,
                needs_trace: &[],
                results: &EMPTY_RESULTS,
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
        }

        for lang in crate::i18n::Language::ALL {
            crate::i18n::with_language(lang, || {
                for guided in [false, true] {
                    // Margin (traced + hand-tracing with Magnetic snap).
                    let texts = render_texts(&WorkflowView {
                        margin: Some(margin_traced.clone()),
                        can_auto_design: true,
                        ..make_view(&s_margin, &case, guided, tooth)
                    });
                    assert_no_clip(&format!("{lang:?} guided={guided} Margin(traced)"), &texts);
                    assert!(texts.iter().any(|(t, _, _)| t == &tr!("margin-length")));

                    let texts = render_texts(&WorkflowView {
                        margin: Some(margin_hand.clone()),
                        ..make_view(&s_margin, &case, guided, tooth)
                    });
                    assert_no_clip(&format!("{lang:?} guided={guided} Margin(hand)"), &texts);
                    assert!(
                        texts
                            .iter()
                            .any(|(t, _, _)| t == &tr!("margin-magnetic-snap"))
                    );

                    // Insertion axis.
                    let texts = render_texts(&WorkflowView {
                        axis: Some(axis_card.clone()),
                        can_auto_design: true,
                        ..make_view(&s_axis, &case, guided, tooth)
                    });
                    assert_no_clip(&format!("{lang:?} guided={guided} Axis"), &texts);

                    // Inner surface.
                    let texts = render_texts(&WorkflowView {
                        inner: Some(inner_card.clone()),
                        can_auto_design: true,
                        ..make_view(&s_inner, &case, guided, tooth)
                    });
                    assert_no_clip(&format!("{lang:?} guided={guided} InnerSurface"), &texts);

                    // Anatomy.
                    let texts = render_texts(&WorkflowView {
                        anatomy: Some(anatomy_card.clone()),
                        can_auto_design: true,
                        ..make_view(&s_anatomy, &case, guided, tooth)
                    });
                    assert_no_clip(&format!("{lang:?} guided={guided} Anatomy"), &texts);
                    assert!(
                        texts
                            .iter()
                            .any(|(t, _, _)| t == &tr!("anatomy-min-thickness")),
                        "{lang:?} guided={guided}: expected min thickness in Anatomy step"
                    );

                    // Contacts (Occlusion).
                    let texts = render_texts(&WorkflowView {
                        contacts: Some(contacts_card.clone()),
                        ..make_view(&s_contacts, &case, guided, tooth)
                    });
                    assert_no_clip(&format!("{lang:?} guided={guided} Contacts"), &texts);
                    if !guided {
                        for id in ["contact-proximal", "contact-occlusal"] {
                            let expected = tr!(id);
                            assert!(
                                texts.iter().any(|(t, _, _)| t == &expected),
                                "{lang:?}: expected `{expected}` in Contacts step"
                            );
                        }
                    } else {
                        for stage in GuidedStage::ALL {
                            let expected = stage.numbered_label();
                            assert!(
                                texts.iter().any(|(t, _, _)| t == &expected),
                                "{lang:?}: expected Guided stage `{expected}`"
                            );
                        }
                    }

                    // Export (Finish).
                    let mut localized_export = export_card.clone();
                    localized_export.warnings = vec![tr_logical!("export-open-case-left-out")];
                    let texts = render_texts(&WorkflowView {
                        export: Some(localized_export),
                        ..make_view(&s_export, &case, guided, tooth)
                    });
                    assert_no_clip(&format!("{lang:?} guided={guided} Export"), &texts);
                    for id in [
                        "export-status-ready",
                        "export-status-missing-crown",
                        "export-status-written",
                    ] {
                        let expected = tr!(id);
                        assert!(
                            texts.iter().any(|(t, _, _)| t == &expected),
                            "{lang:?} guided={guided}: expected Export status `{expected}`"
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn every_technical_term_has_a_plain_sentence_tooltip_in_english_and_spanish() {
        for term in TechnicalTerm::ALL {
            for lang in [
                crate::i18n::Language::English,
                crate::i18n::Language::Spanish,
            ] {
                let text = crate::i18n::translate(lang, term.tooltip_id(), None);
                assert!(
                    !text.trim().is_empty() && text != term.tooltip_id(),
                    "{lang:?}: missing tooltip for {term:?}"
                );
                assert!(
                    text.ends_with('.'),
                    "{lang:?}: tooltip for {term:?} should be a sentence: `{text}`"
                );
            }
            let ar = crate::i18n::translate_logical(
                crate::i18n::Language::Arabic,
                term.tooltip_id(),
                None,
            );
            assert!(
                !ar.trim().is_empty() && ar != term.tooltip_id() && crate::bidi::has_rtl(&ar),
                "Arabic: missing tooltip for {term:?}: `{ar}`"
            );
            let suffix = format!("({})", term.english_name());
            assert!(
                ar.ends_with(&suffix),
                "Arabic tooltip for {term:?} must end with `{suffix}`: `{ar}`"
            );
        }
    }

    #[test]
    fn arabic_places_next_left_of_back_and_first_tooth_chip_right_of_second() {
        use dentcraft_case::RestorationKind;

        let t14 = Fdi::new(14).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut case = Case::new("two-teeth");
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t16, RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::Margin {
            session.complete_working().unwrap();
        }
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));
        let card = MarginCard {
            tooth: t14,
            length_mm: Some(22.0),
            busy: None,
            error: None,
            can_detect_again: true,
            waypoints: None,
            can_finish: false,
            note: None,
            can_undo_point: false,
            magnetic: false,
            guides: 0,
            can_guide: false,
        };

        let render = |lang: i18n::Language| {
            i18n::with_language(lang, || {
                let ctx = egui::Context::default();
                crate::theme::install(&ctx, crate::theme::ThemeKind::Dark);
                let _ = crate::bidi::install_arabic_font(&ctx);
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(viewport),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = WorkflowView {
                            session: &session,
                            case: &case,
                            guided: true,
                            has_jaw_scan: true,
                            error: None,
                            tooth: Some(t14),
                            margin: Some(card.clone()),
                            needs_trace: &[],
                            results: &EMPTY_RESULTS,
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
                        .show_counting(ui, viewport);
                    },
                );
                let mut texts = Vec::new();
                for clipped in &output.shapes {
                    collect_texts(&clipped.shape, clipped.clip_rect, &mut texts);
                }
                output.textures_delta.clear();
                let find = |needle: &str| {
                    texts
                        .iter()
                        .find(|(t, _, _)| t == needle)
                        .unwrap_or_else(|| panic!("{lang:?}: missing `{needle}` in {texts:?}"))
                        .1
                };
                let teeth = &session.current().unwrap().teeth;
                assert_eq!(teeth, &[t16, t14]);
                (
                    find(&tr!("workflow-next")),
                    find(&tr!("workflow-back")),
                    find(&teeth[0].to_string()),
                    find(&teeth[1].to_string()),
                    find(&GuidedStage::Scans.numbered_label()),
                    find(&GuidedStage::Margin.numbered_label()),
                )
            })
        };

        let (ar_next, ar_back, ar_first, ar_second, ar_s1, ar_s2) = render(i18n::Language::Arabic);
        assert!(
            ar_next.center().x < ar_back.center().x,
            "Arabic Next ({ar_next:?}) must be left of Back ({ar_back:?})"
        );
        assert!(
            ar_first.center().x > ar_second.center().x,
            "Arabic first chip ({ar_first:?}) must be right of second chip ({ar_second:?})"
        );
        assert!(
            ar_s1.center().x > ar_s2.center().x,
            "Arabic stage 1 ({ar_s1:?}) must be right of stage 2 ({ar_s2:?})"
        );
        i18n::with_language(i18n::Language::Arabic, || {
            let s1 = GuidedStage::Scans.numbered_label();
            assert!(
                s1.ends_with(".1"),
                "Arabic numbered stage must place the number at the right: `{s1}`"
            );
        });

        let (en_next, en_back, en_first, en_second, en_s1, en_s2) = render(i18n::Language::English);
        assert!(
            en_next.center().x > en_back.center().x,
            "English Next ({en_next:?}) must be right of Back ({en_back:?})"
        );
        assert!(
            en_first.center().x < en_second.center().x,
            "English first chip ({en_first:?}) must be left of second chip ({en_second:?})"
        );
        assert!(
            en_s1.center().x < en_s2.center().x,
            "English stage 1 ({en_s1:?}) must be left of stage 2 ({en_s2:?})"
        );
    }

    #[test]
    fn arabic_swaps_workflow_and_objects_panels_without_overlap_at_1200x760() {
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));
        let objects_rect = |vp: Rect| {
            Rect::from_min_size(
                crate::objects_panel::origin(vp),
                vec2(crate::objects_panel::WIDTH, 240.0),
            )
        };

        i18n::with_language(i18n::Language::Arabic, || {
            let wizard = wizard_rect(viewport);
            let objects = objects_rect(viewport);
            let toolbar = crate::toolbar::toolbar_layout(viewport).0;
            let views = crate::toolbar::view_cluster_layout(viewport).0;
            let gizmo = crate::viewport::gizmo_rect(viewport);
            let expert = crate::toolbar::expert_rect(viewport);

            assert_eq!(wizard.left(), viewport.left() + 10.0);
            assert_eq!(objects.right(), viewport.right() - crate::toolbar::INSET);
            assert!(!wizard.intersects(objects));
            assert!(wizard.right() < objects.left());

            for panel in [wizard, objects, toolbar, views, gizmo, expert] {
                assert!(
                    viewport.contains_rect(panel),
                    "{panel:?} outside {viewport:?}"
                );
            }
            assert!(!wizard.intersects(toolbar));
            assert!(!wizard.intersects(views));
            assert!(!wizard.intersects(gizmo));
            assert!(!wizard.intersects(expert));
            assert!(!objects.intersects(toolbar));
            assert!(!objects.intersects(views));
            assert!(!objects.intersects(gizmo));
            assert!(!objects.intersects(expert));
            for expert_on in [false, true] {
                for has_note in [false, true] {
                    let legend = crate::color_maps::legend_rect(viewport, expert_on, has_note);
                    assert!(viewport.contains_rect(legend));
                    assert!(!legend.intersects(wizard));
                    assert!(!legend.intersects(objects));
                    assert!(!legend.intersects(toolbar));
                    assert!(!legend.intersects(views));
                    assert!(!legend.intersects(gizmo));
                    if expert_on {
                        assert!(!legend.intersects(expert));
                    }
                }
            }
        });

        i18n::with_language(i18n::Language::English, || {
            let wizard = wizard_rect(viewport);
            let objects = objects_rect(viewport);
            assert_eq!(objects.left(), viewport.left() + crate::toolbar::INSET);
            assert_eq!(wizard.right(), viewport.right() - 10.0);
            assert!(!wizard.intersects(objects));
        });
    }

    #[test]
    fn every_step_panel_stays_inside_panel_width_in_arabic_at_1200x760() {
        use dentcraft_case::RestorationKind;

        let t14 = Fdi::new(14).unwrap();
        let t15 = Fdi::new(15).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut case = Case::new("arabic-bridge");
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t15, RestorationKind::Pontic);
        case.set_unit(t16, RestorationKind::Crown);
        case.set_connected(t14, t15, true);
        case.set_connected(t15, t16, true);
        for t in [t14, t16] {
            case.design.teeth.entry(t).or_default().margin =
                Some(vec![glam::DVec3::ZERO, glam::DVec3::X, glam::DVec3::Y]);
        }
        let viewport = Rect::from_min_size(egui::pos2(0.0, 32.0), vec2(1200.0, 706.0));

        let make_session = |target: Option<StepId>| {
            let mut s = Session::for_case(&case);
            match target {
                Some(id) => {
                    while s.current().is_some_and(|cur| cur.id != id) {
                        s.complete().unwrap();
                    }
                }
                None => {
                    while s.current().is_some() {
                        s.complete().unwrap();
                    }
                }
            }
            s
        };

        let s_scans = make_session(Some(StepId::Scans));
        let s_orient = make_session(Some(StepId::Orient));
        let s_margin = make_session(Some(StepId::Margin));
        let s_axis = make_session(Some(StepId::InsertionAxis));
        let s_inner = make_session(Some(StepId::InnerSurface));
        let s_anatomy = make_session(Some(StepId::Anatomy));
        let s_pontic = make_session(Some(StepId::PonticBase));
        let s_contacts = make_session(Some(StepId::Occlusion));
        let s_connectors = make_session(Some(StepId::Connectors));
        let s_export = make_session(Some(StepId::Finish));
        let s_done = make_session(None);

        i18n::with_language(i18n::Language::Arabic, || {
            let panel = wizard_rect(viewport);
            let check = |label: &str, view: WorkflowView<'_>| {
                let ctx = egui::Context::default();
                crate::theme::install(&ctx, crate::theme::ThemeKind::Dark);
                let _ = crate::bidi::install_arabic_font(&ctx);
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(viewport),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = view.show_counting(ui, viewport);
                    },
                );
                let mut texts = Vec::new();
                for clipped in &output.shapes {
                    collect_texts(&clipped.shape, clipped.clip_rect, &mut texts);
                }
                output.textures_delta.clear();
                assert!(!texts.is_empty(), "{label}: rendered no text");
                for (text, rect, clip) in &texts {
                    assert!(
                        rect.left() >= panel.left() - 1.0 && rect.right() <= panel.right() + 1.0,
                        "{label}: `{text}` ({rect:?}) outside panel width {panel:?}"
                    );
                    assert!(
                        rect.left() >= clip.left() - 1.0 && rect.right() <= clip.right() + 1.0,
                        "{label}: `{text}` ({rect:?}) clipped by {clip:?}"
                    );
                }
            };

            fn make_view<'a>(
                session: &'a Session,
                case: &'a Case,
                guided: bool,
                tooth: Option<Fdi>,
            ) -> WorkflowView<'a> {
                WorkflowView {
                    session,
                    case,
                    guided,
                    has_jaw_scan: true,
                    error: None,
                    tooth,
                    margin: None,
                    needs_trace: &[],
                    results: &EMPTY_RESULTS,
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
            }

            for guided in [false, true] {
                check("Scans", make_view(&s_scans, &case, guided, None));
                check(
                    "Orient",
                    WorkflowView {
                        orient: Some(OrientCard {
                            busy: None,
                            error: None,
                            note: Some(tr_logical!("orient-estimated-note")),
                            has_frame: true,
                        }),
                        ..make_view(&s_orient, &case, guided, None)
                    },
                );
                check(
                    "Margin(traced)",
                    WorkflowView {
                        margin: Some(MarginCard {
                            tooth: t14,
                            length_mm: Some(24.15),
                            busy: None,
                            error: None,
                            can_detect_again: true,
                            waypoints: None,
                            can_finish: false,
                            note: None,
                            can_undo_point: false,
                            magnetic: false,
                            guides: 2,
                            can_guide: true,
                        }),
                        can_auto_design: true,
                        ..make_view(&s_margin, &case, guided, Some(t14))
                    },
                );
                check(
                    "Margin(hand)",
                    WorkflowView {
                        margin: Some(MarginCard {
                            tooth: t14,
                            length_mm: None,
                            busy: None,
                            error: None,
                            can_detect_again: false,
                            waypoints: Some(5),
                            can_finish: true,
                            note: None,
                            can_undo_point: true,
                            magnetic: true,
                            guides: 0,
                            can_guide: false,
                        }),
                        ..make_view(&s_margin, &case, guided, Some(t14))
                    },
                );
                check(
                    "InsertionAxis",
                    WorkflowView {
                        axis: Some(AxisCard {
                            tooth: t14,
                            has_margin: true,
                            bridge_abutments: 2,
                            bridge_common: true,
                            tilt_deg: Some(2.4),
                            undercut_mm2: Some(0.0),
                            min_draft_deg: Some(6.2),
                            busy: None,
                            error: None,
                        }),
                        can_auto_design: true,
                        ..make_view(&s_axis, &case, guided, Some(t14))
                    },
                );
                check(
                    "InnerSurface",
                    WorkflowView {
                        inner: Some(InnerCard {
                            tooth: t14,
                            has_margin: true,
                            has_axis: true,
                            values: [0.05, 0.0, 0.5, 0.5],
                            ranges: [0.02..=0.15, 0.0..=0.1, 0.2..=1.5, 0.0..=2.0],
                            param_overridden: [true, true, true, true],
                            overridden: true,
                            section: false,
                            busy: None,
                            error: None,
                        }),
                        can_auto_design: true,
                        ..make_view(&s_inner, &case, guided, Some(t14))
                    },
                );
                check(
                    "Anatomy",
                    WorkflowView {
                        anatomy: Some(AnatomyCard {
                            tooth: t14,
                            pontic: false,
                            has_margin: true,
                            has_axis: true,
                            inner_failed: false,
                            values: [100.0, 100.0, 100.0, 100.0, 0.0, 0.0],
                            offset: [0.1, -0.2, 0.0],
                            adjusted: true,
                            report: Some((0.82, 12.4)),
                            busy: None,
                            library: crate::anatomy_step::PARAMETRIC_LIBRARY_LABEL.to_owned(),
                            library_error: None,
                            library_note: None,
                            error: None,
                        }),
                        can_auto_design: true,
                        ..make_view(&s_anatomy, &case, guided, Some(t14))
                    },
                );
                check(
                    "PonticBase",
                    WorkflowView {
                        pontic: Some(PonticBaseCard {
                            tooth: t15,
                            kind: PonticBaseKind::Sanitary,
                            clearance: 0.0,
                            target_gap: dentcraft_design::SANITARY_GAP_MM,
                            adjusted: true,
                            has_jaw_scan: true,
                            report: Some(dentcraft_design::PonticBaseReport {
                                min_distance: 1.95,
                                max_contact_distance: 2.10,
                                mean_contact_distance: 2.02,
                                target_clearance: dentcraft_design::SANITARY_GAP_MM,
                                max_shortfall: 0.0,
                                clamped_vertices: 0,
                                base_triangles: 40,
                            }),
                            busy: None,
                            error: None,
                        }),
                        ..make_view(&s_pontic, &case, guided, Some(t15))
                    },
                );
                check(
                    "Contacts",
                    WorkflowView {
                        contacts: Some(ContactsCard {
                            reference: crate::contacts_step::MapReference::All,
                            map_available: Some(true),
                            tooth: t14,
                            has_crown: true,
                            values: [-0.02, 0.0],
                            report: Some(crate::contacts_step::ContactReport {
                                mesial: Some(-0.02),
                                distal: Some(-0.02),
                                occlusal: Some(0.0),
                                moved_area: 14.2,
                                thickness_ok: true,
                            }),
                            outdated: false,
                            antagonist: true,
                            busy: None,
                            note: None,
                            error: None,
                        }),
                        ..make_view(&s_contacts, &case, guided, Some(t14))
                    },
                );
                check(
                    "Connectors",
                    WorkflowView {
                        connectors: Some(ConnectorsCard {
                            material_name: i18n::material_name(&case.material),
                            min_area_mm2: case.material.min_connector_area,
                            rows: vec![crate::connectors_step::ConnectorRow {
                                connector: dentcraft_case::Connector::new(t14, t15),
                                area_mm2: Some(6.4),
                                min_area_mm2: case.material.min_connector_area,
                                state: ConnectorRowState::Measured(
                                    dentcraft_design::ConnectorStatus::BelowMinimum,
                                ),
                                note: Some(tr_logical!("connector-raise-note")),
                                min_loops: Vec::new(),
                            }],
                            busy: None,
                            error: None,
                        }),
                        ..make_view(&s_connectors, &case, guided, None)
                    },
                );
                check(
                    "Export",
                    WorkflowView {
                        export: Some(ExportCard {
                            rows: vec![crate::export_step::ExportRow {
                                tooth: t14,
                                kind: RestorationKind::Crown,
                                crown: Some((12_400, 0.82)),
                                anatomy_step: Some(5),
                                result: None,
                            }],
                            simplify: true,
                            axis_z: false,
                            busy: None,
                            summary: Some(tr_logical!(
                                "export-summary",
                                files = 1,
                                size = "410 kB"
                            )),
                            warnings: vec![tr_logical!("export-open-case-left-out")],
                            error: None,
                            folder: Some(std::path::PathBuf::from("out")),
                        }),
                        ..make_view(&s_export, &case, guided, None)
                    },
                );
                check("Finished", make_view(&s_done, &case, guided, None));
            }
        });
    }
}
