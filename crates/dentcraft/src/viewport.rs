//! The 3D viewport: wgpu paint callback, camera interaction, hover picking, tools and overlays.

use std::collections::HashMap;
use std::sync::Arc;

use dentcraft_case::Fdi;
use dentcraft_mesh::Aabb;
use dentcraft_render::{
    Camera, DrawItem, MeshData, MeshId, MeshRenderer, Overlay, RenderOptions, ViewPreset,
};
use dentcraft_workflow::StepId;
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, PointerButton, Pos2, Rect, Sense, Stroke, Ui,
    vec2,
};
use eframe::egui_wgpu::{self, wgpu};
use glam::{DVec3, Vec2};

use crate::objects::SceneObject;
use crate::theme::{RADIUS_LG, SIZE_BODY};
use crate::tools::{self, HANDLE_RADIUS, Pointer, SurfaceHit, Tools};
use crate::widgets;

/// Seconds of a camera transition to a preset or a fit.
const TRANSITION: f32 = 0.5;

/// GPU state of the viewport, kept in egui-wgpu's callback resources.
struct ViewportResources {
    renderer: MeshRenderer,
    /// The data each mesh was uploaded from; a different allocation (a tool's colours) uploads
    /// again. Holding the `Arc` keeps its address from being reused.
    uploaded: HashMap<MeshId, Arc<MeshData>>,
}

/// Creates the mesh renderer. Call once at startup with eframe's render state.
pub fn init_gpu(render_state: &egui_wgpu::RenderState) {
    let samples = MeshRenderer::supported_sample_count(&render_state.adapter);
    let renderer = MeshRenderer::new(
        &render_state.device,
        samples,
        Some((render_state.target_format, 1)),
    );
    render_state
        .renderer
        .write()
        .callback_resources
        .insert(ViewportResources {
            renderer,
            uploaded: HashMap::new(),
        });
}

/// One frame of the scene, handed to egui-wgpu.
struct SceneCallback {
    camera: Camera,
    items: Vec<(DrawItem, Arc<MeshData>)>,
    /// Line widths and handle radii in points; scaled to pixels when rendering.
    overlays: Vec<Overlay>,
    options: RenderOptions,
    size_points: egui::Vec2,
}

/// `overlay` with its screen sizes multiplied by `scale`.
fn scale_overlay(overlay: &Overlay, scale: f32) -> Overlay {
    let mut o = overlay.clone();
    match &mut o {
        Overlay::Polyline { width_px, .. } => *width_px *= scale,
        Overlay::Points { radius_px, .. } => *radius_px *= scale,
    }
    o
}

impl egui_wgpu::CallbackTrait for SceneCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = resources.get_mut::<ViewportResources>() else {
            return Vec::new();
        };
        // Keep the GPU meshes in step with the objects: drop removed ones, upload new or changed
        // ones.
        let stale: Vec<MeshId> = res
            .uploaded
            .keys()
            .filter(|id| !self.items.iter().any(|(i, _)| i.mesh == **id))
            .copied()
            .collect();
        for id in stale {
            res.renderer.remove(id);
            res.uploaded.remove(&id);
        }
        for (item, data) in &self.items {
            if !res
                .uploaded
                .get(&item.mesh)
                .is_some_and(|d| Arc::ptr_eq(d, data))
            {
                res.renderer.upload(device, item.mesh, data);
                res.uploaded.insert(item.mesh, data.clone());
            }
        }
        let draws: Vec<DrawItem> = self.items.iter().map(|(i, _)| *i).collect();
        let ppp = screen.pixels_per_point;
        let overlays: Vec<Overlay> = self
            .overlays
            .iter()
            .map(|o| scale_overlay(o, ppp))
            .collect();
        let size = [
            (self.size_points.x * ppp).round().max(1.0) as u32,
            (self.size_points.y * ppp).round().max(1.0) as u32,
        ];
        res.renderer.render_with_overlays(
            device,
            queue,
            encoder,
            size,
            &self.camera,
            &draws,
            &overlays,
            &self.options,
        );
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(res) = resources.get::<ViewportResources>() {
            res.renderer.blit(render_pass);
        }
    }
}

/// What the user did in the viewport this frame that the app has to act on.
#[derive(Default)]
pub struct ViewportOutput {
    /// The camera was moved by hand.
    pub interacted: bool,
    /// Reuse the scene's hit target for context menus; a right drag is not a click.
    pub response: Option<egui::Response>,
    pub selection: Option<crate::selection::Click>,
}

/// What the viewport draws in one frame, besides the active tool's own drawing.
pub struct Scene<'a> {
    pub select_objects: bool,
    /// The scans, drawn and picked.
    pub objects: &'a [SceneObject],
    /// What a double click frames.
    pub bounds: Option<&'a Aabb>,
    pub options: RenderOptions,
    /// Designed parts drawn with the scans: crowns and inner surfaces.
    pub parts: Vec<(DrawItem, Arc<MeshData>)>,
    /// Designed curves drawn over the scans: margins.
    pub lines: Vec<Overlay>,
}

/// Tracks automatic per-step camera framing without fighting the user or `--view`.
#[derive(Default)]
struct StepCamera {
    /// Active `(step, tooth)` entry the camera is currently associated with.
    entry: Option<(StepId, Option<Fdi>)>,
    /// Fires once per `(tooth step, tooth)` entry once the tooth has bounds.
    trigger: crate::tooth_view::FrameTrigger,
    /// The user moved the camera during the active entry.
    user_overridden: bool,
    /// `--view` was given on the command line: automatic step framing yields to it.
    cli_view: bool,
}

impl StepCamera {
    fn set_cli_view(&mut self, on: bool) {
        self.cli_view = on;
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn tooth_entry(&self) -> Option<(StepId, Fdi)> {
        let (step, tooth) = self.entry?;
        crate::tooth_view::is_tooth_step(step).then_some((step, tooth?))
    }

    fn sync_entry(&mut self, step: Option<StepId>, tooth: Option<Fdi>) {
        let next = step.map(|s| (s, tooth));
        if next != self.entry {
            self.entry = next;
            self.user_overridden = false;
            let entry = self.tooth_entry();
            self.trigger.due(entry, false);
        }
    }

    fn mark_user_moved(&mut self) {
        self.user_overridden = true;
    }

    fn can_auto_frame(&self) -> bool {
        !self.cli_view && !self.user_overridden
    }

    fn take_pending_frame(&mut self, has_bounds: bool) -> bool {
        if !self.can_auto_frame() {
            return false;
        }
        let entry = self.tooth_entry();
        self.trigger.due(entry, has_bounds)
    }
}

pub struct Viewport {
    pub camera: Camera,
    /// Preset the camera was last sent to; cleared once the user orbits.
    pub preset: Option<ViewPreset>,
    /// Surface point under the pointer, in millimetres.
    pub hover: Option<DVec3>,
    /// Pointer position over the viewport when not orbiting/dragging, for hover readouts.
    pub hover_pixel: Option<Pos2>,
    /// World ray under `hover_pixel` (`origin`, unit `dir`), in millimetres.
    pub hover_ray: Option<(DVec3, DVec3)>,
    /// The scan surface under the pointer, with the object it belongs to.
    hit: Option<SurfaceHit>,
    last_pointer: Option<Pos2>,
    last_ctrl: bool,
    step_camera: StepCamera,
    gpu: bool,
}

impl Viewport {
    pub fn new(gpu: bool, preset: ViewPreset) -> Self {
        let mut camera = Camera::default();
        camera.set_view(preset, None);
        Self {
            camera,
            preset: Some(preset),
            hover: None,
            hover_pixel: None,
            hover_ray: None,
            hit: None,
            last_pointer: None,
            last_ctrl: false,
            step_camera: StepCamera::default(),
            gpu,
        }
    }

    /// Forgets the surface point under the pointer, e.g. after the scans changed.
    pub fn clear_hover(&mut self) {
        self.hover = None;
        self.hover_pixel = None;
        self.hover_ray = None;
        self.hit = None;
    }

    /// Records whether `--view` was supplied on the command line (which wins over automatic step
    /// framing).
    pub fn set_cli_view(&mut self, on: bool) {
        self.step_camera.set_cli_view(on);
    }

    /// Resets per-step camera framing state (e.g. when opening or starting a new case).
    pub fn reset_step_camera(&mut self) {
        self.step_camera.reset();
    }

    /// Updates the active `(step, tooth)` entry. Entering a new entry clears any per-step user
    /// camera override and schedules tooth framing unless `--view` is active.
    pub fn sync_step_entry(&mut self, step: Option<StepId>, tooth: Option<Fdi>) {
        self.step_camera.sync_entry(step, tooth);
    }

    /// Whether automatic step framing is allowed to move the camera right now (neither `--view`
    /// nor a user camera change in this step).
    pub fn can_auto_frame(&self) -> bool {
        self.step_camera.can_auto_frame()
    }

    /// Frames `bounds` once for the active `(step, tooth)` entry unless the user already moved
    /// the camera in this step or `--view` was given on the command line. Returns `true` when the
    /// camera was moved.
    pub fn auto_frame_step(&mut self, bounds: Option<&Aabb>) -> bool {
        if self.step_camera.take_pending_frame(bounds.is_some()) {
            self.fit(bounds);
            true
        } else {
            false
        }
    }

    /// Smoothly turns to `preset`, framing `bounds`.
    pub fn go_to(&mut self, preset: ViewPreset, bounds: Option<&Aabb>) {
        if let Some(b) = bounds {
            self.camera.set_scene(b);
        }
        self.camera.animate_to(preset, bounds, TRANSITION);
        self.preset = Some(preset);
        self.last_pointer = None;
    }

    /// Smoothly turns to `preset` at the user's request and keeps their camera for this step.
    pub fn user_go_to(&mut self, preset: ViewPreset, bounds: Option<&Aabb>) {
        self.step_camera.mark_user_moved();
        self.go_to(preset, bounds);
    }

    /// Smoothly frames `bounds` from the current direction.
    pub fn fit(&mut self, bounds: Option<&Aabb>) {
        if let Some(b) = bounds {
            self.camera.animate_fit(b, TRANSITION);
            self.last_pointer = None;
        }
    }

    /// Smoothly frames `bounds` at the user's request and keeps their camera for this step.
    pub fn user_fit(&mut self, bounds: Option<&Aabb>) {
        self.step_camera.mark_user_moved();
        self.fit(bounds);
    }

    /// Draws the scene into `rect` and handles mouse interaction, passing tool events to `tools`.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        scene: Scene<'_>,
        tools: &mut Tools,
    ) -> ViewportOutput {
        let Scene {
            select_objects,
            objects,
            bounds,
            mut options,
            parts,
            lines,
        } = scene;
        let mut out = ViewportOutput::default();
        let response = ui.interact(
            rect,
            ui.scope_id().with("viewport"),
            Sense::click_and_drag(),
        );
        out.response = Some(response.clone());
        self.camera.aspect = rect.width().max(1.0) / rect.height().max(1.0);
        let min = Vec2::new(rect.left(), rect.top());
        let size = Vec2::new(rect.width(), rect.height());
        let px = |p: Pos2| Vec2::new(p.x, p.y);
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let additive = select_objects && ctrl && !tools.uses_ctrl();
        let selecting = select_objects && (additive || !tools.picks_surface());

        // A primary drag that starts on a tool handle moves the handle instead of orbiting.
        let handles = tools.handles();
        let handle_at = |camera: &Camera, p: Pos2| {
            tools::pick_handle(camera, min, size, &handles, px(p), HANDLE_RADIUS)
        };
        if !additive
            && response.drag_started_by(PointerButton::Primary)
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
            && let Some(handle) = handle_at(&self.camera, origin)
        {
            let pixel = px(origin);
            let hit = tools::surface_hit(objects, &self.camera, pixel, min, size);
            let ray = Some(ray_at(&self.camera, pixel, min, size));
            tools.drag_start(
                handle,
                &Pointer {
                    pixel,
                    hit,
                    ray,
                    ctrl,
                },
            );
        }
        let handle_drag = tools.dragging().is_some();

        let delta = response.drag_delta();
        let drag = Vec2::new(delta.x, delta.y);
        let mut moved = false;
        if response.dragged_by(PointerButton::Primary) && !handle_drag && drag != Vec2::ZERO {
            self.camera.orbit(drag);
            self.preset = None;
            moved = true;
        }
        if (response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle))
            && drag != Vec2::ZERO
        {
            self.camera.pan(drag, rect.height());
            moved = true;
        }
        if let Some(pointer) = response.hover_pos() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let mut factor = 1.0;
            if scroll != 0.0 {
                factor *= (-scroll * 0.0015).exp();
            }
            if pinch != 1.0 {
                factor /= pinch;
            }
            if factor != 1.0 {
                let ndc = Camera::pixel_to_ndc(px(pointer), min, size);
                self.camera.zoom_at(factor, ndc);
                moved = true;
            }
        }
        if response.double_clicked() {
            self.fit(bounds);
            moved = true;
        }
        if moved {
            self.step_camera.mark_user_moved();
        }
        out.interacted = moved;

        let dt = ui.input(|i| i.stable_dt).min(1.0 / 30.0);
        let animating = self.camera.update(dt);
        if animating {
            ui.ctx().request_repaint();
        }

        // Surface picking: only when the pointer or the view changed, and not while orbiting or
        // panning. A dragged handle follows the surface under the pointer.
        let orbiting = response.dragged() && !handle_drag;
        let pointer = if handle_drag {
            response.interact_pointer_pos()
        } else {
            response.hover_pos().filter(|_| !orbiting)
        };
        let hover_pos = (!handle_drag).then_some(pointer).flatten();
        self.hover_pixel = hover_pos;
        self.hover_ray = hover_pos.map(|p| ray_at(&self.camera, px(p), min, size));
        if pointer != self.last_pointer || ctrl != self.last_ctrl || moved || animating {
            self.last_pointer = pointer;
            self.last_ctrl = ctrl;
            self.hit =
                pointer.and_then(|p| tools::surface_hit(objects, &self.camera, px(p), min, size));
            self.hover = self.hit.map(|h| h.point);
            let now = pointer.map(|p| Pointer {
                pixel: px(p),
                hit: self.hit,
                ray: Some(ray_at(&self.camera, px(p), min, size)),
                ctrl,
            });
            match (&now, handle_drag) {
                (Some(p), true) => tools.drag(p),
                (_, false) => tools.hover(now.as_ref()),
                (None, true) => {}
            }
        }
        if handle_drag && !response.dragged() {
            tools.drag_end(&Pointer {
                pixel: pointer.map_or(Vec2::ZERO, px),
                hit: self.hit,
                ray: None,
                ctrl,
            });
        } else if !handle_drag
            && !selecting
            && response.clicked_by(PointerButton::Primary)
            && let Some(p) = response.interact_pointer_pos()
        {
            let pixel = px(p);
            let hit = tools::surface_hit(objects, &self.camera, pixel, min, size);
            let ray = Some(ray_at(&self.camera, pixel, min, size));
            tools.click(&Pointer {
                pixel,
                hit,
                ray,
                ctrl,
            });
        }

        let context = response.clicked_by(PointerButton::Secondary);
        if !handle_drag
            && select_objects
            && (context || (selecting && response.clicked_by(PointerButton::Primary)))
            && let Some(pixel) = response.interact_pointer_pos()
        {
            out.selection = Some(crate::selection::Click {
                pixel,
                ray: ray_at(&self.camera, px(pixel), min, size),
                additive,
                context,
            });
        }

        // Cursor: a hand over handles, a crosshair while a tool picks surfaces.
        if tools.dragging().is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if let Some(p) = response.hover_pos().filter(|_| !orbiting) {
            if handle_at(&self.camera, p).is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            } else if tools.picks_surface() {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            }
        }

        if self.gpu {
            let colors = tools.vertex_colors();
            let palette = widgets::palette(ui);
            // A tool's section plane cuts every scan and the tool's own meshes.
            options.clip = tools.clip_plane(&self.camera);
            let mut items: Vec<_> = objects
                .iter()
                .filter_map(|o| {
                    let l = o.loaded()?;
                    let mut item = o.draw_item();
                    item.clip = options.clip.is_some();
                    Some(match &colors {
                        Some(c) if c.scan == o.id => {
                            item.vertex_colors = true;
                            (item, c.data.clone())
                        }
                        _ => (item, l.render.clone()),
                    })
                })
                .collect();
            items.extend(parts.into_iter().map(|(mut item, data)| {
                item.clip = options.clip.is_some();
                (item, data)
            }));
            items.extend(tools.meshes(&palette));
            let mut overlays = lines;
            overlays.extend(tools.overlays(&palette));
            ui.painter().add(egui_wgpu::Callback::new_paint_callback(
                rect,
                SceneCallback {
                    camera: self.camera.clone(),
                    items,
                    overlays,
                    options,
                    size_points: rect.size(),
                },
            ));
        } else {
            let p = widgets::palette(ui);
            ui.painter().rect_filled(rect, 0.0, p.viewport_bottom);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "3D view unavailable: no compatible GPU was found",
                egui::FontId::proportional(14.0),
                p.text_dim,
            );
        }

        if !tools.picks_surface() {
            self.paint_hover_marker(ui, rect);
        }
        self.paint_labels(ui, rect, tools);
        paint_axis_gizmo(ui, rect, &self.camera);
        out
    }

    /// Screen position of a world point in `rect`, or `None` behind the camera.
    fn to_screen(&self, rect: Rect, point: DVec3) -> Option<Pos2> {
        let min = Vec2::new(rect.left(), rect.top());
        let size = Vec2::new(rect.width(), rect.height());
        self.camera
            .project_to_pixel(point.as_vec3(), min, size)
            .map(|p| Pos2::new(p.x, p.y))
    }

    /// The active tool's labels, each in a theme pill just above and right of its anchor.
    fn paint_labels(&self, ui: &Ui, rect: Rect, tools: &Tools) {
        let p = widgets::palette(ui);
        let painter = ui.painter_at(rect);
        for label in tools.labels() {
            let Some(at) = self.to_screen(rect, label.anchor) else {
                continue;
            };
            let galley =
                painter.layout_no_wrap(label.text, FontId::proportional(SIZE_BODY), p.text);
            let pill = Rect::from_min_size(
                at + vec2(10.0, -galley.size().y - 18.0),
                galley.size() + vec2(18.0, 8.0),
            );
            painter.rect(
                pill,
                CornerRadius::same(RADIUS_LG),
                p.panel_header,
                Stroke::new(1.0, p.accent),
                egui::StrokeKind::Inside,
            );
            painter.galley(pill.min + vec2(9.0, 4.0), galley, p.text);
        }
    }

    fn paint_hover_marker(&self, ui: &Ui, rect: Rect) {
        let Some(point) = self.hover else { return };
        let Some(pos) = self.to_screen(rect, point) else {
            return;
        };
        let p = widgets::palette(ui);
        let painter = ui.painter_at(rect);
        painter.circle_stroke(pos, 5.0, Stroke::new(1.5, p.accent));
        painter.circle_filled(pos, 1.5, p.accent);
    }
}

/// Centre of the axis gizmo in the viewport `rect`, and the length of its arrows.
fn gizmo_centre(rect: Rect) -> (Pos2, f32) {
    (rect.left_bottom() + vec2(52.0, -52.0), 30.0)
}

/// The area the axis gizmo paints in: arrows and their tip labels.
pub fn gizmo_rect(rect: Rect) -> Rect {
    let (center, radius) = gizmo_centre(rect);
    Rect::from_center_size(center, egui::Vec2::splat(2.0 * (radius + 8.0)))
}

/// X/Y/Z arrows in the bottom-left corner, matching the camera orientation.
fn paint_axis_gizmo(ui: &Ui, rect: Rect, camera: &Camera) {
    let (center, radius) = gizmo_centre(rect);
    let painter = ui.painter_at(rect);
    let colors = [
        Color32::from_rgb(0xe0, 0x6c, 0x64),
        Color32::from_rgb(0x8c, 0xc0, 0x7c),
        Color32::from_rgb(0x6c, 0x9e, 0xe0),
    ];
    let mut axes: Vec<(usize, glam::Vec2, f32)> = camera
        .axis_gizmo()
        .into_iter()
        .enumerate()
        .map(|(i, (dir, depth))| (i, dir, depth))
        .collect();
    // Back to front, so nearer axes are drawn on top.
    axes.sort_by(|a, b| a.2.total_cmp(&b.2));
    for (i, dir, depth) in axes {
        let tip = center + vec2(dir.x, -dir.y) * radius;
        let color = if depth < -0.2 {
            colors[i].gamma_multiply(0.55)
        } else {
            colors[i]
        };
        painter.line_segment([center, tip], Stroke::new(2.0, color));
        painter.circle_filled(tip, 8.0, color);
        widgets::small_text(
            &painter,
            tip,
            ["X", "Y", "Z"][i],
            Color32::from_rgb(0x12, 0x12, 0x12),
        );
    }
}

/// The world ray under a viewport pixel, in double precision.
fn ray_at(camera: &Camera, pixel: Vec2, min: Vec2, size: Vec2) -> (DVec3, DVec3) {
    let (origin, dir) = camera.pixel_ray(pixel, min, size);
    (origin.as_dvec3(), dir.as_dvec3())
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    struct DrawingTool(Rc<Cell<usize>>);
    impl crate::tools::Tool for DrawingTool {
        fn name(&self) -> &'static str {
            "test drawing"
        }
        fn click(&mut self, _: &Pointer) {
            self.0.set(self.0.get() + 1);
        }
    }

    fn interaction(
        expert: bool,
        ctrl: bool,
        button: PointerButton,
        drag: bool,
        overlay: bool,
    ) -> (usize, usize) {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 600.0));
        let start = rect.center();
        let end = start
            + if drag {
                egui::vec2(40.0, 0.0)
            } else {
                egui::Vec2::ZERO
            };
        let modifiers = egui::Modifiers {
            ctrl,
            ..Default::default()
        };
        let clicks = Rc::new(Cell::new(0));
        let mut tools = Tools::default();
        tools.activate(Box::new(DrawingTool(clicks.clone())));
        let mut view = Viewport::new(false, ViewPreset::Occlusal);
        let mut selections = 0;
        for events in [
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(start),
            ],
            vec![egui::Event::PointerButton {
                pos: start,
                button,
                pressed: true,
                modifiers,
            }],
            vec![egui::Event::PointerMoved(end)],
            vec![egui::Event::PointerButton {
                pos: end,
                button,
                pressed: false,
                modifiers,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let out = view.show(
                        ui,
                        rect,
                        Scene {
                            select_objects: expert,
                            objects: &[],
                            bounds: None,
                            options: RenderOptions::default(),
                            parts: vec![],
                            lines: vec![],
                        },
                        &mut tools,
                    );
                    selections += usize::from(out.selection.is_some());
                    if overlay {
                        crate::toolbar::floating_panel(
                            ui,
                            Rect::from_center_size(start, egui::vec2(120.0, 120.0)),
                            ui.scope_id().with("test_overlay"),
                        );
                    }
                },
            );
            output.textures_delta.clear();
        }
        (clicks.get(), selections)
    }

    #[test]
    fn ctrl_selection_does_not_draw_and_normal_tool_clicks_still_work() {
        assert_eq!(
            interaction(true, false, PointerButton::Primary, false, false),
            (1, 0)
        );
        assert_eq!(
            interaction(true, true, PointerButton::Primary, false, false),
            (0, 1)
        );
        assert_eq!(
            interaction(false, true, PointerButton::Primary, false, false),
            (1, 0)
        );
        assert_eq!(
            interaction(true, true, PointerButton::Primary, false, true),
            (0, 0)
        );
        assert_eq!(
            interaction(true, false, PointerButton::Secondary, false, false),
            (0, 1)
        );
        assert_eq!(
            interaction(true, false, PointerButton::Secondary, true, false),
            (0, 0)
        );
    }

    struct CtrlHandleTool {
        clicks: Rc<Cell<usize>>,
        ctrl_clicks: Rc<Cell<usize>>,
        drags: Rc<Cell<usize>>,
        ctrl_drags: Rc<Cell<usize>>,
        handle: DVec3,
    }

    impl crate::tools::Tool for CtrlHandleTool {
        fn name(&self) -> &'static str {
            "test ctrl tool"
        }
        fn uses_ctrl(&self) -> bool {
            true
        }
        fn click(&mut self, pointer: &Pointer) {
            self.clicks.set(self.clicks.get() + 1);
            if pointer.ctrl {
                self.ctrl_clicks.set(self.ctrl_clicks.get() + 1);
            }
        }
        fn handles(&self) -> Vec<DVec3> {
            vec![self.handle]
        }
        fn drag_start(&mut self, _handle: usize, pointer: &Pointer) {
            self.drags.set(self.drags.get() + 1);
            if pointer.ctrl {
                self.ctrl_drags.set(self.ctrl_drags.get() + 1);
            }
        }
    }

    #[test]
    fn ctrl_tool_receives_ctrl_click_and_ctrl_handle_drag_in_expert_mode() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 600.0));
        let mut view = Viewport::new(false, ViewPreset::Occlusal);
        let handle = view.camera.target.as_dvec3();
        let start = rect.center();
        let modifiers = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let clicks = Rc::new(Cell::new(0));
        let ctrl_clicks = Rc::new(Cell::new(0));
        let drags = Rc::new(Cell::new(0));
        let ctrl_drags = Rc::new(Cell::new(0));
        let mut tools = Tools::default();
        tools.activate(Box::new(CtrlHandleTool {
            clicks: clicks.clone(),
            ctrl_clicks: ctrl_clicks.clone(),
            drags: drags.clone(),
            ctrl_drags: ctrl_drags.clone(),
            handle,
        }));

        // Ctrl+click in expert mode goes to the tool with ctrl=true and does not select objects.
        let mut selections = 0;
        for events in [
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(start),
            ],
            vec![egui::Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            vec![egui::Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let out = view.show(
                        ui,
                        rect,
                        Scene {
                            select_objects: true,
                            objects: &[],
                            bounds: None,
                            options: RenderOptions::default(),
                            parts: vec![],
                            lines: vec![],
                        },
                        &mut tools,
                    );
                    selections += usize::from(out.selection.is_some());
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(clicks.get(), 1);
        assert_eq!(ctrl_clicks.get(), 1);
        assert_eq!(selections, 0);

        // Ctrl+drag starting on a handle drags the handle (ctrl=true) instead of orbiting.
        let end = start + egui::vec2(40.0, 0.0);
        let mut interacted = false;
        for events in [
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(start),
            ],
            vec![egui::Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            vec![egui::Event::PointerMoved(end)],
            vec![egui::Event::PointerButton {
                pos: end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let out = view.show(
                        ui,
                        rect,
                        Scene {
                            select_objects: true,
                            objects: &[],
                            bounds: None,
                            options: RenderOptions::default(),
                            parts: vec![],
                            lines: vec![],
                        },
                        &mut tools,
                    );
                    interacted |= out.interacted;
                    selections += usize::from(out.selection.is_some());
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(drags.get(), 1);
        assert_eq!(ctrl_drags.get(), 1);
        assert!(!interacted, "Ctrl+drag on handle must not orbit the view");
        assert_eq!(selections, 0);
    }

    fn tooth_box(center: DVec3) -> Aabb {
        Aabb {
            min: center - DVec3::splat(5.0),
            max: center + DVec3::splat(5.0),
        }
    }

    #[test]
    fn auto_frame_frames_once_per_entry_and_respects_user_camera_override() {
        let mut view = Viewport::new(false, ViewPreset::Occlusal);
        let t33 = Fdi::new(33).unwrap();
        let t34 = Fdi::new(34).unwrap();
        let box33 = tooth_box(DVec3::new(12.0, -4.0, 2.0));
        let box34 = tooth_box(DVec3::new(22.0, -4.0, 2.0));

        // Entering Margin without bounds yet waits, then frames once bounds appear.
        view.sync_step_entry(Some(StepId::Margin), Some(t33));
        assert!(view.can_auto_frame());
        assert!(!view.auto_frame_step(None));
        assert!(view.auto_frame_step(Some(&box33)));
        assert!(!view.auto_frame_step(Some(&box33)), "only once per entry");

        // User camera change disables automatic framing for the rest of this step entry.
        view.user_go_to(ViewPreset::Facial, Some(&box33));
        assert!(!view.can_auto_frame());
        assert!(!view.auto_frame_step(Some(&box33)));

        // Switching to another tooth resets the override and frames the new tooth.
        view.sync_step_entry(Some(StepId::Margin), Some(t34));
        assert!(view.can_auto_frame());
        assert!(view.auto_frame_step(Some(&box34)));

        // Moving the camera before bounds arrive prevents late bounds from fighting the user.
        view.sync_step_entry(Some(StepId::Anatomy), Some(t34));
        assert!(!view.auto_frame_step(None));
        view.user_fit(Some(&box33));
        assert!(!view.can_auto_frame());
        assert!(!view.auto_frame_step(Some(&box34)));
    }

    #[test]
    fn cli_view_wins_over_automatic_step_framing() {
        let mut view = Viewport::new(false, ViewPreset::Facial);
        view.set_cli_view(true);
        let t33 = Fdi::new(33).unwrap();
        let box33 = tooth_box(DVec3::new(15.0, 5.0, 0.0));

        for step in [
            StepId::Margin,
            StepId::InsertionAxis,
            StepId::InnerSurface,
            StepId::Anatomy,
            StepId::Occlusion,
        ] {
            view.sync_step_entry(Some(step), Some(t33));
            assert!(!view.can_auto_frame(), "{step:?} yields to --view");
            assert!(!view.auto_frame_step(Some(&box33)), "{step:?}");
        }
        assert!(!view.camera.is_animating());

        // Resetting for a new case clears the command-line override.
        view.reset_step_camera();
        view.sync_step_entry(Some(StepId::Margin), Some(t33));
        assert!(view.can_auto_frame());
        assert!(view.auto_frame_step(Some(&box33)));
    }

    #[test]
    fn viewport_orbit_prevents_subsequent_auto_framing_in_same_step() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 600.0));
        let start = rect.center();
        let end = start + egui::vec2(30.0, 15.0);
        let t33 = Fdi::new(33).unwrap();
        let box33 = tooth_box(DVec3::new(10.0, 0.0, 0.0));

        let mut tools = Tools::default();
        let mut view = Viewport::new(false, ViewPreset::Occlusal);
        view.sync_step_entry(Some(StepId::Margin), Some(t33));

        let mut interacted = false;
        for events in [
            vec![egui::Event::PointerMoved(start)],
            vec![egui::Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerMoved(end)],
            vec![egui::Event::PointerButton {
                pos: end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let out = view.show(
                        ui,
                        rect,
                        Scene {
                            select_objects: false,
                            objects: &[],
                            bounds: None,
                            options: RenderOptions::default(),
                            parts: vec![],
                            lines: vec![],
                        },
                        &mut tools,
                    );
                    interacted |= out.interacted;
                },
            );
            output.textures_delta.clear();
        }
        assert!(interacted);
        assert!(!view.can_auto_frame());
        assert!(!view.auto_frame_step(Some(&box33)));

        // Leaving to the next step allows framing again.
        view.sync_step_entry(Some(StepId::InsertionAxis), Some(t33));
        assert!(view.can_auto_frame());
        assert!(view.auto_frame_step(Some(&box33)));
    }
}
