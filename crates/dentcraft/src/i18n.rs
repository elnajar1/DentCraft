//! Interface translations, built on Project Fluent (https://projectfluent.org).
//!
//! English (`locales/en.ftl`) is the source language and the fallback: a message that is
//! missing from another language, or that fails to format there, is shown in English, and a
//! message missing from English shows its id. Translation stays in the presentation layer:
//! case files, internal identifiers, user-entered names and geometry never pass through here.
//!
//! The `.ftl` files are compiled into the binary, so every run sees the same text.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use dentcraft_case::{CaseIssue, Material, RestorationKind, ScanRole};
use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource};
use unic_langid::LanguageIdentifier;

/// A language of the interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Spanish,
    Arabic,
}

impl Language {
    pub const ALL: [Self; 3] = [Self::English, Self::Spanish, Self::Arabic];

    /// Value stored in the app's persistent storage and taken by `--lang`.
    pub fn key(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Spanish => "es",
            Self::Arabic => "ar",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.key() == key)
    }

    /// The language's name in that language, as language menus show it.
    pub fn native_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Spanish => "Español",
            Self::Arabic => "العربية",
        }
    }

    /// Compact code for the language selector.
    pub fn short(self) -> &'static str {
        match self {
            Self::English => "EN",
            Self::Spanish => "ES",
            Self::Arabic => "ع",
        }
    }

    /// Whether this language is laid out right to left.
    pub fn is_rtl(self) -> bool {
        self == Self::Arabic
    }

    fn source(self) -> &'static str {
        match self {
            Self::English => include_str!("../locales/en.ftl"),
            Self::Spanish => include_str!("../locales/es.ftl"),
            Self::Arabic => include_str!("../locales/ar.ftl"),
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Languages offered in the interface menu. Arabic is omitted when no Arabic-capable system
/// font was found at runtime.
pub fn menu_languages(arabic_available: bool) -> Vec<Language> {
    Language::ALL
        .into_iter()
        .filter(|&lang| lang != Language::Arabic || arabic_available)
        .collect()
}

type Bundle = FluentBundle<FluentResource>;

static CURRENT: AtomicU8 = AtomicU8::new(0);
static BUNDLES: [OnceLock<Bundle>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];

#[cfg(test)]
std::thread_local! {
    static TEST_LANGUAGE: std::cell::Cell<Option<Language>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with a thread-local interface language override (safe under parallel tests).
#[cfg(test)]
pub fn with_language<R>(language: Language, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<Language>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_LANGUAGE.with(|slot| slot.set(self.0));
        }
    }
    let prev = TEST_LANGUAGE.with(|slot| slot.replace(Some(language)));
    let _guard = Reset(prev);
    f()
}

/// Sets the language the interface is drawn in from the next frame on.
pub fn set_language(language: Language) {
    CURRENT.store(language as u8, Ordering::Relaxed);
}

pub fn language() -> Language {
    #[cfg(test)]
    if let Some(override_lang) = TEST_LANGUAGE.with(std::cell::Cell::get) {
        return override_lang;
    }
    match CURRENT.load(Ordering::Relaxed) {
        1 => Language::Spanish,
        2 => Language::Arabic,
        _ => Language::English,
    }
}

/// Whether the current interface language reads right to left (Arabic).
pub fn is_rtl() -> bool {
    language().is_rtl()
}

/// The message `id` in the current language, ready for egui to draw.
pub fn message(id: &str) -> String {
    translate(language(), id, None)
}

/// The message `id` in the current language in logical reading order (not bidi-reordered).
/// Use when interpolating into another message or passing to [`crate::widgets::wrapped_label`].
pub fn message_logical(id: &str) -> String {
    translate_logical(language(), id, None)
}

/// The message `id` in the current language, with its variables filled from `args`.
pub fn message_args(id: &str, args: &FluentArgs) -> String {
    translate(language(), id, Some(args))
}

/// Logical (un-reordered) form of [`message_args`].
pub fn message_args_logical(id: &str, args: &FluentArgs) -> String {
    translate_logical(language(), id, Some(args))
}

/// Logical (un-reordered) message `id` in `language`, falling back to English and then to `id`.
pub fn translate_logical(language: Language, id: &str, args: Option<&FluentArgs>) -> String {
    let english = bundle(Language::English);
    if language == Language::English {
        return format(english, id, args, false).unwrap_or_else(|| id.to_owned());
    }
    format(bundle(language), id, args, true)
        .or_else(|| format(english, id, args, false))
        .unwrap_or_else(|| id.to_owned())
}

/// The message `id` in `language`, falling back to English and then to the id itself.
/// English and Spanish output stays byte-identical; Arabic strings are bidi-reordered once here.
pub fn translate(language: Language, id: &str, args: Option<&FluentArgs>) -> String {
    let text = translate_logical(language, id, args);
    if language == Language::Arabic {
        crate::bidi::reorder(&text)
    } else {
        text
    }
}

/// `tr!("id")` or `tr!("id", count = n, tooth = t.to_string())`: the message in the current
/// language. Variable names are Rust identifiers, so `.ftl` files spell them in snake_case.
macro_rules! tr {
    ($id:expr) => {
        $crate::i18n::message($id)
    };
    ($id:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = ::fluent_bundle::FluentArgs::new();
        $(args.set(stringify!($name), $value);)+
        $crate::i18n::message_args($id, &args)
    }};
}
pub(crate) use tr;

/// `tr_logical!("id")` or `tr_logical!("id", count = n)`: the message in the current
/// language in logical reading order (not bidi-reordered), for [`crate::widgets::wrapped_label`]
/// or interpolation into another message.
macro_rules! tr_logical {
    ($id:expr) => {
        $crate::i18n::message_logical($id)
    };
    ($id:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = ::fluent_bundle::FluentArgs::new();
        $(args.set(stringify!($name), $value);)+
        $crate::i18n::message_args_logical($id, &args)
    }};
}
pub(crate) use tr_logical;

fn restoration_id(kind: RestorationKind) -> &'static str {
    match kind {
        RestorationKind::Crown => "restoration-crown",
        RestorationKind::Coping => "restoration-coping",
        RestorationKind::Inlay => "restoration-inlay",
        RestorationKind::Onlay => "restoration-onlay",
        RestorationKind::Veneer => "restoration-veneer",
        RestorationKind::Pontic => "restoration-pontic",
    }
}

/// Shown name of a restoration type. The case keeps its own (English) label.
pub fn restoration(kind: RestorationKind) -> String {
    message(restoration_id(kind))
}

/// Logical (un-reordered) name of a restoration type, for interpolation into another message.
pub fn restoration_logical(kind: RestorationKind) -> String {
    message_logical(restoration_id(kind))
}

fn scan_role_id(role: ScanRole) -> &'static str {
    match role {
        ScanRole::Upper => "role-upper",
        ScanRole::Lower => "role-lower",
        ScanRole::UpperPreOp => "role-upper-pre-op",
        ScanRole::LowerPreOp => "role-lower-pre-op",
        ScanRole::Bite => "role-bite",
        ScanRole::Other => "role-other",
    }
}

/// Shown name of a scan role.
pub fn scan_role(role: ScanRole) -> String {
    message(scan_role_id(role))
}

/// Logical (un-reordered) name of a scan role, for interpolation into another message.
pub fn scan_role_logical(role: ScanRole) -> String {
    message_logical(scan_role_id(role))
}

fn view_preset_id(preset: dentcraft_render::ViewPreset) -> &'static str {
    match preset {
        dentcraft_render::ViewPreset::Occlusal => "view-occlusal",
        dentcraft_render::ViewPreset::Facial => "view-facial",
        dentcraft_render::ViewPreset::Lingual => "view-lingual",
        dentcraft_render::ViewPreset::Left => "view-left",
        dentcraft_render::ViewPreset::Right => "view-right",
        dentcraft_render::ViewPreset::Bottom => "view-bottom",
    }
}

/// Shown name of a camera view preset.
pub fn view_preset(preset: dentcraft_render::ViewPreset) -> String {
    message(view_preset_id(preset))
}

/// Logical (un-reordered) name of a camera view preset, for interpolation into another message.
pub fn view_preset_logical(preset: dentcraft_render::ViewPreset) -> String {
    message_logical(view_preset_id(preset))
}

/// Shown name of a pontic base style.
pub fn pontic_base_kind(kind: dentcraft_case::PonticBaseKind) -> String {
    message(match kind {
        dentcraft_case::PonticBaseKind::Ovate => "pontic-kind-ovate",
        dentcraft_case::PonticBaseKind::ModifiedRidgeLap => "pontic-kind-ridge-lap",
        dentcraft_case::PonticBaseKind::Sanitary => "pontic-kind-sanitary",
    })
}

/// Shown name of a material: a built-in preset's translated name, or the name stored in the
/// case for anything else. The stored name itself never changes.
pub fn material_name(material: &Material) -> String {
    material_id(material).map_or_else(|| material.name.clone(), message)
}

/// Message id of a built-in material preset, matched by its stored name.
fn material_id(material: &Material) -> Option<&'static str> {
    let presets = [
        (Material::zirconia(), "material-zirconia"),
        (Material::zirconia_4y(), "material-zirconia-4y"),
        (Material::zirconia_5y(), "material-zirconia-5y"),
        (
            Material::lithium_disilicate(),
            "material-lithium-disilicate",
        ),
        (Material::printed_resin(), "material-printed-resin"),
        (Material::pmma(), "material-pmma"),
        (Material::wax(), "material-wax"),
    ];
    presets
        .into_iter()
        .find(|(preset, _)| preset.name == material.name)
        .map(|(_, id)| id)
}

/// A case issue as a logical (un-reordered) sentence, for wrapped rendering.
pub fn case_issue_logical(issue: &CaseIssue) -> String {
    match issue {
        CaseIssue::DuplicateTooth(t) => {
            let mut args = FluentArgs::new();
            args.set("tooth", t.to_string());
            message_args_logical("issue-duplicate-tooth", &args)
        }
        CaseIssue::ConnectorNotAdjacent(a, b) => {
            let mut args = FluentArgs::new();
            args.set("a", a.to_string());
            args.set("b", b.to_string());
            message_args_logical("issue-connector-not-adjacent", &args)
        }
        CaseIssue::ConnectorWithoutUnits(a, b) => {
            let mut args = FluentArgs::new();
            args.set("a", a.to_string());
            args.set("b", b.to_string());
            message_args_logical("issue-connector-without-units", &args)
        }
        CaseIssue::FloatingPontic(t) => {
            let mut args = FluentArgs::new();
            args.set("tooth", t.to_string());
            message_args_logical("issue-floating-pontic", &args)
        }
        CaseIssue::MissingJawScan(arch, t) => {
            let mut args = FluentArgs::new();
            args.set("arch", *arch);
            args.set("tooth", t.to_string());
            message_args_logical("issue-missing-jaw-scan", &args)
        }
    }
}

fn bundle(language: Language) -> &'static Bundle {
    BUNDLES[language.index()].get_or_init(|| build(language.key(), language.source()))
}

/// A bundle for `source`. Syntax errors drop only the broken entries; tests keep the shipped
/// files free of them.
fn build(tag: &str, source: &str) -> Bundle {
    let id: LanguageIdentifier = tag.parse().unwrap_or_default();
    let mut bundle = Bundle::new_concurrent(vec![id]);
    // Unicode isolation marks around placeables render as boxes in egui's fonts; right-to-left
    // layout is a separate task.
    bundle.set_use_isolating(false);
    let resource = FluentResource::try_new(source.to_owned()).unwrap_or_else(|(r, _)| r);
    // Duplicate ids keep their first definition; tests reject them.
    let _ = bundle.add_resource(resource);
    bundle
}

/// Formats `id`, or `None` when it is missing; when `strict`, a formatting error is `None` too,
/// so the caller can fall back to English.
fn format(bundle: &Bundle, id: &str, args: Option<&FluentArgs>, strict: bool) -> Option<String> {
    let pattern = bundle.get_message(id)?.value()?;
    let mut errors = Vec::new();
    let text = bundle.format_pattern(pattern, args, &mut errors);
    (!strict || errors.is_empty()).then(|| text.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluent_bundle::FluentValue;

    /// Message ids of an `.ftl` source: entries start at the first column as `id =`.
    fn ids(source: &str) -> Vec<String> {
        assert!(
            FluentResource::try_new(source.to_owned()).is_ok(),
            "syntax error"
        );
        source
            .lines()
            .filter(|l| l.starts_with(|c: char| c.is_ascii_lowercase()))
            .filter_map(|l| l.split_once(" =").map(|(id, _)| id.trim().to_owned()))
            .collect()
    }

    fn args(pairs: &[(&'static str, FluentValue<'static>)]) -> FluentArgs<'static> {
        let mut a = FluentArgs::new();
        for (k, v) in pairs {
            a.set(*k, v.clone());
        }
        a
    }

    #[test]
    fn shipped_files_parse_without_errors_or_duplicates() {
        for language in Language::ALL {
            let all = ids(language.source());
            let mut unique = all.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(all.len(), unique.len(), "{language:?} has duplicate ids");
            let bundle = build(language.key(), language.source());
            for id in &all {
                assert!(bundle.has_message(id), "{language:?}: {id}");
            }
        }
    }

    #[test]
    fn translations_only_use_english_ids() {
        let english = ids(Language::English.source());
        for language in Language::ALL {
            for id in ids(language.source()) {
                assert!(
                    english.contains(&id),
                    "{language:?} has `{id}`, English does not"
                );
            }
        }
    }

    /// Every literal id passed to `tr!(..)` or `message(..)`/`message_args(..)` in the app's
    /// sources must exist in the English file, or the interface would show a bare id.
    #[test]
    fn every_message_id_used_in_code_exists_in_english() {
        let english = ids(Language::English.source());
        let mut used = 0;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Skip this file's own tests and macro docs, which mention ids as examples.
            if path.ends_with("i18n.rs") {
                continue;
            }
            for call in [
                "tr!(\"",
                "tr_logical!(\"",
                "message(\"",
                "message_args(\"",
                "message_logical(\"",
                "message_args_logical(\"",
            ] {
                for part in text.split(call).skip(1) {
                    let id = part.split('"').next().unwrap();
                    if id.is_empty()
                        || !id
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    {
                        continue;
                    }
                    used += 1;
                    assert!(
                        english.iter().any(|e| e == id),
                        "{} uses message id `{id}`, which en.ftl lacks",
                        path.display()
                    );
                }
            }
        }
        assert!(
            used > 20,
            "scanned too few ids ({used}); is the pattern stale?"
        );
    }

    fn sample_args() -> FluentArgs<'static> {
        args(&[
            ("count", 3.into()),
            ("current", 2.into()),
            ("total", 4.into()),
            ("stage", "X".into()),
            ("reason", "empty mesh".into()),
            ("tooth", "16".into()),
            ("a", "14".into()),
            ("b", "15".into()),
            ("quadrant", 1.into()),
            ("tooth_type", "molar".into()),
            ("arch", "upper".into()),
            ("kind", "X".into()),
            ("version", "0.2.1".into()),
            ("date", "2026-12-10".into()),
            ("hash", "70882f9".into()),
            ("licence", "MIT OR Apache-2.0".into()),
            ("library", "DentCraft parametric".into()),
            ("action", "X".into()),
            ("view", "X".into()),
            ("key", 1.into()),
            ("name", "Case 1".into()),
            ("time", "12:30".into()),
            ("ms", "8.4".into()),
            ("path", "case.dentcraft".into()),
            ("title", "X".into()),
            ("source", "14".into()),
            ("group", "X".into()),
            ("what", "X".into()),
            ("min", "0.5".into()),
            ("max", "1.0".into()),
            ("val", "0.50".into()),
            ("wall", "0.50".into()),
            ("occlusal", "0.70".into()),
            ("value", "0.70".into()),
            ("span", "3.0".into()),
            ("param", "X".into()),
            ("direction", "X".into()),
            ("step", "0.1".into()),
            ("amount", "0.10".into()),
            ("area", "9.0".into()),
            ("pontic", "15".into()),
            ("other", "14".into()),
            ("triangles", "12,400".into()),
            ("thickness", "0.80".into()),
            ("size", "410.0 kB".into()),
            ("files", 2.into()),
            ("failed", 1.into()),
            ("warning", "X".into()),
        ])
    }

    #[test]
    fn every_message_formats_in_every_language() {
        let a = sample_args();
        for id in ids(Language::English.source()) {
            for language in Language::ALL {
                let text = translate(language, &id, Some(&a));
                assert!(!text.trim().is_empty() && text != id, "{language:?}: {id}");
            }
        }
    }

    #[test]
    fn missing_messages_fall_back_to_english_then_to_the_id() {
        let english = build("en", "only-english = Only English\nboth = Both\n");
        let spanish = build("es", "both = Ambos\nbroken = { $missing }\n");
        let pick = |id: &str| {
            format(&spanish, id, None, true)
                .or_else(|| format(&english, id, None, false))
                .unwrap_or_else(|| id.to_owned())
        };
        assert_eq!(pick("both"), "Ambos");
        assert_eq!(pick("only-english"), "Only English");
        assert_eq!(pick("nowhere"), "nowhere");
        // A message that fails to format in Spanish is not shown half-filled.
        assert_eq!(format(&spanish, "broken", None, true), None);

        assert_eq!(
            translate(Language::Spanish, "no-such-id", None),
            "no-such-id"
        );
    }

    #[test]
    fn plurals_follow_each_language() {
        let units = |language, n: u32| {
            translate(language, "teeth-units", Some(&args(&[("count", n.into())])))
        };
        assert_eq!(units(Language::English, 1), "1 unit");
        assert_eq!(units(Language::English, 2), "2 units");
        assert_eq!(units(Language::Spanish, 1), "1 unidad");
        assert_eq!(units(Language::Spanish, 2), "2 unidades");
        assert_eq!(units(Language::Spanish, 0), "0 unidades");
    }

    #[test]
    fn tooth_descriptions_follow_each_language_word_order() {
        let describe = |language, quadrant: u8, kind: &'static str| {
            let a = args(&[("quadrant", quadrant.into()), ("tooth_type", kind.into())]);
            translate(language, "tooth-description", Some(&a))
        };
        assert_eq!(describe(Language::English, 1, "molar"), "Upper right molar");
        assert_eq!(
            describe(Language::English, 3, "canine"),
            "Lower left canine"
        );
        assert_eq!(
            describe(Language::Spanish, 1, "molar"),
            "Molar superior derecho"
        );
        assert_eq!(
            describe(Language::Spanish, 4, "premolar"),
            "Premolar inferior derecho"
        );
    }

    #[test]
    fn placeables_carry_no_isolation_marks() {
        let text = translate(
            Language::Spanish,
            "tooth-menu-title",
            Some(&args(&[("tooth", "16".into())])),
        );
        assert_eq!(text, "Diente 16");
        assert!(!text.contains(['\u{2068}', '\u{2069}']));
    }

    #[test]
    fn every_material_preset_has_a_translated_name() {
        for preset in Material::presets() {
            let id = material_id(&preset).unwrap_or_else(|| panic!("{} has no id", preset.name));
            for language in Language::ALL {
                let text = translate(language, id, None);
                assert!(!text.trim().is_empty() && text != id, "{language:?}: {id}");
            }
        }
        let name = |language, id| translate(language, id, None);
        assert_eq!(
            name(Language::English, "material-zirconia-4y"),
            "Zirconia 4Y (monolithic)"
        );
        assert_eq!(
            name(Language::Spanish, "material-zirconia"),
            "Zirconio 3Y monolítico"
        );
        assert_eq!(
            name(Language::Spanish, "material-zirconia-5y"),
            "Zirconio 5Y monolítico"
        );
        // A custom material keeps its stored name.
        let custom = Material {
            name: "Lab zirconia".into(),
            ..Material::zirconia()
        };
        assert_eq!(material_id(&custom), None);
    }

    #[test]
    fn language_keys_round_trip() {
        for language in Language::ALL {
            assert_eq!(Language::from_key(language.key()), Some(language));
        }
        assert_eq!(Language::from_key("xx"), None);
        assert_eq!(Language::default(), Language::English);
    }

    #[test]
    fn guided_mode_and_term_messages_exist_in_spanish() {
        let spanish = ids(Language::Spanish.source());
        for required in [
            "mode-guided",
            "mode-expert",
            "mode-switch-tip",
            "guided-stage-scans",
            "guided-stage-margin",
            "guided-stage-auto",
            "guided-stage-check",
            "auto-design-start-guided",
            "workflow-more",
            "contact-proximal",
            "contact-occlusal",
            "term-margin-line-tip",
            "term-insertion-axis-tip",
            "term-undercut-tip",
            "term-draft-tip",
            "term-cement-gap-tip",
            "term-seal-tip",
            "term-antagonist-tip",
            "term-proximal-contact-tip",
            "term-occlusal-clearance-tip",
        ] {
            assert!(
                spanish.iter().any(|id| id == required),
                "es.ftl is missing `{required}`"
            );
        }
    }

    /// Parses an `.ftl` file into a map of `message_id -> sorted set of $variable names`.
    fn message_variables(source: &str) -> std::collections::BTreeMap<String, Vec<String>> {
        let mut map = std::collections::BTreeMap::new();
        let mut current_id: Option<String> = None;
        let mut current_body = String::new();

        let flush = |map: &mut std::collections::BTreeMap<String, Vec<String>>,
                     id: Option<String>,
                     body: &mut String| {
            if let Some(id) = id {
                let mut vars = Vec::new();
                for part in body.split('$').skip(1) {
                    let name: String = part
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() && !vars.contains(&name) {
                        vars.push(name);
                    }
                }
                vars.sort();
                map.insert(id, vars);
            }
            body.clear();
        };

        for line in source.lines() {
            if line.starts_with(|c: char| c.is_ascii_lowercase())
                && let Some((id, rest)) = line.split_once(" =")
            {
                flush(&mut map, current_id.take(), &mut current_body);
                current_id = Some(id.trim().to_owned());
                current_body.push_str(rest);
                current_body.push('\n');
            } else if current_id.is_some()
                && (line.starts_with(' ') || line.starts_with('\t') || line.is_empty())
            {
                current_body.push_str(line);
                current_body.push('\n');
            } else if line.starts_with('#') {
                flush(&mut map, current_id.take(), &mut current_body);
            }
        }
        flush(&mut map, current_id.take(), &mut current_body);
        map
    }

    #[test]
    fn every_arabic_key_exists_in_english_with_the_same_variables() {
        let en = message_variables(Language::English.source());
        let ar = message_variables(Language::Arabic.source());
        let es = message_variables(Language::Spanish.source());
        assert!(!ar.is_empty(), "ar.ftl must not be empty");
        assert_eq!(
            ar, en,
            "ar.ftl and en.ftl must have the exact same keys and variables"
        );
        assert_eq!(
            es, en,
            "es.ftl and en.ftl must have the exact same keys and variables"
        );
    }

    #[test]
    fn english_and_spanish_output_is_unchanged_by_bidi() {
        let a = sample_args();
        for lang in [Language::English, Language::Spanish] {
            for id in ids(Language::English.source()) {
                let logical = translate_logical(lang, &id, Some(&a));
                let rendered = translate(lang, &id, Some(&a));
                assert_eq!(rendered, logical, "{lang:?}: {id} changed by bidi");
            }
        }
    }

    #[test]
    fn arabic_menu_visibility_depends_on_font_availability() {
        assert_eq!(
            menu_languages(false),
            vec![Language::English, Language::Spanish]
        );
        assert_eq!(
            menu_languages(true),
            vec![Language::English, Language::Spanish, Language::Arabic]
        );
        assert_eq!(Language::Arabic.key(), "ar");
        assert_eq!(Language::Arabic.native_name(), "العربية");
        assert_eq!(Language::Arabic.short(), "ع");
    }

    #[test]
    fn arabic_uses_exact_glossary_terms() {
        let check = |id: &str, expected_logical: &str| {
            let actual = translate_logical(Language::Arabic, id, None);
            assert_eq!(actual, expected_logical, "ar.ftl `{id}`");
        };
        check("restoration-crown", "تاج");
        check("chart-bridge", "جسر");
        check("restoration-pontic", "سن تعويضي");
        check("restoration-coping", "قلنسوة");
        check("restoration-veneer", "قشرة");
        check("step-title-margin", "خط الإنهاء");
        check("step-title-axis", "محور الإدخال");
        check("step-title-inner", "السطح الداخلي");
        check("material-cement-gap", "فراغ الأسمنت");
        check("step-title-anatomy", "شكل السن");
        check("role-upper", "الفك العلوي");
        check("role-lower", "الفك السفلي");
        check("section-scans", "المسح");
        check("section-material", "المادة");
        check("mode-guided", "موجّه");
        check("mode-expert", "خبير");
        check("workflow-next", "التالي");
        check("workflow-back", "السابق");
        check("workflow-skip", "تخطّي");
        check("guided-stage-scans", "المسح");
        check("guided-stage-margin", "خط الإنهاء");
        check("guided-stage-auto", "التصميم التلقائي");
        check("guided-stage-check", "المراجعة والتصدير");

        // Multi-word Arabic terms are bidi-reordered when leaving translate().
        assert_eq!(
            translate(Language::Arabic, "step-title-margin", None),
            "الإنهاء خط"
        );
        assert_eq!(
            translate(Language::Arabic, "guided-stage-auto", None),
            "التلقائي التصميم"
        );
        check("file-save", "حفظ");
        assert_eq!(
            translate(Language::Arabic, "no-such-id", None),
            "no-such-id"
        );
    }

    /// Whole-word / whole-phrase case-insensitive ASCII match for English glossary terms.
    fn contains_english_term(text: &str, term: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        let bytes = lower.as_bytes();
        let mut start = 0;
        while let Some(pos) = lower[start..].find(term) {
            let abs = start + pos;
            let end = abs + term.len();
            let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return true;
            }
            start = abs + 1;
        }
        false
    }

    #[test]
    fn arabic_messages_use_the_exact_glossary_terms() {
        const GLOSSARY: &[(&str, &str)] = &[
            ("crown", "تاج"),
            ("bridge", "جسر"),
            ("pontic", "سن تعويضي"),
            ("abutment", "دعامة"),
            ("connector", "وصلة"),
            ("coping", "قلنسوة"),
            ("veneer", "قشرة"),
            ("inlay", "حشوة داخلية"),
            ("onlay", "حشوة مغطية"),
            ("preparation", "السن المحضّر"),
            ("margin line", "خط الإنهاء"),
            ("insertion axis", "محور الإدخال"),
            ("undercut", "غؤور"),
            ("draft", "زاوية الميل"),
            ("inner surface", "السطح الداخلي"),
            ("cement gap", "فراغ الأسمنت"),
            ("seal", "منطقة الإحكام"),
            ("anatomy", "شكل السن"),
            ("cusp", "حدبة"),
            ("occlusion", "الإطباق"),
            ("occlusal surface", "السطح الإطباقي"),
            ("occlusal clearance", "المسافة الإطباقية"),
            ("antagonist", "السن المقابل"),
            ("proximal contact", "نقطة التماس مع السن المجاور"),
            ("minimum thickness", "أقل سُمك"),
            ("mesial", "أنسي"),
            ("distal", "وحشي"),
            ("facial", "شفوي"),
            ("lingual", "لساني"),
            ("scan", "المسح"),
            ("tooth library", "مكتبة الأسنان"),
            ("export", "تصدير"),
            ("opacity", "العتامة"),
        ];

        // The article "ال" comes and goes with Arabic grammar ("المسح", "مسح الفك"): compare
        // the terms without it, word by word.
        let bare = |text: &str| {
            text.split_whitespace()
                .map(|w| w.strip_prefix("ال").unwrap_or(w))
                .collect::<Vec<_>>()
                .join(" ")
        };

        let a = sample_args();
        for id in ids(Language::English.source()) {
            let en = translate_logical(Language::English, &id, Some(&a));
            let ar = translate_logical(Language::Arabic, &id, Some(&a));
            for &(en_term, ar_term) in GLOSSARY {
                if !contains_english_term(&en, en_term) {
                    continue;
                }
                assert!(
                    bare(&ar).contains(&bare(ar_term)),
                    "`{id}`: English `{en}` contains `{en_term}`, so Arabic `{ar}` must contain `{ar_term}`"
                );
            }
        }
    }
}
