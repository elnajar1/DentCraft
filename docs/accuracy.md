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
| min wall thickness | thinnest wall of each crown, measured through the wall from the inner surface |

`--margin` is a text file with one `x y z` point per line (commas allowed, `#` comments), in the
reference's frame. Without it the open boundary of the reference mesh is used as its margin.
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

Limits: inner and outer faces are told apart by their normal against the crown axis at the margin
plane, so crowns with strong undercuts can be misclassified; the margin metric measures to the
whole aligned surface, not only its boundary.
