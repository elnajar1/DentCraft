//! Design report generation (`report.json` and self-contained `report.html`) for a DentCraft case.
//!
//! A design report captures the case metadata, material limits, every per-unit design parameter,
//! optional quality-check results and mesh statistics. It is written beside exported restorations
//! as `report.json` and `report.html` (inline CSS, no external assets).
//!
//! Privacy: `patient_name` is omitted unless explicitly supplied by the user, and private local
//! directory paths are never embedded in the report.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use glam::DVec3;
use serde::{Deserialize, Serialize};

use crate::{Arch, Case, Fdi, JawFrame, Material, RestorationKind, ToothDesign};

/// Format identifier stored in every `report.json`.
pub const REPORT_FORMAT: &str = "dentcraft-design-report";
/// Current schema version of `report.json`.
pub const REPORT_SCHEMA_VERSION: u32 = 1;
/// Default JSON report filename written beside an export.
pub const REPORT_JSON_NAME: &str = "report.json";
/// Default HTML report filename written beside an export.
pub const REPORT_HTML_NAME: &str = "report.html";

/// Default seal-band gap matching `dentcraft_design::InnerSurfaceParams::default().seal_gap`.
pub const DEFAULT_SEAL_GAP_MM: f64 = 0.0;
/// Default blend width matching `dentcraft_design::InnerSurfaceParams::default().transition_width`.
pub const DEFAULT_TRANSITION_WIDTH_MM: f64 = 0.5;
/// Default cervical ledge thickness matching `dentcraft_design::CrownParams::default().margin_thickness`.
pub const DEFAULT_MARGIN_THICKNESS_MM: f64 = 0.08;
/// Default cervical-to-full thickness ramp matching `dentcraft_design::CrownParams::default().thickness_ramp`.
pub const DEFAULT_THICKNESS_RAMP_MM: f64 = 1.0;

/// Maximum allowable margin deviation from the restoration mesh before warning (mm).
pub const MARGIN_FIT_PASS_MM: f64 = 0.05;
/// Maximum allowable margin deviation before failing (mm).
pub const MARGIN_FIT_WARN_MM: f64 = 0.12;

/// Errors returned when reading or writing a design report.
#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid design report JSON: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("not a DentCraft design report (expected format `{REPORT_FORMAT}`, got `{format}`)")]
    WrongFormat { format: String },
    #[error(
        "design report schema version {version} is newer than supported ({REPORT_SCHEMA_VERSION})"
    )]
    TooNew { version: u32 },
}

/// Complete design report for a case (`report.json` root object).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesignReport {
    /// Format identifier (`"dentcraft-design-report"`).
    pub format: String,
    /// Schema version (`1`).
    pub schema_version: u32,
    /// Case identifier (never populated with a patient name unless the user typed one).
    pub case_id: String,
    /// Optional patient name; omitted unless explicitly supplied by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patient_name: Option<String>,
    /// UTC timestamp when the report was generated (`YYYY-MM-DDTHH:MM:SSZ`).
    pub generated_at: String,
    /// DentCraft version string (`CARGO_PKG_VERSION`).
    pub dentcraft_version: String,
    /// Oriented jaw coordinate frame, when set on the case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jaw_frame: Option<JawFrame>,
    /// Case-level material and design limits.
    pub material: MaterialReport,
    /// Bridge connectors between neighbouring units.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connectors: Vec<ConnectorReport>,
    /// Case-level validation issues reported by `Case::validate`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub case_issues: Vec<String>,
    /// Per-unit report entries ordered along the arch.
    #[serde(default)]
    pub units: Vec<UnitReport>,
}

/// Material limits recorded in the report (millimetres and mm²).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialReport {
    pub name: String,
    pub cement_gap_mm: f64,
    pub cement_gap_range_mm: [f64; 2],
    pub margin_seal_width_mm: f64,
    pub margin_seal_width_range_mm: [f64; 2],
    pub min_occlusal_thickness_mm: f64,
    pub min_wall_thickness_mm: f64,
    pub min_connector_area_mm2: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_diameter_mm: Option<f64>,
}

impl From<&Material> for MaterialReport {
    fn from(m: &Material) -> Self {
        Self {
            name: m.name.clone(),
            cement_gap_mm: m.cement_gap,
            cement_gap_range_mm: m.cement_gap_range,
            margin_seal_width_mm: m.margin_seal_width,
            margin_seal_width_range_mm: m.margin_seal_width_range,
            min_occlusal_thickness_mm: m.min_occlusal_thickness,
            min_wall_thickness_mm: m.min_wall_thickness,
            min_connector_area_mm2: m.min_connector_area,
            tool_diameter_mm: m.tool_diameter,
        }
    }
}

/// One bridge connector joining two adjacent units.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectorReport {
    pub a: Fdi,
    pub b: Fdi,
    pub min_area_mm2: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_area_mm2: Option<f64>,
}

/// Report entry for a single restoration unit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnitReport {
    pub tooth: Fdi,
    pub kind: RestorationKind,
    pub material: MaterialReport,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connected_to: Vec<Fdi>,
    pub parameters: UnitParameters,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_checks: Option<QualityReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<MeshStats>,
}

/// Every effective design parameter for one unit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnitParameters {
    pub margin: MarginParameters,
    pub insertion_axis: InsertionAxisParameters,
    pub inner_surface: InnerSurfaceParameters,
    pub thickness: ThicknessParameters,
    pub anatomy: AnatomyParameters,
    pub contacts: ContactParameters,
}

/// Margin-line parameters for one unit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarginParameters {
    pub defined: bool,
    pub point_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_mm: Option<f64>,
}

/// Insertion-axis parameters for one unit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InsertionAxisParameters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilt_from_occlusal_deg: Option<f64>,
}

/// Effective inner-surface parameters (resolved from material defaults and per-tooth overrides).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InnerSurfaceParameters {
    pub cement_gap_mm: f64,
    pub cement_gap_overridden: bool,
    pub seal_gap_mm: f64,
    pub seal_gap_overridden: bool,
    pub seal_width_mm: f64,
    pub seal_width_overridden: bool,
    pub transition_width_mm: f64,
    pub transition_width_overridden: bool,
}

/// Effective crown thickness limits (millimetres).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThicknessParameters {
    pub min_occlusal_mm: f64,
    pub min_wall_mm: f64,
    pub margin_thickness_mm: f64,
    pub thickness_ramp_mm: f64,
}

fn default_true() -> bool {
    true
}

/// Crown anatomy shape and placement adjustments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnatomyParameters {
    pub mesiodistal_scale: f64,
    pub buccolingual_scale: f64,
    pub height_scale: f64,
    pub cusp_height_scale: f64,
    pub wear: f64,
    pub rotation_deg: f64,
    /// Offset along `[mesial, facial, occlusal]` in millimetres.
    pub offset_mm: [f64; 3],
    /// Whether minimum material thickness enforcement was enabled for this tooth.
    #[serde(default = "default_true")]
    pub keep_min_thickness: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
}

/// Proximal and occlusal contact targets in millimetres (negative = light contact / penetration).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactParameters {
    pub proximal_contact_mm: f64,
    pub occlusal_clearance_mm: f64,
}

/// Outcome of a quality check or summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityStatus {
    Pass,
    Warn,
    Fail,
    NotChecked,
}

impl QualityStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::Warn => "Warn",
            Self::Fail => "Fail",
            Self::NotChecked => "Not checked",
        }
    }

    fn css_class(self) -> &'static str {
        match self {
            Self::Pass => "status-pass",
            Self::Warn => "status-warn",
            Self::Fail => "status-fail",
            Self::NotChecked => "status-na",
        }
    }
}

/// One individual quality check result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QualityCheck {
    pub id: String,
    pub name: String,
    pub status: QualityStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub detail: String,
}

/// Aggregated quality-check results for one unit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QualityReport {
    pub status: QualityStatus,
    pub checks: Vec<QualityCheck>,
}

impl QualityReport {
    /// Builds a `QualityReport` whose overall `status` follows `Fail > Warn > Pass > NotChecked`.
    pub fn from_checks(checks: Vec<QualityCheck>) -> Self {
        let status = if checks.iter().any(|c| c.status == QualityStatus::Fail) {
            QualityStatus::Fail
        } else if checks.iter().any(|c| c.status == QualityStatus::Warn) {
            QualityStatus::Warn
        } else if checks.iter().any(|c| c.status == QualityStatus::Pass) {
            QualityStatus::Pass
        } else {
            QualityStatus::NotChecked
        };
        Self { status, checks }
    }
}

/// Geometry and file statistics for one unit's restoration mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeshStats {
    /// Exported mesh basename (no private directory paths), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub triangles: usize,
    pub vertices: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds_min_mm: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds_max_mm: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_mm: Option<[f64; 3]>,
    pub surface_area_mm2: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_mm3: Option<f64>,
    pub closed: bool,
    pub components: usize,
    pub boundary_loops: usize,
    pub non_manifold_edges: usize,
    pub consistently_oriented: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_bytes: Option<u64>,
}

/// Runtime data attached to one unit when building a [`DesignReport`].
#[derive(Clone, Debug, Default)]
pub struct UnitReportExtras {
    pub library: Option<String>,
    pub mesh: Option<MeshStats>,
    pub quality_checks: Option<QualityReport>,
}

/// Optional inputs to [`DesignReport::from_case`].
#[derive(Clone, Debug, Default)]
pub struct ReportOptions {
    /// Fallback case identifier (e.g. `.dentcraft` file stem) used when `case.name` is empty or
    /// `"Untitled case"`.
    pub fallback_case_id: Option<String>,
    /// Optional patient name explicitly typed by the user; omitted when `None` or blank.
    pub patient_name: Option<String>,
    /// Override UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`); defaults to current UTC time.
    pub generated_at: Option<String>,
    /// Override DentCraft version; defaults to `env!("CARGO_PKG_VERSION")`.
    pub dentcraft_version: Option<String>,
    /// Per-tooth mesh statistics, quality checks and tooth-library labels.
    pub unit_extras: BTreeMap<Fdi, UnitReportExtras>,
}

/// Makes a case name safe for a file name: letters and digits (any script), `-` and `_` stay;
/// runs of anything else become one `_`. An empty result becomes `"case"`.
pub fn sanitize_case_filename(name: &str) -> String {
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

/// Standard STL export filename for one unit: `<sanitized case name>_<FDI>_<kind>.stl`.
pub fn unit_export_file_name(case_name: &str, tooth: Fdi, kind: RestorationKind) -> String {
    format!(
        "{}_{tooth}_{}.stl",
        sanitize_case_filename(case_name),
        kind.label().to_lowercase()
    )
}

/// Resolves `case_id` without inventing a patient name: keeps a user-typed case name, falls back
/// to `fallback` (such as a `.dentcraft` file stem) when the name is empty or `"Untitled case"`,
/// and otherwise uses `"untitled-case"`.
pub fn resolve_case_id(case_name: &str, fallback: Option<&str>) -> String {
    let trimmed = case_name.trim();
    let is_placeholder = trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Untitled case");
    if !is_placeholder {
        trimmed.to_owned()
    } else if let Some(fb) = fallback.map(str::trim).filter(|s| !s.is_empty()) {
        fb.to_owned()
    } else {
        "untitled-case".to_owned()
    }
}

/// Current UTC timestamp formatted as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn utc_timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format_utc_timestamp(secs)
}

/// Formats Unix epoch seconds as `YYYY-MM-DDTHH:MM:SSZ` (proleptic Gregorian calendar).
pub fn format_utc_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Converts days since 1970-01-01 to `(year, month, day)` (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

/// Evaluates mesh-level quality checks from [`MeshStats`] and an optional maximum margin deviation.
pub fn mesh_quality_checks(
    stats: &MeshStats,
    margin_max_deviation_mm: Option<f64>,
) -> Vec<QualityCheck> {
    let mut checks = Vec::new();

    checks.push(QualityCheck {
        id: "watertight".into(),
        name: "Watertight mesh".into(),
        status: if stats.closed && stats.boundary_loops == 0 {
            QualityStatus::Pass
        } else {
            QualityStatus::Fail
        },
        measured: Some(stats.boundary_loops as f64),
        limit: Some(0.0),
        unit: Some("boundary loops".into()),
        detail: if stats.closed && stats.boundary_loops == 0 {
            "Mesh is closed with no open boundary loops.".into()
        } else {
            format!("Mesh is open ({} boundary loop(s)).", stats.boundary_loops)
        },
    });

    checks.push(QualityCheck {
        id: "manifold".into(),
        name: "Manifold edges".into(),
        status: if stats.non_manifold_edges == 0 {
            QualityStatus::Pass
        } else {
            QualityStatus::Fail
        },
        measured: Some(stats.non_manifold_edges as f64),
        limit: Some(0.0),
        unit: Some("edges".into()),
        detail: if stats.non_manifold_edges == 0 {
            "No non-manifold edges detected.".into()
        } else {
            format!(
                "{} non-manifold edge(s) shared by more than two triangles.",
                stats.non_manifold_edges
            )
        },
    });

    checks.push(QualityCheck {
        id: "orientation".into(),
        name: "Triangle orientation".into(),
        status: if stats.consistently_oriented {
            QualityStatus::Pass
        } else {
            QualityStatus::Fail
        },
        measured: None,
        limit: None,
        unit: None,
        detail: if stats.consistently_oriented {
            "All neighbouring triangles have consistent winding.".into()
        } else {
            "Inconsistent triangle winding detected.".into()
        },
    });

    if let Some(volume) = stats.volume_mm3 {
        checks.push(QualityCheck {
            id: "positive_volume".into(),
            name: "Outward volume".into(),
            status: if volume > 0.0 {
                QualityStatus::Pass
            } else {
                QualityStatus::Fail
            },
            measured: Some(volume),
            limit: Some(0.0),
            unit: Some("mm3".into()),
            detail: if volume > 0.0 {
                format!("Positive enclosed volume ({volume:.2} mm\u{b3}).")
            } else {
                format!(
                    "Non-positive signed volume ({volume:.2} mm\u{b3}); normals may be inverted."
                )
            },
        });
    }

    checks.push(QualityCheck {
        id: "components".into(),
        name: "Single connected component".into(),
        status: match stats.components {
            1 => QualityStatus::Pass,
            0 => QualityStatus::Fail,
            _ => QualityStatus::Warn,
        },
        measured: Some(stats.components as f64),
        limit: Some(1.0),
        unit: Some("components".into()),
        detail: match stats.components {
            1 => "Restoration is a single connected shell.".into(),
            0 => "Mesh has no triangles.".into(),
            n => format!("Mesh has {n} disconnected components."),
        },
    });

    if let Some(dev) = margin_max_deviation_mm {
        let status = if dev <= MARGIN_FIT_PASS_MM {
            QualityStatus::Pass
        } else if dev <= MARGIN_FIT_WARN_MM {
            QualityStatus::Warn
        } else {
            QualityStatus::Fail
        };
        checks.push(QualityCheck {
            id: "margin_fit".into(),
            name: "Margin fit".into(),
            status,
            measured: Some(dev),
            limit: Some(MARGIN_FIT_PASS_MM),
            unit: Some("mm".into()),
            detail: format!(
                "Maximum deviation from stored margin line is {dev:.3} mm (limit {MARGIN_FIT_PASS_MM:.2} mm)."
            ),
        });
    }

    checks
}

/// Closed polyline length in millimetres, or `None` when fewer than 2 points exist.
fn closed_polyline_length(points: &[DVec3]) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let mut length = 0.0;
    for (i, &a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        length += a.distance(b);
    }
    Some(length)
}

/// Occlusal direction of `tooth` in `frame`, matching `orient_step::occlusal_for`.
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

fn unit_parameters(
    case: &Case,
    teeth: &[Fdi],
    tooth: Fdi,
    design: Option<&ToothDesign>,
    library: Option<String>,
) -> UnitParameters {
    let margin = match design.and_then(|d| d.margin.as_deref()) {
        Some(pts) if !pts.is_empty() => MarginParameters {
            defined: true,
            point_count: pts.len(),
            length_mm: closed_polyline_length(pts),
        },
        _ => MarginParameters {
            defined: false,
            point_count: 0,
            length_mm: None,
        },
    };

    let insertion_axis = match design.and_then(|d| d.insertion_axis) {
        Some(axis) => {
            let tilt_from_occlusal_deg = case.design.jaw_frame.as_ref().and_then(|frame| {
                let a = axis.try_normalize()?;
                let o = occlusal_for(frame, teeth, tooth).try_normalize()?;
                Some(a.dot(o).clamp(-1.0, 1.0).acos().to_degrees())
            });
            InsertionAxisParameters {
                direction: Some(axis.to_array()),
                tilt_from_occlusal_deg,
            }
        }
        None => InsertionAxisParameters {
            direction: None,
            tilt_from_occlusal_deg: None,
        },
    };

    let ov = design.map(|d| d.inner_surface).unwrap_or_default();
    let mat = &case.material;
    let inner_surface = InnerSurfaceParameters {
        cement_gap_mm: ov.cement_gap.unwrap_or(mat.cement_gap),
        cement_gap_overridden: ov.cement_gap.is_some(),
        seal_gap_mm: ov.seal_gap.unwrap_or(DEFAULT_SEAL_GAP_MM),
        seal_gap_overridden: ov.seal_gap.is_some(),
        seal_width_mm: ov.seal_width.unwrap_or(mat.margin_seal_width),
        seal_width_overridden: ov.seal_width.is_some(),
        transition_width_mm: ov.transition_width.unwrap_or(DEFAULT_TRANSITION_WIDTH_MM),
        transition_width_overridden: ov.transition_width.is_some(),
    };

    let thickness = ThicknessParameters {
        min_occlusal_mm: mat.min_occlusal_thickness,
        min_wall_mm: mat.min_wall_thickness,
        margin_thickness_mm: DEFAULT_MARGIN_THICKNESS_MM,
        thickness_ramp_mm: DEFAULT_THICKNESS_RAMP_MM,
    };

    let an = design.map(|d| d.anatomy).unwrap_or_default();
    let anatomy = AnatomyParameters {
        mesiodistal_scale: an.mesiodistal,
        buccolingual_scale: an.buccolingual,
        height_scale: an.height,
        cusp_height_scale: an.cusp_height,
        wear: an.wear,
        rotation_deg: an.rotation_deg,
        offset_mm: an.offset,
        keep_min_thickness: an.keep_min_thickness,
        library,
    };

    let ct = design.map(|d| d.contacts).unwrap_or_default();
    let contacts = ContactParameters {
        proximal_contact_mm: ct.proximal_contact,
        occlusal_clearance_mm: ct.occlusal_clearance,
    };

    UnitParameters {
        margin,
        insertion_axis,
        inner_surface,
        thickness,
        anatomy,
        contacts,
    }
}

impl DesignReport {
    /// Builds a [`DesignReport`] from `case` and optional runtime data (mesh stats, quality
    /// checks, library names and metadata overrides).
    pub fn from_case(case: &Case, options: &ReportOptions) -> Self {
        let case_id = resolve_case_id(&case.name, options.fallback_case_id.as_deref());
        let patient_name = options
            .patient_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let generated_at = options
            .generated_at
            .clone()
            .unwrap_or_else(utc_timestamp_now);
        let dentcraft_version = options
            .dentcraft_version
            .clone()
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
        let material = MaterialReport::from(&case.material);

        let mut connectors: Vec<ConnectorReport> = case
            .connectors
            .iter()
            .map(|c| ConnectorReport {
                a: c.a,
                b: c.b,
                min_area_mm2: case.material.min_connector_area,
                measured_area_mm2: None,
            })
            .collect();
        connectors.sort_by_key(|c| (c.a.arch() as u8, c.a.arch_index(), c.b.arch_index()));

        let case_issues: Vec<String> = case.validate().into_iter().map(|i| i.to_string()).collect();

        let original_teeth: Vec<Fdi> = case.units.iter().map(|u| u.tooth).collect();
        let mut sorted_units = case.units.clone();
        sorted_units.sort_by_key(|u| (u.tooth.arch() as u8, u.tooth.arch_index()));

        let units = sorted_units
            .into_iter()
            .map(|u| {
                let mut connected_to: Vec<Fdi> = case
                    .connectors
                    .iter()
                    .filter_map(|c| {
                        if c.a == u.tooth {
                            Some(c.b)
                        } else if c.b == u.tooth {
                            Some(c.a)
                        } else {
                            None
                        }
                    })
                    .collect();
                connected_to.sort_by_key(|t| (t.arch() as u8, t.arch_index()));

                let extras = options.unit_extras.get(&u.tooth);
                let design = case.design.teeth.get(&u.tooth);
                let parameters = unit_parameters(
                    case,
                    &original_teeth,
                    u.tooth,
                    design,
                    extras.and_then(|e| e.library.clone()),
                );

                UnitReport {
                    tooth: u.tooth,
                    kind: u.kind,
                    material: material.clone(),
                    connected_to,
                    parameters,
                    quality_checks: extras.and_then(|e| e.quality_checks.clone()),
                    mesh: extras.and_then(|e| e.mesh.clone()),
                }
            })
            .collect();

        Self {
            format: REPORT_FORMAT.into(),
            schema_version: REPORT_SCHEMA_VERSION,
            case_id,
            patient_name,
            generated_at,
            dentcraft_version,
            jaw_frame: case.design.jaw_frame,
            material,
            connectors,
            case_issues,
            units,
        }
    }

    /// Serializes the report as pretty-printed JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("design report always serializes")
    }

    /// Parses and validates a `report.json` document.
    pub fn from_json(text: &str) -> Result<Self, ReportError> {
        let report: Self = serde_json::from_str(text)?;
        if report.format != REPORT_FORMAT {
            return Err(ReportError::WrongFormat {
                format: report.format,
            });
        }
        if report.schema_version > REPORT_SCHEMA_VERSION {
            return Err(ReportError::TooNew {
                version: report.schema_version,
            });
        }
        Ok(report)
    }

    /// Renders a self-contained HTML5 document with inline CSS and no external assets.
    pub fn to_html(&self) -> String {
        render_html(self)
    }

    /// Writes `report.json` and `report.html` into `dir` (creating `dir` if missing).
    /// Returns `(json_path, html_path)`.
    pub fn write_to_dir(&self, dir: &Path) -> Result<(PathBuf, PathBuf), ReportError> {
        std::fs::create_dir_all(dir).map_err(|source| ReportError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let json_path = dir.join(REPORT_JSON_NAME);
        let html_path = dir.join(REPORT_HTML_NAME);
        let mut json = self.to_json();
        json.push('\n');
        std::fs::write(&json_path, json).map_err(|source| ReportError::Io {
            path: json_path.clone(),
            source,
        })?;
        std::fs::write(&html_path, self.to_html()).map_err(|source| ReportError::Io {
            path: html_path.clone(),
            source,
        })?;
        Ok((json_path, html_path))
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn fmt_vec3(v: [f64; 3], decimals: usize) -> String {
    format!("[{:.d$}, {:.d$}, {:.d$}]", v[0], v[1], v[2], d = decimals)
}

fn fmt_size(v: [f64; 3]) -> String {
    format!("{:.2} \u{d7} {:.2} \u{d7} {:.2} mm", v[0], v[1], v[2])
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes < 1000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} kB", bytes as f64 / 1e3)
    } else {
        format!("{:.2} MB", bytes as f64 / 1e6)
    }
}

fn fmt_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

const INLINE_CSS: &str = r#"
:root {
  --bg: #f8fafc;
  --surface: #ffffff;
  --surface-alt: #f1f5f9;
  --border: #e2e8f0;
  --text: #0f172a;
  --muted: #475569;
  --accent: #0284c7;
  --accent-soft: #e0f2fe;
  --pass-fg: #166534;
  --pass-bg: #dcfce7;
  --warn-fg: #92400e;
  --warn-bg: #fef3c7;
  --fail-fg: #991b1b;
  --fail-bg: #fee2e2;
  --na-fg: #475569;
  --na-bg: #f1f5f9;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 24px 16px 40px;
  background: var(--bg);
  color: var(--text);
  font-family: system-ui, -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
  font-size: 14px;
  line-height: 1.5;
}
.container {
  max-width: 980px;
  margin: 0 auto;
}
header.report-header {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 20px 24px;
  margin-bottom: 18px;
}
.header-top {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  align-items: baseline;
  gap: 12px;
  margin-bottom: 12px;
}
h1 {
  margin: 0;
  font-size: 20px;
  font-weight: 700;
  letter-spacing: -0.01em;
}
h2 {
  margin: 0 0 12px;
  font-size: 16px;
  font-weight: 600;
}
h3 {
  margin: 14px 0 8px;
  font-size: 13px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--muted);
}
.meta-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
  gap: 10px 18px;
}
.meta-item .label {
  display: block;
  font-size: 11px;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--muted);
}
.meta-item .value {
  font-weight: 600;
  word-break: break-word;
}
.card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 18px 22px;
  margin-bottom: 16px;
  break-inside: avoid;
}
.unit-header {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  align-items: center;
  gap: 10px;
  padding-bottom: 10px;
  border-bottom: 1px solid var(--border);
  margin-bottom: 10px;
}
.unit-title {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.badge {
  display: inline-block;
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 600;
  background: var(--accent-soft);
  color: var(--accent);
}
.badge-muted {
  background: var(--surface-alt);
  color: var(--muted);
}
.status-pass { background: var(--pass-bg); color: var(--pass-fg); }
.status-warn { background: var(--warn-bg); color: var(--warn-fg); }
.status-fail { background: var(--fail-bg); color: var(--fail-fg); }
.status-na { background: var(--na-bg); color: var(--na-fg); }
.override-tag {
  display: inline-block;
  margin-left: 6px;
  padding: 0 5px;
  border-radius: 4px;
  font-size: 11px;
  font-weight: 600;
  background: var(--accent-soft);
  color: var(--accent);
}
table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}
th, td {
  text-align: left;
  padding: 6px 8px;
  border-bottom: 1px solid var(--border);
  vertical-align: top;
}
th {
  font-size: 11px;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--muted);
  background: var(--surface-alt);
}
tr:last-child td { border-bottom: none; }
.mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
  font-size: 12.5px;
}
.param-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(280px, 1fr));
  gap: 14px;
}
.param-box {
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 10px 12px;
  background: #fcfdff;
}
.param-box h4 {
  margin: 0 0 6px;
  font-size: 12px;
  font-weight: 600;
  color: var(--muted);
  text-transform: uppercase;
  letter-spacing: 0.03em;
}
.kv {
  display: flex;
  justify-content: space-between;
  gap: 12px;
  padding: 3px 0;
  border-bottom: 1px dashed var(--border);
}
.kv:last-child { border-bottom: none; }
.kv .k { color: var(--muted); }
.kv .v { font-weight: 500; text-align: right; }
.alert {
  background: var(--fail-bg);
  color: var(--fail-fg);
  border: 1px solid #fecaca;
  border-radius: 8px;
  padding: 10px 14px;
  margin-top: 10px;
}
.alert ul { margin: 4px 0 0; padding-left: 18px; }
.muted { color: var(--muted); }
footer.report-footer {
  margin-top: 24px;
  text-align: center;
  font-size: 12px;
  color: var(--muted);
}
@media print {
  body { background: #ffffff; padding: 0; }
  .card, header.report-header { border-color: #cbd5e1; }
}
"#;

fn kv_row(out: &mut String, key: &str, value_html: &str) {
    let _ = writeln!(
        out,
        "<div class=\"kv\"><span class=\"k\">{}</span><span class=\"v\">{value_html}</span></div>",
        escape_html(key)
    );
}

fn render_html(report: &DesignReport) -> String {
    let mut out = String::with_capacity(8192);
    let _ = writeln!(out, "<!DOCTYPE html>");
    let _ = writeln!(out, "<html lang=\"en\">");
    let _ = writeln!(out, "<head>");
    let _ = writeln!(out, "<meta charset=\"utf-8\">");
    let _ = writeln!(
        out,
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"
    );
    let _ = writeln!(
        out,
        "<title>DentCraft Design Report \u{2014} {}</title>",
        escape_html(&report.case_id)
    );
    let _ = writeln!(out, "<style>{INLINE_CSS}</style>");
    let _ = writeln!(out, "</head>");
    let _ = writeln!(out, "<body>");
    let _ = writeln!(out, "<div class=\"container\">");

    // Header
    let _ = writeln!(out, "<header class=\"report-header\">");
    let _ = writeln!(out, "<div class=\"header-top\">");
    let _ = writeln!(out, "<h1>DentCraft Design Report</h1>");
    let _ = writeln!(
        out,
        "<span class=\"badge mono\">v{}</span>",
        escape_html(&report.dentcraft_version)
    );
    let _ = writeln!(out, "</div>");
    let _ = writeln!(out, "<div class=\"meta-grid\">");
    let _ = writeln!(
        out,
        "<div class=\"meta-item\"><span class=\"label\">Case ID</span><span class=\"value\">{}</span></div>",
        escape_html(&report.case_id)
    );
    if let Some(patient) = &report.patient_name {
        let _ = writeln!(
            out,
            "<div class=\"meta-item\"><span class=\"label\">Patient</span><span class=\"value\">{}</span></div>",
            escape_html(patient)
        );
    }
    let _ = writeln!(
        out,
        "<div class=\"meta-item\"><span class=\"label\">Date (UTC)</span><span class=\"value mono\">{}</span></div>",
        escape_html(&report.generated_at)
    );
    let _ = writeln!(
        out,
        "<div class=\"meta-item\"><span class=\"label\">Material</span><span class=\"value\">{}</span></div>",
        escape_html(&report.material.name)
    );
    let _ = writeln!(
        out,
        "<div class=\"meta-item\"><span class=\"label\">Units</span><span class=\"value\">{}</span></div>",
        report.units.len()
    );
    let _ = writeln!(out, "</div>");
    if !report.case_issues.is_empty() {
        let _ = writeln!(
            out,
            "<div class=\"alert\"><strong>Case validation issues</strong><ul>"
        );
        for issue in &report.case_issues {
            let _ = writeln!(out, "<li>{}</li>", escape_html(issue));
        }
        let _ = writeln!(out, "</ul></div>");
    }
    let _ = writeln!(out, "</header>");

    // Material & Case Summary
    let _ = writeln!(out, "<section class=\"card\">");
    let _ = writeln!(out, "<h2>Material &amp; Case Limits</h2>");
    let m = &report.material;
    let _ = writeln!(out, "<table><tbody>");
    let _ = writeln!(
        out,
        "<tr><th>Material</th><td>{}</td><th>Cement gap (default / range)</th><td class=\"mono\">{:.3} mm ({:.2}\u{2013}{:.2} mm)</td></tr>",
        escape_html(&m.name),
        m.cement_gap_mm,
        m.cement_gap_range_mm[0],
        m.cement_gap_range_mm[1]
    );
    let _ = writeln!(
        out,
        "<tr><th>Min occlusal thickness</th><td class=\"mono\">{:.2} mm</td><th>Margin seal width (default / range)</th><td class=\"mono\">{:.2} mm ({:.2}\u{2013}{:.2} mm)</td></tr>",
        m.min_occlusal_thickness_mm,
        m.margin_seal_width_mm,
        m.margin_seal_width_range_mm[0],
        m.margin_seal_width_range_mm[1]
    );
    let tool = m.tool_diameter_mm.map_or_else(
        || "None (printed / cast)".to_owned(),
        |d| format!("{d:.2} mm"),
    );
    let _ = writeln!(
        out,
        "<tr><th>Min wall thickness</th><td class=\"mono\">{:.2} mm</td><th>Min connector area</th><td class=\"mono\">{:.1} mm\u{b2}</td></tr>",
        m.min_wall_thickness_mm, m.min_connector_area_mm2
    );
    let _ = writeln!(
        out,
        "<tr><th>Milling bur diameter</th><td class=\"mono\">{}</td><th>Jaw orientation</th><td class=\"mono\">{}</td></tr>",
        escape_html(&tool),
        match &report.jaw_frame {
            Some(f) => format!(
                "occlusal {}, forward {}",
                fmt_vec3(f.occlusal, 3),
                fmt_vec3(f.forward, 3)
            ),
            None => "Not set".to_owned(),
        }
    );
    let _ = writeln!(out, "</tbody></table>");

    if !report.connectors.is_empty() {
        let _ = writeln!(out, "<h3>Bridge Connectors</h3>");
        let _ = writeln!(
            out,
            "<table><thead><tr><th>Connector</th><th>Min area</th><th>Measured area</th></tr></thead><tbody>"
        );
        for c in &report.connectors {
            let measured = c
                .measured_area_mm2
                .map_or_else(|| "\u{2014}".to_owned(), |a| format!("{a:.2} mm\u{b2}"));
            let _ = writeln!(
                out,
                "<tr><td class=\"mono\">{} \u{2013} {}</td><td class=\"mono\">{:.1} mm\u{b2}</td><td class=\"mono\">{measured}</td></tr>",
                c.a, c.b, c.min_area_mm2
            );
        }
        let _ = writeln!(out, "</tbody></table>");
    }
    let _ = writeln!(out, "</section>");

    // Units
    if report.units.is_empty() {
        let _ = writeln!(
            out,
            "<section class=\"card\"><p class=\"muted\">No restoration units defined in this case.</p></section>"
        );
    }
    for unit in &report.units {
        render_unit_html(&mut out, unit);
    }

    let _ = writeln!(
        out,
        "<footer class=\"report-footer\">Generated by DentCraft v{} (schema v{}) \u{b7} Research software \u{2014} not a cleared or certified medical device.</footer>",
        escape_html(&report.dentcraft_version),
        report.schema_version
    );
    let _ = writeln!(out, "</div>");
    let _ = writeln!(out, "</body>");
    let _ = writeln!(out, "</html>");
    out
}

fn render_unit_html(out: &mut String, unit: &UnitReport) {
    let _ = writeln!(out, "<section class=\"card\">");
    let _ = writeln!(out, "<div class=\"unit-header\">");
    let _ = writeln!(out, "<div class=\"unit-title\">");
    let _ = writeln!(out, "<h2 style=\"margin:0\">Tooth {}</h2>", unit.tooth);
    let _ = writeln!(
        out,
        "<span class=\"badge\">{}</span>",
        escape_html(unit.kind.label())
    );
    let _ = writeln!(
        out,
        "<span class=\"badge badge-muted\">{}</span>",
        escape_html(&unit.material.name)
    );
    if !unit.connected_to.is_empty() {
        let peers: Vec<String> = unit.connected_to.iter().map(ToString::to_string).collect();
        let _ = writeln!(
            out,
            "<span class=\"badge badge-muted\">Connected: {}</span>",
            escape_html(&peers.join(", "))
        );
    }
    let _ = writeln!(out, "</div>");
    if let Some(q) = &unit.quality_checks {
        let _ = writeln!(
            out,
            "<span class=\"badge {}\">Quality: {}</span>",
            q.status.css_class(),
            q.status.label()
        );
    }
    let _ = writeln!(out, "</div>");

    // Design parameters
    let _ = writeln!(out, "<h3>Design Parameters</h3>");
    let _ = writeln!(out, "<div class=\"param-grid\">");

    let p = &unit.parameters;
    let ov_tag = |overridden: bool| {
        if overridden {
            "<span class=\"override-tag\">override</span>"
        } else {
            ""
        }
    };

    // Inner surface & Thickness
    let _ = writeln!(
        out,
        "<div class=\"param-box\"><h4>Inner Surface &amp; Thickness</h4>"
    );
    kv_row(
        out,
        "Cement gap",
        &format!(
            "<span class=\"mono\">{:.3} mm</span>{}",
            p.inner_surface.cement_gap_mm,
            ov_tag(p.inner_surface.cement_gap_overridden)
        ),
    );
    kv_row(
        out,
        "Seal gap",
        &format!(
            "<span class=\"mono\">{:.3} mm</span>{}",
            p.inner_surface.seal_gap_mm,
            ov_tag(p.inner_surface.seal_gap_overridden)
        ),
    );
    kv_row(
        out,
        "Seal width",
        &format!(
            "<span class=\"mono\">{:.2} mm</span>{}",
            p.inner_surface.seal_width_mm,
            ov_tag(p.inner_surface.seal_width_overridden)
        ),
    );
    kv_row(
        out,
        "Transition width",
        &format!(
            "<span class=\"mono\">{:.2} mm</span>{}",
            p.inner_surface.transition_width_mm,
            ov_tag(p.inner_surface.transition_width_overridden)
        ),
    );
    kv_row(
        out,
        "Min occlusal thickness",
        &format!(
            "<span class=\"mono\">{:.2} mm</span>",
            p.thickness.min_occlusal_mm
        ),
    );
    kv_row(
        out,
        "Min wall thickness",
        &format!(
            "<span class=\"mono\">{:.2} mm</span>",
            p.thickness.min_wall_mm
        ),
    );
    kv_row(
        out,
        "Margin thickness / ramp",
        &format!(
            "<span class=\"mono\">{:.2} mm / {:.2} mm</span>",
            p.thickness.margin_thickness_mm, p.thickness.thickness_ramp_mm
        ),
    );
    let _ = writeln!(out, "</div>");

    // Anatomy & Placement
    let _ = writeln!(
        out,
        "<div class=\"param-box\"><h4>Anatomy &amp; Placement</h4>"
    );
    kv_row(
        out,
        "Width (MD) / Depth (BL)",
        &format!(
            "<span class=\"mono\">{:.0}% / {:.0}%</span>",
            p.anatomy.mesiodistal_scale * 100.0,
            p.anatomy.buccolingual_scale * 100.0
        ),
    );
    kv_row(
        out,
        "Height / Cusp height",
        &format!(
            "<span class=\"mono\">{:.0}% / {:.0}%</span>",
            p.anatomy.height_scale * 100.0,
            p.anatomy.cusp_height_scale * 100.0
        ),
    );
    kv_row(
        out,
        "Wear",
        &format!("<span class=\"mono\">{:.0}%</span>", p.anatomy.wear * 100.0),
    );
    kv_row(
        out,
        "Rotation",
        &format!(
            "<span class=\"mono\">{:.1}\u{b0}</span>",
            p.anatomy.rotation_deg
        ),
    );
    kv_row(
        out,
        "Offset (M, F, O)",
        &format!(
            "<span class=\"mono\">{} mm</span>",
            fmt_vec3(p.anatomy.offset_mm, 2)
        ),
    );
    kv_row(
        out,
        "Keep minimum thickness",
        if p.anatomy.keep_min_thickness {
            "<span class=\"mono\">On</span>"
        } else {
            "<span class=\"badge status-warn\">Off</span>"
        },
    );
    if let Some(lib) = &p.anatomy.library {
        kv_row(out, "Tooth library", &escape_html(lib));
    }
    let _ = writeln!(out, "</div>");

    // Margin, Axis & Contacts
    let _ = writeln!(
        out,
        "<div class=\"param-box\"><h4>Margin, Axis &amp; Contacts</h4>"
    );
    kv_row(
        out,
        "Margin line",
        &if p.margin.defined {
            match p.margin.length_mm {
                Some(len) => format!(
                    "<span class=\"mono\">{} pts ({len:.2} mm)</span>",
                    p.margin.point_count
                ),
                None => format!("<span class=\"mono\">{} pts</span>", p.margin.point_count),
            }
        } else {
            "<span class=\"muted\">Not set</span>".to_owned()
        },
    );
    kv_row(
        out,
        "Insertion axis",
        &match p.insertion_axis.direction {
            Some(dir) => format!("<span class=\"mono\">{}</span>", fmt_vec3(dir, 3)),
            None => "<span class=\"muted\">Not set</span>".to_owned(),
        },
    );
    if let Some(tilt) = p.insertion_axis.tilt_from_occlusal_deg {
        kv_row(
            out,
            "Axis tilt from occlusal",
            &format!("<span class=\"mono\">{tilt:.1}\u{b0}</span>"),
        );
    }
    kv_row(
        out,
        "Proximal contact target",
        &format!(
            "<span class=\"mono\">{:+.3} mm</span>",
            p.contacts.proximal_contact_mm
        ),
    );
    kv_row(
        out,
        "Occlusal clearance target",
        &format!(
            "<span class=\"mono\">{:+.3} mm</span>",
            p.contacts.occlusal_clearance_mm
        ),
    );
    let _ = writeln!(out, "</div>");

    let _ = writeln!(out, "</div>"); // param-grid

    // Quality checks
    let _ = writeln!(out, "<h3>Quality Checks</h3>");
    if let Some(q) = &unit.quality_checks {
        let _ = writeln!(
            out,
            "<table><thead><tr><th>Status</th><th>Check</th><th>Measured</th><th>Limit</th><th>Detail</th></tr></thead><tbody>"
        );
        for check in &q.checks {
            let unit_suffix = check
                .unit
                .as_deref()
                .map(|u| format!(" {}", escape_html(u)))
                .unwrap_or_default();
            let measured = check
                .measured
                .map_or_else(|| "\u{2014}".to_owned(), |v| format!("{v:.3}{unit_suffix}"));
            let limit = check
                .limit
                .map_or_else(|| "\u{2014}".to_owned(), |v| format!("{v:.3}{unit_suffix}"));
            let _ = writeln!(
                out,
                "<tr><td><span class=\"badge {}\">{}</span></td><td>{}</td><td class=\"mono\">{measured}</td><td class=\"mono\">{limit}</td><td>{}</td></tr>",
                check.status.css_class(),
                check.status.label(),
                escape_html(&check.name),
                escape_html(&check.detail)
            );
        }
        let _ = writeln!(out, "</tbody></table>");
    } else {
        let _ = writeln!(
            out,
            "<p class=\"muted\" style=\"margin:4px 0 0\">No quality-check results available for this unit.</p>"
        );
    }

    // Mesh stats
    let _ = writeln!(out, "<h3>Mesh Statistics</h3>");
    if let Some(mesh) = &unit.mesh {
        let _ = writeln!(out, "<table><tbody>");
        let file = mesh
            .file
            .as_deref()
            .map(escape_html)
            .unwrap_or_else(|| "\u{2014}".to_owned());
        let file_size = mesh
            .file_bytes
            .map_or_else(|| "\u{2014}".to_owned(), fmt_bytes);
        let volume = mesh
            .volume_mm3
            .map_or_else(|| "Open mesh".to_owned(), |v| format!("{v:.2} mm\u{b3}"));
        let size = mesh.size_mm.map_or_else(|| "\u{2014}".to_owned(), fmt_size);
        let _ = writeln!(
            out,
            "<tr><th>Export file</th><td class=\"mono\">{file}</td><th>File size</th><td class=\"mono\">{file_size}</td></tr>"
        );
        let _ = writeln!(
            out,
            "<tr><th>Triangles</th><td class=\"mono\">{}</td><th>Vertices</th><td class=\"mono\">{}</td></tr>",
            fmt_thousands(mesh.triangles),
            fmt_thousands(mesh.vertices)
        );
        let _ = writeln!(
            out,
            "<tr><th>Volume</th><td class=\"mono\">{volume}</td><th>Size (X \u{d7} Y \u{d7} Z)</th><td class=\"mono\">{size}</td></tr>"
        );
        let _ = writeln!(
            out,
            "<tr><th>Surface area</th><td class=\"mono\">{:.2} mm\u{b2}</td><th>Watertight / closed</th><td class=\"mono\">{}</td></tr>",
            mesh.surface_area_mm2,
            if mesh.closed { "Yes" } else { "No" }
        );
        let _ = writeln!(
            out,
            "<tr><th>Components / loops</th><td class=\"mono\">{} / {}</td><th>Non-manifold edges</th><td class=\"mono\">{}</td></tr>",
            mesh.components, mesh.boundary_loops, mesh.non_manifold_edges
        );
        let _ = writeln!(out, "</tbody></table>");
    } else {
        let _ = writeln!(
            out,
            "<p class=\"muted\" style=\"margin:4px 0 0\">No restoration mesh statistics available for this unit.</p>"
        );
    }

    let _ = writeln!(out, "</section>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AnatomyDesign, ContactDesign, InnerSurfaceOverrides, Scan, ScanRole};

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn sample_case() -> Case {
        let mut case = Case::new("CASE-2026-042");
        case.notes = "Check distal contact on 16.".into();
        case.material = Material::lithium_disilicate();
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(t(15), RestorationKind::Pontic);
        case.set_unit(t(16), RestorationKind::Crown);
        assert!(case.set_connected(t(14), t(15), true));
        assert!(case.set_connected(t(15), t(16), true));
        case.scans.push(Scan {
            role: ScanRole::Upper,
            file: "upper.stl".into(),
        });
        case.design.jaw_frame = Some(JawFrame {
            origin: [1.0, 2.0, 3.0],
            occlusal: [0.0, 0.0, 1.0],
            forward: [0.0, 1.0, 0.0],
            upper: Some(true),
        });
        let d14 = case.design.teeth.entry(t(14)).or_default();
        d14.margin = Some(vec![
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::new(4.0, 0.0, 0.0),
            DVec3::new(4.0, 3.0, 0.0),
            DVec3::new(0.0, 3.0, 0.0),
        ]);
        d14.insertion_axis = Some(DVec3::new(0.0, 0.0, 1.0));
        d14.inner_surface = InnerSurfaceOverrides {
            cement_gap: Some(0.065),
            seal_gap: Some(0.015),
            seal_width: Some(0.9),
            transition_width: Some(0.6),
        };
        d14.anatomy = AnatomyDesign {
            mesiodistal: 1.05,
            buccolingual: 0.96,
            height: 1.02,
            wear: 0.15,
            cusp_height: 0.85,
            rotation_deg: 4.5,
            offset: [0.1, -0.2, 0.3],
            keep_min_thickness: true,
        };
        d14.contacts = ContactDesign {
            proximal_contact: -0.03,
            occlusal_clearance: 0.05,
        };
        case
    }

    fn sample_mesh_stats() -> MeshStats {
        MeshStats {
            file: Some("CASE-2026-042_14_crown.stl".into()),
            triangles: 12_400,
            vertices: 6_202,
            bounds_min_mm: Some([-4.0, -4.5, 0.0]),
            bounds_max_mm: Some([4.2, 4.7, 7.8]),
            size_mm: Some([8.2, 9.2, 7.8]),
            surface_area_mm2: 285.4,
            volume_mm3: Some(196.75),
            closed: true,
            components: 1,
            boundary_loops: 0,
            non_manifold_edges: 0,
            consistently_oriented: true,
            file_bytes: Some(620_084),
        }
    }

    #[test]
    fn json_round_trips_and_contains_every_parameter_of_a_sample_case() {
        let case = sample_case();
        let mesh = sample_mesh_stats();
        let quality = QualityReport::from_checks(mesh_quality_checks(&mesh, Some(0.012)));

        let mut options = ReportOptions {
            generated_at: Some("2026-12-16T21:00:00Z".into()),
            dentcraft_version: Some("0.2.1".into()),
            ..Default::default()
        };
        options.unit_extras.insert(
            t(14),
            UnitReportExtras {
                library: Some("DentCraft parametric".into()),
                mesh: Some(mesh.clone()),
                quality_checks: Some(quality.clone()),
            },
        );

        let report = DesignReport::from_case(&case, &options);
        let json = report.to_json();

        // Round-trips through serde and validated parser identically.
        let via_serde: DesignReport = serde_json::from_str(&json).unwrap();
        let via_parser = DesignReport::from_json(&json).unwrap();
        assert_eq!(via_serde, report);
        assert_eq!(via_parser, report);

        // Metadata and privacy.
        assert_eq!(via_serde.format, REPORT_FORMAT);
        assert_eq!(via_serde.schema_version, REPORT_SCHEMA_VERSION);
        assert_eq!(via_serde.case_id, "CASE-2026-042");
        assert_eq!(via_serde.patient_name, None);
        assert!(!json.contains("patient_name"), "{json}");
        assert_eq!(via_serde.generated_at, "2026-12-16T21:00:00Z");
        assert_eq!(via_serde.dentcraft_version, "0.2.1");
        assert!(!json.contains("Check distal contact"), "{json}");
        assert!(!json.contains("\"notes\""), "{json}");
        assert_eq!(via_serde.jaw_frame, case.design.jaw_frame);

        // Material limits.
        assert_eq!(via_serde.material.name, "Lithium disilicate");
        assert_eq!(via_serde.material.cement_gap_mm, 0.05);
        assert_eq!(via_serde.material.cement_gap_range_mm, [0.02, 0.15]);
        assert_eq!(via_serde.material.margin_seal_width_mm, 0.8);
        assert_eq!(via_serde.material.margin_seal_width_range_mm, [0.2, 2.0]);
        assert_eq!(via_serde.material.min_occlusal_thickness_mm, 1.5);
        assert_eq!(via_serde.material.min_wall_thickness_mm, 1.0);
        assert_eq!(via_serde.material.min_connector_area_mm2, 16.0);
        assert_eq!(via_serde.material.tool_diameter_mm, Some(1.2));

        // Units ordered along the upper arch (16, 15, 14).
        let order: Vec<Fdi> = via_serde.units.iter().map(|u| u.tooth).collect();
        assert_eq!(order, vec![t(16), t(15), t(14)]);
        assert_eq!(via_serde.connectors.len(), 2);

        // Every parameter of tooth 14 (overridden + custom anatomy + contacts + mesh + quality).
        let u14 = via_serde.units.iter().find(|u| u.tooth == t(14)).unwrap();
        assert_eq!(u14.kind, RestorationKind::Crown);
        assert_eq!(u14.material, via_serde.material);
        assert_eq!(u14.connected_to, vec![t(15)]);
        assert!(u14.parameters.margin.defined);
        assert_eq!(u14.parameters.margin.point_count, 4);
        assert!((u14.parameters.margin.length_mm.unwrap() - 14.0).abs() < 1e-12);
        assert_eq!(
            u14.parameters.insertion_axis.direction,
            Some([0.0, 0.0, 1.0])
        );
        assert!(
            (u14.parameters
                .insertion_axis
                .tilt_from_occlusal_deg
                .unwrap())
            .abs()
                < 1e-12
        );
        assert_eq!(u14.parameters.inner_surface.cement_gap_mm, 0.065);
        assert!(u14.parameters.inner_surface.cement_gap_overridden);
        assert_eq!(u14.parameters.inner_surface.seal_gap_mm, 0.015);
        assert!(u14.parameters.inner_surface.seal_gap_overridden);
        assert_eq!(u14.parameters.inner_surface.seal_width_mm, 0.9);
        assert!(u14.parameters.inner_surface.seal_width_overridden);
        assert_eq!(u14.parameters.inner_surface.transition_width_mm, 0.6);
        assert!(u14.parameters.inner_surface.transition_width_overridden);
        assert_eq!(u14.parameters.thickness.min_occlusal_mm, 1.5);
        assert_eq!(u14.parameters.thickness.min_wall_mm, 1.0);
        assert_eq!(u14.parameters.thickness.margin_thickness_mm, 0.08);
        assert_eq!(u14.parameters.thickness.thickness_ramp_mm, 1.0);
        assert_eq!(u14.parameters.anatomy.mesiodistal_scale, 1.05);
        assert_eq!(u14.parameters.anatomy.buccolingual_scale, 0.96);
        assert_eq!(u14.parameters.anatomy.height_scale, 1.02);
        assert_eq!(u14.parameters.anatomy.wear, 0.15);
        assert_eq!(u14.parameters.anatomy.cusp_height_scale, 0.85);
        assert_eq!(u14.parameters.anatomy.rotation_deg, 4.5);
        assert_eq!(u14.parameters.anatomy.offset_mm, [0.1, -0.2, 0.3]);
        assert!(u14.parameters.anatomy.keep_min_thickness);
        assert_eq!(
            u14.parameters.anatomy.library.as_deref(),
            Some("DentCraft parametric")
        );
        assert_eq!(u14.parameters.contacts.proximal_contact_mm, -0.03);
        assert_eq!(u14.parameters.contacts.occlusal_clearance_mm, 0.05);
        assert_eq!(u14.mesh, Some(mesh));
        assert_eq!(u14.quality_checks, Some(quality));

        // Tooth 16 inherits material & algorithm defaults cleanly.
        let u16 = via_serde.units.iter().find(|u| u.tooth == t(16)).unwrap();
        assert_eq!(u16.parameters.inner_surface.cement_gap_mm, 0.05);
        assert!(!u16.parameters.inner_surface.cement_gap_overridden);
        assert_eq!(u16.parameters.inner_surface.seal_gap_mm, 0.0);
        assert_eq!(u16.parameters.inner_surface.seal_width_mm, 0.8);
        assert_eq!(u16.parameters.inner_surface.transition_width_mm, 0.5);
        assert_eq!(u16.parameters.contacts.proximal_contact_mm, -0.02);
        assert_eq!(u16.parameters.contacts.occlusal_clearance_mm, 0.0);
        assert!(u16.parameters.anatomy.keep_min_thickness);
        assert_eq!(u16.mesh, None);
        assert_eq!(u16.quality_checks, None);
    }

    #[test]
    fn keep_min_thickness_off_is_recorded_in_json_and_html_and_defaults_true_on_legacy_json() {
        let mut case = sample_case();
        case.design
            .teeth
            .entry(t(14))
            .or_default()
            .anatomy
            .keep_min_thickness = false;
        let report = DesignReport::from_case(
            &case,
            &ReportOptions {
                generated_at: Some("2026-12-25T13:00:00Z".into()),
                ..Default::default()
            },
        );
        let u14 = report.units.iter().find(|u| u.tooth == t(14)).unwrap();
        assert!(!u14.parameters.anatomy.keep_min_thickness);
        let json = report.to_json();
        assert!(json.contains("\"keep_min_thickness\": false"), "{json}");
        let parsed = DesignReport::from_json(&json).unwrap();
        assert_eq!(parsed, report);

        let html = report.to_html();
        assert!(html.contains("Keep minimum thickness"), "{html}");
        assert!(html.contains(">Off<"), "{html}");

        // Legacy report.json without `keep_min_thickness` deserializes with `true`.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for unit in value["units"].as_array_mut().unwrap() {
            assert!(
                unit["parameters"]["anatomy"]
                    .as_object_mut()
                    .unwrap()
                    .remove("keep_min_thickness")
                    .is_some()
            );
        }
        let legacy = serde_json::to_string(&value).unwrap();
        let parsed_legacy = DesignReport::from_json(&legacy).unwrap();
        let legacy_u14 = parsed_legacy
            .units
            .iter()
            .find(|u| u.tooth == t(14))
            .unwrap();
        assert!(legacy_u14.parameters.anatomy.keep_min_thickness);
    }

    #[test]
    fn patient_name_is_omitted_unless_supplied_and_placeholder_case_id_falls_back() {
        let case = Case::new("Untitled case");
        let report = DesignReport::from_case(
            &case,
            &ReportOptions {
                fallback_case_id: Some("lab-99".into()),
                generated_at: Some("2026-12-16T00:00:00Z".into()),
                ..Default::default()
            },
        );
        assert_eq!(report.case_id, "lab-99");
        assert_eq!(report.patient_name, None);
        let html = report.to_html();
        assert!(!html.contains(">Patient<"), "{html}");

        let with_patient = DesignReport::from_case(
            &case,
            &ReportOptions {
                patient_name: Some("A. Smith".into()),
                generated_at: Some("2026-12-16T00:00:00Z".into()),
                ..Default::default()
            },
        );
        assert_eq!(with_patient.case_id, "untitled-case");
        assert_eq!(with_patient.patient_name.as_deref(), Some("A. Smith"));
        assert!(with_patient.to_html().contains("A. Smith"));
    }

    #[test]
    fn html_is_self_contained_and_escapes_special_characters() {
        let mut case = sample_case();
        case.name = "Case <1 & \"2\">".into();
        case.notes = "Private patient note: Jane Doe".into();
        let mesh = sample_mesh_stats();
        let mut options = ReportOptions {
            patient_name: Some("Patient <script>alert(1)</script>".into()),
            generated_at: Some("2026-12-16T21:00:00Z".into()),
            ..Default::default()
        };
        options.unit_extras.insert(
            t(14),
            UnitReportExtras {
                library: Some("Lab <Lib>".into()),
                mesh: Some(mesh.clone()),
                quality_checks: Some(QualityReport::from_checks(mesh_quality_checks(
                    &mesh,
                    Some(0.01),
                ))),
            },
        );
        let report = DesignReport::from_case(&case, &options);
        let json = report.to_json();
        assert!(
            !json.contains("Private patient note"),
            "case notes must not be exported to JSON"
        );
        let html = report.to_html();
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<style>"));
        assert!(
            !html.contains("http://"),
            "must not reference external URLs"
        );
        assert!(
            !html.contains("https://"),
            "must not reference external URLs"
        );
        assert!(
            !html.contains("<link "),
            "must not load external stylesheets"
        );
        assert!(!html.contains("<script"), "must escape or omit script tags");
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(
            !html.contains("Private patient note"),
            "case notes must not be exported to HTML"
        );
        assert!(html.contains("Case &lt;1 &amp; &quot;2&quot;&gt;"));
        assert!(html.contains("12,400"));
        assert!(html.contains("196.75 mm\u{b3}"));
        assert!(html.contains("8.20 \u{d7} 9.20 \u{d7} 7.80 mm"));
    }

    #[test]
    fn write_to_dir_writes_both_report_json_and_report_html() {
        let dir =
            std::env::temp_dir().join(format!("dentcraft-report-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let report = DesignReport::from_case(&sample_case(), &ReportOptions::default());
        let (json_path, html_path) = report.write_to_dir(&dir).unwrap();
        assert_eq!(json_path.file_name().unwrap(), REPORT_JSON_NAME);
        assert_eq!(html_path.file_name().unwrap(), REPORT_HTML_NAME);
        let loaded =
            DesignReport::from_json(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(loaded, report);
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("CASE-2026-042"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn quality_status_precedence_and_error_validation() {
        let mut bad_mesh = sample_mesh_stats();
        bad_mesh.closed = false;
        bad_mesh.boundary_loops = 2;
        bad_mesh.volume_mm3 = None;
        bad_mesh.components = 2;
        let q = QualityReport::from_checks(mesh_quality_checks(&bad_mesh, Some(0.08)));
        assert_eq!(q.status, QualityStatus::Fail);
        assert_eq!(
            q.checks
                .iter()
                .find(|c| c.id == "margin_fit")
                .unwrap()
                .status,
            QualityStatus::Warn
        );

        let wrong = r#"{"format":"other","schema_version":1,"case_id":"x","generated_at":"2026-01-01T00:00:00Z","dentcraft_version":"0.2.1","material":{"name":"Z","cement_gap_mm":0.05,"cement_gap_range_mm":[0.0,0.2],"margin_seal_width_mm":0.8,"margin_seal_width_range_mm":[0.0,2.0],"min_occlusal_thickness_mm":0.7,"min_wall_thickness_mm":0.5,"min_connector_area_mm2":9.0}}"#;
        assert!(matches!(
            DesignReport::from_json(wrong),
            Err(ReportError::WrongFormat { .. })
        ));
        let newer = wrong
            .replace("\"other\"", "\"dentcraft-design-report\"")
            .replace(":1,", ":99,");
        assert!(matches!(
            DesignReport::from_json(&newer),
            Err(ReportError::TooNew { version: 99 })
        ));
    }

    #[test]
    fn utc_timestamp_formatting_matches_known_dates() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01T00:00:00Z");
        // 2026-12-16T21:49:41Z = 1797457781
        assert_eq!(format_utc_timestamp(1_797_457_781), "2026-12-16T21:49:41Z");
    }

    #[test]
    fn json_numbers_reload_exactly() {
        // A crown volume that serde_json's default float parser reloads one ULP low; the report
        // compares measured values exactly, so it needs the `float_roundtrip` feature.
        let volumes: Vec<f64> = std::iter::once(114.173_813_786_907_16)
            .chain((1..2000).map(|i| f64::from(i).sqrt() * std::f64::consts::PI))
            .collect();
        let json = serde_json::to_string(&volumes).unwrap();
        let reloaded: Vec<f64> = serde_json::from_str(&json).unwrap();
        assert_eq!(reloaded, volumes);
    }
}
