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

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ProtocolVersion, ServerCapabilities, ServerConfig,
};
use rmcp::{ErrorData as McpError, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};

use crate::engine::Engine;
use crate::params::*;

/// Dedicated geometry worker stack size (64 MiB), matching the desktop app's worker threads so
/// deep BVH / margin-tracing recursion never overflows the default OS thread stack.
const WORKER_STACK_BYTES: usize = 64 * 1024 * 1024;

type Work = Box<dyn FnOnce(&mut Engine) + Send + 'static>;

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected internal panic".to_string()
    }
}

/// DentCraft MCP server holding one active case session on a dedicated 64 MiB worker thread.
#[derive(Clone)]
pub struct DentCraftMcp {
    worker: mpsc::UnboundedSender<Work>,
    tool_router: ToolRouter<Self>,
}

impl Default for DentCraftMcp {
    fn default() -> Self {
        Self::new()
    }
}

impl DentCraftMcp {
    pub fn new() -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Work>();
        std::thread::Builder::new()
            .name("dentcraft-mcp-worker".into())
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || {
                let mut engine = Engine::default();
                while let Some(job) = rx.blocking_recv() {
                    job(&mut engine);
                }
            })
            .expect("spawn dentcraft-mcp geometry worker thread");
        Self {
            worker: tx,
            tool_router: Self::tool_router(),
        }
    }

    async fn run_engine<T: Serialize + Send + 'static>(
        &self,
        f: impl FnOnce(&mut Engine) -> Result<T, String> + Send + 'static,
    ) -> Result<CallToolResult, McpError> {
        let (reply_tx, reply_rx) = oneshot::channel::<Result<Result<T, String>, String>>();
        let job: Work = Box::new(move |engine| {
            let outcome = catch_unwind(AssertUnwindSafe(|| f(engine)))
                .map_err(|payload| format!("internal panic: {}", panic_message(payload.as_ref())));
            let _ = reply_tx.send(outcome);
        });
        self.worker
            .send(job)
            .map_err(|_| McpError::internal_error("geometry worker thread stopped", None))?;
        let outcome = reply_rx
            .await
            .map_err(|_| McpError::internal_error("geometry worker dropped response", None))?;
        match outcome {
            Ok(Ok(value)) => {
                let json = serde_json::to_string_pretty(&value)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?;
                Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
            }
            Ok(Err(msg)) | Err(msg) => {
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
        self.run_engine(|e| e.open_case(args)).await
    }

    /// Return structured JSON metadata for the open case, loaded scans, material limits and units.
    #[tool(
        name = "case_info",
        description = "Inspect the open case: material limits (mm / mm2), scans, tooth units, \
                       connectors, design progress and validation issues."
    )]
    pub async fn case_info(&self) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.case_info()).await
    }

    /// List the planned workflow steps and their current status for the open case.
    #[tool(
        name = "list_steps",
        description = "List the ordered workflow steps for the open case, their status \
                       (pending/active/done/skipped) and applicable FDI teeth."
    )]
    pub async fn list_steps(&self) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.list_steps()).await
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
        self.run_engine(|e| e.detect_margin(args)).await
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
        self.run_engine(|e| e.set_margin_points(args)).await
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
        self.run_engine(|e| e.set_parameter(args)).await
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
        self.run_engine(|e| e.design_crown(args)).await
    }

    /// Design one connected bridge end to end: common axis, abutment crowns, pontics, connectors.
    #[tool(
        name = "design_bridge",
        description = "Design one connected bridge end to end, as the app does: one common \
                       insertion axis across the crown abutments (searched, or fixed with \
                       insertion_axis; common_axis false designs each abutment as design_crown does), each \
                       abutment crown, each pontic placed in its gap with its base shaped against \
                       the gingiva (set_parameter pontic_base / pontic_clearance), and the \
                       connector cross-section check against the material minimum (mm2). Units \
                       export one by one with export_stl target crown."
    )]
    pub async fn design_bridge(
        &self,
        Parameters(args): Parameters<DesignBridgeArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_engine(|e| e.design_bridge(args)).await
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
        self.run_engine(|e| e.measure(args)).await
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
        self.run_engine(|e| e.export_stl(args)).await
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
        self.run_engine(|e| e.screenshot(args)).await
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
                value: Some(0.95), // above zirconia 0.15 mm max -> clamped
                string_value: None,
            }))
            .await
            .unwrap();
        let clamp_json = extract_json(&clamp_res);
        assert_eq!(clamp_json["clamped"], true);
        assert!((clamp_json["applied"].as_f64().unwrap() - 0.15).abs() < 1e-9);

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

        // 8. design_bridge refuses teeth that are not one connected bridge
        let bridge_res = server
            .design_bridge(Parameters(DesignBridgeArgs {
                teeth: vec![35, 36, 37],
                ..DesignBridgeArgs::default()
            }))
            .await
            .unwrap();
        assert_eq!(bridge_res.is_error, Some(true), "{bridge_res:?}");
        let msg = extract_json(&bridge_res)["error"].to_string();
        assert!(msg.contains("tooth 35 is not configured"), "{msg}");

        // 9. screenshot: assert valid PNG output unless the host genuinely has no GPU adapter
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
        if shot_res.is_error == Some(true) {
            let err = extract_json(&shot_res);
            let msg = err["error"].as_str().unwrap_or("");
            assert!(
                msg.contains("no GPU adapter"),
                "screenshot failed unexpectedly: {msg}"
            );
        } else {
            let shot_json = extract_json(&shot_res);
            assert_eq!(shot_json["width_px"], 320);
            assert_eq!(shot_json["height_px"], 240);
            let bytes = std::fs::read(&png_path).expect("PNG written to disk");
            assert!(bytes.len() > 200, "PNG file unexpectedly small");
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "output does not have a valid PNG signature"
            );
            let decoded = image::load_from_memory(&bytes).expect("valid PNG image");
            assert_eq!(decoded.width(), 320);
            assert_eq!(decoded.height(), 240);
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

    /// One lower scan holding two prepared stumps (teeth 34 and 36) 18 mm apart and a gingiva
    /// ridge in the gap between them (tooth 35), with the stumps' margins.
    fn three_unit_bridge_scan() -> (dentcraft_mesh::TriMesh, Vec<[f64; 3]>, Vec<[f64; 3]>) {
        use glam::DVec3;
        let stump = prepared_stump(&StumpParams::default()).unwrap();
        let shifted = |dx: f64| {
            let mut mesh = stump.mesh.clone();
            for p in &mut mesh.positions {
                p.x += dx;
            }
            let margin: Vec<[f64; 3]> = stump
                .margin
                .iter()
                .map(|p| (*p + DVec3::new(dx, 0.0, 0.0)).to_array())
                .collect();
            (mesh, margin)
        };
        let (mut scan, margin_34) = shifted(-9.0);
        let (right, margin_36) = shifted(9.0);
        scan.merge(&right);
        // Ridge crest along X between the plates (|x| <= 4), 0.4 mm above their tops.
        let (nx, ny) = (32, 40);
        let mut positions = Vec::new();
        for iy in 0..=ny {
            let fy = iy as f64 / ny as f64 * 2.0 - 1.0;
            for ix in 0..=nx {
                let fx = ix as f64 / nx as f64 * 2.0 - 1.0;
                positions.push(DVec3::new(fx * 4.0, fy * 5.5, 0.3 + 0.4 * (1.0 - fy * fy)));
            }
        }
        let cols = (nx + 1) as u32;
        let mut triangles = Vec::new();
        for iy in 0..ny as u32 {
            for ix in 0..nx as u32 {
                let a = iy * cols + ix;
                triangles.push([a, a + 1, a + cols + 1]);
                triangles.push([a, a + cols + 1, a + cols]);
            }
        }
        scan.merge(&dentcraft_mesh::TriMesh::new(positions, triangles));
        (scan, margin_34, margin_36)
    }

    fn bridge_case_args(scan_path: &std::path::Path, connectors: Vec<[u8; 2]>) -> OpenCaseArgs {
        OpenCaseArgs {
            name: Some("synthetic-bridge-34-36".into()),
            material: Some("zirconia".into()),
            scans: vec![ScanInput {
                path: scan_path.display().to_string(),
                role: "lower".into(),
            }],
            units: vec![
                UnitInput {
                    tooth: 34,
                    kind: "crown".into(),
                },
                UnitInput {
                    tooth: 35,
                    kind: "pontic".into(),
                },
                UnitInput {
                    tooth: 36,
                    kind: "crown".into(),
                },
            ],
            connectors,
            ..OpenCaseArgs::default()
        }
    }

    /// An agent drives a 3-unit bridge (two prepared stumps and a gap) through the MCP tools
    /// alone: units and connectors, margins, pontic base style and clearance, one common
    /// insertion axis, abutment crowns, a shaped pontic, the connector area check and the export
    /// of every unit.
    #[tokio::test]
    async fn three_unit_bridge_designs_end_to_end_through_mcp_tools() {
        let dir = temp_dir("bridge");
        let (scan, margin_34, margin_36) = three_unit_bridge_scan();
        let scan_path = dir.join("lower_bridge.stl");
        save_mesh(&scan_path, &scan).unwrap();

        let server = DentCraftMcp::new();
        let open = server
            .open_case(Parameters(bridge_case_args(
                &scan_path,
                vec![[34, 35], [35, 36]],
            )))
            .await
            .unwrap();
        assert_ne!(open.is_error, Some(true), "{open:?}");
        assert_eq!(
            extract_json(&open)["connectors"],
            serde_json::json!([[34, 35], [35, 36]])
        );

        for (tooth, margin) in [(34, margin_34), (36, margin_36)] {
            let res = server
                .set_margin_points(Parameters(SetMarginPointsArgs {
                    tooth,
                    points_mm: margin,
                    mode: Some("follow".into()),
                }))
                .await
                .unwrap();
            assert_ne!(res.is_error, Some(true), "{res:?}");
        }

        let base = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: Some(35),
                parameter: "pontic_base".into(),
                value: None,
                string_value: Some("Sanitary".into()),
            }))
            .await
            .unwrap();
        assert_ne!(base.is_error, Some(true), "{base:?}");
        assert_eq!(extract_json(&base)["string_value"], "sanitary");
        let clearance = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: Some(35),
                parameter: "pontic_clearance".into(),
                value: Some(0.9),
                string_value: None,
            }))
            .await
            .unwrap();
        let clearance = extract_json(&clearance);
        assert_eq!(clearance["clamped"], true);
        assert_eq!(clearance["applied"], 0.5);

        let bridge = server
            .design_bridge(Parameters(DesignBridgeArgs {
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.08),
                ..DesignBridgeArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(bridge.is_error, Some(true), "{bridge:?}");
        let bridge = extract_json(&bridge);
        assert_eq!(bridge["teeth"], serde_json::json!([34, 35, 36]));

        // One searched axis shared by both abutments, close to the stumps' common path (+Z).
        let common = &bridge["common_axis"];
        assert_eq!(common["fixed"], false);
        assert_eq!(common["abutments"], serde_json::json!([34, 36]));
        let axis: Vec<f64> = serde_json::from_value(common["axis"].clone()).unwrap();
        assert!(axis[2] > 0.95, "common axis {axis:?}");
        let units = bridge["units"].as_array().unwrap();
        assert_eq!(units.len(), 3);
        for unit in units.iter().filter(|u| u["kind"] == "crown") {
            assert_eq!(unit["insertion_axis"], common["axis"], "{unit}");
            assert_eq!(unit["closed"], true, "{unit}");
        }

        // The pontic is closed and its sanitary base keeps the 2 mm gap plus the clearance.
        let pontic = units.iter().find(|u| u["tooth"] == 35).unwrap();
        assert_eq!(pontic["kind"], "pontic");
        assert_eq!(pontic["closed"], true, "{pontic}");
        let base = &pontic["pontic_base"];
        assert_eq!(base["kind"], "sanitary");
        assert!((base["target_clearance_mm"].as_f64().unwrap() - 2.5).abs() < 1e-9);
        assert!(
            base["min_distance_mm"].as_f64().unwrap() >= 2.45,
            "pontic base {base}"
        );

        // Both connectors are measured against the zirconia minimum.
        let checks = bridge["connector_checks"].as_array().unwrap();
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0]["teeth"], serde_json::json!([34, 35]));
        assert_eq!(checks[1]["teeth"], serde_json::json!([35, 36]));
        for check in checks {
            assert_eq!(check["min_area_mm2"], 9.0);
            let area = check["area_mm2"].as_f64().expect("measured area");
            assert!(area.is_finite() && area >= 0.0, "{check}");
            let status = check["status"].as_str().unwrap();
            assert_eq!(status == "below_minimum", area < 9.0, "{check}");
        }
        let expected_status = if checks.iter().any(|c| c["status"] == "below_minimum") {
            "connector_below_minimum"
        } else {
            "designed"
        };
        assert_eq!(bridge["status"], expected_status);

        // Every unit, the pontic included, measures and exports like a crown.
        let measured = extract_json(
            &server
                .measure(Parameters(MeasureArgs {
                    tooth: Some(35),
                    ..MeasureArgs::default()
                }))
                .await
                .unwrap(),
        );
        assert_eq!(measured["closed"], true);
        for tooth in [34, 35, 36] {
            let path = dir.join(format!("unit_{tooth}.stl"));
            let res = server
                .export_stl(Parameters(ExportStlArgs {
                    path: path.display().to_string(),
                    tooth: Some(tooth),
                    target: Some("crown".into()),
                    scan_role: None,
                }))
                .await
                .unwrap();
            assert_ne!(res.is_error, Some(true), "{res:?}");
            assert!(load_mesh(&path).unwrap().is_closed());
        }
        let steps = extract_json(&server.list_steps().await.unwrap());
        for id in ["insertion_axis", "pontic_base", "connectors"] {
            let step = steps["steps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .unwrap_or_else(|| panic!("no {id} step in {steps}"));
            assert_eq!(step["status"], "done", "{step}");
        }

        // A fixed common axis is used as given and reported as fixed.
        let fixed = server
            .design_bridge(Parameters(DesignBridgeArgs {
                teeth: vec![36, 35, 34],
                insertion_axis: Some([0.0, 0.0, 2.0]),
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.08),
                ..DesignBridgeArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(fixed.is_error, Some(true), "{fixed:?}");
        let fixed = extract_json(&fixed);
        assert_eq!(fixed["common_axis"]["fixed"], true);
        assert_eq!(
            fixed["common_axis"]["axis"],
            serde_json::json!([0.0, 0.0, 1.0])
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `open_case` connects units through `Case::set_connected`, so a connector the app would
    /// refuse is refused with the reason, and no case is left open.
    #[tokio::test]
    async fn open_case_refuses_connectors_the_app_refuses() {
        let server = DentCraftMcp::new();
        let scan_path = std::path::Path::new("unused.stl");
        // (connectors, kind of tooth 35: "" drops the unit, None keeps the pontic, message)
        let cases = [
            ([34, 36], None, "adjacent"),
            ([35, 36], Some(""), "tooth 35 has no unit"),
            ([35, 36], Some("inlay"), "tooth 35 is an inlay"),
        ];
        for (connector, unit_35, expected) in cases {
            let mut args = bridge_case_args(scan_path, vec![connector]);
            args.scans.clear();
            match unit_35 {
                Some("") => args.units.retain(|u| u.tooth != 35),
                Some(kind) => args.units[1].kind = kind.into(),
                None => {}
            }
            let res = server.open_case(Parameters(args)).await.unwrap();
            assert_eq!(res.is_error, Some(true), "{expected}: {res:?}");
            let msg = extract_json(&res)["error"].to_string();
            assert!(msg.contains(expected), "{expected}: {msg}");
            let info = server.case_info().await.unwrap();
            assert_eq!(info.is_error, Some(true), "a refused case stays closed");
        }
    }

    /// Bridge and pontic inputs that cannot apply fail with a clear error, before any geometry.
    #[tokio::test]
    async fn design_bridge_and_pontic_parameters_report_clear_errors() {
        let server = DentCraftMcp::new();
        let error = |res: CallToolResult| {
            assert_eq!(res.is_error, Some(true), "{res:?}");
            extract_json(&res)["error"].to_string()
        };

        // Three single crowns: no bridge, and no pontic to take pontic parameters.
        let mut args = bridge_case_args(std::path::Path::new("unused.stl"), Vec::new());
        args.scans.clear();
        args.units[1].kind = "crown".into();
        server.open_case(Parameters(args)).await.unwrap();
        let msg = error(
            server
                .design_bridge(Parameters(DesignBridgeArgs::default()))
                .await
                .unwrap(),
        );
        assert!(msg.contains("the case has no bridge"), "{msg}");
        let msg = error(
            server
                .set_parameter(Parameters(SetParameterArgs {
                    tooth: Some(34),
                    parameter: "pontic_clearance".into(),
                    value: Some(0.1),
                    string_value: None,
                }))
                .await
                .unwrap(),
        );
        assert!(
            msg.contains("applies to pontic units; tooth 34 is a crown"),
            "{msg}"
        );

        // A pontic between two crowns joins them into one bridge [34, 35, 36].
        let mut args = bridge_case_args(std::path::Path::new("unused.stl"), Vec::new());
        args.scans.clear();
        server.open_case(Parameters(args)).await.unwrap();
        let msg = error(
            server
                .set_parameter(Parameters(SetParameterArgs {
                    tooth: Some(35),
                    parameter: "pontic_base".into(),
                    value: None,
                    string_value: Some("flat".into()),
                }))
                .await
                .unwrap(),
        );
        assert!(msg.contains("unknown pontic base 'flat'"), "{msg}");
        let msg = error(
            server
                .design_bridge(Parameters(DesignBridgeArgs {
                    teeth: vec![34, 35],
                    ..DesignBridgeArgs::default()
                }))
                .await
                .unwrap(),
        );
        assert!(
            msg.contains("[34, 35] are not one connected bridge (case bridges: [34, 35, 36])"),
            "{msg}"
        );
        let msg = error(
            server
                .design_bridge(Parameters(DesignBridgeArgs {
                    common_axis: Some(false),
                    insertion_axis: Some([0.0, 0.0, 1.0]),
                    ..DesignBridgeArgs::default()
                }))
                .await
                .unwrap(),
        );
        assert!(msg.contains("needs common_axis true"), "{msg}");
        let msg = error(
            server
                .design_bridge(Parameters(DesignBridgeArgs::default()))
                .await
                .unwrap(),
        );
        assert!(msg.contains("tooth 34 has no margin yet"), "{msg}");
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

    #[tokio::test]
    async fn panic_inside_worker_returns_error_without_poisoning_server() {
        let server = DentCraftMcp::new();
        let panic_res: CallToolResult = server
            .run_engine::<()>(|_| panic!("synthetic worker panic"))
            .await
            .unwrap();
        assert_eq!(panic_res.is_error, Some(true));
        let err = extract_json(&panic_res);
        assert!(
            err["error"]
                .as_str()
                .unwrap_or("")
                .contains("synthetic worker panic"),
            "{err}"
        );

        // Server remains responsive and unpoisoned on subsequent tool calls.
        let after = server.case_info().await.unwrap();
        assert_eq!(after.is_error, Some(true));
        let after_json = extract_json(&after);
        assert!(
            after_json["error"]
                .as_str()
                .unwrap_or("")
                .contains("no case is open"),
            "{after_json}"
        );
    }

    #[tokio::test]
    async fn upper_tooth_detect_margin_flips_stored_lower_jaw_frame_axis() {
        use dentcraft_case::{Case, Fdi, JawFrame, RestorationKind, Scan, ScanRole};
        use dentcraft_design::{ToothParams, prepared_tooth};

        let dir = temp_dir("dual-arch");
        let lower = prepared_tooth(&ToothParams::default()).unwrap();
        let mut upper_mesh = lower.mesh.clone();
        for p in &mut upper_mesh.positions {
            p.z = -p.z;
        }
        for tri in &mut upper_mesh.triangles {
            tri.swap(1, 2);
        }

        let lower_path = dir.join("lower.stl");
        let upper_path = dir.join("upper.stl");
        save_mesh(&lower_path, &lower.mesh).unwrap();
        save_mesh(&upper_path, &upper_mesh).unwrap();

        // Save a .dentcraft case with a stored lower-arch jaw frame (+Z occlusal).
        let mut case = Case::new("dual-arch-axis");
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
        case.set_unit(Fdi::new(16).unwrap(), RestorationKind::Crown);
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: lower_path.clone(),
        });
        case.scans.push(Scan {
            role: ScanRole::Upper,
            file: upper_path.clone(),
        });
        case.design.jaw_frame = Some(JawFrame {
            origin: [0.0, 0.0, 0.0],
            occlusal: [0.0, 0.0, 1.0],
            forward: [0.0, 1.0, 0.0],
            upper: Some(false),
        });
        let case_path = dir.join("dual_arch.dentcraft");
        case.save(&case_path).unwrap();

        let server = DentCraftMcp::new();
        let open_res = server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(case_path.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(open_res.is_error, Some(true), "{open_res:?}");

        // Lower tooth keeps +Z from the lower-arch jaw frame.
        let lower_top = lower
            .mesh
            .positions
            .iter()
            .copied()
            .max_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();
        let det_lower = server
            .detect_margin(Parameters(DetectMarginArgs {
                tooth: 36,
                seed_mm: lower_top.to_array(),
                axis: None,
            }))
            .await
            .unwrap();
        assert_ne!(det_lower.is_error, Some(true), "{det_lower:?}");
        let lower_axis_z = extract_json(&det_lower)["axis"][2].as_f64().unwrap();
        assert!(
            lower_axis_z > 0.5,
            "expected +Z occlusal axis for lower tooth, got {lower_axis_z}"
        );

        // Upper tooth with axis: None must flip the lower jaw_frame's +Z occlusal direction to -Z.
        let upper_tip = upper_mesh
            .positions
            .iter()
            .copied()
            .min_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();
        let det_upper = server
            .detect_margin(Parameters(DetectMarginArgs {
                tooth: 16,
                seed_mm: upper_tip.to_array(),
                axis: None,
            }))
            .await
            .unwrap();
        assert_ne!(det_upper.is_error, Some(true), "{det_upper:?}");
        let det_json = extract_json(&det_upper);
        let axis_z = det_json["axis"][2].as_f64().unwrap();
        assert!(
            axis_z < -0.5,
            "expected flipped -Z occlusal axis for upper tooth, got {:?}",
            det_json["axis"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn changing_material_or_contacts_invalidates_cached_crown() {
        let dir = temp_dir("invalidate");
        let stump = prepared_stump(&StumpParams::default()).unwrap();
        let scan_path = dir.join("lower_prep.stl");
        save_mesh(&scan_path, &stump.mesh).unwrap();

        let server = DentCraftMcp::new();
        server
            .open_case(Parameters(OpenCaseArgs {
                name: Some("invalidate-test".into()),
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

        let margin_pts: Vec<[f64; 3]> = stump.margin.iter().map(|p| p.to_array()).collect();
        server
            .set_margin_points(Parameters(SetMarginPointsArgs {
                tooth: 36,
                points_mm: margin_pts,
                mode: Some("follow".into()),
            }))
            .await
            .unwrap();

        let built = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: Some([0.0, 0.0, 1.0]),
                prep_seed_mm: None,
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.1),
            }))
            .await
            .unwrap();
        assert_ne!(built.is_error, Some(true), "{built:?}");

        // Changing occlusal_clearance invalidates the cached crown.
        let occl = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: Some(36),
                parameter: "occlusal_clearance".into(),
                value: Some(0.05),
                string_value: None,
            }))
            .await
            .unwrap();
        assert_ne!(occl.is_error, Some(true), "{occl:?}");
        let stale_measure = server
            .measure(Parameters(MeasureArgs {
                target: Some("crown".into()),
                tooth: Some(36),
                ..MeasureArgs::default()
            }))
            .await
            .unwrap();
        assert_eq!(stale_measure.is_error, Some(true));

        // Rebuild, then change material; both inner_surface and crown must be invalidated.
        let rebuilt = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: Some([0.0, 0.0, 1.0]),
                prep_seed_mm: None,
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.1),
            }))
            .await
            .unwrap();
        assert_ne!(rebuilt.is_error, Some(true), "{rebuilt:?}");

        let mat = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: None,
                parameter: "material".into(),
                value: None,
                string_value: Some("lithium_disilicate".into()),
            }))
            .await
            .unwrap();
        assert_ne!(mat.is_error, Some(true), "{mat:?}");

        let stale_export = server
            .export_stl(Parameters(ExportStlArgs {
                path: dir.join("stale.stl").display().to_string(),
                tooth: Some(36),
                target: Some("crown".into()),
                scan_role: None,
            }))
            .await
            .unwrap();
        assert_eq!(stale_export.is_error, Some(true));

        let stale_inner = server
            .measure(Parameters(MeasureArgs {
                target: Some("inner_surface".into()),
                tooth: Some(36),
                ..MeasureArgs::default()
            }))
            .await
            .unwrap();
        assert_eq!(stale_inner.is_error, Some(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn changing_margin_recomputes_auto_insertion_axis() {
        let dir = temp_dir("remargin-axis");
        let stump = prepared_stump(&StumpParams::default()).unwrap();
        let scan_path = dir.join("lower_prep.stl");
        save_mesh(&scan_path, &stump.mesh).unwrap();

        let server = DentCraftMcp::new();
        server
            .open_case(Parameters(OpenCaseArgs {
                name: Some("remargin-axis".into()),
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

        let margin_pts: Vec<[f64; 3]> = stump.margin.iter().map(|p| p.to_array()).collect();
        server
            .set_margin_points(Parameters(SetMarginPointsArgs {
                tooth: 36,
                points_mm: margin_pts.clone(),
                mode: Some("follow".into()),
            }))
            .await
            .unwrap();

        // Build with auto-computed insertion axis (insertion_axis: None).
        let built = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: None,
                prep_seed_mm: None,
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.1),
            }))
            .await
            .unwrap();
        assert_ne!(built.is_error, Some(true), "{built:?}");
        let info_before = extract_json(&server.case_info().await.unwrap());
        assert!(info_before["units"][0]["insertion_axis"].is_array());

        // Setting a new margin clears the auto-computed insertion axis.
        let remargin = server
            .set_margin_points(Parameters(SetMarginPointsArgs {
                tooth: 36,
                points_mm: margin_pts.clone(),
                mode: Some("follow".into()),
            }))
            .await
            .unwrap();
        assert_ne!(remargin.is_error, Some(true), "{remargin:?}");
        let info_after = extract_json(&server.case_info().await.unwrap());
        assert!(
            info_after["units"][0]["insertion_axis"].is_null(),
            "auto insertion axis should clear when margin changes: {info_after}"
        );

        // An explicitly provided insertion axis is preserved across margin edits.
        let explicit = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: Some([0.0, 0.0, 1.0]),
                prep_seed_mm: None,
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.1),
            }))
            .await
            .unwrap();
        assert_ne!(explicit.is_error, Some(true), "{explicit:?}");
        server
            .set_margin_points(Parameters(SetMarginPointsArgs {
                tooth: 36,
                points_mm: margin_pts,
                mode: Some("follow".into()),
            }))
            .await
            .unwrap();
        let info_explicit = extract_json(&server.case_info().await.unwrap());
        assert!(
            info_explicit["units"][0]["insertion_axis"].is_array(),
            "explicit insertion axis should be preserved: {info_explicit}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn design_crown_rejects_non_crown_restoration_kinds() {
        let dir = temp_dir("non-crown");
        let stump = prepared_stump(&StumpParams::default()).unwrap();
        let scan_path = dir.join("lower_prep.stl");
        save_mesh(&scan_path, &stump.mesh).unwrap();

        let server = DentCraftMcp::new();
        server
            .open_case(Parameters(OpenCaseArgs {
                name: Some("non-crown-check".into()),
                scans: vec![ScanInput {
                    path: scan_path.display().to_string(),
                    role: "lower".into(),
                }],
                units: vec![
                    UnitInput {
                        tooth: 35,
                        kind: "pontic".into(),
                    },
                    UnitInput {
                        tooth: 36,
                        kind: "inlay".into(),
                    },
                ],
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();

        for tooth in [35u8, 36u8] {
            let res = server
                .design_crown(Parameters(DesignCrownArgs {
                    tooth,
                    insertion_axis: Some([0.0, 0.0, 1.0]),
                    prep_seed_mm: None,
                    adapt_contacts: Some(false),
                    grid_step_mm: Some(0.1),
                }))
                .await
                .unwrap();
            assert_eq!(res.is_error, Some(true), "tooth {tooth} should be rejected");
            let err = extract_json(&res);
            assert!(
                err["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("only supports crown units"),
                "{err}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn design_crown_respects_keep_min_thickness_off_and_adapts_contacts() {
        use dentcraft_case::{Case, Fdi, Material, RestorationKind, Scan, ScanRole};
        use dentcraft_mesh::TriMesh;
        use glam::DVec3;

        let dir = temp_dir("keep-min-thickness");
        let lib_dir = dir.join("lib");
        std::fs::create_dir_all(&lib_dir).unwrap();
        let (rows, cols) = (10, 40);
        let mut dome_pos = Vec::new();
        for r in 0..rows {
            let phi = std::f64::consts::FRAC_PI_2 * r as f64 / rows as f64;
            for c in 0..cols {
                let th = std::f64::consts::TAU * c as f64 / cols as f64;
                dome_pos.push(DVec3::new(
                    3.5 * phi.cos() * th.cos(),
                    4.5 * phi.cos() * th.sin(),
                    7.0 * phi.sin(),
                ));
            }
        }
        let top_v = dome_pos.len() as u32;
        dome_pos.push(DVec3::new(0.0, 0.0, 7.0));
        let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
        let mut dome_tris = Vec::new();
        for c in 0..cols {
            for r in 0..rows - 1 {
                dome_tris.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
                dome_tris.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
            }
            dome_tris.push([v(rows - 1, c), v(rows - 1, c + 1), top_v]);
        }
        save_mesh(
            &lib_dir.join("tooth.stl"),
            &TriMesh::new(dome_pos, dome_tris),
        )
        .unwrap();
        std::fs::write(
            lib_dir.join("library.json"),
            r#"{ "teeth": [ { "file": "tooth.stl", "serves": [36], "occlusal": [0, 0, 1],
                "facial": [0, 1, 0], "cervical": [0, 4.5, 0] } ] }"#,
        )
        .unwrap();

        let stump = prepared_stump(&StumpParams {
            segments: 96,
            wall_steps: 12,
            ..Default::default()
        })
        .unwrap();
        let lower_path = dir.join("lower.stl");
        save_mesh(&lower_path, &stump.mesh).unwrap();

        let tooth = Fdi::new(36).unwrap();
        let make_case = |keep_min: bool, upper: Option<&std::path::Path>| {
            let mut case = Case::new("keep-min-test");
            case.material = Material::lithium_disilicate();
            case.set_unit(tooth, RestorationKind::Crown);
            case.scans.push(Scan {
                role: ScanRole::Lower,
                file: lower_path.clone(),
            });
            if let Some(u) = upper {
                case.scans.push(Scan {
                    role: ScanRole::Upper,
                    file: u.to_path_buf(),
                });
            }
            let td = case.design.teeth.entry(tooth).or_default();
            td.margin = Some(stump.margin.clone());
            td.insertion_axis = Some(DVec3::Z);
            td.anatomy.keep_min_thickness = keep_min;
            case
        };

        // 1. With keep_min_thickness = true, Lithium disilicate minimums trigger thickening.
        let on_path = dir.join("on.dentcraft");
        make_case(true, None).save(&on_path).unwrap();
        let server = DentCraftMcp::new();
        let open_on = server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(on_path.display().to_string()),
                tooth_library: Some(lib_dir.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(open_on.is_error, Some(true), "{open_on:?}");
        let built_on = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: Some([0.0, 0.0, 1.0]),
                prep_seed_mm: None,
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.1),
            }))
            .await
            .unwrap();
        assert_ne!(built_on.is_error, Some(true), "{built_on:?}");
        let on_json = extract_json(&built_on);
        assert_eq!(on_json["template_source"], "library");
        assert!(
            on_json["thickened_area_mm2"].as_f64().unwrap() > 0.0,
            "expected thickening with keep_min_thickness on: {on_json}"
        );

        // 2. With keep_min_thickness = false, thickening is skipped (thickened_area == 0).
        let off_path = dir.join("off.dentcraft");
        make_case(false, None).save(&off_path).unwrap();
        let open_off = server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(off_path.display().to_string()),
                tooth_library: Some(lib_dir.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(open_off.is_error, Some(true), "{open_off:?}");
        let built_off = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: Some([0.0, 0.0, 1.0]),
                prep_seed_mm: None,
                adapt_contacts: Some(false),
                grid_step_mm: Some(0.1),
            }))
            .await
            .unwrap();
        assert_ne!(built_off.is_error, Some(true), "{built_off:?}");
        let off_json = extract_json(&built_off);
        assert_eq!(off_json["template_source"], "library");
        assert_eq!(off_json["thickened_area_mm2"].as_f64().unwrap(), 0.0);
        assert_eq!(off_json["max_thickening_mm"].as_f64().unwrap(), 0.0);
        assert!(
            off_json["volume_mm3"].as_f64().unwrap() < on_json["volume_mm3"].as_f64().unwrap(),
            "un-thickened crown should have smaller volume than thickened crown: off={off_json}, on={on_json}"
        );

        // 3. With keep_min_thickness = false AND an opposing antagonist, contact adaptation
        //    succeeds instead of skipping with CrownThickness.
        let measured = extract_json(
            &server
                .measure(Parameters(MeasureArgs {
                    target: Some("crown".into()),
                    tooth: Some(36),
                    ..MeasureArgs::default()
                }))
                .await
                .unwrap(),
        );
        let top_z = measured["bounds_max_mm"][2].as_f64().unwrap();
        let ant_z = top_z - 0.15;
        let half = 20.0;
        // Outward normal pointing -Z (toward the lower crown).
        let antagonist = TriMesh::new(
            vec![
                DVec3::new(-half, -half, ant_z),
                DVec3::new(-half, half, ant_z),
                DVec3::new(half, half, ant_z),
                DVec3::new(half, -half, ant_z),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let upper_path = dir.join("upper.stl");
        save_mesh(&upper_path, &antagonist).unwrap();

        let adapt_path = dir.join("off_adapt.dentcraft");
        make_case(false, Some(&upper_path))
            .save(&adapt_path)
            .unwrap();
        let open_adapt = server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(adapt_path.display().to_string()),
                tooth_library: Some(lib_dir.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(open_adapt.is_error, Some(true), "{open_adapt:?}");
        let built_adapt = server
            .design_crown(Parameters(DesignCrownArgs {
                tooth: 36,
                insertion_axis: Some([0.0, 0.0, 1.0]),
                prep_seed_mm: None,
                adapt_contacts: Some(true),
                grid_step_mm: Some(0.1),
            }))
            .await
            .unwrap();
        assert_ne!(built_adapt.is_error, Some(true), "{built_adapt:?}");
        let adapt_json = extract_json(&built_adapt);
        assert_eq!(adapt_json["template_source"], "library");
        assert_eq!(adapt_json["thickened_area_mm2"].as_f64().unwrap(), 0.0);
        assert_eq!(
            adapt_json["contacts"]["adapted"].as_bool(),
            Some(true),
            "thin crown should adapt to antagonist instead of failing: {adapt_json}"
        );
        assert!(
            adapt_json["contacts"]["moved_area_mm2"].as_f64().unwrap() > 0.0,
            "{adapt_json}"
        );
        assert!(
            adapt_json["contacts"]["min_occlusal_distance_mm"]
                .as_f64()
                .unwrap()
                >= -0.001,
            "{adapt_json}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A case file can carry a material thinner than the default 0.08 mm cervical ledge (or
    /// the 0.04 mm floor of a ledge override). Building its crown must cap the ledge instead of
    /// panicking in `f64::clamp` or rejecting the thicknesses.
    #[tokio::test]
    async fn thin_material_from_a_case_file_caps_the_ledge_instead_of_panicking() {
        use dentcraft_case::{Case, Fdi, RestorationKind, Scan, ScanRole};
        let dir = temp_dir("thin-material");
        let stump = prepared_stump(&StumpParams::default()).unwrap();
        save_mesh(&dir.join("lower.stl"), &stump.mesh).unwrap();
        let mut case = Case::new("thin-material");
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: "lower.stl".into(),
        });
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
        case.material.min_wall_thickness = 0.02;
        case.material.min_occlusal_thickness = 0.03;
        let case_path = dir.join("thin.dentcraft");
        case.save(&case_path).unwrap();

        let server = DentCraftMcp::new();
        let opened = server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(case_path.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(opened.is_error, Some(true), "{opened:?}");
        let margin_pts: Vec<[f64; 3]> = stump.margin.iter().map(|p| p.to_array()).collect();
        let margin = server
            .set_margin_points(Parameters(SetMarginPointsArgs {
                tooth: 36,
                points_mm: margin_pts,
                mode: Some("follow".into()),
            }))
            .await
            .unwrap();
        assert_ne!(margin.is_error, Some(true), "{margin:?}");

        for ledge in [None, Some(0.06)] {
            if let Some(value) = ledge {
                let set = server
                    .set_parameter(Parameters(SetParameterArgs {
                        tooth: Some(36),
                        parameter: "margin_thickness".into(),
                        value: Some(value),
                        string_value: None,
                    }))
                    .await
                    .unwrap();
                assert_ne!(set.is_error, Some(true), "{set:?}");
            }
            let built = server
                .design_crown(Parameters(DesignCrownArgs {
                    tooth: 36,
                    insertion_axis: Some([0.0, 0.0, 1.0]),
                    prep_seed_mm: None,
                    adapt_contacts: Some(false),
                    grid_step_mm: Some(0.1),
                }))
                .await
                .unwrap();
            let text = format!("{built:?}");
            assert!(!text.contains("panic"), "ledge {ledge:?}: {text}");
            assert!(
                !text.contains("crown thicknesses"),
                "ledge {ledge:?}: {text}"
            );
        }
    }

    /// A material minimum above the 3 mm cap of `set_parameter` keeps the minimum.
    #[tokio::test]
    async fn material_minimum_above_the_cap_does_not_panic_in_set_parameter() {
        use dentcraft_case::{Case, Fdi, RestorationKind};
        let dir = temp_dir("thick-material");
        let mut case = Case::new("thick-material");
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
        case.material.min_occlusal_thickness = 3.5;
        let case_path = dir.join("thick.dentcraft");
        case.save(&case_path).unwrap();

        let server = DentCraftMcp::new();
        server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(case_path.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        let set = server
            .set_parameter(Parameters(SetParameterArgs {
                tooth: Some(36),
                parameter: "min_occlusal_thickness".into(),
                value: Some(1.0),
                string_value: None,
            }))
            .await
            .unwrap();
        assert_ne!(set.is_error, Some(true), "{set:?}");
        assert_eq!(extract_json(&set)["applied"], 3.5);
    }

    /// A hand-edited case file with a duplicate unit, an impossible connector, a two-point
    /// margin and a zero insertion axis opens repaired, listing the repairs; one with a zero
    /// wall minimum is refused with an error that names the field.
    #[tokio::test]
    async fn damaged_case_file_opens_repaired_without_a_panic() {
        let dir = temp_dir("damaged");
        let case_path = dir.join("damaged.dentcraft");
        std::fs::write(
            &case_path,
            r#"{"format":"dentcraft-case","version":2,"case":{"name":"damaged",
    "units":[{"tooth":36,"kind":"crown"},{"tooth":36,"kind":"inlay"},{"tooth":37,"kind":"crown"}],
    "connectors":[{"a":36,"b":38}],
    "design":{"teeth":{"36":{"margin":[[0,0,0],[1,0,0]],"insertion_axis":[0,0,0]}}}}}"#,
        )
        .unwrap();
        let server = DentCraftMcp::new();
        let opened = server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(case_path.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_ne!(opened.is_error, Some(true), "{opened:?}");
        let info = extract_json(&opened);
        assert_eq!(info["repairs"].as_array().unwrap().len(), 4, "{info}");
        assert_eq!(info["units"].as_array().unwrap().len(), 2, "{info}");
        assert_eq!(info["connectors"].as_array().unwrap().len(), 0, "{info}");
        assert_eq!(info["units"][0]["has_margin"], false, "{info}");
        assert!(info["units"][0]["insertion_axis"].is_null(), "{info}");

        let mut case = dentcraft_case::Case::new("zero-wall");
        case.material.min_wall_thickness = 0.0;
        case.save(&case_path).unwrap();
        let refused = server
            .open_case(Parameters(OpenCaseArgs {
                case_file: Some(case_path.display().to_string()),
                ..OpenCaseArgs::default()
            }))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        let text = format!("{refused:?}");
        assert!(text.contains("min_wall_thickness"), "{text}");
        assert!(!text.contains("panic"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
