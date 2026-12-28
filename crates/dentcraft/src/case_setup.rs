//! Case setup readiness, persisted settings, and step-advancement helpers.

use dentcraft_case::{Arch, Case, ScanRole};
use dentcraft_workflow::{Session, StepId, StepStatus};

use crate::browser::{SECTIONS_KEY, Sections};
use crate::i18n::Language;
use crate::objects::SceneObject;
use crate::theme::ThemeKind;

pub const THEME_KEY: &str = "theme";
pub const LANGUAGE_KEY: &str = "language";
pub const DESIGN_MODE_KEY: &str = "design_mode";

/// Which interface mode the workflow panel and toolbar show. Both modes work on the exact same
/// steps and case file; Guided only hides advanced controls and folds numeric parameters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DesignMode {
    #[default]
    Guided,
    Expert,
}

impl DesignMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::Guided => "guided",
            Self::Expert => "expert",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "guided" | "wizard" => Some(Self::Guided),
            "expert" => Some(Self::Expert),
            _ => None,
        }
    }

    pub fn is_expert(self) -> bool {
        self == Self::Expert
    }
}

/// Why "Start design" in Case setup is currently disabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupBlocker {
    /// No tooth has a restoration assigned yet.
    NoTeeth,
    /// At least one tooth is chosen, but the scan of its prepared jaw is missing.
    NoJawScan,
    /// Every required jaw scan is in the scene, and at least one is still loading.
    LoadingScans,
}

impl SetupBlocker {
    /// Fluent message id for the plain sentence shown next to "Start design".
    pub fn message_id(self) -> &'static str {
        match self {
            Self::NoTeeth => "case-setup-missing-teeth",
            Self::NoJawScan => "case-setup-missing-jaw-scan",
            Self::LoadingScans => "case-setup-loading-scans",
        }
    }

    /// The sentence in the current interface language.
    pub fn message(self) -> String {
        crate::i18n::message(self.message_id())
    }
}

/// Returns `(role, is_loaded)` for every scan currently in the scene.
pub fn scan_states(objects: &[SceneObject]) -> Vec<(ScanRole, bool)> {
    objects
        .iter()
        .map(|o| (o.role, o.loaded().is_some()))
        .collect()
}

/// Why "Start design" cannot proceed yet, or `None` once teeth and their prepared jaw scan(s)
/// are loaded.
pub fn setup_blocker(case: &Case, scans: &[(ScanRole, bool)]) -> Option<SetupBlocker> {
    if case.units.is_empty() {
        return Some(SetupBlocker::NoTeeth);
    }
    let needs_upper = case.units.iter().any(|u| u.tooth.arch() == Arch::Upper);
    let needs_lower = case.units.iter().any(|u| u.tooth.arch() == Arch::Lower);
    let arch_state = |role: ScanRole| {
        let loaded = scans.iter().any(|&(r, ready)| r == role && ready);
        let present = loaded || scans.iter().any(|&(r, _)| r == role);
        (present, loaded)
    };
    let (upper_present, upper_loaded) = arch_state(ScanRole::Upper);
    let (lower_present, lower_loaded) = arch_state(ScanRole::Lower);
    if (needs_upper && !upper_present) || (needs_lower && !lower_present) {
        return Some(SetupBlocker::NoJawScan);
    }
    if (needs_upper && !upper_loaded) || (needs_lower && !lower_loaded) {
        return Some(SetupBlocker::LoadingScans);
    }
    None
}

/// Whether the required jaw scan(s) for the chosen teeth (or any jaw scan when no teeth are
/// chosen yet) are already present in the scene.
pub fn has_needed_jaw_scan(case: &Case, objects: &[SceneObject]) -> bool {
    if case.units.is_empty() {
        return objects
            .iter()
            .any(|o| matches!(o.role, ScanRole::Upper | ScanRole::Lower));
    }
    let needs_upper = case.units.iter().any(|u| u.tooth.arch() == Arch::Upper);
    let needs_lower = case.units.iter().any(|u| u.tooth.arch() == Arch::Lower);
    let has_upper = objects.iter().any(|o| o.role == ScanRole::Upper);
    let has_lower = objects.iter().any(|o| o.role == ScanRole::Lower);
    (!needs_upper || has_upper) && (!needs_lower || has_lower)
}

/// Moves `session` to the first unfinished working design step when leaving Case setup via
/// "Start design". When `Scans` is still active (the initial state now satisfied by Case setup),
/// it is completed so design starts at the next unfinished step that has tools.
pub fn advance_to_first_unfinished(session: &mut Session) {
    if session.current().is_some_and(|s| s.id == StepId::Scans) {
        let _ = session.complete_working();
    } else if let Some(index) = first_unfinished_index(session)
        && session.current_index() != index
    {
        let _ = session.go_to_working(index);
    }
    session.advance_to_working_step();
}

fn first_unfinished_index(session: &Session) -> Option<usize> {
    (0..session.steps().len()).find(|&i| {
        session.steps()[i].id.has_tools()
            && !matches!(session.status(i), StepStatus::Done | StepStatus::Skipped)
    })
}

/// Persisted app settings loaded from `eframe::Storage` at start-up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredSettings {
    pub theme: Option<ThemeKind>,
    pub language: Option<Language>,
    pub sections: Sections,
    pub mode: DesignMode,
}

impl StoredSettings {
    /// Reads all app settings through `get`; missing keys fall back to defaults so older saved
    /// settings continue to load cleanly. Without a stored mode, starts in Guided mode.
    pub fn load(mut get: impl FnMut(&str) -> Option<String>) -> Self {
        let mode = get(DESIGN_MODE_KEY)
            .and_then(|k| DesignMode::from_key(&k))
            .unwrap_or(DesignMode::Guided);
        Self {
            theme: get(THEME_KEY).and_then(|k| ThemeKind::from_key(&k)),
            language: get(LANGUAGE_KEY).and_then(|k| Language::from_key(&k)),
            sections: get(SECTIONS_KEY)
                .map(|k| Sections::from_key(&k))
                .unwrap_or_default(),
            mode,
        }
    }
}

/// Resolves `(active_expert_mode, mode_to_persist)` at startup: `--open expert-strip` activates
/// Expert mode for this run without overwriting the user's saved mode.
pub fn startup_mode(stored: DesignMode, cli_expert_open: bool) -> (bool, DesignMode) {
    (cli_expert_open || stored.is_expert(), stored)
}

#[cfg(test)]
mod tests {
    use dentcraft_case::{Fdi, RestorationKind};

    use super::*;
    use crate::i18n;

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    #[test]
    fn blocker_reports_each_missing_item_and_enables_only_when_complete() {
        let mut case = Case::new("Untitled case");

        // Nothing chosen yet -> "Choose a tooth".
        let b = setup_blocker(&case, &[]).unwrap();
        assert_eq!(b, SetupBlocker::NoTeeth);
        assert_eq!(
            i18n::translate(Language::English, b.message_id(), None),
            "Choose a tooth"
        );
        assert_eq!(
            i18n::translate(Language::Spanish, b.message_id(), None),
            "Elija un diente"
        );

        // A scan alone is still missing a tooth.
        assert_eq!(
            setup_blocker(&case, &[(ScanRole::Upper, true)]),
            Some(SetupBlocker::NoTeeth)
        );

        // Choose an upper tooth without a jaw scan -> "Add the scan of the prepared jaw".
        case.set_unit(t(16), RestorationKind::Crown);
        let b = setup_blocker(&case, &[]).unwrap();
        assert_eq!(b, SetupBlocker::NoJawScan);
        assert_eq!(
            i18n::translate(Language::English, b.message_id(), None),
            "Add the scan of the prepared jaw"
        );
        assert_eq!(
            i18n::translate(Language::Spanish, b.message_id(), None),
            "Añada el escaneo de la arcada preparada"
        );

        // Wrong role or wrong arch still misses the prepared jaw scan.
        assert_eq!(
            setup_blocker(&case, &[(ScanRole::Other, true), (ScanRole::Bite, true)]),
            Some(SetupBlocker::NoJawScan)
        );
        assert_eq!(
            setup_blocker(&case, &[(ScanRole::Lower, true)]),
            Some(SetupBlocker::NoJawScan)
        );

        // Matching jaw scan still loading disables the button until ready.
        let loading = setup_blocker(&case, &[(ScanRole::Upper, false)]).unwrap();
        assert_eq!(loading, SetupBlocker::LoadingScans);
        assert_eq!(
            i18n::translate(Language::English, loading.message_id(), None),
            "Loading scans…"
        );
        assert_eq!(
            i18n::translate(Language::Spanish, loading.message_id(), None),
            "Cargando escaneos…"
        );

        // Upper tooth + loaded upper jaw scan -> enabled.
        assert_eq!(setup_blocker(&case, &[(ScanRole::Upper, true)]), None);

        // Adding a lower tooth now requires the lower jaw scan too.
        case.set_unit(t(36), RestorationKind::Crown);
        assert_eq!(
            setup_blocker(&case, &[(ScanRole::Upper, true)]),
            Some(SetupBlocker::NoJawScan)
        );
        assert_eq!(
            setup_blocker(&case, &[(ScanRole::Upper, true), (ScanRole::Lower, true)]),
            None
        );
    }

    #[test]
    fn start_design_advances_to_first_unfinished_step() {
        let mut case = Case::new("crown");
        case.set_unit(t(16), RestorationKind::Crown);

        // Fresh session: Scans is active; Start design completes Scans and lands on Orient.
        let mut session = Session::for_case(&case);
        assert_eq!(session.current().unwrap().id, StepId::Scans);
        advance_to_first_unfinished(&mut session);
        assert_eq!(session.status(0), StepStatus::Done);
        assert_eq!(session.current().unwrap().id, StepId::Orient);

        // Re-opening Case setup later keeps progress and stays on the first unfinished step.
        session.skip().unwrap(); // Orient -> Margin
        assert_eq!(session.current().unwrap().id, StepId::Margin);
        advance_to_first_unfinished(&mut session);
        assert_eq!(session.current().unwrap().id, StepId::Margin);

        // Going back to Scans while Orient was skipped jumps straight back to Margin.
        session.go_to(0).unwrap();
        advance_to_first_unfinished(&mut session);
        assert_eq!(session.current().unwrap().id, StepId::Margin);

        // Finished session stays finished.
        while session.current().is_some() {
            session.complete().unwrap();
        }
        advance_to_first_unfinished(&mut session);
        assert!(session.is_finished());
    }
    #[test]
    fn mode_defaults_to_guided_without_stored_mode_and_cli_expert_does_not_overwrite_saved_mode() {
        use std::collections::HashMap;

        // New user (no saved settings) starts in Guided.
        let fresh = StoredSettings::load(|_| None);
        assert_eq!(fresh.mode, DesignMode::Guided);

        // Existing saved settings without a stored mode start in Guided (unknown keys ignored).
        let mut existing: HashMap<&str, String> = HashMap::new();
        existing.insert(THEME_KEY, "dark".to_owned());
        existing.insert(LANGUAGE_KEY, "en".to_owned());
        existing.insert("expert_pinned", "true".to_owned());
        existing.insert("expert_strip", "open".to_owned());
        let loaded = StoredSettings::load(|k| existing.get(k).cloned());
        assert_eq!(loaded.mode, DesignMode::Guided);
        assert_eq!(loaded.theme, Some(ThemeKind::Dark));
        assert_eq!(loaded.language, Some(Language::English));

        // Explicit design_mode setting is respected and round-trips.
        let mut explicit_guided: HashMap<&str, String> = HashMap::new();
        explicit_guided.insert(DESIGN_MODE_KEY, DesignMode::Guided.key().to_owned());
        assert_eq!(
            StoredSettings::load(|k| explicit_guided.get(k).cloned()).mode,
            DesignMode::Guided
        );

        let mut explicit_expert: HashMap<&str, String> = HashMap::new();
        explicit_expert.insert(DESIGN_MODE_KEY, DesignMode::Expert.key().to_owned());
        assert_eq!(
            StoredSettings::load(|k| explicit_expert.get(k).cloned()).mode,
            DesignMode::Expert
        );

        // Starting with `--open expert-strip` opens Expert for that run without changing the
        // saved mode.
        assert_eq!(
            startup_mode(DesignMode::Guided, true),
            (true, DesignMode::Guided)
        );
        assert_eq!(
            startup_mode(DesignMode::Guided, false),
            (false, DesignMode::Guided)
        );
        assert_eq!(
            startup_mode(DesignMode::Expert, false),
            (true, DesignMode::Expert)
        );
    }

    #[test]
    fn arabic_language_choice_is_saved_and_restored() {
        let mut stored: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
        stored.insert(LANGUAGE_KEY, Language::Arabic.key().to_owned());
        assert_eq!(stored.get(LANGUAGE_KEY).map(String::as_str), Some("ar"));

        let loaded = StoredSettings::load(|key| stored.get(key).cloned());
        assert_eq!(loaded.language, Some(Language::Arabic));
    }
}
