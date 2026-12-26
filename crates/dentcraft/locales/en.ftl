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
case-setup-intro = Choose the teeth and their restorations, the material, and the role of each scan.
case-setup-start = Start design
case-setup-start-tip = Go to the design
case-setup-close = Close
case-setup-close-tip = Close the case setup; the toolbar opens it again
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

## Scans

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

## Minimum thickness step

# $value is in millimetres, already formatted.
thickness-material-minimum = Material minimum: { $value } mm
thickness-override-tip = Raise this tooth's minimum above the material's. The crown is rebuilt to it.
thickness-param-reset-tip = Back to the material's minimum
thickness-measured = Min thickness
thickness-thickened-area = Thickened
thickness-pass = Meets the minimums: nothing was thickened
# $area in mm², $max in mm, both already formatted.
thickness-thickened-here = Thickened here: { $area } mm² by up to { $max } mm
thickness-no-crown = No crown for this tooth yet.
thickness-anatomy-step = Anatomy step
thickness-pontic = Pontic thickness is not measured yet.
thickness-reset = Reset to material
thickness-reset-tip = Use the material's minimum thicknesses for this tooth
thickness-show-map = Show thickness map
thickness-hide-map = Hide thickness map
thickness-map-tip = Colour the crowns by wall thickness against the required minimum

## Errors and next actions
# Each says what happened and what to do next.

error-no-margin-there = No margin line was found at that spot. Click closer to the finish line, or trace it by hand.
error-scan-unloaded = The scan is no longer in the scene. Import it again, then retry.
error-no-jaw-orient = There is no jaw scan to orient. Import an upper or lower jaw scan, then retry.
error-no-preparation = The preparation could not be found inside the margin. Check that the margin encloses the prepared tooth, or redraw it.
error-no-jaw-tooth = No jaw scan covers this tooth. Import the matching jaw scan, or set its role in Case setup.
error-scan-unusable = This scan could not be used ({ $reason }). Re-import it or try another scan.
