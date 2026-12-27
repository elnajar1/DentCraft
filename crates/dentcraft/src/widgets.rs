//! Small branded widgets: small and command buttons, and SVG icons.

use dentcraft_render::ViewPreset;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, Pos2, Rect, Response,
    Sense, Stroke, TextStyle, Ui, Vec2, WidgetText, vec2,
};

use crate::theme::{Palette, RADIUS_SM, SIZE_SMALL, ThemeKind};
use crate::workspace::Workspace;

/// Top-down panel layout aligned to the reading start (`Min` in LTR, `Max` in RTL).
/// Inside a `Ui` with this layout, `ui.horizontal` and `ui.horizontal_wrapped` place widgets
/// from right to left automatically in Arabic.
pub fn panel_layout() -> Layout {
    Layout::top_down(if crate::i18n::is_rtl() {
        Align::Max
    } else {
        Align::Min
    })
}

/// Horizontal layout flowing in reading order: left-to-right in LTR, right-to-left in RTL.
pub fn row_layout(cross: Align) -> Layout {
    if crate::i18n::is_rtl() {
        Layout::right_to_left(cross)
    } else {
        Layout::left_to_right(cross)
    }
}

/// Horizontal layout anchored at the trailing edge of a row: right-to-left in LTR,
/// left-to-right in RTL. Use for trailing values, buttons and status items.
pub fn end_layout(cross: Align) -> Layout {
    if crate::i18n::is_rtl() {
        Layout::left_to_right(cross)
    } else {
        Layout::right_to_left(cross)
    }
}

/// Horizontal wrapping row flowing in reading order (left-to-right in LTR, right-to-left in RTL).
/// `egui::Ui::horizontal_wrapped` always lays out left-to-right, so mirrored panels use this.
pub fn horizontal_wrapped<R>(
    ui: &mut Ui,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    if !crate::i18n::is_rtl() {
        return ui.horizontal_wrapped(add);
    }
    let initial_size = vec2(
        ui.available_size_before_wrap().x,
        ui.spacing().interact_size.y,
    );
    ui.allocate_ui_with_layout(
        initial_size,
        Layout::right_to_left(Align::Center).with_main_wrap(true),
        add,
    )
}

/// Expander arrow for collapsible headers: points right when closed in LTR, left when closed
/// in RTL, and rotates smoothly to point down when open.
pub fn collapsing_icon(ui: &mut Ui, openness: f32, response: &Response) {
    let stroke = ui.style().interact(response).fg_stroke;
    let rect = response.rect;
    let center = rect.center();
    let r = rect.width().min(rect.height()) * 0.3;
    let (angle, base) = if crate::i18n::is_rtl() {
        (
            -openness * std::f32::consts::FRAC_PI_2,
            [vec2(r * 0.6, r), vec2(-r * 0.8, 0.0), vec2(r * 0.6, -r)],
        )
    } else {
        (
            openness * std::f32::consts::FRAC_PI_2,
            [vec2(-r * 0.6, -r), vec2(r * 0.8, 0.0), vec2(-r * 0.6, r)],
        )
    };
    let rot = egui::emath::Rot2::from_angle(angle);
    let points: Vec<Pos2> = base.into_iter().map(|v| center + rot * v).collect();
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        stroke.color,
        Stroke::NONE,
    ));
}

/// Indents `add` from the reading start (left in LTR, right in RTL), preserving [`panel_layout`].
pub fn indented<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let indent = ui.spacing().indent.round().clamp(0.0, 48.0) as i8;
    let margin = if crate::i18n::is_rtl() {
        egui::Margin {
            left: 0,
            right: indent,
            top: 0,
            bottom: 0,
        }
    } else {
        egui::Margin {
            left: indent,
            right: 0,
            top: 0,
            bottom: 0,
        }
    };
    egui::Frame::new()
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(panel_layout(), add).inner
        })
        .inner
}

/// Collapsible section with a direction-aware expander arrow and reading-start indentation.
pub fn collapsing(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    heading: impl Into<WidgetText>,
    default_open: bool,
    add_body: impl FnOnce(&mut Ui),
) {
    let id = ui.make_persistent_id(id_salt);
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    ui.horizontal(|ui| {
        state.show_toggle_button(ui, collapsing_icon);
        let label = ui
            .add(egui::Label::new(heading).sense(Sense::click()))
            .on_hover_cursor(CursorIcon::PointingHand);
        if label.clicked() {
            state.toggle(ui);
        }
    });
    state.show_body_unindented(ui, |ui| {
        indented(ui, add_body);
    });
    state.store(ui.ctx());
}

/// Checkbox with the box at the reading start (left in LTR, right in RTL).
pub fn checkbox(ui: &mut Ui, checked: &mut bool, text: impl Into<WidgetText>) -> Response {
    if !crate::i18n::is_rtl() {
        return ui.checkbox(checked, text);
    }
    let ltr_parent = ui.layout().main_dir() == egui::Direction::LeftToRight;
    ui.horizontal(|ui| {
        if ltr_parent {
            let lbl = ui
                .add(egui::Label::new(text).sense(Sense::click()))
                .on_hover_cursor(CursorIcon::PointingHand);
            let mut r = ui.add(egui::Checkbox::without_text(checked));
            if lbl.clicked() {
                *checked = !*checked;
                r.mark_changed();
            }
            r.union(lbl)
        } else {
            let mut r = ui.add(egui::Checkbox::without_text(checked));
            let lbl = ui
                .add(egui::Label::new(text).sense(Sense::click()))
                .on_hover_cursor(CursorIcon::PointingHand);
            if lbl.clicked() {
                *checked = !*checked;
                r.mark_changed();
            }
            r.union(lbl)
        }
    })
    .inner
}

/// Palette of the theme `ui` is drawn with.
pub fn palette(ui: &Ui) -> Palette {
    if ui.visuals().dark_mode {
        ThemeKind::Dark.palette()
    } else {
        ThemeKind::Light.palette()
    }
}

/// Small flat button with a hairline border. `primary` marks the main action of an area with
/// the selected fill and an accent border.
pub fn small_button(ui: &mut Ui, text: &str, enabled: bool, primary: bool) -> Response {
    let p = palette(ui);
    let galley = WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let size = vec2((galley.size().x + 20.0).max(56.0), 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let (mut fill, ink) = button_colors(&p, &response, enabled, primary);
        if fill == Color32::TRANSPARENT {
            fill = p.panel_header;
        }
        let border = if primary && enabled {
            p.accent
        } else {
            p.border
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            fill,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, ink);
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Filled primary action button (`primary == true`) or flat secondary button (`primary == false`).
/// Used in Guided mode so the single primary action stands out with the filled primary token
/// (`Palette::primary` / `Palette::on_primary`), while all other buttons stay secondary.
pub fn filled_button(ui: &mut Ui, text: &str, enabled: bool, primary: bool) -> Response {
    if !primary {
        return small_button(ui, text, enabled, false);
    }
    let p = palette(ui);
    let galley = WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let size = vec2((galley.size().x + 20.0).max(56.0), 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let (fill, ink, border) = if !enabled {
            (p.panel_header, p.text_dim.gamma_multiply(0.55), p.border)
        } else if response.is_pointer_button_down_on() {
            (p.primary, p.on_primary, p.accent)
        } else if response.hovered() {
            (p.primary_hover, p.on_primary, p.accent)
        } else {
            (p.primary, p.on_primary, p.primary)
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            fill,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, ink);
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Compact square/narrow flat button for single-character controls (`−`, `+`, `↺`).
pub fn compact_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let p = palette(ui);
    let galley = WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let size = vec2((galley.size().x + 12.0).max(24.0), 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let (mut fill, ink) = button_colors(&p, &response, enabled, false);
        if fill == Color32::TRANSPARENT {
            fill = p.panel_header;
        }
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            fill,
            Stroke::new(1.0, p.border),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, ink);
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Like [`small_button`], with a leading icon.
pub fn small_icon_button(
    ui: &mut Ui,
    icon: Icon,
    text: &str,
    enabled: bool,
    primary: bool,
) -> Response {
    let p = palette(ui);
    let galley = WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Button,
    );
    let icon_side = 12.0;
    let gap = 6.0;
    let content_w = icon_side + gap + galley.size().x;
    let size = vec2((content_w + 20.0).max(56.0), 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let (mut fill, ink) = button_colors(&p, &response, enabled, primary);
        if fill == Color32::TRANSPARENT {
            fill = p.panel_header;
        }
        let border = if primary && enabled {
            p.accent
        } else {
            p.border
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            fill,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let start_x = rect.center().x - content_w * 0.5;
        let (icon_cx, text_x) = if crate::i18n::is_rtl() {
            (start_x + galley.size().x + gap + icon_side * 0.5, start_x)
        } else {
            (start_x + icon_side * 0.5, start_x + icon_side + gap)
        };
        let icon_rect =
            Rect::from_center_size(Pos2::new(icon_cx, rect.center().y), Vec2::splat(icon_side));
        paint_icon(painter, icon, icon_rect, ink);
        painter.galley(
            Pos2::new(text_x, rect.center().y - galley.size().y * 0.5),
            galley,
            ink,
        );
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Eye,
    EyeOff,
    Close,
    Sun,
    Moon,
    /// Corner brackets round the scene, for framing everything.
    Fit,
    /// Corner brackets round a tooth, for framing the tooth being designed.
    FitTooth,
    /// Upper arch, for showing the upper jaw scans.
    UpperJaw,
    /// Lower arch, for showing the lower jaw scans.
    LowerJaw,
    Plus,
    /// Tick mark, for done or selected items.
    Check,
    /// Warning triangle.
    Warning,
    /// Blank page with a plus.
    NewDoc,
    FolderOpen,
    /// Floppy disk.
    Save,
    /// Arrow down into a tray.
    Import,
    /// Arrow pointing left.
    Back,
    /// Arrow pointing right.
    Next,
    /// Two chevrons and a bar.
    Skip,
    /// Chevron pointing right: a closed section.
    ChevronRight,
    /// Chevron pointing down: an open section.
    ChevronDown,
    /// Ruler with tick marks, for measuring.
    Ruler,
    /// Preparation with its margin ring and handles, for the margin tool.
    Margin,
    /// Occlusal plane with the occlusal and forward arrows, for the orientation step.
    Orient,
    /// Preparation with a tilted arrow rising out of it, for the insertion axis step.
    Axis,
    /// Preparation under a cap that follows it at a gap, for the inner surface step.
    Inner,
    /// A molar crown with cusps, for the anatomy step.
    Anatomy,
    /// Two crowns side by side with a contact mark between them, for the contacts step.
    Contacts,
    /// Arrow rising out of a tray, for writing files out.
    Export,
    /// Arrow curving back to the left.
    Undo,
    /// Arrow curving on to the right.
    Redo,
    /// Clipboard with a tooth chart, for the case setup screen.
    CaseSetup,
    /// Cube with the face the view looks at filled in.
    View(ViewPreset),
    /// Picture of a workspace for the switcher and its menu.
    Workspace(Workspace),
}

/// Fill and ink of a flat command button in its current state.
pub fn button_colors(
    p: &Palette,
    response: &Response,
    enabled: bool,
    selected: bool,
) -> (Color32, Color32) {
    if !enabled {
        let fill = if selected {
            p.accent_soft.gamma_multiply(0.5)
        } else {
            Color32::TRANSPARENT
        };
        return (fill, p.text_dim.gamma_multiply(0.55));
    }
    if response.is_pointer_button_down_on() {
        (p.press, p.text)
    } else if selected {
        (p.accent_soft, p.selected_ink)
    } else if response.hovered() {
        (p.hover, p.text)
    } else {
        (Color32::TRANSPARENT, p.text)
    }
}

/// Round, frameless icon button.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        if response.hovered() {
            ui.painter()
                .circle_filled(rect.center(), size * 0.5, p.hover);
        }
        let ink = if response.hovered() {
            p.text
        } else {
            p.text_dim
        };
        paint_icon(ui.painter(), icon, rect.shrink(size * 0.22), ink);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Draws `icon` as large as fits in `rect`: a monochrome icon tinted `ink`, a coloured one in its
/// own colours at the opacity of `ink`.
pub fn paint_icon(painter: &egui::Painter, icon: Icon, rect: Rect, ink: Color32) {
    crate::icon_svg::paint(painter, icon, rect, ink);
}

/// Text centred at `pos` in the small font.
pub fn small_text(painter: &egui::Painter, pos: Pos2, text: &str, color: Color32) {
    painter.text(
        pos,
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(SIZE_SMALL - 1.0),
        color,
    );
}

/// Wrapped label that wraps right-to-left text in logical reading order before reordering each
/// line for `epaint`, so the first logical line stays on top. Caller must pass *logical*
/// (un-reordered) text, e.g. from [`crate::i18n::message_logical`].
///
/// English and Spanish strings bypass bidi work and use egui's normal wrapping unchanged.
pub fn wrapped_label(ui: &mut Ui, logical_text: &str, font_id: FontId, color: Color32) -> Response {
    wrapped_label_rich(ui, logical_text, font_id, color, false, false)
}

/// Bold variant of [`wrapped_label`].
pub fn wrapped_label_strong(
    ui: &mut Ui,
    logical_text: &str,
    font_id: FontId,
    color: Color32,
) -> Response {
    wrapped_label_rich(ui, logical_text, font_id, color, true, false)
}

/// Italic variant of [`wrapped_label`].
pub fn wrapped_label_italics(
    ui: &mut Ui,
    logical_text: &str,
    font_id: FontId,
    color: Color32,
) -> Response {
    wrapped_label_rich(ui, logical_text, font_id, color, false, true)
}

fn wrapped_label_rich(
    ui: &mut Ui,
    logical_text: &str,
    font_id: FontId,
    color: Color32,
    strong: bool,
    italics: bool,
) -> Response {
    let make = |text: String| {
        let mut rt = egui::RichText::new(text).font(font_id.clone()).color(color);
        if strong {
            rt = rt.strong();
        }
        if italics {
            rt = rt.italics();
        }
        rt
    };
    if !crate::bidi::has_rtl(logical_text) {
        return ui.add(egui::Label::new(make(logical_text.to_owned())).wrap());
    }
    let max_width = ui.available_width().max(1.0);
    let wrapped = crate::bidi::wrap_and_reorder(logical_text, max_width, |candidate| {
        let visual = crate::bidi::reorder_line(candidate);
        ui.fonts_mut(|f| f.layout_no_wrap(visual, font_id.clone(), color).size().x)
    });
    ui.add(egui::Label::new(make(wrapped)).wrap_mode(egui::TextWrapMode::Extend))
}

/// Attaches a hover tooltip from *logical* (un-reordered) text, wrapping RTL lines in logical
/// reading order so multi-line Arabic tooltips never wrap upside down.
pub fn hover_tooltip(response: Response, logical_text: &str) -> Response {
    if !crate::bidi::has_rtl(logical_text) {
        return response.on_hover_text(logical_text);
    }
    let text = logical_text.to_owned();
    response.on_hover_ui(move |ui| {
        let width = ui.style().spacing.tooltip_width.min(360.0);
        ui.set_max_width(width);
        let font_id = TextStyle::Body.resolve(ui.style());
        let color = ui.visuals().text_color();
        ui.with_layout(panel_layout(), |ui| {
            wrapped_label(ui, &text, font_id, color);
        });
    })
}

/// `value` with `decimals` decimals, never "-0.0": a value that rounds to zero loses its sign.
pub fn fmt_mm(value: f64, decimals: usize) -> String {
    format!("{:.decimals$}", rounded(value, decimals))
}

/// Like [`fmt_mm`] with an explicit sign ("+0.0", "-1.5").
pub fn fmt_signed(value: f64, decimals: usize) -> String {
    format!("{:+.decimals$}", rounded(value, decimals))
}

/// `value` rounded to `decimals` decimals, with negative zero turned into zero.
fn rounded(value: f64, decimals: usize) -> f64 {
    let scale = 10f64.powi(decimals as i32);
    (value * scale).round() / scale + 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_zero_never_prints() {
        assert_eq!(fmt_mm(-0.0, 1), "0.0");
        assert_eq!(fmt_mm(-0.00049, 3), "0.000");
        assert_eq!(fmt_mm(-0.04, 1), "0.0");
        assert_eq!(fmt_mm(1.2345, 2), "1.23");
        assert_eq!(fmt_mm(-1.26, 1), "-1.3");
        assert_eq!(fmt_signed(-0.0, 1), "+0.0");
        assert_eq!(fmt_signed(-1.5, 1), "-1.5");
    }
}
