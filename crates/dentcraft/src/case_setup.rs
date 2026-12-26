//! Case setup readiness, persisted settings, and the recent cases list.

use std::path::{Path, PathBuf};

use dentcraft_case::{Arch, Case, ScanRole};
use dentcraft_workflow::{Session, StepId, StepStatus};

use crate::browser::{SECTIONS_KEY, Sections};
use crate::document::Document;
use crate::i18n::Language;
use crate::objects::SceneObject;
use crate::theme::ThemeKind;

pub const THEME_KEY: &str = "theme";
pub const LANGUAGE_KEY: &str = "language";
pub const RECENT_CASES_KEY: &str = "recent_cases";
pub const DESIGN_MODE_KEY: &str = "design_mode";
pub const EXPERT_PINNED_KEY: &str = "expert_pinned";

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

/// Maximum number of recent case paths kept in settings.
pub const MAX_RECENT: usize = 5;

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

/// Whether the current case is empty and untouched, so "Recent cases" is offered at the top of
/// Case setup.
pub fn is_empty_and_untouched(case: &Case, doc: &Document, objects: &[SceneObject]) -> bool {
    case.units.is_empty()
        && case.scans.is_empty()
        && objects.is_empty()
        && doc.path().is_none()
        && !doc.is_dirty(case)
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

/// One row of the Recent cases list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub folder: String,
    pub exists: bool,
}

/// Up to [`MAX_RECENT`] recently opened or saved case paths, newest first. Stores only paths,
/// never patient or case data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentCases {
    paths: Vec<PathBuf>,
}

impl RecentCases {
    #[cfg(test)]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Records `path` as the most recent case, moving it to the front if already present and
    /// keeping at most [`MAX_RECENT`] entries.
    pub fn record(&mut self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let normalized = normalize_path(path);
        self.paths.retain(|p| !same_path(p, &normalized));
        self.paths.insert(0, normalized);
        self.paths.truncate(MAX_RECENT);
    }

    /// Builds display entries, checking on disk whether each file still exists.
    pub fn entries(&self) -> Vec<RecentEntry> {
        self.entries_with(Path::is_file)
    }

    /// Builds display entries using `exists` to test file presence.
    pub fn entries_with(&self, mut exists: impl FnMut(&Path) -> bool) -> Vec<RecentEntry> {
        self.paths
            .iter()
            .map(|path| {
                let (file_name, folder) = display_parts(path);
                RecentEntry {
                    path: path.clone(),
                    file_name,
                    folder,
                    exists: exists(path),
                }
            })
            .collect()
    }

    /// Serialises the paths as one percent-escaped line per entry for `eframe::Storage`.
    pub fn to_storage(&self) -> String {
        self.paths
            .iter()
            .map(|p| escape_line(&p.to_string_lossy()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Reads [`RecentCases::to_storage`]; `None` (older saved settings without the key) and blank
    /// lines load as empty. Duplicates and entries beyond [`MAX_RECENT`] are dropped.
    pub fn from_storage(raw: Option<&str>) -> Self {
        let Some(raw) = raw else {
            return Self::default();
        };
        let mut paths: Vec<PathBuf> = Vec::new();
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let decoded = unescape_line(line);
            if decoded.is_empty() {
                continue;
            }
            let path = PathBuf::from(decoded);
            if !paths.iter().any(|existing| same_path(existing, &path)) {
                paths.push(path);
                if paths.len() == MAX_RECENT {
                    break;
                }
            }
        }
        Self { paths }
    }
}

/// Persisted app settings loaded from `eframe::Storage` at start-up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredSettings {
    pub theme: Option<ThemeKind>,
    pub language: Option<Language>,
    pub sections: Sections,
    pub recent_cases: RecentCases,
    pub mode: DesignMode,
    pub expert_pinned: bool,
}

impl StoredSettings {
    /// Reads all app settings through `get`; missing keys fall back to defaults so older saved
    /// settings continue to load cleanly. A new user starts in Guided mode; saved settings that
    /// had the Expert strip open start in Expert mode.
    pub fn load(mut get: impl FnMut(&str) -> Option<String>) -> Self {
        let expert_pinned = parse_bool_flag(get(EXPERT_PINNED_KEY).as_deref())
            .or_else(|| parse_bool_flag(get("expert_strip").as_deref()))
            .unwrap_or(false);
        let legacy_expert =
            expert_pinned || parse_bool_flag(get("expert_mode").as_deref()).unwrap_or(false);
        let mode = get(DESIGN_MODE_KEY)
            .and_then(|k| DesignMode::from_key(&k))
            .unwrap_or(if legacy_expert {
                DesignMode::Expert
            } else {
                DesignMode::Guided
            });
        Self {
            theme: get(THEME_KEY).and_then(|k| ThemeKind::from_key(&k)),
            language: get(LANGUAGE_KEY).and_then(|k| Language::from_key(&k)),
            sections: get(SECTIONS_KEY)
                .map(|k| Sections::from_key(&k))
                .unwrap_or_default(),
            recent_cases: RecentCases::from_storage(get(RECENT_CASES_KEY).as_deref()),
            mode,
            expert_pinned,
        }
    }
}

fn parse_bool_flag(raw: Option<&str>) -> Option<bool> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "open" | "pinned" => Some(true),
        "false" | "0" | "no" | "closed" => Some(false),
        _ => None,
    }
}

/// Splits a case path into its file name and containing folder for display.
pub fn display_parts(path: &Path) -> (String, String) {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    (file_name, folder)
}

fn normalize_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let norm = |p: &Path| p.to_string_lossy().replace('/', "\\");
        norm(a).eq_ignore_ascii_case(&norm(b))
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn escape_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_line(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            match &bytes[i + 1..i + 3] {
                b"25" => {
                    out.push(b'%');
                    i += 3;
                    continue;
                }
                b"0A" | b"0a" => {
                    out.push(b'\n');
                    i += 3;
                    continue;
                }
                b"0D" | b"0d" => {
                    out.push(b'\r');
                    i += 3;
                    continue;
                }
                _ => {}
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use dentcraft_case::{Fdi, Material, RestorationKind};

    use super::*;
    use crate::browser::Section;
    use crate::i18n::{self, Language};

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("dentcraft-setup-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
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
    fn recent_cases_order_limit_of_five_and_duplicate_handling() {
        let tmp = TempDir::new("recent-order");
        let p = |name: &str| tmp.0.join(name);
        let mut recent = RecentCases::default();

        // Empty path is ignored.
        recent.record(Path::new(""));
        assert!(recent.paths().is_empty());

        recent.record(&p("one.dentcraft"));
        recent.record(&p("two.dentcraft"));
        recent.record(&p("three.dentcraft"));
        assert_eq!(
            recent.paths(),
            &[p("three.dentcraft"), p("two.dentcraft"), p("one.dentcraft")]
        );

        // Re-opening an existing path moves it to the top without duplicating it.
        recent.record(&p("one.dentcraft"));
        assert_eq!(
            recent.paths(),
            &[p("one.dentcraft"), p("three.dentcraft"), p("two.dentcraft")]
        );

        // Limit of 5 evicts the oldest entry.
        recent.record(&p("four.dentcraft"));
        recent.record(&p("five.dentcraft"));
        recent.record(&p("six.dentcraft"));
        assert_eq!(recent.paths().len(), MAX_RECENT);
        assert_eq!(
            recent.paths(),
            &[
                p("six.dentcraft"),
                p("five.dentcraft"),
                p("four.dentcraft"),
                p("one.dentcraft"),
                p("three.dentcraft"),
            ]
        );

        // Storage round-trip preserves exact order and handles percent signs.
        let special = p("case 50%.dentcraft");
        recent.record(&special);
        let encoded = recent.to_storage();
        let loaded = RecentCases::from_storage(Some(&encoded));
        assert_eq!(loaded, recent);
        assert_eq!(loaded.paths()[0], special);

        // Storage with duplicates and > 5 lines is deduplicated and capped.
        let messy = format!(
            "{}\n\n{}\n{}\n{}\n{}\n{}\n{}\n",
            p("a.dentcraft").display(),
            p("b.dentcraft").display(),
            p("a.dentcraft").display(),
            p("c.dentcraft").display(),
            p("d.dentcraft").display(),
            p("e.dentcraft").display(),
            p("f.dentcraft").display(),
        );
        let cleaned = RecentCases::from_storage(Some(&messy));
        assert_eq!(
            cleaned.paths(),
            &[
                p("a.dentcraft"),
                p("b.dentcraft"),
                p("c.dentcraft"),
                p("d.dentcraft"),
                p("e.dentcraft"),
            ]
        );
    }

    #[test]
    fn recent_cases_reports_file_name_folder_and_missing_files() {
        let tmp = TempDir::new("recent-missing");
        let existing = tmp.0.join("crown_16.dentcraft");
        let missing = tmp.0.join("deleted_21.dentcraft");
        std::fs::write(&existing, "{}").unwrap();

        let mut recent = RecentCases::default();
        recent.record(&missing);
        recent.record(&existing);

        let entries = recent.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].file_name, "crown_16.dentcraft");
        assert_eq!(entries[0].folder, tmp.0.display().to_string());
        assert!(entries[0].exists);

        assert_eq!(entries[1].file_name, "deleted_21.dentcraft");
        assert_eq!(entries[1].folder, tmp.0.display().to_string());
        assert!(!entries[1].exists);

        // Removing the file turns it into a missing entry on refresh.
        std::fs::remove_file(&existing).unwrap();
        let after = recent.entries();
        assert!(!after[0].exists);
        assert!(!after[1].exists);
    }

    #[test]
    fn old_saved_settings_without_recent_cases_still_load() {
        // Simulates settings saved by an earlier version before `recent_cases` existed.
        let mut old: HashMap<&str, String> = HashMap::new();
        old.insert(THEME_KEY, "light".to_owned());
        old.insert(LANGUAGE_KEY, "es".to_owned());
        old.insert(SECTIONS_KEY, "scans".to_owned());

        let loaded = StoredSettings::load(|key| old.get(key).cloned());
        assert_eq!(loaded.theme, Some(ThemeKind::Light));
        assert_eq!(loaded.language, Some(Language::Spanish));
        assert!(!loaded.sections.is_open(Section::Scans));
        assert!(loaded.sections.is_open(Section::Teeth));
        assert!(loaded.recent_cases.paths().is_empty());

        // Completely empty storage loads defaults cleanly.
        let empty = StoredSettings::load(|_| None);
        assert_eq!(empty.theme, None);
        assert_eq!(empty.language, None);
        assert_eq!(empty.sections, Sections::default());
        assert!(empty.recent_cases.paths().is_empty());

        // Settings with recent cases round-trip cleanly alongside existing keys.
        let mut recent = RecentCases::default();
        recent.record(Path::new("first.dentcraft"));
        old.insert(RECENT_CASES_KEY, recent.to_storage());
        let with_recent = StoredSettings::load(|key| old.get(key).cloned());
        assert_eq!(with_recent.recent_cases, recent);
    }

    #[test]
    fn empty_and_untouched_detects_edits_and_opened_cases() {
        let mut case = Case::new("Untitled case");
        let doc = Document::untitled(&case);
        assert!(is_empty_and_untouched(&case, &doc, &[]));

        // Editing the case name marks it touched.
        case.name = "Patient A".to_owned();
        assert!(!is_empty_and_untouched(&case, &doc, &[]));
        case.name = "Untitled case".to_owned();
        assert!(is_empty_and_untouched(&case, &doc, &[]));

        // Changing the material marks it touched.
        case.material = Material::pmma();
        assert!(!is_empty_and_untouched(&case, &doc, &[]));
        case.material = Material::default();
        assert!(is_empty_and_untouched(&case, &doc, &[]));

        // Picking a tooth makes it non-empty.
        case.set_unit(t(16), RestorationKind::Crown);
        assert!(!is_empty_and_untouched(&case, &doc, &[]));
        case.remove_unit(t(16));
        assert!(is_empty_and_untouched(&case, &doc, &[]));

        // An opened case file (even empty) or a recovered case is not untouched.
        let opened = Document::at(PathBuf::from("empty.dentcraft"), &case);
        assert!(!is_empty_and_untouched(&case, &opened, &[]));
        let recovered = Document::recovered(&case);
        assert!(!is_empty_and_untouched(&case, &recovered, &[]));
    }

    #[test]
    fn mode_defaults_to_guided_for_new_users_and_expert_when_expert_strip_was_open() {
        // New user (no saved settings) starts in Guided.
        let fresh = StoredSettings::load(|_| None);
        assert_eq!(fresh.mode, DesignMode::Guided);
        assert!(!fresh.expert_pinned);

        // Existing saved settings without the Expert strip open start in Guided.
        let mut existing: HashMap<&str, String> = HashMap::new();
        existing.insert(THEME_KEY, "dark".to_owned());
        existing.insert(LANGUAGE_KEY, "en".to_owned());
        let loaded = StoredSettings::load(|k| existing.get(k).cloned());
        assert_eq!(loaded.mode, DesignMode::Guided);
        assert!(!loaded.expert_pinned);

        // Saved settings that had the Expert strip open start in Expert.
        let mut with_pinned: HashMap<&str, String> = HashMap::new();
        with_pinned.insert(EXPERT_PINNED_KEY, "true".to_owned());
        let loaded = StoredSettings::load(|k| with_pinned.get(k).cloned());
        assert_eq!(loaded.mode, DesignMode::Expert);
        assert!(loaded.expert_pinned);

        let mut with_strip: HashMap<&str, String> = HashMap::new();
        with_strip.insert("expert_strip", "open".to_owned());
        let loaded = StoredSettings::load(|k| with_strip.get(k).cloned());
        assert_eq!(loaded.mode, DesignMode::Expert);
        assert!(loaded.expert_pinned);

        // Explicit design_mode setting is respected and round-trips.
        let mut explicit_guided: HashMap<&str, String> = HashMap::new();
        explicit_guided.insert(DESIGN_MODE_KEY, DesignMode::Guided.key().to_owned());
        explicit_guided.insert(EXPERT_PINNED_KEY, "true".to_owned());
        let loaded = StoredSettings::load(|k| explicit_guided.get(k).cloned());
        assert_eq!(loaded.mode, DesignMode::Guided);

        let mut explicit_expert: HashMap<&str, String> = HashMap::new();
        explicit_expert.insert(DESIGN_MODE_KEY, DesignMode::Expert.key().to_owned());
        let loaded = StoredSettings::load(|k| explicit_expert.get(k).cloned());
        assert_eq!(loaded.mode, DesignMode::Expert);
    }
}
