//! "Avançado": manual scan, scan options, Steam and connection tools.

use crate::app::{App, thousands};
use crate::pages::tools::type_combo;
use crate::worker::Purpose;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_engine::Request;

const OPS: [(&str, &str, usize); 11] = [
    ("Valor exato", "=", 1),
    ("Diferente de", "!=", 1),
    ("Maior que", ">", 1),
    ("Menor que", "<", 1),
    ("Entre", "between", 2),
    ("Desconhecido", "unknown", 0),
    ("Aumentou", "inc", 0),
    ("Diminuiu", "dec", 0),
    ("Aumentou em", "inc+", 1),
    ("Diminuiu em", "dec-", 1),
    ("Mudou", "changed", 0),
];

impl App {
    pub fn page_advanced(&mut self, ui: &mut egui::Ui) {
        widgets::section_title(ui, icons::SETTINGS, "Avançado", "Busca manual clássica, Steam, opções e conexão.");

        egui::CollapsingHeader::new(RichText::new(format!("{} Jogos da Steam", icons::GAME)).strong()).default_open(true).show(ui, |ui| {
            self.steam_section(ui);
        });

        egui::CollapsingHeader::new(RichText::new(format!("{} Busca manual", icons::SEARCH)).strong()).default_open(false).show(ui, |ui| {
            let first = self.man_total.is_none();
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(first, |ui| type_combo(ui, "man_ty", &mut self.man_type));
                egui::ComboBox::from_id_salt("man_op").width(150.0).selected_text(OPS[self.man_op].0).show_ui(ui, |ui| {
                    for (i, (label, op, _)) in OPS.iter().enumerate() {
                        let allowed = if first { !matches!(*op, "inc" | "dec" | "inc+" | "dec-" | "changed") } else { *op != "unknown" };
                        if allowed {
                            ui.selectable_value(&mut self.man_op, i, *label);
                        }
                    }
                });
                let (_, op, n) = OPS[self.man_op];
                if n >= 1 {
                    widgets::big_input(ui, &mut self.man_v1, "valor", 120.0, 14.5);
                }
                if n == 2 {
                    ui.label("e");
                    widgets::big_input(ui, &mut self.man_v2, "valor", 120.0, 14.5);
                }
                let mut words = vec![op.to_owned()];
                if n >= 1 {
                    words.push(self.man_v1.trim().to_owned());
                }
                if n == 2 {
                    words.push(self.man_v2.trim().to_owned());
                }
                let busy = self.worker.in_flight(Purpose::Manual);
                if first {
                    if widgets::primary(ui, "Primeira busca", !busy).clicked() {
                        let mut args = vec![self.man_type.to_owned()];
                        args.extend(words);
                        self.send(Purpose::Manual, Request::Scan { args });
                    }
                } else {
                    if widgets::primary(ui, "Próxima busca", !busy).clicked() {
                        self.send(Purpose::Manual, Request::Next { args: words });
                    }
                    if widgets::secondary(ui, "Desfazer").clicked() {
                        self.send(Purpose::ManualResults, Request::Undo);
                        self.send(Purpose::ManualResults, Request::Results { offset: 0, limit: 200 });
                    }
                    if widgets::secondary(ui, "Nova").clicked() {
                        self.send(Purpose::Other, Request::Reset);
                        self.man_total = None;
                        self.man_rows.clear();
                        self.man_info.clear();
                    }
                }
                if busy {
                    ui.spinner();
                }
            });
            if let Some(n) = self.man_total {
                ui.label(RichText::new(format!("{} resultados · {}", thousands(n), self.man_info)).color(MUTED));
            }
            for r in self.man_rows.clone() {
                ui.horizontal(|ui| {
                    if ui.small_button(icons::STAR).on_hover_text("Salvar em Meus cheats").clicked() {
                        self.send(Purpose::TableAction, Request::TableAdd { addr: format!("{:X}", r.address), ty: self.man_type.into(), description: None });
                    }
                    ui.label(RichText::new(format!("{:X}", r.address)).monospace());
                    ui.label(RichText::new(&r.location).color(MUTED));
                    ui.label(RichText::new(format!("{} → {}", r.previous, r.current.as_deref().unwrap_or("??"))).monospace());
                });
            }
        });

        egui::CollapsingHeader::new(RichText::new(format!("{} Opções de busca", icons::SETTINGS)).strong()).show(ui, |ui| {
            if let Some(o) = self.opts.clone() {
                ui.horizontal(|ui| {
                    let mut noise = o.noise_filter;
                    if widgets::toggle(ui, &mut noise, PRIMARY).changed() {
                        self.send(Purpose::Options, Request::ScanOpt { key: Some("noise".into()), value: Some(if noise { "on" } else { "off" }.into()) });
                    }
                    ui.label("Ignorar memória interna do Wine/Proton (mais rápido, menos resultados falsos)");
                });
                ui.horizontal(|ui| {
                    ui.label("Formato dos números do motor:");
                    let mut enc = o.encoding.clone();
                    egui::ComboBox::from_id_salt("enc").selected_text(&enc).show_ui(ui, |ui| {
                        for e in ["plain", "smi", "smi64", "godot", "gamemaker", "lua54", "lua53"] {
                            ui.selectable_value(&mut enc, e.to_owned(), e);
                        }
                    });
                    if enc != o.encoding {
                        self.send(Purpose::Options, Request::ScanOpt { key: Some("encoding".into()), value: Some(enc) });
                    }
                });
                ui.label(RichText::new("O formato é escolhido automaticamente quando o motor do jogo é reconhecido.").small().color(MUTED));
            }
        });

        egui::CollapsingHeader::new(RichText::new(format!("{} Conexão", icons::PLUG)).strong()).show(ui, |ui| {
            ui.horizontal(|ui| {
                widgets::big_input(ui, &mut self.attach_pid, "PID ou nome do processo", 220.0, 14.5);
                if widgets::secondary(ui, "Conectar").clicked() && !self.attach_pid.trim().is_empty() {
                    self.send(Purpose::Attach, Request::Attach { target: self.attach_pid.trim().to_owned() });
                }
            });
            ui.horizontal(|ui| {
                widgets::big_input(ui, &mut self.spawn_cmd, "comando para iniciar (ex.: wine Jogo.exe)", 320.0, 14.5);
                if widgets::secondary(ui, "Iniciar e conectar").clicked() {
                    let argv: Vec<String> = self.spawn_cmd.split_whitespace().map(str::to_owned).collect();
                    if !argv.is_empty() {
                        self.send(Purpose::Attach, Request::Spawn { argv });
                    }
                }
            });
            if self.attached().is_some() && widgets::secondary(ui, "Desconectar").clicked() {
                self.send(Purpose::Other, Request::Detach);
                self.hunt = Default::default();
            }
            ui.label(RichText::new(format!("Sessão: {}", self.connection)).small().color(MUTED));
        });
    }
}
