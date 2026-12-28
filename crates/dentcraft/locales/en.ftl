# DentCraft interface text, English. This is the source language and the fallback for every
# other language: add each new message here first.
#
# Variables are snake_case (they come from the tr! macro). Tooth numbers arrive as text
# ($tooth, $a, $b), counts as numbers ($count).

## App bar

file-menu = File
file-menu-tip = Case file and design report actions
file-new = New case
file-open = Open case…
file-save = Save
file-import = Import scans…
file-save-report = Save design report…
language-tip = Interface language
help-menu = Help
help-menu-tip = About DentCraft and updates
help-about = About DentCraft…
help-check-updates = Check for updates

## About

about-title = About DentCraft
about-version = Version { $version } · { $date } ({ $hash })
about-licence = Licence: { $licence }
about-support = Developed with the support of 4K Dental Models
about-support-short = Supported by 4K Dental Models
about-website = 4kdental.com/DentCraft
about-github = GitHub repository
about-updates = Check for updates
about-credits-heading = Credits
about-credits-crates = Built with Rust, eframe/egui, wgpu, glam, spade, rayon, fluent-bundle, resvg and Manifold (Apache-2.0, mesh booleans). UI design tokens and icons adapted from SolidCraft (Apache-2.0).
about-credits-library = Tooth library: { $library } (parametric fallback from public dental anatomy literature).
about-brand-note = 4K Dental Models marks are trademarks of 4K Dental Models (all rights reserved; excluded from MIT/Apache-2.0).
about-disclaimer = Research software — not a cleared or certified medical device.
about-close = Close

## Browser sections

section-case = Case
section-teeth = Teeth
section-material = Material
section-scans = Scans
section-workflow = Workflow
section-step = Step

## Case setup

case-setup-title = Case setup
case-setup-intro = Choose the teeth, add the scans, and pick a material.
case-setup-start = Start design
case-setup-start-tip = Close Case setup and go to the first unfinished design step
case-setup-close = Close
case-setup-close-tip = Close the case setup; the toolbar opens it again
case-setup-missing-teeth = Choose a tooth
case-setup-missing-jaw-scan = Add the scan of the prepared jaw
case-setup-loading-scans = Loading scans…
case-name-hint = Case name
teeth-units =
    { $count ->
        [one] { $count } unit
       *[other] { $count } units
    }
teeth-empty-hint = Click a tooth to add a restoration.

## Tooth chart

restoration-crown = Crown
restoration-coping = Coping
restoration-inlay = Inlay
restoration-onlay = Onlay
restoration-veneer = Veneer
restoration-pontic = Pontic
restoration-none = No restoration
chart-bridge = Bridge
# Patient's right and left, either side of the midline.
chart-side-right = R
chart-side-left = L
chart-tooth-hover = { $tooth } · { $kind }
chart-connect = Connect { $a }–{ $b } into a bridge
chart-disconnect = Disconnect { $a }–{ $b }
tooth-menu-title = Tooth { $tooth }
# $quadrant is the FDI quadrant (1–4), $tooth_type one of incisor, canine, premolar, molar.
tooth-description =
    { $quadrant ->
        [1] Upper right
        [2] Upper left
        [3] Lower left
       *[4] Lower right
    } { $tooth_type ->
        [incisor] incisor
        [canine] canine
        [premolar] premolar
       *[molar] molar
    }

## Case issues

issue-duplicate-tooth = Tooth { $tooth } has more than one restoration
issue-connector-not-adjacent = Connector { $a }–{ $b } joins teeth that are not neighbours
issue-connector-without-units = Connector { $a }–{ $b } needs a crown, coping or pontic on both teeth
issue-floating-pontic = Pontic { $tooth } is not connected to a neighbouring unit
issue-missing-jaw-scan =
    No scan for the { $arch ->
        [upper] upper
       *[lower] lower
    } arch, where tooth { $tooth } is restored

## Material

material-zirconia = Zirconia 3Y (monolithic)
material-zirconia-4y = Zirconia 4Y (monolithic)
material-zirconia-5y = Zirconia 5Y (monolithic)
material-lithium-disilicate = Lithium disilicate
material-printed-resin = Printed resin (permanent)
material-pmma = PMMA (provisional)
material-wax = Wax / burnout resin
material-cement-gap = Cement gap
material-min-occlusal = Min occlusal
material-min-wall = Min wall
material-min-connector = Min connector
material-more = More

## Scans

scans-add = Add scans…
scans-drop-hint = Or drop STL, PLY or OBJ files onto the window.
scans-drop-release = Release to import
scans-import-tip = Import scans…
scans-empty = No scans yet. Import or drop STL, PLY or OBJ files.
scan-colour = Colour
scan-remove = Remove from the scene
scan-hide = Hide
scan-show = Show
scan-loading = Loading…
scan-opacity = Opacity
# $count is already formatted with thousands separators.
scan-triangles = { $count } triangles
# $count is already formatted with thousands separators.
scan-collapsed-dropped = Collapsed faces dropped on import: { $count }
role-upper = Upper jaw
role-lower = Lower jaw
role-upper-pre-op = Upper jaw (pre-op)
role-lower-pre-op = Lower jaw (pre-op)
role-bite = Bite registration
role-other = Other

## Margin step

margin-trace-note = Couldn't find the margin automatically: click points along the finish line around the tooth, then click the first point or Close margin.
margin-trace-note-kept = Couldn't find the whole margin automatically: kept {$count} points as the start of your trace. Drag them, or click along the finish line to add more, then click the first point or Close margin.
margin-needs-trace = needs your trace
margin-close = Close margin
margin-close-tip = Close the loop and store the traced margin (Enter)
margin-undo-point = Undo point
margin-undo-point-tip = Remove the last point (Ctrl+Z)

## Errors and next actions
# Each says what happened and what to do next.

error-no-margin-there = No margin line was found at that spot. Click closer to the finish line, or trace it by hand.
error-scan-unloaded = The scan is no longer in the scene. Import it again, then retry.
error-no-jaw-orient = There is no jaw scan to orient. Import an upper or lower jaw scan, then retry.
error-no-preparation = The preparation could not be found inside the margin. Check that the margin encloses the prepared tooth, or redraw it.
error-no-jaw-tooth = No jaw scan covers this tooth. Import the matching jaw scan, or set its role in Case setup.
error-scan-unusable = This scan could not be used ({ $reason }). Re-import it or try another scan.

## Guided & Expert mode

mode-guided = Guided
mode-expert = Expert
mode-switch-tip = Switch between Guided and Expert mode. Guided shows four stages with one main action at a time; Expert shows every step, all parameters, and object selection in the viewport.

## Workflow panel

guided-stage-scans = Scans
guided-stage-margin = Margin
guided-stage-auto = Automatic design
guided-stage-check = Check and export
guided-stage-progress = Stage { $current } of { $total } · { $stage }
guided-stages-complete = All { $total } stages complete
workflow-step-progress = Step { $current } of { $total }
workflow-steps-complete = { $total } of { $total } steps complete
workflow-more = More
workflow-optional = Optional
workflow-teeth = Teeth
workflow-back = Back
workflow-skip = Skip
workflow-start = Start
workflow-next = Next
workflow-finish = Finish
workflow-all-done = Every step is done
workflow-complete-title = Design complete
workflow-complete-body = All { $total } steps are done or skipped. Switch to Expert mode to revisit a step.
workflow-complete-body-guided = All { $total } stages are complete. Switch to Expert mode to revisit any step.
workflow-scans-ready = Jaw scan loaded. Check each scan's role in Case setup (toolbar).
workflow-needs-jaw-scan = Import an upper or lower jaw scan to continue.
workflow-needs-restoration = Add a restoration in the tooth chart to continue.
workflow-add-restoration = Add a restoration in Case setup from the toolbar.

## Automatic design

auto-design-start-guided = Design automatically
auto-design-start-expert = Design with defaults
auto-design-tip = Run insertion axis, inner surface, anatomy and contacts using the active material's defaults
auto-design-running-guided = Designing automatically: { $stage }
auto-design-running-expert = Design with defaults: { $stage }
auto-design-cancel = Cancel
auto-design-cancel-tip = Stop automatic design and keep work completed so far
auto-stage-axis = Finding insertion axis…
auto-stage-inner = Building inner surface…
auto-stage-anatomy = Placing crown anatomy…
auto-stage-contacts = Adapting contacts & occlusion…

## Workflow step titles & summaries

step-title-scans = Scans
step-title-orient = Orientation
step-title-margin = Margin line
step-title-axis = Insertion axis
step-title-inner = Inner surface
step-title-anatomy = Anatomy
step-title-pontic = Pontic base
step-title-occlusion = Occlusion & contacts
step-title-connectors = Connectors
step-title-finish = Finish & export

step-summary-scans = Load the jaw, antagonist and bite scans and give each its role.
step-summary-orient = Set the occlusal plane and midline so every view lines up.
step-summary-margin = Trace the preparation margin on each die.
step-summary-axis = Pick the path of insertion and check for undercuts.
step-summary-inner = Build the fitting surface with the cement gap and margin seal.
step-summary-anatomy = Place a tooth shape and fit it to the gap and neighbours.
step-summary-pontic = Shape the pontic where it meets the gingiva.
step-summary-occlusion = Adjust contacts against the antagonist and neighbours.
step-summary-connectors = Size and place the connectors between bridge units.
step-summary-finish = Merge, check the result is watertight and export it.

## Step controls

orient-auto = Auto orient
orient-reset = Reset
axis-tilt = Tilt from occlusal
axis-undercut-area = Undercut area
axis-min-draft = Min draft
axis-clear-note = No undercuts inside the margin — ready to continue.
axis-drag-hint = Drag the arrow tip to tilt the axis.
axis-best = Best axis
axis-from-view = From view
axis-margin-step = Margin step
inner-cement-gap = Cement gap
inner-seal-gap = Seal gap
inner-seal-width = Seal width
inner-transition-width = Transition width
inner-reset = Reset to material
inner-section = Section
inner-axis-step = Insertion axis step
anatomy-width = Width (MD)
anatomy-depth = Depth (BL)
anatomy-height = Height
anatomy-cusp-height = Cusp height
anatomy-wear = Wear
anatomy-rotation = Rotation
anatomy-offset-mesial = Mesial offset
anatomy-offset-facial = Facial offset
anatomy-offset-occlusal = Occlusal offset
anatomy-min-thickness = Min thickness
anatomy-thickened = Thickened
anatomy-reset = Reset
anatomy-inner-step = Inner surface step
pontic-base-type = Base type
pontic-gingiva-clearance = Gingiva clearance
pontic-target-gap = Target gap
pontic-reset = Reset
contact-proximal = Proximal contact
contact-occlusal = Occlusal clearance
contact-adapt = Adapt
contact-adapt-tip = Adapt the crown to its neighbours and the antagonist
contact-outdated = Outdated — press Adapt
contact-mesial = Mesial contact
contact-distal = Distal contact
contact-min-occlusal = Min occlusal distance
contact-moved-area = Moved area
contact-no-neighbour = no neighbour
contact-no-antagonist = no antagonist
contact-no-antagonist-note = No opposing-jaw scan: occlusion is skipped
contact-review = Review
contact-map-ref = Map reference
contact-ref-all = All surfaces
contact-ref-antagonist = Antagonist
contact-ref-mesial = Mesial
contact-ref-distal = Distal
contact-anatomy-step = Anatomy step
export-stl = Export STL…
export-open-folder = Open folder
export-simplify = Simplify (max error 0.002 mm)
export-no-restorations = The case has no restorations.
export-status-written = Written
export-status-failed = Failed
export-status-ready = Ready
export-status-missing-crown = Missing crown
margin-hint = Click the top of the preparation
margin-manual-hint = Click 4–8 points along the finish line around the tooth. The line follows the edge between them.
margin-magnetic-hint = Click along the finish line: each segment snaps to the sharpest ridge. Hold Ctrl to suspend snapping.
margin-drag-guide-hint = Drag a point along the surface. Click the scan to add a guide point, or click the line to add a handle.
margin-drag-hint = Drag a point along the surface. Click the line to add a point; Delete removes one.
margin-length = Length
margin-waypoints =
    { $count ->
        [one] { $count } waypoint
       *[other] { $count } waypoints
    }
margin-guides =
    { $count ->
        [one] { $count } guide point
       *[other] { $count } guide points
    }
margin-magnetic-snap = Magnetic snap
margin-shift-line = Shift line
margin-magnetic-trace = Magnetic trace
margin-trace-hand = Trace by hand
margin-detect-again = Detect again
margin-clear = Clear
axis-needs-margin = Trace the margin first
inner-needs-axis = Set the insertion axis first
contact-no-crown = This tooth has no crown yet.

## Technical term tooltips (one plain sentence each)

term-margin-line-tip = The edge on the prepared tooth where the crown meets the tooth.
term-insertion-axis-tip = The straight direction the crown slides onto the prepared tooth.
term-undercut-tip = A recessed area of the preparation that would block the crown from seating along this axis.
term-draft-tip = The outward taper angle of the preparation walls along the insertion axis.
term-cement-gap-tip = The space left inside the crown for the dental cement.
term-seal-tip = The narrow band right at the margin that fits tightly to seal out fluids.
term-antagonist-tip = The opposing tooth that bites against this crown.
term-proximal-contact-tip = How tightly the crown touches the neighbouring teeth on each side.
term-occlusal-clearance-tip = The space between the biting surface of the crown and the opposing tooth.
