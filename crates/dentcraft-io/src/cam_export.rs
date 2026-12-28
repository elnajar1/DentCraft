//! Multi-case ZIP export with open JSON sidecar metadata and optional `+Z` CAM orientation.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use dentcraft_case::{AnatomyDesign, Case, ContactDesign, Fdi, Material, RestorationKind};
use dentcraft_mesh::TriMesh;
use glam::{DQuat, DVec3};
use serde::{Deserialize, Serialize};

use crate::{IoError, ZipWriter, write_stl_binary};

/// Format identifier stored in every exported JSON sidecar.
pub const EXPORT_METADATA_FORMAT: &str = "dentcraft-export";
/// Version of the open JSON sidecar schema.
pub const EXPORT_METADATA_VERSION: u32 = 1;
/// Workspace version embedded in exported metadata.
pub const DENTCRAFT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default seal gap (mm) when no per-tooth override is stored (matches `InnerSurfaceParams`).
const DEFAULT_SEAL_GAP_MM: f64 = 0.0;
/// Default transition width (mm) when no per-tooth override is stored.
const DEFAULT_TRANSITION_WIDTH_MM: f64 = 0.5;

/// Makes a case name safe for file and ZIP folder names: letters and digits (any script), `-` and
/// `_` stay; runs of anything else become one `_`. An empty result becomes `"case"`.
pub fn sanitize_name(name: &str) -> String {
    dentcraft_case::sanitize_case_filename(name)
}

/// File stem (without extension) for a single restoration unit: `<case>_<FDI>_<kind>`.
pub fn unit_file_stem(case_name: &str, tooth: Fdi, kind: RestorationKind) -> String {
    format!(
        "{}_{tooth}_{}",
        sanitize_name(case_name),
        kind.label().to_lowercase()
    )
}

/// Proper rigid rotation (determinant `+1`) that maps `axis` onto `+Z` (`(0, 0, 1)`).
///
/// Degenerate (zero or non-finite) axes return the identity rotation. An axis pointing along `-Z`
/// rotates 180 degrees about `+X`, preserving right-handed triangle winding and signed volume.
pub fn rotation_to_plus_z(axis: DVec3) -> DQuat {
    let Some(unit) = axis.try_normalize() else {
        return DQuat::IDENTITY;
    };
    let dot = unit.dot(DVec3::Z);
    if dot >= 1.0 - 1e-12 {
        DQuat::IDENTITY
    } else if dot <= -1.0 + 1e-12 {
        DQuat::from_rotation_x(std::f64::consts::PI)
    } else {
        DQuat::from_rotation_arc(unit, DVec3::Z)
    }
}

/// Returns a copy of `mesh` with every vertex rotated by `rotation`.
pub fn rotate_mesh(mesh: &TriMesh, rotation: DQuat) -> TriMesh {
    if rotation == DQuat::IDENTITY {
        return mesh.clone();
    }
    let positions = mesh.positions.iter().map(|&p| rotation * p).collect();
    TriMesh::new(positions, mesh.triangles.clone())
}

/// Resolved design parameters stored in the open JSON sidecar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportParameters {
    pub cement_gap_mm: f64,
    pub seal_gap_mm: f64,
    pub seal_width_mm: f64,
    pub transition_width_mm: f64,
    pub min_occlusal_thickness_mm: f64,
    pub min_wall_thickness_mm: f64,
    pub min_connector_area_mm2: f64,
    pub anatomy: AnatomyDesign,
    /// The contact targets of the design.
    pub contacts: ContactDesign,
    /// Why the mesh was not adapted to `contacts`, when that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contacts_not_applied: Option<String>,
    pub simplified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_simplify_error_mm: Option<f64>,
}

impl ExportParameters {
    /// Resolves the effective design parameters of `tooth` in `case`.
    pub fn from_case(
        case: &Case,
        tooth: Fdi,
        simplified: bool,
        max_simplify_error_mm: Option<f64>,
    ) -> Self {
        let td = case.design.teeth.get(&tooth);
        let overrides = td.map(|t| t.inner_surface).unwrap_or_default();
        let anatomy = td.map(|t| t.anatomy).unwrap_or_default();
        let contacts = td.map(|t| t.contacts.clone()).unwrap_or_default();
        Self {
            cement_gap_mm: overrides.cement_gap.unwrap_or(case.material.cement_gap),
            seal_gap_mm: overrides.seal_gap.unwrap_or(DEFAULT_SEAL_GAP_MM),
            seal_width_mm: overrides
                .seal_width
                .unwrap_or(case.material.margin_seal_width),
            transition_width_mm: overrides
                .transition_width
                .unwrap_or(DEFAULT_TRANSITION_WIDTH_MM),
            min_occlusal_thickness_mm: case.material.min_occlusal_thickness,
            min_wall_thickness_mm: case.material.min_wall_thickness,
            min_connector_area_mm2: case.material.min_connector_area,
            anatomy,
            contacts,
            contacts_not_applied: None,
            simplified,
            max_simplify_error_mm: simplified.then_some(max_simplify_error_mm).flatten(),
        }
    }
}

/// Per-tooth details inside an [`ExportMetadata`] sidecar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportUnitInfo {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    pub parameters: ExportParameters,
    /// Optional closed margin curve in the exported STL's coordinate frame, in millimetres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_mm: Option<Vec<[f64; 3]>>,
}

/// Open JSON construction metadata written beside each exported STL mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportMetadata {
    pub format: String,
    pub format_version: u32,
    pub dentcraft_version: String,
    pub case_name: String,
    /// FDI tooth number for this unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooth: Option<Fdi>,
    /// All FDI tooth numbers in this mesh (length 1 for a single unit).
    pub teeth: Vec<Fdi>,
    /// Restoration kind (`"crown"`, `"coping"`, `"inlay"`, `"onlay"`, `"veneer"`).
    pub kind: String,
    /// Ordered FDI tooth numbers of the connected bridge this unit belongs to, when part of a
    /// multi-unit bridge. Units are still exported as separate STLs until connector and pontic
    /// geometry exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge: Option<Vec<Fdi>>,
    pub material: Material,
    /// Unit insertion axis `[x, y, z]` in the exported STL's coordinate frame.
    /// Equals `[0.0, 0.0, 1.0]` when exported with `--axis-z` / CAM `+Z` alignment.
    pub insertion_axis: [f64; 3],
    /// Whether the mesh (and margin coordinates) were rotated so the insertion axis is `+Z`.
    pub axis_aligned_z: bool,
    /// Original unit insertion axis in scan coordinates before `+Z` alignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_insertion_axis: Option<[f64; 3]>,
    /// Resolved design parameters of this unit.
    pub parameters: ExportParameters,
    /// Per-tooth kind, resolved parameters and optional margin polyline.
    pub units: Vec<ExportUnitInfo>,
    /// Companion STL filename in the same folder.
    pub mesh_file: String,
}

impl ExportMetadata {
    /// Parses a JSON sidecar from UTF-8 bytes.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(bytes).map_err(|e| e.to_string())
    }
}

/// One built restoration unit ready to be packaged into a ZIP archive.
#[derive(Clone, Debug)]
pub struct ExportUnitMesh {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    pub mesh: TriMesh,
    pub insertion_axis: DVec3,
    pub parameters: ExportParameters,
    pub margin: Option<Vec<DVec3>>,
}

/// One unit of a case that was skipped during export (for example a pontic without geometry or a
/// prepared unit without a built crown).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSkippedUnit {
    pub case_name: String,
    pub tooth: Fdi,
    pub kind: RestorationKind,
    pub reason: String,
}

/// One ready case (its metadata, bridge groupings, built unit meshes and skipped units) to include
/// in a ZIP archive.
#[derive(Clone, Debug)]
pub struct ExportCasePackage {
    pub case_name: String,
    pub material: Material,
    /// Connected unit groups along the arch (from `Case::bridges()`). Any group with more than
    /// one tooth is recorded in each member unit's JSON `bridge` field; each unit is exported as
    /// its own STL until connector and pontic geometry exist.
    pub bridges: Vec<Vec<Fdi>>,
    pub units: Vec<ExportUnitMesh>,
    /// Units of this case that were not exported (pontics, units without a crown/margin).
    pub skipped: Vec<ExportSkippedUnit>,
}

/// Options controlling ZIP archive generation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportZipOptions {
    /// Rotate each exported mesh so its insertion axis aligns with `+Z` (`(0, 0, 1)`).
    pub axis_z: bool,
}

/// One STL + JSON pair written into a ZIP archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportZipEntry {
    /// Index of the source [`ExportCasePackage`] in the slice passed to [`build_export_zip`].
    pub case_index: usize,
    pub stl_path: String,
    pub json_path: String,
    pub teeth: Vec<Fdi>,
    pub triangles: usize,
    pub stl_bytes: usize,
    pub json_bytes: usize,
}

/// Summary of a written ZIP export archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportZipReport {
    pub entries: Vec<ExportZipEntry>,
    pub skipped: Vec<ExportSkippedUnit>,
    pub warnings: Vec<String>,
    pub zip_bytes: usize,
}

/// Packages one or more ready cases into an in-memory ZIP archive containing per-unit binary STLs
/// and companion open JSON sidecars.
pub fn build_export_zip(
    cases: &[ExportCasePackage],
    options: ExportZipOptions,
) -> Result<(Vec<u8>, ExportZipReport), String> {
    if cases.is_empty() {
        return Err("no cases to export".into());
    }
    let multi_case = cases.len() > 1;
    let mut writer = ZipWriter::new();
    let mut used_folders: HashSet<String> = HashSet::new();
    let mut entries = Vec::new();
    let mut all_skipped = Vec::new();
    let mut warnings = Vec::new();

    for (case_index, case) in cases.iter().enumerate() {
        let folder_prefix = if multi_case {
            let base = sanitize_name(&case.case_name);
            let folder = unique_name(&base, &mut used_folders);
            format!("{folder}/")
        } else {
            String::new()
        };

        let mut bridge_by_tooth: BTreeMap<Fdi, Vec<Fdi>> = BTreeMap::new();
        for group in &case.bridges {
            if group.len() > 1 {
                for &tooth in group {
                    bridge_by_tooth.insert(tooth, group.clone());
                }
            }
        }

        let mut ordered_units: Vec<&ExportUnitMesh> = case.units.iter().collect();
        ordered_units.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));

        let mut used_stems: HashSet<String> = HashSet::new();
        for unit in ordered_units {
            let bridge = bridge_by_tooth.get(&unit.tooth).cloned();
            let base_stem = unit_file_stem(&case.case_name, unit.tooth, unit.kind);
            let stem = unique_name(&base_stem, &mut used_stems);
            let (stl_name, json_name, stl_bytes, json_bytes, triangles) = encode_export_unit(
                &case.case_name,
                &case.material,
                &stem,
                unit,
                bridge,
                options,
            )?;
            let stl_path = format!("{folder_prefix}{stl_name}");
            let json_path = format!("{folder_prefix}{json_name}");
            writer.add_file(&stl_path, &stl_bytes)?;
            writer.add_file(&json_path, &json_bytes)?;
            entries.push(ExportZipEntry {
                case_index,
                stl_path,
                json_path,
                teeth: vec![unit.tooth],
                triangles,
                stl_bytes: stl_bytes.len(),
                json_bytes: json_bytes.len(),
            });
        }

        // Collect explicitly skipped units plus any bridge teeth absent from both exported and
        // skipped lists so a missing bridge member can never disappear silently.
        let exported_teeth: HashSet<Fdi> = case.units.iter().map(|u| u.tooth).collect();
        let skipped_teeth: HashSet<Fdi> = case.skipped.iter().map(|s| s.tooth).collect();
        let mut extra_missing: Vec<Fdi> = case
            .bridges
            .iter()
            .flatten()
            .copied()
            .filter(|t| !exported_teeth.contains(t) && !skipped_teeth.contains(t))
            .collect();
        extra_missing.sort_by_key(|t| (t.arch() as u8, t.arch_index()));
        extra_missing.dedup();

        let mut warning_parts: Vec<String> = case
            .skipped
            .iter()
            .map(|s| {
                format!(
                    "{} {} ({})",
                    s.tooth,
                    s.kind.label().to_lowercase(),
                    s.reason
                )
            })
            .collect();
        for tooth in extra_missing {
            warning_parts.push(format!("{tooth} (not exported)"));
        }
        all_skipped.extend(case.skipped.iter().cloned());
        if !warning_parts.is_empty() {
            let joined = warning_parts.join(", ");
            let message = if multi_case {
                format!("Case '{}' skipped units: {joined}", case.case_name)
            } else {
                format!("Skipped units: {joined}")
            };
            warnings.push(message);
        } else if case.units.is_empty() {
            warnings.push(format!("Case '{}' has no restorations", case.case_name));
        }
        for unit in &case.units {
            if let Some(reason) = &unit.parameters.contacts_not_applied {
                warnings.push(format!(
                    "Case '{}': {} {} exported without its contacts ({reason})",
                    case.case_name,
                    unit.tooth,
                    unit.kind.label().to_lowercase()
                ));
            }
        }
    }

    if entries.is_empty() {
        return Err(format!(
            "no ready restorations to export. {}",
            warnings.join(". ")
        ));
    }

    let zip_bytes = writer.finish()?;
    let report = ExportZipReport {
        entries,
        skipped: all_skipped,
        warnings,
        zip_bytes: zip_bytes.len(),
    };
    Ok((zip_bytes, report))
}

/// Packages one or more ready cases into a ZIP archive written to `path`.
pub fn write_export_zip(
    path: &Path,
    cases: &[ExportCasePackage],
    options: ExportZipOptions,
) -> Result<ExportZipReport, IoError> {
    let (bytes, report) =
        build_export_zip(cases, options).map_err(|message| IoError::Malformed {
            path: path.into(),
            message,
        })?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|source| IoError::Io {
            path: path.into(),
            source,
        })?;
    }
    std::fs::write(path, bytes).map_err(|source| IoError::Io {
        path: path.into(),
        source,
    })?;
    Ok(report)
}

type EncodedUnit = (String, String, Vec<u8>, Vec<u8>, usize);

fn encode_export_unit(
    case_name: &str,
    material: &Material,
    stem: &str,
    unit: &ExportUnitMesh,
    bridge: Option<Vec<Fdi>>,
    options: ExportZipOptions,
) -> Result<EncodedUnit, String> {
    let scan_axis = unit.insertion_axis.try_normalize().unwrap_or(DVec3::Z);
    let rotation = if options.axis_z {
        rotation_to_plus_z(scan_axis)
    } else {
        DQuat::IDENTITY
    };
    let final_mesh = rotate_mesh(&unit.mesh, rotation);
    let stored_axis = if options.axis_z {
        [0.0, 0.0, 1.0]
    } else {
        scan_axis.to_array()
    };

    let stl_name = format!("{stem}.stl");
    let json_name = format!("{stem}.json");
    let unit_info = ExportUnitInfo {
        tooth: unit.tooth,
        kind: unit.kind,
        parameters: unit.parameters.clone(),
        margin_mm: unit
            .margin
            .as_ref()
            .map(|pts| pts.iter().map(|&p| (rotation * p).to_array()).collect()),
    };

    let metadata = ExportMetadata {
        format: EXPORT_METADATA_FORMAT.to_owned(),
        format_version: EXPORT_METADATA_VERSION,
        dentcraft_version: DENTCRAFT_VERSION.to_owned(),
        case_name: case_name.to_owned(),
        tooth: Some(unit.tooth),
        teeth: vec![unit.tooth],
        kind: unit.kind.label().to_lowercase(),
        bridge,
        material: material.clone(),
        insertion_axis: stored_axis,
        axis_aligned_z: options.axis_z,
        scan_insertion_axis: options.axis_z.then_some(scan_axis.to_array()),
        parameters: unit.parameters.clone(),
        units: vec![unit_info],
        mesh_file: stl_name.clone(),
    };

    let stl_bytes = write_stl_binary(&final_mesh);
    let mut json = serde_json::to_string_pretty(&metadata)
        .map_err(|e| format!("failed to serialize export metadata for '{stem}': {e}"))?;
    json.push('\n');
    Ok((
        stl_name,
        json_name,
        stl_bytes,
        json.into_bytes(),
        final_mesh.triangle_count(),
    ))
}

/// Returns a name distinct from every previously used name under case-insensitive comparison
/// (safe for Windows and macOS extraction), preserving the original casing of `base`.
fn unique_name(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_lowercase()) {
        return base.to_owned();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}_{n}");
        if used.insert(candidate.to_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_stl, read_zip};

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn unit_tetrahedron(offset: DVec3) -> TriMesh {
        TriMesh::new(
            vec![
                offset,
                offset + DVec3::X,
                offset + DVec3::Y,
                offset + DVec3::Z,
            ],
            vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]],
        )
    }

    #[test]
    fn rotation_to_plus_z_handles_tilted_antiparallel_and_degenerate_axes() {
        let tilted = DVec3::new(0.3, -0.4, 0.866_025_403_784_438_6).normalize();
        let q = rotation_to_plus_z(tilted);
        assert!((q * tilted - DVec3::Z).length() < 1e-12);

        let down = -DVec3::Z;
        let q_down = rotation_to_plus_z(down);
        assert!((q_down * down - DVec3::Z).length() < 1e-12);
        // Proper rotation preserves signed volume of a closed mesh.
        let tet = unit_tetrahedron(DVec3::new(1.0, 2.0, 3.0));
        let rotated_down = rotate_mesh(&tet, q_down);
        assert!((rotated_down.signed_volume() - tet.signed_volume()).abs() < 1e-12);

        // Degenerate axes fall back cleanly to identity.
        assert_eq!(rotation_to_plus_z(DVec3::ZERO), DQuat::IDENTITY);
        assert_eq!(rotation_to_plus_z(DVec3::NAN), DQuat::IDENTITY);
        assert_eq!(rotation_to_plus_z(DVec3::Z), DQuat::IDENTITY);

        // Empty mesh rotates cleanly.
        let empty = rotate_mesh(&TriMesh::default(), q);
        assert!(empty.is_empty());
    }

    #[test]
    fn single_and_multi_case_zip_contains_expected_names_and_valid_json() {
        let mut case_a = Case::new("Smith, J.");
        case_a.material = Material::lithium_disilicate();
        case_a.set_unit(t(36), RestorationKind::Crown);
        let axis_a = DVec3::new(0.25, -0.35, 0.9).normalize();

        let pkg_a = ExportCasePackage {
            case_name: case_a.name.clone(),
            material: case_a.material.clone(),
            bridges: case_a.bridges(),
            units: vec![ExportUnitMesh {
                tooth: t(36),
                kind: RestorationKind::Crown,
                mesh: unit_tetrahedron(DVec3::new(5.0, -2.0, 1.0)),
                insertion_axis: axis_a,
                parameters: ExportParameters::from_case(&case_a, t(36), true, Some(0.002)),
                margin: Some(vec![DVec3::new(5.0, -2.0, 1.0), DVec3::new(6.0, -2.0, 1.0)]),
            }],
            skipped: Vec::new(),
        };

        // Single-case ZIP (flat layout) without axis-z.
        let (bytes, report) = build_export_zip(
            std::slice::from_ref(&pkg_a),
            ExportZipOptions { axis_z: false },
        )
        .unwrap();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].case_index, 0);
        assert!(report.warnings.is_empty());
        let entries = read_zip(&bytes).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["Smith_J_36_crown.stl", "Smith_J_36_crown.json"]);
        let meta: ExportMetadata = serde_json::from_slice(&entries[1].1).unwrap();
        assert_eq!(meta.format, EXPORT_METADATA_FORMAT);
        assert_eq!(meta.dentcraft_version, DENTCRAFT_VERSION);
        assert_eq!(meta.tooth, Some(t(36)));
        assert_eq!(meta.teeth, vec![t(36)]);
        assert_eq!(meta.kind, "crown");
        assert_eq!(meta.bridge, None);
        assert_eq!(meta.material, Material::lithium_disilicate());
        assert!(!meta.axis_aligned_z);
        assert_eq!(meta.scan_insertion_axis, None);
        assert!((DVec3::from_array(meta.insertion_axis) - axis_a).length() < 1e-12);

        // Multi-case ZIP with duplicate case names and splinted 14-15, with axis_z.
        // Units are exported as separate STLs with bridge membership recorded in JSON.
        let mut case_b = Case::new("Smith, J.");
        case_b.material = Material::zirconia();
        case_b.set_unit(t(14), RestorationKind::Crown);
        case_b.set_unit(t(15), RestorationKind::Crown);
        assert!(case_b.set_connected(t(14), t(15), true));
        let axis_b = DVec3::new(0.0, 0.5, 0.866_025_403_784_438_6).normalize();
        let pkg_b = ExportCasePackage {
            case_name: case_b.name.clone(),
            material: case_b.material.clone(),
            bridges: case_b.bridges(),
            units: vec![
                ExportUnitMesh {
                    tooth: t(14),
                    kind: RestorationKind::Crown,
                    mesh: unit_tetrahedron(DVec3::ZERO),
                    insertion_axis: axis_b,
                    parameters: ExportParameters::from_case(&case_b, t(14), false, None),
                    margin: None,
                },
                ExportUnitMesh {
                    tooth: t(15),
                    kind: RestorationKind::Crown,
                    mesh: unit_tetrahedron(DVec3::new(8.0, 0.0, 0.0)),
                    insertion_axis: axis_b,
                    parameters: ExportParameters::from_case(&case_b, t(15), false, None),
                    margin: None,
                },
            ],
            skipped: Vec::new(),
        };

        let (zip_z, report_z) =
            build_export_zip(&[pkg_a.clone(), pkg_b], ExportZipOptions { axis_z: true }).unwrap();
        assert_eq!(report_z.entries.len(), 3);
        assert_eq!(report_z.entries[0].case_index, 0);
        assert_eq!(report_z.entries[1].case_index, 1);
        assert_eq!(report_z.entries[2].case_index, 1);
        let entries_z = read_zip(&zip_z).unwrap();
        let names_z: Vec<&str> = entries_z.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names_z,
            vec![
                "Smith_J/Smith_J_36_crown.stl",
                "Smith_J/Smith_J_36_crown.json",
                "Smith_J_2/Smith_J_15_crown.stl",
                "Smith_J_2/Smith_J_15_crown.json",
                "Smith_J_2/Smith_J_14_crown.stl",
                "Smith_J_2/Smith_J_14_crown.json",
            ]
        );

        let meta_a_z: ExportMetadata = serde_json::from_slice(&entries_z[1].1).unwrap();
        assert_eq!(meta_a_z.insertion_axis, [0.0, 0.0, 1.0]);
        assert!(meta_a_z.axis_aligned_z);
        assert!(
            (DVec3::from_array(meta_a_z.scan_insertion_axis.unwrap()) - axis_a).length() < 1e-12
        );

        // Check rotated mesh vertices match rotation_to_plus_z(axis_a) * p (within f32 STL precision).
        let unrotated = read_stl(&entries[0].1).unwrap();
        let rotated = read_stl(&entries_z[0].1).unwrap();
        assert_eq!(rotated.triangle_count(), unrotated.triangle_count());
        let q = rotation_to_plus_z(axis_a);
        for p in &unrotated.positions {
            let expected = q * *p;
            assert!(
                rotated
                    .positions
                    .iter()
                    .any(|&r| r.distance(expected) < 1e-4),
                "expected rotated vertex {expected:?} missing"
            );
            // Dot with old axis must equal new Z.
            let best = rotated
                .positions
                .iter()
                .min_by(|a, b| a.distance(expected).total_cmp(&b.distance(expected)))
                .unwrap();
            assert!((best.z - p.dot(axis_a)).abs() < 1e-4);
        }

        // Splinted 14-15: each unit is its own single-shell STL with bridge membership in JSON.
        for (stl_idx, json_idx, expected_tooth) in [(2usize, 3usize, t(15)), (4, 5, t(14))] {
            let mesh = read_stl(&entries_z[stl_idx].1).unwrap();
            assert_eq!(mesh.triangle_count(), 4);
            assert_eq!(mesh.connected_components().len(), 1);
            let meta: ExportMetadata = serde_json::from_slice(&entries_z[json_idx].1).unwrap();
            assert_eq!(meta.tooth, Some(expected_tooth));
            assert_eq!(meta.teeth, vec![expected_tooth]);
            assert_eq!(meta.kind, "crown");
            assert_eq!(meta.bridge, Some(vec![t(15), t(14)]));
            assert_eq!(meta.insertion_axis, [0.0, 0.0, 1.0]);
            assert_eq!(meta.units.len(), 1);
        }
    }

    #[test]
    fn bridge_with_pontic_exports_separate_units_records_bridge_and_warns_skipped() {
        let mut case = Case::new("Bridge Case");
        case.set_unit(t(24), RestorationKind::Crown);
        case.set_unit(t(25), RestorationKind::Pontic);
        case.set_unit(t(26), RestorationKind::Crown);
        case.set_unit(t(46), RestorationKind::Crown);
        assert!(case.set_connected(t(24), t(25), true));
        assert!(case.set_connected(t(25), t(26), true));

        let pkg = ExportCasePackage {
            case_name: case.name.clone(),
            material: case.material.clone(),
            bridges: case.bridges(),
            units: vec![
                ExportUnitMesh {
                    tooth: t(24),
                    kind: RestorationKind::Crown,
                    mesh: unit_tetrahedron(DVec3::ZERO),
                    insertion_axis: DVec3::Z,
                    parameters: ExportParameters::from_case(&case, t(24), false, None),
                    margin: None,
                },
                ExportUnitMesh {
                    tooth: t(26),
                    kind: RestorationKind::Crown,
                    mesh: unit_tetrahedron(DVec3::new(16.0, 0.0, 0.0)),
                    insertion_axis: DVec3::Z,
                    parameters: ExportParameters::from_case(&case, t(26), false, None),
                    margin: None,
                },
            ],
            skipped: vec![
                ExportSkippedUnit {
                    case_name: case.name.clone(),
                    tooth: t(25),
                    kind: RestorationKind::Pontic,
                    reason: "pontic geometry is not yet supported".into(),
                },
                ExportSkippedUnit {
                    case_name: case.name.clone(),
                    tooth: t(46),
                    kind: RestorationKind::Crown,
                    reason: "no crown built".into(),
                },
            ],
        };

        let (bytes, report) = build_export_zip(&[pkg], ExportZipOptions { axis_z: false }).unwrap();
        let entries = read_zip(&bytes).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Bridge_Case_24_crown.stl",
                "Bridge_Case_24_crown.json",
                "Bridge_Case_26_crown.stl",
                "Bridge_Case_26_crown.json",
            ]
        );
        for json_idx in [1usize, 3] {
            let meta = ExportMetadata::from_json_bytes(&entries[json_idx].1).unwrap();
            assert_eq!(meta.kind, "crown");
            assert_eq!(meta.bridge, Some(vec![t(24), t(25), t(26)]));
        }
        assert_eq!(report.skipped.len(), 2);
        assert_eq!(report.warnings.len(), 1);
        let warning = &report.warnings[0];
        assert!(warning.contains("25 pontic"), "{warning}");
        assert!(warning.contains("46 crown"), "{warning}");
    }

    #[test]
    fn case_insensitive_folder_names_do_not_collide() {
        let make_pkg = |name: &str| {
            let mut case = Case::new(name);
            case.set_unit(t(36), RestorationKind::Crown);
            ExportCasePackage {
                case_name: case.name.clone(),
                material: case.material.clone(),
                bridges: case.bridges(),
                units: vec![ExportUnitMesh {
                    tooth: t(36),
                    kind: RestorationKind::Crown,
                    mesh: unit_tetrahedron(DVec3::ZERO),
                    insertion_axis: DVec3::Z,
                    parameters: ExportParameters::from_case(&case, t(36), false, None),
                    margin: None,
                }],
                skipped: Vec::new(),
            }
        };

        let (bytes, _) = build_export_zip(
            &[make_pkg("Smith"), make_pkg("SMITH"), make_pkg("smith_2")],
            ExportZipOptions::default(),
        )
        .unwrap();
        let entries = read_zip(&bytes).unwrap();
        let folders: Vec<&str> = entries
            .iter()
            .filter(|(n, _)| n.ends_with(".stl"))
            .map(|(n, _)| n.split('/').next().unwrap())
            .collect();
        assert_eq!(folders, vec!["Smith", "SMITH_2", "smith_2_2"]);
        let lower: HashSet<String> = folders.iter().map(|f| f.to_lowercase()).collect();
        assert_eq!(lower.len(), folders.len());
    }

    #[test]
    fn contacts_that_were_not_applied_are_marked_in_the_json() {
        let mut case = Case::new("Contacts");
        case.set_unit(t(36), RestorationKind::Crown);
        let mut package = ExportCasePackage {
            case_name: case.name.clone(),
            material: case.material.clone(),
            bridges: Vec::new(),
            units: vec![ExportUnitMesh {
                tooth: t(36),
                kind: RestorationKind::Crown,
                mesh: unit_tetrahedron(DVec3::ZERO),
                insertion_axis: DVec3::Z,
                parameters: ExportParameters::from_case(&case, t(36), false, None),
                margin: None,
            }],
            skipped: Vec::new(),
        };
        let json = |package: &ExportCasePackage| {
            let (bytes, _) =
                build_export_zip(std::slice::from_ref(package), ExportZipOptions::default())
                    .unwrap();
            String::from_utf8(crate::read_zip(&bytes).unwrap()[1].1.clone()).unwrap()
        };
        assert!(!json(&package).contains("contacts_not_applied"));
        package.units[0].parameters.contacts_not_applied = Some("adaptation failed".into());
        let meta = ExportMetadata::from_json_bytes(json(&package).as_bytes()).unwrap();
        assert_eq!(
            meta.parameters.contacts_not_applied.as_deref(),
            Some("adaptation failed")
        );
    }

    #[test]
    fn rejects_empty_export() {
        assert!(build_export_zip(&[], ExportZipOptions::default()).is_err());
        let empty_case = ExportCasePackage {
            case_name: "Empty".into(),
            material: Material::zirconia(),
            bridges: Vec::new(),
            units: Vec::new(),
            skipped: Vec::new(),
        };
        assert!(build_export_zip(&[empty_case], ExportZipOptions::default()).is_err());
    }
}
