//! Restoration materials and the design limits they impose.

use serde::{Deserialize, Serialize};

fn default_cement_gap_range() -> [f64; 2] {
    [0.0, 0.2]
}

fn default_margin_seal_width_range() -> [f64; 2] {
    [0.0, 2.0]
}

fn sanitize_bounds(raw: [f64; 2], floor: f64, ceiling: f64, fallback: (f64, f64)) -> (f64, f64) {
    let [lo, hi] = raw;
    if !lo.is_finite() || !hi.is_finite() {
        return fallback;
    }
    let lo = lo.clamp(floor, ceiling);
    let hi = hi.clamp(floor, ceiling);
    if lo <= hi { (lo, hi) } else { (hi, lo) }
}

/// Design limits for one material, in millimetres (area in mm²).
///
/// The presets are starting points aligned with common lab protocols. Labs must check them
/// against the instructions of the material they actually use.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Material {
    pub name: String,
    /// Space left for cement between the preparation and the inner surface.
    pub cement_gap: f64,
    /// Allowed `[min, max]` cement gap range for this material, in millimetres.
    #[serde(default = "default_cement_gap_range")]
    pub cement_gap_range: [f64; 2],
    /// Distance from the margin over which the cement gap is not applied, for a tight seal.
    pub margin_seal_width: f64,
    /// Allowed `[min, max]` margin seal width range for this material, in millimetres.
    #[serde(default = "default_margin_seal_width_range")]
    pub margin_seal_width_range: [f64; 2],
    pub min_occlusal_thickness: f64,
    pub min_wall_thickness: f64,
    /// Minimum connector cross-section between bridge units.
    pub min_connector_area: f64,
    /// Milling bur compensation diameter in millimetres (`None` for printed/cast materials).
    #[serde(default)]
    pub tool_diameter: Option<f64>,
}

impl Material {
    pub fn zirconia() -> Self {
        Self {
            name: "Zirconia (monolithic)".into(),
            cement_gap: 0.05,
            cement_gap_range: [0.02, 0.15],
            margin_seal_width: 0.8,
            margin_seal_width_range: [0.2, 2.0],
            min_occlusal_thickness: 0.7,
            min_wall_thickness: 0.5,
            min_connector_area: 9.0,
            tool_diameter: Some(1.2),
        }
    }

    pub fn lithium_disilicate() -> Self {
        Self {
            name: "Lithium disilicate".into(),
            cement_gap: 0.05,
            cement_gap_range: [0.02, 0.15],
            margin_seal_width: 0.8,
            margin_seal_width_range: [0.2, 2.0],
            min_occlusal_thickness: 1.5,
            min_wall_thickness: 1.0,
            min_connector_area: 16.0,
            tool_diameter: Some(1.2),
        }
    }

    pub fn printed_resin() -> Self {
        Self {
            name: "Printed resin (permanent)".into(),
            cement_gap: 0.08,
            cement_gap_range: [0.04, 0.20],
            margin_seal_width: 0.6,
            margin_seal_width_range: [0.2, 2.0],
            min_occlusal_thickness: 0.9,
            min_wall_thickness: 0.8,
            min_connector_area: 12.0,
            tool_diameter: None,
        }
    }

    pub fn pmma() -> Self {
        Self {
            name: "PMMA (provisional)".into(),
            cement_gap: 0.06,
            cement_gap_range: [0.02, 0.18],
            margin_seal_width: 0.6,
            margin_seal_width_range: [0.2, 2.0],
            min_occlusal_thickness: 1.0,
            min_wall_thickness: 0.8,
            min_connector_area: 12.0,
            tool_diameter: Some(1.2),
        }
    }

    pub fn wax() -> Self {
        Self {
            name: "Wax / burnout resin".into(),
            cement_gap: 0.05,
            cement_gap_range: [0.0, 0.20],
            margin_seal_width: 0.8,
            margin_seal_width_range: [0.0, 2.0],
            min_occlusal_thickness: 0.5,
            min_wall_thickness: 0.4,
            min_connector_area: 9.0,
            tool_diameter: None,
        }
    }

    /// Validated `(min, max)` cement gap bounds clamped to `[0.0, 0.2]` mm.
    pub fn cement_gap_bounds(&self) -> (f64, f64) {
        sanitize_bounds(self.cement_gap_range, 0.0, 0.2, (0.0, 0.2))
    }

    /// Validated `(min, max)` margin seal width bounds clamped to `[0.0, 2.0]` mm.
    pub fn margin_seal_width_bounds(&self) -> (f64, f64) {
        sanitize_bounds(self.margin_seal_width_range, 0.0, 2.0, (0.0, 2.0))
    }

    pub fn presets() -> Vec<Material> {
        vec![
            Self::zirconia(),
            Self::lithium_disilicate(),
            Self::printed_resin(),
            Self::pmma(),
            Self::wax(),
        ]
    }
}

impl Default for Material {
    fn default() -> Self {
        Self::zirconia()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_default_lies_within_its_allowed_bounds() {
        for mat in Material::presets() {
            let (cg_lo, cg_hi) = mat.cement_gap_bounds();
            assert!(
                (cg_lo..=cg_hi).contains(&mat.cement_gap),
                "{}: cement_gap {} outside {}..={}",
                mat.name,
                mat.cement_gap,
                cg_lo,
                cg_hi
            );
            let (sw_lo, sw_hi) = mat.margin_seal_width_bounds();
            assert!(
                (sw_lo..=sw_hi).contains(&mat.margin_seal_width),
                "{}: seal_width {} outside {}..={}",
                mat.name,
                mat.margin_seal_width,
                sw_lo,
                sw_hi
            );
        }
        assert!((Material::zirconia().cement_gap - 0.05).abs() < 1e-12);
        assert!((Material::printed_resin().cement_gap - 0.08).abs() < 1e-12);
        assert_eq!(Material::zirconia().tool_diameter, Some(1.2));
        assert_eq!(Material::printed_resin().tool_diameter, None);
    }

    #[test]
    fn legacy_json_without_ranges_deserializes_with_safe_defaults() {
        let legacy = r#"{
            "name": "Zirconia (monolithic)",
            "cement_gap": 0.03,
            "margin_seal_width": 0.8,
            "min_occlusal_thickness": 0.7,
            "min_wall_thickness": 0.5,
            "min_connector_area": 9.0
        }"#;
        let mat: Material = serde_json::from_str(legacy).unwrap();
        assert_eq!(mat.cement_gap_bounds(), (0.0, 0.2));
        assert_eq!(mat.margin_seal_width_bounds(), (0.0, 2.0));
        assert_eq!(mat.tool_diameter, None);
    }

    #[test]
    fn degenerate_bounds_are_sanitized() {
        let mut mat = Material::zirconia();
        mat.cement_gap_range = [f64::NAN, 0.5];
        assert_eq!(mat.cement_gap_bounds(), (0.0, 0.2));
        mat.cement_gap_range = [0.15, 0.02];
        assert_eq!(mat.cement_gap_bounds(), (0.02, 0.15));
        mat.margin_seal_width_range = [-1.0, 5.0];
        assert_eq!(mat.margin_seal_width_bounds(), (0.0, 2.0));
    }
}
