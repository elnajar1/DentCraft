//! The floating panels over the viewport: the main toolbar at the top left (workspace switcher,
//! file commands, the Design and Tools menus) and the view cluster at the bottom right.

use dentcraft_case::ScanRole;
use dentcraft_render::ViewPreset;
use dentcraft_workflow::{Session, StepId};
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Key, Modifiers, Painter,
    Pos2, Rect, RectAlign, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2,
    text::LayoutJob, vec2,
};

use crate::anatomy_step::ANATOMY;
use crate::axis_step::AXIS;
use crate::color_maps::ColorMapKind;
use crate::contacts_step::CONTACTS;
use crate::i18n::{self, tr, tr_logical};
use crate::inner_step::INNER;
use crate::margin_step::MARGIN;
use crate::orient_step::ORIENT;
use crate::pontic_step::PONTIC_BASE;
use crate::theme::{RADIUS_LG, RADIUS_MD, RADIUS_SM, SIZE_BODY, SIZE_HEADING, SIZE_SMALL};
use crate::tools::MEASURE;
use crate::widgets::{self, Icon, paint_icon};
use crate::workflow_panel::{self, StepAction};
use crate::workspace::{self, Status, Workspace};

/// Side of a toolbar button.
const BUTTON: f32 = 30.0;
/// Side of a view cluster button.
const VIEW_BUTTON: f32 = 28.0;
/// Padding inside a floating panel.
const PAD: f32 = 4.0;
/// Space between neighbouring buttons.
const GAP: f32 = 2.0;
/// Width taken by a divider between groups of buttons.
const DIVIDER: f32 = 9.0;
/// Width of the workspace switcher: its icon and a dropdown arrow.
const SWITCHER_WIDTH: f32 = 44.0;
/// Width of the Design and Tools menu buttons.
const MENU_BUTTON_WIDTH: f32 = 74.0;
/// Width of the Guided / Expert segmented switch.
const MODE_SWITCH_WIDTH: f32 = 128.0;
/// Distance of the floating panels from the viewport edges.
pub const INSET: f32 = 10.0;
/// Height of the toolbar panel.
pub const HEIGHT: f32 = BUTTON + 2.0 * PAD;
/// Width of the rows of the Design and Tools menus.
const MENU_ROW_WIDTH: f32 = 244.0;
/// Width of the rows of the workspace menu.
const MENU_WIDTH: f32 = 450.0;

/// Open state and keyboard highlight of the workspace menu, kept by the app between frames.
#[derive(Debug, Default)]
pub struct WorkspaceMenu {
    pub open: bool,
    /// Row picked out with Up and Down.
    key_row: Option<usize>,
}

impl WorkspaceMenu {
    pub fn new(open: bool) -> Self {
        Self {
            open,
            key_row: None,
        }
    }
}

/// What a toolbar, view cluster or app bar command asked the app to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    New,
    Open,
    Save,
    SaveDesignReport,
    Import,
    /// Open the case setup screen: teeth, material and scans.
    CaseSetup,
    ToggleExpert,
    FitSelection,
    HideSelection,
    ClearSelection,
    Step(StepAction),
    View(ViewPreset),
    Fit,
    /// Frame the tooth being designed.
    FitTooth,
    /// Show or hide every scan with this role.
    ShowRole(ScanRole, bool),
    /// Start or leave the Measure tool.
    Measure,
    /// Open the Orientation step, or leave its tool.
    Orient,
    /// Open the Margin step, or leave its tool.
    Margin,
    /// Open the Insertion axis step, or leave its tool.
    Axis,
    /// Open the Inner surface step, or leave its tool.
    Inner,
    /// Open the Anatomy step, or leave its tool.
    Anatomy,
    /// Open the Pontic base step, or leave its tool.
    PonticBase,
    /// Open the Occlusion & contacts step, or leave its tool.
    Contacts,
    /// Open the Finish & export step.
    Export,
    /// Toggle a viewport colour map (clicking the active map turns it off).
    ToggleColorMap(ColorMapKind),
    /// Turn off any active viewport colour map.
    ClearColorMap,
}

/// Label of the command that completes the active step.
pub fn next_label(session: &Session) -> &'static str {
    let (done, total) = session.working_progress();
    if total > 0 && done + 1 == total {
        "Finish"
    } else if session.working_index() == Some(0) {
        "Start"
    } else {
        "Next"
    }
}

/// Localized label of the command that completes the active step.
pub fn next_label_localized(session: &Session) -> String {
    match next_label(session) {
        "Finish" => tr!("workflow-finish"),
        "Start" => tr!("workflow-start"),
        _ => tr!("workflow-next"),
    }
}

/// A place in the toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Workspace,
    New,
    Open,
    Save,
    Import,
    CaseSetup,
    Mode,
    DesignMenu,
    ToolsMenu,
    MapsMenu,
}

/// The toolbar's slots in order: width, and whether a divider comes before it.
const SLOTS: [(Slot, f32, bool); 10] = [
    (Slot::Workspace, SWITCHER_WIDTH, false),
    (Slot::New, BUTTON, true),
    (Slot::Open, BUTTON, false),
    (Slot::Save, BUTTON, false),
    (Slot::Import, BUTTON, false),
    (Slot::CaseSetup, BUTTON, true),
    (Slot::Mode, MODE_SWITCH_WIDTH, true),
    (Slot::DesignMenu, MENU_BUTTON_WIDTH, false),
    (Slot::ToolsMenu, MENU_BUTTON_WIDTH, false),
    (Slot::MapsMenu, MENU_BUTTON_WIDTH, false),
];

/// The toolbar panel at the top of `viewport` (top-left in LTR, top-right in RTL), and the
/// rectangle of each slot in reading order.
pub fn toolbar_layout(viewport: Rect) -> (Rect, Vec<(Slot, Rect)>) {
    let top = viewport.top() + INSET;
    if i18n::is_rtl() {
        let mut x = viewport.right() - INSET - PAD;
        let mut slots = Vec::with_capacity(SLOTS.len());
        for (n, (slot, width, divider)) in SLOTS.into_iter().enumerate() {
            if divider {
                x -= DIVIDER - GAP;
            } else if n > 0 {
                x -= GAP;
            }
            let rect = Rect::from_min_size(pos2(x - width, top + PAD), vec2(width, BUTTON));
            slots.push((slot, rect));
            x = rect.left();
        }
        let panel = Rect::from_min_max(
            pos2(x - PAD, top),
            pos2(viewport.right() - INSET, top + HEIGHT),
        );
        return (panel, slots);
    }
    let mut x = viewport.left() + INSET + PAD;
    let mut slots = Vec::with_capacity(SLOTS.len());
    for (n, (slot, width, divider)) in SLOTS.into_iter().enumerate() {
        if divider {
            x += DIVIDER - GAP;
        } else if n > 0 {
            x += GAP;
        }
        let rect = Rect::from_min_size(pos2(x, top + PAD), vec2(width, BUTTON));
        slots.push((slot, rect));
        x = rect.right();
    }
    let panel = Rect::from_min_max(
        pos2(viewport.left() + INSET, top),
        pos2(x + PAD, top + HEIGHT),
    );
    (panel, slots)
}

/// The view cluster panel at the bottom of `viewport` (bottom-right in LTR, bottom-left in RTL),
/// and a button per view.
pub fn view_cluster_layout(viewport: Rect) -> (Rect, Vec<(ViewPreset, Rect)>) {
    let n = ViewPreset::ALL.len() as f32;
    let size = vec2(
        n * VIEW_BUTTON + (n - 1.0) * GAP + 2.0 * PAD,
        VIEW_BUTTON + 2.0 * PAD,
    );
    let min = if i18n::is_rtl() {
        pos2(viewport.left() + INSET, viewport.bottom() - INSET - size.y)
    } else {
        viewport.max - vec2(INSET, INSET) - size
    };
    let panel = Rect::from_min_size(min, size);
    let buttons = ViewPreset::ALL
        .into_iter()
        .enumerate()
        .map(|(k, preset)| {
            let x = panel.left() + PAD + k as f32 * (VIEW_BUTTON + GAP);
            let rect = Rect::from_min_size(pos2(x, panel.top() + PAD), Vec2::splat(VIEW_BUTTON));
            (preset, rect)
        })
        .collect();
    (panel, buttons)
}

/// The state the floating panels show, borrowed from the app for one frame.
pub struct ToolbarView<'a> {
    pub workspace_menu: &'a mut WorkspaceMenu,
    pub session: &'a Session,
    pub has_jaw_scan: bool,
    pub has_units: bool,
    /// Where Save writes, if the case has been saved before.
    pub save_path: Option<String>,
    /// The view the camera was last sent to.
    pub preset: Option<ViewPreset>,
    /// Whether upper and lower jaw scans are shown; `None` when there are none.
    pub upper_visible: Option<bool>,
    pub lower_visible: Option<bool>,
    /// Name of the active viewport tool.
    pub active_tool: Option<&'static str>,
    pub expert: bool,
    /// Active viewport colour map, if any.
    pub active_map: Option<ColorMapKind>,
    /// Whether viewport colour maps can be toggled (Anatomy onward, with at least one crown).
    pub maps_available: bool,
}

impl ToolbarView<'_> {
    /// Draws the toolbar and the view cluster over `viewport`; returns the command picked.
    pub fn show(self, ui: &mut Ui, viewport: Rect) -> Option<Command> {
        let mut command = None;
        let (panel, slots) = toolbar_layout(viewport);
        floating_panel(ui, panel, ui.scope_id().with("toolbar_panel"));
        let p = widgets::palette(ui);
        for pair in slots.windows(2) {
            let (a, b) = (pair[0].1, pair[1].1);
            let (left, right) = if a.left() <= b.left() { (a, b) } else { (b, a) };
            if right.left() - left.right() > GAP {
                let x = (left.right() + right.left()) * 0.5;
                ui.painter().vline(
                    x,
                    left.top() + 5.0..=left.bottom() - 5.0,
                    Stroke::new(1.0, p.border),
                );
            }
        }
        let menu_align = if i18n::is_rtl() {
            RectAlign::BOTTOM_END
        } else {
            RectAlign::BOTTOM_START
        };
        for (slot, rect) in slots {
            match slot {
                Slot::Workspace => workspace_switcher(ui, rect, self.workspace_menu),
                Slot::New => {
                    if tool_button(ui, rect, Icon::NewDoc, true, false)
                        .on_hover_text(tr!("toolbar-new-tip"))
                        .clicked()
                    {
                        command = Some(Command::New);
                    }
                }
                Slot::Open => {
                    if tool_button(ui, rect, Icon::FolderOpen, true, false)
                        .on_hover_text(tr!("toolbar-open-tip"))
                        .clicked()
                    {
                        command = Some(Command::Open);
                    }
                }
                Slot::Save => {
                    let tip = match &self.save_path {
                        Some(path) => tr!("toolbar-save-to-tip", path = path.as_str()),
                        None => tr!("toolbar-save-tip"),
                    };
                    if tool_button(ui, rect, Icon::Save, true, false)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        command = Some(Command::Save);
                    }
                }
                Slot::Import => {
                    if tool_button(ui, rect, Icon::Import, true, false)
                        .on_hover_text(tr!("toolbar-import-tip"))
                        .clicked()
                    {
                        command = Some(Command::Import);
                    }
                }
                Slot::CaseSetup => {
                    if tool_button(ui, rect, Icon::CaseSetup, true, false)
                        .on_hover_text(tr!("toolbar-case-setup-tip"))
                        .clicked()
                    {
                        command = Some(Command::CaseSetup);
                    }
                }
                Slot::Mode => {
                    if mode_switch(ui, rect, self.expert) {
                        command = Some(Command::ToggleExpert);
                    }
                }
                Slot::DesignMenu => {
                    let response = menu_button(ui, rect, "design", &tr!("toolbar-design"), false)
                        .on_hover_text(tr!("toolbar-design-tip"));
                    egui::Popup::menu(&response)
                        .align(menu_align)
                        .gap(4.0)
                        .show(|ui| self.design_menu(ui, &mut command));
                }
                Slot::ToolsMenu => {
                    let response = widgets::hover_tooltip(
                        menu_button(ui, rect, "tools", &tr!("toolbar-tools"), false),
                        &tr_logical!("toolbar-tools-tip"),
                    );
                    egui::Popup::menu(&response)
                        .align(menu_align)
                        .gap(4.0)
                        .show(|ui| self.tools_menu(ui, &mut command));
                }
                Slot::MapsMenu => {
                    let response = widgets::hover_tooltip(
                        menu_button(
                            ui,
                            rect,
                            "maps",
                            &tr!("toolbar-maps"),
                            self.maps_available && self.active_map.is_some(),
                        ),
                        &tr_logical!("toolbar-maps-tip"),
                    );
                    egui::Popup::menu(&response)
                        .align(menu_align)
                        .gap(4.0)
                        .show(|ui| self.maps_menu(ui, &mut command));
                }
            }
        }

        let (panel, buttons) = view_cluster_layout(viewport);
        floating_panel(ui, panel, ui.scope_id().with("view_cluster_panel"));
        for (n, (preset, rect)) in buttons.into_iter().enumerate() {
            let on = self.preset == Some(preset);
            if tool_button(ui, rect, Icon::View(preset), true, on)
                .on_hover_text(tr!(
                    "view-preset-tip",
                    view = i18n::view_preset_logical(preset),
                    key = n + 1
                ))
                .clicked()
            {
                command = Some(Command::View(preset));
            }
        }
        command
    }

    fn design_menu(&self, ui: &mut Ui, command: &mut Option<Command>) {
        let session = self.session;
        let step = session.current();
        if menu_item(
            ui,
            Icon::Back,
            &tr!("workflow-back"),
            "",
            session.previous_working_index().is_some(),
            false,
        )
        .on_hover_text(tr!("design-back-tip"))
        .clicked()
        {
            *command = Some(Command::Step(StepAction::Back));
        }
        let blocker =
            step.and_then(|s| workflow_panel::blocker(s.id, self.has_jaw_scan, self.has_units));
        let ready = step.is_some() && blocker.is_none();
        let next = menu_item(
            ui,
            Icon::Next,
            &next_label_localized(session),
            "",
            ready,
            false,
        );
        let next = match step {
            Some(_) => next
                .on_hover_text(tr!("design-next-tip"))
                .on_disabled_hover_text(workflow_panel::localized_blocker(
                    blocker.unwrap_or(workflow_panel::NEEDS_JAW_SCAN),
                )),
            None => next.on_disabled_hover_text(tr!("workflow-all-done")),
        };
        if next.clicked() {
            *command = Some(Command::Step(StepAction::Next));
        }
        let optional = step.is_some_and(|s| s.id.is_optional());
        if menu_item(ui, Icon::Skip, &tr!("workflow-skip"), "", optional, false)
            .on_hover_text(tr!("design-skip-tip"))
            .on_disabled_hover_text(tr!("design-skip-disabled"))
            .clicked()
        {
            *command = Some(Command::Step(StepAction::Skip));
        }
        ui.separator();
        let planned = |id: StepId| session.steps().iter().any(|s| s.id == id);
        let esc_leaves = tr!("design-esc-leaves");
        let tools = [
            (
                Command::Orient,
                Icon::Orient,
                tr!("design-orient"),
                StepId::Orient,
                ORIENT,
                tr!("design-orient-tip"),
                tr!("design-orient-disabled"),
            ),
            (
                Command::Margin,
                Icon::Margin,
                tr!("design-margin"),
                StepId::Margin,
                MARGIN,
                tr!("design-margin-tip"),
                tr!("design-margin-disabled"),
            ),
            (
                Command::Axis,
                Icon::Axis,
                tr!("step-title-axis"),
                StepId::InsertionAxis,
                AXIS,
                tr!("design-axis-tip"),
                tr!("design-axis-disabled"),
            ),
            (
                Command::Inner,
                Icon::Inner,
                tr!("step-title-inner"),
                StepId::InnerSurface,
                INNER,
                tr!("design-inner-tip"),
                tr!("design-inner-disabled"),
            ),
            (
                Command::Anatomy,
                Icon::Anatomy,
                tr!("step-title-anatomy"),
                StepId::Anatomy,
                ANATOMY,
                tr!("design-anatomy-tip"),
                tr!("design-anatomy-disabled"),
            ),
            (
                Command::PonticBase,
                Icon::Anatomy,
                tr!("step-title-pontic"),
                StepId::PonticBase,
                PONTIC_BASE,
                tr!("design-pontic-tip"),
                tr!("design-pontic-disabled"),
            ),
            (
                Command::Contacts,
                Icon::Contacts,
                tr!("design-contacts"),
                StepId::Occlusion,
                CONTACTS,
                tr!("design-contacts-tip"),
                tr!("design-contacts-disabled"),
            ),
        ];
        for (cmd, icon, label, id, tool, tip, missing) in tools {
            let on = self.active_tool == Some(tool);
            if menu_item(ui, icon, &label, &esc_leaves, planned(id), on)
                .on_hover_text(tip)
                .on_disabled_hover_text(missing)
                .clicked()
            {
                *command = Some(cmd);
            }
        }
        let on = step.is_some_and(|s| s.id == StepId::Finish);
        if menu_item(ui, Icon::Export, &tr!("design-export"), "", true, on)
            .on_hover_text(tr!("design-export-tip"))
            .clicked()
        {
            *command = Some(Command::Export);
        }
    }

    fn tools_menu(&self, ui: &mut Ui, command: &mut Option<Command>) {
        let on = self.active_tool == Some(MEASURE);
        if menu_item(ui, Icon::Ruler, &tr!("tools-measure"), "Esc", true, on)
            .on_hover_text(tr!("tools-measure-tip"))
            .clicked()
        {
            *command = Some(Command::Measure);
        }
        ui.separator();
        if menu_item(ui, Icon::Fit, &tr!("tools-fit-all"), "F", true, false)
            .on_hover_text(tr!("tools-fit-all-tip"))
            .clicked()
        {
            *command = Some(Command::Fit);
        }
        let on_tooth = self
            .session
            .current()
            .is_some_and(|s| crate::tooth_view::is_tooth_step(s.id));
        if menu_item(
            ui,
            Icon::FitTooth,
            &tr!("tools-fit-tooth"),
            "F",
            on_tooth,
            false,
        )
        .on_hover_text(tr!("tools-fit-tooth-tip"))
        .on_disabled_hover_text(tr!("tools-fit-tooth-disabled"))
        .clicked()
        {
            *command = Some(Command::FitTooth);
        }
        ui.separator();
        for (role, label_id, tip_id, disabled_id, icon, visible) in [
            (
                ScanRole::Upper,
                "tools-show-upper",
                "tools-show-upper-tip",
                "tools-show-upper-disabled",
                Icon::UpperJaw,
                self.upper_visible,
            ),
            (
                ScanRole::Lower,
                "tools-show-lower",
                "tools-show-lower-tip",
                "tools-show-lower-disabled",
                Icon::LowerJaw,
                self.lower_visible,
            ),
        ] {
            let on = visible.unwrap_or(false);
            if menu_item(ui, icon, &tr!(label_id), "", visible.is_some(), on)
                .on_hover_text(tr!(tip_id))
                .on_disabled_hover_text(tr!(disabled_id))
                .clicked()
            {
                *command = Some(Command::ShowRole(role, !on));
            }
        }
        ui.separator();
        self.maps_menu(ui, command);
    }

    fn maps_menu(&self, ui: &mut Ui, command: &mut Option<Command>) {
        for kind in ColorMapKind::ALL {
            let on = self.maps_available && self.active_map == Some(kind);
            let resp = widgets::hover_tooltip(
                menu_item(ui, kind.icon(), &kind.label(), "", self.maps_available, on),
                &kind.description_logical(),
            )
            .on_disabled_hover_text(tr!("maps-disabled"));
            if resp.clicked() {
                *command = Some(Command::ToggleColorMap(kind));
            }
        }
        if self.maps_available && self.active_map.is_some() {
            ui.separator();
            if menu_item(ui, Icon::Close, &tr!("map-hide"), "", true, false)
                .on_hover_text(tr!("map-hide-tip"))
                .clicked()
            {
                *command = Some(Command::ClearColorMap);
            }
        }
    }
}

/// Background of a floating panel: translucent theme fill, rounded, a light shadow. It takes the
/// pointer inside `rect`, so a click between its buttons does not reach the viewport below.
pub(crate) fn floating_panel(ui: &Ui, rect: Rect, id: Id) {
    let p = widgets::palette(ui);
    ui.interact(rect, id, Sense::click_and_drag());
    let painter = ui.painter();
    let mut shadow = ui.visuals().popup_shadow;
    shadow.color = shadow.color.gamma_multiply(0.7);
    painter.add(shadow.as_shape(rect, CornerRadius::same(RADIUS_LG)));
    painter.rect(
        rect,
        CornerRadius::same(RADIUS_LG),
        p.floating(),
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
}

/// The strip leaves the view cluster and orientation gizmo unobstructed.
pub fn expert_rect(viewport: Rect) -> Rect {
    let (left, right) = if i18n::is_rtl() {
        (
            view_cluster_layout(viewport).0.right() + INSET,
            viewport.right() - 170.0,
        )
    } else {
        (
            viewport.left() + 170.0,
            view_cluster_layout(viewport).0.left() - INSET,
        )
    };
    Rect::from_min_max(
        pos2(left, viewport.bottom() - 52.0),
        pos2(right, viewport.bottom() - 8.0),
    )
}

fn step_icon(id: StepId) -> Icon {
    match id {
        StepId::Scans => Icon::Import,
        StepId::Orient => Icon::Orient,
        StepId::Margin => Icon::Margin,
        StepId::InsertionAxis => Icon::Axis,
        StepId::InnerSurface => Icon::Inner,
        StepId::Anatomy | StepId::PonticBase | StepId::Sculpt => Icon::Anatomy,
        StepId::Occlusion | StepId::Connectors => Icon::Contacts,
        StepId::Thickness => Icon::Inner,
        StepId::Finish => Icon::Export,
    }
}

pub fn expert_strip(
    ui: &mut Ui,
    viewport: Rect,
    session: &Session,
    pinned: &mut bool,
    selection: &crate::selection::Actions,
) -> Option<Command> {
    let full = expert_rect(viewport);
    let hovered = ui.input(|i| {
        i.pointer.hover_pos().is_some_and(|p| {
            Rect::from_min_max(full.min, pos2(full.right(), viewport.bottom())).contains(p)
        })
    });
    let reveal = ui
        .ctx()
        .animate_bool(ui.scope_id().with("expert_reveal"), *pinned || hovered);
    let panel = full.translate(vec2(0.0, (1.0 - reveal) * (full.height() - 7.0)));
    let panel = panel.intersect(viewport);
    floating_panel(ui, panel, ui.scope_id().with("expert_panel"));
    let mut command = None;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(panel.shrink(4.0))
            .layout(widgets::panel_layout()),
        |ui| {
            ui.set_clip_rect(panel.shrink(2.0));
            if reveal < 0.05 {
                ui.painter().text(
                    panel.center(),
                    Align2::CENTER_CENTER,
                    tr!("mode-expert"),
                    FontId::proportional(SIZE_SMALL),
                    widgets::palette(ui).text_dim,
                );
                return;
            }
            ui.horizontal(|ui| {
                if widgets::small_button(ui, &tr!("expert-pin"), true, *pinned)
                    .on_hover_text(tr!("expert-pin-tip"))
                    .clicked()
                {
                    *pinned = !*pinned;
                }
                egui::ScrollArea::horizontal()
                    .id_salt("expert_steps")
                    .show(ui, |ui| {
                        ui.with_layout(widgets::row_layout(egui::Align::Center), |ui| {
                            if let Some(action) = selection_commands(ui, selection) {
                                command = Some(action);
                            }
                            let next = session
                                .steps()
                                .iter()
                                .enumerate()
                                .find(|(i, s)| {
                                    s.id.has_tools()
                                        && !matches!(
                                            session.status(*i),
                                            dentcraft_workflow::StepStatus::Done
                                                | dentcraft_workflow::StepStatus::Skipped
                                        )
                                })
                                .map(|(i, _)| i);
                            for (index, step) in session
                                .steps()
                                .iter()
                                .enumerate()
                                .filter(|(_, step)| step.id.has_tools())
                            {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(BUTTON), Sense::hover());
                                // Include the index: some planned steps share an icon.
                                ui.push_id(index, |ui| {
                                    if tool_button(
                                        ui,
                                        rect,
                                        step_icon(step.id),
                                        workflow_panel::reachable(session, index),
                                        next == Some(index),
                                    )
                                    .on_hover_text(workflow_panel::step_title(step.id))
                                    .clicked()
                                    {
                                        command = Some(Command::Step(StepAction::GoTo(index)));
                                    }
                                });
                            }
                            if widgets::small_button(ui, &tr!("tools-measure"), true, false)
                                .clicked()
                            {
                                command = Some(Command::Measure);
                            }
                        });
                    });
            });
        },
    );
    command
}

pub fn context_menu(
    ui: &mut Ui,
    session: &Session,
    expert: bool,
    has_jaw_scan: bool,
    has_units: bool,
    selection: &crate::selection::Actions,
) -> Option<Command> {
    ui.set_min_width(230.0);
    ui.with_layout(widgets::panel_layout(), |ui| {
        let mut command =
            workflow_panel::navigation(ui, session, has_jaw_scan, has_units).map(Command::Step);
        ui.separator();
        if ui.button(tr!("context-fit-view")).clicked() {
            command = Some(Command::Fit);
        }
        if ui
            .add_enabled(has_units, egui::Button::new(tr!("context-fit-tooth")))
            .clicked()
        {
            command = Some(Command::FitTooth);
        }
        if expert {
            if let Some(action) = selection_commands(ui, selection) {
                command = Some(action);
            }
            ui.separator();
            for (index, step) in session
                .steps()
                .iter()
                .enumerate()
                .filter(|(_, step)| step.id.has_tools())
            {
                if ui
                    .add_enabled(
                        workflow_panel::reachable(session, index),
                        egui::Button::new(workflow_panel::step_title(step.id)),
                    )
                    .clicked()
                {
                    command = Some(Command::Step(StepAction::GoTo(index)));
                }
            }
            ui.separator();
            if ui.button(tr!("tools-measure")).clicked() {
                command = Some(Command::Measure);
            }
        }
        if command.is_some() {
            ui.close();
        }
        command
    })
    .inner
}

/// The same selected-object actions in the strip and scene menu. No destructive geometry edit.
fn selection_commands(ui: &mut Ui, selection: &crate::selection::Actions) -> Option<Command> {
    if selection.count == 0 {
        return None;
    }
    let mut command = None;
    ui.label(tr!("selection-count", count = selection.count));
    for (id, action) in [
        ("selection-fit", Command::FitSelection),
        ("selection-hide", Command::HideSelection),
        ("selection-clear", Command::ClearSelection),
    ] {
        if widgets::small_button(ui, &tr!(id), true, false).clicked() {
            command = Some(action);
        }
    }
    if let Some((index, tooth)) = selection.edit
        && widgets::small_button(
            ui,
            &tr!("selection-edit-tooth", tooth = tooth.to_string()),
            true,
            false,
        )
        .clicked()
    {
        command = Some(Command::Step(StepAction::Tooth(index, tooth)));
    }
    if selection.apply_count > 0
        && let Some(source) = selection.source
        && widgets::hover_tooltip(
            widgets::small_button(
                ui,
                &tr!(
                    "selection-copy-settings",
                    source = source.to_string(),
                    count = selection.apply_count
                ),
                true,
                false,
            ),
            &tr_logical!("selection-copy-settings-tip"),
        )
        .clicked()
    {
        command = Some(Command::Step(StepAction::ApplyParameters(
            crate::step_parameters::Scope::Selection,
        )));
    }
    command
}

/// Square icon button at `rect`.
fn tool_button(ui: &mut Ui, rect: Rect, icon: Icon, enabled: bool, selected: bool) -> Response {
    let p = widgets::palette(ui);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with(("tool_button", icon)), sense);
    if ui.is_rect_visible(rect) {
        let (fill, ink) = widgets::button_colors(&p, &response, enabled, selected);
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(RADIUS_SM), fill);
        paint_icon(painter, icon, rect.shrink(rect.width() * 0.17), ink);
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Segmented Guided / Expert switch at `rect`. Returns `true` when the user clicked the
/// inactive side (or activated the switch without a pointer position) to switch modes.
fn mode_switch(ui: &mut Ui, rect: Rect, expert: bool) -> bool {
    let p = widgets::palette(ui);
    let response = widgets::hover_tooltip(
        ui.interact(rect, ui.scope_id().with("mode_switch"), Sense::click()),
        &tr_logical!("mode-switch-tip"),
    )
    .on_hover_cursor(CursorIcon::PointingHand);
    let mid_x = rect.center().x;
    let left_rect = Rect::from_min_max(rect.min, pos2(mid_x, rect.bottom())).shrink(2.0);
    let right_rect = Rect::from_min_max(pos2(mid_x, rect.top()), rect.max).shrink(2.0);
    let rtl = i18n::is_rtl();
    let (guided_rect, expert_rect) = if rtl {
        (right_rect, left_rect)
    } else {
        (left_rect, right_rect)
    };

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            p.panel_header,
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        for (seg_rect, label, active) in [
            (guided_rect, tr!("mode-guided"), !expert),
            (expert_rect, tr!("mode-expert"), expert),
        ] {
            let hovered = !active && hover_pos.is_some_and(|pos| seg_rect.contains(pos));
            let (fill, ink) = if active {
                (p.accent_soft, p.selected_ink)
            } else if hovered {
                (p.hover, p.text)
            } else {
                (Color32::TRANSPARENT, p.text_dim)
            };
            if fill != Color32::TRANSPARENT {
                painter.rect_filled(seg_rect, CornerRadius::same(RADIUS_SM - 1), fill);
            }
            if active {
                painter.rect_stroke(
                    seg_rect,
                    CornerRadius::same(RADIUS_SM - 1),
                    Stroke::new(1.0, p.accent.gamma_multiply(0.75)),
                    StrokeKind::Inside,
                );
            }
            let galley = painter.layout_no_wrap(label, FontId::proportional(SIZE_SMALL), ink);
            painter.galley(seg_rect.center() - galley.size() * 0.5, galley, ink);
        }
    }

    if !response.clicked() {
        return false;
    }
    match response.interact_pointer_pos() {
        Some(pos) => {
            let clicked_guided = if rtl { pos.x >= mid_x } else { pos.x <= mid_x };
            let clicked_expert = if rtl { pos.x <= mid_x } else { pos.x >= mid_x };
            if expert {
                clicked_guided
            } else {
                clicked_expert
            }
        }
        None => true,
    }
}

/// Text button with a dropdown arrow at `rect`, which opens a menu.
fn menu_button(ui: &mut Ui, rect: Rect, id_key: &str, label: &str, active: bool) -> Response {
    let p = widgets::palette(ui);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("menu_button", id_key)),
        Sense::click(),
    );
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    let (fill, ink) = widgets::button_colors(&p, &response, true, open || active);
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(RADIUS_SM), fill);
    let galley = painter.layout_no_wrap(label.to_owned(), FontId::proportional(SIZE_BODY), ink);
    let (text_x, arrow_x) = if i18n::is_rtl() {
        (rect.right() - 9.0 - galley.size().x, rect.left() + 11.0)
    } else {
        (rect.left() + 9.0, rect.right() - 11.0)
    };
    let text_pos = pos2(text_x, rect.center().y - galley.size().y * 0.5);
    painter.galley(text_pos, galley, ink);
    let arrow = Rect::from_center_size(pos2(arrow_x, rect.center().y), Vec2::splat(12.0));
    paint_icon(painter, Icon::ChevronDown, arrow, ink);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// A row of a toolbar menu: icon, label and, at the trailing edge, its shortcut. A disabled row
/// shows its disabled hover text and cannot be clicked.
fn menu_item(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    shortcut: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    let p = widgets::palette(ui);
    ui.scope(|ui| {
        if !enabled {
            ui.disable();
        }
        let (rect, response) = ui.allocate_exact_size(vec2(MENU_ROW_WIDTH, 26.0), Sense::click());
        if ui.is_rect_visible(rect) {
            let (fill, ink) = widgets::button_colors(&p, &response, enabled, selected);
            let painter = ui.painter();
            painter.rect_filled(rect, CornerRadius::same(RADIUS_SM), fill);
            let rtl = i18n::is_rtl();
            let (icon_x, label_x, label_align, shortcut_x, shortcut_align) = if rtl {
                (
                    rect.right() - 15.0,
                    rect.right() - 32.0,
                    Align2::RIGHT_CENTER,
                    rect.left() + 8.0,
                    Align2::LEFT_CENTER,
                )
            } else {
                (
                    rect.left() + 15.0,
                    rect.left() + 32.0,
                    Align2::LEFT_CENTER,
                    rect.right() - 8.0,
                    Align2::RIGHT_CENTER,
                )
            };
            let icon_rect =
                Rect::from_center_size(pos2(icon_x, rect.center().y), Vec2::splat(18.0));
            paint_icon(painter, icon, icon_rect, ink);
            painter.text(
                pos2(label_x, rect.center().y),
                label_align,
                label,
                FontId::proportional(SIZE_BODY),
                ink,
            );
            painter.text(
                pos2(shortcut_x, rect.center().y),
                shortcut_align,
                shortcut,
                FontId::proportional(SIZE_SMALL),
                p.text_dim,
            );
        }
        if enabled {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        }
    })
    .inner
}

/// The workspace switcher at the leading end of the toolbar: the current workspace's icon and a
/// dropdown arrow; it opens the workspace menu below it. Adapted from SolidCraft's workspace
/// switcher.
fn workspace_switcher(ui: &mut Ui, block: Rect, menu: &mut WorkspaceMenu) {
    let p = widgets::palette(ui);
    let current = Workspace::current();
    let response = ui.interact(
        block,
        ui.scope_id().with("workspace_switcher"),
        Sense::click(),
    );
    if response.clicked() {
        menu.open = !menu.open;
    }
    let painter = ui.painter();
    let (fill, ink) = widgets::button_colors(&p, &response, true, menu.open);
    painter.rect_filled(block, CornerRadius::same(RADIUS_SM), fill);
    let rtl = i18n::is_rtl();
    let (icon_x, arrow_x) = if rtl {
        (block.right() - BUTTON * 0.5, block.left() + 8.0)
    } else {
        (block.left() + BUTTON * 0.5, block.right() - 8.0)
    };
    let icon = Rect::from_center_size(pos2(icon_x, block.center().y), Vec2::splat(BUTTON - 8.0));
    paint_icon(painter, Icon::Workspace(current), icon, ink);
    let arrow = pos2(arrow_x, block.center().y);
    painter.add(Shape::convex_polygon(
        vec![
            arrow + vec2(-3.5, -1.75),
            arrow + vec2(3.5, -1.75),
            arrow + vec2(0.0, 2.25),
        ],
        p.text_dim,
        Stroke::NONE,
    ));
    let response = response
        .on_hover_text(tr!(
            "workspace-switcher-tip",
            title = current.title_logical()
        ))
        .on_hover_cursor(CursorIcon::PointingHand);

    // Up and Down move a highlight over the rows that can be picked; Enter picks.
    let mut picked = None;
    if menu.open {
        let enabled = Workspace::ALL.map(Workspace::is_enabled);
        let (down, up, enter) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::Enter),
            )
        });
        if down || up {
            menu.key_row = workspace::step_highlight(&enabled, menu.key_row, down);
        }
        if enter {
            picked = menu.key_row.map(|k| Workspace::ALL[k]);
        }
    }
    let key_row = menu.key_row;
    let max_height = (ui.ctx().content_rect().bottom() - block.bottom() - 116.0).max(60.0);
    let popup_align = if rtl {
        RectAlign::BOTTOM_END
    } else {
        RectAlign::BOTTOM_START
    };
    if picked.is_none() {
        picked = egui::Popup::from_response(&response)
            .open_bool(&mut menu.open)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(popup_align)
            .align_alternatives(&[])
            .gap(PAD + 2.0)
            .frame(egui::Frame::popup(ui.style()).inner_margin(9))
            .show(|ui| workspace_menu(ui, key_row, max_height))
            .and_then(|r| r.inner);
    }
    // Picking the current workspace just closes the menu. Switching to another arrives with the
    // second workspace that ships; until then no other row can be picked.
    if picked.is_some() {
        menu.open = false;
    }
    if !menu.open {
        menu.key_row = None;
    }
}

/// The workspace menu: a header, a row per workspace and a footer note. Returns the workspace
/// clicked. Adapted from SolidCraft's workspace menu.
fn workspace_menu(ui: &mut Ui, key_row: Option<usize>, max_height: f32) -> Option<Workspace> {
    let p = widgets::palette(ui);
    ui.set_width(MENU_WIDTH);
    ui.with_layout(widgets::panel_layout(), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr!("workspace-heading"))
                .size(SIZE_SMALL)
                .color(p.text_dim),
        );
        ui.add_space(8.0);
        let mut picked = None;
        egui::ScrollArea::vertical()
            .id_salt("workspace_menu_rows")
            .max_height(max_height)
            .show(ui, |ui| {
                for (k, w) in Workspace::ALL.into_iter().enumerate() {
                    if workspace_row(ui, w, key_row == Some(k)) {
                        picked = Some(w);
                    }
                }
            });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        widgets::wrapped_label(
            ui,
            &tr_logical!("workspace-footer"),
            FontId::proportional(SIZE_SMALL),
            p.text_dim,
        );
        ui.add_space(4.0);
        picked
    })
    .inner
}

/// One row of the workspace menu: accent stripe, icon tile, title with a status badge, the
/// description and, for a workspace that ships, its tabs. Returns true when it was clicked.
fn workspace_row(ui: &mut Ui, w: Workspace, key_highlight: bool) -> bool {
    let p = widgets::palette(ui);
    let status = w.status();
    let planned = status == Status::Planned;
    let current = status == Status::Current;
    let enabled = w.is_enabled();
    let accent = w.accent(&p);
    let soft = p.panel.lerp_to_gamma(accent, 0.10);
    let height = if planned { 60.0 } else { 72.0 };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (r, response) = ui.allocate_exact_size(vec2(MENU_WIDTH, height), sense);
    let painter = ui.painter();
    if current || (enabled && (response.hovered() || key_highlight)) {
        painter.rect_filled(r, CornerRadius::same(RADIUS_MD - 1), soft);
    }
    let rtl = i18n::is_rtl();
    let stripe = if rtl {
        Rect::from_min_max(
            pos2(r.right() - 6.0, r.top() + 7.0),
            pos2(r.right() - 2.0, r.bottom() - 7.0),
        )
    } else {
        Rect::from_min_max(
            r.min + vec2(2.0, 7.0),
            pos2(r.left() + 6.0, r.bottom() - 7.0),
        )
    };
    painter.rect_filled(stripe, CornerRadius::same(RADIUS_SM / 2), accent);
    let tile_cx = if rtl {
        r.right() - 40.0
    } else {
        r.left() + 40.0
    };
    let tile = Rect::from_center_size(pos2(tile_cx, r.center().y), Vec2::splat(44.0));
    let tile_fill = if planned { p.panel_header } else { soft };
    painter.rect_filled(tile, CornerRadius::same(RADIUS_LG + 1), tile_fill);
    let icon_ink = if enabled {
        p.text
    } else {
        p.text.gamma_multiply(0.35)
    };
    paint_icon(painter, Icon::Workspace(w), tile.shrink(7.0), icon_ink);

    let text = if enabled { p.text } else { p.text_dim };
    let y = r.top() + 17.0;
    let title = painter.layout_no_wrap(w.title(), FontId::proportional(SIZE_HEADING), text);
    let badge = painter.layout_no_wrap(
        status.label(),
        FontId::proportional(SIZE_SMALL),
        if current { p.on_accent } else { accent },
    );
    let badge_size = badge.size() + vec2(12.0, 3.0);
    let (title_x, badge_x, text_max_w, right_edge, left_edge) = if rtl {
        let right_edge = r.right() - 74.0;
        let tx = right_edge - title.size().x;
        let bx = tx - 9.0 - badge_size.x;
        (
            tx,
            bx,
            right_edge - r.left() - 6.0,
            right_edge,
            r.left() + 6.0,
        )
    } else {
        let left_edge = r.left() + 74.0;
        let bx = left_edge + title.size().x + 9.0;
        (
            left_edge,
            bx,
            r.right() - left_edge - 6.0,
            r.right() - 6.0,
            left_edge,
        )
    };
    semibold(
        painter,
        pos2(title_x, y - title.size().y * 0.5),
        title,
        text,
    );
    let badge_rect = Rect::from_min_size(pos2(badge_x, y - 8.0), badge_size);
    let badge_fill = if current { accent } else { soft };
    painter.rect_filled(badge_rect, CornerRadius::same(RADIUS_LG), badge_fill);
    painter.galley(badge_rect.min + vec2(6.0, 1.5), badge, accent);
    let line = |content: String, y: f32| {
        let mut job = LayoutJob::simple_singleline(content, FontId::proportional(SIZE_BODY), text);
        job.wrap.max_width = text_max_w;
        job.wrap.max_rows = 1;
        let galley = painter.layout_job(job);
        let gx = if rtl {
            right_edge - galley.size().x
        } else {
            left_edge
        };
        painter.galley(pos2(gx, y), galley, text);
    };
    line(w.description(), r.top() + 29.0);
    if let Some(tabs) = w.tabs() {
        line(tabs, r.top() + 47.0);
    }
    enabled && response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// Paints `galley` again half a point to the right for a semibold look; the bundled fonts have
/// no bold face.
fn semibold(painter: &Painter, origin: Pos2, galley: Arc<Galley>, ink: Color32) {
    let ppp = painter.pixels_per_point();
    let origin = ((origin.to_vec2() * ppp).round() / ppp).to_pos2();
    painter.galley(origin + vec2(0.5, 0.0), galley.clone(), ink);
    painter.galley(origin, galley, ink);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::gizmo_rect;
    use dentcraft_case::{Case, Fdi, RestorationKind};

    #[test]
    fn the_next_command_reads_start_next_then_finish() {
        let mut case = Case::new("t");
        case.set_unit(Fdi::new(16).unwrap(), RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        assert!(session.steps().len() > 2);
        assert_eq!(next_label(&session), "Start");
        session.complete().unwrap();
        assert_eq!(next_label(&session), "Next");
        while session.progress().0 + 1 < session.progress().1 {
            session.complete().unwrap();
        }
        assert_eq!(next_label(&session), "Finish");
    }

    /// Also exercise narrow viewports so the toolbar remains usable in embedded layouts.
    fn viewports() -> [Rect; 2] {
        [
            Rect::from_min_size(pos2(0.0, 32.0), vec2(1300.0, 946.0)),
            Rect::from_min_size(pos2(0.0, 32.0), vec2(680.0, 546.0)),
        ]
    }

    #[test]
    fn the_panels_stay_inside_the_viewport_apart_from_each_other_and_the_gizmo() {
        for viewport in viewports() {
            let (toolbar, slots) = toolbar_layout(viewport);
            let (cluster, buttons) = view_cluster_layout(viewport);
            let gizmo = gizmo_rect(viewport);
            for panel in [toolbar, cluster] {
                assert!(viewport.contains_rect(panel), "{panel:?} in {viewport:?}");
                assert!(!panel.intersects(gizmo), "{panel:?} on the gizmo {gizmo:?}");
            }
            assert!(!toolbar.intersects(cluster));
            assert_eq!(toolbar.left_top(), viewport.left_top() + Vec2::splat(INSET));
            assert_eq!(
                cluster.right_bottom(),
                viewport.right_bottom() - Vec2::splat(INSET)
            );
            // Every button lies inside its panel, and none overlaps the next.
            let rects: Vec<Rect> = slots.iter().map(|s| s.1).collect();
            let views: Vec<Rect> = buttons.iter().map(|b| b.1).collect();
            for (panel, rects) in [(toolbar, rects), (cluster, views)] {
                for r in &rects {
                    assert!(panel.shrink(PAD - 0.01).contains_rect(*r));
                }
                for pair in rects.windows(2) {
                    assert!(pair[0].right() < pair[1].left());
                }
            }
        }
    }

    #[test]
    fn the_view_cluster_has_a_button_per_view() {
        let (_, buttons) = view_cluster_layout(viewports()[0]);
        let presets: Vec<ViewPreset> = buttons.iter().map(|b| b.0).collect();
        assert_eq!(presets, ViewPreset::ALL);
    }

    /// What a click did: the toolbar's command, and whether the viewport below got the click.
    struct Clicked {
        command: Option<Command>,
        viewport: bool,
    }

    /// Clicks the point `target` picks in the viewport in a headless frame sequence, with the
    /// viewport's own click area below the panels as in the app.
    fn click_at(target: impl Fn(Rect) -> Pos2) -> Clicked {
        click_at_with_mode(target, false)
    }

    fn click_at_with_mode(target: impl Fn(Rect) -> Pos2, expert: bool) -> Clicked {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0));
        let viewport = viewports()[0];
        let pos = target(viewport);
        let session = Session::for_case(&Case::new("t"));
        let mut menu = WorkspaceMenu::default();
        let mut picked = None;
        let mut viewport_clicked = false;
        let events = [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ];
        for events in events {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                // The viewport below the panels, as in the app.
                viewport_clicked |= ui
                    .interact(
                        viewport,
                        ui.scope_id().with("viewport"),
                        Sense::click_and_drag(),
                    )
                    .clicked();
                let command = ToolbarView {
                    workspace_menu: &mut menu,
                    session: &session,
                    has_jaw_scan: false,
                    has_units: false,
                    save_path: None,
                    preset: None,
                    upper_visible: None,
                    lower_visible: None,
                    active_tool: None,
                    expert,
                    active_map: None,
                    maps_available: false,
                }
                .show(ui, viewport);
                picked = picked.or(command);
            });
            // No renderer takes the icon textures here.
            output.textures_delta.clear();
        }
        Clicked {
            command: picked,
            viewport: viewport_clicked,
        }
    }

    fn click(target: impl Fn(Rect) -> Pos2) -> Option<Command> {
        let clicked = click_at(target);
        assert!(!clicked.viewport, "a click on a panel reached the viewport");
        clicked.command
    }

    fn slot_centre(slot: Slot) -> impl Fn(Rect) -> Pos2 {
        move |viewport| {
            let (_, slots) = toolbar_layout(viewport);
            slots.iter().find(|s| s.0 == slot).unwrap().1.center()
        }
    }

    #[test]
    fn the_toolbar_buttons_send_their_file_commands() {
        assert_eq!(click(slot_centre(Slot::New)), Some(Command::New));
        assert_eq!(click(slot_centre(Slot::Open)), Some(Command::Open));
        assert_eq!(click(slot_centre(Slot::Save)), Some(Command::Save));
        assert_eq!(click(slot_centre(Slot::Import)), Some(Command::Import));
        assert_eq!(
            click(slot_centre(Slot::CaseSetup)),
            Some(Command::CaseSetup)
        );
        assert_eq!(click(slot_centre(Slot::Mode)), Some(Command::ToggleExpert));
    }

    #[test]
    fn guided_expert_switch_toggles_only_when_clicking_the_inactive_side() {
        let guided_pos = |viewport| {
            let (_, slots) = toolbar_layout(viewport);
            let r = slots.iter().find(|s| s.0 == Slot::Mode).unwrap().1;
            pos2(r.left() + r.width() * 0.25, r.center().y)
        };
        let expert_pos = |viewport| {
            let (_, slots) = toolbar_layout(viewport);
            let r = slots.iter().find(|s| s.0 == Slot::Mode).unwrap().1;
            pos2(r.left() + r.width() * 0.75, r.center().y)
        };
        // In Guided mode: clicking Guided is a no-op; clicking Expert switches to Expert.
        assert_eq!(click_at_with_mode(guided_pos, false).command, None);
        assert_eq!(
            click_at_with_mode(expert_pos, false).command,
            Some(Command::ToggleExpert)
        );
        // In Expert mode: clicking Expert is a no-op; clicking Guided switches to Guided.
        assert_eq!(click_at_with_mode(expert_pos, true).command, None);
        assert_eq!(
            click_at_with_mode(guided_pos, true).command,
            Some(Command::ToggleExpert)
        );
    }

    #[test]
    fn right_click_opens_the_context_menu_but_a_camera_drag_does_not() {
        for drag in [false, true] {
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 600.0));
            let start = screen.center();
            let end = start + if drag { vec2(50.0, 0.0) } else { Vec2::ZERO };
            let session = Session::for_case(&Case::new("test"));
            let mut opened = false;
            for events in [
                vec![egui::Event::PointerMoved(start)],
                vec![egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
                vec![egui::Event::PointerMoved(end)],
                vec![egui::Event::PointerButton {
                    pos: end,
                    button: egui::PointerButton::Secondary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            ] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let response = ui.interact(
                            screen,
                            ui.scope_id().with("viewport"),
                            Sense::click_and_drag(),
                        );
                        opened |= response
                            .context_menu(|ui| {
                                context_menu(
                                    ui,
                                    &session,
                                    false,
                                    false,
                                    false,
                                    &crate::selection::Actions::default(),
                                );
                            })
                            .is_some();
                    },
                );
                output.textures_delta.clear();
            }
            assert_eq!(opened, !drag);
        }
    }

    #[test]
    fn expert_pin_toggles_without_clicking_the_viewport() {
        let ctx = egui::Context::default();
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 600.0));
        let pos = expert_rect(viewport).left_center() + vec2(20.0, 0.0);
        let session = Session::for_case(&Case::new("test"));
        let mut pinned = true;
        let mut scene_clicked = false;
        for events in [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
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
                            ui.scope_id().with("viewport"),
                            Sense::click_and_drag(),
                        )
                        .clicked();
                    expert_strip(
                        ui,
                        viewport,
                        &session,
                        &mut pinned,
                        &crate::selection::Actions::default(),
                    );
                },
            );
            output.textures_delta.clear();
        }
        assert!(!pinned);
        assert!(!scene_clicked);
    }

    #[test]
    fn a_view_button_sends_its_view() {
        let lingual = |viewport| {
            let (_, buttons) = view_cluster_layout(viewport);
            buttons[2].1.center()
        };
        assert_eq!(click(lingual), Some(Command::View(ViewPreset::Lingual)));
    }

    #[test]
    fn a_click_on_the_panel_between_buttons_or_on_the_viewport_sends_nothing() {
        let gap = |viewport| {
            let (_, slots) = toolbar_layout(viewport);
            pos2(
                (slots[1].1.right() + slots[2].1.left()) * 0.5,
                slots[1].1.center().y,
            )
        };
        assert_eq!(click(gap), None);
        let centre = click_at(|viewport: Rect| viewport.center());
        assert_eq!(centre.command, None);
        assert!(
            centre.viewport,
            "a click outside the panels must reach the viewport"
        );
    }

    #[test]
    fn arabic_mirrors_toolbar_view_cluster_gizmo_and_mode_switch() {
        i18n::with_language(i18n::Language::Arabic, || {
            for viewport in viewports() {
                let (toolbar, slots) = toolbar_layout(viewport);
                let (cluster, _) = view_cluster_layout(viewport);
                let gizmo = gizmo_rect(viewport);
                let expert = expert_rect(viewport);
                for panel in [toolbar, cluster, expert] {
                    assert!(viewport.contains_rect(panel), "{panel:?} in {viewport:?}");
                    assert!(!panel.intersects(gizmo), "{panel:?} on gizmo {gizmo:?}");
                }
                assert!(!toolbar.intersects(cluster));
                assert!(!expert.intersects(cluster));
                assert_eq!(
                    toolbar.right_top(),
                    pos2(viewport.right() - INSET, viewport.top() + INSET)
                );
                assert_eq!(
                    cluster.left_bottom(),
                    pos2(viewport.left() + INSET, viewport.bottom() - INSET)
                );
                assert!(gizmo.center().x > viewport.center().x);
                // Slots flow right to left in Arabic.
                for pair in slots.windows(2) {
                    assert!(pair[0].1.left() > pair[1].1.right());
                }
            }
            // Guided is on the right half and Expert on the left half of Mode switch in Arabic.
            let guided_pos = |viewport| {
                let (_, slots) = toolbar_layout(viewport);
                let r = slots.iter().find(|s| s.0 == Slot::Mode).unwrap().1;
                pos2(r.left() + r.width() * 0.75, r.center().y)
            };
            let expert_pos = |viewport| {
                let (_, slots) = toolbar_layout(viewport);
                let r = slots.iter().find(|s| s.0 == Slot::Mode).unwrap().1;
                pos2(r.left() + r.width() * 0.25, r.center().y)
            };
            assert_eq!(click_at_with_mode(guided_pos, false).command, None);
            assert_eq!(
                click_at_with_mode(expert_pos, false).command,
                Some(Command::ToggleExpert)
            );
            assert_eq!(click_at_with_mode(expert_pos, true).command, None);
            assert_eq!(
                click_at_with_mode(guided_pos, true).command,
                Some(Command::ToggleExpert)
            );
        });
    }
}
