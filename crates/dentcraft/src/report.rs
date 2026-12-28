//! Builds a [`DesignReport`] from the open desktop session's case, live crowns, contact reports
//! and exported STL files.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use dentcraft_case::{
    Case, ContactDesign, DEFAULT_MARGIN_THICKNESS_MM, DesignReport, Fdi, MeshStats, QualityCheck,
    QualityReport, QualityStatus, ReportOptions, UnitReportExtras, mesh_quality_checks,
};
use dentcraft_design::{Crown, CrownReport};
use dentcraft_mesh::{Bvh, TriMesh};
use glam::DVec3;

use crate::anatomy_step::AnatomyStep;
use crate::contacts_step::{ContactParam, ContactReport, ContactsStep};
use crate::export_step::{ExportStep, Written};
use crate::objects::SceneObject;
use crate::pontic_step::{self, PonticStep};

/// Live session references needed to assemble a [`DesignReport`] from the app.
pub struct AppReportInput<'a> {
    pub case: &'a Case,
    pub doc_path: Option<&'a Path>,
    pub objects: &'a [SceneObject],
    pub anatomy: &'a AnatomyStep,
    pub pontic: &'a PonticStep,
    pub contacts: &'a ContactsStep,
    pub export: &'a ExportStep,
}

/// Computes [`MeshStats`] for a triangle mesh.
pub fn mesh_stats_from_tri_mesh(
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

/// Maximum distance (mm) from any point in `margin` to `mesh`, or `None` when either is empty.
pub fn margin_max_deviation(mesh: &TriMesh, margin: &[DVec3]) -> Option<f64> {
    if mesh.is_empty() || margin.is_empty() {
        return None;
    }
    let bvh = Bvh::build(mesh);
    let mut max_d = 0.0_f64;
    for &pt in margin {
        let hit = bvh.closest_point(mesh, pt)?;
        max_d = max_d.max(hit.distance);
    }
    Some(max_d)
}

/// Live measurements for one unit used to populate [`UnitReportExtras`].
pub struct LiveUnitInput<'a> {
    pub mesh: &'a TriMesh,
    pub file: Option<String>,
    pub file_bytes: Option<u64>,
    pub margin: Option<&'a [DVec3]>,
    pub crown_report: Option<CrownReport>,
    pub contact_report: Option<ContactReport>,
    pub contact_targets: ContactDesign,
    pub keep_min_thickness: bool,
    pub library: Option<String>,
}

/// Assembles mesh stats and quality checks for one unit from its live crown, contact report and
/// optional written STL file.
pub fn unit_extras_from_live(input: LiveUnitInput<'_>) -> UnitReportExtras {
    let LiveUnitInput {
        mesh,
        file,
        file_bytes,
        margin,
        crown_report,
        contact_report,
        contact_targets,
        keep_min_thickness,
        library,
    } = input;
    let stats = mesh_stats_from_tri_mesh(mesh, file, file_bytes);
    let margin_dev = margin.and_then(|m| margin_max_deviation(mesh, m));
    let mut checks = mesh_quality_checks(&stats, margin_dev);

    if let Some(cr) = crown_report {
        let limit = DEFAULT_MARGIN_THICKNESS_MM;
        let ok = cr.min_thickness + 1e-3 >= limit;
        let (status, detail) = if !ok {
            (
                QualityStatus::Fail,
                format!(
                    "Minimum outer clearance {:.3} mm (ledge limit {:.2} mm; thickened area {:.1} mm\u{b2}, max thickening {:.3} mm).",
                    cr.min_thickness, limit, cr.thickened_area, cr.max_thickening
                ),
            )
        } else if !keep_min_thickness {
            (
                QualityStatus::Warn,
                format!(
                    "Minimum thickness not enforced (minimum outer clearance {:.3} mm, ledge limit {:.2} mm).",
                    cr.min_thickness, limit
                ),
            )
        } else {
            (
                QualityStatus::Pass,
                format!(
                    "Minimum outer clearance {:.3} mm (ledge limit {:.2} mm; thickened area {:.1} mm\u{b2}, max thickening {:.3} mm).",
                    cr.min_thickness, limit, cr.thickened_area, cr.max_thickening
                ),
            )
        };
        checks.push(QualityCheck {
            id: "min_thickness".into(),
            name: "Outer cap minimum clearance".into(),
            status,
            measured: Some(cr.min_thickness),
            limit: Some(limit),
            unit: Some("mm".into()),
            detail,
        });
    }

    if let Some(report) = contact_report {
        let (status, detail) = if !keep_min_thickness {
            if report.thickness_ok {
                (
                    QualityStatus::Warn,
                    format!(
                        "Minimum thickness not enforced during contact adaptation ({:.1} mm\u{b2} moved).",
                        report.moved_area
                    ),
                )
            } else {
                (
                    QualityStatus::Fail,
                    format!(
                        "Crown is below the material minimum thickness after contact adaptation (minimum thickness not enforced; {:.1} mm\u{b2} moved).",
                        report.moved_area
                    ),
                )
            }
        } else if report.thickness_ok {
            (
                QualityStatus::Pass,
                format!(
                    "Material minimum thickness preserved during contact adaptation ({:.1} mm\u{b2} moved).",
                    report.moved_area
                ),
            )
        } else {
            (
                QualityStatus::Fail,
                "Contact adaptation reached the material minimum thickness limit.".into(),
            )
        };
        checks.push(QualityCheck {
            id: "contacts_thickness".into(),
            name: "Thickness after contact adaptation".into(),
            status,
            measured: None,
            limit: None,
            unit: None,
            detail,
        });
        if let Some(v) = report.mesial {
            let warn = ContactParam::Proximal.needs_review(v, contact_targets.proximal_contact);
            checks.push(QualityCheck {
                id: "proximal_contact_mesial".into(),
                name: "Mesial proximal contact".into(),
                status: if warn {
                    QualityStatus::Warn
                } else {
                    QualityStatus::Pass
                },
                measured: Some(v),
                limit: Some(contact_targets.proximal_contact),
                unit: Some("mm".into()),
                detail: format!(
                    "Measured {v:+.3} mm vs target {:+.3} mm.",
                    contact_targets.proximal_contact
                ),
            });
        }
        if let Some(v) = report.distal {
            let warn = ContactParam::Proximal.needs_review(v, contact_targets.proximal_contact);
            checks.push(QualityCheck {
                id: "proximal_contact_distal".into(),
                name: "Distal proximal contact".into(),
                status: if warn {
                    QualityStatus::Warn
                } else {
                    QualityStatus::Pass
                },
                measured: Some(v),
                limit: Some(contact_targets.proximal_contact),
                unit: Some("mm".into()),
                detail: format!(
                    "Measured {v:+.3} mm vs target {:+.3} mm.",
                    contact_targets.proximal_contact
                ),
            });
        }
        if let Some(v) = report.occlusal {
            let warn = ContactParam::Occlusal.needs_review(v, contact_targets.occlusal_clearance);
            checks.push(QualityCheck {
                id: "occlusal_contact".into(),
                name: "Occlusal clearance".into(),
                status: if warn {
                    QualityStatus::Warn
                } else {
                    QualityStatus::Pass
                },
                measured: Some(v),
                limit: Some(contact_targets.occlusal_clearance),
                unit: Some("mm".into()),
                detail: format!(
                    "Measured {v:+.3} mm vs target {:+.3} mm.",
                    contact_targets.occlusal_clearance
                ),
            });
        }
    }

    UnitReportExtras {
        library,
        mesh: Some(stats),
        quality_checks: Some(QualityReport::from_checks(checks)),
    }
}

fn exported_mesh_for(
    written: Option<&Written>,
    target_dir: &Path,
) -> Option<(TriMesh, String, u64)> {
    let written = written?;
    if written.path.parent() != Some(target_dir) || !written.path.is_file() {
        return None;
    }
    let mesh = dentcraft_io::load_mesh(&written.path).ok()?;
    let file = written
        .path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())?;
    Some((mesh, file, written.bytes))
}

/// Builds a [`DesignReport`] for the app's open case, using an exported STL in `target_dir` only
/// when it was written from the unit's current crown, and falling back to the live in-memory crown
/// otherwise.
pub fn build_app_report(input: &AppReportInput<'_>, target_dir: &Path) -> DesignReport {
    let fallback_case_id = input
        .doc_path
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty());

    let mut unit_extras: BTreeMap<Fdi, UnitReportExtras> = BTreeMap::new();
    for unit in &input.case.units {
        let tooth = unit.tooth;
        let design = input.case.design.teeth.get(&tooth);
        let margin = design.and_then(|t| t.margin.as_deref());
        let contact_targets = design.map(|t| t.contacts).unwrap_or_default();
        let keep_min_thickness = design.is_none_or(|t| t.anatomy.keep_min_thickness);
        let library = Some(input.anatomy.library_label_for(input.case, tooth));

        let anatomy_crown: Option<Arc<Crown>> = input.anatomy.crown(input.case, tooth);
        let from_anatomy = anatomy_crown.is_some();
        let base: Option<Arc<Crown>> = anatomy_crown.or_else(|| {
            let neighbours = pontic_step::neighbour_anchors(input.case, input.anatomy, tooth);
            input
                .pontic
                .crown(input.case, input.objects, tooth, &neighbours)
        });
        let adapted: Option<Arc<Crown>> = base
            .as_ref()
            .and_then(|b| input.contacts.adapted(input.case, input.objects, tooth, b));
        let contact_report = base
            .as_ref()
            .and_then(|b| input.contacts.report(input.case, input.objects, tooth, b));
        let live_crown = adapted.or(base);

        let extras = if let Some(crown) = live_crown {
            let crown_report = from_anatomy.then_some(crown.report);
            let exported = exported_mesh_for(input.export.written_for(tooth, &crown), target_dir);
            if let Some((mesh, file, bytes)) = exported {
                unit_extras_from_live(LiveUnitInput {
                    mesh: &mesh,
                    file: Some(file),
                    file_bytes: Some(bytes),
                    margin,
                    crown_report,
                    contact_report,
                    contact_targets,
                    keep_min_thickness,
                    library,
                })
            } else {
                unit_extras_from_live(LiveUnitInput {
                    mesh: &crown.mesh,
                    file: None,
                    file_bytes: None,
                    margin,
                    crown_report,
                    contact_report,
                    contact_targets,
                    keep_min_thickness,
                    library,
                })
            }
        } else {
            UnitReportExtras {
                library,
                mesh: None,
                quality_checks: None,
            }
        };
        unit_extras.insert(tooth, extras);
    }

    let options = ReportOptions {
        fallback_case_id,
        patient_name: None,
        unit_extras,
        ..Default::default()
    };
    DesignReport::from_case(input.case, &options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_case::{Material, RestorationKind};
    use dentcraft_design::synthetic::crown_template;
    use dentcraft_design::{
        AdaptParams, CrownParams, InnerSurfaceParams, StumpParams, adapt_to_neighbours,
        auto_placement, build_crown, inner_surface, prepared_stump,
    };

    fn test_crown_and_margin() -> (Crown, Vec<DVec3>) {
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
        let crown = build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap();
        (crown, die.margin)
    }

    #[test]
    fn live_crown_produces_mesh_stats_quality_checks_and_round_tripping_json() {
        let (crown, margin) = test_crown_and_margin();
        let tooth = Fdi::new(36).unwrap();
        let mut case = Case::new("Synth-36");
        case.material = Material::zirconia();
        case.set_unit(tooth, RestorationKind::Crown);
        let d = case.design.teeth.entry(tooth).or_default();
        d.margin = Some(margin.clone());
        d.insertion_axis = Some(DVec3::Z);
        d.inner_surface.cement_gap = Some(0.055);
        d.contacts.proximal_contact = -0.02;
        d.contacts.occlusal_clearance = 0.0;

        let contact_report = ContactReport {
            mesial: Some(-0.0195),
            distal: Some(-0.0205),
            occlusal: Some(0.01),
            moved_area: 14.5,
            thickness_ok: true,
            fold_shortfall: None,
        };
        let extras = unit_extras_from_live(LiveUnitInput {
            mesh: &crown.mesh,
            file: Some("Synth-36_36_crown.stl".into()),
            file_bytes: Some(50_000),
            margin: Some(&margin),
            crown_report: Some(crown.report),
            contact_report: Some(contact_report),
            contact_targets: d.contacts,
            keep_min_thickness: true,
            library: Some("DentCraft parametric".into()),
        });
        let mut options = ReportOptions {
            generated_at: Some("2026-12-16T21:00:00Z".into()),
            ..Default::default()
        };
        options.unit_extras.insert(tooth, extras);

        let report = DesignReport::from_case(&case, &options);
        let json = report.to_json();
        let parsed = DesignReport::from_json(&json).unwrap();
        // `dentcraft-case` enables serde_json's `float_roundtrip`, so every f64 reloads exactly.
        assert_eq!(parsed.format, report.format);
        assert_eq!(parsed.schema_version, report.schema_version);
        assert_eq!(parsed.case_id, report.case_id);
        assert_eq!(parsed.patient_name, report.patient_name);
        assert_eq!(parsed.generated_at, report.generated_at);
        assert_eq!(parsed.dentcraft_version, report.dentcraft_version);
        assert_eq!(parsed.material, report.material);
        assert_eq!(parsed.units.len(), 1);
        assert_eq!(parsed.units[0].tooth, report.units[0].tooth);
        assert_eq!(parsed.units[0].kind, report.units[0].kind);
        assert_eq!(parsed.units[0].material, report.units[0].material);
        assert_eq!(parsed.units[0].parameters, report.units[0].parameters);
        assert_eq!(
            parsed.units[0].quality_checks,
            report.units[0].quality_checks
        );
        assert_eq!(DesignReport::from_json(&parsed.to_json()).unwrap(), parsed);

        let u = &parsed.units[0];
        let mesh = u.mesh.as_ref().unwrap();
        let orig_mesh = report.units[0].mesh.as_ref().unwrap();
        assert_eq!(mesh.file, orig_mesh.file);
        assert_eq!(mesh.triangles, orig_mesh.triangles);
        assert_eq!(mesh.vertices, orig_mesh.vertices);
        assert_eq!(mesh.closed, orig_mesh.closed);
        assert_eq!(mesh.components, orig_mesh.components);
        assert_eq!(mesh.boundary_loops, orig_mesh.boundary_loops);
        assert_eq!(mesh.non_manifold_edges, orig_mesh.non_manifold_edges);
        assert_eq!(mesh.consistently_oriented, orig_mesh.consistently_oriented);
        assert_eq!(mesh.file_bytes, orig_mesh.file_bytes);
        assert!((mesh.surface_area_mm2 - orig_mesh.surface_area_mm2).abs() < 1e-12);
        assert!((mesh.volume_mm3.unwrap() - orig_mesh.volume_mm3.unwrap()).abs() < 1e-12);
        for (a, b) in [
            (
                mesh.bounds_min_mm.unwrap(),
                orig_mesh.bounds_min_mm.unwrap(),
            ),
            (
                mesh.bounds_max_mm.unwrap(),
                orig_mesh.bounds_max_mm.unwrap(),
            ),
            (mesh.size_mm.unwrap(), orig_mesh.size_mm.unwrap()),
        ] {
            for (x, y) in a.into_iter().zip(b) {
                assert!((x - y).abs() < 1e-12, "{a:?} vs {b:?}");
            }
        }
        assert!(mesh.closed);
        assert!(mesh.triangles > 0);
        assert!(mesh.volume_mm3.unwrap() > 0.0);
        assert!(mesh.size_mm.is_some());

        let q = u.quality_checks.as_ref().unwrap();
        assert_eq!(q.status, QualityStatus::Pass);
        for expected_id in [
            "watertight",
            "manifold",
            "orientation",
            "positive_volume",
            "components",
            "margin_fit",
            "min_thickness",
            "contacts_thickness",
            "proximal_contact_mesial",
            "proximal_contact_distal",
            "occlusal_contact",
        ] {
            assert!(
                q.checks.iter().any(|c| c.id == expected_id),
                "missing check {expected_id}"
            );
        }
    }

    #[test]
    fn report_after_design_edit_uses_live_crown_not_stale_stl() {
        use crate::anatomy_step::LibrarySource;
        use crate::export_step::PlanItem;

        let dir =
            std::env::temp_dir().join(format!("dentcraft-app-report-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (crown_v1, margin) = test_crown_and_margin();
        let crown_v1 = Arc::new(crown_v1);
        let tooth = Fdi::new(36).unwrap();
        let mut case = Case::new("Edit-36");
        case.set_unit(tooth, RestorationKind::Crown);
        let d = case.design.teeth.entry(tooth).or_default();
        d.margin = Some(margin.clone());
        d.insertion_axis = Some(DVec3::Z);

        let mut anatomy = AnatomyStep::new(None, LibrarySource::default());
        anatomy.set_built_for_test(&case, tooth, crown_v1.clone(), false);
        let pontic = PonticStep::new(None);
        let contacts = ContactsStep::new(None);
        let mut export = ExportStep::new(None);
        export.simplify = true;
        export.start(
            dir.clone(),
            &case,
            &[PlanItem {
                tooth,
                kind: RestorationKind::Crown,
                crown: Some(crown_v1.clone()),
            }],
        );
        while export.busy() {
            export.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let written = export.written_for(tooth, &crown_v1).unwrap().clone();
        assert!(written.triangles < crown_v1.mesh.triangle_count());

        // Before any design edit, the report uses the exported STL in the same folder.
        let before = build_app_report(
            &AppReportInput {
                case: &case,
                doc_path: None,
                objects: &[],
                anatomy: &anatomy,
                pontic: &pontic,
                contacts: &contacts,
                export: &export,
            },
            &dir,
        );
        let before_mesh = before.units[0].mesh.as_ref().unwrap();
        assert_eq!(before_mesh.file.as_deref(), Some("Edit-36_36_crown.stl"));
        assert_eq!(before_mesh.file_bytes, Some(written.bytes));
        assert_eq!(before_mesh.triangles, written.triangles);

        // After a design edit (before the new crown finishes building), the stale STL must not be
        // paired with the edited parameters.
        case.design
            .teeth
            .entry(tooth)
            .or_default()
            .anatomy
            .cusp_height = 0.8;
        let pending = build_app_report(
            &AppReportInput {
                case: &case,
                doc_path: None,
                objects: &[],
                anatomy: &anatomy,
                pontic: &pontic,
                contacts: &contacts,
                export: &export,
            },
            &dir,
        );
        assert_eq!(pending.units[0].parameters.anatomy.cusp_height_scale, 0.8);
        assert_eq!(pending.units[0].mesh, None);
        assert_eq!(pending.units[0].quality_checks, None);

        // Once the edited crown is built, the report describes the new live crown with file: None
        // rather than loading the stale STL left in the export folder.
        let crown_v2 = Arc::new(test_crown_and_margin().0);
        anatomy.set_built_for_test(&case, tooth, crown_v2.clone(), false);
        let after = build_app_report(
            &AppReportInput {
                case: &case,
                doc_path: None,
                objects: &[],
                anatomy: &anatomy,
                pontic: &pontic,
                contacts: &contacts,
                export: &export,
            },
            &dir,
        );
        let after_mesh = after.units[0].mesh.as_ref().unwrap();
        assert_eq!(after_mesh.file, None);
        assert_eq!(after_mesh.file_bytes, None);
        assert_eq!(after_mesh.triangles, crown_v2.mesh.triangle_count());
        assert_ne!(after_mesh.triangles, written.triangles);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn report_credits_tooth_library_only_for_served_teeth() {
        use crate::anatomy_step::{LibrarySource, PARAMETRIC_LIBRARY_LABEL};

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-app-report-molars-lib-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Build a minimal valid open dome STL for a molars-only library serving 36.
        let (rows, cols) = (10, 40);
        let mut positions = Vec::new();
        for r in 0..rows {
            let phi = std::f64::consts::FRAC_PI_2 * r as f64 / rows as f64;
            for c in 0..cols {
                let th = std::f64::consts::TAU * c as f64 / cols as f64;
                positions.push(DVec3::new(
                    3.5 * phi.cos() * th.cos(),
                    4.5 * phi.cos() * th.sin(),
                    7.0 * phi.sin(),
                ));
            }
        }
        let top = positions.len() as u32;
        positions.push(DVec3::new(0.0, 0.0, 7.0));
        let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
        let mut triangles = Vec::new();
        for c in 0..cols {
            for r in 0..rows - 1 {
                triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
                triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
            }
            triangles.push([v(rows - 1, c), v(rows - 1, c + 1), top]);
        }
        let dome = TriMesh::new(positions, triangles);
        std::fs::write(dir.join("molar.stl"), dentcraft_io::write_stl_binary(&dome)).unwrap();
        std::fs::write(
            dir.join("library.json"),
            r#"{ "teeth": [ { "file": "molar.stl", "serves": [36], "occlusal": [0, 0, 1],
                "facial": [0, 1, 0], "cervical": [0, 4.5, 0] } ] }"#,
        )
        .unwrap();

        let lib_name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let source = LibrarySource::load(Some(&dir));
        let mut anatomy = AnatomyStep::new(None, source);
        let pontic = PonticStep::new(None);
        let contacts = ContactsStep::new(None);
        let export = ExportStep::new(None);

        let t14 = Fdi::new(14).unwrap();
        let t36 = Fdi::new(36).unwrap();
        let mut case = Case::new("Molar-Lib-Case");
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t36, RestorationKind::Crown);

        let report = build_app_report(
            &AppReportInput {
                case: &case,
                doc_path: None,
                objects: &[],
                anatomy: &anatomy,
                pontic: &pontic,
                contacts: &contacts,
                export: &export,
            },
            &dir,
        );
        let u14 = report.units.iter().find(|u| u.tooth == t14).unwrap();
        let u36 = report.units.iter().find(|u| u.tooth == t36).unwrap();
        assert_eq!(
            u14.parameters.anatomy.library.as_deref(),
            Some(PARAMETRIC_LIBRARY_LABEL)
        );
        assert_eq!(
            u36.parameters.anatomy.library.as_deref(),
            Some(lib_name.as_str())
        );

        // If a served tooth fell back to parametric during fitting, report parametric for it too.
        let crown = Arc::new(test_crown_and_margin().0);
        anatomy.set_built_for_test(&case, t36, crown, false);
        let fallback_report = build_app_report(
            &AppReportInput {
                case: &case,
                doc_path: None,
                objects: &[],
                anatomy: &anatomy,
                pontic: &pontic,
                contacts: &contacts,
                export: &export,
            },
            &dir,
        );
        let u36_fb = fallback_report
            .units
            .iter()
            .find(|u| u.tooth == t36)
            .unwrap();
        assert_eq!(
            u36_fb.parameters.anatomy.library.as_deref(),
            Some(PARAMETRIC_LIBRARY_LABEL)
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn thin_crown_with_keep_min_thickness_off_does_not_pass_report() {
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
        let mut placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        placement.scale.x *= 1.35;
        placement.scale.y *= 1.35;
        placement.scale.z *= 1.06;

        let tooth = Fdi::new(36).unwrap();
        let mut case = Case::new("Thin-Lithium-36");
        case.material = Material::lithium_disilicate();
        case.set_unit(tooth, RestorationKind::Crown);
        let d = case.design.teeth.entry(tooth).or_default();
        d.margin = Some(die.margin.clone());
        d.insertion_axis = Some(die.axis);
        d.anatomy.keep_min_thickness = false;
        let contact_targets = d.contacts;

        let mut params = CrownParams::new(
            case.material.min_occlusal_thickness,
            case.material.min_wall_thickness,
        );
        params.keep_min_thickness = false;
        let mut crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
        assert!(
            crown.report.min_thickness + 1e-3 >= DEFAULT_MARGIN_THICKNESS_MM
                && crown.report.min_thickness < case.material.min_wall_thickness - 0.1,
            "fixture must clear the ledge while staying below lithium disilicate minimum: {:?}",
            crown.report
        );

        let adapt = adapt_to_neighbours(
            &mut crown,
            &inner,
            &params,
            &AdaptParams::default(),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(
            !adapt.thickness_ok,
            "thin crown below material minimum must not report thickness_ok"
        );

        let contact_report = ContactReport {
            mesial: adapt.mesial_contact,
            distal: adapt.distal_contact,
            occlusal: adapt.min_occlusal_distance,
            moved_area: adapt.moved_area,
            thickness_ok: adapt.thickness_ok,
            fold_shortfall: adapt.fold_shortfall,
        };
        let extras = unit_extras_from_live(LiveUnitInput {
            mesh: &crown.mesh,
            file: None,
            file_bytes: None,
            margin: Some(&die.margin),
            crown_report: Some(crown.report),
            contact_report: Some(contact_report),
            contact_targets,
            keep_min_thickness: false,
            library: Some("DentCraft parametric".into()),
        });
        let mut options = ReportOptions {
            generated_at: Some("2026-12-25T13:00:00Z".into()),
            ..Default::default()
        };
        options.unit_extras.insert(tooth, extras);

        let report = DesignReport::from_case(&case, &options);
        let u = &report.units[0];
        assert!(!u.parameters.anatomy.keep_min_thickness);
        let q = u.quality_checks.as_ref().unwrap();
        assert_ne!(q.status, QualityStatus::Pass);
        assert_eq!(q.status, QualityStatus::Fail);

        let contacts_check = q
            .checks
            .iter()
            .find(|c| c.id == "contacts_thickness")
            .unwrap();
        assert_eq!(contacts_check.status, QualityStatus::Fail);
        assert!(!contacts_check.detail.contains("preserved"));

        let min_check = q.checks.iter().find(|c| c.id == "min_thickness").unwrap();
        assert_eq!(min_check.status, QualityStatus::Warn);

        let parsed = DesignReport::from_json(&report.to_json()).unwrap();
        assert!(!parsed.units[0].parameters.anatomy.keep_min_thickness);
        let html = report.to_html();
        assert!(html.contains("Keep minimum thickness"), "{html}");
        assert!(html.contains(">Off<"), "{html}");

        // Even when a crown happens to satisfy material minimums (thickness_ok == true) or
        // has no contact report, keep_min_thickness == false still warns instead of passing.
        let warn_extras = unit_extras_from_live(LiveUnitInput {
            mesh: &crown.mesh,
            file: None,
            file_bytes: None,
            margin: Some(&die.margin),
            crown_report: Some(crown.report),
            contact_report: Some(ContactReport {
                thickness_ok: true,
                ..contact_report
            }),
            contact_targets,
            keep_min_thickness: false,
            library: Some("DentCraft parametric".into()),
        });
        let warn_q = warn_extras.quality_checks.unwrap();
        assert_eq!(warn_q.status, QualityStatus::Warn);
        assert_eq!(
            warn_q
                .checks
                .iter()
                .find(|c| c.id == "contacts_thickness")
                .unwrap()
                .status,
            QualityStatus::Warn
        );

        let unadapted_extras = unit_extras_from_live(LiveUnitInput {
            mesh: &crown.mesh,
            file: None,
            file_bytes: None,
            margin: Some(&die.margin),
            crown_report: Some(crown.report),
            contact_report: None,
            contact_targets,
            keep_min_thickness: false,
            library: Some("DentCraft parametric".into()),
        });
        assert_eq!(
            unadapted_extras.quality_checks.unwrap().status,
            QualityStatus::Warn
        );
    }

    #[test]
    fn report_includes_pontic_mesh_and_exported_file() {
        use std::path::PathBuf;

        use dentcraft_case::ScanRole;
        use dentcraft_render::{MeshData, MeshId};

        use crate::anatomy_step::LibrarySource;
        use crate::export_step::PlanItem;
        use crate::loader::Loaded;
        use crate::objects::{ObjectState, STONE};

        fn box_mesh(min: DVec3, max: DVec3) -> TriMesh {
            let positions = (0..8)
                .map(|i| {
                    DVec3::new(
                        if i & 1 == 0 { min.x } else { max.x },
                        if (i >> 1) & 1 == 0 { min.y } else { max.y },
                        if (i >> 2) & 1 == 0 { min.z } else { max.z },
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

        let dir = std::env::temp_dir().join(format!(
            "dentcraft-app-report-pontic-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let jaw = TriMesh::new(
            vec![
                DVec3::new(-20.0, -20.0, 0.0),
                DVec3::new(20.0, -20.0, 0.0),
                DVec3::new(20.0, 20.0, 0.0),
                DVec3::new(-20.0, 20.0, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let objects = vec![SceneObject {
            id: MeshId(1),
            name: "upper".to_owned(),
            path: PathBuf::from("upper.stl"),
            role: ScanRole::Upper,
            color: STONE,
            visible: true,
            opacity: 1.0,
            auto_hidden: false,
            state: ObjectState::Ready(Box::new(Loaded {
                bvh: Bvh::build(&jaw),
                render: Arc::new(MeshData::from_mesh(&jaw)),
                collapsed_dropped: 0,
                mesh: jaw,
            })),
        }];

        let t14 = Fdi::new(14).unwrap();
        let t15 = Fdi::new(15).unwrap();
        let t16 = Fdi::new(16).unwrap();
        let mut case = Case::new("Bridge-15");
        case.set_unit(t14, RestorationKind::Crown);
        case.set_unit(t15, RestorationKind::Pontic);
        case.set_unit(t16, RestorationKind::Crown);

        let crown_14 = Arc::new(Crown {
            mesh: box_mesh(DVec3::new(-9.0, -3.0, 1.0), DVec3::new(-3.0, 3.0, 7.0)),
            margin_vertices: Vec::new(),
            radial_pole: DVec3::ZERO,
            report: CrownReport {
                min_thickness: 0.6,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let crown_16 = Arc::new(Crown {
            mesh: box_mesh(DVec3::new(3.0, -3.0, 1.0), DVec3::new(9.0, 3.0, 7.0)),
            margin_vertices: Vec::new(),
            radial_pole: DVec3::ZERO,
            report: CrownReport {
                min_thickness: 0.6,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });
        let pontic_15 = Arc::new(Crown {
            mesh: box_mesh(DVec3::new(-3.5, -3.0, 0.5), DVec3::new(3.5, 3.0, 7.0)),
            margin_vertices: Vec::new(),
            radial_pole: DVec3::ZERO,
            report: CrownReport {
                min_thickness: 0.0,
                thickened_area: 0.0,
                max_thickening: 0.0,
            },
        });

        let mut anatomy = AnatomyStep::new(None, LibrarySource::default());
        anatomy.set_built_for_test(&case, t14, crown_14.clone(), false);
        anatomy.set_built_for_test(&case, t16, crown_16.clone(), false);
        let mut pontic = PonticStep::new(None);
        let neighbours = pontic_step::neighbour_anchors(&case, &anatomy, t15);
        pontic.set_built_for_test(&case, &objects, t15, &neighbours, pontic_15.clone());
        let contacts = ContactsStep::new(None);

        let mut export = ExportStep::new(None);
        export.start(
            dir.clone(),
            &case,
            &[
                PlanItem {
                    tooth: t14,
                    kind: RestorationKind::Crown,
                    crown: Some(crown_14),
                },
                PlanItem {
                    tooth: t15,
                    kind: RestorationKind::Pontic,
                    crown: Some(pontic_15.clone()),
                },
                PlanItem {
                    tooth: t16,
                    kind: RestorationKind::Crown,
                    crown: Some(crown_16),
                },
            ],
        );
        while export.busy() {
            export.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let written = export.written_for(t15, &pontic_15).unwrap().clone();

        let report = build_app_report(
            &AppReportInput {
                case: &case,
                doc_path: None,
                objects: &objects,
                anatomy: &anatomy,
                pontic: &pontic,
                contacts: &contacts,
                export: &export,
            },
            &dir,
        );
        let u15 = report.units.iter().find(|u| u.tooth == t15).unwrap();
        let mesh = u15
            .mesh
            .as_ref()
            .expect("pontic unit must include mesh stats");
        assert_eq!(mesh.file.as_deref(), Some("Bridge-15_15_pontic.stl"));
        assert_eq!(mesh.file_bytes, Some(written.bytes));
        assert_eq!(mesh.triangles, written.triangles);
        assert!(mesh.closed);
        let checks = u15
            .quality_checks
            .as_ref()
            .expect("pontic unit must include mesh quality checks");
        assert_eq!(checks.status, QualityStatus::Pass);

        // In another target folder (no exported STL there), the report still uses the live pontic.
        let other_dir = dir.join("other");
        let live_report = build_app_report(
            &AppReportInput {
                case: &case,
                doc_path: None,
                objects: &objects,
                anatomy: &anatomy,
                pontic: &pontic,
                contacts: &contacts,
                export: &export,
            },
            &other_dir,
        );
        let live_u15 = live_report.units.iter().find(|u| u.tooth == t15).unwrap();
        let live_mesh = live_u15
            .mesh
            .as_ref()
            .expect("pontic unit must include live mesh stats");
        assert_eq!(live_mesh.file, None);
        assert_eq!(live_mesh.triangles, pontic_15.mesh.triangle_count());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
