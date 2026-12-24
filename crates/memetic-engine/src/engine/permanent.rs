//! "Make permanent": turn a cheat found by a search (a plain address, valid only
//! in this run) into one that works every time the game starts.
//!
//! A pointer scan finds many chains from the game's modules to the value. They
//! are all stored. In a new run most wrong chains point to scattered places while
//! the right ones agree on one address: MeMetic waits until a clear majority
//! agrees (the game may still be loading), keeps those chains and only then
//! applies the cheat's freeze. Nothing is written while the cheat is being located.

use super::{Engine, EngineResult};
use crate::protocol::Reply;
use memetic_core::Address;
use memetic_ptr::FindOptions;
use memetic_table::{Base, PointerPath};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Chains kept per cheat.
const KEEP: usize = 200;
const LOCATE_EVERY: Duration = Duration::from_millis(1000);

/// Pick the address most resolvable paths agree on: needs at least two votes and
/// at least half of the paths that resolve. Returns it with the agreeing indices.
pub(super) fn vote(resolved: &[Option<Address>]) -> Option<(Address, Vec<usize>)> {
    let mut counts: HashMap<Address, Vec<usize>> = HashMap::new();
    for (i, a) in resolved.iter().enumerate() {
        if let Some(a) = a {
            counts.entry(*a).or_default().push(i);
        }
    }
    let total: usize = counts.values().map(Vec::len).sum();
    let mut groups: Vec<(Address, Vec<usize>)> = counts.into_iter().collect();
    groups.sort_by_key(|(a, v)| (std::cmp::Reverse(v.len()), *a));
    let runner_up = groups.get(1).map_or(0, |g| g.1.len());
    let (addr, idx) = groups.into_iter().next()?;
    // A tie is ambiguous: wait (or never decide) rather than guess.
    (idx.len() >= 2 && idx.len() * 2 >= total && idx.len() > runner_up).then_some((addr, idx))
}

impl Engine {
    pub(super) fn make_permanent(&mut self, i: usize) -> EngineResult {
        let e = self.entry(i)?.clone();
        if e.encoding.as_deref() == Some("python") {
            return Err("Python variables cannot be made permanent yet: search for them again after restarting the game".into());
        }
        if !matches!(e.address.base, Base::Absolute(_)) {
            return Err(format!("\"{}\" is already permanent", e.description));
        }
        let target = self.resolve(&e.address)?;
        let opts = FindOptions { max_results: KEEP * 10, ..FindOptions::default() };
        let t0 = Instant::now();
        let (chains, _) = self.find_chains(target, &opts)?;
        if chains.is_empty() {
            return Err(format!(
                "no pointer path to \"{}\" found: try Pointers with a larger depth/offset, or search again after each restart",
                e.description
            ));
        }
        let mut paths: Vec<PointerPath> = chains.iter().take(KEEP).map(|c| c.to_path()).collect();
        let first = paths.remove(0);
        let entry = &mut self.table.entries[i];
        entry.address = first;
        entry.alternatives = paths;
        let n = entry.alternatives.len() + 1;
        // A frozen cheat keeps being frozen, now through its pointer path.
        if let Some(v) = entry.freeze.clone() {
            self.table_freeze(i, Some(&v))?;
        }
        Ok(Reply::msg(format!(
            "\"{}\" is now permanent: {n} pointer path(s) found in {:.1}s. Next time the game starts, MeMetic uses the address most of them agree on",
            e.description,
            t0.elapsed().as_secs_f64()
        )))
    }

    /// Cheats with several paths must be located again (new run, table loaded).
    pub(super) fn start_locating(&mut self) {
        self.locating = self.table.entries.iter().enumerate().filter(|(_, e)| !e.alternatives.is_empty()).map(|(i, _)| i).collect();
        self.locate_at = None;
    }

    pub(super) fn is_locating(&self, i: usize) -> bool {
        self.locating.contains(&i)
    }

    /// Try to locate pending cheats; apply their freeze once found.
    pub(super) fn locate_tick(&mut self) {
        if self.locating.is_empty() || self.proc.is_none() || self.locate_at.is_some_and(|t| t.elapsed() < LOCATE_EVERY) {
            return;
        }
        self.locate_at = Some(Instant::now());
        let pending: Vec<usize> = self.locating.iter().copied().collect();
        for i in pending {
            let Some(e) = self.table.entries.get(i).cloned() else {
                self.locating.remove(&i);
                continue;
            };
            let mut paths = vec![e.address.clone()];
            paths.extend(e.alternatives.iter().cloned());
            let resolved: Vec<Option<Address>> = paths
                .iter()
                .map(|p| {
                    let a = self.resolve(p).ok()?;
                    // The value itself must be readable too.
                    let mut b = [0u8; 1];
                    self.proc.as_ref()?.read_partial(a, &mut b).ok().filter(|&n| n == 1).map(|_| a)
                })
                .collect();
            let Some((_, agree)) = vote(&resolved) else { continue };
            let total = paths.len();
            let mut keep: Vec<PointerPath> = agree.iter().map(|&k| paths[k].clone()).collect();
            let entry = &mut self.table.entries[i];
            entry.address = keep.remove(0);
            entry.alternatives = keep;
            self.locating.remove(&i);
            self.events.push_back(format!("located \"{}\" ({} of {total} paths agree)", e.description, agree.len()));
            if let Some(v) = e.freeze
                && let Err(err) = self.table_freeze(i, Some(&v))
            {
                self.events.push_back(format!("\"{}\": {err}", e.description));
            }
            self.profile_autosave();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn majority_wins() {
        assert_eq!(vote(&[Some(5), Some(9), Some(5), None, Some(5)]), Some((5, vec![0, 2, 4])));
        // Scattered (still loading): no decision.
        assert_eq!(vote(&[Some(1), Some(2), Some(3), Some(4)]), None);
        assert_eq!(vote(&[Some(1), None, None]), None, "one vote is not enough");
        assert_eq!(vote(&[Some(1), Some(1), Some(2), Some(2)]), None, "a tie is ambiguous");
        assert_eq!(vote(&[Some(7), Some(7), Some(1), Some(2), Some(3)]), None, "no majority");
    }
}
