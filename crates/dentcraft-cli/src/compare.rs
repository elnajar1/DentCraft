//! `dentcraft-cli compare`: an accuracy benchmark between a crown and a reference crown.
//!
//! The crown is aligned to the reference with point-to-plane ICP on its inner surface and
//! margin region, then deviations are measured in true 3D distance (vertices and triangle
//! centroids). Z is the occlusal axis; units are millimetres.

use std::fmt::Write as _;
use std::path::Path;

use dentcraft_io::load_mesh;
use dentcraft_mesh::{Bvh, TriMesh};
use glam::{DMat3, DQuat, DVec3};
use serde::Serialize;

use crate::crown_margin::{MarginLine, margin_line};

/// Share of the crown height (from the top) that counts as the occlusal region.
const OCCLUSAL_FRACTION: f64 = 0.3;
/// Share of the crown height (from the bottom) that counts as the margin region for ICP.
const MARGIN_FRACTION: f64 = 0.15;
/// Walls are measured from this distance (mm) to the margin line on: closer to it, a closed crown
/// tapers to its cervical ledge (DentCraft reaches full thickness 1 mm from the margin).
const MARGIN_BAND_MM: f64 = 1.0;
/// Deviation (mm) that maps to full red in the coloured PLY.
const COLOUR_SCALE_MM: f64 = 0.5;
const MAX_ICP_POINTS: usize = 5000;
const ICP_ITERATIONS: usize = 100;
/// Corners closer than this (mm) are one vertex. STL is welded on load, PLY and OBJ are not.
const WELD_TOLERANCE_MM: f64 = 1e-6;
/// Triangles with less area (mm²) are dropped: their normal is rounding noise.
const MIN_TRIANGLE_AREA_MM2: f64 = 1e-12;

/// A rigid transform `p -> rotation * p + translation`.
#[derive(Clone, Copy, Debug)]
pub struct Rigid {
    pub rotation: DMat3,
    pub translation: DVec3,
}

impl Rigid {
    pub fn apply(&self, p: DVec3) -> DVec3 {
        self.rotation * p + self.translation
    }

    /// Rotation angle in degrees.
    pub fn angle_degrees(&self) -> f64 {
        let m = self.rotation;
        let trace = m.x_axis.x + m.y_axis.y + m.z_axis.z;
        ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees()
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Stat {
    pub mean_mm: f64,
    pub max_mm: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct CompareReport {
    /// Rotation (degrees) and translation (mm) that were applied to move ours onto the reference.
    pub alignment_rotation_deg: f64,
    pub alignment_translation_mm: [f64; 3],
    /// Mean is ours to reference; max is the larger of both directions (Hausdorff).
    pub surface: Stat,
    pub margin: Option<Stat>,
    /// Why `margin` is missing.
    pub margin_note: Option<String>,
    pub inner: Option<Stat>,
    pub occlusal: Option<Stat>,
    /// Thinnest wall outside the margin band (`MARGIN_BAND_MM`).
    pub min_wall_thickness_ours_mm: Option<f64>,
    pub min_wall_thickness_reference_mm: Option<f64>,
    /// Why the thickness is missing.
    pub min_wall_thickness_ours_note: Option<String>,
    pub min_wall_thickness_reference_note: Option<String>,
}

/// Per triangle: whether its normal points toward the inner origin (the cement-gap side).
fn inner_triangles(mesh: &TriMesh) -> Vec<bool> {
    let origin = inner_origin(mesh);
    (0..mesh.triangle_count())
        .map(|i| mesh.triangle_cross(i).dot(centroid(mesh, i) - origin) < 0.0)
        .collect()
}

/// The inner triangles of `mesh` (`inner`) or the rest.
fn submesh(mesh: &TriMesh, inner: bool) -> TriMesh {
    let mut out = TriMesh::new(mesh.positions.clone(), Vec::new());
    for (t, facing) in mesh.triangles.iter().zip(inner_triangles(mesh)) {
        if facing == inner {
            out.triangles.push(*t);
        }
    }
    out
}

fn centroid(mesh: &TriMesh, triangle: usize) -> DVec3 {
    let [a, b, c] = mesh.triangle(triangle);
    (a + b + c) / 3.0
}

fn centre_of(mesh: &TriMesh) -> DVec3 {
    mesh.bounds().map(|b| b.center()).unwrap_or_default()
}

/// Reference point for telling inner from outer faces: on the crown axis, at the margin plane.
/// Outer faces point away from it, inner (cement gap) faces toward it.
fn inner_origin(mesh: &TriMesh) -> DVec3 {
    mesh.bounds()
        .map(|b| DVec3::new(b.center().x, b.center().y, b.min.z))
        .unwrap_or_default()
}

/// Vertex indices (ascending) on the inner surface.
fn inner_vertices(mesh: &TriMesh) -> Vec<usize> {
    let centre = inner_origin(mesh);
    let normals = mesh.vertex_normals();
    (0..mesh.vertex_count())
        .filter(|&i| normals[i].dot(mesh.positions[i] - centre) < 0.0)
        .collect()
}

/// Sample points for measuring: vertices, then triangle centroids in triangle order.
fn sample_points(mesh: &TriMesh) -> Vec<DVec3> {
    let mut points = mesh.positions.clone();
    points.extend((0..mesh.triangle_count()).map(|i| centroid(mesh, i)));
    points
}

fn distance_to(bvh: &Bvh, mesh: &TriMesh, p: DVec3) -> f64 {
    bvh.closest_point(mesh, p).map_or(0.0, |c| c.distance)
}

fn stat(distances: impl Iterator<Item = f64>) -> Option<Stat> {
    let (mut sum, mut max, mut n) = (0.0, 0.0_f64, 0usize);
    for d in distances {
        sum += d;
        max = max.max(d);
        n += 1;
    }
    (n > 0).then_some(Stat {
        mean_mm: sum / n as f64,
        max_mm: max,
    })
}

fn solve6(mut a: [[f64; 7]; 6]) -> Option<[f64; 6]> {
    for col in 0..6 {
        let pivot = (col..6).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1e-14 {
            return None;
        }
        a.swap(col, pivot);
        for row in 0..6 {
            if row != col {
                let f = a[row][col] / a[col][col];
                let pivot_row = a[col];
                for (k, v) in a[row].iter_mut().enumerate().skip(col) {
                    *v -= f * pivot_row[k];
                }
            }
        }
    }
    let mut x = [0.0; 6];
    for i in 0..6 {
        x[i] = a[i][6] / a[i][i];
    }
    Some(x)
}

/// Point-to-plane ICP: the rigid transform that moves `ours` onto `reference`, fitted on the
/// inner surface and the margin region of `ours`.
pub fn align(ours: &TriMesh, reference: &TriMesh) -> Rigid {
    let ours_centre = centre_of(ours);
    let mut transform = Rigid {
        rotation: DMat3::IDENTITY,
        translation: centre_of(reference) - ours_centre,
    };
    let mut points: Vec<DVec3> = {
        let inner = inner_vertices(ours);
        let bounds = ours.bounds().unwrap_or(dentcraft_mesh::Aabb {
            min: DVec3::ZERO,
            max: DVec3::ZERO,
        });
        let margin_z = bounds.min.z + MARGIN_FRACTION * bounds.size().z;
        let mut idx: Vec<usize> = (0..ours.vertex_count())
            .filter(|i| ours.positions[*i].z <= margin_z || inner.binary_search(i).is_ok())
            .collect();
        if idx.len() < 30 {
            idx = (0..ours.vertex_count()).collect();
        }
        idx.into_iter().map(|i| ours.positions[i]).collect()
    };
    let stride = points.len().div_ceil(MAX_ICP_POINTS).max(1);
    points = points.into_iter().step_by(stride).collect();
    let bvh = Bvh::build(reference);
    for _ in 0..ICP_ITERATIONS {
        let mut pairs: Vec<(DVec3, DVec3, DVec3, f64)> = Vec::with_capacity(points.len());
        for p in &points {
            let moved = transform.apply(*p);
            let Some(hit) = bvh.closest_point(reference, moved) else {
                return transform;
            };
            let Some(n) = reference
                .triangle_cross(hit.triangle as usize)
                .try_normalize()
            else {
                continue;
            };
            pairs.push((moved, hit.point, n, hit.distance));
        }
        let mut dists: Vec<f64> = pairs.iter().map(|p| p.3).collect();
        dists.sort_by(f64::total_cmp);
        let cut = dists.get(dists.len() / 2).map_or(0.0, |m| 2.5 * m) + 1e-9;
        let mut a = [[0.0; 7]; 6];
        for (p, q, n, d) in &pairs {
            if *d > cut {
                continue;
            }
            let c = p.cross(*n);
            let row = [c.x, c.y, c.z, n.x, n.y, n.z];
            let r = (*p - *q).dot(*n);
            for i in 0..6 {
                for j in 0..6 {
                    a[i][j] += row[i] * row[j];
                }
                a[i][6] -= row[i] * r;
            }
        }
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += 1e-12;
        }
        let Some(x) = solve6(a) else { break };
        let omega = DVec3::new(x[0], x[1], x[2]);
        let dt = DVec3::new(x[3], x[4], x[5]);
        let dr = DMat3::from_quat(DQuat::from_scaled_axis(omega));
        transform = Rigid {
            rotation: dr * transform.rotation,
            translation: dr * transform.translation + dt,
        };
        if omega.length() < 1e-11 && dt.length() < 1e-11 {
            break;
        }
    }
    transform
}

/// Thinnest wall: from each inner-surface vertex (along its normal) and inner triangle centroid
/// (along the face normal), the distance to the outer surface. Only the outer surface stops a
/// ray: real inner surfaces have folds a few micrometres deep that are not walls. The band along
/// `margin` is left out: there the rays would measure the cervical ledge.
fn min_wall_thickness(mesh: &TriMesh, margin: &MarginLine) -> Option<f64> {
    let inner = match &margin.inner {
        Some(inner) => inner.clone(),
        None => inner_triangles(mesh),
    };
    let normals = mesh.vertex_normals();
    let mut on_inner = vec![false; mesh.vertex_count()];
    let mut starts: Vec<(DVec3, DVec3)> = Vec::new();
    let mut outer = TriMesh::new(mesh.positions.clone(), Vec::new());
    for (i, t) in mesh.triangles.iter().enumerate() {
        if !inner[i] {
            outer.triangles.push(*t);
            continue;
        }
        for v in t {
            on_inner[*v as usize] = true;
        }
        if let Some(n) = mesh.triangle_cross(i).try_normalize() {
            starts.push((centroid(mesh, i), -n));
        }
    }
    let vertices = (0..mesh.vertex_count()).filter(|&i| on_inner[i]);
    starts.extend(vertices.map(|i| (mesh.positions[i], -normals[i])));
    starts.retain(|(start, _)| margin.distance(*start) >= MARGIN_BAND_MM);
    let bvh = Bvh::build(&outer);
    let mut best: Option<f64> = None;
    for (start, dir) in starts {
        let origin = start + dir * 1e-6;
        if let Some(hit) = bvh.raycast(&outer, origin, dir) {
            let t = hit.t * dir.length() + 1e-6;
            best = Some(best.map_or(t, |b: f64| b.min(t)));
        }
    }
    best
}

/// `min_wall_thickness` of `mesh`, or why it cannot be measured.
fn wall_or_note(
    mesh: &TriMesh,
    margin: &Result<MarginLine, &'static str>,
) -> (Option<f64>, Option<String>) {
    match margin {
        Ok(line) => match min_wall_thickness(mesh, line) {
            Some(t) => (Some(t), None),
            None => (None, Some("no inner surface beyond the margin".into())),
        },
        Err(reason) => (None, Some(format!("margin not found: {reason}"))),
    }
}

/// Parses "x y z" lines (spaces, commas or semicolons; `#` starts a comment).
pub fn parse_margin(text: &str) -> Result<Vec<DVec3>, String> {
    let mut points = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let nums: Result<Vec<f64>, _> = line
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .map(str::parse::<f64>)
            .collect();
        match nums.as_deref() {
            Ok([x, y, z]) => points.push(DVec3::new(*x, *y, *z)),
            _ => return Err(format!("margin line {}: expected \"x y z\"", n + 1)),
        }
    }
    Ok(points)
}

/// Copy of `mesh` without vertices that no triangle uses (they would count as stray points).
fn compacted(mesh: &TriMesh) -> TriMesh {
    let mut map = vec![u32::MAX; mesh.vertex_count()];
    let mut out = TriMesh::default();
    for t in &mesh.triangles {
        let mut tri = [0u32; 3];
        for (k, v) in t.iter().enumerate() {
            let slot = &mut map[*v as usize];
            if *slot == u32::MAX {
                *slot = out.positions.len() as u32;
                out.positions.push(mesh.positions[*v as usize]);
            }
            tri[k] = *slot;
        }
        out.triangles.push(tri);
    }
    out
}

/// `mesh` welded, without collapsed or zero-area triangles and without unused vertices.
fn prepared(mesh: &TriMesh) -> TriMesh {
    let mut mesh = mesh.clone();
    mesh.weld(WELD_TOLERANCE_MM);
    mesh.remove_degenerate_triangles(MIN_TRIANGLE_AREA_MM2);
    compacted(&mesh)
}

/// Measures `ours` against `reference`. Returns the report and `ours` moved onto the reference.
pub fn compare(
    ours: &TriMesh,
    reference: &TriMesh,
    margin: Option<&[DVec3]>,
) -> Result<(CompareReport, TriMesh), String> {
    let (ours, reference) = (&prepared(ours), &prepared(reference));
    if ours.is_empty() || reference.is_empty() {
        return Err("both meshes need at least one triangle".into());
    }
    let transform = align(ours, reference);
    let mut aligned = ours.clone();
    for p in &mut aligned.positions {
        *p = transform.apply(*p);
    }
    let ref_bvh = Bvh::build(reference);
    let our_bvh = Bvh::build(&aligned);

    let ours_samples = sample_points(&aligned);
    let to_ref: Vec<f64> = ours_samples
        .iter()
        .map(|p| distance_to(&ref_bvh, reference, *p))
        .collect();
    let to_ours_max = sample_points(reference)
        .iter()
        .map(|p| distance_to(&our_bvh, &aligned, *p))
        .fold(0.0, f64::max);
    let mut surface = stat(to_ref.iter().copied()).unwrap_or_default();
    surface.max_mm = surface.max_mm.max(to_ours_max);

    let ref_line = margin_line(reference);
    let (margin_points, margin_note) = match (margin, &ref_line) {
        (Some([]), _) => (&[][..], Some("the margin file has no points".to_owned())),
        (Some(points), _) => (points, None),
        (None, Ok(line)) => (line.points.as_slice(), None),
        (None, Err(reason)) => (&[][..], Some(format!("{reason}; pass --margin"))),
    };
    let margin_stat = stat(
        margin_points
            .iter()
            .map(|p| distance_to(&our_bvh, &aligned, *p)),
    );

    let our_inner = inner_vertices(&aligned);
    let our_inner_tris = inner_triangles(&aligned);
    let ref_inner = submesh(reference, true);
    let inner_stat = if ref_inner.is_empty() {
        None
    } else {
        let inner_bvh = Bvh::build(&ref_inner);
        let vertices = our_inner.iter().map(|&i| aligned.positions[i]);
        let centroids = (0..aligned.triangle_count())
            .filter(|&i| our_inner_tris[i])
            .map(|i| centroid(&aligned, i));
        stat(
            vertices
                .chain(centroids)
                .map(|p| distance_to(&inner_bvh, &ref_inner, p)),
        )
    };

    let bounds = aligned.bounds().ok_or("empty mesh")?;
    let occlusal_z = bounds.max.z - OCCLUSAL_FRACTION * bounds.size().z;
    let vertex_count = aligned.vertex_count();
    let occlusal_vertices = (0..vertex_count)
        .filter(|i| aligned.positions[*i].z >= occlusal_z && our_inner.binary_search(i).is_err());
    let occlusal_centroids = (0..aligned.triangle_count())
        .filter(|&i| centroid(&aligned, i).z >= occlusal_z && !our_inner_tris[i])
        .map(|i| vertex_count + i);
    let occlusal = stat(
        occlusal_vertices
            .chain(occlusal_centroids)
            .map(|i| to_ref[i]),
    );

    let (ours_wall, ours_note) = wall_or_note(ours, &margin_line(ours));
    let (reference_wall, reference_note) = wall_or_note(reference, &ref_line);
    let report = CompareReport {
        alignment_rotation_deg: transform.angle_degrees(),
        alignment_translation_mm: transform.translation.to_array(),
        surface,
        margin: margin_stat,
        margin_note,
        inner: inner_stat,
        occlusal,
        min_wall_thickness_ours_mm: ours_wall,
        min_wall_thickness_reference_mm: reference_wall,
        min_wall_thickness_ours_note: ours_note,
        min_wall_thickness_reference_note: reference_note,
    };
    Ok((report, aligned))
}

/// Colour ramp blue (0) - green - red (`COLOUR_SCALE_MM` and more).
fn ramp(d: f64) -> [u8; 3] {
    let t = (d / COLOUR_SCALE_MM).clamp(0.0, 1.0);
    let (r, g, b) = if t < 0.5 {
        (0.0, t * 2.0, 1.0 - t * 2.0)
    } else {
        ((t - 0.5) * 2.0, 1.0 - (t - 0.5) * 2.0, 0.0)
    };
    [r, g, b].map(|c| (c * 255.0).round() as u8)
}

/// ASCII PLY of `aligned` with a colour and a `deviation` (mm) per vertex.
pub fn deviation_ply(aligned: &TriMesh, reference: &TriMesh) -> String {
    let bvh = Bvh::build(reference);
    let mut out = format!(
        "ply\nformat ascii 1.0\ncomment DentCraft deviation map, blue 0 mm to red {COLOUR_SCALE_MM} mm\n\
         element vertex {}\nproperty float x\nproperty float y\nproperty float z\n\
         property uchar red\nproperty uchar green\nproperty uchar blue\nproperty float deviation\n\
         element face {}\nproperty list uchar int vertex_indices\nend_header\n",
        aligned.vertex_count(),
        aligned.triangle_count()
    );
    for p in &aligned.positions {
        let d = distance_to(&bvh, reference, *p);
        let [r, g, b] = ramp(d);
        let _ = writeln!(out, "{} {} {} {r} {g} {b} {d}", p.x, p.y, p.z);
    }
    for t in &aligned.triangles {
        let _ = writeln!(out, "3 {} {} {}", t[0], t[1], t[2]);
    }
    out
}

fn missing(note: &Option<String>) -> String {
    note.as_ref()
        .map_or("n/a".into(), |reason| format!("n/a ({reason})"))
}

fn fmt_stat(s: &Option<Stat>, note: &Option<String>) -> String {
    s.map_or_else(
        || missing(note),
        |s| format!("mean {:.3} mm, max {:.3} mm", s.mean_mm, s.max_mm),
    )
}

fn fmt_mm(v: Option<f64>, note: &Option<String>) -> String {
    v.map_or_else(|| missing(note), |v| format!("{v:.3} mm"))
}

pub fn report_text(r: &CompareReport) -> String {
    let t = r.alignment_translation_mm;
    format!(
        "alignment: rotated {:.3} deg, moved ({:.3}, {:.3}, {:.3}) mm\n\
         surface deviation:   mean {:.3} mm, max {:.3} mm\n\
         margin deviation:    {}\n\
         inner (cement gap):  {}\n\
         occlusal deviation:  {}\n\
         min wall thickness:  ours {}, reference {}\n",
        r.alignment_rotation_deg,
        t[0],
        t[1],
        t[2],
        r.surface.mean_mm,
        r.surface.max_mm,
        fmt_stat(&r.margin, &r.margin_note),
        fmt_stat(&r.inner, &None),
        fmt_stat(&r.occlusal, &None),
        fmt_mm(
            r.min_wall_thickness_ours_mm,
            &r.min_wall_thickness_ours_note
        ),
        fmt_mm(
            r.min_wall_thickness_reference_mm,
            &r.min_wall_thickness_reference_note
        ),
    )
}

pub fn run_compare(
    ours: &Path,
    reference: &Path,
    margin: Option<&Path>,
    out: &Path,
    json: bool,
) -> Result<String, String> {
    let ours_mesh = load_mesh(ours).map_err(|e| e.to_string())?;
    let ref_mesh = load_mesh(reference).map_err(|e| e.to_string())?;
    let margin_points = match margin {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            Some(parse_margin(&text)?)
        }
        None => None,
    };
    let (report, aligned) = compare(&ours_mesh, &ref_mesh, margin_points.as_deref())?;
    std::fs::write(out, deviation_ply(&aligned, &ref_mesh))
        .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    let mut text = if json {
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())? + "\n"
    } else {
        report_text(&report)
    };
    if !json {
        text.push_str(&format!("wrote {}\n", out.display()));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crown_margin::fixture::{axial_wall_pair, closed_shell};

    /// A hollow, asymmetric shell: outer ellipsoid, inner ellipsoid (80%) with flipped
    /// triangles, cut open at the bottom (the margin) by dropping triangles below `z0`.
    fn shell() -> TriMesh {
        shell_with((48, 32), (48, 32))
    }

    /// `shell` with the outer and inner surfaces at their own (segments, rings) resolution.
    fn shell_with(outer: (u32, u32), inner: (u32, u32)) -> TriMesh {
        let scale = |s: f64, flip: bool| {
            let (segments, rings) = if flip { inner } else { outer };
            let mut m = TriMesh::uv_sphere(1.0, segments, rings);
            for p in &mut m.positions {
                // Slightly skewed so the shape has no rotational symmetry.
                *p = DVec3::new(p.x * 5.0 * s + 0.4 * p.z, p.y * 4.0 * s, p.z * 3.0 * s);
            }
            if flip {
                for t in &mut m.triangles {
                    t.swap(1, 2);
                }
            }
            m
        };
        let (outer, inner) = (scale(1.0, false), scale(0.8, true));
        let offset = outer.vertex_count() as u32;
        let mut mesh = outer;
        mesh.positions.extend(inner.positions);
        mesh.triangles
            .extend(inner.triangles.iter().map(|t| t.map(|v| v + offset)));
        let z0 = -1.5;
        let keep: Vec<[u32; 3]> = mesh
            .triangles
            .iter()
            .filter(|t| t.iter().all(|v| mesh.positions[*v as usize].z > z0))
            .copied()
            .collect();
        mesh.triangles = keep;
        mesh
    }

    fn moved(mesh: &TriMesh, axis: DVec3, deg: f64, shift: DVec3) -> TriMesh {
        let r = DMat3::from_quat(DQuat::from_axis_angle(axis.normalize(), deg.to_radians()));
        let mut m = mesh.clone();
        let c = centre_of(mesh);
        for p in &mut m.positions {
            *p = r * (*p - c) + c + shift;
        }
        m
    }

    #[test]
    fn recovers_known_rotation_and_offset() {
        let reference = shell();
        let deg = 4.0;
        let shift = DVec3::new(0.8, -0.5, 0.3);
        let ours = moved(&reference, DVec3::new(0.3, 0.5, 1.0), deg, shift);
        let (report, aligned) = compare(&ours, &reference, None).unwrap();
        assert!(
            (report.alignment_rotation_deg - deg).abs() < 0.1,
            "rotation {}",
            report.alignment_rotation_deg
        );
        assert_eq!(aligned.triangle_count(), reference.triangle_count());
        assert!(report.surface.max_mm < 0.01, "{:?}", report.surface);
        assert!(report.margin.unwrap().max_mm < 0.01);
        assert!(report.inner.unwrap().max_mm < 0.01);
        assert!(report.occlusal.unwrap().max_mm < 0.01);
    }

    /// Upper half stretched by 10%: deviation grows toward the occlusal end.
    fn stretched(mesh: &TriMesh) -> TriMesh {
        let mut out = mesh.clone();
        for p in &mut out.positions {
            if p.z > 0.0 {
                p.z *= 1.1;
            }
        }
        out
    }

    fn thinnest_wall(mesh: &TriMesh) -> f64 {
        let mesh = prepared(mesh);
        min_wall_thickness(&mesh, &margin_line(&mesh).unwrap()).unwrap()
    }

    /// Every triangle with its own three corners, as an unwelded PLY or OBJ loads.
    fn unwelded(mesh: &TriMesh) -> TriMesh {
        let mut out = TriMesh::default();
        for i in 0..mesh.triangle_count() {
            let n = out.positions.len() as u32;
            out.positions.extend(mesh.triangle(i));
            out.triangles.push([n, n + 1, n + 2]);
        }
        out
    }

    /// `mesh` (a `shell`) plus a zero-area (collinear) triangle, a triangle that repeats a vertex
    /// and a zero-area sliver in the middle of the wall at the top. The sliver faces the inner
    /// side, so if it counted, the wall there would measure half its thickness.
    fn with_degenerates(mesh: &TriMesh) -> TriMesh {
        with_degenerates_at(mesh, 0, DVec3::new(0.4 * 2.7, 0.0, 2.7))
    }

    /// `mesh` plus a zero-area (collinear) triangle on an edge of triangle `on`, a triangle that
    /// repeats a vertex of it and a zero-area sliver around the point `wall`.
    fn with_degenerates_at(mesh: &TriMesh, on: usize, wall: DVec3) -> TriMesh {
        let mut out = mesh.clone();
        let [a, b, _] = out.triangles[on];
        let mid = out.positions.len() as u32;
        out.positions
            .push((out.positions[a as usize] + out.positions[b as usize]) / 2.0);
        out.triangles.push([a, b, mid]);
        out.triangles.push([a, a, b]);
        let n = out.positions.len() as u32;
        out.positions.extend([
            wall - DVec3::X * 0.05,
            wall + DVec3::X * 0.05,
            wall - DVec3::Y * 1e-12,
        ]);
        out.triangles.push([n, n + 1, n + 2]);
        out
    }

    fn stats(r: &CompareReport) -> Vec<f64> {
        let mut v = vec![r.alignment_rotation_deg];
        v.extend(r.alignment_translation_mm);
        for s in [Some(r.surface), r.margin, r.inner, r.occlusal] {
            let s = s.expect("every region measured");
            v.extend([s.mean_mm, s.max_mm]);
        }
        v.extend([
            r.min_wall_thickness_ours_mm.unwrap(),
            r.min_wall_thickness_reference_mm.unwrap(),
        ]);
        v
    }

    #[test]
    fn unwelded_input_gives_the_welded_report() {
        let reference = shell();
        let ours = stretched(&reference);
        let (welded, _) = compare(&ours, &reference, None).unwrap();
        let (loose, _) = compare(&unwelded(&ours), &unwelded(&reference), None).unwrap();
        assert_eq!(stats(&loose), stats(&welded));
    }

    #[test]
    fn degenerate_triangles_change_nothing() {
        let reference = shell();
        // Alignment still converges on the known rotation.
        let ours = moved(
            &reference,
            DVec3::new(0.3, 0.5, 1.0),
            4.0,
            DVec3::new(0.8, -0.5, 0.3),
        );
        let (report, _) = compare(&with_degenerates(&ours), &reference, None).unwrap();
        assert!(
            (report.alignment_rotation_deg - 4.0).abs() < 0.1,
            "rotation {}",
            report.alignment_rotation_deg
        );
        assert!(report.surface.max_mm < 0.01, "{:?}", report.surface);
        // The measures stay finite and as without the degenerate triangles.
        let ours = stretched(&reference);
        let (clean, _) = compare(&ours, &reference, None).unwrap();
        let (dirty, _) = compare(&with_degenerates(&ours), &reference, None).unwrap();
        for (k, (d, c)) in stats(&dirty).into_iter().zip(stats(&clean)).enumerate() {
            assert!(
                d.is_finite() && (d - c).abs() < 1e-3,
                "stat {k}: {d} vs {c}"
            );
        }
        assert_eq!(
            thinnest_wall(&with_degenerates(&reference)),
            thinnest_wall(&reference)
        );
    }

    /// Small deterministic jitter (up to `amount` mm per axis) on every vertex.
    fn jitter(mesh: &mut TriMesh, amount: f64) {
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((state >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
        };
        for p in &mut mesh.positions {
            *p += DVec3::new(next(), next(), next()) * amount;
        }
    }

    #[test]
    fn wall_thickness_finds_a_thin_spot_between_inner_vertices() {
        // Noisy shell with a fine outer and a coarse inner surface. One outer vertex is pulled
        // in to 0.3 mm above the middle of an inner triangle, far from its corners.
        let mut mesh = shell_with((48, 32), (12, 8));
        jitter(&mut mesh, 0.01);
        let inner = inner_triangles(&mesh);
        let top = (0..mesh.triangle_count())
            .filter(|&i| inner[i])
            .max_by(|&i, &j| centroid(&mesh, i).z.total_cmp(&centroid(&mesh, j).z))
            .unwrap();
        let (c, n) = (centroid(&mesh, top), mesh.triangle_cross(top).normalize());
        let hit = Bvh::build(&mesh).raycast(&mesh, c - n * 1e-6, -n).unwrap();
        let outer = (0..mesh.vertex_count())
            .min_by(|&i, &j| {
                let d = |k: usize| mesh.positions[k].distance_squared(hit.point);
                d(i).total_cmp(&d(j))
            })
            .unwrap();
        mesh.positions[outer] = c - n * 0.3;
        let thin = thinnest_wall(&mesh);
        assert!((thin - 0.3).abs() < 0.02, "thickness {thin}");
    }

    #[test]
    fn closed_crown_reports_the_thin_wall_and_not_the_ledge() {
        let reference = closed_shell(0.08);
        assert!(reference.is_closed() && reference.signed_volume() > 0.0);
        let mut ours = reference.clone();
        let (inner, outer) = axial_wall_pair();
        let out = (ours.positions[outer] - ours.positions[inner]).normalize();
        ours.positions[outer] = ours.positions[inner] + out * 0.3;
        let (report, _) = compare(&ours, &reference, None).unwrap();
        let (thin, full) = (
            report.min_wall_thickness_ours_mm.unwrap(),
            report.min_wall_thickness_reference_mm.unwrap(),
        );
        assert!((thin - 0.3).abs() < 0.02, "thickness {thin}");
        assert!((0.7..0.82).contains(&full), "thickness {full}");
    }

    /// The margin line `compare` finds on `mesh`, as sorted points, after checking that it came
    /// from the closed-crown search (`closed_seam`), which alone marks the inner triangles.
    fn closed_margin_points(mesh: &TriMesh) -> Vec<[f64; 3]> {
        let line = margin_line(&prepared(mesh)).unwrap();
        assert!(line.inner.is_some(), "the margin came from an open rim");
        let mut points: Vec<[f64; 3]> = line.points.iter().map(|p| p.to_array()).collect();
        points.sort_by(|p, q| p.partial_cmp(q).unwrap());
        points
    }

    #[test]
    fn closed_crown_unwelded_input_gives_the_welded_report() {
        let reference = closed_shell(0.08);
        assert!(reference.is_closed());
        let ours = stretched(&reference);
        let (welded, _) = compare(&ours, &reference, None).unwrap();
        let (loose, _) = compare(&unwelded(&ours), &unwelded(&reference), None).unwrap();
        assert_eq!(stats(&loose), stats(&welded));
        for mesh in [&ours, &reference] {
            assert_eq!(
                closed_margin_points(&unwelded(mesh)),
                closed_margin_points(mesh)
            );
        }
    }

    #[test]
    fn closed_crown_zero_area_triangles_in_the_wall_change_nothing() {
        let reference = closed_shell(0.08);
        // Degenerate triangles on and in the axial wall, 2.5 mm above the rim.
        let (inner, outer) = axial_wall_pair();
        let wall = (reference.positions[inner] + reference.positions[outer]) / 2.0;
        let on = (0..reference.triangle_count())
            .find(|&i| reference.triangles[i].contains(&(inner as u32)))
            .unwrap();
        let dirty = |mesh: &TriMesh| unwelded(&with_degenerates_at(mesh, on, wall));
        let ours = stretched(&reference);
        let (clean, _) = compare(&ours, &reference, None).unwrap();
        let (loose, _) = compare(&dirty(&ours), &dirty(&reference), None).unwrap();
        assert_eq!(stats(&loose), stats(&clean));
        for mesh in [&ours, &reference] {
            assert_eq!(
                closed_margin_points(&dirty(mesh)),
                closed_margin_points(mesh)
            );
        }
    }

    #[test]
    fn a_fold_in_the_inner_surface_is_not_a_thin_wall() {
        // One inner vertex slid past its neighbour, 2 micrometres off the surface.
        let mut mesh = closed_shell(0.08);
        let (inner, outer) = axial_wall_pair();
        let into_cavity = (mesh.positions[inner] - mesh.positions[outer]).normalize();
        mesh.positions[inner] += into_cavity * 0.002 + DVec3::new(0.2, 0.0, 1.0) * 0.3;
        let thin = thinnest_wall(&mesh);
        assert!((0.7..0.82).contains(&thin), "thickness {thin}");
    }

    #[test]
    fn closed_crown_has_a_margin_line_without_a_margin_file() {
        let reference = closed_shell(0.08);
        let ours = moved(&reference, DVec3::ONE, 3.0, DVec3::new(0.3, -0.4, 0.0));
        let (report, _) = compare(&ours, &reference, None).unwrap();
        assert!(report.margin.unwrap().max_mm < 0.01, "{report:?}");
        assert!(!report_text(&report).contains("n/a"), "{report:?}");
    }

    #[test]
    fn a_solid_without_a_margin_prints_the_reason() {
        let solid = TriMesh::uv_sphere(4.0, 24, 16);
        let (report, _) = compare(&solid, &solid, None).unwrap();
        assert!(report.margin.is_none() && report.min_wall_thickness_ours_mm.is_none());
        let text = report_text(&report);
        assert!(
            text.contains("n/a (no inner surface found; pass --margin)"),
            "{text}"
        );
        // A margin file replaces the search for the line.
        let (report, _) = compare(&solid, &solid, Some(&[DVec3::X * 4.0])).unwrap();
        assert!(report.margin.unwrap().max_mm < 1e-9);
    }

    #[test]
    fn coarse_facets_count_in_cement_gap_and_occlusal() {
        // Every vertex of the coarse crown lies on the reference surfaces; only the middles of
        // its flat facets deviate (the chord sag), on the inside and the outside.
        let reference = shell();
        let ours = shell_with((12, 8), (12, 8));
        let (report, _) = compare(&ours, &reference, None).unwrap();
        let (inner, occlusal) = (report.inner.unwrap(), report.occlusal.unwrap());
        assert!(inner.max_mm > 0.05, "{inner:?}");
        assert!(occlusal.max_mm > 0.05, "{occlusal:?}");
    }

    #[test]
    fn measures_a_known_deviation_and_thickness() {
        let reference = shell();
        let ours = stretched(&reference);
        let (report, _) = compare(&ours, &reference, None).unwrap();
        assert!(report.surface.max_mm > 0.2, "{:?}", report.surface);
        assert!(report.occlusal.unwrap().max_mm > 0.1);
        let thin_ref = report.min_wall_thickness_reference_mm.unwrap();
        // Walls are 20% of the semi-axes: thinnest at the 3 mm pole, 0.6 mm.
        assert!((0.55..0.8).contains(&thin_ref), "thickness {thin_ref}");
        assert!(report.min_wall_thickness_ours_mm.unwrap() >= thin_ref - 0.01);
    }

    #[test]
    fn rejects_empty_meshes() {
        assert!(compare(&TriMesh::default(), &shell(), None).is_err());
        assert!(compare(&shell(), &TriMesh::default(), None).is_err());
    }

    #[test]
    fn margin_points_parse_and_report_errors() {
        let pts = parse_margin("# margin\n1 2 3\n4,5,6 # trailing\n\n").unwrap();
        assert_eq!(
            pts,
            vec![DVec3::new(1.0, 2.0, 3.0), DVec3::new(4.0, 5.0, 6.0)]
        );
        assert!(parse_margin("1 2").unwrap_err().contains("line 1"));
    }

    #[test]
    fn deviation_ply_has_a_colour_per_vertex() {
        let reference = shell();
        let ply = deviation_ply(&reference, &reference);
        assert!(ply.starts_with("ply\nformat ascii 1.0"));
        let verts = reference.vertex_count();
        assert_eq!(
            ply.lines().count(),
            ply.lines().position(|l| l == "end_header").unwrap()
                + 1
                + verts
                + reference.triangle_count()
        );
        // Zero deviation is pure blue.
        assert!(ply.contains(" 0 0 255 0\n"));
    }

    #[test]
    fn writes_ply_and_reports_through_run_compare() {
        let dir = std::env::temp_dir().join(format!("dentcraft-compare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, out) = (dir.join("a.stl"), dir.join("b.stl"), dir.join("dev.ply"));
        let reference = shell();
        dentcraft_io::save_mesh(&b, &reference).unwrap();
        dentcraft_io::save_mesh(&a, &moved(&reference, DVec3::Z, 3.0, DVec3::X)).unwrap();
        let text = run_compare(&a, &b, None, &out, false).unwrap();
        assert!(text.contains("surface deviation"), "{text}");
        assert!(
            std::fs::read_to_string(&out)
                .unwrap()
                .contains("end_header")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
