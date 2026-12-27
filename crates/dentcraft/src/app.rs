//! The application shell: top bar, case setup screen, objects panel, workflow panel, viewport and status bar.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dentcraft_case::{Case, Fdi, Material, Scan, ScanRole};
use dentcraft_mesh::Aabb;
use dentcraft_render::{MeshId, ViewPreset};
use dentcraft_workflow::{Session, StepId, plan};
use glam::DVec3;

use eframe::egui::{
    self, Align, Align2, ColorImage, CornerRadius, Key, KeyboardShortcut, Layout, Margin,
    Modifiers, RichText, Stroke, TextureHandle, TextureOptions, vec2,
};

use crate::anatomy_step::{self, ANATOMY, AnatomyStep, LibrarySource};
use crate::axis_step::{self, AXIS, AxisStep};
use crate::brand::{self, BrandAsset};
use crate::browser::{self, SECTIONS_KEY, Section, Sections};
use crate::case_setup::{
    self, DESIGN_MODE_KEY, DesignMode, LANGUAGE_KEY, RECENT_CASES_KEY, RecentCases, RecentEntry,
    StoredSettings, THEME_KEY,
};
use crate::chart::{self, ChartEdit};
use crate::color_maps::{self, ColorMaps, HoverReadout, ToothInput};
use crate::connectors_step::ConnectorsStep;
use crate::contacts_step::{self, CONTACTS, ContactsStep};
use crate::crash;
use crate::design_objects::{self, DesignObjects, DesignPart, PartGeometry, PartKind};
use crate::document::{self, Document};
use crate::export_step::{self, ExportStep, PlanItem};
use crate::history::History;
use crate::i18n::{self, Language, tr};
use crate::inner_step::{self, INNER, InnerStep};
use crate::loader::Loader;
use crate::margin_step::{self, MARGIN, MarginStep, StepFrame};
use crate::objects::{self, ObjectState, SceneObject};
use crate::objects_panel;
use crate::orient_step::{self, ORIENT, OrientStep};
use crate::pontic_step::{self, PONTIC_BASE, PonticStep};
use crate::recovery::{self, Autosave};
use crate::report::{self, AppReportInput};
use crate::selection::{self, Object as SelectedObject, Selection};
use crate::step_parameters;
use crate::theme::{self, Palette, RADIUS_LG, RADIUS_SM, SIZE_SMALL, ThemeKind};
use crate::toolbar::{self, Command, ToolbarView, WorkspaceMenu};
use crate::tools::{self, MEASURE, Measure, Tools};
use crate::tooth_view;
use crate::viewport::Viewport;
use crate::widgets::{Icon, icon_button, paint_icon, small_button, small_icon_button};
use crate::workflow_panel::{self, StepAction, WorkflowView};

/// A screenshot run of a full real case designs every step of the tooth: a large preparation takes
/// about a minute on its own.
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(180);
/// Frames to wait after loading and camera motion have settled before capturing.
const SCREENSHOT_SETTLE_FRAMES: u32 = 6;
const UNTITLED: &str = "Untitled case";

/// How the app starts, from the command line.
pub struct StartOptions {
    pub files: Vec<PathBuf>,
    /// Case file to open at startup.
    pub case: Option<PathBuf>,
    pub view: Option<ViewPreset>,
    pub theme: Option<ThemeKind>,
    /// Interface language; overrides the saved choice.
    pub language: Option<Language>,
    /// Roles of the startup scans to hide.
    pub hide: Vec<ScanRole>,
    /// Show the workspace menu open, for screenshots.
    pub workspace_menu_open: bool,
    /// Show the case setup screen even when the case has units.
    pub case_setup_open: bool,
    /// Show the Help -> About DentCraft dialog at startup.
    pub about_open: bool,
    /// Start in Expert mode with its strip pinned, for repeatable layout checks.
    pub expert_open: bool,
    pub screenshot: Option<PathBuf>,
    /// Two points to measure between, snapped to the scans once they have loaded.
    pub measure: Option<[DVec3; 2]>,
    /// Run the jaw orientation at startup.
    pub orient: bool,
    /// Margin clicks (tooth, point) to replay at startup.
    pub margin: Vec<(Fdi, DVec3)>,
    /// Hand-traced margins (tooth, waypoints) to replay at startup.
    pub margin_points: Vec<(Fdi, Vec<DVec3>)>,
    /// Design step to open.
    pub step: Option<StepId>,
    /// Tooth the design steps work on.
    pub tooth: Option<Fdi>,
    /// Start the Inner surface step with its section view on.
    pub section: bool,
    /// Folder to export every built crown to once the startup steps are done.
    pub export: Option<PathBuf>,
    /// Folder of the tooth library crowns are designed from.
    pub tooth_library: Option<PathBuf>,
    /// This instance's recovery file; `None` when unsaved work is not kept (screenshot runs).
    pub recovery: Option<PathBuf>,
    /// This instance's lock on the recovery folder, held while it runs.
    pub recovery_lock: Option<recovery::InstanceLock>,
    /// A recovery file left by another instance, offered for restore at start-up.
    pub restore: Option<PathBuf>,
    /// Why unsaved work is not kept in this run, when the recovery lock could not be taken.
    pub recovery_off: Option<String>,
    /// `--exit-after`: close the app cleanly after this long, without asking.
    pub exit_after: Option<Duration>,
    /// Exit code of a screenshot run, read by `main` once the window has closed.
    pub exit_code: Arc<Mutex<Option<u8>>>,
}

struct ScreenshotJob {
    path: PathBuf,
    started: Instant,
    settled_frames: u32,
    requested: bool,
    image: Arc<Mutex<Option<Arc<ColorImage>>>>,
    exit_code: Arc<Mutex<Option<u8>>>,
}

struct Toast {
    message: String,
}

/// An action that would throw away unsaved changes, waiting for the user to confirm it.
enum Discard {
    New,
    Open(PathBuf),
}

/// A close of the window with unsaved changes, once it needs asking about or has been decided.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Closing {
    /// Waiting on the user: Save, Don't save or Cancel.
    Asking,
    /// Decided by the user or by automation: the next close goes through unquestioned.
    Decided,
}

/// What the user chose to do with unsaved changes before closing.
enum CloseChoice {
    Save,
    DontSave,
    Cancel,
}

/// What happens to the close of the window.
#[derive(Debug)]
enum CloseEvent {
    /// The window was asked to close; `asks` when the close is asked about first (see
    /// [`asks_before_close`]).
    Requested { asks: bool },
    /// The user chose Save; `true` when the case was written.
    Saved(bool),
    /// The user chose Don't save, or automation closes the app.
    DontSave,
    /// The user chose Cancel or dismissed the question.
    Cancel,
}

/// What the window does about a [`CloseEvent`].
#[derive(Debug, PartialEq)]
enum CloseAction {
    Nothing,
    /// Keeps the window open while the user is asked.
    CancelClose,
    Close,
}

/// The close's state after `event`, and what the window does about it: a close that needs
/// asking is held back (again, while the question is up) until it has been decided; a failed or
/// cancelled save keeps the question.
fn close_step(state: Option<Closing>, event: CloseEvent) -> (Option<Closing>, CloseAction) {
    match event {
        CloseEvent::Requested { asks: true } if state != Some(Closing::Decided) => {
            (Some(Closing::Asking), CloseAction::CancelClose)
        }
        CloseEvent::Requested { .. } | CloseEvent::Saved(false) => (state, CloseAction::Nothing),
        CloseEvent::Saved(true) | CloseEvent::DontSave => {
            (Some(Closing::Decided), CloseAction::Close)
        }
        CloseEvent::Cancel => (None, CloseAction::Nothing),
    }
}

/// Whether the close of a window is asked about first: only one with unsaved changes asks, and
/// never in a screenshot run.
fn asks_before_close(dirty: bool, screenshot: bool) -> bool {
    dirty && !screenshot
}

pub struct DentCraftApp {
    theme: ThemeKind,
    /// Interface language, saved with the other app settings.
    language: Language,
    case: Case,
    objects: Vec<SceneObject>,
    next_id: u64,
    loader: Loader,
    viewport: Viewport,
    initial_view: ViewPreset,
    /// Frame the scene as loads finish, until the user takes the camera.
    auto_fit: bool,
    toasts: Vec<Toast>,
    logo_small: TextureHandle,
    logo_large: TextureHandle,
    hovered_row: Option<MeshId>,
    screenshot: Option<ScreenshotJob>,
    session: Session,
    /// Last refusal from the workflow session, shown under the step card.
    workflow_error: Option<String>,
    /// Show the Expert navigation strip alongside the current step's parameters.
    expert_mode: bool,
    /// Saved Guided / Expert preference to write on `save()`, kept separate from a transient
    /// `--open expert-strip` startup flag until the user toggles the switch.
    saved_mode: DesignMode,
    /// Keep the Expert strip visible when the pointer leaves the bottom edge.
    expert_pinned: bool,
    selection: Selection,
    doc: Document,
    /// Undo and redo of the case's design.
    history: History,
    confirm_discard: Option<Discard>,
    /// The close of the window, once it needs asking about or has been decided.
    closing: Option<Closing>,
    /// `--exit-after`: when to close the app cleanly, without asking.
    exit_after: Option<Instant>,
    /// Writes unsaved work to the recovery file.
    autosave: Option<Autosave>,
    /// The recovery file left by another instance, offered at start-up.
    restore_file: Option<PathBuf>,
    /// The question of the start-up prompt to restore unsaved work left by a crash.
    recovery_prompt: Option<String>,
    /// Why the prompt's last choice was refused, shown in its place until acknowledged.
    recovery_refused: Option<String>,
    window_title: String,
    workspace_menu: WorkspaceMenu,
    /// The case setup screen is shown: for a new case, a case without units and from the
    /// toolbar.
    case_setup: bool,
    /// The Help -> About DentCraft dialog is shown.
    about_open: bool,
    /// Open and collapsed sections of the side panels.
    sections: Sections,
    /// Recently opened or saved case paths, persisted with app settings.
    recent_cases: RecentCases,
    /// Cached recent-case rows, refreshed on startup and when Case setup opens.
    recent_entries: Vec<RecentEntry>,
    /// The active viewport tool.
    tools: Tools,
    /// Points from `--measure`, waiting for the scans to load.
    pending_measure: Option<[DVec3; 2]>,
    /// The Margin step's tracers, jobs and edits.
    margin: MarginStep,
    /// The Orientation step's job and edits.
    orient: OrientStep,
    /// The Insertion axis step's preparation, jobs and edits.
    axis: AxisStep,
    /// The Inner surface step's jobs, surface and section toggle.
    inner: InnerStep,
    /// The Anatomy step's jobs and crown.
    anatomy: AnatomyStep,
    /// The Pontic base step's jobs and shaped pontics.
    pontic: PonticStep,
    /// Visibility and meshes of the designed parts shown as objects.
    design_objects: DesignObjects,
    /// This frame's designed parts, listed in the Objects panel.
    parts: Vec<DesignPart>,
    /// The Occlusion & contacts step's jobs, adapted crowns and distance map.
    contacts: ContactsStep,
    /// Toggleable viewport colour maps (wall thickness, proximal contacts, occlusal clearance).
    color_maps: ColorMaps,
    /// Last colour-map readout under the pointer when hovering a coloured crown.
    map_hover: Option<HoverReadout>,
    /// The Connectors step's cross-section area check worker and cached results.
    connectors: ConnectorsStep,
    /// `--step inner` or `--step anatomy`: the start went through the Insertion axis step and
    /// moves on to this step once the tooth has an axis.
    pending_inner: Option<StepId>,
    /// The Finish & export step's options, worker and results.
    export: ExportStep,
    /// `--step contacts` or `--step export`: the start went through the Anatomy step and moves on
    /// to this step (Occlusion or Finish & export) once the crown is built (or has failed).
    pending_finish: Option<StepId>,
    /// The Anatomy or Finish step was entered, or a first crown was built: frame the crown
    /// once it is there.
    frame_crown: bool,
    /// Manages per-step opposite-jaw visibility without fighting user or CLI overrides.
    step_view: StepView,
    /// `--export DIR`, waiting for the startup chain to finish.
    pending_export: Option<PathBuf>,
    /// Step errors a screenshot run has already reported (see [`new_step_errors`]).
    reported_errors: HashSet<String>,
    /// Those errors, kept until the run ends: a card forgets its error when its step is left.
    step_failures: Vec<String>,
    /// `--orient`, waiting for the scans to load.
    pending_orient: bool,
    /// Tooth the per-tooth step works on.
    tooth: Option<Fdi>,
    /// `--step`, `--tooth` and `--margin`, waiting for the scans to load.
    pending_step: Option<StepId>,
    pending_tooth: Option<Fdi>,
    pending_margin: Vec<(Fdi, DVec3)>,
    pending_margin_points: Vec<(Fdi, Vec<DVec3>)>,
    /// Active one-click "Design with defaults" pipeline for a single tooth (`GEd`).
    auto_design: Option<crate::auto_design::AutoDesign>,
    /// Remaining teeth queued for multi-tooth automatic design in Guided mode.
    auto_design_queue: VecDeque<Fdi>,
}

/// The logo shipped with the app, decoded to RGBA.
pub fn logo_image() -> Option<image::RgbaImage> {
    let bytes = include_bytes!("../../../docs/assets/logo-512.png");
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()
        .map(|i| i.to_rgba8())
}

fn logo_texture(ctx: &egui::Context, name: &str, px: u32) -> TextureHandle {
    let image = logo_image()
        .map(|i| image::imageops::resize(&i, px, px, image::imageops::FilterType::Lanczos3))
        .map(|i| ColorImage::from_rgba_unmultiplied([px as usize, px as usize], i.as_raw()))
        .unwrap_or_else(|| ColorImage::filled([1, 1], egui::Color32::TRANSPARENT));
    ctx.load_texture(name, image, TextureOptions::LINEAR)
}

impl DentCraftApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start: StartOptions) -> Self {
        let gpu = match cc.wgpu_render_state.as_ref() {
            Some(rs) => {
                crate::viewport::init_gpu(rs);
                true
            }
            None => false,
        };
        // A screenshot run ignores saved state, so it looks the same on every machine.
        let storage = cc.storage.filter(|_| start.screenshot.is_none());
        let stored = StoredSettings::load(|key| storage.and_then(|s| s.get_string(key)));
        let sections = stored.sections;
        let theme = start.theme.or(stored.theme).unwrap_or_default();
        theme::install(&cc.egui_ctx, theme);
        let language = start.language.or(stored.language).unwrap_or_default();
        i18n::set_language(language);
        let recent_entries = stored.recent_cases.entries();

        let initial_view = start.view.unwrap_or(ViewPreset::Occlusal);
        let case = Case::new(UNTITLED);
        let (expert_mode, saved_mode) = case_setup::startup_mode(stored.mode, start.expert_open);
        let expert_pinned = start.expert_open;
        let recovery_prompt = start
            .restore
            .as_deref()
            .and_then(|path| recovery::startup_prompt(path, start.screenshot.is_some()))
            .map(recovery::prompt_text);
        let restore_file = start.restore.filter(|_| recovery_prompt.is_some());
        let mut app = Self {
            theme,
            language,
            session: Session::for_case(&case),
            workflow_error: None,
            expert_mode,
            saved_mode,
            expert_pinned,
            selection: Selection::default(),
            doc: Document::untitled(&case),
            history: History::default(),
            confirm_discard: None,
            closing: None,
            exit_after: start.exit_after.map(|after| Instant::now() + after),
            autosave: start
                .recovery
                .map(|path| Autosave::new(path, start.recovery_lock, crash::worker_panics())),
            restore_file,
            recovery_prompt,
            recovery_refused: None,
            window_title: String::new(),
            workspace_menu: WorkspaceMenu::new(start.workspace_menu_open),
            case_setup: false,
            about_open: start.about_open,
            sections,
            recent_cases: stored.recent_cases,
            recent_entries,
            tools: Tools::default(),
            pending_measure: start.measure,
            margin: MarginStep::new(Some(cc.egui_ctx.clone())),
            orient: OrientStep::new(Some(cc.egui_ctx.clone())),
            axis: AxisStep::new(Some(cc.egui_ctx.clone())),
            inner: {
                let mut inner = InnerStep::new(Some(cc.egui_ctx.clone()));
                inner.set_section(start.section);
                inner
            },
            anatomy: AnatomyStep::new(
                Some(cc.egui_ctx.clone()),
                LibrarySource::load(start.tooth_library.as_deref()),
            ),
            pontic: PonticStep::new(Some(cc.egui_ctx.clone())),
            design_objects: DesignObjects::default(),
            parts: Vec::new(),
            contacts: ContactsStep::new(Some(cc.egui_ctx.clone())),
            color_maps: ColorMaps::new(Some(cc.egui_ctx.clone())),
            map_hover: None,
            connectors: ConnectorsStep::new(Some(cc.egui_ctx.clone())),
            pending_inner: None,
            export: ExportStep::new(Some(cc.egui_ctx.clone())),
            pending_finish: None,
            frame_crown: false,
            step_view: StepView::default(),
            pending_export: start.export,
            reported_errors: HashSet::new(),
            step_failures: Vec::new(),
            pending_orient: start.orient,
            tooth: None,
            pending_step: start.step,
            pending_tooth: start.tooth,
            pending_margin: start.margin,
            pending_margin_points: start.margin_points,
            auto_design: None,
            auto_design_queue: VecDeque::new(),
            case,
            objects: Vec::new(),
            next_id: 1,
            loader: Loader::new(Some(cc.egui_ctx.clone())),
            viewport: Viewport::new(gpu, initial_view),
            initial_view,
            auto_fit: true,
            toasts: Vec::new(),
            logo_small: logo_texture(&cc.egui_ctx, "logo-small", 96),
            logo_large: logo_texture(&cc.egui_ctx, "logo-large", 256),
            hovered_row: None,
            screenshot: start.screenshot.map(|path| ScreenshotJob {
                path,
                started: Instant::now(),
                settled_frames: 0,
                requested: false,
                image: Arc::new(Mutex::new(None)),
                exit_code: start.exit_code.clone(),
            }),
        };
        if let Some(path) = start.case {
            app.open_case(path);
        }
        app.import(start.files);
        for &role in &start.hide {
            objects::set_role_visible(&mut app.objects, role, false);
        }
        app.step_view.set_cli_hidden(start.hide);
        app.viewport.set_cli_view(start.view.is_some());
        if let Some(reason) = start.recovery_off.filter(|_| app.screenshot.is_none()) {
            app.toasts.push(Toast {
                message: format!("Autosave is off: {reason}"),
            });
        }
        // A scripted run of a case with units (or `--open about`) skips auto-opening case setup.
        app.case_setup = start.case_setup_open || (!start.about_open && app.case.units.is_empty());
        app
    }

    fn palette(&self) -> Palette {
        self.theme.palette()
    }

    fn design_mode(&self) -> DesignMode {
        if self.expert_mode {
            DesignMode::Expert
        } else {
            DesignMode::Guided
        }
    }

    fn import(&mut self, paths: Vec<PathBuf>) {
        let scans = paths
            .into_iter()
            .map(|path| {
                let role = objects::guess_role(&path);
                (path, role)
            })
            .collect();
        self.add_scans(scans);
    }

    /// Loads scan files into the scene with the given roles.
    fn add_scans(&mut self, scans: Vec<(PathBuf, ScanRole)>) {
        if scans.is_empty() {
            return;
        }
        if !self.objects.iter().any(|o| o.loaded().is_some()) {
            self.auto_fit = true;
        }
        for (path, role) in scans {
            let id = MeshId(self.next_id);
            self.next_id += 1;
            let used: Vec<[u8; 3]> = self.objects.iter().map(|o| o.color).collect();
            self.objects.push(SceneObject {
                id,
                name: objects::display_name(&path),
                path: path.clone(),
                role,
                color: objects::default_color(role, &used),
                visible: true,
                opacity: 1.0,
                auto_hidden: false,
                state: ObjectState::Loading,
            });
            self.loader.spawn(id, path);
        }
    }

    fn pick_files(&mut self) {
        if let Some(paths) = rfd::FileDialog::new()
            .set_title("Import scans")
            .add_filter("Scans (STL, PLY, OBJ)", &["stl", "ply", "obj"])
            .add_filter("All files", &["*"])
            .pick_files()
        {
            self.import(paths);
        }
    }

    fn bounds(&self) -> Option<Aabb> {
        objects::union_bounds(
            self.objects
                .iter()
                .filter(|o| o.visible)
                .filter_map(|o| o.loaded()?.mesh.bounds()),
        )
    }

    fn receive_loads(&mut self) {
        for msg in self.loader.poll() {
            let Some(index) = self.objects.iter().position(|o| o.id == msg.id) else {
                continue; // Removed while loading.
            };
            match msg.result {
                Ok(loaded) => self.objects[index].state = ObjectState::Ready(Box::new(loaded)),
                Err(err) => {
                    self.objects.remove(index);
                    self.fail(format!("Could not open {}: {err}", msg.path.display()));
                }
            }
            if let Some(bounds) = self.bounds() {
                if self.auto_fit {
                    self.viewport.go_to(self.initial_view, Some(&bounds));
                } else {
                    self.viewport.camera.set_scene(&bounds);
                }
            }
        }
        if self.objects.iter().all(|o| o.loaded().is_some()) && !self.objects.is_empty() {
            self.auto_fit = false;
            if let Some([a, b]) = self.pending_measure.take() {
                let snap = |p| tools::snap_to_surface(&self.objects, p);
                match (snap(a), snap(b)) {
                    (Some(a), Some(b)) => self.tools.activate(Box::new(Measure::between(a, b))),
                    _ => self.fail("--measure: no visible scan to snap the points to".to_owned()),
                }
            }
            self.start_design();
        }
        // Scans still loading belong to the case too, so opening a case does not mark it changed.
        self.case.scans = self
            .objects
            .iter()
            .map(|o| Scan {
                role: o.role,
                file: o.path.clone(),
            })
            .collect();
    }

    fn fail(&mut self, message: String) {
        if let Some(job) = &self.screenshot {
            eprintln!("dentcraft: {message}");
            set_exit(&job.exit_code, 1);
        }
        self.toasts.push(Toast { message });
    }

    fn is_dirty(&self) -> bool {
        self.doc.is_dirty(&self.case)
    }

    /// Starts the automatic orientation, with the camera's up direction and the case's front
    /// teeth as hints for an arch that does not show its front.
    fn start_orient(&mut self) {
        let teeth: Vec<Fdi> = self.case.units.iter().map(|u| u.tooth).collect();
        let up = self.viewport.camera.up();
        let hints = orient_step::FrontHints {
            anterior: orient_step::anterior_centre(&self.case.design, &teeth),
            up: glam::DVec3::new(up.x.into(), up.y.into(), up.z.into()),
        };
        self.orient.start(&self.objects, &teeth, hints);
    }

    /// Whether a jaw scan has loaded, which the Scans step needs.
    fn has_jaw_scan(&self) -> bool {
        self.objects
            .iter()
            .any(|o| o.loaded().is_some() && matches!(o.role, ScanRole::Upper | ScanRole::Lower))
    }

    /// Re-plans the workflow after the units or connectors changed, keeping finished steps.
    fn replan(&mut self) {
        self.session = self.session.replan(plan(&self.case));
        self.session.advance_to_working_step();
        self.workflow_error = None;
    }

    fn apply_chart_edit(&mut self, edit: ChartEdit) {
        match edit {
            ChartEdit::Set(tooth, Some(kind)) => self.case.set_unit(tooth, kind),
            ChartEdit::Set(tooth, None) => self.case.remove_unit(tooth),
            ChartEdit::Connect(a, b, on) => {
                self.case.set_connected(a, b, on);
            }
        }
        self.replan();
    }

    /// The box around the current tooth: its margin grown a little, and its crown if built.
    fn tooth_bounds(&self) -> Option<Aabb> {
        let tooth = self.tooth?;
        if let Some(margin) = self
            .case
            .design
            .teeth
            .get(&tooth)
            .and_then(|t| t.margin.as_ref())
        {
            let crown = self
                .anatomy
                .crown(&self.case, tooth)
                .and_then(|c| c.mesh.bounds());
            return tooth_view::frame_bounds(margin, crown);
        }
        let neighbours = self.pontic_neighbour_anchors(tooth);
        self.pontic
            .crown(&self.case, &self.objects, tooth, &neighbours)
            .and_then(|c| c.mesh.bounds())
    }

    /// Frames the current tooth at the user's request; keeps the view without a margin.
    fn fit_tooth(&mut self) {
        if let Some(b) = self.tooth_bounds() {
            self.auto_fit = false;
            self.viewport.user_fit(Some(&b));
        }
    }

    /// The F key: the tooth while a per-tooth step is active, else the whole scene.
    fn fit_key(&mut self) {
        let on_tooth = self
            .session
            .current()
            .is_some_and(|s| tooth_view::is_tooth_step(s.id));
        if on_tooth && self.tooth_bounds().is_some() {
            self.fit_tooth();
        } else {
            self.auto_fit = false;
            self.viewport.user_fit(self.bounds().as_ref());
        }
    }

    fn apply_step_action(&mut self, action: StepAction) {
        let walks_teeth = self
            .session
            .current()
            .filter(|s| {
                matches!(
                    s.id,
                    StepId::Margin
                        | StepId::InsertionAxis
                        | StepId::InnerSurface
                        | StepId::Anatomy
                        | StepId::PonticBase
                        | StepId::Occlusion
                )
            })
            .map(|s| s.teeth.clone());
        let (result, tooth) = match action {
            StepAction::Next | StepAction::Back => {
                self.auto_design = None;
                self.auto_design_queue.clear();
                let forward = action == StepAction::Next;
                if forward
                    && let Some(step) = self.session.current()
                    && let Some(why) = workflow_panel::guided_margin_blocker(
                        !self.expert_mode,
                        step.id,
                        &self.case,
                        self.tooth,
                    )
                {
                    self.workflow_error = Some(workflow_panel::localized_blocker(why));
                    return;
                }
                if let Some(t) = walks_teeth
                    .as_deref()
                    .and_then(|teeth| margin_step::neighbour_tooth(teeth, self.tooth, forward))
                {
                    (Ok(()), Some(t))
                } else if forward
                    && !self.expert_mode
                    && let Some(untraced) = next_untraced_margin_tooth(&self.case, &self.session)
                {
                    (Ok(()), Some(untraced))
                } else if forward {
                    match self.session.current() {
                        Some(step)
                            if let Some(why) = workflow_panel::blocker(
                                step.id,
                                self.has_jaw_scan(),
                                !self.case.units.is_empty(),
                            ) =>
                        {
                            self.workflow_error = Some(why.to_owned());
                            return;
                        }
                        _ => (self.session.complete_working(), None),
                    }
                } else {
                    let result = self.session.back_working();
                    let last = self.session.current().and_then(|s| s.teeth.last().copied());
                    (result, last)
                }
            }
            StepAction::Skip => {
                self.auto_design = None;
                self.auto_design_queue.clear();
                (self.session.skip_working(), None)
            }
            StepAction::GoTo(index) => {
                self.auto_design = None;
                self.auto_design_queue.clear();
                (self.session.go_to_working(index), None)
            }
            StepAction::Tooth(index, tooth) => {
                self.auto_design = None;
                self.auto_design_queue.clear();
                let result = if index == self.session.current_index() {
                    Ok(())
                } else {
                    self.session.go_to_working(index)
                };
                (result, Some(tooth))
            }
            StepAction::DetectAgain => {
                if let Some(tooth) = self.tooth {
                    let axis = self.margin_axis(Some(tooth));
                    self.margin.detect_again(tooth, axis);
                }
                return;
            }
            StepAction::NudgeMargin(delta) => {
                if let Some(tooth) = self.tooth {
                    let axis = self
                        .case
                        .design
                        .teeth
                        .get(&tooth)
                        .and_then(|t| t.insertion_axis)
                        .or_else(|| self.margin_axis(Some(tooth)));
                    self.margin.nudge(tooth, delta, axis, &self.objects);
                }
                return;
            }
            StepAction::DesignWithDefaults => {
                self.start_auto_design();
                return;
            }
            StepAction::CancelAutoDesign => {
                self.auto_design = None;
                self.auto_design_queue.clear();
                return;
            }
            StepAction::AutoOrient => {
                self.start_orient();
                return;
            }
            StepAction::ResetOrient => {
                self.orient.clear(&mut self.case.design, &mut self.history);
                return;
            }
            StepAction::BestAxis => {
                let occlusal = self.occlusal(self.tooth);
                self.axis.best(occlusal);
                return;
            }
            StepAction::AxisFromView => {
                if let Some(tooth) = self.tooth {
                    let dir = -self.viewport.camera.forward().as_dvec3();
                    let bridge = self.case.bridge_abutments(tooth);
                    self.axis.set_from_view(
                        &mut self.case.design,
                        &mut self.history,
                        tooth,
                        &bridge,
                        dir,
                    );
                }
                return;
            }
            StepAction::SetBridgeCommonAxis(on) => {
                let occlusal = self.occlusal(self.tooth);
                self.axis.set_bridge_common(on, occlusal);
                return;
            }
            StepAction::ApplyParameters(scope) => {
                self.inner.end_drag(&mut self.history);
                self.anatomy.end_drag(&mut self.history);
                self.pontic.end_drag(&mut self.history);
                self.contacts.end_drag(&mut self.history);
                let selected = self.selection.teeth();
                let selected = (scope == step_parameters::Scope::Selection).then_some(&selected);
                if let Some(first_changed) = step_parameters::apply(
                    &mut self.case,
                    &mut self.history,
                    &self.session,
                    self.tooth,
                    selected,
                ) {
                    self.enter_step(Some(first_changed));
                }
                return;
            }
            StepAction::SetInner(param, value, dragging) => {
                if let Some(tooth) = self.tooth {
                    self.inner.set_param(
                        &mut self.case.design,
                        &mut self.history,
                        &self.case.material,
                        tooth,
                        param,
                        value,
                        dragging,
                    );
                }
                return;
            }
            StepAction::EndInnerDrag => {
                self.inner.end_drag(&mut self.history);
                return;
            }
            StepAction::ResetInner => {
                if let Some(tooth) = self.tooth {
                    inner_step::reset_params(&mut self.case.design, &mut self.history, tooth);
                }
                return;
            }
            StepAction::ResetInnerParam(param) => {
                if let Some(tooth) = self.tooth {
                    inner_step::reset_param(&mut self.case.design, &mut self.history, tooth, param);
                }
                return;
            }
            StepAction::SetAnatomy(param, value, dragging) => {
                if let Some(tooth) = self.tooth {
                    self.anatomy.set_param(
                        &mut self.case.design,
                        &mut self.history,
                        tooth,
                        param,
                        value,
                        dragging,
                    );
                }
                return;
            }
            StepAction::EndAnatomyDrag => {
                self.anatomy.end_drag(&mut self.history);
                return;
            }
            StepAction::NudgeAnatomy(axis, delta) => {
                if let Some(tooth) = self.tooth {
                    anatomy_step::nudge(
                        &mut self.case.design,
                        &mut self.history,
                        tooth,
                        axis,
                        delta,
                    );
                }
                return;
            }
            StepAction::ResetAnatomy => {
                if let Some(tooth) = self.tooth {
                    anatomy_step::reset(&mut self.case.design, &mut self.history, tooth);
                }
                return;
            }
            StepAction::SetPonticBaseKind(kind) => {
                if let Some(tooth) = self.tooth {
                    pontic_step::set_kind(&mut self.case.design, &mut self.history, tooth, kind);
                }
                return;
            }
            StepAction::SetPonticClearance(value, dragging) => {
                if let Some(tooth) = self.tooth {
                    self.pontic.set_clearance(
                        &mut self.case.design,
                        &mut self.history,
                        tooth,
                        value,
                        dragging,
                    );
                }
                return;
            }
            StepAction::EndPonticDrag => {
                self.pontic.end_drag(&mut self.history);
                return;
            }
            StepAction::ResetPonticBase => {
                if let Some(tooth) = self.tooth {
                    pontic_step::reset(&mut self.case.design, &mut self.history, tooth);
                }
                return;
            }
            StepAction::SetContact(param, value, dragging) => {
                if let Some(tooth) = self.tooth {
                    self.contacts.set_param(
                        &mut self.case.design,
                        &mut self.history,
                        tooth,
                        param,
                        value,
                        dragging,
                    );
                }
                return;
            }
            StepAction::EndContactDrag => {
                self.contacts.end_drag(&mut self.history);
                return;
            }
            StepAction::MapReference(reference) => {
                self.contacts.reference = reference;
                return;
            }
            StepAction::AdaptContacts => {
                self.contacts.request_adapt();
                return;
            }
            StepAction::ToggleSection => {
                self.inner.toggle_section();
                return;
            }
            StepAction::SetSimplify(on) => {
                self.export.simplify = on;
                return;
            }
            StepAction::ExportStl => {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_title("Export crowns as STL")
                    .pick_folder()
                {
                    self.export.start(dir, &self.case.name, &self.export_plan());
                }
                return;
            }
            StepAction::OpenExportFolder => {
                if let Some(dir) = self.export.summary().map(|s| s.dir.clone())
                    && let Err(e) = export_step::open_folder(&dir)
                {
                    self.fail(e);
                }
                return;
            }
            StepAction::TraceByHand => {
                self.margin.trace_by_hand();
                return;
            }
            StepAction::MagneticTrace => {
                self.margin.magnetic_trace();
                return;
            }
            StepAction::SetMagnetic(on) => {
                self.margin.set_magnetic(on);
                return;
            }
            StepAction::FinishTrace => {
                self.margin.finish_trace();
                return;
            }
            StepAction::UndoPoint => {
                self.margin.undo_point();
                return;
            }
            StepAction::CancelTrace => {
                self.margin.cancel_trace();
                return;
            }
            StepAction::ClearMargin => {
                if let Some(tooth) = self.tooth {
                    self.margin
                        .clear(&mut self.case.design, &mut self.history, tooth);
                }
                return;
            }
        };
        self.workflow_error = result.err().map(|e| capitalize(&e.to_string()));
        self.enter_step(tooth);
    }

    /// Picks the tooth for the active step (`tooth` when it is one of the step's, else the
    /// first) and starts or leaves the margin tool to match.
    fn enter_step(&mut self, tooth: Option<Fdi>) {
        let step = self.session.current();
        self.tooth = step.and_then(|s| {
            tooth
                .filter(|t| s.teeth.contains(t))
                .or_else(|| s.teeth.first().copied())
        });
        self.frame_crown = step.is_some_and(|s| {
            matches!(
                s.id,
                StepId::Anatomy
                    | StepId::PonticBase
                    | StepId::Occlusion
                    | StepId::Connectors
                    | StepId::Finish
            )
        });
        if step.is_some_and(|s| s.id == StepId::Margin) && self.tooth.is_some() {
            if self.tools.active_name() != Some(MARGIN) {
                self.tools.activate(self.margin.tool());
            }
        } else if step.is_some_and(|s| s.id == StepId::Orient) {
            if self.tools.active_name() != Some(ORIENT) {
                self.tools.activate(self.orient.tool());
            }
        } else if step.is_some_and(|s| s.id == StepId::InsertionAxis) && self.tooth.is_some() {
            if self.tools.active_name() != Some(AXIS) {
                self.tools.activate(self.axis.tool());
            }
        } else if step.is_some_and(|s| s.id == StepId::InnerSurface) && self.tooth.is_some() {
            if self.tools.active_name() != Some(INNER) {
                self.tools.activate(self.inner.tool());
            }
        } else if step.is_some_and(|s| s.id == StepId::Anatomy) && self.tooth.is_some() {
            if self.tools.active_name() != Some(ANATOMY) {
                self.tools.activate(self.anatomy.tool());
            }
        } else if step.is_some_and(|s| s.id == StepId::PonticBase) && self.tooth.is_some() {
            if self.tools.active_name() != Some(PONTIC_BASE) {
                self.tools.activate(self.pontic.tool());
            }
        } else if step.is_some_and(|s| s.id == StepId::Occlusion) && self.tooth.is_some() {
            if self.tools.active_name() != Some(CONTACTS) {
                self.tools.activate(self.contacts.tool());
            }
        } else if matches!(
            self.tools.active_name(),
            Some(MARGIN | ORIENT | AXIS | INNER | ANATOMY | PONTIC_BASE | CONTACTS)
        ) {
            self.tools.deactivate();
        }
        let step_id = self.session.current().map(|s| s.id);
        self.step_view.sync(step_id, self.tooth, &mut self.objects);
        self.viewport.sync_step_entry(step_id, self.tooth);
    }

    /// The occlusal direction at `tooth` (the frame's own without one), once the jaw is
    /// oriented: the frame is of one jaw, so teeth of the other arch get its opposite.
    fn occlusal(&self, tooth: Option<Fdi>) -> Option<DVec3> {
        let frame = self.case.design.jaw_frame.as_ref()?;
        let teeth: Vec<Fdi> = self.case.units.iter().map(|u| u.tooth).collect();
        Some(orient_step::occlusal_for(frame, &teeth, tooth))
    }

    /// Direction out of the preparation of `tooth` when the jaw is oriented; without a jaw
    /// frame the margin step falls back to the scan's own occlusal direction (see
    /// `margin_step::proposal_axis`).
    fn margin_axis(&self, tooth: Option<Fdi>) -> Option<DVec3> {
        self.occlusal(tooth)
    }

    /// Moves the session to `target` (jumping directly in either direction when `target` is
    /// already Done or Skipped, or advancing with `complete()` when `target` is still Pending)
    /// and enters it on `tooth`.
    fn go_to_step(&mut self, target: StepId, tooth: Option<Fdi>) {
        navigate_session_to_step(&mut self.session, target);
        self.enter_step(tooth);
    }

    /// Starts one-click automatic design: in Guided mode runs over every tooth of the Margin step
    /// in order; in Expert mode runs on the active tooth.
    fn start_auto_design(&mut self) {
        let teeth = auto_design_teeth(&self.case, &self.session, self.tooth, !self.expert_mode);
        let mut queue: VecDeque<Fdi> = teeth.into_iter().collect();
        let Some(first) = queue.pop_front() else {
            return;
        };
        self.auto_design_queue = queue;
        self.begin_auto_design_tooth(first);
        self.tick_auto_design();
    }

    fn begin_auto_design_tooth(&mut self, tooth: Fdi) {
        let stored = self.case.design.teeth.get(&tooth);
        let has_axis = stored.is_some_and(|t| t.insertion_axis.is_some());
        let has_inner = self
            .inner
            .built(&self.case.design, &self.case.material, tooth)
            .is_some();
        let has_crown = self.anatomy.crown(&self.case, tooth).is_some();
        self.auto_design = Some(crate::auto_design::AutoDesign::start(
            tooth, has_axis, has_inner, has_crown,
        ));
    }

    /// Advances an active "Design with defaults" run one frame.
    fn tick_auto_design(&mut self) {
        let Some(mut run) = self.auto_design else {
            return;
        };
        let tooth = run.tooth;
        let current_step = self.session.current().map(|s| s.id);
        let has_anatomy_step = self
            .session
            .steps()
            .iter()
            .any(|s| s.id == StepId::Anatomy && s.teeth.contains(&tooth));
        let has_contacts_step = self
            .session
            .steps()
            .iter()
            .any(|s| s.id == StepId::Occlusion && s.teeth.contains(&tooth));
        let (busy, ready, failed) = match run.stage {
            crate::auto_design::Stage::Axis => {
                let card = self.axis.card(
                    &self.case.design,
                    tooth,
                    self.case.bridge_abutments(tooth).len(),
                    self.occlusal(Some(tooth)),
                );
                let has_axis = self
                    .case
                    .design
                    .teeth
                    .get(&tooth)
                    .is_some_and(|t| t.insertion_axis.is_some());
                (
                    self.axis.busy() || self.margin.busy(),
                    has_axis,
                    card.error.is_some(),
                )
            }
            crate::auto_design::Stage::Inner => {
                let card = self
                    .inner
                    .card(&self.case.design, &self.case.material, tooth);
                let has_inner = self
                    .inner
                    .built(&self.case.design, &self.case.material, tooth)
                    .is_some();
                (self.inner.busy(), has_inner, card.error.is_some())
            }
            crate::auto_design::Stage::Anatomy => {
                let inner = self
                    .inner
                    .card(&self.case.design, &self.case.material, tooth);
                let card = self.anatomy.card(
                    &self.case,
                    tooth,
                    inner.busy.is_some(),
                    inner.error.filter(|_| inner.has_margin && inner.has_axis),
                );
                let has_crown = self.anatomy.crown(&self.case, tooth).is_some();
                (
                    self.inner.busy() || self.anatomy.busy(),
                    has_crown,
                    card.error.is_some() || card.inner_failed,
                )
            }
            crate::auto_design::Stage::Contacts => {
                let inner = self
                    .inner
                    .card(&self.case.design, &self.case.material, tooth);
                let base = self.anatomy.crown(&self.case, tooth);
                let card = self.contacts.card(
                    &self.case,
                    &self.objects,
                    tooth,
                    base.as_ref(),
                    inner
                        .busy
                        .or(self.anatomy.busy().then_some("Building crown\u{2026}")),
                );
                let done = !card.outdated && (card.report.is_some() || card.note.is_some());
                (
                    self.inner.busy() || self.anatomy.busy() || self.contacts.busy(),
                    done,
                    card.error.is_some(),
                )
            }
        };
        let decision = run.poll(crate::auto_design::Snapshot {
            current_step,
            busy,
            ready,
            failed,
            has_anatomy_step,
            has_contacts_step,
        });
        match decision {
            crate::auto_design::Decision::Wait => {
                self.auto_design = Some(run);
            }
            crate::auto_design::Decision::GoTo(step) => {
                self.auto_design = Some(run);
                self.go_to_step(step, Some(tooth));
            }
            crate::auto_design::Decision::Finish => {
                if let Some(next_tooth) = self.auto_design_queue.pop_front() {
                    self.begin_auto_design_tooth(next_tooth);
                    self.tick_auto_design();
                } else {
                    self.auto_design = None;
                    handle_auto_design_finish(&mut self.session, !self.expert_mode);
                    let landing_tooth = self
                        .session
                        .current()
                        .and_then(|s| s.teeth.first().copied())
                        .or(Some(tooth));
                    self.enter_step(landing_tooth);
                }
            }
            crate::auto_design::Decision::Abort => {
                self.auto_design = None;
                self.auto_design_queue.clear();
            }
        }
    }

    /// `--step inner` or `--step anatomy`: once the Insertion axis step has set the tooth's axis,
    /// completes the steps up to the target and opens it on the same tooth.
    fn pending_inner_step(&mut self) {
        let Some(target) = self.pending_inner else {
            return;
        };
        if self.axis.busy() || self.margin.busy() {
            return;
        }
        let Some(tooth) = self.tooth else {
            self.pending_inner = None;
            return;
        };
        let has_axis = self
            .case
            .design
            .teeth
            .get(&tooth)
            .is_some_and(|t| t.insertion_axis.is_some());
        let has_margin = self
            .case
            .design
            .teeth
            .get(&tooth)
            .is_some_and(|t| t.margin.is_some());
        if !has_axis
            && has_margin
            && self
                .axis
                .card(&self.case.design, tooth, 0, None)
                .error
                .is_none()
        {
            return; // The axis search has not started yet.
        }
        self.collect_step_errors();
        self.pending_inner = None;
        while self.session.current().is_some_and(|s| s.id != target) {
            if self.session.complete().is_err() {
                break;
            }
        }
        self.enter_step(Some(tooth));
    }

    /// Every unit of the case with its current crown.
    fn export_plan(&self) -> Vec<PlanItem> {
        export_step::plan(&self.case.units, |tooth| {
            resolve_unit_crown(
                &self.case,
                &self.objects,
                &self.anatomy,
                &self.pontic,
                &self.contacts,
                tooth,
            )
        })
    }

    /// `--step export`: once the Anatomy step has built (or failed to build) the crown, moves
    /// on to Finish & export.
    fn pending_finish_step(&mut self) {
        let Some(target) = self.pending_finish else {
            return;
        };
        if self.pending_inner.is_some() || self.inner.busy() || self.anatomy.busy() {
            return;
        }
        self.collect_step_errors();
        self.pending_finish = None;
        let tooth = self.tooth;
        while self.session.current().is_some_and(|s| s.id != target) {
            if self.session.complete().is_err() {
                break;
            }
        }
        self.enter_step(tooth);
    }

    /// `--export DIR`: once the startup steps are done, writes every built crown.
    fn pending_export_run(&mut self) {
        let waiting = self.objects.iter().any(|o| o.loaded().is_none())
            || self.pending_step.is_some()
            || !self.pending_margin.is_empty()
            || self.pending_inner.is_some()
            || self.pending_finish.is_some()
            || self.margin.busy()
            || self.axis.busy()
            || self.inner.busy()
            || self.anatomy.busy()
            || self.pontic.busy()
            || self.contacts.busy()
            || self.connectors.busy();
        if waiting {
            return;
        }
        if let Some(dir) = self.pending_export.take() {
            if let Err(e) = std::fs::create_dir_all(&dir) {
                self.fail(format!("--export: cannot create {}: {e}", dir.display()));
                return;
            }
            let plan = self.export_plan();
            self.export.start(dir, &self.case.name, &plan);
        }
    }

    /// Opens `--step` for `--tooth` and proposes the `--margin` seeds, once the scans are in.
    fn start_design(&mut self) {
        if let Some(mut target) = self.pending_step.take() {
            // Occlusion and Finish & export need the crowns: open the Anatomy step first and
            // move on once the crown is built.
            if matches!(target, StepId::Finish | StepId::Occlusion)
                && self.session.steps().iter().any(|s| s.id == StepId::Anatomy)
                && self.session.steps().iter().any(|s| s.id == target)
            {
                self.pending_finish = Some(target);
                target = StepId::Anatomy;
            }
            // The inner surface (and the crown on it) needs the tooth's axis: open the Insertion
            // axis step first, which finds the best axis, and move on once it is set.
            if matches!(target, StepId::InnerSurface | StepId::Anatomy)
                && self.session.steps().iter().any(|s| s.id == target)
                && self
                    .session
                    .steps()
                    .iter()
                    .any(|s| s.id == StepId::InsertionAxis)
            {
                self.pending_inner = Some(target);
                target = StepId::InsertionAxis;
            }
            if self.session.steps().iter().any(|s| s.id == target) {
                while self.session.current().is_some_and(|s| s.id != target) {
                    if self.session.complete().is_err() {
                        break;
                    }
                }
                let tooth = self.pending_tooth.take();
                self.enter_step(tooth);
            } else {
                self.fail(format!("--step: the case has no {} step", target.title()));
            }
        }
        if std::mem::take(&mut self.pending_orient) {
            self.start_orient();
        }
        for (tooth, seed) in std::mem::take(&mut self.pending_margin) {
            match margin_step::nearest_scan(&self.objects, seed) {
                Some((scan, point)) => {
                    let axis = self.margin_axis(Some(tooth));
                    self.margin.propose(tooth, scan, point, axis);
                }
                None => self.fail("--margin: no scan to put the seed on".to_owned()),
            }
        }
        for (tooth, points) in std::mem::take(&mut self.pending_margin_points) {
            let snapped: Vec<_> = points
                .iter()
                .filter_map(|&p| margin_step::nearest_scan(&self.objects, p))
                .collect();
            match snapped.first() {
                Some(&(scan, _)) if snapped.len() == points.len() => {
                    let points = snapped.iter().map(|&(_, p)| p).collect();
                    self.margin.trace_points(tooth, scan, points);
                }
                _ => self.fail("--margin-points: no scan to put the points on".to_owned()),
            }
        }
    }

    /// Clears the scene and makes `case` the open case.
    fn reset(&mut self, case: Case) {
        self.selection = Selection::default();
        self.objects.clear();
        self.step_view.reset();
        self.viewport.reset_step_camera();
        self.viewport.clear_hover();
        self.tools.deactivate();
        self.hovered_row = None;
        self.auto_fit = true;
        self.session = Session::for_case(&case);
        self.session.advance_to_working_step();
        self.workflow_error = None;
        self.history.clear();
        self.margin.reset();
        self.orient.reset();
        self.axis.reset();
        self.inner.reset();
        self.anatomy.reset();
        self.pontic.reset();
        self.contacts.reset();
        self.color_maps.reset();
        self.map_hover = None;
        self.connectors.reset();
        self.export.reset();
        self.tooth = None;
        self.auto_design = None;
        self.auto_design_queue.clear();
        self.case_setup = case.units.is_empty();
        self.case = case;
    }

    fn undo(&mut self) {
        // While a margin is traced by hand, Undo takes back its last point.
        let tracing = self
            .session
            .current()
            .is_some_and(|s| s.id == StepId::Margin);
        if tracing && self.margin.undo_point() {
            return;
        }
        self.history.undo(&mut self.case.design);
    }

    fn redo(&mut self) {
        self.history.redo(&mut self.case.design);
    }

    fn new_case(&mut self) {
        self.reset(Case::new(UNTITLED));
        self.doc = Document::untitled(&self.case);
        self.refresh_recent_entries();
    }

    fn request_new(&mut self) {
        if self.is_dirty() {
            self.confirm_discard = Some(Discard::New);
        } else {
            self.new_case();
        }
    }

    fn request_open(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Open case")
            .add_filter("DentCraft case", &[document::EXTENSION])
            .pick_file()
        else {
            return;
        };
        self.request_open_path(path);
    }

    /// Opens `path`, asking to confirm first when the current case has unsaved changes.
    fn request_open_path(&mut self, path: PathBuf) {
        if self.is_dirty() {
            self.confirm_discard = Some(Discard::Open(path));
        } else {
            self.open_case(path);
        }
    }

    fn refresh_recent_entries(&mut self) {
        self.recent_entries = self.recent_cases.entries();
    }

    fn record_recent_case(&mut self, path: &std::path::Path) {
        if self.screenshot.is_none() {
            self.recent_cases.record(path);
            self.refresh_recent_entries();
        }
    }

    /// Opens a case file and re-imports its scans with their saved roles.
    fn open_case(&mut self, path: PathBuf) {
        match document::load(&path) {
            Ok(case) => {
                self.record_recent_case(&path);
                self.show_case(case);
                self.doc = Document::at(path, &self.case);
            }
            Err(err) => {
                self.refresh_recent_entries();
                self.fail(err.to_string());
            }
        }
    }

    /// Makes `case` the open case and re-imports its scans with their saved roles.
    fn show_case(&mut self, case: Case) {
        let scans = case
            .scans
            .iter()
            .map(|s| (s.file.clone(), s.role))
            .collect();
        self.reset(case);
        self.add_scans(scans);
    }

    /// Opens the recovery file left by another instance as an unsaved case; it becomes this
    /// instance's own recovery file.
    fn restore_recovery(&mut self) -> Result<(), String> {
        let (Some(path), Some(autosave)) = (self.restore_file.clone(), &mut self.autosave) else {
            return Ok(());
        };
        let case = autosave.restore(&path)?;
        self.show_case(case);
        self.doc = Document::recovered(&self.case);
        Ok(())
    }

    /// The start-up prompt to restore the unsaved case a crash left behind.
    fn recovery_modal(&mut self, ctx: &egui::Context) {
        let Some(question) = &self.recovery_prompt else {
            return;
        };
        let p = self.palette();
        let refused = self.recovery_refused.as_deref();
        let mut restore = None;
        let mut acknowledged = false;
        egui::Modal::new(egui::Id::unique("restore_unsaved_case"))
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new("DentCraft closed unexpectedly.")
                        .heading()
                        .color(p.text),
                );
                ui.label(RichText::new(refused.unwrap_or(question)).color(p.text_dim));
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if refused.is_some() {
                        acknowledged = small_button(ui, "OK", true, true).clicked();
                        return;
                    }
                    if small_button(ui, "Restore", true, true).clicked() {
                        restore = Some(true);
                    }
                    if small_button(ui, "Discard", true, false).clicked() {
                        restore = Some(false);
                    }
                });
            });
        if acknowledged {
            self.recovery_refused = None;
            self.recovery_prompt = None;
            return;
        }
        // Escape or a click outside keeps the question: the file is only touched by a choice.
        let done = match restore {
            Some(true) => self.restore_recovery(),
            Some(false) => self
                .restore_file
                .as_deref()
                .map_or(Ok(()), recovery::discard),
            None => return,
        };
        match done {
            Ok(()) => self.recovery_prompt = None,
            Err(err) => self.recovery_refused = Some(err),
        }
    }

    /// Keeps unsaved work in the recovery file; held back while a prompt still guards the
    /// previous session's file, or while the user is asked about closing.
    fn autosave(&mut self, ctx: &egui::Context) {
        if self.recovery_prompt.is_some() || self.closing.is_some() {
            return;
        }
        let dirty = self.is_dirty();
        let Some(autosave) = &mut self.autosave else {
            return;
        };
        if let Some(wait) = autosave.tick(&self.case, dirty, Instant::now(), crash::worker_panics())
        {
            ctx.request_repaint_after(wait);
        }
        // DENTCRAFT_TEST_PANIC=main: a panic on the UI thread at the first frame with unsaved
        // changes, once the tick has kept them, to check the crash log and the recovery write.
        if dirty && crash::take_test_panic_main() {
            panic!("DENTCRAFT_TEST_PANIC: test panic on the UI thread");
        }
    }

    /// Saves the case: to its file, or where the user picks when it has none yet. Returns
    /// whether the case was written.
    fn save_case(&mut self) -> bool {
        let path = match self.doc.path() {
            Some(path) => path.to_path_buf(),
            None => {
                let Some(path) = rfd::FileDialog::new()
                    .set_title("Save case")
                    .add_filter("DentCraft case", &[document::EXTENSION])
                    .set_file_name(document::suggested_file_name(&self.case))
                    .save_file()
                else {
                    return false;
                };
                document::with_case_extension(path)
            }
        };
        match document::save(&self.case, &path) {
            Ok(()) => {
                self.record_recent_case(&path);
                self.doc.mark_saved(path, &self.case);
                true
            }
            Err(err) => {
                self.fail(err.to_string());
                false
            }
        }
    }

    /// Picks a folder (defaulting beside the last export or open case) and writes `report.json`
    /// and `report.html`.
    fn save_design_report(&mut self) {
        let mut dialog = rfd::FileDialog::new().set_title("Save design report");
        if let Some(dir) = self
            .export
            .summary()
            .map(|s| s.dir.as_path())
            .or_else(|| self.doc.path().and_then(|p| p.parent()))
            .filter(|d| !d.as_os_str().is_empty())
        {
            dialog = dialog.set_directory(dir);
        }
        let Some(dir) = dialog.pick_folder() else {
            return;
        };
        self.write_design_report(&dir);
    }

    /// Writes `report.json` and `report.html` for the open case into `dir`.
    fn write_design_report(&mut self, dir: &std::path::Path) {
        let report = report::build_app_report(
            &AppReportInput {
                case: &self.case,
                doc_path: self.doc.path(),
                objects: &self.objects,
                anatomy: &self.anatomy,
                pontic: &self.pontic,
                contacts: &self.contacts,
                export: &self.export,
            },
            dir,
        );
        match report.write_to_dir(dir) {
            Ok((json_path, html_path)) => {
                eprintln!(
                    "dentcraft: design report written to {} and {}",
                    json_path.display(),
                    html_path.display()
                );
            }
            Err(err) => self.fail(format!("Could not write design report: {err}")),
        }
    }

    fn confirm_discard_modal(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.confirm_discard else {
            return;
        };
        let p = self.palette();
        let action = match pending {
            Discard::New => "starting a new case",
            Discard::Open(_) => "opening another case",
        };
        let name = document::display_name(&self.case).to_owned();
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::unique("discard_changes"))
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new("Discard unsaved changes?")
                        .heading()
                        .color(p.text),
                );
                ui.label(
                    RichText::new(format!(
                        "\u{201c}{name}\u{201d} has changes that are not saved. \
                         They will be lost by {action}."
                    ))
                    .color(p.text_dim),
                );
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_button(ui, "Discard changes", true, true).clicked() {
                        choice = Some(true);
                    }
                    if small_button(ui, "Keep editing", true, false).clicked() {
                        choice = Some(false);
                    }
                });
            });
        if choice.is_none() && modal.should_close() {
            choice = Some(false);
        }
        match choice {
            Some(true) => match self.confirm_discard.take() {
                Some(Discard::New) => self.new_case(),
                Some(Discard::Open(path)) => self.open_case(path),
                None => {}
            },
            Some(false) => self.confirm_discard = None,
            None => {}
        }
    }

    /// A close of the window: one with unsaved changes is asked about first (never a close the
    /// user or automation has already decided on, and never in a screenshot run); any other
    /// goes through, and `on_exit` cleans up after it.
    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let asks = asks_before_close(self.is_dirty(), self.screenshot.is_some());
        self.on_close_event(ctx, CloseEvent::Requested { asks });
    }

    /// Moves the close along by `event` (see [`close_step`]).
    fn on_close_event(&mut self, ctx: &egui::Context, event: CloseEvent) {
        let (closing, action) = close_step(self.closing, event);
        self.closing = closing;
        match action {
            CloseAction::Nothing => {}
            CloseAction::CancelClose => ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose),
            CloseAction::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    /// "Save changes to … before closing?": Save / Don't save / Cancel, in the style of the
    /// New/Open confirm. Saving keeps the app open when the save fails or is cancelled; Don't
    /// save closes (the clean exit drops the recovery file with the changes); Cancel keeps the
    /// app open.
    fn confirm_close_modal(&mut self, ctx: &egui::Context) {
        if self.closing != Some(Closing::Asking) {
            return;
        }
        let p = self.palette();
        let name = document::display_name(&self.case).to_owned();
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::unique("close_unsaved_case"))
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new(format!(
                        "Save changes to \u{201c}{name}\u{201d} before closing?"
                    ))
                    .heading()
                    .color(p.text),
                );
                ui.label(
                    RichText::new(
                        "The case has changes that are not saved. They will be lost if you \
                         close without saving.",
                    )
                    .color(p.text_dim),
                );
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_button(ui, "Save", true, true).clicked() {
                        choice = Some(CloseChoice::Save);
                    }
                    if small_button(ui, "Don't save", true, false).clicked() {
                        choice = Some(CloseChoice::DontSave);
                    }
                    if small_button(ui, "Cancel", true, false).clicked() {
                        choice = Some(CloseChoice::Cancel);
                    }
                });
            });
        if choice.is_none() && modal.should_close() {
            choice = Some(CloseChoice::Cancel);
        }
        let event = match choice {
            Some(CloseChoice::Save) => CloseEvent::Saved(self.save_case()),
            Some(CloseChoice::DontSave) => CloseEvent::DontSave,
            Some(CloseChoice::Cancel) => CloseEvent::Cancel,
            None => return,
        };
        self.on_close_event(ctx, event);
    }

    /// Closes the window without another question; the clean exit then drops the recovery file.
    fn close(&mut self, ctx: &egui::Context) {
        self.on_close_event(ctx, CloseEvent::DontSave);
    }

    /// `--exit-after SECONDS`: closes the app cleanly once the time is up, without asking.
    fn exit_after(&mut self, ctx: &egui::Context) {
        let Some(deadline) = self.exit_after else {
            return;
        };
        let now = Instant::now();
        if now >= deadline {
            self.exit_after = None;
            self.close(ctx);
        } else {
            ctx.request_repaint_after(deadline - now);
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = document::window_title(&self.case, self.is_dirty());
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        self.import(dropped);

        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let keys = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
        ];
        // Ctrl+Shift+Z first: Ctrl+Z also matches while Shift is held.
        let (undo, redo) = ctx.input_mut(|i| {
            let redo = i.consume_shortcut(&KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::Z,
            )) || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Y));
            let undo = i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z));
            (undo, redo)
        });
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }
        let (preset, fit) = ctx.input(|i| {
            let preset = keys
                .iter()
                .position(|k| i.key_pressed(*k))
                .map(|n| ViewPreset::ALL[n]);
            (preset, i.key_pressed(Key::F))
        });
        if let Some(preset) = preset {
            self.auto_fit = false;
            self.viewport.user_go_to(preset, self.bounds().as_ref());
        }
        if fit {
            self.fit_key();
        }
        let (escape, delete, enter) = ctx.input(|i| {
            (
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::Delete),
                i.key_pressed(Key::Enter),
            )
        });
        if enter {
            self.tools.confirm();
        }
        if escape {
            self.tools.escape();
        }
        if delete {
            self.tools.delete();
        }
        if self
            .session
            .current()
            .is_some_and(|s| s.id == StepId::Margin)
        {
            let (up, down) = ctx.input(|i| {
                (
                    i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals),
                    i.key_pressed(Key::Minus),
                )
            });
            if up {
                self.apply_step_action(StepAction::NudgeMargin(margin_step::MARGIN_NUDGE_MM));
            } else if down {
                self.apply_step_action(StepAction::NudgeMargin(-margin_step::MARGIN_NUDGE_MM));
            }
        }
    }

    /// Row 1: logo, app name, undo and redo, case name, view preset and theme toggle.
    fn app_bar(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        ui.horizontal_centered(|ui| {
            ui.add(
                egui::Image::new(egui::load::SizedTexture::new(
                    self.logo_small.id(),
                    [20.0, 20.0],
                ))
                .corner_radius(CornerRadius::same(4)),
            );
            ui.label(RichText::new("DentCraft").size(13.0).strong().color(p.text));
            ui.add_space(6.0);
            self.file_menu(ui);
            ui.add_space(4.0);
            // Quick-access buttons next to the app name, as in SolidCraft.
            let undo = self
                .history
                .undo_label()
                .map(|l| format!("Undo {l}  (Ctrl+Z)"));
            if history_button(ui, Icon::Undo, undo, "Nothing to undo").clicked() {
                self.undo();
            }
            let redo = self
                .history
                .redo_label()
                .map(|l| format!("Redo {l}  (Ctrl+Y)"));
            if history_button(ui, Icon::Redo, redo, "Nothing to redo").clicked() {
                self.redo();
            }
            ui.add_space(4.0);
            ui.add(egui::Separator::default().vertical().spacing(8.0));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(RichText::new(document::display_name(&self.case)).color(p.text))
                    .truncate(),
            )
            .on_hover_text(match self.doc.path() {
                Some(path) => path.display().to_string(),
                None => "Not saved yet".to_owned(),
            });
            if self.is_dirty() {
                let (dot, _) = ui.allocate_exact_size(vec2(8.0, 16.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, p.accent);
                ui.label(RichText::new("Unsaved").size(SIZE_SMALL).color(p.text_dim));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let icon = match self.theme {
                    ThemeKind::Dark => Icon::Sun,
                    ThemeKind::Light => Icon::Moon,
                };
                if icon_button(ui, icon, 24.0)
                    .on_hover_text("Switch between dark and light theme")
                    .clicked()
                {
                    self.theme = self.theme.toggled();
                    ui.ctx().set_theme(self.theme.egui_theme());
                }
                ui.add_space(4.0);
                self.help_menu(ui);
                ui.add_space(4.0);
                self.language_picker(ui);
                ui.add_space(6.0);
                let mut chosen = None;
                let current = self.viewport.preset.map_or("Custom", |v| v.label());
                egui::ComboBox::from_id_salt("view_preset")
                    .selected_text(current)
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for (n, preset) in ViewPreset::ALL.into_iter().enumerate() {
                            let on = self.viewport.preset == Some(preset);
                            if ui
                                .selectable_label(on, preset.label())
                                .on_hover_text(format!("{} view  ({})", preset.label(), n + 1))
                                .clicked()
                            {
                                chosen = Some(preset);
                            }
                        }
                    })
                    .response
                    .on_hover_text("Camera view");
                ui.label(RichText::new("View").size(SIZE_SMALL).color(p.text_dim));
                if let Some(preset) = chosen {
                    self.run(Command::View(preset));
                }
            });
        });
    }

    /// The toolbar and the view cluster floating over the viewport `rect`.
    fn toolbar(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let has_jaw_scan = self.has_jaw_scan();
        let maps_available = self.can_show_color_maps();
        let command = ToolbarView {
            workspace_menu: &mut self.workspace_menu,
            session: &self.session,
            has_jaw_scan,
            has_units: !self.case.units.is_empty(),
            save_path: self.doc.path().map(|p| p.display().to_string()),
            preset: self.viewport.preset,
            upper_visible: objects::role_visible(&self.objects, ScanRole::Upper),
            lower_visible: objects::role_visible(&self.objects, ScanRole::Lower),
            active_tool: self.tools.active_name(),
            expert: self.expert_mode,
            active_map: self.color_maps.active(),
            maps_available,
        }
        .show(ui, rect);
        if let Some(command) = command {
            self.run(command);
        }
        let bottom = crate::viewport::gizmo_rect(rect).top();
        let parts: Vec<(PartKind, Fdi)> = self.parts.iter().map(|p| (p.kind, p.tooth)).collect();
        let design = objects_panel::Design {
            objects: &mut self.design_objects,
            parts: &parts,
        };
        let panel = objects_panel::show(ui, rect, bottom, &mut self.objects, design);
        for id in panel.changed_scans {
            self.step_view.record_user_scan_change(id);
        }
    }

    /// Every designed part of every unit: its margin, inner surface and crown once there.
    fn design_parts(&mut self) -> Vec<DesignPart> {
        let mut parts = Vec::new();
        for unit in &self.case.units {
            let tooth = unit.tooth;
            if let Some(m) = self
                .case
                .design
                .teeth
                .get(&tooth)
                .and_then(|d| d.margin.as_ref())
            {
                parts.push(DesignPart {
                    kind: PartKind::Margin,
                    tooth,
                    geometry: PartGeometry::Line(m.clone()),
                });
            }
            if let Some(s) = self
                .inner
                .built(&self.case.design, &self.case.material, tooth)
            {
                parts.push(DesignPart {
                    kind: PartKind::Inner,
                    tooth,
                    geometry: PartGeometry::Mesh(self.design_objects.inner_mesh(tooth, &s)),
                });
            }
            let crown = self
                .anatomy
                .crown(&self.case, tooth)
                .map(|base| {
                    self.contacts
                        .adapted(&self.case, &self.objects, tooth, &base)
                        .unwrap_or(base)
                })
                .or_else(|| {
                    let neighbours = self.pontic_neighbour_anchors(tooth);
                    self.pontic
                        .crown(&self.case, &self.objects, tooth, &neighbours)
                });
            if let Some(c) = crown {
                parts.push(DesignPart {
                    kind: PartKind::Crown,
                    tooth,
                    geometry: PartGeometry::Mesh(self.design_objects.crown_mesh(tooth, &c)),
                });
            }
        }
        self.design_objects.prune(&parts);
        parts
    }

    /// The parts the active tool draws itself, for its tooth.
    fn tool_parts(&self) -> Vec<(PartKind, Fdi)> {
        let Some(tooth) = self.tooth else {
            return Vec::new();
        };
        let kinds: &[PartKind] = match self.tools.active_name() {
            Some(MARGIN) => &[PartKind::Margin],
            Some(INNER) => &[PartKind::Inner],
            // The Anatomy and Occlusion steps hide the tooth's inner surface.
            Some(ANATOMY) | Some(CONTACTS) => &[PartKind::Inner, PartKind::Crown],
            Some(PONTIC_BASE) => &[PartKind::Crown],
            _ => &[],
        };
        kinds.iter().map(|&k| (k, tooth)).collect()
    }

    /// Carries out a toolbar, view cluster or app bar command with the app's existing actions.
    fn run(&mut self, command: Command) {
        match command {
            Command::ClearSelection => self.selection = Selection::default(),
            Command::FitSelection => {
                let bounds =
                    objects::union_bounds(self.selection.items.iter().filter_map(|item| {
                        selection::bounds(*item, &self.objects, &self.parts, &self.design_objects)
                    }));
                self.auto_fit = false;
                self.viewport.user_fit(bounds.as_ref());
            }
            Command::HideSelection => {
                let owned = self.tool_parts();
                for item in &self.selection.items {
                    match *item {
                        SelectedObject::Scan(id) => {
                            if let Some(object) = self.objects.iter_mut().find(|o| o.id.0 == id) {
                                object.visible = false;
                                self.step_view.record_user_scan_change(object.id);
                            }
                        }
                        SelectedObject::Part(kind, tooth) => {
                            self.design_objects.set_shown(kind, tooth, &[], false);
                            if owned.contains(&(kind, tooth)) {
                                self.tools.deactivate();
                            }
                        }
                    }
                }
                self.selection = Selection::default();
            }
            Command::New => self.request_new(),
            Command::Open => self.request_open(),
            Command::Save => {
                self.save_case();
            }
            Command::SaveDesignReport => self.save_design_report(),
            Command::Import => self.pick_files(),
            Command::CaseSetup => {
                self.case_setup = true;
                self.refresh_recent_entries();
            }
            Command::ToggleExpert => {
                self.expert_mode = !self.expert_mode;
                self.saved_mode = self.design_mode();
                if !self.expert_mode {
                    self.selection = Selection::default();
                }
            }
            Command::Step(action) => self.apply_step_action(action),
            Command::View(preset) => {
                self.auto_fit = false;
                self.viewport.user_go_to(preset, self.bounds().as_ref());
            }
            Command::Fit => {
                self.auto_fit = false;
                self.viewport.user_fit(self.bounds().as_ref());
            }
            Command::FitTooth => self.fit_tooth(),
            Command::ShowRole(role, visible) => {
                objects::set_role_visible(&mut self.objects, role, visible);
                self.step_view.record_user_role_change(&self.objects, role);
            }
            Command::Orient => {
                if self.tools.active_name() == Some(ORIENT) {
                    self.tools.deactivate();
                } else if let Some(index) = self
                    .session
                    .steps()
                    .iter()
                    .position(|s| s.id == StepId::Orient)
                {
                    self.apply_step_action(StepAction::GoTo(index));
                }
            }
            Command::Margin => {
                if self.tools.active_name() == Some(MARGIN) {
                    self.tools.deactivate();
                } else {
                    match self
                        .session
                        .steps()
                        .iter()
                        .position(|s| s.id == StepId::Margin)
                    {
                        Some(index) => self.apply_step_action(StepAction::Tooth(
                            index,
                            self.tooth.unwrap_or(self.session.steps()[index].teeth[0]),
                        )),
                        None => self.workflow_error = None,
                    }
                }
            }
            Command::Axis => {
                if self.tools.active_name() == Some(AXIS) {
                    self.tools.deactivate();
                } else if let Some(index) = self
                    .session
                    .steps()
                    .iter()
                    .position(|s| s.id == StepId::InsertionAxis)
                {
                    let teeth = &self.session.steps()[index].teeth;
                    let tooth = self.tooth.filter(|t| teeth.contains(t)).unwrap_or(teeth[0]);
                    self.apply_step_action(StepAction::Tooth(index, tooth));
                }
            }
            Command::Inner => {
                if self.tools.active_name() == Some(INNER) {
                    self.tools.deactivate();
                } else if let Some(index) = self
                    .session
                    .steps()
                    .iter()
                    .position(|s| s.id == StepId::InnerSurface)
                {
                    let teeth = &self.session.steps()[index].teeth;
                    let tooth = self.tooth.filter(|t| teeth.contains(t)).unwrap_or(teeth[0]);
                    self.apply_step_action(StepAction::Tooth(index, tooth));
                }
            }
            Command::Anatomy => {
                if self.tools.active_name() == Some(ANATOMY) {
                    self.tools.deactivate();
                } else if let Some(index) = self
                    .session
                    .steps()
                    .iter()
                    .position(|s| s.id == StepId::Anatomy)
                {
                    let teeth = &self.session.steps()[index].teeth;
                    let tooth = self.tooth.filter(|t| teeth.contains(t)).unwrap_or(teeth[0]);
                    self.apply_step_action(StepAction::Tooth(index, tooth));
                }
            }
            Command::PonticBase => {
                if self.tools.active_name() == Some(PONTIC_BASE) {
                    self.tools.deactivate();
                } else if let Some(index) = self
                    .session
                    .steps()
                    .iter()
                    .position(|s| s.id == StepId::PonticBase)
                {
                    let teeth = &self.session.steps()[index].teeth;
                    let tooth = self.tooth.filter(|t| teeth.contains(t)).unwrap_or(teeth[0]);
                    self.apply_step_action(StepAction::Tooth(index, tooth));
                }
            }
            Command::Contacts => {
                if self.tools.active_name() == Some(CONTACTS) {
                    self.tools.deactivate();
                } else if let Some(index) = self
                    .session
                    .steps()
                    .iter()
                    .position(|s| s.id == StepId::Occlusion)
                {
                    let teeth = &self.session.steps()[index].teeth;
                    let tooth = self.tooth.filter(|t| teeth.contains(t)).unwrap_or(teeth[0]);
                    self.apply_step_action(StepAction::Tooth(index, tooth));
                }
            }
            Command::Export => {
                if let Some(index) = self
                    .session
                    .steps()
                    .iter()
                    .position(|s| s.id == StepId::Finish)
                {
                    self.apply_step_action(StepAction::GoTo(index));
                }
            }
            Command::Measure => {
                if self.tools.active_name() == Some(MEASURE) {
                    self.tools.deactivate();
                } else {
                    self.tools.activate(Box::<Measure>::default());
                }
            }
            Command::ToggleColorMap(kind) => self.color_maps.toggle(kind),
            Command::ClearColorMap => self.color_maps.set_active(None),
        }
    }

    fn has_any_crown(&self) -> bool {
        self.case
            .units
            .iter()
            .any(|u| self.anatomy.crown(&self.case, u.tooth).is_some())
    }

    fn can_show_color_maps(&self) -> bool {
        color_maps::can_toggle(&self.session, self.has_any_crown())
    }

    fn update_color_maps(&mut self, allowed: bool) {
        let min_wall_mm = self.case.material.min_wall_thickness;
        let min_occlusal_mm = self.case.material.min_occlusal_thickness;
        let inputs: Vec<ToothInput> = if allowed && self.color_maps.active().is_some() {
            self.case
                .units
                .iter()
                .filter_map(|unit| {
                    let tooth = unit.tooth;
                    let (base, mesial) = self.anatomy.placed(&self.case, tooth)?;
                    let crown = self
                        .contacts
                        .adapted(&self.case, &self.objects, tooth, &base)
                        .unwrap_or(base);
                    let inner = self
                        .inner
                        .built(&self.case.design, &self.case.material, tooth);
                    let prep_region = self
                        .inner
                        .built_prep(&self.case.design, tooth)
                        .map(|p| p.region.clone())
                        .unwrap_or_default();
                    let tooth_design = self.case.design.teeth.get(&tooth);
                    let margin = tooth_design
                        .and_then(|t| t.margin.clone())
                        .unwrap_or_default();
                    let axis = tooth_design
                        .and_then(|t| t.insertion_axis)
                        .unwrap_or(DVec3::ZERO);
                    let jaw = margin_step::arch_scan(&self.objects, tooth);
                    let antagonist =
                        contacts_step::antagonist_scan(&self.objects, tooth).map(|o| o.id);
                    Some(ToothInput {
                        tooth,
                        crown,
                        inner,
                        prep_region,
                        mesial,
                        margin,
                        axis,
                        jaw,
                        antagonist,
                        min_wall_mm,
                        min_occlusal_mm,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        self.color_maps.update(allowed, inputs, &self.objects);
    }

    /// Compact File menu in the app bar: case file actions and Save design report.
    fn file_menu(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let response = ui
            .add(
                egui::Button::new(
                    RichText::new(tr!("file-menu"))
                        .size(SIZE_SMALL)
                        .color(p.text),
                )
                .frame(false),
            )
            .on_hover_text(tr!("file-menu-tip"));
        let mut chosen = None;
        egui::Popup::menu(&response)
            .align(egui::RectAlign::BOTTOM_START)
            .gap(4.0)
            .show(|ui| {
                ui.set_min_width(184.0);
                if ui.button(tr!("file-new")).clicked() {
                    chosen = Some(Command::New);
                    ui.close();
                }
                if ui.button(tr!("file-open")).clicked() {
                    chosen = Some(Command::Open);
                    ui.close();
                }
                if ui.button(tr!("file-save")).clicked() {
                    chosen = Some(Command::Save);
                    ui.close();
                }
                if ui.button(tr!("file-import")).clicked() {
                    chosen = Some(Command::Import);
                    ui.close();
                }
                ui.separator();
                if ui.button(tr!("file-save-report")).clicked() {
                    chosen = Some(Command::SaveDesignReport);
                    ui.close();
                }
            });
        if let Some(command) = chosen {
            self.run(command);
        }
    }

    /// Compact Help menu in the app bar: About DentCraft and Check for updates.
    fn help_menu(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let response = ui
            .add(
                egui::Button::new(
                    RichText::new(tr!("help-menu"))
                        .size(SIZE_SMALL)
                        .color(p.text),
                )
                .frame(false),
            )
            .on_hover_text(tr!("help-menu-tip"));
        egui::Popup::menu(&response)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(4.0)
            .show(|ui| {
                ui.set_min_width(172.0);
                if ui.button(tr!("help-about")).clicked() {
                    self.about_open = true;
                    ui.close();
                }
                if ui.button(tr!("help-check-updates")).clicked() {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab(brand::RELEASES_URL));
                    ui.close();
                }
            });
    }

    /// Compact interface-language selector of the app bar: the two-letter code, with each
    /// language listed under its own name.
    fn language_picker(&mut self, ui: &mut egui::Ui) {
        let mut chosen = None;
        egui::ComboBox::from_id_salt("language")
            .selected_text(self.language.short())
            .width(44.0)
            .show_ui(ui, |ui| {
                for language in Language::ALL {
                    if ui
                        .selectable_label(language == self.language, language.native_name())
                        .clicked()
                    {
                        chosen = Some(language);
                    }
                }
            })
            .response
            .on_hover_text(tr!("language-tip"));
        if let Some(language) = chosen {
            self.language = language;
            i18n::set_language(language);
            ui.ctx().request_repaint();
        }
    }

    /// The case setup screen, centred over the window: optional Recent cases on a fresh case,
    /// case name, three numbered sections (1 Teeth, 2 Scans, 3 Material), and "Start design"
    /// with a secondary "Close".
    fn case_setup_modal(&mut self, ctx: &egui::Context) {
        if !self.case_setup || self.recovery_prompt.is_some() {
            return;
        }
        let p = self.palette();
        let screen = ctx.content_rect();
        let width = (screen.width() - 80.0).clamp(480.0, 920.0);
        let show_recent = !self.recent_entries.is_empty()
            && case_setup::is_empty_and_untouched(&self.case, &self.doc, &self.objects);
        let recent_reserve = if show_recent {
            48.0 + self.recent_entries.len() as f32 * 26.0
        } else {
            0.0
        };
        let height = (screen.height() - 250.0 - recent_reserve).clamp(200.0, 720.0);
        let scan_states = case_setup::scan_states(&self.objects);
        let blocker = case_setup::setup_blocker(&self.case, &scan_states);
        let can_start = blocker.is_none();
        let mut close = false;
        let mut start_design = false;
        let mut open_recent: Option<PathBuf> = None;
        let modal_id = egui::Id::unique("case_setup");
        let modal = egui::Modal::new(modal_id)
            .area(egui::Modal::default_area(modal_id).fade_in(false))
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.label(
                    RichText::new(tr!("case-setup-title"))
                        .heading()
                        .color(p.text),
                );
                ui.label(
                    RichText::new(tr!("case-setup-intro"))
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                if show_recent {
                    ui.add_space(8.0);
                    open_recent = recent_cases_panel(ui, &self.recent_entries, &p);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr!("section-case"))
                            .size(SIZE_SMALL)
                            .color(p.text_dim),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.case.name)
                            .hint_text(tr!("case-name-hint"))
                            .desired_width(280.0)
                            .margin(Margin::symmetric(8, 4)),
                    );
                });
                ui.add_space(8.0);
                let column = (width - 16.0) * 0.5;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    for left in [true, false] {
                        ui.allocate_ui_with_layout(
                            vec2(column, height),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(column);
                                egui::ScrollArea::vertical()
                                    .id_salt(("case_setup_column", left))
                                    .max_height(height)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        if left {
                                            self.case_panel(ui);
                                        } else {
                                            self.setup_material_scans(ui);
                                        }
                                    });
                            },
                        );
                    }
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let dark = self.theme == ThemeKind::Dark;
                    let brand_resp = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if let Some((tex, size)) =
                                brand::texture(ctx, BrandAsset::Mark, 22.0, dark)
                            {
                                ui.add(egui::Image::new(egui::load::SizedTexture::new(
                                    tex.id(),
                                    size,
                                )));
                            }
                            ui.label(
                                RichText::new(tr!("about-support-short"))
                                    .size(SIZE_SMALL)
                                    .color(p.text_dim),
                            );
                        })
                        .response
                        .interact(egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(brand::SUPPORT_URL);
                    if brand_resp.clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(brand::SUPPORT_URL));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let start_button = egui::Button::new(
                            RichText::new(tr!("case-setup-start")).color(if can_start {
                                p.on_primary
                            } else {
                                p.text_dim
                            }),
                        )
                        .min_size(vec2(116.0, 30.0));
                        let start_button = if can_start {
                            start_button.fill(p.primary)
                        } else {
                            start_button
                        };
                        let start_resp = ui.add_enabled(can_start, start_button);
                        let start_resp = if let Some(why) = blocker {
                            start_resp.on_disabled_hover_text(why.message())
                        } else {
                            start_resp.on_hover_text(tr!("case-setup-start-tip"))
                        };
                        if start_resp.clicked() {
                            start_design = true;
                        }

                        let close_button =
                            egui::Button::new(RichText::new(tr!("case-setup-close")).color(p.text))
                                .min_size(vec2(84.0, 30.0));
                        if ui
                            .add(close_button)
                            .on_hover_text(tr!("case-setup-close-tip"))
                            .clicked()
                        {
                            close = true;
                        }

                        if let Some(why) = blocker {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(why.message())
                                    .size(SIZE_SMALL)
                                    .color(p.text_dim),
                            );
                        }
                    });
                });
                if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
                    let drop_rect = ui.max_rect().expand(12.0);
                    let painter = ui.painter();
                    painter.rect(
                        drop_rect,
                        CornerRadius::same(RADIUS_LG),
                        p.accent.gamma_multiply(0.08),
                        Stroke::new(2.0, p.accent),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        drop_rect.center_top() + vec2(0.0, 20.0),
                        Align2::CENTER_CENTER,
                        tr!("scans-drop-release"),
                        egui::FontId::proportional(14.0),
                        p.text,
                    );
                }
            });
        if let Some(path) = open_recent {
            self.request_open_path(path);
        } else if start_design {
            self.case_setup = false;
            self.workflow_error = None;
            case_setup::advance_to_first_unfinished(&mut self.session);
            self.enter_step(self.tooth);
        } else if close || modal.should_close() {
            self.case_setup = false;
        }
    }

    /// Help -> About DentCraft modal: version, build metadata, licence, 4K Dental Models
    /// support credit, links and open-source / tooth-library credits.
    fn about_modal(&mut self, ctx: &egui::Context) {
        if !self.about_open || self.recovery_prompt.is_some() {
            return;
        }
        let p = self.palette();
        let dark = self.theme == ThemeKind::Dark;
        let screen = ctx.content_rect();
        let width = (screen.width() - 80.0).clamp(360.0, 520.0);
        let mut close = false;
        let modal_id = egui::Id::unique("about_dentcraft");
        let modal = egui::Modal::new(modal_id)
            .area(egui::Modal::default_area(modal_id).fade_in(false))
            .frame(
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.add(
                        egui::Image::new(egui::load::SizedTexture::new(
                            self.logo_large.id(),
                            [48.0, 48.0],
                        ))
                        .corner_radius(CornerRadius::same(RADIUS_LG)),
                    );
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new("DentCraft").heading().strong().color(p.text));
                        ui.label(
                            RichText::new(tr!(
                                "about-version",
                                version = brand::VERSION,
                                date = brand::BUILD_DATE,
                                hash = brand::GIT_HASH
                            ))
                            .size(SIZE_SMALL)
                            .color(p.text_dim),
                        );
                        ui.label(
                            RichText::new(tr!("about-licence", licence = brand::LICENCE))
                                .size(SIZE_SMALL)
                                .color(p.text_dim),
                        );
                    });
                });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    if let Some((tex, size)) =
                        brand::texture(ctx, BrandAsset::Horizontal, 54.0, dark)
                    {
                        let img = ui
                            .add(
                                egui::Image::new(egui::load::SizedTexture::new(tex.id(), size))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(brand::SUPPORT_URL);
                        if img.clicked() {
                            ctx.open_url(egui::OpenUrl::new_tab(brand::SUPPORT_URL));
                        }
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.label(RichText::new(tr!("about-support")).color(p.text));
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.hyperlink_to(tr!("about-website"), brand::SUPPORT_URL);
                            ui.label(RichText::new("·").color(p.text_dim));
                            ui.hyperlink_to(tr!("about-github"), brand::REPO_URL);
                            ui.label(RichText::new("·").color(p.text_dim));
                            ui.hyperlink_to(tr!("about-updates"), brand::RELEASES_URL);
                        });
                    });
                });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                ui.label(
                    RichText::new(tr!("about-credits-heading"))
                        .size(SIZE_SMALL)
                        .strong()
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr!("about-credits-crates"))
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr!(
                        "about-credits-library",
                        library = self.anatomy.library_label()
                    ))
                    .size(SIZE_SMALL)
                    .color(p.text_dim),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr!("about-brand-note"))
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr!("about-disclaimer"))
                        .size(SIZE_SMALL)
                        .color(p.text_dim),
                );

                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let button = egui::Button::new(RichText::new(tr!("about-close")).color(p.text))
                        .min_size(vec2(96.0, 28.0));
                    if ui.add(button).clicked() {
                        close = true;
                    }
                });
            });
        if close || modal.should_close() {
            self.about_open = false;
        }
    }

    /// The left column of the case setup screen: section 1, Teeth.
    fn case_panel(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let small = |text: String| RichText::new(text).size(SIZE_SMALL).color(p.text_dim);
        ui.spacing_mut().item_spacing.y = 0.0;

        let n = self.case.units.len();
        let header_top = ui.cursor().top();
        browser::header(
            ui,
            1,
            Section::Teeth,
            self.sections.open_mut(Section::Teeth),
            |ui| {
                if n > 0 {
                    ui.label(small(tr!("teeth-units", count = n)));
                }
            },
        );
        if n == 0 {
            // Until a unit exists, the section pulses to say where to start.
            let rect = egui::Rect::from_min_max(
                egui::pos2(ui.max_rect().left(), header_top),
                egui::pos2(ui.max_rect().right(), ui.cursor().top()),
            );
            let t = ui.input(|i| i.time) as f32;
            let alpha = 0.5 + 0.5 * (t * 3.0).sin();
            let stroke = egui::Stroke::new(2.0, p.accent.gamma_multiply(0.35 + 0.65 * alpha));
            ui.painter()
                .rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        if self.sections.is_open(Section::Teeth) {
            let edit = browser::body(ui, |ui| {
                let edit = chart::tooth_chart(ui, &self.case);
                chart::legend(ui);
                if self.case.units.is_empty() {
                    ui.label(small(tr!("teeth-empty-hint")));
                }
                let issues = self.case.validate();
                if !issues.is_empty() {
                    ui.add_space(4.0);
                    issues_box(ui, &issues, &p);
                }
                edit
            });
            if let Some(edit) = edit {
                self.apply_chart_edit(edit);
            }
        }
    }

    /// The right column of the case setup screen: section 2 Scans, then section 3 Material.
    fn setup_material_scans(&mut self, ui: &mut egui::Ui) {
        let p = self.palette();
        let small = |text: String| RichText::new(text).size(SIZE_SMALL).color(p.text_dim);
        ui.spacing_mut().item_spacing.y = 0.0;

        let count = self.objects.len();
        browser::header(
            ui,
            2,
            Section::Scans,
            self.sections.open_mut(Section::Scans),
            |ui| {
                if count > 0 {
                    ui.label(small(count.to_string()));
                }
            },
        );
        if self.sections.is_open(Section::Scans) {
            let mut import = false;
            browser::body(ui, |ui| {
                let needs_scan = !case_setup::has_needed_jaw_scan(&self.case, &self.objects);
                ui.horizontal_wrapped(|ui| {
                    if small_icon_button(ui, Icon::Plus, &tr!("scans-add"), true, needs_scan)
                        .on_hover_text(tr!("scans-import-tip"))
                        .clicked()
                    {
                        import = true;
                    }
                    ui.label(small(tr!("scans-drop-hint")));
                });
                if !self.objects.is_empty() {
                    ui.add_space(6.0);
                    self.scan_list(ui, &p);
                }
            });
            if import {
                self.pick_files();
            }
        }

        browser::header(
            ui,
            3,
            Section::Material,
            self.sections.open_mut(Section::Material),
            |_| {},
        );
        if self.sections.is_open(Section::Material) {
            browser::body(ui, |ui| self.material_picker(ui, &p));
        }
    }

    fn scan_list(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if self.objects.is_empty() {
            return;
        }

        let mut remove = None;
        let mut hovered = None;
        for (index, obj) in self.objects.iter_mut().enumerate() {
            let is_hovered = self.hovered_row == Some(obj.id);
            let before = (obj.visible, obj.opacity);
            let frame = egui::Frame::new()
                .fill(if is_hovered { p.hover } else { p.panel_header })
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    if object_row(ui, obj, is_hovered, p) {
                        remove = Some(index);
                    }
                });
            if (obj.visible, obj.opacity) != before {
                self.step_view.record_user_scan_change(obj.id);
            }
            if frame.response.contains_pointer() {
                hovered = Some(obj.id);
            }
            ui.add_space(2.0);
        }
        if hovered != self.hovered_row {
            self.hovered_row = hovered;
            ui.ctx().request_repaint();
        }
        if let Some(index) = remove {
            self.objects.remove(index);
            self.viewport.clear_hover();
        }
    }

    fn workflow_panel(&mut self, ui: &mut egui::Ui, viewport: egui::Rect) {
        let has_jaw_scan = self.has_jaw_scan();
        let occlusal = self.occlusal(self.tooth);
        let steps = self.session.steps();
        let anatomy = steps.iter().position(|s| s.id == StepId::Anatomy);
        let export = self
            .session
            .current()
            .filter(|s| s.id == StepId::Finish)
            .map(|_| {
                self.export.card(&self.export_plan(), |tooth| {
                    anatomy.filter(|&i| steps[i].teeth.contains(&tooth))
                })
            });
        let connectors = self
            .session
            .current()
            .filter(|s| s.id == StepId::Connectors)
            .map(|_| self.connectors.card(&self.case));
        let needs_trace = self.margin.needs_trace();
        let margin_card = self.tooth.map(|t| self.margin.card(t));
        let can_auto_design = self.auto_design.is_none()
            && self.session.current().is_some_and(|s| {
                matches!(
                    s.id,
                    StepId::Margin | StepId::InsertionAxis | StepId::InnerSurface | StepId::Anatomy
                )
            })
            && margin_card.as_ref().is_none_or(|c| c.waypoints.is_none())
            && if !self.expert_mode {
                workflow_panel::all_margin_teeth_ready(&self.case, &self.session)
            } else {
                self.tooth.is_some_and(|t| {
                    self.case
                        .unit(t)
                        .is_some_and(|u| u.kind != dentcraft_case::RestorationKind::Pontic)
                        && self
                            .case
                            .design
                            .teeth
                            .get(&t)
                            .is_some_and(|d| d.margin.is_some())
                })
            };
        let auto_design_label = self.auto_design.as_ref().map(|r| r.label());
        let action = WorkflowView {
            session: &self.session,
            case: &self.case,
            guided: !self.expert_mode,
            has_jaw_scan,
            error: self.workflow_error.as_deref(),
            tooth: self.tooth,
            margin: margin_card,
            needs_trace: &needs_trace,
            orient: Some(self.orient.card(self.case.design.jaw_frame.is_some())),
            axis: self.tooth.map(|t| {
                let abutments = self.case.bridge_abutments(t).len();
                self.axis.card(&self.case.design, t, abutments, occlusal)
            }),
            inner: self
                .tooth
                .map(|t| self.inner.card(&self.case.design, &self.case.material, t)),
            anatomy: self.tooth.map(|t| {
                let inner = self.inner.card(&self.case.design, &self.case.material, t);
                self.anatomy.card(
                    &self.case,
                    t,
                    inner.busy.is_some(),
                    inner.error.filter(|_| inner.has_margin && inner.has_axis),
                )
            }),
            pontic: self.tooth.map(|t| {
                let neighbours = self.pontic_neighbour_anchors(t);
                self.pontic.card(&self.case, &self.objects, t, &neighbours)
            }),
            contacts: self.tooth.map(|t| {
                let inner = self.inner.card(&self.case.design, &self.case.material, t);
                let base = self.anatomy.crown(&self.case, t);
                self.contacts.card(
                    &self.case,
                    &self.objects,
                    t,
                    base.as_ref(),
                    inner
                        .busy
                        .or(self.anatomy.busy().then_some("Building crown\u{2026}")),
                )
            }),
            connectors,
            export,
            auto_design: auto_design_label.as_deref(),
            can_auto_design,
        }
        .show(ui, viewport);
        if let Some(action) = action {
            self.apply_step_action(action);
        }
    }

    fn material_picker(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut chosen = None;
        egui::ComboBox::from_id_salt("material")
            .selected_text(i18n::material_name(&self.case.material))
            .width(ui.available_width() - 8.0)
            .show_ui(ui, |ui| {
                for preset in Material::presets() {
                    let on = preset == self.case.material;
                    if ui
                        .selectable_label(on, i18n::material_name(&preset))
                        .clicked()
                    {
                        chosen = Some(preset);
                    }
                }
            });
        if let Some(material) = chosen {
            self.case.material = material;
        }
        let m = &self.case.material;
        let values = [
            (
                tr!("material-cement-gap"),
                format!("{:.2} mm", m.cement_gap),
            ),
            (
                tr!("material-min-occlusal"),
                format!("{:.1} mm", m.min_occlusal_thickness),
            ),
            (
                tr!("material-min-wall"),
                format!("{:.1} mm", m.min_wall_thickness),
            ),
            (
                tr!("material-min-connector"),
                format!("{:.0} mm²", m.min_connector_area),
            ),
        ];
        ui.add_space(4.0);
        egui::CollapsingHeader::new(
            RichText::new(tr!("material-more"))
                .size(SIZE_SMALL)
                .color(p.text_dim),
        )
        .id_salt("case_setup_material_more")
        .default_open(false)
        .show(ui, |ui| {
            let width = ((ui.available_width() - 6.0) * 0.5).max(60.0);
            for row in values.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (label, value) in row {
                        egui::Frame::new()
                            .fill(p.panel_header)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_width((width - 20.0).max(40.0));
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(
                                        RichText::new(label.as_str())
                                            .size(SIZE_SMALL - 1.0)
                                            .color(p.text_dim),
                                    );
                                    ui.label(RichText::new(value).color(p.text).strong());
                                });
                            });
                    }
                });
                ui.add_space(-2.0);
            }
        });
    }

    fn status_bar(&self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let p = self.palette();
        let small = |t: String| RichText::new(t).size(SIZE_SMALL).color(p.text_dim);
        ui.horizontal_centered(|ui| {
            if let Some(readout) = &self.map_hover {
                let color = if readout.below_min() {
                    p.danger
                } else {
                    p.text
                };
                ui.label(
                    RichText::new(readout.status_text())
                        .size(SIZE_SMALL)
                        .strong()
                        .color(color),
                );
            } else {
                match self.viewport.hover {
                    Some(v) => ui.label(
                        small(format!(
                            "x {:>8.3}   y {:>8.3}   z {:>8.3}  mm",
                            v.x, v.y, v.z
                        ))
                        .monospace()
                        .color(p.text),
                    ),
                    None => ui.label(small("Hover a scan to measure its position".to_owned())),
                };
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ms = frame.info().cpu_usage.unwrap_or(0.0) * 1000.0;
                ui.label(small(format!("frame {ms:.1} ms")));
                ui.label(small("·".to_owned()));
                let triangles: usize = self.objects.iter().map(|o| o.triangle_count()).sum();
                ui.label(small(format!("{} triangles", group_thousands(triangles))));
                ui.label(small("·".to_owned()));
                let n = self.objects.len();
                ui.label(small(format!(
                    "{n} object{}",
                    if n == 1 { "" } else { "s" }
                )));
            });
        });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        let current_step = self.session.current().map(|s| s.id);
        self.step_view
            .sync(current_step, self.tooth, &mut self.objects);
        let bounds = self.bounds();
        // The camera follows the jaw frame (undo, redo and case load included); a new frame
        // turns the current preset view to it.
        let frame = orient_step::camera_frame(self.case.design.jaw_frame.as_ref());
        let teeth: Vec<Fdi> = self.case.units.iter().map(|u| u.tooth).collect();
        let upper = orient_step::camera_upper(self.case.design.jaw_frame.as_ref(), &teeth);
        if self.viewport.camera.frame != frame || self.viewport.camera.upper != upper {
            self.viewport.camera.frame = frame;
            self.viewport.camera.upper = upper;
            if let Some(preset) = self.viewport.preset {
                self.viewport.go_to(preset, bounds.as_ref());
            }
        }
        let options = self.palette().render_options(self.theme);
        let camera_hidden_arch = hidden_arch_for_frame(
            false,
            current_step,
            self.tooth,
            self.design_objects.auto_hide,
            &self.viewport.camera,
        );
        for obj in &mut self.objects {
            obj.auto_hidden = camera_hidden_arch.is_some()
                && design_objects::role_arch(obj.role) == camera_hidden_arch;
        }
        let hidden_arch = self
            .step_view
            .hidden_arch(&self.objects)
            .or(camera_hidden_arch);
        self.parts = self.design_parts();
        let owned = self.tool_parts();
        let tool_visible = self.tooth.and_then(|tooth| {
            let kind = match self.tools.active_name() {
                Some(MARGIN) => PartKind::Margin,
                Some(INNER) => PartKind::Inner,
                Some(ANATOMY) | Some(PONTIC_BASE) | Some(CONTACTS) => PartKind::Crown,
                _ => return None,
            };
            Some((kind, tooth))
        });
        let visible_parts = selection::visible_parts(
            &self.parts,
            &self.design_objects,
            &owned,
            tool_visible,
            hidden_arch,
        );
        let visible_ids: std::collections::BTreeSet<_> = visible_parts
            .iter()
            .map(|p| SelectedObject::Part(p.kind, p.tooth))
            .chain(
                self.objects
                    .iter()
                    .filter(|o| o.shown() && o.opacity > 0.05)
                    .map(|o| SelectedObject::Scan(o.id.0)),
            )
            .collect();
        self.selection.retain(|item| visible_ids.contains(&item));
        let maps_allowed = self.can_show_color_maps();
        let map_active = maps_allowed && self.color_maps.active().is_some();
        let tool_crown = if map_active {
            self.tooth.and_then(|t| self.color_maps.mesh(t))
        } else {
            None
        };
        self.anatomy.set_color_override(tool_crown.clone());
        self.contacts.set_color_override(tool_crown);
        let (mut parts, mut lines) = self.design_objects.draw(
            &self.parts,
            &self.palette(),
            &self.tool_parts(),
            hidden_arch,
        );
        if map_active {
            for (item, data) in &mut parts {
                if let Some(tooth) = PartKind::Crown.tooth_of(item.mesh)
                    && let Some(colored) = self.color_maps.mesh(tooth)
                {
                    item.vertex_colors = true;
                    *data = colored;
                }
            }
        }
        if self
            .session
            .current()
            .is_some_and(|s| s.id == StepId::Connectors)
        {
            lines.extend(self.connectors.overlays(&self.palette()));
        }
        for item in &self.selection.items {
            if let Some(bounds) =
                selection::bounds(*item, &self.objects, &self.parts, &self.design_objects)
            {
                lines.extend(selection::outline(
                    bounds,
                    crate::tools::rgb(self.palette().accent),
                ));
            }
        }
        let scene = crate::viewport::Scene {
            select_objects: self.expert_mode,
            objects: &self.objects,
            bounds: bounds.as_ref(),
            options,
            parts,
            lines,
        };
        let out = self.viewport.show(ui, rect, scene, &mut self.tools);
        if let Some(click) = out.selection {
            let pick = selection::Pick {
                objects: &self.objects,
                parts: &visible_parts,
                design: &self.design_objects,
                camera: &self.viewport.camera,
                viewport: rect,
                pixel: click.pixel,
                ray: click.ray,
                clip: self.tools.clip_plane(&self.viewport.camera),
            }
            .hit();
            self.selection.click(pick, click.additive, click.context);
            ui.ctx().request_repaint();
        }
        if out.interacted {
            self.auto_fit = false;
        }
        let tooth = self
            .session
            .current()
            .filter(|s| s.id == StepId::Margin)
            .and(self.tooth);
        let axis = self.margin_axis(tooth);
        self.margin.update(StepFrame {
            design: &mut self.case.design,
            history: &mut self.history,
            objects: &self.objects,
            tooth,
            axis,
        });
        if tooth.is_some() && self.tools.active_name() == Some(MARGIN) {
            let bubble_axis = tooth
                .and_then(|t| self.case.design.teeth.get(&t)?.insertion_axis)
                .or(axis);
            self.margin
                .paint_section_bubble(ui, rect, &self.objects, bubble_axis);
        }
        self.orient.update(&mut self.case.design, &mut self.history);
        let tooth = self
            .session
            .current()
            .filter(|s| s.id == StepId::InsertionAxis)
            .and(self.tooth);
        let occlusal = self.occlusal(tooth);
        let bridge_abutments = tooth
            .map(|t| self.case.bridge_abutments(t))
            .unwrap_or_default();
        self.axis.update(axis_step::StepFrame {
            design: &mut self.case.design,
            history: &mut self.history,
            objects: &self.objects,
            margin: &mut self.margin,
            tooth,
            bridge_abutments,
            occlusal,
        });
        self.pending_inner_step();
        let tooth = self
            .session
            .current()
            .filter(|s| {
                matches!(
                    s.id,
                    StepId::InnerSurface | StepId::Anatomy | StepId::Occlusion
                )
            })
            .and(self.tooth);
        self.inner.update(inner_step::StepFrame {
            design: &self.case.design,
            material: &self.case.material,
            objects: &self.objects,
            margin: &mut self.margin,
            tooth,
        });
        // The crown is built on the inner surface, which the Inner step keeps computing here.
        let tooth = self
            .session
            .current()
            .filter(|s| matches!(s.id, StepId::Anatomy | StepId::Occlusion))
            .and(self.tooth);
        self.anatomy.update(anatomy_step::StepFrame {
            case: &self.case,
            tooth,
            surface: tooth.and_then(|t| self.inner.surface(t)),
        });
        let pontic_tooth = self
            .session
            .current()
            .filter(|s| s.id == StepId::PonticBase)
            .and(self.tooth);
        let pontic_jaw = pontic_tooth.and_then(|t| {
            let id = margin_step::arch_scan(&self.objects, t)?;
            match self.margin.tracer(id, &self.objects) {
                Ok(Some(tracer)) => Some((id, tracer.mesh().clone())),
                _ => None,
            }
        });
        let pontic_neighbours = pontic_tooth
            .map(|t| self.pontic_neighbour_anchors(t))
            .unwrap_or_default();
        self.pontic.update(pontic_step::StepFrame {
            case: &self.case,
            tooth: pontic_tooth,
            base_crown: pontic_tooth.and_then(|t| self.anatomy.crown(&self.case, t)),
            jaw: pontic_jaw,
            occlusal: self.occlusal(pontic_tooth),
            neighbours: pontic_neighbours,
            library: self.anatomy.library_source(),
        });
        let tooth = self
            .session
            .current()
            .filter(|s| s.id == StepId::Occlusion)
            .and(self.tooth);
        let jaw = tooth.and_then(|t| {
            let id = margin_step::arch_scan(&self.objects, t)?;
            match self.margin.tracer(id, &self.objects) {
                Ok(Some(tracer)) => Some((id, tracer.mesh().clone())),
                _ => None,
            }
        });
        self.contacts.update(contacts_step::StepFrame {
            case: &self.case,
            objects: &self.objects,
            tooth,
            placed: tooth.and_then(|t| self.anatomy.placed(&self.case, t)),
            surface: tooth.and_then(|t| self.inner.surface(t)),
            prep: tooth.and_then(|t| self.inner.prep(t)),
            jaw,
        });
        self.update_color_maps(maps_allowed);
        let clip = self.tools.clip_plane(&self.viewport.camera);
        self.map_hover = if map_active
            && let (Some(pixel), Some(ray)) = (self.viewport.hover_pixel, self.viewport.hover_ray)
        {
            let tool_tooth = self
                .tooth
                .filter(|_| matches!(self.tools.active_name(), Some(ANATOMY | CONTACTS)));
            self.color_maps.hover_readout(pixel, ray, clip, |t| {
                tool_tooth == Some(t)
                    || (self.design_objects.shown(PartKind::Crown, t)
                        && hidden_arch != Some(t.arch()))
            })
        } else {
            None
        };
        if self
            .session
            .current()
            .is_some_and(|s| s.id == StepId::Connectors)
        {
            let case = &self.case;
            let objects = &self.objects;
            let anatomy = &self.anatomy;
            let pontic = &self.pontic;
            let contacts = &self.contacts;
            self.connectors.update(case, |tooth| {
                resolve_unit_crown(case, objects, anatomy, pontic, contacts, tooth)
            });
        }
        self.pending_finish_step();
        self.tick_auto_design();
        self.pending_export_run();
        if self.export.update()
            && let Some(s) = self.export.summary().cloned()
        {
            eprintln!("dentcraft: export to {}: {}", s.dir.display(), s.line());
            if s.files == 0 && !self.case.units.is_empty() && self.screenshot.is_some() {
                // The step errors say why, and the run ends here: report them first.
                self.collect_step_errors();
                for error in std::mem::take(&mut self.step_failures) {
                    self.fail(error);
                }
                let n = self.case.units.len();
                self.fail(format!(
                    "--export: no files written for {n} planned unit(s)"
                ));
            }
        }
        // Entering a per-tooth step, or changing tooth: frame the tooth once its margin is there,
        // unless the user already moved the camera in this step or `--view` was set.
        let step_id = self.session.current().map(|s| s.id);
        self.step_view.sync(step_id, self.tooth, &mut self.objects);
        self.viewport.sync_step_entry(step_id, self.tooth);
        let tooth_bounds = self.tooth_bounds();
        if step_id.is_some_and(tooth_view::is_tooth_step) {
            self.viewport.auto_frame_step(tooth_bounds.as_ref());
        }
        // Entering the step on a tooth: widen the view to take in the axis and its handle.
        if self.axis.take_new_prep()
            && self.viewport.can_auto_frame()
            && let Some(mut b) = tooth_bounds.or_else(|| self.bounds())
        {
            for h in self.tools.handles() {
                b.min = b.min.min(h);
                b.max = b.max.max(h);
            }
            self.viewport.fit(Some(&b));
        }
        // A first crown of a tooth, or entering the Anatomy / Finish step: widen the view to
        // take in the whole crown as well as the scans.
        if self.anatomy.take_new_crown() {
            self.frame_crown = true;
        }
        if self.frame_crown {
            if !self.viewport.can_auto_frame() {
                self.frame_crown = false;
            } else {
                let on_anatomy = self.session.current().is_some_and(|s| {
                    matches!(
                        s.id,
                        StepId::Anatomy | StepId::PonticBase | StepId::Occlusion
                    )
                });
                let crowns: Vec<Aabb> = self
                    .case
                    .units
                    .iter()
                    .filter(|u| !on_anatomy || Some(u.tooth) == self.tooth)
                    .filter_map(|u| {
                        self.anatomy
                            .crown(&self.case, u.tooth)
                            .or_else(|| {
                                let neighbours = self.pontic_neighbour_anchors(u.tooth);
                                self.pontic
                                    .crown(&self.case, &self.objects, u.tooth, &neighbours)
                            })?
                            .mesh
                            .bounds()
                    })
                    .collect();
                if let Some(crowns) = objects::union_bounds(crowns)
                    && let Some(scene) = self.bounds()
                {
                    self.frame_crown = false;
                    let both = self
                        .tooth_bounds()
                        .filter(|_| on_anatomy)
                        .or_else(|| objects::union_bounds([scene, crowns]));
                    self.viewport.fit(both.as_ref());
                }
            }
        }
        let p = self.palette();
        if self.objects.is_empty() && !self.case_setup && !self.about_open {
            let mut clicked = false;
            let area = egui::Rect::from_center_size(rect.center(), vec2(420.0, 260.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                ui.vertical_centered(|ui| {
                    ui.add(
                        egui::Image::new(egui::load::SizedTexture::new(
                            self.logo_large.id(),
                            [72.0, 72.0],
                        ))
                        .corner_radius(CornerRadius::same(16)),
                    );
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("Drop STL, PLY or OBJ scans here")
                            .heading()
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new("Upper and lower jaws, bite registrations and pre-op scans")
                            .color(p.text_dim),
                    );
                    ui.add_space(12.0);
                    clicked = small_button(ui, "Import scans…", true, true).clicked();
                });
            });
            if clicked {
                self.pick_files();
            }
        }
        if ui.ctx().input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ui.painter_at(rect);
            painter.rect(
                rect.shrink(12.0),
                CornerRadius::same(RADIUS_LG),
                p.accent.gamma_multiply(0.08),
                Stroke::new(2.0, p.accent),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center_top() + vec2(0.0, 48.0),
                Align2::CENTER_CENTER,
                tr!("scans-drop-release"),
                egui::FontId::proportional(16.0),
                p.text,
            );
        }
        self.toolbar(ui, rect);
        self.workflow_panel(ui, rect);
        if let Some(readout) = &self.map_hover {
            color_maps::paint_hover_readout(ui, rect, readout, self.color_maps.crown_count() > 1);
        }
        if map_active
            && color_maps::show_legend(
                ui,
                rect,
                self.expert_mode,
                &self.color_maps,
                self.case.material.min_wall_thickness,
                self.case.material.min_occlusal_thickness,
            )
        {
            self.color_maps.set_active(None);
        }
        let selection_actions = self.selection_actions();
        if self.expert_mode
            && let Some(command) = toolbar::expert_strip(
                ui,
                rect,
                &self.session,
                &mut self.expert_pinned,
                &selection_actions,
            )
        {
            self.run(command);
        }
        if let Some(response) = out.response {
            let mut command = None;
            response.context_menu(|ui| {
                command = toolbar::context_menu(
                    ui,
                    &self.session,
                    self.expert_mode,
                    self.has_jaw_scan(),
                    !self.case.units.is_empty(),
                    &selection_actions,
                );
            });
            if let Some(command) = command {
                self.run(command);
            }
        }
        self.show_toasts(ui, rect);
    }

    fn selection_actions(&self) -> selection::Actions {
        let teeth = self.selection.teeth();
        let apply_count =
            step_parameters::targets(&self.case, &self.session, self.tooth, Some(&teeth)).len();
        let edit = self.selection.active.and_then(|item| {
            let SelectedObject::Part(kind, tooth) = item else {
                return None;
            };
            let step = match kind {
                PartKind::Margin => StepId::Margin,
                PartKind::Inner => StepId::InnerSurface,
                PartKind::Crown => StepId::Anatomy,
            };
            let index = self
                .session
                .steps()
                .iter()
                .position(|s| s.id == step && s.teeth.contains(&tooth))?;
            workflow_panel::reachable(&self.session, index).then_some((index, tooth))
        });
        selection::Actions {
            count: self.selection.items.len(),
            apply_count,
            edit,
            source: self.tooth,
        }
    }

    fn show_toasts(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let p = self.palette();
        let mut dismissed = None;
        let width = 520.0_f32.min(rect.width() - 48.0);
        let area = egui::Rect::from_min_size(
            // Below the toolbar, which a wide toast would otherwise cover.
            rect.center_top() + vec2(-width * 0.5, toolbar::INSET + toolbar::HEIGHT + 8.0),
            vec2(width, rect.height() * 0.5),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            for (index, toast) in self.toasts.iter().enumerate() {
                egui::Frame::new()
                    .fill(p.panel_header)
                    .stroke(Stroke::new(1.0, p.danger.gamma_multiply(0.7)))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(14, 10))
                    .shadow(ui.visuals().popup_shadow)
                    .show(ui, |ui| {
                        ui.set_width(width - 28.0);
                        ui.horizontal(|ui| {
                            let (dot, _) =
                                ui.allocate_exact_size(vec2(10.0, 18.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot.center(), 4.0, p.danger);
                            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                if icon_button(ui, Icon::Close, 22.0)
                                    .on_hover_text("Dismiss")
                                    .clicked()
                                {
                                    dismissed = Some(index);
                                }
                                ui.with_layout(
                                    Layout::left_to_right(Align::TOP).with_main_wrap(true),
                                    |ui| {
                                        ui.label(RichText::new(&toast.message).color(p.text));
                                    },
                                );
                            });
                        });
                    });
                ui.add_space(6.0);
            }
        });
        if let Some(index) = dismissed {
            self.toasts.remove(index);
        }
    }

    fn drive_screenshot(&mut self, ctx: &egui::Context) {
        let busy = self.objects.iter().any(|o| o.loaded().is_none())
            || self.pending_measure.is_some()
            || self.pending_step.is_some()
            || !self.pending_margin.is_empty()
            || self.pending_orient
            || self.orient.busy()
            || self.margin.busy()
            || self.axis.busy()
            || self.pending_inner.is_some()
            || self.inner.busy()
            || self.anatomy.busy()
            || self.pontic.busy()
            || self.contacts.busy()
            || self.color_maps.busy()
            || self.connectors.busy()
            || self.pending_finish.is_some()
            || self.pending_export.is_some()
            || self.export.busy()
            || self.viewport.camera.is_animating();
        // The settled frame logs the contacts report, so a screenshot run quotes it.
        let contacts = self.contacts_log();
        // The step errors of the settled frame, reported once the capture is requested.
        let capturing = self.screenshot.as_ref().is_some_and(|j| {
            !busy && !j.requested && j.settled_frames + 1 >= SCREENSHOT_SETTLE_FRAMES
        });
        self.collect_step_errors();
        let errors = if capturing {
            std::mem::take(&mut self.step_failures)
        } else {
            Vec::new()
        };
        let Some(job) = &mut self.screenshot else {
            return;
        };
        ctx.request_repaint();
        let done = |code: u8| {
            set_exit(&job.exit_code, code);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        };
        if !job.requested && job.exit_code.lock().is_ok_and(|c| c.is_some()) {
            // A load failed: give up now rather than capture an incomplete scene.
            // Step errors found before the failure are still the run's story.
            for error in std::mem::take(&mut self.step_failures) {
                eprintln!("dentcraft: {error}");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if job.started.elapsed() > SCREENSHOT_TIMEOUT {
            eprintln!(
                "dentcraft: screenshot timed out after {} s",
                SCREENSHOT_TIMEOUT.as_secs()
            );
            return done(2);
        }
        let image = job.image.lock().ok().and_then(|mut slot| slot.take());
        if let Some(image) = image {
            match save_png(&image, &job.path) {
                Ok(()) => done(0),
                Err(err) => {
                    eprintln!("dentcraft: cannot write {}: {err}", job.path.display());
                    done(1);
                }
            }
            return;
        }
        if job.requested {
            return;
        }
        job.settled_frames = if busy { 0 } else { job.settled_frames + 1 };
        if job.settled_frames >= SCREENSHOT_SETTLE_FRAMES {
            job.requested = true;
            if let Some(line) = contacts {
                eprintln!("dentcraft: {line}");
            }
            let slot = job.image.clone();
            let repaint = ctx.clone();
            ctx.request_screenshot(move |image: Arc<ColorImage>| {
                if let Ok(mut s) = slot.lock() {
                    *s = Some(image);
                }
                repaint.request_repaint();
            });
        }
        // After the request, so the capture is still saved with the run marked as failed.
        for error in errors {
            self.fail(error);
        }
    }

    /// In a screenshot run, keeps the current tooth's step errors not seen before, as
    /// `step on tooth: message` lines.
    fn collect_step_errors(&mut self) {
        if self.screenshot.is_none() {
            return;
        }
        let Some(tooth) = self.tooth else {
            return;
        };
        let occlusal = self.occlusal(Some(tooth));
        let inner = self
            .inner
            .card(&self.case.design, &self.case.material, tooth);
        let inner_error = inner.error.filter(|_| inner.has_margin && inner.has_axis);
        let anatomy = self
            .anatomy
            .card(&self.case, tooth, false, inner_error.clone());
        let base = self.anatomy.crown(&self.case, tooth);
        let contacts = self
            .contacts
            .card(&self.case, &self.objects, tooth, base.as_ref(), None);
        let pontic_neighbours = self.pontic_neighbour_anchors(tooth);
        let pontic = self
            .pontic
            .card(&self.case, &self.objects, tooth, &pontic_neighbours);
        let cards = [
            (
                "Insertion axis",
                self.axis
                    .card(
                        &self.case.design,
                        tooth,
                        self.case.bridge_abutments(tooth).len(),
                        occlusal,
                    )
                    .error,
            ),
            ("Margin", self.margin.card(tooth).error),
            ("Inner surface", inner_error),
            ("Anatomy", anatomy.error),
            ("Pontic base", pontic.error),
            ("Contacts", contacts.error),
        ];
        let found = new_step_errors(tooth, cards, &mut self.reported_errors);
        self.step_failures.extend(found);
    }

    /// `(tooth, centroid)` of units connected to (or adjacent to) `tooth` that already have a
    /// crown or traced margin, used to locate the edentulous gap under a pontic.
    fn pontic_neighbour_anchors(&self, tooth: Fdi) -> Vec<(Fdi, DVec3)> {
        pontic_step::neighbour_anchors(&self.case, &self.anatomy, tooth)
    }

    /// The current tooth's contacts report as one log line, for screenshot runs.
    fn contacts_log(&self) -> Option<String> {
        let tooth = self.tooth?;
        let base = self.anatomy.crown(&self.case, tooth)?;
        let card = self
            .contacts
            .card(&self.case, &self.objects, tooth, Some(&base), None);
        card.report
            .map(|r| format!("tooth {tooth}: {}", contacts_step::report_line(&r)))
    }
}

/// Moves `session` to `target`: when `target` is already Done or Skipped, jumps to its index
/// directly in either direction so later steps are never falsely completed; when `target` is
/// still Pending, advances forward with `complete()` until `target` is reached.
pub(crate) fn navigate_session_to_step(session: &mut Session, target: StepId) {
    let Some(target_idx) = session.steps().iter().position(|s| s.id == target) else {
        return;
    };
    if session.current().is_some_and(|s| s.id == target) {
        return;
    }
    match session.status(target_idx) {
        dentcraft_workflow::StepStatus::Done | dentcraft_workflow::StepStatus::Skipped => {
            if target_idx > session.current_index() {
                let _ = session.complete();
            }
            let _ = session.go_to(target_idx);
        }
        dentcraft_workflow::StepStatus::Active => {}
        dentcraft_workflow::StepStatus::Pending => {
            if target_idx > session.current_index() {
                while session.current().is_some_and(|s| s.id != target) {
                    if session.complete().is_err() {
                        break;
                    }
                }
            } else {
                let _ = session.go_to(target_idx);
            }
        }
    }
    session.advance_to_working_step();
}

/// Called when automatic design finishes its final tooth. In Guided mode, ensures the session
/// lands on the Check and export stage (e.g. advancing a veneer or coping past Anatomy or Inner
/// surface and skipping unimplemented steps to Finish & export).
pub(crate) fn handle_auto_design_finish(session: &mut Session, guided: bool) {
    if !guided {
        return;
    }
    while session.current().is_some_and(|s| {
        workflow_panel::stage_for_step(s.id) != workflow_panel::GuidedStage::CheckAndExport
    }) {
        if session.complete_working().is_err() {
            break;
        }
    }
}

/// Teeth that one-click automatic design will run over: in Guided mode, every prepared tooth of
/// the Margin step (only once all of them have a margin); in Expert mode, the active tooth.
fn auto_design_teeth(
    case: &Case,
    session: &Session,
    active_tooth: Option<Fdi>,
    guided: bool,
) -> Vec<Fdi> {
    let has_margin = |tooth: &Fdi| {
        case.unit(*tooth)
            .is_some_and(|u| u.kind != dentcraft_case::RestorationKind::Pontic)
            && case
                .design
                .teeth
                .get(tooth)
                .is_some_and(|d| d.margin.is_some())
    };
    if guided {
        if !workflow_panel::all_margin_teeth_ready(case, session) {
            return Vec::new();
        }
        session
            .steps()
            .iter()
            .find(|s| s.id == StepId::Margin)
            .map(|s| s.teeth.iter().copied().filter(has_margin).collect())
            .unwrap_or_default()
    } else {
        active_tooth.into_iter().filter(has_margin).collect()
    }
}

/// When on the Margin step, returns the first tooth of that step that still has no margin.
fn next_untraced_margin_tooth(case: &Case, session: &Session) -> Option<Fdi> {
    let step = session.current().filter(|s| s.id == StepId::Margin)?;
    step.teeth
        .iter()
        .copied()
        .find(|t| case.design.teeth.get(t).is_none_or(|d| d.margin.is_none()))
}

/// How the automatic step view treats scans of the jaw opposite the working tooth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OppositeJawMode {
    /// Leave the opposite jaw as the user left it.
    Keep,
    /// Hide the opposite jaw so it does not cover the working tooth.
    Hide,
    /// Show the opposite jaw faded so occlusal contacts can be inspected through it.
    Fade,
}

/// Opacity applied to visible opposite-jaw scans while in the Contacts step.
const CONTACTS_OPPOSITE_OPACITY: f32 = 0.30;

fn opposite_jaw_mode(step: StepId) -> OppositeJawMode {
    match step {
        StepId::Margin
        | StepId::InsertionAxis
        | StepId::InnerSurface
        | StepId::Anatomy
        | StepId::PonticBase => OppositeJawMode::Hide,
        StepId::Occlusion => OppositeJawMode::Fade,
        StepId::Scans
        | StepId::Orient
        | StepId::Sculpt
        | StepId::Connectors
        | StepId::Thickness
        | StepId::Finish => OppositeJawMode::Keep,
    }
}

fn opposite_arch(arch: dentcraft_case::Arch) -> dentcraft_case::Arch {
    match arch {
        dentcraft_case::Arch::Upper => dentcraft_case::Arch::Lower,
        dentcraft_case::Arch::Lower => dentcraft_case::Arch::Upper,
    }
}

/// Snapshot of a scan's visibility and opacity before a step's automatic view adjusted it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ScanLook {
    visible: bool,
    opacity: f32,
}

/// Which step and opposite arch currently have an automatic visibility adjustment active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveStepView {
    step: StepId,
    opposite_arch: dentcraft_case::Arch,
    mode: OppositeJawMode,
}

/// Manages per-step opposite-jaw visibility without fighting user choices, saved visibility or
/// `--hide` on the command line.
#[derive(Default)]
struct StepView {
    active: Option<ActiveStepView>,
    /// Pre-step look of opposite-jaw scans adjusted by the active step, restored on leave.
    saved: HashMap<MeshId, ScanLook>,
    /// Scans whose visibility or opacity the user changed during the active step.
    user_overridden: HashSet<MeshId>,
    /// Scan roles hidden via `--hide` on the command line: automatic view never overrides them.
    cli_hidden: HashSet<ScanRole>,
}

impl StepView {
    fn set_cli_hidden(&mut self, roles: impl IntoIterator<Item = ScanRole>) {
        self.cli_hidden = roles.into_iter().collect();
    }

    fn reset(&mut self) {
        self.active = None;
        self.saved.clear();
        self.user_overridden.clear();
        self.cli_hidden.clear();
    }

    fn restore(&mut self, objects: &mut [SceneObject]) {
        for obj in objects.iter_mut() {
            if let Some(look) = self.saved.remove(&obj.id) {
                obj.visible = look.visible;
                obj.opacity = look.opacity;
            }
        }
        self.saved.clear();
        self.user_overridden.clear();
    }

    fn apply_to_scan(mode: OppositeJawMode, look: ScanLook, obj: &mut SceneObject) {
        match mode {
            OppositeJawMode::Keep => {}
            OppositeJawMode::Hide => {
                obj.visible = false;
            }
            OppositeJawMode::Fade => {
                // Saved / pre-existing hidden visibility wins over automatic fading.
                if look.visible {
                    obj.visible = true;
                    obj.opacity = look.opacity.min(CONTACTS_OPPOSITE_OPACITY);
                }
            }
        }
    }

    fn sync(&mut self, step: Option<StepId>, tooth: Option<Fdi>, objects: &mut [SceneObject]) {
        let target = step.and_then(|s| {
            let mode = opposite_jaw_mode(s);
            if mode == OppositeJawMode::Keep {
                return None;
            }
            let t = tooth?;
            Some(ActiveStepView {
                step: s,
                opposite_arch: opposite_arch(t.arch()),
                mode,
            })
        });

        if target != self.active {
            self.restore(objects);
            self.active = target;
        }

        let Some(active) = self.active else {
            return;
        };

        // If a scan's role was changed away from the opposite arch while in this step, restore it.
        for obj in objects.iter_mut() {
            if design_objects::role_arch(obj.role) != Some(active.opposite_arch)
                && let Some(look) = self.saved.remove(&obj.id)
                && !self.user_overridden.contains(&obj.id)
            {
                obj.visible = look.visible;
                obj.opacity = look.opacity;
            }
        }

        // Snapshot and apply to opposite-jaw scans not yet managed in this step, unless hidden by
        // `--hide` or already overridden by the user in this step.
        for obj in objects.iter_mut() {
            if design_objects::role_arch(obj.role) != Some(active.opposite_arch) {
                continue;
            }
            if self.cli_hidden.contains(&obj.role) || self.user_overridden.contains(&obj.id) {
                continue;
            }
            if self.saved.contains_key(&obj.id) {
                continue;
            }
            let look = ScanLook {
                visible: obj.visible,
                opacity: obj.opacity,
            };
            self.saved.insert(obj.id, look);
            Self::apply_to_scan(active.mode, look, obj);
        }
    }

    fn record_user_scan_change(&mut self, id: MeshId) {
        if self.active.is_some() {
            self.user_overridden.insert(id);
        }
    }

    fn record_user_role_change(&mut self, objects: &[SceneObject], role: ScanRole) {
        if self.active.is_some() {
            for obj in objects.iter().filter(|o| o.role == role) {
                self.user_overridden.insert(obj.id);
            }
        }
    }

    /// Arch whose designed parts should be hidden by the active step view (when the step hides
    /// the opposite jaw and the user has not overridden an opposite-jaw scan to be visible).
    fn hidden_arch(&self, objects: &[SceneObject]) -> Option<dentcraft_case::Arch> {
        let active = self.active?;
        if active.mode != OppositeJawMode::Hide {
            return None;
        }
        let user_showed_opposite = objects.iter().any(|o| {
            design_objects::role_arch(o.role) == Some(active.opposite_arch)
                && self.user_overridden.contains(&o.id)
                && o.visible
        });
        (!user_showed_opposite).then_some(active.opposite_arch)
    }
}

/// Which arch is auto-hidden for this frame (per-frame only; never modifies `obj.visible`).
/// In Guided mode on Margin, Insertion axis or Inner surface, hides the arch opposite the active
/// tooth regardless of camera angle so the opposing jaw never obscures the preparation.
/// On all other steps (including Occlusion & contacts) and in Expert mode, uses the camera rule.
fn hidden_arch_for_frame(
    guided: bool,
    step: Option<StepId>,
    tooth: Option<Fdi>,
    auto_hide: bool,
    camera: &dentcraft_render::Camera,
) -> Option<dentcraft_case::Arch> {
    if guided
        && step.is_some_and(|s| {
            matches!(
                s,
                StepId::Margin | StepId::InsertionAxis | StepId::InnerSurface
            )
        })
        && let Some(t) = tooth
    {
        return Some(match t.arch() {
            dentcraft_case::Arch::Upper => dentcraft_case::Arch::Lower,
            dentcraft_case::Arch::Lower => dentcraft_case::Arch::Upper,
        });
    }
    auto_hide
        .then(|| design_objects::auto_hidden_arch(camera))
        .flatten()
}

/// Current crown or shaped pontic mesh for `tooth` (with contact adaptation when present),
/// shared by export and connector cross-section checks.
fn resolve_unit_crown(
    case: &Case,
    objects: &[SceneObject],
    anatomy: &AnatomyStep,
    pontic: &PonticStep,
    contacts: &ContactsStep,
    tooth: Fdi,
) -> Option<Arc<dentcraft_design::Crown>> {
    let base = anatomy.crown(case, tooth).or_else(|| {
        let neighbours = pontic_step::neighbour_anchors(case, anatomy, tooth);
        pontic.crown(case, objects, tooth, &neighbours)
    })?;
    Some(
        contacts
            .adapted(case, objects, tooth, &base)
            .unwrap_or(base),
    )
}

/// The `(step, error)` pairs of one tooth's step cards as `step on tooth: message` lines, each
/// message once: the Anatomy card repeats the Inner surface error it is waiting on.
fn new_step_errors<'a>(
    tooth: Fdi,
    cards: impl IntoIterator<Item = (&'a str, Option<String>)>,
    seen: &mut HashSet<String>,
) -> Vec<String> {
    cards
        .into_iter()
        .filter_map(|(step, error)| Some((step, error?)))
        .filter(|(_, error)| seen.insert(format!("{tooth}: {error}")))
        .map(|(step, error)| format!("{step} on {tooth}: {error}"))
        .collect()
}

/// One row of the Objects list. Returns true when the user asked to remove the object.
fn object_row(ui: &mut egui::Ui, obj: &mut SceneObject, hovered: bool, p: &Palette) -> bool {
    let mut remove = false;
    let loading = obj.loaded().is_none();
    ui.horizontal(|ui| {
        if loading {
            ui.add(egui::Spinner::new().size(18.0).color(p.accent));
        } else {
            egui::color_picker::color_edit_button_srgb(ui, &mut obj.color)
                .on_hover_text(tr!("scan-colour"));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if hovered
                && icon_button(ui, Icon::Close, 24.0)
                    .on_hover_text(tr!("scan-remove"))
                    .clicked()
            {
                remove = true;
            }
            if !loading {
                let icon = if obj.visible { Icon::Eye } else { Icon::EyeOff };
                let tip = tr!(if obj.visible {
                    "scan-hide"
                } else {
                    "scan-show"
                });
                if icon_button(ui, icon, 24.0).on_hover_text(tip).clicked() {
                    obj.visible = !obj.visible;
                }
            }
            let name =
                RichText::new(&obj.name).color(if obj.visible { p.text } else { p.text_dim });
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(name).truncate())
                    .on_hover_text(obj.path.display().to_string());
            });
        });
    });
    if loading {
        ui.label(
            RichText::new(tr!("scan-loading"))
                .size(SIZE_SMALL)
                .color(p.text_dim),
        );
        return remove;
    }
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt(("role", obj.id.0))
            .selected_text(i18n::scan_role(obj.role))
            .width(150.0)
            .show_ui(ui, |ui| {
                for role in ScanRole::ALL {
                    ui.selectable_value(&mut obj.role, role, i18n::scan_role(role));
                }
            });
        ui.spacing_mut().slider_width = (ui.available_width() - 44.0).max(40.0);
        ui.add(egui::Slider::new(&mut obj.opacity, 0.0..=1.0).show_value(false))
            .on_hover_text(tr!("scan-opacity"));
        ui.label(
            RichText::new(format!("{:.0}%", obj.opacity * 100.0))
                .size(SIZE_SMALL)
                .color(p.text_dim),
        );
    });
    ui.label(
        RichText::new(tr!(
            "scan-triangles",
            count = group_thousands(obj.triangle_count())
        ))
        .size(SIZE_SMALL)
        .color(p.text_dim),
    );
    remove
}

/// Short list of recently opened or saved cases shown at the top of Case setup on a fresh case.
/// Returns the path of an existing case that was clicked.
fn recent_cases_panel(ui: &mut egui::Ui, entries: &[RecentEntry], p: &Palette) -> Option<PathBuf> {
    let mut chosen = None;
    egui::Frame::new()
        .fill(p.panel_header)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS_SM))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr!("recent-cases-title"))
                    .size(SIZE_SMALL)
                    .strong()
                    .color(p.text),
            );
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            for entry in entries {
                let sense = if entry.exists {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                };
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 24.0), sense);
                if ui.is_rect_visible(rect) {
                    if entry.exists && response.hovered() {
                        ui.painter()
                            .rect_filled(rect, CornerRadius::same(RADIUS_SM), p.hover);
                    }
                    let mut row = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(vec2(6.0, 0.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    let name_color = if entry.exists {
                        p.text
                    } else {
                        p.text_dim.gamma_multiply(0.75)
                    };
                    let dim_color = if entry.exists {
                        p.text_dim
                    } else {
                        p.text_dim.gamma_multiply(0.75)
                    };
                    row.add(
                        egui::Label::new(
                            RichText::new(&entry.file_name).strong().color(name_color),
                        )
                        .selectable(false),
                    );
                    row.add_space(4.0);
                    if !entry.exists {
                        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr!("recent-cases-not-found"))
                                        .size(SIZE_SMALL)
                                        .italics()
                                        .color(dim_color),
                                )
                                .selectable(false),
                            );
                            if !entry.folder.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&entry.folder)
                                            .size(SIZE_SMALL)
                                            .color(dim_color),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            }
                        });
                    } else if !entry.folder.is_empty() {
                        row.add(
                            egui::Label::new(
                                RichText::new(&entry.folder)
                                    .size(SIZE_SMALL)
                                    .color(dim_color),
                            )
                            .truncate()
                            .selectable(false),
                        );
                    }
                }
                let response = if entry.exists {
                    response.on_hover_cursor(egui::CursorIcon::PointingHand)
                } else {
                    response
                };
                let response = response.on_hover_text(entry.path.display().to_string());
                if entry.exists && response.clicked() {
                    chosen = Some(entry.path.clone());
                }
            }
        });
    chosen
}

/// Undo or redo button of the app bar: enabled with `tip` when there is a step to take.
fn history_button(
    ui: &mut egui::Ui,
    icon: Icon,
    tip: Option<String>,
    disabled_tip: &str,
) -> egui::Response {
    let enabled = tip.is_some();
    ui.add_enabled_ui(enabled, |ui| icon_button(ui, icon, 24.0))
        .inner
        .on_hover_text(tip.unwrap_or_default())
        .on_disabled_hover_text(disabled_tip)
}

/// Case issues in a calm warning box.
fn issues_box(ui: &mut egui::Ui, issues: &[dentcraft_case::CaseIssue], p: &Palette) {
    egui::Frame::new()
        .fill(p.danger.gamma_multiply(0.08))
        .stroke(Stroke::new(1.0, p.danger.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            for issue in issues {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (rect, _) = ui.allocate_exact_size(vec2(14.0, 16.0), egui::Sense::hover());
                    paint_icon(
                        ui.painter(),
                        Icon::Warning,
                        egui::Rect::from_center_size(rect.center(), vec2(12.0, 12.0)),
                        p.danger,
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(i18n::case_issue(issue))
                                .size(SIZE_SMALL)
                                .color(p.text),
                        )
                        .wrap(),
                    );
                });
            }
        });
}

/// "pontic 15 …" → "Pontic 15 …".
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn set_exit(slot: &Arc<Mutex<Option<u8>>>, code: u8) {
    if let Ok(mut c) = slot.lock() {
        c.get_or_insert(code);
    }
}

fn save_png(image: &ColorImage, path: &std::path::Path) -> Result<(), String> {
    let [w, h] = image.size;
    let bytes: Vec<u8> = image
        .pixels
        .iter()
        .flat_map(|c| c.to_srgba_unmultiplied())
        .collect();
    let buffer = image::RgbaImage::from_raw(w as u32, h as u32, bytes)
        .ok_or_else(|| "screenshot has an unexpected size".to_owned())?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    buffer
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| e.to_string())
}

/// 1234567 → "1,234,567".
pub fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

impl eframe::App for DentCraftApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive_loads();
        self.handle_input(&ctx);
        self.handle_close(&ctx);
        let p = self.palette();
        let bar = |m: Margin| egui::Frame::new().fill(p.panel).inner_margin(m);

        egui::Panel::top("app_bar")
            .frame(bar(Margin::symmetric(10, 0)).fill(p.app_bg))
            .exact_size(32.0)
            .show(ui, |ui| self.app_bar(ui));
        egui::Panel::bottom("status_bar")
            .frame(bar(Margin::symmetric(10, 0)).fill(p.panel_header))
            .exact_size(22.0)
            .show(ui, |ui| self.status_bar(ui, frame));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.central(ui));

        self.case_setup_modal(&ctx);
        self.about_modal(&ctx);
        self.confirm_discard_modal(&ctx);
        self.confirm_close_modal(&ctx);
        self.recovery_modal(&ctx);
        self.autosave(&ctx);
        self.update_title(&ctx);
        self.drive_screenshot(&ctx);
        self.exit_after(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.screenshot.is_none() {
            storage.set_string(THEME_KEY, self.theme.key().to_owned());
            storage.set_string(LANGUAGE_KEY, self.language.key().to_owned());
            storage.set_string(SECTIONS_KEY, self.sections.to_key());
            storage.set_string(RECENT_CASES_KEY, self.recent_cases.to_storage());
            storage.set_string(DESIGN_MODE_KEY, self.saved_mode.key().to_owned());
        }
    }

    fn persist_egui_memory(&self) -> bool {
        self.screenshot.is_none()
    }

    fn on_exit(&mut self) {
        // Only this instance's own file goes: an unanswered start-up prompt's leftover is another
        // file, kept for the next start.
        if let Some(autosave) = &mut self.autosave {
            autosave.clean_exit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_errors_are_reported_once_each() {
        let tooth = Fdi::new(33).unwrap();
        let e = |m: &str| Some(m.to_owned());
        let mut seen = HashSet::new();
        let none = [
            ("Insertion axis", None),
            ("Margin", None),
            ("Inner surface", None),
            ("Anatomy", None),
            ("Contacts", None),
        ];
        assert!(new_step_errors(tooth, none, &mut seen).is_empty());
        let cards = [
            ("Insertion axis", None),
            ("Margin", e("No seed")),
            ("Inner surface", e("Facing away")),
            ("Anatomy", e("Facing away")),
            ("Contacts", e("Missing crown")),
        ];
        assert_eq!(
            new_step_errors(tooth, cards.clone(), &mut seen),
            [
                "Margin on 33: No seed",
                "Inner surface on 33: Facing away",
                "Contacts on 33: Missing crown"
            ]
        );
        assert!(new_step_errors(tooth, cards, &mut seen).is_empty());
    }

    #[test]
    fn thousands_are_grouped() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1000), "1,000");
        assert_eq!(group_thousands(1234567), "1,234,567");
    }

    #[test]
    fn closing_asks_only_for_unsaved_changes_outside_screenshot_runs() {
        assert!(asks_before_close(true, false));
        assert!(!asks_before_close(false, false));
        assert!(!asks_before_close(true, true));
        assert!(!asks_before_close(false, true));
    }

    #[test]
    fn a_close_with_unsaved_changes_waits_for_the_users_decision() {
        use CloseAction::{CancelClose, Close, Nothing};
        let asked = CloseEvent::Requested { asks: true };
        // A close that needs asking is held back, and held back again while the question is up.
        assert_eq!(
            close_step(None, asked),
            (Some(Closing::Asking), CancelClose)
        );
        let again = CloseEvent::Requested { asks: true };
        assert_eq!(
            close_step(Some(Closing::Asking), again),
            (Some(Closing::Asking), CancelClose)
        );
        // One that does not ask goes through.
        let through = CloseEvent::Requested { asks: false };
        assert_eq!(close_step(None, through), (None, Nothing));
        // A failed or cancelled save keeps the question; a done one closes.
        let failed = CloseEvent::Saved(false);
        assert_eq!(
            close_step(Some(Closing::Asking), failed),
            (Some(Closing::Asking), Nothing)
        );
        let saved = CloseEvent::Saved(true);
        assert_eq!(
            close_step(Some(Closing::Asking), saved),
            (Some(Closing::Decided), Close)
        );
        // Don't save closes too, and the close that follows is let through unasked.
        let dont = CloseEvent::DontSave;
        assert_eq!(
            close_step(Some(Closing::Asking), dont),
            (Some(Closing::Decided), Close)
        );
        let next = CloseEvent::Requested { asks: true };
        assert_eq!(
            close_step(Some(Closing::Decided), next),
            (Some(Closing::Decided), Nothing)
        );
        // Cancel drops the question: the next close asks again.
        assert_eq!(
            close_step(Some(Closing::Asking), CloseEvent::Cancel),
            (None, Nothing)
        );
    }

    #[test]
    fn issues_are_capitalized() {
        assert_eq!(capitalize("pontic 15 floats"), "Pontic 15 floats");
        assert_eq!(capitalize(""), "");
    }

    #[test]
    fn bundled_logo_decodes() {
        let logo = logo_image().expect("logo decodes");
        assert_eq!(logo.dimensions(), (512, 512));
    }

    #[test]
    fn connectors_step_uses_pontic_crown_fallback() {
        use dentcraft_case::RestorationKind;
        use dentcraft_design::{ConnectorStatus, Crown, CrownReport};
        use dentcraft_mesh::{Bvh, TriMesh};
        use dentcraft_render::MeshData;

        use crate::connectors_step::ConnectorRowState;
        use crate::loader::Loaded;
        use crate::objects::STONE;

        fn box_mesh(min: DVec3, max: DVec3) -> TriMesh {
            let positions = (0..8)
                .map(|i| {
                    DVec3::new(
                        if i & 1 == 0 { min.x } else { max.x },
                        if (i >> 1) & 1 == 0 { min.y } else { max.y },
                        if (i >> 2) & 1 == 0 { min.z } else { max.z },
                    )
                })
                .collect();
            let quads = [
                [0, 2, 3, 1],
                [4, 5, 7, 6],
                [0, 1, 5, 4],
                [2, 6, 7, 3],
                [0, 4, 6, 2],
                [1, 3, 7, 5],
            ];
            let triangles = quads
                .iter()
                .flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]])
                .collect();
            TriMesh::new(positions, triangles)
        }

        let jaw = TriMesh::new(
            vec![
                DVec3::new(-20.0, -20.0, 0.0),
                DVec3::new(20.0, -20.0, 0.0),
                DVec3::new(20.0, 20.0, 0.0),
                DVec3::new(-20.0, 20.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let objects = vec![SceneObject {
            id: MeshId(1),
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
                mesh: jaw,
            })),
        }];

        let t14 = Fdi::new(14).unwrap();
        let t15 = Fdi::new(15).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut case = Case::new("bridge-14-15-16");
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t15, RestorationKind::Pontic);
        case.set_unit(t16, RestorationKind::Crown);

        let report = CrownReport {
            min_thickness: 0.6,
            thickened_area: 0.0,
            max_thickening: 0.0,
        };
        let crown_14 = Arc::new(Crown {
            mesh: box_mesh(DVec3::new(-9.0, -3.0, -3.0), DVec3::new(-3.0, 3.0, 3.0)),
            margin_vertices: Vec::new(),
            report,
        });
        let pontic_15 = Arc::new(Crown {
            mesh: box_mesh(DVec3::new(-4.0, -3.0, -3.0), DVec3::new(4.0, 3.0, 3.0)),
            margin_vertices: Vec::new(),
            report: CrownReport {
                min_thickness: 0.0,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let crown_16 = Arc::new(Crown {
            mesh: box_mesh(DVec3::new(3.0, -3.0, -3.0), DVec3::new(9.0, 3.0, 3.0)),
            margin_vertices: Vec::new(),
            report,
        });

        let mut anatomy = AnatomyStep::new(None, LibrarySource::default());
        anatomy.set_built_for_test(&case, t14, crown_14, false);
        anatomy.set_built_for_test(&case, t16, crown_16, false);
        let mut pontic = PonticStep::new(None);
        let contacts = ContactsStep::new(None);
        let mut connectors = ConnectorsStep::new(None);

        // Before the pontic base is built, both connectors report unavailable pontic geometry.
        connectors.update(&case, |tooth| {
            resolve_unit_crown(&case, &objects, &anatomy, &pontic, &contacts, tooth)
        });
        let before = connectors.card(&case);
        assert_eq!(before.rows.len(), 2);
        assert!(
            before
                .rows
                .iter()
                .all(|r| r.state == ConnectorRowState::Unavailable)
        );

        // Once the pontic base is built, ConnectorsStep resolves the pontic crown and measures
        // both bridge connectors.
        let neighbours = pontic_step::neighbour_anchors(&case, &anatomy, t15);
        pontic.set_built_for_test(&case, &objects, t15, &neighbours, pontic_15);
        for _ in 0..1_000 {
            connectors.update(&case, |tooth| {
                resolve_unit_crown(&case, &objects, &anatomy, &pontic, &contacts, tooth)
            });
            if !connectors.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let after = connectors.card(&case);
        assert_eq!(after.error, None);
        assert_eq!(after.rows.len(), 2);
        for row in &after.rows {
            assert_eq!(
                row.state,
                ConnectorRowState::Measured(ConnectorStatus::Ok),
                "connector {}-{} was not measured via pontic fallback: {:?}",
                row.connector.a,
                row.connector.b,
                row.note
            );
            assert!(
                row.area_mm2
                    .is_some_and(|a| a >= case.material.min_connector_area)
            );
        }
    }

    /// Drives one `AutoDesign` tooth through `navigate_session_to_step` and `AutoDesign::poll`,
    /// returning the visited steps in order.
    fn drive_auto_design_tooth(session: &mut Session, tooth: Fdi) -> Vec<StepId> {
        let mut run = crate::auto_design::AutoDesign::start(tooth, false, false, false);
        let has_anatomy_step = session
            .steps()
            .iter()
            .any(|s| s.id == StepId::Anatomy && s.teeth.contains(&tooth));
        let has_contacts_step = session
            .steps()
            .iter()
            .any(|s| s.id == StepId::Occlusion && s.teeth.contains(&tooth));
        let mut visited = Vec::new();
        for _ in 0..32 {
            let current_step = session.current().map(|s| s.id);
            let decision = run.poll(crate::auto_design::Snapshot {
                current_step,
                busy: false,
                ready: current_step == Some(run.stage.step()),
                failed: false,
                has_anatomy_step,
                has_contacts_step,
            });
            match decision {
                crate::auto_design::Decision::GoTo(step) => {
                    navigate_session_to_step(session, step);
                    visited.push(step);
                }
                crate::auto_design::Decision::Finish => return visited,
                crate::auto_design::Decision::Wait => {}
                crate::auto_design::Decision::Abort => panic!("unexpected abort"),
            }
        }
        panic!("auto-design hung without finishing");
    }

    #[test]
    fn go_to_step_re_running_auto_design_after_jumping_back_to_margin_lands_on_occlusion() {
        use dentcraft_case::RestorationKind;
        use dentcraft_workflow::StepStatus;

        let mut case = Case::new("rerun");
        let tooth = Fdi::new(36).unwrap();
        case.set_unit(tooth, RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::Margin {
            session.complete_working().unwrap();
        }
        let margin_idx = session.current_index();
        let finish_idx = session
            .steps()
            .iter()
            .position(|s| s.id == StepId::Finish)
            .unwrap();

        // First automatic design run lands on Occlusion; Finish stays Pending.
        let visited_first = drive_auto_design_tooth(&mut session, tooth);
        handle_auto_design_finish(&mut session, true);
        assert_eq!(
            visited_first,
            vec![
                StepId::InsertionAxis,
                StepId::InnerSurface,
                StepId::Anatomy,
                StepId::Occlusion
            ]
        );
        assert_eq!(session.current().unwrap().id, StepId::Occlusion);
        assert_eq!(session.status(finish_idx), StepStatus::Pending);

        // Jump back to Margin directly, then run automatic design again.
        session.go_to(margin_idx).unwrap();
        assert_eq!(session.current().unwrap().id, StepId::Margin);
        let visited_second = drive_auto_design_tooth(&mut session, tooth);
        handle_auto_design_finish(&mut session, true);
        assert_eq!(
            visited_second,
            vec![
                StepId::InsertionAxis,
                StepId::InnerSurface,
                StepId::Anatomy,
                StepId::Occlusion
            ]
        );
        assert_eq!(session.current().unwrap().id, StepId::Occlusion);
        assert_eq!(
            session.status(finish_idx),
            StepStatus::Pending,
            "later steps must not be falsely completed"
        );

        // Even if Occlusion was already Done before jumping back to Margin, re-running keeps
        // Margin..Anatomy Done and lands on Occlusion so Next proceeds to Finish.
        session.complete_working().unwrap();
        assert_eq!(session.current().unwrap().id, StepId::Finish);
        session.go_to(margin_idx).unwrap();
        let visited_third = drive_auto_design_tooth(&mut session, tooth);
        handle_auto_design_finish(&mut session, true);
        assert_eq!(
            visited_third,
            vec![
                StepId::InsertionAxis,
                StepId::InnerSurface,
                StepId::Anatomy,
                StepId::Occlusion
            ]
        );
        assert_eq!(session.current().unwrap().id, StepId::Occlusion);
        assert_eq!(session.status(margin_idx), StepStatus::Done);
        assert_eq!(session.status(finish_idx), StepStatus::Pending);
        session.complete_working().unwrap();
        assert_eq!(session.current().unwrap().id, StepId::Finish);
    }

    #[test]
    fn guided_multi_tooth_auto_design_runs_all_teeth_before_landing_on_check() {
        use dentcraft_case::RestorationKind;
        use dentcraft_workflow::StepStatus;

        let t14 = Fdi::new(14).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut case = Case::new("two-crowns");
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t16, RestorationKind::Crown);
        let mut session = Session::for_case(&case);
        while session.current().unwrap().id != StepId::Margin {
            session.complete_working().unwrap();
        }

        // Only tooth 14 has a margin: Guided must not start auto-design yet, and Next must move
        // to the untraced tooth 16 instead of completing Margin.
        let ring = vec![DVec3::ZERO, DVec3::X, DVec3::Y];
        case.design.teeth.entry(t14).or_default().margin = Some(ring.clone());
        assert!(auto_design_teeth(&case, &session, Some(t14), true).is_empty());
        assert_eq!(next_untraced_margin_tooth(&case, &session), Some(t16));

        // Once tooth 16 also has a margin, Guided runs automatic design over both teeth in order
        // before landing on Occlusion (Check) with Finish still Pending.
        case.design.teeth.entry(t16).or_default().margin = Some(ring);
        assert_eq!(next_untraced_margin_tooth(&case, &session), None);
        let teeth = auto_design_teeth(&case, &session, Some(t14), true);
        assert_eq!(teeth, vec![t16, t14]);

        let mut designed = Vec::new();
        for tooth in teeth {
            let steps = drive_auto_design_tooth(&mut session, tooth);
            assert_eq!(
                steps,
                vec![
                    StepId::InsertionAxis,
                    StepId::InnerSurface,
                    StepId::Anatomy,
                    StepId::Occlusion
                ]
            );
            designed.push(tooth);
        }
        handle_auto_design_finish(&mut session, true);
        assert_eq!(designed, vec![t16, t14]);
        assert_eq!(session.current().unwrap().id, StepId::Occlusion);
        let finish_idx = session
            .steps()
            .iter()
            .position(|s| s.id == StepId::Finish)
            .unwrap();
        assert_eq!(session.status(finish_idx), StepStatus::Pending);
    }

    #[test]
    fn guided_hides_opposite_arch_on_prep_steps_without_touching_visibility() {
        use dentcraft_case::{Arch, RestorationKind};
        use dentcraft_render::Camera;

        let t16 = Fdi::new(16).unwrap();
        let t46 = Fdi::new(46).unwrap();
        let mut case = Case::new("upper-and-lower");
        case.set_unit(t16, RestorationKind::Crown);
        case.set_unit(t46, RestorationKind::Crown);

        // Camera looking straight up/down with auto_hide disabled so the camera rule returns None.
        let camera = Camera::default();
        assert_eq!(
            hidden_arch_for_frame(false, Some(StepId::Margin), Some(t46), false, &camera),
            None
        );

        // In Guided mode on Margin, InsertionAxis, and InnerSurface, tooth 46 (lower) hides the
        // upper arch regardless of camera angle or auto_hide setting.
        for step in [StepId::Margin, StepId::InsertionAxis, StepId::InnerSurface] {
            let hidden = hidden_arch_for_frame(true, Some(step), Some(t46), false, &camera);
            assert_eq!(hidden, Some(Arch::Upper), "{step:?} on tooth 46");
            let hidden_upper = hidden_arch_for_frame(true, Some(step), Some(t16), false, &camera);
            assert_eq!(hidden_upper, Some(Arch::Lower), "{step:?} on tooth 16");
        }

        // Not on Occlusion & contacts (or Anatomy): falls back to the camera rule.
        assert_eq!(
            hidden_arch_for_frame(true, Some(StepId::Occlusion), Some(t46), false, &camera),
            None
        );

        // Applying `hidden_arch` only updates the per-frame `auto_hidden` flag; user `visible`
        // choices stay untouched.
        let mut upper = SceneObject {
            id: MeshId(1),
            name: "upper".into(),
            path: PathBuf::from("upper.stl"),
            role: ScanRole::Upper,
            color: objects::STONE,
            visible: true,
            opacity: 1.0,
            auto_hidden: false,
            state: ObjectState::Loading,
        };
        let mut lower = SceneObject {
            id: MeshId(2),
            name: "lower".into(),
            path: PathBuf::from("lower.stl"),
            role: ScanRole::Lower,
            color: objects::STONE,
            visible: true,
            opacity: 1.0,
            auto_hidden: false,
            state: ObjectState::Loading,
        };
        let hidden = hidden_arch_for_frame(true, Some(StepId::Margin), Some(t46), false, &camera);
        for obj in [&mut upper, &mut lower] {
            obj.auto_hidden = hidden.is_some() && design_objects::role_arch(obj.role) == hidden;
        }
        assert!(upper.auto_hidden && upper.visible);
        assert!(!lower.auto_hidden && lower.visible);
        assert!(!upper.shown() && lower.shown());
    }

    fn test_scan(id: u64, role: ScanRole, visible: bool, opacity: f32) -> SceneObject {
        SceneObject {
            id: MeshId(id),
            name: format!("scan-{id}"),
            path: PathBuf::from(format!("scan-{id}.stl")),
            role,
            color: objects::STONE,
            visible,
            opacity,
            auto_hidden: false,
            state: ObjectState::Loading,
        }
    }

    #[test]
    fn step_view_sets_opposite_jaw_visibility_per_step() {
        use dentcraft_case::Arch;

        let t46 = Fdi::new(46).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut objects = vec![
            test_scan(1, ScanRole::Upper, true, 1.0),
            test_scan(2, ScanRole::Lower, true, 1.0),
            test_scan(3, ScanRole::Bite, true, 1.0),
        ];
        let mut view = StepView::default();

        // Before Margin (Scans / Orient): opposite jaw is left alone.
        for step in [StepId::Scans, StepId::Orient] {
            view.sync(Some(step), Some(t46), &mut objects);
            assert!(objects[0].visible && (objects[0].opacity - 1.0).abs() < 1e-6);
            assert!(objects[1].visible && (objects[1].opacity - 1.0).abs() < 1e-6);
            assert!(objects[2].visible);
            assert_eq!(view.hidden_arch(&objects), None);
        }

        // Margin through Anatomy (and PonticBase) on lower tooth 46: upper jaw is hidden.
        for step in [
            StepId::Margin,
            StepId::InsertionAxis,
            StepId::InnerSurface,
            StepId::Anatomy,
            StepId::PonticBase,
        ] {
            view.sync(Some(step), Some(t46), &mut objects);
            assert!(!objects[0].visible, "{step:?} hides upper jaw");
            assert!(objects[1].visible, "{step:?} keeps lower jaw");
            assert!(objects[2].visible, "{step:?} leaves bite scan alone");
            assert_eq!(view.hidden_arch(&objects), Some(Arch::Upper));
        }

        // Contacts (Occlusion) on lower tooth 46: upper jaw is shown faded.
        view.sync(Some(StepId::Occlusion), Some(t46), &mut objects);
        assert!(objects[0].visible, "Contacts shows opposite jaw faded");
        assert!(
            (objects[0].opacity - CONTACTS_OPPOSITE_OPACITY).abs() < 1e-6,
            "got {}",
            objects[0].opacity
        );
        assert!(objects[1].visible && (objects[1].opacity - 1.0).abs() < 1e-6);
        assert_eq!(view.hidden_arch(&objects), None);

        // Export (Finish): restores the user's previous visibility.
        view.sync(Some(StepId::Finish), None, &mut objects);
        assert!(objects[0].visible && (objects[0].opacity - 1.0).abs() < 1e-6);
        assert!(objects[1].visible && (objects[1].opacity - 1.0).abs() < 1e-6);
        assert_eq!(view.hidden_arch(&objects), None);

        // Same rule works in the opposite direction for an upper tooth (16 -> lower hidden/faded).
        view.sync(Some(StepId::Margin), Some(t16), &mut objects);
        assert!(objects[0].visible && !objects[1].visible);
        assert_eq!(view.hidden_arch(&objects), Some(Arch::Lower));
        view.sync(Some(StepId::Occlusion), Some(t16), &mut objects);
        assert!(
            objects[1].visible && (objects[1].opacity - CONTACTS_OPPOSITE_OPACITY).abs() < 1e-6
        );
        view.sync(Some(StepId::Finish), None, &mut objects);
        assert!(objects[1].visible && (objects[1].opacity - 1.0).abs() < 1e-6);
    }

    #[test]
    fn step_view_keeps_user_override_for_step_and_restores_on_leave() {
        let t46 = Fdi::new(46).unwrap();
        let t36 = Fdi::new(36).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut objects = vec![
            test_scan(1, ScanRole::Upper, true, 1.0),
            test_scan(2, ScanRole::Lower, true, 1.0),
        ];
        let mut view = StepView::default();

        // Enter Margin on 46: upper is hidden automatically.
        view.sync(Some(StepId::Margin), Some(t46), &mut objects);
        assert!(!objects[0].visible);

        // User turns upper back on in Margin: choice is kept for Margin (including another tooth
        // on the same arch) and never fought on later frames.
        objects[0].visible = true;
        view.record_user_scan_change(objects[0].id);
        view.sync(Some(StepId::Margin), Some(t46), &mut objects);
        assert!(objects[0].visible);
        assert_eq!(view.hidden_arch(&objects), None);
        view.sync(Some(StepId::Margin), Some(t36), &mut objects);
        assert!(objects[0].visible, "same step and arch keeps user override");

        // Switching to a tooth on the other arch restores upper and hides lower.
        view.sync(Some(StepId::Margin), Some(t16), &mut objects);
        assert!(objects[0].visible && !objects[1].visible);

        // Enter Contacts on 46: upper becomes faded; user overrides it to hidden.
        view.sync(Some(StepId::Occlusion), Some(t46), &mut objects);
        assert!(
            objects[0].visible && (objects[0].opacity - CONTACTS_OPPOSITE_OPACITY).abs() < 1e-6
        );
        assert!(objects[1].visible);
        objects[0].visible = false;
        view.record_user_role_change(&objects, ScanRole::Upper);
        view.sync(Some(StepId::Occlusion), Some(t46), &mut objects);
        assert!(!objects[0].visible, "override kept while in Contacts");

        // Leaving Contacts for Export restores upper to its previous (visible, 1.0) state.
        view.sync(Some(StepId::Finish), None, &mut objects);
        assert!(objects[0].visible && (objects[0].opacity - 1.0).abs() < 1e-6);

        // Same for an opacity override in Contacts: kept in Contacts, restored on leave.
        view.sync(Some(StepId::Occlusion), Some(t46), &mut objects);
        objects[0].opacity = 0.85;
        view.record_user_scan_change(objects[0].id);
        view.sync(Some(StepId::Occlusion), Some(t46), &mut objects);
        assert!((objects[0].opacity - 0.85).abs() < 1e-6);
        view.sync(Some(StepId::Finish), None, &mut objects);
        assert!((objects[0].opacity - 1.0).abs() < 1e-6);
    }

    #[test]
    fn step_view_saved_visibility_and_cli_hide_win_over_automatic_view() {
        let t46 = Fdi::new(46).unwrap();
        let t16 = Fdi::new(16).unwrap();

        // 1. Saved / pre-existing hidden visibility in the case wins over Contacts fade and
        // restores to hidden when leaving.
        let mut objects = vec![
            test_scan(1, ScanRole::Upper, false, 1.0),
            test_scan(2, ScanRole::Lower, true, 1.0),
        ];
        let mut view = StepView::default();
        view.sync(Some(StepId::Margin), Some(t46), &mut objects);
        assert!(!objects[0].visible);
        view.sync(Some(StepId::Occlusion), Some(t46), &mut objects);
        assert!(
            !objects[0].visible,
            "Contacts must not unhide a scan that was already hidden"
        );
        // Even if the user temporarily shows it in Contacts, leaving restores it to hidden.
        objects[0].visible = true;
        view.record_user_scan_change(objects[0].id);
        view.sync(Some(StepId::Occlusion), Some(t46), &mut objects);
        assert!(objects[0].visible);
        view.sync(Some(StepId::Finish), None, &mut objects);
        assert!(!objects[0].visible);

        // 2. Pre-existing lower opacity is preserved (never brightened) in Contacts and restored.
        let mut faded = vec![
            test_scan(1, ScanRole::Upper, true, 0.15),
            test_scan(2, ScanRole::Lower, true, 1.0),
        ];
        let mut view = StepView::default();
        view.sync(Some(StepId::Occlusion), Some(t46), &mut faded);
        assert!(faded[0].visible && (faded[0].opacity - 0.15).abs() < 1e-6);
        view.sync(Some(StepId::Finish), None, &mut faded);
        assert!(faded[0].visible && (faded[0].opacity - 0.15).abs() < 1e-6);

        // 3. Command-line `--hide upper` wins over automatic step visibility across all steps.
        let mut cli_objects = vec![
            test_scan(1, ScanRole::Upper, false, 1.0),
            test_scan(2, ScanRole::Lower, true, 1.0),
        ];
        let mut cli_view = StepView::default();
        cli_view.set_cli_hidden([ScanRole::Upper]);
        for step in [
            StepId::Margin,
            StepId::Anatomy,
            StepId::Occlusion,
            StepId::Finish,
        ] {
            cli_view.sync(Some(step), Some(t46), &mut cli_objects);
            assert!(!cli_objects[0].visible, "--hide upper wins in {step:?}");
            assert!(cli_objects[1].visible);
        }
        // Working on an upper tooth still hides/restores lower while leaving `--hide upper` alone.
        cli_view.sync(Some(StepId::Margin), Some(t16), &mut cli_objects);
        assert!(!cli_objects[0].visible && !cli_objects[1].visible);
        cli_view.sync(Some(StepId::Finish), None, &mut cli_objects);
        assert!(!cli_objects[0].visible && cli_objects[1].visible);
    }
}
