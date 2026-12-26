# UX1: a first run anyone can follow

Phase 3b slice 1 of the plan: someone who has never used dental CAD must see what to do first. Today the app opens on the Case setup dialog (`case_setup_modal`, `setup_material_scans` and the left column in `crates/dentcraft/src/app.rs`), whose only button is "Close"; adding a scan is a small "+".

Do:
1. Case setup reads as three numbered sections in this order: 1 Teeth, 2 Scans, 3 Material. "Scans" has a clearly labelled "Add scans..." button and says that files can be dropped on the window (dropping already works in the app; keep it working while the dialog is open).
2. The four material numbers fold under a closed "More" section; the material picker stays visible.
3. Replace "Close" with one primary button "Start design" plus a secondary "Close". While teeth or a jaw scan are missing, "Start design" is disabled and one plain sentence next to it says what is missing ("Choose a tooth", "Add the scan of the prepared jaw"). When enabled it closes the dialog and goes to the first unfinished step.
4. A short "Recent cases" list (up to 5, newest first, file name and folder) at the top of the dialog when the current case is empty and untouched; click opens the case through the existing open path, including its unsaved-changes question. A file that no longer exists is shown greyed with "not found". Store the list with the app's existing persisted settings; store only paths, never patient data.
5. Strings go through the app's localisation (`crates/dentcraft/src/i18n.rs` and the locale files) in English and Spanish, like existing strings.

Tests: which sentence is shown for each missing item; button enabled only when complete; recent list order, limit of 5, duplicate handling and missing file; old saved settings without the list still load. Do not change `docs/plan.md`. Every existing `--open case-setup`, `--screenshot` and `--case` behaviour stays the same.
