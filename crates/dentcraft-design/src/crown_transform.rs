//! Interactive crown placement transforms (move on view plane, rotate about the
//! insertion axis, uniform and directional scale, view-plane nudge) and
//! minimum-thickness enforcement on an existing crown solid. All math runs in
//! `f64`, distances are millimetres, and angles are radians.

use dentcraft_mesh::{Bvh, TriMesh};
use glam::{DQuat, DVec3};

use super::{
    BuildBudget, Crown, CrownParams, CrownPlacement, Polar, centroid, check_crossings, check_faces,
    frame, star_origin, thicken_with_budget, validate_surface,
};
use crate::{DesignError, InnerSurface, geometry::unit_axis};

/// Interaction mode of a direct crown drag in the viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrownDragMode {
    /// Plain drag: translate on the camera's view plane.
    Move,
    /// Ctrl+drag: rotate around the tooth's insertion axis.
    Rotate,
    /// Shift+drag: scale uniformly in all three crown axes.
    ScaleUniform,
    /// Ctrl+Shift+drag: scale along the drag direction on the view plane.
    ScaleDirectional,
}

impl CrownDragMode {
    /// Maps `(ctrl, shift)` modifiers to the viewport crown drag mode.
    pub const fn from_modifiers(ctrl: bool, shift: bool) -> Self {
        match (ctrl, shift) {
            (false, false) => Self::Move,
            (true, false) => Self::Rotate,
            (false, true) => Self::ScaleUniform,
            (true, true) => Self::ScaleDirectional,
        }
    }
}

/// Rigid + anisotropic-scale crown adjustment in `f64` (millimetres and radians).
///
/// Applied to a [`CrownPlacement`] with orthonormal frame `(x, y, z)` (`z` =
/// insertion/occlusal axis, `x` = projected mesial, `y = z × x`):
/// 1. Scales local axes `(x, y, z)` by `scale`.
/// 2. Rotates about `z` by `rotation_rad` (right-handed, counter-clockwise from `+z`).
/// 3. Translates `origin` by `translation` in world millimetres.
///
/// Sequential edits compose via [`CrownTransform::then`] as a group action:
/// `a.then(b)?.apply(p)? == b.apply(a.apply(p)?)?`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrownTransform {
    /// World-space translation of the crown origin, in millimetres.
    pub translation: DVec3,
    /// Rotation around the insertion axis, in radians.
    pub rotation_rad: f64,
    /// Strictly positive scale factors along local `(mesial, facial, occlusal)` axes.
    pub scale: DVec3,
}

impl Default for CrownTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl CrownTransform {
    pub const IDENTITY: Self = Self {
        translation: DVec3::ZERO,
        rotation_rad: 0.0,
        scale: DVec3::ONE,
    };

    fn validate(self) -> Result<Self, DesignError> {
        if !self.translation.is_finite()
            || !self.rotation_rad.is_finite()
            || !self.scale.is_finite()
            || self.scale.min_element() <= 0.0
        {
            return Err(DesignError::InvalidParameter("crown transform"));
        }
        Ok(self)
    }

    /// Pure world-space translation by `delta` millimetres.
    pub fn translate(delta: DVec3) -> Result<Self, DesignError> {
        Self {
            translation: delta,
            ..Self::IDENTITY
        }
        .validate()
    }

    /// Pure rotation around the insertion axis by `angle_rad` radians.
    pub fn rotate(angle_rad: f64) -> Result<Self, DesignError> {
        Self {
            rotation_rad: angle_rad,
            ..Self::IDENTITY
        }
        .validate()
    }

    /// Pure uniform scale by positive `factor`.
    pub fn scale_uniform(factor: f64) -> Result<Self, DesignError> {
        Self {
            scale: DVec3::splat(factor),
            ..Self::IDENTITY
        }
        .validate()
    }

    /// Directional scale by positive `factor` along `world_dir`, resolved into
    /// the crown's orthonormal local axes `[x, y, z]`.
    ///
    /// Uses squared direction cosines as exponents (`s^(lx²), s^(ly²), s^(lz²)`),
    /// which:
    /// - equals exact scaling along any cardinal crown axis (`±x`, `±y`, `±z`),
    /// - is invariant to reversing `world_dir` (axis line vs sign in `factor`),
    /// - preserves volume scaling (`sx · sy · sz == factor`), and
    /// - composes multiplicatively along the same direction (`f1` then `f2` == `f1 * f2`).
    pub fn scale_along(
        local_axes: [DVec3; 3],
        world_dir: DVec3,
        factor: f64,
    ) -> Result<Self, DesignError> {
        if !factor.is_finite() || factor <= 0.0 {
            return Err(DesignError::InvalidParameter("crown scale factor"));
        }
        let dir = unit_axis(world_dir)?;
        let mut axes = [DVec3::ZERO; 3];
        for (dst, src) in axes.iter_mut().zip(local_axes) {
            *dst = unit_axis(src)?;
        }
        if axes[0].dot(axes[1]).abs() > 1e-4
            || axes[1].dot(axes[2]).abs() > 1e-4
            || axes[2].dot(axes[0]).abs() > 1e-4
        {
            return Err(DesignError::InvalidParameter("crown local axes"));
        }
        let w = axes.map(|a| {
            let c = dir.dot(a);
            c * c
        });
        let sum = w[0] + w[1] + w[2];
        if !sum.is_finite() || sum <= 1e-12 {
            return Err(DesignError::InvalidParameter("crown scale direction"));
        }
        let scale = DVec3::new(
            factor.powf(w[0] / sum),
            factor.powf(w[1] / sum),
            factor.powf(w[2] / sum),
        );
        Self {
            scale,
            ..Self::IDENTITY
        }
        .validate()
    }

    /// Composes `self` followed by `next`. `next` translates in world space,
    /// rotates in place around the insertion axis through the crown's current
    /// origin, and scales along the crown's current local axes.
    pub fn then(self, next: Self) -> Result<Self, DesignError> {
        self.validate()?;
        next.validate()?;
        Self {
            translation: self.translation + next.translation,
            rotation_rad: self.rotation_rad + next.rotation_rad,
            scale: self.scale * next.scale,
        }
        .validate()
    }

    /// Exact inverse transform: `t.then(t.inverse()?)? == CrownTransform::IDENTITY`.
    pub fn inverse(self) -> Result<Self, DesignError> {
        self.validate()?;
        Self {
            translation: -self.translation,
            rotation_rad: -self.rotation_rad,
            scale: DVec3::ONE / self.scale,
        }
        .validate()
    }

    /// Applies `self` to a [`CrownPlacement`].
    pub fn apply(self, base: CrownPlacement) -> Result<CrownPlacement, DesignError> {
        self.validate()?;
        if !base.origin.is_finite() || !base.scale.is_finite() || base.scale.min_element() <= 0.0 {
            return Err(DesignError::InvalidParameter("crown placement"));
        }
        let (x, _, z) = frame(base.occlusal, base.mesial)?;
        let q = DQuat::from_axis_angle(z, self.rotation_rad);
        Ok(CrownPlacement {
            origin: base.origin + self.translation,
            occlusal: z,
            mesial: (q * x).normalize(),
            scale: base.scale * self.scale,
        })
    }

    /// Applies `self` to a single world point about `pivot` in the crown's
    /// orthonormal local axes `[x, y, z]` (`z` = insertion axis). Works for both
    /// right-handed and mirrored (quadrants 2 and 4) local frames.
    pub fn apply_point(
        self,
        point: DVec3,
        pivot: DVec3,
        local_axes: [DVec3; 3],
    ) -> Result<DVec3, DesignError> {
        self.validate()?;
        if !point.is_finite() || !pivot.is_finite() {
            return Err(DesignError::InvalidParameter("point or pivot"));
        }
        let [x, y, z] = [
            unit_axis(local_axes[0])?,
            unit_axis(local_axes[1])?,
            unit_axis(local_axes[2])?,
        ];
        let q = point - pivot;
        let scaled = x * (q.dot(x) * self.scale.x)
            + y * (q.dot(y) * self.scale.y)
            + z * (q.dot(z) * self.scale.z);
        let rotated = DQuat::from_axis_angle(z, self.rotation_rad) * scaled;
        Ok(pivot + self.translation + rotated)
    }
}

/// Camera and crown basis needed to turn a viewport drag into a [`CrownTransform`].
#[derive(Clone, Copy, Debug)]
pub struct DragView {
    /// Pivot point on the crown (typically the crown's bounding-box centre), in mm.
    pub pivot: DVec3,
    /// Orthonormal crown axes `[mesial, facial, occlusal]` (`occlusal` = insertion axis).
    pub axes: [DVec3; 3],
    /// Camera right, up, and forward directions in world space.
    pub view_right: DVec3,
    pub view_up: DVec3,
    pub view_forward: DVec3,
    /// Characteristic crown radius in mm, controlling rotation and scale sensitivity.
    pub reference_radius: f64,
}

/// Intersects a ray `(ray_origin, ray_dir)` with the plane through `plane_point`
/// perpendicular to `plane_normal`. Returns `None` for non-finite/degenerate inputs,
/// rays parallel to the plane, or intersections behind `ray_origin`.
pub fn ray_plane_intersection(
    ray_origin: DVec3,
    ray_dir: DVec3,
    plane_point: DVec3,
    plane_normal: DVec3,
) -> Option<DVec3> {
    if !ray_origin.is_finite() || !plane_point.is_finite() {
        return None;
    }
    let dir = ray_dir.try_normalize()?;
    let normal = plane_normal.try_normalize()?;
    let denom = dir.dot(normal);
    if !denom.is_finite() || denom.abs() < 1e-9 {
        return None;
    }
    let t = (plane_point - ray_origin).dot(normal) / denom;
    if !t.is_finite() || t < 0.0 {
        return None;
    }
    let hit = ray_origin + dir * t;
    hit.is_finite().then_some(hit)
}

/// World-space displacement on the camera's view plane passing through `anchor`,
/// from `start_ray` to `curr_ray`. Strictly perpendicular to `view_forward`.
pub fn view_plane_move(
    start_ray: (DVec3, DVec3),
    curr_ray: (DVec3, DVec3),
    anchor: DVec3,
    view_forward: DVec3,
) -> Option<DVec3> {
    let a = ray_plane_intersection(start_ray.0, start_ray.1, anchor, view_forward)?;
    let b = ray_plane_intersection(curr_ray.0, curr_ray.1, anchor, view_forward)?;
    Some(b - a)
}

/// Rotation angle in radians around the insertion axis (`view.axes[2]`) induced
/// by dragging from `start_hit` to `curr_hit` on the view plane.
///
/// When looking nearly along the insertion axis (e.g. occlusal view) and starting
/// away from the crown centre, uses the signed angular sweep around the pivot;
/// from side views or clicks near the centre, uses horizontal drag along
/// `view.view_right` so rotation stays smooth and singularity-free.
///
/// For multi-frame interactive drags that may sweep past ±180°, use
/// [`RotationDrag`] to accumulate unwrapped frame-to-frame increments.
pub fn drag_rotation_rad(start_hit: DVec3, curr_hit: DVec3, view: &DragView) -> Option<f64> {
    if !start_hit.is_finite()
        || !curr_hit.is_finite()
        || !view.pivot.is_finite()
        || !view.reference_radius.is_finite()
    {
        return None;
    }
    let axis = view.axes[2].try_normalize()?;
    let right = view.view_right.try_normalize()?;
    let up = view.view_up.try_normalize()?;
    let forward = view.view_forward.try_normalize()?;

    let s = start_hit - view.pivot;
    let c = curr_hit - view.pivot;
    let lever_s = s - axis * s.dot(axis);
    let lever_c = c - axis * c.dot(axis);
    if forward.dot(axis).abs() > 0.5 && lever_s.length() > 1.0 && lever_c.length() > 1e-6 {
        let sin = lever_s.cross(lever_c).dot(axis);
        let cos = lever_s.dot(lever_c);
        return Some(sin.atan2(cos));
    }
    let delta = curr_hit - start_hit;
    let sign = if up.dot(axis) < -1e-6 { -1.0 } else { 1.0 };
    let rad_per_mm = 1.0 / view.reference_radius.max(3.0);
    Some(sign * delta.dot(right) * rad_per_mm)
}

/// Unwrapped frame-to-frame rotation tracker for a viewport Ctrl+drag around
/// the insertion axis (`view.axes[2]`).
///
/// Chooses once at [`RotationDrag::start`] between angular sweep around the
/// pivot (occlusal-like views starting away from the pivot) and horizontal drag
/// along `view.view_right` (side views or clicks near the pivot), then
/// accumulates each frame's signed increment so sweeping past ±180° stays
/// continuous and never wraps or flips sign.
#[derive(Clone, Copy, Debug)]
pub struct RotationDrag {
    angular: bool,
    last_hit: DVec3,
    angle_rad: f64,
}

impl RotationDrag {
    /// Starts tracking a rotation drag at `start_hit` on the view plane.
    pub fn start(start_hit: DVec3, view: &DragView) -> Option<Self> {
        if !start_hit.is_finite() || !view.pivot.is_finite() || !view.reference_radius.is_finite() {
            return None;
        }
        let axis = view.axes[2].try_normalize()?;
        view.view_right.try_normalize()?;
        view.view_up.try_normalize()?;
        let forward = view.view_forward.try_normalize()?;

        let s = start_hit - view.pivot;
        let lever_s = s - axis * s.dot(axis);
        let angular = forward.dot(axis).abs() > 0.5 && lever_s.length() > 1.0;
        Some(Self {
            angular,
            last_hit: start_hit,
            angle_rad: 0.0,
        })
    }

    /// Advances the drag to `curr_hit` on the view plane and returns the total
    /// unwrapped rotation angle in radians since [`Self::start`].
    pub fn update(&mut self, curr_hit: DVec3, view: &DragView) -> Option<f64> {
        if !curr_hit.is_finite() || !view.pivot.is_finite() || !view.reference_radius.is_finite() {
            return None;
        }
        let axis = view.axes[2].try_normalize()?;
        let right = view.view_right.try_normalize()?;
        let up = view.view_up.try_normalize()?;

        if self.angular {
            let prev = self.last_hit - view.pivot;
            let curr = curr_hit - view.pivot;
            let lever_prev = prev - axis * prev.dot(axis);
            let lever_curr = curr - axis * curr.dot(axis);
            // Ignore samples right on the pivot so the lever direction stays defined.
            if lever_prev.length() > 1e-6 && lever_curr.length() > 1e-6 {
                let sin = lever_prev.cross(lever_curr).dot(axis);
                let cos = lever_prev.dot(lever_curr);
                let step = sin.atan2(cos);
                if step.is_finite() {
                    self.angle_rad += step;
                    self.last_hit = curr_hit;
                }
            }
        } else {
            let delta = curr_hit - self.last_hit;
            let sign = if up.dot(axis) < -1e-6 { -1.0 } else { 1.0 };
            let rad_per_mm = 1.0 / view.reference_radius.max(3.0);
            let step = sign * delta.dot(right) * rad_per_mm;
            if step.is_finite() {
                self.angle_rad += step;
                self.last_hit = curr_hit;
            }
        }
        Some(self.angle_rad)
    }

    /// Total accumulated rotation angle in radians since [`Self::start`].
    pub fn angle_rad(&self) -> f64 {
        self.angle_rad
    }
}

/// Positive scale factor induced by dragging from `start_hit` to `curr_hit` on
/// the view plane. Dragging away from the crown pivot scales up (`> 1`), toward
/// the pivot scales down (`< 1`); clicks within 0.5 mm of the pivot fall back to
/// up/right = grow and down/left = shrink.
pub fn drag_scale_factor(start_hit: DVec3, curr_hit: DVec3, view: &DragView) -> Option<f64> {
    if !start_hit.is_finite()
        || !curr_hit.is_finite()
        || !view.pivot.is_finite()
        || !view.reference_radius.is_finite()
    {
        return None;
    }
    let right = view.view_right.try_normalize()?;
    let up = view.view_up.try_normalize()?;
    let forward = view.view_forward.try_normalize()?;

    let project = |p: DVec3| {
        let d = p - view.pivot;
        d - forward * d.dot(forward)
    };
    let s = project(start_hit);
    let c = project(curr_hit);
    let r_start = s.length();
    let signed_mm = if r_start >= 0.5 {
        c.length() - r_start
    } else {
        let d = c - s;
        d.dot(right) + d.dot(up)
    };
    let factor = (signed_mm / view.reference_radius.max(4.0)).exp();
    (factor.is_finite() && factor > 0.0).then_some(factor)
}

/// Computes the incremental [`CrownTransform`] for a viewport drag in `mode`
/// from `start_hit` to `curr_hit` on the view plane.
pub fn drag_transform(
    mode: CrownDragMode,
    start_hit: DVec3,
    curr_hit: DVec3,
    view: &DragView,
) -> Result<CrownTransform, DesignError> {
    match mode {
        CrownDragMode::Move => CrownTransform::translate(curr_hit - start_hit),
        CrownDragMode::Rotate => {
            let angle = drag_rotation_rad(start_hit, curr_hit, view)
                .ok_or(DesignError::InvalidParameter("crown rotation drag"))?;
            CrownTransform::rotate(angle)
        }
        CrownDragMode::ScaleUniform => {
            let factor = drag_scale_factor(start_hit, curr_hit, view)
                .ok_or(DesignError::InvalidParameter("crown uniform scale drag"))?;
            CrownTransform::scale_uniform(factor)
        }
        CrownDragMode::ScaleDirectional => {
            let delta = curr_hit - start_hit;
            if !delta.is_finite() {
                return Err(DesignError::InvalidParameter(
                    "crown directional scale drag",
                ));
            }
            if delta.length() < 0.05 {
                return Ok(CrownTransform::IDENTITY);
            }
            let factor = drag_scale_factor(start_hit, curr_hit, view).ok_or(
                DesignError::InvalidParameter("crown directional scale drag"),
            )?;
            CrownTransform::scale_along(view.axes, delta, factor)
        }
    }
}

/// View-plane displacement for an arrow-key nudge of `(dx_steps, dy_steps)` steps
/// of `step_mm` millimetres along `(view_right, view_up)`.
pub fn view_plane_nudge(
    view_right: DVec3,
    view_up: DVec3,
    dx_steps: f64,
    dy_steps: f64,
    step_mm: f64,
) -> Option<DVec3> {
    if !dx_steps.is_finite() || !dy_steps.is_finite() || !step_mm.is_finite() || step_mm <= 0.0 {
        return None;
    }
    let right = view_right.try_normalize()?;
    let up = view_up.try_normalize()?;
    let delta = right * (dx_steps * step_mm) + up * (dy_steps * step_mm);
    delta.is_finite().then_some(delta)
}

/// Pushes the outer surface of an existing [`Crown`] outward wherever any sample
/// (vertices, edge midpoints, centroids and a barycentric grid at ≤ 0.1 mm spacing)
/// comes closer to `inner` than the material minimum thickness in `params`.
///
/// The inner surface and cervical boundary stay fixed. Returns a new closed
/// [`Crown`] whose outer surface meets `params.required_thickness` everywhere to
/// within 1 µm without folded faces or crossings. When `crown` already satisfies
/// the minimum everywhere, no vertex moves (`max_thickening == 0.0`).
pub fn enforce_minimum_thickness(
    crown: &Crown,
    inner: &InnerSurface,
    params: &CrownParams,
) -> Result<Crown, DesignError> {
    if [
        params.margin_thickness,
        params.min_occlusal,
        params.min_wall,
        params.thickness_ramp,
    ]
    .iter()
    .any(|v| !v.is_finite() || *v <= 0.0)
        || params.margin_thickness > params.min_wall.min(params.min_occlusal)
    {
        return Err(DesignError::InvalidParameter("crown thicknesses"));
    }
    if crown.mesh.is_empty()
        || crown.mesh.positions.iter().any(|p| !p.is_finite())
        || crown
            .mesh
            .triangles
            .iter()
            .flatten()
            .any(|&v| v as usize >= crown.mesh.positions.len())
    {
        return Err(DesignError::InvalidCrownSurface);
    }
    let axis = unit_axis(inner.axis).map_err(|_| DesignError::InvalidCrownSurface)?;
    let inner_edges = validate_surface(&inner.mesh, &inner.boundary)?;
    if (0..inner.mesh.triangles.len()).any(|i| inner.mesh.triangle_cross(i).dot(axis) >= 0.0) {
        return Err(DesignError::InvalidCrownSurface);
    }
    let offset = inner.mesh.positions.len();
    if crown.mesh.positions.len() <= offset
        || crown.mesh.positions[..offset] != inner.mesh.positions
        || !crown.mesh.triangles.starts_with(&inner.mesh.triangles)
        || crown.margin_vertices != inner.boundary
        || !crown.mesh.is_closed()
        || !crown.mesh.is_consistently_oriented()
    {
        return Err(DesignError::InvalidCrownSurface);
    }
    let mut outer = TriMesh::new(
        crown.mesh.positions[offset..].to_vec(),
        crown
            .mesh
            .triangles
            .iter()
            .filter(|t| t.iter().all(|&v| v as usize >= offset))
            .map(|t| t.map(|v| v - offset as u32))
            .collect(),
    );
    let loops = outer.boundary_loops();
    if loops.len() != 1 {
        return Err(DesignError::InvalidCrownSurface);
    }
    let outer_edges = validate_surface(&outer, &loops[0])?;
    let mut locked = vec![false; outer.positions.len()];
    for &v in &loops[0] {
        locked[v as usize] = true;
    }
    let reference: Vec<_> = (0..outer.triangles.len())
        .map(|i| outer.triangle_cross(i))
        .collect();
    let hint = if axis.x.abs() < 0.9 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let (px, py, pz) = frame(axis, hint)?;
    let margin_center =
        centroid(&inner.mesh, &inner.boundary).ok_or(DesignError::InvalidCrownSurface)?;
    let outer_min_z = outer
        .positions
        .iter()
        .map(|p| p.dot(pz))
        .fold(f64::INFINITY, f64::min);
    let outer_max_z = outer
        .positions
        .iter()
        .map(|p| p.dot(pz))
        .fold(f64::NEG_INFINITY, f64::max);
    let height = (outer_max_z - outer_min_z).max(0.0);
    let axial_drop = (margin_center.dot(pz) - outer_min_z).max(0.0);
    let bases = [
        Some(margin_center),
        star_origin(&inner.mesh, &inner.boundary, margin_center, px, py),
    ];
    let mut chosen_polar = None;
    'search: for base in bases.into_iter().flatten() {
        let base_origin = base - pz * axial_drop;
        for dz in [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0] {
            if dz > 0.0 && dz >= height * 0.6 {
                continue;
            }
            let candidate = Polar {
                origin: base_origin + pz * dz,
                x: px,
                y: py,
                z: pz,
            };
            if check_faces(&outer, &reference, candidate).is_ok() {
                chosen_polar = Some(candidate);
                break 'search;
            }
        }
    }
    let polar = chosen_polar.ok_or(DesignError::CrownIntersection)?;
    let bvh = Bvh::build(&inner.mesh);
    let margin: Vec<_> = inner
        .boundary
        .iter()
        .map(|&v| inner.mesh.positions[v as usize])
        .collect();
    let before = outer.clone();
    let mut report = thicken_with_budget(
        &mut outer,
        &locked,
        inner,
        &bvh,
        &margin,
        (polar, &reference),
        params,
        &BuildBudget::default_now(),
    )?;
    check_faces(&outer, &reference, polar)?;
    check_crossings(&outer, &inner.mesh, &bvh, &outer_edges, &inner_edges)?;
    report.thickened_area = before
        .triangles
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.iter()
                .any(|&v| before.positions[v as usize].distance(outer.positions[v as usize]) > 1e-8)
        })
        .map(|(i, _)| before.triangle_cross(i).length() * 0.5)
        .sum();
    report.max_thickening = before
        .positions
        .iter()
        .zip(&outer.positions)
        .map(|(a, b)| a.distance(*b))
        .fold(0.0, f64::max);
    let mut mesh = crown.mesh.clone();
    mesh.positions[offset..].copy_from_slice(&outer.positions);
    let volume = mesh.signed_volume();
    if !volume.is_finite() || volume <= 0.0 {
        return Err(DesignError::CrownIntersection);
    }
    Ok(Crown {
        mesh,
        margin_vertices: crown.margin_vertices.clone(),
        radial_pole: polar.origin,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{auto_placement, build_crown, face_samples};
    use super::*;
    use crate::{
        InnerSurfaceParams, StumpParams, inner_surface, prepared_stump, synthetic::crown_template,
    };
    use dentcraft_case::Material;

    fn close(a: DVec3, b: DVec3) -> bool {
        a.distance(b) < 1e-9
    }

    fn verify_outer_thickness(crown: &Crown, inner: &InnerSurface, params: &CrownParams) -> f64 {
        let offset = inner.mesh.positions.len() as u32;
        let outer = TriMesh::new(
            crown.mesh.positions[offset as usize..].to_vec(),
            crown
                .mesh
                .triangles
                .iter()
                .filter(|t| t.iter().all(|&v| v >= offset))
                .map(|t| t.map(|v| v - offset))
                .collect(),
        );
        let margin: Vec<_> = inner
            .boundary
            .iter()
            .map(|&v| inner.mesh.positions[v as usize])
            .collect();
        let bvh = Bvh::build(&inner.mesh);
        let normals = outer.vertex_normals();
        let axis = inner.axis.normalize();
        let mut worst_deficit = f64::NEG_INFINITY;
        for tri in &outer.triangles {
            let p = tri.map(|v| outer.positions[v as usize]);
            let n = tri.map(|v| normals[v as usize]);
            for w in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
                .into_iter()
                .chain(face_samples(p))
            {
                let point = p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
                let normal = (n[0] * w[0] + n[1] * w[1] + n[2] * w[2]).normalize();
                let hit = bvh.closest_point(&inner.mesh, point).unwrap();
                let inside = bvh
                    .raycast(&inner.mesh, point + axis * 1e-8, axis)
                    .is_some();
                let dist = if inside { -hit.distance } else { hit.distance };
                let req = params.required_thickness(hit.point, normal, axis, &margin);
                worst_deficit = worst_deficit.max(req - dist);
            }
        }
        worst_deficit
    }

    #[test]
    fn transform_composition_matches_sequential_placement_and_inverts() {
        let q = DQuat::from_axis_angle(DVec3::new(0.3, -0.7, 0.65).normalize(), 0.52);
        let base = CrownPlacement {
            origin: DVec3::new(12.5, -4.2, 8.1),
            occlusal: q * DVec3::Z,
            mesial: q * DVec3::X,
            scale: DVec3::new(1.05, 0.95, 1.1),
        };
        let axes = [
            q * DVec3::X,
            (q * DVec3::Z).cross(q * DVec3::X),
            q * DVec3::Z,
        ];
        let t1 = CrownTransform::translate(DVec3::new(0.6, -0.3, 0.25)).unwrap();
        let t2 = CrownTransform::rotate(23f64.to_radians()).unwrap();
        let t3 = CrownTransform::scale_uniform(1.12).unwrap();
        let dir = (axes[0] * 0.6 + axes[1] * 0.8).normalize();
        let t4 = CrownTransform::scale_along(axes, dir, 1.25).unwrap();

        let composed = t1.then(t2).unwrap().then(t3).unwrap().then(t4).unwrap();
        let via_composed = composed.apply(base).unwrap();
        let sequential = t4
            .apply(
                t3.apply(t2.apply(t1.apply(base).unwrap()).unwrap())
                    .unwrap(),
            )
            .unwrap();
        assert!(close(via_composed.origin, sequential.origin));
        assert!(close(via_composed.occlusal, sequential.occlusal));
        assert!(close(via_composed.mesial, sequential.mesial));
        assert!(close(via_composed.scale, sequential.scale));

        // Associativity and exact inverse.
        let left = t1.then(t2).unwrap().then(t3).unwrap();
        let right = t1.then(t2.then(t3).unwrap()).unwrap();
        assert!(close(left.translation, right.translation));
        assert!((left.rotation_rad - right.rotation_rad).abs() < 1e-12);
        assert!(close(left.scale, right.scale));

        let inv = composed.inverse().unwrap();
        let round_trip = composed.then(inv).unwrap().apply(base).unwrap();
        assert!(close(round_trip.origin, base.origin));
        assert!(close(round_trip.mesial, base.mesial));
        assert!(close(round_trip.scale, base.scale));

        // Point transform preserves identity and works for mirrored (quadrant 2/4) frames.
        let sample = base.origin + axes[0] * 2.0 - axes[1] * 1.5 + axes[2] * 3.0;
        assert!(close(
            CrownTransform::IDENTITY
                .apply_point(sample, base.origin, axes)
                .unwrap(),
            sample
        ));
        let mirrored = [-axes[0], axes[1], axes[2]];
        let p_rh = composed.apply_point(sample, base.origin, axes).unwrap();
        let p_lh = composed.apply_point(sample, base.origin, mirrored).unwrap();
        assert!(close(p_rh, p_lh));
    }

    #[test]
    fn directional_scale_composes_preserves_volume_and_respects_axes() {
        let q = DQuat::from_axis_angle(DVec3::new(-0.4, 0.5, 0.77).normalize(), 0.8);
        let axes = [q * DVec3::X, q * DVec3::Y, q * DVec3::Z];

        // Pure cardinal axes scale only the matching component.
        let along_x = CrownTransform::scale_along(axes, axes[0], 1.4).unwrap();
        assert!(close(along_x.scale, DVec3::new(1.4, 1.0, 1.0)));
        let along_neg_x = CrownTransform::scale_along(axes, -axes[0], 1.4).unwrap();
        assert!(close(along_x.scale, along_neg_x.scale));
        let along_z = CrownTransform::scale_along(axes, axes[2], 0.8).unwrap();
        assert!(close(along_z.scale, DVec3::new(1.0, 1.0, 0.8)));

        // Oblique direction composes multiplicatively and has determinant == factor.
        let oblique = (axes[0] * 0.3 + axes[1] * 0.4 + axes[2] * 0.866_025_403_784).normalize();
        let s1 = CrownTransform::scale_along(axes, oblique, 1.2).unwrap();
        let s2 = CrownTransform::scale_along(axes, oblique, 1.35).unwrap();
        let combined = CrownTransform::scale_along(axes, oblique, 1.2 * 1.35).unwrap();
        assert!(close(s1.then(s2).unwrap().scale, combined.scale));
        assert!((s1.scale.x * s1.scale.y * s1.scale.z - 1.2).abs() < 1e-12);
    }

    #[test]
    fn drag_modes_view_plane_move_rotate_scale_and_nudge_work_and_reject_degenerate_inputs() {
        assert_eq!(
            CrownDragMode::from_modifiers(false, false),
            CrownDragMode::Move
        );
        assert_eq!(
            CrownDragMode::from_modifiers(true, false),
            CrownDragMode::Rotate
        );
        assert_eq!(
            CrownDragMode::from_modifiers(false, true),
            CrownDragMode::ScaleUniform
        );
        assert_eq!(
            CrownDragMode::from_modifiers(true, true),
            CrownDragMode::ScaleDirectional
        );

        // Occlusal view looking down -Z onto the crown at the origin.
        let view = DragView {
            pivot: DVec3::ZERO,
            axes: [DVec3::X, DVec3::Y, DVec3::Z],
            view_right: DVec3::X,
            view_up: DVec3::Y,
            view_forward: -DVec3::Z,
            reference_radius: 4.0,
        };
        let r0 = (DVec3::new(4.0, 0.0, 30.0), -DVec3::Z);
        let r1 = (DVec3::new(5.5, 1.0, 30.0), -DVec3::Z);
        let delta = view_plane_move(r0, r1, view.pivot, view.view_forward).unwrap();
        assert!(close(delta, DVec3::new(1.5, 1.0, 0.0)));
        assert!(delta.dot(view.view_forward).abs() < 1e-12);

        // Ctrl+drag 90° CCW in occlusal view rotates +π/2 around +Z.
        let t_rot = drag_transform(
            CrownDragMode::Rotate,
            DVec3::new(4.0, 0.0, 0.0),
            DVec3::new(0.0, 4.0, 0.0),
            &view,
        )
        .unwrap();
        assert!((t_rot.rotation_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-9);

        // Shift+drag outward grows uniformly; inward shrinks uniformly.
        let t_grow = drag_transform(
            CrownDragMode::ScaleUniform,
            DVec3::new(4.0, 0.0, 0.0),
            DVec3::new(5.0, 0.0, 0.0),
            &view,
        )
        .unwrap();
        assert!(t_grow.scale.x > 1.0 && close(t_grow.scale, DVec3::splat(t_grow.scale.x)));
        let t_shrink = drag_transform(
            CrownDragMode::ScaleUniform,
            DVec3::new(4.0, 0.0, 0.0),
            DVec3::new(3.0, 0.0, 0.0),
            &view,
        )
        .unwrap();
        assert!(t_shrink.scale.x < 1.0 && close(t_shrink.scale, DVec3::splat(t_shrink.scale.x)));

        // Ctrl+Shift+drag along +X scales only X.
        let t_dir = drag_transform(
            CrownDragMode::ScaleDirectional,
            DVec3::new(4.0, 0.0, 0.0),
            DVec3::new(5.0, 0.0, 0.0),
            &view,
        )
        .unwrap();
        assert!(t_dir.scale.x > 1.0);
        assert!((t_dir.scale.y - 1.0).abs() < 1e-12);
        assert!((t_dir.scale.z - 1.0).abs() < 1e-12);

        // Facial side view: horizontal Ctrl+drag rotates smoothly around vertical +Z.
        let facial = DragView {
            view_right: DVec3::X,
            view_up: DVec3::Z,
            view_forward: -DVec3::Y,
            ..view
        };
        let t_side = drag_transform(
            CrownDragMode::Rotate,
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::new(2.0, 0.0, 0.0),
            &facial,
        )
        .unwrap();
        assert!(t_side.rotation_rad > 0.0);

        // Arrow nudge 0.05 mm on the view plane.
        let nudge = view_plane_nudge(DVec3::X, DVec3::Z, 1.0, -2.0, 0.05).unwrap();
        assert!(close(nudge, DVec3::new(0.05, 0.0, -0.10)));

        // Degenerate / non-finite inputs are rejected cleanly.
        assert!(CrownTransform::translate(DVec3::NAN).is_err());
        assert!(CrownTransform::rotate(f64::INFINITY).is_err());
        assert!(CrownTransform::scale_uniform(0.0).is_err());
        assert!(CrownTransform::scale_uniform(-1.0).is_err());
        assert!(CrownTransform::scale_along(view.axes, DVec3::ZERO, 1.2).is_err());
        assert!(
            CrownTransform::scale_along([DVec3::X, DVec3::X, DVec3::Z], DVec3::X, 1.2).is_err()
        );
        assert!(ray_plane_intersection(DVec3::ZERO, DVec3::X, DVec3::Z, DVec3::Z).is_none());
        assert!(ray_plane_intersection(DVec3::ZERO, DVec3::Z, -DVec3::Z, DVec3::Z).is_none());
        assert!(view_plane_nudge(DVec3::ZERO, DVec3::Y, 1.0, 0.0, 0.05).is_none());
        assert!(view_plane_nudge(DVec3::X, DVec3::Y, 1.0, 0.0, 0.0).is_none());
    }

    #[test]
    fn rotation_drag_accumulates_unwrapped_past_180_degrees() {
        let view = DragView {
            pivot: DVec3::ZERO,
            axes: [DVec3::X, DVec3::Y, DVec3::Z],
            view_right: DVec3::X,
            view_up: DVec3::Y,
            view_forward: -DVec3::Z,
            reference_radius: 4.0,
        };
        let pt = |deg: f64| {
            let (s, c) = deg.to_radians().sin_cos();
            DVec3::new(4.0 * c, 4.0 * s, 0.0)
        };

        // Counter-clockwise sweep past +180° and +360° stays monotonically positive.
        let mut ccw = RotationDrag::start(pt(0.0), &view).unwrap();
        assert_eq!(ccw.angle_rad(), 0.0);
        for deg in [
            45.0, 90.0, 135.0, 170.0, 190.0, 225.0, 270.0, 315.0, 360.0, 405.0,
        ] {
            let got = ccw.update(pt(deg), &view).unwrap();
            assert!(
                (got - deg.to_radians()).abs() < 1e-9,
                "at {deg}° expected {} rad, got {got} rad",
                deg.to_radians()
            );
        }
        // Reversing back through 180° unwinds smoothly.
        for deg in [360.0, 270.0, 190.0, 170.0, 90.0, 30.0] {
            let got = ccw.update(pt(deg), &view).unwrap();
            assert!(
                (got - deg.to_radians()).abs() < 1e-9,
                "unwinding to {deg}° expected {} rad, got {got} rad",
                deg.to_radians()
            );
        }

        // Passing right through the pivot mid-drag preserves the accumulated angle and mode.
        let before_pivot = ccw.angle_rad();
        assert!((ccw.update(DVec3::ZERO, &view).unwrap() - before_pivot).abs() < 1e-12);
        let after_pivot = ccw.update(pt(60.0), &view).unwrap();
        assert!((after_pivot - 60.0_f64.to_radians()).abs() < 1e-9);

        // Clockwise sweep past -180° stays negative and never wraps positive.
        let mut cw = RotationDrag::start(pt(0.0), &view).unwrap();
        for deg in [-45.0, -90.0, -150.0, -190.0, -250.0] {
            let got = cw.update(pt(deg), &view).unwrap();
            assert!(
                (got - deg.to_radians()).abs() < 1e-9,
                "at {deg}° expected {} rad, got {got} rad",
                deg.to_radians()
            );
        }

        // Side view uses horizontal linear accumulation.
        let facial = DragView {
            view_right: DVec3::X,
            view_up: DVec3::Z,
            view_forward: -DVec3::Y,
            ..view
        };
        let mut side = RotationDrag::start(DVec3::ZERO, &facial).unwrap();
        let a1 = side.update(DVec3::new(2.0, 0.0, 0.0), &facial).unwrap();
        let a2 = side.update(DVec3::new(5.0, 0.0, 0.0), &facial).unwrap();
        assert!(a1 > 0.0 && (a2 - 5.0 / 4.0).abs() < 1e-9);

        // Degenerate inputs are rejected cleanly.
        assert!(RotationDrag::start(DVec3::NAN, &view).is_none());
        let bad_view = DragView {
            axes: [DVec3::X, DVec3::Y, DVec3::ZERO],
            ..view
        };
        assert!(RotationDrag::start(pt(0.0), &bad_view).is_none());
        assert!(ccw.update(DVec3::NAN, &view).is_none());
    }

    #[test]
    fn min_thickness_push_leaves_no_sample_below_material_minimum_including_tilted_noisy_walls() {
        for (material, tilted) in [
            (Material::zirconia(), false),
            (Material::lithium_disilicate(), true),
        ] {
            let stump = StumpParams {
                segments: 96,
                wall_steps: 18,
                ..Default::default()
            };
            let mut die = prepared_stump(&stump).unwrap();
            if tilted {
                // Scan-like deterministic noise on steep walls, then non-grid tilt.
                for p in &mut die.mesh.positions {
                    if p.z > stump.margin_height + 0.4
                        && p.z < stump.margin_height + stump.height - 0.4
                    {
                        let radial = DVec3::new(p.x, p.y, 0.0).normalize_or_zero();
                        let noise = 0.006 * (p.x * 73.0 + p.y * 41.0 + p.z * 57.0).sin();
                        *p += radial * noise;
                    }
                }
                let q = DQuat::from_axis_angle(DVec3::new(0.37, -0.81, 0.44).normalize(), 0.43);
                die.mesh.positions.iter_mut().for_each(|p| *p = q * *p);
                die.margin.iter_mut().for_each(|p| *p = q * *p);
                die.axis = q * die.axis;
            }
            let inner = inner_surface(
                &die.mesh,
                &die.region,
                &die.margin,
                die.axis,
                &InnerSurfaceParams {
                    grid_step: 0.08,
                    ..Default::default()
                },
            )
            .unwrap();
            let (template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
            let base = auto_placement(&inner, &template, &cervical, die.axis, None);
            // Place the dome clear of the inner surface (~0.34 mm at the top shoulder)
            // yet well below both Zirconia (0.7/0.5 mm) and Lithium disilicate (1.5/1.0 mm)
            // material minimums.
            let edit = CrownTransform {
                translation: DVec3::ZERO,
                rotation_rad: 0.0,
                scale: DVec3::new(1.35, 1.35, 1.06),
            };
            let placement = edit.apply(base).unwrap();

            let mut params =
                CrownParams::new(material.min_occlusal_thickness, material.min_wall_thickness);
            params.keep_min_thickness = false;
            let thin = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
            assert_eq!(thin.report.thickened_area, 0.0);
            assert_eq!(thin.report.max_thickening, 0.0);
            let deficit_before = verify_outer_thickness(&thin, &inner, &params);
            assert!(
                deficit_before > 0.1,
                "{}: test fixture must violate material minimum before push (got deficit {deficit_before})",
                material.name
            );

            // Standalone min-thickness push leaves NO sample (vertices, edge midpoints,
            // centroids, dense face grid) below the material minimum.
            params.keep_min_thickness = true;
            let pushed = enforce_minimum_thickness(&thin, &inner, &params).unwrap();
            assert!(pushed.mesh.is_closed());
            assert!(pushed.mesh.is_consistently_oriented());
            assert!(pushed.mesh.signed_volume() > thin.mesh.signed_volume());
            assert!(pushed.report.thickened_area > 0.0);
            assert!(pushed.report.max_thickening > 0.1);
            let deficit_after = verify_outer_thickness(&pushed, &inner, &params);
            assert!(
                deficit_after <= 0.001,
                "{}: sample left below minimum by {deficit_after:.6} mm",
                material.name
            );

            // Idempotence: pushing an already compliant crown moves zero vertices.
            let again = enforce_minimum_thickness(&pushed, &inner, &params).unwrap();
            assert_eq!(again.report.max_thickening, 0.0);
            assert_eq!(again.report.thickened_area, 0.0);

            // build_crown with keep_min_thickness = true also leaves no sample below minimum.
            let direct = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
            let direct_deficit = verify_outer_thickness(&direct, &inner, &params);
            assert!(
                direct_deficit <= 0.001,
                "{}: direct build left deficit {direct_deficit:.6} mm",
                material.name
            );
        }
    }

    #[test]
    fn enforce_minimum_thickness_rejects_degenerate_inputs() {
        let die = prepared_stump(&StumpParams::default()).unwrap();
        let inner = inner_surface(
            &die.mesh,
            &die.region,
            &die.margin,
            die.axis,
            &InnerSurfaceParams {
                grid_step: 0.1,
                ..Default::default()
            },
        )
        .unwrap();
        let (template, cervical) = crown_template(4.0, 5.5, 32, 10).unwrap();
        let placement = auto_placement(&inner, &template, &cervical, die.axis, None);
        let params = CrownParams::default();
        let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();

        let empty = Crown {
            mesh: TriMesh::default(),
            margin_vertices: vec![],
            radial_pole: DVec3::ZERO,
            report: crown.report,
        };
        assert!(enforce_minimum_thickness(&empty, &inner, &params).is_err());

        let mut flipped = crown.clone();
        flipped.mesh.flip_orientation();
        assert!(enforce_minimum_thickness(&flipped, &inner, &params).is_err());

        let bad_params = CrownParams {
            min_wall: -0.5,
            ..params
        };
        assert!(enforce_minimum_thickness(&crown, &inner, &bad_params).is_err());
    }
}
