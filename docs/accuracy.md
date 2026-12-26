# Accuracy benchmark

`dentcraft-cli compare` measures how close a DentCraft crown is to a reference crown.

```sh
dentcraft-cli compare <ours.stl> <reference.stl> [--margin <points.txt>] [--out deviation.ply] [--json]
```

Both meshes are in millimetres, with Z as the occlusal axis (up). The crown is first moved onto
the reference with point-to-plane ICP, fitted on its inner surface and the lowest 15 % of its
height (the margin region), so a placement difference is not counted as an error.

It prints, in mm:

| Line | Meaning |
|---|---|
| alignment | rotation (degrees) and translation applied by ICP |
| surface deviation | mean distance ours to reference; max is the larger of both directions |
| margin deviation | distance from the reference margin points to our surface |
| inner (cement gap) | our inner-surface vertices to the reference inner surface |
| occlusal deviation | our outer surface in the top 30 % of the height, to the reference |
| min wall thickness | thinnest wall of each crown, measured from the inner to the outer surface, at inner surface points at least 1 mm from its margin line |

`--margin` is a text file with one `x y z` point per line (commas allowed, `#` comments), in the
reference's frame. Without it the margin is found on the reference mesh: its open rim (pinholes are
ignored), or on a closed crown the sharp edge where the inner surface turns into the outer one. On
a DentCraft crown that edge can be either side of the 0.08 mm cervical ledge.

A closed crown tapers to its ledge near the margin, so the wall thickness leaves out the 1 mm along
each crown's own margin line (found the same way, also with `--margin`). A thin spot inside that
band is not reported. When no margin line is found, for example on a solid without a cavity, with a
second opening (a screw channel) or with a rounded rim, the line prints `n/a` and the reason; the
JSON has it in `margin_note` and `min_wall_thickness_*_note`.

The coloured PLY (`--out`, default `deviation.ply`) is our aligned crown with per-vertex colour
(blue 0 mm, green 0.25 mm, red 0.5 mm or more) and a `deviation` property.

## Running it on the local reference set

Reference crowns and our results are patient or vendor data: keep them under `scratch/`
(gitignored) and never commit them or their outputs.

```sh
cargo run --release -p dentcraft-cli -- compare scratch/out/46-crown.stl scratch/reference/46.stl \
    --margin scratch/reference/46-margin.txt --out scratch/out/46-deviation.ply
```

Run it per tooth before and after a design change and compare the numbers.

Limits: except for the wall thickness of closed crowns, which uses the margin line, inner and outer
faces are told apart by their normal against the crown axis at the margin
plane, so crowns with strong undercuts can be misclassified; the margin metric measures to the
whole aligned surface, not only its boundary.
