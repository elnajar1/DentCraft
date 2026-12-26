//! The start screen shown when the app has no case: New case, Open case, Import scans and the
//! cases opened last.
//!
//! The recent list is kept in the app's settings file (eframe's storage, beside the theme and
//! language) under [`RECENT_KEY`]. Each entry holds only the case file's path, the case name the
//! user chose, its tooth numbers and the date it was last opened or saved: never scan contents,
//! notes or any other part of the case.

use std::path::{Path, PathBuf};

use dentcraft_case::{Case, Fdi};
use eframe::egui::{
    self, Align, CornerRadius, Layout, Rect, RichText, Sense, TextStyle, TextureHandle, Ui,
    UiBuilder, WidgetText, vec2,
};

use crate::document;
use crate::i18n::tr;
use crate::theme::{Palette, SIZE_SMALL};
use crate::widgets::{Icon, icon_button, small_button};

/// Settings key of the recent list.
pub const RECENT_KEY: &str = "recent_cases";
/// Cases the list keeps.
pub const MAX_RECENT: usize = 8;

/// A case on the recent list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentCase {
    /// The case file, as an absolute path.
    pub path: PathBuf,
    /// The case name the user chose.
    pub name: String,
    /// Restored teeth, in chart order.
    pub teeth: Vec<Fdi>,
    /// Local date of the last open or save, `YYYY-MM-DD`.
    pub date: String,
}

impl RecentCase {
    /// The entry for `case`, just opened from or saved to `path` on `date`.
    pub fn of(case: &Case, path: &Path, date: String) -> Self {
        let mut teeth: Vec<Fdi> = case.units.iter().map(|u| u.tooth).collect();
        teeth.sort();
        teeth.dedup();
        Self {
            path: std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
            name: document::display_name(case).to_owned(),
            teeth,
            date,
        }
    }
}

/// The cases opened or saved last, most recent first, one per file, at most [`MAX_RECENT`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentCases(Vec<RecentCase>);

impl RecentCases {
    pub fn entries(&self) -> &[RecentCase] {
        &self.0
    }

    /// Puts `entry` first, replacing an older entry for the same file, and drops the oldest
    /// beyond [`MAX_RECENT`].
    pub fn touch(&mut self, entry: RecentCase) {
        self.0.retain(|e| e.path != entry.path);
        self.0.insert(0, entry);
        self.0.truncate(MAX_RECENT);
    }

    pub fn remove(&mut self, path: &Path) {
        self.0.retain(|e| e.path != path);
    }

    /// The list as stored in the settings file: one line per case, fields separated by tabs
    /// (path, name, teeth, date), with `\`, tabs and line breaks escaped.
    pub fn to_key(&self) -> String {
        self.0
            .iter()
            .map(|e| {
                let teeth: Vec<String> = e.teeth.iter().map(|t| t.code().to_string()).collect();
                [
                    escape(&e.path.to_string_lossy()),
                    escape(&e.name),
                    teeth.join(" "),
                    escape(&e.date),
                ]
                .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Reads [`RecentCases::to_key`]; malformed lines and repeated files are skipped.
    pub fn from_key(text: &str) -> Self {
        let mut list = Self::default();
        for line in text.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            let [path, name, teeth, date] = fields[..] else {
                continue;
            };
            if path.is_empty() {
                continue;
            }
            let path = PathBuf::from(unescape(path));
            if list.0.iter().any(|e| e.path == path) {
                continue;
            }
            list.0.push(RecentCase {
                path,
                name: unescape(name),
                teeth: teeth
                    .split_whitespace()
                    .filter_map(|t| t.parse().ok().and_then(|c| Fdi::new(c).ok()))
                    .collect(),
                date: unescape(date),
            });
        }
        list.0.truncate(MAX_RECENT);
        list
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// What the user chose on the start screen.
#[derive(Debug, PartialEq, Eq)]
pub enum StartAction {
    New,
    Open,
    Import,
    OpenRecent(PathBuf),
    Remove(PathBuf),
}

const WIDTH: f32 = 440.0;
const ROW_HEIGHT: f32 = 44.0;
const ROW_GAP: f32 = 6.0;

/// Draws the start screen centred in `rect`. Entries whose file is gone are greyed out and
/// cannot be opened; every entry can be removed from the list.
pub fn show(
    ui: &mut Ui,
    rect: Rect,
    logo: &TextureHandle,
    recent: &RecentCases,
    p: &Palette,
) -> Option<StartAction> {
    let entries = recent.entries();
    let list_height = if entries.is_empty() {
        0.0
    } else {
        36.0 + entries.len() as f32 * (ROW_HEIGHT + ROW_GAP)
    };
    let height = (190.0 + list_height).min(rect.height());
    let area = Rect::from_center_size(rect.center(), vec2(WIDTH.min(rect.width()), height));
    let mut action = None;
    ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
        ui.vertical_centered(|ui| {
            ui.add(
                egui::Image::new(egui::load::SizedTexture::new(logo.id(), [72.0, 72.0]))
                    .corner_radius(CornerRadius::same(16)),
            );
            ui.add_space(12.0);
            ui.label(RichText::new(tr!("start-title")).heading().color(p.text));
            ui.label(RichText::new(tr!("start-hint")).color(p.text_dim));
            ui.add_space(12.0);
        });
        let labels = [tr!("file-new"), tr!("file-open"), tr!("file-import")];
        let spacing = ui.spacing().item_spacing.x;
        let total = labels.iter().map(|l| button_width(ui, l)).sum::<f32>()
            + spacing * (labels.len() - 1) as f32;
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - total) * 0.5).max(0.0));
            if small_button(ui, &labels[0], true, true).clicked() {
                action = Some(StartAction::New);
            }
            if small_button(ui, &labels[1], true, false).clicked() {
                action = Some(StartAction::Open);
            }
            if small_button(ui, &labels[2], true, false).clicked() {
                action = Some(StartAction::Import);
            }
        });
        if entries.is_empty() {
            return;
        }
        ui.add_space(18.0);
        ui.label(
            RichText::new(tr!("start-recent"))
                .size(SIZE_SMALL)
                .strong()
                .color(p.text_dim),
        );
        ui.add_space(4.0);
        for entry in entries {
            if let Some(a) = recent_row(ui, entry, entry.path.is_file(), p) {
                action = Some(a);
            }
            ui.add_space(ROW_GAP);
        }
    });
    action
}

/// One entry of the recent list: a click opens it (when its file is there), the cross removes it.
fn recent_row(ui: &mut Ui, entry: &RecentCase, exists: bool, p: &Palette) -> Option<StartAction> {
    let sense = if exists {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
    let fill = if exists && response.hovered() {
        p.hover
    } else {
        p.panel_header
    };
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    let (ink, dim) = if exists {
        (p.text, p.text_dim)
    } else {
        let grey = p.text_dim.gamma_multiply(0.7);
        (grey, grey)
    };
    let details = if !exists {
        tr!("start-recent-missing")
    } else {
        let teeth = if entry.teeth.is_empty() {
            tr!("start-recent-no-teeth")
        } else {
            entry
                .teeth
                .iter()
                .map(|t| t.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!("{teeth} · {}", entry.date)
    };
    let mut remove = false;
    let inner = rect.shrink2(vec2(10.0, 0.0));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.allocate_ui(vec2(ui.available_width() - 30.0, ROW_HEIGHT), |ui| {
                ui.vertical(|ui| {
                    ui.add_space(5.0);
                    ui.add(
                        egui::Label::new(RichText::new(&entry.name).strong().color(ink)).truncate(),
                    );
                    ui.add(
                        egui::Label::new(RichText::new(details).size(SIZE_SMALL).color(dim))
                            .truncate(),
                    );
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                remove = icon_button(ui, Icon::Close, 22.0)
                    .on_hover_text(tr!("start-recent-remove"))
                    .clicked();
            });
        },
    );
    let path = entry.path.display().to_string();
    let response = response.on_hover_text(path);
    if remove {
        Some(StartAction::Remove(entry.path.clone()))
    } else if exists && response.clicked() {
        Some(StartAction::OpenRecent(entry.path.clone()))
    } else {
        None
    }
}

/// Width of a [`small_button`] labelled `text`.
fn button_width(ui: &Ui, text: &str) -> f32 {
    let galley = WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    (galley.size().x + 20.0).max(56.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dentcraft_case::RestorationKind;
    use std::collections::HashMap;

    fn entry(path: &str, name: &str) -> RecentCase {
        RecentCase {
            path: PathBuf::from(path),
            name: name.to_owned(),
            teeth: vec![Fdi::new(14).unwrap(), Fdi::new(15).unwrap()],
            date: "2026-12-26".to_owned(),
        }
    }

    fn paths(list: &RecentCases) -> Vec<&str> {
        list.entries()
            .iter()
            .map(|e| e.path.to_str().unwrap())
            .collect()
    }

    /// A fresh directory under the system temp folder, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("dentcraft-recent-{name}-{}", std::process::id()));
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
    fn recent_list_keeps_the_last_opened_first() {
        let mut list = RecentCases::default();
        list.touch(entry("/cases/a.dentcraft", "A"));
        list.touch(entry("/cases/b.dentcraft", "B"));
        list.touch(entry("/cases/c.dentcraft", "C"));
        assert_eq!(
            paths(&list),
            [
                "/cases/c.dentcraft",
                "/cases/b.dentcraft",
                "/cases/a.dentcraft"
            ]
        );
    }

    #[test]
    fn recent_list_deduplicates_by_path_and_moves_the_reopened_case_first() {
        let mut list = RecentCases::default();
        list.touch(entry("/cases/a.dentcraft", "A"));
        list.touch(entry("/cases/b.dentcraft", "B"));
        let mut renamed = entry("/cases/a.dentcraft", "A renamed");
        renamed.date = "2026-12-27".to_owned();
        list.touch(renamed.clone());
        assert_eq!(paths(&list), ["/cases/a.dentcraft", "/cases/b.dentcraft"]);
        assert_eq!(list.entries()[0], renamed);
        // Same name, other file: both stay.
        list.touch(entry("/other/a.dentcraft", "A renamed"));
        assert_eq!(list.entries().len(), 3);
    }

    #[test]
    fn recent_list_caps_at_eight_dropping_the_oldest() {
        let mut list = RecentCases::default();
        for i in 0..12 {
            list.touch(entry(&format!("/cases/{i}.dentcraft"), "case"));
        }
        assert_eq!(list.entries().len(), MAX_RECENT);
        assert_eq!(list.entries()[0].path, PathBuf::from("/cases/11.dentcraft"));
        assert_eq!(list.entries()[7].path, PathBuf::from("/cases/4.dentcraft"));
    }

    #[test]
    fn recent_list_removes_an_entry() {
        let mut list = RecentCases::default();
        list.touch(entry("/cases/a.dentcraft", "A"));
        list.touch(entry("/cases/b.dentcraft", "B"));
        list.remove(Path::new("/cases/a.dentcraft"));
        assert_eq!(paths(&list), ["/cases/b.dentcraft"]);
    }

    /// Writes and reads `kv` the way eframe's `FileStorage` writes and reads the settings file
    /// (`app.ron`, a RON map of strings), which eframe does not export.
    fn settings_round_trip(dir: &Path, kv: &HashMap<String, String>) -> HashMap<String, String> {
        let file = dir.join("app.ron");
        let mut writer = std::io::BufWriter::new(std::fs::File::create(&file).unwrap());
        ron::Options::default()
            .to_io_writer_pretty(&mut writer, kv, Default::default())
            .unwrap();
        drop(writer);
        ron::de::from_reader(std::io::BufReader::new(std::fs::File::open(&file).unwrap())).unwrap()
    }

    #[test]
    fn recent_list_survives_a_round_trip_through_the_settings_file() {
        let tmp = TempDir::new("settings");
        let mut list = RecentCases::default();
        list.touch(RecentCase {
            path: PathBuf::from(r"C:\Cases\Bridge\24-26.dentcraft"),
            name: "Bridge \"24–26\"\twith\\odd\nname".to_owned(),
            teeth: vec![],
            date: "2026-12-25".to_owned(),
        });
        list.touch(entry(
            "/home/lab/cases/ñandú crown.dentcraft",
            "Crown 14–15",
        ));
        let mut kv = HashMap::new();
        kv.insert("theme".to_owned(), "dark".to_owned());
        kv.insert(RECENT_KEY.to_owned(), list.to_key());

        let read = settings_round_trip(&tmp.0, &kv);
        assert_eq!(read.get("theme").map(String::as_str), Some("dark"));
        let back = RecentCases::from_key(read.get(RECENT_KEY).unwrap());
        assert_eq!(back, list);
    }

    #[test]
    fn recent_list_reads_malformed_settings_without_failing() {
        let list = RecentCases::from_key("garbage\n\t\t\t\n/a.dentcraft\tA\t14 99 x\t2026-12-26");
        assert_eq!(paths(&list), ["/a.dentcraft"]);
        assert_eq!(list.entries()[0].teeth, vec![Fdi::new(14).unwrap()]);
        assert_eq!(RecentCases::from_key(""), RecentCases::default());
    }

    #[test]
    fn recent_entry_keeps_only_the_case_name_teeth_date_and_path() {
        let mut case = Case::new("Crown 36");
        case.notes = "Patient: Jane Doe, born 1970".to_owned();
        case.set_unit(Fdi::new(36).unwrap(), RestorationKind::Crown);
        case.set_unit(Fdi::new(35).unwrap(), RestorationKind::Crown);
        let entry = RecentCase::of(
            &case,
            Path::new("/lab/crown.dentcraft"),
            "2026-12-26".into(),
        );
        assert_eq!(entry.name, "Crown 36");
        assert_eq!(
            entry.teeth,
            vec![Fdi::new(35).unwrap(), Fdi::new(36).unwrap()]
        );
        let mut list = RecentCases::default();
        list.touch(entry);
        let stored = list.to_key();
        assert!(!stored.contains("Jane"), "{stored}");
        assert_eq!(stored.split('\t').count(), 4, "{stored}");
    }
}
