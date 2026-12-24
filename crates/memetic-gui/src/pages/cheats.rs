//! "Meus cheats" — the table as cards with freeze switches.

use crate::app::{App, HotkeyDraft, Page};
use crate::dialogs::DialogPurpose;
use crate::worker::Purpose;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_engine::Request;

impl App {
    pub fn page_cheats(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            widgets::section_title(ui, icons::CHEATS, "Meus cheats", "Congele, edite e crie atalhos. Salve para usar de novo depois.");
        });
        ui.horizontal(|ui| {
            if widgets::secondary(ui, format!("{} Abrir…", icons::OPEN)).on_hover_text("Tabela do MeMetic (.mmt) ou tabela .CT").clicked() {
                self.open_dialog(DialogPurpose::OpenTable);
            }
            if widgets::secondary(ui, format!("{} Salvar…", icons::SAVE)).clicked() {
                self.open_dialog(DialogPurpose::SaveTable);
            }
            if let Some(p) = &self.table_path {
                ui.label(RichText::new(p.rsplit('/').next().unwrap_or(p)).small().color(MUTED));
            }
            if let Some(profile) = self.status.as_ref().and_then(|s| s.profile.clone()) {
                ui.label(RichText::new(format!("{} Salvo automaticamente para este jogo", icons::CHECK)).small().color(MUTED)).on_hover_text(format!(
                    "Seus cheats voltam sozinhos quando você abrir este jogo de novo.\nCheats de endereços temporários (achados pela busca) valem só até fechar o jogo.\n\n{profile}"
                ));
            }
            let changes = self.status.as_ref().map_or(0, |s| s.changes);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui
                    .add_enabled(changes > 0, egui::Button::new(RichText::new(format!("{} Desfazer alterações ({changes})", icons::UNDO))).min_size(egui::vec2(0.0, 32.0)))
                    .on_hover_text("Devolve o jogo ao estado original: descongela tudo, desliga scripts e restaura cada valor que o MeMetic mudou.")
                    .on_disabled_hover_text("Nenhuma alteração feita neste jogo ainda.");
                if r.clicked() {
                    self.confirm_revert = true;
                }
            });
        });
        ui.add_space(8.0);

        if self.table.is_empty() && self.scripts.is_empty() {
            widgets::empty_state(
                ui,
                icons::STAR,
                "Nenhum cheat ainda",
                "Use \"Encontrar\" para achar um valor e clique em Salvar ou Congelar. Ou abra uma tabela pronta.",
            );
            if ui.vertical_centered(|ui| widgets::primary(ui, format!("{} Encontrar um valor", icons::SEARCH), true)).inner.clicked() {
                self.page = Page::Find;
            }
            return;
        }

        let rows = self.table.clone();
        let mut last_group: Option<String> = None;
        for (i, row) in rows.iter().enumerate() {
            if row.group != last_group {
                if let Some(g) = &row.group {
                    ui.add_space(6.0);
                    ui.label(RichText::new(g.to_uppercase()).small().strong().color(MUTED));
                }
                last_group = row.group.clone();
            }
            let frame = if row.frozen { widgets::card_highlight(FROZEN) } else { widgets::card() };
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let mut frozen = row.frozen;
                    if widgets::toggle(ui, &mut frozen, FROZEN).on_hover_text("Congelar: o jogo não consegue mudar este valor").changed() {
                        let req = if frozen { Request::TableFreeze { index: i, value: None } } else { Request::TableUnfreeze { index: i } };
                        self.send(Purpose::TableAction, req);
                    }
                    ui.add_space(4.0);
                    // Name (click to rename).
                    ui.vertical(|ui| {
                        ui.set_width(230.0);
                        match &mut self.renaming {
                            Some((idx, text)) if *idx == i => {
                                let (r, enter) = widgets::big_input(ui, text, "nome", 220.0, 15.0);
                                r.request_focus();
                                if enter || r.lost_focus() {
                                    let d = text.clone();
                                    self.renaming = None;
                                    if !d.trim().is_empty() && d != row.description {
                                        self.send(Purpose::TableAction, Request::TableRename { index: i, description: d });
                                    }
                                }
                            }
                            _ => {
                                let r = ui.add(egui::Label::new(RichText::new(&row.description).size(15.0).strong()).sense(egui::Sense::click()));
                                if r.on_hover_text("Clique para renomear").clicked() {
                                    self.renaming = Some((i, row.description.clone()));
                                }
                            }
                        }
                        ui.horizontal(|ui| {
                            if row.session_only {
                                widgets::chip(ui, "só nesta sessão", MUTED).on_hover_text(format!(
                                    "Endereço achado pela busca: vale até fechar o jogo.\n{}",
                                    row.address.map(|a| format!("{a:#x}")).unwrap_or_default()
                                ));
                                if !row.expression.starts_with('[')
                                    && ui
                                        .add(egui::Button::new(RichText::new(format!("{} Tornar permanente", icons::STAR)).small().color(PRIMARY)).frame(false))
                                        .on_hover_text("Procura caminhos na memória do jogo até este valor, para o cheat funcionar toda vez que o jogo abrir. Leva alguns segundos.")
                                        .clicked()
                                {
                                    self.note(crate::toast::Kind::Info, format!("Procurando caminhos permanentes para \"{}\"…", row.description));
                                    self.send(Purpose::TableAction, Request::TablePermanent { index: i });
                                }
                            }
                            if row.locating {
                                widgets::chip(ui, "localizando…", ACCENT).on_hover_text(
                                    "O jogo acabou de abrir: o MeMetic está confirmando onde o valor está agora. Nada é alterado até confirmar.",
                                );
                            }
                            if !row.session_only {
                                ui.add(egui::Label::new(RichText::new(&row.expression).small().monospace().color(MUTED)).truncate())
                                    .on_hover_text(format!("{}\n{}", row.expression, row.address.map(|a| format!("{a:#x}")).unwrap_or_default()));
                            }
                        });
                    });
                    // Live value.
                    ui.vertical(|ui| {
                        ui.set_width(170.0);
                        match (&row.value, &row.error) {
                            (Some(v), _) => {
                                ui.label(RichText::new(v).size(22.0).monospace().strong().color(if row.frozen { FROZEN } else { TEXT }));
                            }
                            (None, Some(e)) => {
                                ui.label(RichText::new(format!("{} indisponível", icons::WARNING)).color(ACCENT)).on_hover_text(e);
                            }
                            _ => {
                                ui.label(RichText::new("—").color(MUTED));
                            }
                        }
                        let kind = if row.ty.starts_with('f') { "decimal" } else { "inteiro" };
                        ui.label(RichText::new(kind).small().color(MUTED)).on_hover_text(format!("tipo técnico: {}", row.ty));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.menu_button(RichText::new(icons::MENU).size(16.0), |ui| {
                            if ui.button(format!("{} Renomear", icons::EDIT)).clicked() {
                                self.renaming = Some((i, row.description.clone()));
                                ui.close();
                            }
                            if ui.button(format!("{} Atalho…", icons::KEYBOARD)).clicked() {
                                self.hotkey_draft = Some(HotkeyDraft { entry: i, action: "toggle", keys: String::new(), value: String::new() });
                                ui.close();
                            }
                            if let Some(a) = row.address
                                && ui.button(format!("{} Copiar endereço", icons::COPY)).clicked()
                            {
                                ui.ctx().copy_text(format!("{a:X}"));
                                ui.close();
                            }
                            if ui.button(format!("{} O que altera este valor?", icons::EYE)).on_hover_text("Mostra as instruções do jogo que mudam este valor").clicked() {
                                if let Some(a) = row.address {
                                    self.start_watch(format!("{a:X}"), crate::pages::tools::static_type(&row.ty));
                                }
                                ui.close();
                            }
                            if ui.button(format!("{} Procurar ponteiros", icons::POINTER)).on_hover_text("Para achar este valor de novo depois de reiniciar o jogo").clicked() {
                                if let Some(a) = row.address {
                                    self.ptr_target = format!("{a:X}");
                                }
                                self.ptr_type = crate::pages::tools::static_type(&row.ty);
                                self.page = Page::Pointers;
                                ui.close();
                            }
                            ui.separator();
                            if ui.button(RichText::new(format!("{} Remover", icons::TRASH)).color(ERROR)).clicked() {
                                self.send(Purpose::TableAction, Request::TableDel { index: i });
                                ui.close();
                            }
                        });
                        // Hotkeys of this entry.
                        let keys: Vec<String> = self
                            .hotkeys
                            .iter()
                            .flat_map(|h| h.bindings.iter())
                            .filter(|b| b.entry == i)
                            .map(|b| b.keys.clone())
                            .collect();
                        let label = if keys.is_empty() { format!("{} Atalho", icons::KEYBOARD) } else { format!("{} {}", icons::KEYBOARD, keys.join(", ")) };
                        let color = if keys.is_empty() { MUTED } else { ACCENT };
                        if ui.add(egui::Button::new(RichText::new(label).color(color)).frame(false)).on_hover_text("Definir tecla de atalho").clicked() {
                            self.hotkey_draft = Some(HotkeyDraft { entry: i, action: "toggle", keys: String::new(), value: String::new() });
                        }
                        let input = &mut self.cheat_input[i];
                        let apply = ui.add_enabled(!input.trim().is_empty(), egui::Button::new(icons::CHECK).min_size(egui::vec2(32.0, 32.0)));
                        let (_, enter) = widgets::big_input(ui, input, "novo valor", 120.0, 15.0);
                        let v = input.trim().to_owned();
                        if (apply.clicked() || enter) && !v.is_empty() {
                            input.clear();
                            // A frozen cheat stays frozen at the new value.
                            let req = if row.frozen { Request::TableFreeze { index: i, value: Some(v) } } else { Request::TableSet { index: i, value: v } };
                            self.send(Purpose::TableAction, req);
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }

        if !self.scripts.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new("SCRIPTS DA TABELA").small().strong().color(MUTED));
            self.script_list(ui);
        }
    }

    /// Auto Assembler scripts with switches (shared by Cheats and Scripts pages).
    pub fn script_list(&mut self, ui: &mut egui::Ui) {
        for s in self.scripts.clone() {
            widgets::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let mut on = s.enabled;
                    if widgets::toggle(ui, &mut on, PRIMARY).changed() {
                        if on && !self.scripts_confirmed {
                            self.confirm_script = Some(s.index);
                        } else {
                            let req = if on { Request::ScriptEnable { index: s.index } } else { Request::ScriptDisable { index: s.index } };
                            self.send(Purpose::Scripts, req);
                        }
                    }
                    ui.vertical(|ui| {
                        let name = match &s.group {
                            Some(g) => format!("{g} / {}", s.description),
                            None => s.description.clone(),
                        };
                        ui.label(RichText::new(name).strong());
                        ui.label(RichText::new(format!("Auto Assembler · {} linhas", s.lines)).small().color(MUTED));
                    });
                });
            });
        }
    }
}
