//! `memetic-gui`: graphical front-end.
//!
//! ```text
//! memetic-gui                  joins a running agent (game started with memetic-launch) if any,
//!                              otherwise a local session
//! memetic-gui --local          always a local session
//! memetic-gui --agent [SOCKET] a specific agent
//! ```

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod dialogs;
#[cfg(target_os = "linux")]
mod icons;
#[cfg(target_os = "linux")]
mod pages;
#[cfg(target_os = "linux")]
mod theme;
#[cfg(target_os = "linux")]
mod toast;
#[cfg(target_os = "linux")]
mod widgets;
#[cfg(target_os = "linux")]
mod worker;

#[cfg(target_os = "linux")]
fn main() -> eframe::Result {
    use memetic_engine::agent::{AgentClient, find_agents};
    use std::path::PathBuf;
    use worker::{Backend, Worker, local_backend};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let local = args.iter().any(|a| a == "--local");
    let explicit = args.iter().position(|a| a == "--agent").map(|i| args.get(i + 1).cloned());
    // Default: join a running agent (a game started with memetic-launch), else a local
    // session that switches to an agent as soon as one starts.
    let agent = match &explicit {
        Some(path) => Some(path.clone().map(PathBuf::from).or_else(|| find_agents().into_iter().next()).unwrap_or_else(|| {
            eprintln!("memetic-gui: no running agent (start a game with memetic-launch)");
            std::process::exit(1);
        })),
        None if !local => find_agents().into_iter().next(),
        None => None,
    };
    let follow = !local && explicit.is_none();
    let (backend, agent, connection) = match agent.map(|p| (AgentClient::connect(&p), p)) {
        Some((Ok(client), path)) => (Backend::Remote(client), Some(path), app::REMOTE_LABEL.to_owned()),
        Some((Err(e), path)) => {
            eprintln!("memetic-gui: cannot connect to {}: {e}; using a local session", path.display());
            (local_backend(), None, app::LOCAL_LABEL.to_owned())
        }
        None => (local_backend(), None, app::LOCAL_LABEL.to_owned()),
    };

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([900.0, 600.0])
        .with_title("MeMetic")
        .with_app_id("memetic");
    // Window icon (X11/XWayland). On Wayland the compositor takes it from memetic.desktop via the app id.
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/memetic-256.png")) {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "MeMetic",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let worker = Worker::start(backend, agent, follow, move || ctx.request_repaint());
            Ok(Box::new(app::App::new(worker, connection, cc)))
        }),
    )
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("memetic-gui: Linux only for now");
}
