//! The Finish & export step: every built crown, simplified within 2 µm with its margin locked,
//! written as a binary STL per tooth or bundled into a single/multi-case ZIP archive with open
//! JSON sidecars and optional `+Z` CAM orientation on a worker.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use dentcraft_anatomy::ToothLibrary;
use dentcraft_case::{Case, Fdi, Material, RestorationKind, Unit};
use dentcraft_design::{
    CheckStatus, Crown, InnerSurface, MAX_SIMPLIFY_ERROR_MM, QualityInput, QualityReport,
    SavedCaseBuildOptions, build_saved_case_package, check_restoration, crown_margin_points,
};
use dentcraft_io::{
    ExportCasePackage, ExportParameters, ExportSkippedUnit, ExportUnitMesh, ExportZipOptions,
    ExportZipReport, rotate_mesh, rotation_to_plus_z, write_export_zip,
};
use dentcraft_mesh::{DecimateOptions, TriMesh, decimate};
use eframe::egui;
use glam::DVec3;

/// Largest distance simplification may move the crown's surface, in millimetres.
pub const MAX_ERROR_MM: f64 = MAX_SIMPLIFY_ERROR_MM;

/// A case name made safe for a file name: letters and digits (any script), `-` and `_` stay;
/// runs of anything else become one `_`. An empty result becomes "case".
pub fn sanitize(name: &str) -> String {
    dentcraft_case::sanitize_case_filename(name)
}

/// `<case name>_<FDI>_<kind>.stl`, e.g. "Smith_J_36_crown.stl".
pub fn file_name(case_name: &str, tooth: Fdi, kind: RestorationKind) -> String {
    dentcraft_case::unit_export_file_name(case_name, tooth, kind)
}

/// Suggested ZIP file name for a case: `<case name>.zip`.
pub fn zip_file_name(case_name: &str) -> String {
    format!("{}.zip", sanitize(case_name))
}

/// Gives `path` the `.zip` extension when it has none or another one.
pub fn with_zip_extension(mut path: PathBuf) -> PathBuf {
    let has = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !has {
        path.set_extension("zip");
    }
    path
}

/// One unit of the case in the export list.
#[derive(Clone, Debug)]
pub struct PlanItem {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    /// The unit's current crown; `None` when it is missing or out of date.
    pub crown: Option<Arc<Crown>>,
    /// The unit's current intaglio surface, when available for outer-to-inner thickness checks.
    pub inner: Option<Arc<InnerSurface>>,
    /// The case's margin line for this tooth, when available for margin-fit checks.
    pub case_margin: Option<Vec<DVec3>>,
}

impl PlanItem {
    /// The inner surface, unless it is missing or empty.
    fn usable_inner(&self) -> Option<&InnerSurface> {
        self.inner.as_deref().filter(|s| !s.mesh.is_empty())
    }

    /// The unit is missing the inner surface its quality check needs. A pontic sits on no
    /// preparation, so it has none to miss.
    fn missing_inner(&self) -> bool {
        self.kind.has_preparation() && self.usable_inner().is_none()
    }
}

/// Why a unit with a crown is not exported as it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// Its quality report has failures; some of them may block.
    Failed(QualityReport),
    /// It has no quality report of its current crown, for this reason: never exported.
    Unchecked(String),
}

/// A unit whose export needs the user's confirmation, or is refused.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportIssue {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    pub problem: Problem,
}

impl ExportIssue {
    /// The unit must not be exported, whatever the user answers.
    pub fn is_blocked(&self) -> bool {
        match &self.problem {
            Problem::Failed(report) => report.is_blocked(),
            Problem::Unchecked(_) => true,
        }
    }

    /// One line per failure, for the user.
    pub fn lines(&self) -> Vec<String> {
        match &self.problem {
            Problem::Failed(report) => report
                .checks
                .iter()
                .filter(|c| c.status >= CheckStatus::Fail)
                .map(|c| format!("{}: {}", c.kind.label(), c.detail))
                .collect(),
            Problem::Unchecked(reason) => vec![reason.clone()],
        }
    }
}

/// Every unit of the case along the arch, with its crown when one is built and current.
#[cfg(test)]
pub fn plan(units: &[Unit], crown: impl Fn(Fdi) -> Option<Arc<Crown>>) -> Vec<PlanItem> {
    plan_with_context(units, crown, |_| None, |_| None)
}

/// Every unit of the case along the arch, with its crown, inner surface and case margin.
pub fn plan_with_context(
    units: &[Unit],
    crown: impl Fn(Fdi) -> Option<Arc<Crown>>,
    inner: impl Fn(Fdi) -> Option<Arc<InnerSurface>>,
    case_margin: impl Fn(Fdi) -> Option<Vec<DVec3>>,
) -> Vec<PlanItem> {
    let mut units = units.to_vec();
    units.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));
    units
        .into_iter()
        .map(|u| PlanItem {
            tooth: u.tooth,
            kind: u.kind,
            crown: crown(u.tooth),
            inner: inner(u.tooth),
            case_margin: case_margin(u.tooth),
        })
        .collect()
}

/// Shown for a crown whose inner surface is not available.
const MISSING_INNER: &str = "The inner surface is missing, so the wall thickness cannot be checked \
                             and the crown cannot be exported. Open the Inner surface step for this \
                             tooth to rebuild it, then export again.";

/// Runs pre-export quality checks for a single planned unit. `None` when it has no crown, or no
/// inner surface: without one the thickness floor of the material cannot block the export. A
/// pontic has no preparation, so it is checked as a solid, without an inner surface.
pub fn check_item(item: &PlanItem, material: &Material) -> Option<QualityReport> {
    let crown = item.crown.as_ref()?;
    if item.missing_inner() {
        return None;
    }
    let crown_margin = crown_margin_points(crown);
    let input = QualityInput {
        min_thickness_mm: material.min_wall_thickness,
        min_thickness_floor_mm: material.min_thickness_floor(),
        min_connector_area_mm2: material.min_connector_area,
        inner_surface: item.usable_inner().map(|inner| &inner.mesh),
        restoration_margin: (!crown_margin.is_empty()).then_some(crown_margin.as_slice()),
        case_margin: item.case_margin.as_deref(),
        ..QualityInput::default()
    };
    Some(check_restoration(&crown.mesh, &input))
}

/// Runs pre-export quality checks for every ready unit in `items`.
pub fn check_items_sync(items: &[PlanItem], material: &Material) -> BTreeMap<Fdi, QualityReport> {
    let mut out = BTreeMap::new();
    for item in items {
        if let Some(report) = check_item(item, material) {
            out.insert(item.tooth, report);
        }
    }
    out
}

/// Simplification that keeps every margin vertex exactly where it is.
pub fn simplify_options(crown: &Crown) -> DecimateOptions {
    let mut locked = vec![false; crown.mesh.positions.len()];
    for &v in &crown.margin_vertices {
        if let Some(slot) = locked.get_mut(v as usize) {
            *slot = true;
        }
    }
    DecimateOptions {
        max_error: MAX_ERROR_MM,
        target_triangles: None,
        locked: Some(locked),
        keep_boundary: true,
    }
}

/// Returns the crown's mesh, simplified when asked.
fn prepare_crown_mesh(crown: &Crown, simplify: bool) -> Result<TriMesh, String> {
    if simplify {
        decimate(&crown.mesh, &simplify_options(crown))
            .map(|(m, _)| m)
            .map_err(|e| format!("Simplify failed: {e:?}"))
    } else {
        Ok(crown.mesh.clone())
    }
}

/// A crown written to disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub path: PathBuf,
    pub bytes: u64,
    pub triangles: usize,
}

/// Simplifies `crown` when asked and writes it to `path` as binary STL.
pub fn write_crown(crown: &Crown, path: &Path, simplify: bool) -> Result<Written, String> {
    write_crown_oriented(crown, path, simplify, None)
}

/// Simplifies `crown` when asked, optionally rotates its insertion `axis_to_z` onto `+Z`, and
/// writes it to `path` as binary STL.
pub fn write_crown_oriented(
    crown: &Crown,
    path: &Path,
    simplify: bool,
    axis_to_z: Option<DVec3>,
) -> Result<Written, String> {
    let mut mesh = prepare_crown_mesh(crown, simplify)?;
    if let Some(axis) = axis_to_z {
        mesh = rotate_mesh(&mesh, rotation_to_plus_z(axis));
    }
    dentcraft_io::save_mesh(path, &mesh).map_err(|e| format!("Write failed: {e}"))?;
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    Ok(Written {
        path: path.to_owned(),
        bytes,
        triangles: mesh.triangle_count(),
    })
}

/// Builds an [`ExportCasePackage`] from an open case and its already-built [`PlanItem`]s.
///
/// Any unit without a crown (including pontics, which have no geometry yet) is recorded in
/// [`ExportCasePackage::skipped`] so export reports and UI warn the user instead of dropping it
/// silently.
pub fn build_open_case_package(
    case: &Case,
    items: &[PlanItem],
    simplify: bool,
) -> Result<ExportCasePackage, String> {
    let mut units = Vec::new();
    let mut skipped = Vec::new();
    for item in items {
        let Some(crown) = item.crown.as_ref() else {
            let reason = if item.kind.has_preparation() {
                "no crown built"
            } else {
                "pontic geometry is not yet supported"
            };
            skipped.push(ExportSkippedUnit {
                case_name: case.name.clone(),
                tooth: item.tooth,
                kind: item.kind,
                reason: reason.to_owned(),
            });
            continue;
        };
        let mesh = prepare_crown_mesh(crown, simplify)?;
        let td = case.design.teeth.get(&item.tooth);
        let insertion_axis = td
            .and_then(|t| t.insertion_axis)
            .and_then(|a| a.try_normalize())
            .unwrap_or(DVec3::Z);
        let margin = td.and_then(|t| t.margin.clone());
        let parameters =
            ExportParameters::from_case(case, item.tooth, simplify, Some(MAX_ERROR_MM));
        units.push(ExportUnitMesh {
            tooth: item.tooth,
            kind: item.kind,
            mesh,
            insertion_axis,
            parameters,
            margin,
        });
    }
    Ok(ExportCasePackage {
        case_name: case.name.clone(),
        material: case.material.clone(),
        bridges: case.bridges(),
        units,
        skipped,
    })
}

/// Writes the open case's ready restorations into one ZIP archive with open JSON sidecars.
pub fn write_case_zip(
    zip_path: &Path,
    case: &Case,
    items: &[PlanItem],
    simplify: bool,
    axis_z: bool,
) -> Result<ExportZipReport, String> {
    let package = build_open_case_package(case, items, simplify)?;
    write_export_zip(zip_path, &[package], ExportZipOptions { axis_z })
        .map_err(|e| format!("ZIP export failed: {e}"))
}

/// Shown when the open case's own file was also picked for the multi-case ZIP.
pub const OPEN_CASE_LEFT_OUT: &str =
    "The open case's own file was left out: the open case is already in the ZIP";

/// Removes the open case's own file from `files`; `true` when it was there.
fn leave_out_open_case(files: &mut Vec<PathBuf>, open_path: &Path) -> bool {
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let open = canonical(open_path);
    let before = files.len();
    files.retain(|f| canonical(f) != open);
    files.len() < before
}

/// Writes one or more ready cases (an optional open case plus saved `.dentcraft` files) into a
/// single ZIP archive with open JSON sidecars. Returns the package index of the open case (when
/// included) alongside the export report.
fn write_multi_case_zip(
    zip_path: &Path,
    open_case: Option<(&Case, &[PlanItem])>,
    extra_case_files: &[PathBuf],
    library: Option<&ToothLibrary>,
    build_options: SavedCaseBuildOptions,
    axis_z: bool,
    on_progress: impl Fn(String),
) -> Result<(Option<usize>, ExportZipReport), String> {
    let mut packages = Vec::new();
    let mut open_case_index = None;
    if let Some((case, items)) = open_case {
        on_progress(format!("Preparing {}\u{2026}", case.name));
        let pkg = build_open_case_package(case, items, build_options.simplify)?;
        if !pkg.units.is_empty() {
            open_case_index = Some(packages.len());
            packages.push(pkg);
        }
    }
    let total = extra_case_files.len();
    for (idx, path) in extra_case_files.iter().enumerate() {
        let label = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        on_progress(format!("Building {label}\u{2026} {}/{total}", idx + 1));
        packages.push(build_saved_case_package(path, library, &build_options)?);
    }
    on_progress("Writing ZIP\u{2026}".to_owned());
    let report = write_export_zip(zip_path, &packages, ExportZipOptions { axis_z })
        .map_err(|e| format!("ZIP export failed: {e}"))?;
    Ok((open_case_index, report))
}

/// "512 B", "84.1 kB", "1.25 MB".
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} kB", bytes as f64 / 1e3)
    } else {
        format!("{:.2} MB", bytes as f64 / 1e6)
    }
}

/// Opens `dir` in the system's file browser.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(dir)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Cannot open {}: {e}", dir.display()))
}

/// One unit's export: what was written and the crown it came from (`None` for ZIP entries), or
/// the error.
type UnitOutcome = Result<(Written, Option<Arc<Crown>>), String>;

struct ZipOutcome {
    open_case_index: Option<usize>,
    result: Result<ExportZipReport, String>,
}

enum Message {
    Progress(String),
    /// A written STL and the crown it came from (`None` for ZIP entries).
    Done(Fdi, UnitOutcome),
    ZipDone(ZipOutcome),
    /// The worker stopped early; these teeth get the error unless they already have a result.
    Crashed(Vec<Fdi>, String),
    Finished,
}

/// The quality check of one generation: its reports, or why there are none.
struct CheckMessage(u64, Result<BTreeMap<Fdi, QualityReport>, String>);

struct SnapshotItem {
    tooth: Fdi,
    crown: Arc<Crown>,
    inner: Option<Arc<InnerSurface>>,
    case_margin: Option<Vec<DVec3>>,
}

struct CheckedSnapshot {
    min_wall_bits: u64,
    floor_bits: Option<u64>,
    min_connector_bits: u64,
    items: Vec<SnapshotItem>,
}

impl CheckedSnapshot {
    fn from_plan(items: &[PlanItem], material: &Material) -> Self {
        Self {
            min_wall_bits: material.min_wall_thickness.to_bits(),
            floor_bits: material.min_thickness_floor().map(f64::to_bits),
            min_connector_bits: material.min_connector_area.to_bits(),
            items: items
                .iter()
                .filter_map(|i| {
                    let crown = i.crown.clone()?;
                    Some(SnapshotItem {
                        tooth: i.tooth,
                        crown,
                        inner: i.inner.clone(),
                        case_margin: i.case_margin.clone(),
                    })
                })
                .collect(),
        }
    }

    fn matches(&self, items: &[PlanItem], material: &Material) -> bool {
        if self.min_wall_bits != material.min_wall_thickness.to_bits()
            || self.floor_bits != material.min_thickness_floor().map(f64::to_bits)
            || self.min_connector_bits != material.min_connector_area.to_bits()
        {
            return false;
        }
        let mut ready = items.iter().filter(|i| i.crown.is_some());
        for snap in &self.items {
            let Some(item) = ready.next() else {
                return false;
            };
            let Some(crown) = item.crown.as_ref() else {
                return false;
            };
            let inner_eq = match (&snap.inner, &item.inner) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if snap.tooth != item.tooth
                || !Arc::ptr_eq(&snap.crown, crown)
                || !inner_eq
                || snap.case_margin != item.case_margin
            {
                return false;
            }
        }
        ready.next().is_none()
    }
}

/// The finished export: where it went and how much it wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub dir: PathBuf,
    pub files: usize,
    pub bytes: u64,
    pub failed: usize,
    /// Output ZIP archive path when the export wrote a ZIP.
    pub zip: Option<PathBuf>,
}

impl Summary {
    pub fn line(&self) -> String {
        if let Some(zip) = &self.zip {
            let name = zip
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| zip.display().to_string());
            let es = if self.files == 1 { "" } else { "es" };
            let mut text = format!(
                "Wrote {name} ({} mesh{es}, {})",
                self.files,
                format_bytes(self.bytes)
            );
            if self.failed > 0 {
                text.push_str(&format!(" \u{b7} {} failed", self.failed));
            }
            return text;
        }
        let s = if self.files == 1 { "" } else { "s" };
        let mut text = format!("Wrote {} file{s}, {}", self.files, format_bytes(self.bytes));
        if self.failed > 0 {
            text.push_str(&format!(" \u{b7} {} failed", self.failed));
        }
        text
    }
}

/// One row of the step card.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportRow {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    /// Triangles and minimum thickness (mm) of the built crown.
    pub crown: Option<(usize, f64)>,
    /// Pre-export quality check report for this tooth's crown, once computed.
    pub quality: Option<QualityReport>,
    /// Why this tooth's crown has no quality report, once the check is over.
    pub unchecked: Option<String>,
    /// Outcome of the last export of this tooth: triangles and bytes written, or the error.
    pub result: Option<Result<(usize, u64), String>>,
    /// Index of the Anatomy step when it works on this tooth.
    pub anatomy_step: Option<usize>,
}

/// What the Finish & export step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportCard {
    pub rows: Vec<ExportRow>,
    pub simplify: bool,
    pub checking: bool,
    pub has_failures: bool,
    /// A unit is below its material's hard thickness floor: export is refused.
    pub blocked: bool,
    pub axis_z: bool,
    pub busy: Option<String>,
    pub summary: Option<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub folder: Option<PathBuf>,
}

/// The app side of the step: options, quality checks, the export worker and its results.
pub struct ExportStep {
    pub simplify: bool,
    /// Rotate exported meshes so each unit's insertion axis aligns with `+Z` (`(0, 0, 1)`).
    pub axis_z: bool,
    rx: Option<Receiver<Message>>,
    progress: Option<String>,
    results: BTreeMap<Fdi, UnitOutcome>,
    zip_result: Option<ZipOutcome>,
    zip_warnings: Vec<String>,
    zip_error: Option<String>,
    summary: Option<Summary>,
    /// Where the running export writes (folder for STL export, parent folder for ZIP export).
    dir: Option<PathBuf>,
    check_rx: Option<Receiver<CheckMessage>>,
    check_gen: u64,
    checked_snapshot: Option<CheckedSnapshot>,
    reports: BTreeMap<Fdi, QualityReport>,
    /// Why the last check gave no reports.
    check_error: Option<String>,
    /// The check the worker runs: [`check_items_sync`], replaced in tests.
    check: fn(&[PlanItem], &Material) -> BTreeMap<Fdi, QualityReport>,
    /// Target ZIP path while a ZIP export runs.
    zip_target: Option<PathBuf>,
    repaint: Option<egui::Context>,
}

impl ExportStep {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        Self {
            simplify: true,
            axis_z: false,
            rx: None,
            progress: None,
            results: BTreeMap::new(),
            zip_result: None,
            zip_warnings: Vec::new(),
            zip_error: None,
            summary: None,
            dir: None,
            check_rx: None,
            check_gen: 0,
            checked_snapshot: None,
            reports: BTreeMap::new(),
            check_error: None,
            check: check_items_sync,
            zip_target: None,
            repaint,
        }
    }

    /// Forgets the open case's results.
    pub fn reset(&mut self) {
        let simplify = self.simplify;
        let axis_z = self.axis_z;
        *self = Self::new(self.repaint.take());
        self.simplify = simplify;
        self.axis_z = axis_z;
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub fn checking(&self) -> bool {
        self.check_rx.is_some()
    }

    /// Starts background quality checks whenever the ready crowns, margins or material change.
    pub fn ensure_checked(&mut self, items: &[PlanItem], material: &Material) {
        if self
            .checked_snapshot
            .as_ref()
            .is_some_and(|s| s.matches(items, material))
        {
            return;
        }
        let snapshot = CheckedSnapshot::from_plan(items, material);
        self.reports.clear();
        self.check_error = None;
        self.check_gen = self.check_gen.wrapping_add(1);
        let generation = self.check_gen;
        if snapshot.items.is_empty() {
            self.check_rx = None;
            self.checked_snapshot = Some(snapshot);
            return;
        }
        self.checked_snapshot = Some(snapshot);
        let items_owned: Vec<PlanItem> = items
            .iter()
            .filter(|i| i.crown.is_some())
            .cloned()
            .collect();
        let material_owned = material.clone();
        let (tx, rx) = channel();
        self.check_rx = Some(rx);
        let repaint = self.repaint.clone();
        let check = self.check;
        crate::crash::spawn_worker(
            "quality-check",
            move || check(&items_owned, &material_owned),
            move |result| {
                let _ = tx.send(CheckMessage(generation, result));
                if let Some(ctx) = &repaint {
                    ctx.request_repaint();
                }
            },
        );
    }

    /// Ensures quality reports are up to date right now (used right before export): waits for the
    /// worker, and repeats a check that failed.
    pub fn ensure_checked_sync(
        &mut self,
        items: &[PlanItem],
        material: &Material,
    ) -> &BTreeMap<Fdi, QualityReport> {
        if self.check_error.is_some() {
            self.checked_snapshot = None;
        }
        self.ensure_checked(items, material);
        if let Some(rx) = self.check_rx.take()
            && let Ok(message) = rx.recv()
        {
            self.take_check(message);
        }
        &self.reports
    }

    fn take_check(&mut self, CheckMessage(generation, result): CheckMessage) {
        if generation != self.check_gen {
            return;
        }
        match result {
            Ok(reports) => self.reports = reports,
            Err(e) => self.check_error = Some(e),
        }
    }

    /// What keeps `item` from being exported as it is, by the reports at hand.
    fn problem(&self, item: &PlanItem) -> Option<Problem> {
        item.crown.as_ref()?;
        if item.missing_inner() {
            return Some(Problem::Unchecked(MISSING_INNER.to_owned()));
        }
        match self.reports.get(&item.tooth) {
            Some(report) => report
                .has_failures()
                .then(|| Problem::Failed(report.clone())),
            None => {
                let mut text =
                    "The quality check did not finish, so the crown cannot be exported. \
                                Export again to repeat the check."
                        .to_owned();
                if let Some(e) = &self.check_error {
                    text.push(' ');
                    text.push_str(e);
                }
                Some(Problem::Unchecked(text))
            }
        }
    }

    /// Every ready item in `items` that failed a quality check or has no report of its current
    /// crown, margin, inner surface and material.
    pub fn issues(&self, items: &[PlanItem], material: &Material) -> Vec<ExportIssue> {
        let current = !self.checking()
            && self
                .checked_snapshot
                .as_ref()
                .is_some_and(|s| s.matches(items, material));
        items
            .iter()
            .filter(|i| i.crown.is_some())
            .filter_map(|i| {
                let problem = if current {
                    self.problem(i)?
                } else {
                    Problem::Unchecked(
                        "The crown has not been checked since its last change, so it cannot be \
                         exported. Export again to check it."
                            .to_owned(),
                    )
                };
                Some(ExportIssue {
                    tooth: i.tooth,
                    kind: i.kind,
                    problem,
                })
            })
            .collect()
    }

    /// Writes every ready crown of `items` into `dir` on a worker. Refused, with nothing written,
    /// while any of them is blocked or has no current quality report.
    pub fn start(&mut self, dir: PathBuf, case: &Case, items: &[PlanItem]) -> Result<(), String> {
        if self.busy() {
            return Err(
                "An export is already running. Wait for it to finish, then export again."
                    .to_owned(),
            );
        }
        let refused: Vec<String> = self
            .issues(items, &case.material)
            .iter()
            .filter(|issue| issue.is_blocked())
            .map(|issue| {
                let (tooth, kind) = (issue.tooth, issue.kind.label());
                format!("{tooth} {kind}: {}", issue.lines().join(" "))
            })
            .collect();
        if !refused.is_empty() {
            return Err(format!("Nothing was exported. {}", refused.join(" ")));
        }
        let axis_z = self.axis_z;
        let jobs: Vec<(Fdi, PathBuf, Arc<Crown>, Option<DVec3>)> = items
            .iter()
            .filter_map(|i| {
                let path = dir.join(file_name(&case.name, i.tooth, i.kind));
                let axis = axis_z.then(|| {
                    case.design
                        .teeth
                        .get(&i.tooth)
                        .and_then(|t| t.insertion_axis)
                        .and_then(|a| a.try_normalize())
                        .unwrap_or(DVec3::Z)
                });
                i.crown.clone().map(|c| (i.tooth, path, c, axis))
            })
            .collect();
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.results.clear();
        self.zip_result = None;
        self.zip_warnings.clear();
        self.zip_error = None;
        self.summary = None;
        self.progress = Some("Starting export\u{2026}".to_owned());
        self.dir = Some(dir);
        self.zip_target = None;
        let simplify = self.simplify;
        let repaint = self.repaint.clone();
        let teeth: Vec<Fdi> = jobs.iter().map(|(tooth, _, _, _)| *tooth).collect();
        let done = tx.clone();
        let poke = move || {
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        };
        let poke_done = poke.clone();
        let work = move || {
            let total = jobs.len();
            for (n, (tooth, path, crown, axis)) in jobs.into_iter().enumerate() {
                let verb = if simplify { "Simplifying" } else { "Writing" };
                let _ = tx.send(Message::Progress(format!(
                    "{verb} {tooth}\u{2026} {}/{total}",
                    n + 1
                )));
                poke();
                let outcome = match axis {
                    Some(a) => write_crown_oriented(&crown, &path, simplify, Some(a)),
                    None => write_crown(&crown, &path, simplify),
                };
                let _ = tx.send(Message::Done(tooth, outcome.map(|w| (w, Some(crown)))));
            }
        };
        crate::crash::spawn_worker("export", work, move |result| {
            if let Err(e) = result {
                let _ = done.send(Message::Crashed(teeth, e));
            }
            let _ = done.send(Message::Finished);
            poke_done();
        });
        Ok(())
    }

    /// Writes the open case's ready restorations into `zip_path` with open JSON sidecars on a
    /// worker thread.
    pub fn start_zip(&mut self, zip_path: PathBuf, case: Case, items: &[PlanItem]) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.results.clear();
        self.zip_result = None;
        self.zip_warnings.clear();
        self.zip_error = None;
        self.summary = None;
        self.progress = Some("Writing ZIP\u{2026}".to_owned());
        self.dir = Some(zip_path.parent().map(Path::to_path_buf).unwrap_or_default());
        self.zip_target = Some(zip_path.clone());
        let simplify = self.simplify;
        let axis_z = self.axis_z;
        let items = items.to_vec();
        let teeth: Vec<Fdi> = items
            .iter()
            .filter(|i| i.crown.is_some())
            .map(|i| i.tooth)
            .collect();
        let repaint = self.repaint.clone();
        let done = tx.clone();
        let poke = move || {
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        };
        let poke_done = poke.clone();
        let work = move || {
            let _ = tx.send(Message::Progress("Packaging ZIP\u{2026}".to_owned()));
            poke();
            let result = write_case_zip(&zip_path, &case, &items, simplify, axis_z);
            let _ = tx.send(Message::ZipDone(ZipOutcome {
                open_case_index: Some(0),
                result,
            }));
        };
        crate::crash::spawn_worker("export-zip", work, move |result| {
            if let Err(e) = result {
                let _ = done.send(Message::Crashed(teeth, e));
            }
            let _ = done.send(Message::Finished);
            poke_done();
        });
    }

    /// Bundles one or more ready `.dentcraft` case files (plus the open case if it has ready
    /// crowns) into one ZIP archive on a worker thread. When the open case goes in, its own file
    /// `open_path` is left out of `extra_case_files`.
    pub fn start_multi_zip(
        &mut self,
        zip_path: PathBuf,
        open_case: Option<(Case, Vec<PlanItem>)>,
        open_path: Option<&Path>,
        extra_case_files: Vec<PathBuf>,
        library: Option<Arc<ToothLibrary>>,
    ) {
        self.start_multi_zip_inner(
            zip_path,
            open_case,
            open_path,
            extra_case_files,
            library,
            None,
        );
    }

    fn start_multi_zip_inner(
        &mut self,
        zip_path: PathBuf,
        open_case: Option<(Case, Vec<PlanItem>)>,
        open_path: Option<&Path>,
        mut extra_case_files: Vec<PathBuf>,
        library: Option<Arc<ToothLibrary>>,
        grid_step_mm: Option<f64>,
    ) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.results.clear();
        self.zip_result = None;
        self.zip_warnings.clear();
        self.zip_error = None;
        self.summary = None;
        self.progress = Some("Preparing cases\u{2026}".to_owned());
        let left_out = open_case.is_some()
            && open_path.is_some_and(|p| leave_out_open_case(&mut extra_case_files, p));
        self.dir = Some(zip_path.parent().map(Path::to_path_buf).unwrap_or_default());
        self.zip_target = Some(zip_path.clone());
        let build_options = SavedCaseBuildOptions {
            simplify: self.simplify,
            grid_step_mm,
        };
        let axis_z = self.axis_z;
        let teeth: Vec<Fdi> = open_case
            .as_ref()
            .map(|(_, items)| {
                items
                    .iter()
                    .filter(|i| i.crown.is_some())
                    .map(|i| i.tooth)
                    .collect()
            })
            .unwrap_or_default();
        let repaint = self.repaint.clone();
        let done = tx.clone();
        let poke = move || {
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        };
        let poke_done = poke.clone();
        let work = move || {
            let open_ref = open_case.as_ref().map(|(c, items)| (c, items.as_slice()));
            match write_multi_case_zip(
                &zip_path,
                open_ref,
                &extra_case_files,
                library.as_deref(),
                build_options,
                axis_z,
                |msg| {
                    let _ = tx.send(Message::Progress(msg));
                    poke();
                },
            ) {
                Ok((open_case_index, mut report)) => {
                    if left_out {
                        report.warnings.push(OPEN_CASE_LEFT_OUT.to_owned());
                    }
                    let _ = tx.send(Message::ZipDone(ZipOutcome {
                        open_case_index,
                        result: Ok(report),
                    }));
                }
                Err(e) => {
                    let _ = tx.send(Message::ZipDone(ZipOutcome {
                        open_case_index: None,
                        result: Err(e),
                    }));
                }
            }
        };
        crate::crash::spawn_worker("export-multi-zip", work, move |result| {
            if let Err(e) = result {
                let _ = done.send(Message::Crashed(teeth, e));
            }
            let _ = done.send(Message::Finished);
            poke_done();
        });
    }

    /// Takes the workers' messages; call once a frame. `true` on the frame the export finishes.
    pub fn update(&mut self) -> bool {
        if let Some(message) = self.check_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.check_rx = None;
            self.take_check(message);
        }
        let Some(rx) = &self.rx else {
            return false;
        };
        let mut finished = false;
        while let Ok(message) = rx.try_recv() {
            match message {
                Message::Progress(text) => self.progress = Some(text),
                Message::Done(tooth, result) => {
                    self.results.insert(tooth, result);
                }
                Message::ZipDone(outcome) => {
                    self.zip_result = Some(outcome);
                }
                Message::Crashed(teeth, e) => {
                    if self.zip_target.is_some() {
                        self.zip_result = Some(ZipOutcome {
                            open_case_index: None,
                            result: Err(e.clone()),
                        });
                    }
                    for tooth in teeth {
                        self.results.entry(tooth).or_insert_with(|| Err(e.clone()));
                    }
                }
                Message::Finished => finished = true,
            }
        }
        if finished {
            self.rx = None;
            self.progress = None;
            let dir = self.dir.take().unwrap_or_default();
            if let Some(zip) = self.zip_target.take() {
                match self.zip_result.take() {
                    Some(ZipOutcome {
                        open_case_index,
                        result: Ok(report),
                    }) => {
                        if let Some(open_idx) = open_case_index {
                            for entry in report.entries.iter().filter(|e| e.case_index == open_idx)
                            {
                                for &tooth in &entry.teeth {
                                    self.results.insert(
                                        tooth,
                                        Ok((
                                            Written {
                                                path: zip.clone(),
                                                bytes: entry.stl_bytes as u64,
                                                triangles: entry.triangles,
                                            },
                                            None,
                                        )),
                                    );
                                }
                            }
                        }
                        for warning in &report.warnings {
                            eprintln!("dentcraft: export warning: {warning}");
                        }
                        self.zip_warnings = report.warnings;
                        self.summary = Some(Summary {
                            dir,
                            files: report.entries.len(),
                            bytes: report.zip_bytes as u64,
                            failed: 0,
                            zip: Some(zip),
                        });
                    }
                    Some(ZipOutcome { result: Err(e), .. }) => {
                        eprintln!("dentcraft: ZIP export failed: {e}");
                        self.zip_error = Some(e);
                        self.summary = Some(Summary {
                            dir,
                            files: 0,
                            bytes: 0,
                            failed: 1,
                            zip: Some(zip),
                        });
                    }
                    None => {}
                }
            } else {
                let written = self.results.values().filter_map(|r| r.as_ref().ok());
                self.summary = Some(Summary {
                    dir,
                    files: written.clone().count(),
                    bytes: written.map(|(w, _)| w.bytes).sum(),
                    failed: self.results.values().filter(|r| r.is_err()).count(),
                    zip: None,
                });
                for (tooth, result) in &self.results {
                    if let Err(e) = result {
                        eprintln!("dentcraft: export of {tooth}: {e}");
                    }
                }
            }
        }
        finished
    }

    /// The last export's summary, once it has finished.
    pub fn summary(&self) -> Option<&Summary> {
        self.summary.as_ref()
    }

    /// The last successfully written STL of `tooth`, only when it came from `crown`.
    pub fn written_for(&self, tooth: Fdi, crown: &Arc<Crown>) -> Option<&Written> {
        self.results
            .get(&tooth)
            .and_then(|r| r.as_ref().ok())
            .filter(|(_, exported)| exported.as_ref().is_some_and(|e| Arc::ptr_eq(e, crown)))
            .map(|(w, _)| w)
    }

    /// The card for `items`; `anatomy_step(tooth)` is the Anatomy step's index for the tooth.
    pub fn card(
        &self,
        items: &[PlanItem],
        anatomy_step: impl Fn(Fdi) -> Option<usize>,
    ) -> ExportCard {
        let has_failures = items.iter().any(|i| {
            i.crown.is_some()
                && self
                    .reports
                    .get(&i.tooth)
                    .is_some_and(QualityReport::has_failures)
        });
        let checked = self.checked_snapshot.is_some() && !self.checking();
        let blocked = items.iter().any(|i| {
            i.crown.is_some()
                && self
                    .reports
                    .get(&i.tooth)
                    .is_some_and(QualityReport::is_blocked)
        });
        ExportCard {
            rows: items
                .iter()
                .map(|i| ExportRow {
                    tooth: i.tooth,
                    kind: i.kind,
                    crown: i
                        .crown
                        .as_ref()
                        .map(|c| (c.mesh.triangle_count(), c.report.min_thickness)),
                    quality: i
                        .crown
                        .as_ref()
                        .and_then(|_| self.reports.get(&i.tooth).cloned()),
                    unchecked: match self.problem(i) {
                        Some(Problem::Unchecked(reason)) if checked => Some(reason),
                        _ => None,
                    },
                    result: self.results.get(&i.tooth).map(|r| {
                        r.as_ref()
                            .map(|(w, _)| (w.triangles, w.bytes))
                            .map_err(Clone::clone)
                    }),
                    anatomy_step: anatomy_step(i.tooth),
                })
                .collect(),
            simplify: self.simplify,
            checking: self.checking(),
            has_failures,
            blocked,
            axis_z: self.axis_z,
            busy: self.progress.clone(),
            summary: self.summary.as_ref().map(Summary::line),
            warnings: self.zip_warnings.clone(),
            error: self.zip_error.clone(),
            folder: self.summary.as_ref().map(|s| s.dir.clone()),
        }
    }
}

/// A crown ready to export, for the tests of the export's users.
#[cfg(test)]
pub(crate) fn ready_item_for_test(tooth: Fdi) -> PlanItem {
    use dentcraft_design::{
        CrownParams, InnerSurfaceParams, StumpParams, auto_placement, build_crown, inner_surface,
        prepared_stump, synthetic::crown_template,
    };
    let die = prepared_stump(&StumpParams {
        segments: 96,
        ..Default::default()
    })
    .unwrap();
    let params = InnerSurfaceParams {
        grid_step: 0.1,
        ..Default::default()
    };
    let inner = inner_surface(&die.mesh, &die.region, &die.margin, die.axis, &params).unwrap();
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
    PlanItem {
        tooth,
        kind: RestorationKind::Crown,
        crown: Some(Arc::new(crown)),
        inner: Some(Arc::new(inner)),
        case_margin: Some(die.margin),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_design::synthetic::{ToothParams, crown_template, prepared_tooth, rounded_box};
    use dentcraft_design::{
        AdaptParams, CrownParams, InnerSurfaceParams, MarginTracer, StumpParams,
        adapt_to_neighbours, auto_placement, build_crown, inner_surface, prepared_stump,
    };
    use dentcraft_mesh::Bvh;

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn test_crown() -> Crown {
        test_crown_with_tilt(0.0).0
    }

    fn test_crown_with_tilt(tilt_deg: f64) -> (Crown, Vec<DVec3>, DVec3) {
        let die = prepared_stump(&StumpParams {
            segments: 96,
            tilt_deg,
            ..Default::default()
        })
        .unwrap();
        let inner = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: 0.1,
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
        (crown, die.margin, die.axis)
    }

    fn wait_export_finished(step: &mut ExportStep) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
        while !step.update() {
            assert!(
                std::time::Instant::now() < deadline,
                "export worker timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn file_names_carry_the_case_tooth_and_kind() {
        assert_eq!(
            file_name("Smith, J. (2026)", t(36), RestorationKind::Crown),
            "Smith_J_2026_36_crown.stl"
        );
        assert_eq!(
            file_name("a/b\\c:d*e?f\"g<h>i|j", t(11), RestorationKind::Veneer),
            "a_b_c_d_e_f_g_h_i_j_11_veneer.stl"
        );
        assert_eq!(sanitize("  "), "case");
        assert_eq!(sanitize(""), "case");
        assert_eq!(sanitize("..."), "case");
        assert_eq!(sanitize("x-ray_01"), "x-ray_01");
        assert_eq!(sanitize("حالة ١"), "حالة_١");
        assert_eq!(zip_file_name("Smith, J."), "Smith_J.zip");
        assert_eq!(
            with_zip_extension(PathBuf::from("out/batch")),
            PathBuf::from("out/batch.zip")
        );
        assert_eq!(
            with_zip_extension(PathBuf::from("out/batch.ZIP")),
            PathBuf::from("out/batch.ZIP")
        );
    }

    #[test]
    fn the_plan_lists_every_unit_along_the_arch_with_its_crown() {
        let crown = Arc::new(Crown {
            mesh: dentcraft_mesh::TriMesh::default(),
            margin_vertices: vec![],
            report: dentcraft_design::CrownReport {
                min_thickness: 0.6,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let units = [
            Unit {
                tooth: t(46),
                kind: RestorationKind::Crown,
            },
            Unit {
                tooth: t(36),
                kind: RestorationKind::Onlay,
            },
            Unit {
                tooth: t(45),
                kind: RestorationKind::Pontic,
            },
        ];
        let items = plan(&units, |tooth| (tooth == t(36)).then(|| crown.clone()));
        let order: Vec<Fdi> = items.iter().map(|i| i.tooth).collect();
        let mut expected = order.clone();
        expected.sort_by_key(|f| (f.arch() as u8, f.arch_index()));
        assert_eq!(order, expected);
        assert_eq!(items.len(), 3);
        let ready: Vec<Fdi> = items
            .iter()
            .filter(|i| i.crown.is_some())
            .map(|i| i.tooth)
            .collect();
        assert_eq!(ready, vec![t(36)]);
        assert_eq!(
            items.iter().find(|i| i.tooth == t(36)).unwrap().kind,
            RestorationKind::Onlay
        );
        let step = ExportStep::new(None);
        let card = step.card(&items, |tooth| (tooth != t(45)).then_some(7));
        let row = |f: Fdi| card.rows.iter().find(|r| r.tooth == f).unwrap();
        assert_eq!(row(t(36)).crown, Some((0, 0.6)));
        assert_eq!(row(t(46)).crown, None);
        assert_eq!(row(t(46)).anatomy_step, Some(7));
        assert_eq!(row(t(45)).anatomy_step, None);
        assert!(!card.axis_z);
        assert!(card.warnings.is_empty());
        assert_eq!(card.error, None);
    }

    #[test]
    fn simplification_locks_exactly_the_margin_vertices() {
        let crown = test_crown();
        let options = simplify_options(&crown);
        let locked = options.locked.as_ref().unwrap();
        assert_eq!(locked.len(), crown.mesh.positions.len());
        for (i, &l) in locked.iter().enumerate() {
            assert_eq!(l, crown.margin_vertices.contains(&(i as u32)), "vertex {i}");
        }
        assert_eq!(options.max_error, MAX_ERROR_MM);
        let (simplified, report) = decimate(&crown.mesh, &options).unwrap();
        assert!(report.triangles_after < report.triangles_before);
        for &v in &crown.margin_vertices {
            let p = crown.mesh.positions[v as usize];
            assert!(
                simplified.positions.contains(&p),
                "margin vertex {v} moved or was removed"
            );
        }
    }

    #[test]
    fn a_crown_round_trips_through_stl() {
        let crown = test_crown();
        assert!(crown.mesh.is_closed());
        let dir = std::env::temp_dir().join(format!("dentcraft-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file_name("Round trip", t(36), RestorationKind::Crown));
        let written = write_crown(&crown, &path, true).unwrap();
        let loaded = dentcraft_io::load_mesh(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(written.bytes, 84 + 50 * written.triangles as u64);
        assert_eq!(loaded.triangle_count(), written.triangles);
        assert!(written.triangles < crown.mesh.triangle_count());
        assert!(loaded.is_closed(), "the written crown is watertight");
        let (a, b) = (crown.mesh.bounds().unwrap(), loaded.bounds().unwrap());
        assert!(a.min.distance(b.min) <= MAX_ERROR_MM, "{a:?} vs {b:?}");
        assert!(a.max.distance(b.max) <= MAX_ERROR_MM, "{a:?} vs {b:?}");
        for &v in &crown.margin_vertices {
            // STL stores single precision.
            let p = crown.mesh.positions[v as usize].as_vec3().as_dvec3();
            assert!(
                loaded.positions.iter().any(|&q| q.distance(p) < 1e-9),
                "margin vertex {v} missing from the file"
            );
        }
    }

    #[test]
    fn case_zip_writes_stl_json_and_rotates_for_cam_axis_z() {
        use dentcraft_io::{DENTCRAFT_VERSION, ExportMetadata, read_stl, read_zip};

        let (crown, margin, axis) = test_crown_with_tilt(22.0);
        assert!(axis.distance(DVec3::Z) > 0.1);
        let crown = Arc::new(crown);
        let mut case = Case::new("Export Panel Case");
        case.set_unit(t(36), RestorationKind::Crown);
        let td = case.design.teeth.entry(t(36)).or_default();
        td.margin = Some(margin);
        td.insertion_axis = Some(axis);
        let items = plan(&case.units, |_| Some(crown.clone()));

        let dir = std::env::temp_dir().join(format!("dentcraft-export-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_scan = dir.join("scan.zip");
        let zip_cam = dir.join("cam.zip");

        write_case_zip(&zip_scan, &case, &items, true, false).unwrap();
        write_case_zip(&zip_cam, &case, &items, true, true).unwrap();

        let entries_scan = read_zip(&std::fs::read(&zip_scan).unwrap()).unwrap();
        let entries_cam = read_zip(&std::fs::read(&zip_cam).unwrap()).unwrap();
        assert_eq!(
            entries_scan
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Export_Panel_Case_36_crown.stl",
                "Export_Panel_Case_36_crown.json",
            ]
        );
        let meta_scan = ExportMetadata::from_json_bytes(&entries_scan[1].1).unwrap();
        let meta_cam = ExportMetadata::from_json_bytes(&entries_cam[1].1).unwrap();
        assert_eq!(meta_scan.dentcraft_version, DENTCRAFT_VERSION);
        assert_eq!(meta_scan.tooth, Some(t(36)));
        assert_eq!(meta_scan.kind, "crown");
        assert!((DVec3::from_array(meta_scan.insertion_axis) - axis).length() < 1e-9);
        assert_eq!(meta_cam.insertion_axis, [0.0, 0.0, 1.0]);
        assert!(meta_cam.axis_aligned_z);

        let mesh_scan = read_stl(&entries_scan[0].1).unwrap();
        let mesh_cam = read_stl(&entries_cam[0].1).unwrap();
        let q = rotation_to_plus_z(axis);
        assert_eq!(mesh_scan.vertex_count(), mesh_cam.vertex_count());
        for (p_s, p_c) in mesh_scan.positions.iter().zip(&mesh_cam.positions) {
            assert!(p_c.distance(q * *p_s) < 1e-3);
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_case_and_saved_case_export_produce_same_mesh_with_neighbours() {
        use dentcraft_anatomy::{CrownParams as ShapeParams, crown};
        use dentcraft_case::{Scan, ScanRole};
        use dentcraft_io::{read_stl, read_zip};

        let die = prepared_tooth(&ToothParams {
            segments: 96,
            wall_steps: 12,
            ..Default::default()
        })
        .unwrap();
        let mut case = Case::new("Neighbour Parity");
        case.set_unit(t(36), RestorationKind::Crown);
        {
            let td = case.design.teeth.entry(t(36)).or_default();
            td.margin = Some(die.margin.clone());
            td.insertion_axis = Some(die.axis);
            td.contacts.proximal_contact = -0.02;
        }
        let grid_step = 0.08;
        let inner_params = InnerSurfaceParams {
            grid_step,
            ..crate::inner_step::resolve(&case.material, &Default::default())
        };
        let crown_params = CrownParams::new(
            case.material.min_occlusal_thickness,
            case.material.min_wall_thickness,
        );

        // Compute the unadapted crown first so neighbour boxes sit 0.3 mm from its actual faces.
        let preview_inner =
            inner_surface(&die.mesh, &die.region, &die.margin, die.axis, &inner_params).unwrap();
        let template = crown(t(36), &ShapeParams::default());
        let preview_place = auto_placement(
            &preview_inner,
            &template.mesh,
            &template.cervical,
            preview_inner.axis,
            None,
        );
        let preview_crown = build_crown(
            &preview_inner,
            &template.mesh,
            &template.cervical,
            preview_place,
            &crown_params,
        )
        .unwrap();
        let outer = &preview_crown.mesh.positions[preview_inner.mesh.positions.len()..];
        let left = outer.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let right = outer.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);

        // Build one jaw scan containing the prepared tooth and two proximal neighbour teeth.
        let mut scan = die.mesh.clone();
        let box_half = DVec3::new(2.0, 3.0, 4.0);
        let gap = 0.3;
        for cx in [right + gap + box_half.x, left - gap - box_half.x] {
            let mut nb = rounded_box(box_half, 0.5, 16).unwrap();
            for p in &mut nb.positions {
                *p += DVec3::new(cx, 0.0, 10.0);
            }
            scan.merge(&nb);
        }

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-export-neighbour-parity-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let scan_path = dir.join("lower.stl");
        dentcraft_io::save_mesh(&scan_path, &scan).unwrap();
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: PathBuf::from("lower.stl"),
        });
        let case_path = dir.join("case.dentcraft");
        case.save(&case_path).unwrap();

        // Open-case pipeline starts from the same loaded scan file as the app.
        let scan_arc = Arc::new(dentcraft_io::load_mesh(&scan_path).unwrap());
        let bvh = Bvh::build(&scan_arc);
        let tracer = MarginTracer::new(Arc::clone(&scan_arc)).unwrap();
        let seed = crate::axis_step::region_seed(&die.margin, die.axis, &bvh, &scan_arc).unwrap();
        let region = crate::axis_step::prep_region(&tracer, &die.margin, seed).unwrap();
        let inner =
            inner_surface(&scan_arc, &region, &die.margin, die.axis, &inner_params).unwrap();
        let placement = crate::anatomy_step::adjust(
            auto_placement(&inner, &template.mesh, &template.cervical, inner.axis, None),
            t(36),
            &Default::default(),
        );
        let base_crown = build_crown(
            &inner,
            &template.mesh,
            &template.cervical,
            placement,
            &crown_params,
        )
        .unwrap();
        let z = placement.occlusal.normalize_or_zero();
        let mesial_dir = (placement.mesial - z * placement.mesial.dot(z)).normalize_or_zero();
        let [mesial, distal] = crate::contacts_step::neighbours(
            &scan_arc,
            &region,
            &die.margin,
            inner.axis,
            mesial_dir,
            &base_crown.mesh,
        );
        assert!(
            mesial.is_some() && distal.is_some(),
            "fixture must detect both proximal neighbours"
        );
        let mut adapted_crown = base_crown.clone();
        let adapt_report = adapt_to_neighbours(
            &mut adapted_crown,
            &inner,
            &crown_params,
            &AdaptParams {
                proximal_contact: -0.02,
                occlusal_clearance: 0.0,
                ..AdaptParams::default()
            },
            mesial.as_ref(),
            distal.as_ref(),
            None,
        )
        .unwrap();
        assert!(adapt_report.moved_area > 1.0, "{adapt_report:?}");

        let max_move = base_crown
            .mesh
            .positions
            .iter()
            .zip(&adapted_crown.mesh.positions)
            .map(|(a, b)| a.distance(*b))
            .fold(0.0_f64, f64::max);
        assert!(
            max_move > 0.15,
            "adaptation must move proximal surface meaningfully (got {max_move} mm)"
        );

        let open_zip = dir.join("open.zip");
        let items = plan(&case.units, |_| Some(Arc::new(adapted_crown.clone())));
        write_case_zip(&open_zip, &case, &items, false, false).unwrap();

        let saved_zip = dir.join("saved.zip");
        let saved_pkg = build_saved_case_package(
            &case_path,
            None,
            &SavedCaseBuildOptions {
                simplify: false,
                grid_step_mm: Some(grid_step),
            },
        )
        .unwrap();
        write_export_zip(&saved_zip, &[saved_pkg], ExportZipOptions { axis_z: false }).unwrap();

        let open_entries = read_zip(&std::fs::read(&open_zip).unwrap()).unwrap();
        let saved_entries = read_zip(&std::fs::read(&saved_zip).unwrap()).unwrap();
        let open_mesh = read_stl(&open_entries[0].1).unwrap();
        let saved_mesh = read_stl(&saved_entries[0].1).unwrap();

        assert_eq!(saved_mesh.vertex_count(), open_mesh.vertex_count());
        assert_eq!(saved_mesh.triangle_count(), open_mesh.triangle_count());
        assert_eq!(saved_mesh.triangles, open_mesh.triangles);
        let max_diff = open_mesh
            .positions
            .iter()
            .zip(&saved_mesh.positions)
            .map(|(a, b)| a.distance(*b))
            .fold(0.0_f64, f64::max);
        assert!(
            max_diff < 1e-4,
            "open-case and saved-case export must match (max vertex diff {max_diff} mm)"
        );
        // Saved-case mesh must actually differ from the unadapted crown on the proximal surfaces.
        let unadapted_bvh = Bvh::build(&base_crown.mesh);
        let max_vs_unadapted = saved_mesh
            .positions
            .iter()
            .map(|&p| {
                unadapted_bvh
                    .closest_point(&base_crown.mesh, p)
                    .unwrap()
                    .distance
            })
            .fold(0.0_f64, f64::max);
        assert!(
            max_vs_unadapted > 0.15,
            "saved-case export did not adapt to proximal neighbours (max diff vs unadapted {max_vs_unadapted} mm)"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_case_zip_warns_skipped_pontic_and_missing_crown_in_card() {
        use dentcraft_io::{ExportMetadata, read_zip};

        let crown = Arc::new(test_crown());
        let mut case = Case::new("Open Bridge");
        case.set_unit(t(24), RestorationKind::Crown);
        case.set_unit(t(25), RestorationKind::Pontic);
        case.set_unit(t(26), RestorationKind::Crown);
        case.set_unit(t(46), RestorationKind::Crown);
        assert!(case.set_connected(t(24), t(25), true));
        assert!(case.set_connected(t(25), t(26), true));
        let items = plan(&case.units, |tooth| {
            matches!(tooth.code(), 24 | 26).then(|| crown.clone())
        });

        let dir =
            std::env::temp_dir().join(format!("dentcraft-export-open-warn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("bridge.zip");

        let mut step = ExportStep::new(None);
        step.simplify = false;
        step.start_zip(zip_path.clone(), case, &items);
        wait_export_finished(&mut step);

        let card = step.card(&items, |_| None);
        assert_eq!(card.error, None);
        assert_eq!(card.warnings.len(), 1);
        assert!(
            card.warnings[0].contains("25 pontic"),
            "{:?}",
            card.warnings
        );
        assert!(card.warnings[0].contains("46 crown"), "{:?}", card.warnings);

        let entries = read_zip(&std::fs::read(&zip_path).unwrap()).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Open_Bridge_24_crown.stl",
                "Open_Bridge_24_crown.json",
                "Open_Bridge_26_crown.stl",
                "Open_Bridge_26_crown.json",
            ]
        );
        for json_idx in [1usize, 3] {
            let meta = ExportMetadata::from_json_bytes(&entries[json_idx].1).unwrap();
            assert_eq!(meta.kind, "crown");
            assert_eq!(meta.bridge, Some(vec![t(24), t(25), t(26)]));
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn multi_case_zip_does_not_mix_other_case_results_into_open_case_table() {
        use dentcraft_case::{Scan, ScanRole};

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-export-multi-table-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Picked external case file with tooth 46 built.
        let die = prepared_stump(&StumpParams {
            segments: 96,
            wall_steps: 8,
            ..Default::default()
        })
        .unwrap();
        let other_dir = dir.join("other");
        std::fs::create_dir_all(&other_dir).unwrap();
        dentcraft_io::save_mesh(&other_dir.join("lower.stl"), &die.mesh).unwrap();
        let mut other = Case::new("Picked Case");
        other.set_unit(t(46), RestorationKind::Crown);
        other.scans.push(Scan {
            role: ScanRole::Lower,
            file: PathBuf::from("lower.stl"),
        });
        {
            let td = other.design.teeth.entry(t(46)).or_default();
            td.margin = Some(die.margin);
            td.insertion_axis = Some(die.axis);
        }
        let other_path = other_dir.join("other.dentcraft");
        other.save(&other_path).unwrap();

        // Open case has 36 built and 46 NOT built.
        let crown_36 = Arc::new(test_crown());
        let mut open = Case::new("Open Case");
        open.set_unit(t(36), RestorationKind::Crown);
        open.set_unit(t(46), RestorationKind::Crown);
        let open_items = plan(&open.units, |tooth| {
            (tooth == t(36)).then(|| crown_36.clone())
        });

        let mut step = ExportStep::new(None);
        step.simplify = false;
        step.start_multi_zip_inner(
            dir.join("batch_with_open.zip"),
            Some((open.clone(), open_items.clone())),
            None,
            vec![other_path.clone()],
            None,
            Some(0.1),
        );
        wait_export_finished(&mut step);

        let card = step.card(&open_items, |_| None);
        assert_eq!(card.error, None);
        let row_36 = card.rows.iter().find(|r| r.tooth == t(36)).unwrap();
        let row_46 = card.rows.iter().find(|r| r.tooth == t(46)).unwrap();
        assert!(row_36.result.as_ref().is_some_and(Result::is_ok));
        assert_eq!(
            row_46.result, None,
            "tooth 46 from the picked case must not overwrite the open case's missing 46 row"
        );

        // Also when the open case has NO ready crowns (open_case = None), tooth 46 must stay None.
        let only_46_items = plan(
            &[Unit {
                tooth: t(46),
                kind: RestorationKind::Crown,
            }],
            |_| None,
        );
        step.start_multi_zip_inner(
            dir.join("batch_without_open.zip"),
            None,
            None,
            vec![other_path],
            None,
            Some(0.1),
        );
        wait_export_finished(&mut step);
        let card2 = step.card(&only_46_items, |_| None);
        assert_eq!(card2.error, None);
        assert_eq!(card2.rows[0].result, None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn multi_case_zip_leaves_out_the_open_cases_own_file() {
        use dentcraft_io::read_zip;

        let dir =
            std::env::temp_dir().join(format!("dentcraft-export-own-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let mut open = Case::new("Open Case");
        open.set_unit(t(36), RestorationKind::Crown);
        let open_path = dir.join("open.dentcraft");
        open.save(&open_path).unwrap();
        let crown = Arc::new(test_crown());
        let items = plan(&open.units, |_| Some(crown.clone()));

        let zip_path = dir.join("batch.zip");
        let mut step = ExportStep::new(None);
        step.simplify = false;
        step.start_multi_zip_inner(
            zip_path.clone(),
            Some((open, items.clone())),
            Some(&open_path),
            // The same file, spelled another way.
            vec![dir.join("sub").join("..").join("open.dentcraft")],
            None,
            Some(0.1),
        );
        wait_export_finished(&mut step);

        let card = step.card(&items, |_| None);
        assert_eq!(card.error, None);
        assert_eq!(card.warnings, [OPEN_CASE_LEFT_OUT]);
        let entries = read_zip(&std::fs::read(&zip_path).unwrap()).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Open_Case_36_crown.stl", "Open_Case_36_crown.json"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_write_is_reported_per_tooth() {
        let crown = test_crown();
        let missing = std::env::temp_dir()
            .join(format!("dentcraft-export-none-{}", std::process::id()))
            .join("no")
            .join("x.stl");
        let err = write_crown(&crown, &missing, false).unwrap_err();
        assert!(err.starts_with("Write failed"), "{err}");
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(84_100), "84.1 kB");
        assert_eq!(format_bytes(1_250_000), "1.25 MB");
    }

    #[test]
    fn quality_checks_pass_for_built_crown_and_flag_open_mesh() {
        use dentcraft_design::{CheckKind, CheckStatus};

        let die = prepared_stump(&StumpParams {
            segments: 96,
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
                    grid_step: 0.1,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let (template, cervical) = crown_template(4.0, 5.5, 48, 12).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = Arc::new(
            build_crown(
                &inner,
                &template,
                &cervical,
                placement,
                &CrownParams::default(),
            )
            .unwrap(),
        );
        let units = [Unit {
            tooth: t(36),
            kind: RestorationKind::Crown,
        }];
        let items = plan_with_context(
            &units,
            |_| Some(crown.clone()),
            |_| Some(inner.clone()),
            |_| Some(die.margin.clone()),
        );
        let mut step = ExportStep::new(None);
        step.ensure_checked_sync(&items, &Material::zirconia());
        let card = step.card(&items, |_| None);
        assert!(!card.has_failures);
        assert!(step.issues(&items, &Material::zirconia()).is_empty());
        let report = card.rows[0].quality.as_ref().unwrap();
        assert_eq!(report.status(), CheckStatus::Pass, "{report:?}");

        // Remove triangles to create an open mesh: watertight check must fail and surface on card.
        let mut broken = (*crown).clone();
        broken.mesh.triangles.pop();
        let broken_items = plan_with_context(
            &units,
            |_| Some(Arc::new(broken.clone())),
            |_| Some(inner.clone()),
            |_| Some(die.margin.clone()),
        );
        step.ensure_checked_sync(&broken_items, &Material::zirconia());
        let card = step.card(&broken_items, |_| None);
        assert!(card.has_failures);
        let issues = step.issues(&broken_items, &Material::zirconia());
        assert_eq!(issues.len(), 1);
        assert!(!issues[0].is_blocked(), "an open mesh can be overridden");
        let report = card.rows[0].quality.as_ref().unwrap();
        assert_eq!(
            report.check(CheckKind::Watertight).unwrap().status,
            CheckStatus::Fail
        );
    }

    /// A folder for one test's files, empty at the start.
    fn out_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dentcraft-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Asks for the export of `items`, which must be refused with nothing written.
    fn refused(
        name: &str,
        step: &mut ExportStep,
        items: &[PlanItem],
        material: &Material,
    ) -> String {
        let dir = out_dir(name);
        let mut case = Case::new("Refused");
        case.material = material.clone();
        let started = step.start(dir.clone(), &case, items);
        while step.busy() {
            step.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let files = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(files, 0, "no file is written");
        started.unwrap_err()
    }

    #[test]
    fn a_panicking_quality_check_blocks_the_export_until_it_succeeds() {
        let items = [ready_item_for_test(t(36))];
        let material = Material::zirconia();
        let mut step = ExportStep::new(None);
        step.check = |_, _| panic!("injected panic in the quality check");

        // The background check fails while the step is open.
        step.ensure_checked(&items, &material);
        while step.checking() {
            step.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let error = refused("panic", &mut step, &items, &material);
        assert!(
            error.contains("36 Crown: The quality check did not finish"),
            "{error}"
        );
        assert!(error.contains(crate::crash::PANIC_MESSAGE), "{error}");
        let card = step.card(&items, |_| None);
        let shown = card.rows[0].unchecked.as_deref().unwrap();
        assert!(shown.contains(crate::crash::PANIC_MESSAGE), "{shown}");

        // Export repeats the check: a second panic does not take the app down, nor export.
        step.ensure_checked_sync(&items, &material);
        let issues = step.issues(&items, &material);
        assert!(issues.len() == 1 && issues[0].is_blocked(), "{issues:?}");
        refused("panic-again", &mut step, &items, &material);

        step.check = check_items_sync;
        step.ensure_checked_sync(&items, &material);
        assert!(step.issues(&items, &material).is_empty());
        assert_eq!(step.card(&items, |_| None).rows[0].unchecked, None);
    }

    #[test]
    fn a_crown_without_an_inner_surface_is_blocked() {
        // Well under lithium disilicate's 1.0 mm floor.
        let item = ready_item_for_test(t(36));
        let material = Material::lithium_disilicate();
        let mut step = ExportStep::new(None);
        let items = [item.clone()];
        step.ensure_checked_sync(&items, &material);
        let error = refused("floor", &mut step, &items, &material);
        assert!(error.contains("export is not allowed"), "{error}");

        let mut empty = InnerSurface::clone(item.inner.as_ref().unwrap());
        empty.mesh = dentcraft_mesh::TriMesh::default();
        for inner in [None, Some(Arc::new(empty))] {
            let items = [PlanItem {
                inner,
                ..item.clone()
            }];
            step.ensure_checked_sync(&items, &material);
            let error = refused("inner", &mut step, &items, &material);
            assert!(error.contains("The inner surface is missing"), "{error}");
            assert!(error.contains("rebuild it"), "{error}");
            let card = step.card(&items, |_| None);
            assert_eq!(card.rows[0].quality, None);
            assert_eq!(card.rows[0].unchecked.as_deref(), Some(MISSING_INNER));
        }
    }

    #[test]
    fn a_report_of_other_inputs_does_not_allow_an_export() {
        let item = ready_item_for_test(t(36));
        let items = [item.clone()];
        // Same limits as zirconia's, but no floor to block on.
        let zirconia = Material::zirconia();
        let unnamed = Material {
            name: "Custom".to_owned(),
            ..zirconia.clone()
        };
        let mut step = ExportStep::new(None);
        refused("never", &mut step, &items, &unnamed);
        step.ensure_checked_sync(&items, &unnamed);
        assert!(step.issues(&items, &unnamed).is_empty());
        let error = refused("material", &mut step, &items, &zirconia);
        assert!(error.contains("not been checked since"), "{error}");
        let rebuilt = [PlanItem {
            crown: item.crown.map(|c| Arc::new(Crown::clone(&c))),
            ..item
        }];
        refused("crown", &mut step, &rebuilt, &unnamed);
    }
}
