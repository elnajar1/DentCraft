# Benchmark: design local case 16 (anterior 11, 21, 22) and compare with a reference design

Needs the `dentcraft-cli compare` command from task 24; if it is not on main yet, change nothing and say NOTHING-TO-DO (blocked on 24).

Local, never committed: `F:/Ai/DentCraft/scratch/cases/16-anterior-11-21-22/` holds `upper.ply`, `lower.ply` and `occlutrace-output/` with a reference design made in another CAD: `bridge_21_11.stl` (11 and 21 as one splinted piece), `crown_22.stl`, and print models with loose dies 11, 21, 22. The reference crowns are exported in their own local frame (centred at the origin), so `compare` must align them first (start from the prepared tooth position on the upper scan).

1. Run DentCraft headlessly on case 16 (find the CLI path that runs margin detection and design with defaults; teeth 11, 21, 22, zirconia) and export its crowns to `scratch/cases/16-anterior-11-21-22/dentcraft-output/` (never inside the repo tree tracked by git).
2. Compare each unit with the reference and write `scratch/cases/16-anterior-11-21-22/comparison.md`: per tooth, margin deviation, inner-surface deviation, occlusal/incisal deviation, min wall thickness of each, volume and size of each, and where DentCraft failed or fell back.
3. In the repo, change only what is needed for the CLI to run this end to end (with tests on synthetic data). Put no scan data, names or file paths of this case in the repo; in the PR summary give the numbers only.
