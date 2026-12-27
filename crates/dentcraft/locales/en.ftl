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
undo-tip = Undo { $action }  (Ctrl+Z)
undo-empty = Nothing to undo
redo-tip = Redo { $action }  (Ctrl+Y)
redo-empty = Nothing to redo
case-not-saved = Not saved yet
case-unsaved = Unsaved
theme-toggle-tip = Switch between dark and light theme
language-tip = Interface language
help-menu = Help
help-menu-tip = About DentCraft and updates
help-about = About DentCraft…
help-check-updates = Check for updates

## View menu and view names

view-label = View
view-tip = Camera view
view-custom = Custom
view-occlusal = Occlusal
view-facial = Facial
view-lingual = Lingual
view-left = Left
view-right = Right
view-bottom = Bottom
view-preset-tip = { $view } view  ({ $key })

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

## Dialogs, viewport and status bar

viewport-drop-title = Drop STL, PLY or OBJ scans here
viewport-drop-subtitle = Upper and lower jaws, bite registrations and pre-op scans
viewport-no-gpu = 3D view unavailable: no compatible GPU was found
toast-dismiss = Dismiss
discard-title = Discard unsaved changes?
discard-body-new = “{ $name }” has changes that are not saved. They will be lost by starting a new case.
discard-body-open = “{ $name }” has changes that are not saved. They will be lost by opening another case.
discard-confirm = Discard changes
discard-cancel = Keep editing
close-title = Save changes to “{ $name }” before closing?
close-body = The case has changes that are not saved. They will be lost if you close without saving.
close-dont-save = Don't save
recovery-title = DentCraft closed unexpectedly.
recovery-prompt = Restore your last unsaved case (saved { $time })?
recovery-restore = Restore
recovery-discard = Discard
action-ok = OK
status-hover-hint = Hover a scan to measure its position
status-frame-ms = frame { $ms } ms
status-objects =
    { $count ->
        [one] { $count } object
       *[other] { $count } objects
    }

## Toolbar, workspace and scene menus

toolbar-new-tip = New case: start a new, empty case
toolbar-open-tip = Open: a .dentcraft case and its scans
toolbar-save-to-tip = Save to { $path }
toolbar-save-tip = Save the case as a .dentcraft file
toolbar-import-tip = Import scans: add STL, PLY or OBJ files to the case
toolbar-case-setup-tip = Case setup: teeth and restorations, material and scans
toolbar-design = Design
toolbar-design-tip = Workflow steps and design tools
toolbar-tools = Tools
toolbar-tools-tip = Measuring, framing, colour maps and scan visibility
toolbar-maps = Maps
toolbar-maps-tip = Viewport colour maps: wall thickness, proximal contacts and occlusal clearance
design-back-tip = Re-open the previous step
design-next-tip = Complete this step
design-skip-tip = Leave this step out
design-skip-disabled = Only optional steps can be skipped
design-esc-leaves = Esc leaves
design-orient = Orient
design-orient-tip = Find the jaw's occlusal plane and midline
design-orient-disabled = The case has no Orientation step
design-margin = Margin
design-margin-tip = Trace the margin line on the current tooth
design-margin-disabled = No crown, coping, inlay, onlay or veneer in the case
design-axis-tip = Set the insertion axis of the current tooth
design-axis-disabled = The case has no Insertion axis step
design-inner-tip = Build the inner surface of the current tooth
design-inner-disabled = The case has no Inner surface step
design-anatomy-tip = Place and shape the crown of the current tooth
design-anatomy-disabled = The case has no Anatomy step
design-pontic-tip = Shape the pontic where it meets the gingiva
design-pontic-disabled = No pontic in the case
design-contacts = Contacts
design-contacts-tip = Adapt the crown to its neighbours and the antagonist
design-contacts-disabled = The case has no Occlusion & contacts step
design-export = Export STL
design-export-tip = Write the finished crowns as STL files
tools-measure = Measure
tools-measure-tip = Measure between two points on the scans  (Esc or Delete clears)
tools-fit-all = Fit all
tools-fit-all-tip = Fit the scene in view  (F outside the tooth steps, or double-click)
tools-fit-tooth = Fit tooth
tools-fit-tooth-tip = Frame the tooth being designed  (F)
tools-fit-tooth-disabled = Available in the per-tooth steps
tools-show-upper = Show upper jaw
tools-show-upper-tip = Show or hide the upper jaw scans
tools-show-upper-disabled = No upper jaw scan in the case
tools-show-lower = Show lower jaw
tools-show-lower-tip = Show or hide the lower jaw scans
tools-show-lower-disabled = No lower jaw scan in the case
maps-disabled = Available from the Anatomy step once a crown is built
map-thickness = Wall thickness
map-contacts = Proximal contacts
map-occlusion = Occlusal clearance
map-thickness-tip = Outer to inner crown wall thickness (below required minimum in red)
map-contacts-tip = Signed distance from the crown to mesial and distal neighbours
map-occlusion-tip = Signed occlusal clearance from the crown to the antagonist
map-hide = Hide colour map
map-hide-tip = Turn off the active colour map
map-status-computing = Computing colour map…
map-status-no-crown = No crown built yet
map-status-no-inner = Inner surface unavailable
map-status-no-neighbour = No neighbour surface near crown
map-status-no-antagonist = No opposing-jaw scan
map-min-range = Min { $min }–{ $max } mm
map-min-single = Min { $val } mm
map-min-tip = Red marks areas below required thickness (0.08 mm cervical ramp, { $wall } mm wall, { $occlusal } mm occlusal)
map-readout-thickness = Thickness { $value } mm
map-readout-thickness-tooth = { $tooth } · Thickness { $value } mm
map-readout-thickness-below = Thickness { $value } mm (< { $min } mm min)
map-readout-thickness-below-tooth = { $tooth } · Thickness { $value } mm (< { $min } mm min)
map-readout-thickness-none = Thickness —
map-readout-thickness-none-tooth = { $tooth } · Thickness —
map-readout-contact = Contact { $value } mm
map-readout-contact-tooth = { $tooth } · Contact { $value } mm
map-readout-no-neighbour = No neighbour
map-readout-no-neighbour-tooth = { $tooth } · No neighbour
map-readout-occlusion = Occlusion { $value } mm
map-readout-occlusion-tooth = { $tooth } · Occlusion { $value } mm
map-readout-no-antagonist = No antagonist
map-readout-no-antagonist-tooth = { $tooth } · No antagonist
workspace-switcher-tip = Workspace: { $title }. Change workspace
workspace-heading = WORKSPACE
workspace-footer = Every workspace works on the same case, scans and teeth; only the toolbar changes. Planned workspaces are on the roadmap.
workspace-status-current = Current
workspace-status-available = Available
workspace-status-planned = Planned
workspace-crown-bridge = Crown & Bridge
workspace-crown-bridge-desc = Crowns, bridges, inlays, onlays and veneers on prepared teeth
workspace-model-builder = Model Builder
workspace-model-builder-desc = Printable models with bases, dies and labels
workspace-implant = Implant
workspace-implant-desc = Custom abutments, screw-retained crowns and bars
workspace-splint = Splint
workspace-splint-desc = Night guards and occlusal splints
workspace-denture = Denture
workspace-denture-desc = Full and partial dentures
workspace-smile-design = Smile Design
workspace-smile-design-desc = Smile previews and mock-ups from photos
workspace-tabs-crown-bridge = File · Design · Tools · Views
expert-pin = Pin
expert-pin-tip = Keep the Expert strip open
context-fit-view = Fit view
context-fit-tooth = Fit current tooth
selection-count = { $count } selected
selection-fit = Fit selected
selection-hide = Hide selected
selection-clear = Clear selection
selection-edit-tooth = Edit tooth { $tooth }
selection-copy-settings = Copy settings from { $source } to { $count } selected teeth
selection-copy-settings-tip = Copy this step's settings, then review changed teeth with Next. Anatomy keeps each tooth's placement. Undo reverts the whole group.

## Objects panel

objects-title = Objects
objects-show-all = Show all
objects-show-all-tip = Show every object
objects-auto-hide = Hide opposite jaw from behind
objects-auto-hide-tip = Hide the opposite jaw while the view looks at it from behind
objects-empty = No scans yet. Import them or drop STL, PLY or OBJ files here.
objects-hidden = Hidden ({ $count })
objects-hide-group = Hide the group
objects-show-group = Show the group
objects-transparency-tip = Right-click for the group's transparency
objects-group-transparency = { $group } transparency
part-margins = Margins
part-inners = Inner surfaces
part-crowns = Crowns
part-margin-item = Margin { $tooth }
part-inner-item = Inner surface { $tooth }
part-crown-item = Crown { $tooth }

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
margin-busy-preparing = Preparing scan…
margin-busy-tracing = Tracing margin…
margin-fallback-note = Check this margin: it was found with a fallback search and may sit above the finish line.
margin-err-unusable = This scan can't be traced: it has no usable surface here. Check the scan, or load it again.
margin-err-guide = Couldn't include that guide point. Click closer to the finish line, or drag a handle.
margin-err-trace = Couldn't run the margin through these points. Move the handles onto the finish line, or click Detect again.
margin-bubble-section = Section · { $span } mm
margin-bubble-free = Free (Ctrl)
margin-bubble-snap = Snap
margin-magnetic-snap-tip = Snap each traced segment to the strongest curvature ridge nearby (hold Ctrl to suspend)
margin-cancel-tip = Drop the trace (Escape)
margin-magnetic-trace-tip = Trace segments that snap to the sharpest curvature ridge (hold Ctrl to suspend)
margin-trace-hand-tip = Click points along the finish line; the line follows the edge between them
margin-detect-again-tip = Propose the margin again from the last click
margin-clear-tip = Remove this tooth's margin
margin-nudge-down-tip = Move the whole margin down 0.05 mm (-)
margin-nudge-up-tip = Move the whole margin up 0.05 mm (+)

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
chip-hover = { $tooth } · { $kind }
chip-hover-margin-done = { $tooth } · { $kind } · margin done
chip-hover-axis-done = { $tooth } · { $kind } · axis set
chip-hover-inner-done = { $tooth } · { $kind } · inner surface built
chip-hover-anatomy-done = { $tooth } · { $kind } · crown built
chip-hover-contacts-done = { $tooth } · { $kind } · contacts done
chip-hover-done = { $tooth } · { $kind } · done
chip-hover-needs-trace = { $tooth } · { $kind } · needs your trace
step-apply-other-teeth = Apply to { $count } other teeth
step-apply-other-teeth-tip = Copy { $what } from the current tooth, then review changed teeth with Next. Undo reverts the whole group.
step-params-inner = inner-surface settings
step-params-anatomy = anatomy shape (keeping each tooth's placement)
step-params-pontic = pontic base settings
step-params-contacts = contact targets
step-params-default = settings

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
step-title-sculpt = Sculpt
step-title-connectors = Connectors
step-title-thickness = Minimum thickness
step-title-finish = Finish & export

step-summary-scans = Load the jaw, antagonist and bite scans and give each its role.
step-summary-orient = Set the occlusal plane and midline so every view lines up.
step-summary-margin = Trace the preparation margin on each die.
step-summary-axis = Pick the path of insertion and check for undercuts.
step-summary-inner = Build the fitting surface with the cement gap and margin seal.
step-summary-anatomy = Place a tooth shape and fit it to the gap and neighbours.
step-summary-pontic = Shape the pontic where it meets the gingiva.
step-summary-occlusion = Adjust contacts against the antagonist and neighbours.
step-summary-sculpt = Refine the shape with freeform tools.
step-summary-connectors = Size and place the connectors between bridge units.
step-summary-thickness = Check and fix the material's minimum thickness.
step-summary-finish = Merge, check the result is watertight and export it.

## Step controls

orient-auto = Auto orient
orient-auto-tip = Find the occlusal plane and midline from the jaw scan
orient-reset = Reset
orient-reset-tip = Remove the orientation
orient-busy = Finding the occlusal plane…
orient-hint-framed = Blue arrow: biting direction. Red arrow: towards the front teeth.
orient-hint-unframed = Find the occlusal plane and midline of the jaw so every view lines up.
orient-estimated-note = Front of the arch estimated — check the view and use Reset if it is wrong
axis-tilt = Tilt from occlusal
axis-undercut-area = Undercut area
axis-min-draft = Min draft
axis-clear-note = No undercuts inside the margin — ready to continue.
axis-drag-hint = Drag the arrow tip to tilt the axis.
axis-best = Best axis
axis-best-tip = Find the axis with the least undercut and the most draft
axis-from-view = From view
axis-from-view-tip = Insert along the direction you are looking from
axis-margin-step = Margin step
axis-busy-prep = Finding the preparation…
axis-busy-undercuts = Mapping undercuts…
axis-bridge-common = One axis for bridge ({ $count } abutments)
axis-bridge-common-tip = Share one insertion axis across all abutments (uncheck for 5-axis milling or printing)
axis-undercut-legend = Undercut 0 – { $max } mm
inner-cement-gap = Cement gap
inner-seal-gap = Seal gap
inner-seal-width = Seal width
inner-transition-width = Transition width
inner-param-overridden = • { $param }
inner-reset-param-tip = Reset { $param } to material default
inner-reset = Reset to material
inner-reset-tip = Use the material's cement gap and seal
inner-section = Section
inner-section-tip = Cut the view through the preparation along the axis
inner-axis-step = Insertion axis step
inner-axis-step-tip = Open the Insertion axis step on this tooth
inner-busy = Computing inner surface…
anatomy-width = Width (MD)
anatomy-depth = Depth (BL)
anatomy-height = Height
anatomy-cusp-height = Cusp height
anatomy-wear = Wear
anatomy-rotation = Rotation
anatomy-offset-mesial = Mesial offset
anatomy-offset-facial = Facial offset
anatomy-offset-occlusal = Occlusal offset
anatomy-dir-distal = Distal
anatomy-dir-mesial = Mesial
anatomy-dir-lingual = Lingual
anatomy-dir-facial = Facial
anatomy-dir-cervical = Cervical
anatomy-dir-occlusal = Occlusal
anatomy-nudge-tip = { $direction } { $step } mm
anatomy-min-thickness = Min thickness
anatomy-thickened = Thickened
anatomy-reset = Reset
anatomy-reset-tip = Back to the library shape and the automatic placement
anatomy-inner-step = Inner surface step
anatomy-inner-step-tip = Open the Inner surface step on this tooth
anatomy-busy = Building crown…
anatomy-crowns-from = Crowns from: { $library }
anatomy-pontic-note = Pontics arrive with bridges
pontic-base-type = Base type
pontic-kind-ovate = Ovate
pontic-kind-ridge-lap = Modified ridge-lap
pontic-kind-sanitary = Sanitary
pontic-hint-ovate = Convex underside seating gently onto the ridge.
pontic-hint-ridge-lap = Contacts the facial ridge slope; relieved lingually for flossing.
pontic-hint-sanitary = Hygienic ~2 mm gap above the ridge for cleansability.
pontic-gingiva-clearance = Gingiva clearance
pontic-clearance-tip = Signed distance to the gingiva: negative presses slightly into tissue, positive leaves a gap
pontic-target-gap = Target gap
pontic-underside-mean = Underside mean
pontic-contact-mean = Contact mean
pontic-min-distance = Min distance
pontic-shortfall = Shortfall: { $amount } mm below target
pontic-reset = Reset
pontic-reset-tip = Back to default pontic base type and 0.00 mm clearance
pontic-needs-jaw-scan = Load a jaw scan for this arch to shape the pontic base.
pontic-busy = Shaping pontic base…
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
contact-review-value = Review · { $value }
contact-review-tip = The measured distance is outside the selected target. Inspect this surface in the distance map.
contact-map-ref = Map reference
contact-ref-all = All surfaces
contact-ref-antagonist = Antagonist
contact-ref-mesial = Mesial
contact-ref-distal = Distal
contact-anatomy-step = Anatomy step
contact-thin-warning = Occlusion needs a thinner crown than the material allows — reduce the antagonist contact or adjust the prep
contact-fold-note = Contact adaptation would fold the crown — keeping the original crown; inspect the distance map.
contact-no-reference = No reference surface near this crown
contact-distance-legend = Distance { $min } – { $max } mm
contacts-busy-adapting = Adapting crown…
contacts-busy-measuring = Measuring distances…
connectors-busy = Measuring…
connectors-material-min = Material minimum
connectors-empty = No connectors defined in this case.
connectors-row-title = Connector { $a }–{ $b }
connectors-min-area = Min area
connectors-min-area-value = (min { $area } mm²)
connector-status-ok = OK
connector-status-marginal = Marginal
connector-status-too-small = Too small
connector-status-pending = Pending
connector-status-unavailable = Unavailable
connector-status-error = Error
connector-raise-note = Below minimum — raise the connector size to increase its cross-section area.
connector-marginal-note = Close to the material minimum — consider raising the connector size.
connector-red-summary = One or more connectors are below the material minimum. Raise the connector size to fix; you can still continue.
connector-pontic-unavailable-both = Pontic geometry for units { $a } and { $b } is not available yet.
connector-pontic-unavailable-one = Pontic geometry for unit { $tooth } is not available yet.
connector-pontic-unavailable-build = Pontic geometry for unit { $pontic } is not available yet; build unit { $other } first.
connector-pending-both = Build units { $a } and { $b } first to measure.
connector-pending-one = Build unit { $tooth } first to measure.
export-stl = Export STL…
export-stl-tip = Choose a folder and write one STL per crown
export-stl-disabled = No crown is built yet
export-zip = Export ZIP…
export-zip-tip = Save per-unit STLs and open JSON metadata into one ZIP archive
export-multi-zip = Multi-case ZIP…
export-multi-zip-tip = Bundle one or more ready .dentcraft cases into a single ZIP archive
export-open-folder = Open folder
export-open-folder-tip = Show the files in the file browser
export-simplify = Simplify (max error 0.002 mm)
export-simplify-tip = Fewer triangles; the margin stays exactly where it is
export-axis-z = Align insertion axis to +Z (CAM)
export-axis-z-tip = Rotate exported meshes so the insertion axis is +Z (0, 0, 1) for CAM
export-warning = Warning: { $warning }
export-open-case-left-out = The open case's own file was left out: the open case is already in the ZIP
export-no-restorations = The case has no restorations.
export-status-written = Written
export-status-failed = Failed
export-status-ready = Ready
export-status-missing-crown = Missing crown
export-row-title = { $tooth } { $kind }
export-crown-info = { $triangles } triangles · min { $thickness } mm
export-crown-written = { $triangles } triangles written · { $size }
export-anatomy-tip = Build this tooth's crown in the Anatomy step
export-starting = Starting export…
export-simplifying = Simplifying { $tooth }… { $current }/{ $total }
export-writing = Writing { $tooth }… { $current }/{ $total }
export-preparing-cases = Preparing cases…
export-preparing-case = Preparing { $name }…
export-building-case = Building { $name }… { $current }/{ $total }
export-packaging-zip = Packaging ZIP…
export-writing-zip = Writing ZIP…
export-simplify-failed = Simplify failed: { $reason }
export-write-failed = Write failed: { $reason }
export-zip-failed = ZIP export failed: { $reason }
export-summary =
    { $files ->
        [one] Wrote { $files } file, { $size }
       *[other] Wrote { $files } files, { $size }
    }
export-summary-failed =
    { $files ->
        [one] Wrote { $files } file, { $size } · { $failed } failed
       *[other] Wrote { $files } files, { $size } · { $failed } failed
    }
export-zip-summary =
    { $files ->
        [one] Wrote { $name } ({ $files } mesh, { $size })
       *[other] Wrote { $name } ({ $files } meshes, { $size })
    }
export-zip-summary-failed =
    { $files ->
        [one] Wrote { $name } ({ $files } mesh, { $size }) · { $failed } failed
       *[other] Wrote { $name } ({ $files } meshes, { $size }) · { $failed } failed
    }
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
