//! `memetic`: interactive memory scanner/editor.
//!
//! ```text
//! memetic                     local session (REPL); type 'help'
//! memetic <pid|name>          local session, attach first
//! memetic --agent [SOCKET]    control a running agent (e.g. started by memetic-launch)
//! memetic agent [--socket P]  run a standalone agent in the foreground
//! ```

#[cfg(target_os = "linux")]
mod app;

#[cfg(target_os = "linux")]
fn main() {
    use memetic_engine::agent::{AgentClient, default_socket_path, find_agents, new_shared, serve};
    use memetic_engine::init_launcher_process;
    use std::path::PathBuf;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let version = env!("CARGO_PKG_VERSION");
    match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!("usage: memetic [<pid|name>] | memetic --agent [SOCKET] | memetic agent [--socket PATH]");
        }
        Some("--agent") => {
            let path = match args.get(1) {
                Some(p) => PathBuf::from(p),
                None => match find_agents().into_iter().next() {
                    Some(p) => p,
                    None => {
                        eprintln!("memetic: no running agent (start a game with memetic-launch, or run 'memetic agent')");
                        std::process::exit(1);
                    }
                },
            };
            let client = AgentClient::connect(&path).unwrap_or_else(|e| {
                eprintln!("memetic: cannot connect to {}: {e}", path.display());
                std::process::exit(1);
            });
            app::run(app::Backend::Remote(client), Vec::new(), &format!("MeMetic {version} — connected to agent {}", path.display()));
        }
        Some("agent") => {
            init_launcher_process();
            let path = match args.iter().position(|a| a == "--socket").and_then(|i| args.get(i + 1)) {
                Some(p) => PathBuf::from(p),
                None => default_socket_path().expect("runtime dir"),
            };
            let engine = new_shared();
            let server = serve(engine, path).unwrap_or_else(|e| {
                eprintln!("memetic agent: {e}");
                std::process::exit(1);
            });
            eprintln!("memetic agent listening on {} (Ctrl-C to stop)", server.path().display());
            // SAFETY: pause() just sleeps until a signal arrives.
            unsafe { libc::pause() };
        }
        target => {
            let subreaper = init_launcher_process();
            let mut banner = format!("MeMetic {version} — type 'help'");
            if memetic_os_linux::ptrace_scope() == Some(1) {
                banner.push_str(&format!(
                    "\nnote: ptrace_scope=1 → attach works on processes started via 'spawn' (marked + in ps){}, or run with CAP_SYS_PTRACE",
                    if subreaper { "" } else { " [subreaper unavailable]" }
                ));
            }
            let initial = target.map(|t| vec![vec!["attach".to_owned(), t.to_owned()]]).unwrap_or_default();
            app::run(app::Backend::Local(new_shared()), initial, &banner);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("memetic: this platform's backend is not implemented yet (Linux only for now)");
    std::process::exit(1);
}
