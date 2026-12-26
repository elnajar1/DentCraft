# UX2: Guided mode, one clear action at a time

Phase 3b slice 2 of the plan. Do this after UX1 (task 40) is merged; if `Start design` does not exist in the Case setup dialog yet, change nothing and say NOTHING-TO-DO.

Add a Guided / Expert switch to the toolbar (`toolbar.rs`), remembered with the app's settings. A new user starts in Guided; saved settings that had the Expert strip open start in Expert. Both use the same steps and case file; Guided only hides.

In Guided mode the workflow panel (`workflow_panel.rs`):
1. shows four stages over the existing steps: Scans, Margin, Automatic design, Check and export. After the margin the primary button is "Design automatically" (the existing "Design with defaults" run in `auto_design.rs`), then it lands on the check stage;
2. has exactly one primary (filled) button at a time; all others are secondary;
3. folds numeric parameters under a closed "More" section;
4. gives every technical word a tooltip with one plain sentence (margin line, insertion axis, undercut, draft, cement gap, seal, antagonist, proximal contact, occlusal clearance).

In both modes a step that has no tools yet is left out of the panel, its step count and Next/Back (today "Minimum thickness" is an empty step that says its tools arrive in 0.2, step 9 of 10). Saved cases that were on such a step open on the next step that works. Add a test.

In both modes no label is cut off at 1200x760 (today "Proximal contact" and "Occlusal clearance" in the Contacts step are). Strings go through the localisation in English and Spanish. Tests: stage mapping for every step, one primary button per stage, the default for new and existing settings.
