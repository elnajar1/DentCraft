//! The Minimum thickness step (`StepId::Thickness`): per tooth, the material's occlusal and wall
//! minimums, overrides that raise them (never below the material's) and the built crown's
//! measured thickness. An override changes the tooth's design, so the Anatomy step's worker
//! rebuilds the crown to it; nothing here builds geometry.

use dentcraft_case::{Case, Design, Fdi, Material, RestorationKind, ThicknessOverrides};
use dentcraft_design::CrownReport;

use crate::history::{EditGroup, History};

/// Largest override offered, in millimetres.
pub const OVERRIDE_MAX_MM: f64 = 3.0;
/// Overrides are kept to 0.01 mm.
const RESOLUTION_MM: f64 = 0.01;
const RESET_LABEL: &str = "Reset minimum thickness";
/// Drag groups of this step, apart from the other steps' groups.
const FIRST_GROUP: u64 = 1 << 43;

/// One of the two minimums a tooth's crown is built to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThicknessParam {
    Occlusal,
    Wall,
}

impl ThicknessParam {
    pub const ALL: [Self; 2] = [Self::Occlusal, Self::Wall];

    /// The interface message naming the minimum.
    pub fn message_id(self) -> &'static str {
        match self {
            Self::Occlusal => "material-min-occlusal",
            Self::Wall => "material-min-wall",
        }
    }

    /// The material's minimum, in millimetres.
    pub fn material(self, material: &Material) -> f64 {
        match self {
            Self::Occlusal => material.min_occlusal_thickness,
            Self::Wall => material.min_wall_thickness,
        }
    }

    fn slot(self, overrides: &mut ThicknessOverrides) -> &mut Option<f64> {
        match self {
            Self::Occlusal => &mut overrides.min_occlusal,
            Self::Wall => &mut overrides.min_wall,
        }
    }

    fn get(self, overrides: &ThicknessOverrides) -> Option<f64> {
        match self {
            Self::Occlusal => overrides.min_occlusal,
            Self::Wall => overrides.min_wall,
        }
    }

    fn edit_label(self, value: f64) -> String {
        let name = match self {
            Self::Occlusal => "occlusal",
            Self::Wall => "wall",
        };
        format!("Min {name} thickness {value:.2} mm")
    }
}

/// Why an override was not stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OverrideRefused {
    /// The value is thinner than the material allows.
    BelowMaterial {
        minimum: f64,
    },
    NotFinite,
}

/// The override to store for `value`: refused below the material's minimum, `None` at the
/// material's minimum (nothing to override), otherwise rounded to 0.01 mm and capped at
/// [`OVERRIDE_MAX_MM`].
pub fn checked_override(
    param: ThicknessParam,
    material: &Material,
    value: f64,
) -> Result<Option<f64>, OverrideRefused> {
    if !value.is_finite() {
        return Err(OverrideRefused::NotFinite);
    }
    let minimum = param.material(material);
    let value = (value / RESOLUTION_MM).round() * RESOLUTION_MM;
    if value < minimum - 1e-9 {
        return Err(OverrideRefused::BelowMaterial { minimum });
    }
    Ok((value > minimum + 1e-9).then(|| value.min(OVERRIDE_MAX_MM.max(minimum))))
}

/// Drops `tooth`'s entry when nothing is left in it.
fn prune(design: &mut Design, tooth: Fdi) {
    if design
        .teeth
        .get(&tooth)
        .is_some_and(|t| *t == Default::default())
    {
        design.teeth.remove(&tooth);
    }
}

/// Sets `param` of `tooth` to `value` mm and records the edit; edits in the same open `group`
/// (a drag) merge. A refused value leaves the design and the history untouched.
pub fn set_override(
    design: &mut Design,
    history: &mut History,
    material: &Material,
    tooth: Fdi,
    param: ThicknessParam,
    value: f64,
    group: Option<EditGroup>,
) -> Result<(), OverrideRefused> {
    let stored = checked_override(param, material, value)?;
    let before = design.clone();
    *param.slot(&mut design.teeth.entry(tooth).or_default().thickness) = stored;
    prune(design, tooth);
    let shown = stored.unwrap_or_else(|| param.material(material));
    history.record(&param.edit_label(shown), before, design, group);
    Ok(())
}

/// Removes both overrides of `tooth`.
pub fn reset(design: &mut Design, history: &mut History, tooth: Fdi) {
    let before = design.clone();
    if let Some(t) = design.teeth.get_mut(&tooth) {
        t.thickness = ThicknessOverrides::default();
    }
    prune(design, tooth);
    history.record(RESET_LABEL, before, design, None);
}

/// The occlusal and wall minimums `tooth` is built to: the material's, raised by its overrides.
pub fn minimums(case: &Case, tooth: Fdi) -> (f64, f64) {
    case.design
        .teeth
        .get(&tooth)
        .map(|t| t.thickness)
        .unwrap_or_default()
        .resolve(&case.material)
}

/// What the crown's report says about its thickness. The builder thickens every spot thinner
/// than the minimums (and fails if it cannot), so a built crown is either as designed or was
/// thickened somewhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// The anatomy already met the minimums everywhere.
    Pass,
    /// The builder added material over `area_mm2`, by up to `max_mm`.
    Thickened { area_mm2: f64, max_mm: f64 },
}

impl Verdict {
    pub fn of(report: &CrownReport) -> Self {
        if report.thickened_area > 0.0 {
            Self::Thickened {
                area_mm2: report.thickened_area,
                max_mm: report.max_thickening,
            }
        } else {
            Self::Pass
        }
    }
}

/// What the step's card shows for one tooth.
#[derive(Clone, Debug, PartialEq)]
pub struct ThicknessCard {
    pub tooth: Fdi,
    pub pontic: bool,
    /// The material's minimums in [`ThicknessParam::ALL`] order, in millimetres.
    pub material: [f64; 2],
    /// The minimums the tooth is built to, in the same order.
    pub values: [f64; 2],
    /// Whether each minimum is raised above the material's.
    pub overridden: [bool; 2],
    /// Minimum thickness (mm) and thickened area (mm²) of the tooth's current crown.
    pub measured: Option<(f64, f64)>,
    pub verdict: Option<Verdict>,
    /// What the step is busy with.
    pub busy: Option<&'static str>,
    pub error: Option<String>,
    /// The thickness colour map can be turned on, and whether it is on.
    pub map_available: bool,
    pub map_on: bool,
}

impl ThicknessCard {
    /// The card of `tooth`; `report` is that of the crown the export would write, while it is
    /// current.
    pub fn new(case: &Case, tooth: Fdi, report: Option<&CrownReport>) -> Self {
        let overrides = case
            .design
            .teeth
            .get(&tooth)
            .map(|t| t.thickness)
            .unwrap_or_default();
        let (occlusal, wall) = overrides.resolve(&case.material);
        let values = [occlusal, wall];
        let material = ThicknessParam::ALL.map(|p| p.material(&case.material));
        Self {
            tooth,
            pontic: case
                .units
                .iter()
                .any(|u| u.tooth == tooth && u.kind == RestorationKind::Pontic),
            material,
            values,
            overridden: ThicknessParam::ALL
                .map(|p| p.get(&overrides).is_some_and(|v| v.is_finite())),
            measured: report.map(|r| (r.min_thickness, r.thickened_area)),
            verdict: report.map(Verdict::of),
            busy: None,
            error: None,
            map_available: false,
            map_on: false,
        }
    }

    pub fn overridden(&self) -> bool {
        self.overridden.iter().any(|&o| o)
    }
}

/// The app side of the step: merges one drag of an override into one undo step.
pub struct ThicknessStep {
    drag: Option<(ThicknessParam, EditGroup)>,
    next_group: u64,
}

impl Default for ThicknessStep {
    fn default() -> Self {
        Self {
            drag: None,
            next_group: FIRST_GROUP,
        }
    }
}

impl ThicknessStep {
    /// Sets an override of `tooth`; `dragging` merges the changes of one drag into one undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn set_override(
        &mut self,
        design: &mut Design,
        history: &mut History,
        material: &Material,
        tooth: Fdi,
        param: ThicknessParam,
        value: f64,
        dragging: bool,
    ) -> Result<(), OverrideRefused> {
        let group = if dragging {
            match self.drag {
                Some((p, g)) if p == param => Some(g),
                _ => {
                    self.end_drag(history);
                    self.next_group += 1;
                    let g = EditGroup(self.next_group);
                    self.drag = Some((param, g));
                    Some(g)
                }
            }
        } else {
            self.end_drag(history);
            None
        };
        set_override(design, history, material, tooth, param, value, group)
    }

    /// A drag of an override ended.
    pub fn end_drag(&mut self, history: &mut History) {
        if self.drag.take().is_some() {
            history.end_group();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_case::Unit;

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn report(min_thickness: f64, thickened_area: f64, max_thickening: f64) -> CrownReport {
        CrownReport {
            min_thickness,
            thickened_area,
            max_thickening,
        }
    }

    #[test]
    fn thickness_card_reports_pass_or_thickened_from_the_crown_report() {
        let mut case = Case::new("thickness");
        case.material = Material::zirconia();
        let tooth = t(26);
        case.units.push(Unit {
            tooth,
            kind: RestorationKind::Crown,
        });

        let untouched = report(0.08, 0.0, 0.0);
        let card = ThicknessCard::new(&case, tooth, Some(&untouched));
        assert_eq!(card.verdict, Some(Verdict::Pass));
        assert_eq!(card.measured, Some((0.08, 0.0)));
        assert_eq!(card.material, [0.7, 0.5]);
        assert_eq!(card.values, [0.7, 0.5]);
        assert!(!card.pontic && !card.overridden());

        let thickened = report(0.08, 3.25, 0.18);
        let card = ThicknessCard::new(&case, tooth, Some(&thickened));
        assert_eq!(
            card.verdict,
            Some(Verdict::Thickened {
                area_mm2: 3.25,
                max_mm: 0.18
            })
        );
        assert_eq!(card.measured, Some((0.08, 3.25)));

        let card = ThicknessCard::new(&case, tooth, None);
        assert_eq!((card.verdict, card.measured), (None, None));
    }

    #[test]
    fn thickness_override_below_the_material_minimum_is_refused() {
        let material = Material::lithium_disilicate(); // 1.5 mm occlusal, 1.0 mm wall
        let tooth = t(36);
        let mut design = Design::default();
        let mut history = History::default();

        for (param, value) in [
            (ThicknessParam::Occlusal, 1.4),
            (ThicknessParam::Wall, 0.9),
            (ThicknessParam::Wall, f64::NAN),
        ] {
            let result = set_override(
                &mut design,
                &mut history,
                &material,
                tooth,
                param,
                value,
                None,
            );
            assert!(result.is_err(), "{param:?} {value} was accepted");
        }
        assert_eq!(
            checked_override(ThicknessParam::Occlusal, &material, 1.4),
            Err(OverrideRefused::BelowMaterial { minimum: 1.5 })
        );
        assert!(
            design.teeth.is_empty(),
            "a refused override changed the design"
        );
        assert!(
            history.undo_label().is_none(),
            "a refused override was recorded"
        );

        // Raising works, is undoable and rounds; the material's own value clears the override.
        set_override(
            &mut design,
            &mut history,
            &material,
            tooth,
            ThicknessParam::Wall,
            1.234,
            None,
        )
        .unwrap();
        let mut case = Case::new("thickness");
        case.material = material.clone();
        case.design = design.clone();
        assert_eq!(minimums(&case, tooth), (1.5, 1.23));
        assert!(history.undo_label().is_some());
        set_override(
            &mut design,
            &mut history,
            &material,
            tooth,
            ThicknessParam::Wall,
            1.0,
            None,
        )
        .unwrap();
        assert!(design.teeth.is_empty());
        case.design = design;
        assert_eq!(minimums(&case, tooth), (1.5, 1.0));
    }

    #[test]
    fn a_thickness_override_drag_is_one_undo_step_and_reset_clears_it() {
        let material = Material::zirconia();
        let tooth = t(11);
        let mut design = Design::default();
        let mut history = History::default();
        let mut step = ThicknessStep::default();
        for value in [0.8, 0.9, 1.0] {
            step.set_override(
                &mut design,
                &mut history,
                &material,
                tooth,
                ThicknessParam::Occlusal,
                value,
                true,
            )
            .unwrap();
        }
        step.end_drag(&mut history);
        assert_eq!(design.teeth[&tooth].thickness.min_occlusal, Some(1.0));
        history.undo(&mut design);
        assert!(design.teeth.is_empty());
        assert!(history.undo_label().is_none());

        history.redo(&mut design);
        reset(&mut design, &mut history, tooth);
        assert!(design.teeth.is_empty());
    }
}
