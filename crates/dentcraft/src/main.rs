//! DentCraft desktop application.

mod anatomy_step;
mod app;
mod args;
mod auto_design;
mod axis_step;
mod bidi;
mod brand;
mod browser;
mod case_setup;
mod chart;
mod color_maps;
mod connectors_step;
mod contacts_step;
mod crash;
mod design_objects;
mod document;
mod export_step;
mod history;
mod i18n;
mod icon_svg;
mod inner_step;
mod loader;
mod margin_edit;
mod margin_step;
mod objects;
mod objects_panel;
mod orient_step;
mod pontic_step;
mod recovery;
mod report;
mod selection;
mod step_parameters;
mod step_view;
mod theme;
mod toolbar;
mod tools;
mod tooth_view;
mod viewport;
mod widgets;
mod workflow_panel;
mod workspace;

use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use clap::Parser;
use eframe::egui;

use crate::app::{DentCraftApp, StartOptions};
use crate::args::{Args, DEFAULT_SIZE, OpenArg};

fn main() -> ExitCode {
    let args = Args::parse();
    let screenshot = args.screenshot.is_some();
    // Crash logs are kept for every run; a screenshot run never touches the user's recovery
    // files.
    let data = crash::data_dir();
    // Nor does an instance that cannot take its lock: other instances would take its file for a
    // crash's. The user is told at start.
    let mut recovery_off = None;
    let instance = data.as_deref().filter(|_| !screenshot).and_then(|data| {
        match recovery::start(&recovery::recovery_dir(data), std::process::id()) {
            Ok(lock) => Some((data, lock)),
            Err(err) => {
                eprintln!("dentcraft: recovery is off: {err}");
                recovery_off = Some(err);
                None
            }
        }
    });
    let recovery = instance
        .as_ref()
        .map(|(data, _)| recovery::recovery_path(data));
    // A recovery file left by another (crashed) instance is offered for restore at start-up.
    let restore = instance.as_ref().and_then(|(data, _)| {
        recovery::leftover(&recovery::recovery_dir(data), std::process::id())
    });
    crash::install_panic_hook(data.as_deref().map(crash::crash_log_dir), recovery.clone());
    let [w, h] = args.size.unwrap_or(DEFAULT_SIZE);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("DentCraft")
        .with_app_id(crash::APP_ID)
        .with_inner_size([w as f32, h as f32])
        .with_min_inner_size([960.0, 600.0])
        .with_drag_and_drop(true);
    if let Some(logo) = app::logo_image() {
        let (width, height) = logo.dimensions();
        viewport = viewport.with_icon(Arc::new(egui::IconData {
            rgba: logo.into_raw(),
            width,
            height,
        }));
    }
    let options = eframe::NativeOptions {
        viewport,
        // The scene renderer brings its own MSAA and depth; egui's pass must have neither.
        multisampling: 0,
        depth_buffer: 0,
        // An explicit size or a screenshot run must not be overridden by the saved window.
        persist_window: !screenshot && args.size.is_none(),
        ..Default::default()
    };

    let exit_code = Arc::new(Mutex::new(None));
    let tooth_library = args.tooth_library_dir();
    let start = StartOptions {
        files: args.files,
        case: args.case,
        view: args.view,
        theme: args.theme.map(Into::into),
        language: args.lang.map(Into::into),
        hide: args.hide,
        workspace_menu_open: args.open == Some(OpenArg::WorkspaceMenu),
        case_setup_open: args.open == Some(OpenArg::CaseSetup),
        about_open: args.open == Some(OpenArg::About),
        expert_open: args.open == Some(OpenArg::ExpertStrip),
        screenshot: args.screenshot,
        measure: args.measure,
        orient: args.orient,
        margin: args.margin,
        margin_points: args.margin_points,
        step: args.step.map(Into::into),
        tooth: args.tooth,
        section: args.section,
        export: args.export,
        tooth_library,
        recovery,
        recovery_lock: instance.map(|(_, lock)| lock),
        restore,
        recovery_off,
        exit_after: args.exit_after,
        exit_code: exit_code.clone(),
    };
    let result = eframe::run_native(
        "DentCraft",
        options,
        Box::new(move |cc| Ok(Box::new(DentCraftApp::new(cc, start)))),
    );
    if let Err(err) = result {
        eprintln!("dentcraft: {err}");
        return ExitCode::FAILURE;
    }
    if screenshot {
        // Closing the window before the capture counts as a failure.
        let code = exit_code.lock().ok().and_then(|c| *c).unwrap_or(1);
        return ExitCode::from(code);
    }
    ExitCode::SUCCESS
}
