//! Transient notifications in the top-right corner.

use crate::{icons, theme::*};
use eframe::egui::{self, Align2, CornerRadius, Frame, Margin, RichText, Stroke};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Info,
    Success,
    Warning,
    Error,
}

struct Toast {
    kind: Kind,
    text: String,
    born: Instant,
}

#[derive(Default)]
pub struct Toasts {
    items: Vec<Toast>,
}

impl Toasts {
    pub fn push(&mut self, kind: Kind, text: impl Into<String>) {
        let text = text.into();
        // Same message twice in a row: refresh instead of stacking.
        self.items.retain(|t| t.text != text);
        self.items.push(Toast { kind, text, born: Instant::now() });
        if self.items.len() > 5 {
            self.items.remove(0);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        self.items.retain(|t| t.born.elapsed() < Duration::from_secs(if matches!(t.kind, Kind::Error | Kind::Warning) { 8 } else { 4 }));
        if self.items.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let mut dismiss = None;
        egui::Area::new(egui::Id::unique("toasts")).anchor(Align2::RIGHT_TOP, egui::vec2(-16.0, 56.0)).interactable(true).show(ctx, |ui| {
            ui.set_max_width(380.0);
            for (i, t) in self.items.iter().enumerate().rev() {
                let (icon, color) = match t.kind {
                    Kind::Info => (icons::INFO, PRIMARY),
                    Kind::Success => (icons::CHECK, SUCCESS),
                    Kind::Error => (icons::ERROR, ERROR),
                    Kind::Warning => (icons::WARNING, ACCENT),
                };
                let r = Frame::new()
                    .fill(RAISED)
                    .stroke(Stroke::new(1.0, color.gamma_multiply(0.7)))
                    .corner_radius(CornerRadius::same(RADIUS))
                    .inner_margin(Margin::symmetric(12, 10))
                    .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: egui::Color32::from_black_alpha(120) })
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(icon).color(color).size(16.0));
                            ui.label(&t.text);
                        });
                    })
                    .response
                    .interact(egui::Sense::click());
                if r.clicked() {
                    dismiss = Some(i);
                }
                ui.add_space(6.0);
            }
        });
        if let Some(i) = dismiss {
            self.items.remove(i);
        }
    }
}
