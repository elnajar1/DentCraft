//! The Finish & export step: every built crown, simplified within 2 µm with its margin locked,
//! written as a binary STL per tooth on a worker.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use dentcraft_case::{Fdi, Material, RestorationKind, Unit};
use dentcraft_design::{
    CheckStatus, Crown, InnerSurface, QualityInput, QualityReport, check_restoration,
    crown_margin_points,
};
use dentcraft_mesh::{DecimateOptions, decimate};
use eframe::egui;
use glam::DVec3;

/// Largest distance simplification may move the crown's surface, in millimetres.
pub const MAX_ERROR_MM: f64 = 0.002;

/// `<case name>_<FDI>_<kind>.stl`, e.g. "Smith_J_36_crown.stl".
pub fn file_name(case_name: &str, tooth: Fdi, kind: RestorationKind) -> String {
    dentcraft_case::unit_export_file_name(case_name, tooth, kind)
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
/// inner surface: without one the thickness floor of the material cannot block the export.
pub fn check_item(item: &PlanItem, material: &Material) -> Option<QualityReport> {
    let crown = item.crown.as_ref()?;
    let inner = item.usable_inner()?;
    let crown_margin = crown_margin_points(crown);
    let input = QualityInput {
        min_thickness_mm: material.min_wall_thickness,
        min_thickness_floor_mm: material.min_thickness_floor(),
        min_connector_area_mm2: material.min_connector_area,
        inner_surface: Some(&inner.mesh),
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

/// A crown written to disk.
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

enum Message {
    Progress(String),
    Done(Fdi, Result<(Written, Arc<Crown>), String>),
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
    pub busy: Option<String>,
    pub summary: Option<String>,
    pub folder: Option<PathBuf>,
}

/// The app side of the step: options, quality checks, the export worker and its results.
pub struct ExportStep {
    pub simplify: bool,
    rx: Option<Receiver<Message>>,
    progress: Option<String>,
    results: BTreeMap<Fdi, Result<(Written, Arc<Crown>), String>>,
    summary: Option<Summary>,
    /// Where the running export writes.
    dir: Option<PathBuf>,
    check_rx: Option<Receiver<CheckMessage>>,
    check_gen: u64,
    checked_snapshot: Option<CheckedSnapshot>,
    reports: BTreeMap<Fdi, QualityReport>,
    /// Why the last check gave no reports.
    check_error: Option<String>,
    /// The check the worker runs: [`check_items_sync`], replaced in tests.
    check: fn(&[PlanItem], &Material) -> BTreeMap<Fdi, QualityReport>,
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
            check_rx: None,
            check_gen: 0,
            checked_snapshot: None,
            reports: BTreeMap::new(),
            check_error: None,
            check: check_items_sync,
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
        if item.usable_inner().is_none() {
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
    pub fn start(
        &mut self,
        dir: PathBuf,
        case_name: &str,
        items: &[PlanItem],
        material: &Material,
    ) -> Result<(), String> {
        if self.busy() {
            return Err(
                "An export is already running. Wait for it to finish, then export again."
                    .to_owned(),
            );
        }
        let refused: Vec<String> = self
            .issues(items, material)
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
        let jobs: Vec<(Fdi, PathBuf, Arc<Crown>)> = items
            .iter()
            .filter_map(|i| {
                let path = dir.join(file_name(case_name, i.tooth, i.kind));
                i.crown.clone().map(|c| (i.tooth, path, c))
            })
            .collect();
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.results.clear();
        self.summary = None;
        self.progress = Some("Starting export\u{2026}".to_owned());
        self.dir = Some(dir);
        let simplify = self.simplify;
        let repaint = self.repaint.clone();
        let teeth: Vec<Fdi> = jobs.iter().map(|(tooth, _, _)| *tooth).collect();
        let done = tx.clone();
        let poke = move || {
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        };
        let poke_done = poke.clone();
        let work = move || {
            let total = jobs.len();
            for (n, (tooth, path, crown)) in jobs.into_iter().enumerate() {
                let verb = if simplify { "Simplifying" } else { "Writing" };
                let _ = tx.send(Message::Progress(format!(
                    "{verb} {tooth}\u{2026} {}/{total}",
                    n + 1
                )));
                poke();
                let result = write_crown(&crown, &path, simplify).map(|w| (w, crown));
                let _ = tx.send(Message::Done(tooth, result));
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
                Message::Crashed(teeth, e) => {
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
            let written = self.results.values().filter_map(|r| r.as_ref().ok());
            self.summary = Some(Summary {
                dir: self.dir.take().unwrap_or_default(),
                files: written.clone().count(),
                bytes: written.map(|(w, _)| w.bytes).sum(),
                failed: self.results.values().filter(|r| r.is_err()).count(),
            });
            for (tooth, result) in &self.results {
                if let Err(e) = result {
                    eprintln!("dentcraft: export of {tooth}: {e}");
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
            .filter(|(_, exported)| Arc::ptr_eq(exported, crown))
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
            busy: self.progress.clone(),
            summary: self.summary.as_ref().map(Summary::line),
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
    use dentcraft_case::sanitize_case_filename as sanitize;
    use dentcraft_design::synthetic::crown_template;
    use dentcraft_design::{
        CrownParams, InnerSurfaceParams, StumpParams, auto_placement, build_crown, inner_surface,
        prepared_stump,
    };

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn test_crown() -> Crown {
        let die = prepared_stump(&StumpParams {
            segments: 96,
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
        build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap()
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
        let started = step.start(dir.clone(), "Refused", items, material);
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
