//! Headless batch runner (`dentcraft-cli batch <dir>`).
//!
//! Processes every case folder inside `<dir>` through the existing single-case headless
//! [`dentcraft_mcp::Engine`] pipeline (open case, margin detection when no margin is saved,
//! crown design with defaults, STL export), never stops on a single failure, and writes
//! `batch-manifest.json` with per-case and per-unit status, reasons, timings and output files.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dentcraft_case::{Case, Fdi};
use dentcraft_mcp::Engine;
use dentcraft_mcp::params::{
    CaseInfoOutput, DesignCrownArgs, DesignCrownOutput, DetectMarginArgs, ExportStlArgs,
    OpenCaseArgs, UnitStatus,
};
use serde::{Deserialize, Serialize};

/// Format identifier written into `batch-manifest.json`.
pub const MANIFEST_FORMAT: &str = "dentcraft-batch-manifest";
/// Schema version written into `batch-manifest.json`.
pub const MANIFEST_VERSION: u32 = 1;
/// Manifest filename written into the batch output directory.
pub const MANIFEST_FILE_NAME: &str = "batch-manifest.json";
/// Default output subdirectory inside `<dir>` when `--out` is omitted.
pub const DEFAULT_OUT_DIR_NAME: &str = "batch-out";
/// Per-case output subdirectory inside a case folder when `--out` equals `<dir>`.
const SAME_DIR_EXPORT_NAME: &str = "batch-export";
/// Marker file written inside per-case output folders created by the batch runner so re-runs only
/// clear directories the batch itself created.
const CASE_OUT_MARKER_NAME: &str = ".dentcraft-batch-out";

/// Minimum 3D separation (mm) between two units' margin seeds on the same arch.
const MIN_SEED_SEPARATION_MM: f64 = 1.0;
/// Minimum 3D separation (mm) between two units' detected margin centroids on the same arch.
const MIN_MARGIN_CENTROID_SEPARATION_MM: f64 = 2.0;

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
    /// Output directory for exported STLs and `batch-manifest.json`
    /// (`None` uses `<dir>/batch-out`).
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

    let out_dir = options
        .out
        .clone()
        .unwrap_or_else(|| dir.join(DEFAULT_OUT_DIR_NAME));
    validate_output_dir(dir, &out_dir)?;
    std::fs::create_dir_all(&out_dir).map_err(|e| {
        format!(
            "failed to create output directory '{}': {e}",
            out_dir.display()
        )
    })?;

    let same_as_input = match (std::fs::canonicalize(dir), std::fs::canonicalize(&out_dir)) {
        (Ok(a), Ok(b)) => a == b,
        _ => dir == out_dir,
    };

    let case_dirs = discover_case_dirs(dir, &out_dir)?;
    if !same_as_input {
        prune_stale_case_outputs(&out_dir, &case_dirs)?;
    }
    let batch_start = Instant::now();
    let cases = run_cases_parallel(&case_dirs, &out_dir, same_as_input, options)?;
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

fn discover_case_dirs(dir: &Path, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let canonical_out = std::fs::canonicalize(out_dir).ok();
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
        let path = entry.path();
        if is_output_dir_entry(&path, out_dir, canonical_out.as_deref()) {
            continue;
        }
        dirs.push((name, path));
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(dirs.into_iter().map(|(_, p)| p).collect())
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_) | Component::ParentDir)
                ) {
                    out.push(comp.as_os_str());
                } else {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_path_for_comparison(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let clean = normalize_lexical(&abs);
    if let Ok(canon) = std::fs::canonicalize(&clean) {
        return canon;
    }
    let mut missing: Vec<OsString> = Vec::new();
    let mut cursor = clean.as_path();
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            let mut resolved = canon_parent;
            for part in missing.into_iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        cursor = parent;
    }
    clean
}

fn is_empty_dir(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
}

fn validate_output_dir(dir: &Path, out_dir: &Path) -> Result<(), String> {
    let canon_dir = resolve_path_for_comparison(dir);
    let resolved_out = resolve_path_for_comparison(out_dir);
    if resolved_out == canon_dir {
        return Ok(());
    }
    let Ok(rel) = resolved_out.strip_prefix(&canon_dir) else {
        return Ok(());
    };
    let Some(Component::Normal(top_name)) = rel.components().next() else {
        return Ok(());
    };
    if top_name.to_string_lossy().starts_with('.') || top_name == DEFAULT_OUT_DIR_NAME {
        return Ok(());
    }
    let top_entry = canon_dir.join(top_name);
    let meta = match std::fs::symlink_metadata(&top_entry) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!("failed to inspect '{}': {e}", top_entry.display()));
        }
    };
    if !meta.file_type().is_dir() {
        return Err(format!(
            "output directory '{}' conflicts with existing non-directory '{}'",
            out_dir.display(),
            top_entry.display()
        ));
    }
    if has_case_file(&top_entry) {
        return Err(format!(
            "output directory '{}' cannot be inside case folder '{}'",
            out_dir.display(),
            top_entry.display()
        ));
    }
    if is_empty_dir(&top_entry) || contains_batch_output_artifact(&top_entry) {
        return Ok(());
    }
    Err(format!(
        "output directory '{}' cannot be inside existing folder '{}' inside '{}'",
        out_dir.display(),
        top_entry.display(),
        dir.display()
    ))
}

fn prune_stale_case_outputs(out_dir: &Path, case_dirs: &[PathBuf]) -> Result<(), String> {
    let active_ids: BTreeSet<String> = case_dirs.iter().map(|p| folder_id(p)).collect();
    let entries = std::fs::read_dir(out_dir).map_err(|e| {
        format!(
            "failed to read output directory '{}': {e}",
            out_dir.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            format!(
                "failed to read entry in output directory '{}': {e}",
                out_dir.display()
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if active_ids.contains(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_batch_owned_out_dir(&path, &meta) {
            std::fs::remove_dir_all(&path).map_err(|e| {
                format!(
                    "failed to remove stale output directory '{}': {e}",
                    path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn is_output_dir_entry(entry_path: &Path, out_dir: &Path, canonical_out: Option<&Path>) -> bool {
    if entry_path
        .file_name()
        .is_some_and(|name| name == DEFAULT_OUT_DIR_NAME)
    {
        return true;
    }
    if has_case_file(entry_path) {
        return false;
    }
    if entry_path.join(MANIFEST_FILE_NAME).is_file() {
        return true;
    }
    if let (Some(canon_out), Ok(canon_entry)) = (canonical_out, std::fs::canonicalize(entry_path)) {
        if canon_entry == canon_out || canon_out.starts_with(&canon_entry) {
            return true;
        }
    } else if entry_path == out_dir || out_dir.starts_with(entry_path) {
        return true;
    }
    contains_batch_output_artifact(entry_path)
}

fn has_case_file(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_file()
            && entry
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("dentcraft"))
        {
            return true;
        }
    }
    false
}

fn contains_batch_output_artifact(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_file()
                && matches!(
                    entry.file_name().to_str(),
                    Some(MANIFEST_FILE_NAME | CASE_OUT_MARKER_NAME)
                )
            {
                return true;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    false
}

fn run_cases_parallel(
    case_dirs: &[PathBuf],
    out_dir: &Path,
    same_as_input: bool,
    options: &BatchOptions,
) -> Result<Vec<CaseReport>, String> {
    let out_dir = out_dir.to_path_buf();
    let options = options.clone();
    run_cases_parallel_with(case_dirs, options.jobs, move |case_dir| {
        process_case_guarded(case_dir, &out_dir, same_as_input, &options)
    })
}

fn run_cases_parallel_with<F>(
    case_dirs: &[PathBuf],
    jobs: usize,
    process: F,
) -> Result<Vec<CaseReport>, String>
where
    F: Fn(&Path) -> CaseReport + Send + Sync + 'static,
{
    if case_dirs.is_empty() {
        return Ok(Vec::new());
    }

    let total = case_dirs.len();
    let worker_count = jobs.clamp(1, total);
    let dirs = Arc::new(case_dirs.to_vec());
    let process = Arc::new(process);
    let next = Arc::new(AtomicUsize::new(0));
    let results: Arc<Mutex<Vec<Option<CaseReport>>>> = Arc::new(Mutex::new(vec![None; total]));

    let mut handles = Vec::with_capacity(worker_count);
    for worker_id in 0..worker_count {
        let dirs = Arc::clone(&dirs);
        let process = Arc::clone(&process);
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
                    let report = process(&dirs[idx]);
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

#[cfg(test)]
fn guard_case_work(case_dir: &Path, work: impl FnOnce() -> CaseReport) -> CaseReport {
    guard_case_work_with_cleanup(case_dir, None, work)
}

fn guard_case_work_with_cleanup(
    case_dir: &Path,
    case_out_dir: Option<&Path>,
    work: impl FnOnce() -> CaseReport,
) -> CaseReport {
    let start = Instant::now();
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(report) => report,
        Err(payload) => {
            if let Some(out_dir) = case_out_dir {
                let _ = clear_batch_case_out_dir(out_dir);
            }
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

fn process_case_guarded(
    case_dir: &Path,
    out_dir: &Path,
    same_as_input: bool,
    options: &BatchOptions,
) -> CaseReport {
    let id = folder_id(case_dir);
    let case_out_dir = case_output_dir(case_dir, out_dir, same_as_input, &id);
    guard_case_work_with_cleanup(case_dir, Some(&case_out_dir), || {
        process_case(case_dir, out_dir, same_as_input, options)
    })
}

fn case_output_dir(case_dir: &Path, out_dir: &Path, same_as_input: bool, id: &str) -> PathBuf {
    if same_as_input {
        case_dir.join(SAME_DIR_EXPORT_NAME)
    } else {
        out_dir.join(id)
    }
}

fn is_batch_owned_out_dir(case_out_dir: &Path, meta: &std::fs::Metadata) -> bool {
    if !meta.file_type().is_dir() {
        return false;
    }
    let marker = case_out_dir.join(CASE_OUT_MARKER_NAME);
    std::fs::symlink_metadata(&marker)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

fn clear_batch_case_out_dir(case_out_dir: &Path) -> Result<(), String> {
    let meta = match std::fs::symlink_metadata(case_out_dir) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!(
                "failed to inspect output directory '{}': {e}",
                case_out_dir.display()
            ));
        }
    };
    if !is_batch_owned_out_dir(case_out_dir, &meta) {
        return Err(format!(
            "output directory '{}' already exists and was not created by dentcraft batch",
            case_out_dir.display()
        ));
    }
    std::fs::remove_dir_all(case_out_dir).map_err(|e| {
        format!(
            "failed to clear previous output directory '{}': {e}",
            case_out_dir.display()
        )
    })
}

fn ensure_batch_case_out_dir(case_out_dir: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(case_out_dir) {
        Ok(meta) => {
            if is_batch_owned_out_dir(case_out_dir, &meta) {
                return Ok(());
            }
            return Err(format!(
                "output directory '{}' already exists and was not created by dentcraft batch",
                case_out_dir.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "failed to inspect output directory '{}': {e}",
                case_out_dir.display()
            ));
        }
    }

    std::fs::create_dir_all(case_out_dir).map_err(|e| {
        format!(
            "failed to create output directory '{}': {e}",
            case_out_dir.display()
        )
    })?;
    let marker = case_out_dir.join(CASE_OUT_MARKER_NAME);
    if let Err(e) = std::fs::write(&marker, "dentcraft-batch-output\n") {
        let _ = std::fs::remove_dir(case_out_dir);
        return Err(format!(
            "failed to write batch marker '{}': {e}",
            marker.display()
        ));
    }
    Ok(())
}

fn process_case(
    case_dir: &Path,
    out_dir: &Path,
    same_as_input: bool,
    options: &BatchOptions,
) -> CaseReport {
    let case_start = Instant::now();
    let id = folder_id(case_dir);
    let case_dir_str = case_dir.display().to_string();
    let case_out_dir = case_output_dir(case_dir, out_dir, same_as_input, &id);

    if let Err(reason) = clear_batch_case_out_dir(&case_out_dir) {
        let case_file = find_case_file(case_dir).ok();
        let (name, units) = case_file
            .as_deref()
            .map(|p| failed_units_from_case_file(p, &reason))
            .unwrap_or_default();
        return CaseReport {
            id: id.clone(),
            name: name.unwrap_or(id),
            case_dir: case_dir_str,
            case_file: case_file.map(|p| p.display().to_string()),
            status: BatchStatus::Failed,
            reason: Some(reason),
            elapsed_ms: elapsed_millis(case_start),
            output_files: Vec::new(),
            units,
        };
    }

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

    let mut ordered_units = case_info.units.clone();
    ordered_units.sort_by_key(|u| {
        Fdi::new(u.tooth)
            .map(|f| (f.arch() as u8, f.arch_index(), u.tooth))
            .unwrap_or((u8::MAX, u8::MAX, u.tooth))
    });

    let mut run_ctx = CaseRunContext {
        case_info: &case_info,
        case_out_dir: &case_out_dir,
        grid_step_mm: options.grid_step_mm,
        tracker: ArchSeedTracker::default(),
    };
    let mut unit_reports = Vec::with_capacity(ordered_units.len());
    for unit in &ordered_units {
        unit_reports.push(process_unit(
            &mut engine,
            &mut run_ctx,
            unit,
            seeds.get(&unit.tooth).copied(),
        ));
    }

    let output_files: Vec<String> = unit_reports
        .iter()
        .flat_map(|u| u.output_files.iter().cloned())
        .collect();
    if output_files.is_empty() {
        let _ = clear_batch_case_out_dir(&case_out_dir);
    }
    // What opening the case repaired (a dropped connector, a cleared margin) needs a look too:
    // the repair keeps the case loadable but changes what the file asked for.
    let issues: Vec<String> = case_info
        .repairs
        .iter()
        .chain(&case_info.validation_issues)
        .cloned()
        .collect();
    let (status, reason) = rollup_case_status(&unit_reports, &issues);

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

#[derive(Default)]
struct ArchSeedTracker {
    seeds: BTreeMap<u8, Vec<(u8, [f64; 3])>>,
    margin_centroids: BTreeMap<u8, Vec<(u8, [f64; 3])>>,
}

impl ArchSeedTracker {
    fn arch_key(tooth: u8) -> u8 {
        Fdi::new(tooth).map(|f| f.arch() as u8).unwrap_or(u8::MAX)
    }

    fn find_nearby(entries: &[(u8, [f64; 3])], point: [f64; 3], threshold_mm: f64) -> Option<u8> {
        let limit_sq = threshold_mm * threshold_mm;
        entries.iter().find_map(|&(other, p)| {
            let dx = p[0] - point[0];
            let dy = p[1] - point[1];
            let dz = p[2] - point[2];
            ((dx * dx + dy * dy + dz * dz) < limit_sq).then_some(other)
        })
    }

    fn check_and_record_seed(&mut self, tooth: u8, seed: [f64; 3]) -> Result<(), u8> {
        let list = self.seeds.entry(Self::arch_key(tooth)).or_default();
        if let Some(prev) = Self::find_nearby(list, seed, MIN_SEED_SEPARATION_MM) {
            return Err(prev);
        }
        list.push((tooth, seed));
        Ok(())
    }

    fn check_and_record_margin_centroid(
        &mut self,
        tooth: u8,
        centroid: [f64; 3],
    ) -> Result<(), u8> {
        let list = self
            .margin_centroids
            .entry(Self::arch_key(tooth))
            .or_default();
        if let Some(prev) = Self::find_nearby(list, centroid, MIN_MARGIN_CENTROID_SEPARATION_MM) {
            return Err(prev);
        }
        list.push((tooth, centroid));
        Ok(())
    }
}

struct CaseRunContext<'a> {
    case_info: &'a CaseInfoOutput,
    case_out_dir: &'a Path,
    grid_step_mm: Option<f64>,
    tracker: ArchSeedTracker,
}

fn collect_margin_check_reasons(
    auto_seeded: bool,
    fallback_pass: bool,
    notes: &mut Vec<String>,
    check_reasons: &mut Vec<String>,
) {
    if auto_seeded {
        let note = "Margin was auto-seeded without a saved margin or explicit seed.";
        notes.push(note.into());
        check_reasons.push("margin was auto-seeded".into());
    }
    if fallback_pass {
        let note = "Margin was detected with a fallback search and may sit above the finish line.";
        notes.push(note.into());
        check_reasons.push("margin detection used fallback search".into());
    }
}

fn collect_crown_check_reasons(
    crown_out: &DesignCrownOutput,
    export_closed: bool,
    notes: &mut Vec<String>,
    check_reasons: &mut Vec<String>,
) {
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
    if !export_closed && !check_reasons.iter().any(|r| r.contains("watertight")) {
        check_reasons.push("exported STL is not watertight".into());
    }
}

fn finalize_unit_status(check_reasons: &[String]) -> (BatchStatus, Option<String>) {
    if check_reasons.is_empty() {
        (BatchStatus::Ready, None)
    } else {
        (BatchStatus::NeedsCheck, Some(check_reasons.join("; ")))
    }
}

fn process_unit(
    engine: &mut Engine,
    ctx: &mut CaseRunContext<'_>,
    unit: &UnitStatus,
    seed_mm: Option<[f64; 3]>,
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
        let auto_seeded = seed_mm.is_none();
        if let Some(seed) = seed_mm
            && let Err(prev) = ctx.tracker.check_and_record_seed(unit.tooth, seed)
        {
            return UnitReport {
                tooth: unit.tooth,
                kind: unit.kind.clone(),
                status: BatchStatus::Failed,
                reason: Some(format!(
                    "margin detection: margin seed duplicates tooth {prev}"
                )),
                elapsed_ms: elapsed_millis(unit_start),
                output_files: Vec::new(),
                notes,
            };
        }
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
                if let Err(prev) = ctx
                    .tracker
                    .check_and_record_margin_centroid(unit.tooth, margin_out.centroid_mm)
                {
                    return UnitReport {
                        tooth: unit.tooth,
                        kind: unit.kind.clone(),
                        status: BatchStatus::Failed,
                        reason: Some(format!(
                            "margin detection: detected margin overlaps tooth {prev}"
                        )),
                        elapsed_ms: elapsed_millis(unit_start),
                        output_files: Vec::new(),
                        notes,
                    };
                }
                collect_margin_check_reasons(
                    auto_seeded,
                    margin_out.fallback_pass,
                    &mut notes,
                    &mut check_reasons,
                );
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
        grid_step_mm: ctx.grid_step_mm,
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

    if let Err(err) = ensure_batch_case_out_dir(ctx.case_out_dir) {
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

    let stl_path = ctx.case_out_dir.join(export_file_name(
        &ctx.case_info.name,
        unit.tooth,
        &unit.kind,
    ));
    let export_out = match engine.export_stl(ExportStlArgs {
        path: stl_path.display().to_string(),
        tooth: Some(unit.tooth),
        target: Some("crown".into()),
        scan_role: None,
    }) {
        Ok(out) => out,
        Err(err) => {
            let _ = std::fs::remove_file(&stl_path);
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

    collect_crown_check_reasons(
        &crown_out,
        export_out.closed,
        &mut notes,
        &mut check_reasons,
    );
    let (status, reason) = finalize_unit_status(&check_reasons);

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
    use dentcraft_case::{Connector, JawFrame, RestorationKind, Scan, ScanRole};
    use dentcraft_design::{FinishLine, StumpParams, ToothParams, prepared_stump, prepared_tooth};
    use dentcraft_io::{load_mesh, save_mesh};
    use dentcraft_mcp::params::ContactSummary;
    use dentcraft_mesh::TriMesh;
    use glam::DVec3;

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

    fn outward_box(min: DVec3, max: DVec3) -> TriMesh {
        let positions = vec![
            DVec3::new(min.x, min.y, min.z),
            DVec3::new(max.x, min.y, min.z),
            DVec3::new(max.x, max.y, min.z),
            DVec3::new(min.x, max.y, min.z),
            DVec3::new(min.x, min.y, max.z),
            DVec3::new(max.x, min.y, max.z),
            DVec3::new(max.x, max.y, max.z),
            DVec3::new(min.x, max.y, max.z),
        ];
        let triangles = vec![
            [0, 3, 2],
            [0, 2, 1],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [3, 7, 6],
            [3, 6, 2],
            [0, 4, 7],
            [0, 7, 3],
            [1, 2, 6],
            [1, 6, 5],
        ];
        TriMesh::new(positions, triangles)
    }

    fn sample_crown_output() -> DesignCrownOutput {
        DesignCrownOutput {
            tooth: 36,
            template_source: "parametric".into(),
            insertion_axis: [0.0, 0.0, 1.0],
            vertices: 100,
            triangles: 196,
            closed: true,
            size_mm: Some([10.0, 10.0, 7.0]),
            surface_area_mm2: 200.0,
            volume_mm3: Some(150.0),
            min_thickness_mm: 0.5,
            thickened_area_mm2: 0.0,
            max_thickening_mm: 0.0,
            contacts: Some(ContactSummary {
                adapted: true,
                min_occlusal_distance_mm: Some(0.0),
                mesial_contact_mm: None,
                distal_contact_mm: None,
                moved_area_mm2: 1.0,
                thickness_ok: true,
                fold_shortfall_mm: None,
            }),
            notes: Vec::new(),
        }
    }

    #[test]
    fn batch_processes_good_and_broken_cases_and_writes_manifest() {
        let root = temp_dir("good-and-broken");
        let input = root.join("cases");
        let out = root.join("out");
        write_good_saved_margin_case(&input.join("01-good"), "Good Prep", 36);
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
    fn batch_auto_seeded_single_die_is_marked_needs_check() {
        let root = temp_dir("auto-seed-needs-check");
        let input = root.join("cases");
        let out = root.join("out");
        write_good_auto_margin_case(&input.join("01-die"), "Auto Die", 36);

        let (manifest, _) = run_batch(&input, &test_options(Some(out), 1, None)).unwrap();
        assert_eq!(manifest.summary.ready_cases, 0);
        assert_eq!(manifest.summary.needs_check_cases, 1);
        assert_eq!(manifest.summary.needs_check_units, 1);

        let case = &manifest.cases[0];
        assert_eq!(case.status, BatchStatus::NeedsCheck);
        assert_eq!(case.units[0].status, BatchStatus::NeedsCheck);
        assert!(
            case.units[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("auto-seeded"),
            "{:?}",
            case.units[0].reason
        );
        assert_eq!(case.output_files.len(), 1);
        assert!(
            load_mesh(Path::new(&case.output_files[0]))
                .unwrap()
                .is_closed()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_two_preparations_on_one_scan_requires_distinct_seeds() {
        let root = temp_dir("two-preps-one-scan");
        let input = root.join("cases");
        let case_dir = input.join("dual-35-36");
        std::fs::create_dir_all(&case_dir).unwrap();

        let die_35 = prepared_tooth(&ToothParams::default()).unwrap();
        let mut die_36 = prepared_tooth(&ToothParams::default()).unwrap();
        for p in &mut die_36.mesh.positions {
            *p += DVec3::new(14.0, 0.0, 0.0);
        }
        let mut combined = die_35.mesh.clone();
        combined.merge(&die_36.mesh);
        save_mesh(&case_dir.join("lower.stl"), &combined).unwrap();

        let mut case = Case::new("Two Preps");
        case.set_unit(Fdi::new(35).unwrap(), RestorationKind::Crown);
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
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

        // 1. Without saved margins or seeds.txt, both units must fail with "no margin seed".
        let (unseeded, _) = run_batch(
            &input,
            &test_options(Some(root.join("out-unseeded")), 1, None),
        )
        .unwrap();
        let report = &unseeded.cases[0];
        assert_eq!(report.status, BatchStatus::Failed);
        assert!(report.output_files.is_empty());
        assert_eq!(report.units.len(), 2);
        for unit in &report.units {
            assert_eq!(unit.status, BatchStatus::Failed);
            assert!(
                unit.reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("no margin seed"),
                "tooth {} unexpected reason: {:?}",
                unit.tooth,
                unit.reason
            );
        }

        // 2. Duplicate seeds for 35 and 36 must not build two crowns on one preparation.
        std::fs::write(
            case_dir.join(SEEDS_FILE_NAME),
            "35@0.0,0.0,12.0\n36@0.0,0.0,12.0\n",
        )
        .unwrap();
        let (dup, _) =
            run_batch(&input, &test_options(Some(root.join("out-dup")), 1, None)).unwrap();
        let dup_case = &dup.cases[0];
        assert_eq!(dup_case.status, BatchStatus::Failed);
        let u35 = dup_case.units.iter().find(|u| u.tooth == 35).unwrap();
        let u36 = dup_case.units.iter().find(|u| u.tooth == 36).unwrap();
        assert_eq!(u35.status, BatchStatus::Ready);
        assert_eq!(u36.status, BatchStatus::Failed);
        assert!(
            u36.reason
                .as_deref()
                .unwrap_or("")
                .contains("duplicates tooth 35"),
            "{:?}",
            u36.reason
        );
        assert_eq!(dup_case.output_files.len(), 1);

        // 3. Distinct seeds build two separate watertight crowns at their respective preps.
        std::fs::write(
            case_dir.join(SEEDS_FILE_NAME),
            "35@0.0,0.0,12.0\n36@14.0,0.0,12.0\n",
        )
        .unwrap();
        let (seeded, _) = run_batch(
            &input,
            &test_options(Some(root.join("out-seeded")), 1, None),
        )
        .unwrap();
        let ok_case = &seeded.cases[0];
        assert_eq!(ok_case.status, BatchStatus::Ready);
        assert_eq!(ok_case.units.len(), 2);
        assert!(ok_case.units.iter().all(|u| u.status == BatchStatus::Ready));
        assert_eq!(ok_case.output_files.len(), 2);
        let m35 = load_mesh(Path::new(&ok_case.units[0].output_files[0])).unwrap();
        let m36 = load_mesh(Path::new(&ok_case.units[1].output_files[0])).unwrap();
        assert!(m35.is_closed() && m36.is_closed());
        let sep = m35
            .bounds()
            .unwrap()
            .center()
            .distance(m36.bounds().unwrap().center());
        assert!(
            sep > 10.0,
            "expected two crowns on distinct preps (~14 mm apart), got {sep:.2} mm"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_multi_tooth_scan_with_one_prep_fails_without_seed() {
        let root = temp_dir("multi-tooth-one-prep");
        let input = root.join("cases");
        let case_dir = input.join("arch-36");
        std::fs::create_dir_all(&case_dir).unwrap();

        // One prepared tooth (height 12) beside a taller unprepared neighbour (height 15).
        let mut scan = prepared_tooth(&ToothParams::default()).unwrap().mesh;
        let taller_neighbour = outward_box(DVec3::new(9.0, -4.0, 0.0), DVec3::new(17.0, 4.0, 15.0));
        scan.merge(&taller_neighbour);
        save_mesh(&case_dir.join("lower.stl"), &scan).unwrap();

        let mut case = Case::new("Arch One Prep");
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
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

        let (manifest, _) =
            run_batch(&input, &test_options(Some(root.join("out")), 1, None)).unwrap();
        assert_eq!(manifest.cases[0].status, BatchStatus::Failed);
        assert_eq!(manifest.cases[0].units[0].status, BatchStatus::Failed);
        assert!(
            manifest.cases[0].units[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("no margin seed"),
            "{:?}",
            manifest.cases[0].units[0].reason
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_default_out_does_not_overwrite_existing_case_export() {
        let root = temp_dir("no-overwrite-export");
        let input = root.join("cases");
        let case_dir = input.join("case-36");
        write_good_saved_margin_case(&case_dir, "Hand Made", 36);

        let hand_export_dir = case_dir.join("export");
        std::fs::create_dir_all(&hand_export_dir).unwrap();
        let hand_stl = hand_export_dir.join("Hand_Made_36_crown.stl");
        let sentinel = b"hand-finished technician crown";
        std::fs::write(&hand_stl, sentinel).unwrap();

        let (manifest, manifest_path) = run_batch(&input, &test_options(None, 1, None)).unwrap();

        // The technician's hand-finished export inside the input case folder must be untouched.
        assert_eq!(std::fs::read(&hand_stl).unwrap(), sentinel);

        // Batch wrote into <dir>/batch-out and did not count batch-out as a case.
        let default_out = input.join(DEFAULT_OUT_DIR_NAME);
        assert_eq!(manifest_path, default_out.join(MANIFEST_FILE_NAME));
        assert_eq!(manifest.cases.len(), 1);
        assert_eq!(manifest.summary.ready_cases, 1);
        let batch_stl = Path::new(&manifest.cases[0].output_files[0]);
        assert!(batch_stl.starts_with(default_out.join("case-36")));
        assert!(load_mesh(batch_stl).unwrap().is_closed());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_skips_out_dir_inside_input_dir() {
        let root = temp_dir("out-inside-input");
        let input = root.join("cases");
        write_good_saved_margin_case(&input.join("01-good"), "Good Prep", 36);

        // Direct child: --out cases/results
        let direct_out = input.join("results");
        let (manifest, manifest_path) =
            run_batch(&input, &test_options(Some(direct_out.clone()), 1, None)).unwrap();
        assert_eq!(manifest_path, direct_out.join(MANIFEST_FILE_NAME));
        assert_eq!(manifest.cases.len(), 1);
        assert_eq!(manifest.cases[0].id, "01-good");
        assert_eq!(manifest.summary.ready_cases, 1);
        assert_eq!(manifest.summary.failed_cases, 0);

        // Nested child: --out cases/nested/results (also remove earlier results dir first)
        std::fs::remove_dir_all(&direct_out).unwrap();
        let nested_out = input.join("nested").join("results");
        let (nested_manifest, nested_manifest_path) =
            run_batch(&input, &test_options(Some(nested_out.clone()), 1, None)).unwrap();
        assert_eq!(nested_manifest_path, nested_out.join(MANIFEST_FILE_NAME));
        assert_eq!(nested_manifest.cases.len(), 1);
        assert_eq!(nested_manifest.cases[0].id, "01-good");
        assert_eq!(nested_manifest.summary.ready_cases, 1);
        assert_eq!(nested_manifest.summary.failed_cases, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_skips_previous_output_dirs_across_different_out_flags() {
        let root = temp_dir("different-out-flags");
        let input = root.join("cases");
        write_good_saved_margin_case(&input.join("01-good"), "Good Prep", 36);

        // 1. Default output creates cases/batch-out.
        let (first, first_manifest) = run_batch(&input, &test_options(None, 1, None)).unwrap();
        let default_out = input.join(DEFAULT_OUT_DIR_NAME);
        assert_eq!(first_manifest, default_out.join(MANIFEST_FILE_NAME));
        assert_eq!(first.cases.len(), 1);
        assert_eq!(first.summary.ready_cases, 1);
        assert_eq!(first.summary.failed_cases, 0);

        // 2. Subsequent run to an external --out must skip cases/batch-out.
        let elsewhere = root.join("elsewhere");
        let (second, second_manifest) =
            run_batch(&input, &test_options(Some(elsewhere.clone()), 1, None)).unwrap();
        assert_eq!(second_manifest, elsewhere.join(MANIFEST_FILE_NAME));
        assert_eq!(second.cases.len(), 1);
        assert_eq!(second.cases[0].id, "01-good");
        assert_eq!(second.summary.ready_cases, 1);
        assert_eq!(second.summary.failed_cases, 0);

        // 3. Run with --out cases/results creates another output dir inside cases/.
        let custom_in_dir = input.join("results");
        let (third, third_manifest) =
            run_batch(&input, &test_options(Some(custom_in_dir.clone()), 1, None)).unwrap();
        assert_eq!(third_manifest, custom_in_dir.join(MANIFEST_FILE_NAME));
        assert_eq!(third.cases.len(), 1);
        assert_eq!(third.cases[0].id, "01-good");
        assert_eq!(third.summary.ready_cases, 1);
        assert_eq!(third.summary.failed_cases, 0);

        // 4. Plain batch run (default --out) must skip cases/results (which has a manifest).
        let (fourth, fourth_manifest) = run_batch(&input, &test_options(None, 1, None)).unwrap();
        assert_eq!(fourth_manifest, default_out.join(MANIFEST_FILE_NAME));
        assert_eq!(fourth.cases.len(), 1);
        assert_eq!(fourth.cases[0].id, "01-good");
        assert_eq!(fourth.summary.ready_cases, 1);
        assert_eq!(fourth.summary.failed_cases, 0);

        // 5. Even without a manifest inside cases/batch-out, it is still skipped by name,
        //    while cases/results is skipped because of its batch-manifest.json.
        std::fs::remove_file(default_out.join(MANIFEST_FILE_NAME)).unwrap();
        let discovered = discover_case_dirs(&input, &elsewhere).unwrap();
        assert_eq!(discovered, vec![input.join("01-good")]);

        // 6. Nested --out inside input dir (cases/results/run1) followed by a default run
        //    must skip cases/results (no .dentcraft file, manifest at depth > 0).
        std::fs::remove_dir_all(&custom_in_dir).unwrap();
        let nested_in_dir = input.join("results").join("run1");
        let (fifth, fifth_manifest) =
            run_batch(&input, &test_options(Some(nested_in_dir.clone()), 1, None)).unwrap();
        assert_eq!(fifth_manifest, nested_in_dir.join(MANIFEST_FILE_NAME));
        assert_eq!(fifth.cases.len(), 1);
        assert_eq!(fifth.cases[0].id, "01-good");
        assert_eq!(fifth.summary.ready_cases, 1);
        assert_eq!(fifth.summary.failed_cases, 0);

        let (sixth, sixth_manifest) = run_batch(&input, &test_options(None, 1, None)).unwrap();
        assert_eq!(sixth_manifest, default_out.join(MANIFEST_FILE_NAME));
        assert_eq!(sixth.cases.len(), 1);
        assert_eq!(sixth.cases[0].id, "01-good");
        assert_eq!(sixth.summary.ready_cases, 1);
        assert_eq!(sixth.summary.failed_cases, 0);

        // 7. Deeper nesting (depth > 1) is also skipped, while a real case folder containing
        //    a .dentcraft file is never skipped even if a subfolder has a manifest.
        let deep_manifest = input
            .join("archive")
            .join("2026")
            .join("run2")
            .join(MANIFEST_FILE_NAME);
        std::fs::create_dir_all(deep_manifest.parent().unwrap()).unwrap();
        std::fs::write(&deep_manifest, "{}").unwrap();
        let nested_under_case = input
            .join("01-good")
            .join("old-run")
            .join(MANIFEST_FILE_NAME);
        std::fs::create_dir_all(nested_under_case.parent().unwrap()).unwrap();
        std::fs::write(&nested_under_case, "{}").unwrap();
        let discovered = discover_case_dirs(&input, &elsewhere).unwrap();
        assert_eq!(discovered, vec![input.join("01-good")]);

        let _ = std::fs::remove_dir_all(&root);
    }

    fn collect_stl_files(dir: &Path) -> Vec<PathBuf> {
        let mut stls = Vec::new();
        if !dir.is_dir() {
            return stls;
        }
        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&current) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if ft.is_dir() {
                    stack.push(path);
                } else if ft.is_file()
                    && path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("stl"))
                {
                    stls.push(path);
                }
            }
        }
        stls
    }

    #[test]
    fn batch_failed_rerun_removes_stale_crowns_and_preserves_non_batch_dirs() {
        let root = temp_dir("stale-crowns-rerun");

        // 1. Default output: run 1 exports a ready crown; scan is replaced with a broken file;
        //    run 2 fails and must leave no stale STL behind in batch-out/caseA.
        let input = root.join("cases");
        let case_a = input.join("caseA");
        write_good_saved_margin_case(&case_a, "Case A", 36);

        let (run1, _) = run_batch(&input, &test_options(None, 1, None)).unwrap();
        assert_eq!(run1.cases[0].status, BatchStatus::Ready);
        assert_eq!(run1.cases[0].output_files.len(), 1);
        let first_stl = PathBuf::from(&run1.cases[0].output_files[0]);
        assert!(first_stl.is_file());

        std::fs::write(case_a.join("lower.stl"), b"corrupt scan bytes").unwrap();
        let (run2, _) = run_batch(&input, &test_options(None, 1, None)).unwrap();
        assert_eq!(run2.cases[0].status, BatchStatus::Failed);
        assert!(run2.cases[0].output_files.is_empty());
        assert_eq!(run2.cases[0].units[0].status, BatchStatus::Failed);
        assert!(run2.cases[0].units[0].output_files.is_empty());
        assert!(
            !first_stl.exists(),
            "stale STL survived failed re-run: {}",
            first_stl.display()
        );
        assert!(
            collect_stl_files(&input.join(DEFAULT_OUT_DIR_NAME).join("caseA")).is_empty(),
            "no STL may remain after a failing re-run"
        );

        // 2. Unit-level failure on re-run (open_case succeeds, margin detection fails):
        //    run 1 exports a ready crown with explicit seed; scan is replaced and seed removed;
        //    run 2 fails unit 36 and leaves no stale STL behind.
        let input_unit = root.join("cases-unit");
        let out_unit = root.join("out-unit");
        let case_b = input_unit.join("caseB");
        write_good_auto_margin_case(&case_b, "Case B", 36);
        std::fs::write(case_b.join(SEEDS_FILE_NAME), "36@0.0,0.0,12.0\n").unwrap();

        let (u_run1, _) =
            run_batch(&input_unit, &test_options(Some(out_unit.clone()), 1, None)).unwrap();
        assert_eq!(u_run1.cases[0].status, BatchStatus::Ready);
        let unit_stl = PathBuf::from(&u_run1.cases[0].output_files[0]);
        assert!(unit_stl.is_file());

        let mut multi_scan = prepared_tooth(&ToothParams::default()).unwrap().mesh;
        multi_scan.merge(&outward_box(
            DVec3::new(9.0, -4.0, 0.0),
            DVec3::new(17.0, 4.0, 15.0),
        ));
        save_mesh(&case_b.join("lower.stl"), &multi_scan).unwrap();
        std::fs::remove_file(case_b.join(SEEDS_FILE_NAME)).unwrap();

        let (u_run2, _) =
            run_batch(&input_unit, &test_options(Some(out_unit.clone()), 1, None)).unwrap();
        assert_eq!(u_run2.cases[0].status, BatchStatus::Failed);
        assert!(u_run2.cases[0].output_files.is_empty());
        assert_eq!(u_run2.cases[0].units[0].status, BatchStatus::Failed);
        assert!(
            !unit_stl.exists(),
            "stale STL survived unit failure on re-run: {}",
            unit_stl.display()
        );
        assert!(collect_stl_files(&out_unit.join("caseB")).is_empty());

        // 3. Same-as-input output (--out <dir>): run 1 writes into <case>/batch-export;
        //    run 2 fails and clears <case>/batch-export without touching <case>/export.
        let input_same = root.join("cases-same");
        let case_c = input_same.join("caseC");
        write_good_saved_margin_case(&case_c, "Case C", 36);
        let hand_dir = case_c.join("export");
        std::fs::create_dir_all(&hand_dir).unwrap();
        let hand_stl = hand_dir.join("hand.stl");
        std::fs::write(&hand_stl, b"technician-crown").unwrap();

        let (s_run1, _) = run_batch(
            &input_same,
            &test_options(Some(input_same.clone()), 1, None),
        )
        .unwrap();
        assert_eq!(s_run1.cases[0].status, BatchStatus::Ready);
        let same_stl = PathBuf::from(&s_run1.cases[0].output_files[0]);
        assert!(same_stl.starts_with(case_c.join(SAME_DIR_EXPORT_NAME)));
        assert!(same_stl.is_file());

        std::fs::write(case_c.join("lower.stl"), b"corrupt scan bytes").unwrap();
        let (s_run2, _) = run_batch(
            &input_same,
            &test_options(Some(input_same.clone()), 1, None),
        )
        .unwrap();
        assert_eq!(s_run2.cases[0].status, BatchStatus::Failed);
        assert!(s_run2.cases[0].output_files.is_empty());
        assert!(!same_stl.exists());
        assert!(collect_stl_files(&case_c.join(SAME_DIR_EXPORT_NAME)).is_empty());
        assert_eq!(std::fs::read(&hand_stl).unwrap(), b"technician-crown");

        // 4. Safety guard: a pre-existing per-case output folder not created by dentcraft batch
        //    is never cleared or overwritten.
        let input_foreign = root.join("cases-foreign");
        let out_foreign = root.join("out-foreign");
        write_good_saved_margin_case(&input_foreign.join("caseD"), "Case D", 36);
        let foreign_dir = out_foreign.join("caseD");
        std::fs::create_dir_all(&foreign_dir).unwrap();
        let foreign_file = foreign_dir.join("keep_me.stl");
        std::fs::write(&foreign_file, b"user-file").unwrap();

        let (f_run, _) =
            run_batch(&input_foreign, &test_options(Some(out_foreign), 1, None)).unwrap();
        assert_eq!(f_run.cases[0].status, BatchStatus::Failed);
        assert!(
            f_run.cases[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("not created by dentcraft batch"),
            "{:?}",
            f_run.cases[0].reason
        );
        assert_eq!(std::fs::read(&foreign_file).unwrap(), b"user-file");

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

        let default_out = input.join(DEFAULT_OUT_DIR_NAME);
        assert_eq!(manifest_path, default_out.join(MANIFEST_FILE_NAME));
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
        assert!(stl.starts_with(default_out.join("case-36")));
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
    fn batch_fallback_pass_margin_is_marked_needs_check() {
        let root = temp_dir("fallback-pass");
        let input = root.join("cases");
        let out = root.join("out");
        let case_dir = input.join("wall-seed-36");
        std::fs::create_dir_all(&case_dir).unwrap();

        // A seed on the axial wall (2 mm below the top disc) forces stump-top recentering
        // (fallback pass >= 2) while not using auto-seeding.
        let die = prepared_tooth(&ToothParams {
            finish: FinishLine::Chamfer,
            smooth_passes: 2,
            noise_mm: 0.02,
            ..Default::default()
        })
        .unwrap();
        save_mesh(&case_dir.join("lower.stl"), &die.mesh).unwrap();

        let mut case = Case::new("Fallback Margin");
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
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
        std::fs::write(case_dir.join(SEEDS_FILE_NAME), "36@3.2,0.4,10.0\n").unwrap();

        let (manifest, _) = run_batch(&input, &test_options(Some(out), 1, None)).unwrap();
        let report = &manifest.cases[0];
        assert_eq!(report.status, BatchStatus::NeedsCheck);
        assert_eq!(report.units[0].status, BatchStatus::NeedsCheck);
        let reason = report.units[0].reason.as_deref().unwrap_or("");
        assert!(
            reason.contains("fallback search"),
            "expected fallback search reason, got: {reason}"
        );
        assert!(
            !reason.contains("auto-seeded"),
            "explicit seeds.txt should not be flagged as auto-seeded: {reason}"
        );
        assert_eq!(report.output_files.len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_case_validation_issues_roll_up_to_needs_check() {
        let root = temp_dir("validation-issues");
        let input = root.join("cases");
        let out = root.join("out");
        let case_dir = input.join("connector-issue");
        let mut case = write_good_saved_margin_case(&case_dir, "Invalid Connector", 36);
        // Opening the case drops a connector between teeth that are not neighbours (#39), so the
        // issue reaches the report as that repair.
        case.connectors
            .push(Connector::new(Fdi::new(36).unwrap(), Fdi::new(34).unwrap()));
        case.save(&case_dir.join("case.dentcraft")).unwrap();

        let (manifest, _) = run_batch(&input, &test_options(Some(out), 1, None)).unwrap();
        let report = &manifest.cases[0];
        assert_eq!(report.units[0].status, BatchStatus::Ready);
        assert_eq!(report.status, BatchStatus::NeedsCheck);
        assert!(
            report
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("removed connector 34–36, which cannot join those teeth"),
            "{:?}",
            report.reason
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_worker_panic_marks_case_failed_without_stopping_batch() {
        let p_str = guard_case_work(Path::new("case-str"), || panic!("boom str"));
        assert_eq!(p_str.status, BatchStatus::Failed);
        assert_eq!(p_str.reason.as_deref(), Some("internal panic: boom str"));

        let p_string = guard_case_work(Path::new("case-string"), || {
            panic!("{}", String::from("boom owned"))
        });
        assert_eq!(p_string.status, BatchStatus::Failed);
        assert_eq!(
            p_string.reason.as_deref(),
            Some("internal panic: boom owned")
        );

        let p_other = guard_case_work(Path::new("case-other"), || {
            std::panic::panic_any(42u32);
        });
        assert_eq!(p_other.status, BatchStatus::Failed);
        assert_eq!(
            p_other.reason.as_deref(),
            Some("internal panic: unexpected internal panic")
        );

        // Inside the parallel worker pool, one panicking case becomes Failed while sibling
        // cases still complete.
        let dirs = vec![PathBuf::from("01-panic"), PathBuf::from("02-ok")];
        let reports = run_cases_parallel_with(&dirs, 2, |dir| {
            guard_case_work(dir, || {
                let id = folder_id(dir);
                if id == "01-panic" {
                    panic!("synthetic geometry panic");
                }
                CaseReport {
                    id: id.clone(),
                    name: id,
                    case_dir: dir.display().to_string(),
                    case_file: None,
                    status: BatchStatus::Ready,
                    reason: None,
                    elapsed_ms: 0,
                    output_files: Vec::new(),
                    units: Vec::new(),
                }
            })
        })
        .unwrap();
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].status, BatchStatus::Failed);
        assert!(
            reports[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("synthetic geometry panic")
        );
        assert_eq!(reports[1].status, BatchStatus::Ready);
    }

    #[test]
    fn batch_thickness_and_open_mesh_problems_mark_unit_needs_check() {
        // 1. Pure status roll-up checks covering thickness limit, skipped adaptation, and
        //    unclosed crown / exported STL meshes.
        let mut notes = Vec::new();
        let mut reasons = Vec::new();
        collect_crown_check_reasons(&sample_crown_output(), true, &mut notes, &mut reasons);
        assert_eq!(finalize_unit_status(&reasons), (BatchStatus::Ready, None));

        let mut thin = sample_crown_output();
        thin.contacts.as_mut().unwrap().thickness_ok = false;
        let mut reasons = Vec::new();
        collect_crown_check_reasons(&thin, true, &mut Vec::new(), &mut reasons);
        let (status, reason) = finalize_unit_status(&reasons);
        assert_eq!(status, BatchStatus::NeedsCheck);
        assert!(
            reason
                .as_deref()
                .unwrap_or("")
                .contains("minimum thickness limit"),
            "{reason:?}"
        );

        let mut open_crown = sample_crown_output();
        open_crown.closed = false;
        let mut reasons = Vec::new();
        collect_crown_check_reasons(&open_crown, true, &mut Vec::new(), &mut reasons);
        let (status, reason) = finalize_unit_status(&reasons);
        assert_eq!(status, BatchStatus::NeedsCheck);
        assert!(
            reason.as_deref().unwrap_or("").contains("not watertight"),
            "{reason:?}"
        );

        let mut reasons = Vec::new();
        collect_crown_check_reasons(&sample_crown_output(), false, &mut Vec::new(), &mut reasons);
        let (status, reason) = finalize_unit_status(&reasons);
        assert_eq!(status, BatchStatus::NeedsCheck);
        assert!(
            reason.as_deref().unwrap_or("").contains("not watertight"),
            "{reason:?}"
        );

        // 2. End-to-end antagonist interference hitting minimum occlusal thickness.
        let root = temp_dir("thickness-limit");
        let input = root.join("cases");
        let out = root.join("out");
        let case_dir = input.join("tight-occlusion");
        let mut case = write_good_saved_margin_case(&case_dir, "Tight Bite", 36);
        // Flatten cusps so the occlusal table sits just above zirconia's 0.7 mm minimum
        // thickness over the z = 5.0 stump top (floor z ~ 5.75). An opposing occlusal plane
        // at z = 5.4 forces contact adaptation into the minimum thickness limit.
        let tooth_design = case.design.teeth.entry(Fdi::new(36).unwrap()).or_default();
        tooth_design.anatomy.wear = 1.0;
        tooth_design.anatomy.cusp_height = 0.3;
        let normal = -DVec3::Z;
        let x = normal.any_orthonormal_vector();
        let y = normal.cross(x);
        let center = DVec3::Z * 5.4;
        let half = 20.0;
        let antagonist = TriMesh::new(
            vec![
                center - x * half - y * half,
                center + x * half - y * half,
                center + x * half + y * half,
                center - x * half + y * half,
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        save_mesh(&case_dir.join("upper.stl"), &antagonist).unwrap();
        case.scans.push(Scan {
            role: ScanRole::Upper,
            file: PathBuf::from("upper.stl"),
        });
        case.save(&case_dir.join("case.dentcraft")).unwrap();

        let (manifest, _) = run_batch(&input, &test_options(Some(out), 1, None)).unwrap();
        let report = &manifest.cases[0];
        assert_eq!(report.status, BatchStatus::NeedsCheck, "{report:?}");
        assert_eq!(
            report.units[0].status,
            BatchStatus::NeedsCheck,
            "{report:?}"
        );
        assert!(
            report.units[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("minimum thickness limit"),
            "{report:?}"
        );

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

    #[test]
    fn batch_rejects_out_dir_inside_case_or_non_batch_subfolder() {
        let root = temp_dir("reject-nested-out-in-case");
        let input = root.join("cases");
        let case_dir = input.join("01-good");
        write_good_saved_margin_case(&case_dir, "Good Prep", 36);

        let broken_dir = input.join("02-empty");
        std::fs::create_dir_all(&broken_dir).unwrap();
        std::fs::write(broken_dir.join("notes.txt"), "incomplete case").unwrap();

        // 1. Pointing --out directly at an existing case folder must fail without writing a manifest.
        let err = run_batch(&input, &test_options(Some(case_dir.clone()), 1, None)).unwrap_err();
        assert!(err.contains("case folder"), "unexpected error: {err}");
        assert!(!case_dir.join(MANIFEST_FILE_NAME).exists());

        // 2. Nesting --out inside an existing case folder must fail before creating any subdirectory.
        let nested_in_case = case_dir.join("nested").join("out");
        let err =
            run_batch(&input, &test_options(Some(nested_in_case.clone()), 1, None)).unwrap_err();
        assert!(err.contains("case folder"), "unexpected error: {err}");
        assert!(!case_dir.join("nested").exists());

        // 3. Nesting --out inside a pre-existing non-empty non-batch folder must also fail rather
        //    than silently hiding that folder from case discovery.
        let nested_in_broken = broken_dir.join("out");
        let err = run_batch(
            &input,
            &test_options(Some(nested_in_broken.clone()), 1, None),
        )
        .unwrap_err();
        assert!(err.contains("existing folder"), "unexpected error: {err}");
        assert!(!nested_in_broken.exists());

        // 4. Multiple nested runs under a dedicated output subtree succeed, and the subtree stays
        //    skipped even if batch-manifest.json is later deleted while .dentcraft-batch-out remains.
        let run1 = input.join("results").join("run1");
        let run2 = input.join("results").join("run2");
        let (m1, _) = run_batch(&input, &test_options(Some(run1.clone()), 1, None)).unwrap();
        assert_eq!(m1.cases.len(), 2);
        assert_eq!(m1.summary.ready_cases, 1);
        assert_eq!(m1.summary.failed_cases, 1);

        let (m2, _) = run_batch(&input, &test_options(Some(run2.clone()), 1, None)).unwrap();
        assert_eq!(m2.cases.len(), 2);
        assert_eq!(m2.summary.ready_cases, 1);
        assert_eq!(m2.summary.failed_cases, 1);

        std::fs::remove_file(run1.join(MANIFEST_FILE_NAME)).unwrap();
        std::fs::remove_file(run2.join(MANIFEST_FILE_NAME)).unwrap();
        let elsewhere = root.join("elsewhere");
        let discovered = discover_case_dirs(&input, &elsewhere).unwrap();
        assert_eq!(discovered, vec![case_dir, broken_dir]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_worker_panic_clears_partial_exported_crowns() {
        let root = temp_dir("panic-clears-crowns");
        let case_dir = root.join("case-panic");
        let case_out_dir = root.join("out").join("case-panic");
        let partial_stl = case_out_dir.join("Case_35_crown.stl");

        let report = guard_case_work_with_cleanup(&case_dir, Some(&case_out_dir), || {
            ensure_batch_case_out_dir(&case_out_dir).unwrap();
            std::fs::write(&partial_stl, b"partial-crown").unwrap();
            panic!("synthetic mid-case panic after unit 35");
        });
        assert_eq!(report.status, BatchStatus::Failed);
        assert!(report.output_files.is_empty());
        assert!(
            report
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("synthetic mid-case panic"),
            "{:?}",
            report.reason
        );
        assert!(
            !partial_stl.exists() && !case_out_dir.exists(),
            "partial exported crown must be cleared after panic"
        );

        // Safety guard: a foreign directory without the batch marker is never removed on panic.
        let foreign_dir = root.join("out").join("foreign-case");
        std::fs::create_dir_all(&foreign_dir).unwrap();
        let foreign_stl = foreign_dir.join("keep.stl");
        std::fs::write(&foreign_stl, b"hand-made").unwrap();
        let foreign_report = guard_case_work_with_cleanup(&case_dir, Some(&foreign_dir), || {
            panic!("panic against foreign output dir");
        });
        assert_eq!(foreign_report.status, BatchStatus::Failed);
        assert_eq!(std::fs::read(&foreign_stl).unwrap(), b"hand-made");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_rerun_prunes_stale_removed_case_and_failed_unit_crowns() {
        let root = temp_dir("rerun-prunes-stale");

        // 1. Multi-unit case: run 1 exports both 35 and 36; run 2 breaks unit 36 (pontic)
        //    so only unit 35's fresh crown remains and unit 36's stale STL is gone.
        let dual_input = root.join("dual-cases");
        let dual_out = root.join("dual-out");
        let dual_dir = dual_input.join("dual-35-36");
        std::fs::create_dir_all(&dual_dir).unwrap();

        let die_35 = prepared_tooth(&ToothParams::default()).unwrap();
        let mut die_36 = prepared_tooth(&ToothParams::default()).unwrap();
        for p in &mut die_36.mesh.positions {
            *p += DVec3::new(14.0, 0.0, 0.0);
        }
        let mut combined = die_35.mesh.clone();
        combined.merge(&die_36.mesh);
        save_mesh(&dual_dir.join("lower.stl"), &combined).unwrap();

        let mut dual_case = Case::new("Dual Rerun");
        dual_case.set_unit(Fdi::new(35).unwrap(), RestorationKind::Crown);
        dual_case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
        dual_case.scans.push(Scan {
            role: ScanRole::Lower,
            file: PathBuf::from("lower.stl"),
        });
        dual_case.design.jaw_frame = Some(JawFrame {
            origin: [0.0, 0.0, 0.0],
            occlusal: [0.0, 0.0, 1.0],
            forward: [0.0, 1.0, 0.0],
            upper: Some(false),
        });
        dual_case.save(&dual_dir.join("case.dentcraft")).unwrap();
        std::fs::write(
            dual_dir.join(SEEDS_FILE_NAME),
            "35@0.0,0.0,12.0\n36@14.0,0.0,12.0\n",
        )
        .unwrap();

        let (r1, _) =
            run_batch(&dual_input, &test_options(Some(dual_out.clone()), 1, None)).unwrap();
        assert_eq!(r1.cases[0].status, BatchStatus::Ready);
        assert_eq!(r1.cases[0].output_files.len(), 2);
        let stl_36 = PathBuf::from(
            &r1.cases[0]
                .units
                .iter()
                .find(|u| u.tooth == 36)
                .unwrap()
                .output_files[0],
        );
        assert!(stl_36.is_file());

        // Break unit 36 on re-run by changing it to unsupported pontic.
        dual_case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Pontic);
        dual_case.save(&dual_dir.join("case.dentcraft")).unwrap();

        let (r2, _) =
            run_batch(&dual_input, &test_options(Some(dual_out.clone()), 1, None)).unwrap();
        assert_eq!(r2.cases[0].status, BatchStatus::Failed);
        assert_eq!(r2.cases[0].output_files.len(), 1);
        assert!(
            !stl_36.exists(),
            "stale unit 36 crown survived failed unit re-run: {}",
            stl_36.display()
        );
        let remaining_stls = collect_stl_files(&dual_out.join("dual-35-36"));
        assert_eq!(remaining_stls.len(), 1);
        assert_eq!(
            remaining_stls[0],
            PathBuf::from(&r2.cases[0].output_files[0])
        );

        // 2. Removed case folder on re-run into the same --out prunes that case's batch-owned
        //    output folder without touching unrelated user directories inside --out.
        let input = root.join("cases");
        let out = root.join("out");
        write_good_saved_margin_case(&input.join("caseA"), "Case A", 36);
        write_good_saved_margin_case(&input.join("caseB"), "Case B", 36);

        let (first, _) = run_batch(&input, &test_options(Some(out.clone()), 2, None)).unwrap();
        assert_eq!(first.summary.ready_cases, 2);
        let stale_case_a_dir = out.join("caseA");
        assert!(!collect_stl_files(&stale_case_a_dir).is_empty());

        let foreign_notes_dir = out.join("keep-notes");
        std::fs::create_dir_all(&foreign_notes_dir).unwrap();
        let foreign_note = foreign_notes_dir.join("readme.txt");
        std::fs::write(&foreign_note, b"keep").unwrap();

        std::fs::remove_dir_all(input.join("caseA")).unwrap();
        let (second, _) = run_batch(&input, &test_options(Some(out.clone()), 2, None)).unwrap();
        assert_eq!(second.cases.len(), 1);
        assert_eq!(second.cases[0].id, "caseB");
        assert!(
            !stale_case_a_dir.exists(),
            "stale batch output for removed caseA must be pruned"
        );
        assert_eq!(std::fs::read(&foreign_note).unwrap(), b"keep");

        let _ = std::fs::remove_dir_all(&root);
    }
}
