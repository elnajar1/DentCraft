# DentCraft Design Report (`report.json` & `report.html`)

DentCraft writes a machine-readable `report.json` and a self-contained `report.html` (inline CSS,
no external assets or network requests) beside exported restorations.

## Generating a report

### Command line (`dentcraft-cli`)

```sh
dentcraft-cli report path/to/case.dentcraft
dentcraft-cli report path/to/case.dentcraft --out path/to/export-dir
dentcraft-cli report path/to/case.dentcraft --out path/to/out --export-dir path/to/stls
```

- `--out <DIR>` / `-o <DIR>`: directory for `report.json` and `report.html` (defaults to the
  `.dentcraft` file's folder).
- `--export-dir <DIR>`: directory containing exported unit STL meshes to inspect for mesh
  statistics and mesh quality checks (defaults to `--out`, then the case's folder).
- `--patient <NAME>`: optional patient name to include in the report. Omitted unless explicitly
  supplied.

For each unit, the CLI looks for `<sanitized-case>_<FDI>_<kind>.stl` (matching the desktop export
name), then `<FDI>_<kind>.stl`. When a mesh is found and loads cleanly, mesh statistics and
mesh/margin quality checks are computed automatically; if a matching mesh cannot be loaded, the
report is still written without that unit's mesh statistics and records a `mesh_load` note.

### Desktop application (`dentcraft`)

- **File → Save design report…** opens a folder picker (defaulting to the last export folder, or
  the open `.dentcraft` case's folder) and writes `report.json` and `report.html` with live mesh
  statistics, crown thickness checks and contact adaptation results. An exported STL in the target
  folder is referenced only when it was written from the unit's current crown; after a design edit,
  the report uses the live crown without a stale file reference.

## Privacy

- `case_id` uses the case name typed by the user, falling back to the `.dentcraft` file stem when
  the name is empty or `"Untitled case"`, or `"untitled-case"` otherwise.
- `patient_name` is **omitted** from both `report.json` and `report.html` unless explicitly
  supplied by the user.
- Free-text case notes (`case.notes`) are **omitted** so private identifiers in notes are not
  exported.
- Local directory paths are never embedded; exported meshes are recorded by basename only.

## Units and conventions

- Lengths and coordinates: millimetres (`mm`).
- Areas: square millimetres (`mm2`).
- Volumes: cubic millimetres (`mm3`).
- Angles: degrees (`deg`).
- Tooth codes: FDI two-digit integers (`11`–`18`, `21`–`28`, `31`–`38`, `41`–`48`).
- Timestamps: UTC ISO 8601 (`YYYY-MM-DDTHH:MM:SSZ`).

## JSON Schema (`schema_version: 1`)

### Root object (`DesignReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `format` | `string` | yes | Always `"dentcraft-design-report"`. |
| `schema_version` | `integer` | yes | Schema version (`1`). Readers reject versions newer than supported. |
| `case_id` | `string` | yes | Case identifier (never an invented patient name). |
| `patient_name` | `string` | no | Present only when explicitly supplied by the user. |
| `generated_at` | `string` | yes | UTC generation timestamp (`YYYY-MM-DDTHH:MM:SSZ`). |
| `dentcraft_version` | `string` | yes | DentCraft version string (e.g. `"0.2.1"`). |
| `jaw_frame` | `JawFrame` | no | Oriented jaw frame (`origin`, `occlusal`, `forward`, optional `upper`), omitted if not set. |
| `material` | `MaterialReport` | yes | Case-level material and design limits. |
| `connectors` | `ConnectorReport[]` | no | Bridge connectors ordered along the arch; omitted when empty. |
| `case_issues` | `string[]` | no | Validation messages from `Case::validate()`; omitted when empty. |
| `units` | `UnitReport[]` | yes | Per-unit entries ordered along the arch (upper right → left, then lower right → left). |

### `MaterialReport`

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | Material name (e.g. `"Zirconia (monolithic)"`). |
| `cement_gap_mm` | `number` | yes | Default cement gap (`mm`). |
| `cement_gap_range_mm` | `[number, number]` | yes | Allowed `[min, max]` cement gap range (`mm`). |
| `margin_seal_width_mm` | `number` | yes | Default margin seal width (`mm`). |
| `margin_seal_width_range_mm` | `[number, number]` | yes | Allowed `[min, max]` seal width range (`mm`). |
| `min_occlusal_thickness_mm` | `number` | yes | Minimum occlusal thickness (`mm`). |
| `min_wall_thickness_mm` | `number` | yes | Minimum axial wall thickness (`mm`). |
| `min_connector_area_mm2` | `number` | yes | Minimum bridge connector cross-section area (`mm2`). |
| `tool_diameter_mm` | `number` | no | Milling bur compensation diameter (`mm`); omitted for printed/cast materials. |

### `ConnectorReport`

| Field | Type | Required | Description |
|---|---|---|---|
| `a` | `integer` | yes | First connected tooth (FDI). |
| `b` | `integer` | yes | Second connected tooth (FDI). |
| `min_area_mm2` | `number` | yes | Material minimum connector area (`mm2`). |
| `measured_area_mm2` | `number` | no | Measured cross-section area (`mm2`), when available. |

### `UnitReport`

| Field | Type | Required | Description |
|---|---|---|---|
| `tooth` | `integer` | yes | FDI tooth number (`11`–`48`). |
| `kind` | `string` | yes | `"crown"`, `"coping"`, `"inlay"`, `"onlay"`, `"veneer"`, or `"pontic"`. |
| `material` | `MaterialReport` | yes | Material limits applied to this unit. |
| `connected_to` | `integer[]` | no | Connected neighbouring FDI teeth; omitted for single units. |
| `parameters` | `UnitParameters` | yes | Every effective design parameter for this unit. |
| `quality_checks` | `QualityReport` | no | Aggregated quality checks, omitted when unavailable. |
| `mesh` | `MeshStats` | no | Geometry and file statistics of the unit's mesh, omitted when unavailable. |

### `UnitParameters`

- **`margin`** (`MarginParameters`):
  - `defined` (`boolean`): whether a margin line is stored on the tooth.
  - `point_count` (`integer`): number of margin polyline vertices.
  - `length_mm` (`number`, optional): closed margin perimeter in `mm`.
- **`insertion_axis`** (`InsertionAxisParameters`):
  - `direction` (`[number, number, number]`, optional): unit insertion direction in scan coordinates.
  - `tilt_from_occlusal_deg` (`number`, optional): angle between insertion axis and jaw occlusal direction (`deg`), when `jaw_frame` is set.
- **`inner_surface`** (`InnerSurfaceParameters`):
  - `cement_gap_mm` (`number`), `cement_gap_overridden` (`boolean`)
  - `seal_gap_mm` (`number`), `seal_gap_overridden` (`boolean`)
  - `seal_width_mm` (`number`), `seal_width_overridden` (`boolean`)
  - `transition_width_mm` (`number`), `transition_width_overridden` (`boolean`)
- **`thickness`** (`ThicknessParameters`):
  - `min_occlusal_mm` (`number`): effective minimum occlusal thickness.
  - `min_wall_mm` (`number`): effective minimum axial wall thickness.
  - `margin_thickness_mm` (`number`): cervical ledge thickness (`0.08` mm default).
  - `thickness_ramp_mm` (`number`): smooth ramp distance from ledge to full thickness (`1.0` mm default).
- **`anatomy`** (`AnatomyParameters`):
  - `mesiodistal_scale` (`number`): mesiodistal width scale factor (`1.0` = 100%).
  - `buccolingual_scale` (`number`): buccolingual depth scale factor (`1.0` = 100%).
  - `height_scale` (`number`): occlusocervical height scale factor (`1.0` = 100%).
  - `cusp_height_scale` (`number`): cusp height scale factor (`1.0` = 100%).
  - `wear` (`number`): occlusal wear factor (`0.0`–`1.0`).
  - `rotation_deg` (`number`): rotation about insertion axis (`deg`).
  - `offset_mm` (`[number, number, number]`): translation `[mesial, facial, occlusal]` (`mm`).
  - `library` (`string`, optional): tooth library label when known (e.g. `"DentCraft parametric"`).
- **`contacts`** (`ContactParameters`):
  - `proximal_contact_mm` (`number`): proximal contact target (`mm`; negative = light contact).
  - `occlusal_clearance_mm` (`number`): occlusal clearance target against antagonist (`mm`).

### `QualityReport` and `QualityCheck`

`QualityReport` contains:

- `status`: overall status (`"pass"`, `"warn"`, `"fail"`, or `"not_checked"`), taking the highest severity among `checks` (`fail > warn > pass > not_checked`).
- `checks`: array of `QualityCheck` objects:
  - `id` (`string`): stable check identifier.
  - `name` (`string`): human-readable check name.
  - `status` (`string`): `"pass"`, `"warn"`, `"fail"`, or `"not_checked"`.
  - `measured` (`number`, optional): measured numeric quantity.
  - `limit` (`number`, optional): threshold or target value.
  - `unit` (`string`, optional): unit string (`"mm"`, `"mm3"`, `"edges"`, etc.).
  - `detail` (`string`): concise explanation.

Standard check IDs:

| Check ID | Meaning |
|---|---|
| `watertight` | Mesh is closed with zero boundary loops. |
| `manifold` | Zero non-manifold edges. |
| `orientation` | Consistent triangle winding across shared edges. |
| `positive_volume` | Closed mesh has strictly positive enclosed volume. |
| `components` | Restoration is a single connected shell. |
| `margin_fit` | Maximum distance from stored margin polyline to the restoration mesh (`<= 0.05 mm` pass, `<= 0.12 mm` warn). |
| `min_thickness` | Minimum outer-cap clearance against the cervical ledge limit (`0.08 mm`). |
| `contacts_thickness` | Contact adaptation preserved material minimum thickness. |
| `proximal_contact_mesial` | Measured mesial contact distance vs target. |
| `proximal_contact_distal` | Measured distal contact distance vs target. |
| `occlusal_contact` | Measured occlusal distance vs target clearance. |
| `mesh_load` | Recorded as `not_checked` when a matching exported mesh could not be loaded (report is still written without mesh stats for that unit). |

### `MeshStats`

| Field | Type | Required | Description |
|---|---|---|---|
| `file` | `string` | no | Exported mesh basename (no directory path). |
| `triangles` | `integer` | yes | Triangle count. |
| `vertices` | `integer` | yes | Vertex count. |
| `bounds_min_mm` | `[number, number, number]` | no | Bounding box minimum corner (`mm`). |
| `bounds_max_mm` | `[number, number, number]` | no | Bounding box maximum corner (`mm`). |
| `size_mm` | `[number, number, number]` | no | Bounding box extent `[X, Y, Z]` (`mm`). |
| `surface_area_mm2` | `number` | yes | Total triangle surface area (`mm2`). |
| `volume_mm3` | `number` | no | Enclosed volume (`mm3`), present when `closed` is `true`. |
| `closed` | `boolean` | yes | Whether every edge is shared by exactly two triangles. |
| `components` | `integer` | yes | Connected component count. |
| `boundary_loops` | `integer` | yes | Open boundary loop count. |
| `non_manifold_edges` | `integer` | yes | Edges shared by more than two triangles. |
| `consistently_oriented` | `boolean` | yes | Whether all neighbouring triangles wind consistently. |
| `file_bytes` | `integer` | no | Exported file size in bytes, when written to disk. |

## Example `report.json`

```json
{
  "format": "dentcraft-design-report",
  "schema_version": 1,
  "case_id": "CASE-2026-042",
  "generated_at": "2026-12-16T21:00:00Z",
  "dentcraft_version": "0.2.1",
  "material": {
    "name": "Zirconia (monolithic)",
    "cement_gap_mm": 0.05,
    "cement_gap_range_mm": [0.02, 0.15],
    "margin_seal_width_mm": 0.8,
    "margin_seal_width_range_mm": [0.2, 2.0],
    "min_occlusal_thickness_mm": 0.7,
    "min_wall_thickness_mm": 0.5,
    "min_connector_area_mm2": 9.0,
    "tool_diameter_mm": 1.2
  },
  "units": [
    {
      "tooth": 36,
      "kind": "crown",
      "material": {
        "name": "Zirconia (monolithic)",
        "cement_gap_mm": 0.05,
        "cement_gap_range_mm": [0.02, 0.15],
        "margin_seal_width_mm": 0.8,
        "margin_seal_width_range_mm": [0.2, 2.0],
        "min_occlusal_thickness_mm": 0.7,
        "min_wall_thickness_mm": 0.5,
        "min_connector_area_mm2": 9.0,
        "tool_diameter_mm": 1.2
      },
      "parameters": {
        "margin": {
          "defined": true,
          "point_count": 96,
          "length_mm": 28.4
        },
        "insertion_axis": {
          "direction": [0.0, 0.0, 1.0],
          "tilt_from_occlusal_deg": 0.0
        },
        "inner_surface": {
          "cement_gap_mm": 0.06,
          "cement_gap_overridden": true,
          "seal_gap_mm": 0.0,
          "seal_gap_overridden": false,
          "seal_width_mm": 0.8,
          "seal_width_overridden": false,
          "transition_width_mm": 0.5,
          "transition_width_overridden": false
        },
        "thickness": {
          "min_occlusal_mm": 0.7,
          "min_wall_mm": 0.5,
          "margin_thickness_mm": 0.08,
          "thickness_ramp_mm": 1.0
        },
        "anatomy": {
          "mesiodistal_scale": 1.0,
          "buccolingual_scale": 1.0,
          "height_scale": 1.0,
          "cusp_height_scale": 1.0,
          "wear": 0.0,
          "rotation_deg": 0.0,
          "offset_mm": [0.0, 0.0, 0.0],
          "library": "DentCraft parametric"
        },
        "contacts": {
          "proximal_contact_mm": -0.02,
          "occlusal_clearance_mm": 0.0
        }
      },
      "quality_checks": {
        "status": "pass",
        "checks": [
          {
            "id": "watertight",
            "name": "Watertight mesh",
            "status": "pass",
            "measured": 0.0,
            "limit": 0.0,
            "unit": "boundary loops",
            "detail": "Mesh is closed with no open boundary loops."
          }
        ]
      },
      "mesh": {
        "file": "CASE-2026-042_36_crown.stl",
        "triangles": 12400,
        "vertices": 6202,
        "bounds_min_mm": [-4.0, -4.5, 0.0],
        "bounds_max_mm": [4.2, 4.7, 7.8],
        "size_mm": [8.2, 9.2, 7.8],
        "surface_area_mm2": 285.4,
        "volume_mm3": 196.75,
        "closed": true,
        "components": 1,
        "boundary_loops": 0,
        "non_manifold_edges": 0,
        "consistently_oriented": true,
        "file_bytes": 620084
      }
    }
  ]
}
```
