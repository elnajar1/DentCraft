//! The DentCraft case model: teeth, restorations, pontic bases, scans, materials and design reports.

mod case;
mod design;
mod material;
mod report;
mod tooth;

pub use case::{
    Case, CaseFileError, CaseIssue, CaseRepair, Connector, RestorationKind, Scan, ScanRole, Unit,
};
pub use design::{
    AnatomyDesign, ContactAdaptMode, ContactDesign, ContactDisc, Design, ExclusionBrushDab,
    InnerSurfaceOverrides, JawFrame, MarginControl, PonticBaseDesign, PonticBaseKind, ToothDesign,
};
pub use material::{InvalidMaterial, Material};
pub use report::{
    AnatomyParameters, ConnectorReport, ContactParameters, DEFAULT_MARGIN_THICKNESS_MM,
    DEFAULT_SEAL_GAP_MM, DEFAULT_THICKNESS_RAMP_MM, DEFAULT_TRANSITION_WIDTH_MM, DesignReport,
    InnerSurfaceParameters, InsertionAxisParameters, MARGIN_FIT_PASS_MM, MARGIN_FIT_WARN_MM,
    MarginParameters, MaterialReport, MeshStats, QualityCheck, QualityReport, QualityStatus,
    REPORT_FORMAT, REPORT_HTML_NAME, REPORT_JSON_NAME, REPORT_SCHEMA_VERSION, ReportError,
    ReportOptions, ThicknessParameters, UnitParameters, UnitReport, UnitReportExtras,
    format_utc_timestamp, mesh_quality_checks, resolve_case_id, sanitize_case_filename,
    unit_export_file_name, utc_timestamp_now,
};
pub use tooth::{Arch, Fdi, InvalidFdi, ToothType};
