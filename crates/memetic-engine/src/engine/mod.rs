mod games;
mod hotkeys;
mod hunt;
mod lua;
mod permanent;
mod profiles;
mod python;
mod scripts;
mod watch;

use crate::freezer::{Freezer, Item};
use crate::parse::{parse_compare, parse_type, parse_value};
use crate::protocol::*;
use memetic_binfmt::{Module, ModuleFormat, enumerate_modules, find_module, pe};
use memetic_core::{Address, Pid, ProcessInfo, ProcessMemory, Region, RegionKind};
use memetic_os_linux::{LinuxProcess, is_descendant_of, list_processes, mem_available, process_info};
use memetic_scan::{RegionFilter, Scan, ScanOptions, Spill, Value, ValueType};
use memetic_ptr::{FindOptions, PointerChain, PointerMap, StaticRange};
use memetic_engines::Encoding;
use memetic_table::{Base, Entry, PointerPath, Table};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

type Proc = LinuxProcess;
pub type EngineResult = Result<Reply, String>;

/// Results shown inline after a scan when there are at most this many.
const PREVIEW: usize = 10;

/// Engine encoding + user-facing type of an entry.
fn entry_codec(e: &Entry) -> (Encoding, ValueType) {
    let enc = e.encoding.as_deref().and_then(Encoding::parse).unwrap_or_default();
    (enc, enc.raw_type(e.ty))
}

fn encode_compare(enc: Encoding, c: memetic_scan::Compare) -> memetic_scan::Compare {
    use memetic_scan::Compare as C;
    match c {
        C::Exact(v) => C::Exact(enc.encode(v)),
        C::NotEqual(v) => C::NotEqual(enc.encode(v)),
        C::Greater(v) => C::Greater(enc.encode(v)),
        C::Less(v) => C::Less(enc.encode(v)),
        C::Between(a, b) => C::Between(enc.encode(a), enc.encode(b)),
        C::IncreasedBy(v) => C::IncreasedBy(enc.encode(v)),
        C::DecreasedBy(v) => C::DecreasedBy(enc.encode(v)),
        other => other,
    }
}

struct ScanPrefs {
    encoding: Encoding,
    noise_filter: bool,
    align: Option<usize>,
    filter: RegionFilter,
}

/// One MeMetic session: an attached process, its scan, table and frozen values.
pub struct Engine {
    proc: Option<Arc<Proc>>,
    info: Option<ProcessInfo>,
    regions: Vec<Region>,
    modules: Vec<Module>,
    scan: Option<Scan>,
    /// Addresses of the last result listing, for `#N` arguments.
    last_list: Vec<Address>,
    ptr_size: usize,
    freezer: Freezer,
    table: Table,
    table_path: Option<PathBuf>,
    prefs: ScanPrefs,
    pointers: Vec<PointerChain>,
    lua: mlua::Lua,
    /// Weak handle to ourselves (set by [`Engine::shared`]) for background threads.
    me: Option<Weak<Mutex<Engine>>>,
    hotkeys: Option<memetic_hotkeys::Listener>,
    /// Asynchronous notifications (hotkeys fired...) for clients to fetch.
    events: VecDeque<String>,
    /// Symbols registered by Auto Assembler scripts (`registersymbol`), lowercase.
    user_symbols: HashMap<String, Address>,
    script_allocs: HashMap<usize, scripts::Allocs>,
    scripts_enabled: HashSet<usize>,
    py: python::PyState,
    hunt: hunt::HuntState,
    /// Encoding and user-facing type of the current scan.
    scan_codec: (Encoding, ValueType),
    children: Vec<Child>,
    /// Last anti-cheat check of the attached process.
    guard_at: Instant,
    /// Anti-cheat installed but not running (warning).
    anticheat_installed: Option<String>,
    /// (when, count) of the last internet-connection check.
    online: Cell<(Option<Instant>, usize)>,
    profiles: profiles::ProfileState,
    /// Permanent cheats whose address is being located in this run (no writes yet).
    locating: HashSet<usize>,
    locate_at: Option<Instant>,
    watch: Option<watch::WatchState>,
    patches: watch::Patches,
}

/// How often the attached game is re-checked for anti-cheat that started later.
const GUARD_EVERY: Duration = Duration::from_secs(2);

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Windows-side image name of a process: basename of argv[0] (`C:\Games\Game.exe` → `Game.exe`).
pub fn windows_exe_name(p: &ProcessInfo) -> Option<String> {
    // Wine pads argv[0] with spaces when it rewrites the command line.
    let a0 = p.cmdline.first()?.trim();
    let base = a0.rsplit(['\\', '/']).next()?;
    base.to_ascii_lowercase().ends_with(".exe").then(|| base.to_owned())
}

fn looks_wine(p: &ProcessInfo) -> bool {
    let exe_wine = p.exe.as_ref().and_then(|e| e.file_name()).and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("wine"));
    exe_wine || windows_exe_name(p).is_some()
}

/// Spill snapshots to ~/.cache/memetic once they would use 40% of available RAM.
/// (/tmp is tmpfs on CachyOS/Arch — RAM — so it is not an option.)
fn spill_config() -> Option<Spill> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    let avail = mem_available()? as usize;
    Some(Spill { dir: cache.join("memetic"), budget: avail / 10 * 4 })
}

/// File names to check for anti-cheat: modules (incl. Wine's anonymous PE images) and mapped files.
fn guard_names(modules: &[Module], regions: &[Region]) -> Vec<String> {
    let mut v: Vec<String> = modules.iter().map(|m| m.name.clone()).collect();
    v.extend(regions.iter().filter_map(|r| r.file()?.file_name().map(|n| n.to_string_lossy().into_owned())));
    v.sort();
    v.dedup();
    v
}

/// Requests that may change the table (→ autosave the game's profile).
fn mutates_table(r: &Request) -> bool {
    use Request as R;
    matches!(
        r,
        R::TableAdd { .. }
            | R::TableFreeze { .. }
            | R::TableUnfreeze { .. }
            | R::TableDel { .. }
            | R::TableRename { .. }
            | R::TableClear
            | R::Load { .. }
            | R::HuntSave { .. }
            | R::HuntFreeze { .. }
            | R::PyAdd { .. }
            | R::HotkeyBind { .. }
            | R::HotkeyUnbind { .. }
            | R::ScriptAdd { .. }
            | R::Revert
            | R::TablePermanent { .. }
            | R::Attach { .. }
            | R::Spawn { .. }
            | R::Lua { .. }
    )
}

fn anticheat_refusal(name: &str) -> String {
    format!(
        "{name} is running in this game: MeMetic does not connect to games protected by anti-cheat. \
         MeMetic is for single-player games (anti-cheat means an online/competitive game)."
    )
}

fn module_kind(m: &Module) -> String {
    match &m.format {
        ModuleFormat::Elf => "ELF".to_owned(),
        ModuleFormat::Pe(i) => format!("PE{} {}", if i.is_64 { "64" } else { "32" }, if i.is_dll() { "dll" } else { "exe" }),
    }
}

impl Engine {
    pub fn new() -> Self {
        Self {
            proc: None,
            info: None,
            regions: Vec::new(),
            modules: Vec::new(),
            scan: None,
            last_list: Vec::new(),
            ptr_size: 8,
            freezer: Freezer::start(),
            table: Table::default(),
            table_path: None,
            prefs: ScanPrefs { encoding: Encoding::Plain, noise_filter: true, align: None, filter: RegionFilter::default() },
            pointers: Vec::new(),
            lua: lua::new_lua(),
            me: None,
            hotkeys: None,
            events: VecDeque::new(),
            user_symbols: HashMap::new(),
            script_allocs: HashMap::new(),
            scripts_enabled: HashSet::new(),
            py: python::PyState::default(),
            hunt: hunt::HuntState::default(),
            scan_codec: (Encoding::Plain, ValueType::I32),
            children: Vec::new(),
            guard_at: Instant::now(),
            anticheat_installed: None,
            online: Cell::new((None, 0)),
            profiles: profiles::ProfileState::default(),
            locating: HashSet::new(),
            locate_at: None,
            watch: None,
            patches: watch::Patches::default(),
        }
    }

    /// An engine shared between threads (agent clients, hotkey listener...).
    pub fn shared() -> Arc<Mutex<Engine>> {
        Arc::new_cyclic(|weak| {
            let mut e = Engine::new();
            e.me = Some(weak.clone());
            e.profiles.enabled = true;
            Mutex::new(e)
        })
    }

    pub fn handle(&mut self, req: Request) -> EngineResult {
        self.guard_tick();
        self.reattach_tick();
        self.locate_tick();
        let mutates = mutates_table(&req);
        let result = self.dispatch(req);
        if mutates {
            self.profile_autosave();
        }
        result
    }

    fn dispatch(&mut self, req: Request) -> EngineResult {
        use Request as R;
        match req {
            R::Revert => self.revert(),
            R::TablePermanent { index } => self.make_permanent(index),
            R::WatchStart { addr, ty, access } => self.watch_start(&addr, &ty, access),
            R::WatchResults => self.watch_view(),
            R::WatchStop => self.watch_stop(),
            R::WatchPatch { address, disable } => self.watch_patch(address, disable),
            R::Status => Ok(Reply::data(Data::Status(self.status()))),
            R::Ps { filter } => Ok(self.ps(filter.as_deref())),
            R::Attach { target } => self.attach(&target),
            R::Spawn { argv } => self.spawn(&argv),
            R::Detach => Ok(match self.detach_by_user() {
                Some(pid) => Reply::msg(format!("detached from {pid}")),
                None => Reply::msg("not attached"),
            }),
            R::Regions { all } => self.list_regions(all),
            R::Modules { filter } => self.list_modules(filter.as_deref()),
            R::Exports { module, filter } => self.exports(&module, filter.as_deref()),
            R::Scan { args } => self.first_scan(&args),
            R::Next { args } => self.next_scan(&args),
            R::Undo => {
                let s = self.scan.as_mut().ok_or("no scan")?;
                Ok(if s.undo() { Reply::msg(format!("{} results", s.count())) } else { Reply::msg("nothing to undo") })
            }
            R::Reset => {
                self.scan = None;
                Ok(Reply::msg("scan discarded"))
            }
            R::Results { offset, limit } => self.results(offset, limit),
            R::ScanOpt { key, value } => self.scanopt(key.as_deref(), value.as_deref()),
            R::Read { addr, ty } => self.read(&addr, &ty),
            R::Write { addr, ty, value } => self.write(&addr, &ty, &value),
            R::SetAll { value } => self.set_all(&value),
            R::Freeze { addr, ty, value } => {
                let path = self.parse_target(&addr)?;
                let ty = parse_type(&ty)?;
                let value = value.map(|v| parse_value(ty, &v)).transpose()?;
                self.start_freeze(path.to_string(), &path, ty, value, None)
            }
            R::Unfreeze { what } => self.unfreeze(&what),
            R::Frozen => Ok(self.frozen()),
            R::TableAdd { addr, ty, description } => self.table_add(&addr, &ty, description),
            R::Table => Ok(self.table_rows()),
            R::TableSet { index, value } => self.table_set(index, &value),
            R::TableFreeze { index, value } => self.table_freeze(index, value.as_deref()),
            R::TableUnfreeze { index } => {
                self.entry(index)?;
                if !self.freezer.remove(&format!("entry:{index}")) {
                    return Err(format!("entry {index} is not frozen"));
                }
                self.table.entries[index].freeze = None;
                Ok(Reply::msg(format!("[{index}] unfrozen")))
            }
            R::TableDel { index } => {
                self.entry(index)?;
                let e = self.table.entries.remove(index);
                let mut r = Reply::msg(format!("[{index}] {} removed", e.description));
                r.messages.extend(self.rekey_table_freezes());
                Ok(r)
            }
            R::TableRename { index, description } => {
                self.entry(index)?;
                let d = description.trim();
                if d.is_empty() {
                    return Err("name can't be empty".into());
                }
                self.table.entries[index].description = d.to_owned();
                Ok(Reply::msg(format!("renamed to \"{d}\"")))
            }
            R::TableClear => {
                self.table.entries.clear();
                self.rekey_table_freezes();
                Ok(Reply::msg("table cleared"))
            }
            R::Save { path } => self.table_save(path),
            R::Load { path } => self.table_load(&path),
            R::PtrScan { addr, max_depth, max_offset } => self.ptr_scan(&addr, max_depth, max_offset),
            R::PtrRescan { addr } => self.ptr_rescan(&addr),
            R::PtrResults { offset, limit } => self.ptr_results(offset, limit, None, None),
            R::Lua { code } => self.run_lua(&code, "=lua"),
            R::Hotkeys { enable } => self.hotkeys_enable(enable),
            R::HotkeyBind { index, action, keys, value } => self.hotkey_bind(index, &action, &keys, value),
            R::HotkeyUnbind { index } => self.hotkey_unbind(index),
            R::Events => Ok(Reply { messages: self.events.drain(..).collect(), data: Data::None }),
            R::TableLua => {
                let code = self.table.lua.clone().ok_or("this table has no Lua script")?;
                self.run_lua(&code, "=table")
            }
            R::Scripts => Ok(self.script_rows()),
            R::PyFind { value, tolerance } => self.py_find(&value, tolerance),
            R::PyNext { value } => self.py_next(&value),
            R::PyVars => self.py_list(),
            R::Games { all } => Ok(Reply::data(Data::Games { rows: self.games(all) })),
            R::HuntStart { value } => self.hunt_start(value.filter(|v| !v.trim().is_empty())),
            R::HuntRefine { how } => self.hunt_refine(&how),
            R::HuntResults { limit } => self.hunt_view(limit),
            R::HuntSet { id, value } => self.hunt_set(&id, &value),
            R::HuntSave { id, name } => self.hunt_save(&id, name),
            R::HuntFreeze { id, value } => self.hunt_freeze(&id, value),
            R::HuntReset => {
                self.hunt = hunt::HuntState::default();
                self.hunt_view(0)
            }
            R::EngineInfo => Ok(Reply::data(Data::Engines { rows: self.detect_engines() })),
            R::PySet { index, value } => self.py_set(index, &value),
            R::PyAdd { index, description } => self.py_add(index, description),
            R::ScriptEnable { index } => self.script_set(index, true),
            R::ScriptDisable { index } => self.script_set(index, false),
            R::ScriptAdd { description, code } => Ok(self.script_add(description, code)),
        }
    }

    fn detect_engines(&self) -> Vec<EngineRow> {
        let Some(info) = &self.info else { return Vec::new() };
        let dirs = memetic_engines::detect::process_dirs(info.pid, &self.modules);
        memetic_engines::detect::detect(&self.modules, &dirs)
            .into_iter()
            .map(|d| EngineRow { engine: d.engine, encoding: d.encoding.map(|e| e.name().to_owned()), hint: d.hint })
            .collect()
    }

    fn proc(&self) -> Result<&Arc<Proc>, String> {
        self.proc.as_ref().ok_or_else(|| "not attached (use 'attach' or 'spawn')".to_owned())
    }

    fn attach_info(&self) -> Option<AttachInfo> {
        let info = self.info.as_ref()?;
        let pe = self.modules.iter().filter(|m| m.pe().is_some()).count();
        // comm is truncated to 15 chars: prefer the Windows image or executable name.
        let name = windows_exe_name(info)
            .map(|n| n.trim_end_matches(".exe").trim_end_matches(".EXE").to_owned())
            .or_else(|| info.exe.as_ref().and_then(|e| e.file_name()).map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| info.name.clone());
        Some(AttachInfo {
            pid: info.pid,
            name,
            wine: pe > 0,
            regions: self.regions.len(),
            modules: self.modules.len(),
            pe_modules: pe,
            pointer_size: self.ptr_size,
            online: self.online_peers(info.pid),
            anticheat_installed: self.anticheat_installed.clone(),
        })
    }

    pub fn status(&self) -> Status {
        Status {
            engine_pid: std::process::id(),
            attached: self.attach_info(),
            scan_results: self.scan.as_ref().map(Scan::count),
            scan_type: self.scan.as_ref().map(|s| s.options().value_type.name().to_owned()),
            table_entries: self.table.entries.len(),
            frozen: self.freezer.items().len(),
            changes: self.proc.as_ref().map_or(0, |p| p.changes()),
            profile: self.profile_file().map(|p| p.display().to_string()),
        }
    }

    fn ps(&self, filter: Option<&str>) -> Reply {
        let filter = filter.map(str::to_ascii_lowercase);
        let me = std::process::id();
        let rows = list_processes()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| {
                let cmd = p.cmdline.join(" ");
                if let Some(f) = &filter
                    && !p.name.to_ascii_lowercase().contains(f)
                    && !cmd.to_ascii_lowercase().contains(f)
                {
                    return None;
                }
                Some(ProcRow {
                    pid: p.pid,
                    attachable: p.pid != me && is_descendant_of(p.pid, me),
                    wine: looks_wine(&p),
                    name: p.name,
                    cmdline: cmd,
                })
            })
            .collect();
        Reply::data(Data::Processes { rows })
    }

    fn find_pid(&self, target: &str) -> Result<Pid, String> {
        if let Ok(pid) = target.parse() {
            return Ok(pid);
        }
        let t = target.to_ascii_lowercase();
        let me = std::process::id();
        let matches: Vec<ProcessInfo> = list_processes()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|p| p.pid != me)
            .filter(|p| {
                let exe = p.cmdline.first().map(|c| c.trim().rsplit(['/', '\\']).next().unwrap_or(c).to_ascii_lowercase());
                p.name.to_ascii_lowercase().contains(&t) || exe.is_some_and(|e| e.contains(&t))
            })
            .collect();
        match matches.as_slice() {
            [] => Err(format!("no process matches {target:?}")),
            [one] => Ok(one.pid),
            many => {
                // Prefer the one we can attach to (e.g. the game vs. a launcher with a similar name).
                let mine: Vec<_> = many.iter().filter(|p| is_descendant_of(p.pid, me)).collect();
                if let [one] = mine.as_slice() {
                    return Ok(one.pid);
                }
                let list: Vec<String> = many.iter().map(|p| format!("{} {}", p.pid, p.name)).collect();
                Err(format!("several processes match {target:?}: {}; use the pid", list.join(", ")))
            }
        }
    }

    fn attach(&mut self, target: &str) -> EngineResult {
        let pid = self.find_pid(target)?;
        let info = process_info(pid).map_err(|e| e.to_string())?;
        let proc = Arc::new(Proc::open(pid).map_err(|e| e.to_string())?);
        let regions = proc.regions().map_err(|e| e.to_string())?;
        let main = windows_exe_name(&info);
        let modules = enumerate_modules(&*proc, &regions, main.as_deref());
        // Single-player only: never touch a game whose anti-cheat is running.
        let dirs = memetic_engines::detect::process_dirs(pid, &modules);
        let ac = memetic_engines::guard::anticheat(&guard_names(&modules, &regions), &dirs);
        if let Some(ac) = ac.as_ref().filter(|a| a.active) {
            return Err(anticheat_refusal(ac.name));
        }
        self.detach();
        self.regions = regions;
        self.anticheat_installed = ac.map(|a| a.name.to_owned());
        self.online.set((None, 0));
        self.modules = modules;
        // 32-bit Windows games (WoW64) use 4-byte pointers.
        self.ptr_size = match self.modules.iter().find(|m| Some(&m.name) == main.as_ref()).and_then(Module::pe) {
            Some(pe) if !pe.is_64 => 4,
            _ => 8,
        };
        self.freezer.set_process(Some(proc.clone()), self.ptr_size);
        self.proc = Some(proc);
        self.info = Some(info);
        let info = self.attach_info().unwrap();
        let mut reply = Reply::data(Data::Attached(info.clone()));
        if let Some(ac) = &info.anticheat_installed {
            reply.messages.push(format!("warning: {ac} is installed with this game (not running). Use MeMetic only in offline/single-player mode"));
        }
        if info.online > 0 {
            reply.messages.push(format!(
                "warning: the game is connected to {} internet address(es). Values kept on a server may revert; MeMetic is meant for single-player",
                info.online
            ));
        }
        // Engine-aware defaults: e.g. RPG Maker → V8 Smi encoding for scans.
        for d in self.detect_engines() {
            reply.messages.push(format!("engine: {} — {}", d.engine, d.hint));
            if let Some(enc) = d.encoding.as_deref().and_then(Encoding::parse) {
                self.prefs.encoding = enc;
                reply.messages.push(format!("scan encoding set to '{}' (scanopt encoding plain to undo)", enc.name()));
            }
        }
        let info = self.info.clone().unwrap();
        reply.messages.extend(self.profile_on_attach(&info));
        self.start_locating();
        if !self.table.entries.is_empty() {
            reply.messages.extend(self.apply_table_freezes());
        }
        Ok(reply)
    }

    fn spawn(&mut self, argv: &[String]) -> EngineResult {
        let (prog, args) = argv.split_first().ok_or("usage: spawn <cmd> [args...]")?;
        let child = Command::new(prog)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn {prog}: {e}"))?;
        let pid = child.id();
        self.children.push(child);
        // Give the dynamic loader a moment so the memory map is populated.
        std::thread::sleep(Duration::from_millis(100));
        let lower = prog.to_ascii_lowercase();
        if ["wine", "proton", "steam", "umu"].iter().any(|l| lower.contains(l)) || lower.ends_with(".exe") {
            return Ok(Reply::msg(format!(
                "started {pid}. Wine/Proton start the game as a separate process: wait for it, then 'attach <Game.exe>'"
            )));
        }
        self.attach(&pid.to_string())
    }

    /// Re-check the attached game for anti-cheat that started after we attached.
    fn guard_tick(&mut self) {
        if self.proc.is_none() || self.guard_at.elapsed() < GUARD_EVERY {
            return;
        }
        self.guard_at = Instant::now();
        let Some(pid) = self.info.as_ref().map(|i| i.pid) else { return };
        let names: Vec<String> = games::mapped_names(pid).into_iter().collect();
        if let Some(ac) = memetic_engines::guard::anticheat(&names, &[]).filter(|a| a.active) {
            self.detach();
            self.events.push_back(anticheat_refusal(ac.name));
        }
    }

    /// Internet peers of the game, re-read at most every 3 s.
    fn online_peers(&self, pid: Pid) -> usize {
        let (at, n) = self.online.get();
        if at.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return n;
        }
        let n = memetic_os_linux::internet_peers(pid).len();
        self.online.set((Some(Instant::now()), n));
        n
    }

    /// Undo everything MeMetic changed in the game.
    fn revert(&mut self) -> EngineResult {
        let proc = self.proc()?.clone();
        // Where frozen values live right now: those are still MeMetic's.
        let ours: Vec<Address> = self
            .freezer
            .items()
            .iter()
            .filter(|f| {
                f.guard.as_ref().is_none_or(|(g, v)| {
                    g.resolve(&*proc, self.ptr_size, |_| None).ok().and_then(|a| proc.read_pod::<u64>(a).ok()) == Some(*v)
                })
            })
            .filter_map(|f| f.path.resolve(&*proc, self.ptr_size, |_| None).ok())
            .collect();
        self.freezer.clear();
        for e in &mut self.table.entries {
            e.freeze = None;
        }
        let mut msgs = Vec::new();
        let mut enabled: Vec<usize> = self.scripts_enabled.iter().copied().collect();
        enabled.sort_unstable();
        for i in enabled.into_iter().rev() {
            if let Err(e) = self.script_set(i, false) {
                msgs.push(e);
            }
        }
        let r = proc.undo_all(&ours);
        self.patches_forget();
        let mut text = format!("{} change(s) undone", r.restored);
        if r.already > 0 {
            text.push_str(&format!(", {} already original", r.already));
        }
        if r.changed_by_game > 0 {
            text.push_str(&format!(", {} left alone (the game changed them since)", r.changed_by_game));
        }
        if r.gone > 0 {
            text.push_str(&format!(", {} no longer in memory", r.gone));
        }
        msgs.insert(0, text);
        Ok(Reply { messages: msgs, data: Data::None })
    }

    fn detach_by_user(&mut self) -> Option<Pid> {
        self.profile_forget_reattach();
        self.detach()
    }

    /// Returns the pid we were attached to.
    fn detach(&mut self) -> Option<Pid> {
        // Frozen addresses belong to this process: never keep writing them into the next one.
        self.freezer.clear();
        self.freezer.set_process(None, 8);
        self.proc = None;
        self.scan = None;
        self.regions.clear();
        self.modules.clear();
        self.last_list.clear();
        // Patches and symbols belonged to that process.
        self.user_symbols.clear();
        self.script_allocs.clear();
        self.scripts_enabled.clear();
        self.py = python::PyState::default();
        self.hunt = hunt::HuntState::default();
        self.anticheat_installed = None;
        self.watch = None;
        self.patches_forget();
        // Pointer chains are kept on purpose: rescanning them in the next run is the point.
        self.info.take().map(|i| i.pid)
    }

    fn refresh_regions(&mut self) -> Result<(), String> {
        let proc = self.proc()?.clone();
        self.regions = proc.regions().map_err(|e| e.to_string())?;
        let hint = self.info.as_ref().and_then(windows_exe_name);
        self.modules = enumerate_modules(&*proc, &self.regions, hint.as_deref());
        Ok(())
    }

    fn list_modules(&mut self, filter: Option<&str>) -> EngineResult {
        self.refresh_regions()?;
        let f = filter.map(str::to_ascii_lowercase);
        let rows = self
            .modules
            .iter()
            .filter(|m| f.as_ref().is_none_or(|f| m.name.to_ascii_lowercase().contains(f)))
            .map(|m| ModuleRow {
                name: m.name.clone(),
                base: m.base,
                size: m.size,
                kind: module_kind(m),
                path: m.path.as_ref().map(|p| p.display().to_string()),
            })
            .collect();
        Ok(Reply::data(Data::Modules { rows }))
    }

    fn exports(&self, module: &str, filter: Option<&str>) -> EngineResult {
        let m = self
            .modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(module))
            .ok_or_else(|| format!("no module named {module:?} (see 'modules')"))?;
        let info = m.pe().ok_or("exports are only supported for PE modules for now")?;
        let f = filter.map(str::to_ascii_lowercase);
        let rows = pe::read_exports(&**self.proc()?, m.base, info)
            .into_iter()
            .map(|e| {
                let name = e.name.unwrap_or_else(|| format!("#{}", e.ordinal));
                let address = e.forwarder.is_none().then_some(m.base + e.rva as u64);
                ExportRow { name, address, rva: e.rva, forwarder: e.forwarder }
            })
            .filter(|e| f.as_ref().is_none_or(|f| e.name.to_ascii_lowercase().contains(f)))
            .collect();
        Ok(Reply::data(Data::Exports { module: m.name.clone(), rows }))
    }

    /// `module+0xoff` for addresses inside modules, a region tag otherwise.
    pub fn describe(&self, addr: Address) -> String {
        if let Some(m) = find_module(&self.modules, addr) {
            return format!("{}+{:#x}", m.name, addr - m.base);
        }
        match self.regions.iter().find(|r| r.contains(addr)).map(|r| &r.kind) {
            Some(RegionKind::File(path)) => format!("[{}]", path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())),
            Some(RegionKind::Heap) => "[heap]".into(),
            Some(RegionKind::Stack) => "[stack]".into(),
            _ => String::new(),
        }
    }

    fn is_wine_target(&self) -> bool {
        self.modules.iter().any(|m| m.pe().is_some())
    }

    /// Scan filter with the Wine/Proton noise rules applied when relevant.
    fn effective_filter(&self) -> RegionFilter {
        let mut f = self.prefs.filter.clone();
        if self.prefs.noise_filter && self.is_wine_target() {
            // Game state lives in Wine-managed virtual memory (Windows heaps, PE .data).
            // The brk heap, the Unix main stack and Unix libraries (ntdll.so, Mesa,
            // libc...) belong to the Unix side.
            f.include_brk_heap = false;
            f.include_main_stack = false;
            f.exclude.extend(self.modules.iter().filter(|m| m.pe().is_none()).map(|m| (m.base, m.end())));
            // KUSER_SHARED_DATA and Wine's reserved page next to it.
            f.exclude.push((0x7ffe_0000, 0x7fff_0000));
        }
        f
    }

    fn list_regions(&mut self, all: bool) -> EngineResult {
        self.refresh_regions()?;
        let filter = self.effective_filter();
        let mut scannable_bytes = 0;
        let rows = self
            .regions
            .iter()
            .filter_map(|r| {
                let scannable = filter.accepts(r);
                if scannable {
                    scannable_bytes += r.len();
                }
                (all || scannable).then(|| RegionRow {
                    start: r.start,
                    end: r.end,
                    perms: r.perms.to_string(),
                    what: match &r.kind {
                        RegionKind::File(p) => p.display().to_string(),
                        RegionKind::Anonymous => String::new(),
                        RegionKind::Heap => "[heap]".into(),
                        RegionKind::Stack => "[stack]".into(),
                        RegionKind::Special(s) => s.clone(),
                    },
                    scannable,
                })
            })
            .collect();
        Ok(Reply::data(Data::Regions { rows, scannable_bytes }))
    }

    fn scanopt(&mut self, key: Option<&str>, value: Option<&str>) -> EngineResult {
        let on = |v: Option<&str>| match v {
            Some("on" | "1" | "true" | "yes") => Ok(true),
            Some("off" | "0" | "false" | "no") => Ok(false),
            _ => Err("expected on|off".to_owned()),
        };
        match key {
            None => {}
            Some("noise") => self.prefs.noise_filter = on(value)?,
            Some("exec") => self.prefs.filter.include_exec = on(value)?,
            Some("files") => self.prefs.filter.include_file_backed = on(value)?,
            Some("writable") => self.prefs.filter.writable_only = on(value)?,
            Some("encoding") => {
                let v = value.ok_or("usage: scanopt encoding <plain|smi|smi64|godot|gamemaker|lua54|lua53>")?;
                self.prefs.encoding = Encoding::parse(v).ok_or_else(|| {
                    let all: Vec<_> = Encoding::ALL.iter().map(|e| format!("{} ({})", e.name(), e.description())).collect();
                    format!("unknown encoding {v:?}; one of:\n  {}", all.join("\n  "))
                })?;
            }
            Some("align") => {
                let a = value.ok_or("usage: scanopt align <n|auto>")?;
                self.prefs.align = match a {
                    "auto" => None,
                    n => match n.parse() {
                        Ok(0) | Err(_) => return Err("alignment must be a number ≥ 1 or 'auto'".into()),
                        Ok(n) => Some(n),
                    },
                };
            }
            Some(k) => return Err(format!("unknown option {k:?}")),
        }
        let f = &self.prefs.filter;
        Ok(Reply::data(Data::Options(ScanOptsView {
            noise_filter: self.prefs.noise_filter,
            noise_applies: self.proc.is_none() || self.is_wine_target(),
            align: self.prefs.align,
            exec: f.include_exec,
            files: f.include_file_backed,
            writable_only: f.writable_only,
            encoding: self.prefs.encoding.name().into(),
        })))
    }

    fn scan_summary(&mut self, elapsed: Duration) -> Reply {
        let scan = self.scan.as_ref().unwrap();
        let (count, ram_bytes, disk_bytes) = (scan.count(), scan.memory_bytes(), scan.disk_bytes());
        let preview = if count <= PREVIEW { self.result_rows(0, PREVIEW) } else { Vec::new() };
        Reply::data(Data::Scan(ScanSummary { count, elapsed_ms: elapsed.as_secs_f64() * 1e3, ram_bytes, disk_bytes, preview }))
    }

    /// Drop candidates whose engine type tag doesn't match.
    fn apply_tag_filter(&mut self) -> Option<String> {
        let (enc, user) = self.scan_codec;
        let (off, tag) = enc.tag(user)?;
        let proc = self.proc.clone()?;
        let scan = self.scan.as_mut()?;
        if scan.count() > 4_000_000 {
            return Some(format!("{} type tag check deferred until fewer results", enc.name()));
        }
        scan.retain(|a| {
            let mut b = vec![0u8; tag.len()];
            proc.read(a.wrapping_add_signed(off), &mut b).is_ok() && b == tag
        });
        None
    }

    fn first_scan(&mut self, args: &[String]) -> EngineResult {
        let requested = parse_type(args.first().ok_or("usage: scan <type> [op] <value>")?)?;
        let enc = self.prefs.encoding;
        let user = enc.user_type(requested);
        let (cmp, tol) = parse_compare(user, &args[1..], true)?;
        let ty = enc.raw_type(user);
        let cmp = encode_compare(enc, cmp);
        self.refresh_regions()?;
        let proc = self.proc()?.clone();
        let mut opts = ScanOptions::new(ty);
        if ty.is_float() && !user.is_float() {
            opts.float_tolerance = 0.5; // integers shown by engines that store doubles
        }
        opts.regions = self.effective_filter();
        if let Some(a) = self.prefs.align {
            opts.alignment = a;
        }
        opts.spill = spill_config();
        if let Some(t) = tol {
            opts.float_tolerance = t;
        }
        let t0 = Instant::now();
        self.scan = Some(Scan::first(&*proc, opts, cmp).map_err(|e| e.to_string())?);
        self.scan_codec = (enc, user);
        let note = self.apply_tag_filter();
        let mut r = self.scan_summary(t0.elapsed());
        if enc != Encoding::Plain {
            r.messages.push(format!("encoding: {} ({})", enc.name(), enc.description()));
        }
        r.messages.extend(note);
        Ok(r)
    }

    fn next_scan(&mut self, args: &[String]) -> EngineResult {
        let proc = self.proc()?.clone();
        let (enc, user) = self.scan_codec;
        let scan = self.scan.as_mut().ok_or("no scan yet (use 'scan')")?;
        let (cmp, tol) = parse_compare(user, args, false)?;
        if let Some(t) = tol {
            scan.set_float_tolerance(t);
        }
        let t0 = Instant::now();
        scan.next(&*proc, encode_compare(enc, cmp)).map_err(|e| e.to_string())?;
        let note = self.apply_tag_filter();
        let mut r = self.scan_summary(t0.elapsed());
        r.messages.extend(note);
        Ok(r)
    }

    fn result_rows(&mut self, offset: usize, limit: usize) -> Vec<ResultRow> {
        let (Some(scan), Some(proc)) = (self.scan.as_ref(), self.proc.as_ref()) else { return Vec::new() };
        let ty = scan.options().value_type;
        let (enc, user) = self.scan_codec;
        let mut buf = vec![0u8; ty.size()];
        let rows: Vec<ResultRow> = scan
            .results()
            .skip(offset)
            .take(limit)
            .enumerate()
            .map(|(i, r)| ResultRow {
                index: i,
                address: r.address,
                location: self.describe(r.address),
                previous: enc.decode(r.value, user).to_string(),
                current: proc.read(r.address, &mut buf).ok().map(|()| enc.decode(ty.decode(&buf), user).to_string()),
            })
            .collect();
        self.last_list = rows.iter().map(|r| r.address).collect();
        rows
    }

    fn results(&mut self, offset: usize, limit: usize) -> EngineResult {
        let total = self.scan.as_ref().ok_or("no scan")?.count();
        self.proc()?;
        let rows = self.result_rows(offset, limit);
        Ok(Reply::data(Data::Results { rows, total }))
    }

    /// Parse `#N` (scan result), `p#N` (pointer chain), hex, `module+off` or a pointer chain.
    fn parse_target(&self, s: &str) -> Result<PointerPath, String> {
        if let Some(i) = s.strip_prefix("p#") {
            let i: usize = i.parse().map_err(|_| "bad pointer index")?;
            return self.pointers.get(i).map(PointerChain::to_path).ok_or_else(|| format!("no pointer p#{i} (see 'ptrs')"));
        }
        if let Some(i) = s.strip_prefix('#') {
            let i: usize = i.parse().map_err(|_| "bad result index")?;
            let a = self.last_list.get(i).copied().ok_or_else(|| format!("no result #{i} in the last list"))?;
            return Ok(PointerPath::absolute(a));
        }
        PointerPath::parse(s).map_err(|e| e.to_string())
    }

    /// Module base, or a symbol registered by an Auto Assembler script.
    fn module_base(&self, name: &str) -> Option<Address> {
        self.modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
            .map(|m| m.base)
            .or_else(|| self.user_symbols.get(&name.to_ascii_lowercase()).copied())
    }

    fn resolve(&self, path: &PointerPath) -> Result<Address, String> {
        path.resolve(&**self.proc()?, self.ptr_size, |n| self.module_base(n)).map_err(|e| e.to_string())
    }

    fn value_row(&self, addr: Address, ty: ValueType, value: String) -> Reply {
        Reply::data(Data::Value(ValueRow { address: addr, location: self.describe(addr), ty: ty.name().into(), value }))
    }

    fn read(&self, addr: &str, ty: &str) -> EngineResult {
        let addr = self.resolve(&self.parse_target(addr)?)?;
        let ty = parse_type(ty)?;
        let mut buf = vec![0u8; ty.size()];
        self.proc()?.read(addr, &mut buf).map_err(|e| e.to_string())?;
        Ok(self.value_row(addr, ty, ty.decode(&buf).to_string()))
    }

    fn write(&self, addr: &str, ty: &str, value: &str) -> EngineResult {
        let addr = self.resolve(&self.parse_target(addr)?)?;
        let ty = parse_type(ty)?;
        let v = parse_value(ty, value)?;
        self.proc()?.write(addr, &v.to_bytes()).map_err(|e| e.to_string())?;
        Ok(self.value_row(addr, ty, v.to_string()))
    }

    fn set_all(&self, value: &str) -> EngineResult {
        let scan = self.scan.as_ref().ok_or("no scan")?;
        if scan.count() > 1000 {
            return Err(format!("{} results; narrow down to ≤1000 first", scan.count()));
        }
        let (enc, user) = self.scan_codec;
        let bytes = enc.encode(parse_value(user, value)?).to_bytes();
        let proc = self.proc()?;
        let ok = scan.results().filter(|r| proc.write(r.address, &bytes).is_ok()).count();
        Ok(Reply::msg(format!("wrote {value} to {ok}/{} addresses", scan.count())))
    }

    /// Freeze `path` at `value` (or its current value) under `key`.
    /// Is the guard (if any) satisfied: the u64 at `guard` equals 1?
    fn start_freeze(&self, key: String, path: &PointerPath, ty: ValueType, value: Option<Value>, guard: Option<(&PointerPath, u64)>) -> EngineResult {
        let addr = self.resolve(path)?;
        let bytes = match value {
            Some(v) => v.to_bytes(),
            None => {
                let mut b = vec![0u8; ty.size()];
                self.proc()?.read(addr, &mut b).map_err(|e| e.to_string())?;
                b
            }
        };
        self.proc()?.write(addr, &bytes).map_err(|e| e.to_string())?;
        let resolved = path.with_resolved_base(|n| self.module_base(n)).map_err(|e| e.to_string())?;
        let shown = ty.decode(&bytes).to_string();
        let guard = guard
            .map(|(g, v)| g.with_resolved_base(|n| self.module_base(n)).map(|p| (p, v)))
            .transpose()
            .map_err(|e| e.to_string())?;
        self.freezer.insert(Item { key, path: resolved, ty, bytes, guard });
        Ok(self.value_row(addr, ty, shown).with_msg("frozen"))
    }

    fn unfreeze(&self, what: &str) -> EngineResult {
        if what == "all" {
            self.freezer.clear();
        } else if !self.freezer.remove(&self.parse_target(what)?.to_string()) {
            return Err("not frozen (see 'frozen')".into());
        }
        Ok(Reply::msg(format!("{} frozen", self.freezer.items().len())))
    }

    fn frozen(&self) -> Reply {
        let rows = self
            .freezer
            .items()
            .into_iter()
            .map(|f| FrozenRow { key: f.key, expression: f.path.to_string(), ty: f.ty.name().into(), value: f.ty.decode(&f.bytes).to_string() })
            .collect();
        Reply::data(Data::Frozen { rows })
    }

    fn entry(&self, i: usize) -> Result<&Entry, String> {
        self.table.entries.get(i).ok_or_else(|| format!("no entry {i} (table has {})", self.table.entries.len()))
    }

    fn table_add(&mut self, addr: &str, ty: &str, description: Option<String>) -> EngineResult {
        let path = self.parse_target(addr)?;
        let requested = parse_type(ty)?;
        // Entries taken from an encoded scan (or added while an encoding is active) keep it.
        let enc = if self.scan.is_some() && self.scan_codec.0 != Encoding::Plain { self.scan_codec.0 } else { self.prefs.encoding };
        let ty = enc.user_type(requested);
        let description = description.filter(|d| !d.is_empty()).unwrap_or_else(|| format!("entry {}", self.table.entries.len()));
        // Store absolute addresses inside modules as module+offset so the table survives ASLR.
        let path = match (&path.base, path.ops.is_empty()) {
            (Base::Absolute(a), true) => match find_module(&self.modules, *a) {
                Some(m) => PointerPath::parse(&format!("\"{}\"+{:X}", m.name, a - m.base)).map_err(|e| e.to_string())?,
                None => path,
            },
            _ => path,
        };
        if self.table.game.process.is_none() {
            self.table.game.process = self.info.as_ref().map(|i| windows_exe_name(i).unwrap_or_else(|| i.name.clone()));
        }
        let enc_note = if enc == Encoding::Plain { String::new() } else { format!(", {}", enc.name()) };
        let msg = format!("[{}] {description}: {path} ({ty}{enc_note})", self.table.entries.len());
        let encoding = (enc != Encoding::Plain).then(|| enc.name().to_owned());
        self.table.entries.push(Entry { description, address: path, ty, freeze: None, hex: false, group: None, hotkeys: Vec::new(), encoding, alternatives: Vec::new() });
        Ok(Reply::msg(msg))
    }

    fn table_rows(&self) -> Reply {
        let rows = self
            .table
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut row = TableRow {
                    index: i,
                    group: e.group.clone(),
                    description: e.description.clone(),
                    expression: e.address.to_string(),
                    ty: e.ty.name().into(),
                    frozen: self.freezer.contains(&format!("entry:{i}")),
                    address: None,
                    value: None,
                    error: None,
                    session_only: matches!(e.address.base, Base::Absolute(_)),
                    locating: self.is_locating(i),
                };
                if let Some(proc) = &self.proc {
                    match self.resolve(&e.address) {
                        Ok(a) => {
                            row.address = Some(a);
                            let (enc, raw) = entry_codec(e);
                            let mut b = vec![0u8; raw.size()];
                            match proc.read(a, &mut b) {
                                Ok(()) => row.value = Some(enc.decode(raw.decode(&b), e.ty).to_string()),
                                Err(err) => row.error = Some(err.to_string()),
                            }
                        }
                        Err(err) => row.error = Some(err),
                    }
                }
                row
            })
            .collect();
        Reply::data(Data::Table { rows })
    }

    fn table_set(&mut self, i: usize, value: &str) -> EngineResult {
        let e = self.entry(i)?.clone();
        if let Some(slot) = python::entry_slot(&e) {
            let v: f64 = value.trim().replace(',', ".").parse().map_err(|_| format!("bad number {value:?}"))?;
            let now = self.py_write(slot, v)?;
            return Ok(Reply::msg(format!("[{i}] {} := {now}", e.description)));
        }
        let e = &e;
        let v = parse_value(e.ty, value)?;
        let a = self.resolve(&e.address)?;
        self.proc()?.write(a, &entry_codec(e).0.encode(v).to_bytes()).map_err(|e| e.to_string())?;
        Ok(Reply::msg(format!("[{i}] {} := {v}", e.description)))
    }

    fn table_freeze(&mut self, i: usize, value: Option<&str>) -> EngineResult {
        let e = self.entry(i)?.clone();
        if python::entry_slot(&e).is_some() {
            return self.py_freeze_entry(i, value);
        }
        let (enc, raw) = entry_codec(&e);
        let value = value.map(|v| parse_value(e.ty, v)).transpose()?.map(|v| enc.encode(v));
        let key = format!("entry:{i}");
        let reply = self.start_freeze(key.clone(), &e.address, raw, value, None)?;
        // Remember the frozen value (user-facing) in the table.
        if let Some(item) = self.freezer.items().into_iter().find(|f| f.key == key) {
            self.table.entries[i].freeze = Some(enc.decode(raw.decode(&item.bytes), e.ty).to_string());
        }
        Ok(reply)
    }

    /// Entry indices shift after deletions: rebuild the table's freeze items.
    fn rekey_table_freezes(&mut self) -> Vec<String> {
        // Indices shifted: recompute which permanent cheats still need locating.
        if !self.locating.is_empty() {
            self.start_locating();
        }
        for f in self.freezer.items() {
            if f.key.starts_with("entry:") {
                self.freezer.remove(&f.key);
            }
        }
        if self.proc.is_some() { self.apply_table_freezes() } else { Vec::new() }
    }

    /// Start freezing every entry that has a `freeze` value; returns messages.
    fn apply_table_freezes(&mut self) -> Vec<String> {
        let mut msgs = Vec::new();
        for (i, e) in self.table.entries.clone().into_iter().enumerate() {
            let Some(v) = &e.freeze else { continue };
            if self.is_locating(i) {
                msgs.push(format!("[{i}] {}: frozen once located", e.description));
                continue;
            }
            if python::entry_slot(&e).is_some() {
                match self.py_freeze_entry(i, Some(v)) {
                    Ok(_) => msgs.push(format!("[{i}] {} frozen at {v}", e.description)),
                    Err(err) => msgs.push(format!("[{i}] {}: not frozen yet ({err})", e.description)),
                }
                continue;
            }
            let (enc, raw) = entry_codec(&e);
            match parse_value(e.ty, v) {
                Err(err) => msgs.push(format!("[{i}] {}: {err}", e.description)),
                Ok(value) => match self.start_freeze(format!("entry:{i}"), &e.address, raw, Some(enc.encode(value)), None) {
                    Ok(_) => msgs.push(format!("[{i}] {} frozen at {v}", e.description)),
                    Err(err) => msgs.push(format!("[{i}] {}: not frozen yet ({err})", e.description)),
                },
            }
        }
        msgs
    }

    /// Pointer chains from module statics to `target` (and the pointer map size).
    fn find_chains(&mut self, target: Address, opts: &FindOptions) -> Result<(Vec<PointerChain>, usize), String> {
        self.refresh_regions()?;
        let proc = self.proc()?.clone();
        let filter = self.effective_filter();
        // Where pointers may live: writable memory (heaps, module .data/.bss), minus noise.
        let scan: Vec<Region> = self.regions.iter().filter(|r| filter.accepts(r) && r.perms.write).cloned().collect();
        // Statics: module images. In Wine/Proton only Windows modules count (Unix-side
        // libraries change with every Proton update, so chains through them are fragile).
        let wine = self.is_wine_target() && self.prefs.noise_filter;
        let main = self.info.as_ref().map(|i| windows_exe_name(i).unwrap_or_else(|| i.name.clone()));
        let statics = self
            .modules
            .iter()
            .filter(|m| !wine || m.pe().is_some())
            .map(|m| {
                let is_main = main.as_ref().is_some_and(|n| m.name.eq_ignore_ascii_case(n) || m.name.starts_with(n.as_str()))
                    || m.pe().is_some_and(|p| !p.is_dll());
                let path = m.path.as_ref().map(|p| p.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                let system = path.starts_with("/usr/") || path.starts_with("/lib") || path.contains("/wine/") || path.contains("/system32/") || path.contains("/syswow64/");
                StaticRange { name: m.name.clone(), base: m.base, end: m.end(), priority: if is_main { 0 } else if system { 2 } else { 1 } }
            })
            .collect();
        let map = PointerMap::build(&*proc, &scan, &self.regions, statics, self.ptr_size);
        Ok((map.find(target, opts), map.len()))
    }

    fn ptr_scan(&mut self, addr: &str, max_depth: Option<usize>, max_offset: Option<u64>) -> EngineResult {
        let target = self.resolve(&self.parse_target(addr)?)?;
        let mut opts = FindOptions::default();
        if let Some(d) = max_depth {
            opts.max_depth = d.clamp(1, 8);
        }
        if let Some(o) = max_offset {
            opts.max_offset = o;
        }
        let t0 = Instant::now();
        let (chains, map_len) = self.find_chains(target, &opts)?;
        self.pointers = chains;
        let elapsed = t0.elapsed().as_secs_f64() * 1e3;
        let mut r = self.ptr_results(0, 20, Some(elapsed), Some(map_len))?;
        if self.pointers.is_empty() {
            r.messages.push("no chains found: try a larger depth/offset (ptrscan <addr> <depth> <maxoff>)".into());
        } else {
            r.messages.push(format!(
                "{} chains to {target:#x}. Restart the game, find the value again and run 'ptrrescan <addr>' to keep the reliable ones",
                self.pointers.len()
            ));
        }
        Ok(r)
    }

    fn ptr_rescan(&mut self, addr: &str) -> EngineResult {
        if self.pointers.is_empty() {
            return Err("no pointer chains to rescan (run 'ptrscan' first)".into());
        }
        let target = self.resolve(&self.parse_target(addr)?)?;
        self.refresh_regions()?;
        let proc = self.proc()?.clone();
        let before = self.pointers.len();
        let t0 = Instant::now();
        let modules: Vec<(String, Address)> = self.modules.iter().map(|m| (m.name.to_ascii_lowercase(), m.base)).collect();
        let base = |n: &str| {
            let n = n.to_ascii_lowercase();
            modules.iter().find(|m| m.0 == n).map(|m| m.1)
        };
        self.pointers = memetic_ptr::rescan(&self.pointers, &*proc, self.ptr_size, base, target);
        let elapsed = t0.elapsed().as_secs_f64() * 1e3;
        let r = self.ptr_results(0, 20, Some(elapsed), None)?;
        Ok(r.with_msg(format!("{} of {before} chains still lead to {target:#x}", self.pointers.len())))
    }

    fn ptr_results(&self, offset: usize, limit: usize, elapsed_ms: Option<f64>, map_pointers: Option<usize>) -> EngineResult {
        let rows = self
            .pointers
            .iter()
            .enumerate()
            .skip(offset)
            .take(limit)
            .map(|(i, c)| {
                let path = c.to_path();
                PointerRow {
                    index: i,
                    expression: path.to_string(),
                    depth: c.offsets.len(),
                    address: self.proc.as_ref().and_then(|_| self.resolve(&path).ok()),
                }
            })
            .collect();
        Ok(Reply::data(Data::Pointers(PointerResults { rows, total: self.pointers.len(), elapsed_ms, map_pointers })))
    }

    fn table_save(&mut self, file: Option<String>) -> EngineResult {
        let path = match file {
            Some(f) => PathBuf::from(f),
            None => self.table_path.clone().ok_or("usage: save <file.mmt>")?,
        };
        let ct = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ct"));
        // Exporting to .CT is not supported: save the converted table next to it.
        let path = if path.extension().is_none() || ct { path.with_extension("mmt") } else { path };
        self.table.save(&path).map_err(|e| e.to_string())?;
        let msg = format!("saved {} entries to {}", self.table.entries.len(), path.display());
        self.table_path = Some(path);
        Ok(Reply::msg(msg))
    }

    fn table_load(&mut self, file: &str) -> EngineResult {
        let is_ct = std::path::Path::new(file).extension().is_some_and(|e| e.eq_ignore_ascii_case("ct"));
        let (table, mut msgs) = if is_ct {
            let xml = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let (mut t, report) = memetic_table::ct::import(&xml).map_err(|e| format!("{file}: {e}"))?;
            let mut msgs = vec![format!("imported .CT table {file}: {}", report.summary())];
            for s in report.skipped.iter().take(15) {
                msgs.push(format!("  skipped {s}"));
            }
            if report.skipped.len() > 15 {
                msgs.push(format!("  … {} more skipped", report.skipped.len() - 15));
            }
            if report.scripts > 0 {
                msgs.push("Auto Assembler scripts: see 'scripts', activate with 'enable <idx>'".into());
            }
            // .CT tables don't record the process; keep whatever we are attached to.
            t.game.process = self.info.as_ref().map(|i| windows_exe_name(i).unwrap_or_else(|| i.name.clone()));
            (t, msgs)
        } else {
            let t = Table::load(file).map_err(|e| e.to_string())?;
            let n = t.entries.len();
            (t, vec![format!("loaded {n} entries from {file}")])
        };
        self.freezer.clear();
        if !self.scripts_enabled.is_empty() {
            msgs.push(format!("note: {} script(s) of the previous table stay active in the game", self.scripts_enabled.len()));
        }
        self.scripts_enabled.clear();
        self.script_allocs.clear();
        self.table = table;
        self.table_path = Some(PathBuf::from(file));
        match (&self.proc, self.table.game.process.clone()) {
            (None, Some(name)) => match self.attach(&name) {
                Ok(r) => msgs.extend(r.messages),
                Err(e) => msgs.push(format!("could not attach to {name:?}: {e}")),
            },
            (Some(_), _) => {
                self.start_locating();
                msgs.extend(self.apply_table_freezes())
            }
            _ => {}
        }
        let mut reply = self.table_rows();
        reply.messages = msgs;
        Ok(reply)
    }
}
