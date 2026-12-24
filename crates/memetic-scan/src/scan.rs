//! First/next scan engine.
//!
//! Memory is split into chunks (≤ [`CHUNK_SIZE`]) that are scanned in parallel.
//! Each chunk stores its candidates in one of two shapes:
//!
//! * **Dense**: a full copy of the chunk plus a bitmap of surviving slots. Used
//!   right after "unknown initial value" scans and while most slots survive.
//! * **Sparse**: offsets + packed previous values. Used once few candidates
//!   remain, so late scans touch only a few pages.
//!
//! Next scans always compare against the values of the *previous* scan.

use crate::storage::{Buf, Spill};
use crate::value::{FromValue, Scalar, Value, ValueType};
use crate::with_scalar;
use memetic_core::{Address, ProcessMemory, Region, RegionKind};
use rayon::prelude::*;

/// Max bytes scanned per chunk; also the unit of parallelism.
pub const CHUNK_SIZE: usize = 16 << 20;
const PAGE: u64 = 4096;
/// Sparse candidates closer than this are fetched with a single read.
const SPARSE_GAP: u64 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error(transparent)]
    Memory(#[from] memetic_core::Error),
    #[error("{0}")]
    InvalidCompare(&'static str),
}

pub type Result<T> = std::result::Result<T, ScanError>;

/// What to compare each candidate against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Compare {
    Exact(Value),
    NotEqual(Value),
    Greater(Value),
    Less(Value),
    /// Inclusive range.
    Between(Value, Value),
    /// First scan only: snapshot everything.
    Unknown,
    Increased,
    Decreased,
    IncreasedBy(Value),
    DecreasedBy(Value),
    Changed,
    Unchanged,
}

impl Compare {
    /// Needs a previous value (only valid on next scans).
    pub fn is_relative(&self) -> bool {
        matches!(
            self,
            Self::Increased | Self::Decreased | Self::IncreasedBy(_) | Self::DecreasedBy(_) | Self::Changed | Self::Unchanged
        )
    }
}

/// Which regions of the target are scanned.
#[derive(Debug, Clone)]
pub struct RegionFilter {
    /// Only writable regions (where game state lives). Default: true.
    pub writable_only: bool,
    /// Include executable regions. Default: true ("don't care").
    pub include_exec: bool,
    /// Include shared mappings (shm, GPU buffers, memfds). Default: false — mostly noise.
    pub include_shared: bool,
    /// Include file-backed regions (.data/.bss of the exe and libraries). Default: true.
    pub include_file_backed: bool,
    /// Include the brk `[heap]`. Default: true. In Wine processes it only holds
    /// Unix-side allocations (Windows heaps live in Wine-managed virtual memory).
    pub include_brk_heap: bool,
    /// Include `[stack]` (main Unix thread stack). Default: true.
    pub include_main_stack: bool,
    /// Restrict to `[start, end)`.
    pub range: Option<(Address, Address)>,
    /// Skip regions overlapping any of these `[start, end)` ranges
    /// (e.g. Unix libraries inside a Wine process).
    pub exclude: Vec<(Address, Address)>,
}

impl Default for RegionFilter {
    fn default() -> Self {
        Self {
            writable_only: true,
            include_exec: true,
            include_shared: false,
            include_file_backed: true,
            include_brk_heap: true,
            include_main_stack: true,
            range: None,
            exclude: Vec::new(),
        }
    }
}

impl RegionFilter {
    pub fn accepts(&self, r: &Region) -> bool {
        if !r.perms.read || (self.writable_only && !r.perms.write) {
            return false;
        }
        if (r.perms.exec && !self.include_exec) || (r.perms.shared && !self.include_shared) {
            return false;
        }
        if self.exclude.iter().any(|&(lo, hi)| r.start < hi && lo < r.end) {
            return false;
        }
        match &r.kind {
            // [vvar], [vsyscall], GPU anon_inode buffers etc. fault or are meaningless.
            RegionKind::Special(_) => false,
            RegionKind::File(_) => self.include_file_backed,
            RegionKind::Heap => self.include_brk_heap,
            RegionKind::Stack => self.include_main_stack,
            RegionKind::Anonymous => true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub value_type: ValueType,
    /// Candidate addresses are multiples of this. Defaults to the type size ("fast scan").
    pub alignment: usize,
    /// Tolerance for float equality (see [`crate::float_tolerance_for`]).
    pub float_tolerance: f64,
    pub regions: RegionFilter,
    /// Spill large dense snapshots to disk (see [`Spill`]). None = always RAM.
    pub spill: Option<Spill>,
}

impl ScanOptions {
    pub fn new(value_type: ValueType) -> Self {
        Self {
            value_type,
            alignment: value_type.size(),
            float_tolerance: if value_type.is_float() { 0.5 } else { 0.0 },
            regions: RegionFilter::default(),
            spill: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScanResult {
    pub address: Address,
    /// Value observed in the last scan.
    pub value: Value,
}

enum Store {
    Dense {
        data: Buf,
        /// Slots at offsets >= `owned` belong to the next chunk (overlap for straddling values).
        owned: usize,
        alive: Vec<u64>,
        count: usize,
    },
    Sparse {
        offsets: Vec<u32>,
        values: Vec<u8>,
    },
}

struct Chunk {
    base: Address,
    store: Store,
}

impl Chunk {
    fn count(&self) -> usize {
        match &self.store {
            Store::Dense { count, .. } => *count,
            Store::Sparse { offsets, .. } => offsets.len(),
        }
    }

    fn heap_bytes(&self) -> usize {
        match &self.store {
            Store::Dense { data, alive, .. } => data.ram_bytes() + alive.capacity() * 8,
            Store::Sparse { offsets, values } => offsets.capacity() * 4 + values.capacity(),
        }
    }

    fn disk_bytes(&self) -> usize {
        match &self.store {
            Store::Dense { data, .. } => data.disk_bytes(),
            Store::Sparse { .. } => 0,
        }
    }
}

fn slot_count(len: usize, owned: usize, size: usize, align: usize) -> usize {
    if len < size {
        return 0;
    }
    let by_len = (len - size) / align + 1;
    let by_owned = owned.div_ceil(align);
    by_len.min(by_owned)
}

/// Iterate set bits of a bitmap, yielding slot indices.
fn set_bits(bits: &[u64]) -> impl Iterator<Item = usize> + '_ {
    bits.iter().enumerate().flat_map(|(w, &word)| {
        let mut word = word;
        std::iter::from_fn(move || {
            if word == 0 {
                return None;
            }
            let b = word.trailing_zeros() as usize;
            word &= word - 1;
            Some(w * 64 + b)
        })
    })
}

/// A scan in progress over one process.
pub struct Scan {
    opts: ScanOptions,
    chunks: Vec<Chunk>,
    undo: Option<Vec<Chunk>>,
    scans: u32,
    /// Set when the first scan exceeded the spill budget: dense data lives on disk.
    spill_dir: Option<std::path::PathBuf>,
}

impl Scan {
    /// Run the first scan.
    pub fn first<M: ProcessMemory + Sync>(mem: &M, opts: ScanOptions, cmp: Compare) -> Result<Self> {
        if cmp.is_relative() {
            return Err(ScanError::InvalidCompare("increased/decreased/changed/unchanged need a previous scan"));
        }
        if opts.alignment == 0 {
            return Err(ScanError::InvalidCompare("alignment must be at least 1"));
        }
        let regions = mem.regions()?;
        let plan = plan_chunks(&regions, &opts);
        let size = opts.value_type.size();
        let align = opts.alignment;
        let planned: usize = plan.iter().map(|p| p.1).sum();
        let spill_dir = opts.spill.as_ref().filter(|s| planned > s.budget).map(|s| s.dir.clone());

        let chunks: Vec<Chunk> = plan
            .par_iter()
            .flat_map_iter(|&(base, read_len, owned)| read_segments(mem, base, read_len, owned))
            .filter_map(|(base, data, owned)| {
                let n = slot_count(data.len(), owned, size, align);
                if n == 0 {
                    return None;
                }
                let words = n.div_ceil(64);
                let (alive, count) = if cmp == Compare::Unknown {
                    let mut alive = vec![u64::MAX; words];
                    if !n.is_multiple_of(64) {
                        alive[words - 1] = (1u64 << (n % 64)) - 1;
                    }
                    (alive, n)
                } else {
                    with_scalar!(opts.value_type, T => first_pass::<T>(&data, n, align, cmp, opts.float_tolerance))
                };
                let chunk = Chunk { base, store: Store::Dense { data: Buf::Mem(data), owned, alive, count } };
                (count > 0).then(|| spill(compact(chunk, size, align), spill_dir.as_deref()))
            })
            .collect();

        Ok(Self { opts, chunks, undo: None, scans: 1, spill_dir })
    }

    /// Filter the current candidates with a new comparison.
    pub fn next<M: ProcessMemory + Sync>(&mut self, mem: &M, cmp: Compare) -> Result<()> {
        if cmp == Compare::Unknown {
            return Err(ScanError::InvalidCompare("'unknown' is only valid as the first scan"));
        }
        let size = self.opts.value_type.size();
        let align = self.opts.alignment;
        let vt = self.opts.value_type;
        let tol = self.opts.float_tolerance;

        let next: Vec<Chunk> = self
            .chunks
            .par_iter()
            .filter_map(|c| with_scalar!(vt, T => next_chunk::<T, M>(mem, c, align, cmp, tol)))
            .map(|c| spill(compact(c, size, align), self.spill_dir.as_deref()))
            .collect();
        self.undo = Some(std::mem::replace(&mut self.chunks, next));
        self.scans += 1;
        Ok(())
    }

    /// Drop candidates for which `keep(address)` is false (e.g. engine type tags).
    pub fn retain(&mut self, keep: impl Fn(Address) -> bool + Sync) {
        let size = self.opts.value_type.size();
        let align = self.opts.alignment;
        for c in &mut self.chunks {
            match &mut c.store {
                Store::Dense { alive, count, .. } => {
                    let mut n = 0;
                    for (w, word) in alive.iter_mut().enumerate() {
                        let mut bits = *word;
                        while bits != 0 {
                            let b = bits.trailing_zeros() as usize;
                            bits &= bits - 1;
                            if !keep(c.base + ((w * 64 + b) * align) as u64) {
                                *word &= !(1u64 << b);
                            }
                        }
                        n += word.count_ones() as usize;
                    }
                    *count = n;
                }
                Store::Sparse { offsets, values } => {
                    let mut keep_off = Vec::new();
                    let mut keep_val = Vec::new();
                    for (k, &o) in offsets.iter().enumerate() {
                        if keep(c.base + o as u64) {
                            keep_off.push(o);
                            keep_val.extend_from_slice(&values[k * size..(k + 1) * size]);
                        }
                    }
                    *offsets = keep_off;
                    *values = keep_val;
                }
            }
        }
        self.chunks.retain(|c| c.count() > 0);
    }

    /// Revert the last next scan. Returns false if there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        match self.undo.take() {
            Some(prev) => {
                self.chunks = prev;
                self.scans -= 1;
                true
            }
            None => false,
        }
    }

    pub fn count(&self) -> usize {
        self.chunks.iter().map(Chunk::count).sum()
    }

    pub fn scans(&self) -> u32 {
        self.scans
    }

    pub fn options(&self) -> &ScanOptions {
        &self.opts
    }

    /// Change float tolerance for subsequent next scans (e.g. the user typed more decimals).
    pub fn set_float_tolerance(&mut self, tol: f64) {
        self.opts.float_tolerance = tol;
    }

    /// Bytes of snapshot data spilled to disk (current + undo).
    pub fn disk_bytes(&self) -> usize {
        self.chunks.iter().chain(self.undo.iter().flatten()).map(Chunk::disk_bytes).sum()
    }

    /// Whether this scan spills dense data to disk.
    pub fn is_spilling(&self) -> bool {
        self.spill_dir.is_some()
    }

    /// Approximate RAM held by the result set (current + undo).
    pub fn memory_bytes(&self) -> usize {
        let cur: usize = self.chunks.iter().map(Chunk::heap_bytes).sum();
        let undo: usize = self.undo.iter().flatten().map(Chunk::heap_bytes).sum();
        cur + undo
    }

    /// Candidates in address order, with the value seen by the last scan.
    pub fn results(&self) -> impl Iterator<Item = ScanResult> + '_ {
        let vt = self.opts.value_type;
        let size = vt.size();
        let align = self.opts.alignment as u64;
        self.chunks.iter().flat_map(move |c| -> Box<dyn Iterator<Item = ScanResult> + '_> {
            match &c.store {
                Store::Dense { data, alive, .. } => Box::new(set_bits(alive).map(move |i| {
                    let off = i * align as usize;
                    ScanResult { address: c.base + off as u64, value: vt.decode(&data[off..off + size]) }
                })),
                Store::Sparse { offsets, values } => {
                    Box::new(offsets.iter().zip(values.chunks_exact(size)).map(move |(&off, v)| ScanResult {
                        address: c.base + off as u64,
                        value: vt.decode(v),
                    }))
                }
            }
        })
    }
}

/// (base, bytes to read, owned bytes) for every chunk of every accepted region.
fn plan_chunks(regions: &[Region], opts: &ScanOptions) -> Vec<(Address, usize, usize)> {
    let overlap = opts.value_type.size() - 1;
    let mut plan = Vec::new();
    for r in regions.iter().filter(|r| opts.regions.accepts(r)) {
        let (mut start, mut end) = (r.start, r.end);
        if let Some((lo, hi)) = opts.regions.range {
            start = start.max(lo);
            end = end.min(hi);
        }
        // Keep slot alignment relative to absolute addresses.
        start = start.next_multiple_of(opts.alignment as u64);
        let mut base = start;
        while base < end {
            let owned = ((end - base) as usize).min(CHUNK_SIZE);
            let read_len = ((end - base) as usize).min(CHUNK_SIZE + overlap);
            plan.push((base, read_len, owned));
            base += owned as u64;
        }
    }
    plan
}

/// Read a chunk, splitting it around unreadable pages (guard pages, races with munmap).
fn read_segments<M: ProcessMemory>(mem: &M, base: Address, len: usize, owned: usize) -> Vec<(Address, Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; len];
    let mut seg_start = 0usize;
    let mut off = 0usize;
    let flush = |out: &mut Vec<_>, buf: &[u8], s: usize, e: usize| {
        if e > s && s < owned {
            out.push((base + s as u64, buf[s..e].to_vec(), owned.min(e) - s));
        }
    };
    while off < len {
        match mem.read_partial(base + off as u64, &mut buf[off..]) {
            Ok(n) if n > 0 => off += n,
            _ => {
                flush(&mut out, &buf, seg_start, off);
                let next_page = ((base + off as u64) / PAGE + 1) * PAGE;
                off = (next_page - base) as usize;
                seg_start = off;
            }
        }
    }
    if seg_start == 0 && off >= len {
        // Common case: whole chunk readable, avoid the copy.
        buf.truncate(len);
        return vec![(base, buf, owned)];
    }
    flush(&mut out, &buf, seg_start, len.min(off));
    out
}

/// Comparison with the operand already converted to `T`.
#[derive(Clone, Copy)]
enum TCmp<T> {
    Exact(T),
    NotEqual(T),
    Greater(T),
    Less(T),
    Between(T, T),
    Increased,
    Decreased,
    IncBy(T),
    DecBy(T),
    Changed,
    Unchanged,
}

fn typed<T: Scalar + FromValue>(c: Compare) -> TCmp<T> {
    let v = |x| T::from_value(x);
    match c {
        Compare::Exact(x) => TCmp::Exact(v(x)),
        Compare::NotEqual(x) => TCmp::NotEqual(v(x)),
        Compare::Greater(x) => TCmp::Greater(v(x)),
        Compare::Less(x) => TCmp::Less(v(x)),
        Compare::Between(a, b) => {
            let (a, b) = (v(a), v(b));
            if a <= b { TCmp::Between(a, b) } else { TCmp::Between(b, a) }
        }
        Compare::Increased => TCmp::Increased,
        Compare::Decreased => TCmp::Decreased,
        Compare::IncreasedBy(x) => TCmp::IncBy(v(x)),
        Compare::DecreasedBy(x) => TCmp::DecBy(v(x)),
        Compare::Changed => TCmp::Changed,
        Compare::Unchanged => TCmp::Unchanged,
        Compare::Unknown => unreachable!("handled by callers"),
    }
}

/// Expand `$run!(pred)` once per comparison so the hot loops never branch on the op.
macro_rules! dispatch_pred {
    ($cmp:expr, $tol:expr, $T:ty, $run:ident) => {{
        let tol = $tol;
        match typed::<$T>($cmp) {
            TCmp::Exact(x) => $run!(move |n: $T, _: $T| <$T>::eq_tol(n, x, tol)),
            TCmp::NotEqual(x) => $run!(move |n: $T, _: $T| !<$T>::eq_tol(n, x, tol)),
            TCmp::Greater(x) => $run!(move |n: $T, _: $T| n > x),
            TCmp::Less(x) => $run!(move |n: $T, _: $T| n < x),
            TCmp::Between(a, b) => $run!(move |n: $T, _: $T| n >= a && n <= b),
            TCmp::Increased => $run!(move |n: $T, o: $T| n > o),
            TCmp::Decreased => $run!(move |n: $T, o: $T| n < o),
            TCmp::IncBy(x) => $run!(move |n: $T, o: $T| <$T>::eq_tol(n, <$T>::add(o, x), tol)),
            TCmp::DecBy(x) => $run!(move |n: $T, o: $T| <$T>::eq_tol(n, <$T>::sub(o, x), tol)),
            TCmp::Changed => $run!(move |n: $T, o: $T| n.as_bytes() != o.as_bytes()),
            TCmp::Unchanged => $run!(move |n: $T, o: $T| n.as_bytes() == o.as_bytes()),
        }
    }};
}

/// First scan over a dense chunk: build the survivor bitmap.
fn first_pass<T: Scalar + FromValue>(data: &[u8], n: usize, align: usize, cmp: Compare, tol: f64) -> (Vec<u64>, usize) {
    let mut alive = vec![0u64; n.div_ceil(64)];
    let mut count = 0usize;
    macro_rules! go {
        ($pred:expr) => {{
            let pred = $pred;
            for (w, word) in alive.iter_mut().enumerate() {
                let lo = w * 64;
                let hi = (lo + 64).min(n);
                let mut bits = 0u64;
                for i in lo..hi {
                    let v = T::load(&data[i * align..]);
                    bits |= (pred(v, v) as u64) << (i - lo);
                }
                *word = bits;
                count += bits.count_ones() as usize;
            }
        }};
    }
    dispatch_pred!(cmp, tol, T, go);
    (alive, count)
}

/// Re-read a chunk and keep the candidates that satisfy `cmp`. `None` if nothing survives.
fn next_chunk<T: Scalar + FromValue, M: ProcessMemory>(
    mem: &M,
    c: &Chunk,
    align: usize,
    cmp: Compare,
    tol: f64,
) -> Option<Chunk> {
    let size = size_of::<T>();
    match &c.store {
        Store::Dense { data: old, owned, alive, .. } => {
            let mut new = vec![0u8; old.len()];
            // Pages that became unreadable simply drop their candidates.
            let got = mem.read_partial(c.base, &mut new).unwrap_or(0);
            let mut alive = alive.clone();
            let mut count = 0usize;
            macro_rules! go {
                ($pred:expr) => {{
                    let pred = $pred;
                    for (w, word) in alive.iter_mut().enumerate() {
                        let mut bits = *word;
                        let mut keep = 0u64;
                        while bits != 0 {
                            let b = bits.trailing_zeros() as usize;
                            bits &= bits - 1;
                            let off = (w * 64 + b) * align;
                            if off + size <= got && pred(T::load(&new[off..]), T::load(&old[off..])) {
                                keep |= 1 << b;
                            }
                        }
                        *word = keep;
                        count += keep.count_ones() as usize;
                    }
                }};
            }
            dispatch_pred!(cmp, tol, T, go);
            (count > 0).then_some(Chunk { base: c.base, store: Store::Dense { data: Buf::Mem(new), owned: *owned, alive, count } })
        }
        Store::Sparse { offsets, values } => {
            let mut out_off = Vec::new();
            let mut out_val = Vec::new();
            let mut buf = Vec::new();
            let mut i = 0;
            while i < offsets.len() {
                // Group nearby candidates into one read.
                let mut j = i + 1;
                while j < offsets.len() && (offsets[j] - offsets[j - 1]) as u64 <= SPARSE_GAP {
                    j += 1;
                }
                let lo = offsets[i] as usize;
                let hi = offsets[j - 1] as usize + size;
                buf.resize(hi - lo, 0);
                let got = mem.read_partial(c.base + lo as u64, &mut buf).unwrap_or(0);
                macro_rules! go {
                    ($pred:expr) => {{
                        let pred = $pred;
                        for k in i..j {
                            let rel = offsets[k] as usize - lo;
                            if rel + size > got {
                                continue;
                            }
                            let n = T::load(&buf[rel..]);
                            if pred(n, T::load(&values[k * size..])) {
                                out_off.push(offsets[k]);
                                out_val.extend_from_slice(&buf[rel..rel + size]);
                            }
                        }
                    }};
                }
                dispatch_pred!(cmp, tol, T, go);
                i = j;
            }
            (!out_off.is_empty()).then_some(Chunk { base: c.base, store: Store::Sparse { offsets: out_off, values: out_val } })
        }
    }
}

/// Move a still-dense chunk's snapshot to disk when spilling is enabled.
fn spill(c: Chunk, dir: Option<&std::path::Path>) -> Chunk {
    match (c.store, dir) {
        (Store::Dense { data: Buf::Mem(v), owned, alive, count }, Some(dir)) => {
            Chunk { base: c.base, store: Store::Dense { data: Buf::spill(v, dir), owned, alive, count } }
        }
        (store, _) => Chunk { base: c.base, store },
    }
}

/// Switch a dense chunk to sparse storage once that is clearly smaller.
fn compact(c: Chunk, size: usize, align: usize) -> Chunk {
    match c.store {
        Store::Dense { ref data, ref alive, count, .. } if count * (4 + size) * 4 < data.len() => {
            let mut offsets = Vec::with_capacity(count);
            let mut values = Vec::with_capacity(count * size);
            for i in set_bits(alive) {
                let off = i * align;
                offsets.push(off as u32);
                values.extend_from_slice(&data[off..off + size]);
            }
            Chunk { base: c.base, store: Store::Sparse { offsets, values } }
        }
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memetic_core::{Error, Perms, Pid};
    use std::sync::RwLock;

    /// In-memory fake process: a list of (start, bytes) regions.
    struct FakeMem {
        regions: RwLock<Vec<(Address, Vec<u8>, bool)>>,
    }

    impl FakeMem {
        fn new(regions: Vec<(Address, Vec<u8>)>) -> Self {
            Self { regions: RwLock::new(regions.into_iter().map(|(a, d)| (a, d, true)).collect()) }
        }
        fn poke(&self, addr: Address, bytes: &[u8]) {
            let mut rs = self.regions.write().unwrap();
            let (base, data, _) = rs.iter_mut().find(|(b, d, _)| addr >= *b && addr < *b + d.len() as u64).unwrap();
            let off = (addr - *base) as usize;
            data[off..off + bytes.len()].copy_from_slice(bytes);
        }
        fn set_readable(&self, idx: usize, readable: bool) {
            self.regions.write().unwrap()[idx].2 = readable;
        }
    }

    impl ProcessMemory for FakeMem {
        fn pid(&self) -> Pid {
            1
        }
        fn regions(&self) -> memetic_core::Result<Vec<Region>> {
            Ok(self
                .regions
                .read()
                .unwrap()
                .iter()
                .map(|(b, d, _)| Region {
                    start: *b,
                    end: *b + d.len() as u64,
                    perms: Perms { read: true, write: true, exec: false, shared: false },
                    offset: 0,
                    kind: RegionKind::Anonymous,
                })
                .collect())
        }
        fn read_partial(&self, addr: Address, buf: &mut [u8]) -> memetic_core::Result<usize> {
            let rs = self.regions.read().unwrap();
            for (b, d, ok) in rs.iter() {
                if *ok && addr >= *b && addr < *b + d.len() as u64 {
                    let off = (addr - b) as usize;
                    let n = buf.len().min(d.len() - off);
                    buf[..n].copy_from_slice(&d[off..off + n]);
                    return Ok(n);
                }
            }
            Err(Error::Unreadable { addr, len: buf.len() })
        }
        fn read(&self, addr: Address, buf: &mut [u8]) -> memetic_core::Result<()> {
            match self.read_partial(addr, buf)? {
                n if n == buf.len() => Ok(()),
                done => Err(Error::Partial { addr, len: buf.len(), done }),
            }
        }
        fn write(&self, addr: Address, data: &[u8]) -> memetic_core::Result<()> {
            self.poke(addr, data);
            Ok(())
        }
    }

    fn addrs(s: &Scan) -> Vec<Address> {
        s.results().map(|r| r.address).collect()
    }

    fn i32s(v: i32) -> Compare {
        Compare::Exact(Value::I32(v))
    }

    #[test]
    fn exact_then_next() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x4000]), (0x80000, vec![0; 0x1000])]);
        for a in [0x10010, 0x12000, 0x80ffc] {
            mem.poke(a, &100i32.to_ne_bytes());
        }
        let mut s = Scan::first(&mem, ScanOptions::new(ValueType::I32), i32s(100)).unwrap();
        assert_eq!(addrs(&s), vec![0x10010, 0x12000, 0x80ffc]);
        assert_eq!(s.results().next().unwrap().value, Value::I32(100));

        mem.poke(0x12000, &70i32.to_ne_bytes());
        mem.poke(0x80ffc, &101i32.to_ne_bytes());
        s.next(&mem, Compare::Decreased).unwrap();
        assert_eq!(addrs(&s), vec![0x12000]);
        assert_eq!(s.results().next().unwrap().value, Value::I32(70));

        assert!(s.undo());
        assert_eq!(s.count(), 3);
        assert!(!s.undo());
    }

    #[test]
    fn unknown_then_relative() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x2000])]);
        let mut s = Scan::first(&mem, ScanOptions::new(ValueType::I32), Compare::Unknown).unwrap();
        assert_eq!(s.count(), 0x2000 / 4);
        s.next(&mem, Compare::Unchanged).unwrap();
        assert_eq!(s.count(), 0x2000 / 4);

        mem.poke(0x10100, &5i32.to_ne_bytes());
        mem.poke(0x10200, &(-5i32).to_ne_bytes());
        s.next(&mem, Compare::Changed).unwrap();
        assert_eq!(addrs(&s), vec![0x10100, 0x10200]);

        mem.poke(0x10100, &8i32.to_ne_bytes());
        mem.poke(0x10200, &(-3i32).to_ne_bytes());
        s.next(&mem, Compare::IncreasedBy(Value::I32(3))).unwrap();
        assert_eq!(addrs(&s), vec![0x10100]);
    }

    #[test]
    fn unaligned_scan() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x100])]);
        mem.poke(0x10003, &0x1234_5678i32.to_ne_bytes());
        let aligned = Scan::first(&mem, ScanOptions::new(ValueType::I32), i32s(0x1234_5678)).unwrap();
        assert_eq!(aligned.count(), 0);
        let mut o = ScanOptions::new(ValueType::I32);
        o.alignment = 1;
        let s = Scan::first(&mem, o, i32s(0x1234_5678)).unwrap();
        assert_eq!(addrs(&s), vec![0x10003]);
    }

    #[test]
    fn value_straddling_chunk_boundary() {
        let len = CHUNK_SIZE + 0x1000;
        let mem = FakeMem::new(vec![(0x100000, vec![0; len])]);
        let at = 0x100000 + CHUNK_SIZE as u64 - 2;
        mem.poke(at, &0x0BAD_F00Di32.to_ne_bytes());
        let mut o = ScanOptions::new(ValueType::I32);
        o.alignment = 2;
        let mut s = Scan::first(&mem, o, i32s(0x0BAD_F00D)).unwrap();
        assert_eq!(addrs(&s), vec![at], "found exactly once, no duplicates from the overlap");
        s.next(&mem, Compare::Unchanged).unwrap();
        assert_eq!(addrs(&s), vec![at]);
    }

    #[test]
    fn floats_use_tolerance() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x100])]);
        mem.poke(0x10000, &99.7f32.to_ne_bytes());
        mem.poke(0x10010, &100.6f32.to_ne_bytes());
        mem.poke(0x10020, &50.5f32.to_ne_bytes());
        let s = Scan::first(&mem, ScanOptions::new(ValueType::F32), Compare::Exact(Value::F32(100.0))).unwrap();
        assert_eq!(addrs(&s), vec![0x10000]);

        let mut o = ScanOptions::new(ValueType::F32);
        o.float_tolerance = crate::float_tolerance_for("50.5");
        let s = Scan::first(&mem, o, Compare::Exact(Value::F32(50.5))).unwrap();
        assert_eq!(addrs(&s), vec![0x10020]);
    }

    #[test]
    fn between_and_greater() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x40])]);
        for (i, v) in [5i64, 10, 15, 20].iter().enumerate() {
            mem.poke(0x10000 + i as u64 * 8, &v.to_ne_bytes());
        }
        let o = || ScanOptions::new(ValueType::I64);
        let s = Scan::first(&mem, o(), Compare::Between(Value::I64(20), Value::I64(10))).unwrap();
        assert_eq!(addrs(&s), vec![0x10008, 0x10010, 0x10018]);
        let s = Scan::first(&mem, o(), Compare::Greater(Value::I64(15))).unwrap();
        assert_eq!(addrs(&s), vec![0x10018]);
    }

    #[test]
    fn dense_compacts_to_sparse() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x10000])]);
        let mut s = Scan::first(&mem, ScanOptions::new(ValueType::I32), Compare::Unknown).unwrap();
        let dense = s.memory_bytes();
        mem.poke(0x10040, &1i32.to_ne_bytes());
        s.next(&mem, Compare::Changed).unwrap();
        assert!(matches!(s.chunks[0].store, Store::Sparse { .. }));
        assert!(s.memory_bytes() < dense * 2);
        mem.poke(0x10040, &2i32.to_ne_bytes());
        s.next(&mem, Compare::Increased).unwrap();
        assert_eq!(addrs(&s), vec![0x10040]);
    }

    #[test]
    fn unreadable_regions_drop_out() {
        let mem = FakeMem::new(vec![(0x10000, vec![7; 0x1000]), (0x20000, vec![7; 0x1000])]);
        let mut s = Scan::first(&mem, ScanOptions::new(ValueType::U8), Compare::Exact(Value::U8(7))).unwrap();
        assert_eq!(s.count(), 0x2000);
        mem.set_readable(0, false);
        s.next(&mem, Compare::Unchanged).unwrap();
        assert_eq!(s.count(), 0x1000);
        assert!(s.results().all(|r| r.address >= 0x20000));
    }

    #[test]
    fn region_filter_exclusions() {
        let r = |start, end, kind| Region {
            start,
            end,
            perms: Perms { read: true, write: true, exec: false, shared: false },
            offset: 0,
            kind,
        };
        let mut f = RegionFilter::default();
        assert!(f.accepts(&r(0x1000, 0x2000, RegionKind::Heap)));
        f.include_brk_heap = false;
        assert!(!f.accepts(&r(0x1000, 0x2000, RegionKind::Heap)));
        f.exclude = vec![(0x1800, 0x1900)];
        assert!(!f.accepts(&r(0x1000, 0x2000, RegionKind::Anonymous)), "overlap excludes");
        assert!(f.accepts(&r(0x1900, 0x2000, RegionKind::Anonymous)), "end is exclusive");
        assert!(!f.accepts(&r(0, 0x1000, RegionKind::Special("anon_inode:[dmabuf]".into()))));
    }

    #[test]
    fn spills_dense_snapshots_to_disk() {
        let dir = std::env::temp_dir().join(format!("memetic-spill-test-{}", std::process::id()));
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x40000])]);
        let mut o = ScanOptions::new(ValueType::I32);
        o.spill = Some(Spill { dir: dir.clone(), budget: 0x1000 });
        let mut s = Scan::first(&mem, o, Compare::Unknown).unwrap();
        assert!(s.is_spilling());
        assert_eq!(s.disk_bytes(), 0x40000);
        assert!(s.memory_bytes() < 0x40000 / 8, "only bitmaps stay in RAM");
        mem.poke(0x10100, &5i32.to_ne_bytes());
        s.next(&mem, Compare::Changed).unwrap();
        assert_eq!(addrs(&s), vec![0x10100]);
        assert_eq!(s.results().next().unwrap().value, Value::I32(5));
        drop(s);
        // Temp files are unlinked at creation: nothing left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn retain_filters_candidates() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x100])]);
        let mut s = Scan::first(&mem, ScanOptions::new(ValueType::I32), i32s(0)).unwrap();
        assert_eq!(s.count(), 0x40);
        s.retain(|a| a % 0x10 == 0);
        assert_eq!(s.count(), 0x10);
        s.next(&mem, Compare::Unchanged).unwrap();
        assert_eq!(s.count(), 0x10);
        s.retain(|a| a == 0x10020);
        assert_eq!(addrs(&s), vec![0x10020]);
    }

    #[test]
    fn rejects_invalid_compares() {
        let mem = FakeMem::new(vec![(0x10000, vec![0; 0x10])]);
        assert!(Scan::first(&mem, ScanOptions::new(ValueType::I32), Compare::Increased).is_err());
        let mut s = Scan::first(&mem, ScanOptions::new(ValueType::I32), Compare::Unknown).unwrap();
        assert!(s.next(&mem, Compare::Unknown).is_err());
    }
}
