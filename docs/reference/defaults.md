# Parameter defaults by material

What a technician expects each parameter to start at. Three kinds of numbers appear here and
they are kept apart:

- **Published**: stated on exocad's public wiki (read 2026-11-12).
- **DentCraft**: the value in our code today (`crates/dentcraft-case/src/material.rs`,
  `design.rs`, and the ranges in the step files).
- **Proposed**: what DentCraft should use. Based on generally published prosthodontic guidance;
  each must be checked against the material maker's instructions for use before release 0.3.

- **Atomica**: read from its parameter panel on 2026-11-15 (see `workflow.md`, Sources). The one
  measured Atomica result, the lower posterior crown shipped with the 1-unit sample, has a mean
  shell thickness near 1.0 mm; designs made in the walk could not be exported (credits).

## How the reference programs treat defaults

- The material chosen for a tooth sets every numeric default **and its allowed minimum and
  maximum**; sliders cannot leave that range.
- A value changed in the case definition becomes the default for that dentist, material and
  restoration type. A value changed during design affects only that case.
- The parameter's background shows which it is: just changed, stored earlier, or global.
- Changing the material after the design is finished is discouraged; duplicate the case instead.

Gap D1: store per-material ranges beside the defaults in `Material` and clamp the step sliders
to them. Gap D2: mark a slider whose value differs from the material default and offer
"reset to material" per slider, not only per step.

## Published exocad values

| Parameter | Value | Note |
|---|---|---|
| Cement gap | 0.05 mm given as the example default; 0.08 mm as a looser fit | The real default comes from the material |
| Extra axial / radial spacing | linked together by default | |
| Border, horizontal width | 0.2 mm named as a common minimum for zirconia | |
| Border, angled part and vertical part | commonly 0 | |
| Block out undercuts | on | |
| Block-out angle | 0° (straight along the axis) | |
| Remaining-undercut display | covers undercuts up to about 1 mm deep | |
| Tool compensation | on for milled materials | |
| Tool diameter | choose slightly above the real tool, e.g. 1.2 mm for a 1.0 mm tool | Smallest finishing tool counts, not the roughing tool |
| Tool tip flat share | 0 % round, 100 % flat | |
| Pontic distance to gingiva | 0 mm (touching); negative presses in, positive leaves a gap | |
| Occlusal desired distance | slider, negative overlaps | default not published |
| Lingual reduction | 100 % (same as elsewhere); lowered value applies to anteriors only by default | frameworks only |
| Unique insertion axis for a bridge | on for 3-axis production | |
| Chain placement | "teeth scalable" on, "keep in contact" on | |
| Watertight single-shell output | on for printed materials, off for milled | |
| Connector minimum | by cross-section area or by height and width; value from the material | number not published |

## Observed Atomica values

The panel opens with milling and the last-used material (zirconia on a fresh case after it was
picked once; empty the very first time). Changing the material rewrites the three main numbers;
the advanced numbers did not change between the materials tried. Lengths in mm, area in mm².

| Material (production) | Min. thickness | Cement gap | Occlusal contact | Connector section |
|---|---|---|---|---|
| Zirconia, monolithic (milled) | 0.80 | 0.08 | 0.01 | 20 |
| Lithium disilicate (milled) | 1.20 | 0.10 | 0.01 | not read |
| PMMA, provisional (milled) | 1.10 | 0.08 | 0.01 | not read |
| Composite resin (milled) | 1.00 | 0.11 | 0.01 | 20 |
| Hybrid ceramic, full cast metal (milled) | not read | not read | not read | not read |
| Resin, permanent (printed; default when printing is chosen) | 0.90 | 0.10 | 0.01 | not read |
| Resin, provisional (printed) | not read | not read | not read | not read |

Advanced values, the same for every material tried: mesial and distal contact 0.00, thickness
at the margin 0.18, occlusal thickness 0.50, cement-gap transition 0.50, no-gap ("flat") band
gap 0.06 at 60°. Sculpt brush: radius 50 (its own scale), strength 0.5, protect-selection on.
Chart numbering: FDI. There is no per-material range shown and no colour mark on edited values.

Compared with DentCraft: Atomica's cement gaps (0.08–0.11) are well above DentCraft's
(0.03–0.06) and above the 0.05 proposed below; its zirconia minimum thickness (0.80) is above
DentCraft's 0.7 occlusal / 0.5 wall; its connector default (20 mm², the same for zirconia and
composite) is more than twice DentCraft's 9 mm² for zirconia.

## DentCraft today and proposed

Lengths in mm, areas in mm².

| Parameter | Zirconia (monolithic) | Lithium disilicate | PMMA (provisional) | Wax / burnout | Proposed change |
|---|---|---|---|---|---|
| Cement gap | 0.03 | 0.04 | 0.06 | 0.05 | Raise zirconia to 0.05 and lithium disilicate to 0.05: 0.03 is tighter than the reference example and risks a crown that does not seat after sintering |
| Margin seal width (no gap) | 0.8 | 0.8 | 0.6 | 0.8 | Keep |
| Min. occlusal thickness | 0.7 | 1.5 | 1.0 | 0.5 | Keep; verify per maker |
| Min. wall thickness | 0.5 | 1.0 | 0.8 | 0.4 | Keep; verify per maker |
| Min. connector area | 9 | 16 | 12 | 9 | Split by position: zirconia 7 anterior / 9 posterior (12 when the bridge has two pontics side by side); lithium disilicate 12 anterior / 16 premolar, and warn that molar bridges are outside its indication |
| Border horizontal width (new) | — | — | — | — | 0.2 zirconia, 0.3 lithium disilicate, 0.3 PMMA, 0.2 wax |
| Tool diameter (new) | — | — | — | — | 1.2 for milled materials, compensation off for printed |
| Pontic distance to gingiva (new) | — | — | — | — | 0.0 for all |

Material-independent values:

| Parameter | DentCraft today | Range | Proposed |
|---|---|---|---|
| Seal gap | per material override, 0 by default | 0–0.1 | Keep |
| Transition width | override | 0–2.0 | Keep |
| Proximal contact | −0.02 (presets −0.05) | −0.2 to +0.3 | Keep; negative means overlap, as in the reference |
| Occlusal clearance | 0.0 (presets 0.1 and 0.2) | −0.2 to +0.3 | Default 0.1 for zirconia so the fired crown is not high |
| Anatomy width / depth / height | 100 % | 50–200 % | Keep |
| Cusp height | 100 % | 30–200 % | Keep |
| Wear | 0 % | 0–100 % | Keep |

## Open questions for the owner

1. Which cement gap does your lab use for milled zirconia and for printed resin? (Atomica starts
   at 0.08 and 0.10.)
2. Smallest finishing bur diameter on your mill (for the tool compensation default).
