//! Which game engine is this process running? From loaded modules and the
//! files next to the executable / in the working directory.

use crate::Encoding;
use memetic_binfmt::Module;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Detected {
    pub engine: String,
    /// Encoding to use for classic scans, when the engine boxes/tags numbers in place.
    pub encoding: Option<Encoding>,
    /// What to do next, for the user.
    pub hint: String,
}

fn has_module(modules: &[String], pred: impl Fn(&str) -> bool) -> bool {
    modules.iter().any(|m| pred(&m.to_ascii_lowercase()))
}

/// Does `dir` (or one of its direct subdirectories) contain an entry matching `pred`?
fn has_file(dirs: &[PathBuf], pred: &dyn Fn(&str) -> bool) -> bool {
    dirs.iter().any(|d| {
        let Ok(rd) = std::fs::read_dir(d) else { return false };
        rd.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if pred(&name) {
                return true;
            }
            e.file_type().is_ok_and(|t| t.is_dir())
                && std::fs::read_dir(e.path()).is_ok_and(|sub| sub.flatten().any(|s| pred(&s.file_name().to_string_lossy().to_ascii_lowercase())))
        })
    })
}

/// libpython3.X.so, or a python3.X executable with the interpreter linked in statically.
fn is_python_runtime(n: &str) -> bool {
    n.starts_with("libpython3")
        || n.strip_prefix("python3").is_some_and(|v| v.is_empty() || (v.starts_with('.') && v[1..].chars().all(|c| c.is_ascii_digit())))
}

/// Detect engines. `dirs`: executable directory and working directory.
pub fn detect(modules: &[Module], dirs: &[PathBuf]) -> Vec<Detected> {
    let names: Vec<String> = modules.iter().map(|m| m.name.clone()).collect();
    detect_names(&names, dirs)
}

/// Same, from module file names only (e.g. read from /proc/<pid>/maps without attaching).
pub fn detect_names(modules: &[String], dirs: &[PathBuf]) -> Vec<Detected> {
    let mut out = Vec::new();
    let file = |p: &dyn Fn(&str) -> bool| has_file(dirs, p);

    if has_module(modules, |n| n.starts_with("librenpython")) || file(&|n| n == "renpy") {
        out.push(Detected {
            engine: "Ren'Py (Python)".into(),
            encoding: None,
            hint: "values are Python objects: use 'pyfind <value>' (then 'pynext <new value>')".into(),
        });
    } else if has_module(modules, is_python_runtime) {
        out.push(Detected { engine: "Python".into(), encoding: None, hint: "use 'pyfind <value>'".into() });
    }

    let rpgmaker_mv = file(&|n| n == "rpg_core.js");
    let rpgmaker_mz = file(&|n| n == "rmmz_core.js");
    let nwjs = has_module(modules, |n| n == "nw.dll" || n.starts_with("libnw") || n == "nw" || n == "node.dll") || file(&|n| n == "package.nw");
    if rpgmaker_mv || rpgmaker_mz || nwjs {
        let what = if rpgmaker_mz {
            "RPG Maker MZ (NW.js / V8)"
        } else if rpgmaker_mv {
            "RPG Maker MV (NW.js / V8)"
        } else {
            "NW.js (V8)"
        };
        out.push(Detected {
            engine: what.into(),
            encoding: Some(Encoding::Smi),
            hint: "integers (gold, HP...) are V8 Smis: scans use the 'smi' encoding; if nothing is found try 'scanopt encoding smi64'".into(),
        });
    } else if has_module(modules, |n| n.starts_with("libnode") || n == "node" || n.starts_with("electron") || n.contains("libelectron")) || file(&|n| n == "app.asar") {
        out.push(Detected {
            engine: "Node.js / Electron (V8)".into(),
            encoding: Some(if has_module(modules, |n| n.starts_with("libnode") || n == "node") { Encoding::Smi64 } else { Encoding::Smi }),
            hint: "integers are V8 Smis: scans use the matching encoding".into(),
        });
    }

    if file(&|n| n.ends_with(".pck")) || has_module(modules, |n| n.contains("godot")) {
        out.push(Detected {
            engine: "Godot".into(),
            encoding: Some(Encoding::Godot),
            hint: "GDScript values are Variants: scans check the Variant type tag (int vs float)".into(),
        });
    }

    if file(&|n| n == "data.win" || n == "game.unx" || n == "game.ios" || n == "game.droid") {
        out.push(Detected {
            engine: "GameMaker".into(),
            encoding: Some(Encoding::GameMaker),
            hint: "GML numbers are doubles in RValues: scans use the 'gamemaker' encoding (integers match ±0.5)".into(),
        });
    }

    // globalgamemanagers only exists inside a Unity game's <Game>_Data folder.
    let unity = has_module(modules, |n| n.starts_with("unityplayer")) || file(&|n| n == "unityplayer.so" || n == "unityplayer.dll" || n == "globalgamemanagers");
    if unity {
        let il2cpp = has_module(modules, |n| n.starts_with("gameassembly"));
        let mono = has_module(modules, |n| n.contains("mono"));
        out.push(Detected {
            engine: format!("Unity ({})", if il2cpp { "IL2CPP" } else if mono { "Mono" } else { "scripting backend unknown" }),
            encoding: None,
            hint: "C# fields hold plain values: classic scans work (int → i32, float → f32, double → f64)".into(),
        });
    }

    if has_module(modules, |n| n.starts_with("liblove") || n == "love.dll") {
        out.push(Detected {
            engine: "LÖVE (LuaJIT)".into(),
            encoding: None,
            hint: "Lua numbers are plain doubles in LuaJIT: scan f64".into(),
        });
    } else if has_module(modules, |n| n.starts_with("libluajit") || n.starts_with("lua51.dll")) {
        out.push(Detected { engine: "LuaJIT".into(), encoding: None, hint: "numbers are plain doubles: scan f64".into() });
    } else if has_module(modules, |n| n.starts_with("liblua5.4") || n.starts_with("lua54")) {
        out.push(Detected { engine: "Lua 5.4".into(), encoding: Some(Encoding::Lua54), hint: "scans check the Lua type tag".into() });
    } else if has_module(modules, |n| n.starts_with("liblua5.3") || n.starts_with("lua53")) {
        out.push(Detected { engine: "Lua 5.3".into(), encoding: Some(Encoding::Lua53), hint: "scans check the Lua type tag".into() });
    }

    if has_module(modules, |n| n.ends_with("-shipping.exe") || n.ends_with("shipping.exe")) || file(&|n| n == "engine" ) && file(&|n| n.ends_with(".pak")) {
        out.push(Detected {
            engine: "Unreal Engine".into(),
            encoding: None,
            hint: "UObject properties hold plain values: classic scans + pointer scans work".into(),
        });
    }
    out
}

/// Directories worth looking at for a process: its executable's directory and cwd.
pub fn process_dirs(pid: u32, modules: &[Module]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(cwd) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
        dirs.push(cwd);
    }
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe"))
        && let Some(d) = exe.parent()
    {
        dirs.push(d.to_path_buf());
    }
    // Windows main executable mapped from a file (Wine/Proton).
    for m in modules {
        if m.pe().is_some_and(|p| !p.is_dll())
            && let Some(d) = m.path.as_deref().and_then(Path::parent)
        {
            dirs.push(d.to_path_buf());
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs
}
