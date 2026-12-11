# Reference study: browser cloud AI dental CAD (OccluTrace) vs. DentCraft

Behavioural comparison between OccluTrace Studio (a browser-based cloud AI dental CAD from Dental
Cloud Technologies) and DentCraft, written entirely in our own words. Structure and workflow
behaviour only: no text, icons, screenshots, UI labels or files from the product are copied into
this repository (see `AGENTS.md`, Clean room).

## Sources and their limits

| Program | How it was studied | Status |
|---|---|---|
| OccluTrace Studio | Public marketing, pricing and help pages at `occlutrace.ai/en` (Labs, Clinics, Bite, Pricing, Materials and Help topics) read as text on 2026-12-10. No account was created and no scans or case files were uploaded. | Complete for high-level workflow, supported restoration types, batch flow, standalone bite alignment, model printing, export packaging and published material defaults. No generated meshes were exported or measured. |
| Atomica CAD | Reference point from `workflow.md` (`claude/xenodochial-noether-b6b247`). | Export is blocked behind paid account credits. |
| DentCraft | Current workspace crates at commit `70882f9`. | Current. |

## DentCraft's edge (non-negotiable strengths to preserve)

Both cloud AI services and credit-gated desktop tools trade user control for convenience. DentCraft
must keep and state its core advantages plainly:

- **Open source (MIT OR Apache-2.0)**: inspectable geometry, auditable algorithms, no vendor lock-in.
- **Fully offline**: runs locally on the lab's or clinic's workstation with no cloud dependency and
  no internet requirement.
- **Free with no unit credits or seat limits**: unlike cloud CAD billed per exported unit after a
  small monthly free quota (e.g. 3 free units/month, 1 unit per crown/inlay/provisional/standalone
  bite, 3 units for a 3-unit bridge) and unlike Atomica CAD (which blocks STL export behind paid
  credits), DentCraft never meters crowns, bridges, bite alignments or models.
- **Patient data never leaves the machine**: scans and case records stay on local storage rather
  than being uploaded to remote servers.
- **Every parameter visible and editable**: all clearances, gaps, thicknesses, margin curves and
  insertion axes are shown explicitly and remain under the technician's control.

## Workflow and capability comparison

Each gap line (`GO1`–`GO11`) describes one self-contained improvement for DentCraft.

### 1. Batch intake and review queue

| | |
|---|---|
| Cloud reference | Accepts a dropped folder, ZIP archive or multi-file selection of up to 50 cases (STL, PLY or OBJ), pairs upper/lower jaws automatically, flags uncertain tooth assignments in a review table, and processes cases asynchronously in the background even after closing the page. A dashboard groups cases into three buckets: needs review, ready, and working. Technicians step through flagged cases sequentially and export finished crowns together. |
| DentCraft today | Opens one `.dentcraft` case at a time in the desktop app; `dentcraft-cli` currently provides mesh info, conversion, workflow plan listing and library splitting, with no headless batch design runner or in-app queue. |
| Gap | GO1. Add a headless batch runner in `dentcraft-cli` that processes a folder of cases through margin detection, design and export, paired with an in-app review queue sorting cases into needs-check, ready and running. |

### 2. Case setup, scan cleanup and restoration coverage

| | |
|---|---|
| Cloud reference | Supports crowns, bridges (up to 3 units on restricted tiers, wider spans on full bridge tiers), joined/splinted crowns without a pontic, inlays/onlays (manual cavity selection with single-click cavity margin tracing or full-coverage toggle), and pre-op shell provisionals built directly from an unprepared tooth scan by generating a proposed inner die shape. Scans can be cropped, hole-filled and locally smoothed prior to margin detection. |
| DentCraft today | Case setup supports crown, coping, inlay, onlay, veneer and pontic on an FDI chart, with manual connector toggling. Currently only single crowns complete end to end; pre-op shell provisionals, inlays/onlays, splinted-crown export and scan-repair tools are not yet wired into the wizard. |
| Gap | GO2. Auto-detect upper/lower scan roles on drop, add scan cleanup (crop/hole-fill) before margining, and extend the shared step pipeline to cover inlays/onlays and pre-op provisional shells. |

### 3. Automatic margin-to-crown pass ("Design with defaults")

| | |
|---|---|
| Cloud reference | Automatically detects the prepared tooth and proposes a margin curve on case open, pauses once for margin verification, then runs inner surface, anatomy placement and contact adaptation in one server pass before landing on review. Partial margin errors are fixed by redrawing only the faulty segment between two valid points on the existing curve. |
| DentCraft today | Steps through Orient, Margin, Insertion Axis, Inner Surface, Anatomy, Occlusion & Contacts and Export individually. Partial margin edits are done by dragging, inserting or deleting control points, or switching to full hand tracing. |
| Gap | GO3. Implement "Design with defaults" (also tracked as `GEd`): one action after margin confirmation that runs insertion axis, inner surface, anatomy and contact adaptation in sequence, naming each stage as it runs, and lands on review. |
| | GO4. Add partial-segment redraw on the margin curve so a technician can sketch over a bad section from good curve to good curve without re-tracing the entire loop. |

### 4. Anatomy candidates, versions and sculpting

| | |
|---|---|
| Cloud reference | Generates multiple alternative crown shapes (four proposals) already seated to contacts and occlusion, allows switching between candidates, requesting a fresh set or mirroring the contralateral tooth, and retains earlier snapshots per candidate. Local sculpting (add, smooth, pull with radius and strength controls) runs last, after form and contacts. |
| DentCraft today | Builds one crown from the user's tooth library (or parametric fallback) with parametric scaling/wear sliders; no multi-candidate browser, contralateral mirror, per-tooth snapshot history or brush sculpting UI yet. |
| Gap | GO5. Add quick library-variant switching, contralateral tooth mirroring and per-tooth design snapshots so technicians can compare options and revert without losing prior work. |

### 5. Inner surface, material defaults and thickness checks

| | |
|---|---|
| Cloud reference | Initializes minimum wall thickness, cement gap, uniform extra spacing, tight margin band and bur compensation from the selected material (including printed permanent and temporary resins alongside zirconia, lithium disilicate, resin-ceramic and PMMA). Changing a slider rebuilds and refits automatically. Offers a thin-wall visualization shell inside the crown (enforced to the material minimum at export), a draggable insertion-axis arrow with live undercut feedback, and a brush to paint local extra cement-gap relief zones. |
| DentCraft today | Provides cement gap, seal gap, seal width and transition width sliders with live rebuild. Lacks uniform extra spacing, minimum-wall visual check/enforcement, bur compensation, painted local relief zones, and printed-resin material presets. |
| Gap | GO6. Add printed permanent and temporary resin presets, uniform extra spacing, thin-wall highlighting/enforcement before export, and painted local cement-gap relief areas on the die. |

Published starting values documented for comparison (verify against each material manufacturer's
instructions for use before changing DentCraft's shipped defaults):

| Material | Min. wall (mm) | Cement gap (mm) | Extra spacing (mm) | Margin band (mm) | Production | Bur allowance (mm) |
|---|---:|---:|---:|---:|---|---:|
| High-strength zirconia | 0.6 | 0.06 | 0.02 | 1.0 | Milled | 0.98 |
| Translucent zirconia | 0.6 | 0.06 | 0.02 | 1.0 | Milled | 0.98 |
| Lithium disilicate | 0.5 | 0.06 | 0.02 | 1.2 | Milled | 1.32 |
| Resin ceramic | 0.8 | 0.06 | 0.02 | 1.0 | Milled | 1.20 |
| Printed permanent resin | 0.8 | 0.08 | 0.02 | 1.0 | Printed | None |
| Printed temporary resin | 0.8 | 0.08 | 0.02 | 1.0 | Printed | None |
| Milled PMMA temporary | 0.8 | 0.08 | 0.02 | 1.0 | Milled | — |

### 6. Bite alignment (standalone and inside crown cases)

| | |
|---|---|
| Cloud reference | Aligns opposing upper and lower arches (full arch or quadrant) directly from tooth surfaces without requiring a separate bite-registration scan, moving only the lower jaw while leaving mesh geometry intact. Shows a contact colour map, cross-section slice, alignment confidence score, and basic jaw-motion simulation (opening, protrusion, lateral excursions). Allows painting exclusion regions over flaps, cotton rolls or markers to rerun a failed alignment. Available both inside a crown case and as a standalone workflow (including a small Windows shell-integrated helper that saves a new `_corrected` lower scan beside the original). |
| DentCraft today | Assumes imported upper and lower scans are already registered in the scanner's coordinate frame. Has an orientation step for a single jaw, plus static contact-distance mapping during crown design, but no standalone or integrated arch-to-arch bite alignment step. |
| Gap | GO7. Add a standalone and in-case bite alignment step (and CLI command) that registers the opposing jaw from tooth surfaces, supports painting artifact exclusion masks, previews contacts and cross-sections, and saves the aligned scan as a new file without overwriting the original. |

### 7. Printable model builder

| | |
|---|---|
| Cloud reference | Builds 3D-printable arch models directly inside the same case after margins are accepted (at no extra credit cost). Offers either a solid arch with a separate loose die or a removable die sitting in a socket, plus an optional posterior articulator hinge attachment when both arches are present. Exports one print-ready STL per model alongside or separately from the crowns. |
| DentCraft today | No model builder; exports restorations only. |
| Gap | GO8. Add a printable model builder generating solid or hollow arch bases, a removable or loose die with margin clearance, and an optional posterior articulator mount when both jaws are loaded, exporting print-ready STLs. |

### 8. Bridges, connectors and screw channels

| | |
|---|---|
| Cloud reference | Connects a pontic to neighbouring crowns automatically, supports joining two adjacent crowns without a pontic, enforces a single shared insertion direction across a bridge, places connectors with drag repositioning and cross-section area readout in mm², and exports the whole bridge as one STL. Also supports cutting cylindrical screw-access channels through implant-supported crowns/copings. |
| DentCraft today | Bridge data model exists (`Case::connectors`, `RestorationKind::Pontic`, `Material::min_connector_area`); geometry and UI are planned in Phase 4. No screw-channel cutout yet. |
| Gap | GO9. Support splinted (joined) adjacent crowns without a pontic alongside pontic bridges in Phase 4, and add an optional cylindrical screw-channel cutout for implant-supported restorations. |

### 9. Export packaging, CAM orientation and review sharing

| | |
|---|---|
| Cloud reference | Exports STL files either individually or bundled into one ZIP archive (including multi-case batch ZIPs of up to 50 cases), accompanied by a construction-info metadata file. Optionally/by default orients each exported STL so its insertion direction aligns with `+Z` for direct CAM import. Also offers a read-only interactive 3D review link where a clinician can rotate the crown, pin comments and approve or request changes before export. |
| DentCraft today | Exports one STL per unit into a chosen folder in scan coordinates; no ZIP bundling across single or multiple cases, no CAM `+Z` axis-aligned export toggle, no construction-info sidecar, and no standalone clinician review export. |
| Gap | GO10. Add multi-case and single-case ZIP export bundling STLs with open JSON construction metadata and an optional CAM-oriented (`+Z` insertion axis) export toggle. |
| | GO11. Add an offline self-contained HTML 3D review report so a lab can share a design for clinician check without uploading scans to a third-party cloud. |
