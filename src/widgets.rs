//! Controls shared by the launcher and its installer.

use egui::{pos2, vec2, Align, Align2, Color32, FontId, Key, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2};

pub const TEXT: Color32 = Color32::from_rgb(244, 248, 255);
pub const MUTED: Color32 = Color32::from_rgb(177, 194, 216);
pub const ACCENT: Color32 = Color32::from_rgb(107, 196, 255);
pub const ON_ACCENT: Color32 = Color32::from_rgb(5, 32, 57);
pub const DANGER: Color32 = Color32::from_rgb(255, 156, 161);
pub const BASE: Color32 = Color32::from_rgb(16, 24, 39);
pub const PANEL: Color32 = Color32::from_rgb(26, 38, 57);
pub const FIELD: Color32 = Color32::from_rgb(12, 20, 34);
pub const BORDER: Color32 = Color32::from_rgb(56, 74, 97);

pub fn heading(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("heading".into()))
}

pub fn at(parent: Rect, x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(parent.min + vec2(x, y), vec2(w, h))
}

pub fn panel(ui: &Ui, rect: Rect, radius: u8, fill: Color32, border: Color32) {
    ui.painter().rect(rect, radius, fill, Stroke::new(1.0_f32, border), StrokeKind::Inside);
}

pub fn gradient(ui: &Ui, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    for (p, c) in [(rect.left_top(), top), (rect.right_top(), top), (rect.left_bottom(), bottom), (rect.right_bottom(), bottom)] {
        mesh.colored_vertex(p, c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(mesh);
}

pub fn mark(ui: &Ui, rect: Rect) {
    let painter = ui.painter();
    let r = rect.width() * 0.5;
    let c = rect.center();
    painter.rect_filled(rect, (r * 0.5) as u8, Color32::from_rgb(51, 125, 238));
    for d in [Vec2::X, Vec2::Y] {
        let point = d * (0.74 * r);
        let side = d.rot90() * (0.22 * r);
        painter.add(Shape::convex_polygon(vec![c + point, c + side, c - point, c - side], TEXT, Stroke::NONE));
    }
}

pub fn label(ui: &Ui, rect: Rect, text: &str, size: f32, color: Color32) -> Rect {
    let font = if size >= 16.0 { heading(size) } else { FontId::proportional(size) };
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, text, font, color)
}

pub fn single_line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    ui.fonts(|f| f.layout_job(job))
}

pub fn line(ui: &Ui, rect: Rect, text: &str, size: f32, color: Color32) -> bool {
    let galley = single_line(ui, text, FontId::proportional(size), color, rect.width());
    let short = galley.elided;
    ui.painter_at(rect).galley(rect.left_center() - vec2(0.0, galley.size().y * 0.5), galley, color);
    short
}

pub fn message(ui: &mut Ui, rect: Rect, text: &str, color: Color32) {
    let mut body = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(text));
    body.shrink_clip_rect(rect);
    let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]).min_scrolled_height(0.0).show(&mut body, |ui| {
        ui.set_max_width((rect.width() - 12.0).max(1.0));
        ui.add(egui::Label::new(egui::RichText::new(text).size(14.0).color(color)).wrap());
    });
    // Both the scroll surface and the vertical bar are tab stops in egui.
    if ui.memory(|m| m.has_focus(scroll.id.with("area")) || m.has_focus(scroll.id.with(1usize))) {
        ring(ui, rect, 4);
        let pages = ui.input(|i| i.num_presses(Key::PageDown) as f32 - i.num_presses(Key::PageUp) as f32);
        if pages != 0.0 {
            scroll.state.offset.y += pages * (rect.height() - 20.0).max(20.0);
            scroll.state.offset.y = scroll.state.offset.y.clamp(0.0, (scroll.content_size.y - rect.height()).max(0.0));
            scroll.state.store(ui.ctx(), scroll.id);
            ui.ctx().request_repaint();
        }
    }
}

pub fn target(ui: &Ui, rect: Rect, id: impl std::hash::Hash, enabled: bool) -> Response {
    let resp = ui.interact(rect, ui.id().with(id), if enabled { Sense::click() } else { Sense::hover() });
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

pub fn ring(ui: &Ui, rect: Rect, radius: u8) {
    ui.painter().rect_stroke(rect, radius, Stroke::new(1.0_f32, FIELD), StrokeKind::Outside);
    ui.painter().rect_stroke(rect.expand(1.0), radius + 1, Stroke::new(2.0_f32, Color32::from_rgb(163, 225, 255)), StrokeKind::Outside);
}

pub fn focus(ui: &Ui, resp: &Response, radius: u8) {
    if resp.has_focus() {
        ring(ui, resp.rect, radius);
    }
}

pub fn highlight(ui: &Ui, resp: &Response, radius: u8) {
    let alpha = if resp.is_pointer_button_down_on() { 48 } else if resp.hovered() { 25 } else { 0 };
    if alpha > 0 {
        ui.painter().rect_filled(resp.rect, radius, Color32::from_white_alpha(alpha));
    }
    focus(ui, resp, radius);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone { Primary, Secondary, Danger }

pub fn button(ui: &Ui, rect: Rect, text: &str, tone: Tone, enabled: bool) -> Response {
    let resp = target(ui, rect, text, enabled);
    let (mut fill, color, mut border) = match tone {
        _ if !enabled => (Color32::from_rgb(38, 49, 67), Color32::from_rgb(140, 155, 177), Color32::TRANSPARENT),
        Tone::Primary => (ACCENT, ON_ACCENT, Color32::TRANSPARENT),
        Tone::Secondary => (Color32::from_rgb(42, 59, 83), TEXT, Color32::from_white_alpha(20)),
        Tone::Danger => (Color32::from_rgb(48, 34, 48), DANGER, Color32::from_rgb(132, 66, 80)),
    };
    if enabled {
        if resp.is_pointer_button_down_on() {
            fill = fill.lerp_to_gamma(Color32::BLACK, 0.2);
        } else if resp.hovered() {
            fill = fill.lerp_to_gamma(if tone == Tone::Danger { DANGER } else { Color32::WHITE }, 0.13);
            border = if tone == Tone::Danger { DANGER } else { Color32::from_white_alpha(65) };
        }
    }
    let large = rect.height() >= 48.0;
    let radius = if large { 11 } else { 8 };
    panel(ui, rect, radius, fill, border);
    let font = if large && rect.width() >= 180.0 { heading(20.0) } else if rect.height() >= 40.0 { FontId::proportional(16.0) } else { FontId::proportional(14.0) };
    let galley = single_line(ui, text, font, color, rect.width() - 16.0);
    let short = galley.elided;
    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, color);
    focus(ui, &resp, radius);
    if short { resp.on_hover_text(text) } else { resp }
}

pub fn checkbox(ui: &Ui, rect: Rect, checked: &mut bool, text: &str, hint: &str, enabled: bool) {
    let resp = target(ui, rect, text, enabled);
    if resp.clicked() {
        *checked = !*checked;
    }
    if enabled {
        highlight(ui, &resp, 8);
    }
    let y = if hint.is_empty() { rect.center().y } else { rect.center().y - 10.0 };
    let c = pos2(rect.left() + 18.0, y);
    let edge = if enabled && resp.hovered() { TEXT } else if enabled { ACCENT } else { MUTED };
    let square = Rect::from_center_size(c, vec2(19.0, 19.0));
    panel(ui, square, 5, if *checked { edge } else { FIELD }, edge);
    if *checked {
        ui.painter().add(Shape::line(vec![c + vec2(-5.0, 0.0), c + vec2(-1.5, 3.5), c + vec2(5.0, -4.0)], Stroke::new(2.2_f32, ON_ACCENT)));
    }
    let left = pos2(rect.left() + 38.0, y);
    ui.painter().text(left, Align2::LEFT_CENTER, text, FontId::proportional(15.0), if enabled { TEXT } else { MUTED });
    if !hint.is_empty() {
        ui.painter().text(left + vec2(0.0, 21.0), Align2::LEFT_CENTER, hint, FontId::proportional(13.0), MUTED);
    }
}

pub fn input(ui: &mut Ui, rect: Rect, value: &mut dyn egui::TextBuffer, hint: &str, enabled: bool) -> Response {
    ui.painter().rect_filled(rect, 8, FIELD);
    let mut field = ui.new_child(UiBuilder::new().id_salt(hint).max_rect(rect));
    let edit = egui::TextEdit::singleline(value).frame(false).id(field.id()).margin(egui::Margin::symmetric(10, 0))
        .min_size(rect.size()).desired_width(f32::INFINITY).vertical_align(Align::Center)
        .hint_text(egui::RichText::new(hint).color(MUTED)).font(FontId::proportional(14.0));
    if !enabled {
        field.disable();
    }
    let output = edit.show(&mut field);
    let resp = output.response;
    let stroke = if resp.is_pointer_button_down_on() { ACCENT } else if resp.hovered() { MUTED } else { BORDER };
    ui.painter().rect_stroke(rect, 8, Stroke::new(1.0_f32, stroke), StrokeKind::Inside);
    if resp.has_focus() {
        ring(ui, rect, 8);
    } else if output.galley.size().x > resp.rect.width() {
        // Show the omission at rest. The editor scrolls to the caret on focus.
        let text = value.as_str();
        ui.painter().rect_filled(resp.rect.expand2(vec2(1.0, -1.0)), 0, FIELD);
        line(ui, resp.rect, text, 14.0, if enabled { TEXT } else { MUTED });
        return resp.on_hover_text(if text.chars().count() > 240 { crate::i18n::tr("可选中并复制完整内容") } else { text });
    }
    resp
}
