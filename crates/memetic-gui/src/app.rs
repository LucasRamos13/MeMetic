//! Application state, reply routing and the window chrome (top bar + navigation).

use crate::dialogs::{self, DialogPurpose, PendingDialog};
use crate::toast::{Kind, Toasts};
use crate::worker::{Purpose, Worker};
use crate::{icons, theme::*, widgets};
use eframe::egui::{self, RichText, TextureHandle};
use memetic_engine::Request;
use memetic_engine::protocol::*;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(400);
/// Candidates are shown as cards below this count.
pub const SHOW_RESULTS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Find,
    Cheats,
    Pointers,
    Scripts,
    Watch,
    Lua,
    Advanced,
    Activity,
}

impl Page {
    pub const ALL: [Page; 8] = [Page::Find, Page::Cheats, Page::Pointers, Page::Scripts, Page::Watch, Page::Lua, Page::Advanced, Page::Activity];

    fn label(self) -> (&'static str, &'static str) {
        match self {
            Page::Find => (icons::SEARCH, "Encontrar"),
            Page::Cheats => (icons::CHEATS, "Meus cheats"),
            Page::Pointers => (icons::POINTER, "Ponteiros"),
            Page::Scripts => (icons::CODE, "Scripts"),
            Page::Watch => (icons::EYE, "Quem altera"),
            Page::Lua => (icons::TERMINAL, "Lua"),
            Page::Advanced => (icons::SETTINGS, "Avançado"),
            Page::Activity => (icons::HISTORY, "Atividade"),
        }
    }
}

/// Hotkey being edited for a cheat.
pub struct HotkeyDraft {
    pub entry: usize,
    pub action: &'static str,
    pub keys: String,
    pub value: String,
}

/// Top bar label for each kind of session.
pub const LOCAL_LABEL: &str = "sessão local";
pub const REMOTE_LABEL: &str = "conectado ao launcher";

pub struct App {
    pub worker: Worker,
    pub connection: String,
    pub page: Page,
    pub toasts: Toasts,
    pub dialog: Option<PendingDialog>,
    pub logo: Option<TextureHandle>,
    // Session
    pub status: Option<Status>,
    pub engines: Vec<EngineRow>,
    // Game picker
    pub picker: bool,
    pub games: Vec<GameRow>,
    pub show_all: bool,
    pub game_filter: String,
    pub games_at: Option<Instant>,
    pub locked_help: Option<GameRow>,
    pub steam: crate::pages::steam::SteamState,
    // Find
    pub hunt: HuntView,
    pub find_input: String,
    pub refine_input: String,
    pub cand_input: HashMap<String, String>,
    pub flash: HashMap<String, Instant>,
    // Cheats
    pub table: Vec<TableRow>,
    pub cheat_input: Vec<String>,
    pub renaming: Option<(usize, String)>,
    pub hotkey_draft: Option<HotkeyDraft>,
    pub hotkeys: Option<HotkeyStatus>,
    pub scripts: Vec<ScriptRow>,
    pub scripts_confirmed: bool,
    pub confirm_script: Option<usize>,
    pub table_path: Option<String>,
    pub confirm_revert: bool,
    // Pointers
    pub ptr_target: String,
    pub ptr_type: &'static str,
    pub ptr_depth: usize,
    pub ptr_maxoff: String,
    pub ptr_rescan: String,
    pub ptr_rows: Vec<PointerRow>,
    pub ptr_total: usize,
    pub ptr_info: String,
    // Watch
    pub watch: WatchView,
    pub watch_target: String,
    pub watch_type: &'static str,
    pub watch_access: bool,
    // Lua
    pub lua_code: String,
    pub lua_output: Vec<String>,
    // Advanced (manual scan)
    pub opts: Option<ScanOptsView>,
    pub man_type: &'static str,
    pub man_op: usize,
    pub man_v1: String,
    pub man_v2: String,
    pub man_total: Option<usize>,
    pub man_rows: Vec<ResultRow>,
    pub man_info: String,
    pub attach_pid: String,
    pub spawn_cmd: String,
    // Activity
    pub log: VecDeque<(Instant, Kind, String)>,
    last_refresh: Instant,
    agents_at: Instant,
    started: Instant,
    /// Test hook: MEMETIC_GUI_SCREENSHOT=<file> [MEMETIC_GUI_PAGE=find|cheats|...].
    screenshot: Option<(String, u32)>,
}

impl App {
    pub fn new(worker: Worker, connection: String, cc: &eframe::CreationContext<'_>) -> Self {
        crate::theme::install(&cc.egui_ctx);
        let logo = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/memetic-256.png")).ok().map(|i| {
            let img = egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
            cc.egui_ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
        });
        let page = match std::env::var("MEMETIC_GUI_PAGE").as_deref() {
            Ok("cheats") => Page::Cheats,
            Ok("pointers") => Page::Pointers,
            Ok("scripts") => Page::Scripts,
            Ok("lua") => Page::Lua,
            Ok("watch") => Page::Watch,
            Ok("advanced") => Page::Advanced,
            Ok("activity") => Page::Activity,
            _ => Page::Find,
        };
        let mut app = Self {
            worker,
            connection,
            page,
            toasts: Toasts::default(),
            dialog: None,
            logo,
            status: None,
            engines: Vec::new(),
            picker: std::env::var("MEMETIC_GUI_PAGE").as_deref() == Ok("picker"),
            games: Vec::new(),
            show_all: false,
            game_filter: String::new(),
            games_at: None,
            locked_help: None,
            steam: Default::default(),
            hunt: HuntView::default(),
            find_input: String::new(),
            refine_input: String::new(),
            cand_input: HashMap::new(),
            flash: HashMap::new(),
            table: Vec::new(),
            cheat_input: Vec::new(),
            renaming: None,
            hotkey_draft: None,
            hotkeys: None,
            scripts: Vec::new(),
            scripts_confirmed: false,
            confirm_script: None,
            table_path: None,
            confirm_revert: false,
            ptr_target: String::new(),
            ptr_type: "i32",
            ptr_depth: 4,
            ptr_maxoff: "1000".into(),
            ptr_rescan: String::new(),
            ptr_rows: Vec::new(),
            ptr_total: 0,
            ptr_info: String::new(),
            watch: WatchView::default(),
            watch_target: String::new(),
            watch_type: "i32",
            watch_access: false,
            lua_code: "-- API: readInteger, writeFloat, getAddress, AOBScan, print...\nprint(getOpenedProcessID())\n".into(),
            lua_output: Vec::new(),
            opts: None,
            man_type: "i32",
            man_op: 0,
            man_v1: String::new(),
            man_v2: String::new(),
            man_total: None,
            man_rows: Vec::new(),
            man_info: String::new(),
            attach_pid: String::new(),
            spawn_cmd: String::new(),
            log: VecDeque::new(),
            last_refresh: Instant::now() - REFRESH,
            agents_at: Instant::now(),
            started: Instant::now(),
            screenshot: std::env::var("MEMETIC_GUI_SCREENSHOT").ok().map(|p| (p, 0)),
        };
        for (p, r) in [
            (Purpose::Status, Request::Status),
            (Purpose::Engines, Request::EngineInfo),
            (Purpose::Table, Request::Table),
            (Purpose::Hotkeys, Request::Hotkeys { enable: None }),
            (Purpose::Scripts, Request::Scripts),
            (Purpose::HuntRefresh, Request::HuntResults { limit: SHOW_RESULTS }),
            (Purpose::Pointers, Request::PtrResults { offset: 0, limit: 100 }),
            (Purpose::Watch, Request::WatchResults),
            (Purpose::Options, Request::ScanOpt { key: None, value: None }),
        ] {
            app.worker.send(p, r);
        }
        app
    }

    pub fn attached(&self) -> Option<&AttachInfo> {
        self.status.as_ref().and_then(|s| s.attached.as_ref())
    }

    pub fn note(&mut self, kind: Kind, msg: impl Into<String>) {
        let msg = msg.into();
        self.log.push_front((Instant::now(), kind, msg.clone()));
        self.log.truncate(500);
        self.toasts.push(kind, msg);
    }

    fn log_only(&mut self, kind: Kind, msg: impl Into<String>) {
        self.log.push_front((Instant::now(), kind, msg.into()));
        self.log.truncate(500);
    }

    pub fn send(&mut self, p: Purpose, r: Request) {
        self.worker.send(p, r);
    }

    pub fn refresh_table(&mut self) {
        self.worker.send(Purpose::Table, Request::Table);
        self.worker.send(Purpose::Hotkeys, Request::Hotkeys { enable: None });
        self.worker.send(Purpose::Scripts, Request::Scripts);
    }

    fn handle_replies(&mut self) {
        for (purpose, r) in self.worker.poll() {
            let reply = match r {
                Ok(mut r) => {
                    for m in &mut r.messages {
                        *m = translate(m);
                    }
                    r
                }
                Err(e) => {
                    let e = translate(&e);
                    // Periodic refreshes failing while detached are expected noise.
                    if matches!(purpose, Purpose::Status | Purpose::Events | Purpose::HuntRefresh | Purpose::Table | Purpose::Pointers) {
                        self.log_only(Kind::Error, e);
                    } else {
                        self.note(Kind::Error, e);
                    }
                    continue;
                }
            };
            let toast_messages = matches!(
                purpose,
                Purpose::HuntAction | Purpose::TableAction | Purpose::Scripts | Purpose::Other | Purpose::Attach | Purpose::Pointers | Purpose::Watch
            );
            for m in &reply.messages {
                if purpose == Purpose::Lua {
                    self.lua_output.push(m.clone());
                } else if toast_messages && !m.starts_with("scan encoding") {
                    let kind = if m.starts_with("Aviso") {
                        Kind::Warning
                    } else if m.contains("desfeita") || m.contains("permanente") || m.starts_with("Instrução") || m.contains("frozen") || m.contains("congelado") || m.contains("salvo") || m.contains("alterado") || m.contains(":=") {
                        Kind::Success
                    } else {
                        Kind::Info
                    };
                    self.note(kind, m.clone());
                } else if purpose == Purpose::Events && m.contains("anti-cheat") {
                    self.note(Kind::Error, format!("{} {m}", icons::SHIELD));
                } else if purpose == Purpose::Events && m.starts_with("Reconectado") {
                    self.note(Kind::Success, m.clone());
                } else if purpose == Purpose::Events && m.starts_with("Aviso") {
                    self.note(Kind::Warning, m.clone());
                } else if purpose == Purpose::Events && m.contains("localizado neste jogo") {
                    self.note(Kind::Success, m.clone());
                } else if purpose == Purpose::Events && (m.starts_with("O jogo foi fechado") || m.contains("cheat(s)")) {
                    self.note(Kind::Info, m.clone());
                } else if purpose == Purpose::Events {
                    self.note(Kind::Info, format!("{} {m}", icons::KEYBOARD));
                } else {
                    self.log_only(Kind::Info, m.clone());
                }
            }
            match reply.data {
                Data::Status(st) => {
                    let was = self.attached().map(|a| a.pid);
                    let now = st.attached.as_ref().map(|a| a.pid);
                    if was != now {
                        self.engines.clear();
                        self.worker.send(Purpose::Engines, Request::EngineInfo);
                        // Reconnected or closed: the game's cheat list and search changed.
                        self.hunt = HuntView::default();
                        self.refresh_table();
                    }
                    self.status = Some(st);
                }
                Data::Engines { rows } => self.engines = rows,
                Data::Games { rows } => {
                    self.games = rows;
                    self.games_at = Some(Instant::now());
                }
                Data::Attached(a) => {
                    self.picker = false;
                    self.hunt = HuntView::default();
                    self.find_input.clear();
                    self.note(Kind::Success, format!("Conectado a {}", a.name));
                    self.worker.send(Purpose::Status, Request::Status);
                    self.worker.send(Purpose::Engines, Request::EngineInfo);
                    self.refresh_table();
                }
                Data::Hunt(v) => {
                    // Flash candidates whose value changed since the last view.
                    for c in &v.rows {
                        if let Some(old) = self.hunt.rows.iter().find(|o| o.id == c.id)
                            && old.value != c.value
                        {
                            self.flash.insert(c.id.clone(), Instant::now());
                        }
                    }
                    if purpose == Purpose::Hunt {
                        self.refine_input.clear();
                    }
                    self.hunt = v;
                }
                Data::Table { rows } => {
                    self.cheat_input.resize(rows.len(), String::new());
                    self.table = rows;
                }
                Data::Hotkeys(h) => self.hotkeys = Some(h),
                Data::Watch(w) => self.watch = w,
                Data::Scripts { rows } => self.scripts = rows,
                Data::Pointers(p) => {
                    if let (Some(ms), Some(n)) = (p.elapsed_ms, p.map_pointers) {
                        self.ptr_info = format!("{} cadeias encontradas ({} ponteiros analisados, {:.0} ms)", p.total, n, ms);
                    } else if let Some(ms) = p.elapsed_ms {
                        self.ptr_info = format!("{} cadeias continuam válidas ({:.0} ms)", p.total, ms);
                    }
                    self.ptr_rows = p.rows;
                    self.ptr_total = p.total;
                }
                Data::Options(o) => self.opts = Some(o),
                Data::Scan(sum) => {
                    self.man_total = Some(sum.count);
                    self.man_info = format!("{} resultados em {:.0} ms", sum.count, sum.elapsed_ms);
                    self.man_rows = sum.preview;
                    if sum.count > 0 && sum.count <= 200 {
                        self.worker.send(Purpose::ManualResults, Request::Results { offset: 0, limit: 200 });
                    }
                }
                Data::Results { rows, total } => {
                    self.man_rows = rows;
                    self.man_total = Some(total);
                }
                Data::Value(v) => self.note(Kind::Success, format!("{} = {}", v.location, v.value)),
                _ => {}
            }
            if matches!(purpose, Purpose::HuntAction | Purpose::TableAction | Purpose::Scripts) {
                self.refresh_table();
                if purpose == Purpose::HuntAction {
                    self.worker.send(Purpose::HuntRefresh, Request::HuntResults { limit: SHOW_RESULTS });
                }
            }
        }
    }

    /// Joins a game started through `memetic-launch` (e.g. from Steam) as soon as it
    /// appears, and falls back to a local session when that game closes.
    fn follow_agents(&mut self) {
        if !self.worker.follow_agents || self.agents_at.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.agents_at = Instant::now();
        if self.worker.agent.is_some() {
            let gone = self.worker.agent_lost() || self.worker.agent.as_ref().is_some_and(|p| !p.exists());
            if gone {
                self.worker.switch(crate::worker::local_backend(), None);
                self.connection = LOCAL_LABEL.to_owned();
                self.status = None;
                self.games_at = None;
                self.note(Kind::Info, "O jogo aberto pela Steam/launcher fechou.");
            }
            return;
        }
        if self.attached().is_some() {
            return;
        }
        let Some(path) = memetic_engine::agent::find_agents().into_iter().next() else { return };
        if let Ok(c) = memetic_engine::agent::AgentClient::connect(&path) {
            self.worker.switch(crate::worker::Backend::Remote(c), Some(path));
            self.connection = REMOTE_LABEL.to_owned();
            self.status = None;
            self.games_at = None;
            self.picker = false;
            self.note(Kind::Success, "Jogo aberto pela Steam/launcher encontrado: conectado.");
            self.worker.send(Purpose::Status, Request::Status);
            self.worker.send(Purpose::Games, Request::Games { all: self.show_all });
        }
    }

    fn periodic(&mut self) {
        self.follow_agents();
        if self.last_refresh.elapsed() < REFRESH {
            return;
        }
        self.last_refresh = Instant::now();
        self.worker.send_once(Purpose::Status, Request::Status);
        self.worker.send_once(Purpose::Events, Request::Events);
        let picker_visible = self.picker || self.attached().is_none();
        if picker_visible && self.games_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            self.worker.send_once(Purpose::Games, Request::Games { all: self.show_all });
            self.games_at = Some(Instant::now());
        }
        if self.attached().is_none() {
            return;
        }
        match self.page {
            Page::Find if self.hunt.active && self.hunt.count <= SHOW_RESULTS && !self.worker.in_flight(Purpose::Hunt) => {
                self.worker.send_once(Purpose::HuntRefresh, Request::HuntResults { limit: SHOW_RESULTS });
            }
            Page::Cheats => self.worker.send_once(Purpose::Table, Request::Table),
            Page::Watch => self.worker.send_once(Purpose::Watch, Request::WatchResults),
            Page::Advanced if self.man_total.is_some_and(|n| n > 0 && n <= 200) => {
                self.worker.send_once(Purpose::ManualResults, Request::Results { offset: 0, limit: 200 });
            }
            _ => {}
        }
    }

    fn poll_dialog(&mut self) {
        let Some(d) = &self.dialog else { return };
        let Ok(result) = d.rx.try_recv() else { return };
        let purpose = d.purpose;
        self.dialog = None;
        let Some(path) = result else { return };
        let p = path.display().to_string();
        match purpose {
            DialogPurpose::OpenGame => {
                let lower = p.to_ascii_lowercase();
                let argv = if lower.ends_with(".exe") {
                    vec!["wine".to_owned(), p.clone()]
                } else if lower.ends_with(".sh") {
                    vec!["sh".to_owned(), p.clone()]
                } else {
                    vec![p.clone()]
                };
                self.note(Kind::Info, format!("Abrindo {}…", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(p)));
                self.send(Purpose::Attach, Request::Spawn { argv });
                self.games_at = None;
            }
            DialogPurpose::OpenTable => {
                self.table_path = Some(p.clone());
                self.send(Purpose::TableAction, Request::Load { path: p });
            }
            DialogPurpose::SaveTable => {
                self.table_path = Some(p.clone());
                self.send(Purpose::TableAction, Request::Save { path: Some(p) });
            }
            DialogPurpose::AddScript => match std::fs::read_to_string(&path) {
                Ok(code) => {
                    let description = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "script".into());
                    self.send(Purpose::Scripts, Request::ScriptAdd { description, code });
                }
                Err(e) => self.note(Kind::Error, format!("{p}: {e}")),
            },
        }
    }

    pub fn open_dialog(&mut self, purpose: DialogPurpose) {
        if self.dialog.is_none() {
            self.dialog = Some(dialogs::open(purpose));
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                ui.add(egui::Image::new(logo).fit_to_exact_size(egui::vec2(26.0, 26.0)));
            }
            ui.label(RichText::new("MeMetic").size(18.0).strong());
            ui.add_space(16.0);
            let attached = self.attached().cloned();
            match attached {
                Some(a) => {
                    ui.label(RichText::new("●").color(SUCCESS)).on_hover_text("Conectado");
                    ui.label(RichText::new(&a.name).strong());
                    let engines: Vec<String> = self.engines.iter().map(|e| e.engine.clone()).collect();
                    if engines.is_empty() && a.wine {
                        widgets::chip(ui, "Wine/Proton", ACCENT);
                    }
                    for e in engines {
                        widgets::chip(ui, e, PRIMARY);
                    }
                    if a.online > 0 {
                        widgets::chip(ui, format!("{} online", icons::GLOBE), ACCENT).on_hover_text(
                            "O jogo está conectado à internet. Valores guardados no servidor podem voltar ao normal, \
                             e mexer em jogos online pode violar as regras deles. O MeMetic é para jogos single-player.",
                        );
                    }
                    if let Some(ac) = &a.anticheat_installed {
                        widgets::chip(ui, format!("{} {ac} instalado", icons::SHIELD), ACCENT).on_hover_text(
                            "O anti-cheat veio com o jogo, mas não está rodando. Use o MeMetic só no modo offline/single-player. \
                             Se o anti-cheat iniciar, o MeMetic se desconecta sozinho.",
                        );
                    }
                    if widgets::secondary(ui, format!("{} Trocar jogo", icons::GAME)).clicked() {
                        self.picker = true;
                        self.games_at = None;
                    }
                }
                None => {
                    ui.label(RichText::new("●").color(MUTED));
                    ui.label(RichText::new("Nenhum jogo conectado").color(MUTED));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(&self.connection).small().color(MUTED));
                let mut on = self.hotkeys.as_ref().is_some_and(|h| h.enabled);
                let r = widgets::toggle(ui, &mut on, ACCENT).on_hover_text(
                    "Atalhos globais: lê o teclado e o controle (/dev/input) para os atalhos dos seus cheats. Funciona em tela cheia e no Wayland.",
                );
                if r.changed() {
                    self.send(Purpose::Hotkeys, Request::Hotkeys { enable: Some(on) });
                }
                ui.label(RichText::new(icons::KEYBOARD).size(16.0).color(if on { ACCENT } else { MUTED }));
            });
        });
        ui.add_space(6.0);
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        for p in Page::ALL {
            let (icon, label) = p.label();
            let selected = self.page == p;
            let badge = match p {
                Page::Cheats if !self.table.is_empty() => format!("  {}", self.table.len()),
                Page::Find if self.hunt.active => format!("  {}", compact(self.hunt.count)),
                _ => String::new(),
            };
            let text = RichText::new(format!("{icon}   {label}{badge}")).size(15.0).color(if selected { TEXT } else { MUTED });
            let b = egui::Button::new(text)
                .fill(if selected { RAISED } else { egui::Color32::TRANSPARENT })
                .stroke(if selected { egui::Stroke::new(1.0, BORDER) } else { egui::Stroke::NONE })
                .min_size(egui::vec2(ui.available_width(), 38.0));
            if ui.add(b).clicked() {
                self.page = p;
                self.picker = false;
                match p {
                    Page::Cheats => self.refresh_table(),
                    Page::Advanced => self.send(Purpose::Options, Request::ScanOpt { key: None, value: None }),
                    _ => {}
                }
            }
            if p == Page::Scripts {
                ui.add_space(4.0);
                ui.separator();
                ui.label(RichText::new("Para usuários avançados").small().color(MUTED));
            }
        }
    }

    fn screenshot_hook(&mut self, ctx: &egui::Context) {
        let Some((path, frames)) = &mut self.screenshot else { return };
        *frames += 1;
        ctx.request_repaint();
        let at = std::env::var("MEMETIC_GUI_SCREENSHOT_FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(120);
        if *frames == at {
            let path = path.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let mut out = format!("{} {}\n", img.size[0], img.size[1]).into_bytes();
                out.extend(img.pixels.iter().flat_map(|c| c.to_array()));
                let _ = std::fs::write(&path, out);
                std::process::exit(0);
            })));
        }
    }
}

/// 1234567 → "1,2 mi"; small numbers verbatim.
pub fn compact(n: usize) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1} mi", n as f64 / 1e6).replace('.', ","),
        n if n >= 10_000 => format!("{} mil", n / 1000),
        n => n.to_string(),
    }
}

/// 12345 → "12.345".
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_replies();
        self.periodic();
        self.poll_dialog();
        self.poll_steam();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("top").frame(egui::Frame::new().fill(SURFACE).inner_margin(egui::Margin::symmetric(16, 4))).show(ui, |ui| self.top_bar(ui));
        let show_picker = self.picker || self.attached().is_none();
        if !show_picker {
            egui::Panel::left("nav")
                .exact_size(200.0)
                .resizable(false)
                .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(10, 8)))
                .show(ui, |ui| self.nav(ui));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(24))).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width(980.0);
                if show_picker {
                    self.page_picker(ui);
                } else {
                    match self.page {
                        Page::Find => self.page_find(ui),
                        Page::Cheats => self.page_cheats(ui),
                        Page::Pointers => self.page_pointers(ui),
                        Page::Scripts => self.page_scripts(ui),
                        Page::Watch => self.page_watch(ui),
                        Page::Lua => self.page_lua(ui),
                        Page::Advanced => self.page_advanced(ui),
                        Page::Activity => self.page_activity(ui),
                    }
                }
            });
        });
        self.modals(&ctx);
        self.steam_confirm_modal(&ctx);
        self.toasts.show(&ctx);
        if self.started.elapsed() < Duration::from_secs(1) {
            ctx.request_repaint();
        }
        ctx.request_repaint_after(REFRESH);
        self.screenshot_hook(&ctx);
    }
}

/// Portuguese for the engine messages the player is likely to see.
pub fn translate(m: &str) -> String {
    if let Some(name) = m.split(" is running in this game").next().filter(|_| m.contains("MeMetic does not connect to games protected by anti-cheat")) {
        return format!("{name} está rodando neste jogo. O MeMetic não se conecta a jogos com anti-cheat: ele é feito para jogos single-player.");
    }
    if let Some(rest) = m.strip_prefix("warning: ") {
        if let Some(ac) = rest.split(" is installed with this game").next().filter(|_| rest.contains("is installed with this game")) {
            return format!("Aviso: {ac} veio com este jogo (não está rodando). Use o MeMetic só no modo offline/single-player.");
        }
        if rest.starts_with("the game is connected to") {
            return "Aviso: o jogo está conectado à internet. Valores guardados no servidor podem voltar ao normal; o MeMetic é para jogos single-player.".into();
        }
    }
    if let Some(name) = m.strip_prefix("reconnected to ") {
        return format!("Reconectado a {name}");
    }
    if let Some(rest) = m.strip_prefix("located \"") {
        let name = rest.split('"').next().unwrap_or(rest);
        return format!("\"{name}\" localizado neste jogo: cheat ativo");
    }
    if let Some(rest) = m.strip_prefix('"').filter(|_| m.contains("is now permanent")) {
        let name = rest.split('"').next().unwrap_or(rest);
        let n = m.split("permanent: ").nth(1).and_then(|r| r.split_whitespace().next()).unwrap_or("?");
        return format!("\"{name}\" agora é permanente ({n} caminhos encontrados). Na próxima vez que o jogo abrir, ele volta sozinho.");
    }
    if m.starts_with("watching ") {
        return "Vigiando. Agora mude o valor no jogo.".into();
    }
    if m.contains(" disabled (") && m.starts_with("instruction at") {
        return "Instrução desativada. \"Desfazer alterações\" restaura.".into();
    }
    if m.starts_with("instruction at") && m.ends_with("restored") {
        return "Instrução restaurada".into();
    }
    if m == "watch stopped" {
        return "Parou de vigiar".into();
    }
    if m.starts_with("the game was closed") {
        return "O jogo foi fechado. O MeMetic reconecta sozinho quando ele abrir de novo.".into();
    }
    if let Some(rest) = m.strip_prefix("profile: ") {
        let n = rest.split_whitespace().next().unwrap_or("0");
        return format!("{n} cheat(s) deste jogo restaurado(s)");
    }
    if m.contains("cheat(s) pointed to temporary addresses") {
        let n = m.split_whitespace().next().unwrap_or("0");
        return format!(
            "{n} cheat(s) usavam endereços temporários da última vez que o jogo rodou e foram removidos. \
             Procure de novo em Encontrar e use \"Tornar permanente\" para não perder na próxima vez."
        );
    }
    if m.contains("change(s) undone") {
        let num = |key: &str| -> usize {
            m.split(", ").chain(std::iter::once(m)).find(|p| p.contains(key)).and_then(|p| p.split_whitespace().next()?.parse().ok()).unwrap_or(0)
        };
        let mut s = format!("{} alteração(ões) desfeita(s)", num("change(s) undone"));
        let kept = num("left alone");
        if kept > 0 {
            s.push_str(&format!("; {kept} mantida(s) porque o jogo já mudou o valor depois"));
        }
        return s;
    }
    m.to_owned()
}
