//! Typed MCP tool input and output payloads. All lengths are in millimetres (`mm`),
//! areas in `mm2`, volumes in `mm3`, and angles in degrees (`deg`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One scan file to attach when creating a case via [`OpenCaseArgs`].
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct ScanInput {
    /// Path to an `.stl`, `.ply`, or `.obj` scan mesh file.
    pub path: String,
    /// Scan role: `upper`, `lower`, `upper_pre_op`, `lower_pre_op`, `bite`, or `other`.
    pub role: String,
}

/// One tooth restoration entry for [`OpenCaseArgs`].
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct UnitInput {
    /// FDI tooth code (e.g. `11`–`18`, `21`–`28`, `31`–`38`, `41`–`48`).
    pub tooth: u8,
    /// Restoration kind: `crown`, `coping`, `inlay`, `onlay`, `veneer`, or `pontic`.
    pub kind: String,
}

/// Input arguments for `open_case`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct OpenCaseArgs {
    /// Optional path to an existing `.dentcraft` case file. When supplied, its scans,
    /// chart, material and saved design are loaded; `scans`, `units`, `connectors`, and
    /// `material` can still override or extend it.
    pub case_file: Option<String>,
    /// Case display name (used when creating a new case without `case_file`).
    pub name: Option<String>,
    /// Material preset name: `zirconia` (3Y), `zirconia_4y`, `zirconia_5y`,
    /// `lithium_disilicate`, `printed_resin`, `pmma`, or `wax`.
    pub material: Option<String>,
    /// Scans to load (paths and roles).
    #[serde(default)]
    pub scans: Vec<ScanInput>,
    /// Tooth chart restorations to configure.
    #[serde(default)]
    pub units: Vec<UnitInput>,
    /// Connected adjacent tooth pairs for bridges, e.g. `[[14, 15], [15, 16]]`. Both teeth must be
    /// adjacent crown, coping or pontic units (pontics already connect to such neighbours).
    #[serde(default)]
    pub connectors: Vec<[u8; 2]>,
    /// Optional folder containing a user tooth library (`library.json` + meshes).
    /// When omitted (`None`), uses `DENTCRAFT_TOOTH_LIBRARY` if set and non-empty, then
    /// falls back to the built-in parametric library. Pass `""` to skip
    /// `DENTCRAFT_TOOTH_LIBRARY` and use the built-in parametric library directly.
    pub tooth_library: Option<String>,
}

/// Input arguments for `detect_margin`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct DetectMarginArgs {
    /// FDI tooth code whose margin should be detected.
    pub tooth: u8,
    /// Seed point on or near the preparation in scan coordinates (mm).
    pub seed_mm: [f64; 3],
    /// Optional approximate occlusal/insertion axis; estimated from the scan when omitted.
    pub axis: Option<[f64; 3]>,
}

/// Input arguments for `set_margin_points`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct SetMarginPointsArgs {
    /// FDI tooth code whose margin is being set.
    pub tooth: u8,
    /// Ordered closed-loop points along the preparation margin in scan coordinates (mm).
    /// At least 3 points are required.
    pub points_mm: Vec<[f64; 3]>,
    /// Optional tracing mode: `"trace"` (snap sparse clicks along the sharpest ridge) or
    /// `"follow"` (snap a dense polyline directly to mesh vertices). Defaults to `"trace"`
    /// for fewer than 12 points and `"follow"` for 12 or more points.
    pub mode: Option<String>,
}

/// Input arguments for `set_parameter`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct SetParameterArgs {
    /// FDI tooth code (required for per-tooth parameters; optional for `material`).
    pub tooth: Option<u8>,
    /// Parameter name: `cement_gap`, `seal_gap`, `seal_width`, `transition_width`,
    /// `min_occlusal_thickness`, `min_wall_thickness`, `margin_thickness`,
    /// `proximal_contact`, `occlusal_clearance`, `mesiodistal`, `buccolingual`,
    /// `height`, `cusp_height`, `wear`, `rotation_deg`, `material`, or for pontic units
    /// `pontic_base` and `pontic_clearance`.
    pub parameter: String,
    /// Numeric value in millimetres (or factor/degrees for anatomy parameters).
    pub value: Option<f64>,
    /// String value (used when `parameter` is `"material"` or `"pontic_base"`: `ovate`,
    /// `modified_ridge_lap`, or `sanitary`).
    pub string_value: Option<String>,
}

/// Input arguments for `design_crown`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct DesignCrownArgs {
    /// FDI tooth code of the crown unit to design.
    pub tooth: u8,
    /// Optional explicit insertion axis (unit or non-unit vector). When omitted, uses the
    /// tooth's stored axis or computes the best low-undercut axis automatically.
    pub insertion_axis: Option<[f64; 3]>,
    /// Optional point inside the preparation (mm) to flood-fill the die region inside the
    /// margin. Automatically raycast from above the margin centroid when omitted.
    pub prep_seed_mm: Option<[f64; 3]>,
    /// Whether to adapt occlusal contacts against the antagonist scan when loaded (default `true`).
    pub adapt_contacts: Option<bool>,
    /// Optional inner-surface sampling grid step in mm (`0.01`–`0.1`, default `0.025`).
    pub grid_step_mm: Option<f64>,
}

/// Input arguments for `design_bridge`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct DesignBridgeArgs {
    /// Optional FDI tooth codes of one connected bridge (any order). Uses the case's first
    /// multi-unit bridge when omitted.
    #[serde(default)]
    pub teeth: Vec<u8>,
    /// Share one insertion axis across all crown abutments (default `true`, as in the app).
    /// `false` designs each abutment as `design_crown` does (its stored axis, else its own best
    /// axis).
    pub common_axis: Option<bool>,
    /// Optional fixed common insertion axis (unit or non-unit vector). When omitted with
    /// `common_axis` on, the best low-undercut common axis is searched.
    pub insertion_axis: Option<[f64; 3]>,
    /// Whether to adapt abutment occlusal contacts against the antagonist scan (default `true`).
    pub adapt_contacts: Option<bool>,
    /// Optional inner-surface sampling grid step in mm for the abutments (`0.01`–`0.1`).
    pub grid_step_mm: Option<f64>,
}

/// Input arguments for `measure`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct MeasureArgs {
    /// What to measure: `"crown"` (default when `tooth` is set), `"inner_surface"`,
    /// `"scan"`, or `"file"`.
    pub target: Option<String>,
    /// FDI tooth code (for `"crown"` or `"inner_surface"`).
    pub tooth: Option<u8>,
    /// Scan role (for `"scan"`, e.g. `"upper"`, `"lower"`).
    pub scan_role: Option<String>,
    /// Mesh path on disk (for `"file"`).
    pub path: Option<String>,
}

/// Input arguments for `export_stl`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct ExportStlArgs {
    /// Output mesh path (`.stl`, `.ply`, or `.obj`; `.stl` recommended for CAM).
    pub path: String,
    /// FDI tooth code to export (required for `"crown"` and `"inner_surface"`).
    pub tooth: Option<u8>,
    /// What to export: `"crown"` (default), `"inner_surface"`, or `"scan"`.
    pub target: Option<String>,
    /// Scan role when `target` is `"scan"`.
    pub scan_role: Option<String>,
}

/// Input arguments for `screenshot`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct ScreenshotArgs {
    /// Output PNG path. When omitted, writes to a temporary PNG file and returns its path.
    pub output_path: Option<String>,
    /// View preset: `"occlusal"`, `"facial"`, `"lingual"`, `"left"`, `"right"`, or `"bottom"`.
    /// Defaults to `"occlusal"`.
    pub view: Option<String>,
    /// Image width in pixels (64–4096, default 1280).
    pub width: Option<u32>,
    /// Image height in pixels (64–4096, default 800).
    pub height: Option<u32>,
    /// Background theme: `"dark"` (default) or `"light"`.
    pub theme: Option<String>,
    /// Optional FDI tooth code to focus/frame the camera on.
    pub focus_tooth: Option<u8>,
}

// ---------------------------------------------------------------------------
// Structured JSON outputs (all lengths mm, areas mm2, volumes mm3)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct MaterialInfo {
    pub name: String,
    pub cement_gap_mm: f64,
    pub margin_seal_width_mm: f64,
    pub min_occlusal_thickness_mm: f64,
    pub min_wall_thickness_mm: f64,
    pub min_connector_area_mm2: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ScanInfo {
    pub role: String,
    pub path: String,
    pub vertices: usize,
    pub triangles: usize,
    pub bounds_min_mm: Option<[f64; 3]>,
    pub bounds_max_mm: Option<[f64; 3]>,
    pub size_mm: Option<[f64; 3]>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UnitStatus {
    pub tooth: u8,
    pub kind: String,
    pub has_margin: bool,
    pub margin_point_count: usize,
    pub insertion_axis: Option<[f64; 3]>,
    pub has_inner_surface: bool,
    pub has_crown: bool,
    pub cement_gap_mm: f64,
    pub seal_gap_mm: f64,
    pub seal_width_mm: f64,
    pub transition_width_mm: f64,
    pub min_occlusal_thickness_mm: f64,
    pub min_wall_thickness_mm: f64,
    pub margin_thickness_mm: f64,
    pub proximal_contact_mm: f64,
    pub occlusal_clearance_mm: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct CaseInfoOutput {
    pub name: String,
    pub material: MaterialInfo,
    pub tooth_library: Option<String>,
    pub units: Vec<UnitStatus>,
    pub connectors: Vec<[u8; 2]>,
    pub scans: Vec<ScanInfo>,
    pub validation_issues: Vec<String>,
    pub workflow_progress: [usize; 2],
    /// What `open_case` repaired in a damaged case file; left out when nothing was.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub repairs: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StepInfo {
    pub index: usize,
    pub id: String,
    pub title: String,
    pub summary: String,
    pub optional: bool,
    pub status: String,
    pub teeth: Vec<u8>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ListStepsOutput {
    pub current_index: usize,
    pub finished: bool,
    pub steps: Vec<StepInfo>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MarginOutput {
    pub tooth: u8,
    pub mode: String,
    pub point_count: usize,
    pub vertex_count: usize,
    pub perimeter_mm: f64,
    pub centroid_mm: [f64; 3],
    pub axis: Option<[f64; 3]>,
    pub points_mm: Vec<[f64; 3]>,
    /// True when automatic detection succeeded only via a fallback pass (tapered wall
    /// or stump-top recentering); the margin may sit above the finish line and should
    /// be checked by a technician.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fallback_pass: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct SetParameterOutput {
    pub tooth: Option<u8>,
    pub parameter: String,
    pub unit: String,
    pub requested: Option<f64>,
    pub applied: Option<f64>,
    pub clamped: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub string_value: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ContactSummary {
    pub adapted: bool,
    pub min_occlusal_distance_mm: Option<f64>,
    pub mesial_contact_mm: Option<f64>,
    pub distal_contact_mm: Option<f64>,
    pub moved_area_mm2: f64,
    pub thickness_ok: bool,
    /// Distance still missing to a target because moving further would fold the crown.
    pub fold_shortfall_mm: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DesignCrownOutput {
    pub tooth: u8,
    pub template_source: String,
    pub insertion_axis: [f64; 3],
    pub vertices: usize,
    pub triangles: usize,
    pub closed: bool,
    pub size_mm: Option<[f64; 3]>,
    pub surface_area_mm2: f64,
    pub volume_mm3: Option<f64>,
    pub min_thickness_mm: f64,
    pub thickened_area_mm2: f64,
    pub max_thickening_mm: f64,
    pub contacts: Option<ContactSummary>,
    pub notes: Vec<String>,
}

/// Shared bridge insertion axis and its undercut metrics.
#[derive(Clone, Debug, Serialize)]
pub struct CommonAxisOutput {
    pub axis: [f64; 3],
    /// `true` when the axis came from `insertion_axis`, `false` when it was searched.
    pub fixed: bool,
    pub total_undercut_area_mm2: f64,
    pub min_draft_deg: f64,
    pub max_margin_overhang_mm: Option<f64>,
    pub tilt_deg: f64,
    pub abutments: Vec<u8>,
}

/// Measured tissue clearance of a shaped pontic base.
#[derive(Clone, Debug, Serialize)]
pub struct PonticBaseOutput {
    /// `ovate`, `modified_ridge_lap`, or `sanitary`.
    pub kind: String,
    pub clearance_mm: f64,
    pub target_clearance_mm: f64,
    pub min_distance_mm: f64,
    pub mean_contact_distance_mm: f64,
    pub max_shortfall_mm: f64,
    pub clamped_vertices: usize,
}

/// One designed bridge unit (abutment crown or pontic).
#[derive(Clone, Debug, Serialize)]
pub struct BridgeUnitOutput {
    pub tooth: u8,
    pub kind: String,
    pub template_source: String,
    pub insertion_axis: Option<[f64; 3]>,
    pub vertices: usize,
    pub triangles: usize,
    pub closed: bool,
    pub size_mm: Option<[f64; 3]>,
    pub volume_mm3: Option<f64>,
    pub min_thickness_mm: Option<f64>,
    pub pontic_base: Option<PonticBaseOutput>,
    pub notes: Vec<String>,
}

/// Minimum cross-section area of one connector against the material minimum.
#[derive(Clone, Debug, Serialize)]
pub struct ConnectorCheckOutput {
    pub teeth: [u8; 2],
    pub area_mm2: Option<f64>,
    pub min_area_mm2: f64,
    /// `ok`, `marginal` (within 10 % above the minimum), `below_minimum`, or `error`.
    pub status: String,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DesignBridgeOutput {
    /// `designed` when every connector meets the material minimum, else
    /// `connector_below_minimum` (or `connector_error` when a connector could not be measured).
    pub status: String,
    pub message: String,
    pub teeth: Vec<u8>,
    pub connectors: Vec<[u8; 2]>,
    pub min_connector_area_mm2: f64,
    pub common_axis: Option<CommonAxisOutput>,
    pub units: Vec<BridgeUnitOutput>,
    pub connector_checks: Vec<ConnectorCheckOutput>,
    pub validation_issues: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MeasureOutput {
    pub target: String,
    pub tooth: Option<u8>,
    pub vertices: usize,
    pub triangles: usize,
    pub bounds_min_mm: Option<[f64; 3]>,
    pub bounds_max_mm: Option<[f64; 3]>,
    pub size_mm: Option<[f64; 3]>,
    pub surface_area_mm2: f64,
    pub closed: bool,
    pub volume_mm3: Option<f64>,
    pub components: usize,
    pub boundary_loops: usize,
    pub non_manifold_edges: usize,
    pub min_thickness_mm: Option<f64>,
    pub thickened_area_mm2: Option<f64>,
    pub connector_area_mm2: Option<f64>,
    pub min_connector_area_mm2: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExportStlOutput {
    pub path: String,
    pub target: String,
    pub tooth: Option<u8>,
    pub vertices: usize,
    pub triangles: usize,
    pub closed: bool,
    pub size_mm: Option<[f64; 3]>,
    pub volume_mm3: Option<f64>,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ScreenshotOutput {
    pub path: String,
    pub width_px: u32,
    pub height_px: u32,
    pub view: String,
    pub theme: String,
    pub adapter: String,
    pub rendered_objects: Vec<String>,
}
