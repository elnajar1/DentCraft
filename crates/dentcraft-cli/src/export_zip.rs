//! Headless multi-case ZIP export: loads one or more ready `.dentcraft` cases, rebuilds their
//! restorations from their saved design decisions and scans, and packages per-unit/bridge STLs
//! with open JSON sidecars into one ZIP archive.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dentcraft_anatomy::{CrownParams as ShapeParams, CrownTemplate, ToothLibrary, crown};
use dentcraft_case::{
    AnatomyDesign, Arch, Case, Fdi, InnerSurfaceOverrides, JawFrame, Material, ScanRole, ToothType,
};
use dentcraft_design::{
    AdaptParams, Crown, CrownParams as BuildParams, CrownPlacement, DesignError, InnerSurface,
    InnerSurfaceParams, MarginTracer, adapt_to_neighbours, auto_placement, average_normal,
    best_insertion_axis_with_margin, build_crown, inner_surface, jaw_frame, occlusal_direction,
    original_size_placement,
};
use dentcraft_io::{
    ExportCasePackage, ExportParameters, ExportUnitMesh, ExportZipOptions, ExportZipReport,
    load_mesh, write_export_zip,
};
use dentcraft_mesh::{Bvh, DecimateOptions, TriMesh, decimate};
use glam::DVec3;

/// Maximum surface deviation allowed when simplifying exported crowns (mm).
pub const MAX_SIMPLIFY_ERROR_MM: f64 = 0.002;

/// Options for headless multi-case ZIP export.
#[derive(Clone, Debug)]
pub struct CliExportZipOptions {
    pub axis_z: bool,
    pub simplify: bool,
    pub tooth_library: Option<PathBuf>,
    pub grid_step_mm: Option<f64>,
}

impl Default for CliExportZipOptions {
    fn default() -> Self {
        Self {
            axis_z: false,
            simplify: true,
            tooth_library: None,
            grid_step_mm: None,
        }
    }
}

struct LoadedScan {
    mesh: Arc<TriMesh>,
    bvh: Bvh,
    tracer: Option<MarginTracer>,
}

impl LoadedScan {
    fn load(path: &Path) -> Result<Self, String> {
        let mesh = Arc::new(
            load_mesh(path)
                .map_err(|e| format!("failed to load scan '{}': {e}", path.display()))?,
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

/// Loads every `.dentcraft` file in `case_paths`, builds its ready restorations, and writes them
/// into a single ZIP archive at `out_path`.
pub fn export_cases_zip(
    case_paths: &[PathBuf],
    out_path: &Path,
    options: &CliExportZipOptions,
) -> Result<ExportZipReport, String> {
    if case_paths.is_empty() {
        return Err("at least one .dentcraft case file is required".into());
    }
    if let Some(step) = options.grid_step_mm
        && (!step.is_finite() || step <= 0.0 || step > 0.1)
    {
        return Err("--grid-step must be a finite number in (0, 0.1] mm".into());
    }

    let library_dir = options.tooth_library.clone().or_else(|| {
        std::env::var_os("DENTCRAFT_TOOTH_LIBRARY")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });
    let library = match library_dir {
        Some(ref dir) => Some(
            ToothLibrary::load(dir)
                .map_err(|e| format!("failed to load tooth library '{}': {e}", dir.display()))?,
        ),
        None => None,
    };

    let mut packages = Vec::with_capacity(case_paths.len());
    for case_path in case_paths {
        let package = build_case_package(case_path, library.as_ref(), options)?;
        packages.push(package);
    }

    write_export_zip(
        out_path,
        &packages,
        ExportZipOptions {
            axis_z: options.axis_z,
        },
    )
    .map_err(|e| e.to_string())
}

fn build_case_package(
    case_path: &Path,
    library: Option<&ToothLibrary>,
    options: &CliExportZipOptions,
) -> Result<ExportCasePackage, String> {
    let case = Case::load(case_path)
        .map_err(|e| format!("failed to load case '{}': {e}", case_path.display()))?;
    let base_dir = std::path::absolute(case_path)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .or_else(|| case_path.parent().map(Path::to_path_buf))
        .unwrap_or_default();

    let mut scans: HashMap<ScanRole, LoadedScan> = HashMap::new();
    for scan in &case.scans {
        if !matches!(scan.role, ScanRole::Upper | ScanRole::Lower) {
            continue;
        }
        let resolved = if scan.file.is_absolute() {
            scan.file.clone()
        } else {
            base_dir.join(&scan.file)
        };
        if resolved.exists() {
            scans.insert(scan.role, LoadedScan::load(&resolved)?);
        }
    }

    let mut ordered_units = case.units.clone();
    ordered_units.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));

    let mut ready_units = Vec::new();
    let jaw_forward = case
        .design
        .jaw_frame
        .map(|jf| DVec3::from_array(jf.forward));

    for unit in &ordered_units {
        if !unit.kind.has_preparation() {
            continue;
        }
        let Some(td) = case.design.teeth.get(&unit.tooth) else {
            continue;
        };
        let Some(saved_margin) = td.margin.as_ref() else {
            continue;
        };

        let role = arch_role(unit.tooth);
        if !scans.contains_key(&role) {
            let expected = case
                .scan(role)
                .map(|s| s.file.display().to_string())
                .unwrap_or_else(|| format!("missing {} scan", role.label()));
            return Err(format!(
                "case '{}' tooth {}: scan not found ({expected})",
                case.name, unit.tooth
            ));
        }

        let initial_axis = td
            .insertion_axis
            .and_then(|a| a.try_normalize())
            .unwrap_or_else(|| estimate_occlusal_axis(&case, &scans, role, unit.tooth));

        let (curve, region, axis) = {
            let scan = scans.get_mut(&role).expect("checked above");
            scan.ensure_tracer()?;
            let tracer = scan.tracer.as_ref().expect("tracer just initialized");
            let margin = tracer.follow(saved_margin).map_err(|e| {
                format!(
                    "case '{}' tooth {}: margin follow failed: {e}",
                    case.name, unit.tooth
                )
            })?;
            let curve = margin
                .region_boundary(&scan.mesh)
                .unwrap_or_else(|_| margin.points.clone());
            let seed = region_seed(&curve, initial_axis, &scan.bvh, &scan.mesh)
                .or_else(|| region_seed(&curve, -initial_axis, &scan.bvh, &scan.mesh))
                .ok_or_else(|| {
                    format!(
                        "case '{}' tooth {}: could not find preparation inside margin",
                        case.name, unit.tooth
                    )
                })?;
            let region = tracer.region(&margin, seed);
            if region.is_empty() {
                return Err(format!(
                    "case '{}' tooth {}: empty preparation region inside margin",
                    case.name, unit.tooth
                ));
            }
            let axis = if let Some(stored) = td.insertion_axis.and_then(|a| a.try_normalize()) {
                stored
            } else {
                let hint = average_normal(&scan.mesh, &region).unwrap_or(initial_axis);
                best_insertion_axis_with_margin(&scan.mesh, &region, &curve, Some(hint), 30.0)
                    .map_err(|e| {
                        format!(
                            "case '{}' tooth {}: insertion axis failed: {e}",
                            case.name, unit.tooth
                        )
                    })?
                    .axis
            };
            (curve, region, axis)
        };

        let mut inner_params = resolve_inner_params(&case.material, &td.inner_surface);
        if let Some(step) = options.grid_step_mm {
            inner_params.grid_step = step;
        }
        let inner = {
            let scan = scans.get(&role).expect("checked above");
            inner_surface(&scan.mesh, &region, &curve, axis, &inner_params).map_err(|e| {
                format!(
                    "case '{}' tooth {}: inner surface failed: {e}",
                    case.name, unit.tooth
                )
            })?
        };

        let crown_params = BuildParams::new(
            case.material.min_occlusal_thickness,
            case.material.min_wall_thickness,
        );
        let mut built = build_tooth_crown(
            unit.tooth,
            &inner,
            &td.anatomy,
            &crown_params,
            jaw_forward,
            library,
        )
        .map_err(|e| format!("case '{}' tooth {}: {e}", case.name, unit.tooth))?;

        let ant_role = antagonist_role(unit.tooth);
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

        let final_mesh = if options.simplify {
            let mut locked = vec![false; built.mesh.positions.len()];
            for &v in &built.margin_vertices {
                if let Some(slot) = locked.get_mut(v as usize) {
                    *slot = true;
                }
            }
            let decimate_opts = DecimateOptions {
                max_error: MAX_SIMPLIFY_ERROR_MM,
                target_triangles: None,
                locked: Some(locked),
                keep_boundary: true,
            };
            decimate(&built.mesh, &decimate_opts)
                .map_err(|e| {
                    format!(
                        "case '{}' tooth {}: simplify failed: {e:?}",
                        case.name, unit.tooth
                    )
                })?
                .0
        } else {
            built.mesh
        };

        let parameters = ExportParameters::from_case(
            &case,
            unit.tooth,
            options.simplify,
            Some(MAX_SIMPLIFY_ERROR_MM),
        );
        ready_units.push(ExportUnitMesh {
            tooth: unit.tooth,
            kind: unit.kind,
            mesh: final_mesh,
            insertion_axis: inner.axis,
            parameters,
            margin: Some(curve),
        });
    }

    if ready_units.is_empty() {
        return Err(format!(
            "case '{}' ({}) has no ready restorations with saved margins",
            case.name,
            case_path.display()
        ));
    }

    let bridges = case.bridges();
    Ok(ExportCasePackage {
        case_name: case.name,
        material: case.material,
        bridges,
        units: ready_units,
    })
}

fn arch_role(tooth: Fdi) -> ScanRole {
    match tooth.arch() {
        Arch::Upper => ScanRole::Upper,
        Arch::Lower => ScanRole::Lower,
    }
}

fn antagonist_role(tooth: Fdi) -> ScanRole {
    match tooth.arch() {
        Arch::Upper => ScanRole::Lower,
        Arch::Lower => ScanRole::Upper,
    }
}

fn occlusal_for(frame: &JawFrame, teeth: &[Fdi], tooth: Fdi) -> DVec3 {
    let occlusal = DVec3::from_array(frame.occlusal);
    let frame_upper = frame
        .upper
        .unwrap_or_else(|| teeth.first().is_some_and(|t| t.arch() == Arch::Upper));
    if (tooth.arch() == Arch::Upper) == frame_upper {
        occlusal
    } else {
        -occlusal
    }
}

fn estimate_occlusal_axis(
    case: &Case,
    scans: &HashMap<ScanRole, LoadedScan>,
    role: ScanRole,
    tooth: Fdi,
) -> DVec3 {
    if let Some(jf) = case.design.jaw_frame {
        let teeth: Vec<Fdi> = case.units.iter().map(|u| u.tooth).collect();
        if let Some(occ) = occlusal_for(&jf, &teeth, tooth).try_normalize() {
            return occ;
        }
    }
    if let Some(scan) = scans.get(&role) {
        if let Ok(frame) = jaw_frame(&scan.mesh)
            && let Some(occ) = frame.occlusal.try_normalize()
        {
            return occ;
        }
        if let Ok(occ) = occlusal_direction(&scan.mesh)
            && let Some(occ) = occ.try_normalize()
        {
            return occ;
        }
    }
    DVec3::Z
}

fn region_seed(margin: &[DVec3], axis: DVec3, bvh: &Bvh, mesh: &TriMesh) -> Option<DVec3> {
    if margin.is_empty() {
        return None;
    }
    let centroid = margin.iter().copied().sum::<DVec3>() / margin.len() as f64;
    let axis = axis.try_normalize()?;
    bvh.raycast(mesh, centroid + axis * 50.0, -axis)
        .map(|h| h.point)
}

fn resolve_inner_params(
    material: &Material,
    overrides: &InnerSurfaceOverrides,
) -> InnerSurfaceParams {
    let base = InnerSurfaceParams::default();
    InnerSurfaceParams {
        cement_gap: overrides.cement_gap.unwrap_or(material.cement_gap),
        seal_gap: overrides.seal_gap.unwrap_or(base.seal_gap),
        margin_seal_width: overrides.seal_width.unwrap_or(material.margin_seal_width),
        transition_width: overrides.transition_width.unwrap_or(base.transition_width),
        ..base
    }
}

fn template_sign(tooth: Fdi) -> f64 {
    if tooth.quadrant().is_multiple_of(2) {
        -1.0
    } else {
        1.0
    }
}

fn template_x_hint(tooth: Fdi, axis: DVec3, forward: DVec3) -> Option<DVec3> {
    let forward = forward.try_normalize()?;
    let up = if tooth.arch() == Arch::Upper {
        -axis
    } else {
        axis
    };
    let right = forward.cross(up).try_normalize()?;
    let right_side = matches!(tooth.quadrant(), 1 | 4 | 5 | 8);
    let midline = if right_side { -right } else { right };
    let mesial = match tooth.tooth_type() {
        ToothType::Incisor => midline,
        ToothType::Canine => midline + forward,
        ToothType::Premolar | ToothType::Molar => forward,
    };
    (mesial * template_sign(tooth)).try_normalize()
}

fn rotate_around(v: DVec3, axis: DVec3, angle: f64) -> DVec3 {
    let (s, c) = angle.sin_cos();
    v * c + axis.cross(v) * s + axis * axis.dot(v) * (1.0 - c)
}

fn adjust_placement(p: CrownPlacement, tooth: Fdi, a: &AnatomyDesign) -> CrownPlacement {
    let z = p.occlusal.normalize_or_zero();
    let mesial = rotate_around(p.mesial, z, a.rotation_deg.to_radians());
    let x = (mesial - z * mesial.dot(z)).normalize_or_zero();
    let [m, f, o] = a.offset;
    let origin = p.origin + x * (m * template_sign(tooth)) + z.cross(x) * f + z * o;
    CrownPlacement {
        origin,
        mesial,
        ..p
    }
}

struct FitContext<'a> {
    tooth: Fdi,
    inner: &'a InnerSurface,
    anatomy: &'a AnatomyDesign,
    crown_params: &'a BuildParams,
    jaw_forward: Option<DVec3>,
}

fn fit_template(
    ctx: &FitContext<'_>,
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
    let placement = adjust_placement(placement, ctx.tooth, ctx.anatomy);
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

fn build_tooth_crown(
    tooth: Fdi,
    inner: &InnerSurface,
    anatomy: &AnatomyDesign,
    crown_params: &BuildParams,
    jaw_forward: Option<DVec3>,
    library: Option<&ToothLibrary>,
) -> Result<Crown, String> {
    let ctx = FitContext {
        tooth,
        inner,
        anatomy,
        crown_params,
        jaw_forward,
    };
    let shape = ShapeParams {
        mesiodistal: anatomy.mesiodistal,
        buccolingual: anatomy.buccolingual,
        height: anatomy.height,
        wear: anatomy.wear,
        cusp_height: anatomy.cusp_height,
    };
    if let Some(lib) = library
        && lib.serves(tooth)
        && let Some(template) = lib
            .crown(tooth, &shape)
            .map_err(|e| format!("library tooth {tooth} failed: {e}"))?
        && let Ok(built) = fit_template(&ctx, &template, true)
    {
        return Ok(built);
    }
    let parametric = crown(tooth, &shape);
    fit_template(&ctx, &parametric, false).map_err(|e| format!("crown build failed: {e}"))
}
