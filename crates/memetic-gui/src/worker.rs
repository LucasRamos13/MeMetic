//! Runs engine requests off the UI thread so long scans never freeze the window.

use memetic_engine::agent::{AgentClient, SharedEngine};
use memetic_engine::{Reply, Request};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Once};

pub enum Backend {
    Local(SharedEngine),
    Remote(AgentClient),
}

/// Where a reply goes in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Status,
    Events,
    Engines,
    Games,
    Attach,
    /// Starting/refining a hunt (shows a busy state).
    Hunt,
    /// Periodic refresh of hunt candidates.
    HuntRefresh,
    /// Set/save/freeze a candidate: toast + refresh.
    HuntAction,
    Table,
    TableAction,
    Hotkeys,
    Scripts,
    Pointers,
    Watch,
    Lua,
    Options,
    Manual,
    ManualResults,
    Other,
}

enum Msg {
    Req(Purpose, Request),
    Switch(Backend),
}

pub struct Worker {
    tx: Sender<Msg>,
    rx: Receiver<(Purpose, Result<Reply, String>)>,
    in_flight: Vec<Purpose>,
    /// Agent socket in use (None: local session).
    pub agent: Option<PathBuf>,
    /// Join agents that appear later (off with --local / --agent).
    pub follow_agents: bool,
    lost: Arc<AtomicBool>,
}

/// A local engine; the first one also makes this process a subreaper.
pub fn local_backend() -> Backend {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        memetic_engine::init_launcher_process();
    });
    Backend::Local(memetic_engine::agent::new_shared())
}

impl Worker {
    pub fn start(backend: Backend, agent: Option<PathBuf>, follow_agents: bool, wake: impl Fn() + Send + 'static) -> Self {
        let (tx, req_rx) = channel::<Msg>();
        let (reply_tx, rx) = channel();
        let lost = Arc::new(AtomicBool::new(false));
        let lost2 = lost.clone();
        let mut backend = backend;
        std::thread::spawn(move || {
            for msg in req_rx {
                let (purpose, req) = match msg {
                    Msg::Switch(b) => {
                        backend = b;
                        lost2.store(false, Ordering::SeqCst);
                        continue;
                    }
                    Msg::Req(p, r) => (p, r),
                };
                let r = match &mut backend {
                    Backend::Local(e) => e.lock().unwrap_or_else(|p| p.into_inner()).handle(req),
                    Backend::Remote(c) => {
                        let r = c.call(&req);
                        if let Err(e) = &r
                            && e.starts_with("agent ")
                        {
                            lost2.store(true, Ordering::SeqCst);
                        }
                        r
                    }
                };
                if reply_tx.send((purpose, r)).is_err() {
                    break;
                }
                wake();
            }
        });
        Self { tx, rx, in_flight: Vec::new(), agent, follow_agents, lost }
    }

    /// Requests from now on go to `backend`.
    pub fn switch(&mut self, backend: Backend, agent: Option<PathBuf>) {
        self.agent = agent;
        let _ = self.tx.send(Msg::Switch(backend));
    }

    /// The agent went away (its game closed).
    pub fn agent_lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    pub fn send(&mut self, purpose: Purpose, req: Request) {
        self.in_flight.push(purpose);
        let _ = self.tx.send(Msg::Req(purpose, req));
    }

    /// Send only if no request with this purpose is pending (periodic refreshes).
    pub fn send_once(&mut self, purpose: Purpose, req: Request) {
        if !self.in_flight(purpose) {
            self.send(purpose, req);
        }
    }

    pub fn in_flight(&self, purpose: Purpose) -> bool {
        self.in_flight.contains(&purpose)
    }

    pub fn poll(&mut self) -> Vec<(Purpose, Result<Reply, String>)> {
        let out: Vec<_> = self.rx.try_iter().collect();
        for (p, _) in &out {
            if let Some(i) = self.in_flight.iter().position(|x| x == p) {
                self.in_flight.remove(i);
            }
        }
        out
    }
}
