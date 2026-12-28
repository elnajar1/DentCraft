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
    /// 3Y-TZP zirconia (high strength). Keeps the stored name of the original zirconia preset so
    /// saved cases still match it.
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

    /// 4Y-PSZ zirconia: more translucent and weaker than 3Y, so thicker walls and connectors.
    pub fn zirconia_4y() -> Self {
        Self {
            name: "Zirconia 4Y (monolithic)".into(),
            min_occlusal_thickness: 1.0,
            min_wall_thickness: 0.8,
            min_connector_area: 16.0,
            ..Self::zirconia()
        }
    }

    /// 5Y-PSZ zirconia: the most translucent and the weakest of the three.
    pub fn zirconia_5y() -> Self {
        Self {
            name: "Zirconia 5Y (monolithic)".into(),
            min_occlusal_thickness: 1.2,
            min_wall_thickness: 1.0,
            min_connector_area: 16.0,
            ..Self::zirconia()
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

    /// Hard minimum wall thickness in millimetres below which export is refused with no
    /// override (owner decision 2026-12-20): 0.4 mm for every zirconia, 1.0 mm for lithium
    /// disilicate, `None` for other materials. Matched by name, like the presets.
    pub fn min_thickness_floor(&self) -> Option<f64> {
        let name = self.name.trim().to_ascii_lowercase();
        if name.starts_with("zirconia") {
            Some(0.4)
        } else if name.starts_with("lithium disilicate") {
            Some(1.0)
        } else {
            None
        }
    }

    pub fn presets() -> Vec<Material> {
        vec![
            Self::zirconia(),
            Self::zirconia_4y(),
            Self::zirconia_5y(),
            Self::lithium_disilicate(),
            Self::printed_resin(),
            Self::pmma(),
            Self::wax(),
        ]
    }

    /// Checks that the minimum thicknesses, the cement gap and the connector area are positive
    /// and finite; returns the first one that is not.
    pub fn check(&self) -> Result<(), InvalidMaterial> {
        let fields = [
            ("cement_gap", self.cement_gap),
            ("min_occlusal_thickness", self.min_occlusal_thickness),
            ("min_wall_thickness", self.min_wall_thickness),
            ("min_connector_area", self.min_connector_area),
        ];
        for (field, value) in fields {
            if !(value.is_finite() && value > 0.0) {
                return Err(InvalidMaterial {
                    material: self.name.clone(),
                    field,
                    value,
                });
            }
        }
        Ok(())
    }
}

/// A material limit that is not a positive, finite number, found when a case is opened.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error(
    "material \"{material}\" has {field} = {value}, which must be a positive number; pick a material preset"
)]
pub struct InvalidMaterial {
    pub material: String,
    /// The field's name in the case file.
    pub field: &'static str,
    pub value: f64,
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
        for zr in [
            Material::zirconia(),
            Material::zirconia_4y(),
            Material::zirconia_5y(),
        ] {
            assert_eq!(zr.min_thickness_floor(), Some(0.4), "{}", zr.name);
        }
        assert_eq!(
            Material::lithium_disilicate().min_thickness_floor(),
            Some(1.0)
        );
        assert_eq!(Material::pmma().min_thickness_floor(), None);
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

    #[test]
    fn zirconia_presets_follow_the_approved_values() {
        // (preset, occlusal, wall, connector area) in mm and mm².
        let expected = [
            (Material::zirconia(), 0.7, 0.5, 9.0),
            (Material::zirconia_4y(), 1.0, 0.8, 16.0),
            (Material::zirconia_5y(), 1.2, 1.0, 16.0),
        ];
        let base = Material::zirconia();
        for (m, occlusal, wall, connector) in expected {
            assert_eq!(m.min_occlusal_thickness, occlusal, "{}", m.name);
            assert_eq!(m.min_wall_thickness, wall, "{}", m.name);
            assert_eq!(m.min_connector_area, connector, "{}", m.name);
            // Gap, seal, ranges and bur come from the 3Y preset.
            assert_eq!(m.cement_gap, base.cement_gap, "{}", m.name);
            assert_eq!(m.cement_gap_range, base.cement_gap_range, "{}", m.name);
            assert_eq!(m.margin_seal_width, base.margin_seal_width, "{}", m.name);
            assert_eq!(
                m.margin_seal_width_range, base.margin_seal_width_range,
                "{}",
                m.name
            );
            assert_eq!(m.tool_diameter, base.tool_diameter, "{}", m.name);
        }
    }

    #[test]
    fn the_original_zirconia_keeps_its_stored_name() {
        assert_eq!(Material::zirconia().name, "Zirconia (monolithic)");
        assert_eq!(Material::default(), Material::zirconia());
    }

    #[test]
    fn preset_names_are_unique() {
        let mut names: Vec<_> = Material::presets().into_iter().map(|m| m.name).collect();
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count);
    }
}
