//! The Finish & export step: every standalone crown and connected bridge, merged into one
//! watertight body per bridge and simplified within 2 µm with every abutment margin locked,
//! written as binary STL on a worker.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use dentcraft_case::{Case, Connector, Fdi, RestorationKind, Unit};
use dentcraft_design::{BridgePart, Crown, merge_bridge};
use dentcraft_mesh::{DecimateOptions, TriMesh, decimate};
use eframe::egui;

/// Largest distance simplification may move the exported surface, in millimetres.
pub const MAX_ERROR_MM: f64 = 0.002;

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

/// A restoration written to disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub path: PathBuf,
    pub bytes: u64,
    pub triangles: usize,
}

/// Simplifies `crown` when asked and writes it to `path` as binary STL.
pub fn write_crown(crown: &Crown, path: &Path, simplify: bool) -> Result<Written, String> {
    let simplified;
    let mesh = if simplify {
        simplified = decimate(&crown.mesh, &simplify_options(crown))
            .map_err(|e| format!("Simplify failed: {e:?}"))?
            .0;
        &simplified
    } else {
        &crown.mesh
    };
    dentcraft_io::save_mesh(path, mesh).map_err(|e| format!("Write failed: {e}"))?;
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
    },
    Bridge {
        key: ExportKey,
        label: String,
        path: PathBuf,
        units: Vec<BridgeUnitMesh>,
        connectors: Vec<Arc<TriMesh>>,
    },
}

/// A written file, with the crown it came from for a single-crown export.
type ExportResult = Result<(Written, Option<Arc<Crown>>), String>;

enum Message {
    Progress(String),
    Done(ExportKey, ExportResult),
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
}

impl Summary {
    pub fn line(&self) -> String {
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
    pub busy: Option<String>,
    pub summary: Option<String>,
    pub folder: Option<PathBuf>,
}

/// The app side of the step: options, the export worker and its results.
pub struct ExportStep {
    pub simplify: bool,
    rx: Option<Receiver<Message>>,
    progress: Option<String>,
    results: BTreeMap<ExportKey, ExportResult>,
    summary: Option<Summary>,
    /// Where the running export writes.
    dir: Option<PathBuf>,
    repaint: Option<egui::Context>,
}

impl ExportStep {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        Self {
            simplify: true,
            rx: None,
            progress: None,
            results: BTreeMap::new(),
            summary: None,
            dir: None,
            repaint,
        }
    }

    /// Forgets the open case's results.
    pub fn reset(&mut self) {
        let simplify = self.simplify;
        *self = Self::new(self.repaint.take());
        self.simplify = simplify;
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Writes every ready single restoration and connected bridge of `targets` into `dir` on a
    /// worker: one STL per standalone unit, one merged watertight STL per bridge.
    pub fn start(&mut self, dir: PathBuf, case_name: &str, targets: &[ExportTarget]) {
        if self.busy() {
            return;
        }
        let mut jobs: Vec<ExportJob> = Vec::new();
        for target in targets {
            match target {
                ExportTarget::Single(item) => {
                    if let Some(crown) = item.crown.clone() {
                        let path = dir.join(file_name(case_name, item.tooth, item.kind));
                        jobs.push(ExportJob::Single {
                            key: ExportKey::Single(item.tooth),
                            tooth: item.tooth,
                            path,
                            crown,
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
                                let path = dir.join(file_name(case_name, unit.tooth, unit.kind));
                                jobs.push(ExportJob::Single {
                                    key: ExportKey::Single(unit.tooth),
                                    tooth: unit.tooth,
                                    path,
                                    crown,
                                });
                            }
                        }
                    } else if !units.is_empty() && units.iter().all(|u| u.mesh.is_some()) {
                        let path = dir.join(bridge_file_name(case_name, teeth));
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
        self.summary = None;
        self.progress = Some("Starting export\u{2026}".to_owned());
        self.dir = Some(dir);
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
                    } => {
                        let verb = if simplify { "Simplifying" } else { "Writing" };
                        let _ = tx.send(Message::Progress(format!(
                            "{verb} {tooth}\u{2026} {}/{total}",
                            n + 1
                        )));
                        poke();
                        let result = write_crown(&crown, &path, simplify).map(|w| (w, Some(crown)));
                        let _ = tx.send(Message::Done(key, result));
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
                Message::Crashed(keys, e) => {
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
            let written = self.results.values().filter_map(|r| r.as_ref().ok());
            self.summary = Some(Summary {
                dir: self.dir.take().unwrap_or_default(),
                files: written.clone().count(),
                bytes: written.map(|(w, _)| w.bytes).sum(),
                failed: self.results.values().filter(|r| r.is_err()).count(),
            });
            for (key, result) in &self.results {
                if let Err(e) = result {
                    eprintln!("dentcraft: export of {}: {e}", key.log_label());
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
            busy: self.progress.clone(),
            summary: self.summary.as_ref().map(Summary::line),
            folder: self.summary.as_ref().map(|s| s.dir.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_case::sanitize_case_filename as sanitize;
    use dentcraft_design::synthetic::crown_template;
    use dentcraft_design::{
        CrownParams, InnerSurfaceParams, StumpParams, auto_placement, build_crown, inner_surface,
        prepared_stump,
    };
    use glam::DVec3;

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn test_crown_at(center_x: f64) -> Crown {
        let mut die = prepared_stump(&StumpParams {
            segments: 96,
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
        build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap()
    }

    fn test_crown() -> Crown {
        test_crown_at(0.0)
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
        let targets: Vec<ExportTarget> = items.into_iter().map(ExportTarget::Single).collect();
        let step = ExportStep::new(None);
        let card = step.card(&targets, |tooth| (tooth != t(45)).then_some(7));
        let row = |f: Fdi| card.rows.iter().find(|r| r.tooth == f).unwrap();
        assert_eq!(row(t(36)).crown, Some((0, 0.6)));
        assert_eq!(row(t(46)).crown, None);
        assert_eq!(row(t(46)).anatomy_step, Some(7));
        assert_eq!(row(t(45)).anatomy_step, None);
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
        step.start(dir, case_name, targets);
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
