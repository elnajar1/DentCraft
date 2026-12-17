//! The Finish & export step: every built crown, simplified within 2 µm with its margin locked,
//! written as a binary STL per tooth or bundled into a single/multi-case ZIP archive with open
//! JSON sidecars and optional `+Z` CAM orientation on a worker.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use dentcraft_anatomy::{CrownTemplate, ToothLibrary, crown};
use dentcraft_case::{AnatomyDesign, Arch, Case, Fdi, RestorationKind, ScanRole, Unit};
use dentcraft_design::{
    AdaptParams, Crown, CrownParams as BuildParams, DesignError, InnerSurface, MarginTracer,
    adapt_to_neighbours, auto_placement, average_normal, best_insertion_axis_with_margin,
    build_crown, inner_surface, jaw_frame, occlusal_direction, original_size_placement,
};
use dentcraft_io::{
    ExportCasePackage, ExportParameters, ExportUnitMesh, ExportZipOptions, ExportZipReport,
    load_mesh, rotate_mesh, rotation_to_plus_z, sanitize_name, write_export_zip,
};
use dentcraft_mesh::{Bvh, DecimateOptions, TriMesh, decimate};
use eframe::egui;
use glam::DVec3;

use crate::anatomy_step::{adjust, shape_params, template_x_hint};
use crate::axis_step::region_seed;
use crate::document;
use crate::inner_step;
use crate::orient_step;

/// Largest distance simplification may move the crown's surface, in millimetres.
pub const MAX_ERROR_MM: f64 = 0.002;

/// A case name made safe for a file name: letters and digits (any script), `-` and `_` stay;
/// runs of anything else become one `_`. An empty result becomes "case".
pub fn sanitize(name: &str) -> String {
    sanitize_name(name)
}

/// `<case name>_<FDI>_<kind>.stl`, e.g. "Smith_J_36_crown.stl".
pub fn file_name(case_name: &str, tooth: Fdi, kind: RestorationKind) -> String {
    format!(
        "{}.stl",
        dentcraft_io::unit_file_stem(case_name, tooth, kind)
    )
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
pub fn build_open_case_package(
    case: &Case,
    items: &[PlanItem],
    simplify: bool,
) -> Result<ExportCasePackage, String> {
    let mut units = Vec::new();
    for item in items {
        let Some(crown) = item.crown.as_ref() else {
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

/// Writes one or more ready cases (an optional open case plus saved `.dentcraft` files) into a
/// single ZIP archive with open JSON sidecars.
pub fn write_multi_case_zip(
    zip_path: &Path,
    open_case: Option<(&Case, &[PlanItem])>,
    extra_case_files: &[PathBuf],
    library: Option<&ToothLibrary>,
    simplify: bool,
    axis_z: bool,
    on_progress: impl Fn(String),
) -> Result<ExportZipReport, String> {
    let mut packages = Vec::new();
    if let Some((case, items)) = open_case {
        on_progress(format!("Preparing {}\u{2026}", case.name));
        let pkg = build_open_case_package(case, items, simplify)?;
        if !pkg.units.is_empty() {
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
        packages.push(build_saved_case_package(path, library, simplify, None)?);
    }
    on_progress("Writing ZIP\u{2026}".to_owned());
    write_export_zip(zip_path, &packages, ExportZipOptions { axis_z })
        .map_err(|e| format!("ZIP export failed: {e}"))
}

struct SavedScan {
    mesh: Arc<TriMesh>,
    bvh: Bvh,
    tracer: Option<MarginTracer>,
}

impl SavedScan {
    fn load(path: &Path) -> Result<Self, String> {
        let mesh = Arc::new(
            load_mesh(path).map_err(|e| format!("Cannot read scan {}: {e}", path.display()))?,
        );
        let bvh = Bvh::build(&mesh);
        Ok(Self {
            mesh,
            bvh,
            tracer: None,
        })
    }

    fn ensure_tracer(&mut self) -> Result<(), String> {
        if self.tracer.is_none() {
            let tracer = MarginTracer::new(Arc::clone(&self.mesh)).map_err(|e| e.to_string())?;
            self.tracer = Some(tracer);
        }
        Ok(())
    }
}

fn build_saved_case_package(
    case_path: &Path,
    library: Option<&ToothLibrary>,
    simplify: bool,
    grid_step_mm: Option<f64>,
) -> Result<ExportCasePackage, String> {
    let case = document::load(case_path)
        .map_err(|e| format!("Cannot load {}: {e}", case_path.display()))?;
    let mut scans: HashMap<ScanRole, SavedScan> = HashMap::new();
    for scan in &case.scans {
        if matches!(scan.role, ScanRole::Upper | ScanRole::Lower) && scan.file.exists() {
            scans.insert(scan.role, SavedScan::load(&scan.file)?);
        }
    }

    let mut ordered = case.units.clone();
    ordered.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));
    let all_teeth: Vec<Fdi> = case.units.iter().map(|u| u.tooth).collect();
    let jaw_forward = case
        .design
        .jaw_frame
        .map(|jf| DVec3::from_array(jf.forward));

    let mut units = Vec::new();
    for unit in &ordered {
        if !unit.kind.has_preparation() {
            continue;
        }
        let Some(td) = case.design.teeth.get(&unit.tooth) else {
            continue;
        };
        let Some(saved_margin) = td.margin.as_ref() else {
            continue;
        };
        let role = match unit.tooth.arch() {
            Arch::Upper => ScanRole::Upper,
            Arch::Lower => ScanRole::Lower,
        };
        if !scans.contains_key(&role) {
            return Err(format!(
                "Case '{}' tooth {}: missing {} scan",
                case.name,
                unit.tooth,
                role.label()
            ));
        }

        let initial_axis = td
            .insertion_axis
            .and_then(|a| a.try_normalize())
            .or_else(|| {
                case.design.jaw_frame.as_ref().and_then(|f| {
                    orient_step::occlusal_for(f, &all_teeth, Some(unit.tooth)).try_normalize()
                })
            })
            .or_else(|| {
                let scan = scans.get(&role)?;
                jaw_frame(&scan.mesh)
                    .ok()
                    .and_then(|f| f.occlusal.try_normalize())
                    .or_else(|| {
                        occlusal_direction(&scan.mesh)
                            .ok()
                            .and_then(|d| d.try_normalize())
                    })
            })
            .unwrap_or(DVec3::Z);

        let (curve, region, axis) = {
            let scan = scans.get_mut(&role).expect("checked above");
            scan.ensure_tracer()?;
            let tracer = scan.tracer.as_ref().expect("tracer initialized");
            let margin = tracer.follow(saved_margin).map_err(|e| e.to_string())?;
            let curve = margin
                .region_boundary(&scan.mesh)
                .unwrap_or_else(|_| saved_margin.clone());
            let seed = region_seed(&curve, initial_axis, &scan.bvh, &scan.mesh)
                .or_else(|| region_seed(&curve, -initial_axis, &scan.bvh, &scan.mesh))
                .ok_or_else(|| {
                    format!(
                        "Case '{}' tooth {}: cannot find preparation inside margin",
                        case.name, unit.tooth
                    )
                })?;
            let region = tracer.region(&margin, seed);
            if region.is_empty() {
                return Err(format!(
                    "Case '{}' tooth {}: cannot find preparation inside margin",
                    case.name, unit.tooth
                ));
            }
            let axis = if let Some(stored) = td.insertion_axis.and_then(|a| a.try_normalize()) {
                stored
            } else {
                let hint = average_normal(&scan.mesh, &region).unwrap_or(initial_axis);
                best_insertion_axis_with_margin(&scan.mesh, &region, &curve, Some(hint), 30.0)
                    .map_err(|e| e.to_string())?
                    .axis
            };
            (curve, region, axis)
        };

        let mut inner_params = inner_step::resolve(&case.material, &td.inner_surface);
        if let Some(step) = grid_step_mm {
            inner_params.grid_step = step;
        }
        let inner = {
            let scan = scans.get(&role).expect("checked above");
            inner_surface(&scan.mesh, &region, &curve, axis, &inner_params)
                .map_err(|e| format!("Case '{}' tooth {}: {e}", case.name, unit.tooth))?
        };

        let crown_params = BuildParams::new(
            case.material.min_occlusal_thickness,
            case.material.min_wall_thickness,
        );
        let mut built = build_saved_crown(
            unit.tooth,
            &inner,
            &td.anatomy,
            &crown_params,
            jaw_forward,
            library,
        )?;

        let ant_role = match unit.tooth.arch() {
            Arch::Upper => ScanRole::Lower,
            Arch::Lower => ScanRole::Upper,
        };
        if let Some(ant_scan) = scans.get(&ant_role) {
            let adapt_params = AdaptParams {
                proximal_contact: td.contacts.proximal_contact,
                occlusal_clearance: td.contacts.occlusal_clearance,
                ..AdaptParams::default()
            };
            let mut candidate = built.clone();
            if adapt_to_neighbours(
                &mut candidate,
                &inner,
                &crown_params,
                &adapt_params,
                None,
                None,
                Some(&ant_scan.mesh),
            )
            .is_ok()
            {
                built = candidate;
            }
        }

        let mesh = prepare_crown_mesh(&built, simplify)?;
        let parameters =
            ExportParameters::from_case(&case, unit.tooth, simplify, Some(MAX_ERROR_MM));
        units.push(ExportUnitMesh {
            tooth: unit.tooth,
            kind: unit.kind,
            mesh,
            insertion_axis: inner.axis,
            parameters,
            margin: Some(curve),
        });
    }

    if units.is_empty() {
        return Err(format!(
            "Case '{}' has no ready restorations with saved margins",
            case.name
        ));
    }

    let bridges = case.bridges();
    Ok(ExportCasePackage {
        case_name: case.name,
        material: case.material,
        bridges,
        units,
    })
}

struct SavedFitContext<'a> {
    tooth: Fdi,
    inner: &'a InnerSurface,
    anatomy: &'a AnatomyDesign,
    crown_params: &'a BuildParams,
    jaw_forward: Option<DVec3>,
}

fn fit_saved_template(
    ctx: &SavedFitContext<'_>,
    template: &CrownTemplate,
    preserve_dimensions: bool,
) -> Result<Crown, DesignError> {
    let hint = ctx
        .jaw_forward
        .and_then(|f| template_x_hint(ctx.tooth, ctx.inner.axis, f));
    let base = auto_placement(
        ctx.inner,
        &template.mesh,
        &template.cervical,
        ctx.inner.axis,
        hint,
    );
    let placement = if preserve_dimensions {
        original_size_placement(
            ctx.inner,
            &template.mesh,
            &template.cervical,
            ctx.inner.axis,
            hint,
            ctx.crown_params.min_occlusal,
        )
    } else {
        base
    };
    let relief = if preserve_dimensions {
        base.origin - placement.origin
    } else {
        DVec3::ZERO
    };
    let placement = adjust(placement, ctx.tooth, ctx.anatomy);
    let mut built = build_crown(
        ctx.inner,
        &template.mesh,
        &template.cervical,
        placement,
        ctx.crown_params,
    );
    if preserve_dimensions && relief.dot(ctx.inner.axis) > 0.0 {
        for fraction in [0.25, 0.5, 0.75, 1.0] {
            if !matches!(
                built,
                Err(DesignError::CrownIntersection | DesignError::CrownThickness { .. })
            ) {
                break;
            }
            let mut candidate = placement;
            candidate.origin += relief * fraction;
            built = build_crown(
                ctx.inner,
                &template.mesh,
                &template.cervical,
                candidate,
                ctx.crown_params,
            );
        }
    }
    built
}

fn build_saved_crown(
    tooth: Fdi,
    inner: &InnerSurface,
    anatomy: &AnatomyDesign,
    crown_params: &BuildParams,
    jaw_forward: Option<DVec3>,
    library: Option<&ToothLibrary>,
) -> Result<Crown, String> {
    let ctx = SavedFitContext {
        tooth,
        inner,
        anatomy,
        crown_params,
        jaw_forward,
    };
    let shape = shape_params(anatomy);
    if let Some(lib) = library
        && lib.serves(tooth)
        && let Some(template) = lib
            .crown(tooth, &shape)
            .map_err(|e| format!("Tooth library failed on {tooth}: {e}"))?
        && let Ok(built) = fit_saved_template(&ctx, &template, true)
    {
        return Ok(built);
    }
    let parametric = crown(tooth, &shape);
    fit_saved_template(&ctx, &parametric, false)
        .map_err(|e| format!("Crown build failed on {tooth}: {e}"))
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
    Done(Fdi, Result<Written, String>),
    ZipDone(Result<ExportZipReport, String>),
    /// The worker stopped early; these teeth get the error unless they already have a result.
    Crashed(Vec<Fdi>, String),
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

/// One row of the step card.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportRow {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    /// Triangles and minimum thickness (mm) of the built crown.
    pub crown: Option<(usize, f64)>,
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
    pub axis_z: bool,
    pub busy: Option<String>,
    pub summary: Option<String>,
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
    results: BTreeMap<Fdi, Result<Written, String>>,
    zip_result: Option<Result<ExportZipReport, String>>,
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

    /// Writes every ready crown of `items` into `dir` on a worker.
    pub fn start(&mut self, dir: PathBuf, case: &Case, items: &[PlanItem]) {
        if self.busy() {
            return;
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
                let _ = tx.send(Message::Done(tooth, outcome));
            }
        };
        crate::crash::spawn_worker("export", work, move |result| {
            if let Err(e) = result {
                let _ = done.send(Message::Crashed(teeth, e));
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
            let _ = tx.send(Message::ZipDone(result));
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
    /// crowns) into one ZIP archive on a worker thread.
    pub fn start_multi_zip(
        &mut self,
        zip_path: PathBuf,
        open_case: Option<(Case, Vec<PlanItem>)>,
        extra_case_files: Vec<PathBuf>,
        library: Option<Arc<ToothLibrary>>,
    ) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.results.clear();
        self.zip_result = None;
        self.zip_error = None;
        self.summary = None;
        self.progress = Some("Preparing cases\u{2026}".to_owned());
        self.dir = Some(zip_path.parent().map(Path::to_path_buf).unwrap_or_default());
        self.zip_target = Some(zip_path.clone());
        let simplify = self.simplify;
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
            let result = write_multi_case_zip(
                &zip_path,
                open_ref,
                &extra_case_files,
                library.as_deref(),
                simplify,
                axis_z,
                |msg| {
                    let _ = tx.send(Message::Progress(msg));
                    poke();
                },
            );
            let _ = tx.send(Message::ZipDone(result));
        };
        crate::crash::spawn_worker("export-multi-zip", work, move |result| {
            if let Err(e) = result {
                let _ = done.send(Message::Crashed(teeth, e));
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
                Message::Done(tooth, result) => {
                    self.results.insert(tooth, result);
                }
                Message::ZipDone(result) => {
                    self.zip_result = Some(result);
                }
                Message::Crashed(teeth, e) => {
                    if self.zip_target.is_some() {
                        self.zip_result = Some(Err(e.clone()));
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
                    Some(Ok(report)) => {
                        for entry in &report.entries {
                            for &tooth in &entry.teeth {
                                self.results.insert(
                                    tooth,
                                    Ok(Written {
                                        path: zip.clone(),
                                        bytes: entry.stl_bytes as u64,
                                        triangles: entry.triangles,
                                    }),
                                );
                            }
                        }
                        self.summary = Some(Summary {
                            dir,
                            files: report.entries.len(),
                            bytes: report.zip_bytes as u64,
                            failed: 0,
                            zip: Some(zip),
                        });
                    }
                    Some(Err(e)) => {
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
                    bytes: written.map(|w| w.bytes).sum(),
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

    /// The card for `items`; `anatomy_step(tooth)` is the Anatomy step's index for the tooth.
    pub fn card(
        &self,
        items: &[PlanItem],
        anatomy_step: impl Fn(Fdi) -> Option<usize>,
    ) -> ExportCard {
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
                    result: self.results.get(&i.tooth).map(|r| {
                        r.as_ref()
                            .map(|w| (w.triangles, w.bytes))
                            .map_err(Clone::clone)
                    }),
                    anatomy_step: anatomy_step(i.tooth),
                })
                .collect(),
            simplify: self.simplify,
            axis_z: self.axis_z,
            busy: self.progress.clone(),
            summary: self.summary.as_ref().map(Summary::line),
            error: self.zip_error.clone(),
            folder: self.summary.as_ref().map(|s| s.dir.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_design::synthetic::crown_template;
    use dentcraft_design::{
        CrownParams, InnerSurfaceParams, StumpParams, auto_placement, build_crown, inner_surface,
        prepared_stump,
    };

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
