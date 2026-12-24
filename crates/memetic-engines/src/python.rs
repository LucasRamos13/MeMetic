//! CPython (and therefore Ren'Py) variables.
//!
//! Python numbers are heap objects: assigning a new value creates a *new*
//! object somewhere else, so a classic address scan loses track immediately.
//! Instead we track **slots** — the places that point to the number object
//! (a dict entry, an instance attribute) — and resolve their names:
//!
//! * dict entries: the key `str` sits right before the value pointer;
//! * instance attributes: values arrays (3.11/3.12: separate block with an
//!   insertion-order prefix; 3.13+: inline after the object) whose names come
//!   from the class's shared keys (`ht_cached_keys`).
//!
//! Supported: CPython 3.8–3.14, `int` (one 30-bit digit), `float`, `bool`.

use memetic_binfmt::Module;
use memetic_core::{Address, ProcessMemory, Region, RegionKind};
use memetic_ptr::PointerMap;
use memetic_scan::{Compare, Pattern, Scan, ScanOptions, Value, ValueType, aob_scan};

/// Plausible user-space pointer (garbage words are common when probing neighbours).
fn ptr_ok(a: Address) -> bool {
    (0x10000..0x7fff_ffff_f000).contains(&a)
}

fn u64_at<M: ProcessMemory>(m: &M, a: Address) -> Option<u64> {
    m.read_pod::<u64>(a).ok()
}
fn u8s<M: ProcessMemory>(m: &M, a: Address, n: usize) -> Option<Vec<u8>> {
    let mut b = vec![0u8; n];
    m.read(a, &mut b).ok()?;
    Some(b)
}

#[derive(Debug, Clone, PartialEq)]
pub struct PyRuntime {
    pub version: (u8, u8),
    /// Module that contains the interpreter (libpython3.x.so, librenpython.so, python3...).
    pub module: String,
    pub int_type: Address,
    pub float_type: Address,
    pub bool_type: Option<Address>,
    pub str_type: Address,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PyNum {
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl PyNum {
    pub fn as_f64(self) -> f64 {
        match self {
            PyNum::Int(i) => i as f64,
            PyNum::Float(f) => f,
            PyNum::Bool(b) => b as i64 as f64,
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            PyNum::Int(_) => "int",
            PyNum::Float(_) => "float",
            PyNum::Bool(_) => "bool",
        }
    }
}

impl std::fmt::Display for PyNum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PyNum::Int(i) => write!(f, "{i}"),
            PyNum::Float(x) => write!(f, "{x}"),
            PyNum::Bool(b) => write!(f, "{}", if *b { "True" } else { "False" }),
        }
    }
}

/// A Python variable: a slot that points to a number object.
#[derive(Debug, Clone, PartialEq)]
pub struct PyVar {
    pub slot: Address,
    pub object: Address,
    pub value: PyNum,
    /// `money`, `Player.money`, ... when it can be determined.
    pub name: Option<String>,
    pub refcnt: u64,
}

impl PyRuntime {
    fn modern_int(&self) -> bool {
        self.version >= (3, 12)
    }

    fn str_data_offset(&self) -> u64 {
        if self.version >= (3, 12) { 40 } else { 48 }
    }

    /// Type name of the object at `obj` (`tp_name` is at +24 in every 3.x).
    pub fn type_name<M: ProcessMemory>(&self, m: &M, obj: Address) -> Option<String> {
        let ty = u64_at(m, obj.checked_add(8).filter(|_| ptr_ok(obj))?)?;
        read_cstr(m, u64_at(m, ty.checked_add(24).filter(|_| ptr_ok(ty))?)?, 64)
    }

    /// Read a compact ASCII/latin-1 `str` object.
    pub fn read_str<M: ProcessMemory>(&self, m: &M, obj: Address) -> Option<String> {
        if !ptr_ok(obj) {
            return None;
        }
        if u64_at(m, obj + 8)? != self.str_type {
            return None;
        }
        let len = u64_at(m, obj + 16)?;
        if len == 0 || len > 256 {
            return None;
        }
        let b = u8s(m, obj + self.str_data_offset(), len as usize)?;
        let s = String::from_utf8(b).ok()?;
        s.chars().all(|c| !c.is_control()).then_some(s)
    }

    /// Value of a number object, if `obj` is an int/float/bool.
    pub fn read_num<M: ProcessMemory>(&self, m: &M, obj: Address) -> Option<PyNum> {
        if !ptr_ok(obj) {
            return None;
        }
        let ty = u64_at(m, obj + 8)?;
        if ty == self.float_type {
            return Some(PyNum::Float(f64::from_bits(u64_at(m, obj + 16)?)));
        }
        let is_bool = Some(ty) == self.bool_type;
        if ty != self.int_type && !is_bool {
            return None;
        }
        let head = u64_at(m, obj + 16)?;
        let (ndigits, neg) = if self.modern_int() {
            ((head >> 3) as i64, head & 3 == 2)
        } else {
            let size = head as i64;
            (size.abs(), size < 0)
        };
        let v = match ndigits {
            0 => 0,
            1 => m.read_pod::<u32>(obj + 24).ok()? as i64,
            2 => {
                let lo = m.read_pod::<u32>(obj + 24).ok()? as i64;
                let hi = m.read_pod::<u32>(obj + 28).ok()? as i64;
                lo | (hi << 30)
            }
            _ => return None,
        };
        let v = if neg { -v } else { v };
        Some(if is_bool { PyNum::Bool(v != 0) } else { PyNum::Int(v) })
    }

    /// Immortal objects (3.12+: small ints, True/False, many constants) are never
    /// refcounted nor freed. Older versions: treat absurdly high counts the same way.
    pub fn is_immortal(&self, refcnt: u64) -> bool {
        if self.version >= (3, 12) { (refcnt as u32 as i32) < 0 } else { refcnt > 1 << 40 }
    }

    fn immortal_refcnt(&self) -> u64 {
        if self.version >= (3, 14) {
            3 << 30
        } else if self.version >= (3, 12) {
            0xFFFF_FFFF
        } else {
            1 << 60
        }
    }

    /// Type object for a number kind.
    pub fn type_for(&self, n: PyNum) -> Address {
        match n {
            PyNum::Float(_) => self.float_type,
            PyNum::Int(_) => self.int_type,
            PyNum::Bool(_) => self.bool_type.unwrap_or(self.int_type),
        }
    }

    /// `new` expressed in the kind of number `like` (ints stay ints).
    pub fn coerce(&self, like: PyNum, new: f64) -> Result<PyNum, String> {
        match like {
            PyNum::Float(_) => Ok(PyNum::Float(new)),
            PyNum::Int(_) if new.fract() == 0.0 && new.abs() < (1u64 << 60) as f64 => Ok(PyNum::Int(new as i64)),
            PyNum::Int(_) => Err("this variable is an integer: use a whole number".into()),
            PyNum::Bool(_) => Err("true/false variables can't be set to a number".into()),
        }
    }

    fn int_head(&self, v: i64, ndigits: u64) -> u64 {
        if self.modern_int() {
            if v == 0 { 1 } else { (ndigits << 3) | if v < 0 { 2 } else { 0 } }
        } else if v == 0 {
            0
        } else if v < 0 {
            (ndigits as i64).wrapping_neg() as u64
        } else {
            ndigits
        }
    }

    /// Bytes of a brand-new **immortal** number object (32 bytes). Python never
    /// frees or recounts it, so it can live in memory that MeMetic allocated.
    pub fn new_object_bytes(&self, n: PyNum) -> Result<Vec<u8>, String> {
        let mut b = Vec::with_capacity(32);
        b.extend_from_slice(&self.immortal_refcnt().to_le_bytes());
        b.extend_from_slice(&self.type_for(n).to_le_bytes());
        match n {
            PyNum::Float(f) => b.extend_from_slice(&f.to_le_bytes()),
            PyNum::Int(v) => {
                let mag = v.unsigned_abs();
                let ndigits = if mag == 0 { 0 } else if mag < 1 << 30 { 1 } else { 2 };
                b.extend_from_slice(&self.int_head(v, ndigits).to_le_bytes());
                b.extend_from_slice(&((mag & 0x3FFF_FFFF) as u32).to_le_bytes());
                b.extend_from_slice(&((mag >> 30) as u32).to_le_bytes());
            }
            PyNum::Bool(_) => return Err("bool objects are singletons".into()),
        }
        b.resize(32, 0);
        Ok(b)
    }

    /// Change the object `var` points to **in place**, when that object is private
    /// to the variable (refcount 1, not immortal) and big enough. Returns
    /// `Ok(false)` when the caller must create a new object and repoint the slot.
    pub fn write_in_place<M: ProcessMemory>(&self, m: &M, slot: Address, new: PyNum) -> Result<bool, String> {
        let obj = u64_at(m, slot).ok_or("cannot read the variable")?;
        let refcnt = u64_at(m, obj).ok_or("cannot read the object")?;
        let cur = self.read_num(m, obj).ok_or("the variable no longer holds a number")?;
        if refcnt != 1 || self.is_immortal(refcnt) || std::mem::discriminant(&cur) != std::mem::discriminant(&new) {
            return Ok(false);
        }
        match (cur, new) {
            (PyNum::Float(_), PyNum::Float(f)) => m.write(obj + 16, &f.to_le_bytes()).map(|_| true).map_err(|e| e.to_string()),
            (PyNum::Int(old), PyNum::Int(v)) => {
                let cap = if old.unsigned_abs() < 1 << 30 { 1 } else { 2 };
                let need = if v == 0 { 0 } else if v.unsigned_abs() < 1 << 30 { 1 } else { 2 };
                if need > cap {
                    return Ok(false);
                }
                let mag = v.unsigned_abs();
                let mut digits = ((mag & 0x3FFF_FFFF) as u32).to_le_bytes().to_vec();
                if cap == 2 {
                    digits.extend_from_slice(&((mag >> 30) as u32).to_le_bytes());
                }
                m.write(obj + 24, &digits).map_err(|e| e.to_string())?;
                m.write(obj + 16, &self.int_head(v, need).to_le_bytes()).map_err(|e| e.to_string())?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Does `slot` still hold a number object of the same kind as `like`?
    /// (Guards writes against slots that moved when a dict was resized.)
    pub fn slot_holds<M: ProcessMemory>(&self, m: &M, slot: Address, like: PyNum) -> bool {
        u64_at(m, slot).filter(|o| ptr_ok(*o)).and_then(|o| u64_at(m, o + 8)) == Some(self.type_for(like))
    }
}

fn read_cstr<M: ProcessMemory>(m: &M, a: Address, max: usize) -> Option<String> {
    let mut b = vec![0u8; max];
    let n = m.read_partial(a, &mut b).ok()?;
    let end = b[..n].iter().position(|&c| c == 0)?;
    let s = std::str::from_utf8(&b[..end]).ok()?;
    (!s.is_empty()).then(|| s.to_owned())
}

/// Readable/writable regions belonging to a module image.
fn module_regions<'a>(regions: &'a [Region], m: &'a Module) -> impl Iterator<Item = &'a Region> + 'a {
    regions.iter().filter(move |r| r.start < m.end() && m.base < r.end && r.perms.read)
}

/// The interpreter module: libpythonX.Y, librenpython, or a statically linked python binary.
fn python_module(modules: &[Module]) -> Option<&Module> {
    let named = |pred: &dyn Fn(&str) -> bool| modules.iter().find(|m| pred(&m.name.to_ascii_lowercase()));
    // The shared library holds the interpreter; the `python3.x` executable may be a thin launcher.
    named(&|n| n.starts_with("libpython3") || n.starts_with("librenpython"))
        .or_else(|| named(&|n| n.starts_with("python3")))
        .or_else(|| named(&|n| n.contains("python")))
}

/// `PY_VERSION` ("3.12.9") appears as a standalone C string in the interpreter.
fn detect_version<M: ProcessMemory>(m: &M, regions: &[Region], module: &Module) -> Option<(u8, u8)> {
    let name = module.name.to_ascii_lowercase();
    if let Some(rest) = name.strip_prefix("libpython3.").or_else(|| name.strip_prefix("python3.")) {
        let minor: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(mi) = minor.parse() {
            return Some((3, mi));
        }
    }
    let mut counts = std::collections::HashMap::<u8, usize>::new();
    for r in module_regions(regions, module).filter(|r| !r.perms.write) {
        let mut buf = vec![0u8; r.len().min(64 << 20) as usize];
        let n = m.read_partial(r.start, &mut buf).unwrap_or(0);
        let b = &buf[..n];
        for i in 1..b.len().saturating_sub(8) {
            if b[i - 1] == 0 && b[i] == b'3' && b[i + 1] == b'.' {
                let mut j = i + 2;
                let start = j;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                if j == start || j >= b.len() || b[j] != b'.' {
                    continue;
                }
                let minor: u8 = std::str::from_utf8(&b[start..j]).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
                let mut k = j + 1;
                while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'+') {
                    k += 1;
                }
                if k < b.len() && b[k] == 0 && k > j + 1 && (5..=20).contains(&minor) {
                    *counts.entry(minor).or_default() += 1;
                }
            }
        }
    }
    counts.into_iter().max_by_key(|&(minor, n)| (n, minor)).map(|(mi, _)| (3, mi))
}

/// Static type objects of the interpreter, by `tp_name`.
///
/// One pass over the module's data: any word that points to a C string equal to
/// one of `names` is a `tp_name` candidate (type object = word - 24). Strings
/// may be suffixes of others ("int" inside "print"), so we compare by content.
fn find_types<M: ProcessMemory>(m: &M, regions: &[Region], module: &Module, names: &[&str]) -> std::collections::HashMap<String, Vec<Address>> {
    let mut images: Vec<(Address, Vec<u8>)> = Vec::new();
    for r in module_regions(regions, module) {
        let mut buf = vec![0u8; r.len() as usize];
        let n = m.read_partial(r.start, &mut buf).unwrap_or(0);
        buf.truncate(n);
        images.push((r.start, buf));
    }
    let cstr_at = |a: Address| -> Option<&[u8]> {
        let (base, buf) = images.iter().find(|(b, d)| a >= *b && a < *b + d.len() as u64)?;
        let s = &buf[(a - base) as usize..];
        let end = s.iter().take(32).position(|&c| c == 0)?;
        Some(&s[..end])
    };
    let mut out: std::collections::HashMap<String, Vec<Address>> = names.iter().map(|n| (n.to_string(), Vec::new())).collect();
    for (r, (base, buf)) in module_regions(regions, module).zip(&images) {
        if r.perms.exec {
            continue;
        }
        for (i, w) in buf.as_chunks::<8>().0.iter().enumerate() {
            let p = u64::from_le_bytes(*w);
            if p < module.base || p >= module.end() {
                continue;
            }
            if let Some(s) = cstr_at(p)
                && let Some(name) = names.iter().find(|n| n.as_bytes() == s)
                && i >= 3
            {
                out.get_mut(*name).unwrap().push(base + (i as u64) * 8 - 24);
            }
        }
    }
    out
}

/// Keep candidates whose own type is the metatype `type`.
fn valid_types<M: ProcessMemory>(m: &M, cands: &[Address]) -> Vec<Address> {
    cands
        .iter()
        .copied()
        .filter(|&ty| {
            u64_at(m, ty + 8).and_then(|meta| u64_at(m, meta + 24)).and_then(|p| read_cstr(m, p, 8)).as_deref() == Some("type")
        })
        .collect()
}

/// Detect a CPython interpreter in the process.
pub fn detect<M: ProcessMemory + Sync>(m: &M, regions: &[Region], modules: &[Module]) -> Option<PyRuntime> {
    diagnose(m, regions, modules).0
}

/// Detection with a step-by-step log (shown to users when detection fails).
pub fn diagnose<M: ProcessMemory + Sync>(m: &M, regions: &[Region], modules: &[Module]) -> (Option<PyRuntime>, Vec<String>) {
    let mut log = Vec::new();
    let Some(module) = python_module(modules) else {
        log.push("no Python interpreter module (libpython3.x / librenpython / python3)".into());
        return (None, log);
    };
    log.push(format!("interpreter module: {} at {:#x}", module.name, module.base));
    let Some(version) = detect_version(m, regions, module) else {
        log.push("could not determine the Python version".into());
        return (None, log);
    };
    log.push(format!("version {}.{}", version.0, version.1));
    let types = find_types(m, regions, module, &["int", "float", "str", "bool"]);
    let pick = |n: &str| valid_types(m, &types[n]).first().copied();
    let (int_type, float_type, str_type, bool_type) = (pick("int"), pick("float"), pick("str"), pick("bool"));
    log.push(format!("types: int {int_type:x?} float {float_type:x?} str {str_type:x?} bool {bool_type:x?}"));
    let Some(int_type) = int_type else { return (None, log) };
    let (Some(float_type), Some(str_type)) = (float_type, str_type) else { return (None, log) };
    (Some(PyRuntime { version, module: module.name.clone(), int_type, float_type, bool_type, str_type }), log)
}

/// Regions where Python objects and their containers live.
pub fn heap_regions(regions: &[Region]) -> Vec<Region> {
    regions
        .iter()
        .filter(|r| r.perms.read && r.perms.write && !r.perms.shared && !matches!(r.kind, RegionKind::Special(_) | RegionKind::Stack))
        .cloned()
        .collect()
}

/// Number objects equal to `value` (ints exactly, floats within `tolerance`).
pub fn find_objects<M: ProcessMemory + Sync>(rt: &PyRuntime, m: &M, heap: &[Region], value: f64, tolerance: f64) -> Vec<Address> {
    let mut objs = Vec::new();
    // ints: header word + first digit, searched as bytes.
    if value.fract().abs() < 1e-9 || tolerance >= 0.5 {
        let lo = (value - tolerance).ceil() as i64;
        let hi = (value + tolerance).floor() as i64;
        for v in lo..=hi.min(lo + 4) {
            if v.unsigned_abs() >= 1 << 30 {
                continue;
            }
            let head: u64 = if rt.modern_int() {
                if v == 0 { 1 } else { 8 | if v < 0 { 2 } else { 0 } }
            } else if v == 0 {
                0
            } else if v < 0 {
                u64::MAX
            } else {
                1
            };
            // 3.14+ marks the cached small ints with an "immortal" bit (4) in lv_tag.
            let heads: &[u64] = if rt.modern_int() { &[head, head | 4] } else { &[head] };
            for &head in heads {
                let mut bytes = head.to_le_bytes().to_vec();
                bytes.extend_from_slice(&(v.unsigned_abs() as u32).to_le_bytes());
                let pat = Pattern::parse(&bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")).unwrap();
                for hit in aob_scan(m, heap, &pat, 1_000_000) {
                    let obj = hit - 16;
                    if hit % 8 == 0 && u64_at(m, obj + 8) == Some(rt.int_type) {
                        objs.push(obj);
                    }
                }
            }
        }
    }
    // floats: f64 scan in range, then check the type pointer before the value.
    let mut opts = ScanOptions::new(ValueType::F64);
    opts.regions.include_file_backed = false;
    opts.regions.include_main_stack = false;
    let (lo, hi) = (value - tolerance, value + tolerance);
    if let Ok(scan) = Scan::first(m, opts, Compare::Between(Value::F64(lo), Value::F64(hi))) {
        for r in scan.results() {
            let obj = r.address - 16;
            if heap.iter().any(|h| h.contains(obj)) && u64_at(m, obj + 8) == Some(rt.float_type) {
                objs.push(obj);
            }
        }
    }
    objs.sort_unstable();
    objs.dedup();
    objs
}

/// Key `index` of a `PyDictKeysObject` (unicode/split kinds: entries are {key, value}).
fn keys_entry_name<M: ProcessMemory>(rt: &PyRuntime, m: &M, k: Address, index: usize) -> Option<String> {
    if !ptr_ok(k) {
        return None;
    }
    let h = u8s(m, k, 32)?;
    let (log2_size, log2_index_bytes, kind) = (h[8], h[9], h[10]);
    let nentries = u64::from_le_bytes(h[24..32].try_into().unwrap());
    if !(3..=16).contains(&log2_size) || !(log2_size..=log2_size + 3).contains(&log2_index_bytes) || !(1..=2).contains(&kind) {
        return None;
    }
    if nentries <= index as u64 || nentries > 1 << log2_size {
        return None;
    }
    let entries = k + 32 + (1u64 << log2_index_bytes);
    rt.read_str(m, u64_at(m, entries + 16 * index as u64)?)
}

/// Find a `PyDictKeysObject` in the type object whose entry `index` is a `str` key.
fn attr_name<M: ProcessMemory>(rt: &PyRuntime, m: &M, ty: Address, index: usize) -> Option<String> {
    let words = u8s(m, ty, 0x400)?;
    if !ptr_ok(ty) {
        return None;
    }
    for w in words.as_chunks::<8>().0 {
        let k = u64::from_le_bytes(*w);
        if !ptr_ok(k) {
            continue;
        }
        let Some(h) = u8s(m, k, 32) else { continue };
        let log2_size = h[8];
        let log2_index_bytes = h[9];
        let kind = h[10];
        let nentries = u64::from_le_bytes(h[24..32].try_into().unwrap());
        if !(3..=16).contains(&log2_size) || !(log2_size..=log2_size + 3).contains(&log2_index_bytes) || !(1..=2).contains(&kind) {
            continue;
        }
        if nentries <= index as u64 || nentries > 1 << log2_size {
            continue;
        }
        let entries = k + 32 + (1u64 << log2_index_bytes);
        if let Some(key) = u64_at(m, entries + 16 * index as u64)
            && let Some(name) = rt.read_str(m, key)
        {
            return Some(name);
        }
    }
    None
}

fn class_name<M: ProcessMemory>(m: &M, ty: Address) -> Option<String> {
    if !ptr_ok(ty) {
        return None;
    }
    read_cstr(m, u64_at(m, ty + 24)?, 64).map(|n| n.rsplit('.').next().unwrap_or(&n).to_owned())
}

/// Best-effort name of the variable stored at `slot`.
pub fn slot_name<M: ProcessMemory>(rt: &PyRuntime, m: &M, map: &PointerMap, slot: Address) -> Option<String> {
    // Attribute in a values array. Try each possible index.
    for i in 0..48u64 {
        let v = slot - 8 * i;
        // 3.13+: inline values with header {capacity, size, embedded, valid} before values[0].
        if rt.version >= (3, 13)
            && let Some(h) = u8s(m, v - 8, 4)
        {
            let (cap, size, embedded, valid) = (h[0], h[1], h[2], h[3]);
            if embedded == 1 && valid <= 1 && size as u64 > i && cap >= size && cap <= 64 {
                for basic in (16..=128u64).step_by(8) {
                    let obj = v - 8 - basic;
                    let Some(ty) = u64_at(m, obj + 8).filter(|t| ptr_ok(*t)) else { continue };
                    if u64_at(m, ty + 32) == Some(basic)
                        && let Some(attr) = attr_name(rt, m, ty, i as usize)
                    {
                        let cls = class_name(m, ty).unwrap_or_else(|| "?".into());
                        return Some(format!("{cls}.{attr}"));
                    }
                }
            }
        }
        // 3.11/3.12: separate values block; byte before values[0] = prefix size, then used count.
        if rt.version < (3, 13)
            && let Some(p) = u8s(m, v - 2, 2)
        {
            let (used, prefix) = (p[0] as u64, p[1] as u64);
            if (8..=64).contains(&prefix) && prefix % 8 == 0 && used > i && used <= 64 {
                // Materialized __dict__ sharing the class keys (Ren'Py does this for rollback):
                // PyDictObject { refcnt, type, ma_used, version, ma_keys, ma_values = v }.
                for loc in map.referrers(v) {
                    let dict = loc - 40;
                    if rt.type_name(m, dict).as_deref() != Some("dict") {
                        continue;
                    }
                    let Some(attr) = u64_at(m, loc - 8).and_then(|k| keys_entry_name(rt, m, k, i as usize)) else { continue };
                    // The instance whose managed-dict slot (obj - 24) points to this dict.
                    let cls = map
                        .referrers(dict)
                        .find_map(|o| u64_at(m, o + 24 + 8).filter(|t| ptr_ok(*t)).and_then(|t| class_name(m, t)).filter(|n| n != "dict"))
                        .unwrap_or_else(|| "?".into());
                    return Some(format!("{cls}.{attr}"));
                }
                // Owner: an object whose managed-dict word points to this values block.
                for tagged in [v, v | 1, v - 1] {
                    for loc in map.referrers(tagged) {
                        for off in [24u64, 32, 16] {
                            let obj = loc + off;
                            let Some(ty) = u64_at(m, obj + 8).filter(|t| ptr_ok(*t)) else { continue };
                            if let Some(attr) = attr_name(rt, m, ty, i as usize) {
                                let cls = class_name(m, ty).unwrap_or_else(|| "?".into());
                                return Some(format!("{cls}.{attr}"));
                            }
                        }
                    }
                }
            }
        }
    }
    // Dict entry: key str right before the value (both dict entry layouts). Only
    // identifier-like keys: a neighbouring str *value* (file names...) is not a key.
    let key = u64_at(m, slot - 8)?;
    let name = rt.read_str(m, key)?;
    let ident = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    ident.then_some(name)
}

/// Variables (slots) currently holding a number equal to `value`.
pub fn find_vars<M: ProcessMemory + Sync>(
    rt: &PyRuntime,
    m: &M,
    heap: &[Region],
    map: &PointerMap,
    value: f64,
    tolerance: f64,
) -> Vec<PyVar> {
    let mut vars = Vec::new();
    for obj in find_objects(rt, m, heap, value, tolerance) {
        let Some(num) = rt.read_num(m, obj) else { continue };
        let refcnt = u64_at(m, obj).unwrap_or(0);
        for slot in map.referrers(obj) {
            if slot % 8 != 0 {
                continue;
            }
            let name = slot_name(rt, m, map, slot);
            vars.push(PyVar { slot, object: obj, value: num, name, refcnt });
        }
    }
    sort_vars(&mut vars);
    vars
}

fn sort_vars(vars: &mut [PyVar]) {
    // Named first, then attributes (Class.attr) before plain keys.
    vars.sort_by_key(|v| (v.name.is_none(), !v.name.as_ref().is_some_and(|n| n.contains('.')), v.slot));
}

/// Re-read tracked variables; keep those now holding `value` (± tolerance).
pub fn refine<M: ProcessMemory>(rt: &PyRuntime, m: &M, vars: &[PyVar], value: f64, tolerance: f64) -> Vec<PyVar> {
    let mut out: Vec<PyVar> = vars
        .iter()
        .filter_map(|v| {
            let obj = u64_at(m, v.slot)?;
            let num = rt.read_num(m, obj)?;
            ((num.as_f64() - value).abs() <= tolerance).then(|| PyVar { object: obj, value: num, refcnt: u64_at(m, obj).unwrap_or(0), ..v.clone() })
        })
        .collect();
    sort_vars(&mut out);
    out
}

/// Re-read tracked variables; keep those whose value changed (or not).
pub fn refine_changed<M: ProcessMemory>(rt: &PyRuntime, m: &M, vars: &[PyVar], changed: bool) -> Vec<PyVar> {
    vars.iter()
        .filter_map(|v| {
            let obj = u64_at(m, v.slot)?;
            let num = rt.read_num(m, obj)?;
            ((num != v.value) == changed).then(|| PyVar { object: obj, value: num, refcnt: u64_at(m, obj).unwrap_or(0), ..v.clone() })
        })
        .collect()
}

/// Current value of a tracked variable.
pub fn read_var<M: ProcessMemory>(rt: &PyRuntime, m: &M, slot: Address) -> Option<PyNum> {
    rt.read_num(m, u64_at(m, slot)?)
}

/// Re-read tracked variables; keep those that went up (`increased`) or down.
pub fn refine_dir<M: ProcessMemory>(rt: &PyRuntime, m: &M, vars: &[PyVar], increased: bool) -> Vec<PyVar> {
    vars.iter()
        .filter_map(|v| {
            let obj = u64_at(m, v.slot)?;
            let num = rt.read_num(m, obj)?;
            let (now, before) = (num.as_f64(), v.value.as_f64());
            (if increased { now > before } else { now < before })
                .then(|| PyVar { object: obj, value: num, refcnt: u64_at(m, obj).unwrap_or(0), ..v.clone() })
        })
        .collect()
}
