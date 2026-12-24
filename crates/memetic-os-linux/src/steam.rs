//! Steam integration: installed games and their launch options.
//!
//! Steam keeps per-game launch options in
//! `userdata/<account>/config/localconfig.vdf` under
//! `UserLocalConfigStore/Software/Valve/Steam/apps/<appid>/LaunchOptions`.
//! Steam reads that file at startup and rewrites it when it exits, so edits are
//! only safe while Steam is closed.
//!
//! Edits are surgical: only the bytes of one value change, the rest of the file
//! is kept byte for byte. A backup of the original is kept next to it.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- VDF (KeyValues text)

#[derive(Debug)]
enum Value {
    /// Byte range of the raw (still escaped) text between the quotes.
    Str(std::ops::Range<usize>),
    /// Children, and the byte offset of the closing brace.
    Obj(Vec<Node>, usize),
}

#[derive(Debug)]
struct Node {
    key: String,
    value: Value,
}

fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut it = raw.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

enum Tok {
    Str(std::ops::Range<usize>),
    Open,
    Close(usize),
    End,
}

impl Parser<'_> {
    fn next(&mut self) -> io::Result<Tok> {
        loop {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.s[self.i..].starts_with(b"//") {
                while self.i < self.s.len() && self.s[self.i] != b'\n' {
                    self.i += 1;
                }
                continue;
            }
            // Platform conditionals ("[$WIN32]") are ignored.
            if self.i < self.s.len() && self.s[self.i] == b'[' {
                while self.i < self.s.len() && self.s[self.i] != b']' {
                    self.i += 1;
                }
                self.i = (self.i + 1).min(self.s.len());
                continue;
            }
            break;
        }
        let Some(&c) = self.s.get(self.i) else { return Ok(Tok::End) };
        match c {
            b'{' => {
                self.i += 1;
                Ok(Tok::Open)
            }
            b'}' => {
                self.i += 1;
                Ok(Tok::Close(self.i - 1))
            }
            b'"' => {
                let start = self.i + 1;
                let mut j = start;
                while j < self.s.len() && self.s[j] != b'"' {
                    j += if self.s[j] == b'\\' { 2 } else { 1 };
                }
                if j >= self.s.len() {
                    return Err(bad("unterminated string"));
                }
                self.i = j + 1;
                Ok(Tok::Str(start..j))
            }
            _ => {
                let start = self.i;
                while self.i < self.s.len() && !self.s[self.i].is_ascii_whitespace() && !b"{}\"".contains(&self.s[self.i]) {
                    self.i += 1;
                }
                Ok(Tok::Str(start..self.i))
            }
        }
    }

    /// Parses key/value pairs until a closing brace (`nested`) or the end of the text.
    fn object(&mut self, text: &str, nested: bool) -> io::Result<(Vec<Node>, usize)> {
        let mut nodes = Vec::new();
        loop {
            match self.next()? {
                Tok::End if !nested => return Ok((nodes, self.s.len())),
                Tok::Close(at) if nested => return Ok((nodes, at)),
                Tok::Str(k) => {
                    let key = unescape(&text[k]);
                    let value = match self.next()? {
                        Tok::Str(v) => Value::Str(v),
                        Tok::Open => {
                            let (children, close) = self.object(text, true)?;
                            Value::Obj(children, close)
                        }
                        _ => return Err(bad("key without value")),
                    };
                    nodes.push(Node { key, value });
                }
                _ => return Err(bad("unexpected brace")),
            }
        }
    }
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("Steam config file: {what}"))
}

fn parse(text: &str) -> io::Result<Vec<Node>> {
    Parser { s: text.as_bytes(), i: 0 }.object(text, false).map(|(n, _)| n)
}

fn child<'a>(nodes: &'a [Node], key: &str) -> Option<&'a Node> {
    nodes.iter().find(|n| n.key.eq_ignore_ascii_case(key))
}

fn obj<'a>(nodes: &'a [Node], path: &[&str]) -> Option<(&'a [Node], usize)> {
    let (first, rest) = path.split_first()?;
    match &child(nodes, first)?.value {
        Value::Obj(c, close) if rest.is_empty() => Some((c, *close)),
        Value::Obj(c, _) => obj(c, rest),
        Value::Str(_) => None,
    }
}

fn string(text: &str, nodes: &[Node], key: &str) -> Option<String> {
    match &child(nodes, key)?.value {
        Value::Str(r) => Some(unescape(&text[r.clone()])),
        Value::Obj(..) => None,
    }
}

const APPS: [&str; 5] = ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"];

/// Tabs before the line holding byte `at`.
fn indent_of(text: &str, at: usize) -> usize {
    let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
    text[line..at].bytes().take_while(|&b| b == b'\t').count()
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |n| n + 1)
}

/// Launch options of `appid` in a localconfig text ("" when none are set).
pub fn read_launch_options(text: &str, appid: u32) -> io::Result<String> {
    let root = parse(text)?;
    let Some((apps, _)) = obj(&root, &APPS) else { return Ok(String::new()) };
    let Some((app, _)) = obj(apps, &[&appid.to_string()]) else { return Ok(String::new()) };
    Ok(string(text, app, "LaunchOptions").unwrap_or_default())
}

/// `text` with the launch options of `appid` set to `value`. Every other byte is kept.
pub fn write_launch_options(text: &str, appid: u32, value: &str) -> io::Result<String> {
    let root = parse(text)?;
    let (apps, apps_close) = obj(&root, &APPS).ok_or_else(|| bad("no apps section"))?;
    let v = escape(value);
    let id = appid.to_string();
    let mut out = text.to_owned();
    match obj(apps, &[&id]) {
        Some((app, close)) => match child(app, "LaunchOptions").map(|n| &n.value) {
            Some(Value::Str(r)) => out.replace_range(r.clone(), &v),
            Some(Value::Obj(..)) => return Err(bad("LaunchOptions is not a value")),
            None => {
                let at = line_start(text, close);
                let tabs = "\t".repeat(indent_of(text, close) + 1);
                out.insert_str(at, &format!("{tabs}\"LaunchOptions\"\t\t\"{v}\"\n"));
            }
        },
        None => {
            let at = line_start(text, apps_close);
            let t1 = "\t".repeat(indent_of(text, apps_close) + 1);
            out.insert_str(at, &format!("{t1}\"{id}\"\n{t1}{{\n{t1}\t\"LaunchOptions\"\t\t\"{v}\"\n{t1}}}\n"));
        }
    }
    // Never hand back something Steam could not read, or that says something else.
    if read_launch_options(&out, appid)? != value {
        return Err(bad("edit did not read back"));
    }
    Ok(out)
}

// ---------------------------------------------------------------- launch option text

/// Name of the wrapper MeMetic puts in launch options.
pub const LAUNCHER: &str = "memetic-launch";

/// The launch options already open the game through MeMetic.
pub fn uses_memetic(options: &str) -> bool {
    options.contains(LAUNCHER)
}

fn quote(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

/// Launch options with MeMetic added, keeping what the player had:
/// `""` → `"…/memetic-launch" %command%`;
/// `gamemoderun %command% -novid` → `gamemoderun "…/memetic-launch" %command% -novid`;
/// `-novid` (game arguments only) → `"…/memetic-launch" %command% -novid`.
pub fn with_memetic(options: &str, launcher: &Path) -> String {
    if uses_memetic(options) {
        return options.to_owned();
    }
    let wrapper = quote(launcher);
    let o = options.trim();
    if o.is_empty() {
        format!("{wrapper} %command%")
    } else if let Some(at) = o.find("%command%") {
        format!("{}{wrapper} {}", &o[..at], &o[at..])
    } else {
        format!("{wrapper} %command% {o}")
    }
}

/// Launch options with MeMetic taken out again. If only `%command%` is left, the
/// options become empty (Steam's default).
pub fn without_memetic(options: &str) -> String {
    let words = split_words(options);
    let kept: Vec<&str> = words.iter().filter(|w| !w.contains(LAUNCHER)).map(|w| w.as_str()).collect();
    let joined = kept.join(" ");
    if joined.trim() == "%command%" { String::new() } else { joined }
}

/// Splits on spaces, keeping quoted parts ("a b" stays one word, quotes included).
fn split_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

// ---------------------------------------------------------------- the Steam install

/// One Steam installation (native or Flatpak) and the account that used it last.
#[derive(Debug, Clone)]
pub struct Steam {
    pub root: PathBuf,
    pub flatpak: bool,
    /// `userdata/<account>/config/localconfig.vdf` of the most recent account.
    pub config: Option<PathBuf>,
}

/// An installed game (tools such as Proton and runtimes are left out).
#[derive(Debug, Clone, PartialEq)]
pub struct SteamGame {
    pub appid: u32,
    pub name: String,
    pub launch_options: String,
    /// Unix time of the last launch (0 if never).
    pub last_played: u64,
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

impl Steam {
    /// The Steam installation, if any. Native wins over Flatpak.
    /// `MEMETIC_STEAM_ROOT` points at another folder (tests, unusual installs).
    pub fn find() -> Option<Steam> {
        if let Some(r) = std::env::var_os("MEMETIC_STEAM_ROOT") {
            let r = PathBuf::from(r);
            return r.join("steamapps").is_dir().then(|| Steam::at(r, false));
        }
        let home = home()?;
        let native = [home.join(".local/share/Steam"), home.join(".steam/steam")];
        for r in native {
            if r.join("steamapps").is_dir() {
                return Some(Steam::at(r.canonicalize().unwrap_or(r), false));
            }
        }
        let fp = home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
        fp.join("steamapps").is_dir().then(|| Steam::at(fp, true))
    }

    /// A Steam folder at `root` (tests point this at a fake one).
    pub fn at(root: PathBuf, flatpak: bool) -> Steam {
        let config = current_config(&root);
        Steam { root, flatpak, config }
    }

    /// Steam libraries (the main folder plus extra drives).
    fn libraries(&self) -> Vec<PathBuf> {
        let mut libs = vec![self.root.clone()];
        if let Ok(text) = std::fs::read_to_string(self.root.join("steamapps/libraryfolders.vdf"))
            && let Ok(root) = parse(&text)
            && let Some((folders, _)) = obj(&root, &["libraryfolders"])
        {
            for f in folders {
                if let Value::Obj(c, _) = &f.value
                    && let Some(p) = string(&text, c, "path")
                {
                    let p = PathBuf::from(p);
                    let same = libs.iter().any(|l| l.canonicalize().ok() == p.canonicalize().ok());
                    if !same && p.join("steamapps").is_dir() {
                        libs.push(p);
                    }
                }
            }
        }
        libs
    }

    /// Installed games, most recently played first.
    pub fn games(&self) -> Vec<SteamGame> {
        let config = self.config.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let parsed = parse(&config).unwrap_or_default();
        let apps = obj(&parsed, &APPS).map(|(a, _)| a);
        let mut seen = HashMap::new();
        for lib in self.libraries() {
            let Ok(dir) = std::fs::read_dir(lib.join("steamapps")) else { continue };
            for e in dir.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
                let Ok(root) = parse(&text) else { continue };
                let Some((st, _)) = obj(&root, &["AppState"]) else { continue };
                let (Some(id), Some(title)) = (string(&text, st, "appid").and_then(|s| s.parse::<u32>().ok()), string(&text, st, "name")) else {
                    continue;
                };
                if is_tool(&title) {
                    continue;
                }
                let app = apps.and_then(|a| obj(a, &[&id.to_string()])).map(|(a, _)| a);
                let launch_options = app.and_then(|a| string(&config, a, "LaunchOptions")).unwrap_or_default();
                let last_played = app.and_then(|a| string(&config, a, "LastPlayed")).and_then(|s| s.parse().ok()).unwrap_or(0);
                seen.insert(id, SteamGame { appid: id, name: title, launch_options, last_played });
            }
        }
        let mut games: Vec<SteamGame> = seen.into_values().collect();
        games.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        games
    }

    /// This Steam is running (it would overwrite edits when it exits).
    pub fn running(&self) -> bool {
        let ours = |pid: &str| {
            std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == "steam")
                && (self.flatpak || std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|x| x.starts_with(&self.root)))
        };
        let pid_file = home().map(|h| h.join(".steam/steam.pid"));
        if pid_file.and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|pid| ours(pid.trim())) {
            return true;
        }
        std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| {
            let name = e.file_name();
            let pid = name.to_string_lossy();
            pid.bytes().all(|b| b.is_ascii_digit()) && ours(&pid)
        })
    }

    /// Sets the launch options of `appid`. Refuses while Steam is running (Steam
    /// would overwrite the file when it exits). Keeps `localconfig.vdf.memetic-backup`
    /// with the file as it was before MeMetic first touched it.
    pub fn set_launch_options(&self, appid: u32, value: &str) -> io::Result<()> {
        if self.running() {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "Steam is running: close it first"));
        }
        self.write_config(appid, value)
    }

    fn write_config(&self, appid: u32, value: &str) -> io::Result<()> {
        let path = self.config.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no Steam account found (open Steam once)"))?;
        let text = std::fs::read_to_string(path)?;
        let new = write_launch_options(&text, appid, value)?;
        if new == text {
            return Ok(());
        }
        let backup = path.with_extension("vdf.memetic-backup");
        if !backup.exists() {
            std::fs::copy(path, &backup)?;
        }
        let tmp = path.with_extension("vdf.memetic-tmp");
        std::fs::write(&tmp, new)?;
        if let Ok(meta) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        std::fs::rename(&tmp, path)
    }

    fn command(&self) -> std::process::Command {
        if self.flatpak {
            let mut c = std::process::Command::new("flatpak");
            c.args(["run", "com.valvesoftware.Steam"]);
            c
        } else {
            std::process::Command::new("steam")
        }
    }

    /// Asks Steam to exit and waits up to `timeout` for it.
    pub fn shutdown(&self, timeout: Duration) -> io::Result<()> {
        if !self.running() {
            return Ok(());
        }
        let mut c = self.command();
        c.arg("-shutdown").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.spawn()?.wait()?;
        let start = Instant::now();
        while self.running() {
            if start.elapsed() > timeout {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Steam did not close"));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        // Steam writes its config files on the way out; give the disk a moment.
        std::thread::sleep(Duration::from_millis(500));
        Ok(())
    }

    /// Starts Steam again, detached from MeMetic.
    pub fn start(&self) -> io::Result<()> {
        let mut c = std::process::Command::new("setsid");
        c.arg("-f");
        let inner = self.command();
        c.arg(inner.get_program()).args(inner.get_args());
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.spawn()?.wait()?;
        Ok(())
    }
}

/// Tools and runtimes that show up as "apps" but are not games.
fn is_tool(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("proton") || n.starts_with("steam linux runtime") || n.starts_with("steamworks common") || n.starts_with("steamvr")
}

/// `userdata/<account>/config/localconfig.vdf` of the account that logged in last.
fn current_config(root: &Path) -> Option<PathBuf> {
    let by_login = std::fs::read_to_string(root.join("config/loginusers.vdf")).ok().and_then(|text| {
        let parsed = parse(&text).ok()?;
        let (users, _) = obj(&parsed, &["users"])?;
        let recent = users.iter().find(|u| match &u.value {
            Value::Obj(c, _) => string(&text, c, "MostRecent").as_deref() == Some("1"),
            Value::Str(_) => false,
        })?;
        let id64: u64 = recent.key.parse().ok()?;
        let p = root.join(format!("userdata/{}/config/localconfig.vdf", id64 & 0xFFFF_FFFF));
        p.is_file().then_some(p)
    });
    by_login.or_else(|| {
        // Fallback: the account whose config changed last.
        std::fs::read_dir(root.join("userdata"))
            .ok()?
            .flatten()
            .map(|e| e.path().join("config/localconfig.vdf"))
            .filter(|p| p.is_file())
            .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
    })
}

/// The Steam app a process belongs to (`SteamAppId` in its environment).
pub fn app_of_process(pid: u32) -> Option<u32> {
    let env = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let mut game_id = None;
    for var in env.split(|&b| b == 0) {
        let var = String::from_utf8_lossy(var);
        if let Some(v) = var.strip_prefix("SteamAppId=") {
            return v.parse().ok().filter(|&n| n != 0);
        }
        if let Some(v) = var.strip_prefix("SteamGameId=") {
            game_id = v.parse::<u64>().ok().filter(|&n| n != 0 && n <= u32::MAX as u64).map(|n| n as u32);
        }
    }
    game_id
}

/// Processes started by Steam for `appid` (the game, its Proton and wrappers).
pub fn processes_of_app(appid: u32) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|&pid| app_of_process(pid) == Some(appid))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"10\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"5\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"gamemoderun %command% -x \\\"a b\\\"\"\n\t\t\t\t\t}\n\t\t\t\t\t\"20\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"9\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n\t\"friends\"\n\t{\n\t}\n}\n";

    #[test]
    fn reads_and_edits_only_one_value() {
        assert_eq!(read_launch_options(CONFIG, 10).unwrap(), "gamemoderun %command% -x \"a b\"");
        assert_eq!(read_launch_options(CONFIG, 20).unwrap(), "");
        assert_eq!(read_launch_options(CONFIG, 30).unwrap(), "");

        // Existing value: only the value bytes change.
        let new = write_launch_options(CONFIG, 10, "x \"y\"").unwrap();
        assert_eq!(read_launch_options(&new, 10).unwrap(), "x \"y\"");
        assert_eq!(new.replace("x \\\"y\\\"", "gamemoderun %command% -x \\\"a b\\\""), CONFIG);

        // App without options, and an app that is not there yet.
        let new = write_launch_options(CONFIG, 20, "%command%").unwrap();
        assert!(new.contains("\t\t\t\t\t\t\"LastPlayed\"\t\t\"9\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"%command%\"\n\t\t\t\t\t}\n"));
        let new = write_launch_options(&new, 30, "\"/p q/memetic-launch\" %command%").unwrap();
        assert_eq!(read_launch_options(&new, 30).unwrap(), "\"/p q/memetic-launch\" %command%");
        assert_eq!(read_launch_options(&new, 20).unwrap(), "%command%");
        assert_eq!(read_launch_options(&new, 10).unwrap(), "gamemoderun %command% -x \"a b\"");
        assert!(new.ends_with("\t\"friends\"\n\t{\n\t}\n}\n"));

        assert!(write_launch_options("\"x\"\n{\n", 1, "a").is_err());
    }

    #[test]
    fn launch_option_text() {
        let l = Path::new("/opt/me tic/memetic-launch");
        let w = "\"/opt/me tic/memetic-launch\"";
        assert_eq!(with_memetic("", l), format!("{w} %command%"));
        assert_eq!(with_memetic("gamemoderun %command% -novid", l), format!("gamemoderun {w} %command% -novid"));
        assert_eq!(with_memetic("-novid", l), format!("{w} %command% -novid"));
        assert_eq!(with_memetic(&format!("{w} %command%"), l), format!("{w} %command%"));
        assert!(uses_memetic(&with_memetic("", l)));

        assert_eq!(without_memetic(&format!("{w} %command%")), "");
        assert_eq!(without_memetic(&format!("gamemoderun {w} %command% -novid")), "gamemoderun %command% -novid");
        assert_eq!(without_memetic("memetic-launch %command% -x"), "%command% -x");
    }

    #[test]
    fn fake_install() {
        let root = std::env::temp_dir().join(format!("memetic-steam-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("steamapps")).unwrap();
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::create_dir_all(root.join("userdata/7/config")).unwrap();
        std::fs::write(root.join("config/loginusers.vdf"), "\"users\"\n{\n\t\"76561197960265735\"\n\t{\n\t\t\"MostRecent\"\t\t\"1\"\n\t}\n}\n").unwrap();
        std::fs::write(root.join("userdata/7/config/localconfig.vdf"), CONFIG).unwrap();
        for (id, name) in [(10, "Alpha"), (20, "Beta"), (30, "Proton 9.0")] {
            std::fs::write(root.join(format!("steamapps/appmanifest_{id}.acf")), format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n}}\n")).unwrap();
        }
        let s = Steam::at(root.clone(), false);
        assert!(!s.running());
        assert_eq!(s.config.as_deref(), Some(root.join("userdata/7/config/localconfig.vdf").as_path()));
        let g = s.games();
        assert_eq!(g.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Beta", "Alpha"]);
        assert_eq!(g[1].launch_options, "gamemoderun %command% -x \"a b\"");

        s.write_config(20, "\"/x/memetic-launch\" %command%").unwrap();
        assert!(uses_memetic(&s.games()[0].launch_options));
        assert_eq!(std::fs::read_to_string(root.join("userdata/7/config/localconfig.vdf.memetic-backup")).unwrap(), CONFIG);
        let _ = std::fs::remove_dir_all(&root);
    }
}
