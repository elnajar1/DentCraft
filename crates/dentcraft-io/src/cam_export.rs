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

/// File stem (without extension) for a single restoration unit: `<case>_<FDI>_<kind>`.
pub fn unit_file_stem(case_name: &str, tooth: Fdi, kind: RestorationKind) -> String {
    format!(
        "{}_{tooth}_{}",
        sanitize_name(case_name),
        kind.label().to_lowercase()
    )
}

/// File stem (without extension) for a multi-unit bridge: `<case>_bridge_<t1>-<t2>-...`.
pub fn bridge_file_stem(case_name: &str, teeth: &[Fdi]) -> String {
    let list = teeth
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("-");
    format!("{}_bridge_{list}", sanitize_name(case_name))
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

/// Concatenates several meshes into a single `TriMesh`, offsetting triangle indices cleanly.
pub fn merge_meshes(meshes: &[&TriMesh]) -> TriMesh {
    let vertex_total: usize = meshes.iter().map(|m| m.positions.len()).sum();
    let tri_total: usize = meshes.iter().map(|m| m.triangles.len()).sum();
    let mut positions = Vec::with_capacity(vertex_total);
    let mut triangles = Vec::with_capacity(tri_total);
    for mesh in meshes {
        let base = positions.len() as u32;
        positions.extend_from_slice(&mesh.positions);
        triangles.extend(
            mesh.triangles
                .iter()
                .map(|&[a, b, c]| [a + base, b + base, c + base]),
        );
    }
    TriMesh::new(positions, triangles)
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
    pub contacts: ContactDesign,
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
        let contacts = td.map(|t| t.contacts).unwrap_or_default();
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
    /// FDI tooth number for a single unit; omitted for a multi-unit bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooth: Option<Fdi>,
    /// All FDI tooth numbers in this mesh (length 1 for a single unit, >1 for a bridge).
    pub teeth: Vec<Fdi>,
    /// Restoration kind (`"crown"`, `"coping"`, `"inlay"`, `"onlay"`, `"veneer"`, `"pontic"`, or
    /// `"bridge"` for a multi-unit bridge).
    pub kind: String,
    pub material: Material,
    /// Unit insertion axis `[x, y, z]` in the exported STL's coordinate frame.
    /// Equals `[0.0, 0.0, 1.0]` when exported with `--axis-z` / CAM `+Z` alignment.
    pub insertion_axis: [f64; 3],
    /// Whether the mesh (and margin coordinates) were rotated so the insertion axis is `+Z`.
    pub axis_aligned_z: bool,
    /// Original unit insertion axis in scan coordinates before `+Z` alignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_insertion_axis: Option<[f64; 3]>,
    /// Resolved design parameters (of the single unit, or primary abutment of a bridge).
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

/// One ready case (its metadata, bridge groupings and built unit meshes) to include in a ZIP.
#[derive(Clone, Debug)]
pub struct ExportCasePackage {
    pub case_name: String,
    pub material: Material,
    /// Connected unit groups along the arch (from `Case::bridges()`). Any group with more than
    /// one tooth where every tooth is present in `units` is exported as a single bridge STL +
    /// sidecar; all other ready units are exported individually.
    pub bridges: Vec<Vec<Fdi>>,
    pub units: Vec<ExportUnitMesh>,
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
    pub zip_bytes: usize,
}

/// Packages one or more ready cases into an in-memory ZIP archive containing binary STLs and
/// companion open JSON sidecars.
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

    for case in cases {
        let folder_prefix = if multi_case {
            let base = sanitize_name(&case.case_name);
            let folder = unique_name(&base, &mut used_folders);
            format!("{folder}/")
        } else {
            String::new()
        };

        let grouped = group_case_units(case);
        for item in grouped {
            let (stl_name, json_name, stl_bytes, json_bytes, triangles, teeth) =
                encode_export_item(&case.case_name, &case.material, item, options)?;
            let stl_path = format!("{folder_prefix}{stl_name}");
            let json_path = format!("{folder_prefix}{json_name}");
            writer.add_file(&stl_path, &stl_bytes)?;
            writer.add_file(&json_path, &json_bytes)?;
            entries.push(ExportZipEntry {
                stl_path,
                json_path,
                teeth,
                triangles,
                stl_bytes: stl_bytes.len(),
                json_bytes: json_bytes.len(),
            });
        }
    }

    if entries.is_empty() {
        return Err("no ready restorations to export".into());
    }

    let zip_bytes = writer.finish()?;
    let report = ExportZipReport {
        entries,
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

enum GroupedItem<'a> {
    Single(&'a ExportUnitMesh),
    Bridge(Vec<&'a ExportUnitMesh>),
}

fn group_case_units(case: &ExportCasePackage) -> Vec<GroupedItem<'_>> {
    let by_tooth: BTreeMap<Fdi, &ExportUnitMesh> =
        case.units.iter().map(|u| (u.tooth, u)).collect();
    let mut visited: HashSet<Fdi> = HashSet::new();
    let mut out = Vec::new();

    for group in &case.bridges {
        if group.len() > 1 && group.iter().all(|t| by_tooth.contains_key(t)) {
            let members: Vec<&ExportUnitMesh> = group
                .iter()
                .filter_map(|t| {
                    visited.insert(*t);
                    by_tooth.get(t).copied()
                })
                .collect();
            if members.len() > 1 {
                out.push(GroupedItem::Bridge(members));
            }
        } else {
            for &tooth in group {
                if let Some(&unit) = by_tooth.get(&tooth)
                    && visited.insert(tooth)
                {
                    out.push(GroupedItem::Single(unit));
                }
            }
        }
    }

    // Any remaining ready units not listed in `bridges`, sorted along the arch.
    let mut remaining: Vec<&ExportUnitMesh> = case
        .units
        .iter()
        .filter(|u| !visited.contains(&u.tooth))
        .collect();
    remaining.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));
    for unit in remaining {
        out.push(GroupedItem::Single(unit));
    }
    out
}

fn common_bridge_axis(members: &[&ExportUnitMesh]) -> DVec3 {
    let abutment_sum: DVec3 = members
        .iter()
        .filter(|u| u.kind.has_preparation())
        .filter_map(|u| u.insertion_axis.try_normalize())
        .sum();
    if let Some(axis) = abutment_sum.try_normalize() {
        return axis;
    }
    members
        .iter()
        .find_map(|u| u.insertion_axis.try_normalize())
        .unwrap_or(DVec3::Z)
}

type EncodedItem = (String, String, Vec<u8>, Vec<u8>, usize, Vec<Fdi>);

fn encode_export_item(
    case_name: &str,
    material: &Material,
    item: GroupedItem<'_>,
    options: ExportZipOptions,
) -> Result<EncodedItem, String> {
    let (stem, tooth, teeth, kind, scan_axis, raw_mesh, primary_params, members) = match item {
        GroupedItem::Single(unit) => {
            let stem = unit_file_stem(case_name, unit.tooth, unit.kind);
            let axis = unit.insertion_axis.try_normalize().unwrap_or(DVec3::Z);
            (
                stem,
                Some(unit.tooth),
                vec![unit.tooth],
                unit.kind.label().to_lowercase(),
                axis,
                unit.mesh.clone(),
                unit.parameters.clone(),
                vec![unit],
            )
        }
        GroupedItem::Bridge(members) => {
            let teeth: Vec<Fdi> = members.iter().map(|u| u.tooth).collect();
            let stem = bridge_file_stem(case_name, &teeth);
            let axis = common_bridge_axis(&members);
            let refs: Vec<&TriMesh> = members.iter().map(|u| &u.mesh).collect();
            let merged = merge_meshes(&refs);
            let primary_params = members
                .iter()
                .find(|u| u.kind.has_preparation())
                .unwrap_or(&members[0])
                .parameters
                .clone();
            (
                stem,
                None,
                teeth,
                "bridge".to_owned(),
                axis,
                merged,
                primary_params,
                members,
            )
        }
    };

    let rotation = if options.axis_z {
        rotation_to_plus_z(scan_axis)
    } else {
        DQuat::IDENTITY
    };
    let final_mesh = rotate_mesh(&raw_mesh, rotation);
    let stored_axis = if options.axis_z {
        [0.0, 0.0, 1.0]
    } else {
        scan_axis.to_array()
    };

    let stl_name = format!("{stem}.stl");
    let json_name = format!("{stem}.json");
    let units: Vec<ExportUnitInfo> = members
        .into_iter()
        .map(|u| ExportUnitInfo {
            tooth: u.tooth,
            kind: u.kind,
            parameters: u.parameters.clone(),
            margin_mm: u
                .margin
                .as_ref()
                .map(|pts| pts.iter().map(|&p| (rotation * p).to_array()).collect()),
        })
        .collect();

    let metadata = ExportMetadata {
        format: EXPORT_METADATA_FORMAT.to_owned(),
        format_version: EXPORT_METADATA_VERSION,
        dentcraft_version: DENTCRAFT_VERSION.to_owned(),
        case_name: case_name.to_owned(),
        tooth,
        teeth: teeth.clone(),
        kind,
        material: material.clone(),
        insertion_axis: stored_axis,
        axis_aligned_z: options.axis_z,
        scan_insertion_axis: options.axis_z.then_some(scan_axis.to_array()),
        parameters: primary_params,
        units,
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
        teeth,
    ))
}

fn unique_name(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}_{n}");
        if used.insert(candidate.clone()) {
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
        };

        // Single-case ZIP (flat layout) without axis-z.
        let (bytes, report) = build_export_zip(
            std::slice::from_ref(&pkg_a),
            ExportZipOptions { axis_z: false },
        )
        .unwrap();
        assert_eq!(report.entries.len(), 1);
        let entries = read_zip(&bytes).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["Smith_J_36_crown.stl", "Smith_J_36_crown.json"]);
        let meta: ExportMetadata = serde_json::from_slice(&entries[1].1).unwrap();
        assert_eq!(meta.format, EXPORT_METADATA_FORMAT);
        assert_eq!(meta.dentcraft_version, DENTCRAFT_VERSION);
        assert_eq!(meta.tooth, Some(t(36)));
        assert_eq!(meta.teeth, vec![t(36)]);
        assert_eq!(meta.kind, "crown");
        assert_eq!(meta.material, Material::lithium_disilicate());
        assert!(!meta.axis_aligned_z);
        assert_eq!(meta.scan_insertion_axis, None);
        assert!((DVec3::from_array(meta.insertion_axis) - axis_a).length() < 1e-12);

        // Multi-case ZIP with duplicate case names and a 2-unit connected bridge, with axis_z.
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
        };

        let (zip_z, _) =
            build_export_zip(&[pkg_a.clone(), pkg_b], ExportZipOptions { axis_z: true }).unwrap();
        let entries_z = read_zip(&zip_z).unwrap();
        let names_z: Vec<&str> = entries_z.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names_z,
            vec![
                "Smith_J/Smith_J_36_crown.stl",
                "Smith_J/Smith_J_36_crown.json",
                "Smith_J_2/Smith_J_bridge_15-14.stl",
                "Smith_J_2/Smith_J_bridge_15-14.json",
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

        // Check bridge JSON & merged triangle count.
        let bridge_mesh = read_stl(&entries_z[2].1).unwrap();
        assert_eq!(bridge_mesh.triangle_count(), 8);
        let meta_b: ExportMetadata = serde_json::from_slice(&entries_z[3].1).unwrap();
        assert_eq!(meta_b.tooth, None);
        assert_eq!(meta_b.teeth, vec![t(15), t(14)]);
        assert_eq!(meta_b.kind, "bridge");
        assert_eq!(meta_b.insertion_axis, [0.0, 0.0, 1.0]);
        assert_eq!(meta_b.units.len(), 2);
    }

    #[test]
    fn rejects_empty_export() {
        assert!(build_export_zip(&[], ExportZipOptions::default()).is_err());
        let empty_case = ExportCasePackage {
            case_name: "Empty".into(),
            material: Material::zirconia(),
            bridges: Vec::new(),
            units: Vec::new(),
        };
        assert!(build_export_zip(&[empty_case], ExportZipOptions::default()).is_err());
    }
}
