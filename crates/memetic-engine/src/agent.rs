//! The agent: serves one [`Engine`] to any number of local clients over a
//! Unix socket, using newline-delimited JSON (`Request` in, `Result<Reply, String>` out).
//!
//! Sockets live in `$XDG_RUNTIME_DIR/memetic/agent-<pid>.sock` (directory 0700,
//! socket 0600), so only the same user can talk to an agent.

use crate::engine::Engine;
use crate::protocol::{Reply, Request};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub type SharedEngine = Arc<Mutex<Engine>>;

/// Create a shared engine (supports background features such as hotkeys).
pub fn new_shared() -> SharedEngine {
    Engine::shared()
}

/// `$XDG_RUNTIME_DIR/memetic` (fallback `/tmp/memetic-<uid>`), created 0700.
pub fn socket_dir() -> io::Result<PathBuf> {
    // SAFETY: getuid never fails.
    let uid = unsafe { libc::getuid() };
    let dir = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) => PathBuf::from(d).join("memetic"),
        None => PathBuf::from(format!("/tmp/memetic-{uid}")),
    };
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    let meta = std::fs::metadata(&dir)?;
    if meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} must be owned by you with mode 0700", dir.display())));
    }
    Ok(dir)
}

pub fn default_socket_path() -> io::Result<PathBuf> {
    Ok(socket_dir()?.join(format!("agent-{}.sock", std::process::id())))
}

/// Live agent sockets, newest first. Stale sockets (dead agents) are removed.
pub fn find_agents() -> Vec<PathBuf> {
    let Ok(dir) = socket_dir() else { return Vec::new() };
    let mut socks: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "sock"))
        .filter(|p| {
            let alive = UnixStream::connect(p).is_ok();
            if !alive {
                let _ = std::fs::remove_file(p);
            }
            alive
        })
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    socks.sort_by_key(|s| std::cmp::Reverse(s.0));
    socks.into_iter().map(|(_, p)| p).collect()
}

/// A running server; removes its socket file when dropped.
pub struct AgentServer {
    path: PathBuf,
}

impl AgentServer {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for AgentServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Start serving `engine` on `path` (one thread per client).
pub fn serve(engine: SharedEngine, path: PathBuf) -> io::Result<AgentServer> {
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let engine = engine.clone();
            std::thread::spawn(move || {
                let _ = handle_client(engine, stream);
            });
        }
    });
    Ok(AgentServer { path })
}

fn handle_client(engine: SharedEngine, stream: UnixStream) -> io::Result<()> {
    let mut out = stream.try_clone()?;
    for line in BufReader::new(stream).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let result: Result<Reply, String> = match serde_json::from_str::<Request>(&line) {
            Ok(req) => engine.lock().unwrap_or_else(|p| p.into_inner()).handle(req),
            Err(e) => Err(format!("bad request: {e}")),
        };
        let mut json = serde_json::to_string(&result).map_err(io::Error::other)?;
        json.push('\n');
        out.write_all(json.as_bytes())?;
    }
    Ok(())
}

/// Blocking client for an agent socket.
pub struct AgentClient {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl AgentClient {
    pub fn connect(path: &Path) -> io::Result<Self> {
        let s = UnixStream::connect(path)?;
        Ok(Self { writer: s.try_clone()?, reader: BufReader::new(s) })
    }

    pub fn call(&mut self, req: &Request) -> Result<Reply, String> {
        let mut json = serde_json::to_string(req).map_err(|e| e.to_string())?;
        json.push('\n');
        self.writer.write_all(json.as_bytes()).map_err(|e| format!("agent connection: {e}"))?;
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err("agent closed the connection".into()),
            Ok(_) => serde_json::from_str::<Result<Reply, String>>(&line).map_err(|e| format!("bad reply from agent: {e}"))?,
            Err(e) => Err(format!("agent connection: {e}")),
        }
    }
}
