//! Choosing the tooth library from inside the app: the remembered choice, the Anatomy card's
//! drop-down (the parametric crowns, the chosen folder and its sibling libraries) and its
//! previous/next arrows.
//!
//! Only the folder format DentCraft already reads is recognised: a folder with a `library.json`
//! manifest (see `dentcraft_anatomy::ToothLibrary`). Listing never loads a mesh and looks only at
//! the chosen folder's parent, one level deep.

use std::path::{Path, PathBuf};

use dentcraft_anatomy::MANIFEST;

use crate::i18n::tr;

/// Storage key of the library crowns come from; empty for the parametric crowns.
pub const ACTIVE_KEY: &str = "tooth_library";
/// Storage key of the folder last chosen, whose siblings fill the drop-down.
pub const FOLDER_KEY: &str = "tooth_library_folder";

/// The tooth library choice remembered in the app's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryChoice {
    /// The library crowns come from; `None` for the parametric crowns.
    pub active: Option<PathBuf>,
    /// The folder last chosen. Its siblings stay in the drop-down while the parametric crowns
    /// are active.
    pub folder: Option<PathBuf>,
}

impl LibraryChoice {
    /// Makes `active` the library crowns come from; `None` goes back to the parametric crowns
    /// and keeps the chosen folder for the drop-down.
    pub fn select(&mut self, active: Option<PathBuf>) {
        if active.is_some() {
            self.folder.clone_from(&active);
        }
        self.active = active;
    }

    /// Reads the choice back from the settings, through `get` (a storage lookup by key).
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Self {
        let path = |key| get(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let active = path(ACTIVE_KEY);
        let folder = path(FOLDER_KEY).or_else(|| active.clone());
        Self { active, folder }
    }

    /// Writes the choice to the settings, through `set` (a storage write by key).
    pub fn write(&self, mut set: impl FnMut(&str, String)) {
        let text = |p: &Option<PathBuf>| {
            p.as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        set(ACTIVE_KEY, text(&self.active));
        set(FOLDER_KEY, text(&self.folder));
    }
}

/// The library folder of this run: `--tooth-library` or `DENTCRAFT_TOOTH_LIBRARY` when given,
/// else the remembered choice.
pub fn startup_folder(
    command_line: Option<PathBuf>,
    remembered: &LibraryChoice,
) -> Option<PathBuf> {
    command_line.or_else(|| remembered.active.clone())
}

/// Whether `dir` looks like a tooth library: a folder holding the `library.json` manifest that
/// `ToothLibrary::load` reads. Nothing is loaded.
pub fn looks_like_library(dir: &Path) -> bool {
    dir.join(MANIFEST).is_file()
}

/// The drop-down's entries: `None` (the parametric crowns) first, then `folder`, `active` and
/// the sibling folders of `folder` that look like tooth libraries, sorted by name.
pub fn entries(folder: Option<&Path>, active: Option<&Path>) -> Vec<Option<PathBuf>> {
    let mut found = Vec::new();
    let parent = folder
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty());
    if let Some(Ok(dir)) = parent.map(std::fs::read_dir) {
        for entry in dir.flatten() {
            let path = entry.path();
            if path.is_dir() && looks_like_library(&path) {
                found.push(path);
            }
        }
    }
    // The chosen folders are listed even when they do not load: choosing one shows its error.
    for chosen in [folder, active].into_iter().flatten() {
        if !found.iter().any(|f| f == chosen) {
            found.push(chosen.to_path_buf());
        }
    }
    found.sort_by_cached_key(|p| (name(p).to_lowercase(), p.clone()));
    std::iter::once(None)
        .chain(found.into_iter().map(Some))
        .collect()
}

/// The entry before (`forward == false`) or after `index`; the arrows stop at the ends.
pub fn neighbour(len: usize, index: usize, forward: bool) -> Option<usize> {
    if forward {
        (index + 1 < len).then_some(index + 1)
    } else {
        index.checked_sub(1).filter(|&i| i < len)
    }
}

/// What the drop-down shows for an entry: the folder's name, or the parametric crowns.
pub fn label(entry: Option<&Path>) -> String {
    entry.map_or_else(|| tr!("library-parametric"), name)
}

fn name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A temporary folder of its own for one test, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("dentcraft-library-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn library(&self, name: &str) -> PathBuf {
            let dir = self.0.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(MANIFEST), r#"{ "teeth": [] }"#).unwrap();
            dir
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn library_choice_round_trips_through_the_settings() {
        let mut stored = HashMap::new();
        let mut choice = LibraryChoice::default();
        choice.select(Some(PathBuf::from("C:/Libraries/Mine")));
        choice.write(|k, v| {
            stored.insert(k.to_owned(), v);
        });
        let back = LibraryChoice::read(|k| stored.get(k).cloned());
        assert_eq!(back, choice);
        assert_eq!(back.active, Some(PathBuf::from("C:/Libraries/Mine")));

        // Going back to the parametric crowns is remembered too, and keeps the folder listed.
        choice.select(None);
        choice.write(|k, v| {
            stored.insert(k.to_owned(), v);
        });
        let back = LibraryChoice::read(|k| stored.get(k).cloned());
        assert_eq!(back.active, None);
        assert_eq!(back.folder, Some(PathBuf::from("C:/Libraries/Mine")));

        // Nothing saved yet: the parametric crowns.
        assert_eq!(LibraryChoice::read(|_| None), LibraryChoice::default());
    }

    #[test]
    fn library_from_the_command_line_wins_over_the_remembered_one() {
        let remembered = LibraryChoice {
            active: Some(PathBuf::from("remembered")),
            folder: Some(PathBuf::from("remembered")),
        };
        assert_eq!(
            startup_folder(Some(PathBuf::from("cli")), &remembered),
            Some(PathBuf::from("cli"))
        );
        assert_eq!(
            startup_folder(None, &remembered),
            Some(PathBuf::from("remembered"))
        );
        assert_eq!(startup_folder(None, &LibraryChoice::default()), None);
    }

    #[test]
    fn library_list_keeps_only_sibling_libraries_sorted_after_parametric() {
        let scratch = Scratch::new("list");
        let beta = scratch.library("beta");
        let alpha = scratch.library("Alpha");
        let gamma = scratch.library("gamma");
        // Not libraries: a folder without a manifest, a manifest one level too deep, a file.
        std::fs::create_dir_all(scratch.0.join("plain")).unwrap();
        std::fs::create_dir_all(scratch.0.join("outer/inner")).unwrap();
        std::fs::write(scratch.0.join("outer/inner").join(MANIFEST), "{}").unwrap();
        std::fs::write(scratch.0.join("notes.txt"), "x").unwrap();

        let list = entries(Some(&beta), Some(&beta));
        assert_eq!(list, vec![None, Some(alpha), Some(beta), Some(gamma)]);
        assert_eq!(label(None), tr!("library-parametric"));
        assert_eq!(label(list[1].as_deref()), "Alpha");
    }

    #[test]
    fn library_list_still_shows_a_chosen_folder_that_is_no_library() {
        let scratch = Scratch::new("chosen");
        let lib = scratch.library("lib");
        let plain = scratch.0.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(
            entries(Some(&plain), Some(&plain)),
            vec![None, Some(lib), Some(plain.clone())]
        );
        // A folder without a parent to look in, or nothing chosen at all.
        assert_eq!(
            entries(Some(Path::new("lib")), None),
            vec![None, Some(PathBuf::from("lib"))]
        );
        assert_eq!(entries(None, None), vec![None]);
    }

    #[test]
    fn library_arrows_stop_at_the_ends() {
        assert_eq!(neighbour(3, 0, false), None);
        assert_eq!(neighbour(3, 0, true), Some(1));
        assert_eq!(neighbour(3, 1, false), Some(0));
        assert_eq!(neighbour(3, 2, true), None);
        assert_eq!(neighbour(1, 0, true), None);
        assert_eq!(neighbour(0, 0, false), None);
    }
}
