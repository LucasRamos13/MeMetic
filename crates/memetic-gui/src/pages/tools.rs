//! Ponteiros, Scripts, Lua and Atividade.

use crate::app::App;
use crate::dialogs::DialogPurpose;
use crate::toast::Kind;
use crate::worker::Purpose;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_engine::Request;

pub const TYPES: [&str; 10] = ["i32", "f32", "f64", "i64", "i16", "i8", "u32", "u64", "u16", "u8"];

/// Table type name → static str for combo boxes.
pub fn static_type(t: &str) -> &'static str {
    TYPES.iter().find(|x| **x == t).copied().unwrap_or("i32")
}

pub fn type_combo(ui: &mut egui::Ui, id: &str, ty: &mut &'static str) {
    egui::ComboBox::from_id_salt(id).width(70.0).selected_text(*ty).show_ui(ui, |ui| {
        for t in TYPES {
            ui.selectable_value(ty, t, t);
        }
    });
}

impl App {
    pub fn page_pointers(&mut self, ui: &mut egui::Ui) {
        widgets::section_title(
            ui,
            icons::POINTER,
            "Ponteiros",
            "Quando o endereço muda a cada vez que o jogo abre, um ponteiro leva até ele de novo.",
        );
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("1. Procure caminhos até o valor").strong());
            ui.horizontal_wrapped(|ui| {
                widgets::big_input(ui, &mut self.ptr_target, "endereço (ex.: 7F12A0C4)", 220.0, 15.0);
                type_combo(ui, "ptr_ty", &mut self.ptr_type);
                ui.label("profundidade");
                ui.add(egui::DragValue::new(&mut self.ptr_depth).range(1..=8));
                ui.label("distância máx. (hex)");
                widgets::big_input(ui, &mut self.ptr_maxoff, "1000", 70.0, 14.5);
                let busy = self.worker.in_flight(Purpose::Pointers);
                if widgets::primary(ui, format!("{} Procurar ponteiros", icons::SEARCH), !busy && !self.ptr_target.trim().is_empty()).clicked() {
                    let max_offset = u64::from_str_radix(self.ptr_maxoff.trim().trim_start_matches("0x"), 16).ok();
                    self.ptr_info = "procurando…".into();
                    self.send(
                        Purpose::Pointers,
                        Request::PtrScan { addr: self.ptr_target.trim().to_owned(), max_depth: Some(self.ptr_depth), max_offset },
                    );
                }
                if busy {
                    ui.spinner();
                }
            });
            ui.label(RichText::new("Dica: em Meus cheats, use ⋮ → Procurar ponteiros.").small().color(MUTED));
        });
        ui.add_space(8.0);
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("2. Reinicie o jogo, ache o valor de novo e filtre").strong());
            ui.horizontal(|ui| {
                widgets::big_input(ui, &mut self.ptr_rescan, "novo endereço do valor", 220.0, 15.0);
                if widgets::secondary(ui, format!("{} Manter só os que funcionam", icons::CHECK)).clicked() && !self.ptr_rescan.trim().is_empty() {
                    self.send(Purpose::Pointers, Request::PtrRescan { addr: self.ptr_rescan.trim().to_owned() });
                }
            });
        });
        ui.add_space(8.0);
        if !self.ptr_info.is_empty() {
            ui.label(RichText::new(&self.ptr_info).color(MUTED));
        }
        for r in self.ptr_rows.clone() {
            ui.horizontal(|ui| {
                if widgets::secondary(ui, format!("{} Salvar", icons::STAR)).clicked() {
                    self.send(
                        Purpose::TableAction,
                        Request::TableAdd { addr: r.expression.clone(), ty: self.ptr_type.into(), description: Some("Ponteiro".into()) },
                    );
                }
                ui.label(RichText::new(&r.expression).monospace());
                ui.label(RichText::new(r.address.map_or("??".into(), |a| format!("→ {a:#x}"))).small().color(MUTED));
            });
        }
        if self.ptr_total > self.ptr_rows.len() && widgets::secondary(ui, "Mostrar mais").clicked() {
            self.send(Purpose::Pointers, Request::PtrResults { offset: 0, limit: self.ptr_rows.len() + 100 });
        }
    }

    pub fn page_scripts(&mut self, ui: &mut egui::Ui) {
        widgets::section_title(ui, icons::CODE, "Scripts", "Scripts Auto Assembler alteram o código do jogo.");
        ui.horizontal(|ui| {
            if widgets::secondary(ui, format!("{} Adicionar script…", icons::IMPORT)).clicked() {
                self.open_dialog(DialogPurpose::AddScript);
            }
            if widgets::secondary(ui, format!("{} Executar script Lua da tabela", icons::PLAY))
                .on_hover_text("Tabelas baixadas podem ter código Lua. Ele roda isolado (sem acesso a arquivos), mas só execute se confiar na tabela.")
                .clicked()
            {
                self.send(Purpose::Lua, Request::TableLua);
                self.page = crate::app::Page::Lua;
            }
        });
        ui.add_space(8.0);
        if self.scripts.is_empty() {
            widgets::empty_state(ui, icons::CODE, "Nenhum script", "Abra uma tabela .CT em Meus cheats, ou adicione um arquivo de script.");
        } else {
            self.script_list(ui);
        }
    }

    pub fn page_lua(&mut self, ui: &mut egui::Ui) {
        widgets::section_title(ui, icons::TERMINAL, "Lua", "Automatize com Lua: readInteger, writeFloat, getAddress, AOBScan…");
        ui.horizontal(|ui| {
            let run = widgets::primary(ui, format!("{} Executar  (Ctrl+Enter)", icons::PLAY), true).clicked()
                || ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter));
            if run {
                self.lua_output.push(format!("» executando ({} linhas)", self.lua_code.lines().count()));
                self.send(Purpose::Lua, Request::Lua { code: self.lua_code.clone() });
            }
            if widgets::secondary(ui, "Limpar saída").clicked() {
                self.lua_output.clear();
            }
        });
        ui.columns(2, |cols| {
            widgets::card().show(&mut cols[0], |ui| {
                ui.add(egui::TextEdit::multiline(&mut self.lua_code).code_editor().desired_rows(22).desired_width(f32::INFINITY));
            });
            widgets::card().show(&mut cols[1], |ui| {
                ui.set_min_height(380.0);
                ui.label(RichText::new("Saída").small().strong().color(MUTED));
                egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                    for l in &self.lua_output {
                        ui.label(RichText::new(l).monospace());
                    }
                });
            });
        });
    }

    pub fn page_activity(&mut self, ui: &mut egui::Ui) {
        widgets::section_title(ui, icons::HISTORY, "Atividade", "Tudo o que aconteceu nesta sessão.");
        if self.log.is_empty() {
            widgets::empty_state(ui, icons::HISTORY, "Nada ainda", "");
        }
        let now = std::time::Instant::now();
        for (t, kind, msg) in &self.log {
            ui.horizontal(|ui| {
                let (icon, color) = match kind {
                    Kind::Error => (icons::ERROR, ERROR),
                    Kind::Warning => (icons::WARNING, ACCENT),
                    Kind::Success => (icons::CHECK, SUCCESS),
                    Kind::Info => (icons::INFO, MUTED),
                };
                ui.label(RichText::new(icon).color(color));
                ui.label(RichText::new(format!("há {}s", now.duration_since(*t).as_secs())).small().color(MUTED));
                ui.label(msg);
            });
        }
    }
}
