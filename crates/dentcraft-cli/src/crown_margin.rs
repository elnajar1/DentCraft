//! Finds the margin line of a crown mesh: its open rim, or on a closed solid the sharp edge where
//! the inner (intaglio) surface turns into the outer surface.
//!
//! On a closed crown the two sides are first told apart where that is certain, by how much of the
//! outside each triangle sees: the walls and floor of the cavity see little, the outer surface
//! sees nearly everything. The margin is then the cheapest cut between those two seeds, where
//! cutting along a sharp convex edge is cheap and cutting across a smooth surface is not.

use std::collections::HashMap;
use std::f64::consts::PI;

use dentcraft_mesh::{Bvh, TriMesh};
use glam::DVec3;

/// An open boundary is the crown's rim, not a pinhole, from this share of the mesh diagonal.
const MIN_RIM_SHARE: f64 = 0.3;
/// Rays per triangle for its view of the outside.
const VIEW_RAYS: usize = 32;
/// At most this many triangles cast rays; the others take the view of the nearest one that did.
const MAX_VIEWS: usize = 10_000;
/// Triangles that see less than this share of the outside belong to the cavity ...
const CAVITY_VIEW: f64 = 0.5;
/// ... and those that see more than this, and face away from its opening, to the outer surface.
const OUTER_VIEW: f64 = 0.7;
/// Convex fold (degrees) up to which an edge counts as smooth, and from which it is fully sharp.
const SMOOTH_FOLD_DEG: f64 = 20.0;
const SHARP_FOLD_DEG: f64 = 70.0;
/// Cost per mm of cutting along a fully sharp edge; a smooth one costs 1.
const SHARP_COST: f64 = 0.05;
/// A cut that costs more than this per mm does not follow a margin edge.
const MAX_MEAN_COST: f64 = 0.6;

/// The margin as unordered edges of the mesh.
#[derive(Clone, Debug)]
pub struct MarginLine {
    segments: Vec<[DVec3; 2]>,
    /// The vertices on the line, each once.
    pub points: Vec<DVec3>,
    /// On a closed crown, whether each triangle is on the inner side of the line.
    pub inner: Option<Vec<bool>>,
}

impl MarginLine {
    fn new(mesh: &TriMesh, edges: &[[u32; 2]], inner: Option<Vec<bool>>) -> Self {
        let mut vertices: Vec<u32> = edges.iter().flatten().copied().collect();
        vertices.sort_unstable();
        vertices.dedup();
        let at = |v: u32| mesh.positions[v as usize];
        Self {
            segments: edges.iter().map(|e| e.map(at)).collect(),
            points: vertices.into_iter().map(at).collect(),
            inner,
        }
    }

    pub fn distance(&self, p: DVec3) -> f64 {
        let to_segment = |[a, b]: &[DVec3; 2]| {
            let edge = *b - *a;
            let t = ((p - *a).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
            p.distance_squared(*a + edge * t)
        };
        self.segments
            .iter()
            .map(to_segment)
            .fold(f64::INFINITY, f64::min)
            .sqrt()
    }
}

/// The margin line of `mesh`, or why there is none.
///
/// `mesh` must be prepared: welded, without collapsed or zero-area triangles (as `compare`
/// prepares its input). On a raw mesh every triangle edge looks like an open rim, and a
/// zero-area triangle has no normal, so the closed-crown search would see a NaN.
pub fn margin_line(mesh: &TriMesh) -> Result<MarginLine, &'static str> {
    let rim = open_rim(mesh);
    if !rim.is_empty() {
        return Ok(MarginLine::new(mesh, &rim, None));
    }
    let (seam, inner) = closed_seam(mesh)?;
    Ok(MarginLine::new(mesh, &seam, Some(inner)))
}

/// Edges of the open boundaries that are large enough to be the crown's rim.
fn open_rim(mesh: &TriMesh) -> Vec<[u32; 2]> {
    let min_size = MIN_RIM_SHARE * mesh.bounds().map_or(0.0, |b| b.diagonal());
    let mut edges = Vec::new();
    for rim in mesh.boundary_loops() {
        let points = rim.iter().map(|&v| mesh.positions[v as usize]);
        let low = points.clone().fold(DVec3::INFINITY, DVec3::min);
        let high = points.fold(DVec3::NEG_INFINITY, DVec3::max);
        if low.distance(high) >= min_size {
            edges.extend((0..rim.len()).map(|i| [rim[i], rim[(i + 1) % rim.len()]]));
        }
    }
    edges
}

/// The edges between the inner and outer side of a closed crown, and which triangles are inside.
fn closed_seam(mesh: &TriMesh) -> Result<(Vec<[u32; 2]>, Vec<bool>), &'static str> {
    let graph = Graph::build(mesh);
    let views = views(mesh, &graph);
    let normal = |i: usize| mesh.triangle_cross(i).normalize();
    let area = |i: usize| mesh.triangle_cross(i).length();

    let cavity = graph.largest_part(|i| views[i].share < CAVITY_VIEW, area);
    let opening: DVec3 = (0..mesh.triangle_count())
        .filter(|&i| cavity[i])
        .map(|i| views[i].direction * area(i))
        .sum();
    let Some(opening) = opening.try_normalize() else {
        return Err("no inner surface found");
    };
    let outer = graph.largest_part(
        |i| views[i].share > OUTER_VIEW && normal(i).dot(opening) < -0.2,
        area,
    );
    if !outer.contains(&true) {
        return Err("no outer surface found");
    }

    let inner = graph.source_side(&cavity, &outer);
    let (mut edges, mut length, mut cost) = (Vec::new(), 0.0, 0.0);
    for (arc, link) in graph.links.iter().enumerate() {
        if let Some(link) = link
            && inner[arc / 3]
            && !inner[link.to as usize]
        {
            edges.push(link.edge);
            length += link.length;
            cost += link.length * link.cost;
        }
    }
    if edges.is_empty() || !connected(&edges) {
        return Err("the inner and outer surfaces do not meet in a single line");
    }
    if cost > MAX_MEAN_COST * length {
        return Err("no distinct edge between the inner and outer surfaces");
    }
    Ok((edges, inner))
}

fn connected(edges: &[[u32; 2]]) -> bool {
    let mut at: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        for v in e {
            at.entry(*v).or_default().push(i);
        }
    }
    let mut seen = vec![false; edges.len()];
    seen[0] = true;
    let mut stack = vec![0];
    while let Some(i) = stack.pop() {
        for &next in edges[i].iter().flat_map(|v| &at[v]) {
            if !std::mem::replace(&mut seen[next], true) {
                stack.push(next);
            }
        }
    }
    !seen.contains(&false)
}

/// What a triangle sees of the outside.
#[derive(Clone, Copy)]
struct View {
    /// Cosine-weighted share of the hemisphere above it that no other triangle blocks.
    share: f64,
    /// Sum of the free ray directions.
    direction: DVec3,
}

/// The view of every triangle.
fn views(mesh: &TriMesh, graph: &Graph) -> Vec<View> {
    // Cosine-weighted directions on a golden-angle spiral.
    let rays: Vec<DVec3> = (0..VIEW_RAYS)
        .map(|k| {
            let r2 = (k as f64 + 0.5) / VIEW_RAYS as f64;
            let (sin, cos) = (k as f64 * PI * (3.0 - 5.0_f64.sqrt())).sin_cos();
            DVec3::new(r2.sqrt() * cos, r2.sqrt() * sin, (1.0 - r2).sqrt())
        })
        .collect();
    let bvh = Bvh::build(mesh);
    let look = |i: usize| {
        let normal = mesh.triangle_cross(i).normalize();
        let [a, b, c] = mesh.triangle(i);
        let origin = (a + b + c) / 3.0 + normal * 1e-6;
        let (u, v) = normal.any_orthonormal_pair();
        let free: Vec<DVec3> = rays
            .iter()
            .map(|r| u * r.x + v * r.y + normal * r.z)
            .filter(|dir| bvh.raycast(mesh, origin, *dir).is_none())
            .collect();
        View {
            share: free.len() as f64 / VIEW_RAYS as f64,
            direction: free.iter().sum(),
        }
    };
    // A part that no sampled triangle reaches is on neither side.
    let unknown = View {
        share: (CAVITY_VIEW + OUTER_VIEW) / 2.0,
        direction: DVec3::ZERO,
    };
    let mut views = vec![unknown; graph.len()];
    let mut seen = vec![false; graph.len()];
    let step = graph.len().div_ceil(MAX_VIEWS).max(1);
    let mut queue: Vec<usize> = (0..graph.len()).step_by(step).collect();
    for &i in &queue {
        views[i] = look(i);
        seen[i] = true;
    }
    let mut next = 0;
    while next < queue.len() {
        let i = queue[next];
        next += 1;
        for link in graph.links[3 * i..3 * i + 3].iter().flatten() {
            let to = link.to as usize;
            if !std::mem::replace(&mut seen[to], true) {
                views[to] = views[i];
                queue.push(to);
            }
        }
    }
    views
}

/// The way from a triangle across one of its edges.
struct Link {
    to: u32,
    /// The same edge seen from the other triangle, as an index into `Graph::links`.
    back: usize,
    edge: [u32; 2],
    length: f64,
    /// Cost per mm of cutting here.
    cost: f64,
}

/// Triangles joined across shared edges; link `3·i + k` leaves triangle `i` over its edge `k`.
struct Graph {
    links: Vec<Option<Link>>,
}

impl Graph {
    fn build(mesh: &TriMesh) -> Self {
        let edge_of = |arc: usize| {
            let t = mesh.triangles[arc / 3];
            [t[arc % 3], t[(arc + 1) % 3]]
        };
        let mut arcs: HashMap<[u32; 2], Vec<usize>> = HashMap::new();
        for arc in 0..mesh.triangle_count() * 3 {
            let [a, b] = edge_of(arc);
            arcs.entry([a.min(b), a.max(b)]).or_default().push(arc);
        }
        let links = (0..mesh.triangle_count() * 3)
            .map(|arc| {
                let [a, b] = edge_of(arc);
                let &[first, second] = arcs[&[a.min(b), a.max(b)]].as_slice() else {
                    return None;
                };
                let back = if first == arc { second } else { first };
                let (here, there) = (arc / 3, back / 3);
                let normal = |i: usize| mesh.triangle_cross(i).normalize();
                let far = mesh.triangles[there][(back + 2) % 3];
                let from = mesh.positions[a as usize];
                let convex = (mesh.positions[far as usize] - from).dot(normal(here)) < 0.0;
                let fold = normal(here).angle_between(normal(there)).to_degrees();
                let sharp = if convex {
                    ((fold - SMOOTH_FOLD_DEG) / (SHARP_FOLD_DEG - SMOOTH_FOLD_DEG)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                Some(Link {
                    to: there as u32,
                    back,
                    edge: [a, b],
                    length: from.distance(mesh.positions[b as usize]),
                    cost: 1.0 - (1.0 - SHARP_COST) * sharp,
                })
            })
            .collect();
        Self { links }
    }

    fn len(&self) -> usize {
        self.links.len() / 3
    }

    /// The connected part with the largest area among the triangles that `belongs` accepts.
    fn largest_part(
        &self,
        belongs: impl Fn(usize) -> bool,
        area: impl Fn(usize) -> f64,
    ) -> Vec<bool> {
        let mut seen = vec![false; self.len()];
        let mut best = (0.0, Vec::new());
        for start in 0..self.len() {
            if seen[start] || !belongs(start) {
                continue;
            }
            seen[start] = true;
            let (mut part, mut size, mut next) = (vec![start], 0.0, 0);
            while next < part.len() {
                let i = part[next];
                next += 1;
                size += area(i);
                for link in self.links[3 * i..3 * i + 3].iter().flatten() {
                    let to = link.to as usize;
                    if !seen[to] && belongs(to) {
                        seen[to] = true;
                        part.push(to);
                    }
                }
            }
            if size > best.0 {
                best = (size, part);
            }
        }
        let mut inside = vec![false; self.len()];
        for i in best.1 {
            inside[i] = true;
        }
        inside
    }

    /// The triangles on the `source` side of the cheapest cut between `source` and `sink`
    /// (Dinic's maximum flow).
    fn source_side(&self, source: &[bool], sink: &[bool]) -> Vec<bool> {
        // Whole units of 0.1 µm at full cost, so that the flow is exact and ends.
        let mut capacity: Vec<u64> = self
            .links
            .iter()
            .map(|l| {
                l.as_ref()
                    .map_or(0, |l| (l.length * l.cost * 1e4).ceil() as u64)
            })
            .collect();
        let head = |arc: usize| {
            self.links[arc]
                .as_ref()
                .map_or(usize::MAX, |l| l.to as usize)
        };
        loop {
            let mut level = vec![u32::MAX; self.len()];
            let mut queue: Vec<usize> = (0..self.len()).filter(|&i| source[i]).collect();
            for &i in &queue {
                level[i] = 0;
            }
            let (mut next, mut reached) = (0, false);
            while next < queue.len() {
                let i = queue[next];
                next += 1;
                for arc in 3 * i..3 * i + 3 {
                    if capacity[arc] > 0 && level[head(arc)] == u32::MAX {
                        level[head(arc)] = level[i] + 1;
                        reached |= sink[head(arc)];
                        queue.push(head(arc));
                    }
                }
            }
            if !reached {
                return level.into_iter().map(|l| l != u32::MAX).collect();
            }
            let mut tried = vec![0; self.len()];
            for start in (0..self.len()).filter(|&i| source[i]) {
                let mut path: Vec<usize> = Vec::new();
                loop {
                    let at = path.last().map_or(start, |&arc| head(arc));
                    if sink[at] {
                        let flow = path.iter().map(|&arc| capacity[arc]).min().unwrap_or(0);
                        for &arc in &path {
                            capacity[arc] -= flow;
                            if let Some(link) = &self.links[arc] {
                                capacity[link.back] += flow;
                            }
                        }
                        let full = path.iter().position(|&arc| capacity[arc] == 0);
                        path.truncate(full.unwrap_or(0));
                        continue;
                    }
                    let step = (3 * at + tried[at]..3 * at + 3)
                        .find(|&arc| capacity[arc] > 0 && level[head(arc)] == level[at] + 1);
                    if let Some(arc) = step {
                        tried[at] = arc % 3;
                        path.push(arc);
                    } else {
                        // A dead end: go back and take the next way.
                        let Some(arc) = path.pop() else { break };
                        tried[arc / 3] = arc % 3 + 1;
                    }
                }
            }
        }
    }
}

/// A closed synthetic crown for the tests of this module and of `compare`.
#[cfg(test)]
pub(crate) mod fixture {
    use super::*;

    const SEGMENTS: usize = 48;
    const DOME_ROWS: usize = 12;
    const WALL_ROWS: usize = 16;
    /// Height of the cut.
    pub const RIM_Z: f64 = -4.0;

    /// An elliptic dome on a 4 mm wall, leaning along x, 0.8 mm thick. Over the last millimetre
    /// the wall tapers to a flat ledge of width `ledge` that joins the outer and inner surfaces.
    /// Outer vertices come first; row 0 is the pole.
    pub fn closed_shell(ledge: f64) -> TriMesh {
        let rows = DOME_ROWS + WALL_ROWS;
        let mut sheets = [Vec::new(), Vec::new()];
        for row in 0..=rows {
            let polar = (row.min(DOME_ROWS) as f64 / DOME_ROWS as f64) * PI / 2.0;
            let down = row.saturating_sub(DOME_ROWS) as f64 / WALL_ROWS as f64;
            let t = ((1.0 - down) * -RIM_Z).min(1.0);
            let thickness = ledge + (0.8 - ledge) * t * t * (3.0 - 2.0 * t);
            for segment in 0..SEGMENTS {
                let (sin, cos) = (segment as f64 / SEGMENTS as f64 * 2.0 * PI).sin_cos();
                let unit = DVec3::new(polar.sin() * cos, polar.sin() * sin, polar.cos());
                // Exactly horizontal along the wall, so that the ledge is flat.
                let up = if row < DOME_ROWS { unit.z } else { 0.0 };
                let normal = DVec3::new(unit.x / 5.0, unit.y / 4.0, up / 3.0).normalize();
                let outer = DVec3::new(unit.x * 5.0, unit.y * 4.0, up * 3.0 + down * RIM_Z);
                for (sheet, depth) in sheets.iter_mut().zip([0.0, thickness]) {
                    let p = outer - normal * depth;
                    sheet.push(p + DVec3::X * 0.2 * p.z);
                }
            }
        }
        let [mut positions, inner] = sheets;
        let offset = positions.len();
        positions.extend(inner);
        let mut triangles = Vec::new();
        let mut quad = |a: usize, b: usize, c: usize, d: usize| {
            triangles.push([a, b, c].map(|v| v as u32));
            triangles.push([a, c, d].map(|v| v as u32));
        };
        for s in 0..SEGMENTS {
            let next = (s + 1) % SEGMENTS;
            for row in 0..rows {
                let (top, low) = (row * SEGMENTS, (row + 1) * SEGMENTS);
                quad(top + s, low + s, low + next, top + next);
                let (top, low) = (top + offset, low + offset);
                quad(top + s, top + next, low + next, low + s);
            }
            let rim = rows * SEGMENTS;
            quad(rim + s, rim + offset + s, rim + offset + next, rim + next);
        }
        let mut mesh = TriMesh::new(positions, triangles);
        mesh.weld(1e-6);
        mesh.remove_degenerate_triangles(1e-12);
        mesh
    }

    /// The inner and outer vertex of `closed_shell` at one place of the axial wall, 2.5 mm above
    /// the rim.
    pub fn axial_wall_pair() -> (usize, usize) {
        let mesh = closed_shell(0.08);
        let nearest = |p: DVec3| {
            (0..mesh.vertex_count())
                .min_by(|&i, &j| {
                    let d = |k: usize| mesh.positions[k].distance_squared(p);
                    d(i).total_cmp(&d(j))
                })
                .unwrap()
        };
        let lean = 0.2 * -1.5;
        (
            nearest(DVec3::new(lean, 3.2, -1.5)),
            nearest(DVec3::new(lean, 4.0, -1.5)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{RIM_Z, closed_shell};
    use super::*;

    fn assert_on_rim(mesh: &TriMesh) {
        let line = margin_line(mesh).unwrap();
        assert!(line.points.len() >= 40, "{} points", line.points.len());
        for p in &line.points {
            assert!((p.z - RIM_Z).abs() < 1e-9, "margin point at {p}");
        }
    }

    #[test]
    fn closed_crown_margin_runs_along_the_rim() {
        assert_on_rim(&closed_shell(0.08));
    }

    #[test]
    fn a_pinhole_is_not_the_margin() {
        let mut mesh = closed_shell(0.08);
        let top = (0..mesh.triangle_count())
            .max_by(|&i, &j| mesh.triangle(i)[0].z.total_cmp(&mesh.triangle(j)[0].z))
            .unwrap();
        mesh.triangles.remove(top);
        assert!(!mesh.is_closed());
        assert_on_rim(&mesh);
    }

    #[test]
    fn a_second_opening_is_refused() {
        // A tube: the cavity opens at both ends, so its edge is two separate lines.
        let mut mesh = closed_shell(0.08);
        let bottom = mesh.clone();
        mesh.triangles
            .retain(|t| t.iter().all(|&v| bottom.positions[v as usize].z < 0.1));
        let n = mesh.vertex_count() as u32;
        let mirror = |p: &DVec3| DVec3::new(p.x, p.y, -p.z);
        mesh.positions.extend(bottom.positions.iter().map(mirror));
        for i in 0..mesh.triangles.len() {
            let [a, b, c] = mesh.triangles[i];
            mesh.triangles.push([a + n, c + n, b + n]);
        }
        mesh.weld(1e-6);
        assert!(margin_line(&mesh).is_err());
    }

    #[test]
    fn meshes_without_a_cavity_have_no_margin() {
        assert!(margin_line(&TriMesh::uv_sphere(4.0, 24, 16)).is_err());
        assert!(margin_line(&TriMesh::default()).is_err());
    }
}
