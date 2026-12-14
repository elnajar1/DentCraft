//! In-memory session state held by the MCP server.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use dentcraft_anatomy::ToothLibrary;
use dentcraft_case::{Case, Fdi, ScanRole};
use dentcraft_design::{AdaptReport, Crown, InnerSurface, Margin, MarginTracer};
use dentcraft_mesh::{Bvh, TriMesh};
use dentcraft_workflow::Session;

/// One loaded scan mesh paired with its BVH and optional margin tracer.
pub struct LoadedScan {
    pub role: ScanRole,
    pub path: PathBuf,
    pub mesh: Arc<TriMesh>,
    pub bvh: Bvh,
    pub tracer: Option<MarginTracer>,
}

impl LoadedScan {
    pub fn new(role: ScanRole, path: PathBuf, mesh: TriMesh) -> Self {
        let mesh = Arc::new(mesh);
        let bvh = Bvh::build(&mesh);
        Self {
            role,
            path,
            mesh,
            bvh,
            tracer: None,
        }
    }

    pub fn tracer(&mut self) -> Result<&MarginTracer, String> {
        if self.tracer.is_none() {
            let tracer = MarginTracer::new(Arc::clone(&self.mesh)).map_err(|e| e.to_string())?;
            self.tracer = Some(tracer);
        }
        Ok(self.tracer.as_ref().expect("tracer just initialized"))
    }
}

/// Optional per-tooth crown thickness overrides (clamped to material minimums).
#[derive(Clone, Copy, Debug, Default)]
pub struct ThicknessOverrides {
    pub min_occlusal: Option<f64>,
    pub min_wall: Option<f64>,
    pub margin_thickness: Option<f64>,
}

/// Cached design artifacts for one tooth in the open case.
#[derive(Default)]
pub struct DesignedTooth {
    pub margin: Option<Margin>,
    pub explicit_axis: bool,
    pub inner_surface: Option<InnerSurface>,
    pub crown: Option<Crown>,
    pub adapt_report: Option<AdaptReport>,
    pub thickness: ThicknessOverrides,
}

/// Complete state of one open case inside the MCP server.
pub struct OpenCaseState {
    pub case: Case,
    pub session: Session,
    pub scans: HashMap<ScanRole, LoadedScan>,
    pub teeth: BTreeMap<Fdi, DesignedTooth>,
    pub library_path: Option<PathBuf>,
    pub library: Option<ToothLibrary>,
}

impl OpenCaseState {
    pub fn new(case: Case, library_path: Option<PathBuf>, library: Option<ToothLibrary>) -> Self {
        let session = Session::for_case(&case);
        Self {
            case,
            session,
            scans: HashMap::new(),
            teeth: BTreeMap::new(),
            library_path,
            library,
        }
    }
}
