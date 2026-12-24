//! MeMetic session engine.
//!
//! Everything a front-end needs (attach, modules, scans, tables, freezing)
//! behind [`Engine::handle`]`(`[`Request`]`) -> `[`Reply`]. The same requests
//! can be sent to an agent process over a Unix socket ([`agent`]), which is how
//! `memetic-launch` lets a CLI/GUI control a game started from Steam.
#![cfg(target_os = "linux")]

pub mod agent;
mod engine;
mod freezer;
mod parse;
pub mod protocol;

pub use engine::{Engine, EngineResult, windows_exe_name};
pub use parse::{parse_compare, parse_type, parse_value};
pub use protocol::{Data, Reply, Request};

/// Process-wide setup for anything that launches games: become a child
/// subreaper (keeps Wine/Proton processes attachable under ptrace_scope=1)
/// and reap exited orphans in the background. Returns whether subreaping works.
pub fn init_launcher_process() -> bool {
    let ok = memetic_os_linux::become_subreaper().is_ok();
    std::thread::spawn(|| {
        loop {
            memetic_os_linux::reap_orphans();
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
    ok
}
