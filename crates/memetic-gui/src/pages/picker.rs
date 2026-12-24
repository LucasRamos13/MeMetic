//! "Escolha o jogo" — probable games as cards.

use crate::app::App;
use crate::dialogs::DialogPurpose;
use crate::worker::Purpose;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_engine::Request;

impl App {
    pub fn page_picker(&mut self, ui: &mut egui::Ui) {
        widgets::section_title(ui, icons::GAME, "Escolha o jogo", "Os jogos abertos aparecem aqui. Clique em um para conectar.");
        ui.horizontal(|ui| {
            if widgets::primary(ui, format!("{} Abrir jogo…", icons::PLAY), true)
                .on_hover_text("Escolha o executável do jogo: o MeMetic abre e já conecta (sem precisar de senha)")
                .clicked()
            {
                self.open_dialog(DialogPurpose::OpenGame);
            }
            if widgets::secondary(ui, format!("{} Atualizar", icons::REFRESH)).clicked() {
                self.send(Purpose::Games, Request::Games { all: self.show_all });
            }
            ui.add_space(12.0);
            if widgets::toggle(ui, &mut self.show_all, PRIMARY).changed() {
                self.send(Purpose::Games, Request::Games { all: self.show_all });
            }
            ui.label("Mostrar todos os processos");
            if self.attached().is_some() && widgets::secondary(ui, "Voltar").clicked() {
                self.picker = false;
            }
        });
        if self.show_all {
            widgets::big_input(ui, &mut self.game_filter, "Filtrar por nome…", 320.0, 14.5);
        }
        ui.add_space(8.0);

        let filter = self.game_filter.to_ascii_lowercase();
        let games: Vec<_> = self
            .games
            .iter()
            .filter(|g| filter.is_empty() || g.name.to_ascii_lowercase().contains(&filter) || g.command.to_ascii_lowercase().contains(&filter))
            .cloned()
            .collect();
        if games.is_empty() {
            widgets::empty_state(
                ui,
                icons::GAME,
                "Nenhum jogo aberto encontrado",
                "Use \"Abrir jogo…\", ou ative o MeMetic num jogo da Steam abaixo e abra-o pela Steam.",
            );
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
            for g in &games {
                let current = self.attached().is_some_and(|a| a.pid == g.pid);
                let frame = if current { widgets::card_highlight(SUCCESS) } else { widgets::card() };
                let r = frame
                    .show(ui, |ui| {
                        ui.set_width(270.0);
                        ui.set_height(76.0);
                        ui.horizontal(|ui| {
                            let (icon, color) = if g.anticheat.is_some() {
                                (icons::SHIELD, ERROR)
                            } else if g.attachable {
                                (icons::GAME, PRIMARY)
                            } else {
                                (icons::LOCK, MUTED)
                            };
                            ui.label(RichText::new(icon).size(30.0).color(color));
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(RichText::new(&g.name).size(16.0).strong()).truncate());
                                ui.horizontal(|ui| {
                                    match (&g.engine, g.wine) {
                                        (Some(e), _) => {
                                            widgets::chip(ui, e, PRIMARY);
                                        }
                                        (None, true) => {
                                            widgets::chip(ui, "Wine/Proton", ACCENT);
                                        }
                                        _ => {}
                                    }
                                    if g.online {
                                        widgets::chip(ui, format!("{} online", icons::GLOBE), ACCENT)
                                            .on_hover_text("Este jogo está conectado à internet agora. Valores guardados no servidor podem voltar ao normal.");
                                    }
                                });
                                let (txt, c) = if g.anticheat.is_some() {
                                    ("protegido por anti-cheat", ERROR)
                                } else if current {
                                    ("conectado", SUCCESS)
                                } else if g.attachable {
                                    ("clique para conectar", PRIMARY)
                                } else {
                                    ("abra pelo MeMetic para conectar", MUTED)
                                };
                                ui.label(RichText::new(format!("{} MB · {txt}", g.memory_mb)).small().color(c));
                            });
                        });
                    })
                    .response
                    .interact(egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(&g.command);
                if r.clicked() {
                    if let Some(ac) = &g.anticheat {
                        self.note(
                            crate::toast::Kind::Error,
                            format!("{} {} usa {ac}. O MeMetic não se conecta a jogos com anti-cheat: ele é feito para jogos single-player.", icons::SHIELD, g.name),
                        );
                    } else if g.attachable {
                        self.send(Purpose::Attach, Request::Attach { target: g.pid.to_string() });
                    } else {
                        self.locked_help = Some(g.clone());
                    }
                }
            }
        });

        ui.add_space(16.0);
        egui::CollapsingHeader::new(RichText::new(format!("{} Jogos da Steam", icons::GAME)).size(16.0).strong())
            .default_open(true)
            .show(ui, |ui| self.steam_section(ui));
    }
}
