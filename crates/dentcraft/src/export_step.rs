//! The Finish & export step: every standalone crown and connected bridge, merged into one
//! watertight body per bridge and simplified within 2 µm with every abutment margin locked,
//! written as binary STL on a worker, or every built unit bundled into a single/multi-case ZIP
//! archive with open JSON sidecars and optional `+Z` CAM orientation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use dentcraft_anatomy::ToothLibrary;
use dentcraft_case::{Case, Connector, Fdi, RestorationKind, Unit};
use dentcraft_design::{
    BridgePart, Crown, MAX_SIMPLIFY_ERROR_MM, SavedCaseBuildOptions, build_saved_case_package,
    merge_bridge,
};
use dentcraft_io::{
    ExportCasePackage, ExportParameters, ExportSkippedUnit, ExportUnitMesh, ExportZipOptions,
    ExportZipReport, rotate_mesh, rotation_to_plus_z, write_export_zip,
};
use dentcraft_mesh::{DecimateOptions, TriMesh, decimate};
use eframe::egui;
use glam::DVec3;

/// Largest distance simplification may move the exported surface, in millimetres.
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

/// `<case name>_<first>-<last>_bridge.stl`, e.g. "Smith_J_16-14_bridge.stl".
pub fn bridge_file_name(case_name: &str, teeth: &[Fdi]) -> String {
    let prefix = dentcraft_case::sanitize_case_filename(case_name);
    match teeth {
        [] => format!("{prefix}_bridge.stl"),
        [only] => format!("{prefix}_{only}_bridge.stl"),
        [first, .., last] => format!("{prefix}_{first}-{last}_bridge.stl"),
    }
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
}

/// Built geometry for one unit inside a multi-unit bridge.
#[derive(Clone, Debug)]
pub enum BridgeUnitMesh {
    /// An abutment crown or coping whose exact margin vertices stay locked.
    Abutment(Arc<Crown>),
    /// A closed pontic body (no preparation margin).
    Pontic(Arc<Crown>),
}

impl BridgeUnitMesh {
    fn crown(&self) -> &Arc<Crown> {
        match self {
            Self::Abutment(c) | Self::Pontic(c) => c,
        }
    }

    fn triangle_count(&self) -> usize {
        self.crown().mesh.triangle_count()
    }

    fn min_thickness(&self) -> Option<f64> {
        match self {
            Self::Abutment(c) => Some(c.report.min_thickness),
            Self::Pontic(_) => None,
        }
    }
}

/// One unit inside a planned multi-unit bridge.
#[derive(Clone, Debug)]
pub struct BridgeUnit {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    /// Built geometry for this unit (`None` when missing).
    pub mesh: Option<BridgeUnitMesh>,
}

/// One planned export file: either a standalone restoration or a connected multi-unit bridge.
#[derive(Clone, Debug)]
pub enum ExportTarget {
    Single(PlanItem),
    Bridge {
        /// Teeth of the bridge in arch order (at least two).
        teeth: Vec<Fdi>,
        /// Units of the bridge in arch order, with their built geometry when available.
        units: Vec<BridgeUnit>,
        /// Required connectors between adjacent units in arch order, with their built geometry
        /// when available.
        connectors: Vec<(Connector, Option<Arc<TriMesh>>)>,
    },
}

/// Every unit of the case along the arch, with its crown when one is built and current.
pub fn plan(units: &[Unit], crown: impl Fn(Fdi) -> Option<Arc<Crown>>) -> Vec<PlanItem> {
    let mut units = units.to_vec();
    units.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));
    units
        .into_iter()
        .map(|u| PlanItem {
            tooth: u.tooth,
            kind: u.kind,
            crown: crown(u.tooth),
        })
        .collect()
}

/// Groups the case's restorations along the arch into standalone units and connected bridges.
pub fn plan_targets(
    case: &Case,
    crown: impl Fn(Fdi) -> Option<Arc<Crown>>,
    pontic: impl Fn(Fdi) -> Option<Arc<Crown>>,
    connector: impl Fn(Connector) -> Option<Arc<TriMesh>>,
) -> Vec<ExportTarget> {
    let by_tooth: BTreeMap<Fdi, PlanItem> = plan(&case.units, &crown)
        .into_iter()
        .map(|item| (item.tooth, item))
        .collect();
    let mut targets = Vec::new();
    for group in case.bridges() {
        if group.len() == 1 {
            if let Some(item) = by_tooth.get(&group[0]) {
                targets.push(ExportTarget::Single(item.clone()));
            }
            continue;
        }
        let units = group
            .iter()
            .map(|&tooth| {
                let kind = by_tooth
                    .get(&tooth)
                    .map_or(RestorationKind::Crown, |i| i.kind);
                let mesh = if kind == RestorationKind::Pontic {
                    pontic(tooth).map(BridgeUnitMesh::Pontic)
                } else {
                    by_tooth
                        .get(&tooth)
                        .and_then(|i| i.crown.clone())
                        .map(BridgeUnitMesh::Abutment)
                };
                BridgeUnit { tooth, kind, mesh }
            })
            .collect();
        let connectors = group
            .windows(2)
            .map(|pair| {
                let c = Connector::new(pair[0], pair[1]);
                (c, connector(c))
            })
            .collect();
        targets.push(ExportTarget::Bridge {
            teeth: group,
            units,
            connectors,
        });
    }
    targets
}

fn missing_bridge_pontics(units: &[BridgeUnit]) -> Vec<Fdi> {
    units
        .iter()
        .filter(|u| u.kind == RestorationKind::Pontic && u.mesh.is_none())
        .map(|u| u.tooth)
        .collect()
}

fn missing_bridge_connectors(
    teeth: &[Fdi],
    connectors: &[(Connector, Option<Arc<TriMesh>>)],
) -> Vec<Connector> {
    let mut missing: Vec<Connector> = connectors
        .iter()
        .filter(|(_, mesh)| mesh.is_none())
        .map(|(c, _)| *c)
        .collect();
    for pair in teeth.windows(2) {
        let required = Connector::new(pair[0], pair[1]);
        if !connectors.iter().any(|(c, _)| *c == required) {
            missing.push(required);
        }
    }
    missing.sort_by_key(|c| (c.a.min(c.b), c.a.max(c.b)));
    missing.dedup();
    missing
}

fn format_connector(c: Connector) -> String {
    format!("{}\u{2013}{}", c.a.min(c.b), c.a.max(c.b))
}

fn bridge_fallback_note(
    missing_pontics: &[Fdi],
    missing_connectors: &[Connector],
    has_built_unit: bool,
) -> String {
    let mut parts = Vec::new();
    if !missing_pontics.is_empty() {
        let list: Vec<String> = missing_pontics.iter().map(ToString::to_string).collect();
        let noun = if list.len() == 1 { "pontic" } else { "pontics" };
        parts.push(format!("Missing {noun} {}", list.join(", ")));
    }
    if !missing_connectors.is_empty() {
        let list: Vec<String> = missing_connectors
            .iter()
            .copied()
            .map(format_connector)
            .collect();
        let noun = if list.len() == 1 {
            "connector"
        } else {
            "connectors"
        };
        let prefix = if parts.is_empty() {
            "Missing"
        } else {
            "missing"
        };
        parts.push(format!("{prefix} {noun} {}", list.join(", ")));
    }
    let needs = match (!missing_pontics.is_empty(), !missing_connectors.is_empty()) {
        (true, true) => "pontic and connector design",
        (true, false) => "pontic design",
        (false, true) => "connector design",
        (false, false) => "bridge design",
    };
    let tail = if has_built_unit {
        format!("Merged bridge needs {needs}; exporting each built unit as its own STL.")
    } else {
        format!("Merged bridge needs {needs}.")
    };
    format!("{}. {tail}", parts.join("; "))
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

/// A restoration written to disk.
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

/// Merges a bridge's abutments, pontics and connectors into one watertight mesh, simplifies it
/// when asked (keeping every abutment margin vertex locked) and writes one binary STL to `path`.
pub fn write_bridge(
    abutments: &[&Crown],
    pontics: &[&TriMesh],
    connectors: &[&TriMesh],
    path: &Path,
    simplify: bool,
) -> Result<Written, String> {
    let mut parts: Vec<BridgePart<'_>> =
        Vec::with_capacity(abutments.len() + pontics.len() + connectors.len());
    parts.extend(abutments.iter().copied().map(BridgePart::Abutment));
    parts.extend(pontics.iter().copied().map(BridgePart::Pontic));
    parts.extend(connectors.iter().copied().map(BridgePart::Connector));

    let merged = merge_bridge(&parts).map_err(|e| format!("Merge failed: {e}"))?;
    let mesh = merged
        .export_mesh(simplify.then_some(MAX_ERROR_MM))
        .map_err(|e| format!("Merge failed: {e}"))?;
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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ExportKey {
    Single(Fdi),
    Bridge(Vec<Fdi>),
}

impl ExportKey {
    fn log_label(&self) -> String {
        match self {
            Self::Single(tooth) => tooth.to_string(),
            Self::Bridge(teeth) => bridge_range_label(teeth),
        }
    }
}

fn bridge_range_label(teeth: &[Fdi]) -> String {
    match teeth {
        [] => "bridge".to_owned(),
        [only] => format!("bridge {only}"),
        [first, .., last] => format!("bridge {first}\u{2013}{last}"),
    }
}

enum ExportJob {
    Single {
        key: ExportKey,
        tooth: Fdi,
        path: PathBuf,
        crown: Arc<Crown>,
        /// The insertion axis to rotate onto `+Z` for CAM, when asked.
        axis: Option<DVec3>,
    },
    Bridge {
        key: ExportKey,
        label: String,
        path: PathBuf,
        units: Vec<BridgeUnitMesh>,
        connectors: Vec<Arc<TriMesh>>,
    },
}

/// A written file, with the crown it came from for a single-crown export (`None` for a merged
/// bridge or a ZIP entry), or the error.
type ExportResult = Result<(Written, Option<Arc<Crown>>), String>;

struct ZipOutcome {
    open_case_index: Option<usize>,
    result: Result<ExportZipReport, String>,
}

enum Message {
    Progress(String),
    Done(ExportKey, ExportResult),
    ZipDone(ZipOutcome),
    /// The worker stopped early; these items get the error unless they already have a result.
    Crashed(Vec<ExportKey>, String),
    Finished,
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

/// One row of the step card (either a standalone restoration or a connected bridge).
#[derive(Clone, Debug, PartialEq)]
pub struct ExportRow {
    pub label: String,
    pub tooth: Fdi,
    /// Triangles and minimum thickness (mm) of the built restoration.
    pub crown: Option<(usize, f64)>,
    /// Outcome of the last export: triangles and bytes written, or the error.
    pub result: Option<Result<(usize, u64), String>>,
    /// Index of the Anatomy step when a missing tooth can be built there.
    pub anatomy_step: Option<usize>,
    /// Missing-unit summary for an incomplete bridge.
    pub missing: Option<String>,
}

/// What the Finish & export step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportCard {
    pub rows: Vec<ExportRow>,
    pub simplify: bool,
    pub axis_z: bool,
    pub busy: Option<String>,
    pub summary: Option<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub folder: Option<PathBuf>,
}

/// The app side of the step: options, the export worker and its results.
pub struct ExportStep {
    pub simplify: bool,
    /// Rotate exported meshes so each unit's insertion axis aligns with `+Z` (`(0, 0, 1)`).
    pub axis_z: bool,
    rx: Option<Receiver<Message>>,
    progress: Option<String>,
    results: BTreeMap<ExportKey, ExportResult>,
    zip_result: Option<ZipOutcome>,
    zip_warnings: Vec<String>,
    zip_error: Option<String>,
    summary: Option<Summary>,
    /// Where the running export writes (folder for STL export, parent folder for ZIP export).
    dir: Option<PathBuf>,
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

    /// Writes every ready single restoration and connected bridge of `targets` into `dir` on a
    /// worker: one STL per standalone unit, one merged watertight STL per bridge. With
    /// [`Self::axis_z`] each single unit is rotated so its insertion axis is `+Z`.
    pub fn start(&mut self, dir: PathBuf, case: &Case, targets: &[ExportTarget]) {
        if self.busy() {
            return;
        }
        let axis_z = self.axis_z;
        let axis_for = |tooth: Fdi| {
            axis_z.then(|| {
                case.design
                    .teeth
                    .get(&tooth)
                    .and_then(|t| t.insertion_axis)
                    .and_then(|a| a.try_normalize())
                    .unwrap_or(DVec3::Z)
            })
        };
        let mut jobs: Vec<ExportJob> = Vec::new();
        for target in targets {
            match target {
                ExportTarget::Single(item) => {
                    if let Some(crown) = item.crown.clone() {
                        let path = dir.join(file_name(&case.name, item.tooth, item.kind));
                        jobs.push(ExportJob::Single {
                            key: ExportKey::Single(item.tooth),
                            tooth: item.tooth,
                            path,
                            crown,
                            axis: axis_for(item.tooth),
                        });
                    }
                }
                ExportTarget::Bridge {
                    teeth,
                    units,
                    connectors,
                } => {
                    let missing_pontics = missing_bridge_pontics(units);
                    let missing_connectors = missing_bridge_connectors(teeth, connectors);
                    if !missing_pontics.is_empty() || !missing_connectors.is_empty() {
                        // Until pontic and connector geometry exist, fall back to one file for
                        // every built unit rather than blocking or merging without connectors.
                        for unit in units {
                            if let Some(crown) = unit.mesh.as_ref().map(|m| m.crown().clone()) {
                                let path = dir.join(file_name(&case.name, unit.tooth, unit.kind));
                                jobs.push(ExportJob::Single {
                                    key: ExportKey::Single(unit.tooth),
                                    tooth: unit.tooth,
                                    path,
                                    crown,
                                    axis: axis_for(unit.tooth),
                                });
                            }
                        }
                    } else if !units.is_empty() && units.iter().all(|u| u.mesh.is_some()) {
                        let path = dir.join(bridge_file_name(&case.name, teeth));
                        jobs.push(ExportJob::Bridge {
                            key: ExportKey::Bridge(teeth.clone()),
                            label: bridge_range_label(teeth),
                            path,
                            units: units.iter().filter_map(|u| u.mesh.clone()).collect(),
                            connectors: connectors.iter().filter_map(|(_, m)| m.clone()).collect(),
                        });
                    }
                }
            }
        }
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
        let keys: Vec<ExportKey> = jobs
            .iter()
            .map(|j| match j {
                ExportJob::Single { key, .. } | ExportJob::Bridge { key, .. } => key.clone(),
            })
            .collect();
        let done = tx.clone();
        let poke = move || {
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        };
        let poke_done = poke.clone();
        let work = move || {
            let total = jobs.len();
            for (n, job) in jobs.into_iter().enumerate() {
                match job {
                    ExportJob::Single {
                        key,
                        tooth,
                        path,
                        crown,
                        axis,
                    } => {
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
                        let _ = tx.send(Message::Done(key, outcome.map(|w| (w, Some(crown)))));
                    }
                    ExportJob::Bridge {
                        key,
                        label,
                        path,
                        units,
                        connectors,
                    } => {
                        let _ = tx.send(Message::Progress(format!(
                            "Merging {label}\u{2026} {}/{total}",
                            n + 1
                        )));
                        poke();
                        let abutments: Vec<&Crown> = units
                            .iter()
                            .filter_map(|u| match u {
                                BridgeUnitMesh::Abutment(c) => Some(c.as_ref()),
                                BridgeUnitMesh::Pontic(_) => None,
                            })
                            .collect();
                        let pontics: Vec<&TriMesh> = units
                            .iter()
                            .filter_map(|u| match u {
                                BridgeUnitMesh::Pontic(c) => Some(&c.mesh),
                                BridgeUnitMesh::Abutment(_) => None,
                            })
                            .collect();
                        let conn_refs: Vec<&TriMesh> = connectors.iter().map(Arc::as_ref).collect();
                        let result =
                            write_bridge(&abutments, &pontics, &conn_refs, &path, simplify)
                                .map(|w| (w, None));
                        let _ = tx.send(Message::Done(key, result));
                    }
                }
            }
        };
        crate::crash::spawn_worker("export", work, move |result| {
            if let Err(e) = result {
                let _ = done.send(Message::Crashed(keys, e));
            }
            let _ = done.send(Message::Finished);
            poke_done();
        });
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
        let keys: Vec<ExportKey> = items
            .iter()
            .filter(|i| i.crown.is_some())
            .map(|i| ExportKey::Single(i.tooth))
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
                let _ = done.send(Message::Crashed(keys, e));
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
        let keys: Vec<ExportKey> = open_case
            .as_ref()
            .map(|(_, items)| {
                items
                    .iter()
                    .filter(|i| i.crown.is_some())
                    .map(|i| ExportKey::Single(i.tooth))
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
                let _ = done.send(Message::Crashed(keys, e));
            }
            let _ = done.send(Message::Finished);
            poke_done();
        });
    }

    /// Takes the worker's messages; call once a frame. `true` on the frame the export finishes.
    pub fn update(&mut self) -> bool {
        let Some(rx) = &self.rx else {
            return false;
        };
        let mut finished = false;
        while let Ok(message) = rx.try_recv() {
            match message {
                Message::Progress(text) => self.progress = Some(text),
                Message::Done(key, result) => {
                    self.results.insert(key, result);
                }
                Message::ZipDone(outcome) => {
                    self.zip_result = Some(outcome);
                }
                Message::Crashed(keys, e) => {
                    if self.zip_target.is_some() {
                        self.zip_result = Some(ZipOutcome {
                            open_case_index: None,
                            result: Err(e.clone()),
                        });
                    }
                    for key in keys {
                        self.results.entry(key).or_insert_with(|| Err(e.clone()));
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
                                        ExportKey::Single(tooth),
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
                for (key, result) in &self.results {
                    if let Err(e) = result {
                        eprintln!("dentcraft: export of {}: {e}", key.log_label());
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

    /// The last successfully written single-crown STL of `tooth`, only when it came from `crown`.
    /// A tooth exported inside a merged bridge has none.
    pub fn written_for(&self, tooth: Fdi, crown: &Arc<Crown>) -> Option<&Written> {
        self.results
            .get(&ExportKey::Single(tooth))
            .and_then(|r| r.as_ref().ok())
            .filter(|(_, exported)| exported.as_ref().is_some_and(|c| Arc::ptr_eq(c, crown)))
            .map(|(w, _)| w)
    }

    /// The card for `targets`; `anatomy_step(tooth)` is the Anatomy step's index for the tooth.
    pub fn card(
        &self,
        targets: &[ExportTarget],
        anatomy_step: impl Fn(Fdi) -> Option<usize>,
    ) -> ExportCard {
        let mut rows = Vec::new();
        for target in targets {
            match target {
                ExportTarget::Single(i) => rows.push(ExportRow {
                    label: format!("{} {}", i.tooth, i.kind.label()),
                    tooth: i.tooth,
                    crown: i
                        .crown
                        .as_ref()
                        .map(|c| (c.mesh.triangle_count(), c.report.min_thickness)),
                    result: self.results.get(&ExportKey::Single(i.tooth)).map(|r| {
                        r.as_ref()
                            .map(|(w, _)| (w.triangles, w.bytes))
                            .map_err(Clone::clone)
                    }),
                    anatomy_step: anatomy_step(i.tooth),
                    missing: None,
                }),
                ExportTarget::Bridge {
                    teeth,
                    units,
                    connectors,
                } => {
                    let missing_pontics = missing_bridge_pontics(units);
                    let missing_connectors = missing_bridge_connectors(teeth, connectors);
                    let bridge_label = format!(
                        "Bridge {}\u{2013}{} ({} units)",
                        teeth[0],
                        teeth[teeth.len() - 1],
                        teeth.len()
                    );
                    if !missing_pontics.is_empty() || !missing_connectors.is_empty() {
                        let has_built_unit = units.iter().any(|u| u.mesh.is_some());
                        rows.push(ExportRow {
                            label: bridge_label,
                            tooth: teeth[0],
                            crown: None,
                            result: None,
                            anatomy_step: None,
                            missing: Some(bridge_fallback_note(
                                &missing_pontics,
                                &missing_connectors,
                                has_built_unit,
                            )),
                        });
                        for unit in units
                            .iter()
                            .filter(|u| u.kind.has_preparation() || u.mesh.is_some())
                        {
                            let crown = unit.mesh.as_ref().map(|m| {
                                let c = m.crown();
                                (c.mesh.triangle_count(), c.report.min_thickness)
                            });
                            rows.push(ExportRow {
                                label: format!("{} {}", unit.tooth, unit.kind.label()),
                                tooth: unit.tooth,
                                crown,
                                result: self.results.get(&ExportKey::Single(unit.tooth)).map(|r| {
                                    r.as_ref()
                                        .map(|(w, _)| (w.triangles, w.bytes))
                                        .map_err(Clone::clone)
                                }),
                                anatomy_step: anatomy_step(unit.tooth),
                                missing: None,
                            });
                        }
                        continue;
                    }

                    let key = ExportKey::Bridge(teeth.clone());
                    let missing_teeth: Vec<Fdi> = units
                        .iter()
                        .filter(|u| u.mesh.is_none())
                        .map(|u| u.tooth)
                        .collect();
                    let ready = missing_teeth.is_empty() && !units.is_empty();
                    let crown = ready.then(|| {
                        let triangles: usize = units
                            .iter()
                            .filter_map(|u| u.mesh.as_ref().map(BridgeUnitMesh::triangle_count))
                            .sum::<usize>()
                            + connectors
                                .iter()
                                .filter_map(|(_, c)| c.as_ref().map(|m| m.triangle_count()))
                                .sum::<usize>();
                        let thickness = units
                            .iter()
                            .filter_map(|u| u.mesh.as_ref().and_then(BridgeUnitMesh::min_thickness))
                            .fold(f64::INFINITY, f64::min);
                        let thickness = if thickness.is_finite() {
                            thickness
                        } else {
                            0.0
                        };
                        (triangles, thickness)
                    });
                    let missing = (!missing_teeth.is_empty()).then(|| {
                        let list: Vec<String> =
                            missing_teeth.iter().map(ToString::to_string).collect();
                        format!("Missing: {}", list.join(", "))
                    });
                    let jump_tooth = missing_teeth.first().copied().unwrap_or(teeth[0]);
                    rows.push(ExportRow {
                        label: bridge_label,
                        tooth: jump_tooth,
                        crown,
                        result: self.results.get(&key).map(|r| {
                            r.as_ref()
                                .map(|(w, _)| (w.triangles, w.bytes))
                                .map_err(Clone::clone)
                        }),
                        anatomy_step: missing_teeth.first().copied().and_then(&anatomy_step),
                        missing,
                    });
                }
            }
        }
        ExportCard {
            rows,
            simplify: self.simplify,
            axis_z: self.axis_z,
            busy: self.progress.clone(),
            summary: self.summary.as_ref().map(Summary::line),
            warnings: self.zip_warnings.clone(),
            error: self.zip_error.clone(),
            folder: self.summary.as_ref().map(|s| s.dir.clone()),
        }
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
        test_crown_at(0.0)
    }

    fn test_crown_at(center_x: f64) -> Crown {
        test_crown_at_with_tilt(center_x, 0.0).0
    }

    fn test_crown_with_tilt(tilt_deg: f64) -> (Crown, Vec<DVec3>, DVec3) {
        test_crown_at_with_tilt(0.0, tilt_deg)
    }

    /// A crown on a synthetic stump tilted by `tilt_deg` and shifted to `x = center_x`, with the
    /// stump's margin and insertion axis.
    fn test_crown_at_with_tilt(center_x: f64, tilt_deg: f64) -> (Crown, Vec<DVec3>, DVec3) {
        let mut die = prepared_stump(&StumpParams {
            segments: 96,
            tilt_deg,
            ..Default::default()
        })
        .unwrap();
        let shift = DVec3::new(center_x, 0.0, 0.0);
        for p in &mut die.mesh.positions {
            *p += shift;
        }
        for p in &mut die.margin {
            *p += shift;
        }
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

    /// Every item as its own single export target.
    fn singles(items: &[PlanItem]) -> Vec<ExportTarget> {
        items.iter().cloned().map(ExportTarget::Single).collect()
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

    fn connector_bar(x0: f64, x1: f64, z0: f64, ry: f64, rz: f64) -> TriMesh {
        let segments = 20u32;
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for &x in &[x0, x1] {
            for s in 0..segments {
                let phi = std::f64::consts::TAU * s as f64 / segments as f64;
                positions.push(DVec3::new(x, ry * phi.cos(), z0 + rz * phi.sin()));
            }
        }
        let c0 = positions.len() as u32;
        positions.push(DVec3::new(x0, 0.0, z0));
        let c1 = positions.len() as u32;
        positions.push(DVec3::new(x1, 0.0, z0));
        for s in 0..segments {
            let next = (s + 1) % segments;
            let (a0, b0) = (s, next);
            let (a1, b1) = (segments + s, segments + next);
            triangles.push([a0, b0, b1]);
            triangles.push([a0, b1, a1]);
            triangles.push([c0, b0, a0]);
            triangles.push([c1, a1, b1]);
        }
        TriMesh::new(positions, triangles)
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
        assert_eq!(
            bridge_file_name("Smith, J.", &[t(16), t(15), t(14)]),
            "Smith_J_16-14_bridge.stl"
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
            radial_pole: glam::DVec3::ZERO,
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
        let targets: Vec<ExportTarget> = items.into_iter().map(ExportTarget::Single).collect();
        let step = ExportStep::new(None);
        let card = step.card(&targets, |tooth| (tooth != t(45)).then_some(7));
        let row = |f: Fdi| card.rows.iter().find(|r| r.tooth == f).unwrap();
        assert_eq!(row(t(36)).crown, Some((0, 0.6)));
        assert_eq!(row(t(46)).crown, None);
        assert_eq!(row(t(46)).anatomy_step, Some(7));
        assert_eq!(row(t(45)).anatomy_step, None);
        assert!(!card.axis_z);
        assert!(card.warnings.is_empty());
        assert_eq!(card.error, None);
    }

    fn simple_crown_at(center_x: f64) -> Crown {
        let mut mesh = TriMesh::uv_sphere(2.0, 12, 6);
        let shift = DVec3::new(center_x, 0.0, 4.0);
        for p in &mut mesh.positions {
            *p += shift;
        }
        Crown {
            mesh,
            margin_vertices: vec![],
            radial_pole: DVec3::ZERO,
            report: dentcraft_design::CrownReport {
                min_thickness: 0.8,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        }
    }

    fn pontic_body(mesh: TriMesh) -> Crown {
        Crown {
            mesh,
            margin_vertices: Vec::new(),
            // A pontic is not a `build_crown` cap: nothing was certified.
            radial_pole: DVec3::NAN,
            report: dentcraft_design::CrownReport {
                min_thickness: 0.0,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        }
    }

    fn run_export_step(
        step: &mut ExportStep,
        dir: PathBuf,
        case_name: &str,
        targets: &[ExportTarget],
    ) {
        step.start(dir, &Case::new(case_name), targets);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
        while !step.update() {
            assert!(
                std::time::Instant::now() < deadline,
                "export worker did not finish within 300 s"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn plan_targets_groups_connected_bridge_units_and_falls_back_when_pontic_missing() {
        let mut case = Case::new("bridge");
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(t(15), RestorationKind::Pontic);
        case.set_unit(t(16), RestorationKind::Crown);
        case.set_unit(t(21), RestorationKind::Crown);

        let c14 = Arc::new(simple_crown_at(-6.0));
        let c16 = Arc::new(simple_crown_at(6.0));
        let c21 = Arc::new(simple_crown_at(0.0));
        let targets = plan_targets(
            &case,
            |tooth| match tooth.code() {
                14 => Some(c14.clone()),
                16 => Some(c16.clone()),
                21 => Some(c21.clone()),
                _ => None,
            },
            |_| None,
            |_| None,
        );
        assert_eq!(targets.len(), 2);
        assert!(matches!(
            &targets[0],
            ExportTarget::Bridge { teeth, .. } if *teeth == vec![t(16), t(15), t(14)]
        ));
        assert!(matches!(
            &targets[1],
            ExportTarget::Single(item) if item.tooth == t(21)
        ));

        let mut step = ExportStep::new(None);
        let card = step.card(&targets, |tooth| (tooth != t(15)).then_some(5));
        // Bridge note row + two fallback abutment rows (16, 14) + standalone 21.
        assert_eq!(card.rows.len(), 4);
        assert_eq!(card.rows[0].label, "Bridge 16\u{2013}14 (3 units)");
        assert_eq!(card.rows[0].crown, None);
        assert_eq!(card.rows[0].anatomy_step, None);
        let note = card.rows[0].missing.as_deref().unwrap();
        assert!(note.contains("Missing pontic 15"), "{note}");
        assert!(note.contains("14\u{2013}15"), "{note}");
        assert!(note.contains("15\u{2013}16"), "{note}");
        assert!(note.contains("pontic and connector design"), "{note}");

        assert_eq!(card.rows[1].label, "16 Crown");
        assert!(card.rows[1].crown.is_some());
        assert_eq!(card.rows[2].label, "14 Crown");
        assert!(card.rows[2].crown.is_some());
        assert_eq!(card.rows[3].label, "21 Crown");
        assert!(card.rows[3].crown.is_some());

        // Export writes individual STLs for both bridge abutments and standalone 21, and no merged
        // bridge STL.
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-bridge-fallback-pontic-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run_export_step(&mut step, dir.clone(), "Bridge", &targets);

        let summary = step.summary().unwrap();
        assert_eq!(summary.files, 3);
        assert_eq!(summary.failed, 0);
        assert!(dir.join("Bridge_16_crown.stl").exists());
        assert!(dir.join("Bridge_14_crown.stl").exists());
        assert!(dir.join("Bridge_21_crown.stl").exists());
        assert!(!dir.join("Bridge_16-14_bridge.stl").exists());

        let after = step.card(&targets, |_| Some(5));
        assert!(matches!(after.rows[1].result, Some(Ok(_))));
        assert!(matches!(after.rows[2].result, Some(Ok(_))));
        assert!(matches!(after.rows[3].result, Some(Ok(_))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shaped_pontic_without_connectors_exports_as_its_own_stl() {
        let mut case = Case::new("shaped");
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(t(15), RestorationKind::Pontic);
        case.set_unit(t(16), RestorationKind::Crown);
        let abutment = Arc::new(simple_crown_at(-6.0));
        let pontic = Arc::new(pontic_body(TriMesh::uv_sphere(2.0, 12, 6)));
        let targets = plan_targets(
            &case,
            |tooth| (tooth == t(14)).then(|| abutment.clone()),
            |tooth| (tooth == t(15)).then(|| pontic.clone()),
            |_| None,
        );

        let mut step = ExportStep::new(None);
        let card = step.card(&targets, |_| Some(5));
        let row = card.rows.iter().find(|r| r.tooth == t(15)).unwrap();
        assert_eq!(row.crown.unwrap().0, pontic.mesh.triangle_count());

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-bridge-shaped-pontic-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run_export_step(&mut step, dir.clone(), "Shaped", &targets);
        let written = step.written_for(t(15), &pontic).map(|w| w.path.clone());
        assert_eq!(
            written,
            Some(dir.join(file_name("Shaped", t(15), RestorationKind::Pontic)))
        );
        assert!(written.unwrap().exists());
        assert_eq!(step.summary().unwrap().files, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn splinted_crowns_without_connector_show_missing_connector_and_fall_back_to_crowns() {
        let mut case = Case::new("splint");
        case.set_unit(t(15), RestorationKind::Crown);
        case.set_unit(t(16), RestorationKind::Crown);
        assert!(case.set_connected(t(15), t(16), true));

        // Even when the two crowns overlap, a missing connector must block merging and fall back
        // to individual crown STLs.
        let c15 = Arc::new(simple_crown_at(-1.5));
        let c16 = Arc::new(simple_crown_at(1.5));
        let targets = plan_targets(
            &case,
            |tooth| match tooth.code() {
                15 => Some(c15.clone()),
                16 => Some(c16.clone()),
                _ => None,
            },
            |_| None,
            |_| None,
        );
        assert_eq!(targets.len(), 1);

        let mut step = ExportStep::new(None);
        let card = step.card(&targets, |_| Some(5));
        assert_eq!(card.rows.len(), 3);
        assert_eq!(card.rows[0].label, "Bridge 16\u{2013}15 (2 units)");
        assert_eq!(card.rows[0].crown, None);
        assert_eq!(card.rows[0].anatomy_step, None);
        let note = card.rows[0].missing.as_deref().unwrap();
        assert!(note.contains("Missing connector 15\u{2013}16"), "{note}");
        assert!(note.contains("connector design"), "{note}");
        assert_eq!(card.rows[1].label, "16 Crown");
        assert!(card.rows[1].crown.is_some());
        assert_eq!(card.rows[2].label, "15 Crown");
        assert!(card.rows[2].crown.is_some());

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-bridge-fallback-splint-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run_export_step(&mut step, dir.clone(), "Splint", &targets);

        let summary = step.summary().unwrap();
        assert_eq!(summary.files, 2);
        assert_eq!(summary.failed, 0);
        assert!(dir.join("Splint_16_crown.stl").exists());
        assert!(dir.join("Splint_15_crown.stl").exists());
        assert!(!dir.join("Splint_16-15_bridge.stl").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn complete_bridge_with_pontic_and_connectors_exports_as_one_bridge_stl() {
        let mut case = Case::new("full_bridge");
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(t(15), RestorationKind::Pontic);
        case.set_unit(t(16), RestorationKind::Crown);

        let c14 = Arc::new(simple_crown_at(-6.0));
        let c16 = Arc::new(simple_crown_at(6.0));
        let mut pontic = TriMesh::uv_sphere(2.0, 12, 6);
        for p in &mut pontic.positions {
            *p += DVec3::new(0.0, 0.0, 4.0);
        }
        let pontic = Arc::new(pontic_body(pontic));
        let k1 = Arc::new(connector_bar(-4.6, -1.4, 4.0, 1.0, 0.8));
        let k2 = Arc::new(connector_bar(1.4, 4.6, 4.0, 1.0, 0.8));

        let targets = plan_targets(
            &case,
            |tooth| match tooth.code() {
                14 => Some(c14.clone()),
                16 => Some(c16.clone()),
                _ => None,
            },
            |tooth| (tooth == t(15)).then(|| pontic.clone()),
            |c| {
                if c == Connector::new(t(14), t(15)) {
                    Some(k1.clone())
                } else if c == Connector::new(t(15), t(16)) {
                    Some(k2.clone())
                } else {
                    None
                }
            },
        );

        let mut step = ExportStep::new(None);
        let card = step.card(&targets, |_| Some(5));
        assert_eq!(card.rows.len(), 1);
        assert_eq!(card.rows[0].label, "Bridge 16\u{2013}14 (3 units)");
        assert!(card.rows[0].crown.is_some());
        assert_eq!(card.rows[0].missing, None);

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-bridge-full-export-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run_export_step(&mut step, dir.clone(), "FullBridge", &targets);

        let summary = step.summary().unwrap();
        assert_eq!(summary.files, 1);
        assert_eq!(summary.failed, 0);
        let bridge_path = dir.join("FullBridge_16-14_bridge.stl");
        assert!(bridge_path.exists());
        assert!(!dir.join("FullBridge_14_crown.stl").exists());
        assert!(!dir.join("FullBridge_16_crown.stl").exists());

        let loaded = dentcraft_io::load_mesh(&bridge_path).unwrap();
        assert_eq!(loaded.connected_components().len(), 1);
        assert!(loaded.is_closed());
        assert_eq!(loaded.non_manifold_edge_count(), 0);
        assert!(!loaded.has_self_intersections());

        let _ = std::fs::remove_dir_all(&dir);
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
    fn a_three_unit_bridge_exports_as_one_watertight_stl() {
        let c14 = test_crown_at(-8.5);
        let c16 = test_crown_at(8.5);
        let mut pontic = TriMesh::uv_sphere(1.0, 28, 14);
        for p in &mut pontic.positions {
            *p = DVec3::new(p.x * 3.9, p.y * 3.5, p.z * 2.4 + 4.0);
        }
        let k1 = connector_bar(-5.35, -3.2, 3.7, 1.6, 1.2);
        let k2 = connector_bar(3.2, 5.35, 3.7, 1.6, 1.2);

        let dir =
            std::env::temp_dir().join(format!("dentcraft-bridge-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for simplify in [true, false] {
            let name = if simplify {
                bridge_file_name("Bridge", &[t(16), t(15), t(14)])
            } else {
                bridge_file_name("BridgeUnsimplified", &[t(16), t(15), t(14)])
            };
            let path = dir.join(name);
            let written =
                write_bridge(&[&c14, &c16], &[&pontic], &[&k1, &k2], &path, simplify).unwrap();
            let loaded = dentcraft_io::load_mesh(&path).unwrap();

            assert_eq!(written.bytes, 84 + 50 * written.triangles as u64);
            assert_eq!(loaded.triangle_count(), written.triangles);
            assert_eq!(loaded.connected_components().len(), 1);
            assert!(loaded.is_closed());
            assert_eq!(loaded.non_manifold_edge_count(), 0);
            assert!(loaded.is_consistently_oriented());
            assert!(!loaded.has_self_intersections());
        }
        let _ = std::fs::remove_dir_all(&dir);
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

        let card = step.card(&singles(&items), |_| None);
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

        let card = step.card(&singles(&open_items), |_| None);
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
        let card2 = step.card(&singles(&only_46_items), |_| None);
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

        let card = step.card(&singles(&items), |_| None);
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
}
