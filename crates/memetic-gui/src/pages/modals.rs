//! Dialog windows: locked game help, hotkey editor, script confirmation.

use crate::app::App;
use crate::dialogs::DialogPurpose;
use crate::worker::Purpose;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_engine::Request;

const ACTIONS: [(&str, &str); 6] = [
    ("toggle", "Liga/desliga o congelamento"),
    ("set", "Define um valor"),
    ("inc", "Aumenta"),
    ("dec", "Diminui"),
    ("freeze", "Congela"),
    ("unfreeze", "Descongela"),
];

impl App {
    pub fn modals(&mut self, ctx: &egui::Context) {
        if let Some(g) = self.locked_help.clone() {
            let mut close = false;
            egui::Modal::new(egui::Id::unique("locked")).show(ctx, |ui| {
                ui.set_max_width(520.0);
                ui.label(RichText::new(format!("{} Não dá para conectar a \"{}\" ainda", icons::LOCK, g.name)).size(17.0).strong());
                ui.add_space(4.0);
                ui.label("Por segurança, o Linux só deixa o MeMetic mexer em jogos que ele mesmo abriu.");
                ui.add_space(8.0);
                let steam = g.steam_app.map(|id| (id, self.steam_game(id)));
                match &steam {
                    Some((id, game)) => {
                        let on = game.as_ref().is_some_and(|s| memetic_os_linux::steam::uses_memetic(&s.launch_options));
                        if on {
                            ui.label(RichText::new(format!("{} O MeMetic já está ativado neste jogo da Steam.", icons::CHECK)).color(SUCCESS));
                            ui.label("Feche o jogo e abra de novo pela Steam: o MeMetic conecta sozinho.");
                        } else {
                            ui.label(RichText::new("Este jogo é da Steam.").strong());
                            ui.label("Ative o MeMetic nele (o MeMetic ajusta as opções de inicialização da Steam para você). Depois feche o jogo e abra de novo pela Steam.");
                            ui.add_space(4.0);
                            let current = game.as_ref().map(|s| s.launch_options.clone()).unwrap_or_default();
                            let line = crate::pages::steam::line_for(&current);
                            ui.label(RichText::new("Ou cole você mesmo em Propriedades → Opções de inicialização:").small().color(MUTED));
                            ui.horizontal(|ui| {
                                ui.add(egui::Label::new(RichText::new(&line).monospace().color(PRIMARY)).wrap());
                                if widgets::secondary(ui, format!("{} Copiar", icons::COPY)).clicked() {
                                    ui.ctx().copy_text(line.clone());
                                    self.toasts.push(crate::toast::Kind::Success, "Copiado");
                                }
                            });
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if !on && widgets::primary(ui, format!("{} Ativar MeMetic neste jogo", icons::GAME), !self.steam_busy()).clicked() {
                                let name = game.as_ref().map_or_else(|| g.name.clone(), |s| s.name.clone());
                                self.steam_toggle(*id, name, true);
                                close = true;
                            }
                            if widgets::secondary(ui, "Fechar").clicked() {
                                close = true;
                            }
                        });
                    }
                    None => {
                        ui.label(RichText::new("Feche o jogo e escolha uma opção:").strong());
                        ui.label(format!("{} Use \"Abrir jogo…\" e escolha o executável do jogo.", icons::PLAY));
                        ui.label(format!("{} Se for um jogo da Steam, ative o MeMetic nele na lista \"Jogos da Steam\" e abra pela Steam.", icons::GAME));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if widgets::primary(ui, format!("{} Abrir jogo…", icons::PLAY), true).clicked() {
                                self.open_dialog(DialogPurpose::OpenGame);
                                close = true;
                            }
                            if widgets::secondary(ui, "Fechar").clicked() {
                                close = true;
                            }
                        });
                    }
                }
            });
            if close {
                self.locked_help = None;
            }
        }

        if self.confirm_revert {
            let mut done = None;
            egui::Modal::new(egui::Id::unique("confirm_revert")).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.label(RichText::new(format!("{} Desfazer todas as alterações?", icons::UNDO)).size(17.0).strong());
                ui.label("O MeMetic vai descongelar tudo, desligar os scripts e devolver os valores originais de tudo o que mudou neste jogo.");
                ui.label(RichText::new("Valores que o próprio jogo mudou depois ficam como estão. Seus cheats continuam salvos na lista.").color(MUTED));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::primary(ui, format!("{} Desfazer", icons::UNDO), true).clicked() {
                        done = Some(true);
                    }
                    if widgets::secondary(ui, "Cancelar").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = Some(false);
                    }
                });
            });
            if let Some(yes) = done {
                self.confirm_revert = false;
                if yes {
                    self.send(Purpose::TableAction, Request::Revert);
                }
            }
        }

        if let Some(i) = self.confirm_script {
            let mut done = None;
            egui::Modal::new(egui::Id::unique("confirm_script")).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new(format!("{} Ativar script?", icons::WARNING)).size(17.0).strong().color(ACCENT));
                ui.label("Scripts Auto Assembler alteram o código do jogo. Use só scripts de tabelas em que você confia e salve o jogo antes.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::primary(ui, "Ativar", true).clicked() {
                        done = Some(true);
                    }
                    if widgets::secondary(ui, "Cancelar").clicked() {
                        done = Some(false);
                    }
                });
            });
            if let Some(yes) = done {
                self.confirm_script = None;
                if yes {
                    self.scripts_confirmed = true;
                    self.send(Purpose::Scripts, Request::ScriptEnable { index: i });
                }
            }
        }

        if self.hotkey_draft.is_some() {
            let mut close = false;
            let mut save = None;
            let mut remove = None;
            let names: Vec<String> = self.table.iter().map(|r| r.description.clone()).collect();
            let existing: Vec<String> = self
                .hotkeys
                .iter()
                .flat_map(|h| h.bindings.iter())
                .filter(|b| Some(b.entry) == self.hotkey_draft.as_ref().map(|d| d.entry))
                .map(|b| format!("{} → {}{}", b.keys, b.action, b.value.as_ref().map(|v| format!(" {v}")).unwrap_or_default()))
                .collect();
            let d = self.hotkey_draft.as_mut().unwrap();
            egui::Modal::new(egui::Id::unique("hotkey")).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.label(RichText::new(format!("{} Atalho para \"{}\"", icons::KEYBOARD, names.get(d.entry).cloned().unwrap_or_default())).size(17.0).strong());
                for e in &existing {
                    ui.label(RichText::new(e).color(ACCENT));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Ação");
                    egui::ComboBox::from_id_salt("hk_action").width(240.0).selected_text(ACTIONS.iter().find(|a| a.0 == d.action).map_or("", |a| a.1)).show_ui(ui, |ui| {
                        for (k, label) in ACTIONS {
                            ui.selectable_value(&mut d.action, k, label);
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label("Teclas");
                    widgets::big_input(ui, &mut d.keys, "Ctrl+F1, Alt+Num1, PadLB+PadUp", 260.0, 15.0);
                });
                if matches!(d.action, "set" | "inc" | "dec") {
                    ui.horizontal(|ui| {
                        ui.label(if d.action == "set" { "Valor" } else { "Quanto" });
                        widgets::big_input(ui, &mut d.value, if d.action == "set" { "999" } else { "1" }, 120.0, 15.0);
                    });
                }
                ui.label(RichText::new("Os atalhos funcionam com o jogo em tela cheia quando \"Atalhos globais\" (no topo) está ligado.").small().color(MUTED));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::primary(ui, "Salvar atalho", !d.keys.trim().is_empty()).clicked() {
                        save = Some((d.entry, d.action.to_owned(), d.keys.trim().to_owned(), Some(d.value.trim().to_owned()).filter(|v| !v.is_empty())));
                    }
                    if !existing.is_empty() && widgets::secondary(ui, RichText::new(format!("{} Remover atalhos", icons::TRASH)).color(ERROR).text()).clicked() {
                        remove = Some(d.entry);
                    }
                    if widgets::secondary(ui, "Cancelar").clicked() {
                        close = true;
                    }
                });
            });
            if let Some((index, action, keys, value)) = save {
                self.send(Purpose::TableAction, Request::HotkeyBind { index, action, keys, value });
                if !self.hotkeys.as_ref().is_some_and(|h| h.enabled) {
                    self.send(Purpose::Hotkeys, Request::Hotkeys { enable: Some(true) });
                }
                close = true;
            }
            if let Some(index) = remove {
                self.send(Purpose::TableAction, Request::HotkeyUnbind { index });
                close = true;
            }
            if close {
                self.hotkey_draft = None;
            }
        }
    }
}
