//! Rebuilds a saved `.dentcraft` case from its stored design decisions and scans into an
//! [`ExportCasePackage`], matching the desktop app's inner-surface, anatomy and contact-adaptation
//! pipeline (including mesial/distal neighbour cropping and antagonist cropping).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use dentcraft_anatomy::{CrownParams as ShapeParams, CrownTemplate, ToothLibrary, crown};
use dentcraft_case::{
    AnatomyDesign, Arch, Case, Fdi, InnerSurfaceOverrides, Material, ScanRole, ToothType, Unit,
};
use dentcraft_io::{
    ExportCasePackage, ExportParameters, ExportSkippedUnit, ExportUnitMesh, load_mesh,
};
use dentcraft_mesh::{Bvh, DecimateOptions, TriMesh, decimate};
use glam::DVec3;

use crate::{
    AdaptParams, Crown, CrownParams as BuildParams, CrownPlacement, DesignError, InnerSurface,
    InnerSurfaceParams, MarginTracer, adapt_to_neighbours, antagonist_near, auto_placement,
    build_crown, crop_neighbours, inner_surface, original_size_placement,
};

/// Maximum surface deviation allowed when simplifying exported crowns (mm).
pub const MAX_SIMPLIFY_ERROR_MM: f64 = 0.002;

/// Options controlling how a saved `.dentcraft` case is rebuilt for export.
#[derive(Clone, Copy, Debug)]
pub struct SavedCaseBuildOptions {
    /// Decimate each built crown within [`MAX_SIMPLIFY_ERROR_MM`] with margin vertices locked.
    pub simplify: bool,
    /// Optional inner-surface grid spacing override in mm (default: `InnerSurfaceParams::default().grid_step`).
    pub grid_step_mm: Option<f64>,
}

impl Default for SavedCaseBuildOptions {
    fn default() -> Self {
        Self {
            simplify: true,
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

/// Loads `case_path` and rebuilds every ready restoration using the same inner-surface, crown
/// fitting, neighbour-cropping and contact-adaptation steps as the desktop application.
///
/// A unit that cannot be built (a pontic, no saved margin or insertion axis, a missing scan, a
/// failed build step) is recorded with its reason in [`ExportCasePackage::skipped`] and the rest of
/// the case is still built, so the package can have no units. Only an unreadable case file fails.
pub fn build_saved_case_package(
    case_path: &Path,
    library: Option<&ToothLibrary>,
    options: &SavedCaseBuildOptions,
) -> Result<ExportCasePackage, String> {
    let case = Case::load(case_path)
        .map_err(|e| format!("failed to load case '{}': {e}", case_path.display()))?;
    let base_dir = std::path::absolute(case_path)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .or_else(|| case_path.parent().map(Path::to_path_buf))
        .unwrap_or_default();

    Ok(build_case_package(case, &base_dir, library, options))
}

/// Every loaded jaw scan, or why it could not be loaded.
type Scans = HashMap<ScanRole, Result<LoadedScan, String>>;

fn build_case_package(
    case: Case,
    base_dir: &Path,
    library: Option<&ToothLibrary>,
    options: &SavedCaseBuildOptions,
) -> ExportCasePackage {
    let mut scans = Scans::new();
    for scan in &case.scans {
        if !matches!(scan.role, ScanRole::Upper | ScanRole::Lower) || scans.contains_key(&scan.role)
        {
            continue;
        }
        // `join` keeps an absolute scan path as it is.
        scans.insert(scan.role, LoadedScan::load(&base_dir.join(&scan.file)));
    }

    let mut ordered_units = case.units.clone();
    ordered_units.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));

    let mut units = Vec::new();
    let mut skipped = Vec::new();
    for unit in &ordered_units {
        match build_unit(&case, unit, &mut scans, library, options) {
            Ok(built) => units.push(built),
            Err(reason) => skipped.push(ExportSkippedUnit {
                case_name: case.name.clone(),
                tooth: unit.tooth,
                kind: unit.kind,
                reason,
            }),
        }
    }

    let bridges = case.bridges();
    ExportCasePackage {
        case_name: case.name,
        material: case.material,
        bridges,
        units,
        skipped,
    }
}

/// Rebuilds one unit from its saved design; the error is the reason it is skipped.
fn build_unit(
    case: &Case,
    unit: &Unit,
    scans: &mut Scans,
    library: Option<&ToothLibrary>,
    options: &SavedCaseBuildOptions,
) -> Result<ExportUnitMesh, String> {
    if !unit.kind.has_preparation() {
        return Err("pontic geometry is not yet supported".to_owned());
    }
    let td = case
        .design
        .teeth
        .get(&unit.tooth)
        .ok_or_else(|| "no crown design".to_owned())?;
    let saved_margin = td
        .margin
        .as_deref()
        .ok_or_else(|| "no saved margin".to_owned())?;
    // The app treats a unit without an axis as not built; never pick one here.
    let axis = td
        .insertion_axis
        .and_then(|a| a.try_normalize())
        .ok_or_else(|| "no insertion axis".to_owned())?;

    let role = arch_role(unit.tooth);
    let region = {
        let scan = scans
            .get_mut(&role)
            .ok_or_else(|| format!("the case has no {} scan", role.label().to_lowercase()))?
            .as_mut()
            .map_err(|e| e.clone())?;
        scan.ensure_tracer()?;
        let tracer = scan.tracer.as_ref().expect("tracer just initialized");
        let margin = tracer
            .follow(saved_margin)
            .map_err(|e| format!("margin follow failed: {e}"))?;
        let seed = region_seed(saved_margin, axis, &scan.bvh, &scan.mesh)
            .or_else(|| region_seed(saved_margin, -axis, &scan.bvh, &scan.mesh))
            .ok_or_else(|| "could not find preparation inside margin".to_owned())?;
        let region = tracer.region(&margin, seed);
        if region.is_empty() {
            return Err("empty preparation region inside margin".to_owned());
        }
        region
    };
    let jaw_scan = scans[&role].as_ref().expect("checked above");

    let mut inner_params = resolve_inner_params(&case.material, &td.inner_surface);
    if let Some(step) = options.grid_step_mm {
        inner_params.grid_step = step;
    }
    let inner = inner_surface(&jaw_scan.mesh, &region, saved_margin, axis, &inner_params)
        .map_err(|e| format!("inner surface failed: {e}"))?;

    let crown_params = BuildParams::new(
        case.material.min_occlusal_thickness,
        case.material.min_wall_thickness,
    );
    let jaw_forward = case
        .design
        .jaw_frame
        .map(|jf| DVec3::from_array(jf.forward));
    let (mut built, mesial_dir) = build_tooth_crown(
        unit.tooth,
        &inner,
        &td.anatomy,
        &crown_params,
        jaw_forward,
        library,
    )?;

    let [mesial_mesh, distal_mesh] = crop_neighbours(
        &jaw_scan.mesh,
        &region,
        saved_margin,
        inner.axis,
        mesial_dir,
        &built.mesh,
    );
    let mut contacts_not_applied = None;
    let antagonist_mesh = match scans.get(&antagonist_role(unit.tooth)) {
        Some(Ok(scan)) => built
            .mesh
            .bounds()
            .and_then(|bounds| antagonist_near(&scan.mesh, &bounds)),
        Some(Err(_)) => {
            // This goes into the JSON for the milling centre, so without the scan's local path.
            contacts_not_applied =
                Some("no occlusal adaptation: the opposing scan could not be loaded".to_owned());
            None
        }
        None => None,
    };

    if mesial_mesh.is_some() || distal_mesh.is_some() || antagonist_mesh.is_some() {
        let adapt_params = AdaptParams {
            proximal_contact: td.contacts.proximal_contact,
            occlusal_clearance: td.contacts.occlusal_clearance,
            ..AdaptParams::default()
        };
        // On an error the crown is left as it was built.
        if let Err(e) = adapt_to_neighbours(
            &mut built,
            &inner,
            &crown_params,
            &adapt_params,
            mesial_mesh.as_ref(),
            distal_mesh.as_ref(),
            antagonist_mesh.as_ref(),
        ) {
            contacts_not_applied = Some(format!("contact adaptation failed: {e}"));
        }
    }

    let mesh = if options.simplify {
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
            .map_err(|e| format!("simplify failed: {e:?}"))?
            .0
    } else {
        built.mesh
    };

    let mut parameters = ExportParameters::from_case(
        case,
        unit.tooth,
        options.simplify,
        Some(MAX_SIMPLIFY_ERROR_MM),
    );
    parameters.contacts_not_applied = contacts_not_applied;
    Ok(ExportUnitMesh {
        tooth: unit.tooth,
        kind: unit.kind,
        mesh,
        insertion_axis: inner.axis,
        parameters,
        margin: Some(saved_margin.to_vec()),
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
) -> Result<(Crown, DVec3), DesignError> {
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
    let z = placement.occlusal.normalize_or_zero();
    let mesial = ((placement.mesial - z * placement.mesial.dot(z)) * template_sign(ctx.tooth))
        .normalize_or_zero();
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
    Ok((built?, mesial))
}

fn build_tooth_crown(
    tooth: Fdi,
    inner: &InnerSurface,
    anatomy: &AnatomyDesign,
    crown_params: &BuildParams,
    jaw_forward: Option<DVec3>,
    library: Option<&ToothLibrary>,
) -> Result<(Crown, DVec3), String> {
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
        && let Ok(fitted) = fit_template(&ctx, &template, true)
    {
        return Ok(fitted);
    }
    let parametric = crown(tooth, &shape);
    fit_template(&ctx, &parametric, false).map_err(|e| format!("crown build failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::{PreparedStump, StumpParams, prepared_stump, rounded_box};
    use dentcraft_case::{RestorationKind, Scan};
    use dentcraft_io::{ExportZipOptions, build_export_zip, save_mesh};

    const OPTIONS: SavedCaseBuildOptions = SavedCaseBuildOptions {
        simplify: false,
        grid_step_mm: Some(0.1),
    };

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-case-export-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn stump() -> PreparedStump {
        prepared_stump(&StumpParams {
            segments: 96,
            wall_steps: 8,
            ..Default::default()
        })
        .unwrap()
    }

    /// A case with crowns on `teeth`, all with the margin and axis of `die`, which is saved as
    /// the lower jaw scan.
    fn case_on(die: &PreparedStump, teeth: &[Fdi], dir: &Path) -> Case {
        save_mesh(&dir.join("lower.stl"), &die.mesh).unwrap();
        let mut case = Case::new("Saved Case");
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: "lower.stl".into(),
        });
        for &tooth in teeth {
            case.set_unit(tooth, RestorationKind::Crown);
            let td = case.design.teeth.entry(tooth).or_default();
            td.margin = Some(die.margin.clone());
            td.insertion_axis = Some(die.axis);
        }
        case
    }

    fn built_teeth(package: &ExportCasePackage) -> Vec<Fdi> {
        package.units.iter().map(|u| u.tooth).collect()
    }

    #[test]
    fn a_unit_without_an_insertion_axis_is_skipped() {
        let dir = temp_dir("no-axis");
        let mut case = case_on(&stump(), &[t(36)], &dir);
        case.design.teeth.get_mut(&t(36)).unwrap().insertion_axis = None;
        let path = dir.join("case.dentcraft");
        case.save(&path).unwrap();

        let package = build_saved_case_package(&path, None, &OPTIONS).unwrap();
        assert!(package.units.is_empty());
        assert_eq!(package.skipped.len(), 1);
        assert_eq!(package.skipped[0].tooth, t(36));
        assert_eq!(package.skipped[0].reason, "no insertion axis");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_contact_adaptation_warns_and_marks_the_contacts_not_applied() {
        let dir = temp_dir("contacts");
        let die = stump();
        // A tooth-like block over the preparation, so there is an antagonist to adapt to.
        let mut opposing = rounded_box(DVec3::splat(3.0), 0.5, 8).unwrap();
        let top = die.mesh.bounds().unwrap().max.z;
        for p in &mut opposing.positions {
            p.z += top + 5.0;
        }
        save_mesh(&dir.join("upper.stl"), &opposing).unwrap();
        let mut case = case_on(&die, &[t(36)], &dir);
        case.scans.push(Scan {
            role: ScanRole::Upper,
            file: "upper.stl".into(),
        });

        // `adapt_to_neighbours` rejects a contact target that is not finite.
        let td = case.design.teeth.get_mut(&t(36)).unwrap();
        td.contacts.proximal_contact = f64::NAN;
        let package = build_case_package(case.clone(), &dir, None, &OPTIONS);
        let reason = package.units[0].parameters.contacts_not_applied.as_deref();
        assert!(
            reason.is_some_and(|r| r.starts_with("contact adaptation failed")),
            "{reason:?}"
        );
        let (_, report) = build_export_zip(&[package], ExportZipOptions::default()).unwrap();
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("36 crown") && w.contains("contact adaptation failed")),
            "{:?}",
            report.warnings
        );

        // An opposing scan that cannot be read is not silent either.
        case.design.teeth.get_mut(&t(36)).unwrap().contacts = Default::default();
        std::fs::remove_file(dir.join("upper.stl")).unwrap();
        let package = build_case_package(case, &dir, None, &OPTIONS);
        let reason = package.units[0].parameters.contacts_not_applied.as_deref();
        assert!(
            reason.is_some_and(|r| r.starts_with("no occlusal adaptation")),
            "{reason:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_unit_that_cannot_be_built_does_not_stop_the_others() {
        let dir = temp_dir("bad-units");
        let die = stump();
        // 16 has no upper scan; 36 has a margin that cannot be followed (three copies of one
        // point: it passes the repair on load, which clears margins of fewer than 3 points, and
        // fails when it is followed on the scan); 46 is fine.
        let mut case = case_on(&die, &[t(16), t(36), t(46)], &dir);
        case.design.teeth.get_mut(&t(36)).unwrap().margin = Some(vec![die.margin[0]; 3]);
        let path = dir.join("case.dentcraft");
        case.save(&path).unwrap();
        let package = build_saved_case_package(&path, None, &OPTIONS).unwrap();
        assert_eq!(built_teeth(&package), [t(46)]);
        assert_eq!(package.units[0].parameters.contacts_not_applied, None);
        let reasons: Vec<_> = package
            .skipped
            .iter()
            .map(|s| (s.tooth, s.reason.as_str()))
            .collect();
        assert_eq!(reasons.len(), 2, "{reasons:?}");
        assert_eq!(reasons[0], (t(16), "the case has no upper jaw scan"));
        assert_eq!(reasons[1].0, t(36));
        assert!(
            reasons[1].1.starts_with("margin follow failed"),
            "{reasons:?}"
        );

        // A case whose scan file is gone builds nothing, and the other case is still zipped.
        let lost_dir = temp_dir("bad-units-lost");
        let mut lost = case_on(&die, &[t(36)], &lost_dir);
        lost.name = "Lost Scan".into();
        std::fs::remove_file(lost_dir.join("lower.stl")).unwrap();
        let lost_path = lost_dir.join("case.dentcraft");
        lost.save(&lost_path).unwrap();
        let lost = build_saved_case_package(&lost_path, None, &OPTIONS).unwrap();
        assert!(lost.units.is_empty());
        let (_, report) = build_export_zip(&[lost, package], ExportZipOptions::default()).unwrap();
        assert_eq!(report.entries.len(), 1);
        assert!(
            report.warnings[0].contains("Lost Scan") && report.warnings[0].contains("36 crown"),
            "{:?}",
            report.warnings
        );
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&lost_dir).unwrap();
    }
}
