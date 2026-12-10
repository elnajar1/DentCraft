//! Model Context Protocol (MCP) server for DentCraft.
//!
//! Exposes DentCraft's headless workflow, geometry, measurement, export and offscreen rendering
//! capabilities over the official Rust MCP SDK (`rmcp`, Apache-2.0) using stdio transport.
//!
//! Every tool returns structured JSON with lengths in millimetres (`mm`), areas in `mm2`,
//! volumes in `mm3`, and angles in degrees (`deg`).

mod engine;
pub mod params;
mod state;

use std::sync::{Arc, Mutex};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ProtocolVersion, ServerCapabilities, ServerConfig,
};
use rmcp::{ErrorData as McpError, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use serde::Serialize;

use crate::engine::Engine;
use crate::params::*;

/// DentCraft MCP server holding one active case session.
#[derive(Clone)]
pub struct DentCraftMcp {
    engine: Arc<Mutex<Engine>>,
    tool_router: ToolRouter<Self>,
}

impl Default for DentCraftMcp {
    fn default() -> Self {
        Self::new()
    }
}

impl DentCraftMcp {
    pub fn new() -> Self {
        Self {
            engine: Arc::new(Mutex::new(Engine::default())),
            tool_router: Self::tool_router(),
        }
    }

    fn run_engine<T: Serialize>(
        &self,
        f: impl FnOnce(&mut Engine) -> Result<T, String>,
    ) -> Result<CallToolResult, McpError> {
        let mut guard = self
            .engine
            .lock()
            .map_err(|_| McpError::internal_error("server state mutex poisoned", None))?;
        match f(&mut guard) {
            Ok(value) => {
                let json = serde_json::to_string_pretty(&value)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?;
                Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
            }
            Err(msg) => {
                let payload = serde_json::json!({ "error": msg });
                Ok(CallToolResult::error(vec![ContentBlock::text(
                    payload.to_string(),
                )]))
            }
        }
    }
}

#[tool_router]
impl DentCraftMcp {
    /// Open a `.dentcraft` case file or create a new case from scan meshes and a tooth chart.
    #[tool(
        name = "open_case",
        description = "Open an existing .dentcraft case or create a new case from scan paths \
                       (.stl/.ply/.obj) and an FDI tooth chart. Returns structured case metadata \
                       with scan bounds in mm."
    )]
    pub async fn open_case(
        &self,
        Parameters(args): Parameters<OpenCaseArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.open_case(args))
    }

    /// Return structured JSON metadata for the open case, loaded scans, material limits and units.
    #[tool(
        name = "case_info",
        description = "Inspect the open case: material limits (mm / mm2), scans, tooth units, \
                       connectors, design progress and validation issues."
    )]
    pub async fn case_info(&self) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.case_info())
    }

    /// List the planned workflow steps and their current status for the open case.
    #[tool(
        name = "list_steps",
        description = "List the ordered workflow steps for the open case, their status \
                       (pending/active/done/skipped) and applicable FDI teeth."
    )]
    pub async fn list_steps(&self) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.list_steps())
    }

    /// Automatically detect the preparation margin loop on a tooth from a seed point (mm).
    #[tool(
        name = "detect_margin",
        description = "Detect the closed preparation margin curve on a tooth from a 3D seed point \
                       (mm) and optional occlusal axis. Returns point count, perimeter (mm), \
                       centroid (mm) and sampled margin points (mm)."
    )]
    pub async fn detect_margin(
        &self,
        Parameters(args): Parameters<DetectMarginArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.detect_margin(args))
    }

    /// Set a tooth's margin from explicit 3D points (mm), tracing or snapping to the scan surface.
    #[tool(
        name = "set_margin_points",
        description = "Set a tooth's preparation margin from an ordered closed loop of 3D points \
                       (mm). Uses ridge-snapped tracing for sparse clicks or direct surface \
                       following for dense curves."
    )]
    pub async fn set_margin_points(
        &self,
        Parameters(args): Parameters<SetMarginPointsArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.set_margin_points(args))
    }

    /// Set a design parameter (cement gap, thickness, contacts, anatomy, or material), clamped to allowed ranges.
    #[tool(
        name = "set_parameter",
        description = "Set a design parameter (cement_gap, seal_gap, seal_width, transition_width, \
                       min_occlusal_thickness, min_wall_thickness, margin_thickness, \
                       proximal_contact, occlusal_clearance, mesiodistal, buccolingual, height, \
                       cusp_height, wear, rotation_deg, or material). Values are clamped to the \
                       material's allowed range and returned in mm."
    )]
    pub async fn set_parameter(
        &self,
        Parameters(args): Parameters<SetParameterArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.set_parameter(args))
    }

    /// Compute insertion axis, inner surface, anatomic crown and optional contact adaptation for one tooth.
    #[tool(
        name = "design_crown",
        description = "Design a full crown for an FDI tooth: computes insertion axis, blocked-out \
                       inner surface with cement gap, library or parametric crown shell enforcing \
                       minimum thickness, and optional occlusal adaptation. Returns dimensions and \
                       thickness report in mm."
    )]
    pub async fn design_crown(
        &self,
        Parameters(args): Parameters<DesignCrownArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.design_crown(args))
    }

    /// Report bridge readiness and connector constraints (full bridge geometry lands in Phase 4).
    #[tool(
        name = "design_bridge",
        description = "Inspect or run bridge design for connected units. Full bridge geometry \
                       (common axis, pontic base, connectors and merged STL) lands in Phase 4; \
                       returns structured status, units, connectors and material minimum area (mm2)."
    )]
    pub async fn design_bridge(
        &self,
        Parameters(args): Parameters<DesignBridgeArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.design_bridge(args))
    }

    /// Measure a designed crown, inner surface, loaded scan, or mesh file (size, area, volume, closed, thickness).
    #[tool(
        name = "measure",
        description = "Measure geometry metrics in mm / mm2 / mm3: bounding box size, surface area, \
                       watertight status, volume, component count, boundary loops, non-manifold \
                       edges, minimum wall thickness (mm) and connector area limits (mm2)."
    )]
    pub async fn measure(
        &self,
        Parameters(args): Parameters<MeasureArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.measure(args))
    }

    /// Export a designed crown, inner surface, or scan to an STL/PLY/OBJ file on disk.
    #[tool(
        name = "export_stl",
        description = "Export a designed crown, inner surface, or scan to STL (or PLY/OBJ) on disk \
                       and return file size and geometry summary in mm."
    )]
    pub async fn export_stl(
        &self,
        Parameters(args): Parameters<ExportStlArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.export_stl(args))
    }

    /// Render an offscreen PNG screenshot of the current scene using `dentcraft-render`.
    #[tool(
        name = "screenshot",
        description = "Render the loaded scans, margins and designed crowns to a PNG image via \
                       dentcraft-render's headless renderer. Supports occlusal, facial, lingual, \
                       left, right and bottom views in dark or light theme."
    )]
    pub async fn screenshot(
        &self,
        Parameters(args): Parameters<ScreenshotArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.screenshot(args))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DentCraftMcp {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.protocol_version = ProtocolVersion::V_2025_03_26;
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.server_info = Implementation::new("dentcraft-mcp", env!("CARGO_PKG_VERSION"));
        info.instructions = Some(
            "DentCraft headless dental CAD MCP server. All geometric units are millimetres (mm), \
             areas are mm2, volumes are mm3. Call open_case first, then detect_margin or \
             set_margin_points, optionally set_parameter, then design_crown, measure, export_stl \
             and screenshot."
                .into(),
        );
        info
    }
}

/// Starts the DentCraft MCP server on standard input/output (JSON-RPC over stdio).
pub async fn run_stdio() -> Result<(), Box<dyn std::error::Error>> {
    let server = DentCraftMcp::new();
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_design::{StumpParams, prepared_stump};
    use dentcraft_io::{load_mesh, save_mesh};
    use serde_json::Value;

    fn extract_json(result: &CallToolResult) -> Value {
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text().map(|t| t.text.as_str()))
            .expect("tool returned text JSON");
        serde_json::from_str(text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"))
    }

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dentcraft-mcp-test-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn full_synthetic_crown_workflow_through_mcp_tools() {
        let dir = temp_dir("crown");
        let stump = prepared_stump(&StumpParams::default()).unwrap();
        let scan_path = dir.join("lower_prep.stl");
        save_mesh(&scan_path, &stump.mesh).unwrap();

        let server = DentCraftMcp::new();

        // 1. open_case
        let open_res = server
            .open_case(Parameters(OpenCaseArgs {
                name: Some("synthetic-mcp-36".into()),
                material: Some("zirconia".into()),
                scans: vec![ScanInput {
                    path: scan_path.display().to_string(),
                    role: "lower".into(),
                }],
                units: vec![UnitInput {
                    tooth: 36,
                    kind: "crown".into(),
                }],
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(open_res.is_error, Some(true), "{open_res:?}");
        let open_json = extract_json(&open_res);
        assert_eq!(open_json["name"], "synthetic-mcp-36");
        assert_eq!(open_json["scans"].as_array().unwrap().len(), 1);
        assert_eq!(open_json["units"].as_array().unwrap().len(), 1);

        // 2. case_info & list_steps
        let info_res = server.case_info().await.unwrap();
        assert_ne!(info_res.is_error, Some(true));
        let steps_res = server.list_steps().await.unwrap();
        assert_ne!(steps_res.is_error, Some(true));
        let steps_json = extract_json(&steps_res);
        let step_ids: Vec<&str> = steps_json["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert!(step_ids.contains(&"margin"));
        assert!(step_ids.contains(&"anatomy"));
        assert!(step_ids.contains(&"finish"));

        // 3. set_margin_points using the synthetic stump's known margin polyline
        let margin_pts: Vec<[f64; 3]> = stump.margin.iter().map(|p| p.to_array()).collect();
        let margin_res = server
            .set_margin_points(Parameters(SetMarginPointsArgs {
                tooth: 36,
                points_mm: margin_pts,
                mode: Some("follow".into()),
            }))
            .await
            .unwrap();
        assert_ne!(margin_res.is_error, Some(true), "{margin_res:?}");
        let margin_json = extract_json(&margin_res);
        assert_eq!(margin_json["tooth"], 36);
        assert!(margin_json["perimeter_mm"].as_f64().unwrap() > 10.0);

        // 4. set_parameter — verify clamping to material/step ranges
        let clamp_res = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: Some(36),
                parameter: "cement_gap".into(),
                value: Some(0.95), // above 0.20 mm max -> clamped
                string_value: None,
            }))
            .await
            .unwrap();
        let clamp_json = extract_json(&clamp_res);
        assert_eq!(clamp_json["clamped"], true);
        assert!((clamp_json["applied"].as_f64().unwrap() - 0.2).abs() < 1e-9);

        // Set a realistic cement gap and verify thickness clamping against zirconia minimum
        let gap_res = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: Some(36),
                parameter: "cement_gap".into(),
                value: Some(0.05),
                string_value: None,
            }))
            .await
            .unwrap();
        assert_eq!(extract_json(&gap_res)["clamped"], false);

        let wall_res = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: Some(36),
                parameter: "min_wall_thickness".into(),
                value: Some(0.1), // below zirconia 0.5 mm minimum -> clamped
                string_value: None,
            }))
            .await
            .unwrap();
        let wall_json = extract_json(&wall_res);
        assert_eq!(wall_json["clamped"], true);
        assert!((wall_json["applied"].as_f64().unwrap() - 0.5).abs() < 1e-9);

        // 5. design_crown
        let crown_res = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: Some([0.0, 0.0, 1.0]),
                prep_seed_mm: None,
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.08),
            }))
            .await
            .unwrap();
        assert_ne!(crown_res.is_error, Some(true), "{crown_res:?}");
        let crown_json = extract_json(&crown_res);
        assert_eq!(crown_json["tooth"], 36);
        assert_eq!(crown_json["closed"], true);
        assert!(crown_json["volume_mm3"].as_f64().unwrap() > 10.0);
        assert!(crown_json["min_thickness_mm"].as_f64().unwrap() > 0.05);

        // 6. measure
        let meas_res = server
            .measure(Parameters(MeasureArgs {
                target: Some("crown".into()),
                tooth: Some(36),
                ..MeasureArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(meas_res.is_error, Some(true), "{meas_res:?}");
        let meas_json = extract_json(&meas_res);
        assert_eq!(meas_json["closed"], true);
        assert_eq!(meas_json["components"], 1);
        assert_eq!(meas_json["boundary_loops"], 0);
        assert_eq!(meas_json["non_manifold_edges"], 0);
        assert!(meas_json["min_thickness_mm"].as_f64().unwrap() > 0.05);

        // 7. export_stl and round-trip verify
        let stl_path = dir.join("crown_36.stl");
        let exp_res = server
            .export_stl(Parameters(ExportStlArgs {
                path: stl_path.display().to_string(),
                tooth: Some(36),
                target: Some("crown".into()),
                scan_role: None,
            }))
            .await
            .unwrap();
        assert_ne!(exp_res.is_error, Some(true), "{exp_res:?}");
        let exp_json = extract_json(&exp_res);
        assert_eq!(exp_json["closed"], true);
        assert!(exp_json["bytes"].as_u64().unwrap() > 100);

        let reloaded = load_mesh(&stl_path).unwrap();
        assert!(reloaded.is_closed());
        assert_eq!(
            reloaded.triangle_count(),
            crown_json["triangles"].as_u64().unwrap() as usize
        );

        // 8. design_bridge reports structured Phase 4 status
        let bridge_res = server
            .design_bridge(Parameters(DesignBridgeArgs {
                teeth: vec![35, 36, 37],
            }))
            .await
            .unwrap();
        let bridge_json = extract_json(&bridge_res);
        assert_eq!(bridge_json["status"], "not_implemented_phase4");
        assert_eq!(bridge_json["min_connector_area_mm2"], 9.0);

        // 9. screenshot (if a GPU adapter is present on this machine)
        let png_path = dir.join("crown_36.png");
        let shot_res = server
            .screenshot(Parameters(ScreenshotArgs {
                output_path: Some(png_path.display().to_string()),
                view: Some("occlusal".into()),
                width: Some(320),
                height: Some(240),
                theme: Some("dark".into()),
                focus_tooth: Some(36),
            }))
            .await
            .unwrap();
        if shot_res.is_error != Some(true) {
            assert!(png_path.exists());
            assert!(std::fs::metadata(&png_path).unwrap().len() > 200);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn detect_margin_finds_loop_on_synthetic_prepared_tooth() {
        use dentcraft_design::{ToothParams, prepared_tooth};

        let dir = temp_dir("detect");
        let tooth = prepared_tooth(&ToothParams::default()).unwrap();
        let scan_path = dir.join("lower_tooth.stl");
        save_mesh(&scan_path, &tooth.mesh).unwrap();

        let server = DentCraftMcp::new();
        let open_res = server
            .open_case(Parameters(OpenCaseArgs {
                name: Some("synthetic-detect-36".into()),
                scans: vec![ScanInput {
                    path: scan_path.display().to_string(),
                    role: "lower".into(),
                }],
                units: vec![UnitInput {
                    tooth: 36,
                    kind: "crown".into(),
                }],
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(open_res.is_error, Some(true), "{open_res:?}");

        let top = tooth
            .mesh
            .positions
            .iter()
            .copied()
            .max_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();
        let det_res = server
            .detect_margin(Parameters(DetectMarginArgs {
                tooth: 36,
                seed_mm: top.to_array(),
                axis: Some([0.0, 0.0, 1.0]),
            }))
            .await
            .unwrap();
        assert_ne!(det_res.is_error, Some(true), "{det_res:?}");
        let det_json = extract_json(&det_res);
        assert_eq!(det_json["tooth"], 36);
        assert_eq!(det_json["mode"], "detect");
        assert!(det_json["point_count"].as_u64().unwrap() >= 20);
        assert!(det_json["perimeter_mm"].as_f64().unwrap() > 10.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_router_lists_all_expected_tools() {
        let server = DentCraftMcp::new();
        let names: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        for expected in [
            "open_case",
            "case_info",
            "list_steps",
            "detect_margin",
            "set_margin_points",
            "set_parameter",
            "design_crown",
            "design_bridge",
            "measure",
            "export_stl",
            "screenshot",
        ] {
            assert!(
                names.iter().any(|n| n == expected),
                "missing tool '{expected}' in {names:?}"
            );
        }
    }
}
