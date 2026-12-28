//! Shared failures for restoration design.

/// The bound that stopped a crown build. All but [`Time`](Self::Time) are counted, so the
/// same input reaches them on every machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CrownBuildLimit {
    /// More surface queries than any converging correction needs.
    #[error("work limit of {allowed} surface queries reached")]
    Work { allowed: u64 },
    /// A face stretched past the size that can be sampled.
    #[error("a face grew too large to sample")]
    FaceSize,
    /// A vertex moved further than a correction may.
    #[error("a vertex moved further than allowed")]
    Displacement,
    /// The outer wall-clock backstop.
    #[error("time limit reached")]
    Time,
}

/// Invalid input or an unsupported geometric configuration.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DesignError {
    /// Crown input must be a connected, oriented disk with its complete boundary.
    #[error("invalid crown surface or cervical boundary")]
    InvalidCrownSurface,
    /// Polar matching requires a simple outline star-shaped about the margin centroid.
    #[error("crown outline is not star-shaped about its placement origin")]
    UnsupportedCrownOutline,
    /// A deformation folded a face or the surfaces intersected.
    #[error("crown deformation folds or intersects a surface")]
    CrownIntersection,
    /// The locked cervical edge or bounded correction could not satisfy thickness.
    #[error(
        "crown thickness correction did not converge (worst deficit {deficit:.6} mm; {reason})"
    )]
    CrownThickness { deficit: f64, reason: &'static str },
    /// Crown assembly reached one of its bounds; `limit` names which.
    #[error("crown assembly stopped during {stage}: {limit}")]
    CrownBuildBudget {
        stage: &'static str,
        limit: CrownBuildLimit,
    },
    /// The projected scan lacks a sufficiently symmetric complete arch.
    #[error("partial arch: forward cannot be determined from this scan")]
    PartialArch,
    /// Geometry does not determine an unambiguous jaw orientation.
    #[error("jaw orientation is ambiguous")]
    OrientationAmbiguous,
    /// The region contains no triangles.
    #[error("the prep region is empty")]
    EmptyRegion,
    /// All region triangles have zero area.
    #[error("the prep region has no nondegenerate triangles")]
    DegenerateRegion,
    /// A region or vertex index is invalid, or a used position is nonfinite.
    #[error("the prep region contains invalid indices or nonfinite geometry")]
    InvalidMesh,
    /// An axis is zero or nonfinite.
    #[error("the insertion axis must be finite and nonzero")]
    InvalidAxis,
    /// A numeric parameter is outside its documented range.
    #[error("invalid parameter: {0}")]
    InvalidParameter(&'static str),
    /// The margin has too few distinct projected points, overlaps or crosses itself.
    #[error("the projected margin must be a simple polygon with at least three points")]
    InvalidMargin,
    /// Automatic margin detection failed; `stage` names the step that gave up.
    #[error("margin detection failed: {stage}")]
    MarginDetect { stage: &'static str },
    /// One-based waypoint leg that could not form a valid surface margin.
    #[error("margin leg {leg}: {reason}")]
    MarginLeg { leg: usize, reason: &'static str },
    /// The margin outline turns too sharply or too noisily for the requested
    /// cervical ledge: the offset loop inverts or loses the ledge clearance.
    #[error("the margin outline cannot carry a {thickness:.3} mm cervical ledge")]
    UnsupportedMarginOffset { thickness: f64 },
    /// None of the interior grid rays intersect the prep region.
    #[error("no interior grid samples intersect the prep region")]
    NoSurfaceSamples,
    /// The requested grid exceeds the allocation or offset-work limit.
    #[error("the requested grid is too large; increase grid_step or reduce the gaps")]
    GridTooLarge,
    /// Constrained triangulation failed.
    #[error("could not triangulate the projected margin")]
    Triangulation,
    /// Geometry above the margin extends outside its projected outline.
    #[error(
        "margin undercut: worst horizontal overhang {depth:.6} mm at azimuth {sector_deg:.1} degrees"
    )]
    MarginUndercut { depth: f64, sector_deg: f64 },
    /// The insertion axis points into the die: seen along it, `share` of the prep's
    /// projected area is the inside of the scan surface (the die faces away).
    #[error(
        "the preparation faces away from the insertion axis ({:.0}% of it is seen from inside); reverse the axis",
        share * 100.0
    )]
    PrepFacesAway { share: f64 },
    /// Adaptive sampling or clearance correction exceeded its bounded work budget.
    #[error("inner surface refinement or clearance correction did not converge")]
    RefinementLimit,
    /// Bridge merge requires at least one restoration part.
    #[error("bridge merge requires at least one part")]
    EmptyBridge,
    /// A bridge part is not a valid closed, outward-facing manifold mesh.
    #[error("bridge part is not a closed, outward-facing manifold: {0}")]
    InvalidBridgePart(String),
    /// Merging the bridge parts failed to resolve overlapping surfaces.
    #[error("could not merge bridge parts into one watertight mesh: {0}")]
    BridgeMergeFailed(String),
    /// The merged bridge is still in separate pieces (units and connectors do not overlap).
    #[error("bridge parts do not form one connected body ({components} separate components)")]
    BridgeDisconnected { components: usize },
    /// The merged bridge still contains self-intersecting faces.
    #[error("merged bridge contains self-intersecting triangles")]
    BridgeSelfIntersection,
    /// Merging shifted an abutment margin beyond the allowed tolerance.
    #[error(
        "bridge merge shifted an abutment margin by {deviation_mm:.4} mm (limit {limit_mm:.3} mm)"
    )]
    BridgeMarginDeviation { deviation_mm: f64, limit_mm: f64 },
}
