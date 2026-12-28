//! One-click "Design with defaults" orchestrator (`GEd`).
//!
//! Once a tooth has a margin, runs Insertion axis -> Inner surface -> Anatomy -> Occlusion &
//! contacts using the active material's defaults, naming each stage as it runs and stopping cleanly
//! on completion, cancellation, or any step failure (leaving the user on that step with its own
//! note or error).

use dentcraft_case::Fdi;
use dentcraft_workflow::StepId;

/// Stage of the automatic crown design pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Axis,
    Inner,
    Anatomy,
    Contacts,
}

impl Stage {
    /// Workflow step responsible for this stage.
    pub fn step(self) -> StepId {
        match self {
            Self::Axis => StepId::InsertionAxis,
            Self::Inner => StepId::InnerSurface,
            Self::Anatomy => StepId::Anatomy,
            Self::Contacts => StepId::Occlusion,
        }
    }

    /// Fluent message id for this stage's live status line.
    pub fn message_id(self) -> &'static str {
        match self {
            Self::Axis => "auto-stage-axis",
            Self::Inner => "auto-stage-inner",
            Self::Anatomy => "auto-stage-anatomy",
            Self::Contacts => "auto-stage-contacts",
        }
    }

    /// Live status line in logical order (interpolated into `auto-design-running-*`).
    pub fn label(self) -> String {
        crate::i18n::message_logical(self.message_id())
    }
}

/// Per-frame observation of the active workflow step for the target tooth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub current_step: Option<StepId>,
    pub busy: bool,
    pub ready: bool,
    pub failed: bool,
    pub has_anatomy_step: bool,
    pub has_contacts_step: bool,
}

/// Action the app should take after polling [`AutoDesign`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Keep waiting on the current worker.
    Wait,
    /// Open this workflow step on `AutoDesign::tooth`.
    GoTo(StepId),
    /// The crown is built and adapted; leave auto-design mode.
    Finish,
    /// The current stage failed; stop auto-design so the user can inspect the step.
    Abort,
}

/// Active one-click "Design with defaults" run for a single tooth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoDesign {
    pub tooth: Fdi,
    pub stage: Stage,
    /// Whether the current stage has been observed running at least once.
    saw_busy: bool,
}

impl AutoDesign {
    /// Starts auto-design for `tooth`, skipping stages whose outputs are already up to date.
    pub fn start(tooth: Fdi, has_axis: bool, has_inner: bool, has_crown: bool) -> Self {
        let stage = if !has_axis {
            Stage::Axis
        } else if !has_inner {
            Stage::Inner
        } else if !has_crown {
            Stage::Anatomy
        } else {
            Stage::Contacts
        };
        Self {
            tooth,
            stage,
            saw_busy: false,
        }
    }

    /// Live status label in the current interface language.
    pub fn label(&self) -> String {
        self.stage.label()
    }

    /// Advances the state machine from the current frame's step snapshot.
    pub fn poll(&mut self, snap: Snapshot) -> Decision {
        if (self.stage == Stage::Anatomy && !snap.has_anatomy_step)
            || (self.stage == Stage::Contacts && !snap.has_contacts_step)
        {
            return Decision::Finish;
        }
        if snap.current_step != Some(self.stage.step()) {
            self.saw_busy = false;
            return Decision::GoTo(self.stage.step());
        }
        if snap.busy {
            self.saw_busy = true;
            return Decision::Wait;
        }
        if snap.failed {
            return Decision::Abort;
        }
        match self.stage {
            Stage::Axis => {
                if snap.ready {
                    self.stage = Stage::Inner;
                    self.saw_busy = false;
                    Decision::GoTo(self.stage.step())
                } else {
                    Decision::Wait
                }
            }
            Stage::Inner => {
                if snap.ready {
                    if snap.has_anatomy_step {
                        self.stage = Stage::Anatomy;
                        self.saw_busy = false;
                        Decision::GoTo(self.stage.step())
                    } else {
                        Decision::Finish
                    }
                } else {
                    Decision::Wait
                }
            }
            Stage::Anatomy => {
                if snap.ready {
                    if snap.has_contacts_step {
                        self.stage = Stage::Contacts;
                        self.saw_busy = false;
                        Decision::GoTo(self.stage.step())
                    } else {
                        Decision::Finish
                    }
                } else {
                    Decision::Wait
                }
            }
            Stage::Contacts => {
                if snap.ready || self.saw_busy {
                    Decision::Finish
                } else {
                    Decision::Wait
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fdi(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    #[test]
    fn walks_full_crown_pipeline_from_margin_to_contacts() {
        let mut run = AutoDesign::start(fdi(36), false, false, false);
        assert_eq!(run.stage, Stage::Axis);
        // Starts on Margin -> asks to go to InsertionAxis.
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Margin),
                busy: false,
                ready: false,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::GoTo(StepId::InsertionAxis)
        );
        // Worker running on InsertionAxis -> Wait.
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::InsertionAxis),
                busy: true,
                ready: false,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::Wait
        );
        // Axis ready -> advances to InnerSurface.
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::InsertionAxis),
                busy: false,
                ready: true,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::GoTo(StepId::InnerSurface)
        );
        assert_eq!(run.stage, Stage::Inner);
        // Inner ready -> advances to Anatomy.
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::InnerSurface),
                busy: false,
                ready: true,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::GoTo(StepId::Anatomy)
        );
        // Crown ready -> advances to Occlusion.
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Anatomy),
                busy: false,
                ready: true,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::GoTo(StepId::Occlusion)
        );
        // First frame on Occlusion before worker starts -> Wait.
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Occlusion),
                busy: false,
                ready: false,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::Wait
        );
        // Worker runs, then finishes -> Finish.
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Occlusion),
                busy: true,
                ready: false,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::Wait
        );
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Occlusion),
                busy: false,
                ready: false,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::Finish
        );
    }

    #[test]
    fn skips_completed_stages_and_stops_cleanly_on_error() {
        let mut run = AutoDesign::start(fdi(11), true, true, false);
        assert_eq!(run.stage, Stage::Anatomy);
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Anatomy),
                busy: false,
                ready: false,
                failed: true,
                has_anatomy_step: true,
                has_contacts_step: true,
            }),
            Decision::Abort
        );
    }

    #[test]
    fn finishes_after_anatomy_when_case_has_no_contacts_step() {
        let mut run = AutoDesign::start(fdi(11), true, true, false);
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Anatomy),
                busy: false,
                ready: true,
                failed: false,
                has_anatomy_step: true,
                has_contacts_step: false,
            }),
            Decision::Finish
        );
    }

    #[test]
    fn finishes_after_inner_surface_when_tooth_has_no_anatomy_step() {
        // A Coping has InsertionAxis and InnerSurface, but no Anatomy or Occlusion step.
        let mut run = AutoDesign::start(fdi(16), false, false, false);
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::Margin),
                busy: false,
                ready: false,
                failed: false,
                has_anatomy_step: false,
                has_contacts_step: false,
            }),
            Decision::GoTo(StepId::InsertionAxis)
        );
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::InsertionAxis),
                busy: false,
                ready: true,
                failed: false,
                has_anatomy_step: false,
                has_contacts_step: false,
            }),
            Decision::GoTo(StepId::InnerSurface)
        );
        assert_eq!(run.stage, Stage::Inner);
        assert_eq!(
            run.poll(Snapshot {
                current_step: Some(StepId::InnerSurface),
                busy: false,
                ready: true,
                failed: false,
                has_anatomy_step: false,
                has_contacts_step: false,
            }),
            Decision::Finish
        );

        // If axis and inner surface are already built on a coping, auto-design finishes at once
        // instead of trying to enter a non-existent Anatomy step.
        let mut already_built = AutoDesign::start(fdi(16), true, true, false);
        assert_eq!(
            already_built.poll(Snapshot {
                current_step: Some(StepId::InnerSurface),
                busy: false,
                ready: true,
                failed: false,
                has_anatomy_step: false,
                has_contacts_step: false,
            }),
            Decision::Finish
        );
    }
}
