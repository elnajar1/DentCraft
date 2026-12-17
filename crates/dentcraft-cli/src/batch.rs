//! Headless batch runner (`dentcraft-cli batch <dir>`).
//!
//! Processes every case folder inside `<dir>` through the existing single-case headless
//! [`dentcraft_mcp::Engine`] pipeline (open case, margin detection when no margin is saved,
//! crown design with defaults, STL export), never stops on a single failure, and writes
//! `batch-manifest.json` with per-case and per-unit status, reasons, timings and output files.

use std::any::Any;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dentcraft_case::{Case, Fdi};
use dentcraft_mcp::Engine;
use dentcraft_mcp::params::{
    CaseInfoOutput, DesignCrownArgs, DetectMarginArgs, ExportStlArgs, OpenCaseArgs, UnitStatus,
};
use serde::{Deserialize, Serialize};

/// Format identifier written into `batch-manifest.json`.
pub const MANIFEST_FORMAT: &str = "dentcraft-batch-manifest";
/// Schema version written into `batch-manifest.json`.
pub const MANIFEST_VERSION: u32 = 1;
/// Manifest filename written into the batch output directory.
pub const MANIFEST_FILE_NAME: &str = "batch-manifest.json";

/// Dedicated geometry worker stack size (64 MiB), matching `dentcraft-mcp` and the desktop app
/// so deep BVH / margin-tracing recursion never overflows the default OS thread stack.
const WORKER_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Optional per-case seed file (`FDI@x,y,z` or `FDI x y z` per line).
const SEEDS_FILE_NAME: &str = "seeds.txt";

/// Outcome status for a case or unit in `batch-manifest.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BatchStatus {
    Ready,
    NeedsCheck,
    Failed,
}

/// Top-level `batch-manifest.json` document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BatchManifest {
    pub format: String,
    pub version: u32,
    pub input_dir: String,
    pub output_dir: String,
    pub jobs: usize,
    pub elapsed_ms: u64,
    pub summary: BatchSummary,
    pub cases: Vec<CaseReport>,
}

/// Aggregate case and unit counts in [`BatchManifest`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchSummary {
    pub total_cases: usize,
    pub ready_cases: usize,
    pub needs_check_cases: usize,
    pub failed_cases: usize,
    pub total_units: usize,
    pub ready_units: usize,
    pub needs_check_units: usize,
    pub failed_units: usize,
}

impl BatchSummary {
    fn from_cases(cases: &[CaseReport]) -> Self {
        let mut s = Self {
            total_cases: cases.len(),
            ..Self::default()
        };
        for case in cases {
            match case.status {
                BatchStatus::Ready => s.ready_cases += 1,
                BatchStatus::NeedsCheck => s.needs_check_cases += 1,
                BatchStatus::Failed => s.failed_cases += 1,
            }
            s.total_units += case.units.len();
            for unit in &case.units {
                match unit.status {
                    BatchStatus::Ready => s.ready_units += 1,
                    BatchStatus::NeedsCheck => s.needs_check_units += 1,
                    BatchStatus::Failed => s.failed_units += 1,
                }
            }
        }
        s
    }
}

/// Result for one case folder inside the batch input directory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseReport {
    /// Subdirectory name inside the batch input folder.
    pub id: String,
    /// Case display name (from `.dentcraft` when readable, else folder name).
    pub name: String,
    /// Path to the case folder.
    pub case_dir: String,
    /// Path to the `.dentcraft` file, when found.
    pub case_file: Option<String>,
    pub status: BatchStatus,
    pub reason: Option<String>,
    pub elapsed_ms: u64,
    pub output_files: Vec<String>,
    pub units: Vec<UnitReport>,
}

/// Result for one restoration unit inside a case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnitReport {
    pub tooth: u8,
    pub kind: String,
    pub status: BatchStatus,
    pub reason: Option<String>,
    pub elapsed_ms: u64,
    pub output_files: Vec<String>,
    pub notes: Vec<String>,
}

/// Configuration for [`run_batch`].
#[derive(Clone, Debug)]
pub struct BatchOptions {
    /// Output directory for exported STLs and `batch-manifest.json` (`None` uses `<dir>`).
    pub out: Option<PathBuf>,
    /// Maximum number of cases to process concurrently (must be `>= 1`).
    pub jobs: usize,
    /// Optional user tooth library folder (`None` checks `DENTCRAFT_TOOTH_LIBRARY`, then parametric).
    pub tooth_library: Option<PathBuf>,
    /// When true and `tooth_library` is `None`, ignores `DENTCRAFT_TOOTH_LIBRARY` so tests stay
    /// isolated from the host environment.
    pub ignore_env_tooth_library: bool,
    /// Optional inner-surface grid step override in mm (`None` uses the engine default).
    pub grid_step_mm: Option<f64>,
}

impl Default for BatchOptions {
    fn default() -> Self {
        Self {
            out: None,
            jobs: default_jobs(),
            tooth_library: None,
            ignore_env_tooth_library: false,
            grid_step_mm: None,
        }
    }
}

/// Default concurrency when `--jobs` is omitted.
pub fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .max(1)
}

/// Runs the headless batch pipeline over every case folder in `dir` and writes
/// `batch-manifest.json` into the resolved output directory.
pub fn run_batch(dir: &Path, options: &BatchOptions) -> Result<(BatchManifest, PathBuf), String> {
    if options.jobs == 0 {
        return Err("--jobs must be at least 1".into());
    }
    let meta = std::fs::metadata(dir)
        .map_err(|e| format!("cannot access batch directory '{}': {e}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!("'{}' is not a directory", dir.display()));
    }

    let out_dir = options.out.clone().unwrap_or_else(|| dir.to_path_buf());
    std::fs::create_dir_all(&out_dir).map_err(|e| {
        format!(
            "failed to create output directory '{}': {e}",
            out_dir.display()
        )
    })?;

    let separate_out = match (std::fs::canonicalize(dir), std::fs::canonicalize(&out_dir)) {
        (Ok(a), Ok(b)) => a != b,
        _ => dir != out_dir,
    };

    let case_dirs = discover_case_dirs(dir)?;
    let batch_start = Instant::now();
    let cases = run_cases_parallel(&case_dirs, &out_dir, separate_out, options)?;
    let elapsed_ms = elapsed_millis(batch_start);
    let summary = BatchSummary::from_cases(&cases);

    let manifest = BatchManifest {
        format: MANIFEST_FORMAT.into(),
        version: MANIFEST_VERSION,
        input_dir: dir.display().to_string(),
        output_dir: out_dir.display().to_string(),
        jobs: options.jobs,
        elapsed_ms,
        summary,
        cases,
    };

    let manifest_path = out_dir.join(MANIFEST_FILE_NAME);
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("failed to serialize {MANIFEST_FILE_NAME}: {e}"))?;
    std::fs::write(&manifest_path, format!("{json}\n"))
        .map_err(|e| format!("failed to write '{}': {e}", manifest_path.display()))?;

    Ok((manifest, manifest_path))
}

/// Concise human-readable summary printed to stdout when a batch run finishes.
pub fn format_batch_summary(manifest: &BatchManifest, manifest_path: &Path) -> String {
    let s = &manifest.summary;
    format!(
        "batch: {} case{} ({} ready, {} needs-check, {} failed), {} unit{} ({} ready, {} needs-check, {} failed) in {:.2} s\nmanifest: {}\n",
        s.total_cases,
        if s.total_cases == 1 { "" } else { "s" },
        s.ready_cases,
        s.needs_check_cases,
        s.failed_cases,
        s.total_units,
        if s.total_units == 1 { "" } else { "s" },
        s.ready_units,
        s.needs_check_units,
        s.failed_units,
        manifest.elapsed_ms as f64 / 1000.0,
        manifest_path.display(),
    )
}

fn elapsed_millis(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn discover_case_dirs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to read batch directory '{}': {e}", dir.display()))?;
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("failed to read entry in '{}': {e}", dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("failed to inspect '{}': {e}", entry.path().display()))?;
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        dirs.push((name, entry.path()));
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(dirs.into_iter().map(|(_, p)| p).collect())
}

fn run_cases_parallel(
    case_dirs: &[PathBuf],
    out_dir: &Path,
    separate_out: bool,
    options: &BatchOptions,
) -> Result<Vec<CaseReport>, String> {
    if case_dirs.is_empty() {
        return Ok(Vec::new());
    }

    let total = case_dirs.len();
    let worker_count = options.jobs.clamp(1, total);
    let dirs = Arc::new(case_dirs.to_vec());
    let out_dir = Arc::new(out_dir.to_path_buf());
    let options = Arc::new(options.clone());
    let next = Arc::new(AtomicUsize::new(0));
    let results: Arc<Mutex<Vec<Option<CaseReport>>>> = Arc::new(Mutex::new(vec![None; total]));

    let mut handles = Vec::with_capacity(worker_count);
    for worker_id in 0..worker_count {
        let dirs = Arc::clone(&dirs);
        let out_dir = Arc::clone(&out_dir);
        let options = Arc::clone(&options);
        let next = Arc::clone(&next);
        let results = Arc::clone(&results);
        let handle = std::thread::Builder::new()
            .name(format!("dentcraft-batch-{worker_id}"))
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || {
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let report = process_case_guarded(&dirs[idx], &out_dir, separate_out, &options);
                    let mut guard = results.lock().unwrap_or_else(|e| e.into_inner());
                    guard[idx] = Some(report);
                }
            })
            .map_err(|e| format!("failed to spawn batch worker thread: {e}"))?;
        handles.push(handle);
    }

    for handle in handles {
        let _ = handle.join();
    }

    let mut guard = results.lock().unwrap_or_else(|e| e.into_inner());
    Ok(guard
        .iter_mut()
        .enumerate()
        .map(|(idx, slot)| {
            slot.take().unwrap_or_else(|| {
                let id = folder_id(&case_dirs[idx]);
                CaseReport {
                    id: id.clone(),
                    name: id,
                    case_dir: case_dirs[idx].display().to_string(),
                    case_file: None,
                    status: BatchStatus::Failed,
                    reason: Some("batch worker terminated unexpectedly".into()),
                    elapsed_ms: 0,
                    output_files: Vec::new(),
                    units: Vec::new(),
                }
            })
        })
        .collect())
}

fn folder_id(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "case".into())
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected internal panic".to_string()
    }
}

fn process_case_guarded(
    case_dir: &Path,
    out_dir: &Path,
    separate_out: bool,
    options: &BatchOptions,
) -> CaseReport {
    let start = Instant::now();
    match catch_unwind(AssertUnwindSafe(|| {
        process_case(case_dir, out_dir, separate_out, options)
    })) {
        Ok(report) => report,
        Err(payload) => {
            let id = folder_id(case_dir);
            CaseReport {
                id: id.clone(),
                name: id,
                case_dir: case_dir.display().to_string(),
                case_file: None,
                status: BatchStatus::Failed,
                reason: Some(format!(
                    "internal panic: {}",
                    panic_message(payload.as_ref())
                )),
                elapsed_ms: elapsed_millis(start),
                output_files: Vec::new(),
                units: Vec::new(),
            }
        }
    }
}

fn process_case(
    case_dir: &Path,
    out_dir: &Path,
    separate_out: bool,
    options: &BatchOptions,
) -> CaseReport {
    let case_start = Instant::now();
    let id = folder_id(case_dir);
    let case_dir_str = case_dir.display().to_string();

    let case_file = match find_case_file(case_dir) {
        Ok(path) => path,
        Err(reason) => {
            return CaseReport {
                id: id.clone(),
                name: id,
                case_dir: case_dir_str,
                case_file: None,
                status: BatchStatus::Failed,
                reason: Some(reason),
                elapsed_ms: elapsed_millis(case_start),
                output_files: Vec::new(),
                units: Vec::new(),
            };
        }
    };
    let case_file_str = case_file.display().to_string();

    let seeds = match load_optional_seeds(case_dir) {
        Ok(map) => map,
        Err(reason) => {
            let (name, units) = failed_units_from_case_file(&case_file, &reason);
            return CaseReport {
                id: id.clone(),
                name: name.unwrap_or(id),
                case_dir: case_dir_str,
                case_file: Some(case_file_str),
                status: BatchStatus::Failed,
                reason: Some(reason),
                elapsed_ms: elapsed_millis(case_start),
                output_files: Vec::new(),
                units,
            };
        }
    };

    let tooth_library = match &options.tooth_library {
        Some(path) => Some(path.display().to_string()),
        None if options.ignore_env_tooth_library => Some(String::new()),
        None => None,
    };

    // Reuse dentcraft-mcp's single-case Engine directly.
    let mut engine = Engine::default();
    let case_info = match engine.open_case(OpenCaseArgs {
        case_file: Some(case_file_str.clone()),
        tooth_library,
        ..OpenCaseArgs::default()
    }) {
        Ok(info) => info,
        Err(err) => {
            let (name, units) = failed_units_from_case_file(&case_file, &err);
            return CaseReport {
                id: id.clone(),
                name: name.unwrap_or(id),
                case_dir: case_dir_str,
                case_file: Some(case_file_str),
                status: BatchStatus::Failed,
                reason: Some(err),
                elapsed_ms: elapsed_millis(case_start),
                output_files: Vec::new(),
                units,
            };
        }
    };

    if case_info.units.is_empty() {
        return CaseReport {
            id,
            name: case_info.name,
            case_dir: case_dir_str,
            case_file: Some(case_file_str),
            status: BatchStatus::Failed,
            reason: Some("case has no restoration units".into()),
            elapsed_ms: elapsed_millis(case_start),
            output_files: Vec::new(),
            units: Vec::new(),
        };
    }

    let case_out_dir = if separate_out {
        out_dir.join(&id)
    } else {
        case_dir.join("export")
    };

    let mut ordered_units = case_info.units.clone();
    ordered_units.sort_by_key(|u| {
        Fdi::new(u.tooth)
            .map(|f| (f.arch() as u8, f.arch_index(), u.tooth))
            .unwrap_or((u8::MAX, u8::MAX, u.tooth))
    });

    let mut unit_reports = Vec::with_capacity(ordered_units.len());
    for unit in &ordered_units {
        unit_reports.push(process_unit(
            &mut engine,
            &case_info,
            unit,
            seeds.get(&unit.tooth).copied(),
            &case_out_dir,
            options.grid_step_mm,
        ));
    }

    let output_files: Vec<String> = unit_reports
        .iter()
        .flat_map(|u| u.output_files.iter().cloned())
        .collect();
    let (status, reason) = rollup_case_status(&unit_reports, &case_info.validation_issues);

    CaseReport {
        id,
        name: case_info.name,
        case_dir: case_dir_str,
        case_file: Some(case_file_str),
        status,
        reason,
        elapsed_ms: elapsed_millis(case_start),
        output_files,
        units: unit_reports,
    }
}

fn process_unit(
    engine: &mut Engine,
    case_info: &CaseInfoOutput,
    unit: &UnitStatus,
    seed_mm: Option<[f64; 3]>,
    case_out_dir: &Path,
    grid_step_mm: Option<f64>,
) -> UnitReport {
    let unit_start = Instant::now();
    let mut notes = Vec::new();
    let mut check_reasons = Vec::new();

    if unit.kind != "crown" {
        return UnitReport {
            tooth: unit.tooth,
            kind: unit.kind.clone(),
            status: BatchStatus::Failed,
            reason: Some(format!(
                "tooth {} is configured as {}, not crown; only crown units are supported",
                unit.tooth, unit.kind
            )),
            elapsed_ms: elapsed_millis(unit_start),
            output_files: Vec::new(),
            notes,
        };
    }

    if !unit.has_margin {
        let margin_res = match seed_mm {
            Some(seed) => engine.detect_margin(DetectMarginArgs {
                tooth: unit.tooth,
                seed_mm: seed,
                axis: None,
            }),
            None => engine.auto_detect_margin(unit.tooth),
        };
        match margin_res {
            Ok(margin_out) => {
                if margin_out.fallback_pass {
                    let note = "Margin was detected with a fallback search and may sit above the finish line.";
                    notes.push(note.into());
                    check_reasons.push("margin detection used fallback search".into());
                }
            }
            Err(err) => {
                return UnitReport {
                    tooth: unit.tooth,
                    kind: unit.kind.clone(),
                    status: BatchStatus::Failed,
                    reason: Some(format!("margin detection: {err}")),
                    elapsed_ms: elapsed_millis(unit_start),
                    output_files: Vec::new(),
                    notes,
                };
            }
        }
    }

    let crown_out = match engine.design_crown(DesignCrownArgs {
        tooth: unit.tooth,
        insertion_axis: None,
        prep_seed_mm: None,
        adapt_contacts: Some(true),
        grid_step_mm,
    }) {
        Ok(out) => out,
        Err(err) => {
            return UnitReport {
                tooth: unit.tooth,
                kind: unit.kind.clone(),
                status: BatchStatus::Failed,
                reason: Some(format!("design crown: {err}")),
                elapsed_ms: elapsed_millis(unit_start),
                output_files: Vec::new(),
                notes,
            };
        }
    };

    if !crown_out.notes.is_empty() {
        notes.extend(crown_out.notes.iter().cloned());
        check_reasons.extend(crown_out.notes.iter().cloned());
    }
    if let Some(ref contacts) = crown_out.contacts {
        if !contacts.adapted
            && !check_reasons
                .iter()
                .any(|r| r.to_ascii_lowercase().contains("contact adaptation"))
        {
            check_reasons.push("contact adaptation skipped".into());
        }
        if !contacts.thickness_ok {
            check_reasons.push("contact adaptation reached minimum thickness limit".into());
        }
    }
    if !crown_out.closed {
        check_reasons.push("crown mesh is not watertight".into());
    }

    let stl_path = case_out_dir.join(export_file_name(&case_info.name, unit.tooth, &unit.kind));
    let export_out = match engine.export_stl(ExportStlArgs {
        path: stl_path.display().to_string(),
        tooth: Some(unit.tooth),
        target: Some("crown".into()),
        scan_role: None,
    }) {
        Ok(out) => out,
        Err(err) => {
            return UnitReport {
                tooth: unit.tooth,
                kind: unit.kind.clone(),
                status: BatchStatus::Failed,
                reason: Some(format!("export stl: {err}")),
                elapsed_ms: elapsed_millis(unit_start),
                output_files: Vec::new(),
                notes,
            };
        }
    };

    if !export_out.closed && !check_reasons.iter().any(|r| r.contains("watertight")) {
        check_reasons.push("exported STL is not watertight".into());
    }

    let (status, reason) = if check_reasons.is_empty() {
        (BatchStatus::Ready, None)
    } else {
        (BatchStatus::NeedsCheck, Some(check_reasons.join("; ")))
    };

    UnitReport {
        tooth: unit.tooth,
        kind: unit.kind.clone(),
        status,
        reason,
        elapsed_ms: elapsed_millis(unit_start),
        output_files: vec![export_out.path],
        notes,
    }
}

fn rollup_case_status(
    units: &[UnitReport],
    validation_issues: &[String],
) -> (BatchStatus, Option<String>) {
    let failed: Vec<String> = units
        .iter()
        .filter(|u| u.status == BatchStatus::Failed)
        .map(|u| {
            let detail = u.reason.as_deref().unwrap_or("unit failed");
            format!("tooth {}: {detail}", u.tooth)
        })
        .collect();
    if !failed.is_empty() {
        return (BatchStatus::Failed, Some(failed.join("; ")));
    }

    let mut checks: Vec<String> = units
        .iter()
        .filter(|u| u.status == BatchStatus::NeedsCheck)
        .map(|u| {
            let detail = u.reason.as_deref().unwrap_or("needs check");
            format!("tooth {}: {detail}", u.tooth)
        })
        .collect();
    checks.extend(validation_issues.iter().cloned());
    if !checks.is_empty() {
        return (BatchStatus::NeedsCheck, Some(checks.join("; ")));
    }

    (BatchStatus::Ready, None)
}

fn failed_units_from_case_file(
    case_file: &Path,
    reason: &str,
) -> (Option<String>, Vec<UnitReport>) {
    let Ok(case) = Case::load(case_file) else {
        return (None, Vec::new());
    };
    let mut units = case.units;
    units.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));
    let reports = units
        .into_iter()
        .map(|u| UnitReport {
            tooth: u.tooth.code(),
            kind: u.kind.label().to_ascii_lowercase(),
            status: BatchStatus::Failed,
            reason: Some(reason.to_owned()),
            elapsed_ms: 0,
            output_files: Vec::new(),
            notes: Vec::new(),
        })
        .collect();
    (Some(case.name), reports)
}

fn find_case_file(case_dir: &Path) -> Result<PathBuf, String> {
    let entries = std::fs::read_dir(case_dir)
        .map_err(|e| format!("failed to read case folder '{}': {e}", case_dir.display()))?;
    let mut matches: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("failed to read entry in '{}': {e}", case_dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("failed to inspect '{}': {e}", entry.path().display()))?;
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("dentcraft"))
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            matches.push((name, path));
        }
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    match matches.len() {
        0 => Err("no .dentcraft case file found in folder".into()),
        1 => Ok(matches.into_iter().next().unwrap().1),
        _ => {
            if let Some((_, preferred)) = matches
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("case.dentcraft"))
            {
                return Ok(preferred.clone());
            }
            let names: Vec<&str> = matches.iter().map(|(n, _)| n.as_str()).collect();
            Err(format!(
                "multiple .dentcraft files found in folder ({})",
                names.join(", ")
            ))
        }
    }
}

fn load_optional_seeds(case_dir: &Path) -> Result<BTreeMap<u8, [f64; 3]>, String> {
    let path = case_dir.join(SEEDS_FILE_NAME);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    parse_seeds_text(&text)
}

/// Parses optional `seeds.txt` lines (`FDI@x,y,z`, `FDI x y z`, or `FDI,x,y,z`),
/// ignoring blank lines and `#` comments.
fn parse_seeds_text(text: &str) -> Result<BTreeMap<u8, [f64; 3]>, String> {
    let mut seeds = BTreeMap::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let line_no = idx + 1;
        let (tooth_str, coords): (&str, Vec<&str>) =
            if let Some((tooth, rest)) = line.split_once('@') {
                (tooth.trim(), rest.split(',').map(str::trim).collect())
            } else if line.contains(',') {
                let parts: Vec<&str> = line.split(',').map(str::trim).collect();
                if parts.len() != 4 {
                    return Err(format!(
                        "{SEEDS_FILE_NAME}:{line_no}: expected FDI@x,y,z or FDI x y z"
                    ));
                }
                (parts[0], parts[1..].to_vec())
            } else {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() != 4 {
                    return Err(format!(
                        "{SEEDS_FILE_NAME}:{line_no}: expected FDI@x,y,z or FDI x y z"
                    ));
                }
                (parts[0], parts[1..].to_vec())
            };

        let code: u8 = tooth_str
            .parse()
            .map_err(|_| format!("{SEEDS_FILE_NAME}:{line_no}: invalid tooth '{tooth_str}'"))?;
        let fdi = Fdi::new(code).map_err(|e| format!("{SEEDS_FILE_NAME}:{line_no}: {e}"))?;
        if coords.len() != 3 {
            return Err(format!(
                "{SEEDS_FILE_NAME}:{line_no}: expected 3 coordinates (x,y,z)"
            ));
        }
        let mut xyz = [0.0; 3];
        for (slot, part) in xyz.iter_mut().zip(coords) {
            let v: f64 = part
                .parse()
                .map_err(|_| format!("{SEEDS_FILE_NAME}:{line_no}: invalid coordinate '{part}'"))?;
            if !v.is_finite() {
                return Err(format!(
                    "{SEEDS_FILE_NAME}:{line_no}: coordinate must be finite"
                ));
            }
            *slot = v;
        }
        seeds.insert(fdi.code(), xyz);
    }
    Ok(seeds)
}

fn sanitize_file_stem(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "case".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn export_file_name(case_name: &str, tooth: u8, kind: &str) -> String {
    format!(
        "{}_{tooth}_{}.stl",
        sanitize_file_stem(case_name),
        kind.to_ascii_lowercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_anatomy::crown as parametric_crown;
    use dentcraft_case::{JawFrame, RestorationKind, Scan, ScanRole};
    use dentcraft_design::{StumpParams, ToothParams, prepared_stump, prepared_tooth};
    use dentcraft_io::{load_mesh, save_mesh};

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-cli-batch-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_options(
        out: Option<PathBuf>,
        jobs: usize,
        tooth_library: Option<PathBuf>,
    ) -> BatchOptions {
        BatchOptions {
            out,
            jobs,
            tooth_library,
            ignore_env_tooth_library: true,
            grid_step_mm: Some(0.08),
        }
    }

    fn write_good_auto_margin_case(case_dir: &Path, name: &str, tooth: u8) {
        std::fs::create_dir_all(case_dir).unwrap();
        let die = prepared_tooth(&ToothParams::default()).unwrap();
        save_mesh(&case_dir.join("lower.stl"), &die.mesh).unwrap();

        let mut case = Case::new(name);
        case.set_unit(Fdi::new(tooth).unwrap(), RestorationKind::Crown);
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: PathBuf::from("lower.stl"),
        });
        case.design.jaw_frame = Some(JawFrame {
            origin: [0.0, 0.0, 0.0],
            occlusal: [0.0, 0.0, 1.0],
            forward: [0.0, 1.0, 0.0],
            upper: Some(false),
        });
        case.save(&case_dir.join("case.dentcraft")).unwrap();
    }

    fn write_good_saved_margin_case(case_dir: &Path, name: &str, tooth: u8) -> Case {
        std::fs::create_dir_all(case_dir).unwrap();
        let stump = prepared_stump(&StumpParams::default()).unwrap();
        save_mesh(&case_dir.join("lower.stl"), &stump.mesh).unwrap();

        let fdi = Fdi::new(tooth).unwrap();
        let mut case = Case::new(name);
        case.set_unit(fdi, RestorationKind::Crown);
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: PathBuf::from("lower.stl"),
        });
        case.design.teeth.entry(fdi).or_default().margin = Some(stump.margin);
        case.design.teeth.entry(fdi).or_default().insertion_axis = Some(stump.axis);
        case.save(&case_dir.join("case.dentcraft")).unwrap();
        case
    }

    fn write_broken_scan_case(case_dir: &Path, name: &str, tooth: u8) {
        std::fs::create_dir_all(case_dir).unwrap();
        std::fs::write(case_dir.join("broken.stl"), b"not a valid stl file").unwrap();

        let mut case = Case::new(name);
        case.set_unit(Fdi::new(tooth).unwrap(), RestorationKind::Crown);
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: PathBuf::from("broken.stl"),
        });
        case.save(&case_dir.join("case.dentcraft")).unwrap();
    }

    #[test]
    fn batch_processes_good_and_broken_cases_and_writes_manifest() {
        let root = temp_dir("good-and-broken");
        let input = root.join("cases");
        let out = root.join("out");
        write_good_auto_margin_case(&input.join("01-good"), "Good Prep", 36);
        write_broken_scan_case(&input.join("02-broken"), "Broken Scan", 36);

        let (manifest, manifest_path) =
            run_batch(&input, &test_options(Some(out.clone()), 2, None)).unwrap();

        assert_eq!(manifest_path, out.join(MANIFEST_FILE_NAME));
        assert!(manifest_path.is_file());

        // Round-trip the manifest from disk to verify the JSON on disk matches.
        let disk_text = std::fs::read_to_string(&manifest_path).unwrap();
        let disk: BatchManifest = serde_json::from_str(&disk_text).unwrap();
        assert_eq!(disk, manifest);
        assert_eq!(disk.format, MANIFEST_FORMAT);
        assert_eq!(disk.version, MANIFEST_VERSION);
        assert_eq!(disk.cases.len(), 2);
        assert_eq!(disk.summary.total_cases, 2);
        assert_eq!(disk.summary.ready_cases, 1);
        assert_eq!(disk.summary.needs_check_cases, 0);
        assert_eq!(disk.summary.failed_cases, 1);
        assert_eq!(disk.summary.total_units, 2);
        assert_eq!(disk.summary.ready_units, 1);
        assert_eq!(disk.summary.failed_units, 1);

        let good = &disk.cases[0];
        assert_eq!(good.id, "01-good");
        assert_eq!(good.name, "Good Prep");
        assert_eq!(good.status, BatchStatus::Ready);
        assert_eq!(good.reason, None);
        assert_eq!(good.units.len(), 1);
        assert_eq!(good.units[0].tooth, 36);
        assert_eq!(good.units[0].status, BatchStatus::Ready);
        assert_eq!(good.output_files.len(), 1);
        let stl_path = Path::new(&good.output_files[0]);
        assert!(stl_path.is_file(), "exported STL missing: {stl_path:?}");
        let exported = load_mesh(stl_path).unwrap();
        assert!(exported.is_closed(), "exported crown must be watertight");

        let broken = &disk.cases[1];
        assert_eq!(broken.id, "02-broken");
        assert_eq!(broken.name, "Broken Scan");
        assert_eq!(broken.status, BatchStatus::Failed);
        let reason = broken.reason.as_deref().unwrap_or("");
        assert!(
            reason.contains("failed to load lower scan"),
            "unexpected failure reason: {reason}"
        );
        assert!(broken.output_files.is_empty());
        assert_eq!(broken.units.len(), 1);
        assert_eq!(broken.units[0].tooth, 36);
        assert_eq!(broken.units[0].status, BatchStatus::Failed);
        assert!(broken.units[0].reason.is_some());

        let summary_line = format_batch_summary(&disk, &manifest_path);
        assert!(summary_line.contains("2 cases (1 ready, 0 needs-check, 1 failed)"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_flags_needs_check_on_library_fallback_with_default_output_dir() {
        let root = temp_dir("needs-check");
        let input = root.join("cases");
        let lib_dir = root.join("lib");
        std::fs::create_dir_all(&lib_dir).unwrap();

        // Build a minimal valid user library that only serves tooth 11, so tooth 36 falls back
        // to the parametric library with a review note.
        let t11 = parametric_crown(Fdi::new(11).unwrap(), &Default::default());
        save_mesh(&lib_dir.join("t11.stl"), &t11.mesh).unwrap();
        std::fs::write(
            lib_dir.join("library.json"),
            r#"{"teeth":[{"file":"t11.stl","serves":[11],"occlusal":[0,0,1],"facial":[0,1,0],"cervical":[0,0,0]}]}"#,
        )
        .unwrap();

        write_good_saved_margin_case(&input.join("case-36"), "Fallback 36", 36);

        let (manifest, manifest_path) =
            run_batch(&input, &test_options(None, 1, Some(lib_dir))).unwrap();

        assert_eq!(manifest_path, input.join(MANIFEST_FILE_NAME));
        assert_eq!(manifest.summary.needs_check_cases, 1);
        assert_eq!(manifest.summary.needs_check_units, 1);
        let case = &manifest.cases[0];
        assert_eq!(case.status, BatchStatus::NeedsCheck);
        assert!(
            case.reason
                .as_deref()
                .unwrap_or("")
                .contains("not present in user library"),
            "{:?}",
            case.reason
        );
        assert_eq!(case.units[0].status, BatchStatus::NeedsCheck);
        assert_eq!(case.output_files.len(), 1);
        let stl = Path::new(&case.output_files[0]);
        assert!(stl.starts_with(input.join("case-36").join("export")));
        assert!(load_mesh(stl).unwrap().is_closed());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_continues_across_missing_case_file_and_partial_unit_failure() {
        let root = temp_dir("partial");
        let input = root.join("cases");
        let out = root.join("out");

        // Folder without a .dentcraft file.
        std::fs::create_dir_all(input.join("01-empty")).unwrap();
        std::fs::write(input.join("01-empty").join("notes.txt"), "hello").unwrap();

        // Folder with one good crown unit (36) and one unsupported pontic unit (35).
        let mixed_dir = input.join("02-mixed");
        let mut case = write_good_saved_margin_case(&mixed_dir, "Mixed Units", 36);
        case.set_unit(Fdi::new(35).unwrap(), RestorationKind::Pontic);
        case.save(&mixed_dir.join("case.dentcraft")).unwrap();

        let (manifest, _) = run_batch(&input, &test_options(Some(out), 2, None)).unwrap();
        assert_eq!(manifest.cases.len(), 2);

        assert_eq!(manifest.cases[0].id, "01-empty");
        assert_eq!(manifest.cases[0].status, BatchStatus::Failed);
        assert!(
            manifest.cases[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("no .dentcraft case file")
        );

        let mixed = &manifest.cases[1];
        assert_eq!(mixed.id, "02-mixed");
        assert_eq!(mixed.status, BatchStatus::Failed);
        assert_eq!(mixed.units.len(), 2);
        let u35 = mixed.units.iter().find(|u| u.tooth == 35).unwrap();
        let u36 = mixed.units.iter().find(|u| u.tooth == 36).unwrap();
        assert_eq!(u35.status, BatchStatus::Failed);
        assert!(u35.reason.as_deref().unwrap_or("").contains("pontic"));
        assert_eq!(u36.status, BatchStatus::Ready);
        assert_eq!(u36.output_files.len(), 1);
        assert!(Path::new(&u36.output_files[0]).is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_uses_optional_seeds_file_and_parses_formats() {
        let parsed = parse_seeds_text(
            "# comment\n\n36@1.5,-2.0,12.0\n14 0.5 1.0 9.5 # inline\n26,3.0,4.0,5.0\n",
        )
        .unwrap();
        assert_eq!(parsed.get(&36), Some(&[1.5, -2.0, 12.0]));
        assert_eq!(parsed.get(&14), Some(&[0.5, 1.0, 9.5]));
        assert_eq!(parsed.get(&26), Some(&[3.0, 4.0, 5.0]));
        assert!(parse_seeds_text("99@0,0,0").is_err());
        assert!(parse_seeds_text("36@1,2").is_err());
        assert!(parse_seeds_text("36 NaN 0 0").is_err());

        let root = temp_dir("seeds");
        let input = root.join("cases");
        let out = root.join("out");
        let case_dir = input.join("seeded-36");
        write_good_auto_margin_case(&case_dir, "Seeded 36", 36);
        std::fs::write(case_dir.join(SEEDS_FILE_NAME), "36@0.0,0.0,12.0\n").unwrap();

        let (manifest, _) = run_batch(&input, &test_options(Some(out), 1, None)).unwrap();
        assert_eq!(manifest.cases[0].status, BatchStatus::Ready);
        assert_eq!(manifest.cases[0].units[0].status, BatchStatus::Ready);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_validates_inputs_and_handles_empty_folder() {
        let root = temp_dir("empty-and-invalid");
        let missing = root.join("does-not-exist");
        assert!(run_batch(&missing, &test_options(None, 1, None)).is_err());

        let file = root.join("not-a-dir.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(run_batch(&file, &test_options(None, 1, None)).is_err());

        let empty = root.join("empty-cases");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(run_batch(&empty, &test_options(None, 0, None)).is_err());

        let (manifest, manifest_path) = run_batch(&empty, &test_options(None, 2, None)).unwrap();
        assert!(manifest.cases.is_empty());
        assert_eq!(manifest.summary.total_cases, 0);
        assert!(manifest_path.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }
}
