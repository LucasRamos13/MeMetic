//! Per-game profiles: each game's cheat list is saved automatically and comes
//! back when MeMetic connects to that game again (also after a restart).
//!
//! Profiles live in `$XDG_DATA_HOME/memetic/profiles/<game>.mmt` (outside the
//! project, on the user's machine only).
//!
//! Entries at plain addresses (heap values found by a search, Python variable
//! slots) are only valid in the process they were found in: when the game
//! restarts they are dropped instead of writing to memory that now holds
//! something else. Module-relative entries and pointer chains survive.

use super::{Engine, windows_exe_name};
use memetic_core::{Pid, ProcessInfo};
use memetic_os_linux::{is_descendant_of, list_processes, ptrace_scope};
use memetic_table::{Base, Table};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const REATTACH_EVERY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct ProfileState {
    /// Off for library users/tests (`Engine::new`); on for the agent, CLI and GUI.
    pub(super) enabled: bool,
    /// Game the current table belongs to.
    key: Option<String>,
    /// Process the table's plain-address entries were made in.
    table_pid: Option<Pid>,
    /// Reconnect automatically when this game starts again.
    reattach: bool,
    last_saved: Option<String>,
    checked: Option<Instant>,
}

/// Stable identity of a game: its folder and executable ("Game/Game.exe").
pub(super) fn game_key(info: &ProcessInfo) -> String {
    let path = match windows_exe_name(info) {
        Some(_) => {
            let a0 = info.cmdline[0].trim();
            let end = a0.to_ascii_lowercase().find(".exe").map_or(a0.len(), |i| i + 4);
            a0[..end].to_owned()
        }
        None => info.exe.as_ref().map(|e| e.display().to_string()).unwrap_or_else(|| info.name.clone()),
    };
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    parts[parts.len().saturating_sub(2)..].join("/").to_lowercase()
}

/// `MEMETIC_PROFILES_DIR` overrides the location (`off` disables profiles).
fn profiles_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("MEMETIC_PROFILES_DIR") {
        return (d != "off").then(|| PathBuf::from(d));
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("memetic/profiles"))
}

pub(super) fn profile_path(key: &str) -> Option<PathBuf> {
    let file: String = key.chars().map(|c| if c.is_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    Some(profiles_dir()?.join(format!("{file}.mmt")))
}

/// Keep only entries that are valid in any run of the game; returns how many were dropped.
fn strip_session_entries(t: &mut Table) -> usize {
    let before = t.entries.len();
    t.entries.retain(|e| matches!(e.address.base, Base::Symbol(_)));
    before - t.entries.len()
}

fn dropped_msg(n: usize) -> String {
    format!(
        "{n} cheat(s) pointed to temporary addresses of the previous run and were removed: \
         search for them again (or make them permanent with a pointer scan)"
    )
}

impl Engine {
    /// Called while attaching to `info`, before the table's freezes are applied.
    pub(super) fn profile_on_attach(&mut self, info: &ProcessInfo) -> Vec<String> {
        if !self.profiles.enabled {
            return Vec::new();
        }
        let key = game_key(info);
        let mut msgs = Vec::new();
        let same_game = self.profiles.key.as_deref() == Some(key.as_str());
        if same_game {
            // Same game, new run: drop entries made at addresses of the old process.
            if self.profiles.table_pid.is_some_and(|p| p != info.pid) {
                let n = strip_session_entries(&mut self.table);
                if n > 0 {
                    msgs.push(dropped_msg(n));
                }
            }
        } else if self.profiles.key.is_some() || self.table.entries.is_empty() && self.table.scripts.is_empty() {
            // Another game (or nothing loaded yet): switch to this game's profile.
            self.table = Table::default();
            self.table_path = None;
            self.scripts_enabled.clear();
            self.script_allocs.clear();
            if let Some(path) = profile_path(&key).filter(|p| p.exists()) {
                match Table::load(&path) {
                    Ok(mut t) => {
                        let n = strip_session_entries(&mut t);
                        msgs.push(format!("profile: {} cheat(s) of this game restored", t.entries.len()));
                        if n > 0 {
                            msgs.push(dropped_msg(n));
                        }
                        self.table = t;
                    }
                    Err(e) => msgs.push(format!("profile {}: {e}", path.display())),
                }
            }
        }
        // Otherwise: a table was loaded before attaching (memetic-launch --table): adopt it.
        if self.table.game.process.is_none() {
            self.table.game.process = Some(windows_exe_name(info).unwrap_or_else(|| info.name.clone()));
        }
        self.profiles.key = Some(key);
        self.profiles.table_pid = Some(info.pid);
        self.profiles.reattach = true;
        self.profiles.last_saved = self.table.to_toml().ok();
        msgs
    }

    /// Explicit detach: stop following the game.
    pub(super) fn profile_forget_reattach(&mut self) {
        self.profiles.reattach = false;
    }

    /// Save the table to the game's profile if it changed.
    pub(super) fn profile_autosave(&mut self) {
        let Some(key) = &self.profiles.key else { return };
        let Ok(text) = self.table.to_toml() else { return };
        if self.profiles.last_saved.as_deref() == Some(text.as_str()) {
            return;
        }
        let Some(path) = profile_path(key) else { return };
        if path.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&path, &text).is_ok() {
            self.profiles.last_saved = Some(text);
        }
    }

    /// Where the current game's profile is saved (for the UI).
    pub(super) fn profile_file(&self) -> Option<PathBuf> {
        self.profiles.key.as_deref().and_then(profile_path)
    }

    /// Game closed → detach; the same game started again → reconnect.
    pub(super) fn reattach_tick(&mut self) {
        if self.profiles.checked.is_some_and(|t| t.elapsed() < REATTACH_EVERY) {
            return;
        }
        self.profiles.checked = Some(Instant::now());
        // Reap games we started ourselves so they don't linger as zombies.
        self.children.retain_mut(|c| c.try_wait().ok().flatten().is_none());
        if let Some(pid) = self.info.as_ref().map(|i| i.pid) {
            if !std::path::Path::new(&format!("/proc/{pid}")).exists() || is_zombie(pid) {
                self.detach();
                self.events.push_back("the game was closed: MeMetic reconnects when it starts again".into());
            }
            return;
        }
        if !self.profiles.enabled || !self.profiles.reattach {
            return;
        }
        let Some(key) = self.profiles.key.clone() else { return };
        let me = std::process::id();
        let open = ptrace_scope() == Some(0);
        let found = list_processes()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.pid != me && !p.cmdline.is_empty() && (open || is_descendant_of(p.pid, me)))
            .find(|p| game_key(p) == key);
        if let Some(p) = found {
            // Give the game a moment to load its modules before attaching.
            std::thread::sleep(Duration::from_millis(300));
            match self.attach(&p.pid.to_string()) {
                Ok(r) => {
                    self.events.push_back(format!("reconnected to {}", self.attach_info().map(|a| a.name).unwrap_or_default()));
                    // Only what matters after a reconnect (not the engine hints).
                    self.events.extend(r.messages.into_iter().filter(|m| m.starts_with("warning:") || m.contains("cheat(s)")));
                }
                Err(e) => {
                    self.profiles.reattach = false;
                    self.events.push_back(e);
                }
            }
        }
    }
}

fn is_zombie(pid: Pid) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| s.rsplit_once(')').map(|(_, r)| r.trim_start().starts_with('Z')))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(cmd: &str, exe: &str) -> ProcessInfo {
        ProcessInfo { pid: 1, name: "x".into(), cmdline: vec![cmd.into()], exe: Some(exe.into()) }
    }

    #[test]
    fn keys() {
        assert_eq!(game_key(&info("Z:\\games\\My Game\\Game.exe   ", "/usr/bin/wine64-preloader")), "my game/game.exe");
        assert_eq!(game_key(&info("C:\\Game.exe", "/usr/bin/wine")), "c:/game.exe");
        assert_eq!(game_key(&info("./run", "/opt/games/Hero/bin/hero")), "bin/hero");
        assert_eq!(profile_path("my game/game.exe").unwrap().file_name().unwrap(), "my_game_game.exe.mmt");
    }
}
