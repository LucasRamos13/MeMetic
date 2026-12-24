//! Write journal: remembers the original bytes of everything MeMetic changed in
//! the target, so "undo all changes" can put the game back the way it was.
//!
//! Each segment keeps the original bytes and the bytes MeMetic wrote last. A
//! segment is restored only while memory still holds what MeMetic wrote: if the
//! game changed it since (or freed and reused that memory), it is left alone.

use crate::Address;
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub addr: Address,
    pub original: Vec<u8>,
    pub last: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct Journal {
    segs: BTreeMap<Address, Segment>,
    /// Memory MeMetic allocated itself: never journaled (its objects may be in use).
    ignored: Vec<Range<Address>>,
}

impl Journal {
    fn is_ignored(&self, addr: Address, len: usize) -> bool {
        let end = addr + len as u64;
        self.ignored.iter().any(|r| addr >= r.start && end <= r.end)
    }

    /// Does recording a write at `addr..addr+len` need the bytes it overwrites?
    /// (No when ignored or when already fully covered by one segment.)
    pub fn needs_original(&self, addr: Address, len: usize) -> bool {
        if len == 0 || self.is_ignored(addr, len) {
            return false;
        }
        let end = addr + len as u64;
        !self.segs.range(..=addr).next_back().is_some_and(|(_, s)| s.addr + s.last.len() as u64 >= end)
    }

    /// Record a successful write. `before` holds the bytes that were at
    /// `addr..addr+data.len()` before it (required when [`needs_original`] said so).
    pub fn record(&mut self, addr: Address, before: Option<&[u8]>, data: &[u8]) {
        if data.is_empty() || self.is_ignored(addr, data.len()) {
            return;
        }
        let end = addr + data.len() as u64;
        // Segments overlapping (not merely touching) the write.
        let overlapping: Vec<Address> = self
            .segs
            .range(..end)
            .rev()
            .take_while(|(_, s)| s.addr + s.last.len() as u64 > addr || s.addr >= addr)
            .filter(|(_, s)| s.addr + s.last.len() as u64 > addr)
            .map(|(&a, _)| a)
            .collect();
        if let [one] = overlapping.as_slice() {
            let s = self.segs.get_mut(one).unwrap();
            if s.addr <= addr && s.addr + s.last.len() as u64 >= end {
                let o = (addr - s.addr) as usize;
                s.last[o..o + data.len()].copy_from_slice(data);
                return;
            }
        }
        let Some(before) = before.filter(|b| b.len() == data.len()) else { return };
        let olds: Vec<Segment> = overlapping.iter().filter_map(|a| self.segs.remove(a)).collect();
        let start = olds.iter().map(|s| s.addr).chain([addr]).min().unwrap();
        let stop = olds.iter().map(|s| s.addr + s.last.len() as u64).chain([end]).max().unwrap();
        let n = (stop - start) as usize;
        let mut original = vec![0u8; n];
        let mut last = vec![0u8; n];
        let o = (addr - start) as usize;
        original[o..o + before.len()].copy_from_slice(before);
        for s in &olds {
            let so = (s.addr - start) as usize;
            original[so..so + s.original.len()].copy_from_slice(&s.original);
            last[so..so + s.last.len()].copy_from_slice(&s.last);
        }
        last[o..o + data.len()].copy_from_slice(data);
        self.segs.insert(start, Segment { addr: start, original, last });
    }

    /// Stop journaling `range` (memory MeMetic allocated) and forget what was recorded there.
    pub fn ignore(&mut self, range: Range<Address>) {
        self.segs.retain(|_, s| !(s.addr >= range.start && s.addr + s.last.len() as u64 <= range.end));
        self.ignored.push(range);
    }

    pub fn len(&self) -> usize {
        self.segs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    /// Remove and return every segment.
    pub fn take(&mut self) -> Vec<Segment> {
        std::mem::take(&mut self.segs).into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_write_keeps_original_later_writes_update_last() {
        let mut j = Journal::default();
        assert!(j.needs_original(100, 4));
        j.record(100, Some(&[1, 2, 3, 4]), &[9, 9, 9, 9]);
        assert!(!j.needs_original(100, 4));
        assert!(!j.needs_original(101, 2));
        j.record(101, None, &[7, 7]);
        let s = j.take();
        assert_eq!(s, vec![Segment { addr: 100, original: vec![1, 2, 3, 4], last: vec![9, 7, 7, 9] }]);
    }

    #[test]
    fn overlapping_writes_merge_adjacent_stay_apart() {
        let mut j = Journal::default();
        j.record(100, Some(&[1, 2]), &[5, 5]);
        j.record(102, Some(&[3, 4]), &[6, 6]); // adjacent: separate value
        assert_eq!(j.len(), 2);
        j.record(101, Some(&[5, 5]), &[8, 8]); // overlaps both: merged, originals preserved
        let s = j.take();
        assert_eq!(s, vec![Segment { addr: 100, original: vec![1, 2, 3, 4], last: vec![5, 8, 8, 6] }]);
    }

    #[test]
    fn write_larger_than_existing_segment() {
        let mut j = Journal::default();
        j.record(104, Some(&[1]), &[2]);
        assert!(j.needs_original(100, 8));
        j.record(100, Some(&[0, 0, 0, 0, 2, 0, 0, 0]), &[9; 8]);
        let s = j.take();
        assert_eq!(s, vec![Segment { addr: 100, original: vec![0, 0, 0, 0, 1, 0, 0, 0], last: vec![9; 8] }]);
    }

    #[test]
    fn ignored_ranges() {
        let mut j = Journal::default();
        j.record(0x1000, Some(&[1]), &[2]);
        j.ignore(0x1000..0x2000);
        assert!(j.is_empty());
        assert!(!j.needs_original(0x1800, 8));
        j.record(0x1800, Some(&[0; 8]), &[1; 8]);
        assert!(j.is_empty());
    }
}
