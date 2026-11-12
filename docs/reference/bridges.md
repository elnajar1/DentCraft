# Bridges: pontics and connectors

How a 3-unit bridge is set up, designed and checked in the reference workflow, and the design
this gives DentCraft's Phase 4. Written in our own words from exocad's public wiki (read
2026-11-12). Atomica's bridge flow was **not observed** (see `workflow.md`, Sources); its
`3 unit bridge` sample has two jaw scans and no finished design to measure.

## Reference behaviour

### Setting up the bridge

- Each tooth gets a job on the chart: abutments are crowns (or copings), the missing tooth is a
  pontic (full anatomy, reduced, or provisional).
- **A pontic is connected to its neighbours automatically** when they are restorations of the
  same material. The user does not draw connectors in the setup; a connector mark between two
  teeth can be toggled.
- A missing tooth that gets no pontic is marked as skipped, which lets a connector span it.
- The production method decides the axis rule: 3- or 4-axis milling needs one insertion axis for
  the whole bridge; 5-axis and printing allow one per abutment.

### Order of steps for a bridge

1. Margin on each abutment, one after the other (the wizard names the tooth).
2. Insertion axis: always shown for a 3-axis bridge. The common axis is proposed, the view looks
   down it, undercuts on all abutments are coloured together. The user sets it from the view or
   drags the arrow tip. A checkbox keeps one axis for the bridge; tooth chips link or unlink
   single abutments.
3. Crown bottom on the abutments (same parameters for all, applied once).
4. Tooth placement for abutments and pontic together. The chain mode treats the units as beads
   on an arch curve: they stay in contact, scale to fill the span, and can be moved as a chain,
   singly, or along a fixed arch; a unit or an end can be pinned.
5. Free-forming, including dragging the pontic's underside.
6. Adapt: occlusion, neighbours, and for the pontic the **basal** adaptation to the gingiva.
7. Connectors.
8. Merge and save: one mesh per physical part, so the bridge is one file.

### Pontic base

- One parameter: distance to the gingiva. Default 0 (touching). Negative values press into the
  tissue; positive values leave a cleansable gap.
- "Pull down to gingiva" stretches the underside to the tissue when the library tooth stops
  short of it; otherwise the adaptation only cuts where the pontic overlaps the tissue.
- The adaptation runs on a button, alone or as part of "cut all intersections".
- The underside can also be dragged by hand.
- No named base-shape list (ovate, ridge-lap, …) is documented; the shape comes from the library
  tooth plus the distance.

### Connectors

- Created automatically at every connection defined in the setup; this step only sizes and
  places them.
- **Minimum size** is given either as a cross-section area or as height and width (a radio
  choice), with a slider. The starting value comes from the material.
- A choice of cross-section shapes.
- **Minimum basal distance**: how far the connector's underside stays from the gingiva scan.
- Placement relative to the library tooth's contact point: "below the contact" and "behind the
  contact, toward the tongue". An "apply now" button, or automatic re-apply on change.
- **Dragging** a connector in the viewport moves both ends; it re-fits itself to the two teeth on
  release. Ctrl-click on a tooth moves only that end's attachment point.
- **Hovering** a connector shows its measurements.
- Changes in the wizard apply to all connectors; one connector is edited through its context
  menu, or in a multi-view editor: a 3D view plus 2D sections of the selected connector with its
  outline, the antagonist's outline (to keep clearance), the gingiva and the neighbouring units;
  previous/next connector; copy a connector's shape to another.
- A free tab shapes the connector through control points along its centre line (drag freely or
  along an arrow, Ctrl-click the line to add points, Shift moves several).

### Checks

- The software tries to keep the minimum area (or height and width). **When it cannot, the
  connector is drawn red** and the user must move it, move an attachment point, or shape it by
  hand.
- After hand shaping, **any region thinner than the material allows is drawn magenta**. This is
  a warning; the user may export anyway.
- A thickness colour view of the connector is available on a button.
- At merge, the junction between connector and unit is joined into one watertight shell when
  the output is for printing; for milling overlapping shells are accepted.

## DentCraft today

- `RestorationKind::Pontic` and its step list (Anatomy, PonticBase, Occlusion, Sculpt,
  Thickness) exist in `dentcraft-workflow`.
- `Case::connectors` holds pairs of adjacent units; the Connectors step is planned when the list
  is not empty. Connectors are added by hand in Case setup.
- `Material::min_connector_area` exists per material.
- No pontic geometry, no pontic base, no connector geometry, no common axis, no merged export.
  PonticBase and Connectors show the "not yet" note.

## Design for DentCraft (Phase 4)

Each line is one buildable slice, in order.

1. **Auto-connect.** Setting a tooth to Pontic adds connectors to both neighbouring units when
   they are restorations; removing it drops them. (`dentcraft-case/src/case.rs`)
2. **Common axis.** For units joined by connectors, compute one axis minimising total undercut
   over all abutment margins; store it on each abutment; a "one axis for the bridge" checkbox,
   on by default. (`dentcraft-design/src/axis.rs`, `axis_step.rs`)
3. **Pontic anatomy.** Place the library tooth for the pontic's FDI on the arch curve between
   the abutment crowns, scaled so the mesiodistal widths of the units fill the span and
   neighbours touch. Same sliders as a crown.
4. **Pontic base.** Parameters: distance to gingiva (default 0.0 mm, range −0.5 to +2.0) and
   "pull down to gingiva" (on). Build: project the underside onto the gingiva scan offset by the
   distance, inside the pontic's outline; cut where it overlaps. Show the distance map on the
   underside.
5. **Connector geometry.** For each connector: an ellipse-like section swept between the two
   units, centred below and lingual of the proximal contact (defaults 1.0 mm below, 0.5 mm
   lingual), sized to the material minimum plus 10 %, kept at least 1.0 mm above the gingiva and
   clear of the antagonist.
6. **Connector step UI.** One instruction ("Check each connector"), a list of connectors with
   area in mm² against the minimum, a size slider (area), drag in the viewport to move, and a
   section view of the selected connector. Hover shows area, height and width.
7. **Checks on the geometry.** Connector below the minimum: drawn in the error colour, chip
   "needs check", note "Connector 35–36 is 7.2 mm², minimum 9. Move it or enlarge it." Never
   blocks export; the export summary repeats the warning.
8. **Merge.** Union abutments, pontic and connectors into one closed shell; export one STL named
   `<case>_<first>-<last>_bridge.stl`; `dentcraft-cli info` must report it closed with one
   component.
9. **Measure.** Add connector cross-section area to the CLI (minimum section area between two
   given units) so the scoreboard can report it and reference bridges can be compared.

## Open points

- Atomica's pontic and connector steps, defaults and error display: to be observed.
- Whether the owner's lab mills bridges on 3/4 axes (common axis mandatory) or prints them.
