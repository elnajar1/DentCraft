# DentCraft MCP Server (`dentcraft-mcp`)

DentCraft ships an embedded **Model Context Protocol (MCP)** server built with the official Rust
MCP SDK (`rmcp`, Apache-2.0) so any MCP-capable AI agent — including **Claude Desktop**,
**Antigravity**, and **Codex** — can open cases, trace margins, tune material-clamped parameters,
design crowns, measure geometry, export STLs and capture offscreen 3D screenshots.

## Starting the server

The server runs over standard input/output (**stdio** transport):

```sh
dentcraft-cli mcp
```

Standard output is reserved strictly for JSON-RPC frames; diagnostic errors go to standard error.
To use a local tooth library by default, set `DENTCRAFT_TOOTH_LIBRARY` in the server environment
or pass `tooth_library` to `open_case`.

> Future enhancement: exposing the same MCP server from a running desktop `dentcraft` session so
> technicians can watch agent actions live in the viewport.

## Units and conventions

- **Lengths and coordinates**: millimetres (`mm`), in the scan's coordinate frame.
- **Areas**: square millimetres (`mm2`).
- **Volumes**: cubic millimetres (`mm3`).
- **Angles**: degrees (`deg`).
- **Tooth codes**: FDI two-digit notation (`11`–`18`, `21`–`28`, `31`–`38`, `41`–`48`).
- Every tool returns structured JSON. Errors return an MCP tool error payload `{"error": "..."}`.

## Available tools

| Tool | Purpose | Key inputs |
|---|---|---|
| `open_case` | Open a `.dentcraft` file or build a new case from scan meshes and an FDI tooth chart | `case_file`, `name`, `material`, `scans[]`, `units[]`, `connectors[]`, `tooth_library` |
| `case_info` | Inspect active case state, material limits, loaded scans, unit design flags and validation issues | *(none)* |
| `list_steps` | Return the ordered `dentcraft-workflow` step plan and status per step | *(none)* |
| `detect_margin` | Automatically detect a tooth's closed preparation margin from a 3D seed point | `tooth`, `seed_mm`, `axis` (optional) |
| `set_margin_points` | Trace (`"trace"`) or directly snap (`"follow"`) an explicit closed loop of margin points | `tooth`, `points_mm[]`, `mode` (optional) |
| `set_parameter` | Update cement gap, seal band, thickness, contacts, anatomy factors or material preset (clamped to material ranges) | `tooth`, `parameter`, `value` / `string_value` |
| `design_crown` | Run insertion axis, inner surface, library/parametric crown build and optional contact adaptation | `tooth`, `insertion_axis` (optional), `prep_seed_mm` (optional), `adapt_contacts` (optional), `grid_step_mm` (optional) |
| `design_bridge` | Design one connected bridge end to end: common insertion axis, abutment crowns, pontics with shaped bases and the connector area check (see [Bridges and pontics](#bridges-and-pontics)) | `teeth[]`, `common_axis`, `insertion_axis`, `adapt_contacts`, `grid_step_mm` (all optional) |
| `measure` | Measure size, area, volume, watertight status, boundary loops, non-manifold edges, min wall thickness and connector limits | `target` (`crown`/`inner_surface`/`scan`/`file`), `tooth`, `scan_role`, `path` |
| `export_stl` | Write a designed crown, inner surface or scan to `.stl` (or `.ply`/`.obj`) | `path`, `tooth`, `target` |
| `screenshot` | Render the scene (scans, margins, crowns) to a PNG image via `dentcraft-render` | `output_path`, `view`, `width`, `height`, `theme`, `focus_tooth` |

### Supported `set_parameter` names and ranges

| Parameter | Allowed range | Unit |
|---|---|---|
| `cement_gap` | `0.0` – `0.2` | `mm` |
| `seal_gap` | `0.0` – `0.1` | `mm` |
| `seal_width` / `margin_seal_width` | `0.0` – `2.0` | `mm` |
| `transition_width` | `0.0` – `2.0` | `mm` |
| `min_occlusal_thickness` | `material.min_occlusal_thickness` – `3.0` | `mm` |
| `min_wall_thickness` | `material.min_wall_thickness` – `3.0` | `mm` |
| `margin_thickness` | `0.04` – `min(min_wall, min_occlusal)` | `mm` |
| `proximal_contact` | `-0.2` – `+0.3` | `mm` |
| `occlusal_clearance` | `-0.2` – `+0.3` | `mm` |
| `mesiodistal`, `buccolingual`, `height` | `0.5` – `2.0` | factor |
| `cusp_height` | `0.3` – `2.0` | factor |
| `wear` | `0.0` – `1.0` | factor |
| `rotation_deg` | `-90.0` – `+90.0` | `deg` |
| `material` | `zirconia` (3Y), `zirconia_4y`, `zirconia_5y`, `lithium_disilicate`, `printed_resin`, `pmma`, `wax` | preset |
| `pontic_base` (pontic units, `string_value`) | `ovate`, `modified_ridge_lap` (default), `sanitary` | preset |
| `pontic_clearance` (pontic units) | `-0.3` – `+0.5` (negative presses into the tissue; added to the 2 mm gap of a sanitary base) | `mm` |

## Bridges and pontics

The bridge workflow of the app, driven headlessly:

1. **Units and connectors** — `open_case` with `units` (`crown` abutments and `pontic` units) and
   `connectors`. A pontic connects itself to adjacent crown, coping and pontic units. Each pair in
   `connectors` goes through the same check as the app: the two teeth must be adjacent in one arch
   and both must be crown, coping or pontic units, otherwise `open_case` fails with the reason and
   no case is opened.
2. **Margins** — `detect_margin` or `set_margin_points` on every crown abutment.
3. **Pontic base** — optionally `set_parameter` `pontic_base` and `pontic_clearance` on each pontic.
4. **`design_bridge`** — for one connected bridge (`teeth`, or the case's first bridge):
   - finds one **common insertion axis** over all crown abutments (the best low-undercut axis, or
     `insertion_axis` used as given; `common_axis: false` designs each abutment as `design_crown`
     does, on its stored axis or its own best axis);
   - designs each **abutment crown** on that axis, as `design_crown` does;
   - places each **pontic** in its gap between its neighbours and shapes its base against the
     gingiva under it at the chosen clearance;
   - measures every **connector**'s minimum cross-section against the material minimum
     (`status` `ok`, `marginal` within 10 % above it, `below_minimum`, or `error`).

   The result lists `common_axis` (axis, undercut area, draft, margin overhang, tilt), `units`
   (size, volume, and for pontics the measured `pontic_base` clearance) and `connector_checks`.
   Its `status` is `designed`, `connector_below_minimum` or `connector_error`; a connector below
   the minimum is reported, not refused, as in the app.
5. **Export** — `measure` and `export_stl` with `target: "crown"` work on every unit, pontics
   included. A single merged bridge STL is not available over MCP yet.

Bridge abutments other than crowns (copings) are refused by `design_bridge` with a clear error.

## Client configuration

Build `dentcraft-cli` in release mode first:

```sh
cargo build --release -p dentcraft-cli
```

### Claude Desktop (`claude_desktop_config.json`)

```json
{
  "mcpServers": {
    "dentcraft": {
      "command": "/path/to/dentcraft-cli",
      "args": ["mcp"],
      "env": {
        "DENTCRAFT_TOOTH_LIBRARY": "/path/to/your/tooth-library"
      }
    }
  }
}
```

### Antigravity (`~/.gemini/config/mcp_config.json`)

```json
{
  "mcpServers": {
    "dentcraft": {
      "command": "/path/to/dentcraft-cli",
      "args": ["mcp"],
      "env": {
        "DENTCRAFT_TOOTH_LIBRARY": "/path/to/your/tooth-library"
      }
    }
  }
}
```

On Windows, use the full path to `dentcraft-cli.exe` (with escaped backslashes `\\` in JSON).
Remove the `env` block if you want to use DentCraft's built-in parametric tooth library only.
