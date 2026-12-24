//! "Quem altera" — which game instructions write a value (hardware watchpoint).

use crate::app::App;
use crate::worker::Purpose;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_engine::Request;

impl App {
    pub fn start_watch(&mut self, addr: String, ty: &'static str) {
        self.watch_target = addr.clone();
        self.watch_type = ty;
        self.send(Purpose::Watch, Request::WatchStart { addr, ty: ty.into(), access: self.watch_access });
        self.page = crate::app::Page::Watch;
    }

    pub fn page_watch(&mut self, ui: &mut egui::Ui) {
        widgets::section_title(
            ui,
            icons::EYE,
            "Quem altera",
            "O processador avisa cada instrução do jogo que mexe no valor, sem pausar o jogo.",
        );
        if !self.watch.active {
            widgets::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    widgets::big_input(ui, &mut self.watch_target, "endereço (ex.: 7F12A0C4)", 220.0, 15.0);
                    crate::pages::tools::type_combo(ui, "watch_ty", &mut self.watch_type);
                    widgets::toggle(ui, &mut self.watch_access, PRIMARY);
                    ui.label("também leituras");
                    let ok = !self.watch_target.trim().is_empty();
                    if widgets::primary(ui, format!("{} Vigiar", icons::EYE), ok).clicked() {
                        let a = self.watch_target.trim().to_owned();
                        self.start_watch(a, self.watch_type);
                    }
                });
                ui.label(RichText::new("Dica: em Meus cheats, use ⋮ → O que altera este valor?").small().color(MUTED));
            });
            return;
        }
        let v = self.watch.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new(if v.writes_only { "Escritas em" } else { "Acessos a" }).color(MUTED));
            ui.label(RichText::new(&v.location).monospace().strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::secondary(ui, format!("{} Parar", icons::CLOSE)).clicked() {
                    self.send(Purpose::Watch, Request::WatchStop);
                    self.watch.active = false;
                }
            });
        });
        ui.add_space(6.0);
        if v.rows.is_empty() {
            widgets::empty_state(ui, icons::EYE, "Vigiando…", "Agora mude o valor no jogo (gaste, leve dano…). As instruções aparecem aqui.");
            return;
        }
        for r in &v.rows {
            let frame = if r.disabled { widgets::card_highlight(FROZEN) } else { widgets::card() };
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(90.0);
                        ui.label(RichText::new(format!("{}×", r.count)).size(20.0).monospace().strong());
                        ui.label(RichText::new("vezes").small().color(MUTED));
                    });
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&r.instruction).monospace().size(15.0));
                        ui.label(RichText::new(&r.location).small().monospace().color(MUTED));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if r.disabled {
                            if widgets::secondary(ui, format!("{} Restaurar", icons::UNDO)).clicked() {
                                self.send(Purpose::Watch, Request::WatchPatch { address: r.address, disable: false });
                            }
                            widgets::chip(ui, "desativada", FROZEN);
                        } else if r.length > 0
                            && widgets::secondary(ui, format!("{} Desativar", icons::CLOSE))
                                .on_hover_text(
                                    "Troca a instrução por NOPs: o jogo deixa de alterar o valor por este caminho.\n\
                                     Atenção: o mesmo código pode servir a inimigos ou outros objetos. \
                                     \"Desfazer alterações\" em Meus cheats restaura.",
                                )
                                .clicked()
                        {
                            self.send(Purpose::Watch, Request::WatchPatch { address: r.address, disable: true });
                        }
                        if ui.small_button(icons::COPY).on_hover_text("Copiar endereço").clicked() {
                            ui.ctx().copy_text(format!("{:X}", r.address));
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
    }
}
