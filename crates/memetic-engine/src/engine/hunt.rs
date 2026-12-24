//! Guided value hunt for the GUI: the user types the number they see; the
//! engine picks the strategy.
//!
//! * Python/Ren'Py → variables by name (memetic_engines::python).
//! * Engine with an encoding (V8, Godot, GameMaker, Lua) → encoded scans.
//! * Anything else → integer **and** decimal scans at once (i32, f32, f64), so
//!   the user never has to know how the game stores the number.

use super::Engine;
use crate::protocol::{Candidate, Data, HuntView, Reply};
use memetic_core::{Address, ProcessMemory};
use memetic_engines::Encoding;
use memetic_scan::{Compare, Scan, ScanOptions, Value, ValueType, float_tolerance_for};
use memetic_table::{Base, Entry, PointerPath};

struct HuntScan {
    scan: Scan,
    enc: Encoding,
    user: ValueType,
}

enum Kind {
    Python,
    Memory(Vec<HuntScan>),
}

#[derive(Default)]
pub(super) struct HuntState {
    kind: Option<Kind>,
    steps: Vec<String>,
}

fn parse_user_number(s: &str) -> Result<f64, String> {
    s.trim().replace(',', ".").parse().map_err(|_| format!("\"{s}\" não é um número"))
}

/// Displayed numbers are rounded or truncated: integers match ±1 in float storage.
fn float_tolerance(input: &str) -> f64 {
    if input.contains(['.', ',']) { float_tolerance_for(&input.replace(',', ".")) } else { 1.0 }
}

fn kind_label(t: ValueType) -> &'static str {
    if t.is_float() { "decimal" } else { "inteiro" }
}

impl Engine {
    fn hunt_is_python(&self) -> bool {
        self.detect_engines().iter().any(|e| e.engine.contains("Python"))
    }

    /// Scan types for the memory strategy.
    fn hunt_types(&self, value: Option<&str>) -> Vec<(Encoding, ValueType)> {
        let enc = self.prefs.encoding;
        match enc {
            Encoding::Plain => {
                let decimal = value.is_some_and(|v| v.contains(['.', ',']));
                match (value, decimal) {
                    (Some(_), true) => vec![(enc, ValueType::F32), (enc, ValueType::F64)],
                    (Some(_), false) => vec![(enc, ValueType::I32), (enc, ValueType::F32), (enc, ValueType::F64)],
                    // Unknown value: same bytes seen as integer and as float.
                    (None, _) => vec![(enc, ValueType::I32), (enc, ValueType::F32)],
                }
            }
            Encoding::Smi | Encoding::Smi64 => vec![(enc, ValueType::I32)],
            Encoding::GameMaker => vec![(enc, ValueType::F64)],
            Encoding::Godot | Encoding::Lua54 | Encoding::Lua53 => vec![(enc, ValueType::I64), (enc, ValueType::F64)],
        }
    }

    fn hunt_compare(&self, user: ValueType, enc: Encoding, how: &str) -> Result<(Compare, Option<f64>), String> {
        Ok(match how {
            "increased" => (Compare::Increased, None),
            "decreased" => (Compare::Decreased, None),
            "changed" => (Compare::Changed, None),
            "unchanged" => (Compare::Unchanged, None),
            number => {
                let v = parse_user_number(number)?;
                let typed = if user.is_float() {
                    user.parse(&v.to_string())
                } else {
                    user.parse(&(v.round() as i64).to_string())
                }
                .map_err(|e| e.to_string())?;
                (Compare::Exact(enc.encode(typed)), user.is_float().then(|| float_tolerance(number)))
            }
        })
    }

    fn hunt_tag_filter(&self, hs: &mut HuntScan) {
        let Some((off, tag)) = hs.enc.tag(hs.user) else { return };
        let Some(proc) = self.proc.clone() else { return };
        if hs.scan.count() > 4_000_000 {
            return;
        }
        hs.scan.retain(|a| {
            let mut b = vec![0u8; tag.len()];
            proc.read(a.wrapping_add_signed(off), &mut b).is_ok() && b == tag
        });
    }

    pub(super) fn hunt_start(&mut self, value: Option<String>) -> Result<Reply, String> {
        self.proc()?;
        self.hunt = HuntState::default();
        if self.hunt_is_python() {
            let v = value.ok_or("Em jogos Python/Ren'Py digite o número que aparece na tela.")?;
            parse_user_number(&v)?;
            self.py_find(&v, None)?;
            self.hunt = HuntState { kind: Some(Kind::Python), steps: vec![v] };
            return self.hunt_view(50);
        }
        if let Some(v) = &value {
            parse_user_number(v)?;
        }
        self.refresh_regions()?;
        let proc = self.proc()?.clone();
        let mut scans = Vec::new();
        for (enc, user) in self.hunt_types(value.as_deref()) {
            let raw = enc.raw_type(user);
            let mut opts = ScanOptions::new(raw);
            opts.regions = self.effective_filter();
            opts.spill = super::spill_config();
            let cmp = match &value {
                Some(v) => {
                    let (c, tol) = self.hunt_compare(user, enc, v)?;
                    if let Some(t) = tol {
                        opts.float_tolerance = t;
                    }
                    c
                }
                None => Compare::Unknown,
            };
            let scan = Scan::first(&*proc, opts, cmp).map_err(|e| e.to_string())?;
            let mut hs = HuntScan { scan, enc, user };
            self.hunt_tag_filter(&mut hs);
            scans.push(hs);
        }
        self.hunt = HuntState { kind: Some(Kind::Memory(scans)), steps: vec![value.unwrap_or_else(|| "?".into())] };
        self.hunt_view(50)
    }

    pub(super) fn hunt_refine(&mut self, how: &str) -> Result<Reply, String> {
        let proc = self.proc()?.clone();
        let how = how.trim();
        match self.hunt.kind.take() {
            None => return Err("Comece uma busca primeiro.".into()),
            Some(Kind::Python) => {
                self.hunt.kind = Some(Kind::Python);
                match how {
                    "increased" | "decreased" => {
                        let rt = self.py_runtime()?;
                        let vars = std::mem::take(self.py_vars_mut());
                        *self.py_vars_mut() = memetic_engines::python::refine_dir(&rt, &*proc, &vars, how == "increased");
                    }
                    "changed" => {
                        self.py_next("changed")?;
                    }
                    "unchanged" => {
                        self.py_next("same")?;
                    }
                    n => {
                        parse_user_number(n)?;
                        self.py_next(n)?;
                    }
                }
            }
            Some(Kind::Memory(mut scans)) => {
                let mut result = Ok(());
                for hs in &mut scans {
                    match self.hunt_compare(hs.user, hs.enc, how) {
                        Ok((cmp, tol)) => {
                            if let Some(t) = tol {
                                hs.scan.set_float_tolerance(t);
                            }
                            if let Err(e) = hs.scan.next(&*proc, cmp) {
                                result = Err(e.to_string());
                            }
                        }
                        Err(e) => result = Err(e),
                    }
                }
                for hs in &mut scans {
                    self.hunt_tag_filter(hs);
                }
                Self::dedupe_int_float(&proc, &mut scans);
                self.hunt.kind = Some(Kind::Memory(scans));
                result?;
            }
        }
        self.hunt.steps.push(how.to_owned());
        self.hunt_view(50)
    }

    /// "Unknown value" hunts scan the same bytes as integer and as float. Where an
    /// address is an integer candidate, its float reading is noise (tiny denormals),
    /// and denormal floats are never game values: drop them.
    fn dedupe_int_float(proc: &memetic_os_linux::LinuxProcess, scans: &mut [HuntScan]) {
        let total: usize = scans.iter().map(|s| s.scan.count()).sum();
        if total > 2_000_000 {
            return;
        }
        let ints: std::collections::HashSet<Address> =
            scans.iter().filter(|s| s.user == ValueType::I32).flat_map(|s| s.scan.results().map(|r| r.address)).collect();
        for hs in scans.iter_mut().filter(|s| s.user == ValueType::F32 && s.enc == Encoding::Plain) {
            hs.scan.retain(|a| {
                !ints.contains(&a) && proc.read_pod::<f32>(a).is_ok_and(|v| v == 0.0 || (v.is_normal() && v.abs() < 1e12))
            });
        }
    }

    pub(super) fn hunt_view(&mut self, limit: usize) -> Result<Reply, String> {
        let mut view = HuntView { steps: self.hunt.steps.clone(), ..Default::default() };
        match &self.hunt.kind {
            None => {}
            Some(Kind::Python) => {
                let Data::PyVars { rows, total, runtime } = self.py_list()?.data else { unreachable!() };
                view.active = true;
                view.strategy = format!("variáveis do jogo ({runtime})");
                view.count = total;
                if total <= limit {
                    view.rows = rows
                        .into_iter()
                        .map(|r| Candidate {
                            id: format!("p{}", r.index),
                            label: r.name.unwrap_or_else(|| "variável sem nome".into()),
                            value: r.value,
                            kind: if r.kind == "float" { "decimal".into() } else { "inteiro".into() },
                            address: Some(r.slot),
                        })
                        .collect();
                }
            }
            Some(Kind::Memory(scans)) => {
                view.active = true;
                let kinds: Vec<&str> = scans.iter().map(|s| kind_label(s.user)).collect();
                let mut uniq = kinds.clone();
                uniq.dedup();
                let enc = scans.first().map(|s| s.enc).unwrap_or_default();
                view.strategy = if enc == Encoding::Plain {
                    format!("números na memória ({})", uniq.join(" e "))
                } else {
                    format!("números do motor ({})", enc.description())
                };
                view.count = scans.iter().map(|s| s.scan.count()).sum();
                if view.count <= limit {
                    let proc = self.proc()?.clone();
                    for (si, hs) in scans.iter().enumerate() {
                        let raw = hs.enc.raw_type(hs.user);
                        let mut buf = vec![0u8; raw.size()];
                        for r in hs.scan.results() {
                            let now = proc.read(r.address, &mut buf).ok().map(|()| hs.enc.decode(raw.decode(&buf), hs.user));
                            let shown = now.unwrap_or_else(|| hs.enc.decode(r.value, hs.user));
                            let desc = self.describe(r.address);
                            view.rows.push(Candidate {
                                id: format!("m{si}:{:x}", r.address),
                                label: if desc.is_empty() { "memória do jogo".into() } else { desc },
                                value: pretty(shown),
                                kind: kind_label(hs.user).into(),
                                address: Some(r.address),
                            });
                        }
                    }
                }
            }
        }
        Ok(Reply::data(Data::Hunt(view)))
    }

    fn hunt_memory_target(&self, id: &str) -> Result<(Address, Encoding, ValueType), String> {
        let rest = id.strip_prefix('m').ok_or("candidato inválido")?;
        let (si, addr) = rest.split_once(':').ok_or("candidato inválido")?;
        let si: usize = si.parse().map_err(|_| "candidato inválido")?;
        let addr = u64::from_str_radix(addr, 16).map_err(|_| "candidato inválido")?;
        let Some(Kind::Memory(scans)) = &self.hunt.kind else { return Err("a busca terminou".into()) };
        let hs = scans.get(si).ok_or("candidato inválido")?;
        Ok((addr, hs.enc, hs.user))
    }

    fn python_index(id: &str) -> Option<usize> {
        id.strip_prefix('p')?.parse().ok()
    }

    pub(super) fn hunt_set(&mut self, id: &str, value: &str) -> Result<Reply, String> {
        if let Some(i) = Self::python_index(id) {
            return self.py_set(i, &value.replace(',', "."));
        }
        let (addr, enc, user) = self.hunt_memory_target(id)?;
        let v = parse_user_number(value)?;
        let typed = if user.is_float() { user.parse(&v.to_string()) } else { user.parse(&(v.round() as i64).to_string()) }.map_err(|e| e.to_string())?;
        self.proc()?.write(addr, &enc.encode(typed).to_bytes()).map_err(|e| e.to_string())?;
        Ok(Reply::msg(format!("valor alterado para {}", pretty(typed))))
    }

    /// Add the candidate to the table; returns the new entry index.
    pub(super) fn hunt_save_index(&mut self, id: &str, name: Option<String>) -> Result<usize, String> {
        if let Some(i) = Self::python_index(id) {
            self.py_add(i, name)?;
            return Ok(self.table.entries.len() - 1);
        }
        let (addr, enc, user) = self.hunt_memory_target(id)?;
        // Inside a module: store as module+offset so it survives restarts (ASLR).
        let address = match memetic_binfmt::find_module(&self.modules, addr) {
            Some(m) => PointerPath::parse(&format!("\"{}\"+{:X}", m.name, addr - m.base)).map_err(|e| e.to_string())?,
            None => PointerPath { base: Base::Absolute(addr), ops: Vec::new() },
        };
        let description = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Valor {}", self.table.entries.len() + 1));
        if self.table.game.process.is_none() {
            self.table.game.process = self.info.as_ref().map(|i| super::windows_exe_name(i).unwrap_or_else(|| i.name.clone()));
        }
        self.table.entries.push(Entry {
            description,
            address,
            ty: user,
            freeze: None,
            hex: false,
            group: None,
            hotkeys: Vec::new(),
            encoding: (enc != Encoding::Plain).then(|| enc.name().to_owned()),
            alternatives: Vec::new(),
        });
        Ok(self.table.entries.len() - 1)
    }

    pub(super) fn hunt_save(&mut self, id: &str, name: Option<String>) -> Result<Reply, String> {
        let i = self.hunt_save_index(id, name)?;
        Ok(Reply::msg(format!("\"{}\" salvo em Meus cheats", self.table.entries[i].description)))
    }

    pub(super) fn hunt_freeze(&mut self, id: &str, value: Option<String>) -> Result<Reply, String> {
        let i = self.hunt_save_index(id, None)?;
        let value = value.map(|v| v.replace(',', "."));
        match self.table_freeze(i, value.as_deref()) {
            Ok(_) => Ok(Reply::msg(format!("\"{}\" congelado (em Meus cheats)", self.table.entries[i].description))),
            Err(e) => {
                self.table.entries.remove(i);
                Err(e)
            }
        }
    }
}

/// Short human formatting: 117366.4 → "117366.4", 2.5f32 noise trimmed.
fn pretty(v: Value) -> String {
    match v {
        Value::F32(f) => trim_float(f as f64, 4),
        Value::F64(f) => trim_float(f, 6),
        other => other.to_string(),
    }
}

fn trim_float(f: f64, decimals: usize) -> String {
    let s = format!("{f:.decimals$}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" { "0".into() } else { s.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(pretty(Value::F32(117366.4)), "117366.3984");
        assert_eq!(pretty(Value::F64(640.0)), "640");
        assert_eq!(pretty(Value::F64(0.5)), "0.5");
        assert_eq!(pretty(Value::I32(-7)), "-7");
        assert_eq!(float_tolerance("640"), 1.0);
        assert!((float_tolerance("640,5") - 0.05).abs() < 1e-9);
    }

    #[test]
    fn python_ids() {
        assert_eq!(Engine::python_index("p12"), Some(12));
        assert_eq!(Engine::python_index("m0:1f"), None);
    }
}
