# Reference workflow: exocad, Atomica, DentCraft

Step-by-step comparison for a single crown and a 3-unit bridge, written in our own words.
Structure and behaviour only: no icons, screenshots, text or files from either product are in
this repository (see `AGENTS.md`, Clean room).

## Sources and their limits

| Program | How it was studied | Status |
|---|---|---|
| exocad DentalCAD | Public wiki pages read as text on 2026-11-12: job definition, margin, insertion axis, crown bottom, tooth placement, free-forming and adapt, anatomic reduction, connectors, merge and save. | Complete for the wizard steps. Numeric defaults are mostly not published there. |
| Atomica CAD | Was to be driven by hand on its two sample cases. | **Not observed.** The session that wrote this file had no desktop-control tool, and no public manual was found. Only the finished crown shipped in the 1-unit sample folder was measured (below). Every Atomica cell says "not observed" rather than guessing. |
| DentCraft | `crates/dentcraft-workflow/src/lib.rs`, `crates/dentcraft/src/workflow_panel.rs` and the step files beside it, at commit `00d39c3`. | Current. |

Measured reference result (local file, `scratch/reference/atomica-sample-1unit-crown.stl`,
measured with `dentcraft-cli info`): a lower posterior crown, 10.4 × 11.0 × 6.6 mm, surface
364.8 mm², volume 184.6 mm³, one closed component, no boundary loops, no non-manifold edges,
41 420 triangles. Volume over half the surface gives a mean shell thickness near 1.0 mm (a rough
figure: the CLI has no thickness command yet).

## Wizard order

| # | exocad | DentCraft today |
|---|---|---|
| 0 | Job definition in a separate case database: per tooth restoration type, production method, material, extra scans | Case setup screen: tooth chart, restoration, material, scan roles |
| 1 | Margin | Scans, then Orientation (optional), then Margin line |
| 2 | Insertion axis (shown only when needed) | Insertion axis (always shown) |
| 3 | Crown bottom | Inner surface |
| 4 | Tooth placement | Anatomy |
| 5 | Free-forming | Sculpt (planned, no UI) |
| 6 | Adapt to antagonist and neighbours (inside free-forming) | Occlusion & contacts |
| 7 | Anatomic reduction (reduced units only) | none |
| 8 | Connectors (bridges) | Connectors (planned, no UI) |
| 9 | Merge and save | Minimum thickness (planned, no UI), then Finish & export |

## Step table

Each gap is one change a developer can make. "—" means nothing to close.

### 0. Case definition

| | |
|---|---|
| exocad | Click a tooth on the chart, pick a restoration type from grouped lists (crowns and copings; pontics; inlays and veneers; copy milling; residual dentition), then production method (3/4-axis or 5-axis/laser) and material. The material sets every numeric default and its allowed range. Ctrl-click or Shift-click other teeth repeats the same job; dragging from a defined tooth copies it. Residual dentition has three roles: antagonist, adjacent tooth, and "omit in bridge" for a missing tooth the bridge skips. Parameters changed here become that dentist's defaults and are colour-coded (just changed / stored earlier / global). |
| Atomica | Not observed. |
| DentCraft | Case setup screen with chart, restoration kind (crown, coping, inlay, onlay, veneer, pontic), one material per case, scan roles; connectors are toggled between adjacent units. |
| Gap | G0a. Ctrl-click and Shift-click on the chart repeat the last tooth's restoration and material. |
| | G0b. Add an "adjacent tooth" and a "skipped in bridge" role so a connector can span a missing tooth that gets no pontic. |
| | G0c. Add a production method choice (3-axis / 5-axis or printed) to the case; it drives the common-axis rule in step 2 and tool compensation in step 3. |

### 1. Margin line

| | |
|---|---|
| exocad | The wizard names the tooth. Hovering the scan shows a small 2D cross-section bubble under the pointer. One click on the finish line starts automatic detection (inlays need four clicks). A wrong result is corrected by clicking one to four more points on the true margin; detection reruns after each. A point is removed with left-hold plus right-click. Toggles choose whether detection follows an outward edge (above the gum) or an inward one (below the gum, intraoral scans). Correct/Draw offers free drawing (double-click closes the loop), magnetic drawing that snaps to the sharpest edge (Ctrl suspends snapping for a segment), point editing (drag, click the line to add), and arrows that shift the whole line up or down. A repair mode smooths the margin and patches scan holes near it within a set radius. "Light from view" relights the scan to show the edge. Clear starts over. Keys: 1 detect, 2 edit, 3 magnetic, 4 free, +/- move, Ctrl+X clear, PageUp/PageDown rotate around the die. Imported margins can be accepted automatically (Ask / Never / Always). |
| Atomica | Not observed. |
| DentCraft | Click to detect; "Detect again"; "Trace by hand" with Done (Enter) and Cancel (Escape); drag, insert and delete points; Clear; length readout. |
| Gap | G1a. Show a 2D section bubble of the scan under the pointer while picking the margin. |
| | G1b. After a detection, each extra click on the scan adds a guide point and reruns detection through all guide points. |
| | G1c. Add a magnetic trace mode that snaps each segment to the sharpest edge, with Ctrl to suspend. |
| | G1d. Add a convex/concave (supra/subgingival) toggle to detection. |
| | G1e. Add "move whole margin up/down" in 0.05 mm steps along the insertion axis, on +/- keys. |
| | G1f. Bind 1/2/3/4, Ctrl+X and PageUp/PageDown as above and show them in the tooltips. |

### 2. Insertion axis

| | |
|---|---|
| exocad | Detected automatically. The step appears only for bridges made on 3- or 4-axis machines, for doubtful preparations (margin inside an undercut) and for inlays. The view turns to look down the axis and undercuts are colour-mapped. To change it: rotate the view and press "set from view", or drag the ball at the tip of the axis arrow; the undercut map follows. For bridges a "unique insertion direction" box forces one axis for all abutments (on by default for 3-axis); clicking tooth chips links chosen abutments to share an axis. Reachable later from Expert mode by right-clicking the tooth. |
| Atomica | Not observed. |
| DentCraft | Always shown, per tooth: "Best axis" (least undercut, most draft), "From view", undercut display. One axis per tooth, no sharing. |
| Gap | G2a. Mark the step done automatically when the best axis leaves no undercut inside the margin, and show it only when it needs a decision. |
| | G2b. Add a draggable handle at the tip of the axis arrow with a live undercut map. |
| | G2c. For connected units compute one common axis (least total undercut), on by default, with a checkbox to release it. |

### 3. Crown bottom (inner surface)

| | |
|---|---|
| exocad | Three tabs. Gap: the die is painted in two colours (with gap / without gap) that a brush can edit, Shift inverts the brush; one gap slider; an optional third zone with its own value; extra axial and radial spacing, locked together by default. Border: horizontal width, angled length, angle, vertical height, and "below margin" offset along the axis. Advanced: undercuts are blocked out by default (optional angle, default 0; a protected band around the margin that is never blocked out), tool compensation on by default for milled materials with a tool diameter (advice: slightly above the real tool) and a flat-tip percentage, and a "show remaining undercuts" toggle. Changes are not live: an Apply button rebuilds. |
| Atomica | Not observed. |
| DentCraft | Sliders: cement gap (0–0.2 mm), seal gap (0–0.1), seal width (0–2), transition width (0–2); "Reset to material"; section view; live rebuild. No border shape, no block-out control, no tool compensation. |
| Gap | G3a. Add a crown border: horizontal width (per-material minimum) and an optional angled part, so the margin is never a knife edge. |
| | G3b. Add tool compensation: with a tool diameter, open every inner concavity narrower than the tool. |
| | G3c. Show the gap / no-gap zones as colours on the die and let a brush edit them. |
| | G3d. Add extra axial and radial spacing sliders, linked by default. |
| | G3e. Add a toggle that colours undercuts left after block-out. |

### 4. Tooth placement (anatomy)

| | |
|---|---|
| exocad | Library tooth is placed automatically. Tabs: Simple (Move / Rotate / Scale modes; in Move, Ctrl rotates, Shift scales, Ctrl+Shift scales in one direction; axis restrictions; "move all together"), Advanced (move or scale parts of the tooth, mirror, anterior symmetry, cut or deform against the antagonist live, keep minimum thickness live, an abrasion slider) and Chain for several teeth (a guide curve through the units, end discs, pin points per tooth; modes: whole chain, single tooth, along a fixed arch; options "teeth scalable" and "keep in contact", both on). Library chosen from a drop-down with previous/next and previews; Ctrl+wheel cycles libraries. |
| Atomica | Not observed. |
| DentCraft | Per tooth: sliders for width, depth, height (50–200 %), cusp height, wear, rotation, nudge buttons of 0.1 mm, Reset to library shape; library tooth or parametric fallback. No dragging in the viewport, no chain. |
| Gap | G4a. Drag the crown in the viewport: plain drag moves, Ctrl rotates, Shift scales, Ctrl+Shift scales along the drag direction. |
| | G4b. Add the library drop-down with previous/next and preview to the step. |
| | G4c. Add "keep minimum thickness" so the outer surface never comes closer to the inner one than the material allows while editing. |
| | G4d. For bridges add chain placement: units sit on one arch curve, stay in contact, and move or scale together. |

### 5. Free-forming (sculpt)

| | |
|---|---|
| exocad | Anatomic tab: drag on the tooth with a preset scope (cusp, tooth side, whole tooth, ridge); options occlusal-only, lock cusp tips, lock equator; in whole-tooth scope Ctrl rotates and Shift scales with the margin held; paint-and-pull with moving, elastic and fixed zones; "cut all intersections". Free tab: a wax knife that adds while held, Shift removes, a smooth mode (Shift flattens, Ctrl preserves shape), strength and size sliders, three brush tips. The part being changed is tinted. |
| Atomica | Not observed. |
| DentCraft | `StepId::Sculpt` is in the plan and shows a "not yet" note. |
| Gap | G5a. Sculpt step with add / remove (Shift) / smooth brushes, size and strength sliders, margin and inner surface held fixed. |
| | G5b. Drag-to-deform with scopes: cusp, side, whole tooth. |

### 6. Adapt: antagonist, neighbours, gingiva

| | |
|---|---|
| exocad | One Adapt panel with a section per target, each run by its own button, and "cut all intersections" for everything. Occlusion: desired distance slider (negative overlaps), plain cut or shape-preserving, static or (with an articulator run) dynamic. Approximal: optional block-out of the neighbours along the insertion axis, "pull sideways to the neighbours" with an intrusion value applied before cutting, and cutting discs placed at the mesial and distal ends (thickness slider, add, remove, align to tooth axis or view). Basal (pontics): distance to gingiva slider, default 0, negative presses into the tissue; "pull down to gingiva". "Exclude selected parts" lets a brush protect areas. An adaptation whose preconditions are missing is skipped. Distance colouring is available throughout. |
| Atomica | Not observed. |
| DentCraft | Occlusion & contacts: proximal contact and occlusal clearance sliders (−0.2 to +0.3 mm), Adapt button, distance map with a reference picker, review note; with no antagonist the occlusion is skipped with a note. |
| Gap | G6a. Offer both adaptation modes: plain cut and shape-preserving. |
| | G6b. When a neighbour is not reached, pull that side of the crown to it before cutting (with the intrusion value). |
| | G6c. Add a paint-to-exclude brush for areas adaptation must not change. |
| | G6d. Add an interproximal cutting disc for separating units or trimming a contact. |

### 7. Reduction (frameworks)

| | |
|---|---|
| exocad | Only for reduced units: depth slider (veneer layer), never below the material minimum; painted exclusions; lingual percentage; lingual band by height from the margin; repeated multi-level reduction. |
| Atomica | Not observed. |
| DentCraft | Coping exists as a kind; no reduction step. |
| Gap | G7. Out of scope until monolithic crowns and bridges finish reliably; note only. |

### 8. Connectors

See `bridges.md`. DentCraft has the data (`Case::connectors`, `Material::min_connector_area`) and a
planned step with no UI.

### 9. Merge, check, save

| | |
|---|---|
| exocad | Merging starts by itself when the step opens, with a progress bar, Cancel and Restart. One mesh per physical part is written as STL into the case folder, next to a sidecar file with margins and axes for CAM. The result files are listed and can be dragged out. A checkbox makes the output a single watertight shell (needed for printing; default for printed materials; slower). After merging the wizard is locked; "remove merged parts" reopens it. Next actions are offered: done, design a model, send to CAM, free-form the result, expert mode, save scene. Save also offers: export visible objects as meshes, 3D PDF, HTML viewer. |
| Atomica | Not observed. The sample result is one closed, manifold shell (see top). |
| DentCraft | Finish & export: chooses a folder, writes `<case>_<FDI>_<kind>.stl` per unit with progress text and a "Wrote n files" summary; optional simplify. |
| Gap | G9a. Start the merge and watertight check when the step opens and list the written files with size and a pass/fail mark per file. |
| | G9b. Write a small open sidecar (JSON) beside each STL: margin points, insertion axis, material, units, for CAM and for re-opening. |
| | G9c. For a bridge, export one merged shell for all connected units (see `bridges.md`). |
| | G9d. Add a thickness figure to `dentcraft-cli info` (minimum and mean wall) so reference results can be compared. |

## Progress and errors

| | |
|---|---|
| exocad | The wizard window shows one step and a Next button. Heavy steps apply on a button, not live. Failure is shown on the object, not in a dialog: a connector that cannot reach its minimum turns red, a region thinner than the material allows turns magenta, undercuts and distances are colour maps. An adaptation that cannot run is skipped silently. Undo/redo is available in every editing step. The user can leave the wizard for Expert mode at any time and come back. |
| Atomica | Not observed. |
| DentCraft | "Step n of m", Back / Skip / Next, tooth chips with a done mark, notes in the step, red failure messages for folds and failed detection. |
| Gap | GEa. Show problems on the geometry first (colour the thin region, the failed connector, the fold) with a one-line note saying the next action, instead of a failure message. |
| | GEb. Per-tooth chips carry three states (done, needs check, failed) and a failed tooth never blocks Next for the others. |
| | GEc. Heavy rebuilds (inner surface with compensation, adaptation, merge) run on an Apply button with a progress line and Cancel. |

## Still to do for this study

- Walk Atomica through the 1-unit and 3-unit sample cases and fill every "Not observed" cell.
- Export exocad's and Atomica's finished designs of the same cases and measure them side by side.
