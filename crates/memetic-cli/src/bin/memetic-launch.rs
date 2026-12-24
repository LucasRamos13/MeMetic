//! `memetic-launch`: run a game under a MeMetic agent.
//!
//! Steam → Properties → Launch Options:
//! ```text
//! memetic-launch %command%
//! memetic-launch --table ~/tables/game.mmt %command%   # auto-attach + apply the table's freezes
//! memetic-launch --hotkeys --table game.mmt %command% # + the table's global hotkeys
//! ```
//! Then, from any terminal: `memetic --agent`.
//!
//! The launcher becomes a child subreaper, so the game stays its descendant
//! even after Wine's double fork, and attaching works with ptrace_scope=1
//! without root. It exits with the game's exit code.

#[cfg(target_os = "linux")]
static CHILD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Forward termination signals to the game (Steam's "Stop" sends SIGTERM), so we
/// exit through the normal path (socket removed, game's exit code propagated).
#[cfg(target_os = "linux")]
extern "C" fn forward_signal(sig: libc::c_int) {
    let pid = CHILD.load(std::sync::atomic::Ordering::SeqCst);
    if pid > 0 {
        // SAFETY: kill is async-signal-safe.
        unsafe { libc::kill(pid, sig) };
    }
}

#[cfg(target_os = "linux")]
fn main() {
    use memetic_engine::Request;
    use memetic_engine::agent::{default_socket_path, new_shared, serve};
    use memetic_engine::protocol::{Data, Status};
    use std::process::Command;
    use std::time::Duration;

    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut table = None;
    let mut hotkeys = false;
    while let Some(a) = args.first() {
        match a.as_str() {
            "--hotkeys" => {
                hotkeys = true;
                args.remove(0);
            }
            "--table" if args.len() > 1 => {
                table = Some(args[1].clone());
                args.drain(..2);
            }
            "--" => {
                args.remove(0);
                break;
            }
            _ => break,
        }
    }
    if args.is_empty() {
        eprintln!("usage: memetic-launch [--table FILE.mmt|FILE.CT] [--hotkeys] [--] <command> [args...]   (Steam: memetic-launch %command%)");
        std::process::exit(2);
    }

    if let Err(e) = memetic_os_linux::become_subreaper() {
        eprintln!("memetic-launch: warning: cannot become subreaper ({e}); Wine/Proton games may not be attachable");
    }
    let engine = new_shared();
    if hotkeys {
        match engine.lock().unwrap().handle(Request::Hotkeys { enable: Some(true) }) {
            Ok(_) => eprintln!("memetic-launch: global hotkeys enabled"),
            Err(e) => eprintln!("memetic-launch: hotkeys unavailable: {e}"),
        }
    }
    let server = default_socket_path().and_then(|p| serve(engine.clone(), p));
    match &server {
        Ok(s) => eprintln!("memetic-launch: agent at {} — connect with: memetic --agent", s.path().display()),
        Err(e) => eprintln!("memetic-launch: warning: agent not started ({e}); launching the game anyway"),
    }

    let child = match Command::new(&args[0]).args(&args[1..]).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("memetic-launch: cannot start {}: {e}", args[0]);
            std::process::exit(127);
        }
    };
    let child_pid = child.id() as libc::pid_t;
    CHILD.store(child_pid, std::sync::atomic::Ordering::SeqCst);
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: installing an async-signal-safe handler.
        unsafe { libc::signal(sig, forward_signal as *const () as libc::sighandler_t) };
    }

    if table.is_none() {
        let engine = engine.clone();
        std::thread::spawn(move || auto_attach(&engine));
    }
    if let Some(path) = table {
        let engine = engine.clone();
        std::thread::spawn(move || {
            // Wait for the table's process to appear, then load (attach + freezes).
            loop {
                std::thread::sleep(Duration::from_secs(2));
                let mut e = engine.lock().unwrap_or_else(|p| p.into_inner());
                if let Ok(r) = e.handle(Request::Status)
                    && let Data::Status(Status { attached: Some(_), .. }) = r.data
                {
                    continue;
                }
                match e.handle(Request::Load { path: path.clone() }) {
                    Ok(r) if matches!(e.handle(Request::Status).map(|s| s.data), Ok(Data::Status(Status { attached: Some(_), .. }))) => {
                        for m in r.messages {
                            eprintln!("memetic-launch: {m}");
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        eprintln!("memetic-launch: table {path}: {err}");
                        return;
                    }
                }
            }
        });
    }

    // Reap everything (we are a subreaper) until the game's main process exits.
    // waitid(WEXITED) only consumes exits, never the ptrace stops the engine
    // relies on when injecting into the game (Auto Assembler alloc).
    let code = loop {
        // SAFETY: zeroed siginfo is a valid out-parameter.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: blocking waitid on any child with a valid siginfo pointer.
        let r = unsafe { libc::waitid(libc::P_ALL, 0, &mut info, libc::WEXITED | libc::__WALL) };
        if r != 0 {
            match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::EINTR) => continue, // a forwarded signal interrupted us
                _ => break 0,                  // ECHILD: nothing left to wait for
            }
        }
        // SAFETY: fields valid for a WEXITED result.
        let (pid, si_code, si_status) = unsafe { (info.si_pid(), info.si_code, info.si_status()) };
        if pid == child_pid {
            break if si_code == libc::CLD_EXITED { si_status } else { 128 + si_status };
        }
    };
    drop(server);
    std::process::exit(code);
}

/// Programs Steam/Proton run around the game that are never the game.
#[cfg(target_os = "linux")]
const WRAPPERS: &[&str] = &["reaper", "steam-launch-wrapper", "pressure-vessel-wrap", "pv-adverb", "srt-bwrap", "bwrap", "python3", "sh", "bash", "wineserver", "steam-runtime-launcher-service"];

/// Without a table: connect to the game as soon as it is clearly running (the
/// biggest Wine `.exe` or engine-detected process below us, seen twice in a row).
/// Only the first connection; after that the engine's per-game profile takes over
/// (it reconnects when the game restarts) and a manual disconnect is respected.
#[cfg(target_os = "linux")]
fn auto_attach(engine: &memetic_engine::agent::SharedEngine) {
    use memetic_engine::Request;
    use memetic_engine::protocol::{Data, Status};
    use std::time::{Duration, Instant};
    let me = std::process::id();
    let start = Instant::now();
    let mut last = None;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let mut e = engine.lock().unwrap_or_else(|p| p.into_inner());
        if let Ok(r) = e.handle(Request::Status)
            && let Data::Status(Status { attached: Some(_), .. }) = r.data
        {
            return;
        }
        let Ok(Data::Games { rows }) = e.handle(Request::Games { all: false }).map(|r| r.data) else { continue };
        let ours: Vec<_> = rows
            .into_iter()
            .filter(|g| g.anticheat.is_none() && g.attachable && memetic_os_linux::is_descendant_of(g.pid, me))
            .filter(|g| !WRAPPERS.contains(&g.name.as_str()))
            .collect();
        let real_engine = |g: &memetic_engine::protocol::GameRow| g.engine.as_deref().is_some_and(|n| !n.starts_with("Node.js") && n != "Python");
        let mut best = ours.iter().filter(|g| (g.wine && g.command.to_ascii_lowercase().contains(".exe")) || real_engine(g)).max_by_key(|g| g.memory_mb);
        // Native games without a known engine: the big process, once things settled.
        if best.is_none() && start.elapsed() > Duration::from_secs(20) {
            best = ours.iter().filter(|g| !g.wine && g.memory_mb >= 150).max_by_key(|g| g.memory_mb);
        }
        let Some(g) = best else {
            last = None;
            continue;
        };
        if last != Some(g.pid) {
            last = Some(g.pid);
            continue;
        }
        match e.handle(Request::Attach { target: g.pid.to_string() }) {
            Ok(r) => {
                eprintln!("memetic-launch: connected to {} (pid {})", g.name, g.pid);
                for m in r.messages {
                    eprintln!("memetic-launch: {m}");
                }
                return;
            }
            Err(err) => eprintln!("memetic-launch: cannot connect to {}: {err}", g.name),
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("memetic-launch: Linux only for now");
    std::process::exit(1);
}
