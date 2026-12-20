//! Pure free-form sculpting brushes on triangle meshes, in millimetres (`f64`).
//!
//! Every brush takes a mesh, brush parameters, stroke samples and a [`SculptMask`]. Vertices
//! marked fixed in the mask (a crown's inner surface and margin band) never move, and vertices
//! in a painted protected region stay fixed while `mask.protect_selected` is `true`.

use std::collections::VecDeque;

use dentcraft_mesh::{TriMesh, VertexAdjacency};
use glam::DVec3;

use crate::{Crown, InnerSurface};

/// Default width (mm) of the cervical band above the margin polyline held fixed while sculpting.
pub const DEFAULT_MARGIN_BAND_MM: f64 = 0.5;

/// Sculpting brush operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BrushKind {
    /// Raise the surface along the local outward normal.
    #[default]
    Add,
    /// Lower the surface along the local inward normal (also reached by holding Shift with Add).
    Remove,
    /// Relax local surface roughness and curvature toward one-ring neighbours.
    Smooth,
    /// Pull vertices within the brush toward their local weighted average plane.
    Flatten,
    /// Drag a region of the surface smoothly along a 3D displacement vector.
    Grab,
    /// Carve a sharp, pinched groove (or developmental fissure) along the stroke.
    Crease,
}

impl BrushKind {
    pub const ALL: [Self; 6] = [
        Self::Add,
        Self::Remove,
        Self::Smooth,
        Self::Flatten,
        Self::Grab,
        Self::Crease,
    ];

    /// Effective brush when `shift` is held: Add and Remove invert each other.
    pub fn effective(self, shift: bool) -> Self {
        if !shift {
            return self;
        }
        match self {
            Self::Add => Self::Remove,
            Self::Remove => Self::Add,
            other => other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Add => "Add",
            Self::Remove => "Remove",
            Self::Smooth => "Smooth",
            Self::Flatten => "Flatten",
            Self::Grab => "Grab",
            Self::Crease => "Crease",
        }
    }
}

/// Radial weight profile from the brush centre (`t = 0`) to its outer edge (`t = 1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FalloffCurve {
    /// Cubic Hermite smoothstep: flat crest, zero slope at the edge.
    #[default]
    Smooth,
    /// Bell-shaped Gaussian profile clamped to zero at the brush edge.
    Gaussian,
    /// Linear cone from 1 at the centre to 0 at the edge.
    Linear,
    /// Quadratic pinch for crisp, narrow details.
    Sharp,
}

impl FalloffCurve {
    pub const ALL: [Self; 4] = [Self::Smooth, Self::Gaussian, Self::Linear, Self::Sharp];

    pub fn label(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth",
            Self::Gaussian => "Gaussian",
            Self::Linear => "Linear",
            Self::Sharp => "Sharp",
        }
    }

    /// Evaluates the weight in `[0, 1]` at normalised radius `t = distance / radius`.
    /// Returns `0.0` for `t >= 1.0` or non-finite inputs and `1.0` for `t <= 0.0`.
    pub fn evaluate(self, t: f64) -> f64 {
        if !t.is_finite() || t >= 1.0 {
            return 0.0;
        }
        if t <= 0.0 {
            return 1.0;
        }
        match self {
            Self::Smooth => 1.0 - t * t * (3.0 - 2.0 * t),
            Self::Gaussian => {
                let e1 = (-3.0_f64).exp();
                (((-3.0 * t * t).exp() - e1) / (1.0 - e1)).clamp(0.0, 1.0)
            }
            Self::Linear => 1.0 - t,
            Self::Sharp => (1.0 - t) * (1.0 - t),
        }
    }
}

/// Brush settings for a sculpting stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushParams {
    pub kind: BrushKind,
    /// Brush radius in millimetres (`> 0`).
    pub radius_mm: f64,
    /// Peak displacement in millimetres per stamp for Add/Remove/Crease, or blend factor in
    /// `[0, 1]` for Smooth/Flatten/Grab.
    pub strength: f64,
    pub falloff: FalloffCurve,
}

impl Default for BrushParams {
    fn default() -> Self {
        Self {
            kind: BrushKind::Add,
            radius_mm: 1.5,
            strength: 0.15,
            falloff: FalloffCurve::Smooth,
        }
    }
}

/// One sample along a sculpt stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeSample {
    /// Surface point under the brush, in millimetres.
    pub center: DVec3,
    /// Outward surface normal at `center` (optional: if zero, estimated from nearby vertices).
    pub normal: DVec3,
    /// 3D drag displacement in millimetres (used by [`BrushKind::Grab`]).
    pub delta: DVec3,
}

impl StrokeSample {
    /// A surface stamp at `center` with outward `normal`.
    pub fn at(center: DVec3, normal: DVec3) -> Self {
        Self {
            center,
            normal,
            delta: DVec3::ZERO,
        }
    }

    /// A grab sample starting at `center` with outward `normal` and 3D drag `delta`.
    pub fn grab(center: DVec3, normal: DVec3, delta: DVec3) -> Self {
        Self {
            center,
            normal,
            delta,
        }
    }
}

/// Per-vertex lock and protection mask for sculpting.
///
/// `fixed` vertices (the crown's inner surface and margin band) are always locked regardless of
/// `protect_selected`. `protected` vertices (user-painted regions) are locked whenever
/// `protect_selected` is `true`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SculptMask {
    /// Vertices that may never move (margin band and inner surface).
    pub fixed: Vec<bool>,
    /// User-painted protected vertices.
    pub protected: Vec<bool>,
    /// When `true` (the default), `protected` vertices are masked from brush deformation.
    pub protect_selected: bool,
}

impl SculptMask {
    /// An empty mask for a mesh with `vertex_count` vertices, with `protect_selected` on.
    pub fn new(vertex_count: usize) -> Self {
        Self {
            fixed: vec![false; vertex_count],
            protected: vec![false; vertex_count],
            protect_selected: true,
        }
    }

    /// Mask for a built crown: always locks its inner surface, margin vertices, cervical stitch
    /// ring and outer vertices within `margin_band_mm` of the margin polyline.
    pub fn for_crown(crown: &Crown, inner: Option<&InnerSurface>, margin_band_mm: f64) -> Self {
        let fixed = crown_fixed_mask(crown, inner, margin_band_mm);
        let n = fixed.len();
        Self {
            fixed,
            protected: vec![false; n],
            protect_selected: true,
        }
    }

    /// Whether `vertex` is locked by either `fixed` or an active `protected` mask.
    pub fn is_locked(&self, vertex: usize) -> bool {
        self.fixed.get(vertex).copied().unwrap_or(false)
            || (self.protect_selected && self.protected.get(vertex).copied().unwrap_or(false))
    }

    /// Paints (`erase == false`) or erases (`erase == true`) the protected mask on non-fixed
    /// vertices within `radius_mm` of `center`. Returns how many vertices changed state.
    pub fn paint(&mut self, mesh: &TriMesh, center: DVec3, radius_mm: f64, erase: bool) -> usize {
        if !center.is_finite() || !radius_mm.is_finite() || radius_mm <= 0.0 {
            return 0;
        }
        let n = mesh.positions.len();
        if self.protected.len() < n {
            self.protected.resize(n, false);
        }
        let r2 = radius_mm * radius_mm;
        let target = !erase;
        let mut changed = 0;
        for (v, &p) in mesh.positions.iter().enumerate() {
            if self.fixed.get(v).copied().unwrap_or(false) || !p.is_finite() {
                continue;
            }
            if p.distance_squared(center) <= r2 && self.protected[v] != target {
                self.protected[v] = target;
                changed += 1;
            }
        }
        changed
    }

    /// Clears the user-painted protected region (leaving `fixed` untouched).
    pub fn clear_protected(&mut self) {
        self.protected.fill(false);
    }

    /// Inverts the user-painted protected region on all non-fixed vertices.
    pub fn invert_protected(&mut self) {
        for (v, flag) in self.protected.iter_mut().enumerate() {
            if self.fixed.get(v).copied().unwrap_or(false) {
                *flag = false;
            } else {
                *flag = !*flag;
            }
        }
    }

    /// Number of non-fixed vertices currently marked protected.
    pub fn protected_count(&self) -> usize {
        self.protected
            .iter()
            .enumerate()
            .filter(|&(v, &p)| p && !self.fixed.get(v).copied().unwrap_or(false))
            .count()
    }
}

/// Summary of vertices displaced by a sculpt stroke.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SculptReport {
    pub moved_vertices: usize,
    pub max_displacement_mm: f64,
}

/// Computes the always-fixed vertex mask for `crown`:
/// - the entire inner (intaglio) surface,
/// - every margin vertex and cervical stitch-ring vertex,
/// - every vertex within `margin_band_mm` of the margin polyline.
pub fn crown_fixed_mask(
    crown: &Crown,
    inner: Option<&InnerSurface>,
    margin_band_mm: f64,
) -> Vec<bool> {
    let n = crown.mesh.positions.len();
    let mut fixed = vec![false; n];
    if n == 0 {
        return fixed;
    }

    // 1. Lock the margin vertices themselves.
    let mut is_margin = vec![false; n];
    let mut margin_points = Vec::with_capacity(crown.margin_vertices.len());
    let mut max_margin_idx = 0usize;
    for &v in &crown.margin_vertices {
        let idx = v as usize;
        if idx < n {
            fixed[idx] = true;
            is_margin[idx] = true;
            max_margin_idx = max_margin_idx.max(idx);
            let p = crown.mesh.positions[idx];
            if p.is_finite() {
                margin_points.push(p);
            }
        }
    }

    // 2. Lock the entire inner surface.
    let inner_locked_exact = inner.is_some_and(|s| {
        let count = s.mesh.positions.len();
        count > 0 && count <= n && crown.mesh.positions[..count] == s.mesh.positions
    });
    if let Some(inner) = inner.filter(|_| inner_locked_exact) {
        for slot in &mut fixed[..inner.mesh.positions.len()] {
            *slot = true;
        }
    } else if !margin_points.is_empty() {
        // Without an InnerSurface handle, split the closed crown across the margin loop.
        // `build_crown` always places inner vertices at `0..offset` and outer vertices at
        // `offset..`, so any non-margin component whose vertices sit below `max_margin_idx`
        // (or include vertex 0) is the inner surface.
        let adj = crown.mesh.vertex_adjacency();
        let mut visited = is_margin.clone();
        let mut queue = VecDeque::new();
        for start in 0..n {
            if visited[start] {
                continue;
            }
            let mut component = Vec::new();
            visited[start] = true;
            queue.push_back(start);
            while let Some(v) = queue.pop_front() {
                component.push(v);
                for &nb in adj.neighbors(v as u32) {
                    let u = nb as usize;
                    if u < n && !visited[u] {
                        visited[u] = true;
                        queue.push_back(u);
                    }
                }
            }
            if component.iter().any(|&v| v <= max_margin_idx) {
                for v in component {
                    fixed[v] = true;
                }
            }
        }
    }

    // 3. Lock every vertex sharing a triangle with a margin vertex (the cervical stitch ring).
    for tri in &crown.mesh.triangles {
        if tri
            .iter()
            .any(|&v| (v as usize) < n && is_margin[v as usize])
        {
            for &v in tri {
                let idx = v as usize;
                if idx < n {
                    fixed[idx] = true;
                }
            }
        }
    }

    // 4. Lock the margin band: any vertex within `margin_band_mm` of the margin polyline.
    if margin_band_mm.is_finite() && margin_band_mm > 0.0 && !margin_points.is_empty() {
        let lo = margin_points
            .iter()
            .copied()
            .fold(DVec3::INFINITY, DVec3::min)
            - DVec3::splat(margin_band_mm);
        let hi = margin_points
            .iter()
            .copied()
            .fold(DVec3::NEG_INFINITY, DVec3::max)
            + DVec3::splat(margin_band_mm);
        let band2 = margin_band_mm * margin_band_mm;
        for (v, &p) in crown.mesh.positions.iter().enumerate() {
            if fixed[v] || !p.is_finite() || p.cmplt(lo).any() || p.cmpgt(hi).any() {
                continue;
            }
            if polyline_distance_squared(p, &margin_points) <= band2 {
                fixed[v] = true;
            }
        }
    }

    fixed
}

fn polyline_distance_squared(p: DVec3, ring: &[DVec3]) -> f64 {
    if ring.len() == 1 {
        return p.distance_squared(ring[0]);
    }
    let mut best = f64::INFINITY;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        let edge = b - a;
        let len2 = edge.length_squared();
        let d2 = if len2 < 1e-24 {
            p.distance_squared(a)
        } else {
            let t = ((p - a).dot(edge) / len2).clamp(0.0, 1.0);
            p.distance_squared(a + edge * t)
        };
        best = best.min(d2);
    }
    best
}

/// Resamples a sequence of stroke samples so consecutive centres are at most `spacing_mm` apart,
/// keeping continuous drag strokes smooth even when the cursor moves quickly.
pub fn resample_stroke(samples: &[StrokeSample], spacing_mm: f64) -> Vec<StrokeSample> {
    if samples.is_empty() || !spacing_mm.is_finite() || spacing_mm <= 0.0 {
        return samples.to_vec();
    }
    let mut out = Vec::with_capacity(samples.len());
    out.push(samples[0]);
    for pair in samples.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if !a.center.is_finite() || !b.center.is_finite() {
            continue;
        }
        let dist = a.center.distance(b.center);
        let steps = (dist / spacing_mm).ceil().clamp(1.0, 256.0) as usize;
        for s in 1..=steps {
            let t = s as f64 / steps as f64;
            let center = a.center.lerp(b.center, t);
            let normal = a
                .normal
                .lerp(b.normal, t)
                .try_normalize()
                .unwrap_or(b.normal);
            let delta = b.delta / steps as f64;
            out.push(StrokeSample {
                center,
                normal,
                delta,
            });
        }
    }
    out
}

/// Applies a sculpt stroke to a copy of `mesh`, returning the sculpted mesh and report.
pub fn sculpted_mesh(
    mesh: &TriMesh,
    params: &BrushParams,
    samples: &[StrokeSample],
    mask: &SculptMask,
) -> (TriMesh, SculptReport) {
    let mut out = mesh.clone();
    let report = apply_stroke(&mut out, params, samples, mask);
    (out, report)
}

/// Applies a sculpt stroke in place to `mesh`.
pub fn apply_stroke(
    mesh: &mut TriMesh,
    params: &BrushParams,
    samples: &[StrokeSample],
    mask: &SculptMask,
) -> SculptReport {
    apply_stroke_with_adjacency(mesh, params, samples, mask, None)
}

/// Applies a sculpt stroke in place to `mesh`, optionally reusing a prebuilt [`VertexAdjacency`]
/// for [`BrushKind::Smooth`].
pub fn apply_stroke_with_adjacency(
    mesh: &mut TriMesh,
    params: &BrushParams,
    samples: &[StrokeSample],
    mask: &SculptMask,
    adjacency: Option<&VertexAdjacency>,
) -> SculptReport {
    if mesh.positions.is_empty()
        || samples.is_empty()
        || !params.radius_mm.is_finite()
        || params.radius_mm <= 0.0
        || !params.strength.is_finite()
        || params.strength <= 0.0
    {
        return SculptReport::default();
    }

    let before = mesh.positions.clone();

    match params.kind {
        BrushKind::Grab => apply_grab(mesh, params, samples, mask),
        BrushKind::Smooth => {
            let owned;
            let adj = match adjacency {
                Some(a) => a,
                None => {
                    owned = mesh.vertex_adjacency();
                    &owned
                }
            };
            for sample in samples {
                apply_smooth_sample(mesh, params, sample, mask, adj);
            }
        }
        BrushKind::Add | BrushKind::Remove | BrushKind::Flatten | BrushKind::Crease => {
            for sample in samples {
                apply_surface_sample(mesh, params, sample, mask);
            }
        }
    }

    let mut moved_vertices = 0;
    let mut max_displacement_mm = 0.0_f64;
    for (a, b) in before.iter().zip(&mesh.positions) {
        let d = a.distance(*b);
        if d > 0.0 {
            moved_vertices += 1;
            max_displacement_mm = max_displacement_mm.max(d);
        }
    }
    SculptReport {
        moved_vertices,
        max_displacement_mm,
    }
}

/// Falloff-weighted outward surface normal around `sample.center`, falling back to
/// `sample.normal`.
fn brush_direction(
    mesh: &TriMesh,
    normals: &[DVec3],
    sample: &StrokeSample,
    radius: f64,
    falloff: FalloffCurve,
) -> Option<DVec3> {
    let r2 = radius * radius;
    let mut sum = DVec3::ZERO;
    for (&p, &n) in mesh.positions.iter().zip(normals) {
        if !p.is_finite() || !n.is_finite() {
            continue;
        }
        let d2 = p.distance_squared(sample.center);
        if d2 >= r2 {
            continue;
        }
        let w = falloff.evaluate(d2.sqrt() / radius);
        sum += n * w;
    }
    let hint = sample
        .normal
        .is_finite()
        .then(|| sample.normal.try_normalize())
        .flatten();
    match (sum.try_normalize(), hint) {
        (Some(avg), Some(h)) if avg.dot(h) < 0.0 => Some(h),
        (Some(avg), _) => Some(avg),
        (None, Some(h)) => Some(h),
        (None, None) => None,
    }
}

fn apply_surface_sample(
    mesh: &mut TriMesh,
    params: &BrushParams,
    sample: &StrokeSample,
    mask: &SculptMask,
) {
    if !sample.center.is_finite() {
        return;
    }
    let radius = params.radius_mm;
    let r2 = radius * radius;
    let normals = mesh.vertex_normals();

    match params.kind {
        BrushKind::Add | BrushKind::Remove => {
            let Some(dir) = brush_direction(mesh, &normals, sample, radius, params.falloff) else {
                return;
            };
            let sign = if params.kind == BrushKind::Add {
                1.0
            } else {
                -1.0
            };
            let step = dir * (sign * params.strength);
            for (v, p) in mesh.positions.iter_mut().enumerate() {
                if mask.is_locked(v) || !p.is_finite() {
                    continue;
                }
                let d2 = p.distance_squared(sample.center);
                if d2 >= r2 {
                    continue;
                }
                let w = params.falloff.evaluate(d2.sqrt() / radius);
                let next = *p + step * w;
                if next.is_finite() {
                    *p = next;
                }
            }
        }
        BrushKind::Flatten => {
            let mut sum_w = 0.0;
            let mut sum_p = DVec3::ZERO;
            let mut sum_n = DVec3::ZERO;
            for (&p, &n) in mesh.positions.iter().zip(&normals) {
                if !p.is_finite() || !n.is_finite() {
                    continue;
                }
                let d2 = p.distance_squared(sample.center);
                if d2 >= r2 {
                    continue;
                }
                let w = params.falloff.evaluate(d2.sqrt() / radius);
                sum_w += w;
                sum_p += p * w;
                sum_n += n * w;
            }
            let plane_center = if sum_w > 1e-12 {
                sum_p / sum_w
            } else {
                sample.center
            };
            let Some(plane_normal) = sum_n.try_normalize().or_else(|| {
                sample
                    .normal
                    .is_finite()
                    .then(|| sample.normal.try_normalize())
                    .flatten()
            }) else {
                return;
            };
            let alpha = params.strength.clamp(0.0, 1.0);
            for (v, p) in mesh.positions.iter_mut().enumerate() {
                if mask.is_locked(v) || !p.is_finite() {
                    continue;
                }
                let d2 = p.distance_squared(sample.center);
                if d2 >= r2 {
                    continue;
                }
                let w = params.falloff.evaluate(d2.sqrt() / radius);
                let height = (*p - plane_center).dot(plane_normal);
                let next = *p - plane_normal * (height * alpha * w);
                if next.is_finite() {
                    *p = next;
                }
            }
        }
        BrushKind::Crease => {
            let Some(dir) = brush_direction(mesh, &normals, sample, radius, params.falloff) else {
                return;
            };
            let pinch_scale = 0.35 * params.strength.clamp(0.0, 1.0);
            for (v, p) in mesh.positions.iter_mut().enumerate() {
                if mask.is_locked(v) || !p.is_finite() {
                    continue;
                }
                let offset = *p - sample.center;
                let d2 = offset.length_squared();
                if d2 >= r2 {
                    continue;
                }
                let w = params.falloff.evaluate(d2.sqrt() / radius);
                let indent = -dir * (params.strength * w);
                let tang = offset - dir * offset.dot(dir);
                let pinch = (pinch_scale * w).min(0.45);
                let next = *p + indent - tang * pinch;
                if next.is_finite() {
                    *p = next;
                }
            }
        }
        BrushKind::Smooth | BrushKind::Grab => unreachable!(),
    }
}

fn apply_smooth_sample(
    mesh: &mut TriMesh,
    params: &BrushParams,
    sample: &StrokeSample,
    mask: &SculptMask,
    adj: &VertexAdjacency,
) {
    if !sample.center.is_finite() {
        return;
    }
    let radius = params.radius_mm;
    let r2 = radius * radius;
    let alpha = params.strength.clamp(0.0, 1.0);
    let snapshot = mesh.positions.clone();
    for (v, p) in mesh.positions.iter_mut().enumerate() {
        if mask.is_locked(v) || adj.is_boundary(v as u32) || !snapshot[v].is_finite() {
            continue;
        }
        let d2 = snapshot[v].distance_squared(sample.center);
        if d2 >= r2 {
            continue;
        }
        let neighbors = adj.neighbors(v as u32);
        if neighbors.is_empty() {
            continue;
        }
        let mut sum = DVec3::ZERO;
        let mut count = 0usize;
        for &nb in neighbors {
            if let Some(&q) = snapshot.get(nb as usize)
                && q.is_finite()
            {
                sum += q;
                count += 1;
            }
        }
        if count == 0 {
            continue;
        }
        let avg = sum / count as f64;
        let w = alpha * params.falloff.evaluate(d2.sqrt() / radius);
        let next = snapshot[v] + (avg - snapshot[v]) * w;
        if next.is_finite() {
            *p = next;
        }
    }
}

fn apply_grab(
    mesh: &mut TriMesh,
    params: &BrushParams,
    samples: &[StrokeSample],
    mask: &SculptMask,
) {
    let anchor = samples[0].center;
    if !anchor.is_finite() {
        return;
    }
    let mut total_delta = samples
        .iter()
        .filter(|s| s.delta.is_finite())
        .map(|s| s.delta)
        .sum::<DVec3>();
    if total_delta.length_squared() < 1e-24
        && samples.len() >= 2
        && let Some(last) = samples.last()
        && last.center.is_finite()
    {
        total_delta = last.center - anchor;
    }
    if !total_delta.is_finite() || total_delta.length_squared() < 1e-24 {
        return;
    }
    let radius = params.radius_mm;
    let r2 = radius * radius;
    let scale = params.strength.clamp(0.0, 1.0);
    for (v, p) in mesh.positions.iter_mut().enumerate() {
        if mask.is_locked(v) || !p.is_finite() {
            continue;
        }
        let d2 = p.distance_squared(anchor);
        if d2 >= r2 {
            continue;
        }
        let w = params.falloff.evaluate(d2.sqrt() / radius) * scale;
        let next = *p + total_delta * w;
        if next.is_finite() {
            *p = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::crown_template;
    use crate::{
        CrownParams, InnerSurfaceParams, StumpParams, auto_placement, build_crown, inner_surface,
        prepared_stump,
    };

    /// Flat grid on `z = 0` covering `[-half, half]^2` with `n x n` quads, wound CCW (+Z normal).
    fn flat_grid(half: f64, n: usize) -> TriMesh {
        let stride = n + 1;
        let mut positions = Vec::with_capacity(stride * stride);
        for j in 0..=n {
            let y = -half + 2.0 * half * j as f64 / n as f64;
            for i in 0..=n {
                let x = -half + 2.0 * half * i as f64 / n as f64;
                positions.push(DVec3::new(x, y, 0.0));
            }
        }
        let mut triangles = Vec::with_capacity(n * n * 2);
        for j in 0..n {
            for i in 0..n {
                let a = (j * stride + i) as u32;
                let b = a + 1;
                let c = ((j + 1) * stride + i) as u32;
                let d = c + 1;
                triangles.push([a, b, d]);
                triangles.push([a, d, c]);
            }
        }
        TriMesh::new(positions, triangles)
    }

    /// Root-mean-square umbrella Laplacian magnitude on interior vertices (discrete mean-curvature proxy).
    fn curvature_rms(mesh: &TriMesh, adj: &VertexAdjacency) -> f64 {
        let mut sum_sq = 0.0;
        let mut count = 0usize;
        for (v, &p) in mesh.positions.iter().enumerate() {
            if adj.is_boundary(v as u32) {
                continue;
            }
            let nb = adj.neighbors(v as u32);
            if nb.is_empty() {
                continue;
            }
            let avg = nb
                .iter()
                .map(|&u| mesh.positions[u as usize])
                .sum::<DVec3>()
                / nb.len() as f64;
            sum_sq += (p - avg).length_squared();
            count += 1;
        }
        (sum_sq / count.max(1) as f64).sqrt()
    }

    fn built_crown() -> (InnerSurface, Crown) {
        let die = prepared_stump(&StumpParams {
            segments: 72,
            ..Default::default()
        })
        .unwrap();
        let inner = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: 0.15,
                ..Default::default()
            },
        )
        .unwrap();
        let (template, cervical) = crown_template(4.0, 5.5, 48, 12).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let crown = build_crown(
            &inner,
            &template,
            &cervical,
            placement,
            &CrownParams::default(),
        )
        .unwrap();
        (inner, crown)
    }

    #[test]
    fn add_raises_flat_patch_by_strength_times_falloff() {
        let radius = 2.0;
        let strength = 0.3;
        for falloff in FalloffCurve::ALL {
            let base = flat_grid(4.0, 32);
            let mask = SculptMask::new(base.vertex_count());
            let params = BrushParams {
                kind: BrushKind::Add,
                radius_mm: radius,
                strength,
                falloff,
            };
            let (mesh, report) = sculpted_mesh(
                &base,
                &params,
                &[StrokeSample::at(DVec3::ZERO, DVec3::Z)],
                &mask,
            );
            assert!(report.moved_vertices > 0);
            assert!((report.max_displacement_mm - strength).abs() < 1e-12);
            for p in &mesh.positions {
                let r = (p.x * p.x + p.y * p.y).sqrt();
                let expected_z = strength * falloff.evaluate(r / radius);
                assert!(
                    (p.z - expected_z).abs() < 1e-12,
                    "{falloff:?} at r={r}: got {}, expected {expected_z}",
                    p.z
                );
            }
        }
    }

    #[test]
    fn remove_lowers_flat_patch_and_shift_inverts_add_and_remove() {
        assert_eq!(BrushKind::Add.effective(true), BrushKind::Remove);
        assert_eq!(BrushKind::Remove.effective(true), BrushKind::Add);
        assert_eq!(BrushKind::Smooth.effective(true), BrushKind::Smooth);

        let mut mesh = flat_grid(4.0, 24);
        let mask = SculptMask::new(mesh.vertex_count());
        let params = BrushParams {
            kind: BrushKind::Add.effective(true),
            radius_mm: 2.0,
            strength: 0.25,
            falloff: FalloffCurve::Smooth,
        };
        apply_stroke(
            &mut mesh,
            &params,
            &[StrokeSample::at(DVec3::ZERO, DVec3::Z)],
            &mask,
        );
        let center_v = mesh
            .positions
            .iter()
            .position(|p| p.x.abs() < 1e-12 && p.y.abs() < 1e-12)
            .unwrap();
        assert!((mesh.positions[center_v].z + 0.25).abs() < 1e-12);
    }

    #[test]
    fn smooth_reduces_curvature_on_bumpy_patch() {
        let mut mesh = flat_grid(4.0, 24);
        for p in &mut mesh.positions {
            let r2 = p.x * p.x + p.y * p.y;
            if r2 < 9.0 {
                // High-frequency ripples inside the interior.
                p.z = 0.25 * (p.x * 3.0).cos() * (p.y * 3.0).cos() * (1.0 - r2 / 9.0);
            }
        }
        let adj = mesh.vertex_adjacency();
        let before = curvature_rms(&mesh, &adj);
        let mask = SculptMask::new(mesh.vertex_count());
        let params = BrushParams {
            kind: BrushKind::Smooth,
            radius_mm: 3.5,
            strength: 0.5,
            falloff: FalloffCurve::Smooth,
        };
        let samples = vec![StrokeSample::at(DVec3::ZERO, DVec3::Z); 6];
        let report = apply_stroke(&mut mesh, &params, &samples, &mask);
        let after = curvature_rms(&mesh, &adj);
        assert!(report.moved_vertices > 0);
        assert!(
            after < 0.7 * before,
            "curvature did not drop enough: {before} -> {after}"
        );
    }

    #[test]
    fn flatten_moves_curved_patch_toward_local_plane() {
        let mut mesh = flat_grid(4.0, 24);
        for p in &mut mesh.positions {
            let r = (p.x * p.x + p.y * p.y).sqrt();
            p.z = 0.4 * FalloffCurve::Smooth.evaluate(r / 2.5);
        }
        let spread = |m: &TriMesh| {
            let inner: Vec<f64> = m
                .positions
                .iter()
                .filter(|p| p.x * p.x + p.y * p.y <= 1.5 * 1.5)
                .map(|p| p.z)
                .collect();
            let lo = inner.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = inner.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            hi - lo
        };
        let before = spread(&mesh);
        let mask = SculptMask::new(mesh.vertex_count());
        let params = BrushParams {
            kind: BrushKind::Flatten,
            radius_mm: 2.5,
            strength: 0.6,
            falloff: FalloffCurve::Smooth,
        };
        let samples = vec![StrokeSample::at(DVec3::new(0.0, 0.0, 0.4), DVec3::Z); 5];
        apply_stroke(&mut mesh, &params, &samples, &mask);
        let after = spread(&mesh);
        assert!(
            after < 0.4 * before,
            "flatten did not level the dome: {before} -> {after}"
        );
    }

    #[test]
    fn grab_drags_surface_patch_along_displacement_with_falloff() {
        let mut mesh = flat_grid(4.0, 24);
        let mask = SculptMask::new(mesh.vertex_count());
        let drag = DVec3::new(0.6, -0.4, 0.8);
        let params = BrushParams {
            kind: BrushKind::Grab,
            radius_mm: 2.0,
            strength: 1.0,
            falloff: FalloffCurve::Linear,
        };
        let center_v = mesh
            .positions
            .iter()
            .position(|p| p.x.abs() < 1e-12 && p.y.abs() < 1e-12)
            .unwrap();
        let outside_v = mesh
            .positions
            .iter()
            .position(|p| p.x.abs() > 3.5 && p.y.abs() > 3.5)
            .unwrap();
        let outside_before = mesh.positions[outside_v];
        apply_stroke(
            &mut mesh,
            &params,
            &[StrokeSample::grab(DVec3::ZERO, DVec3::Z, drag)],
            &mask,
        );
        assert!(mesh.positions[center_v].distance(drag) < 1e-12);
        assert_eq!(mesh.positions[outside_v], outside_before);
    }

    #[test]
    fn crease_carves_sharp_pinched_groove() {
        let mut mesh = flat_grid(4.0, 32);
        let before = mesh.clone();
        let mask = SculptMask::new(mesh.vertex_count());
        let params = BrushParams {
            kind: BrushKind::Crease,
            radius_mm: 1.8,
            strength: 0.25,
            falloff: FalloffCurve::Sharp,
        };
        apply_stroke(
            &mut mesh,
            &params,
            &[StrokeSample::at(DVec3::ZERO, DVec3::Z)],
            &mask,
        );
        let center_v = before
            .positions
            .iter()
            .position(|p| p.x.abs() < 1e-12 && p.y.abs() < 1e-12)
            .unwrap();
        assert!((mesh.positions[center_v].z + 0.25).abs() < 1e-12);
        // Nearby off-centre vertices indent AND pinch inward toward the centre.
        let near_v = before
            .positions
            .iter()
            .position(|p| (p.x - 0.5).abs() < 1e-12 && p.y.abs() < 1e-12)
            .unwrap();
        assert!(mesh.positions[near_v].z < 0.0);
        assert!(
            mesh.positions[near_v].x < before.positions[near_v].x,
            "crease should pinch vertices toward the groove centre"
        );
    }

    #[test]
    fn margin_band_and_inner_surface_never_move_on_real_crown() {
        let (inner, crown) = built_crown();
        let mask_with_inner = SculptMask::for_crown(&crown, Some(&inner), DEFAULT_MARGIN_BAND_MM);
        let mask_without_inner = SculptMask::for_crown(&crown, None, DEFAULT_MARGIN_BAND_MM);
        assert_eq!(
            mask_with_inner.fixed, mask_without_inner.fixed,
            "fixed mask without explicit inner surface must match exact inner mask"
        );

        let margin_point = crown.mesh.positions[crown.margin_vertices[0] as usize];
        let inner_point = inner.mesh.positions[0];
        let occlusal_point = crown
            .mesh
            .positions
            .iter()
            .copied()
            .max_by(|a, b| a.z.total_cmp(&b.z))
            .unwrap();

        for kind in BrushKind::ALL {
            let mut mesh = crown.mesh.clone();
            let params = BrushParams {
                kind,
                radius_mm: 3.0,
                strength: 0.5,
                falloff: FalloffCurve::Smooth,
            };
            let samples = [
                StrokeSample::grab(margin_point, DVec3::X, DVec3::new(0.5, 0.5, 0.5)),
                StrokeSample::grab(inner_point, DVec3::Z, DVec3::new(0.0, 0.0, 0.5)),
                StrokeSample::grab(occlusal_point, DVec3::Z, DVec3::new(0.0, 0.0, 0.5)),
            ];
            apply_stroke(&mut mesh, &params, &samples, &mask_with_inner);

            for &v in &crown.margin_vertices {
                assert_eq!(
                    mesh.positions[v as usize], crown.mesh.positions[v as usize],
                    "{kind:?} moved margin vertex {v}"
                );
            }
            for v in 0..inner.mesh.positions.len() {
                assert_eq!(
                    mesh.positions[v], crown.mesh.positions[v],
                    "{kind:?} moved inner vertex {v}"
                );
            }
            for (v, &locked) in mask_with_inner.fixed.iter().enumerate() {
                if locked {
                    assert_eq!(
                        mesh.positions[v], crown.mesh.positions[v],
                        "{kind:?} moved fixed margin-band vertex {v}"
                    );
                }
            }
            // Free outer vertices on the occlusal table did move.
            assert!(
                mesh.positions
                    .iter()
                    .enumerate()
                    .any(|(v, p)| !mask_with_inner.fixed[v] && *p != crown.mesh.positions[v]),
                "{kind:?} moved no free crown vertices"
            );
        }
    }

    #[test]
    fn protect_selected_toggle_masks_and_unmasks_painted_regions() {
        let mut mesh = flat_grid(4.0, 24);
        let mut mask = SculptMask::new(mesh.vertex_count());
        assert!(mask.protect_selected, "protect_selected is on by default");

        // Paint a protected patch around the origin.
        let painted = mask.paint(&mesh, DVec3::ZERO, 1.5, false);
        assert!(painted > 0);
        assert_eq!(mask.protected_count(), painted);

        let before = mesh.clone();
        let params = BrushParams {
            kind: BrushKind::Add,
            radius_mm: 2.5,
            strength: 0.3,
            falloff: FalloffCurve::Smooth,
        };
        apply_stroke(
            &mut mesh,
            &params,
            &[StrokeSample::at(DVec3::ZERO, DVec3::Z)],
            &mask,
        );
        for (v, &prot) in mask.protected.iter().enumerate() {
            if prot {
                assert_eq!(
                    mesh.positions[v], before.positions[v],
                    "protected vertex {v} moved while protect_selected was on"
                );
            }
        }
        // Unprotected vertices in the outer ring (1.5 < r < 2.5) moved.
        assert!(
            mesh.positions
                .iter()
                .enumerate()
                .any(|(v, p)| !mask.protected[v] && *p != before.positions[v])
        );

        // Turning protect_selected off lets brushes edit the painted vertices too.
        mask.protect_selected = false;
        let center_v = before
            .positions
            .iter()
            .position(|p| p.x.abs() < 1e-12 && p.y.abs() < 1e-12)
            .unwrap();
        assert!(mask.protected[center_v]);
        apply_stroke(
            &mut mesh,
            &params,
            &[StrokeSample::at(DVec3::ZERO, DVec3::Z)],
            &mask,
        );
        assert!(mesh.positions[center_v].z > 0.29);

        // Erasing and clearing mask work cleanly.
        let erased = mask.paint(&mesh, DVec3::ZERO, 0.5, true);
        assert!(erased > 0);
        mask.clear_protected();
        assert_eq!(mask.protected_count(), 0);
    }

    #[test]
    fn resample_stroke_fills_gaps_along_long_drags() {
        let samples = [
            StrokeSample::at(DVec3::ZERO, DVec3::Z),
            StrokeSample::at(DVec3::new(2.0, 0.0, 0.0), DVec3::Z),
        ];
        let resampled = resample_stroke(&samples, 0.5);
        assert_eq!(resampled.len(), 5);
        for pair in resampled.windows(2) {
            assert!(pair[0].center.distance(pair[1].center) <= 0.5 + 1e-12);
        }
    }

    #[test]
    fn degenerate_inputs_do_not_panic_or_produce_nan() {
        // Empty mesh.
        let mut empty = TriMesh::default();
        let mask = SculptMask::new(0);
        let sample = [StrokeSample::grab(DVec3::ZERO, DVec3::Z, DVec3::Z)];
        for kind in BrushKind::ALL {
            let params = BrushParams {
                kind,
                ..BrushParams::default()
            };
            let report = apply_stroke(&mut empty, &params, &sample, &mask);
            assert_eq!(report.moved_vertices, 0);
        }

        // Duplicate vertices, zero-area triangles, open boundary, isolated vertex.
        let degenerate = TriMesh::new(
            vec![
                DVec3::ZERO,
                DVec3::ZERO,
                DVec3::X,
                DVec3::new(2.0, 0.0, 0.0),
                DVec3::new(0.5, 0.5, 0.0),
                DVec3::splat(9.0),
            ],
            vec![[0, 1, 2], [0, 2, 3], [0, 2, 4]],
        );
        let short_mask = SculptMask::new(2);
        for kind in BrushKind::ALL {
            let mut m = degenerate.clone();
            let params = BrushParams {
                kind,
                radius_mm: 2.0,
                strength: 0.2,
                falloff: FalloffCurve::Smooth,
            };
            apply_stroke(&mut m, &params, &sample, &short_mask);
            assert!(m.positions.iter().all(|p| p.is_finite()), "{kind:?}");
        }

        // Bad parameters (zero/negative/NaN) are safe no-ops.
        let mut mesh = flat_grid(2.0, 8);
        let before = mesh.clone();
        let mask = SculptMask::new(mesh.vertex_count());
        for bad in [
            BrushParams {
                radius_mm: 0.0,
                ..BrushParams::default()
            },
            BrushParams {
                radius_mm: -1.0,
                ..BrushParams::default()
            },
            BrushParams {
                radius_mm: f64::NAN,
                ..BrushParams::default()
            },
            BrushParams {
                strength: 0.0,
                ..BrushParams::default()
            },
            BrushParams {
                strength: f64::INFINITY,
                ..BrushParams::default()
            },
        ] {
            apply_stroke(&mut mesh, &bad, &sample, &mask);
            assert_eq!(mesh, before);
        }
        apply_stroke(
            &mut mesh,
            &BrushParams::default(),
            &[StrokeSample::at(DVec3::NAN, DVec3::Z)],
            &mask,
        );
        assert_eq!(mesh, before);
    }
}
