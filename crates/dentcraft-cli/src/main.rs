//! Headless DentCraft: mesh info, mesh conversion, case plans and tooth library import.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, error::ErrorKind};
use dentcraft_anatomy::{split_setup, write_library};
use dentcraft_case::{Case, Connector, Fdi, RestorationKind, Unit};
use dentcraft_design::{MAX_MARGIN_DEVIATION_MM, merge_bridge_meshes};
use dentcraft_io::{load_mesh, save_mesh};
use dentcraft_mesh::TriMesh;
use dentcraft_workflow::plan;
use serde::Serialize;

const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nDeveloped with the support of 4K Dental Models (https://4kdental.com/DentCraft)"
);

#[derive(Parser)]
#[command(
    name = "dentcraft",
    version,
    long_version = LONG_VERSION,
    about = "Headless DentCraft dental CAD"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print size, area, volume and topology of a mesh (.stl, .ply or .obj).
    Info {
        mesh: PathBuf,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Convert a mesh between .stl, .ply and .obj.
    Convert {
        input: PathBuf,
        output: PathBuf,
        /// Merge vertices closer than this distance (mm) before writing.
        #[arg(long, value_name = "MM")]
        weld: Option<f64>,
    },
    /// Print the design steps for a case.
    Plan {
        /// A restoration as TOOTH=KIND, e.g. 14=crown. Kinds: crown, coping, inlay, onlay,
        /// veneer, pontic.
        #[arg(long = "unit", value_name = "TOOTH=KIND")]
        units: Vec<String>,
        /// A connector between two teeth, e.g. 14-15.
        #[arg(long = "connect", value_name = "A-B")]
        connectors: Vec<String>,
    },
    /// Build and manage tooth libraries.
    Library {
        #[command(subcommand)]
        command: LibraryCommand,
    },
    /// Merge bridge units and connectors into one watertight STL.
    Bridge {
        #[command(subcommand)]
        command: BridgeCommand,
    },
    /// Run the DentCraft Model Context Protocol (MCP) server over stdio.
    Mcp,
}

#[derive(Subcommand)]
enum BridgeCommand {
    /// Combine abutment crowns, pontics and connectors into one closed, manifold STL.
    Export {
        /// Input mesh files (.stl, .ply or .obj) for the bridge's units and connectors.
        #[arg(required = true, num_args = 1..)]
        parts: Vec<PathBuf>,
        /// Output mesh path (.stl, .ply or .obj) for the merged bridge.
        #[arg(short, long, value_name = "OUT.stl")]
        output: PathBuf,
        /// Simplify the merged mesh before writing (max error controlled by --max-error).
        #[arg(long)]
        simplify: bool,
        /// Maximum surface error in millimetres when --simplify is enabled (capped at 0.01 mm
        /// because raw mesh inputs do not carry locked abutment margin metadata).
        #[arg(long, default_value_t = 0.002, value_name = "MM")]
        max_error: f64,
    },
}

#[derive(Subcommand)]
enum LibraryCommand {
    /// Split a set-up (one mesh of separate open crowns in an upper and a lower arch) into one
    /// file per tooth plus a library.json manifest.
    FromSetup {
        setup: PathBuf,
        /// Library folder to write (created if missing).
        out: PathBuf,
    },
}

/// Splits `setup` into named crowns and writes them as a library into `out`.
fn library_from_setup(setup: &TriMesh, out: &Path) -> Result<String, String> {
    let teeth = split_setup(setup).map_err(|e| e.to_string())?;
    write_library(&teeth, out).map_err(|e| e.to_string())?;
    let codes: Vec<String> = teeth.iter().map(|t| t.fdi.to_string()).collect();
    Ok(format!(
        "wrote {} teeth to {}: {}\n",
        teeth.len(),
        out.display(),
        codes.join(" ")
    ))
}

/// Loads `parts`, unions them into one closed, manifold, self-intersection-free bridge mesh,
/// optionally simplifies within `max_error` (capped at [`MAX_MARGIN_DEVIATION_MM`] because raw
/// meshes carry no locked margin metadata), certifies the result after `f32` STL quantization,
/// and writes one mesh file to `output`.
fn export_bridge(
    parts: &[PathBuf],
    output: &Path,
    simplify: bool,
    max_error: f64,
) -> Result<String, String> {
    if simplify && !(0.0..=MAX_MARGIN_DEVIATION_MM).contains(&max_error) {
        return Err(format!(
            "--max-error must be between 0 and {MAX_MARGIN_DEVIATION_MM} mm \
             (raw mesh inputs do not carry locked margin metadata)"
        ));
    }
    let meshes: Vec<TriMesh> = parts
        .iter()
        .map(|p| load_mesh(p).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    let refs: Vec<&TriMesh> = meshes.iter().collect();
    let merged = merge_bridge_meshes(&refs).map_err(|e| e.to_string())?;
    let mesh = merged
        .export_mesh(simplify.then_some(max_error))
        .map_err(|e| e.to_string())?;
    save_mesh(output, &mesh).map_err(|e| e.to_string())?;
    Ok(format!(
        "wrote {}: {} vertices, {} triangles, {} component, closed, volume {:.3} mm3\n",
        output.display(),
        mesh.vertex_count(),
        mesh.triangle_count(),
        merged.report.components,
        mesh.signed_volume()
    ))
}

#[derive(Serialize)]
struct Info {
    vertices: usize,
    triangles: usize,
    bounds_min_mm: Option<[f64; 3]>,
    bounds_max_mm: Option<[f64; 3]>,
    size_mm: Option<[f64; 3]>,
    surface_area_mm2: f64,
    closed: bool,
    volume_mm3: Option<f64>,
    components: usize,
    boundary_loops: usize,
    non_manifold_edges: usize,
}

fn info(mesh: &TriMesh) -> Info {
    let bounds = mesh.bounds();
    let closed = mesh.is_closed();
    Info {
        vertices: mesh.vertex_count(),
        triangles: mesh.triangle_count(),
        bounds_min_mm: bounds.map(|b| b.min.to_array()),
        bounds_max_mm: bounds.map(|b| b.max.to_array()),
        size_mm: bounds.map(|b| b.size().to_array()),
        surface_area_mm2: mesh.surface_area(),
        closed,
        volume_mm3: closed.then(|| mesh.signed_volume()),
        components: mesh.connected_components().len(),
        boundary_loops: mesh.boundary_loops().len(),
        non_manifold_edges: mesh.non_manifold_edge_count(),
    }
}

fn info_text(i: &Info) -> String {
    let xyz = |v: [f64; 3]| format!("{:.3}  {:.3}  {:.3}", v[0], v[1], v[2]);
    let mut rows: Vec<(&str, String)> = vec![
        ("vertices", i.vertices.to_string()),
        ("triangles", i.triangles.to_string()),
    ];
    for (label, value) in [
        ("bounds min (mm)", i.bounds_min_mm),
        ("bounds max (mm)", i.bounds_max_mm),
        ("size (mm)", i.size_mm),
    ] {
        rows.push((label, value.map_or("none".into(), xyz)));
    }
    rows.push(("surface area (mm2)", format!("{:.3}", i.surface_area_mm2)));
    rows.push(("closed", if i.closed { "yes" } else { "no" }.into()));
    if let Some(volume) = i.volume_mm3 {
        rows.push(("volume (mm3)", format!("{volume:.3}")));
    }
    rows.push(("components", i.components.to_string()));
    rows.push(("boundary loops", i.boundary_loops.to_string()));
    rows.push(("non-manifold edges", i.non_manifold_edges.to_string()));
    rows.iter()
        .map(|(label, value)| format!("{label:<20}{value}\n"))
        .collect()
}

fn parse_tooth(text: &str) -> Result<Fdi, String> {
    let code: u8 = text
        .trim()
        .parse()
        .map_err(|_| format!("'{text}' is not a tooth code"))?;
    Fdi::new(code).map_err(|e| e.to_string())
}

fn parse_kind(text: &str) -> Result<RestorationKind, String> {
    let lower = text.trim().to_ascii_lowercase();
    RestorationKind::ALL
        .into_iter()
        .find(|k| k.label().to_ascii_lowercase() == lower)
        .ok_or_else(|| {
            format!("unknown restoration kind '{text}' (expected crown, coping, inlay, onlay, veneer or pontic)")
        })
}

fn build_case(units: &[String], connectors: &[String]) -> Result<Case, String> {
    let mut case = Case::new("cli");
    for spec in units {
        let (tooth, kind) = spec
            .split_once('=')
            .ok_or_else(|| format!("--unit '{spec}': expected TOOTH=KIND, e.g. 14=crown"))?;
        case.units.push(Unit {
            tooth: parse_tooth(tooth)?,
            kind: parse_kind(kind)?,
        });
    }
    for spec in connectors {
        let (a, b) = spec
            .split_once('-')
            .ok_or_else(|| format!("--connect '{spec}': expected A-B, e.g. 14-15"))?;
        case.connectors
            .push(Connector::new(parse_tooth(a)?, parse_tooth(b)?));
    }
    Ok(case)
}

fn plan_text(case: &Case) -> String {
    let mut out = String::new();
    let issues = case.validate();
    if !issues.is_empty() {
        out.push_str("Issues:\n");
        for issue in &issues {
            out.push_str(&format!("  - {issue}\n"));
        }
        out.push('\n');
    }
    out.push_str("Plan:\n");
    for (n, step) in plan(case).iter().enumerate() {
        out.push_str(&format!("  {}. {}", n + 1, step.id.title()));
        if !step.teeth.is_empty() {
            let teeth: Vec<String> = step.teeth.iter().map(|t| t.to_string()).collect();
            out.push_str(&format!(" ({})", teeth.join(", ")));
        }
        if step.id.is_optional() {
            out.push_str(" (optional)");
        }
        out.push('\n');
    }
    out
}

fn run(command: Command) -> Result<String, String> {
    match command {
        Command::Info { mesh, json } => {
            let info = info(&load_mesh(&mesh).map_err(|e| e.to_string())?);
            if json {
                let text = serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?;
                Ok(text + "\n")
            } else {
                Ok(info_text(&info))
            }
        }
        Command::Convert {
            input,
            output,
            weld,
        } => {
            let mut mesh = load_mesh(&input).map_err(|e| e.to_string())?;
            if let Some(tolerance) = weld {
                if !tolerance.is_finite() || tolerance < 0.0 {
                    return Err("--weld must be a non-negative number of millimetres".into());
                }
                mesh.weld(tolerance);
            }
            save_mesh(&output, &mesh).map_err(|e| e.to_string())?;
            Ok(format!(
                "wrote {}: {} vertices, {} triangles\n",
                output.display(),
                mesh.vertex_count(),
                mesh.triangle_count()
            ))
        }
        Command::Plan { units, connectors } => Ok(plan_text(&build_case(&units, &connectors)?)),
        Command::Library {
            command: LibraryCommand::FromSetup { setup, out },
        } => library_from_setup(&load_mesh(&setup).map_err(|e| e.to_string())?, &out),
        Command::Bridge {
            command:
                BridgeCommand::Export {
                    parts,
                    output,
                    simplify,
                    max_error,
                },
        } => export_bridge(&parts, &output, simplify, max_error),
        Command::Mcp => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .map_err(|e| format!("failed to start async runtime: {e}"))?;
            rt.block_on(dentcraft_mcp::run_stdio())
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let ok = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
            let text = e.to_string();
            let _ = if ok {
                std::io::stdout().write_all(text.as_bytes())
            } else {
                std::io::stderr().write_all(text.as_bytes())
            };
            return if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
    };
    match run(cli.command) {
        Ok(text) => {
            // A closed pipe is not worth a panic or a failure.
            let _ = std::io::stdout().write_all(text.as_bytes());
            ExitCode::SUCCESS
        }
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "error: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    fn tetrahedron() -> TriMesh {
        TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z],
            vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]],
        )
    }

    #[test]
    fn info_reports_closed_volume() {
        let text = info_text(&info(&tetrahedron()));
        assert!(text.contains("closed              yes"), "{text}");
        assert!(text.contains("volume (mm3)        0.167"), "{text}");
        let open = TriMesh::new(tetrahedron().positions, vec![[0, 2, 1]]);
        let text = info_text(&info(&open));
        assert!(text.contains("closed              no"));
        assert!(!text.contains("volume"));
    }

    #[test]
    fn case_arguments_are_parsed_and_checked() {
        let units = ["14=crown".to_string(), "15=Pontic".to_string()];
        let case = build_case(&units, &["15-14".to_string()]).unwrap();
        assert_eq!(case.units.len(), 2);
        assert_eq!(case.connectors.len(), 1);
        for bad in ["19=crown", "14", "14=bridge", "x=crown"] {
            assert!(build_case(&[bad.to_string()], &[]).is_err(), "{bad}");
        }
        assert!(build_case(&[], &["14".to_string()]).is_err());
    }

    #[test]
    fn plan_lists_issues_for_duplicates_and_floating_pontics() {
        let units = ["15=pontic".to_string(), "15=crown".to_string()];
        let text = plan_text(&build_case(&units, &[]).unwrap());
        assert!(text.starts_with("Issues:"), "{text}");
        assert!(text.contains("more than one restoration"));
        assert!(text.contains("not connected"));
    }

    #[test]
    fn library_from_setup_names_the_bad_component() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scratch/cli-library-test");
        let message = library_from_setup(&tetrahedron(), &out).unwrap_err();
        assert!(message.contains("component 1"), "{message}");
        assert!(!out.exists(), "nothing is written for a rejected set-up");
    }

    #[test]
    fn library_from_setup_is_a_subcommand() {
        let cli = Cli::try_parse_from(["dentcraft", "library", "from-setup", "a.stl", "lib"]);
        assert!(matches!(
            cli.map(|c| c.command),
            Ok(Command::Library {
                command: LibraryCommand::FromSetup { .. }
            })
        ));
    }

    #[test]
    fn mcp_is_a_subcommand() {
        let cli = Cli::try_parse_from(["dentcraft", "mcp"]);
        assert!(matches!(cli.map(|c| c.command), Ok(Command::Mcp)));
    }

    #[test]
    fn bridge_export_is_a_subcommand() {
        let cli = Cli::try_parse_from([
            "dentcraft",
            "bridge",
            "export",
            "a.stl",
            "b.stl",
            "c.stl",
            "-o",
            "bridge.stl",
            "--simplify",
            "--max-error",
            "0.002",
        ]);
        assert!(matches!(
            cli.map(|c| c.command),
            Ok(Command::Bridge {
                command: BridgeCommand::Export { simplify: true, .. }
            })
        ));
    }

    #[test]
    fn bridge_export_merges_synthetic_three_unit_bridge_into_one_closed_stl() {
        use dentcraft_design::synthetic::crown_template;
        use dentcraft_design::{
            CrownParams, InnerSurfaceParams, MAX_MARGIN_DEVIATION_MM, StumpParams, auto_placement,
            build_crown, inner_surface, prepared_stump,
        };
        use dentcraft_mesh::Bvh;

        let build_abutment = |cx: f64| {
            let mut die = prepared_stump(&StumpParams {
                segments: 96,
                ..Default::default()
            })
            .unwrap();
            let shift = DVec3::new(cx, 0.0, 0.0);
            for p in &mut die.mesh.positions {
                *p += shift;
            }
            for p in &mut die.margin {
                *p += shift;
            }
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
            build_crown(
                &inner,
                &template,
                &cervical,
                placement,
                &CrownParams::default(),
            )
            .unwrap()
        };
        let connector = |x0: f64, x1: f64| {
            let segments = 20u32;
            let (z0, ry, rz) = (3.7, 1.6, 1.2);
            let mut positions = Vec::new();
            let mut triangles = Vec::new();
            for &x in &[x0, x1] {
                for s in 0..segments {
                    let phi = std::f64::consts::TAU * s as f64 / segments as f64;
                    positions.push(DVec3::new(x, ry * phi.cos(), z0 + rz * phi.sin()));
                }
            }
            let c0 = positions.len() as u32;
            positions.push(DVec3::new(x0, 0.0, z0));
            let c1 = positions.len() as u32;
            positions.push(DVec3::new(x1, 0.0, z0));
            for s in 0..segments {
                let next = (s + 1) % segments;
                let (a0, b0) = (s, next);
                let (a1, b1) = (segments + s, segments + next);
                triangles.push([a0, b0, b1]);
                triangles.push([a0, b1, a1]);
                triangles.push([c0, b0, a0]);
                triangles.push([c1, a1, b1]);
            }
            TriMesh::new(positions, triangles)
        };

        let c14 = build_abutment(-8.5);
        let c16 = build_abutment(8.5);
        let mut pontic = TriMesh::uv_sphere(1.0, 28, 14);
        for p in &mut pontic.positions {
            *p = DVec3::new(p.x * 3.9, p.y * 3.5, p.z * 2.4 + 4.0);
        }
        let k1 = connector(-5.35, -3.2);
        let k2 = connector(3.2, 5.35);

        let dir = std::env::temp_dir().join(format!("dentcraft-cli-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [
            ("a14.stl", &c14.mesh),
            ("a16.stl", &c16.mesh),
            ("p15.stl", &pontic),
            ("k1.stl", &k1),
            ("k2.stl", &k2),
        ];
        let mut part_paths = Vec::new();
        for (name, mesh) in files {
            let path = dir.join(name);
            save_mesh(&path, mesh).unwrap();
            part_paths.push(path);
        }
        let out = dir.join("case_16-14_bridge.stl");
        let msg = run(Command::Bridge {
            command: BridgeCommand::Export {
                parts: part_paths.clone(),
                output: out.clone(),
                simplify: false,
                max_error: 0.002,
            },
        })
        .unwrap();
        assert!(msg.contains("1 component, closed"), "{msg}");

        let loaded = load_mesh(&out).unwrap();
        let meta = info(&loaded);
        assert!(meta.closed);
        assert_eq!(meta.components, 1);
        assert_eq!(meta.boundary_loops, 0);
        assert_eq!(meta.non_manifold_edges, 0);
        assert!(!loaded.has_self_intersections());

        let bvh = Bvh::build(&loaded);
        for crown in [&c14, &c16] {
            for &v in &crown.margin_vertices {
                let p = crown.mesh.positions[v as usize];
                let d = bvh.closest_point(&loaded, p).unwrap().distance;
                assert!(
                    d <= MAX_MARGIN_DEVIATION_MM,
                    "margin vertex {v} shifted by {d:.6} mm"
                );
            }
        }

        // Simplification with --max-error above 0.01 mm is rejected so raw CLI inputs cannot
        // silently move abutment margins past the 0.01 mm specification.
        let err = run(Command::Bridge {
            command: BridgeCommand::Export {
                parts: part_paths.clone(),
                output: dir.join("too_coarse.stl"),
                simplify: true,
                max_error: 0.05,
            },
        })
        .unwrap_err();
        assert!(err.contains("0.01"), "{err}");

        // Simplification within the 0.01 mm cap keeps every margin vertex and edge midpoint within
        // tolerance after STL round-trip.
        let simplified_out = dir.join("case_16-14_bridge_simplified.stl");
        let msg = run(Command::Bridge {
            command: BridgeCommand::Export {
                parts: part_paths.clone(),
                output: simplified_out.clone(),
                simplify: true,
                max_error: 0.005,
            },
        })
        .unwrap();
        assert!(msg.contains("1 component, closed"), "{msg}");
        let loaded_simplified = load_mesh(&simplified_out).unwrap();
        assert!(loaded_simplified.is_closed());
        assert_eq!(loaded_simplified.connected_components().len(), 1);
        assert_eq!(loaded_simplified.non_manifold_edge_count(), 0);
        assert!(!loaded_simplified.has_self_intersections());
        let simplified_bvh = Bvh::build(&loaded_simplified);
        for crown in [&c14, &c16] {
            let n = crown.margin_vertices.len();
            for i in 0..n {
                let a = crown.mesh.positions[crown.margin_vertices[i] as usize];
                let b = crown.mesh.positions[crown.margin_vertices[(i + 1) % n] as usize];
                for sample in [a, a.lerp(b, 0.5)] {
                    let d = simplified_bvh
                        .closest_point(&loaded_simplified, sample)
                        .unwrap()
                        .distance;
                    assert!(
                        d <= MAX_MARGIN_DEVIATION_MM,
                        "CLI simplified margin sample drifted by {d:.6} mm"
                    );
                }
            }
        }

        // Disconnected parts (abutments alone, without pontic/connectors) are rejected.
        let err = run(Command::Bridge {
            command: BridgeCommand::Export {
                parts: vec![part_paths[0].clone(), part_paths[1].clone()],
                output: dir.join("disconnected.stl"),
                simplify: false,
                max_error: 0.002,
            },
        })
        .unwrap_err();
        assert!(err.contains("2 separate components"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_version_credits_4k_dental_with_url() {
        let Err(err) = Cli::try_parse_from(["dentcraft", "--version"]) else {
            panic!("expected clap to exit with version output");
        };
        let text = err.to_string();
        assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
        assert!(text.contains("4K Dental Models"), "{text}");
        assert!(text.contains("https://4kdental.com/DentCraft"), "{text}");
    }
}
