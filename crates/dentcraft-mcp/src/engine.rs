//! Core DentCraft operations called by the MCP tool handlers.
//!
//! All geometry, workflow, I/O and rendering work delegates directly to the existing workspace
//! crates (`dentcraft-case`, `dentcraft-workflow`, `dentcraft-io`, `dentcraft-mesh`,
//! `dentcraft-design`, `dentcraft-anatomy`, `dentcraft-render`).

use std::path::{Path, PathBuf};

use dentcraft_anatomy::{CrownParams as ShapeParams, CrownTemplate, ToothLibrary, crown};
use dentcraft_case::{
    AnatomyDesign, Arch, Case, Connector, Fdi, InnerSurfaceOverrides, Material, RestorationKind,
    Scan, ScanRole, ToothType, Unit,
};
use dentcraft_design::{
    AdaptParams, Crown, CrownBuildLimit, CrownParams as BuildParams, CrownPlacement, DesignError,
    InnerSurface, InnerSurfaceParams, Margin, adapt_to_neighbours, auto_placement, average_normal,
    best_insertion_axis_with_margin, build_crown, inner_surface, jaw_frame, occlusal_direction,
    original_size_placement,
};
use dentcraft_io::{load_mesh, save_mesh};
use dentcraft_mesh::{Aabb, TriMesh};
use dentcraft_render::{
    Camera, DrawItem, Headless, MeshData, MeshId, Overlay, RenderOptions, ViewPreset,
};
use dentcraft_workflow::{Session, StepId, StepStatus, plan};
use glam::{DVec3, Vec3};

use crate::params::*;
use crate::state::{LoadedScan, OpenCaseState, ThicknessOverrides};

/// Holds the active case session, if one has been opened.
#[derive(Default)]
pub struct Engine {
    pub open: Option<OpenCaseState>,
}

impl Engine {
    pub fn open_case(&mut self, args: OpenCaseArgs) -> Result<CaseInfoOutput, String> {
        let mut base_dir: Option<PathBuf> = None;
        let mut case = if let Some(ref file) = args.case_file {
            let path = PathBuf::from(file);
            base_dir = path.parent().map(Path::to_path_buf);
            Case::load(&path)
                .map_err(|e| format!("failed to load case '{}': {e}", path.display()))?
        } else {
            Case::new(args.name.clone().unwrap_or_else(|| "mcp-case".into()))
        };

        if let Some(name) = args.name {
            case.name = name;
        }
        if let Some(ref mat) = args.material {
            case.material = parse_material(mat)?;
        }

        for unit in args.units {
            let tooth = parse_fdi(unit.tooth)?;
            let kind = parse_kind(&unit.kind)?;
            case.set_unit(tooth, kind);
        }

        for [a, b] in args.connectors {
            let fa = parse_fdi(a)?;
            let fb = parse_fdi(b)?;
            let conn = Connector::new(fa, fb);
            if !case.connectors.contains(&conn) {
                case.connectors.push(conn);
            }
        }

        for scan_in in args.scans {
            let role = parse_scan_role(&scan_in.role)?;
            let path = PathBuf::from(&scan_in.path);
            if let Some(existing) = case.scans.iter_mut().find(|s| s.role == role) {
                existing.file = path;
            } else {
                case.scans.push(Scan { role, file: path });
            }
        }

        let library_path = args
            .tooth_library
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("DENTCRAFT_TOOTH_LIBRARY").map(PathBuf::from));
        let library = match &library_path {
            Some(dir) => match ToothLibrary::load(dir) {
                Ok(lib) => Some(lib),
                Err(e) => {
                    return Err(format!(
                        "failed to open tooth library '{}': {e}",
                        dir.display()
                    ));
                }
            },
            None => None,
        };

        let mut state = OpenCaseState::new(case, library_path, library);
        for (&tooth, td) in &state.case.design.teeth {
            if td.insertion_axis.is_some() {
                state.teeth.entry(tooth).or_default().explicit_axis = true;
            }
        }

        let scan_specs: Vec<(ScanRole, PathBuf)> = state
            .case
            .scans
            .iter()
            .map(|s| {
                let resolved = if s.file.is_absolute() {
                    s.file.clone()
                } else if let Some(ref dir) = base_dir {
                    dir.join(&s.file)
                } else {
                    s.file.clone()
                };
                (s.role, resolved)
            })
            .collect();

        for (role, path) in scan_specs {
            let mesh = load_mesh(&path).map_err(|e| {
                format!(
                    "failed to load {} scan '{}': {e}",
                    scan_role_name(role),
                    path.display()
                )
            })?;
            state.scans.insert(role, LoadedScan::new(role, path, mesh));
        }

        if !state.scans.is_empty() {
            advance_past_step(&mut state.session, StepId::Scans);
        }

        let info = build_case_info(&state);
        self.open = Some(state);
        Ok(info)
    }

    pub fn case_info(&self) -> Result<CaseInfoOutput, String> {
        let state = self.require_case()?;
        Ok(build_case_info(state))
    }

    pub fn list_steps(&self) -> Result<ListStepsOutput, String> {
        let state = self.require_case()?;
        let steps = state
            .session
            .steps()
            .iter()
            .enumerate()
            .map(|(index, step)| StepInfo {
                index,
                id: step_id_name(step.id).into(),
                title: step.id.title().into(),
                summary: step.id.summary().into(),
                optional: step.id.is_optional(),
                status: step_status_name(state.session.status(index)).into(),
                teeth: step.teeth.iter().map(|t| t.code()).collect(),
            })
            .collect();
        Ok(ListStepsOutput {
            current_index: state.session.current_index(),
            finished: state.session.is_finished(),
            steps,
        })
    }

    pub fn detect_margin(&mut self, args: DetectMarginArgs) -> Result<MarginOutput, String> {
        let state = self.require_case_mut()?;
        let tooth = parse_fdi(args.tooth)?;
        ensure_unit_exists(&state.case, tooth)?;
        let role = arch_role(tooth);
        let seed = DVec3::from_array(args.seed_mm);
        if !seed.is_finite() {
            return Err("seed_mm must contain finite coordinates in mm".into());
        }

        let axis = match args.axis {
            Some(a) => DVec3::from_array(a)
                .try_normalize()
                .ok_or_else(|| "axis must be a finite non-zero vector".to_string())?,
            None => estimate_occlusal_axis(state, role, tooth)?,
        };

        let scan = state
            .scans
            .get_mut(&role)
            .ok_or_else(|| format!("no {} scan loaded for tooth {tooth}", scan_role_name(role)))?;
        let tracer = scan.tracer()?;
        let margin = tracer.propose(seed, axis).map_err(|e| e.to_string())?;
        let output = margin_output(tooth, "detect", &margin, Some(axis));

        let saved = state.case.design.teeth.entry(tooth).or_default();
        saved.margin = Some(margin.points.clone());
        saved.margin_controls.clear();
        let entry = state.teeth.entry(tooth).or_default();
        entry.margin = Some(margin);
        entry.inner_surface = None;
        entry.crown = None;
        entry.adapt_report = None;
        if !entry.explicit_axis {
            state
                .case
                .design
                .teeth
                .entry(tooth)
                .or_default()
                .insertion_axis = None;
        }
        Ok(output)
    }

    pub fn set_margin_points(&mut self, args: SetMarginPointsArgs) -> Result<MarginOutput, String> {
        let state = self.require_case_mut()?;
        let tooth = parse_fdi(args.tooth)?;
        ensure_unit_exists(&state.case, tooth)?;
        if args.points_mm.len() < 3 {
            return Err("at least 3 margin points are required".into());
        }
        let points: Vec<DVec3> = args
            .points_mm
            .iter()
            .map(|&p| {
                let v = DVec3::from_array(p);
                if v.is_finite() {
                    Ok(v)
                } else {
                    Err("margin points must be finite numbers in mm".to_string())
                }
            })
            .collect::<Result<_, _>>()?;

        let mode = match args.mode.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("trace") => "trace",
            Some("follow") => "follow",
            Some(other) => {
                return Err(format!(
                    "unknown margin mode '{other}' (expected 'trace' or 'follow')"
                ));
            }
            None => {
                if points.len() < 12 {
                    "trace"
                } else {
                    "follow"
                }
            }
        };

        let role = arch_role(tooth);
        let scan = state
            .scans
            .get_mut(&role)
            .ok_or_else(|| format!("no {} scan loaded for tooth {tooth}", scan_role_name(role)))?;
        let tracer = scan.tracer()?;
        let margin = if mode == "trace" {
            tracer.trace(&points).map_err(|e| e.to_string())?
        } else {
            tracer.follow(&points).map_err(|e| e.to_string())?
        };
        let output = margin_output(tooth, mode, &margin, None);

        let saved = state.case.design.teeth.entry(tooth).or_default();
        saved.margin = Some(margin.points.clone());
        saved.margin_controls.clear();
        let entry = state.teeth.entry(tooth).or_default();
        entry.margin = Some(margin);
        entry.inner_surface = None;
        entry.crown = None;
        entry.adapt_report = None;
        if !entry.explicit_axis {
            state
                .case
                .design
                .teeth
                .entry(tooth)
                .or_default()
                .insertion_axis = None;
        }
        Ok(output)
    }

    pub fn set_parameter(&mut self, args: SetParameterArgs) -> Result<SetParameterOutput, String> {
        let state = self.require_case_mut()?;
        let param = args.parameter.trim().to_ascii_lowercase();

        if param == "material" {
            let name = args
                .string_value
                .as_deref()
                .ok_or_else(|| "string_value is required when setting 'material'".to_string())?;
            let mat = parse_material(name)?;
            let applied_name = mat.name.clone();
            state.case.material = mat;
            // Re-clamp existing per-tooth thickness overrides against the new material minimums
            // and invalidate cached inner surfaces/crowns built under the previous material.
            for designed in state.teeth.values_mut() {
                if let Some(ref mut v) = designed.thickness.min_occlusal {
                    *v = clamp_ordered(*v, state.case.material.min_occlusal_thickness, 3.0);
                }
                if let Some(ref mut v) = designed.thickness.min_wall {
                    *v = clamp_ordered(*v, state.case.material.min_wall_thickness, 3.0);
                }
                designed.inner_surface = None;
                designed.crown = None;
                designed.adapt_report = None;
            }
            return Ok(SetParameterOutput {
                tooth: None,
                parameter: param,
                unit: "preset".into(),
                requested: None,
                applied: None,
                clamped: false,
                min: None,
                max: None,
                string_value: Some(applied_name),
            });
        }

        let tooth_code = args
            .tooth
            .ok_or_else(|| format!("'tooth' is required when setting '{param}'"))?;
        let tooth = parse_fdi(tooth_code)?;
        ensure_unit_exists(&state.case, tooth)?;
        let requested = args
            .value
            .ok_or_else(|| format!("numeric 'value' is required when setting '{param}'"))?;
        if !requested.is_finite() {
            return Err("parameter value must be finite".into());
        }

        let material = state.case.material.clone();
        let (min, max, unit): (f64, f64, &str) = match param.as_str() {
            "cement_gap" => {
                let (lo, hi) = material.cement_gap_bounds();
                (lo, hi, "mm")
            }
            "seal_gap" => (0.0, 0.1, "mm"),
            "seal_width" | "margin_seal_width" => {
                let (lo, hi) = material.margin_seal_width_bounds();
                (lo, hi, "mm")
            }
            "transition_width" => (0.0, 2.0, "mm"),
            "min_occlusal_thickness" => (material.min_occlusal_thickness, 3.0, "mm"),
            "min_wall_thickness" => (material.min_wall_thickness, 3.0, "mm"),
            "margin_thickness" => {
                let cap = material
                    .min_wall_thickness
                    .min(material.min_occlusal_thickness)
                    .max(0.08);
                (0.04, cap, "mm")
            }
            "proximal_contact" | "occlusal_clearance" => (-0.2, 0.3, "mm"),
            "mesiodistal" | "buccolingual" | "height" => (0.5, 2.0, "factor"),
            "cusp_height" => (0.3, 2.0, "factor"),
            "wear" => (0.0, 1.0, "factor"),
            "rotation_deg" => (-90.0, 90.0, "deg"),
            other => {
                return Err(format!(
                    "unknown parameter '{other}' (expected cement_gap, seal_gap, seal_width, \
                     transition_width, min_occlusal_thickness, min_wall_thickness, \
                     margin_thickness, proximal_contact, occlusal_clearance, mesiodistal, \
                     buccolingual, height, cusp_height, wear, rotation_deg, or material)"
                ));
            }
        };

        // A case file can carry a material minimum above the usual cap; the minimum wins.
        let max = max.max(min);
        let applied = requested.clamp(min, max);
        let clamped = (applied - requested).abs() > 1e-12;

        let tooth_design = state.case.design.teeth.entry(tooth).or_default();
        let designed = state.teeth.entry(tooth).or_default();

        match param.as_str() {
            "cement_gap" => {
                tooth_design.inner_surface.cement_gap = Some(applied);
                designed.inner_surface = None;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "seal_gap" => {
                tooth_design.inner_surface.seal_gap = Some(applied);
                designed.inner_surface = None;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "seal_width" | "margin_seal_width" => {
                tooth_design.inner_surface.seal_width = Some(applied);
                designed.inner_surface = None;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "transition_width" => {
                tooth_design.inner_surface.transition_width = Some(applied);
                designed.inner_surface = None;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "min_occlusal_thickness" => {
                designed.thickness.min_occlusal = Some(applied);
                designed.crown = None;
                designed.adapt_report = None;
            }
            "min_wall_thickness" => {
                designed.thickness.min_wall = Some(applied);
                designed.crown = None;
                designed.adapt_report = None;
            }
            "margin_thickness" => {
                designed.thickness.margin_thickness = Some(applied);
                designed.crown = None;
                designed.adapt_report = None;
            }
            "proximal_contact" => {
                tooth_design.contacts.proximal_contact = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "occlusal_clearance" => {
                tooth_design.contacts.occlusal_clearance = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "mesiodistal" => {
                tooth_design.anatomy.mesiodistal = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "buccolingual" => {
                tooth_design.anatomy.buccolingual = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "height" => {
                tooth_design.anatomy.height = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "cusp_height" => {
                tooth_design.anatomy.cusp_height = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "wear" => {
                tooth_design.anatomy.wear = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            "rotation_deg" => {
                tooth_design.anatomy.rotation_deg = applied;
                designed.crown = None;
                designed.adapt_report = None;
            }
            _ => unreachable!(),
        }

        Ok(SetParameterOutput {
            tooth: Some(tooth.code()),
            parameter: param,
            unit: unit.into(),
            requested: Some(requested),
            applied: Some(applied),
            clamped,
            min: Some(min),
            max: Some(max),
            string_value: None,
        })
    }

    pub fn design_crown(&mut self, args: DesignCrownArgs) -> Result<DesignCrownOutput, String> {
        let state = self.require_case_mut()?;
        let tooth = parse_fdi(args.tooth)?;
        let unit = ensure_unit_exists(&state.case, tooth)?;
        if unit.kind != RestorationKind::Crown {
            return Err(format!(
                "tooth {tooth} is configured as {}, not crown; design_crown only supports crown units",
                unit.kind.label().to_ascii_lowercase()
            ));
        }
        let role = arch_role(tooth);
        let mut notes = Vec::new();

        // Ensure we have a traced Margin (rebuilding from saved points if loaded from a case file).
        let saved_points = state
            .case
            .design
            .teeth
            .get(&tooth)
            .and_then(|t| t.margin.clone());
        let existing_margin = state.teeth.get(&tooth).and_then(|t| t.margin.clone());

        let margin = match (existing_margin, saved_points) {
            (Some(m), _) => m,
            (None, Some(pts)) => {
                let scan = state.scans.get_mut(&role).ok_or_else(|| {
                    format!("no {} scan loaded for tooth {tooth}", scan_role_name(role))
                })?;
                let tracer = scan.tracer()?;
                let m = tracer.follow(&pts).map_err(|e| e.to_string())?;
                state.teeth.entry(tooth).or_default().margin = Some(m.clone());
                m
            }
            (None, None) => {
                return Err(format!(
                    "tooth {tooth} has no margin yet; call detect_margin or set_margin_points first"
                ));
            }
        };

        let explicit_axis = match args.insertion_axis {
            Some(a) => Some(
                DVec3::from_array(a)
                    .try_normalize()
                    .ok_or_else(|| "insertion_axis must be finite and non-zero".to_string())?,
            ),
            None => None,
        };

        let initial_axis = explicit_axis
            .or_else(|| {
                state
                    .case
                    .design
                    .teeth
                    .get(&tooth)
                    .and_then(|t| t.insertion_axis)
                    .and_then(|a| a.try_normalize())
            })
            .unwrap_or_else(|| estimate_occlusal_axis(state, role, tooth).unwrap_or(DVec3::Z));

        if state.case.design.jaw_frame.is_none()
            && let Some(scan) = state.scans.get(&role)
            && let Ok(frame) = jaw_frame(&scan.mesh)
        {
            state.case.design.jaw_frame = Some(dentcraft_case::JawFrame {
                origin: frame.origin.to_array(),
                occlusal: frame.occlusal.to_array(),
                forward: frame.forward.to_array(),
                upper: Some(tooth.arch() == Arch::Upper),
            });
        }

        let jaw_forward = state
            .case
            .design
            .jaw_frame
            .map(|jf| DVec3::from_array(jf.forward));

        let (curve, region, axis) = {
            let scan = state.scans.get_mut(&role).ok_or_else(|| {
                format!("no {} scan loaded for tooth {tooth}", scan_role_name(role))
            })?;
            let curve = margin.points.clone();
            let seed = match args.prep_seed_mm {
                Some(s) => {
                    let v = DVec3::from_array(s);
                    if !v.is_finite() {
                        return Err("prep_seed_mm must be finite".into());
                    }
                    v
                }
                None => region_seed(&curve, initial_axis, &scan.bvh, &scan.mesh)
                    .or_else(|| region_seed(&curve, -initial_axis, &scan.bvh, &scan.mesh))
                    .ok_or_else(|| {
                        "could not raycast a preparation seed inside the margin; pass prep_seed_mm"
                            .to_string()
                    })?,
            };
            let tracer = scan.tracer()?;
            let region = tracer.region(&margin, seed);
            if region.is_empty() {
                return Err(format!(
                    "could not find preparation triangles inside margin for tooth {tooth}"
                ));
            }
            let axis = if let Some(a) = explicit_axis {
                a
            } else if let Some(stored) = state
                .case
                .design
                .teeth
                .get(&tooth)
                .and_then(|t| t.insertion_axis)
                .and_then(|a| a.try_normalize())
            {
                stored
            } else {
                let orient_hint = average_normal(&scan.mesh, &region).unwrap_or(initial_axis);
                let best = best_insertion_axis_with_margin(
                    &scan.mesh,
                    &region,
                    &curve,
                    Some(orient_hint),
                    30.0,
                )
                .map_err(|e| e.to_string())?;
                best.axis
            };
            (curve, region, axis)
        };

        let default_overrides = InnerSurfaceOverrides::default();
        let overrides = state
            .case
            .design
            .teeth
            .get(&tooth)
            .map_or(&default_overrides, |t| &t.inner_surface);
        let mut inner_params = resolve_inner_params(&state.case.material, overrides);
        if let Some(step) = args.grid_step_mm {
            if !step.is_finite() {
                return Err("grid_step_mm must be finite".into());
            }
            inner_params.grid_step = step.clamp(0.01, 0.1);
        }
        let inner = {
            let scan = state.scans.get(&role).ok_or_else(|| {
                format!("no {} scan loaded for tooth {tooth}", scan_role_name(role))
            })?;
            inner_surface(&scan.mesh, &region, &curve, axis, &inner_params)
                .map_err(|e| format!("inner surface failed: {e}"))?
        };

        let anatomy = state
            .case
            .design
            .teeth
            .get(&tooth)
            .map(|t| t.anatomy)
            .unwrap_or_default();
        let thickness = state
            .teeth
            .get(&tooth)
            .map(|t| t.thickness)
            .unwrap_or_default();
        let crown_params = resolve_crown_params(&state.case.material, &thickness);

        let (mut built, template_source) = build_tooth_crown(
            tooth,
            &inner,
            &anatomy,
            &crown_params,
            jaw_forward,
            state.library.as_ref(),
            &mut notes,
        )?;

        let mut contact_summary = None;
        let mut new_adapt_report = None;
        let adapt_contacts = args.adapt_contacts.unwrap_or(true);
        if adapt_contacts {
            let ant_role = antagonist_role(tooth);
            if let Some(ant_scan) = state.scans.get(&ant_role) {
                let contact_design = state
                    .case
                    .design
                    .teeth
                    .get(&tooth)
                    .map(|t| t.contacts)
                    .unwrap_or_default();
                let adapt_params = AdaptParams {
                    proximal_contact: contact_design.proximal_contact,
                    occlusal_clearance: contact_design.occlusal_clearance,
                    ..AdaptParams::default()
                };
                let mut candidate = built.clone();
                match adapt_to_neighbours(
                    &mut candidate,
                    &inner,
                    &crown_params,
                    &adapt_params,
                    None,
                    None,
                    Some(&ant_scan.mesh),
                ) {
                    Ok(report) => {
                        built = candidate;
                        contact_summary = Some(ContactSummary {
                            adapted: true,
                            min_occlusal_distance_mm: report.min_occlusal_distance,
                            mesial_contact_mm: report.mesial_contact,
                            distal_contact_mm: report.distal_contact,
                            moved_area_mm2: report.moved_area,
                            thickness_ok: report.thickness_ok,
                        });
                        new_adapt_report = Some(report);
                    }
                    Err(e) => {
                        notes.push(format!(
                            "Contact adaptation skipped (kept un-adapted crown): {e}"
                        ));
                        contact_summary = Some(ContactSummary {
                            adapted: false,
                            min_occlusal_distance_mm: None,
                            mesial_contact_mm: None,
                            distal_contact_mm: None,
                            moved_area_mm2: 0.0,
                            thickness_ok: true,
                        });
                    }
                }
            }
        }

        let closed = built.mesh.is_closed();
        let output = DesignCrownOutput {
            tooth: tooth.code(),
            template_source: template_source.into(),
            insertion_axis: inner.axis.to_array(),
            vertices: built.mesh.vertex_count(),
            triangles: built.mesh.triangle_count(),
            closed,
            size_mm: built.mesh.bounds().map(|b| b.size().to_array()),
            surface_area_mm2: built.mesh.surface_area(),
            volume_mm3: closed.then(|| built.mesh.signed_volume()),
            min_thickness_mm: built.report.min_thickness,
            thickened_area_mm2: built.report.thickened_area,
            max_thickening_mm: built.report.max_thickening,
            contacts: contact_summary,
            notes,
        };

        state
            .case
            .design
            .teeth
            .entry(tooth)
            .or_default()
            .insertion_axis = Some(inner.axis);
        let entry = state.teeth.entry(tooth).or_default();
        if explicit_axis.is_some() {
            entry.explicit_axis = true;
        }
        entry.inner_surface = Some(inner);
        entry.crown = Some(built);
        entry.adapt_report = new_adapt_report;

        advance_past_step(&mut state.session, StepId::Anatomy);

        Ok(output)
    }

    pub fn design_bridge(&self, args: DesignBridgeArgs) -> Result<DesignBridgeOutput, String> {
        let state = self.require_case()?;
        let teeth: Vec<u8> = if args.teeth.is_empty() {
            state
                .case
                .bridges()
                .into_iter()
                .find(|g| g.len() > 1)
                .map(|g| g.into_iter().map(|t| t.code()).collect())
                .unwrap_or_default()
        } else {
            for &t in &args.teeth {
                parse_fdi(t)?;
            }
            args.teeth
        };

        let connectors: Vec<[u8; 2]> = state
            .case
            .connectors
            .iter()
            .map(|c| [c.a.code(), c.b.code()])
            .collect();
        let issues: Vec<String> = state
            .case
            .validate()
            .into_iter()
            .map(|i| i.to_string())
            .collect();

        Ok(DesignBridgeOutput {
            status: "not_implemented_phase4".into(),
            message: "Bridge geometry (common insertion axis, pontic base, connectors and \
                      watertight bridge merge) is scheduled for Phase 4 in docs/plan.md. \
                      Single-crown abutments can already be designed with design_crown."
                .into(),
            teeth,
            connectors,
            min_connector_area_mm2: state.case.material.min_connector_area,
            validation_issues: issues,
        })
    }

    pub fn measure(&self, args: MeasureArgs) -> Result<MeasureOutput, String> {
        let target = args
            .target
            .as_deref()
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| {
                if args.path.is_some() {
                    "file".into()
                } else if args.scan_role.is_some() {
                    "scan".into()
                } else {
                    "crown".into()
                }
            });

        match target.as_str() {
            "file" => {
                let path = args
                    .path
                    .as_deref()
                    .ok_or_else(|| "'path' is required when target is 'file'".to_string())?;
                let mesh = load_mesh(Path::new(path))
                    .map_err(|e| format!("failed to load '{path}': {e}"))?;
                let min_conn = self
                    .open
                    .as_ref()
                    .map(|s| s.case.material.min_connector_area);
                Ok(measure_mesh(&mesh, "file", None, None, None, min_conn))
            }
            "scan" => {
                let state = self.require_case()?;
                let role_str = args
                    .scan_role
                    .as_deref()
                    .ok_or_else(|| "'scan_role' is required when target is 'scan'".to_string())?;
                let role = parse_scan_role(role_str)?;
                let scan = state
                    .scans
                    .get(&role)
                    .ok_or_else(|| format!("no {} scan loaded", scan_role_name(role)))?;
                Ok(measure_mesh(
                    &scan.mesh,
                    &format!("scan:{}", scan_role_name(role)),
                    None,
                    None,
                    None,
                    Some(state.case.material.min_connector_area),
                ))
            }
            "inner_surface" => {
                let state = self.require_case()?;
                let tooth = parse_fdi(
                    args.tooth
                        .ok_or_else(|| "'tooth' is required for inner_surface".to_string())?,
                )?;
                let inner = state
                    .teeth
                    .get(&tooth)
                    .and_then(|t| t.inner_surface.as_ref())
                    .ok_or_else(|| format!("no inner surface built for tooth {tooth}"))?;
                Ok(measure_mesh(
                    &inner.mesh,
                    "inner_surface",
                    Some(tooth.code()),
                    None,
                    None,
                    Some(state.case.material.min_connector_area),
                ))
            }
            "crown" => {
                let state = self.require_case()?;
                let tooth = parse_fdi(
                    args.tooth
                        .ok_or_else(|| "'tooth' is required for crown".to_string())?,
                )?;
                let crown = state
                    .teeth
                    .get(&tooth)
                    .and_then(|t| t.crown.as_ref())
                    .ok_or_else(|| {
                        format!("no crown designed for tooth {tooth}; call design_crown first")
                    })?;
                Ok(measure_mesh(
                    &crown.mesh,
                    "crown",
                    Some(tooth.code()),
                    Some(crown.report.min_thickness),
                    Some(crown.report.thickened_area),
                    Some(state.case.material.min_connector_area),
                ))
            }
            other => Err(format!(
                "unknown measure target '{other}' (expected crown, inner_surface, scan, or file)"
            )),
        }
    }

    pub fn export_stl(&mut self, args: ExportStlArgs) -> Result<ExportStlOutput, String> {
        let state = self.require_case_mut()?;
        let target = args
            .target
            .as_deref()
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| "crown".into());
        let out_path = PathBuf::from(&args.path);
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
        }

        let (mesh_ref, tooth_out): (&TriMesh, Option<u8>) =
            match target.as_str() {
                "crown" => {
                    let tooth = parse_fdi(args.tooth.ok_or_else(|| {
                        "'tooth' is required when exporting a crown".to_string()
                    })?)?;
                    let crown = state
                        .teeth
                        .get(&tooth)
                        .and_then(|t| t.crown.as_ref())
                        .ok_or_else(|| {
                            format!("no crown designed for tooth {tooth}; call design_crown first")
                        })?;
                    (&crown.mesh, Some(tooth.code()))
                }
                "inner_surface" => {
                    let tooth = parse_fdi(args.tooth.ok_or_else(|| {
                        "'tooth' is required when exporting an inner_surface".to_string()
                    })?)?;
                    let inner = state
                        .teeth
                        .get(&tooth)
                        .and_then(|t| t.inner_surface.as_ref())
                        .ok_or_else(|| format!("no inner surface built for tooth {tooth}"))?;
                    (&inner.mesh, Some(tooth.code()))
                }
                "scan" => {
                    let role = parse_scan_role(args.scan_role.as_deref().ok_or_else(|| {
                        "'scan_role' is required when target is 'scan'".to_string()
                    })?)?;
                    let scan = state
                        .scans
                        .get(&role)
                        .ok_or_else(|| format!("no {} scan loaded", scan_role_name(role)))?;
                    (scan.mesh.as_ref(), None)
                }
                other => {
                    return Err(format!(
                        "unknown export target '{other}' (expected crown, inner_surface, or scan)"
                    ));
                }
            };

        save_mesh(&out_path, mesh_ref)
            .map_err(|e| format!("failed to write '{}': {e}", out_path.display()))?;
        let bytes = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
        let closed = mesh_ref.is_closed();
        let output = ExportStlOutput {
            path: out_path.display().to_string(),
            target,
            tooth: tooth_out,
            vertices: mesh_ref.vertex_count(),
            triangles: mesh_ref.triangle_count(),
            closed,
            size_mm: mesh_ref.bounds().map(|b| b.size().to_array()),
            volume_mm3: closed.then(|| mesh_ref.signed_volume()),
            bytes,
        };

        advance_past_step(&mut state.session, StepId::Finish);
        Ok(output)
    }

    pub fn screenshot(&self, args: ScreenshotArgs) -> Result<ScreenshotOutput, String> {
        let state = self.require_case()?;
        let width = args.width.unwrap_or(1280).clamp(64, 4096);
        let height = args.height.unwrap_or(800).clamp(64, 4096);
        let view_name = args.view.as_deref().unwrap_or("occlusal");
        let preset = ViewPreset::parse(view_name).ok_or_else(|| {
            format!(
                "unknown view '{view_name}' (expected occlusal, facial, lingual, left, right, or bottom)"
            )
        })?;
        let theme_name = args.theme.as_deref().unwrap_or("dark").to_ascii_lowercase();
        let options = match theme_name.as_str() {
            "dark" => RenderOptions::dark(),
            "light" => RenderOptions::light(),
            other => {
                return Err(format!("unknown theme '{other}' (expected dark or light)"));
            }
        };

        let mut headless = Headless::new()
            .ok_or_else(|| "no GPU adapter available for headless rendering".to_string())?;

        let mut next_id = 1u64;
        let mut items = Vec::new();
        let mut overlays = Vec::new();
        let mut rendered_objects = Vec::new();
        let mut scene_bounds: Option<Aabb> = None;
        let mut focus_bounds: Option<Aabb> = None;

        let focus_tooth = match args.focus_tooth {
            Some(code) => Some(parse_fdi(code)?),
            None => None,
        };

        let expand = |dst: &mut Option<Aabb>, b: Option<Aabb>| {
            if let Some(b) = b {
                *dst = Some(match *dst {
                    Some(cur) => Aabb {
                        min: cur.min.min(b.min),
                        max: cur.max.max(b.max),
                    },
                    None => b,
                });
            }
        };

        for role in ScanRole::ALL {
            if let Some(scan) = state.scans.get(&role) {
                let id = MeshId(next_id);
                next_id += 1;
                let data = MeshData::from_mesh(&scan.mesh);
                expand(&mut scene_bounds, data.bounds);
                headless.upload(id, &data);
                let color = match role {
                    ScanRole::Upper | ScanRole::Lower => [0.84, 0.80, 0.74],
                    _ => [0.76, 0.78, 0.82],
                };
                items.push(DrawItem {
                    mesh: id,
                    color,
                    opacity: 1.0,
                    visible: true,
                    vertex_colors: false,
                    clip: false,
                });
                rendered_objects.push(format!("scan:{}", scan_role_name(role)));
            }
        }

        for (&tooth, designed) in &state.teeth {
            if let Some(ref crown) = designed.crown {
                let id = MeshId(next_id);
                next_id += 1;
                let data = MeshData::from_mesh(&crown.mesh);
                expand(&mut scene_bounds, data.bounds);
                if focus_tooth == Some(tooth) {
                    expand(&mut focus_bounds, data.bounds);
                }
                headless.upload(id, &data);
                items.push(DrawItem {
                    mesh: id,
                    color: [0.94, 0.90, 0.82],
                    opacity: 1.0,
                    visible: true,
                    vertex_colors: false,
                    clip: false,
                });
                rendered_objects.push(format!("crown:{tooth}"));
            } else if let Some(ref inner) = designed.inner_surface {
                let id = MeshId(next_id);
                next_id += 1;
                let data = MeshData::from_mesh(&inner.mesh);
                expand(&mut scene_bounds, data.bounds);
                if focus_tooth == Some(tooth) {
                    expand(&mut focus_bounds, data.bounds);
                }
                headless.upload(id, &data);
                items.push(DrawItem {
                    mesh: id,
                    color: [0.32, 0.74, 0.72],
                    opacity: 0.65,
                    visible: true,
                    vertex_colors: false,
                    clip: false,
                });
                rendered_objects.push(format!("inner_surface:{tooth}"));
            }

            if let Some(ref margin) = designed.margin
                && margin.points.len() >= 3
            {
                let pts: Vec<Vec3> = margin.points.iter().map(|p| p.as_vec3()).collect();
                if focus_tooth == Some(tooth) {
                    for &p in &margin.points {
                        expand(&mut focus_bounds, Some(Aabb { min: p, max: p }));
                    }
                }
                overlays.push(Overlay::Polyline {
                    points: pts,
                    closed: true,
                    color: [0.15, 0.75, 0.95],
                    width_px: 2.5,
                });
                rendered_objects.push(format!("margin:{tooth}"));
            }
        }

        let bounds = focus_bounds
            .or(scene_bounds)
            .ok_or_else(|| "scene has no meshes to render".to_string())?;

        let mut camera = Camera::default();
        camera.aspect = width as f32 / height as f32;
        camera.rotation = camera.preset_rotation(preset);
        camera.fit(&bounds);

        let image = headless
            .render_to_image_with_overlays(width, height, &camera, &items, &overlays, &options);

        let out_path = args
            .output_path
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("dentcraft-mcp-screenshot.png"));
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
        }
        image
            .save(&out_path)
            .map_err(|e| format!("failed to save PNG '{}': {e}", out_path.display()))?;

        let adapter = format!(
            "{} ({:?})",
            headless.adapter_info().name,
            headless.adapter_info().backend
        );

        Ok(ScreenshotOutput {
            path: out_path.display().to_string(),
            width_px: width,
            height_px: height,
            view: preset.label().to_ascii_lowercase(),
            theme: theme_name,
            adapter,
            rendered_objects,
        })
    }

    fn require_case(&self) -> Result<&OpenCaseState, String> {
        self.open
            .as_ref()
            .ok_or_else(|| "no case is open; call open_case first".into())
    }

    fn require_case_mut(&mut self) -> Result<&mut OpenCaseState, String> {
        self.open
            .as_mut()
            .ok_or_else(|| "no case is open; call open_case first".into())
    }
}

// ---------------------------------------------------------------------------
// Helpers (reusing workspace crate conventions without duplicating algorithms)
// ---------------------------------------------------------------------------

fn parse_fdi(code: u8) -> Result<Fdi, String> {
    Fdi::new(code).map_err(|e| e.to_string())
}

fn parse_kind(text: &str) -> Result<RestorationKind, String> {
    let lower = text.trim().to_ascii_lowercase();
    RestorationKind::ALL
        .into_iter()
        .find(|k| k.label().to_ascii_lowercase() == lower)
        .ok_or_else(|| {
            format!(
                "unknown restoration kind '{text}' \
                 (expected crown, coping, inlay, onlay, veneer, or pontic)"
            )
        })
}

fn parse_scan_role(text: &str) -> Result<ScanRole, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "upper" | "upper_jaw" => Ok(ScanRole::Upper),
        "lower" | "lower_jaw" => Ok(ScanRole::Lower),
        "upper_pre_op" | "upper_preop" => Ok(ScanRole::UpperPreOp),
        "lower_pre_op" | "lower_preop" => Ok(ScanRole::LowerPreOp),
        "bite" => Ok(ScanRole::Bite),
        "other" => Ok(ScanRole::Other),
        other => Err(format!(
            "unknown scan role '{other}' \
             (expected upper, lower, upper_pre_op, lower_pre_op, bite, or other)"
        )),
    }
}

fn scan_role_name(role: ScanRole) -> &'static str {
    match role {
        ScanRole::Upper => "upper",
        ScanRole::Lower => "lower",
        ScanRole::UpperPreOp => "upper_pre_op",
        ScanRole::LowerPreOp => "lower_pre_op",
        ScanRole::Bite => "bite",
        ScanRole::Other => "other",
    }
}

fn parse_material(text: &str) -> Result<Material, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "zirconia" | "zirconia_3y" | "zirconia 3y" | "zirconia (monolithic)" => {
            Ok(Material::zirconia())
        }
        "zirconia_4y" | "zirconia 4y" | "zirconia 4y (monolithic)" => Ok(Material::zirconia_4y()),
        "zirconia_5y" | "zirconia 5y" | "zirconia 5y (monolithic)" => Ok(Material::zirconia_5y()),
        "lithium_disilicate" | "lithium disilicate" | "emax" => Ok(Material::lithium_disilicate()),
        "printed_resin" | "printed resin" | "printed resin (permanent)" | "resin" => {
            Ok(Material::printed_resin())
        }
        "pmma" | "pmma (provisional)" => Ok(Material::pmma()),
        "wax" | "wax / burnout resin" => Ok(Material::wax()),
        other => Err(format!(
            "unknown material '{other}' \
             (expected zirconia, zirconia_4y, zirconia_5y, lithium_disilicate, printed_resin, pmma, \
             or wax)"
        )),
    }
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

fn ensure_unit_exists(case: &Case, tooth: Fdi) -> Result<&Unit, String> {
    case.unit(tooth)
        .ok_or_else(|| format!("tooth {tooth} is not configured in the open case"))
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

fn resolve_crown_params(material: &Material, overrides: &ThicknessOverrides) -> BuildParams {
    let min_occlusal = overrides
        .min_occlusal
        .unwrap_or(material.min_occlusal_thickness)
        .max(material.min_occlusal_thickness);
    let min_wall = overrides
        .min_wall
        .unwrap_or(material.min_wall_thickness)
        .max(material.min_wall_thickness);
    let mut params = BuildParams::new(min_occlusal, min_wall);
    // The cervical ledge may not exceed either full thickness. A case file can carry a
    // material thinner than the default ledge or the 0.04 mm floor, so cap the ledge at the
    // thinner minimum instead of failing the build (or panicking in `clamp`).
    let cap = min_wall.min(min_occlusal);
    let ledge = overrides
        .margin_thickness
        .map_or(params.margin_thickness, |t| t.max(0.04));
    params.margin_thickness = ledge.min(cap);
    params
}

/// `value` limited to `[lo, hi]`; when `hi < lo` (a material minimum above a fixed cap) the
/// result is `lo`. Unlike `f64::clamp` it never panics on reversed bounds.
fn clamp_ordered(value: f64, lo: f64, hi: f64) -> f64 {
    value.min(hi).max(lo)
}

/// Returns the jaw frame's occlusal direction for `tooth`: the stored direction on the arch
/// the frame was computed on, and its opposite on the opposing arch.
fn occlusal_for(frame: &dentcraft_case::JawFrame, teeth: &[Fdi], tooth: Option<Fdi>) -> DVec3 {
    let occlusal = DVec3::from_array(frame.occlusal);
    let Some(tooth) = tooth else {
        return occlusal;
    };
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
    state: &OpenCaseState,
    role: ScanRole,
    tooth: Fdi,
) -> Result<DVec3, String> {
    if let Some(jf) = state.case.design.jaw_frame {
        let case_teeth: Vec<Fdi> = state.case.units.iter().map(|u| u.tooth).collect();
        if let Some(occ) = occlusal_for(&jf, &case_teeth, Some(tooth)).try_normalize() {
            return Ok(occ);
        }
    }
    let scan = state
        .scans
        .get(&role)
        .ok_or_else(|| format!("no {} scan loaded for tooth {tooth}", scan_role_name(role)))?;
    if let Ok(frame) = jaw_frame(&scan.mesh)
        && let Some(occ) = frame.occlusal.try_normalize()
    {
        return Ok(occ);
    }
    if let Ok(occ) = occlusal_direction(&scan.mesh)
        && let Some(occ) = occ.try_normalize()
    {
        return Ok(occ);
    }
    Ok(DVec3::Z)
}

fn region_seed(
    margin: &[DVec3],
    axis: DVec3,
    bvh: &dentcraft_mesh::Bvh,
    mesh: &TriMesh,
) -> Option<DVec3> {
    if margin.is_empty() {
        return None;
    }
    let centroid = margin.iter().copied().sum::<DVec3>() / margin.len() as f64;
    let axis = axis.try_normalize()?;
    bvh.raycast(mesh, centroid + axis * 50.0, -axis)
        .map(|h| h.point)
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

/// Whether an axial lift may clear a failed build. A build stopped by its time limit is not
/// retried; the retries are otherwise bounded by each build's own counted limits.
fn retries_with_lift(err: &DesignError) -> bool {
    matches!(
        err,
        DesignError::CrownIntersection
            | DesignError::CrownThickness { .. }
            | DesignError::CrownBuildBudget {
                limit: CrownBuildLimit::Work { .. }
                    | CrownBuildLimit::FaceSize
                    | CrownBuildLimit::Displacement,
                ..
            }
    )
}

fn fit_template(
    ctx: &FitContext<'_>,
    template: &CrownTemplate,
    preserve_dimensions: bool,
    notes: &mut Vec<String>,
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
    let mut lift = 0.0;
    if preserve_dimensions && relief.dot(ctx.inner.axis) > 0.0 {
        for fraction in [0.25, 0.5, 0.75, 1.0] {
            if !built.as_ref().is_err_and(retries_with_lift) {
                break;
            }
            let mut candidate = placement;
            candidate.origin += relief * fraction;
            lift = relief.length() * fraction;
            built = build_crown(
                ctx.inner,
                &template.mesh,
                &template.cervical,
                candidate,
                ctx.crown_params,
            );
        }
    }
    if built.is_ok() && lift > 0.01 {
        notes.push(format!(
            "Library dimensions retained; raised {lift:.2} mm to avoid a cervical fold."
        ));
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
    notes: &mut Vec<String>,
) -> Result<(Crown, &'static str), String> {
    let shape = ShapeParams {
        mesiodistal: anatomy.mesiodistal,
        buccolingual: anatomy.buccolingual,
        height: anatomy.height,
        wear: anatomy.wear,
        cusp_height: anatomy.cusp_height,
    };
    let ctx = FitContext {
        tooth,
        inner,
        anatomy,
        crown_params,
        jaw_forward,
    };

    if let Some(lib) = library {
        match lib.crown_with_repair(tooth, &shape) {
            Ok(Some((template, repair))) => match fit_template(&ctx, &template, true, notes) {
                Ok(c) => {
                    notes.extend(repair.note());
                    return Ok((c, "library"));
                }
                Err(e) => {
                    notes.push(format!(
                        "User library tooth {tooth} failed to fit ({e}); fell back to parametric library."
                    ));
                }
            },
            Ok(None) => {
                notes.push(format!(
                    "Tooth {tooth} not present in user library; used parametric library."
                ));
            }
            Err(e) => {
                notes.push(format!(
                    "Could not load user library tooth {tooth} ({e}); used parametric library."
                ));
            }
        }
    }

    let template = crown(tooth, &shape);
    let built = fit_template(&ctx, &template, false, notes)
        .map_err(|e| format!("crown build failed: {e}"))?;
    Ok((built, "parametric"))
}

fn margin_output(tooth: Fdi, mode: &str, margin: &Margin, axis: Option<DVec3>) -> MarginOutput {
    let n = margin.points.len();
    let perimeter_mm = if n >= 2 {
        margin
            .points
            .iter()
            .zip(margin.points.iter().cycle().skip(1))
            .take(n)
            .map(|(a, b)| a.distance(*b))
            .sum()
    } else {
        0.0
    };
    let centroid = if n > 0 {
        margin.points.iter().copied().sum::<DVec3>() / n as f64
    } else {
        DVec3::ZERO
    };
    MarginOutput {
        tooth: tooth.code(),
        mode: mode.into(),
        point_count: n,
        vertex_count: margin.vertices.len(),
        perimeter_mm,
        centroid_mm: centroid.to_array(),
        axis: axis.map(|a| a.to_array()),
        points_mm: margin.points.iter().map(|p| p.to_array()).collect(),
    }
}

fn measure_mesh(
    mesh: &TriMesh,
    target: &str,
    tooth: Option<u8>,
    min_thickness_mm: Option<f64>,
    thickened_area_mm2: Option<f64>,
    min_connector_area_mm2: Option<f64>,
) -> MeasureOutput {
    let bounds = mesh.bounds();
    let closed = mesh.is_closed();
    MeasureOutput {
        target: target.into(),
        tooth,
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
        min_thickness_mm,
        thickened_area_mm2,
        connector_area_mm2: None,
        min_connector_area_mm2,
    }
}

fn build_case_info(state: &OpenCaseState) -> CaseInfoOutput {
    let mat = &state.case.material;
    let material = MaterialInfo {
        name: mat.name.clone(),
        cement_gap_mm: mat.cement_gap,
        margin_seal_width_mm: mat.margin_seal_width,
        min_occlusal_thickness_mm: mat.min_occlusal_thickness,
        min_wall_thickness_mm: mat.min_wall_thickness,
        min_connector_area_mm2: mat.min_connector_area,
    };

    let units = state
        .case
        .units
        .iter()
        .map(|u| {
            let td = state.case.design.teeth.get(&u.tooth);
            let designed = state.teeth.get(&u.tooth);
            let default_overrides = InnerSurfaceOverrides::default();
            let overrides = td.map_or(&default_overrides, |t| &t.inner_surface);
            let inner_p = resolve_inner_params(mat, overrides);
            let thickness = designed.map(|d| d.thickness).unwrap_or_default();
            let crown_p = resolve_crown_params(mat, &thickness);
            let contacts = td.map(|t| t.contacts).unwrap_or_default();
            let margin_pts = designed
                .and_then(|d| d.margin.as_ref().map(|m| m.points.len()))
                .or_else(|| td.and_then(|t| t.margin.as_ref().map(Vec::len)))
                .unwrap_or(0);
            UnitStatus {
                tooth: u.tooth.code(),
                kind: u.kind.label().to_ascii_lowercase(),
                has_margin: margin_pts >= 3,
                margin_point_count: margin_pts,
                insertion_axis: td.and_then(|t| t.insertion_axis).map(|a| a.to_array()),
                has_inner_surface: designed.is_some_and(|d| d.inner_surface.is_some()),
                has_crown: designed.is_some_and(|d| d.crown.is_some()),
                cement_gap_mm: inner_p.cement_gap,
                seal_gap_mm: inner_p.seal_gap,
                seal_width_mm: inner_p.margin_seal_width,
                transition_width_mm: inner_p.transition_width,
                min_occlusal_thickness_mm: crown_p.min_occlusal,
                min_wall_thickness_mm: crown_p.min_wall,
                margin_thickness_mm: crown_p.margin_thickness,
                proximal_contact_mm: contacts.proximal_contact,
                occlusal_clearance_mm: contacts.occlusal_clearance,
            }
        })
        .collect();

    let scans = ScanRole::ALL
        .into_iter()
        .filter_map(|role| state.scans.get(&role))
        .map(|s| {
            let b = s.mesh.bounds();
            ScanInfo {
                role: scan_role_name(s.role).into(),
                path: s.path.display().to_string(),
                vertices: s.mesh.vertex_count(),
                triangles: s.mesh.triangle_count(),
                bounds_min_mm: b.map(|bb| bb.min.to_array()),
                bounds_max_mm: b.map(|bb| bb.max.to_array()),
                size_mm: b.map(|bb| bb.size().to_array()),
            }
        })
        .collect();

    let (done, total) = state.session.progress();
    CaseInfoOutput {
        name: state.case.name.clone(),
        material,
        tooth_library: state.library_path.as_ref().map(|p| p.display().to_string()),
        units,
        connectors: state
            .case
            .connectors
            .iter()
            .map(|c| [c.a.code(), c.b.code()])
            .collect(),
        scans,
        validation_issues: state
            .case
            .validate()
            .into_iter()
            .map(|i| i.to_string())
            .collect(),
        workflow_progress: [done, total],
    }
}

fn advance_past_step(session: &mut Session, target: StepId) {
    while let Some(cur) = session.current() {
        if cur.id > target {
            break;
        }
        let id = cur.id;
        if session.complete().is_err() {
            break;
        }
        if id == target {
            break;
        }
    }
}

fn step_id_name(id: StepId) -> &'static str {
    match id {
        StepId::Scans => "scans",
        StepId::Orient => "orient",
        StepId::Margin => "margin",
        StepId::InsertionAxis => "insertion_axis",
        StepId::InnerSurface => "inner_surface",
        StepId::Anatomy => "anatomy",
        StepId::PonticBase => "pontic_base",
        StepId::Occlusion => "occlusion",
        StepId::Sculpt => "sculpt",
        StepId::Connectors => "connectors",
        StepId::Thickness => "thickness",
        StepId::Finish => "finish",
    }
}

fn step_status_name(status: StepStatus) -> &'static str {
    match status {
        StepStatus::Pending => "pending",
        StepStatus::Active => "active",
        StepStatus::Done => "done",
        StepStatus::Skipped => "skipped",
    }
}

/// Ensures the planned workflow steps stay synchronized if a case's chart changes.
#[allow(dead_code)]
pub fn replan_session(state: &mut OpenCaseState) {
    state.session = state.session.replan(plan(&state.case));
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_case::JawFrame;
    use dentcraft_mesh::Bvh;

    /// Every preset the app offers can be chosen over MCP, by key and by its stored name (the
    /// name a saved case carries), and comes back as the same material.
    #[test]
    fn every_material_preset_parses_by_key_and_by_stored_name() {
        let presets = [
            ("zirconia", Material::zirconia()),
            ("zirconia_4y", Material::zirconia_4y()),
            ("zirconia_5y", Material::zirconia_5y()),
            ("lithium_disilicate", Material::lithium_disilicate()),
            ("printed_resin", Material::printed_resin()),
            ("pmma", Material::pmma()),
            ("wax", Material::wax()),
        ];
        for (key, preset) in presets {
            assert_eq!(parse_material(key), Ok(preset.clone()), "key {key}");
            assert_eq!(
                parse_material(&preset.name),
                Ok(preset.clone()),
                "name {}",
                preset.name
            );
        }
    }

    #[test]
    fn occlusal_for_flips_for_opposing_arch_and_handles_missing_arch_flag() {
        let lower_frame = JawFrame {
            origin: [0.0, 0.0, 0.0],
            occlusal: [0.0, 0.0, 1.0],
            forward: [0.0, 1.0, 0.0],
            upper: Some(false),
        };
        let t36 = Fdi::new(36).unwrap();
        let t16 = Fdi::new(16).unwrap();

        assert_eq!(occlusal_for(&lower_frame, &[t36, t16], Some(t36)), DVec3::Z);
        assert_eq!(
            occlusal_for(&lower_frame, &[t36, t16], Some(t16)),
            -DVec3::Z
        );
        assert_eq!(occlusal_for(&lower_frame, &[t36, t16], None), DVec3::Z);

        // Legacy frame with `upper: None` falls back to the first tooth's arch (or lower if empty).
        let legacy = JawFrame {
            upper: None,
            ..lower_frame
        };
        assert_eq!(occlusal_for(&legacy, &[t16, t36], Some(t16)), DVec3::Z);
        assert_eq!(occlusal_for(&legacy, &[t16, t36], Some(t36)), -DVec3::Z);
        assert_eq!(occlusal_for(&legacy, &[], Some(t36)), DVec3::Z);
        assert_eq!(occlusal_for(&legacy, &[], Some(t16)), -DVec3::Z);
    }

    #[test]
    fn region_seed_handles_degenerate_inputs_and_hits_open_patch() {
        let empty = TriMesh::default();
        let empty_bvh = Bvh::build(&empty);
        assert!(region_seed(&[], DVec3::Z, &empty_bvh, &empty).is_none());
        assert!(region_seed(&[DVec3::ZERO], DVec3::Z, &empty_bvh, &empty).is_none());

        // Zero-area and duplicate-vertex degenerate mesh produces no hit.
        let degen = TriMesh::new(vec![DVec3::ZERO, DVec3::ZERO, DVec3::X], vec![[0, 1, 2]]);
        let degen_bvh = Bvh::build(&degen);
        assert!(region_seed(&[DVec3::ZERO], DVec3::Z, &degen_bvh, &degen).is_none());

        // Valid open quad at z = 2.0 with duplicate vertices outside the patch.
        let patch = TriMesh::new(
            vec![
                DVec3::new(-2.0, -2.0, 2.0),
                DVec3::new(2.0, -2.0, 2.0),
                DVec3::new(2.0, 2.0, 2.0),
                DVec3::new(-2.0, 2.0, 2.0),
                DVec3::new(-2.0, -2.0, 2.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let patch_bvh = Bvh::build(&patch);
        let ring = [
            DVec3::new(-1.0, -1.0, 0.0),
            DVec3::new(1.0, -1.0, 0.0),
            DVec3::new(1.0, 1.0, 0.0),
            DVec3::new(-1.0, 1.0, 0.0),
        ];
        // Zero and non-finite axes return None cleanly.
        assert!(region_seed(&ring, DVec3::ZERO, &patch_bvh, &patch).is_none());
        assert!(region_seed(&ring, DVec3::NAN, &patch_bvh, &patch).is_none());

        let hit = region_seed(&ring, DVec3::Z, &patch_bvh, &patch).expect("ray hits patch");
        assert!((hit - DVec3::new(0.0, 0.0, 2.0)).length() < 1e-9, "{hit}");
    }

    #[test]
    fn margin_output_handles_empty_single_duplicate_and_closed_loops() {
        let t36 = Fdi::new(36).unwrap();

        let empty = Margin {
            vertices: vec![],
            points: vec![],
        };
        let out_empty = margin_output(t36, "detect", &empty, None);
        assert_eq!(out_empty.point_count, 0);
        assert_eq!(out_empty.perimeter_mm, 0.0);
        assert_eq!(out_empty.centroid_mm, [0.0, 0.0, 0.0]);

        let single = Margin {
            vertices: vec![0],
            points: vec![DVec3::new(1.0, 2.0, 3.0)],
        };
        let out_single = margin_output(t36, "trace", &single, None);
        assert_eq!(out_single.point_count, 1);
        assert_eq!(out_single.perimeter_mm, 0.0);
        assert_eq!(out_single.centroid_mm, [1.0, 2.0, 3.0]);

        let dup = Margin {
            vertices: vec![0, 0, 0],
            points: vec![DVec3::new(4.0, 5.0, 6.0); 3],
        };
        let out_dup = margin_output(t36, "follow", &dup, Some(DVec3::Z));
        assert_eq!(out_dup.point_count, 3);
        assert_eq!(out_dup.perimeter_mm, 0.0);
        assert_eq!(out_dup.centroid_mm, [4.0, 5.0, 6.0]);
        assert_eq!(out_dup.axis, Some([0.0, 0.0, 1.0]));

        let square = Margin {
            vertices: vec![0, 1, 2, 3],
            points: vec![
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(2.0, 2.0, 0.0),
                DVec3::new(0.0, 2.0, 0.0),
            ],
        };
        let out_sq = margin_output(t36, "follow", &square, None);
        assert!((out_sq.perimeter_mm - 8.0).abs() < 1e-9);
        assert_eq!(out_sq.centroid_mm, [1.0, 1.0, 0.0]);
    }

    #[test]
    fn lift_retry_covers_folds_and_thickness_budget_stops() {
        assert!(retries_with_lift(&DesignError::CrownIntersection));
        assert!(retries_with_lift(&DesignError::CrownThickness {
            deficit: 0.25,
            reason: "round limit",
        }));
        for limit in [
            CrownBuildLimit::Work { allowed: 1 },
            CrownBuildLimit::FaceSize,
            CrownBuildLimit::Displacement,
        ] {
            assert!(retries_with_lift(&DesignError::CrownBuildBudget {
                stage: "thickness correction",
                limit,
            }));
        }
        assert!(!retries_with_lift(&DesignError::InvalidCrownSurface));
        assert!(!retries_with_lift(&DesignError::UnsupportedCrownOutline));
        assert!(!retries_with_lift(&DesignError::CrownBuildBudget {
            stage: "thickness correction",
            limit: CrownBuildLimit::Time,
        }));
    }

    #[test]
    fn build_tooth_crown_lifts_library_tooth_to_clear_cervical_fold() {
        let mut die = dentcraft_design::prepared_stump(&dentcraft_design::StumpParams {
            base_radius: 3.4,
            top_radius: 2.8,
            height: 2.5,
            margin_height: 3.0,
            plate_half_width: 7.0,
            segments: 96,
            wall_steps: 12,
            ..Default::default()
        })
        .unwrap();
        let scallop = |p: &mut DVec3| {
            let r = (p.x * p.x + p.y * p.y).sqrt();
            if r > 1e-12 {
                let scale = (r / 3.4).min(1.0);
                p.z += 1.0 * (p.x / r) * scale;
            }
            if r > 3.4 + 1e-6 {
                p.z -= (r - 3.4) * 0.5;
            }
        };
        die.mesh.positions.iter_mut().for_each(scallop);
        die.margin.iter_mut().for_each(scallop);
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

        let (mut mesh, _) = dentcraft_design::synthetic::crown_template(3.4, 13.8, 64, 48).unwrap();
        for p in &mut mesh.positions {
            let flare = if p.z <= 0.46 {
                1.0 + 0.65 * (p.z / 0.46).clamp(0.0, 1.0)
            } else {
                let u = ((p.z - 0.46) / 4.04).clamp(0.0, 1.0);
                1.0 + 0.65 * (1.0 - u * u * (3.0 - 2.0 * u))
            };
            p.x *= flare;
            p.y *= flare;
        }
        let dir =
            std::env::temp_dir().join(format!("dentcraft-mcp-engine-lift-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("tooth35.stl"),
            dentcraft_io::write_stl_binary(&mesh),
        )
        .unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [ { "file": "tooth35.stl", "serves": [35], "occlusal": [0, 0, 1],
                "facial": [0, 1, 0], "cervical": [0, 3.4, 0] } ] }"#,
        )
        .unwrap();
        let lib = ToothLibrary::load(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let tooth = Fdi::new(35).unwrap();
        let crown_params = BuildParams::new(1.0, 0.6);
        let template = lib.crown(tooth, &ShapeParams::default()).unwrap().unwrap();
        let deep = original_size_placement(
            &inner,
            &template.mesh,
            &template.cervical,
            inner.axis,
            None,
            crown_params.min_occlusal,
        );
        let unlifted = build_crown(
            &inner,
            &template.mesh,
            &template.cervical,
            deep,
            &crown_params,
        );
        assert!(
            unlifted.as_ref().is_err_and(retries_with_lift),
            "fixture must fail at unlifted deep seating with a retryable fold/budget error, got {unlifted:?}"
        );

        let mut notes = Vec::new();
        let (_crown, source) = build_tooth_crown(
            tooth,
            &inner,
            &AnatomyDesign::default(),
            &crown_params,
            None,
            Some(&lib),
            &mut notes,
        )
        .unwrap();
        assert_eq!(
            source, "library",
            "lift retry should keep the library crown; notes: {notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n.contains("raised") && n.contains("cervical fold")),
            "expected lift note, got: {notes:?}"
        );
    }

    /// An open, ovoid molar-like dome (42 facial + 6 lingual cervical columns) with a lingual
    /// overhang just above the cervical line that the library's radial repair has to smooth.
    fn overhung_molar() -> dentcraft_mesh::TriMesh {
        let (rows, facial, lingual) = (10, 42, 6);
        let cols = facial + lingual;
        let (rx, ry, height) = (4.6, 4.8, 7.5);
        let angles: Vec<f64> =
            (0..facial)
                .map(|i| std::f64::consts::PI * i as f64 / facial as f64)
                .chain((0..lingual).map(|i| {
                    std::f64::consts::PI + std::f64::consts::PI * i as f64 / lingual as f64
                }))
                .collect();
        let mut positions = Vec::new();
        for r in 0..rows {
            let phi = std::f64::consts::FRAC_PI_2 * r as f64 / rows as f64;
            for &th in &angles {
                let ovoid = 1.0 + 0.12 * th.sin();
                positions.push(DVec3::new(
                    rx * ovoid * phi.cos() * th.cos(),
                    ry * phi.cos() * th.sin(),
                    height * phi.sin(),
                ));
            }
        }
        for c in 44..=46 {
            let base_z = positions[c].z;
            positions[cols + c].z = base_z - 1.15;
            positions[cols + c].y -= 0.2;
        }
        let top = positions.len() as u32;
        positions.push(DVec3::new(0.0, 0.0, height));
        let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
        let mut triangles = Vec::new();
        for c in 0..cols {
            for r in 0..rows - 1 {
                triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
                triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
            }
            triangles.push([v(rows - 1, c), v(rows - 1, c + 1), top]);
        }
        dentcraft_mesh::TriMesh::new(positions, triangles)
    }

    #[test]
    fn library_crown_reports_how_far_the_radial_repair_moved_it() {
        let dir = std::env::temp_dir().join(format!(
            "dentcraft-mcp-library-repair-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("molar16.stl"),
            dentcraft_io::write_stl_binary(&overhung_molar()),
        )
        .unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [
                { "file": "molar16.stl", "serves": [16], "occlusal": [0, 0, 1],
                  "facial": [0, 1, 0], "cervical": [0, 4.8, 0] }
            ] }"#,
        )
        .unwrap();
        let lib = ToothLibrary::load(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let lib = lib.unwrap();

        let die = dentcraft_design::prepared_stump(&dentcraft_design::StumpParams {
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
        let mut notes = Vec::new();
        let (_, source) = build_tooth_crown(
            Fdi::new(16).unwrap(),
            &inner,
            &AnatomyDesign::default(),
            &BuildParams::default(),
            Some(DVec3::Y),
            Some(&lib),
            &mut notes,
        )
        .unwrap();
        assert_eq!(source, "library", "fell back to parametric: {notes:?}");
        assert!(
            notes
                .iter()
                .any(|n| n.contains("smoothed locally") && n.contains("mm")),
            "repair amount missing from notes: {notes:?}"
        );
    }
}
