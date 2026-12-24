//! REPL front-end: turns command lines into engine [`Request`]s and renders
//! [`Reply`]s. Works against an in-process engine or a remote agent.

use memetic_engine::agent::{AgentClient, SharedEngine};
use memetic_engine::protocol::*;
use memetic_engine::{Reply, Request};
use rustyline::DefaultEditor;
use rustyline::error::ReadlineError;
use std::io::IsTerminal;
use std::time::Duration;

const HELP: &str = "\
Processes
  ps [filter]                    list processes (+ = attachable child, * = Wine/Proton)
  attach <pid|name>              attach to a process
  spawn <cmd> [args...]          start a program as our child and attach
                                 (works with ptrace_scope=1 without root; for
                                 wine/proton, then 'attach <Game.exe>')
  detach | status
  regions [all]                  memory map (default: scannable regions only)
  modules [filter]               loaded ELF/PE modules (PE = Windows, via Wine/Proton)
  exports <module> [filter]      exported functions of a PE module

Scanning
  scan <type> [op] <value>       first scan. types: i8 i16 i32 i64 u8..u64 f32 f64
      ops: = (default) != > < between <a> <b> | unknown
  next [op] [value]              filter results
      ops: = != > < between <a> <b> | inc dec | inc+ <n> dec- <n> | changed unchanged
  undo                           revert last next scan
  revert                         undo ALL changes made to the game (unfreeze, scripts off, original bytes back)
  list [n] [offset]              show results (default 20) with current value
  set <value>                    write value to every result (max 1000)
  reset                          discard the scan
  scanopt [<key> <value>]        show/set scan options:
      noise on|off   skip Unix-side memory in Wine/Proton processes (default on)
      align <n|auto> candidate alignment (default: type size; 1 = every byte)
      exec on|off  files on|off  writable on|off
      encoding <plain|smi|smi64|godot|gamemaker|lua54|lua53>
                     how the engine stores numbers (set automatically on attach when detected)

Memory   (<addr>: hex | Game.exe+1A2B | [[Game.exe+1A2B]+10]+8 | #N = result N of last list)
  read <addr> <type>
  write <addr> <type> <value>
  freeze <addr> <type> [value]   keep rewriting the value (default: current);
                                 pointer chains are followed on every write
  unfreeze <addr|all>
  frozen                         list frozen values

Table (.mmt)
  add <addr> <type> [description]   add an entry (pointer expressions allowed)
  table | t                         show entries with current values
  tset <idx> <value>                write entry
  tfreeze <idx> [value] | tunfreeze <idx>
  watch <addr> [type] [access]   which instructions write (or access) this value (hardware watchpoint)
  watched | unwatch              show the instructions found / stop watching
  nop <addr> | unnop <addr>      disable an instruction found by 'watch' (NOP) / restore it
  permanent <idx>                make a found address survive restarts (pointer paths, majority vote)
  tdel <idx> | tclear
  save [file.mmt] | load <file.mmt|file.CT> (attaches to the table's process if needed;
                                    .CT tables are converted on load)
Game engines
  engine                            detected engine (Ren'Py, RPG Maker, Godot, GameMaker, Unity, LÖVE...)
                                    and how to search it; attach sets the scan encoding automatically

Guided (any game; picks the strategy automatically)
  games [all]                       probable games (🔒 = open it through MeMetic to get access)
  find <value>|?                    start: the number you see (? = unknown)
  refine <value>|increased|decreased|changed|unchanged
  found [n]                         candidates (ids for hunt-style edits)

Python / Ren'Py games (values are objects that move when they change: track variables instead)
  pyfind <value> [tolerance]        variables holding ≈value, with names (Player.money, money...)
  pynext <value>|changed|same       after the value changed in the game
  pyvars                            list tracked variables with current values
  pyset <n> <value>                 write variable n
  pyadd <n> [description]           add to the table (follows the variable; freeze-safe)

Auto Assembler (scripts: aobscanmodule, alloc, label, jmp, db, readmem...)
  scripts                           list the table's scripts (● = enabled)
  enable <idx> | disable <idx>      run the script's [ENABLE] / [DISABLE] section
  aafile <file> [description]       add a script from a file

Pointers
  ptrscan <addr> [depth] [maxoff]   find static chains to addr (default depth 4, maxoff 1000 hex)
  ptrrescan <addr>                  after restarting the game: keep chains that reach the new addr
  ptrs [n] [offset]                 list chains; use p#N as an address (add p#0 i32 Vida)

Lua (sandboxed API: readInteger, writeFloat, getAddress, AOBScan, print...)
  lua <code>                        run Lua, e.g.  lua print(readInteger('[[Game.exe+10]+8]'))
  luafile <file.lua>                run a Lua file
  tablelua                          run the loaded table's Lua script (never automatic)

Hotkeys (global, via /dev/input: work on Wayland, fullscreen and with gamepads)
  hotkeys [on|off]                  show / enable / disable (off by default)
  hotkey <idx> <action> <keys> [value]
      action: toggle | freeze | unfreeze | set | inc | dec    keys: Ctrl+F1, Alt+Num1, PadLB+PadUp
  unhotkey <idx>                    remove the hotkeys of an entry

  sleep [ms]                     pause (useful in piped scripts)
  help | quit";

pub enum Backend {
    Local(SharedEngine),
    Remote(AgentClient),
}

impl Backend {
    fn call(&mut self, req: Request) -> Result<Reply, String> {
        match self {
            Backend::Local(e) => e.lock().unwrap_or_else(|p| p.into_inner()).handle(req),
            Backend::Remote(c) => c.call(&req),
        }
    }
}

fn fmt_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.2} GiB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MiB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} KiB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

fn s(w: &[&str], i: usize) -> Option<String> {
    w.get(i).map(|x| x.to_string())
}

fn req<'a>(w: &[&'a str], i: usize, usage: &'static str) -> Result<&'a str, String> {
    w.get(i).copied().ok_or_else(|| format!("usage: {usage}"))
}

fn index(w: &[&str], i: usize, usage: &'static str) -> Result<usize, String> {
    req(w, i, usage)?.parse().map_err(|_| format!("usage: {usage}"))
}

fn strings(w: &[&str]) -> Vec<String> {
    w.iter().map(|x| x.to_string()).collect()
}

/// Translate a command line into a request. `Ok(None)` = handled locally.
/// `line` is the raw text (for commands that take free-form code).
fn to_request(w: &[&str], line: &str) -> Result<Option<Request>, String> {
    use Request as R;
    let r = match w[0] {
        "help" | "h" | "?" => {
            println!("{HELP}");
            return Ok(None);
        }
        "sleep" => {
            std::thread::sleep(Duration::from_millis(w.get(1).and_then(|s| s.parse().ok()).unwrap_or(1000)));
            return Ok(None);
        }
        "status" => R::Status,
        "ps" => R::Ps { filter: s(w, 1) },
        "attach" => R::Attach { target: req(w, 1, "attach <pid|name>")?.into() },
        "spawn" => R::Spawn { argv: strings(&w[1..]) },
        "detach" => R::Detach,
        "regions" => R::Regions { all: w.get(1) == Some(&"all") },
        "modules" | "mods" => R::Modules { filter: s(w, 1) },
        "exports" => R::Exports { module: req(w, 1, "exports <module> [filter]")?.into(), filter: s(w, 2) },
        "scan" => R::Scan { args: strings(&w[1..]) },
        "next" | "n" => R::Next { args: strings(&w[1..]) },
        "undo" => R::Undo,
        "revert" => R::Revert,
        "reset" => R::Reset,
        "list" | "l" => R::Results {
            limit: w.get(1).map(|n| n.parse().map_err(|_| "bad count")).transpose()?.unwrap_or(20),
            offset: w.get(2).map(|n| n.parse().map_err(|_| "bad offset")).transpose()?.unwrap_or(0),
        },
        "set" => R::SetAll { value: req(w, 1, "set <value>")?.into() },
        "scanopt" => R::ScanOpt { key: s(w, 1), value: s(w, 2) },
        "read" | "r" => R::Read { addr: req(w, 1, "read <addr> <type>")?.into(), ty: req(w, 2, "read <addr> <type>")?.into() },
        "write" | "w" => R::Write {
            addr: req(w, 1, "write <addr> <type> <value>")?.into(),
            ty: req(w, 2, "write <addr> <type> <value>")?.into(),
            value: req(w, 3, "write <addr> <type> <value>")?.into(),
        },
        "freeze" | "f" => R::Freeze {
            addr: req(w, 1, "freeze <addr> <type> [value]")?.into(),
            ty: req(w, 2, "freeze <addr> <type> [value]")?.into(),
            value: s(w, 3),
        },
        "unfreeze" => R::Unfreeze { what: req(w, 1, "unfreeze <addr|all>")?.into() },
        "frozen" => R::Frozen,
        "add" => R::TableAdd {
            addr: req(w, 1, "add <addr> <type> [description]")?.into(),
            ty: req(w, 2, "add <addr> <type> [description]")?.into(),
            description: (w.len() > 3).then(|| w[3..].join(" ")),
        },
        "table" | "t" => R::Table,
        "tset" => R::TableSet { index: index(w, 1, "tset <idx> <value>")?, value: req(w, 2, "tset <idx> <value>")?.into() },
        "watch" => R::WatchStart {
            addr: w.get(1).ok_or("usage: watch <addr> [type] [access]")?.to_string(),
            ty: w.get(2).map_or("i32", |v| v).to_string(),
            access: w.get(3) == Some(&"access"),
        },
        "watched" => R::WatchResults,
        "unwatch" => R::WatchStop,
        "nop" | "unnop" => R::WatchPatch {
            address: u64::from_str_radix(w.get(1).ok_or("usage: nop <addr>")?.trim_start_matches("0x"), 16).map_err(|_| "bad address")?,
            disable: w[0] == "nop",
        },
        "permanent" => R::TablePermanent { index: index(w, 1, "permanent <idx>")? },
        "tfreeze" => R::TableFreeze { index: index(w, 1, "tfreeze <idx> [value]")?, value: s(w, 2) },
        "tunfreeze" => R::TableUnfreeze { index: index(w, 1, "tunfreeze <idx>")? },
        "tdel" => R::TableDel { index: index(w, 1, "tdel <idx>")? },
        "tclear" => R::TableClear,
        "save" => R::Save { path: s(w, 1) },
        "load" => R::Load { path: req(w, 1, "load <file.mmt|file.CT>")?.into() },
        "scripts" => R::Scripts,
        "pyfind" => R::PyFind {
            value: req(w, 1, "pyfind <value> [tolerance]")?.into(),
            tolerance: w.get(2).map(|t| t.parse().map_err(|_| "bad tolerance")).transpose()?,
        },
        "pynext" => R::PyNext { value: req(w, 1, "pynext <value>|changed|same")?.into() },
        "pyvars" => R::PyVars,
        "engine" => R::EngineInfo,
        "games" => R::Games { all: w.get(1) == Some(&"all") },
        "find" => R::HuntStart { value: s(w, 1).filter(|v| v != "?") },
        "refine" => R::HuntRefine { how: req(w, 1, "refine <value>|increased|decreased|changed|unchanged")?.into() },
        "found" => R::HuntResults { limit: w.get(1).and_then(|n| n.parse().ok()).unwrap_or(50) },
        "pyset" => R::PySet { index: index(w, 1, "pyset <n> <value>")?, value: req(w, 2, "pyset <n> <value>")?.into() },
        "pyadd" => R::PyAdd { index: index(w, 1, "pyadd <n> [description]")?, description: (w.len() > 2).then(|| w[2..].join(" ")) },
        "enable" => R::ScriptEnable { index: index(w, 1, "enable <script idx>")? },
        "disable" => R::ScriptDisable { index: index(w, 1, "disable <script idx>")? },
        "aafile" => {
            let path = req(w, 1, "aafile <file> [description]")?;
            let code = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let description = if w.len() > 2 { w[2..].join(" ") } else { path.rsplit('/').next().unwrap_or(path).to_owned() };
            R::ScriptAdd { description, code }
        }
        "lua" => {
            let code = line.trim_start().strip_prefix("lua").unwrap_or("").trim();
            if code.is_empty() {
                return Err("usage: lua <code>".into());
            }
            R::Lua { code: code.to_owned() }
        }
        "luafile" => {
            let path = req(w, 1, "luafile <file.lua>")?;
            R::Lua { code: std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))? }
        }
        "tablelua" => R::TableLua,
        "hotkeys" => R::Hotkeys {
            enable: match w.get(1).copied() {
                None => None,
                Some("on") => Some(true),
                Some("off") => Some(false),
                Some(_) => return Err("usage: hotkeys [on|off]".into()),
            },
        },
        "hotkey" => R::HotkeyBind {
            index: index(w, 1, "hotkey <idx> <action> <keys> [value]")?,
            action: req(w, 2, "hotkey <idx> <action> <keys> [value]")?.into(),
            keys: req(w, 3, "hotkey <idx> <action> <keys> [value]")?.into(),
            value: s(w, 4),
        },
        "unhotkey" => R::HotkeyUnbind { index: index(w, 1, "unhotkey <idx>")? },
        "events" => R::Events,
        "ptrscan" => R::PtrScan {
            addr: req(w, 1, "ptrscan <addr> [depth] [maxoff]")?.into(),
            max_depth: w.get(2).map(|d| d.parse().map_err(|_| "bad depth")).transpose()?,
            max_offset: w
                .get(3)
                .map(|o| u64::from_str_radix(o.trim_start_matches("0x"), 16).map_err(|_| "bad max offset (hex)"))
                .transpose()?,
        },
        "ptrrescan" => R::PtrRescan { addr: req(w, 1, "ptrrescan <addr>")?.into() },
        "ptrs" => R::PtrResults {
            limit: w.get(1).map(|n| n.parse().map_err(|_| "bad count")).transpose()?.unwrap_or(20),
            offset: w.get(2).map(|n| n.parse().map_err(|_| "bad offset")).transpose()?.unwrap_or(0),
        },
        other => return Err(format!("unknown command {other:?} (try 'help')")),
    };
    Ok(Some(r))
}

fn render_results(rows: &[ResultRow]) {
    for r in rows {
        let loc = format!("{:#014x} {}", r.address, r.location);
        println!("#{:<4} {:<40} prev={:<12} now={}", r.index, loc, r.previous, r.current.as_deref().unwrap_or("??"));
    }
}

fn render_attach(a: &AttachInfo) {
    println!(
        "attached to {} ({}){} — {} regions, {} modules{}",
        a.pid,
        a.name,
        if a.wine { " [Wine/Proton]" } else { "" },
        a.regions,
        a.modules,
        if a.pe_modules > 0 { format!(" ({} Windows PE)", a.pe_modules) } else { String::new() }
    );
    if a.online > 0 {
        println!("online: connected to {} internet address(es)", a.online);
    }
}

fn render(reply: &Reply) {
    match &reply.data {
        Data::None => {}
        Data::Status(st) => {
            println!("engine pid {}", st.engine_pid);
            match &st.attached {
                Some(a) => render_attach(a),
                None => println!("not attached"),
            }
            if let Some(n) = st.scan_results {
                println!("scan: {n} results");
            }
            println!("table: {} entries, {} frozen values", st.table_entries, st.frozen);
            if st.changes > 0 {
                println!("{} changed spot(s) in the game ('revert' restores them)", st.changes);
            }
        }
        Data::Processes { rows } => {
            for p in rows {
                let mut cmd = p.cmdline.clone();
                if cmd.len() > 90 {
                    cmd.truncate(cmd.floor_char_boundary(90));
                    cmd.push('…');
                }
                let a = if p.attachable { '+' } else { ' ' };
                let wine = if p.wine { '*' } else { ' ' };
                println!("{:>7} {a}{wine} {:<16} {cmd}", p.pid, p.name);
            }
        }
        Data::Attached(a) => render_attach(a),
        Data::Regions { rows, scannable_bytes } => {
            for r in rows {
                let mark = if r.scannable { ' ' } else { '-' };
                println!("{mark}{:#014x}-{:#014x} {} {:>10} {}", r.start, r.end, r.perms, fmt_bytes(r.end - r.start), r.what);
            }
            println!("scannable: {}", fmt_bytes(*scannable_bytes));
        }
        Data::Modules { rows } => {
            for m in rows {
                let src = m.path.as_deref().unwrap_or("(anonymous mapping)");
                println!("{:#014x} {:>10} {:<9} {:<28} {src}", m.base, fmt_bytes(m.size), m.kind, m.name);
            }
        }
        Data::Exports { module, rows } => {
            for e in rows {
                match (&e.forwarder, e.address) {
                    (Some(fw), _) => println!("  {:<40} -> {fw}", e.name),
                    (None, Some(a)) => println!("  {:<40} {a:#014x} {module}+{:#x}", e.name, e.rva),
                    (None, None) => println!("  {}", e.name),
                }
            }
            println!("{} exports", rows.len());
        }
        Data::Scan(sum) => {
            let disk = if sum.disk_bytes > 0 { format!(", {} on disk", fmt_bytes(sum.disk_bytes as u64)) } else { String::new() };
            println!("{} results in {:.2}ms ({} RAM{disk})", sum.count, sum.elapsed_ms, fmt_bytes(sum.ram_bytes as u64));
            render_results(&sum.preview);
        }
        Data::Results { rows, total } => {
            render_results(rows);
            let shown = rows.len();
            if *total > shown {
                println!("… {} results total", total);
            }
        }
        Data::Value(v) => println!("{:#014x} {} {} = {}", v.address, v.location, v.ty, v.value),
        Data::Table { rows } => {
            if rows.is_empty() {
                println!("table is empty (use 'add')");
            }
            for r in rows {
                let frozen = if r.frozen { '❄' } else { ' ' };
                let addr = r.address.map_or_else(|| if r.error.is_some() { "??".into() } else { "-".into() }, |a| format!("{a:#x}"));
                let val = r.value.clone().or_else(|| r.error.clone()).unwrap_or_else(|| "-".into());
                let desc = match &r.group {
                    Some(g) => format!("{g} / {}", r.description),
                    None => r.description.clone(),
                };
                println!("[{:>2}] {frozen} {:<24} {:<32} {:<5} {:<16} {val}", r.index, desc, r.expression, r.ty, addr);
            }
        }
        Data::Frozen { rows } => {
            if rows.is_empty() {
                println!("nothing frozen");
            }
            for f in rows {
                println!("  {:<12} {} {} = {}", f.key, f.expression, f.ty, f.value);
            }
        }
        Data::Pointers(p) => {
            if let (Some(ms), Some(n)) = (p.elapsed_ms, p.map_pointers) {
                println!("pointer map: {n} pointers; search took {ms:.1} ms");
            }
            for r in &p.rows {
                let now = r.address.map_or("??".to_owned(), |a| format!("{a:#x}"));
                println!("p#{:<4} {:<56} → {now}", r.index, r.expression);
            }
            if p.total > p.rows.len() {
                println!("… {} chains total", p.total);
            }
        }
        Data::Scripts { rows } => {
            if rows.is_empty() {
                println!("no scripts");
            }
            for s in rows {
                let g = s.group.as_ref().map(|g| format!("{g} / ")).unwrap_or_default();
                println!("[{:>2}] {} {g}{} ({} lines)", s.index, if s.enabled { "●" } else { "○" }, s.description, s.lines);
            }
        }
        Data::Games { rows } => {
            for g in rows {
                let lock = if g.attachable { ' ' } else { '🔒' };
                let engine = g.engine.as_deref().unwrap_or(if g.wine { "Wine/Proton" } else { "" });
                let mut notes = String::new();
                if g.online {
                    notes.push_str("  [online]");
                }
                if let Some(ac) = &g.anticheat {
                    notes.push_str(&format!("  [anti-cheat: {ac} — blocked]"));
                }
                println!("{:>7} {lock} {:<28} {:>6} MB  {engine}{notes}", g.pid, g.name, g.memory_mb);
            }
        }
        Data::Watch(v) => {
            if !v.active {
                println!("no watch (watch <addr>)");
            } else {
                println!("{} {} — {} instruction(s):", if v.writes_only { "writes to" } else { "accesses to" }, v.location, v.rows.len());
                for r in &v.rows {
                    println!("{:>8}×  {:#x}  {:<28} {}{}", r.count, r.address, r.location, r.instruction, if r.disabled { "   [disabled]" } else { "" });
                }
            }
        }
        Data::Hunt(v) => {
            if !v.active {
                println!("no search (find <value>)");
            } else {
                println!("{} candidates — {} — steps: {}", v.count, v.strategy, v.steps.join(" → "));
                for c in &v.rows {
                    println!("  {:<14} {:<40} {:<10} {}", c.id, c.label, c.kind, c.value);
                }
            }
        }
        Data::Engines { rows } => {
            if rows.is_empty() {
                println!("no specific engine detected: classic scans");
            }
            for e in rows {
                let enc = e.encoding.as_ref().map(|x| format!(" [encoding {x}]")).unwrap_or_default();
                println!("{}{enc}\n  {}", e.engine, e.hint);
            }
        }
        Data::PyVars { runtime, rows, total } => {
            println!("{runtime}");
            for r in rows {
                let name = r.name.as_deref().unwrap_or("(unnamed)");
                let lock = if r.writable { "" } else { "  [shared: change in-game first]" };
                println!("py#{:<4} {:<32} {:<6} {:<16} slot {:#x}{lock}", r.index, name, r.kind, r.value, r.slot);
            }
            if *total > rows.len() {
                println!("… {total} variables total");
            }
        }
        Data::Hotkeys(h) => {
            println!(
                "hotkeys {}{}",
                if h.enabled { "ON" } else { "off" },
                if h.enabled { format!(" ({} input devices)", h.devices) } else { String::new() }
            );
            for b in &h.bindings {
                let v = b.value.as_ref().map(|v| format!(" {v}")).unwrap_or_default();
                let warn = if b.unknown_keys.is_empty() { String::new() } else { format!("  (unknown keys: {:?})", b.unknown_keys) };
                println!("  {:<16} → [{}] {} {}{v}{warn}", b.keys, b.entry, b.description, b.action);
            }
        }
        Data::Options(o) => {
            let onoff = |b: bool| if b { "on" } else { "off" };
            println!(
                "encoding {}  noise {}{}  align {}  exec {}  files {}  writable {}",
                o.encoding,
                onoff(o.noise_filter),
                if o.noise_applies { "" } else { " (n/a: native process)" },
                o.align.map_or("auto".to_owned(), |a| a.to_string()),
                onoff(o.exec),
                onoff(o.files),
                onoff(o.writable_only),
            );
        }
    }
    for m in &reply.messages {
        println!("{m}");
    }
}

/// Prompt label: "pid name" of the attached process, if any.
fn prompt_label(backend: &mut Backend) -> Option<String> {
    match backend.call(Request::Status).ok()?.data {
        Data::Status(Status { attached: Some(a), .. }) => Some(format!("{} {}", a.pid, a.name)),
        _ => None,
    }
}

pub fn run(mut backend: Backend, initial: Vec<Vec<String>>, banner: &str) {
    let interactive = std::io::stdin().is_terminal();
    if interactive {
        println!("{banner}");
    }
    for cmd in initial {
        let words: Vec<&str> = cmd.iter().map(String::as_str).collect();
        execute(&mut backend, &words, &cmd.join(" "));
    }
    let mut rl = DefaultEditor::new().expect("terminal");
    let remote = matches!(backend, Backend::Remote(_));
    loop {
        // Show what happened in the background (hotkeys fired...).
        if let Ok(ev) = backend.call(Request::Events) {
            for m in ev.messages {
                println!("* {m}");
            }
        }
        let prompt = match prompt_label(&mut backend) {
            Some(l) => format!("memetic{}[{l}]> ", if remote { "@agent" } else { "" }),
            None => format!("memetic{}> ", if remote { "@agent" } else { "" }),
        };
        let line = match rl.readline(&prompt) {
            Ok(l) => l,
            Err(ReadlineError::Interrupted) => continue,
            Err(_) => break,
        };
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let _ = rl.add_history_entry(line);
        if !interactive {
            println!("> {line}");
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        if matches!(words[0], "quit" | "exit" | "q") {
            break;
        }
        execute(&mut backend, &words, line);
    }
}

fn execute(backend: &mut Backend, words: &[&str], line: &str) {
    match to_request(words, line) {
        Ok(None) => {}
        Ok(Some(r)) => match backend.call(r) {
            Ok(reply) => render(&reply),
            Err(e) => println!("error: {e}"),
        },
        Err(e) => println!("error: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_commands_to_requests() {
        let r = |s: &str| to_request(&s.split_whitespace().collect::<Vec<_>>(), s).unwrap().unwrap();
        assert_eq!(r("scan i32 between 1 5"), Request::Scan { args: strings(&["i32", "between", "1", "5"]) });
        assert_eq!(r("list"), Request::Results { offset: 0, limit: 20 });
        assert_eq!(r("list 5 10"), Request::Results { offset: 10, limit: 5 });
        assert_eq!(
            r("add [[a.exe+10]+8] i32 Vida do player"),
            Request::TableAdd { addr: "[[a.exe+10]+8]".into(), ty: "i32".into(), description: Some("Vida do player".into()) }
        );
        assert_eq!(r("tfreeze 2"), Request::TableFreeze { index: 2, value: None });
        assert_eq!(r("lua print(1,  2)"), Request::Lua { code: "print(1,  2)".into() });
        assert!(to_request(&["tset", "x", "1"], "tset x 1").is_err());
        assert!(to_request(&["bogus"], "bogus").is_err());
    }
}
