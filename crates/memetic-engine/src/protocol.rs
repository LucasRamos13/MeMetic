//! Request/Reply types shared by the local engine and the agent socket.
//!
//! Arguments stay textual (addresses, values, comparisons are parsed by the
//! engine) so every front-end — CLI, GUI, remote web UI — shares one parser.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    Ps { filter: Option<String> },
    /// pid or (part of a) process name.
    Attach { target: String },
    /// Start a program as a child of the engine's process and attach (unless it is a launcher).
    Spawn { argv: Vec<String> },
    Detach,
    Regions { all: bool },
    Modules { filter: Option<String> },
    Exports { module: String, filter: Option<String> },
    /// `ty` + comparison words, e.g. `["i32", "between", "1", "100"]`.
    Scan { args: Vec<String> },
    Next { args: Vec<String> },
    Undo,
    Reset,
    Results { offset: usize, limit: usize },
    ScanOpt { key: Option<String>, value: Option<String> },
    Read { addr: String, ty: String },
    Write { addr: String, ty: String, value: String },
    SetAll { value: String },
    Freeze { addr: String, ty: String, value: Option<String> },
    Unfreeze { what: String },
    Frozen,
    TableAdd { addr: String, ty: String, description: Option<String> },
    Table,
    TableSet { index: usize, value: String },
    TableFreeze { index: usize, value: Option<String> },
    TableUnfreeze { index: usize },
    TableDel { index: usize },
    TableRename { index: usize, description: String },
    TableClear,
    Save { path: Option<String> },
    Load { path: String },
    /// Find static pointer chains to `addr`.
    PtrScan { addr: String, max_depth: Option<usize>, max_offset: Option<u64> },
    /// Keep only the stored chains that resolve to `addr` now (after a restart).
    PtrRescan { addr: String },
    PtrResults { offset: usize, limit: usize },
    /// Auto Assembler scripts in the table.
    Scripts,
    /// Probable games first (engine detected, Wine/Proton, started by MeMetic); `all` adds every process.
    Games { all: bool },
    /// Guided value hunt with an automatic strategy (Python variables, engine
    /// encoding, or integer + decimal at once). `value: None` = unknown value.
    HuntStart { value: Option<String> },
    /// A number, or "increased" | "decreased" | "changed" | "unchanged".
    HuntRefine { how: String },
    HuntResults { limit: usize },
    HuntSet { id: String, value: String },
    /// Add the candidate to the table (returns its index in a message).
    HuntSave { id: String, name: Option<String> },
    /// Add to the table and freeze (at `value`, or the current value).
    HuntFreeze { id: String, value: Option<String> },
    HuntReset,
    /// Undo every change MeMetic made to the game: unfreeze, disable scripts,
    /// restore original bytes (where the game did not change them since).
    Revert,
    /// Turn a cheat at a plain address into pointer paths that survive restarts.
    TablePermanent { index: usize },
    /// Hardware watchpoint: which instructions write (or, with `access`, also read) the value.
    WatchStart { addr: String, ty: String, access: bool },
    WatchResults,
    WatchStop,
    /// Disable (NOP) or restore an instruction found by the watch.
    WatchPatch { address: u64, disable: bool },
    /// Python/Ren'Py: find variables holding ≈value (tolerance defaults to rounding).
    PyFind { value: String, tolerance: Option<f64> },
    /// Python: keep tracked variables now holding `value` ("changed"/"same" also accepted).
    PyNext { value: String },
    PyVars,
    /// Detected game engine(s) and how to search them.
    EngineInfo,
    PySet { index: usize, value: String },
    PyAdd { index: usize, description: Option<String> },
    ScriptEnable { index: usize },
    ScriptDisable { index: usize },
    /// Add an Auto Assembler script to the table.
    ScriptAdd { description: String, code: String },
    /// Run Lua code (sandboxed memory API).
    Lua { code: String },
    /// Run the table's own Lua script (never automatic: tables from the internet carry code).
    TableLua,
    /// Enable/disable global hotkeys (None = just report).
    Hotkeys { enable: Option<bool> },
    /// `keys` like "Ctrl+F1"; action: toggle, freeze, unfreeze, set, inc, dec.
    HotkeyBind { index: usize, action: String, keys: String, value: Option<String> },
    HotkeyUnbind { index: usize },
    /// Drain asynchronous notifications (hotkeys fired, ...).
    Events,
}

/// Free-form messages (warnings, confirmations) plus structured data.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Reply {
    pub messages: Vec<String>,
    pub data: Data,
}

impl Reply {
    pub fn msg(m: impl Into<String>) -> Self {
        Self { messages: vec![m.into()], data: Data::None }
    }
    pub fn data(data: Data) -> Self {
        Self { messages: Vec::new(), data }
    }
    pub fn with_msg(mut self, m: impl Into<String>) -> Self {
        self.messages.push(m.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Data {
    #[default]
    None,
    Status(Status),
    Processes { rows: Vec<ProcRow> },
    Attached(AttachInfo),
    Regions { rows: Vec<RegionRow>, scannable_bytes: u64 },
    Modules { rows: Vec<ModuleRow> },
    Exports { module: String, rows: Vec<ExportRow> },
    Scan(ScanSummary),
    Results { rows: Vec<ResultRow>, total: usize },
    Value(ValueRow),
    Table { rows: Vec<TableRow> },
    Frozen { rows: Vec<FrozenRow> },
    Options(ScanOptsView),
    Pointers(PointerResults),
    Scripts { rows: Vec<ScriptRow> },
    Hotkeys(HotkeyStatus),
    PyVars { runtime: String, rows: Vec<PyVarRow>, total: usize },
    Engines { rows: Vec<EngineRow> },
    Games { rows: Vec<GameRow> },
    Hunt(HuntView),
    Watch(WatchView),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameRow {
    pub pid: u32,
    /// Friendly name ("Game" for Game.exe).
    pub name: String,
    pub command: String,
    pub engine: Option<String>,
    pub wine: bool,
    pub memory_mb: u64,
    /// MeMetic can read/write it right now (child of MeMetic, or ptrace allowed).
    pub attachable: bool,
    /// Ranked as a probable game (otherwise just a process).
    pub likely_game: bool,
    /// Running anti-cheat: MeMetic will not connect.
    #[serde(default)]
    pub anticheat: Option<String>,
    /// Connected to internet peers right now.
    #[serde(default)]
    pub online: bool,
    /// Steam app id when Steam started it.
    #[serde(default)]
    pub steam_app: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchView {
    pub active: bool,
    pub target: u64,
    pub location: String,
    pub writes_only: bool,
    pub rows: Vec<WatchRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchRow {
    /// Instruction start.
    pub address: u64,
    /// module+offset.
    pub location: String,
    pub count: u64,
    pub instruction: String,
    pub length: usize,
    /// Replaced by NOPs.
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HuntView {
    pub active: bool,
    /// How the hunt is done ("Python variables", "integer + decimal"...).
    pub strategy: String,
    pub count: usize,
    /// Values/steps so far ("640", "600", "decreased"...).
    pub steps: Vec<String>,
    /// Only filled when the candidates fit in the requested limit.
    pub rows: Vec<Candidate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    /// `Player.money`, `Game.exe+1A2B`, or a region tag.
    pub label: String,
    pub value: String,
    /// "integer" | "decimal" | ...
    pub kind: String,
    pub address: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineRow {
    pub engine: String,
    pub encoding: Option<String>,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PyVarRow {
    /// Usable with pyset/pyadd.
    pub index: usize,
    /// `Player.money`, `money`... when known.
    pub name: Option<String>,
    pub kind: String,
    pub value: String,
    pub slot: u64,
    /// False when the current object is shared (small ints, constants): set it in-game first.
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HotkeyStatus {
    pub enabled: bool,
    pub devices: usize,
    pub bindings: Vec<HotkeyRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HotkeyRow {
    pub entry: usize,
    pub description: String,
    pub action: String,
    pub keys: String,
    pub value: Option<String>,
    /// Keys that cannot be mapped (e.g. exotic virtual keys from .CT tables).
    pub unknown_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptRow {
    pub index: usize,
    pub group: Option<String>,
    pub description: String,
    pub lines: usize,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PointerResults {
    pub rows: Vec<PointerRow>,
    pub total: usize,
    /// Set right after a scan/rescan.
    pub elapsed_ms: Option<f64>,
    pub map_pointers: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PointerRow {
    /// Usable as `p#index` in address arguments.
    pub index: usize,
    pub expression: String,
    pub depth: usize,
    /// Where the chain points right now.
    pub address: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub engine_pid: u32,
    pub attached: Option<AttachInfo>,
    pub scan_results: Option<usize>,
    /// Value type of the current scan ("i32", "f32"...).
    pub scan_type: Option<String>,
    pub table_entries: usize,
    pub frozen: usize,
    /// Changed spots that `Revert` can restore.
    #[serde(default)]
    pub changes: usize,
    /// File where the current game's cheats are saved automatically.
    #[serde(default)]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcRow {
    pub pid: u32,
    pub name: String,
    pub cmdline: String,
    pub wine: bool,
    /// Descendant of the engine process: attachable under ptrace_scope=1.
    pub attachable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachInfo {
    pub pid: u32,
    pub name: String,
    pub wine: bool,
    pub regions: usize,
    pub modules: usize,
    pub pe_modules: usize,
    pub pointer_size: usize,
    /// Number of internet (non-loopback) peers the game is connected to.
    #[serde(default)]
    pub online: usize,
    /// Anti-cheat installed next to the game but not running (warning only).
    #[serde(default)]
    pub anticheat_installed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegionRow {
    pub start: u64,
    pub end: u64,
    pub perms: String,
    pub what: String,
    pub scannable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleRow {
    pub name: String,
    pub base: u64,
    pub size: u64,
    /// "ELF", "PE64 dll", "PE32 exe"...
    pub kind: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportRow {
    pub name: String,
    pub address: Option<u64>,
    pub rva: u32,
    pub forwarder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanSummary {
    pub count: usize,
    pub elapsed_ms: f64,
    pub ram_bytes: usize,
    pub disk_bytes: usize,
    /// First results when there are only a few.
    pub preview: Vec<ResultRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultRow {
    /// Usable as `#index` in later address arguments.
    pub index: usize,
    pub address: u64,
    pub location: String,
    pub previous: String,
    pub current: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValueRow {
    pub address: u64,
    pub location: String,
    pub ty: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableRow {
    pub index: usize,
    pub group: Option<String>,
    pub description: String,
    pub expression: String,
    pub ty: String,
    pub frozen: bool,
    pub address: Option<u64>,
    pub value: Option<String>,
    pub error: Option<String>,
    /// Plain address found in this run (heap, Python slot): gone when the game restarts.
    #[serde(default)]
    pub session_only: bool,
    /// Permanent cheat whose address is still being located in this run.
    #[serde(default)]
    pub locating: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrozenRow {
    pub key: String,
    pub expression: String,
    pub ty: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanOptsView {
    pub noise_filter: bool,
    /// The noise filter only applies to Wine/Proton targets.
    pub noise_applies: bool,
    pub align: Option<usize>,
    pub exec: bool,
    pub files: bool,
    pub writable_only: bool,
    /// Engine value encoding used by scans (see `scanopt encoding`).
    pub encoding: String,
}
