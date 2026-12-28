//! Headless DentCraft: mesh info, mesh conversion, case plans, ZIP export and tooth library import.

mod export_zip;

mod compare;
mod crown_margin;

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, error::ErrorKind};
use dentcraft_anatomy::{split_setup, write_library};
use dentcraft_case::{
    Case, CaseRepair, Connector, DesignReport, Fdi, Material, MeshStats, QualityCheck,
    QualityReport, QualityStatus, ReportOptions, RestorationKind, Unit, UnitReportExtras,
    mesh_quality_checks, unit_export_file_name,
};
use dentcraft_design::{
    CheckStatus, QualityCheck as ExportCheck, QualityInput, QualityReport as ExportReport,
    check_restoration,
};
use dentcraft_io::{IoError, import_mesh, load_mesh, save_mesh};
use dentcraft_mesh::{Bvh, TriMesh};
use dentcraft_workflow::plan;
use export_zip::{CliExportZipOptions, export_cases_zip};
use serde::Serialize;

const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nDeveloped with the support of 4K Dental Models (https://4kdental.com/DentCraft)"
);

#[derive(Parser)]
#[command(
    name = "dentcraft",
    version,
    long_version = LONG_VERSION,
    about = "Headless DentCraft dental CAD"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print size, area, volume and topology of a mesh (.stl, .ply or .obj).
    Info {
        mesh: PathBuf,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Convert a mesh between .stl, .ply and .obj.
    Convert {
        input: PathBuf,
        output: PathBuf,
        /// Merge vertices closer than this distance (mm) before writing.
        #[arg(long, value_name = "MM")]
        weld: Option<f64>,
    },
    /// Print the design steps for a case.
    Plan {
        /// A restoration as TOOTH=KIND, e.g. 14=crown. Kinds: crown, coping, inlay, onlay,
        /// veneer, pontic.
        #[arg(long = "unit", value_name = "TOOTH=KIND")]
        units: Vec<String>,
        /// A connector between two teeth, e.g. 14-15.
        #[arg(long = "connect", value_name = "A-B")]
        connectors: Vec<String>,
    },
    /// Build and manage tooth libraries.
    Library {
        #[command(subcommand)]
        command: LibraryCommand,
    },
    /// Run pre-export quality checks on one or more restoration meshes (.stl, .ply or .obj).
    Check {
        /// One or more restoration mesh files to check.
        #[arg(required = true)]
        meshes: Vec<PathBuf>,
        #[command(flatten)]
        quality: QualityArgs,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Check a restoration mesh and export it (.stl, .ply or .obj). Failures warn and ask for
    /// confirmation (or --yes); a thickness below the material's hard floor refuses export.
    Export {
        input: PathBuf,
        output: PathBuf,
        /// Merge vertices closer than this distance (mm) before checking and writing.
        #[arg(long, value_name = "MM")]
        weld: Option<f64>,
        #[command(flatten)]
        quality: QualityArgs,
        /// Confirm exporting even when quality checks fail.
        #[arg(short = 'y', long = "yes", alias = "force")]
        yes: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Export one or many ready cases (.dentcraft) into one ZIP with per-unit STLs and open JSON
    /// sidecars.
    ExportZip {
        /// One or more ready .dentcraft case files.
        #[arg(required = true, value_name = "CASE")]
        cases: Vec<PathBuf>,
        /// Output ZIP archive path.
        #[arg(long, value_name = "FILE.zip")]
        out: PathBuf,
        /// Rotate each exported mesh so its insertion axis aligns with +Z (0, 0, 1) for CAM.
        #[arg(long)]
        axis_z: bool,
        /// Optional tooth library folder (falls back to DENTCRAFT_TOOTH_LIBRARY, then parametric).
        #[arg(long, value_name = "DIR")]
        tooth_library: Option<PathBuf>,
        /// Skip mesh simplification before writing STL files.
        #[arg(long)]
        no_simplify: bool,
        /// Inner-surface grid spacing in mm, in (0, 0.1] (default 0.025).
        #[arg(long, value_name = "MM")]
        grid_step: Option<f64>,
    },
    /// Write report.json and self-contained report.html for a .dentcraft case.
    Report {
        /// Path to the .dentcraft case file.
        case: PathBuf,
        /// Directory to write report.json and report.html (defaults to the case's folder).
        #[arg(short, long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Directory containing exported unit meshes for mesh stats and quality checks
        /// (defaults to --out, then the case's folder).
        #[arg(long, value_name = "DIR")]
        export_dir: Option<PathBuf>,
        /// Optional patient name to include in the report (omitted unless specified).
        #[arg(long, value_name = "NAME")]
        patient: Option<String>,
    },
    /// Measure how close a crown is to a reference crown: aligns the two meshes (ICP on the
    /// inner surface and margin region) and reports deviations in mm. Z is the occlusal axis.
    Compare {
        /// The crown to measure (.stl, .ply or .obj).
        ours: PathBuf,
        /// The reference crown, in the same units (mm).
        reference: PathBuf,
        /// Text file with the reference margin line, one "x y z" point per line (reference
        /// frame). Without it, the open rim of the reference is used, or on a closed crown the
        /// edge where its inner and outer surfaces meet.
        #[arg(long, value_name = "POINTS")]
        margin: Option<PathBuf>,
        /// Where to write the coloured deviation PLY.
        #[arg(long, value_name = "PLY", default_value = "deviation.ply")]
        out: PathBuf,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run the DentCraft Model Context Protocol (MCP) server over stdio.
    Mcp,
}

#[derive(Args, Clone, Debug, Default)]
struct QualityArgs {
    /// Material preset (zirconia, lithium_disilicate, printed_resin, pmma, wax).
    #[arg(long)]
    material: Option<String>,
    /// Override minimum wall thickness in millimetres.
    #[arg(long, value_name = "MM")]
    min_thickness: Option<f64>,
    /// Override minimum bridge connector cross-section area in mm².
    #[arg(long, value_name = "MM2")]
    min_connector_area: Option<f64>,
    /// Intaglio (inner surface) mesh to measure the wall thickness against. Without it the check
    /// cannot tell the intaglio from the outer wall: a thin wall fails, but --yes can override it.
    #[arg(long, value_name = "MESH")]
    inner: Option<PathBuf>,
    /// Optional .dentcraft case file providing the material and tooth margin line. Without a
    /// margin line the thickness check cannot tell the thin rim from a thin wall and fails.
    #[arg(long, value_name = "CASE")]
    case: Option<PathBuf>,
    /// Tooth FDI code in --case whose margin line is used by the thickness and margin fit checks;
    /// needed when the case has more than one margin.
    #[arg(long, value_name = "FDI")]
    tooth: Option<String>,
    /// Measured bridge connector cross-section area in mm² (may be repeated).
    #[arg(long = "connector-area", value_name = "MM2")]
    connector_areas: Vec<f64>,
}

#[derive(Subcommand)]
enum LibraryCommand {
    /// Split a set-up (one mesh of separate open crowns in an upper and a lower arch) into one
    /// file per tooth plus a library.json manifest.
    FromSetup {
        setup: PathBuf,
        /// Library folder to write (created if missing).
        out: PathBuf,
    },
}

/// Splits `setup` into named crowns and writes them as a library into `out`.
fn library_from_setup(setup: &TriMesh, out: &Path) -> Result<String, String> {
    let teeth = split_setup(setup).map_err(|e| e.to_string())?;
    write_library(&teeth, out).map_err(|e| e.to_string())?;
    let codes: Vec<String> = teeth.iter().map(|t| t.fdi.to_string()).collect();
    Ok(format!(
        "wrote {} teeth to {}: {}\n",
        teeth.len(),
        out.display(),
        codes.join(" ")
    ))
}

#[derive(Serialize)]
struct Info {
    vertices: usize,
    triangles: usize,
    bounds_min_mm: Option<[f64; 3]>,
    bounds_max_mm: Option<[f64; 3]>,
    size_mm: Option<[f64; 3]>,
    surface_area_mm2: f64,
    closed: bool,
    volume_mm3: Option<f64>,
    components: usize,
    boundary_loops: usize,
    non_manifold_edges: usize,
    /// Faces the import dropped because they repeat a vertex index.
    collapsed_faces_dropped: usize,
}

fn info(mesh: &TriMesh, collapsed_faces_dropped: usize) -> Info {
    let bounds = mesh.bounds();
    let closed = mesh.is_closed();
    Info {
        vertices: mesh.vertex_count(),
        triangles: mesh.triangle_count(),
        bounds_min_mm: bounds.map(|b| b.min.to_array()),
        bounds_max_mm: bounds.map(|b| b.max.to_array()),
        size_mm: bounds.map(|b| b.size().to_array()),
        surface_area_mm2: mesh.surface_area(),
        closed,
        volume_mm3: closed.then(|| mesh.signed_volume()),
        components: mesh.connected_components().len(),
        boundary_loops: mesh.boundary_loops().len(),
        non_manifold_edges: mesh.non_manifold_edge_count(),
        collapsed_faces_dropped,
    }
}

fn info_text(i: &Info) -> String {
    let xyz = |v: [f64; 3]| format!("{:.3}  {:.3}  {:.3}", v[0], v[1], v[2]);
    let mut rows: Vec<(&str, String)> = vec![
        ("vertices", i.vertices.to_string()),
        ("triangles", i.triangles.to_string()),
    ];
    for (label, value) in [
        ("bounds min (mm)", i.bounds_min_mm),
        ("bounds max (mm)", i.bounds_max_mm),
        ("size (mm)", i.size_mm),
    ] {
        rows.push((label, value.map_or("none".into(), xyz)));
    }
    rows.push(("surface area (mm2)", format!("{:.3}", i.surface_area_mm2)));
    rows.push(("closed", if i.closed { "yes" } else { "no" }.into()));
    if let Some(volume) = i.volume_mm3 {
        rows.push(("volume (mm3)", format!("{volume:.3}")));
    }
    rows.push(("components", i.components.to_string()));
    rows.push(("boundary loops", i.boundary_loops.to_string()));
    rows.push(("non-manifold edges", i.non_manifold_edges.to_string()));
    if i.collapsed_faces_dropped > 0 {
        rows.push((
            "dropped faces",
            format!("{} collapsed (repeated corner)", i.collapsed_faces_dropped),
        ));
    }
    rows.iter()
        .map(|(label, value)| format!("{label:<20}{value}\n"))
        .collect()
}

fn parse_tooth(text: &str) -> Result<Fdi, String> {
    let code: u8 = text
        .trim()
        .parse()
        .map_err(|_| format!("'{text}' is not a tooth code"))?;
    Fdi::new(code).map_err(|e| e.to_string())
}

fn parse_kind(text: &str) -> Result<RestorationKind, String> {
    let lower = text.trim().to_ascii_lowercase();
    RestorationKind::ALL
        .into_iter()
        .find(|k| k.label().to_ascii_lowercase() == lower)
        .ok_or_else(|| {
            format!("unknown restoration kind '{text}' (expected crown, coping, inlay, onlay, veneer or pontic)")
        })
}

fn build_case(units: &[String], connectors: &[String]) -> Result<Case, String> {
    let mut case = Case::new("cli");
    for spec in units {
        let (tooth, kind) = spec
            .split_once('=')
            .ok_or_else(|| format!("--unit '{spec}': expected TOOTH=KIND, e.g. 14=crown"))?;
        case.units.push(Unit {
            tooth: parse_tooth(tooth)?,
            kind: parse_kind(kind)?,
        });
    }
    for spec in connectors {
        let (a, b) = spec
            .split_once('-')
            .ok_or_else(|| format!("--connect '{spec}': expected A-B, e.g. 14-15"))?;
        case.connectors
            .push(Connector::new(parse_tooth(a)?, parse_tooth(b)?));
    }
    Ok(case)
}

fn plan_text(case: &Case) -> String {
    let mut out = String::new();
    let issues = case.validate();
    if !issues.is_empty() {
        out.push_str("Issues:\n");
        for issue in &issues {
            out.push_str(&format!("  - {issue}\n"));
        }
        out.push('\n');
    }
    out.push_str("Plan:\n");
    for (n, step) in plan(case).iter().enumerate() {
        out.push_str(&format!("  {}. {}", n + 1, step.id.title()));
        if !step.teeth.is_empty() {
            let teeth: Vec<String> = step.teeth.iter().map(|t| t.to_string()).collect();
            out.push_str(&format!(" ({})", teeth.join(", ")));
        }
        if step.id.is_optional() {
            out.push_str(" (optional)");
        }
        out.push('\n');
    }
    out
}

fn parse_material(text: &str) -> Result<Material, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "zirconia" | "zirconia (monolithic)" => Ok(Material::zirconia()),
        "lithium_disilicate" | "lithium disilicate" | "emax" => Ok(Material::lithium_disilicate()),
        "printed_resin" | "printed resin" | "printed resin (permanent)" | "resin" => {
            Ok(Material::printed_resin())
        }
        "pmma" | "pmma (provisional)" => Ok(Material::pmma()),
        "wax" | "wax / burnout resin" => Ok(Material::wax()),
        other => Err(format!(
            "unknown material '{other}' (expected zirconia, lithium_disilicate, printed_resin, pmma or wax)"
        )),
    }
}

struct ResolvedQuality {
    min_thickness_mm: f64,
    min_thickness_floor_mm: Option<f64>,
    min_connector_area_mm2: f64,
    inner_surface: Option<TriMesh>,
    case_margin: Option<Vec<glam::DVec3>>,
    connector_areas_mm2: Vec<f64>,
}

impl ResolvedQuality {
    fn from_args(args: &QualityArgs) -> Result<Self, String> {
        let loaded_case = match &args.case {
            Some(path) => Some(Case::load(path).map_err(|e| e.to_string())?),
            None => None,
        };
        let material = match &args.material {
            Some(name) => parse_material(name)?,
            None => loaded_case
                .as_ref()
                .map(|c| c.material.clone())
                .unwrap_or_default(),
        };
        let min_thickness_mm = match args.min_thickness {
            Some(v) if v.is_finite() && v >= 0.0 => v,
            Some(_) => return Err("--min-thickness must be a non-negative finite number".into()),
            None => material.min_wall_thickness,
        };
        let min_connector_area_mm2 = match args.min_connector_area {
            Some(v) if v.is_finite() && v >= 0.0 => v,
            Some(_) => {
                return Err("--min-connector-area must be a non-negative finite number".into());
            }
            None => material.min_connector_area,
        };
        for &area in &args.connector_areas {
            if !area.is_finite() || area < 0.0 {
                return Err("--connector-area must be a non-negative finite number".into());
            }
        }
        let inner_surface = match &args.inner {
            Some(path) => Some(load_mesh(path).map_err(|e| e.to_string())?),
            None => None,
        };
        let case_margin = match (&loaded_case, &args.tooth) {
            (Some(case), Some(tooth_str)) => {
                let tooth = parse_tooth(tooth_str)?;
                let margin = case
                    .design
                    .teeth
                    .get(&tooth)
                    .and_then(|t| t.margin.clone())
                    .ok_or_else(|| format!("tooth {tooth} has no margin in case"))?;
                Some(margin)
            }
            (None, Some(_)) => return Err("--tooth requires --case".into()),
            (Some(case), None) => {
                let mut margins = case.design.teeth.values().filter_map(|t| t.margin.as_ref());
                let first = margins.next().cloned();
                if margins.next().is_none() {
                    first
                } else {
                    None
                }
            }
            (None, None) => None,
        };
        Ok(Self {
            min_thickness_mm,
            min_thickness_floor_mm: material.min_thickness_floor(),
            min_connector_area_mm2,
            inner_surface,
            case_margin,
            connector_areas_mm2: args.connector_areas.clone(),
        })
    }

    fn as_input(&self) -> QualityInput<'_> {
        QualityInput {
            min_thickness_mm: self.min_thickness_mm,
            min_thickness_floor_mm: self.min_thickness_floor_mm,
            min_connector_area_mm2: self.min_connector_area_mm2,
            inner_surface: self.inner_surface.as_ref(),
            case_margin: self.case_margin.as_deref(),
            connector_areas_mm2: &self.connector_areas_mm2,
            ..QualityInput::default()
        }
    }
}

#[derive(Serialize)]
struct CheckOutput {
    mesh: String,
    status: CheckStatus,
    summary: String,
    checks: Vec<ExportCheck>,
}

impl CheckOutput {
    fn from_report(mesh: String, report: ExportReport) -> Self {
        let status = report.status();
        let summary = report.summary_line();
        Self {
            mesh,
            status,
            summary,
            checks: report.checks,
        }
    }
}

#[derive(Serialize)]
struct ExportOutput {
    input: String,
    output: String,
    exported: bool,
    confirmed: bool,
    vertices: usize,
    triangles: usize,
    quality: CheckOutput,
}

fn check_output_text(out: &CheckOutput) -> String {
    let tag = match out.status {
        CheckStatus::Pass => "PASS",
        CheckStatus::Warn => "WARN",
        CheckStatus::Fail => "FAIL",
        CheckStatus::Block => "BLOCK",
    };
    let mut text = format!("{}: {tag} \u{2014} {}\n", out.mesh, out.summary);
    for check in &out.checks {
        let status = match check.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
            CheckStatus::Block => "BLOCK",
        };
        text.push_str(&format!(
            "  [{status}] {:<20}{}\n",
            check.kind.label(),
            check.detail
        ));
    }
    text
}

fn export_with_checks(
    input_path: &Path,
    output_path: &Path,
    weld: Option<f64>,
    quality: &ResolvedQuality,
    json: bool,
    confirm: impl FnOnce(&CheckOutput) -> Result<bool, String>,
) -> Result<String, String> {
    let mut mesh = load_mesh(input_path).map_err(|e| e.to_string())?;
    if let Some(tolerance) = weld {
        if !tolerance.is_finite() || tolerance < 0.0 {
            return Err("--weld must be a non-negative number of millimetres".into());
        }
        mesh.weld(tolerance);
    }
    let report = check_restoration(&mesh, &quality.as_input());
    let has_failures = report.has_failures();
    let blocked = report.is_blocked();
    let check_out = CheckOutput::from_report(input_path.display().to_string(), report);

    if blocked {
        return Err(format!(
            "{}export refused: a check is below the material's hard limit and cannot be \
             overridden (--yes does not apply); file not written",
            check_output_text(&check_out)
        ));
    }
    let (exported, confirmed) = if has_failures {
        if confirm(&check_out)? {
            save_mesh(output_path, &mesh).map_err(|e| e.to_string())?;
            (true, true)
        } else {
            (false, false)
        }
    } else {
        save_mesh(output_path, &mesh).map_err(|e| e.to_string())?;
        (true, false)
    };

    if json {
        let payload = ExportOutput {
            input: input_path.display().to_string(),
            output: output_path.display().to_string(),
            exported,
            confirmed,
            vertices: mesh.vertex_count(),
            triangles: mesh.triangle_count(),
            quality: check_out,
        };
        let text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
        return Ok(text + "\n");
    }

    let mut text = check_output_text(&check_out);
    if !exported {
        text.push_str("export cancelled; file not written\n");
    } else {
        if confirmed {
            text.push_str("warning: exported despite failed quality checks\n");
        }
        text.push_str(&format!(
            "wrote {}: {} vertices, {} triangles\n",
            output_path.display(),
            mesh.vertex_count(),
            mesh.triangle_count()
        ));
    }
    Ok(text)
}

fn prompt_confirm_export(check_out: &CheckOutput) -> Result<bool, String> {
    let _ = std::io::stderr().write_all(check_output_text(check_out).as_bytes());
    if !std::io::stdin().is_terminal() {
        return Err("quality checks failed; re-run with --yes to export anyway".into());
    }
    let _ = write!(
        std::io::stderr(),
        "Quality checks found failures. Export anyway? [y/N]: "
    );
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| format!("failed to read confirmation: {e}"))?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn mesh_stats_for_report(
    mesh: &TriMesh,
    file: Option<String>,
    file_bytes: Option<u64>,
) -> MeshStats {
    let bounds = mesh.bounds();
    let closed = mesh.is_closed();
    MeshStats {
        file,
        triangles: mesh.triangle_count(),
        vertices: mesh.vertex_count(),
        bounds_min_mm: bounds.map(|b| b.min.to_array()),
        bounds_max_mm: bounds.map(|b| b.max.to_array()),
        size_mm: bounds.map(|b| b.size().to_array()),
        surface_area_mm2: mesh.surface_area(),
        volume_mm3: closed.then(|| mesh.signed_volume()),
        closed,
        components: mesh.connected_components().len(),
        boundary_loops: mesh.boundary_loops().len(),
        non_manifold_edges: mesh.non_manifold_edge_count(),
        consistently_oriented: mesh.is_consistently_oriented(),
        file_bytes,
    }
}

fn io_error_reason(err: &IoError) -> String {
    match err {
        IoError::Io { source, .. } => source.to_string(),
        IoError::Malformed { message, .. } => message.clone(),
        IoError::Unsupported { .. } => "unsupported file type (expected .stl, .ply or .obj)".into(),
    }
}

fn find_unit_mesh(
    dirs: &[PathBuf],
    case_name: &str,
    fallback_case_id: Option<&str>,
    tooth: Fdi,
    kind: RestorationKind,
) -> Option<PathBuf> {
    let mut candidates = vec![unit_export_file_name(case_name, tooth, kind)];
    if let Some(fb) = fallback_case_id {
        let alt = unit_export_file_name(fb, tooth, kind);
        if !candidates.contains(&alt) {
            candidates.push(alt);
        }
    }
    candidates.push(format!("{tooth}_{}.stl", kind.label().to_lowercase()));
    for dir in dirs {
        for name in &candidates {
            let path = dir.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn generate_report(
    case_path: &Path,
    out: Option<PathBuf>,
    export_dir: Option<PathBuf>,
    patient: Option<String>,
) -> Result<String, String> {
    let (case, repairs) = Case::load_with_repairs(case_path).map_err(|e| e.to_string())?;
    let case_dir = case_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let out_dir = out.unwrap_or_else(|| case_dir.clone());
    let mut search_dirs = Vec::new();
    if let Some(dir) = export_dir {
        search_dirs.push(dir);
    } else {
        search_dirs.push(out_dir.clone());
        if case_dir != out_dir {
            search_dirs.push(case_dir);
        }
    }

    let fallback_case_id = case_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty());

    let mut unit_extras = BTreeMap::new();
    let mut notes = Vec::new();
    if let Some(note) = CaseRepair::note(&repairs) {
        notes.push(format!("note: {note}\n"));
    }
    for unit in &case.units {
        if let Some(mesh_path) = find_unit_mesh(
            &search_dirs,
            &case.name,
            fallback_case_id.as_deref(),
            unit.tooth,
            unit.kind,
        ) {
            let file = mesh_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned());
            let mesh = match load_mesh(&mesh_path) {
                Ok(mesh) => mesh,
                Err(err) => {
                    let name = file.as_deref().unwrap_or("mesh");
                    let reason = io_error_reason(&err);
                    notes.push(format!(
                        "note: skipped mesh stats for tooth {} ({name}): {reason}\n",
                        unit.tooth
                    ));
                    unit_extras.insert(
                        unit.tooth,
                        UnitReportExtras {
                            library: None,
                            mesh: None,
                            quality_checks: Some(QualityReport::from_checks(vec![QualityCheck {
                                id: "mesh_load".into(),
                                name: "Exported mesh".into(),
                                status: QualityStatus::NotChecked,
                                measured: None,
                                limit: None,
                                unit: None,
                                detail: format!(
                                    "Skipped mesh statistics: could not load {name} ({reason})."
                                ),
                            }])),
                        },
                    );
                    continue;
                }
            };
            let file_bytes = std::fs::metadata(&mesh_path).ok().map(|m| m.len());
            let stats = mesh_stats_for_report(&mesh, file, file_bytes);
            let margin_dev = case
                .design
                .teeth
                .get(&unit.tooth)
                .and_then(|t| t.margin.as_deref())
                .filter(|m| !m.is_empty() && !mesh.is_empty())
                .and_then(|margin| {
                    let bvh = Bvh::build(&mesh);
                    let mut max_d = 0.0_f64;
                    for &pt in margin {
                        let hit = bvh.closest_point(&mesh, pt)?;
                        max_d = max_d.max(hit.distance);
                    }
                    Some(max_d)
                });
            let quality = QualityReport::from_checks(mesh_quality_checks(&stats, margin_dev));
            unit_extras.insert(
                unit.tooth,
                UnitReportExtras {
                    library: None,
                    mesh: Some(stats),
                    quality_checks: Some(quality),
                },
            );
        }
    }

    let options = ReportOptions {
        fallback_case_id,
        patient_name: patient,
        unit_extras,
        ..Default::default()
    };
    let report = DesignReport::from_case(&case, &options);
    let (json_path, html_path) = report.write_to_dir(&out_dir).map_err(|e| e.to_string())?;
    let mut output = notes.concat();
    output.push_str(&format!(
        "wrote {}\nwrote {}\n",
        json_path.display(),
        html_path.display()
    ));
    Ok(output)
}

fn run(command: Command) -> Result<String, String> {
    match command {
        Command::Info { mesh, json } => {
            let imported = import_mesh(&mesh).map_err(|e| e.to_string())?;
            let info = info(&imported.mesh, imported.collapsed_dropped);
            if json {
                let text = serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?;
                Ok(text + "\n")
            } else {
                Ok(info_text(&info))
            }
        }
        Command::Convert {
            input,
            output,
            weld,
        } => {
            let mut mesh = load_mesh(&input).map_err(|e| e.to_string())?;
            if let Some(tolerance) = weld {
                if !tolerance.is_finite() || tolerance < 0.0 {
                    return Err("--weld must be a non-negative number of millimetres".into());
                }
                mesh.weld(tolerance);
            }
            save_mesh(&output, &mesh).map_err(|e| e.to_string())?;
            Ok(format!(
                "wrote {}: {} vertices, {} triangles\n",
                output.display(),
                mesh.vertex_count(),
                mesh.triangle_count()
            ))
        }
        Command::Plan { units, connectors } => Ok(plan_text(&build_case(&units, &connectors)?)),
        Command::Library {
            command: LibraryCommand::FromSetup { setup, out },
        } => library_from_setup(&load_mesh(&setup).map_err(|e| e.to_string())?, &out),
        Command::Check {
            meshes,
            quality,
            json,
        } => {
            let resolved = ResolvedQuality::from_args(&quality)?;
            let input = resolved.as_input();
            let mut outputs = Vec::with_capacity(meshes.len());
            for path in &meshes {
                let mesh = load_mesh(path).map_err(|e| e.to_string())?;
                let report = check_restoration(&mesh, &input);
                outputs.push(CheckOutput::from_report(path.display().to_string(), report));
            }
            if json {
                let text = if outputs.len() == 1 {
                    serde_json::to_string_pretty(&outputs[0])
                } else {
                    serde_json::to_string_pretty(&outputs)
                }
                .map_err(|e| e.to_string())?;
                Ok(text + "\n")
            } else {
                let mut text = String::new();
                for (i, out) in outputs.iter().enumerate() {
                    if i > 0 {
                        text.push('\n');
                    }
                    text.push_str(&check_output_text(out));
                }
                Ok(text)
            }
        }
        Command::Export {
            input,
            output,
            weld,
            quality,
            yes,
            json,
        } => {
            let resolved = ResolvedQuality::from_args(&quality)?;
            export_with_checks(&input, &output, weld, &resolved, json, |check_out| {
                if yes {
                    Ok(true)
                } else {
                    prompt_confirm_export(check_out)
                }
            })
        }
        Command::ExportZip {
            cases,
            out,
            axis_z,
            tooth_library,
            no_simplify,
            grid_step,
        } => {
            let report = export_cases_zip(
                &cases,
                &out,
                &CliExportZipOptions {
                    axis_z,
                    simplify: !no_simplify,
                    tooth_library,
                    grid_step_mm: grid_step,
                },
            )?;
            let mut text = format!(
                "wrote {} ({} mesh{}, {} bytes)\n",
                out.display(),
                report.entries.len(),
                if report.entries.len() == 1 { "" } else { "es" },
                report.zip_bytes
            );
            for entry in &report.entries {
                text.push_str(&format!(
                    "  {} + {} ({} triangles)\n",
                    entry.stl_path, entry.json_path, entry.triangles
                ));
            }
            for warning in &report.warnings {
                text.push_str(&format!("warning: {warning}\n"));
            }
            Ok(text)
        }
        Command::Report {
            case,
            out,
            export_dir,
            patient,
        } => generate_report(&case, out, export_dir, patient),
        Command::Compare {
            ours,
            reference,
            margin,
            out,
            json,
        } => compare::run_compare(&ours, &reference, margin.as_deref(), &out, json),
        Command::Mcp => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .map_err(|e| format!("failed to start async runtime: {e}"))?;
            rt.block_on(dentcraft_mcp::run_stdio())
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let ok = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
            let text = e.to_string();
            let _ = if ok {
                std::io::stdout().write_all(text.as_bytes())
            } else {
                std::io::stderr().write_all(text.as_bytes())
            };
            return if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
    };
    match run(cli.command) {
        Ok(text) => {
            // A closed pipe is not worth a panic or a failure.
            let _ = std::io::stdout().write_all(text.as_bytes());
            ExitCode::SUCCESS
        }
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "error: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    fn tetrahedron() -> TriMesh {
        TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z],
            vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]],
        )
    }

    #[test]
    fn info_reports_closed_volume() {
        let text = info_text(&info(&tetrahedron(), 0));
        assert!(text.contains("closed              yes"), "{text}");
        assert!(text.contains("volume (mm3)        0.167"), "{text}");
        let open = TriMesh::new(tetrahedron().positions, vec![[0, 2, 1]]);
        let text = info_text(&info(&open, 0));
        assert!(text.contains("closed              no"));
        assert!(!text.contains("volume"));
        assert!(!text.contains("dropped faces"));
    }

    #[test]
    fn info_reports_collapsed_faces_dropped_on_import() {
        let dir = std::env::temp_dir().join(format!("dentcraft-cli-info-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("collapsed.obj");
        std::fs::write(
            &path,
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nf 1 3 2\nf 1 1 2\nf 1 2 2 4\n",
        )
        .unwrap();
        let text = run(Command::Info {
            mesh: path.clone(),
            json: false,
        })
        .unwrap();
        assert!(text.contains("triangles           2\n"), "{text}");
        assert!(
            text.contains("dropped faces       2 collapsed (repeated corner)\n"),
            "{text}"
        );
        let json = run(Command::Info {
            mesh: path,
            json: true,
        })
        .unwrap();
        assert!(json.contains("\"collapsed_faces_dropped\": 2"), "{json}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn case_arguments_are_parsed_and_checked() {
        let units = ["14=crown".to_string(), "15=Pontic".to_string()];
        let case = build_case(&units, &["15-14".to_string()]).unwrap();
        assert_eq!(case.units.len(), 2);
        assert_eq!(case.connectors.len(), 1);
        for bad in ["19=crown", "14", "14=bridge", "x=crown"] {
            assert!(build_case(&[bad.to_string()], &[]).is_err(), "{bad}");
        }
        assert!(build_case(&[], &["14".to_string()]).is_err());
    }

    #[test]
    fn plan_lists_issues_for_duplicates_and_floating_pontics() {
        let units = ["15=pontic".to_string(), "15=crown".to_string()];
        let text = plan_text(&build_case(&units, &[]).unwrap());
        assert!(text.starts_with("Issues:"), "{text}");
        assert!(text.contains("more than one restoration"));
        assert!(text.contains("not connected"));
    }

    #[test]
    fn library_from_setup_names_the_bad_component() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scratch/cli-library-test");
        let message = library_from_setup(&tetrahedron(), &out).unwrap_err();
        assert!(message.contains("component 1"), "{message}");
        assert!(!out.exists(), "nothing is written for a rejected set-up");
    }

    #[test]
    fn library_from_setup_is_a_subcommand() {
        let cli = Cli::try_parse_from(["dentcraft", "library", "from-setup", "a.stl", "lib"]);
        assert!(matches!(
            cli.map(|c| c.command),
            Ok(Command::Library {
                command: LibraryCommand::FromSetup { .. }
            })
        ));
    }

    #[test]
    fn mcp_is_a_subcommand() {
        let cli = Cli::try_parse_from(["dentcraft", "mcp"]);
        assert!(matches!(cli.map(|c| c.command), Ok(Command::Mcp)));
    }

    #[test]
    fn export_zip_cli_parses_single_and_multi_cases_with_axis_z() {
        let cli = Cli::try_parse_from([
            "dentcraft",
            "export-zip",
            "case_a.dentcraft",
            "case_b.dentcraft",
            "--out",
            "batch.zip",
            "--axis-z",
        ])
        .unwrap();
        match cli.command {
            Command::ExportZip {
                cases,
                out,
                axis_z,
                no_simplify,
                ..
            } => {
                assert_eq!(
                    cases,
                    vec![
                        PathBuf::from("case_a.dentcraft"),
                        PathBuf::from("case_b.dentcraft")
                    ]
                );
                assert_eq!(out, PathBuf::from("batch.zip"));
                assert!(axis_z);
                assert!(!no_simplify);
            }
            _ => panic!("expected ExportZip subcommand"),
        }
        // Must require at least one case and --out.
        assert!(Cli::try_parse_from(["dentcraft", "export-zip", "--out", "x.zip"]).is_err());
        assert!(Cli::try_parse_from(["dentcraft", "export-zip", "a.dentcraft"]).is_err());
    }

    #[test]
    fn export_zip_packages_multiple_cases_and_rotates_axis_to_plus_z() {
        use dentcraft_case::{Material, Scan, ScanRole};
        use dentcraft_design::{StumpParams, prepared_stump};
        use dentcraft_io::{
            DENTCRAFT_VERSION, ExportMetadata, read_stl, read_zip, rotation_to_plus_z,
        };

        let dir =
            std::env::temp_dir().join(format!("dentcraft-cli-export-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let make_case = |folder: &str, name: &str, tooth_code: u8, tilt_deg: f64, mat: Material| {
            let sub = dir.join(folder);
            std::fs::create_dir_all(&sub).unwrap();
            let die = prepared_stump(&StumpParams {
                segments: 96,
                wall_steps: 8,
                tilt_deg,
                ..Default::default()
            })
            .unwrap();
            let scan_path = sub.join("lower.stl");
            save_mesh(&scan_path, &die.mesh).unwrap();

            let tooth = Fdi::new(tooth_code).unwrap();
            let mut case = Case::new(name);
            case.material = mat;
            case.set_unit(tooth, RestorationKind::Crown);
            case.scans.push(Scan {
                role: ScanRole::Lower,
                file: PathBuf::from("lower.stl"),
            });
            let td = case.design.teeth.entry(tooth).or_default();
            td.margin = Some(die.margin);
            td.insertion_axis = Some(die.axis);
            td.inner_surface.cement_gap = Some(0.06);
            let case_path = sub.join("case.dentcraft");
            case.save(&case_path).unwrap();
            (case_path, die.axis)
        };

        let (case1, axis1) = make_case("c1", "Alpha Case", 36, 25.0, Material::zirconia());
        let (case2, axis2) = make_case("c2", "Beta Case", 46, -18.0, Material::wax());
        assert!(
            axis1.distance(DVec3::Z) > 0.1,
            "tilted case 1 axis should not be +Z"
        );
        assert!(
            axis2.distance(DVec3::Z) > 0.1,
            "tilted case 2 axis should not be +Z"
        );

        let zip_scan = dir.join("scan_coords.zip");
        let zip_cam = dir.join("cam_z.zip");

        run(Command::ExportZip {
            cases: vec![case1.clone(), case2.clone()],
            out: zip_scan.clone(),
            axis_z: false,
            tooth_library: None,
            no_simplify: true,
            grid_step: Some(0.1),
        })
        .unwrap();

        run(Command::ExportZip {
            cases: vec![case1, case2],
            out: zip_cam.clone(),
            axis_z: true,
            tooth_library: None,
            no_simplify: true,
            grid_step: Some(0.1),
        })
        .unwrap();

        let scan_entries = read_zip(&std::fs::read(&zip_scan).unwrap()).unwrap();
        let cam_entries = read_zip(&std::fs::read(&zip_cam).unwrap()).unwrap();
        let expected_names = vec![
            "Alpha_Case/Alpha_Case_36_crown.stl",
            "Alpha_Case/Alpha_Case_36_crown.json",
            "Beta_Case/Beta_Case_46_crown.stl",
            "Beta_Case/Beta_Case_46_crown.json",
        ];
        let scan_names: Vec<&str> = scan_entries.iter().map(|(n, _)| n.as_str()).collect();
        let cam_names: Vec<&str> = cam_entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(scan_names, expected_names);
        assert_eq!(cam_names, expected_names);

        // Verify metadata and mesh rotation for both cases.
        for (idx, expected_tooth, expected_axis, expected_mat) in [
            (0usize, Fdi::new(36).unwrap(), axis1, Material::zirconia()),
            (2usize, Fdi::new(46).unwrap(), axis2, Material::wax()),
        ] {
            let meta_scan: ExportMetadata =
                serde_json::from_slice(&scan_entries[idx + 1].1).unwrap();
            let meta_cam: ExportMetadata = serde_json::from_slice(&cam_entries[idx + 1].1).unwrap();

            assert_eq!(meta_scan.dentcraft_version, DENTCRAFT_VERSION);
            assert_eq!(meta_scan.tooth, Some(expected_tooth));
            assert_eq!(meta_scan.kind, "crown");
            assert_eq!(meta_scan.material, expected_mat);
            assert!((meta_scan.parameters.cement_gap_mm - 0.06).abs() < 1e-12);
            assert!(!meta_scan.axis_aligned_z);
            assert!((DVec3::from_array(meta_scan.insertion_axis) - expected_axis).length() < 1e-9);

            assert_eq!(meta_cam.dentcraft_version, DENTCRAFT_VERSION);
            assert_eq!(meta_cam.tooth, Some(expected_tooth));
            assert_eq!(meta_cam.kind, "crown");
            assert_eq!(meta_cam.material, expected_mat);
            assert!(meta_cam.axis_aligned_z);
            assert_eq!(meta_cam.insertion_axis, [0.0, 0.0, 1.0]);
            assert!(
                (DVec3::from_array(meta_cam.scan_insertion_axis.unwrap()) - expected_axis).length()
                    < 1e-9
            );

            let mesh_scan = read_stl(&scan_entries[idx].1).unwrap();
            let mesh_cam = read_stl(&cam_entries[idx].1).unwrap();
            assert!(mesh_scan.is_closed());
            assert!(mesh_cam.is_closed());
            assert_eq!(mesh_cam.triangle_count(), mesh_scan.triangle_count());
            assert_eq!(mesh_cam.vertex_count(), mesh_scan.vertex_count());

            let q = rotation_to_plus_z(expected_axis);
            for (p_scan, p_cam) in mesh_scan.positions.iter().zip(&mesh_cam.positions) {
                let expected = q * *p_scan;
                assert!(
                    p_cam.distance(expected) < 1e-3,
                    "tooth {expected_tooth}: rotated vertex {p_cam:?} != expected {expected:?}"
                );
            }
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn report_is_a_subcommand() {
        let cli = Cli::try_parse_from([
            "dentcraft",
            "report",
            "case.dentcraft",
            "--out",
            "export",
            "--export-dir",
            "meshes",
            "--patient",
            "Jane",
        ]);
        assert!(matches!(
            cli.map(|c| c.command),
            Ok(Command::Report {
                out: Some(_),
                export_dir: Some(_),
                patient: Some(_),
                ..
            })
        ));
    }

    #[test]
    fn report_opens_a_damaged_case_file_and_notes_the_repairs() {
        let dir =
            std::env::temp_dir().join(format!("dentcraft-cli-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let case_path = dir.join("damaged.dentcraft");
        std::fs::write(
            &case_path,
            r#"{"format":"dentcraft-case","version":2,"case":{"name":"damaged",
    "units":[{"tooth":36,"kind":"crown"},{"tooth":36,"kind":"inlay"},{"tooth":37,"kind":"crown"}],
    "connectors":[{"a":36,"b":38}],
    "design":{"teeth":{"36":{"margin":[[0,0,0],[1,0,0]],"insertion_axis":[0,0,0]}}}}}"#,
        )
        .unwrap();
        let output = run(Command::Report {
            case: case_path,
            out: None,
            export_dir: None,
            patient: None,
        })
        .unwrap();
        assert!(output.contains("note: Opened with 4 fixes: "), "{output}");
        assert!(output.contains("report.json"), "{output}");
        let report =
            DesignReport::from_json(&std::fs::read_to_string(dir.join("report.json")).unwrap())
                .unwrap();
        assert_eq!(report.units.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn report_command_writes_json_and_html_with_exported_mesh_stats() {
        let dir = std::env::temp_dir().join(format!("dentcraft-cli-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut case = Case::new("CLI-Case-36");
        let tooth = Fdi::new(36).unwrap();
        case.material = dentcraft_case::Material::zirconia();
        case.set_unit(tooth, RestorationKind::Crown);
        let d = case.design.teeth.entry(tooth).or_default();
        d.margin = Some(vec![DVec3::ZERO, DVec3::X, DVec3::Y]);
        d.insertion_axis = Some(DVec3::Z);
        d.inner_surface.cement_gap = Some(0.06);
        d.inner_surface.seal_width = Some(0.75);
        d.anatomy.cusp_height = 0.9;
        d.anatomy.rotation_deg = -3.0;
        d.anatomy.offset = [0.2, 0.0, -0.1];
        d.contacts.proximal_contact = -0.04;
        d.contacts.occlusal_clearance = 0.02;

        let case_path = dir.join("case.dentcraft");
        case.save(&case_path).unwrap();

        let stl_name = unit_export_file_name(&case.name, tooth, RestorationKind::Crown);
        save_mesh(&dir.join(&stl_name), &tetrahedron()).unwrap();

        let output = run(Command::Report {
            case: case_path,
            out: None,
            export_dir: None,
            patient: None,
        })
        .unwrap();
        assert!(output.contains("report.json"), "{output}");
        assert!(output.contains("report.html"), "{output}");

        let json_text = std::fs::read_to_string(dir.join("report.json")).unwrap();
        let html_text = std::fs::read_to_string(dir.join("report.html")).unwrap();
        let parsed = DesignReport::from_json(&json_text).unwrap();
        assert_eq!(parsed.case_id, "CLI-Case-36");
        assert_eq!(parsed.patient_name, None);
        assert_eq!(parsed.units.len(), 1);
        let u = &parsed.units[0];
        assert_eq!(u.tooth, tooth);
        assert_eq!(u.kind, RestorationKind::Crown);
        assert_eq!(u.parameters.inner_surface.cement_gap_mm, 0.06);
        assert_eq!(u.parameters.inner_surface.seal_width_mm, 0.75);
        assert_eq!(u.parameters.anatomy.cusp_height_scale, 0.9);
        assert_eq!(u.parameters.anatomy.rotation_deg, -3.0);
        assert_eq!(u.parameters.anatomy.offset_mm, [0.2, 0.0, -0.1]);
        assert_eq!(u.parameters.contacts.proximal_contact_mm, -0.04);
        assert_eq!(u.parameters.contacts.occlusal_clearance_mm, 0.02);

        let mesh = u.mesh.as_ref().expect("exported mesh stats populated");
        assert_eq!(mesh.file.as_deref(), Some(stl_name.as_str()));
        assert_eq!(mesh.triangles, 4);
        assert!(mesh.closed);
        assert!((mesh.volume_mm3.unwrap() - 1.0 / 6.0).abs() < 1e-5);
        assert_eq!(mesh.size_mm, Some([1.0, 1.0, 1.0]));

        let quality = u
            .quality_checks
            .as_ref()
            .expect("mesh quality checks populated");
        assert_eq!(quality.status, dentcraft_case::QualityStatus::Pass);

        assert!(html_text.contains("CLI-Case-36"));
        assert!(html_text.contains("<style>"));
        assert!(!html_text.contains("http://"));
        assert!(!html_text.contains("https://"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_zip_warns_about_skipped_pontic_and_missing_crown_and_records_bridge() {
        use dentcraft_case::{Material, Scan, ScanRole};
        use dentcraft_design::{StumpParams, prepared_stump};
        use dentcraft_io::{ExportMetadata, read_zip};

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-cli-export-bridge-warn-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let die = prepared_stump(&StumpParams {
            segments: 96,
            wall_steps: 8,
            ..Default::default()
        })
        .unwrap();
        let scan_path = dir.join("upper.stl");
        save_mesh(&scan_path, &die.mesh).unwrap();

        let t = |code| Fdi::new(code).unwrap();
        let mut case = Case::new("Upper Bridge");
        case.material = Material::zirconia();
        case.set_unit(t(24), RestorationKind::Crown);
        case.set_unit(t(25), RestorationKind::Pontic);
        case.set_unit(t(26), RestorationKind::Crown);
        case.set_unit(t(16), RestorationKind::Crown);
        assert!(case.set_connected(t(24), t(25), true));
        assert!(case.set_connected(t(25), t(26), true));
        case.scans.push(Scan {
            role: ScanRole::Upper,
            file: PathBuf::from("upper.stl"),
        });
        for tooth in [t(24), t(26)] {
            let td = case.design.teeth.entry(tooth).or_default();
            td.margin = Some(die.margin.clone());
            td.insertion_axis = Some(die.axis);
        }
        // Tooth 16 intentionally has no saved margin; tooth 25 is a pontic.
        let case_path = dir.join("bridge.dentcraft");
        case.save(&case_path).unwrap();

        let zip_path = dir.join("bridge.zip");
        let output = run(Command::ExportZip {
            cases: vec![case_path],
            out: zip_path.clone(),
            axis_z: false,
            tooth_library: None,
            no_simplify: true,
            grid_step: Some(0.1),
        })
        .unwrap();

        assert!(output.contains("warning:"), "{output}");
        assert!(output.contains("25 pontic"), "{output}");
        assert!(output.contains("16 crown"), "{output}");

        let entries = read_zip(&std::fs::read(&zip_path).unwrap()).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Upper_Bridge_24_crown.stl",
                "Upper_Bridge_24_crown.json",
                "Upper_Bridge_26_crown.stl",
                "Upper_Bridge_26_crown.json",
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
    fn report_command_skips_unreadable_mesh_with_note() {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-cli-report-corrupt-mesh-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut case = Case::new("Corrupt-Case");
        let t14 = Fdi::new(14).unwrap();
        let t36 = Fdi::new(36).unwrap();
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t36, RestorationKind::Crown);
        let case_path = dir.join("case.dentcraft");
        case.save(&case_path).unwrap();

        // Tooth 14 has a valid exported STL; tooth 36 has a corrupted STL that fails to load.
        let good_stl = unit_export_file_name(&case.name, t14, RestorationKind::Crown);
        let bad_stl = unit_export_file_name(&case.name, t36, RestorationKind::Crown);
        save_mesh(&dir.join(&good_stl), &tetrahedron()).unwrap();
        std::fs::write(dir.join(&bad_stl), b"not a valid stl").unwrap();

        let output = run(Command::Report {
            case: case_path,
            out: None,
            export_dir: None,
            patient: None,
        })
        .unwrap();
        assert!(
            output.contains("skipped mesh stats for tooth 36"),
            "{output}"
        );
        assert!(output.contains("report.json"), "{output}");

        let json_text = std::fs::read_to_string(dir.join("report.json")).unwrap();
        assert!(
            !json_text.contains("dentcraft-cli-report-corrupt-mesh"),
            "local directory path must not appear in report.json"
        );
        let parsed = DesignReport::from_json(&json_text).unwrap();
        let u14 = parsed.units.iter().find(|u| u.tooth == t14).unwrap();
        let u36 = parsed.units.iter().find(|u| u.tooth == t36).unwrap();
        assert!(u14.mesh.is_some());
        assert_eq!(u36.mesh, None);
        let q36 = u36
            .quality_checks
            .as_ref()
            .expect("mesh load note recorded");
        assert_eq!(q36.status, QualityStatus::NotChecked);
        assert_eq!(q36.checks.len(), 1);
        assert_eq!(q36.checks[0].id, "mesh_load");
        assert!(q36.checks[0].detail.contains(&bad_stl));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn report_command_ignores_bare_tooth_stl_file() {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-cli-report-bare-tooth-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut case = Case::new("Bare-File-Case");
        let t36 = Fdi::new(36).unwrap();
        case.set_unit(t36, RestorationKind::Crown);
        let case_path = dir.join("case.dentcraft");
        case.save(&case_path).unwrap();

        // A bare `36.stl` in the case folder could be an unrelated scan or library file.
        save_mesh(&dir.join("36.stl"), &tetrahedron()).unwrap();

        run(Command::Report {
            case: case_path,
            out: None,
            export_dir: None,
            patient: None,
        })
        .unwrap();

        let json_text = std::fs::read_to_string(dir.join("report.json")).unwrap();
        let parsed = DesignReport::from_json(&json_text).unwrap();
        assert_eq!(parsed.units.len(), 1);
        assert_eq!(parsed.units[0].mesh, None);
        assert_eq!(parsed.units[0].quality_checks, None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn long_version_credits_4k_dental_with_url() {
        let Err(err) = Cli::try_parse_from(["dentcraft", "--version"]) else {
            panic!("expected clap to exit with version output");
        };
        let text = err.to_string();
        assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
        assert!(text.contains("4K Dental Models"), "{text}");
        assert!(text.contains("https://4kdental.com/DentCraft"), "{text}");
    }

    fn box_mesh(sx: f64, sy: f64, sz: f64) -> TriMesh {
        let positions = (0..8)
            .map(|i| {
                DVec3::new(
                    if (i & 1) != 0 { sx } else { 0.0 },
                    if ((i >> 1) & 1) != 0 { sy } else { 0.0 },
                    if ((i >> 2) & 1) != 0 { sz } else { 0.0 },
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

    #[test]
    fn check_and_export_subcommands_parse() {
        let check = Cli::try_parse_from([
            "dentcraft",
            "check",
            "crown.stl",
            "--material",
            "zirconia",
            "--connector-area",
            "10.5",
            "--json",
        ]);
        assert!(matches!(
            check.map(|c| c.command),
            Ok(Command::Check { .. })
        ));

        let export = Cli::try_parse_from([
            "dentcraft",
            "export",
            "in.stl",
            "out.stl",
            "--min-thickness",
            "0.6",
            "--yes",
        ]);
        assert!(matches!(
            export.map(|c| c.command),
            Ok(Command::Export { yes: true, .. })
        ));
    }

    #[test]
    fn export_writes_clean_box_and_requires_confirmation_on_failures() {
        let dir = std::env::temp_dir().join(format!("dentcraft-cli-qc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let good_in = dir.join("box.stl");
        let good_out = dir.join("box_out.stl");
        save_mesh(&good_in, &box_mesh(2.0, 2.0, 2.0)).unwrap();

        let quality = ResolvedQuality::from_args(&QualityArgs::default()).unwrap();
        let mut prompted = false;
        let text = export_with_checks(&good_in, &good_out, None, &quality, false, |_| {
            prompted = true;
            Ok(false)
        })
        .unwrap();
        assert!(!prompted, "passing mesh should not require confirmation");
        assert!(text.contains("PASS"), "{text}");
        assert!(good_out.exists());

        // Plate between the zirconia floor (0.4) and minimum (0.5) fails thickness: declining
        // cancels without writing; confirming warns and writes.
        let thin_in = dir.join("thin.stl");
        let thin_out = dir.join("thin_out.stl");
        save_mesh(&thin_in, &box_mesh(10.0, 10.0, 0.45)).unwrap();

        let declined =
            export_with_checks(&thin_in, &thin_out, None, &quality, false, |_| Ok(false)).unwrap();
        assert!(declined.contains("[FAIL] Min thickness"), "{declined}");
        assert!(declined.contains("export cancelled"), "{declined}");
        assert!(!thin_out.exists());

        let confirmed =
            export_with_checks(&thin_in, &thin_out, None, &quality, false, |_| Ok(true)).unwrap();
        assert!(confirmed.contains("[FAIL] Min thickness"), "{confirmed}");
        assert!(
            confirmed.contains("warning: exported despite failed quality checks"),
            "{confirmed}"
        );
        assert!(thin_out.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The z = 0 face of [`box_mesh`]: the intaglio of a plate.
    fn box_base(sx: f64, sy: f64) -> TriMesh {
        let mut base = box_mesh(sx, sy, 1.0);
        base.triangles
            .retain(|t| t.iter().all(|&v| base.positions[v as usize].z == 0.0));
        base
    }

    /// A case whose teeth have margin lines well away from the test boxes.
    fn case_with_far_margins(teeth: &[u8]) -> Case {
        let mut case = Case::new("qc");
        for &tooth in teeth {
            let tooth = Fdi::new(tooth).unwrap();
            case.set_unit(tooth, RestorationKind::Crown);
            case.design.teeth.entry(tooth).or_default().margin = Some(
                [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]
                    .map(|(x, y)| DVec3::new(x, y, -20.0))
                    .to_vec(),
            );
        }
        case
    }

    /// 0.08 mm is the crown's margin ledge: without a margin line (no --case, or several margins
    /// and no --tooth) or without --inner it is a failure that --yes overrides; with both it blocks.
    #[test]
    fn export_without_a_margin_line_or_inner_surface_fails_overridably() {
        let dir =
            std::env::temp_dir().join(format!("dentcraft-cli-no-margin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("rim.stl");
        save_mesh(&input, &box_mesh(10.0, 10.0, 0.08)).unwrap();
        let inner = dir.join("inner.stl");
        save_mesh(&inner, &box_base(10.0, 10.0)).unwrap();
        let case = dir.join("case.dentcraft");
        case_with_far_margins(&[35, 36]).save(&case).unwrap();

        let export = |inner: Option<&Path>, case: Option<&Path>, tooth: Option<&str>| {
            let output = dir.join("rim_out.stl");
            let _ = std::fs::remove_file(&output);
            let result = run(Command::Export {
                input: input.clone(),
                output: output.clone(),
                weld: None,
                quality: QualityArgs {
                    material: Some("zirconia".into()),
                    inner: inner.map(Path::to_path_buf),
                    case: case.map(Path::to_path_buf),
                    tooth: tooth.map(String::from),
                    ..QualityArgs::default()
                },
                yes: true,
                json: false,
            });
            (result, output.exists())
        };
        for case in [None, Some(case.as_path())] {
            let (result, written) = export(Some(&inner), case, None);
            let text = result.unwrap();
            assert!(text.contains("[FAIL] Min thickness"), "{text}");
            assert!(text.contains("margin line is missing"), "{text}");
            assert!(!text.contains("inner surface is missing"), "{text}");
            assert!(written);
        }
        let (result, written) = export(None, Some(&case), Some("36"));
        let text = result.unwrap();
        assert!(text.contains("[FAIL] Min thickness"), "{text}");
        assert!(text.contains("inner surface is missing"), "{text}");
        assert!(text.contains("--inner"), "{text}");
        assert!(!text.contains("margin line is missing"), "{text}");
        assert!(written);

        let (result, written) = export(Some(&inner), Some(&case), Some("36"));
        let err = result.unwrap_err();
        assert!(err.contains("[BLOCK] Min thickness"), "{err}");
        assert!(!written);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_with_yes_is_refused_below_the_zirconia_floor() {
        let dir = std::env::temp_dir().join(format!("dentcraft-cli-floor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("floor.stl");
        let output = dir.join("floor_out.stl");
        save_mesh(&input, &box_mesh(10.0, 10.0, 0.39)).unwrap();
        let inner = dir.join("inner.stl");
        save_mesh(&inner, &box_base(10.0, 10.0)).unwrap();
        let case = dir.join("case.dentcraft");
        case_with_far_margins(&[36]).save(&case).unwrap();

        let err = run(Command::Export {
            input: input.clone(),
            output: output.clone(),
            weld: None,
            quality: QualityArgs {
                material: Some("zirconia".into()),
                inner: Some(inner),
                case: Some(case),
                ..QualityArgs::default()
            },
            yes: true,
            json: false,
        })
        .unwrap_err();
        assert!(err.contains("[BLOCK] Min thickness"), "{err}");
        assert!(err.contains("export refused"), "{err}");
        assert!(!output.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_subcommand_reports_watertight_connector_and_margin_fit() {
        let dir = std::env::temp_dir().join(format!("dentcraft-cli-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut open_box = box_mesh(2.0, 2.0, 2.0);
        open_box.triangles.truncate(10);
        let open_path = dir.join("open.stl");
        save_mesh(&open_path, &open_box).unwrap();

        let mut case = Case::new("qc");
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
        case.design
            .teeth
            .entry(Fdi::new(36).unwrap())
            .or_default()
            .margin = Some(vec![
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::new(2.0, 0.0, 0.0),
            DVec3::new(2.0, 2.0, 0.0),
            DVec3::new(0.0, 2.0, 0.0),
        ]);
        let case_path = dir.join("case.dentcraft");
        case.save(&case_path).unwrap();

        let text = run(Command::Check {
            meshes: vec![open_path.clone()],
            quality: QualityArgs {
                case: Some(case_path.clone()),
                tooth: Some("36".into()),
                connector_areas: vec![6.0],
                ..QualityArgs::default()
            },
            json: false,
        })
        .unwrap();
        assert!(text.contains("[FAIL] Watertight"), "{text}");
        assert!(text.contains("[FAIL] Connector area"), "{text}");
        assert!(text.contains("[PASS] Margin fit"), "{text}");

        let json_text = run(Command::Check {
            meshes: vec![open_path],
            quality: QualityArgs {
                case: Some(case_path),
                tooth: Some("36".into()),
                connector_areas: vec![12.0],
                ..QualityArgs::default()
            },
            json: true,
        })
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(parsed["status"], "fail");
        assert_eq!(parsed["checks"].as_array().unwrap().len(), 6);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
