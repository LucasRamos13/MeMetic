//! Small reusable components (docs/UX.md §6–7).

use crate::theme::*;
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, Response, RichText, Sense, Stroke, Ui, Vec2};

/// Animated on/off switch. `on_color`: track color when on.
pub fn toggle(ui: &mut Ui, on: &mut bool, on_color: Color32) -> Response {
    let size = Vec2::new(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, *on);
        let track = if *on { on_color } else { RAISED };
        let p = ui.painter();
        p.rect(rect, CornerRadius::same(11), track, Stroke::new(1.0, if *on { on_color } else { BORDER }), egui::StrokeKind::Inside);
        let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
        p.circle_filled(egui::pos2(x, rect.center().y), 8.0, if *on { BG } else { MUTED });
    }
    resp
}

pub fn card() -> Frame {
    Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(CornerRadius::same(RADIUS)).inner_margin(Margin::same(16))
}

pub fn card_highlight(color: Color32) -> Frame {
    card().stroke(Stroke::new(1.5, color))
}

/// Small rounded label.
pub fn chip(ui: &mut Ui, text: impl Into<String>, color: Color32) -> Response {
    Frame::new()
        .fill(color.gamma_multiply(0.15))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| ui.label(RichText::new(text.into()).size(12.0).color(color)))
        .response
}

pub fn primary(ui: &mut Ui, text: impl Into<String>, enabled: bool) -> Response {
    let b = egui::Button::new(RichText::new(text.into()).color(if enabled { BG } else { MUTED }).strong())
        .fill(if enabled { PRIMARY } else { RAISED })
        .min_size(Vec2::new(0.0, 34.0));
    ui.add_enabled(enabled, b)
}

pub fn secondary(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Button::new(text.into()).min_size(Vec2::new(0.0, 32.0)))
}

pub fn section_title(ui: &mut Ui, icon: &str, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(24.0).color(PRIMARY));
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(22.0).strong());
            if !subtitle.is_empty() {
                ui.label(RichText::new(subtitle).color(MUTED));
            }
        });
    });
    ui.add_space(8.0);
}

/// 1 → 2 → 3 progress indicator; `current` is 0-based.
pub fn stepper(ui: &mut Ui, steps: &[&str], current: usize) {
    ui.horizontal(|ui| {
        for (i, s) in steps.iter().enumerate() {
            let (fg, bg) = if i < current {
                (BG, SUCCESS)
            } else if i == current {
                (BG, PRIMARY)
            } else {
                (MUTED, RAISED)
            };
            let mark = if i < current { crate::icons::CHECK.to_owned() } else { (i + 1).to_string() };
            Frame::new().fill(bg).corner_radius(CornerRadius::same(12)).inner_margin(Margin::symmetric(8, 2)).show(ui, |ui| {
                ui.label(RichText::new(mark).color(fg).strong());
            });
            ui.label(RichText::new(*s).color(if i == current { TEXT } else { MUTED }).strong());
            if i + 1 < steps.len() {
                ui.label(RichText::new(crate::icons::CARET).color(MUTED));
            }
        }
    });
}

pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, body: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(32.0);
        ui.label(RichText::new(icon).size(42.0).color(MUTED));
        ui.label(RichText::new(title).size(17.0).strong());
        ui.label(RichText::new(body).color(MUTED));
        ui.add_space(16.0);
    });
}

/// Single-line input with large font; returns (response, enter_pressed).
pub fn big_input(ui: &mut Ui, text: &mut String, hint: &str, width: f32, size: f32) -> (Response, bool) {
    let r = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .font(egui::FontId::proportional(size))
            .desired_width(width)
            .margin(Margin::symmetric(10, 6)),
    );
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    (r, enter)
}
