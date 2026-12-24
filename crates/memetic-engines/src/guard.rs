//! Single-player guard: recognise anti-cheat software.
//!
//! MeMetic is for single-player games. A game whose anti-cheat is *running* is
//! protecting an online experience, so MeMetic refuses to touch it (and offers no
//! way around that). Anti-cheat files that are installed but not loaded are common
//! in games with an optional online mode: that only produces a warning.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntiCheat {
    pub name: &'static str,
    /// Loaded in the process (otherwise only present in the game folder).
    pub active: bool,
}

/// (display name, module-name predicate on the lowercase file name).
type Rule = (&'static str, fn(&str) -> bool);

const MODULES: &[Rule] = &[
    ("Easy Anti-Cheat", |n| n.starts_with("easyanticheat")),
    ("BattlEye", |n| n.starts_with("beclient") || n.starts_with("bedaisy") || n.starts_with("beservice")),
    ("nProtect GameGuard", |n| n.starts_with("npgg") || n.starts_with("gamemon") || n == "gameguard.des"),
    ("XIGNCODE3", |n| n == "x3.xem" || n.starts_with("xigncode")),
    ("EQU8", |n| n.starts_with("equ8")),
    ("PunkBuster", |n| n.starts_with("pbcl") || n.starts_with("pbsv") || n.starts_with("pbag")),
    ("Anti-Cheat Expert", |n| n.starts_with("ace-base") || n.starts_with("ace-ats") || n.contains("anticheatexpert")),
    ("mhyprot", |n| n.starts_with("mhyprot")),
    ("HackShield", |n| n == "ehsvc.dll" || n.starts_with("hshield")),
    ("BlackCipher", |n| n.starts_with("blackcipher")),
    ("Vanguard", |n| n.starts_with("vgk") && n.ends_with(".sys")),
    ("anti-cheat", |n| n.contains("anticheat") || n.contains("anti-cheat") || n.contains("anti_cheat")),
];

/// Folders anti-cheat installers leave next to the game.
const FOLDERS: &[(&str, &str)] = &[
    ("Easy Anti-Cheat", "easyanticheat"),
    ("BattlEye", "battleye"),
    ("nProtect GameGuard", "gameguard"),
    ("XIGNCODE3", "xigncode"),
    ("EQU8", "equ8"),
];

fn by_module(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    MODULES.iter().find(|(_, p)| p(&n)).map(|(name, _)| *name)
}

/// Check loaded module file names (and the game folders for installed-only anti-cheat).
pub fn anticheat(modules: &[String], dirs: &[PathBuf]) -> Option<AntiCheat> {
    if let Some(name) = modules.iter().find_map(|m| by_module(m)) {
        return Some(AntiCheat { name, active: true });
    }
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && let Some((name, _)) = FOLDERS.iter().find(|(_, f)| n == *f) {
                return Some(AntiCheat { name, active: false });
            }
            if !is_dir && let Some(name) = by_module(&n).filter(|_| n.ends_with(".dll") || n.ends_with(".so") || n.ends_with(".exe")) {
                return Some(AntiCheat { name, active: false });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn loaded_modules() {
        let ac = anticheat(&s(&["libc.so.6", "easyanticheat_x64.so"]), &[]).unwrap();
        assert_eq!(ac, AntiCheat { name: "Easy Anti-Cheat", active: true });
        assert_eq!(anticheat(&s(&["BEClient_x64.dll"]), &[]).unwrap().name, "BattlEye");
        assert!(anticheat(&s(&["libc.so.6", "UnityPlayer.dll", "libpython3.12.so", "pbr_shader.so"]), &[]).is_none());
    }

    #[test]
    fn installed_only() {
        let dir = std::env::temp_dir().join(format!("memetic-guard-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("EasyAntiCheat")).unwrap();
        let ac = anticheat(&s(&["libc.so.6"]), std::slice::from_ref(&dir)).unwrap();
        assert_eq!(ac, AntiCheat { name: "Easy Anti-Cheat", active: false });
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
