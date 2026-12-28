//! Headless multi-case ZIP export: loads one or more ready `.dentcraft` cases, rebuilds their
//! restorations via [`dentcraft_design::build_saved_case_package`], and packages per-unit STLs
//! with open JSON sidecars into one ZIP archive.

use std::path::{Path, PathBuf};

use dentcraft_anatomy::ToothLibrary;
use dentcraft_design::{SavedCaseBuildOptions, build_saved_case_package};
use dentcraft_io::{ExportZipOptions, ExportZipReport, write_export_zip};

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

    let build_options = SavedCaseBuildOptions {
        simplify: options.simplify,
        grid_step_mm: options.grid_step_mm,
    };
    let mut packages = Vec::with_capacity(case_paths.len());
    for case_path in case_paths {
        let package = build_saved_case_package(case_path, library.as_ref(), &build_options)?;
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
