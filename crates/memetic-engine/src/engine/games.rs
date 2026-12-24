//! "Which game do you want to change?" — probable games first, without attaching.

use super::Engine;
use crate::protocol::GameRow;
use memetic_os_linux::{is_descendant_of, list_processes, ptrace_scope};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Windows helper processes that Wine/Proton/Steam run next to every game.
const WINE_SYSTEM: &[&str] = &[
    "explorer.exe", "services.exe", "winedevice.exe", "plugplay.exe", "svchost.exe", "rpcss.exe", "start.exe", "conhost.exe",
    "wineboot.exe", "steam.exe", "steamwebhelper.exe", "rundll32.exe", "tabtip.exe", "winemenubuilder.exe", "mscorsvw.exe",
    "iexplore.exe", "cmd.exe", "crashpad_handler.exe", "unitycrashhandler64.exe", "unitycrashhandler32.exe", "easyanticheat.exe",
    "ping.exe", "xalia.exe", "reg.exe", "regedit.exe", "msiexec.exe", "taskmgr.exe", "control.exe", "notepad.exe", "winecfg.exe",
];

fn memory_mb(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()))
        .map_or(0, |kb| kb / 1024)
}

/// File names mapped by the process (no ptrace needed for /proc/<pid>/maps of our own user).
pub(super) fn mapped_names(pid: u32) -> BTreeSet<String> {
    std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_whitespace().nth(5))
        .filter(|p| p.starts_with('/'))
        .filter_map(|p| p.rsplit('/').next().map(str::to_owned))
        .collect()
}

/// Directories whose files hint at the engine. The working directory only counts
/// for Wine/Proton processes (there it is the game folder; a file manager or a
/// shell merely *browsing* a game folder must not look like the game).
fn dirs(pid: u32, wine: bool) -> Vec<PathBuf> {
    let mut d = Vec::new();
    if wine && let Ok(c) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
        d.push(c);
    }
    if let Ok(e) = std::fs::read_link(format!("/proc/{pid}/exe"))
        && let Some(p) = e.parent()
    {
        d.push(p.to_path_buf());
    }
    d
}

impl Engine {
    pub(super) fn games(&self, all: bool) -> Vec<GameRow> {
        let me = std::process::id();
        // SAFETY: geteuid never fails.
        let root = unsafe { libc::geteuid() } == 0;
        let open_scope = ptrace_scope() == Some(0) || root;
        let mut rows: Vec<GameRow> = list_processes()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.pid != me && !p.cmdline.is_empty())
            .filter_map(|p| {
                // Windows image name for Wine processes ("C:\\Games\\Game.exe ..." → "Game.exe");
                // otherwise the real executable (some apps rewrite argv into one long string).
                let argv0 = p.cmdline[0].trim().to_owned();
                let lower_argv = argv0.to_ascii_lowercase();
                let exe_name = match lower_argv.find(".exe") {
                    Some(end) => {
                        let path = &argv0[..end + 4];
                        path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
                    }
                    None => p
                        .exe
                        .as_ref()
                        .and_then(|e| e.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.name.clone()),
                };
                let lower = exe_name.to_ascii_lowercase();
                let names = mapped_names(p.pid);
                let wine = lower.ends_with(".exe") || names.iter().any(|n| n == "ntdll.so" || n == "wine-preloader" || n == "wine64-preloader");
                if wine && WINE_SYSTEM.contains(&lower.as_str()) && !all {
                    return None;
                }
                // MeMetic's own programs are never games.
                if matches!(lower.as_str(), "memetic" | "memetic-gui" | "memetic-launch") {
                    return None;
                }
                let names_v: Vec<String> = names.into_iter().collect();
                let dirs = dirs(p.pid, wine);
                let engine = memetic_engines::detect::detect_names(&names_v, &dirs).into_iter().next().map(|d| d.engine);
                let anticheat = memetic_engines::guard::anticheat(&names_v, &[]).filter(|a| a.active).map(|a| a.name.to_owned());
                let child = is_descendant_of(p.pid, me);
                // Plain Node/Electron apps (chat clients, editors) and Python programs are not
                // games by themselves; RPG Maker/NW.js and Ren'Py are.
                let game_engine = engine.as_deref().is_some_and(|e| !e.starts_with("Node.js") && e != "Python");
                let likely_game = game_engine || (wine && lower.ends_with(".exe")) || child;
                if !all && !likely_game {
                    return None;
                }
                let name = if wine && lower.ends_with(".exe") { exe_name[..exe_name.len() - 4].to_owned() } else { exe_name.clone() };
                Some(GameRow {
                    pid: p.pid,
                    name: if name.is_empty() { p.name.clone() } else { name },
                    command: p.cmdline.join(" "),
                    engine,
                    wine,
                    memory_mb: memory_mb(p.pid),
                    attachable: (child || open_scope) && anticheat.is_none(),
                    likely_game,
                    online: likely_game && !memetic_os_linux::internet_peers(p.pid).is_empty(),
                    anticheat,
                    steam_app: memetic_os_linux::steam::app_of_process(p.pid),
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            b.likely_game.cmp(&a.likely_game).then(b.attachable.cmp(&a.attachable)).then(b.memory_mb.cmp(&a.memory_mb))
        });
        rows
    }
}
