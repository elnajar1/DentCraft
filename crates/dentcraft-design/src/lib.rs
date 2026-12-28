//! Insertion axes, undercut maps, crown intaglio surfaces, pontic bases and bridge connector checks.
//! Geometry uses `f64`, distances are millimetres, and angles in the public API are degrees.

pub mod axis;
pub mod case_export;
pub mod connector;
pub mod crown;
pub mod error;
pub mod inner;
pub mod pontic;
pub mod quality;
pub mod synthetic;
pub mod thickness;

mod geometry;
mod margin_overhang;
mod polygon;
pub use margin_overhang::{MarginOverhang, SEAL_BAND_MM, margin_overhang};

#[cfg(test)]
mod review_regressions;

pub use axis::{
    AbutmentRef, AxisResult, CommonAxisResult, UndercutMap, UndercutParams, average_normal,
    best_common_insertion_axis, best_common_insertion_axis_with_params, best_insertion_axis,
    best_insertion_axis_with_margin, best_insertion_axis_with_margin_and_params,
    best_insertion_axis_with_params, undercut_map, undercut_map_with_params,
};
pub use case_export::{MAX_SIMPLIFY_ERROR_MM, SavedCaseBuildOptions, build_saved_case_package};
pub use connector::{
    CONNECTOR_MARGINAL_FACTOR, ConnectorCheck, ConnectorMeasureParams, ConnectorMeasurement,
    ConnectorSlice, ConnectorStatus, check_connector_area, check_connector_area_with_params,
    check_units_connector_area, check_units_connector_area_with_params, classify_connector_area,
    measure_connector_area, measure_connector_area_with_params, measure_units_connector_area,
    measure_units_connector_area_with_params, meshes_touch,
};
pub use contacts::{
    AdaptParams, AdaptReport, CONTACT_TOLERANCE_MM, NEIGHBOUR_BEHIND_EXTREME_MM,
    NEIGHBOUR_BELOW_MARGIN_MM, NEIGHBOUR_BESIDE_CROWN_MM, NEIGHBOUR_BEYOND_EXTREME_MM,
    NEIGHBOUR_EXCLUDE_MM, NEIGHBOUR_KEEP_MM, NEIGHBOUR_MARGIN_GROW_MM, adapt_to_neighbours,
    antagonist_near, crop_neighbours, signed_distance_at, signed_distance_map,
};
pub use crown::contacts;
pub use crown::{
    Crown, CrownParams, CrownPlacement, CrownReport, MIN_LEDGE_OVERRIDE, auto_placement,
    build_crown, original_size_placement,
};
pub use error::{CrownBuildLimit, DesignError};
pub use inner::{InnerSurface, InnerSurfaceParams, inner_surface};
pub use pontic::{
    GINGIVA_LATERAL_PAD_MM, PONTIC_CLEARANCE_MAX_MM, PONTIC_CLEARANCE_MIN_MM, PonticBase,
    PonticBaseParams, PonticBaseReport, PonticBaseType, PonticGap, SANITARY_GAP_MM,
    crop_gingiva_patch, place_pontic_template, pontic_base, pontic_base_profile_relief,
};
pub use quality::{
    CERVICAL_RAMP_MM, CheckKind, CheckStatus, DEFAULT_MIN_CONNECTOR_AREA_MM2,
    DEFAULT_MIN_THICKNESS_MM, MARGIN_FIT_FAIL_MM, MARGIN_FIT_PASS_MM, QualityCheck, QualityInput,
    QualityReport, check_margin_fit, check_min_thickness, check_restoration,
    check_self_intersections, check_single_component, check_watertight, crown_margin_points,
};
pub use synthetic::{PreparedStump, StumpParams, prepared_stump};
pub use thickness::{
    CrownThicknessQuery, THICKNESS_TOLERANCE_MM, ThicknessMeasurement, ThicknessSample,
    crown_thickness_map, signed_wall_thickness_at, wall_thickness_map,
};

pub mod margin;
pub mod orient;
pub use margin::{
    Margin, MarginSection, MarginTracer, PROPOSAL_MARGIN_LENGTH_MM, RIDGE_SNAP_RADIUS_MM,
    TraceWaypoint, margin_section,
};
pub use orient::{JawFrame, arch_front, jaw_frame, occlusal_direction};
pub use synthetic::{FinishLine, ToothParams, prepared_tooth};

/// Deterministic pseudo-random inputs for tests, so tolerances are reproducible.
#[cfg(test)]
pub(crate) mod testutil {
    use std::f64::consts::TAU;

    use glam::{DQuat, DVec3};

    /// A 64-bit linear congruential generator; its arithmetic is deterministic
    /// across platforms.
    pub(crate) struct Lcg(u64);

    impl Lcg {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0
        }

        /// Uniform in `[0, 1)`.
        pub(crate) fn unit(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
        }

        /// A uniform random unit vector, by rejection sampling in the cube.
        pub(crate) fn unit_vec3(&mut self) -> DVec3 {
            loop {
                let v = DVec3::new(
                    self.unit() * 2.0 - 1.0,
                    self.unit() * 2.0 - 1.0,
                    self.unit() * 2.0 - 1.0,
                );
                if v.length_squared() < 1.0 {
                    return v / v.length();
                }
            }
        }

        /// A uniform random rotation (Shoemake's quaternion parameterization).
        pub(crate) fn rotation(&mut self) -> DQuat {
            let (u1, u2, u3) = (self.unit(), self.unit(), self.unit());
            let (a, b) = ((1.0 - u1).sqrt(), u1.sqrt());
            let (c2, s2, c3, s3) = (
                (TAU * u2).cos(),
                (TAU * u2).sin(),
                (TAU * u3).cos(),
                (TAU * u3).sin(),
            );
            DQuat::from_xyzw(a * c2, a * s2, b * c3, b * s3)
        }
    }
}
