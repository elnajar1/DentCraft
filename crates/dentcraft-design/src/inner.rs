//! A constrained height-field intaglio surface, with exact margin positions.

use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap, VecDeque},
};

use dentcraft_mesh::{Bvh, TriMesh};
use glam::{DVec2, DVec3};
use rayon::prelude::*;
use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

use crate::{
    DesignError,
    geometry::{Frame, Region, unit_axis},
    polygon::Polygon,
};

/// Zone classification of a preparation point for cement-gap colouring and offsetting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapZone {
    /// Inside the no-gap (margin seal) zone.
    NoGap,
    /// Inside the cement-gap zone.
    Gap,
}

/// One circular brush edit on the preparation surface, in millimetres (scan coordinates).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GapZoneEdit {
    pub center: DVec3,
    pub radius: f64,
    /// `true` sets the area to [`GapZone::Gap`]; `false` sets it to [`GapZone::NoGap`].
    pub with_gap: bool,
}

/// Per-vertex gap / no-gap zone classification on the preparation region.
#[derive(Clone, Debug)]
pub struct GapZoneMap {
    /// Original mesh vertex indices belonging to the preparation region, sorted ascending.
    pub vertices: Vec<u32>,
    /// Zone of each vertex in `vertices`, after applying brush edits in order.
    pub zones: Vec<GapZone>,
    /// Geodesic surface distance (mm) from the margin line for each vertex in `vertices`.
    pub distances: Vec<f64>,
}

/// Cement spacing, tool compensation, gap-zone edits and sampling, all in millimetres.
/// Gaps, widths and `tool_diameter` must be finite and nonnegative; `grid_step` must be
/// in (0, 0.1] mm.
#[derive(Clone, Debug)]
pub struct InnerSurfaceParams {
    /// Full cement gap away from the margin.
    pub cement_gap: f64,
    /// Gap within the seal band; the exact boundary itself always remains on the input margin.
    pub seal_gap: f64,
    /// Width of the seal band along the blocked-out die surface from the margin.
    pub margin_seal_width: f64,
    /// Surface distance of the smoothstep blend; zero gives a step.
    pub transition_width: f64,
    /// Projected grid spacing and axial refinement spacing, at most 0.1 mm.
    pub grid_step: f64,
    /// Horizontal scan-noise tolerance used to reject an unseatable margin: an overhang
    /// this shallow is within intraoral scan noise and milling tolerance.
    pub min_undercut_depth: f64,
    /// Milling bur diameter for tool compensation in millimetres (`0.0` disables compensation).
    /// When positive, inner concavities narrower than this diameter are opened so a sphere of
    /// radius `tool_diameter / 2` fits inside the intaglio everywhere.
    pub tool_diameter: f64,
    /// Optional brush-painted overrides of the gap / no-gap zones on the die, applied in order.
    pub gap_zones: Vec<GapZoneEdit>,
}

impl Default for InnerSurfaceParams {
    fn default() -> Self {
        Self {
            cement_gap: 0.05,
            seal_gap: 0.0,
            margin_seal_width: 0.8,
            transition_width: 0.5,
            grid_step: 0.025,
            min_undercut_depth: 0.05,
            tool_diameter: 0.0,
            gap_zones: Vec::new(),
        }
    }
}

/// A single oriented disk whose complete boundary is the supplied margin, with
/// normals directed toward the die (strictly negative axial component).
#[derive(Clone, Debug)]
pub struct InnerSurface {
    /// Intaglio triangles, wound toward the die. This is not a closed crown solid.
    pub mesh: TriMesh,
    /// Boundary indices in input margin order, after removing exact consecutive duplicates
    /// and an optional repeated closing point. Positions are copied bit-for-bit.
    pub boundary: Vec<u32>,
    /// Required normal clearance per vertex. Boundary targets are exactly zero;
    /// face/edge targets are their barycentric/linear interpolations.
    pub target_gaps: Vec<f64>,
    /// Unit insertion axis over which `mesh` is a height field; crown assembly
    /// uses it for every die-related test.
    pub axis: DVec3,
}

/// Block out undercuts by first-hit rays from above the region, then offset the
/// sampled envelope by a varying-radius ball and triangulate inside the projected margin.
///
/// Seal and transition distances follow the first-hit envelope. Dijkstra uses
/// 3D edge lengths (sqrt(projected_step² + height_difference²)), with exact
/// point-to-margin-polyline distances for the first interior samples. Steep
/// edges are split at axial-height levels spaced by grid_step. The sampled
/// ball is followed by exact closest-point clearance correction, moving only
/// along +axis. Every vertex, edge midpoint and centroid is then checked against
/// the interpolated vertex targets, to 1 µm, including signed clearance at zero
/// gap — vertices are re-checked in every round because a raise alongside a
/// wall that leans over them (a fold or the edge of a scan hole) reduces their
/// clearance again. A deficient sample raises its triangle's lowest movable
/// vertices first, so a blocked-out cliff closes over the overhang lip rather
/// than lifting its top.
///
/// Boundary positions remain bit-exact. A margin overhang beyond the horizontal
/// noise threshold is rejected, except within the margin seal band
/// ([`crate::SEAL_BAND_MM`] around the margin line, the crossing zone of the
/// barrier and the smooth curve). Missing grid hits inherit nearby valid
/// heights. A grid step greater than 0.1 mm is rejected. Allocation/refinement
/// limits and failure to converge return errors, never an unchecked surface.
pub fn inner_surface(
    mesh: &TriMesh,
    region: &[u32],
    margin: &[DVec3],
    axis: DVec3,
    params: &InnerSurfaceParams,
) -> Result<InnerSurface, DesignError> {
    validate(params)?;
    let axis = unit_axis(axis)?;
    let frame = Frame::new(*margin.first().ok_or(DesignError::InvalidMargin)?, axis);
    let polygon = Polygon::new(margin, frame)?;
    let prep = Region::new(mesh, region)?;
    reject_margin_undercut(&polygon, frame, &prep, params.min_undercut_depth)?;
    reject_reversed_prep(&prep, frame.w)?;
    let mut grid = Grid::new(&polygon, params)?;
    grid.cast(&polygon, frame, &prep);
    grid.fill_holes()?;
    let (mut result, distances) = triangulate(&polygon, frame, &grid, &prep)?;
    let boundary_len = result.boundary.len();
    let vertex_gaps = effective_gaps(&result.mesh, boundary_len, &distances, params);
    grid.set_gaps(&result.mesh, &vertex_gaps, frame, params);
    let heights = grid.offset();
    let adjusted = result
        .mesh
        .positions
        .par_iter()
        .enumerate()
        .map(|(i, &point)| {
            if i < boundary_len {
                return Ok((point, 0.0));
            }
            let target = vertex_gaps[i];
            let mut start = point + frame.w * target;
            if let Some(j) = grid.exact_index(frame.project(point)) {
                start += frame.w * (heights[j] - frame.height(start)).max(0.0);
            }
            let mut adjusted = clear_point(start, target, frame, &prep)?;
            let mut target = target;
            // Raising moves the closest contact up the wall. Honour the gap there
            // too: exact distance to the margin bounds surface distance from below.
            // Never reduce the envelope's target or an already established height,
            // and never override a point explicitly painted into the no-gap zone.
            for _ in 0..24 {
                if target >= params.cement_gap.max(params.seal_gap) {
                    break;
                }
                let hit = prep.bvh.closest_point(&prep.mesh, adjusted).unwrap();
                let next = match painted_zone(hit.point, &params.gap_zones) {
                    Some(false) => target,
                    Some(true) => target.max(params.cement_gap),
                    None => target.max(gap(margin_distance(hit.point, &polygon.margin), params)),
                };
                if next <= target + 1e-7 {
                    break;
                }
                target = next;
                adjusted += frame.w * (target - (adjusted - point).dot(frame.w)).max(0.0);
                adjusted = clear_point(adjusted, target, frame, &prep)?;
            }
            Ok((adjusted, target))
        })
        .collect::<Result<Vec<_>, DesignError>>()?;
    for (i, (point, target)) in adjusted.into_iter().enumerate() {
        result.mesh.positions[i] = point;
        result.target_gaps[i] = target;
    }
    correct_faces(&mut result, frame, &prep, mesh)?;
    if params.tool_diameter > 0.0 {
        compensate_tool(
            &mut result,
            &polygon,
            frame,
            &grid,
            params.tool_diameter * 0.5,
        );
        correct_faces(&mut result, frame, &prep, mesh)?;
    }
    // Certify the final assembly contract. Holes, disconnected islands, unused
    // vertices or a split/pinched margin must never escape as a successful
    // intaglio for crown assembly, including after clearance correction.
    crate::crown::validate_surface(&result.mesh, &result.boundary)?;
    if (0..result.mesh.triangles.len()).any(|i| result.mesh.triangle_cross(i).dot(axis) >= 0.0) {
        return Err(DesignError::InvalidCrownSurface);
    }
    Ok(result)
}

/// Classify every vertex in `region` into [`GapZone::Gap`] or [`GapZone::NoGap`]
/// from its geodesic surface distance to `margin` (`margin_seal_width`) and any
/// brush-painted `edits` applied in order (last edit wins).
pub fn gap_zone_map(
    mesh: &TriMesh,
    region: &[u32],
    margin: &[DVec3],
    margin_seal_width: f64,
    edits: &[GapZoneEdit],
) -> Result<GapZoneMap, DesignError> {
    if margin.len() < 3 || margin.iter().any(|p| !p.is_finite()) {
        return Err(DesignError::InvalidMargin);
    }
    if !margin_seal_width.is_finite() || margin_seal_width < 0.0 {
        return Err(DesignError::InvalidParameter("margin_seal_width"));
    }
    validate_gap_edits(edits)?;
    let prep = Region::new(mesh, region)?;
    let n = prep.vertices.len();
    let mut local = HashMap::with_capacity(n);
    for (idx, &v) in prep.vertices.iter().enumerate() {
        local.insert(v, idx);
    }
    let mut neighbours = vec![Vec::new(); n];
    let mut edge_counts: HashMap<(usize, usize), usize> = HashMap::new();
    let mut region_faces = region.to_vec();
    region_faces.sort_unstable();
    region_faces.dedup();
    for &t in &region_faces {
        let tri = mesh.triangles[t as usize];
        let ids = tri.map(|v| local[&v]);
        for k in 0..3 {
            let (a, b) = (ids[k], ids[(k + 1) % 3]);
            let length = mesh.positions[prep.vertices[a] as usize]
                .distance(mesh.positions[prep.vertices[b] as usize]);
            neighbours[a].push((b, length));
            neighbours[b].push((a, length));
            *edge_counts.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    let mut margin_seed = vec![false; n];
    // Seed vertices belonging to triangles nearest each margin point, plus open-boundary
    // vertices that sit directly on the margin curve (for sparse margins).
    let mut max_edge = 0.0_f64;
    for (&(a, b), &count) in &edge_counts {
        if count == 1 {
            let d = mesh.positions[prep.vertices[a] as usize]
                .distance(mesh.positions[prep.vertices[b] as usize]);
            max_edge = max_edge.max(d);
        }
    }
    let boundary_reach = (max_edge * 1.5).max(0.25);
    for (&(a, b), &count) in &edge_counts {
        if count == 1 {
            for v in [a, b] {
                if margin_distance(mesh.positions[prep.vertices[v] as usize], margin)
                    <= boundary_reach
                {
                    margin_seed[v] = true;
                }
            }
        }
    }
    for &m in margin {
        if let Some(hit) = prep.bvh.closest_point(&prep.mesh, m) {
            let tri = prep.mesh.triangles[hit.triangle as usize];
            for v in tri {
                let p = prep.mesh.positions[v as usize];
                if let Some((idx, _)) = prep.vertices.iter().enumerate().min_by(|(_, a), (_, b)| {
                    mesh.positions[**a as usize]
                        .distance_squared(p)
                        .total_cmp(&mesh.positions[**b as usize].distance_squared(p))
                }) {
                    margin_seed[idx] = true;
                }
            }
        }
    }
    if !margin_seed.iter().any(|&s| s) {
        margin_seed.fill(true);
    }
    let mut distances = vec![f64::INFINITY; n];
    let mut queue = BinaryHeap::new();
    for (i, &seeded) in margin_seed.iter().enumerate() {
        if seeded {
            let d = margin_distance(mesh.positions[prep.vertices[i] as usize], margin);
            distances[i] = d;
            queue.push(DistanceEntry(d, i));
        }
    }
    while let Some(DistanceEntry(d, i)) = queue.pop() {
        if d > distances[i] {
            continue;
        }
        for &(j, length) in &neighbours[i] {
            let next = d + length;
            if next < distances[j] {
                distances[j] = next;
                queue.push(DistanceEntry(next, j));
            }
        }
    }
    // Disconnected vertices fall back to Euclidean distance to the margin.
    for (i, d) in distances.iter_mut().enumerate() {
        if !d.is_finite() {
            *d = margin_distance(mesh.positions[prep.vertices[i] as usize], margin);
        }
    }
    let zones = prep
        .vertices
        .iter()
        .zip(&distances)
        .map(|(&v, &d)| classify_gap_zone(mesh.positions[v as usize], d, margin_seal_width, edits))
        .collect();
    Ok(GapZoneMap {
        vertices: prep.vertices,
        zones,
        distances,
    })
}

/// Classify a single point at surface distance `distance` from the margin using
/// `margin_seal_width` and any brush `edits` (applied in order, last edit wins).
pub fn classify_gap_zone(
    point: DVec3,
    distance: f64,
    margin_seal_width: f64,
    edits: &[GapZoneEdit],
) -> GapZone {
    let mut with_gap = distance > margin_seal_width;
    if let Some(painted) = painted_zone(point, edits) {
        with_gap = painted;
    }
    if with_gap {
        GapZone::Gap
    } else {
        GapZone::NoGap
    }
}

fn painted_zone(point: DVec3, edits: &[GapZoneEdit]) -> Option<bool> {
    for edit in edits.iter().rev() {
        if point.distance_squared(edit.center) <= edit.radius * edit.radius {
            return Some(edit.with_gap);
        }
    }
    None
}

fn validate_gap_edits(edits: &[GapZoneEdit]) -> Result<(), DesignError> {
    if edits
        .iter()
        .any(|e| !e.center.is_finite() || !e.radius.is_finite() || e.radius <= 0.0)
    {
        return Err(DesignError::InvalidParameter("gap zone edit"));
    }
    Ok(())
}

fn validate(p: &InnerSurfaceParams) -> Result<(), DesignError> {
    if [
        p.cement_gap,
        p.seal_gap,
        p.margin_seal_width,
        p.transition_width,
    ]
    .iter()
    .any(|v| !v.is_finite() || *v < 0.0)
        || !p.grid_step.is_finite()
        || p.grid_step <= 0.0
        || p.grid_step > 0.1
        || !p.min_undercut_depth.is_finite()
        || !(0.0..=1.0).contains(&p.min_undercut_depth)
        || !p.tool_diameter.is_finite()
        || !(0.0..=5.0).contains(&p.tool_diameter)
    {
        return Err(DesignError::InvalidParameter(
            "inner surface gaps, widths, tool_diameter or grid_step",
        ));
    }
    validate_gap_edits(&p.gap_zones)?;
    Ok(())
}

fn gap(distance: f64, p: &InnerSurfaceParams) -> f64 {
    if distance <= p.margin_seal_width {
        return p.seal_gap;
    }
    if p.transition_width == 0.0 {
        return p.cement_gap;
    }
    let t = ((distance - p.margin_seal_width) / p.transition_width).clamp(0.0, 1.0);
    p.seal_gap + (p.cement_gap - p.seal_gap) * t * t * (3.0 - 2.0 * t)
}

/// Target gap per vertex of the intaglio envelope. Without brush edits this is
/// identical to `gap(distances[i], params)`. With brush edits, geodesic distance
/// is measured from every no-gap vertex (including the exact margin boundary) so
/// painted zones blend smoothly over `transition_width`.
fn effective_gaps(
    mesh: &TriMesh,
    boundary: usize,
    distances: &[f64],
    params: &InnerSurfaceParams,
) -> Vec<f64> {
    let n = mesh.positions.len();
    if params.gap_zones.is_empty() {
        return (0..n)
            .map(|i| {
                if i < boundary {
                    0.0
                } else {
                    gap(distances[i], params)
                }
            })
            .collect();
    }
    let in_gap: Vec<bool> = (0..n)
        .map(|i| {
            if i < boundary {
                false
            } else {
                classify_gap_zone(
                    mesh.positions[i],
                    distances[i],
                    params.margin_seal_width,
                    &params.gap_zones,
                ) == GapZone::Gap
            }
        })
        .collect();
    let mut neighbours = vec![Vec::new(); n];
    for tri in &mesh.triangles {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let (a, b) = (a as usize, b as usize);
            let length = mesh.positions[a].distance(mesh.positions[b]);
            neighbours[a].push((b, length));
            neighbours[b].push((a, length));
        }
    }
    let mut from_nogap = vec![f64::INFINITY; n];
    let mut queue = BinaryHeap::new();
    for (i, &g) in in_gap.iter().enumerate() {
        if !g {
            from_nogap[i] = 0.0;
            queue.push(DistanceEntry(0.0, i));
        }
    }
    while let Some(DistanceEntry(d, i)) = queue.pop() {
        if d > from_nogap[i] {
            continue;
        }
        for &(j, length) in &neighbours[i] {
            let next = d + length;
            if next < from_nogap[j] {
                from_nogap[j] = next;
                queue.push(DistanceEntry(next, j));
            }
        }
    }
    (0..n)
        .map(|i| {
            if i < boundary {
                return 0.0;
            }
            if !in_gap[i] {
                return params.seal_gap;
            }
            if params.transition_width == 0.0 {
                return params.cement_gap;
            }
            let t = (from_nogap[i] / params.transition_width).clamp(0.0, 1.0);
            params.seal_gap + (params.cement_gap - params.seal_gap) * t * t * (3.0 - 2.0 * t)
        })
        .collect()
}

/// Mill tool compensation (rolling-ball morphological opening & safe-center lifting).
///
/// Opens every inner concavity narrower than a sphere of `radius` mm by raising
/// interior vertices along `+frame.w`:
/// 1. Erode the certified height field by the upper hemisphere `b(r) = sqrt(R² - r²)`:
///    `e(q)` is the highest ball-center height at `q` whose sphere lies completely
///    below the intaglio.
/// 2. Open: `m(p) = max_q (e(q) + b(|p - q|))` is the surface an uncompensated bur
///    of `radius` would cut; wherever `m(p) < h0(p)` the concavity is too narrow.
/// 3. For each deficient interior vertex `p`, lift the closest center `q*` whose
///    sphere stays clear of the fixed margin boundary (`polygon.distance(q*) >= R`)
///    to `h0(p) - b(|p - q*|)`, then re-dilate `h_comp = max_q (c[q] + b(|p - q|))`
///    onto all interior vertices. Every lifted sphere fits completely below `h_comp`
///    without colliding with the margin or overshooting the crest, and `h_comp >= h0`
///    everywhere so clearance to the die never decreases.
fn compensate_tool(
    surface: &mut InnerSurface,
    polygon: &Polygon,
    frame: Frame,
    grid: &Grid,
    radius: f64,
) {
    if !radius.is_finite() || radius <= 0.0 {
        return;
    }
    let boundary_len = surface.boundary.len();
    let step = if radius < grid.step {
        (radius * 0.5).max(0.005)
    } else {
        grid.step
    };
    let same_grid = (step - grid.step).abs() < 1e-12;
    let origin = grid.origin;
    let (nx, ny) = if same_grid {
        (grid.nx, grid.ny)
    } else {
        let size = (polygon.max - polygon.min) / step;
        (size.x.ceil() as usize + 1, size.y.ceil() as usize + 1)
    };
    let r2 = radius * radius;
    let r_raise = radius + 1e-6;
    let r_raise2 = r_raise * r_raise;
    let r_cells = (radius / step).ceil() as usize;
    let pad = r_cells;
    let cnx = nx + 2 * pad;
    let cny = ny + 2 * pad;

    let mut stencil = Vec::new();
    let rc = r_cells as isize;
    for dy in -rc..=rc {
        for dx in -rc..=rc {
            let d2 = ((dx * dx + dy * dy) as f64) * (step * step);
            if d2 <= r2 {
                stencil.push((dx, dy, (r2 - d2).max(0.0).sqrt()));
            }
        }
    }

    let exact_idx = |p: DVec2| -> Option<usize> {
        let q = (p - origin) / step;
        let r = q.round();
        if q.distance(r) > 1e-7 || r.min_element() < 0.0 || r.x >= nx as f64 || r.y >= ny as f64 {
            None
        } else {
            Some(r.y as usize * nx + r.x as usize)
        }
    };

    let verts: Vec<(DVec2, f64)> = surface
        .mesh
        .positions
        .iter()
        .map(|&pos| (frame.project(pos), frame.height(pos)))
        .collect();
    let mut normals = vec![DVec3::ZERO; verts.len()];
    for (f, tri) in surface.mesh.triangles.iter().enumerate() {
        let n = surface.mesh.triangle_cross(f);
        for &v in tri {
            normals[v as usize] += n;
        }
    }
    for n in &mut normals {
        *n = n.normalize_or_zero();
    }

    let mut h0 = vec![f64::NAN; nx * ny];
    let mut off_grid = Vec::new();
    let mut max_h = f64::NEG_INFINITY;
    for (i, &(p2d, h)) in verts.iter().enumerate() {
        max_h = max_h.max(h);
        if i >= boundary_len
            && let Some(idx) = exact_idx(p2d)
        {
            h0[idx] = h;
        } else {
            off_grid.push((p2d, h));
        }
    }
    let mut off_buckets = vec![Vec::new(); nx * ny];
    for (oi, &(p2d, _)) in off_grid.iter().enumerate() {
        let gx = ((p2d.x - origin.x) / step)
            .floor()
            .clamp(0.0, (nx - 1) as f64) as usize;
        let gy = ((p2d.y - origin.y) / step)
            .floor()
            .clamp(0.0, (ny - 1) as f64) as usize;
        off_buckets[gy * nx + gx].push(oi);
    }
    // Fill interior grid cells near the margin (not direct mesh vertices) by raycasting so
    // erosion respects margin edges as well as margin vertices.
    let missing_any = if same_grid {
        grid.cells
            .iter()
            .enumerate()
            .any(|(i, c)| c.inside && !h0[i].is_finite())
    } else {
        true
    };
    if missing_any {
        let bvh = Bvh::build(&surface.mesh);
        let ceiling = max_h + 1.0;
        h0 = (0..nx * ny)
            .into_par_iter()
            .map(|idx| {
                if h0[idx].is_finite() {
                    return h0[idx];
                }
                let p2d = origin + DVec2::new((idx % nx) as f64, (idx / nx) as f64) * step;
                let inside = if same_grid {
                    grid.cells[idx].inside
                } else {
                    polygon.contains(p2d)
                };
                if !inside {
                    return f64::NAN;
                }
                bvh.raycast(&surface.mesh, frame.lift(p2d, ceiling), -frame.w)
                    .map_or(f64::NAN, |hit| frame.height(hit.point))
            })
            .collect();
    }

    // Centers at least `radius` inside the margin polygon never conflict with fixed margin
    // vertices when lifted.
    let center_safe: Vec<bool> = (0..cnx * cny)
        .into_par_iter()
        .map(|cidx| {
            let cx = (cidx % cnx) as isize - pad as isize;
            let cy = (cidx / cnx) as isize - pad as isize;
            let q = origin + DVec2::new(cx as f64, cy as f64) * step;
            polygon.contains(q) && polygon.distance(q) >= radius + 1e-5
        })
        .collect();

    // Step 1: Erosion over the padded center grid.
    let mut eroded: Vec<f64> = (0..cnx * cny)
        .into_par_iter()
        .map(|cidx| {
            let cx = (cidx % cnx) as isize - pad as isize;
            let cy = (cidx / cnx) as isize - pad as isize;
            let mut best = f64::INFINITY;
            for &(dx, dy, b) in &stencil {
                let gx = cx + dx;
                let gy = cy + dy;
                if gx >= 0 && gx < nx as isize && gy >= 0 && gy < ny as isize {
                    let h = h0[gy as usize * nx + gx as usize];
                    if h.is_finite() {
                        let v = h - b;
                        if v < best {
                            best = v;
                        }
                    }
                }
            }
            best
        })
        .collect();

    // Erode against all off-grid vertices (margin boundary and refined steep-wall points).
    for &(p2d, h) in &off_grid {
        let rel = (p2d - origin) / step + DVec2::splat(pad as f64);
        let cx_lo = (rel.x - radius / step).floor().max(0.0) as usize;
        let cx_hi = ((rel.x + radius / step).ceil().max(0.0) as usize).min(cnx - 1);
        let cy_lo = (rel.y - radius / step).floor().max(0.0) as usize;
        let cy_hi = ((rel.y + radius / step).ceil().max(0.0) as usize).min(cny - 1);
        for cy in cy_lo..=cy_hi {
            let py = origin.y + (cy as isize - pad as isize) as f64 * step;
            let dy2 = (p2d.y - py).powi(2);
            if dy2 > r2 {
                continue;
            }
            let row = cy * cnx;
            for cx in cx_lo..=cx_hi {
                let px = origin.x + (cx as isize - pad as isize) as f64 * step;
                let d2 = (p2d.x - px).powi(2) + dy2;
                if d2 <= r2 {
                    let v = h - (r2 - d2).max(0.0).sqrt();
                    if v < eroded[row + cx] {
                        eroded[row + cx] = v;
                    }
                }
            }
        }
    }
    for v in &mut eroded {
        if !v.is_finite() {
            *v = f64::NEG_INFINITY;
        }
    }

    let erode_at = |q: DVec2| -> f64 {
        let gx_lo = (((q.x - radius - origin.x) / step).floor() as isize - 1)
            .clamp(0, nx as isize - 1) as usize;
        let gx_hi = (((q.x + radius - origin.x) / step).ceil() as isize + 1)
            .clamp(0, nx as isize - 1) as usize;
        let gy_lo = (((q.y - radius - origin.y) / step).floor() as isize - 1)
            .clamp(0, ny as isize - 1) as usize;
        let gy_hi = (((q.y + radius - origin.y) / step).ceil() as isize + 1)
            .clamp(0, ny as isize - 1) as usize;
        let mut best = f64::INFINITY;
        for gy in gy_lo..=gy_hi {
            let py = origin.y + gy as f64 * step;
            let dy2 = (py - q.y).powi(2);
            let row = gy * nx;
            for gx in gx_lo..=gx_hi {
                let h = h0[row + gx];
                if h.is_finite() {
                    let px = origin.x + gx as f64 * step;
                    let d2 = (px - q.x).powi(2) + dy2;
                    if d2 <= r2 {
                        let v = h - (r2 - d2).max(0.0).sqrt();
                        if v < best {
                            best = v;
                        }
                    }
                }
                for &oi in &off_buckets[row + gx] {
                    let (p2d, oh) = off_grid[oi];
                    let d2 = p2d.distance_squared(q);
                    if d2 <= r2 {
                        let v = oh - (r2 - d2).max(0.0).sqrt();
                        if v < best {
                            best = v;
                        }
                    }
                }
            }
        }
        if best.is_finite() {
            best
        } else {
            f64::NEG_INFINITY
        }
    };

    // Step 2: For every deficient interior vertex (not already admitted by an unlifted
    // grid sphere or its continuous tangent sphere), lift the safe center q* maximizing
    // `eroded[q*] + b(p, q*)` — i.e., minimizing the required over-mill without colliding
    // with the fixed margin boundary.
    let lifts: Vec<Option<(usize, f64)>> = verts
        .par_iter()
        .enumerate()
        .skip(boundary_len)
        .map(|(i, &(p2d, h))| {
            let rel = (p2d - origin) / step + DVec2::splat(pad as f64);
            let cx_lo = (rel.x - radius / step).floor().max(0.0) as usize;
            let cx_hi = ((rel.x + radius / step).ceil().max(0.0) as usize).min(cnx - 1);
            let cy_lo = (rel.y - radius / step).floor().max(0.0) as usize;
            let cy_hi = ((rel.y + radius / step).ceil().max(0.0) as usize).min(cny - 1);
            let mut m = f64::NEG_INFINITY;
            let mut best_safe: Option<(usize, f64, f64)> = None;
            for cy in cy_lo..=cy_hi {
                let py = origin.y + (cy as isize - pad as isize) as f64 * step;
                let dy2 = (p2d.y - py).powi(2);
                if dy2 > r2 {
                    continue;
                }
                let row = cy * cnx;
                for cx in cx_lo..=cx_hi {
                    let px = origin.x + (cx as isize - pad as isize) as f64 * step;
                    let d2 = (p2d.x - px).powi(2) + dy2;
                    if d2 <= r2 {
                        let cidx = row + cx;
                        let e = eroded[cidx];
                        if !e.is_finite() {
                            continue;
                        }
                        let b = (r2 - d2).max(0.0).sqrt();
                        let val = e + b;
                        if val > m {
                            m = val;
                        }
                        if center_safe[cidx]
                            && best_safe.is_none_or(|(_, prev_val, _)| val > prev_val)
                        {
                            best_safe = Some((cidx, val, b));
                        }
                    }
                }
            }
            if h <= m + 1e-6 {
                return None;
            }
            let n = normals[i];
            if n.length_squared() > 0.5 {
                let p3d = surface.mesh.positions[i];
                let q_tan = frame.project(p3d + n * radius);
                let cz_tan = erode_at(q_tan);
                if cz_tan.is_finite() && p3d.distance(frame.lift(q_tan, cz_tan)) <= radius + 1e-4 {
                    return None;
                }
            }
            let (cidx, _, b) = best_safe?;
            Some((cidx, h - b))
        })
        .collect();

    let mut lifted = eroded.clone();
    let mut any_lifted = false;
    for (cidx, target_c) in lifts.into_iter().flatten() {
        if target_c > lifted[cidx] + 1e-12 {
            lifted[cidx] = target_c;
            any_lifted = true;
        }
    }
    if !any_lifted {
        return;
    }

    // Step 3: Re-dilate lifted centers onto all interior mesh vertices using exact Euclidean
    // distances and a tiny equator margin (`r_raise`) so no vertex on `d = R` misses lifting.
    let raises: Vec<f64> = verts
        .par_iter()
        .enumerate()
        .map(|(i, &(p2d, cur_h))| {
            if i < boundary_len {
                return 0.0;
            }
            let mut new_h = cur_h;
            let rel = (p2d - origin) / step + DVec2::splat(pad as f64);
            let cx_lo = (rel.x - r_raise / step).floor().max(0.0) as usize;
            let cx_hi = ((rel.x + r_raise / step).ceil().max(0.0) as usize).min(cnx - 1);
            let cy_lo = (rel.y - r_raise / step).floor().max(0.0) as usize;
            let cy_hi = ((rel.y + r_raise / step).ceil().max(0.0) as usize).min(cny - 1);
            for cy in cy_lo..=cy_hi {
                let py = origin.y + (cy as isize - pad as isize) as f64 * step;
                let dy2 = (p2d.y - py).powi(2);
                if dy2 > r_raise2 {
                    continue;
                }
                let row = cy * cnx;
                for cx in cx_lo..=cx_hi {
                    let cidx = row + cx;
                    if lifted[cidx] <= eroded[cidx] + 1e-12 {
                        continue;
                    }
                    let px = origin.x + (cx as isize - pad as isize) as f64 * step;
                    let d2 = (p2d.x - px).powi(2) + dy2;
                    if d2 <= r_raise2 {
                        let cand = lifted[cidx] + (r2 - d2).max(0.0).sqrt();
                        if cand > new_h {
                            new_h = cand;
                        }
                    }
                }
            }
            (new_h - cur_h).max(0.0)
        })
        .collect();
    for (pos, raise) in surface.mesh.positions.iter_mut().zip(raises) {
        if raise > 0.0 {
            *pos += frame.w * raise;
        }
    }
}

#[derive(Clone, Copy)]
struct Cell {
    inside: bool,
    distance: f64,
    gap: f64,
    height: f64,
}

struct Grid {
    origin: DVec2,
    step: f64,
    nx: usize,
    ny: usize,
    cells: Vec<Cell>,
}

impl Grid {
    fn exact_index(&self, p: DVec2) -> Option<usize> {
        let q = (p - self.origin) / self.step;
        let r = q.round();
        if q.distance(r) > 1e-7
            || r.min_element() < 0.0
            || r.x >= self.nx as f64
            || r.y >= self.ny as f64
        {
            None
        } else {
            Some(r.y as usize * self.nx + r.x as usize)
        }
    }

    fn set_gaps(
        &mut self,
        mesh: &TriMesh,
        vertex_gaps: &[f64],
        frame: Frame,
        params: &InnerSurfaceParams,
    ) {
        for cell in &mut self.cells {
            if cell.inside {
                cell.gap = gap(cell.distance, params);
            }
        }
        for (&p, &g) in mesh.positions.iter().zip(vertex_gaps) {
            if let Some(i) = self.exact_index(frame.project(p)) {
                self.cells[i].gap = g;
            }
        }
    }

    fn new(polygon: &Polygon, p: &InnerSurfaceParams) -> Result<Self, DesignError> {
        let size = (polygon.max - polygon.min) / p.grid_step;
        let count = (size.x.ceil() + 1.0) * (size.y.ceil() + 1.0);
        let radius = (p.cement_gap.max(p.seal_gap) / p.grid_step).ceil();
        if !count.is_finite()
            || count > 2_000_000.0
            || count * (2.0 * radius + 1.0).powi(2) > 200_000_000.0
        {
            return Err(DesignError::GridTooLarge);
        }
        let nx = size.x.ceil() as usize + 1;
        let ny = size.y.ceil() as usize + 1;
        Ok(Self {
            origin: polygon.min,
            step: p.grid_step,
            nx,
            ny,
            cells: vec![
                Cell {
                    inside: false,
                    distance: 0.0,
                    gap: 0.0,
                    height: f64::NAN
                };
                nx * ny
            ],
        })
    }

    fn point(&self, i: usize) -> DVec2 {
        self.origin + DVec2::new((i % self.nx) as f64, (i / self.nx) as f64) * self.step
    }

    fn cast(&mut self, polygon: &Polygon, frame: Frame, prep: &Region) {
        let ceiling = prep
            .mesh
            .positions
            .iter()
            .map(|&p| frame.height(p))
            .fold(f64::NEG_INFINITY, f64::max)
            + 1.0;
        let (origin, step, nx) = (self.origin, self.step, self.nx);
        self.cells.par_iter_mut().enumerate().for_each(|(i, cell)| {
            let p = origin + DVec2::new((i % nx) as f64, (i / nx) as f64) * step;
            cell.inside = polygon.contains(p);
            if cell.inside {
                cell.distance = polygon.distance(p);
                if let Some(hit) = prep
                    .bvh
                    .raycast(&prep.mesh, frame.lift(p, ceiling), -frame.w)
                {
                    cell.height = frame.height(hit.point);
                }
            }
        });
    }

    fn fill_holes(&mut self) -> Result<(), DesignError> {
        if !self.cells.iter().any(|c| c.inside && c.height.is_finite()) {
            return Err(DesignError::NoSurfaceSamples);
        }
        if self.cells.iter().all(|c| !c.inside || c.height.is_finite()) {
            return Ok(());
        }
        let mut queue: VecDeque<_> = self
            .cells
            .iter()
            .enumerate()
            .filter(|(_, c)| c.inside && c.height.is_finite())
            .map(|(i, _)| i)
            .collect();
        while let Some(i) = queue.pop_front() {
            let (x, y) = (i % self.nx, i / self.nx);
            for j in [
                (x > 0).then(|| i - 1),
                (x + 1 < self.nx).then_some(i + 1),
                (y > 0).then(|| i - self.nx),
                (y + 1 < self.ny).then_some(i + self.nx),
            ]
            .into_iter()
            .flatten()
            {
                if self.cells[j].inside && !self.cells[j].height.is_finite() {
                    self.cells[j].height = self.cells[i].height;
                    queue.push_back(j);
                }
            }
        }
        if self.cells.iter().any(|c| c.inside && !c.height.is_finite()) {
            return Err(DesignError::NoSurfaceSamples);
        }
        Ok(())
    }

    fn offset(&self) -> Vec<f64> {
        self.cells
            .par_iter()
            .enumerate()
            .map(|(i, cell)| {
                if !cell.inside {
                    return f64::NAN;
                }
                let g = cell.gap;
                let radius = (g / self.step).floor() as usize;
                let (x, y) = (i % self.nx, i / self.nx);
                let mut height = cell.height + g;
                for qy in y.saturating_sub(radius)..=(y + radius).min(self.ny - 1) {
                    for qx in x.saturating_sub(radius)..=(x + radius).min(self.nx - 1) {
                        let d2 = ((qx as f64 - x as f64).powi(2) + (qy as f64 - y as f64).powi(2))
                            * self.step.powi(2);
                        let other = self.cells[qy * self.nx + qx];
                        if other.inside && d2 <= g * g {
                            height = height.max(other.height + (g * g - d2).max(0.0).sqrt());
                        }
                    }
                }
                height
            })
            .collect()
    }
}

fn margin_distance(point: DVec3, margin: &[DVec3]) -> f64 {
    margin
        .iter()
        .zip(margin.iter().cycle().skip(1))
        .map(|(&a, &b)| {
            let t = ((point - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
            point.distance(a + (b - a) * t)
        })
        .fold(f64::INFINITY, f64::min)
}

/// Slice steep triangles into axial-height strips before triangulating each
/// strip. Shared-edge intersections are cached, so refinement is conforming.
/// Unlike repeated triangle quartering this keeps the wall's circumferential
/// spacing: only the direction with a large height change is refined.
fn refine(
    mesh: &mut TriMesh,
    distances: &mut Vec<f64>,
    boundary: usize,
    frame: Frame,
    step: f64,
    prep: &Region,
) -> Result<(), DesignError> {
    use std::collections::HashMap;
    // A planar patch already has exact linear interpolation, including its
    // immutable boundary; its ordinary grid needs no axial refinement.
    let normal = prep.mesh.triangle_cross(0).normalize();
    let origin = prep.mesh.triangle(0)[0];
    if prep
        .mesh
        .positions
        .iter()
        .all(|&p| (p - origin).dot(normal).abs() < 1e-10)
    {
        return Ok(());
    }
    let ceiling = prep
        .mesh
        .positions
        .iter()
        .map(|&p| frame.height(p))
        .fold(f64::NEG_INFINITY, f64::max)
        + 1.0;
    {
        let original_len = mesh.positions.len();
        let heights: Vec<_> = mesh
            .positions
            .iter()
            .map(|&p| {
                let h = frame.height(p);
                let snapped = (h / step).round() * step;
                if (h - snapped).abs() < 1e-9 {
                    snapped
                } else {
                    h
                }
            })
            .collect();
        let mut cache = HashMap::new();
        let mut edge_samples = Vec::new();
        let mut boundary_patches = Vec::new();
        let mut triangles = Vec::with_capacity(mesh.triangles.len() * 2);
        for &tri in &mesh.triangles {
            let first_face = triangles.len();
            let h = tri.map(|v| heights[v as usize]);
            let lo = h.into_iter().fold(f64::INFINITY, f64::min);
            let hi = h.into_iter().fold(f64::NEG_INFINITY, f64::max);
            if hi - lo <= 1e-9 {
                triangles.push(tri);
                continue;
            }
            let levels = ((lo / step).floor() as i64 + 1)..=((hi / step).ceil() as i64 - 1);
            // Boundary of each strip, in the original triangle's winding.
            let mut remaining = tri.to_vec();
            let mut local_heights = h.to_vec();
            let mut original_edges = vec![(tri[0], tri[0]), (tri[1], tri[1]), (tri[2], tri[2])];
            for level in levels {
                let cut = level as f64 * step;
                let mut lower = Vec::new();
                let mut upper = Vec::new();
                let mut upper_h = Vec::new();
                let mut upper_edges = Vec::new();
                for j in 0..remaining.len() {
                    let k = (j + 1) % remaining.len();
                    let a = remaining[j];
                    let (ha, hb) = (local_heights[j], local_heights[k]);
                    if ha <= cut {
                        lower.push(a);
                    }
                    if ha >= cut {
                        upper.push(a);
                        upper_h.push(ha);
                        upper_edges.push(original_edges[j]);
                    }
                    if (ha < cut && hb > cut) || (hb < cut && ha > cut) {
                        let mut endpoints = [
                            original_edges[j].0,
                            original_edges[j].1,
                            original_edges[k].0,
                            original_edges[k].1,
                        ];
                        endpoints.sort_unstable();
                        let edge = (endpoints[0], endpoints[3]);
                        let index = *cache.entry((edge.0, edge.1, level)).or_insert_with(|| {
                            let t = (cut - heights[edge.0 as usize])
                                / (heights[edge.1 as usize] - heights[edge.0 as usize]);
                            let point = mesh.positions[edge.0 as usize]
                                .lerp(mesh.positions[edge.1 as usize], t);
                            let index = mesh.positions.len() as u32;
                            mesh.positions.push(point);
                            edge_samples.push((edge, cut, t));
                            distances.push(
                                distances[edge.0 as usize] * (1.0 - t)
                                    + distances[edge.1 as usize] * t,
                            );
                            index
                        });
                        lower.push(index);
                        upper.push(index);
                        upper_h.push(cut);
                        upper_edges.push(edge);
                    }
                }
                for j in 1..lower.len().saturating_sub(1) {
                    triangles.push([lower[0], lower[j], lower[j + 1]]);
                }
                remaining = upper;
                local_heights = upper_h;
                original_edges = upper_edges;
            }
            for j in 1..remaining.len().saturating_sub(1) {
                triangles.push([remaining[0], remaining[j], remaining[j + 1]]);
            }
            let is_boundary = |a: u32, b: u32| {
                (a as usize) < boundary
                    && (b as usize) < boundary
                    && ((a as usize + 1) % boundary == b as usize
                        || (b as usize + 1) % boundary == a as usize)
            };
            if (0..3).any(|k| {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let lo = heights[a as usize].min(heights[b as usize]);
                let hi = heights[a as usize].max(heights[b as usize]);
                is_boundary(a, b) && (lo / step).floor() + 1.0 < (hi / step).ceil()
            }) {
                // A sloping margin is immutable, including its edges. Axial
                // strips would split those edges and then move their new
                // vertices onto the scan envelope, losing the supplied margin.
                // Fan this triangle from an interior point to the shared
                // samples on its interior edges. Using the known edge order
                // avoids thin slivers between nearly collinear cut points.
                let mut ids = Vec::new();
                for k in 0..3 {
                    let (a, b) = (tri[k], tri[(k + 1) % 3]);
                    ids.push(a);
                    if is_boundary(a, b) {
                        continue;
                    }
                    let lo = heights[a as usize].min(heights[b as usize]);
                    let hi = heights[a as usize].max(heights[b as usize]);
                    let start = ids.len();
                    for level in ((lo / step).floor() as i64 + 1)..=((hi / step).ceil() as i64 - 1)
                    {
                        if let Some(&v) = cache.get(&(a.min(b), a.max(b), level)) {
                            ids.push(v);
                        }
                    }
                    if heights[a as usize] > heights[b as usize] {
                        ids[start..].reverse();
                    }
                }
                triangles.truncate(first_face);
                boundary_patches.push((tri, ids));
            }
        }
        if mesh.positions.len() > 2_000_000 {
            return Err(DesignError::RefinementLimit);
        }
        mesh.triangles = triangles;
        if mesh.positions.len() == original_len && boundary_patches.is_empty() {
            return Ok(());
        }
        // Level points on one edge are solved in order of their linear parameter and
        // kept strictly increasing along the edge. The envelope is discontinuous at a
        // blocked-out overhang (a vertical cliff) and need not be monotone, so free
        // per-level root finding can pile several levels onto the jump in any order;
        // the strip polygons would then fold and break the height field. Ordered
        // points on the triangle's edges keep every strip a convex, CCW polygon.
        let mut by_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (k, &(edge, _, _)) in edge_samples.iter().enumerate() {
            by_edge.entry(edge).or_default().push(k);
        }
        let mut groups: Vec<_> = by_edge.into_iter().collect();
        groups.sort_unstable_by_key(|&(edge, _)| edge);
        let positions = &mesh.positions;
        let edge_distances = &*distances;
        let solved: Vec<_> = groups
            .par_iter_mut()
            .flat_map_iter(|((a, b), samples)| {
                let (a, b) = (*a as usize, *b as usize);
                samples.sort_unstable_by(|&i, &j| edge_samples[i].2.total_cmp(&edge_samples[j].2));
                let start = positions[a];
                let edge = positions[b] - start;
                let count = samples.len();
                // At least 10 nm of projected separation between consecutive points.
                let length = frame.project(start).distance(frame.project(start + edge));
                let separation = (1e-5 / length).min(0.5 / (count + 1) as f64);
                let mut previous = 0.0;
                samples
                    .iter()
                    .enumerate()
                    .map(|(rank, &k)| {
                        let (_, cut, initial_t) = edge_samples[k];
                        let (mut lo, mut hi) =
                            ordered_parameter_bounds(previous, separation, count - rank);
                        let mut t = initial_t.clamp(lo, hi);
                        let mut point = start + edge * t;
                        let mut solved_t = t;
                        for _ in 0..24 {
                            let p = frame.project(start + edge * t);
                            let Some(hit) =
                                prep.bvh
                                    .raycast(&prep.mesh, frame.lift(p, ceiling), -frame.w)
                            else {
                                break;
                            };
                            point = hit.point;
                            solved_t = t;
                            let error = frame.height(hit.point) - cut;
                            if error.abs() < 1e-9 {
                                break;
                            }
                            if (error > 0.0) == (heights[b] > heights[a]) {
                                hi = t;
                            } else {
                                lo = t;
                            }
                            let normal = prep.mesh.triangle_cross(hit.triangle as usize);
                            let derivative =
                                edge.dot(frame.w) - normal.dot(edge) / normal.dot(frame.w);
                            let next = t - error / derivative;
                            t = if next.is_finite() && next > lo && next < hi {
                                next
                            } else {
                                (lo + hi) * 0.5
                            };
                        }
                        previous = solved_t;
                        let distance =
                            edge_distances[a] * (1.0 - solved_t) + edge_distances[b] * solved_t;
                        (original_len + k, point, distance)
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        for (index, point, distance) in solved {
            mesh.positions[index] = point;
            distances[index] = distance;
        }
        for (tri, perimeter) in boundary_patches {
            let center = tri
                .map(|v| mesh.positions[v as usize])
                .into_iter()
                .sum::<DVec3>()
                / 3.0;
            let point = prep
                .bvh
                .raycast(
                    &prep.mesh,
                    frame.lift(frame.project(center), ceiling),
                    -frame.w,
                )
                .map_or(center, |hit| hit.point);
            let index = mesh.positions.len() as u32;
            mesh.positions.push(point);
            distances.push(tri.iter().map(|&v| distances[v as usize]).sum::<f64>() / 3.0);
            for i in 0..perimeter.len() {
                mesh.triangles
                    .push([index, perimeter[i], perimeter[(i + 1) % perimeter.len()]]);
            }
        }
        // Discard the now-unused margin-edge cut points. Preserve vertex order
        // so the original, bit-exact margin remains the first `boundary` points.
        let mut used = vec![false; mesh.positions.len()];
        for tri in &mesh.triangles {
            for &v in tri {
                used[v as usize] = true;
            }
        }
        let mut remap = vec![0; used.len()];
        let mut next = 0;
        for (i, &keep) in used.iter().enumerate() {
            if keep {
                remap[i] = next as u32;
                mesh.positions[next] = mesh.positions[i];
                distances[next] = distances[i];
                next += 1;
            }
        }
        mesh.positions.truncate(next);
        distances.truncate(next);
        for tri in &mut mesh.triangles {
            *tri = tri.map(|v| remap[v as usize]);
        }
    }
    Ok(())
}

fn ordered_parameter_bounds(previous: f64, separation: f64, remaining: usize) -> (f64, f64) {
    let hi = 1.0 - separation * remaining as f64;
    // Repeated addition and the reserved-tail multiplication can differ by an
    // ulp when preceding roots reached their upper bound. Collapse that tiny
    // interval; keep the same reserved space and ordering for later samples.
    ((previous + separation).min(hi), hi)
}

/// The projected signed area of an oriented surface equals the signed area enclosed by
/// its projected boundary, so it is positive for a die whose outer surface faces up the
/// axis however noisy or undercut the walls are. Zero or negative means the axis points
/// into the die (the scan's inside is above): no intaglio can be raised over it.
fn reject_reversed_prep(prep: &Region, axis: DVec3) -> Result<(), DesignError> {
    let (mut facing, mut total) = (0.0, 0.0);
    for i in 0..prep.mesh.triangles.len() {
        let cross = prep.mesh.triangle_cross(i);
        facing += cross.dot(axis);
        total += cross.dot(axis).abs();
    }
    if facing <= 0.0 {
        return Err(DesignError::PrepFacesAway {
            share: if total > 0.0 {
                0.5 - 0.5 * facing / total
            } else {
                1.0
            },
        });
    }
    Ok(())
}

/// Reject when the region cannot seat on the margin along `axis`: the worst
/// horizontal extension beyond the projected margin (region vertices, edge
/// midpoints and centroids) must stay within `threshold`. Samples within the
/// [`crate::SEAL_BAND_MM`] band around the margin line are the barrier/curve
/// crossing zone and do not count (see [`crate::margin_overhang::measure_polygon`]).
fn reject_margin_undercut(
    polygon: &Polygon,
    frame: Frame,
    prep: &Region,
    threshold: f64,
) -> Result<(), DesignError> {
    let overhang = crate::margin_overhang::measure_polygon(prep, polygon, frame);
    if overhang.depth > threshold + prep.tolerance {
        Err(DesignError::MarginUndercut {
            depth: overhang.depth,
            sector_deg: overhang.sector_deg,
        })
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
struct DistanceEntry(f64, usize);
impl Eq for DistanceEntry {}
impl PartialOrd for DistanceEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for DistanceEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .0
            .total_cmp(&self.0)
            .then_with(|| other.1.cmp(&self.1))
    }
}

fn surface_distances(mesh: &TriMesh, boundary: usize, polygon: &Polygon) -> Vec<f64> {
    let mut neighbours = vec![Vec::new(); mesh.positions.len()];
    let mut first = vec![false; mesh.positions.len()];
    for tri in &mesh.triangles {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let (a, b) = (a as usize, b as usize);
            let length = mesh.positions[a].distance(mesh.positions[b]);
            neighbours[a].push((b, length));
            neighbours[b].push((a, length));
            if a < boundary {
                first[b] = true;
            }
            if b < boundary {
                first[a] = true;
            }
        }
    }
    let mut distances = vec![f64::INFINITY; mesh.positions.len()];
    let mut queue = BinaryHeap::new();
    for i in 0..mesh.positions.len() {
        if i < boundary || first[i] {
            let d = if i < boundary {
                0.0
            } else {
                margin_distance(mesh.positions[i], &polygon.margin)
            };
            distances[i] = d;
            queue.push(DistanceEntry(d, i));
        }
    }
    while let Some(DistanceEntry(d, i)) = queue.pop() {
        if d > distances[i] {
            continue;
        }
        for &(j, length) in &neighbours[i] {
            let next = d + length;
            if next < distances[j] {
                distances[j] = next;
                queue.push(DistanceEntry(next, j));
            }
        }
    }
    distances
}

fn signed_clearance(point: DVec3, prep: &Region) -> (f64, DVec3) {
    let hit = prep.bvh.closest_point(&prep.mesh, point).unwrap();
    let normal = prep.mesh.triangle_cross(hit.triangle as usize).normalize();
    let delta = point - hit.point;
    let sign = if delta.dot(normal) < 0.0 { -1.0 } else { 1.0 };
    let gradient = if hit.distance > 1e-10 {
        delta / hit.distance * sign
    } else {
        normal
    };
    (hit.distance * sign, gradient)
}

/// Exact closest-point queries remove the ball stencil's normal-distance error.
/// Newton steps use the local signed-distance gradient. Limit steps and recheck:
/// at a line angle the nearest face can change. Heights never decrease.
fn clear_point(
    point: DVec3,
    target: f64,
    frame: Frame,
    prep: &Region,
) -> Result<DVec3, DesignError> {
    clear_point_by(point, target, frame.w, &|p| signed_clearance(p, prep))
}

/// [`clear_point`] against any signed clearance with its gradient.
fn clear_point_by(
    mut point: DVec3,
    target: f64,
    axis: DVec3,
    clearance: &dyn Fn(DVec3) -> (f64, DVec3),
) -> Result<DVec3, DesignError> {
    // Beside a near-vertical wall a raise gains clearance only at the wall's slight
    // lean, so gradient steps stall at a tiny deficit while the nearest face changes
    // along the noisy wall. After a stalled step (less than half the predicted gain)
    // a geometrically growing least raise reaches clearance (or the 1 mm step limit)
    // in bounded steps; the bisection keeps the result low. A step that did not
    // stall keeps its exact Newton raise, so an ordinary point is not lifted by the
    // floor at all.
    let mut floor = 1e-4;
    let mut stalled = false;
    for _ in 0..64 {
        let (distance, normal) = clearance(point);
        if distance >= target - 1e-7 {
            return Ok(point);
        }
        let slope = normal.dot(axis).max(0.01);
        let mut raise = (target - distance) / slope;
        if stalled {
            raise = raise.max(floor);
            floor *= 2.0;
        }
        let raise = raise.min(1.0);
        let candidate = point + axis * raise;
        let actual = clearance(candidate).0;
        // A Newton step lands within 0.1 µm above the target: accept it.
        if actual >= target - 1e-7 && actual <= target + 1e-4 {
            return Ok(candidate);
        }
        if actual > target + 1e-4 {
            let mut lo = 0.0;
            let mut hi = raise;
            for _ in 0..24 {
                let mid = (lo + hi) * 0.5;
                if clearance(point + axis * mid).0 >= target {
                    hi = mid;
                } else {
                    lo = mid;
                }
                if hi - lo < 1e-7 {
                    break;
                }
            }
            return Ok(point + axis * hi);
        }
        stalled = actual - distance < 0.5 * raise * slope;
        point = candidate;
    }
    Err(DesignError::RefinementLimit)
}

/// A supporting plane is a rigorous lower bound on outside distance. Certify
/// against every prep vertex once; nonconvex faces fall back to BVH queries.
/// This avoids millions of repeated closest-point traversals on planar facets.
fn supporting_planes(prep: &Region) -> Vec<Option<(DVec3, f64)>> {
    use std::collections::HashMap;
    let mut cache = HashMap::new();
    (0..prep.mesh.triangles.len())
        .map(|i| {
            let normal = prep.mesh.triangle_cross(i).normalize();
            let offset = normal.dot(prep.mesh.triangle(i)[0]);
            let key = [normal.x, normal.y, normal.z, offset].map(|v| (v * 1e9).round() as i64);
            *cache.entry(key).or_insert_with(|| {
                prep.mesh
                    .positions
                    .iter()
                    .all(|p| normal.dot(*p) <= offset + 1e-10)
                    .then_some((normal, offset + 1e-10))
            })
        })
        .collect()
}

/// The scan triangles within reach of the margin. The prep region holds whole
/// triangles inside the traced margin, while the margin itself crosses
/// triangles; this patch is the surface the margin actually lies on.
fn margin_scan(mesh: &TriMesh, margin: &[DVec3]) -> Option<Region> {
    let reach = 2.0 * crate::SEAL_BAND_MM;
    let (lo, hi) = margin.iter().fold(
        (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
        |(lo, hi), &p| (lo.min(p), hi.max(p)),
    );
    let (lo, hi) = (lo - reach, hi + reach);
    let near_vertex: Vec<bool> = mesh
        .positions
        .par_iter()
        .map(|&p| p.cmpge(lo).all() && p.cmple(hi).all() && margin_distance(p, margin) <= reach)
        .collect();
    let near: Vec<u32> = (0..mesh.triangles.len() as u32)
        .into_par_iter()
        .filter(|&t| {
            mesh.triangles[t as usize]
                .iter()
                .any(|&v| near_vertex[v as usize])
        })
        .collect();
    Region::new(mesh, &near).ok()
}

fn correct_faces(
    surface: &mut InnerSurface,
    frame: Frame,
    prep: &Region,
    mesh: &TriMesh,
) -> Result<(), DesignError> {
    let boundary = surface.boundary.len();
    // The scan patch around the margin, built at most once and only when a margin
    // sample fails against the region. It is built between rounds, never inside one:
    // a lazy initialiser that runs parallel work inside the parallel round can be
    // re-entered on its own thread and deadlock.
    let mut scan: Option<Option<Region>> = None;
    let needs_scan = std::sync::atomic::AtomicBool::new(false);
    let planes = supporting_planes(prep);
    let vertex_planes: Vec<_> = surface
        .mesh
        .positions
        .par_iter()
        .map(|&point| {
            let hit = prep.bvh.closest_point(&prep.mesh, point).unwrap();
            planes[hit.triangle as usize]
        })
        .collect();
    // Beside a wall almost parallel to the axis a raise climbs the wall, and each
    // round lifts the next stacked point below it: a 2 mm cliff of 0.025 mm levels
    // needs about 80 rounds. Only triangles incident to a raised vertex change
    // clearance from the previous round, so untouched triangles stay inactive.
    let mut active = vec![true; surface.mesh.triangles.len()];
    for _ in 0..256 {
        let corrections = surface
            .mesh
            .triangles
            .par_iter()
            .enumerate()
            .filter_map(|(f, tri)| {
                if !active[f] {
                    return None;
                }
                let ids = tri.map(|i| i as usize);
                let points = ids.map(|i| surface.mesh.positions[i]);
                let gaps = ids.map(|i| surface.target_gaps[i]);
                let mut shifts = [0.0_f64; 3];
                // Vertices included: a raise that cleared one sample can push a
                // vertex alongside a leaning wall (a fold over a scan hole) back
                // into the die; only a re-check catches that.
                for weights in [
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 0.0, 1.0],
                    [0.5, 0.5, 0.0],
                    [0.0, 0.5, 0.5],
                    [0.5, 0.0, 0.5],
                    [1.0 / 3.0; 3],
                ] {
                    let point = (0..3).map(|i| points[i] * weights[i]).sum::<DVec3>();
                    let target = (0..3).map(|i| gaps[i] * weights[i]).sum::<f64>();
                    // Fast path: skip when every local supporting plane certifies
                    // the sample. A single certifying plane is only a bound on the
                    // unsigned distance; on the open region patch a sample can sit
                    // behind its own wall face in the finish-line valley while a
                    // neighbouring face's plane vouches for it, so all three local
                    // planes (and a non-supporting face) must force the exact query.
                    if ids.iter().all(|&i| {
                        vertex_planes[i].is_some_and(|(n, d)| n.dot(point) - d >= target - 0.0008)
                    }) {
                        continue;
                    }
                    if signed_clearance(point, prep).0 >= target - 0.0008 {
                        continue;
                    }
                    let corrected = match clear_point(point, target, frame, prep) {
                        Ok(point) => point,
                        Err(error) => return Some(Err(error)),
                    };
                    let deficit = (corrected - point).dot(frame.w);
                    let Some(raises) = fill_lowest(
                        points.map(|p| frame.height(p)),
                        weights,
                        ids.map(|i| i >= boundary),
                        deficit,
                    ) else {
                        // The sample lies entirely on the exact margin boundary
                        // and cannot be raised. The smoothed curve crosses the
                        // barrier's triangles, so against the region alone it
                        // can read up to the crossing noise inside although it
                        // lies on the scan; tolerate the seal band, reject a
                        // margin genuinely buried in the preparation. Where the
                        // region stops a whole triangle or more short of the
                        // margin the region's nearest face can be further away
                        // than that, so judge the margin by the scan it lies on.
                        let tolerance = target - crate::SEAL_BAND_MM;
                        if signed_clearance(point, prep).0 >= tolerance {
                            continue;
                        }
                        match &scan {
                            None => needs_scan.store(true, std::sync::atomic::Ordering::Relaxed),
                            Some(scan) => {
                                if scan.as_ref().is_some_and(|scan| {
                                    signed_clearance(point, scan).0 >= tolerance
                                }) {
                                    continue;
                                }
                            }
                        }
                        return Some(Err(DesignError::RefinementLimit));
                    };
                    for i in 0..3 {
                        shifts[i] = shifts[i].max(raises[i]);
                    }
                }
                shifts.iter().any(|&d| d > 0.0).then_some(Ok((ids, shifts)))
            })
            .collect::<Result<Vec<_>, DesignError>>();
        let corrections = match corrections {
            Err(_) if scan.is_none() && needs_scan.load(std::sync::atomic::Ordering::Relaxed) => {
                // Judge the failing margin samples by the scan: redo the round with it.
                scan = Some(margin_scan(mesh, &surface.mesh.positions[..boundary]));
                continue;
            }
            corrections => corrections?,
        };
        if corrections.is_empty() {
            return Ok(());
        }
        let mut raises = vec![0.0_f64; surface.mesh.positions.len()];
        for (ids, shifts) in corrections {
            for i in 0..3 {
                raises[ids[i]] = raises[ids[i]].max(shifts[i]);
            }
        }
        if raises.iter().all(|&d| d == 0.0) {
            return Ok(());
        }
        for (point, raise) in surface.mesh.positions.iter_mut().zip(&raises) {
            *point += frame.w * *raise;
        }
        for (f, tri) in surface.mesh.triangles.iter().enumerate() {
            active[f] = tri.iter().any(|&v| raises[v as usize] > 0.0);
        }
    }
    Err(DesignError::RefinementLimit)
}

/// Axial raises of a triangle's movable vertices that lift the sample with
/// barycentric `weights` by `deficit`, raising the lowest vertices first (water
/// filling to a common level). A uniform raise would also lift the top of a
/// near-vertical face at a blocked-out cliff; its midpoint under the overhang lip
/// would stay deficient, and repeated rounds would climb the whole column above
/// the die. Filling from below closes the cliff over the lip instead. The
/// sample's axial height is linear in the vertex heights, so it rises by exactly
/// `deficit`. `None` if no weighted vertex may move (all on the exact margin).
fn fill_lowest(
    heights: [f64; 3],
    weights: [f64; 3],
    movable: [bool; 3],
    deficit: f64,
) -> Option<[f64; 3]> {
    let mut order: Vec<usize> = (0..3).filter(|&i| movable[i] && weights[i] > 0.0).collect();
    if order.is_empty() {
        return None;
    }
    order.sort_by(|&a, &b| heights[a].total_cmp(&heights[b]));
    // Raise the k lowest vertices to a common level, adding the next vertex
    // once the level reaches its height.
    let mut weight = 0.0;
    let mut lifted = 0.0; // Sum of w_i * h_i over the vertices being raised.
    let mut level = f64::NAN;
    for (k, &i) in order.iter().enumerate() {
        weight += weights[i];
        lifted += weights[i] * heights[i];
        level = (deficit + lifted) / weight;
        if order.get(k + 1).is_none_or(|&next| level <= heights[next]) {
            break;
        }
    }
    let mut raises = [0.0; 3];
    for &i in &order {
        raises[i] = (level - heights[i]).max(0.0);
    }
    Some(raises)
}

#[derive(Clone, Copy)]
struct Vertex {
    point: Point2<f64>,
    index: u32,
}

impl HasPosition for Vertex {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.point
    }
}

fn triangulate(
    polygon: &Polygon,
    frame: Frame,
    grid: &Grid,
    prep: &Region,
) -> Result<(InnerSurface, Vec<f64>), DesignError> {
    let mut mesh = TriMesh {
        positions: polygon.margin.clone(),
        triangles: Vec::new(),
    };
    let mut vertices: Vec<_> = polygon
        .points
        .iter()
        .enumerate()
        .map(|(i, p)| Vertex {
            point: Point2::new(p.x, p.y),
            index: i as u32,
        })
        .collect();
    let n = vertices.len();
    for (i, cell) in grid.cells.iter().enumerate() {
        if cell.inside && cell.distance > grid.step * 0.5 {
            let p = grid.point(i);
            vertices.push(Vertex {
                point: Point2::new(p.x, p.y),
                index: mesh.positions.len() as u32,
            });
            mesh.positions.push(frame.lift(p, cell.height));
        }
    }
    let edges = (0..n).map(|i| [i, (i + 1) % n]).collect();
    let mut conflict = false;
    let cdt =
        ConstrainedDelaunayTriangulation::<Vertex>::try_bulk_load_cdt(vertices, edges, |_| {
            conflict = true
        })
        .map_err(|_| DesignError::Triangulation)?;
    if conflict {
        return Err(DesignError::Triangulation);
    }
    for face in cdt.inner_faces() {
        let v = face.vertices().map(|v| *v.data());
        let center = v
            .iter()
            .map(|v| DVec2::new(v.point.x, v.point.y))
            .sum::<DVec2>()
            / 3.0;
        if polygon.contains(center) {
            // Spade's finite faces are CCW in (u,v); reverse them for crown-solid outward normals.
            mesh.triangles.push([v[0].index, v[2].index, v[1].index]);
        }
    }
    if mesh.triangles.is_empty() {
        return Err(DesignError::Triangulation);
    }
    let mut distances = surface_distances(&mesh, n, polygon);
    refine(&mut mesh, &mut distances, n, frame, grid.step, prep)?;
    Ok((
        InnerSurface {
            target_gaps: vec![0.0; mesh.positions.len()],
            mesh,
            boundary: (0..n as u32).collect(),
            axis: frame.w,
        },
        distances,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cliff_roots_at_reserved_tail_do_not_invert_the_next_interval() {
        for count in [16, 157, 800, 2048] {
            let separation = 0.0001_f64.min(0.5 / (count + 1) as f64);
            let mut previous = 0.0;
            for rank in 0..count {
                let (lo, hi) = ordered_parameter_bounds(previous, separation, count - rank);
                assert!(lo <= hi && hi < 1.0 && lo > previous);
                assert!(lo - previous >= separation - 1e-14);
                // A discontinuous wall can drive consecutive roots to their
                // upper bounds: formerly an ulp inversion panicked in clamp.
                let t = 1.0_f64.clamp(lo, hi);
                previous = t;
            }
        }
    }
    use crate::{StumpParams, prepared_stump};

    fn plane() -> (TriMesh, Vec<u32>, Vec<DVec3>) {
        let margin = vec![
            DVec3::ZERO,
            DVec3::X * 3.0,
            DVec3::new(3.0, 3.0, 0.0),
            DVec3::Y * 3.0,
        ];
        (
            TriMesh::new(margin.clone(), vec![[0, 1, 2], [0, 2, 3]]),
            vec![0, 1],
            margin,
        )
    }

    fn assert_disk(surface: &InnerSurface, axis: DVec3) {
        assert_eq!(surface.mesh.connected_components().len(), 1);
        let loops = surface.mesh.boundary_loops();
        assert_eq!(loops.len(), 1);
        let mut actual = loops[0].clone();
        actual.sort_unstable();
        let mut expected = surface.boundary.clone();
        expected.sort_unstable();
        assert_eq!(actual, expected);
        assert!(surface.mesh.is_consistently_oriented());
        assert_eq!(surface.mesh.non_manifold_edge_count(), 0);
        for i in 0..surface.mesh.triangles.len() {
            let n = surface.mesh.triangle_cross(i);
            assert!(n.length() > 0.0);
            assert!(n.dot(axis) <= 1e-9);
        }
    }

    #[test]
    fn nonplanar_margin_remains_the_complete_boundary() {
        let mut die = prepared_stump(&StumpParams::default()).unwrap();
        let rotation = glam::DQuat::from_rotation_y(0.37) * glam::DQuat::from_rotation_z(0.29);
        let warp = |p: DVec3| rotation * (p + DVec3::Z * (0.23 * p.x + 0.06 * p.y * p.y));
        for p in &mut die.mesh.positions {
            *p = warp(*p);
        }
        for p in &mut die.margin {
            *p = warp(*p);
        }
        let axis = rotation * DVec3::Z;
        let params = InnerSurfaceParams {
            grid_step: 0.1,
            ..Default::default()
        };
        let surface = inner_surface(&die.mesh, &die.region, &die.margin, axis, &params).unwrap();
        assert_disk(&surface, axis);
        for (&v, p) in surface.boundary.iter().zip(&die.margin) {
            assert_eq!(surface.mesh.positions[v as usize], *p);
        }
        let prep = Region::new(&die.mesh, &die.region).unwrap();
        for tri in &surface.mesh.triangles {
            for weights in ALL_WEIGHTS {
                let p = (0..3)
                    .map(|i| surface.mesh.positions[tri[i] as usize] * weights[i])
                    .sum();
                let target: f64 = (0..3)
                    .map(|i| surface.target_gaps[tri[i] as usize] * weights[i])
                    .sum();
                assert!(signed_clearance(p, &prep).0 >= target - 0.001);
            }
        }
    }

    #[test]
    fn stump_boundary_gap_seal_and_topology() {
        let die = prepared_stump(&StumpParams::default()).unwrap();
        let params = InnerSurfaceParams::default();
        let result = inner_surface(&die.mesh, &die.region, &die.margin, DVec3::Z, &params).unwrap();
        for (&i, p) in result.boundary.iter().zip(&die.margin) {
            assert_eq!(
                result.mesh.positions[i as usize]
                    .to_array()
                    .map(f64::to_bits),
                p.to_array().map(f64::to_bits)
            );
        }
        let prep = die.mesh.extract_triangles(&die.region);
        let bvh = Bvh::build(&prep);

        let (mut top_count, mut seal_count) = (0, 0);
        let (mut top_error, mut seal_error) = (0.0_f64, 0.0_f64);
        for &point in &result.mesh.positions[die.margin.len()..] {
            let hit = bvh.closest_point(&prep, point).unwrap();
            let distance = margin_distance(hit.point, &die.margin);
            if distance > params.margin_seal_width + params.transition_width + 0.1 {
                let actual = bvh.closest_point(&prep, point).unwrap().distance;
                top_error = top_error.max((actual - params.cement_gap).abs());
                top_count += 1;
            } else if distance < params.margin_seal_width {
                let actual = bvh.closest_point(&prep, point).unwrap().distance;
                seal_error = seal_error.max((actual - params.seal_gap).abs());
                seal_count += 1;
            }
        }
        eprintln!("flat-top gap max error {top_error:.9} mm; seal max error {seal_error:.9} mm");
        assert!(top_count > 100 && seal_count > 100);
        assert!(top_error <= 0.005);
        assert!(seal_error <= 0.005);
        assert_disk(&result, DVec3::Z);
    }

    #[test]
    fn divergent_stump_margin_is_rejected() {
        let die = prepared_stump(&StumpParams {
            top_radius: 3.5,
            tilt_deg: 15.0,
            ..Default::default()
        })
        .unwrap();
        let params = InnerSurfaceParams {
            grid_step: 0.08,
            ..Default::default()
        };
        assert!(matches!(
            inner_surface(&die.mesh, &die.region, &die.margin, die.axis * 3.0, &params),
            Err(DesignError::MarginUndercut { depth, .. }) if depth > 0.4
        ));
    }

    #[test]
    fn bad_margins_and_parameters_return_errors() {
        let (mesh, region, margin) = plane();
        let p = InnerSurfaceParams::default();
        let bow = vec![margin[0], margin[2], margin[1], margin[3]];
        for points in [&margin[..2], &bow, &[]] {
            assert!(matches!(
                inner_surface(&mesh, &region, points, DVec3::Z, &p),
                Err(DesignError::InvalidMargin)
            ));
        }
        assert!(matches!(
            inner_surface(&mesh, &[], &margin, DVec3::Z, &p),
            Err(DesignError::EmptyRegion)
        ));
        assert!(matches!(
            inner_surface(&mesh, &region, &margin, DVec3::ZERO, &p),
            Err(DesignError::InvalidAxis)
        ));
        for step in [0.0, -1.0, 0.1001, 0.3, 1.0, 5.0, f64::NAN] {
            assert!(matches!(
                inner_surface(
                    &mesh,
                    &region,
                    &margin,
                    DVec3::Z,
                    &InnerSurfaceParams {
                        grid_step: step,
                        ..p.clone()
                    }
                ),
                Err(DesignError::InvalidParameter(_))
            ));
        }
        assert!(matches!(
            inner_surface(
                &mesh,
                &region,
                &margin,
                DVec3::Z,
                &InnerSurfaceParams {
                    grid_step: 1e-8,
                    ..p
                }
            ),
            Err(DesignError::GridTooLarge)
        ));
    }

    #[test]
    fn duplicates_clockwise_and_zero_area_faces() {
        let (mut mesh, mut region, mut margin) = plane();
        mesh.positions.push(mesh.positions[0]);
        mesh.triangles.push([0, 4, 1]);
        region.push(2);
        let p = InnerSurfaceParams {
            grid_step: 0.1,
            ..Default::default()
        };
        assert!(matches!(
            inner_surface(&mesh, &[2], &margin, DVec3::Z, &p),
            Err(DesignError::DegenerateRegion)
        ));
        margin.reverse();
        margin.insert(1, margin[0]);
        margin.push(margin[0]);
        let result = inner_surface(&mesh, &region, &margin, DVec3::Z, &p).unwrap();
        assert_eq!(result.boundary.len(), 4);
        assert_disk(&result, DVec3::Z);
    }

    #[test]
    fn nonzero_seal_and_smooth_transition_on_plane() {
        let (mesh, region, margin) = plane();
        let p = InnerSurfaceParams {
            seal_gap: 0.02,
            grid_step: 0.1,
            ..Default::default()
        };
        let result = inner_surface(&mesh, &region, &margin, DVec3::Z, &p).unwrap();
        let polygon = Polygon::new(&margin, Frame::new(DVec3::ZERO, DVec3::Z)).unwrap();
        for point in &result.mesh.positions[4..] {
            let expected = gap(polygon.distance(point.truncate()), &p);
            assert!((point.z - expected).abs() < 1e-12);
        }
        assert_eq!(gap(0.8, &p), 0.02);
        assert!((gap(1.05, &p) - 0.035).abs() < 1e-12);
        assert_eq!(gap(1.5, &p), 0.05);
        assert_disk(&result, DVec3::Z);
    }

    #[test]
    fn missing_scan_samples_fill_from_neighbours() {
        let (mut mesh, _, margin) = plane();
        mesh.triangles.pop();
        let p = InnerSurfaceParams {
            grid_step: 0.1,
            ..Default::default()
        };
        let result = inner_surface(&mesh, &[0], &margin, DVec3::Z, &p).unwrap();
        assert_disk(&result, DVec3::Z);
        assert!(
            result
                .mesh
                .positions
                .iter()
                .all(|v| v.is_finite() && v.z >= 0.0 && v.z <= 0.05 + 1e-12)
        );
        for point in &mut mesh.positions {
            point.x += 100.0;
        }
        assert!(matches!(
            inner_surface(&mesh, &[0], &margin, DVec3::Z, &p),
            Err(DesignError::NoSurfaceSamples)
        ));
    }

    #[test]
    fn sampled_ball_offsets_a_sloped_plane_in_normal_distance() {
        let (mut mesh, region, mut margin) = plane();
        for point in &mut mesh.positions {
            point.z = point.x * 0.5;
        }
        for point in &mut margin {
            point.z = point.x * 0.5;
        }
        let params = InnerSurfaceParams {
            margin_seal_width: 0.0,
            transition_width: 0.0,
            ..Default::default()
        };
        let result = inner_surface(&mesh, &region, &margin, DVec3::Z, &params).unwrap();
        let mut max_error = 0.0_f64;
        let mut count = 0;
        for p in &result.mesh.positions[4..] {
            if p.x > 0.1 && p.x < 2.9 && p.y > 0.1 && p.y < 2.9 {
                let distance = (p.z - 0.5 * p.x) / 1.25_f64.sqrt();
                max_error = max_error.max((distance - params.cement_gap).abs());
                count += 1;
            }
        }
        eprintln!("sampled ball, slope 0.5: max normal-gap error {max_error:.9} mm");
        assert!(count > 100);
        assert!(max_error < 0.005);
        assert_disk(&result, DVec3::Z);
    }

    #[test]
    fn concave_margin_keeps_only_interior_faces() {
        let margin = vec![
            DVec3::ZERO,
            DVec3::X * 3.0,
            DVec3::new(3.0, 1.0, 0.0),
            DVec3::new(1.0, 1.0, 0.0),
            DVec3::new(1.0, 3.0, 0.0),
            DVec3::Y * 3.0,
        ];
        let mesh = TriMesh::new(
            margin.clone(),
            vec![[0, 1, 3], [1, 2, 3], [0, 3, 5], [3, 4, 5]],
        );
        let params = InnerSurfaceParams {
            grid_step: 0.1,
            ..Default::default()
        };
        let result = inner_surface(&mesh, &[0, 1, 2, 3], &margin, DVec3::Z, &params).unwrap();
        assert_disk(&result, DVec3::Z);
        let area: f64 = (0..result.mesh.triangles.len())
            .map(|i| -result.mesh.triangle_cross(i).z * 0.5)
            .sum();
        assert!((area - 5.0).abs() < 1e-12);
    }

    #[test]
    fn undercut_above_margin_is_blocked_out_with_clear_faces() {
        let mut die = prepared_stump(&StumpParams::default()).unwrap();
        // A local concavity creates a real overhang entirely inside the margin.
        for p in &mut die.mesh.positions {
            if p.z > 1.0 && p.z < 4.85 {
                let dent = 0.55 * (1.0 - ((p.z - 2.8) / 0.8).abs()).max(0.0);
                let radius = p.truncate().length();
                p.x *= (radius - dent) / radius;
                p.y *= (radius - dent) / radius;
            }
        }
        assert!(
            crate::undercut_map(&die.mesh, &die.region, die.axis)
                .unwrap()
                .undercut_area
                > 0.0
        );
        let params = InnerSurfaceParams {
            grid_step: 0.1,
            ..Default::default()
        };
        let result = inner_surface(&die.mesh, &die.region, &die.margin, die.axis, &params).unwrap();
        assert_disk(&result, die.axis);
        let closed = Region::new(
            &die.mesh,
            &(0..die.mesh.triangles.len() as u32).collect::<Vec<_>>(),
        )
        .unwrap();
        for tri in &result.mesh.triangles {
            let points = tri.map(|i| result.mesh.positions[i as usize]);
            let gaps = tri.map(|i| result.target_gaps[i as usize]);
            for weights in ALL_WEIGHTS {
                let p = (0..3).map(|i| points[i] * weights[i]).sum::<DVec3>();
                let g = (0..3).map(|i| gaps[i] * weights[i]).sum::<f64>();
                assert!(signed_clearance(p, &closed).0 >= g - 0.001);
            }
        }
    }

    /// A tilted die with parallel (0°-taper) walls and scan-like radial noise: the
    /// noisy wall above the margin, `noise` mm deep, deterministic.
    fn noisy_parallel_die(noise: f64) -> crate::PreparedStump {
        let mut die = prepared_stump(&StumpParams {
            top_radius: 3.0,
            tilt_deg: 7.3,
            segments: 96,
            wall_steps: 40,
            ..Default::default()
        })
        .unwrap();
        let base = die.margin[0].dot(die.axis);
        for (i, p) in die.mesh.positions.iter_mut().enumerate() {
            let h = p.dot(die.axis) - base;
            if h > 0.05 && h < 3.8 {
                let radial = (*p - die.axis * p.dot(die.axis)).normalize();
                let hash = ((i as f64 * 12.9898).sin() * 43_758.545_3).fract();
                *p += radial * noise * hash;
            }
        }
        die
    }

    #[test]
    fn noisy_parallel_wall_reaches_clearance_everywhere() {
        let die = noisy_parallel_die(0.02);
        let params = InnerSurfaceParams {
            cement_gap: 0.03,
            ..Default::default()
        };
        let result = inner_surface(&die.mesh, &die.region, &die.margin, die.axis, &params).unwrap();
        assert_disk(&result, die.axis);
        let closed = Region::new(
            &die.mesh,
            &(0..die.mesh.triangles.len() as u32).collect::<Vec<_>>(),
        )
        .unwrap();
        for tri in &result.mesh.triangles {
            let points = tri.map(|i| result.mesh.positions[i as usize]);
            let gaps = tri.map(|i| result.target_gaps[i as usize]);
            for weights in ALL_WEIGHTS {
                let p = (0..3).map(|i| points[i] * weights[i]).sum::<DVec3>();
                let g = (0..3).map(|i| gaps[i] * weights[i]).sum::<f64>();
                assert!(signed_clearance(p, &closed).0 >= g - 0.001);
            }
        }
    }

    #[test]
    fn reversed_axis_reports_a_die_facing_away() {
        let die = noisy_parallel_die(0.02);
        let result = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            -die.axis,
            &InnerSurfaceParams::default(),
        );
        assert!(
            matches!(result, Err(DesignError::PrepFacesAway { share }) if share > 0.5),
            "{result:?}"
        );
    }

    /// Sample weights of every vertex, edge midpoint and centroid.
    const ALL_WEIGHTS: [[f64; 3]; 7] = [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.5, 0.5, 0.0],
        [0.0, 0.5, 0.5],
        [0.5, 0.0, 0.5],
        [1.0 / 3.0; 3],
    ];

    /// A flat floor with a fin that rises vertically, folds left over the floor
    /// and back right, stopping just short of a column to its right: the surface
    /// is not single-valued along the axis there, and the fold's top is open
    /// (like a scan hole above an overhang). The first-hit envelope jumps from
    /// the fold's top to the floor between two grid columns — a blocked-out
    /// cliff whose face is the fin's vertical wall. Closing that cliff raises
    /// the low vertex beside the wall until it stands beside the fold's tip;
    /// unless vertices are re-checked after such raises, the vertex ends up
    /// inside the fin's clearance — the deficit this test pins.
    #[test]
    fn raises_beside_a_leaning_fold_are_rechecked_at_vertices() {
        let margin = vec![
            DVec3::new(-4.0, -4.0, 0.0),
            DVec3::new(4.0, -4.0, 0.0),
            DVec3::new(4.0, 4.0, 0.0),
            DVec3::new(-4.0, 4.0, 0.0),
        ];
        let mut positions = margin.clone();
        let mut triangles = vec![[0, 1, 2], [0, 2, 3]];
        // (x, z) outline of the fin, with the side its faces bound (the wall
        // bounds space to its right, the fold the space above it).
        let outline = [
            (0.735, 0.0, DVec3::X),
            (0.735, 2.9, DVec3::X),
            (0.4, 2.95, DVec3::Z),
            (0.79, 2.95, DVec3::Z),
        ];
        for window in outline.windows(2) {
            let (a, b) = (window[0], window[1]);
            let (base, outward) = (positions.len() as u32, a.2);
            // Quad between the sections, wound so the faces point `outward`.
            let [p, q, r, s] = [
                DVec3::new(a.0, -0.5, a.1),
                DVec3::new(a.0, 0.5, a.1),
                DVec3::new(b.0, 0.5, b.1),
                DVec3::new(b.0, -0.5, b.1),
            ];
            let flip = (q - p).cross(r - q).dot(outward) < 0.0;
            for point in [p, q, r, s] {
                positions.push(point);
            }
            if flip {
                triangles.push([base, base + 2, base + 1]);
                triangles.push([base, base + 3, base + 2]);
            } else {
                triangles.push([base, base + 1, base + 2]);
                triangles.push([base, base + 2, base + 3]);
            }
        }
        let mesh = TriMesh::new(positions, triangles);
        let region: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
        assert!(
            crate::undercut_map(&mesh, &region, DVec3::Z)
                .unwrap()
                .undercut_area
                > 0.0
        );
        let params = InnerSurfaceParams {
            margin_seal_width: 0.0,
            transition_width: 0.0,
            grid_step: 0.1,
            ..Default::default()
        };
        let result = inner_surface(&mesh, &region, &margin, DVec3::Z, &params).unwrap();
        assert_disk(&result, DVec3::Z);
        let closed = Region::new(&mesh, &region).unwrap();
        for tri in &result.mesh.triangles {
            let points = tri.map(|i| result.mesh.positions[i as usize]);
            let gaps = tri.map(|i| result.target_gaps[i as usize]);
            for weights in ALL_WEIGHTS {
                let p = (0..3).map(|i| points[i] * weights[i]).sum::<DVec3>();
                let g = (0..3).map(|i| gaps[i] * weights[i]).sum::<f64>();
                let (gap, _) = signed_clearance(p, &closed);
                assert!(gap >= g - 0.001, "{p:?} gap {gap} target {g}");
            }
        }
    }

    #[test]
    fn positive_seal_faces_use_interpolated_boundary_targets() {
        let (mesh, region, margin) = plane();
        let params = InnerSurfaceParams {
            seal_gap: 0.02,
            grid_step: 0.1,
            ..Default::default()
        };
        let surface = inner_surface(&mesh, &region, &margin, DVec3::Z, &params).unwrap();
        assert!(surface.target_gaps[..4].iter().all(|&g| g == 0.0));
        assert!(
            surface.target_gaps[4..]
                .iter()
                .all(|&g| g >= params.seal_gap)
        );
        let mut boundary_edges = 0;
        for tri in &surface.mesh.triangles {
            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                let (a, b) = (a as usize, b as usize);
                let midpoint = (surface.mesh.positions[a] + surface.mesh.positions[b]) * 0.5;
                let target = (surface.target_gaps[a] + surface.target_gaps[b]) * 0.5;
                assert!(midpoint.z >= target - 0.001);
                if (a < 4) != (b < 4) && (target - 0.01).abs() < 1e-12 {
                    boundary_edges += 1;
                    assert!((midpoint.z - 0.01).abs() < 1e-12);
                }
            }
        }
        assert!(boundary_edges > 0);
    }

    #[test]
    fn steep_envelope_is_refined_in_surface_space() {
        let die = prepared_stump(&StumpParams::default()).unwrap();
        let frame = Frame::new(die.margin[0], die.axis);
        let polygon = Polygon::new(&die.margin, frame).unwrap();
        let prep = Region::new(&die.mesh, &die.region).unwrap();
        let params = InnerSurfaceParams {
            grid_step: 0.1,
            ..Default::default()
        };
        let mut grid = Grid::new(&polygon, &params).unwrap();
        grid.cast(&polygon, frame, &prep);
        grid.fill_holes().unwrap();
        let (surface, _) = triangulate(&polygon, frame, &grid, &prep).unwrap();
        for tri in &surface.mesh.triangles {
            let heights = tri.map(|i| frame.height(surface.mesh.positions[i as usize]));
            let span = heights.into_iter().fold(f64::NEG_INFINITY, f64::max)
                - heights.into_iter().fold(f64::INFINITY, f64::min);
            assert!(span <= params.grid_step + 1e-6, "axial spacing {span}");
        }
        assert_disk(&surface, die.axis);
    }

    #[test]
    #[ignore]
    fn perf_inner_surface_10mm() {
        let die = prepared_stump(&StumpParams {
            base_radius: 5.0,
            top_radius: 4.6,
            plate_half_width: 7.0,
            ..Default::default()
        })
        .unwrap();
        let start = std::time::Instant::now();
        let result = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams::default(),
        )
        .unwrap();
        let elapsed = start.elapsed().as_secs_f64();
        eprintln!(
            "perf_inner_surface_10mm: {elapsed:.6} s; {} vertices, {} triangles",
            result.mesh.positions.len(),
            result.mesh.triangles.len()
        );
        assert!(elapsed < 1.5, "inner surface exceeded 1.5 s: {elapsed}");
        assert_disk(&result, die.axis);
    }

    /// A flat-topped die whose margin runs along the foot of a 0.3 mm bevel.
    /// The region leaves out the bevel on the -y side, as a traced region that
    /// keeps whole triangles inside a margin crossing them can; `drop` lowers
    /// that side's margin below the scan.
    fn bevelled_die(drop: f64) -> (TriMesh, Vec<u32>, Vec<DVec3>) {
        let top = [(-2.0, -2.0), (2.0, -2.0), (2.0, 2.0), (-2.0, 2.0)];
        let mut positions: Vec<_> = top.iter().map(|&(x, y)| DVec3::new(x, y, 0.0)).collect();
        positions.extend(
            top.iter()
                .map(|&(x, y)| DVec3::new(x * 1.15, y * 1.15, -0.3)),
        );
        let mut triangles = vec![[0, 1, 2], [0, 2, 3]];
        for i in 0..4 {
            let j = (i + 1) % 4;
            triangles.push([4 + i, 4 + j, j]);
            triangles.push([4 + i, j, i]);
        }
        let mut margin = Vec::new();
        for i in 0..4 {
            let (a, b) = (positions[4 + i], positions[4 + (i + 1) % 4]);
            for k in 0..46 {
                let mut p = a.lerp(b, k as f64 / 46.0);
                if i == 0 && k > 0 {
                    p.z -= drop;
                }
                margin.push(p);
            }
        }
        let region = [0, 1, 4, 5, 6, 7, 8, 9].to_vec();
        (TriMesh::new(positions, triangles), region, margin)
    }

    #[test]
    fn margin_beyond_the_region_edge_is_judged_by_the_scan() {
        let (mesh, region, margin) = bevelled_die(0.0);
        let params = InnerSurfaceParams::default();
        let result = inner_surface(&mesh, &region, &margin, DVec3::Z, &params).unwrap();
        assert_disk(&result, DVec3::Z);
        let all: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
        let scan = Region::new(&mesh, &all).unwrap();
        for tri in &result.mesh.triangles {
            let points = tri.map(|i| result.mesh.positions[i as usize]);
            let gaps = tri.map(|i| result.target_gaps[i as usize]);
            for weights in ALL_WEIGHTS {
                let p = (0..3).map(|i| points[i] * weights[i]).sum::<DVec3>();
                let g = (0..3).map(|i| gaps[i] * weights[i]).sum::<f64>();
                assert!(signed_clearance(p, &scan).0 >= g - 0.001);
            }
        }
        // A margin 0.5 mm inside the die is still rejected.
        let (mesh, region, margin) = bevelled_die(0.5);
        assert_eq!(
            inner_surface(&mesh, &region, &margin, DVec3::Z, &params).unwrap_err(),
            DesignError::RefinementLimit
        );
    }

    /// A vertical wall in x = 0 with 0.1 µm sawtooth noise, 3 mm tall, closed by a
    /// top facing +z: beside it no raise gains clearance until the top.
    fn sawtooth_wall() -> Region {
        let mut profile: Vec<_> = (0..=120)
            .map(|k| DVec3::new(if k % 2 == 0 { 0.0 } else { -1e-4 }, 0.0, k as f64 * 0.025))
            .collect();
        profile.push(DVec3::new(-3.0, 0.0, 3.0));
        let mut positions = Vec::new();
        for p in &profile {
            positions.push(*p - DVec3::Y * 3.0);
            positions.push(*p + DVec3::Y * 3.0);
        }
        let mut triangles = Vec::new();
        for j in 0..profile.len() as u32 - 1 {
            let (a, b, c, d) = (2 * j, 2 * j + 1, 2 * j + 3, 2 * j + 2);
            triangles.push([a, b, c]);
            triangles.push([a, c, d]);
        }
        let mesh = TriMesh::new(positions, triangles);
        let all: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
        Region::new(&mesh, &all).unwrap()
    }

    #[test]
    fn stalled_raise_beside_a_sawtooth_wall_climbs_to_clearance() {
        let wall = sawtooth_wall();
        let target = 0.0302;
        let start = DVec3::new(0.03, 0.1, 0.5);
        let clearance = |p| signed_clearance(p, &wall);
        let cleared = clear_point_by(start, target, DVec3::Z, &clearance).unwrap();
        assert_eq!((cleared.x, cleared.y), (start.x, start.y));
        assert!(signed_clearance(cleared, &wall).0 >= target - 1e-7);
        // The lowest clear height is about 3.0035 mm, just over the top edge.
        assert!(cleared.z > 3.0 && cleared.z < 3.01, "{}", cleared.z);
    }

    #[test]
    fn ordinary_raises_beside_a_curved_wall_need_few_queries() {
        // The exact signed distance of a 2 mm sphere: Newton steps beside its
        // curved side land slightly high, never exactly on the target.
        let queries = std::cell::Cell::new(0);
        let clearance = |p: DVec3| {
            queries.set(queries.get() + 1);
            (p.length() - 2.0, p.normalize())
        };
        let target = 0.03;
        let points = 40;
        for k in 0..points {
            // Off-grid azimuths, heights and small deficits beside the wall.
            let angle = k as f64 * 0.37 + 0.1;
            let z = 0.2 + 0.013 * k as f64;
            let rho = (2.0 + target - 0.001 - 0.0001 * k as f64).powi(2) - z * z;
            let start = DVec3::new(angle.cos(), angle.sin(), 0.0) * rho.sqrt() + DVec3::Z * z;
            let cleared = clear_point_by(start, target, DVec3::Z, &clearance).unwrap();
            let actual = cleared.length() - 2.0;
            assert!(
                actual >= target - 1e-7 && actual <= target + 1e-4,
                "{actual}"
            );
        }
        // One Newton step lands within 0.1 µm above the target. Demanding 0.1 nm
        // instead costs a bisection of about 15 queries.
        assert!(queries.get() <= points * 3, "{} queries", queries.get());
    }

    /// Build a rectangular base plate with a sharp V-shaped ridge along x = 0
    /// (crest radius 0, height `ridge_height`, half-width `ridge_half_width`).
    fn sharp_ridge_die(
        half_extent: f64,
        ridge_height: f64,
        ridge_half_width: f64,
    ) -> (TriMesh, Vec<u32>, Vec<DVec3>) {
        let xs = [
            -half_extent,
            -ridge_half_width,
            0.0,
            ridge_half_width,
            half_extent,
        ];
        let ys = [-half_extent, -1.5, -1.2, 1.2, 1.5, half_extent];
        let mut positions = Vec::new();
        for &y in &ys {
            for &x in &xs {
                let in_y = (1.0 - ((y.abs() - 1.2).max(0.0) / 0.3).clamp(0.0, 1.0)).max(0.0);
                let in_x = (1.0 - x.abs() / ridge_half_width).max(0.0);
                let z = ridge_height * in_x * in_y;
                positions.push(DVec3::new(x, y, z));
            }
        }
        let nx = xs.len() as u32;
        let mut triangles = Vec::new();
        for j in 0..(ys.len() as u32 - 1) {
            for i in 0..(nx - 1) {
                let a = j * nx + i;
                let b = a + 1;
                let c = a + nx;
                let d = c + 1;
                triangles.push([a, b, d]);
                triangles.push([a, d, c]);
            }
        }
        let margin = vec![
            DVec3::new(-half_extent, -half_extent, 0.0),
            DVec3::new(half_extent, -half_extent, 0.0),
            DVec3::new(half_extent, half_extent, 0.0),
            DVec3::new(-half_extent, half_extent, 0.0),
        ];
        let region: Vec<u32> = (0..triangles.len() as u32).collect();
        (TriMesh::new(positions, triangles), region, margin)
    }

    /// Independent 3D sphere-admittance check: returns `(worst_reach_gap, worst_mesh_penetration)`
    /// across all interior vertices of `surface` for spheres of `radius` mm from the die side.
    fn measure_sphere_admittance(
        surface: &InnerSurface,
        margin: &[DVec3],
        axis: DVec3,
        radius: f64,
        step: f64,
    ) -> (f64, f64) {
        let axis = unit_axis(axis).unwrap();
        let frame = Frame::new(margin[0], axis);
        let polygon = Polygon::new(margin, frame).unwrap();
        let bvh = Bvh::build(&surface.mesh);
        let r2 = radius * radius;
        let pad = (radius / step).ceil() as isize;
        let nx = ((polygon.max.x - polygon.min.x) / step).ceil() as isize + 1;
        let ny = ((polygon.max.y - polygon.min.y) / step).ceil() as isize + 1;
        let cnx = (nx + 2 * pad) as usize;
        let cny = (ny + 2 * pad) as usize;
        let verts: Vec<(DVec2, f64)> = surface
            .mesh
            .positions
            .iter()
            .map(|&p| (frame.project(p), frame.height(p)))
            .collect();
        let mut centers = vec![f64::INFINITY; cnx * cny];
        for &(p2d, h) in &verts {
            let rel = (p2d - polygon.min) / step + DVec2::splat(pad as f64);
            let cx_lo = (rel.x - radius / step).floor().max(0.0) as usize;
            let cx_hi = ((rel.x + radius / step).ceil() as usize).min(cnx - 1);
            let cy_lo = (rel.y - radius / step).floor().max(0.0) as usize;
            let cy_hi = ((rel.y + radius / step).ceil() as usize).min(cny - 1);
            for cy in cy_lo..=cy_hi {
                let qy = polygon.min.y + (cy as isize - pad) as f64 * step;
                let dy2 = (p2d.y - qy).powi(2);
                if dy2 > r2 {
                    continue;
                }
                for cx in cx_lo..=cx_hi {
                    let qx = polygon.min.x + (cx as isize - pad) as f64 * step;
                    let d2 = (p2d.x - qx).powi(2) + dy2;
                    if d2 <= r2 {
                        let z = h - (r2 - d2).max(0.0).sqrt();
                        let slot = &mut centers[cy * cnx + cx];
                        if z < *slot {
                            *slot = z;
                        }
                    }
                }
            }
        }
        let mut normals = vec![DVec3::ZERO; verts.len()];
        for (f, tri) in surface.mesh.triangles.iter().enumerate() {
            let n = surface.mesh.triangle_cross(f);
            for &v in tri {
                normals[v as usize] += n;
            }
        }
        for n in &mut normals {
            *n = n.normalize_or_zero();
        }
        let boundary = surface.boundary.len();
        let search_r = radius + step;
        let search_r2 = search_r * search_r;
        let mut worst_reach = 0.0_f64;
        let mut worst_penetration = 0.0_f64;
        for (i, &(p2d, _)) in verts.iter().enumerate().skip(boundary) {
            let p3d = surface.mesh.positions[i];
            let rel = (p2d - polygon.min) / step + DVec2::splat(pad as f64);
            let cx_lo = (rel.x - search_r / step).floor().max(0.0) as usize;
            let cx_hi = ((rel.x + search_r / step).ceil() as usize).min(cnx - 1);
            let cy_lo = (rel.y - search_r / step).floor().max(0.0) as usize;
            let cy_hi = ((rel.y + search_r / step).ceil() as usize).min(cny - 1);
            let mut best_gap = f64::INFINITY;
            let mut best_center = None;
            for cy in cy_lo..=cy_hi {
                let qy = polygon.min.y + (cy as isize - pad) as f64 * step;
                let dy2 = (p2d.y - qy).powi(2);
                if dy2 > search_r2 {
                    continue;
                }
                for cx in cx_lo..=cx_hi {
                    let qx = polygon.min.x + (cx as isize - pad) as f64 * step;
                    let d2 = (p2d.x - qx).powi(2) + dy2;
                    if d2 <= search_r2 {
                        let cz = centers[cy * cnx + cx];
                        if cz.is_finite() {
                            let c = frame.lift(DVec2::new(qx, qy), cz);
                            let gap = (p3d.distance(c) - radius).max(0.0);
                            if gap < best_gap {
                                best_gap = gap;
                                best_center = Some(c);
                            }
                        }
                    }
                }
            }
            if best_gap > 1e-4 && normals[i].length_squared() > 0.5 {
                let q_tan = frame.project(p3d + normals[i] * radius);
                let mut cz = f64::INFINITY;
                for &(vp2d, vh) in &verts {
                    let d2 = vp2d.distance_squared(q_tan);
                    if d2 <= r2 {
                        cz = cz.min(vh - (r2 - d2).max(0.0).sqrt());
                    }
                }
                if cz.is_finite() {
                    let c = frame.lift(q_tan, cz);
                    let gap = (p3d.distance(c) - radius).max(0.0);
                    if gap < best_gap {
                        best_gap = gap;
                        best_center = Some(c);
                    }
                }
            }
            let c = best_center.expect("every interior vertex has a candidate sphere center");
            worst_reach = worst_reach.max(best_gap);
            let d_mesh = bvh.closest_point(&surface.mesh, c).unwrap().distance;
            worst_penetration = worst_penetration.max((radius - d_mesh).max(0.0));
        }
        (worst_reach, worst_penetration)
    }

    #[test]
    fn tool_compensation_admits_sphere_everywhere_on_sharp_ridge() {
        let (mut mesh, region, mut margin) = sharp_ridge_die(3.0, 1.5, 0.5);
        // Rotate off-axis to ensure no coordinate-axis alignment assumption.
        let rot = glam::DQuat::from_rotation_y(0.41) * glam::DQuat::from_rotation_x(-0.27);
        for p in &mut mesh.positions {
            *p = rot * *p;
        }
        for p in &mut margin {
            *p = rot * *p;
        }
        let axis = rot * DVec3::Z;
        let step = 0.08;
        let diameter = 1.0;
        let radius = diameter * 0.5;

        // Without compensation, the sharp ridge cannot admit a sphere of radius 0.5 mm.
        let uncomp = inner_surface(
            &mesh,
            &region,
            &margin,
            axis,
            &InnerSurfaceParams {
                grid_step: step,
                tool_diameter: 0.0,
                ..Default::default()
            },
        )
        .unwrap();
        let (uncomp_gap, _) = measure_sphere_admittance(&uncomp, &margin, axis, radius, step);
        assert!(
            uncomp_gap > 0.2,
            "uncompensated sharp ridge should block the bur, got gap {uncomp_gap:.4} mm"
        );

        // With tool compensation, the ridge opens so a sphere of radius 0.5 mm fits everywhere.
        let comp = inner_surface(
            &mesh,
            &region,
            &margin,
            axis,
            &InnerSurfaceParams {
                grid_step: step,
                tool_diameter: diameter,
                ..Default::default()
            },
        )
        .unwrap();
        assert_disk(&comp, axis);
        for (&v, p) in comp.boundary.iter().zip(&margin) {
            assert_eq!(comp.mesh.positions[v as usize], *p);
        }
        let (comp_gap, comp_pen) = measure_sphere_admittance(&comp, &margin, axis, radius, step);
        assert!(
            comp_gap <= 0.015,
            "compensated sharp ridge still had reach gap {comp_gap:.4} mm"
        );
        assert!(
            comp_pen <= step,
            "compensated sphere penetrated mesh by {comp_pen:.4} mm"
        );
        // Die clearance is never reduced anywhere (vertices, midpoints, centroids).
        let prep = Region::new(&mesh, &region).unwrap();
        for tri in &comp.mesh.triangles {
            let pts = tri.map(|i| comp.mesh.positions[i as usize]);
            let gaps = tri.map(|i| comp.target_gaps[i as usize]);
            for w in ALL_WEIGHTS {
                let p = (0..3).map(|i| pts[i] * w[i]).sum::<DVec3>();
                let g = (0..3).map(|i| gaps[i] * w[i]).sum::<f64>();
                assert!(signed_clearance(p, &prep).0 >= g - 0.001);
            }
        }
    }

    #[test]
    fn tool_compensation_admits_sphere_on_tilted_noisy_stump() {
        let mut die = prepared_stump(&StumpParams {
            segments: 96,
            wall_steps: 16,
            ..Default::default()
        })
        .unwrap();
        let rot = glam::DQuat::from_rotation_y(0.31) * glam::DQuat::from_rotation_z(-0.52);
        for (i, p) in die.mesh.positions.iter_mut().enumerate() {
            if p.z > 1.05 && p.z < 4.8 {
                let radial = DVec3::new(p.x, p.y, 0.0).normalize_or_zero();
                let hash = ((i as f64 * 12.9898).sin() * 43_758.545_3).fract();
                *p += radial * (0.008 * (hash - 0.5));
            }
            *p = rot * *p;
        }
        for p in &mut die.margin {
            *p = rot * *p;
        }
        die.axis = rot * die.axis;
        let step = 0.08;
        let diameter = 1.2;
        let radius = diameter * 0.5;
        let surface = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: step,
                tool_diameter: diameter,
                ..Default::default()
            },
        )
        .unwrap();
        assert_disk(&surface, die.axis);
        let (reach_gap, pen) =
            measure_sphere_admittance(&surface, &die.margin, die.axis, radius, step);
        assert!(
            reach_gap <= 0.02,
            "stump reach gap after compensation: {reach_gap:.4} mm"
        );
        assert!(
            pen <= step,
            "stump sphere penetration after compensation: {pen:.4} mm"
        );
        let prep = Region::new(&die.mesh, &die.region).unwrap();
        for tri in &surface.mesh.triangles {
            let pts = tri.map(|i| surface.mesh.positions[i as usize]);
            let gaps = tri.map(|i| surface.target_gaps[i as usize]);
            for w in ALL_WEIGHTS {
                let p = (0..3).map(|i| pts[i] * w[i]).sum::<DVec3>();
                let g = (0..3).map(|i| gaps[i] * w[i]).sum::<f64>();
                assert!(signed_clearance(p, &prep).0 >= g - 0.001);
            }
        }
    }

    #[test]
    fn tool_compensation_leaves_flat_sloped_wall_and_die_groove_unmodified() {
        // A smooth sloped plane (no artificial vertical step at the margin) needs zero over-milling.
        let (mut mesh, region, mut margin) = plane();
        for p in &mut mesh.positions {
            p.z = p.x * 0.6;
        }
        for p in &mut margin {
            p.z = p.x * 0.6;
        }
        let base = inner_surface(
            &mesh,
            &region,
            &margin,
            DVec3::Z,
            &InnerSurfaceParams {
                grid_step: 0.1,
                tool_diameter: 0.0,
                ..Default::default()
            },
        )
        .unwrap();
        let comp = inner_surface(
            &mesh,
            &region,
            &margin,
            DVec3::Z,
            &InnerSurfaceParams {
                grid_step: 0.1,
                tool_diameter: 1.2,
                ..Default::default()
            },
        )
        .unwrap();
        let max_diff = base
            .mesh
            .positions
            .iter()
            .zip(&comp.mesh.positions)
            .map(|(a, b)| a.distance(*b))
            .fold(0.0_f64, f64::max);
        assert!(
            max_diff < 0.005,
            "sloped plane was over-milled by {max_diff:.6} mm"
        );

        // A pure V-valley on the die (convex protrusion on the crown intaglio) is already millable.
        let xs = [-3.0, 0.0, 3.0];
        let ys = [-3.0, 3.0];
        let mut g_pos = Vec::new();
        for &y in &ys {
            for &x in &xs {
                g_pos.push(DVec3::new(x, y, 0.6 * x.abs()));
            }
        }
        let groove = TriMesh::new(g_pos, vec![[0, 1, 4], [0, 4, 3], [1, 2, 5], [1, 5, 4]]);
        let g_region = vec![0, 1, 2, 3];
        let g_margin = vec![
            groove.positions[0],
            groove.positions[1],
            groove.positions[2],
            groove.positions[5],
            groove.positions[4],
            groove.positions[3],
        ];
        let g_base = inner_surface(
            &groove,
            &g_region,
            &g_margin,
            DVec3::Z,
            &InnerSurfaceParams {
                grid_step: 0.1,
                tool_diameter: 0.0,
                ..Default::default()
            },
        )
        .unwrap();
        let g_comp = inner_surface(
            &groove,
            &g_region,
            &g_margin,
            DVec3::Z,
            &InnerSurfaceParams {
                grid_step: 0.1,
                tool_diameter: 1.2,
                ..Default::default()
            },
        )
        .unwrap();
        let g_diff = g_base
            .mesh
            .positions
            .iter()
            .zip(&g_comp.mesh.positions)
            .map(|(a, b)| a.distance(*b))
            .fold(0.0_f64, f64::max);
        assert!(
            g_diff < 0.005,
            "die valley was unnecessarily over-milled by {g_diff:.6} mm"
        );
    }

    #[test]
    fn gap_zone_map_and_painted_zones_control_clearance() {
        let die = prepared_stump(&StumpParams::default()).unwrap();
        let default_map = gap_zone_map(&die.mesh, &die.region, &die.margin, 0.8, &[]).unwrap();
        assert!(!default_map.vertices.is_empty());
        assert_eq!(default_map.vertices.len(), default_map.zones.len());
        assert_eq!(default_map.vertices.len(), default_map.distances.len());
        // Top centre (z = 5.0) is in the Gap zone; margin band (distance <= 0.8) is NoGap.
        let top_center = DVec3::new(0.0, 0.0, 5.0);
        let nearest = |map: &GapZoneMap, target: DVec3| {
            map.vertices
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    die.mesh.positions[**a as usize]
                        .distance_squared(target)
                        .total_cmp(&die.mesh.positions[**b as usize].distance_squared(target))
                })
                .unwrap()
                .0
        };
        let top_idx = nearest(&default_map, top_center);
        assert_eq!(default_map.zones[top_idx], GapZone::Gap);
        assert!(default_map.zones.contains(&GapZone::NoGap));

        // Paint a NoGap zone covering the top rim near +X, then overlap part of it back to Gap
        // (last edit wins; rim vertices exist densely around r ~ 2.43 mm, z = 5.0).
        let rim_pt = DVec3::new(2.43, 0.0, 5.0);
        let rim_side = DVec3::new(2.35, 0.65, 5.0);
        let edits = vec![
            GapZoneEdit {
                center: rim_pt,
                radius: 1.0,
                with_gap: false,
            },
            GapZoneEdit {
                center: rim_pt,
                radius: 0.35,
                with_gap: true,
            },
        ];
        let edited_map = gap_zone_map(&die.mesh, &die.region, &die.margin, 0.8, &edits).unwrap();
        assert_eq!(
            edited_map.zones[nearest(&edited_map, rim_side)],
            GapZone::NoGap
        );
        assert_eq!(edited_map.zones[nearest(&edited_map, rim_pt)], GapZone::Gap);

        // Now verify inner_surface respects the painted NoGap island on the occlusal top
        // (gap drops to seal_gap = 0.0 mm inside the island, stays at cement_gap = 0.08 mm away).
        let no_gap_edit = vec![GapZoneEdit {
            center: top_center,
            radius: 1.0,
            with_gap: false,
        }];
        let surface = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                cement_gap: 0.08,
                seal_gap: 0.0,
                margin_seal_width: 0.8,
                transition_width: 0.4,
                grid_step: 0.1,
                gap_zones: no_gap_edit,
                ..Default::default()
            },
        )
        .unwrap();
        assert_disk(&surface, die.axis);
        let prep = die.mesh.extract_triangles(&die.region);
        let bvh = Bvh::build(&prep);
        let mut inside_island = 0;
        let mut outside_island = 0;
        for &p in &surface.mesh.positions[die.margin.len()..] {
            let hit = bvh.closest_point(&prep, p).unwrap();
            if hit.point.z < 4.8 {
                continue;
            }
            let r = hit.point.truncate().length();
            if r < 0.7 {
                assert!(
                    hit.distance < 0.005,
                    "painted no-gap island still had gap {:.4} mm",
                    hit.distance
                );
                inside_island += 1;
            } else if r > 1.6 && r < 2.2 {
                assert!(
                    (hit.distance - 0.08).abs() < 0.005,
                    "outside painted no-gap island gap was {:.4} mm (expected 0.08)",
                    hit.distance
                );
                outside_island += 1;
            }
        }
        assert!(inside_island > 10 && outside_island > 10);
    }

    #[test]
    fn invalid_tool_diameter_and_gap_zone_edits_are_rejected() {
        let (mesh, region, margin) = plane();
        for bad_tool in [-0.1, 5.1, f64::NAN, f64::INFINITY] {
            assert!(matches!(
                inner_surface(
                    &mesh,
                    &region,
                    &margin,
                    DVec3::Z,
                    &InnerSurfaceParams {
                        grid_step: 0.1,
                        tool_diameter: bad_tool,
                        ..Default::default()
                    }
                ),
                Err(DesignError::InvalidParameter(_))
            ));
        }
        for bad_edit in [
            GapZoneEdit {
                center: DVec3::NAN,
                radius: 0.5,
                with_gap: false,
            },
            GapZoneEdit {
                center: DVec3::ZERO,
                radius: 0.0,
                with_gap: false,
            },
            GapZoneEdit {
                center: DVec3::ZERO,
                radius: -0.2,
                with_gap: true,
            },
            GapZoneEdit {
                center: DVec3::ZERO,
                radius: f64::NAN,
                with_gap: true,
            },
        ] {
            assert!(matches!(
                inner_surface(
                    &mesh,
                    &region,
                    &margin,
                    DVec3::Z,
                    &InnerSurfaceParams {
                        grid_step: 0.1,
                        gap_zones: vec![bad_edit],
                        ..Default::default()
                    }
                ),
                Err(DesignError::InvalidParameter(_))
            ));
            assert!(matches!(
                gap_zone_map(&mesh, &region, &margin, 0.8, &[bad_edit]),
                Err(DesignError::InvalidParameter(_))
            ));
        }
        assert!(matches!(
            gap_zone_map(&mesh, &[], &margin, 0.8, &[]),
            Err(DesignError::EmptyRegion)
        ));
        assert!(matches!(
            gap_zone_map(&mesh, &region, &margin[..2], 0.8, &[]),
            Err(DesignError::InvalidMargin)
        ));
    }
}
