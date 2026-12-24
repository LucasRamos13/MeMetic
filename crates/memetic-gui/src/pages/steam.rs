//! "Jogos da Steam": turn "open through MeMetic" on or off per game by editing
//! Steam's launch options (Steam has to be closed while the file changes).

use crate::app::App;
use crate::toast::Kind;
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText};
use memetic_os_linux::steam::{self, Steam, SteamGame};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct SteamState {
    pub steam: Option<Steam>,
    pub games: Vec<SteamGame>,
    pub running: bool,
    loaded: Option<Instant>,
    pub filter: String,
    /// Change in progress (app id) and its result.
    job: Option<(u32, Receiver<Result<String, String>>)>,
    /// Waiting for "close Steam?" confirmation: app id, name, enable.
    pub confirm: Option<(u32, String, bool)>,
}

/// `memetic-launch` next to this program, else from PATH.
pub fn launcher() -> Option<PathBuf> {
    let here = std::env::current_exe().ok()?.parent()?.join(steam::LAUNCHER);
    if here.is_file() {
        return Some(here);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(steam::LAUNCHER)).find(|p| p.is_file())
}

/// The full launch-options line for `current` options (what to paste in Steam).
pub fn line_for(current: &str) -> String {
    let l = launcher().unwrap_or_else(|| PathBuf::from(steam::LAUNCHER));
    steam::with_memetic(current, &l)
}

/// Steam games running right now (Steam must not be closed under them).
fn games_running() -> bool {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .any(|pid| steam::app_of_process(pid).is_some())
}

/// Closes Steam if needed, edits the options, opens Steam again.
fn apply(s: Steam, appid: u32, enable: bool) -> Result<String, String> {
    let was_running = s.running();
    if was_running {
        s.shutdown(Duration::from_secs(45)).map_err(|_| "A Steam não fechou a tempo. Feche a Steam e tente de novo.".to_owned())?;
    }
    // Read after Steam closed: it rewrites the file on the way out.
    let current = s.games().into_iter().find(|g| g.appid == appid).map(|g| g.launch_options).unwrap_or_default();
    let new = if enable {
        let l = launcher().ok_or("Não encontrei o memetic-launch ao lado do MeMetic. Abra o MeMetic pelo ./run.sh para compilar tudo.")?;
        steam::with_memetic(&current, &l)
    } else {
        steam::without_memetic(&current)
    };
    let result = s.set_launch_options(appid, &new).map_err(|e| format!("Não consegui salvar a opção da Steam: {e}"));
    if was_running {
        let _ = s.start();
    }
    result?;
    Ok(if enable {
        "Pronto: este jogo agora abre pelo MeMetic. Abra-o pela Steam normalmente e o MeMetic conecta sozinho.".into()
    } else {
        "Pronto: este jogo voltou a abrir normalmente pela Steam.".into()
    })
}

impl App {
    fn steam_refresh(&mut self, force: bool) {
        let st = &mut self.steam;
        if !force && st.loaded.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        st.loaded = Some(Instant::now());
        st.steam = Steam::find();
        st.games = st.steam.as_ref().map(Steam::games).unwrap_or_default();
        st.running = st.steam.as_ref().is_some_and(Steam::running);
    }

    pub fn poll_steam(&mut self) {
        let Some((_, rx)) = &self.steam.job else { return };
        let Ok(r) = rx.try_recv() else { return };
        self.steam.job = None;
        match r {
            Ok(m) => self.note(Kind::Success, m),
            Err(m) => self.note(Kind::Error, m),
        }
        self.steam_refresh(true);
    }

    pub fn steam_busy(&self) -> bool {
        self.steam.job.is_some()
    }

    /// Turns MeMetic on/off for a Steam game, asking first when Steam must close.
    pub fn steam_toggle(&mut self, appid: u32, name: String, enable: bool) {
        self.steam_refresh(true);
        if self.steam_busy() {
            return;
        }
        let Some(s) = self.steam.steam.clone() else {
            self.note(Kind::Error, "Não encontrei a Steam neste computador.");
            return;
        };
        if s.running() {
            if games_running() {
                self.note(Kind::Warning, "Feche o jogo primeiro: a Steam precisa fechar por alguns segundos para salvar a opção.");
                return;
            }
            self.steam.confirm = Some((appid, name, enable));
            return;
        }
        self.steam_start_job(s, appid, enable);
    }

    fn steam_start_job(&mut self, s: Steam, appid: u32, enable: bool) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(apply(s, appid, enable));
        });
        self.steam.job = Some((appid, rx));
    }

    /// Steam game for an open process (by app id).
    pub fn steam_game(&mut self, appid: u32) -> Option<SteamGame> {
        self.steam_refresh(false);
        self.steam.games.iter().find(|g| g.appid == appid).cloned()
    }

    pub fn steam_confirm_modal(&mut self, ctx: &egui::Context) {
        let Some((appid, name, enable)) = self.steam.confirm.clone() else { return };
        let mut done = None;
        egui::Modal::new(egui::Id::unique("steam_confirm")).show(ctx, |ui| {
            ui.set_max_width(500.0);
            ui.label(RichText::new(format!("{} Fechar a Steam por alguns segundos?", icons::GAME)).size(17.0).strong());
            ui.add_space(4.0);
            ui.label(format!(
                "A Steam só aceita mudanças nas opções de inicialização quando está fechada. O MeMetic vai fechar a Steam, {} \"{name}\" e abrir a Steam de novo.",
                if enable { "ativar o MeMetic em" } else { "desativar o MeMetic em" }
            ));
            if enable {
                ui.add_space(6.0);
                ui.label(RichText::new("Se preferir fazer à mão: na Steam, clique com o botão direito no jogo → Propriedades → Opções de inicialização, e cole:").small().color(MUTED));
                let current = self.steam.games.iter().find(|g| g.appid == appid).map(|g| g.launch_options.clone()).unwrap_or_default();
                let line = line_for(&current);
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(&line).monospace().color(PRIMARY)).wrap());
                    if widgets::secondary(ui, format!("{} Copiar", icons::COPY)).clicked() {
                        ui.ctx().copy_text(line.clone());
                        done = Some(false);
                        self.toasts.push(Kind::Success, "Copiado. Cole nas opções de inicialização do jogo na Steam.");
                    }
                });
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if widgets::primary(ui, "Fechar a Steam e ajustar", true).clicked() {
                    done = Some(true);
                }
                if widgets::secondary(ui, "Cancelar").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    done = Some(false);
                }
            });
        });
        if let Some(yes) = done {
            self.steam.confirm = None;
            if yes && let Some(s) = self.steam.steam.clone() {
                self.steam_start_job(s, appid, enable);
            }
        }
    }

    /// The list of installed Steam games with an on/off switch each.
    pub fn steam_section(&mut self, ui: &mut egui::Ui) {
        self.steam_refresh(false);
        let Some(s) = self.steam.steam.clone() else {
            ui.label(RichText::new("Steam não encontrada neste computador.").color(MUTED));
            return;
        };
        ui.label("Jogos com o MeMetic ativado abrem pela Steam normalmente e o MeMetic conecta sozinho, sem senha.");
        if s.config.is_none() {
            ui.label(RichText::new("Abra a Steam e entre na sua conta uma vez para o MeMetic achar suas configurações.").color(ACCENT));
            return;
        }
        ui.add_space(4.0);
        if self.steam.games.len() > 8 {
            widgets::big_input(ui, &mut self.steam.filter, "Filtrar jogos da Steam…", 320.0, 14.5);
        }
        let filter = self.steam.filter.to_lowercase();
        let busy = self.steam.job.as_ref().map(|(id, _)| *id);
        let games: Vec<SteamGame> = self.steam.games.iter().filter(|g| filter.is_empty() || g.name.to_lowercase().contains(&filter)).cloned().collect();
        let mut action = None;
        egui::Grid::new("steam_games").num_columns(2).spacing([16.0, 6.0]).striped(true).show(ui, |ui| {
            for g in games.iter().take(if filter.is_empty() { 12 } else { 50 }) {
                let on = steam::uses_memetic(&g.launch_options);
                let label = ui.label(RichText::new(&g.name).strong());
                if !g.launch_options.is_empty() {
                    label.on_hover_text(format!("Opções de inicialização: {}", g.launch_options));
                }
                ui.horizontal(|ui| {
                    if busy == Some(g.appid) {
                        ui.spinner();
                        ui.label(RichText::new(if s.running() { "ajustando a Steam…" } else { "salvando…" }).color(MUTED));
                    } else if on {
                        widgets::chip(ui, format!("{} abre pelo MeMetic", icons::CHECK), SUCCESS);
                        if ui.add_enabled(busy.is_none(), egui::Button::new("Desativar").small()).clicked() {
                            action = Some((g.appid, g.name.clone(), false));
                        }
                    } else if widgets::primary(ui, "Ativar MeMetic", busy.is_none()).clicked() {
                        action = Some((g.appid, g.name.clone(), true));
                    }
                });
                ui.end_row();
            }
        });
        if filter.is_empty() && games.len() > 12 {
            ui.label(RichText::new(format!("Mostrando os 12 jogados por último de {}. Use o filtro para achar outro.", games.len())).small().color(MUTED));
        }
        if let Some((id, name, enable)) = action {
            self.steam_toggle(id, name, enable);
        }
        if self.steam.running {
            ui.label(RichText::new("A Steam será fechada e reaberta por alguns segundos para salvar a mudança.").small().color(MUTED));
        }
    }
}
