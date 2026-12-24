//! Pointer scanner.
//!
//! 1. [`PointerMap::build`] reads every pointer-holding region once and records
//!    each aligned value that points into readable memory (value → location).
//! 2. [`PointerMap::find`] walks backwards from a target: which locations hold a
//!    value in `[target - max_offset, target]`? Those become the next targets,
//!    level by level, until a location inside a module image (a *static*
//!    address, stable across restarts) is reached.
//! 3. [`rescan`] keeps only the chains that still lead to the (new) address
//!    after the game is restarted — the standard way to find a reliable chain.

use memetic_core::{Address, ProcessMemory, Region};
use memetic_table::{Base, Op, PointerPath};
use rayon::prelude::*;
use std::collections::HashSet;

const CHUNK: usize = 16 << 20;

/// A module image: pointers stored inside it are static.
#[derive(Debug, Clone)]
pub struct StaticRange {
    pub name: String,
    pub base: Address,
    pub end: Address,
    /// Ranking among equally deep chains: lower first (e.g. 0 = game executable,
    /// 1 = game libraries, 2 = system libraries whose layout changes with updates).
    pub priority: u8,
}

#[derive(Debug, Clone)]
pub struct FindOptions {
    /// Maximum number of dereferences.
    pub max_depth: usize,
    /// Maximum offset added after each dereference (struct field distance).
    pub max_offset: u64,
    pub max_results: usize,
    /// Bound on candidates per level, against combinatorial explosion.
    pub max_frontier: usize,
}

impl Default for FindOptions {
    fn default() -> Self {
        Self { max_depth: 4, max_offset: 0x1000, max_results: 5000, max_frontier: 500_000 }
    }
}

/// `[[module+base_offset]+offsets[0]]+offsets[1]...`
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointerChain {
    pub module: String,
    pub base_offset: u64,
    /// Offset added after each dereference, outermost first.
    pub offsets: Vec<u64>,
}

impl PointerChain {
    pub fn to_path(&self) -> PointerPath {
        let mut ops = vec![Op::Add(self.base_offset as i64)];
        for &o in &self.offsets {
            ops.push(Op::Deref);
            if o != 0 {
                ops.push(Op::Add(o as i64));
            }
        }
        PointerPath { base: Base::Symbol(self.module.clone()), ops }
    }
}

pub struct PointerMap {
    /// (value, location), sorted by value.
    ptrs: Vec<(Address, Address)>,
    statics: Vec<StaticRange>,
}

fn merged_ranges(regions: &[Region]) -> Vec<(Address, Address)> {
    let mut v: Vec<(Address, Address)> = regions.iter().filter(|r| r.perms.read).map(|r| (r.start, r.end)).collect();
    v.sort_unstable();
    let mut out: Vec<(Address, Address)> = Vec::with_capacity(v.len());
    for (s, e) in v {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

fn in_ranges(ranges: &[(Address, Address)], a: Address) -> bool {
    let i = ranges.partition_point(|r| r.1 <= a);
    ranges.get(i).is_some_and(|r| r.0 <= a)
}

impl PointerMap {
    /// Read `scan` regions (where pointers may be stored) and keep values pointing
    /// into any readable region of `all`.
    pub fn build<M: ProcessMemory + Sync>(
        mem: &M,
        scan: &[Region],
        all: &[Region],
        mut statics: Vec<StaticRange>,
        ptr_size: usize,
    ) -> Self {
        let valid = merged_ranges(all);
        let (lo, hi) = (valid.first().map_or(0, |r| r.0), valid.last().map_or(0, |r| r.1));
        let chunks: Vec<(Address, usize)> = scan
            .iter()
            .flat_map(|r| {
                let start = r.start.next_multiple_of(ptr_size as u64);
                (start..r.end).step_by(CHUNK).map(move |b| (b, ((r.end - b) as usize).min(CHUNK)))
            })
            .collect();
        let mut ptrs: Vec<(Address, Address)> = chunks
            .par_iter()
            .flat_map_iter(|&(base, len)| {
                let mut buf = vec![0u8; len];
                let n = mem.read_partial(base, &mut buf).unwrap_or(0);
                let mut out = Vec::new();
                for (i, w) in buf[..n].chunks_exact(ptr_size).enumerate() {
                    let v = if ptr_size == 8 {
                        u64::from_le_bytes(w.try_into().unwrap())
                    } else {
                        u32::from_le_bytes(w.try_into().unwrap()) as u64
                    };
                    if v >= lo && v < hi && in_ranges(&valid, v) {
                        out.push((v, base + (i * ptr_size) as u64));
                    }
                }
                out
            })
            .collect();
        ptrs.par_sort_unstable();
        statics.sort_by_key(|s| s.base);
        Self { ptrs, statics }
    }

    pub fn len(&self) -> usize {
        self.ptrs.len()
    }

    /// Locations that hold exactly `value` (who points to this object?).
    pub fn referrers(&self, value: Address) -> impl Iterator<Item = Address> + '_ {
        let s = self.ptrs.partition_point(|p| p.0 < value);
        let e = self.ptrs.partition_point(|p| p.0 <= value);
        self.ptrs[s..e].iter().map(|p| p.1)
    }

    pub fn is_empty(&self) -> bool {
        self.ptrs.is_empty()
    }

    fn static_at(&self, a: Address) -> Option<&StaticRange> {
        let i = self.statics.partition_point(|s| s.end <= a);
        self.statics.get(i).filter(|s| s.base <= a)
    }

    /// Chains from static addresses to `target`, shortest first.
    pub fn find(&self, target: Address, opts: &FindOptions) -> Vec<PointerChain> {
        struct Node {
            addr: Address,
            parent: u32,
            offset: u64,
        }
        const ROOT: u32 = u32::MAX;
        let mut nodes = vec![Node { addr: target, parent: ROOT, offset: 0 }];
        let mut frontier = vec![0u32];
        let mut expanded: HashSet<Address> = HashSet::from([target]);
        let mut results = Vec::new();
        let mut seen = HashSet::new();

        'levels: for depth in 0..opts.max_depth {
            let mut next = Vec::new();
            for &idx in &frontier {
                let t = nodes[idx as usize].addr;
                let lo = t.saturating_sub(opts.max_offset);
                let start = self.ptrs.partition_point(|p| p.0 < lo);
                let end = self.ptrs.partition_point(|p| p.0 <= t);
                for &(v, a) in &self.ptrs[start..end] {
                    let node = Node { addr: a, parent: idx, offset: t - v };
                    if let Some(s) = self.static_at(a) {
                        // Reconstruct offsets: this node's offset first, then towards the target.
                        let mut offsets = vec![node.offset];
                        let mut p = idx;
                        while nodes[p as usize].parent != ROOT {
                            offsets.push(nodes[p as usize].offset);
                            p = nodes[p as usize].parent;
                        }
                        let chain = PointerChain { module: s.name.clone(), base_offset: a - s.base, offsets };
                        if seen.insert(chain.clone()) {
                            results.push((s.priority, chain));
                            if results.len() >= opts.max_results {
                                break 'levels;
                            }
                        }
                    } else if depth + 1 < opts.max_depth && next.len() < opts.max_frontier && expanded.insert(a) {
                        nodes.push(node);
                        next.push((nodes.len() - 1) as u32);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        results.sort_by(|(pa, a), (pb, b)| {
            a.offsets.len().cmp(&b.offsets.len()).then(pa.cmp(pb)).then_with(|| a.module.cmp(&b.module)).then(a.base_offset.cmp(&b.base_offset))
        });
        results.into_iter().map(|(_, c)| c).collect()
    }
}

/// Keep the chains that resolve to `target` now (e.g. after restarting the game).
pub fn rescan<M: ProcessMemory + Sync>(
    chains: &[PointerChain],
    mem: &M,
    ptr_size: usize,
    module_base: impl Fn(&str) -> Option<Address> + Sync,
    target: Address,
) -> Vec<PointerChain> {
    chains
        .par_iter()
        .filter(|c| c.to_path().resolve(mem, ptr_size, &module_base).is_ok_and(|a| a == target))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use memetic_core::{Error, Perms, Pid, RegionKind};

    /// Fake process: regions with u64 contents.
    struct Mem(Vec<(Address, Vec<u8>)>);

    impl Mem {
        fn put(&mut self, addr: Address, v: u64) {
            for (b, d) in &mut self.0 {
                if addr >= *b && addr < *b + d.len() as u64 {
                    let o = (addr - *b) as usize;
                    d[o..o + 8].copy_from_slice(&v.to_le_bytes());
                    return;
                }
            }
            panic!("{addr:#x} unmapped");
        }
        fn regions(&self) -> Vec<Region> {
            self.0
                .iter()
                .map(|(b, d)| Region {
                    start: *b,
                    end: b + d.len() as u64,
                    perms: Perms { read: true, write: true, exec: false, shared: false },
                    offset: 0,
                    kind: RegionKind::Anonymous,
                })
                .collect()
        }
    }

    impl ProcessMemory for Mem {
        fn pid(&self) -> Pid {
            1
        }
        fn regions(&self) -> memetic_core::Result<Vec<Region>> {
            Ok(Mem::regions(self))
        }
        fn read_partial(&self, addr: Address, buf: &mut [u8]) -> memetic_core::Result<usize> {
            for (b, d) in &self.0 {
                if addr >= *b && addr < *b + d.len() as u64 {
                    let o = (addr - b) as usize;
                    let n = buf.len().min(d.len() - o);
                    buf[..n].copy_from_slice(&d[o..o + n]);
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
        fn write(&self, _: Address, _: &[u8]) -> memetic_core::Result<()> {
            unimplemented!()
        }
    }

    const MODULE: Address = 0x40_0000;
    const HEAP: Address = 0x100_0000;

    /// game.exe+0x100 → World@HEAP+0x2000; World+0x18 → Player@HEAP+0x5000; health @ Player+0x10
    fn world() -> Mem {
        let mut m = Mem(vec![(MODULE, vec![0; 0x1000]), (HEAP, vec![0; 0x10000])]);
        m.put(MODULE + 0x100, HEAP + 0x2000);
        m.put(HEAP + 0x2000 + 0x18, HEAP + 0x5000);
        // Noise: unrelated pointers.
        m.put(HEAP + 0x40, HEAP + 0x8000);
        m.put(MODULE + 0x200, HEAP + 0x9000);
        m
    }

    fn statics() -> Vec<StaticRange> {
        vec![StaticRange { name: "game.exe".into(), base: MODULE, end: MODULE + 0x1000, priority: 0 }]
    }

    #[test]
    fn finds_two_level_chain() {
        let m = world();
        let regions = m.regions();
        let map = PointerMap::build(&m, &regions, &regions, statics(), 8);
        assert_eq!(map.len(), 4);
        let health = HEAP + 0x5000 + 0x10;
        let found = map.find(health, &FindOptions::default());
        let want = PointerChain { module: "game.exe".into(), base_offset: 0x100, offsets: vec![0x18, 0x10] };
        assert!(found.contains(&want), "{found:#?}");
        assert_eq!(want.to_path().to_string(), "[[game.exe+100]+18]+10");
        let resolved = want.to_path().resolve(&m, 8, |n| (n == "game.exe").then_some(MODULE)).unwrap();
        assert_eq!(resolved, health);
    }

    #[test]
    fn respects_limits() {
        let m = world();
        let regions = m.regions();
        let map = PointerMap::build(&m, &regions, &regions, statics(), 8);
        let health = HEAP + 0x5000 + 0x10;
        let shallow = map.find(health, &FindOptions { max_depth: 1, ..Default::default() });
        assert!(shallow.is_empty(), "needs two dereferences");
        let tight = map.find(health, &FindOptions { max_offset: 0x8, ..Default::default() });
        assert!(tight.is_empty(), "offset 0x10/0x18 exceeds max_offset");
    }

    #[test]
    fn rescan_filters_after_restart() {
        let mut m = world();
        let regions = m.regions();
        let map = PointerMap::build(&m, &regions, &regions, statics(), 8);
        let chains = map.find(HEAP + 0x5010, &FindOptions::default());
        // "Restart": objects move.
        m.put(MODULE + 0x100, HEAP + 0x3000);
        m.put(HEAP + 0x3000 + 0x18, HEAP + 0x6000);
        let base = |n: &str| (n == "game.exe").then_some(MODULE);
        let kept = rescan(&chains, &m, 8, base, HEAP + 0x6010);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].to_path().to_string(), "[[game.exe+100]+18]+10");
    }

    #[test]
    fn ranges_lookup() {
        let r = vec![(0x1000, 0x2000), (0x5000, 0x6000)];
        assert!(in_ranges(&r, 0x1000) && in_ranges(&r, 0x1fff) && in_ranges(&r, 0x5000));
        assert!(!in_ranges(&r, 0x2000) && !in_ranges(&r, 0xfff) && !in_ranges(&r, 0x6000));
    }
}
