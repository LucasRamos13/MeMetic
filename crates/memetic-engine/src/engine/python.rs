//! Python / Ren'Py variables (see memetic_engines::python).
//!
//! Writing: when the number object belongs to the variable alone it is changed
//! in place; otherwise (Ren'Py keeps extra references for rollback, small ints
//! are shared) we do what Python itself does on assignment: build a **new**
//! number object — immortal, in memory MeMetic allocated in the game — and
//! point the variable's slot at it. The old object is left untouched.

use super::Engine;
use crate::freezer::Item;
use crate::protocol::{Data, PyVarRow, Reply};
use memetic_core::{Address, ProcessMemory};
use memetic_engines::python::{self, PyNum, PyRuntime, PyVar};
use memetic_os_linux::inject::remote_alloc;
use memetic_ptr::PointerMap;
use memetic_scan::ValueType;
use memetic_table::{Base, Entry, Op, PointerPath};

const ARENA: u64 = 0x10000;
const OBJ: u64 = 32;

#[derive(Default)]
pub(super) struct PyState {
    rt: Option<PyRuntime>,
    vars: Vec<PyVar>,
    /// Bump allocator for MeMetic-made objects: (next, end).
    arena: Option<(Address, Address)>,
}

/// Displayed numbers are often rounded/truncated: "640" may be 640.4 or 639.7.
fn tolerance_for(input: &str, explicit: Option<f64>) -> f64 {
    explicit.unwrap_or(if input.contains('.') { memetic_scan::float_tolerance_for(input) } else { 1.0 })
}

fn parse_num(s: &str) -> Result<f64, String> {
    s.trim().replace(',', ".").parse().map_err(|_| format!("bad number {s:?}"))
}

/// Slot of a Python table entry (`[slot]+off`, encoding "python").
pub(super) fn entry_slot(e: &Entry) -> Option<Address> {
    if e.encoding.as_deref() != Some("python") {
        return None;
    }
    match (&e.address.base, e.address.ops.first()) {
        (Base::Absolute(slot), Some(Op::Deref)) => Some(*slot),
        _ => None,
    }
}

impl Engine {
    pub(super) fn py_vars_mut(&mut self) -> &mut Vec<PyVar> {
        &mut self.py.vars
    }

    pub(super) fn py_runtime(&mut self) -> Result<PyRuntime, String> {
        if let Some(rt) = &self.py.rt {
            return Ok(rt.clone());
        }
        self.refresh_regions()?;
        let proc = self.proc()?.clone();
        let (rt, log) = python::diagnose(&*proc, &self.regions, &self.modules);
        let rt = rt.ok_or_else(|| format!("no Python runtime found:\n  {}", log.join("\n  ")))?;
        self.py.rt = Some(rt.clone());
        Ok(rt)
    }

    fn py_rows(&self, rt: &PyRuntime) -> Reply {
        let rows = self
            .py
            .vars
            .iter()
            .enumerate()
            .take(200)
            .map(|(i, v)| PyVarRow {
                index: i,
                name: v.name.clone(),
                kind: v.value.kind().into(),
                value: v.value.to_string(),
                slot: v.slot,
                writable: !matches!(v.value, PyNum::Bool(_)),
            })
            .collect();
        Reply::data(Data::PyVars {
            runtime: format!("Python {}.{} ({})", rt.version.0, rt.version.1, rt.module),
            rows,
            total: self.py.vars.len(),
        })
    }

    /// 32 bytes of MeMetic-owned memory in the game (never freed while attached).
    fn py_alloc(&mut self) -> Result<Address, String> {
        match self.py.arena {
            Some((next, end)) if next + OBJ <= end => {
                self.py.arena = Some((next + OBJ, end));
                Ok(next)
            }
            _ => {
                let base = remote_alloc(self.proc()?, ARENA, None).map_err(|e| format!("cannot allocate memory in the game: {e}"))?;
                self.py.arena = Some((base + OBJ, base + ARENA));
                Ok(base)
            }
        }
    }

    /// A new immortal object holding `n`; returns its address.
    fn py_new_object(&mut self, rt: &PyRuntime, n: PyNum) -> Result<Address, String> {
        let bytes = rt.new_object_bytes(n)?;
        let addr = self.py_alloc()?;
        self.proc()?.write(addr, &bytes).map_err(|e| e.to_string())?;
        Ok(addr)
    }

    /// Set the variable at `slot` to `value` (same number kind as now).
    pub(super) fn py_write(&mut self, slot: Address, value: f64) -> Result<PyNum, String> {
        let rt = self.py_runtime()?;
        let proc = self.proc()?.clone();
        let cur = python::read_var(&rt, &*proc, slot).ok_or("the variable no longer holds a number (the game may have moved it: search again)")?;
        let new = rt.coerce(cur, value)?;
        if !rt.write_in_place(&*proc, slot, new)? {
            let obj = self.py_new_object(&rt, new)?;
            // Re-check right before repointing: never write into a slot that moved.
            if !rt.slot_holds(&*proc, slot, cur) {
                return Err("the variable moved while writing: search again".into());
            }
            proc.write(slot, &obj.to_le_bytes()).map_err(|e| e.to_string())?;
        }
        Ok(python::read_var(&rt, &*proc, slot).unwrap_or(new))
    }

    /// Freeze a Python table entry: keep its slot pointing to our immortal object.
    pub(super) fn py_freeze_entry(&mut self, i: usize, value: Option<&str>) -> Result<Reply, String> {
        let e = self.entry(i)?.clone();
        let slot = entry_slot(&e).ok_or("not a Python entry")?;
        let rt = self.py_runtime()?;
        let proc = self.proc()?.clone();
        let cur = python::read_var(&rt, &*proc, slot).ok_or("the variable no longer holds a number (search again)")?;
        let target = match value {
            Some(v) => rt.coerce(cur, parse_num(v)?)?,
            None => cur,
        };
        let obj = self.py_new_object(&rt, target)?;
        proc.write(slot, &obj.to_le_bytes()).map_err(|e| e.to_string())?;
        // Each tick: if the slot still holds a number of this type, point it at ours again.
        let guard = PointerPath { base: Base::Absolute(slot), ops: vec![Op::Deref, Op::Add(8)] };
        let key = format!("entry:{i}");
        self.freezer.insert(Item {
            key,
            path: PointerPath::absolute(slot),
            ty: ValueType::U64,
            bytes: obj.to_le_bytes().to_vec(),
            guard: Some((guard, rt.type_for(target))),
        });
        self.table.entries[i].freeze = Some(target.to_string());
        Ok(Reply::msg(format!("[{i}] {} frozen at {target}", e.description)))
    }

    pub(super) fn py_find(&mut self, value: &str, tolerance: Option<f64>) -> Result<Reply, String> {
        let rt = self.py_runtime()?;
        let target = parse_num(value)?;
        let tol = tolerance_for(value, tolerance);
        self.refresh_regions()?;
        let proc = self.proc()?.clone();
        let heap = python::heap_regions(&self.regions);
        let t0 = std::time::Instant::now();
        let map = PointerMap::build(&*proc, &heap, &self.regions, Vec::new(), 8);
        self.py.vars = python::find_vars(&rt, &*proc, &heap, &map, target, tol);
        let mut r = self.py_rows(&rt);
        r.messages.push(format!(
            "{} variables hold ≈{target} (±{tol}) — {:.1}s. Change the value in the game, then: pynext <new value>",
            self.py.vars.len(),
            t0.elapsed().as_secs_f64()
        ));
        Ok(r)
    }

    pub(super) fn py_next(&mut self, value: &str) -> Result<Reply, String> {
        let rt = self.py_runtime()?;
        if self.py.vars.is_empty() {
            return Err("no Python variables tracked (use pyfind first)".into());
        }
        let proc = self.proc()?.clone();
        let before = self.py.vars.len();
        self.py.vars = match value.trim() {
            "changed" | "c" => python::refine_changed(&rt, &*proc, &self.py.vars, true),
            "same" | "unchanged" | "u" => python::refine_changed(&rt, &*proc, &self.py.vars, false),
            v => python::refine(&rt, &*proc, &self.py.vars, parse_num(v)?, tolerance_for(v, None)),
        };
        Ok(self.py_rows(&rt).with_msg(format!("{} of {before} variables match", self.py.vars.len())))
    }

    pub(super) fn py_list(&mut self) -> Result<Reply, String> {
        let rt = self.py_runtime()?;
        let proc = self.proc()?.clone();
        for v in &mut self.py.vars {
            if let Some(n) = python::read_var(&rt, &*proc, v.slot) {
                v.value = n;
            }
        }
        Ok(self.py_rows(&rt))
    }

    fn py_var(&self, index: usize) -> Result<PyVar, String> {
        self.py.vars.get(index).cloned().ok_or_else(|| format!("no Python variable #{index} (see pyvars)"))
    }

    pub(super) fn py_set(&mut self, index: usize, value: &str) -> Result<Reply, String> {
        let var = self.py_var(index)?;
        let now = self.py_write(var.slot, parse_num(value)?)?;
        if let Some(v) = self.py.vars.get_mut(index) {
            v.value = now;
        }
        Ok(Reply::msg(format!("{} := {now}", var.name.as_deref().unwrap_or("variable"))))
    }

    /// Add as a table entry that follows the variable (`[slot]+off`).
    pub(super) fn py_add(&mut self, index: usize, description: Option<String>) -> Result<Reply, String> {
        let var = self.py_var(index)?;
        let (ty, off) = match var.value {
            PyNum::Float(_) => (ValueType::F64, 16),
            PyNum::Int(_) | PyNum::Bool(_) => (ValueType::I32, 24),
        };
        let path = PointerPath { base: Base::Absolute(var.slot), ops: vec![Op::Deref, Op::Add(off)] };
        let description = description.or_else(|| var.name.clone()).unwrap_or_else(|| format!("python var {:X}", var.slot));
        let msg = format!("[{}] {description}: {path} ({ty}, follows the Python variable)", self.table.entries.len());
        self.table.entries.push(Entry {
            description,
            address: path,
            ty,
            freeze: None,
            hex: false,
            group: Some("Python".into()),
            hotkeys: Vec::new(),
            encoding: Some("python".into()),
            alternatives: Vec::new(),
        });
        Ok(Reply::msg(msg))
    }
}
