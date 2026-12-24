//! "Encontrar" — guided 3-step value hunt.

use crate::app::{App, SHOW_RESULTS, thousands};
use crate::worker::Purpose;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_engine::Request;
use std::time::Duration;

impl App {
    pub fn page_find(&mut self, ui: &mut egui::Ui) {
        let busy = self.worker.in_flight(Purpose::Hunt);
        let step = if !self.hunt.active {
            0
        } else if self.hunt.count > SHOW_RESULTS {
            1
        } else {
            2
        };
        widgets::section_title(ui, icons::SEARCH, "Encontrar um valor", "Dinheiro, vida, munição… o MeMetic descobre onde o jogo guarda.");
        widgets::stepper(ui, &["Valor", "Refinar", "Editar"], step);
        ui.add_space(12.0);

        if !self.hunt.active {
            widgets::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Que número você vê no jogo?").size(17.0).strong());
                ui.label(RichText::new("Valores arredondados funcionam. Ex.: 640, 99,5").color(MUTED));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let (r, enter) = widgets::big_input(ui, &mut self.find_input, "640", 220.0, 24.0);
                    if self.find_input.is_empty() && !busy {
                        r.request_focus();
                    }
                    let go = widgets::primary(ui, format!("{} Procurar", icons::SEARCH), !busy && !self.find_input.trim().is_empty()).clicked()
                        || (enter && !self.find_input.trim().is_empty());
                    if go && !busy {
                        self.send(Purpose::Hunt, Request::HuntStart { value: Some(self.find_input.trim().to_owned()) });
                    }
                    if busy {
                        ui.spinner();
                        ui.label(RichText::new("Procurando na memória do jogo…").color(MUTED));
                    }
                });
                ui.add_space(4.0);
                if ui
                    .add_enabled(!busy, egui::Link::new("Não sei o número (procurar pelo que muda)"))
                    .on_hover_text("Para barras de vida sem número, por exemplo. Depois você diz se aumentou ou diminuiu.")
                    .clicked()
                {
                    self.send(Purpose::Hunt, Request::HuntStart { value: None });
                }
            });
            return;
        }

        // Status: how many candidates, how we got here.
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(thousands(self.hunt.count)).size(32.0).strong().color(if self.hunt.count == 0 { ERROR } else { PRIMARY }));
                ui.vertical(|ui| {
                    ui.label(RichText::new(if self.hunt.count == 1 { "lugar possível" } else { "lugares possíveis" }).strong());
                    ui.label(RichText::new(format!("buscando {}", self.hunt.strategy)).small().color(MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::secondary(ui, format!("{} Recomeçar", icons::RESTART)).clicked() {
                        self.send(Purpose::Hunt, Request::HuntReset);
                        self.find_input.clear();
                        self.cand_input.clear();
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                // First step, "…", and the last few: the history stays on one line.
                let steps = &self.hunt.steps;
                let shown: Vec<Option<&String>> = if steps.len() > 7 {
                    std::iter::once(Some(&steps[0])).chain(std::iter::once(None)).chain(steps[steps.len() - 5..].iter().map(Some)).collect()
                } else {
                    steps.iter().map(Some).collect()
                };
                for (i, s) in shown.into_iter().enumerate() {
                    if i > 0 {
                        ui.label(RichText::new(icons::CARET).color(MUTED));
                    }
                    match s {
                        Some(s) => widgets::chip(ui, step_label(s), MUTED),
                        None => widgets::chip(ui, format!("… {} passos", steps.len() - 6), MUTED),
                    };
                }
            });
        });
        ui.add_space(8.0);

        // Refine.
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Mude o valor no jogo e diga o que aconteceu").size(16.0).strong());
            ui.label(RichText::new("Gaste, ganhe, leve dano… depois volte aqui.").color(MUTED));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let (_, enter) = widgets::big_input(ui, &mut self.refine_input, "novo valor", 160.0, 20.0);
                let v = self.refine_input.trim().to_owned();
                if (widgets::primary(ui, "Aplicar", !busy && !v.is_empty()).clicked() || enter) && !v.is_empty() && !busy {
                    self.send(Purpose::Hunt, Request::HuntRefine { how: v });
                }
                ui.add_space(8.0);
                for (icon, label, how, tip) in [
                    (icons::UP, "Aumentou", "increased", "O valor subiu"),
                    (icons::DOWN, "Diminuiu", "decreased", "O valor desceu"),
                    (icons::UPDOWN, "Mudou", "changed", "Mudou, não sei para quanto"),
                    (icons::EQUALS, "Não mudou", "unchanged", "Continua igual (elimina coisas que mudam sozinhas)"),
                ] {
                    if ui.add_enabled(!busy, egui::Button::new(format!("{icon} {label}")).min_size(egui::vec2(0.0, 32.0))).on_hover_text(tip).clicked() {
                        self.send(Purpose::Hunt, Request::HuntRefine { how: how.into() });
                    }
                }
                if busy {
                    ui.spinner();
                }
            });
        });
        ui.add_space(8.0);

        if self.hunt.count == 0 {
            widgets::empty_state(
                ui,
                icons::WARNING,
                "Nada encontrado",
                "O número pode estar guardado de outro jeito. Recomece, ou use \"Não sei o número\".",
            );
            return;
        }
        if self.hunt.count > SHOW_RESULTS {
            ui.label(RichText::new(format!("Os resultados aparecem quando sobrarem {SHOW_RESULTS} ou menos.")).color(MUTED));
            return;
        }
        if self.hunt.count <= 3 {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::SPARKLE).size(20.0).color(ACCENT));
                ui.label(RichText::new("Encontrado! Mude o valor ou congele.").size(16.0).strong().color(ACCENT));
            });
        }
        let rows = self.hunt.rows.clone();
        for c in rows {
            let flashing = self.flash.get(&c.id).is_some_and(|t| t.elapsed() < Duration::from_millis(900));
            let frame = if flashing { widgets::card_highlight(SUCCESS) } else { widgets::card() };
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(260.0);
                        ui.label(RichText::new(&c.value).size(24.0).monospace().strong());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&c.label).color(MUTED)).on_hover_text(c.address.map(|a| format!("{a:#x}")).unwrap_or_default());
                            widgets::chip(ui, &c.kind, MUTED);
                        });
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::secondary(ui, format!("{} Salvar", icons::STAR)).on_hover_text("Guardar em Meus cheats").clicked() {
                            self.send(Purpose::HuntAction, Request::HuntSave { id: c.id.clone(), name: None });
                        }
                        let freeze = egui::Button::new(RichText::new(format!("{} Congelar", icons::FROZEN)).color(FROZEN)).min_size(egui::vec2(0.0, 32.0));
                        if ui.add(freeze).on_hover_text("Trava o valor (o novo valor, se digitado, senão o atual)").clicked() {
                            let v = self.cand_input.get(&c.id).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                            self.send(Purpose::HuntAction, Request::HuntFreeze { id: c.id.clone(), value: v });
                        }
                        let input = self.cand_input.entry(c.id.clone()).or_default();
                        let apply = ui.add_enabled(!input.trim().is_empty(), egui::Button::new(icons::CHECK).min_size(egui::vec2(32.0, 32.0)));
                        let (_, enter) = widgets::big_input(ui, input, "novo valor", 130.0, 16.0);
                        let v = input.trim().to_owned();
                        if (apply.clicked() || enter) && !v.is_empty() {
                            input.clear();
                            self.send(Purpose::HuntAction, Request::HuntSet { id: c.id.clone(), value: v });
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
    }
}

fn step_label(s: &str) -> String {
    match s {
        "increased" => format!("{} aumentou", icons::UP),
        "decreased" => format!("{} diminuiu", icons::DOWN),
        "changed" => format!("{} mudou", icons::UPDOWN),
        "unchanged" => format!("{} não mudou", icons::EQUALS),
        "?" => "desconhecido".into(),
        n => n.to_owned(),
    }
}
