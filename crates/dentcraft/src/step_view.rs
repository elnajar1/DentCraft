//! The view that shows the work: the jaw opposite the working tooth is hidden or faded while a
//! design step needs a clear sight of the tooth, and put back when the step is left.
//!
//! The change never fights the user: once a scan's visibility or opacity differs from what this
//! module set, the user's choice stays for the rest of the step. Roles named by `--hide`, and
//! every scan when `--view` was given, are left alone.

use dentcraft_case::{Arch, Fdi, ScanRole};
use dentcraft_render::MeshId;
use dentcraft_workflow::StepId;

use crate::objects::SceneObject;

/// Opacity of the opposite jaw while it is faded.
pub const FADED_OPACITY: f32 = 0.25;

/// What a step does with the jaw opposite the working tooth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JawLook {
    /// Hidden: Margin to Anatomy.
    Hidden,
    /// Faded, so the bite stays readable: Contacts.
    Faded,
    /// Left as the user set it.
    AsUser,
}

pub fn look_for(step: StepId) -> JawLook {
    match step {
        StepId::Margin | StepId::InsertionAxis | StepId::InnerSurface | StepId::Anatomy => {
            JawLook::Hidden
        }
        StepId::Occlusion => JawLook::Faded,
        _ => JawLook::AsUser,
    }
}

/// The scan role of the jaw opposite `tooth`'s.
pub fn opposite_role(tooth: Fdi) -> ScanRole {
    match tooth.arch() {
        Arch::Upper => ScanRole::Lower,
        Arch::Lower => ScanRole::Upper,
    }
}

/// A scan this module changed: what it was, and what was set.
struct Changed {
    id: MeshId,
    was_visible: bool,
    was_opacity: f32,
    set_visible: bool,
    set_opacity: f32,
}

#[derive(Default)]
pub struct StepView {
    key: Option<(StepId, Arch)>,
    changed: Vec<Changed>,
    /// The user touched a scan this step changed: nothing more is applied until the step ends.
    user_override: bool,
    /// Roles `--hide` set; never changed.
    pinned: Vec<ScanRole>,
    /// `--view` was given: no automatic look at all.
    disabled: bool,
}

impl StepView {
    pub fn new(pinned: Vec<ScanRole>, view_given: bool) -> Self {
        Self {
            pinned,
            disabled: view_given,
            ..Self::default()
        }
    }

    /// Call every frame with the active step and working tooth.
    pub fn update(
        &mut self,
        step: Option<StepId>,
        tooth: Option<Fdi>,
        objects: &mut [SceneObject],
    ) {
        let key = step.zip(tooth).map(|(s, t)| (s, t.arch()));
        if key != self.key {
            self.restore(objects);
            self.key = key;
            self.user_override = false;
        }
        if self.disabled || self.user_override {
            return;
        }
        if self.changed.iter().any(|c| {
            objects
                .iter()
                .find(|o| o.id == c.id)
                .is_some_and(|o| o.visible != c.set_visible || o.opacity != c.set_opacity)
        }) {
            self.user_override = true;
            return;
        }
        let (Some((step, _)), Some(tooth)) = (key, tooth) else {
            return;
        };
        let look = look_for(step);
        if look == JawLook::AsUser {
            return;
        }
        let role = opposite_role(tooth);
        if self.pinned.contains(&role) {
            return;
        }
        for obj in objects.iter_mut().filter(|o| o.role == role) {
            if self.changed.iter().any(|c| c.id == obj.id) || !obj.visible {
                continue;
            }
            let (set_visible, set_opacity) = match look {
                JawLook::Hidden => (false, obj.opacity),
                _ => (true, obj.opacity.min(FADED_OPACITY)),
            };
            self.changed.push(Changed {
                id: obj.id,
                was_visible: obj.visible,
                was_opacity: obj.opacity,
                set_visible,
                set_opacity,
            });
            obj.visible = set_visible;
            obj.opacity = set_opacity;
        }
    }

    /// Puts back what this module changed, except scans the user has changed since.
    fn restore(&mut self, objects: &mut [SceneObject]) {
        for c in self.changed.drain(..) {
            if let Some(o) = objects.iter_mut().find(|o| o.id == c.id)
                && o.visible == c.set_visible
                && o.opacity == c.set_opacity
            {
                o.visible = c.was_visible;
                o.opacity = c.was_opacity;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{ObjectState, STONE};
    use std::path::PathBuf;

    fn scan(id: u64, role: ScanRole) -> SceneObject {
        SceneObject {
            id: MeshId(id),
            name: format!("scan {id}"),
            path: PathBuf::new(),
            role,
            color: STONE,
            visible: true,
            opacity: 1.0,
            auto_hidden: false,
            state: ObjectState::Loading,
        }
    }

    fn jaws() -> Vec<SceneObject> {
        vec![scan(1, ScanRole::Upper), scan(2, ScanRole::Lower)]
    }

    fn t(n: u8) -> Option<Fdi> {
        Fdi::new(n).ok()
    }

    #[test]
    fn looks_per_step() {
        for s in [
            StepId::Margin,
            StepId::InsertionAxis,
            StepId::InnerSurface,
            StepId::Anatomy,
        ] {
            assert_eq!(look_for(s), JawLook::Hidden);
        }
        assert_eq!(look_for(StepId::Occlusion), JawLook::Faded);
        assert_eq!(look_for(StepId::Finish), JawLook::AsUser);
        assert_eq!(look_for(StepId::Scans), JawLook::AsUser);
    }

    #[test]
    fn the_opposite_jaw_is_hidden_then_faded_then_restored() {
        let mut v = StepView::default();
        let mut o = jaws();
        v.update(Some(StepId::Margin), t(16), &mut o);
        assert!(o[0].visible && !o[1].visible);
        v.update(Some(StepId::Occlusion), t(16), &mut o);
        assert!(o[1].visible);
        assert_eq!(o[1].opacity, FADED_OPACITY);
        assert_eq!(o[0].opacity, 1.0);
        v.update(Some(StepId::Finish), t(16), &mut o);
        assert!(o[1].visible);
        assert_eq!(o[1].opacity, 1.0);
    }

    #[test]
    fn a_lower_tooth_hides_the_upper_jaw() {
        let mut v = StepView::default();
        let mut o = jaws();
        v.update(Some(StepId::Anatomy), t(36), &mut o);
        assert!(!o[0].visible && o[1].visible);
    }

    #[test]
    fn tooth_46_in_two_arch_case_hides_upper_jaw_on_margin_axis_and_inner_surface() {
        use dentcraft_case::{Case, RestorationKind};

        let t16 = Fdi::new(16).unwrap();
        let t46 = Fdi::new(46).unwrap();
        let mut case = Case::new("upper-and-lower");
        case.set_unit(t16, RestorationKind::Crown);
        case.set_unit(t46, RestorationKind::Crown);
        assert_eq!(case.units.len(), 2);

        let mut v = StepView::default();
        let mut o = jaws();
        for step in [StepId::Margin, StepId::InsertionAxis, StepId::InnerSurface] {
            v.update(Some(step), Some(t46), &mut o);
            assert!(
                !o[0].shown() && o[1].shown(),
                "{step:?}: upper jaw must not be drawn when tooth 46 is active"
            );
        }
        // Switching to upper tooth 16 hides the lower jaw and shows the upper jaw.
        v.update(Some(StepId::Margin), Some(t16), &mut o);
        assert!(o[0].shown() && !o[1].shown());
        // On Occlusion & contacts, tooth 46 fades the upper jaw instead of hiding it.
        v.update(Some(StepId::Occlusion), Some(t46), &mut o);
        assert!(o[0].shown() && o[0].opacity == FADED_OPACITY);
        assert!(o[1].shown() && o[1].opacity == 1.0);
    }

    #[test]
    fn a_user_change_in_the_step_is_kept_and_not_undone_on_leaving() {
        let mut v = StepView::default();
        let mut o = jaws();
        v.update(Some(StepId::Margin), t(16), &mut o);
        o[1].visible = true; // the user shows it again
        v.update(Some(StepId::Margin), t(16), &mut o);
        v.update(Some(StepId::Margin), t(16), &mut o);
        assert!(o[1].visible);
        v.update(Some(StepId::Anatomy), t(16), &mut o);
        // Anatomy is a new step: the rule applies again.
        assert!(!o[1].visible);
    }

    #[test]
    fn a_user_override_holds_until_the_step_ends() {
        let mut v = StepView::default();
        let mut o = jaws();
        v.update(Some(StepId::Margin), t(16), &mut o);
        o[1].visible = true;
        for _ in 0..3 {
            v.update(Some(StepId::Margin), t(16), &mut o);
            assert!(o[1].visible);
        }
        v.update(Some(StepId::Finish), t(16), &mut o);
        assert!(o[1].visible && o[1].opacity == 1.0);
    }

    #[test]
    fn a_jaw_the_user_had_hidden_stays_hidden_after_leaving() {
        let mut v = StepView::default();
        let mut o = jaws();
        o[1].visible = false;
        v.update(Some(StepId::Margin), t(16), &mut o);
        v.update(Some(StepId::Finish), t(16), &mut o);
        assert!(!o[1].visible);
    }

    #[test]
    fn command_line_hide_and_view_win() {
        let mut v = StepView::new(vec![ScanRole::Lower], false);
        let mut o = jaws();
        v.update(Some(StepId::Occlusion), t(16), &mut o);
        assert_eq!(o[1].opacity, 1.0);
        let mut v = StepView::new(vec![], true);
        v.update(Some(StepId::Margin), t(16), &mut o);
        assert!(o[1].visible);
    }

    #[test]
    fn a_scan_loaded_late_is_handled_too() {
        let mut v = StepView::default();
        let mut o = vec![scan(1, ScanRole::Upper)];
        v.update(Some(StepId::Margin), t(16), &mut o);
        o.push(scan(2, ScanRole::Lower));
        v.update(Some(StepId::Margin), t(16), &mut o);
        assert!(!o[1].visible);
    }
}
