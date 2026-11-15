# Reference workflow: exocad, Atomica, DentCraft

Step-by-step comparison for a single crown and a 3-unit bridge, written in our own words.
Structure and behaviour only: no icons, screenshots, text or files from either product are in
this repository (see `AGENTS.md`, Clean room).

## Sources and their limits

| Program | How it was studied | Status |
|---|---|---|
| exocad DentalCAD | Public wiki pages read as text on 2026-11-12: job definition, margin, insertion axis, crown bottom, tooth placement, free-forming and adapt, anatomic reduction, connectors, merge and save. | Complete for the wizard steps. Numeric defaults are mostly not published there. |
| Atomica CAD | Launcher 7.1.2 and design window 5.4.2 driven by hand on 2026-11-15: the 1-unit sample (PLY jaws, crown on 46) and the 3-unit sample (PLY jaws, bridge 37–35, pontic 36), each in a new placeholder patient. No settings or accounts were changed. | Observed for case setup, margin, parameters, generation, sculpt and export. **Export needs paid credits**, so neither generated design could be saved or measured. |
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

Atomica's order is much shorter: patient and plan in the launcher → import scans (role, occlusal
check, antagonist, cleanup) → chart and restoration type → automatic margins for all teeth →
one parameter panel (production, material, numbers) → one remote generation → sculpt → export.
There is no insertion-axis, crown-bottom, placement, adapt or connector step.

## Step table

Each gap is one change a developer can make. "—" means nothing to close.

### 0. Case definition

| | |
|---|---|
| exocad | Click a tooth on the chart, pick a restoration type from grouped lists (crowns and copings; pontics; inlays and veneers; copy milling; residual dentition), then production method (3/4-axis or 5-axis/laser) and material. The material sets every numeric default and its allowed range. Ctrl-click or Shift-click other teeth repeats the same job; dragging from a defined tooth copies it. Residual dentition has three roles: antagonist, adjacent tooth, and "omit in bridge" for a missing tooth the bridge skips. Parameters changed here become that dentist's defaults and are colour-coded (just changed / stored earlier / global). |
| Atomica | A separate launcher holds patients and plans. A new patient first asks which path (guided implant surgery or AI prosthetics), then a first and last name (required), sex and birth date; saving creates a plan and opens the design window empty. Scans are imported one file at a time (STL, PLY or OBJ) and each gets a role: upper, lower or other, pre-chosen from the file name. The first jaw goes through an occlusal-plane check in four fixed views (front, two sides, top) with rotate, translate and reset; the program then asks whether to load the antagonist, and imports it without a second alignment. Next it offers a one-click cleanup of both scans (hole and loose-shell counts are shown as red badges on a selected scan); the originals are kept, hidden, in the model list. The design itself starts from one wizard: confirm which scan is upper and lower, pick a tab (crown, inlay/onlay, bridge, veneer), click teeth on a chart (FDI by default, Universal on a toggle; several teeth allowed). **No material, production method or parameters are asked here**; they come after the margin. Opening a plan that already has a design warns that a new margin discards the generated crowns. |
| DentCraft | Case setup screen with chart, restoration kind (crown, coping, inlay, onlay, veneer, pontic), one material per case, scan roles; connectors are toggled between adjacent units. |
| Gap | G0a. Ctrl-click and Shift-click on the chart repeat the last tooth's restoration and material. |
| | G0b. Add an "adjacent tooth" and a "skipped in bridge" role so a connector can span a missing tooth that gets no pontic. |
| | G0c. Add a production method choice (3-axis / 5-axis or printed) to the case; it drives the common-axis rule in step 2 and tool compensation in step 3. |
| | G0d. On scan import show the hole and loose-shell counts and offer one-click cleanup that keeps the original scan hidden. |
| | G0e. In the chart, clicking two abutments of a bridge fills the teeth between them as pontics; right-click switches a unit between pontic and crown. |

### 1. Margin line

| | |
|---|---|
| exocad | The wizard names the tooth. Hovering the scan shows a small 2D cross-section bubble under the pointer. One click on the finish line starts automatic detection (inlays need four clicks). A wrong result is corrected by clicking one to four more points on the true margin; detection reruns after each. A point is removed with left-hold plus right-click. Toggles choose whether detection follows an outward edge (above the gum) or an inward one (below the gum, intraoral scans). Correct/Draw offers free drawing (double-click closes the loop), magnetic drawing that snaps to the sharpest edge (Ctrl suspends snapping for a segment), point editing (drag, click the line to add), and arrows that shift the whole line up or down. A repair mode smooths the margin and patches scan holes near it within a set radius. "Light from view" relights the scan to show the edge. Clear starts over. Keys: 1 detect, 2 edit, 3 magnetic, 4 free, +/- move, Ctrl+X clear, PageUp/PageDown rotate around the die. Imported margins can be accepted automatically (Ask / Never / Always). |
| Atomica | Fully automatic and batch: one button after the chart detects the margins of every selected tooth at once. The scans are uploaded and processed remotely: a panel at the top shows the stage in words, a percentage and Cancel, and a toast confirms the upload and the result. Measured: about 30 s for one tooth, 75 s for two abutments. The result is a per-tooth chip with two tools: edit (drag a point with the left button, delete it with the right) and draw (replaces the detected line after a confirmation). On the 1-unit sample it drew a margin round an unprepared natural tooth (46, chosen from the shipped crown's position) without any warning. No section bubble, guide-point rerun, magnetic trace or supra/subgingival switch was seen. |
| DentCraft | Click to detect; "Detect again"; "Trace by hand" with Done (Enter) and Cancel (Escape); drag, insert and delete points; Clear; length readout. |
| Gap | G1a. Show a 2D section bubble of the scan under the pointer while picking the margin. |
| | G1b. After a detection, each extra click on the scan adds a guide point and reruns detection through all guide points. |
| | G1c. Add a magnetic trace mode that snaps each segment to the sharpest edge, with Ctrl to suspend. |
| | G1d. Add a convex/concave (supra/subgingival) toggle to detection. |
| | G1e. Add "move whole margin up/down" in 0.05 mm steps along the insertion axis, on +/- keys. |
| | G1f. Bind 1/2/3/4, Ctrl+X and PageUp/PageDown as above and show them in the tooltips. |
| | G1g. One action detects the margins of every selected tooth in turn, with a progress line, before any is reviewed. |

### 2. Insertion axis

| | |
|---|---|
| exocad | Detected automatically. The step appears only for bridges made on 3- or 4-axis machines, for doubtful preparations (margin inside an undercut) and for inlays. The view turns to look down the axis and undercuts are colour-mapped. To change it: rotate the view and press "set from view", or drag the ball at the tip of the axis arrow; the undercut map follows. For bridges a "unique insertion direction" box forces one axis for all abutments (on by default for 3-axis); clicking tooth chips links chosen abutments to share an axis. Reachable later from Expert mode by right-clicking the tooth. |
| Atomica | No insertion-axis step, display or control was seen for the crown or the bridge; the axis is handled inside the remote generation. |
| DentCraft | Always shown, per tooth: "Best axis" (least undercut, most draft), "From view", undercut display. One axis per tooth, no sharing. |
| Gap | G2a. Mark the step done automatically when the best axis leaves no undercut inside the margin, and show it only when it needs a decision. |
| | G2b. Add a draggable handle at the tip of the axis arrow with a live undercut map. |
| | G2c. For connected units compute one common axis (least total undercut), on by default, with a checkbox to release it. |

### 3. Crown bottom (inner surface)

| | |
|---|---|
| exocad | Three tabs. Gap: the die is painted in two colours (with gap / without gap) that a brush can edit, Shift inverts the brush; one gap slider; an optional third zone with its own value; extra axial and radial spacing, locked together by default. Border: horizontal width, angled length, angle, vertical height, and "below margin" offset along the axis. Advanced: undercuts are blocked out by default (optional angle, default 0; a protected band around the margin that is never blocked out), tool compensation on by default for milled materials with a tool diameter (advice: slightly above the real tool) and a flat-tip percentage, and a "show remaining undercuts" toggle. Changes are not live: an Apply button rebuilds. |
| Atomica | No separate step. Inner-surface values sit in the single parameter panel shown after the margin: cement gap, plus advanced fields for a no-gap band near the margin ("flat" gap, its angle) and the width of the transition between them (defaults in `defaults.md`). No die colouring, block-out control or tool compensation was visible. |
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
| Atomica | No separate step and no library choice. The parameter panel's Generate button produces the whole crown (anatomy, contacts, occlusion) remotely; the progress text names the stages (occlusion, morphology, bite dynamics, final fit). Measured: about 90 s for one crown, about 3 min for the 3-unit bridge. There is no move, rotate or scale handle afterwards; changing the result means sculpting or regenerating. |
| DentCraft | Per tooth: sliders for width, depth, height (50–200 %), cusp height, wear, rotation, nudge buttons of 0.1 mm, Reset to library shape; library tooth or parametric fallback. No dragging in the viewport, no chain. |
| Gap | G4a. Drag the crown in the viewport: plain drag moves, Ctrl rotates, Shift scales, Ctrl+Shift scales along the drag direction. |
| | G4b. Add the library drop-down with previous/next and preview to the step. |
| | G4c. Add "keep minimum thickness" so the outer surface never comes closer to the inner one than the material allows while editing. |
| | G4d. For bridges add chain placement: units sit on one arch curve, stay in contact, and move or scale together. |

### 5. Free-forming (sculpt)

| | |
|---|---|
| exocad | Anatomic tab: drag on the tooth with a preset scope (cusp, tooth side, whole tooth, ridge); options occlusal-only, lock cusp tips, lock equator; in whole-tooth scope Ctrl rotates and Shift scales with the margin held; paint-and-pull with moving, elastic and fixed zones; "cut all intersections". Free tab: a wax knife that adds while held, Shift removes, a smooth mode (Shift flattens, Ctrl preserves shape), strength and size sliders, three brush tips. The part being changed is tinted. |
| Atomica | A sculpt tool on the finished crown or bridge: modes smooth (default), bump, flatten, grab and crease; radius slider (50 on its own scale) and strength (0.5); a "protect selected faces" box, on by default; Ctrl plus wheel changes the radius; the brush applies on left drag. No scoped drag (cusp, side, whole tooth). |
| DentCraft | `StepId::Sculpt` is in the plan and shows a "not yet" note. |
| Gap | G5a. Sculpt step with add / remove (Shift) / smooth brushes, size and strength sliders, margin and inner surface held fixed. |
| | G5b. Drag-to-deform with scopes: cusp, side, whole tooth. |
| | G5c. Add flatten, grab and crease brushes and a "protect selected area" box (on by default) to the sculpt step. |

### 6. Adapt: antagonist, neighbours, gingiva

| | |
|---|---|
| exocad | One Adapt panel with a section per target, each run by its own button, and "cut all intersections" for everything. Occlusion: desired distance slider (negative overlaps), plain cut or shape-preserving, static or (with an articulator run) dynamic. Approximal: optional block-out of the neighbours along the insertion axis, "pull sideways to the neighbours" with an intrusion value applied before cutting, and cutting discs placed at the mesial and distal ends (thickness slider, add, remove, align to tooth axis or view). Basal (pontics): distance to gingiva slider, default 0, negative presses into the tissue; "pull down to gingiva". "Exclude selected parts" lets a brush protect areas. An adaptation whose preconditions are missing is skipped. Distance colouring is available throughout. |
| Atomica | Only as numbers before generation: occlusal contact (0.01 mm), mesial and distal contact (0.00 mm). No separate adapt buttons, no distance colour map and no exclude brush were seen after generation. |
| DentCraft | Occlusion & contacts: proximal contact and occlusal clearance sliders (−0.2 to +0.3 mm), Adapt button, distance map with a reference picker, review note; with no antagonist the occlusion is skipped with a note. |
| Gap | G6a. Offer both adaptation modes: plain cut and shape-preserving. |
| | G6b. When a neighbour is not reached, pull that side of the crown to it before cutting (with the intrusion value). |
| | G6c. Add a paint-to-exclude brush for areas adaptation must not change. |
| | G6d. Add an interproximal cutting disc for separating units or trimming a contact. |

### 7. Reduction (frameworks)

| | |
|---|---|
| exocad | Only for reduced units: depth slider (veneer layer), never below the material minimum; painted exclusions; lingual percentage; lingual band by height from the margin; repeated multi-level reduction. |
| Atomica | No reduction step or coping type was offered; the crown tab makes full-contour units only. |
| DentCraft | Coping exists as a kind; no reduction step. |
| Gap | G7. Out of scope until monolithic crowns and bridges finish reliably; note only. |

### 8. Connectors

See `bridges.md`. DentCraft has the data (`Case::connectors`, `Material::min_connector_area`) and a
planned step with no UI.

### 9. Merge, check, save

| | |
|---|---|
| exocad | Merging starts by itself when the step opens, with a progress bar, Cancel and Restart. One mesh per physical part is written as STL into the case folder, next to a sidecar file with margins and axes for CAM. The result files are listed and can be dragged out. A checkbox makes the output a single watertight shell (needed for printing; default for printed materials; slower). After merging the wizard is locked; "remove merged parts" reopens it. Next actions are offered: done, design a model, send to CAM, free-form the result, expert mode, save scene. Save also offers: export visible objects as meshes, 3D PDF, HTML viewer. |
| Atomica | Export is a plain save dialog (STL only), but **the file is written only if the account has export credits**: on this account it failed with a modal offering to buy credits, so no Atomica design from this walk could be measured. A hover card next to the export button lists the units, material, minimum thickness and cement gap. Closing the design window asks save / don't save / cancel. The bridge appears in the model list as one item, so it is exported as one piece. The shipped sample crown is one closed, manifold shell (see top). |
| DentCraft | Finish & export: chooses a folder, writes `<case>_<FDI>_<kind>.stl` per unit with progress text and a "Wrote n files" summary; optional simplify. |
| Gap | G9a. Start the merge and watertight check when the step opens and list the written files with size and a pass/fail mark per file. |
| | G9b. Write a small open sidecar (JSON) beside each STL: margin points, insertion axis, material, units, for CAM and for re-opening. |
| | G9c. For a bridge, export one merged shell for all connected units (see `bridges.md`). |
| | G9d. Add a thickness figure to `dentcraft-cli info` (minimum and mean wall) so reference results can be compared. |

## Progress and errors

| | |
|---|---|
| exocad | The wizard window shows one step and a Next button. Heavy steps apply on a button, not live. Failure is shown on the object, not in a dialog: a connector that cannot reach its minimum turns red, a region thinner than the material allows turns magenta, undercuts and distances are colour maps. An adaptation that cannot run is skipped silently. Undo/redo is available in every editing step. The user can leave the wizard for Expert mode at any time and come back. |
| Atomica | One modal at a time, otherwise a free 3D view with a model list on the left. Long work shows a top panel with stage text, a percentage and Cancel; results are confirmed by a green toast at the bottom left. Mesh defects are red count badges on the selected scan. A denied export is a modal. Undo and redo are in the top bar. No failure colour on the geometry (thin, undercut, connector) was seen, because no check is shown after generation. |
| DentCraft | "Step n of m", Back / Skip / Next, tooth chips with a done mark, notes in the step, red failure messages for folds and failed detection. |
| Gap | GEa. Show problems on the geometry first (colour the thin region, the failed connector, the fold) with a one-line note saying the next action, instead of a failure message. |
| | GEb. Per-tooth chips carry three states (done, needs check, failed) and a failed tooth never blocks Next for the others. |
| | GEc. Heavy rebuilds (inner surface with compensation, adaptation, merge) run on an Apply button with a progress line and Cancel. |
| | GEd. Add a "design with defaults" action after the margin that runs inner surface, anatomy and occlusion in one go, naming each stage, and lands on review. |

## Still to do for this study

- Export exocad's and Atomica's finished designs of the same cases and measure them side by side
  (Atomica needs export credits on the account).
