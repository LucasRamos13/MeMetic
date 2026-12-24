//! "What changes this value?": hardware watchpoint on an address, the
//! instructions that wrote/read it with hit counts, and disabling one (NOP).
//! Patches go through the write journal, so "undo all changes" restores them.

use super::{Engine, EngineResult};
use crate::protocol::{Data, Reply, WatchRow, WatchView};
use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, IntelFormatter, OpKind};
use memetic_core::{Address, ProcessMemory};
use memetic_os_linux::watch::{Watch, WatchKind};
use std::collections::HashMap;

#[derive(Clone)]
struct Insn {
    start: Address,
    len: usize,
    text: String,
}

pub(super) struct WatchState {
    watch: Watch,
    label: String,
    kind: WatchKind,
    /// Instruction start → hits.
    hits: HashMap<Address, u64>,
    /// IP after the instruction → decoded instruction (cache).
    insns: HashMap<Address, Option<Insn>>,
    order: Vec<Address>,
}

/// Disabled instructions: start → original bytes (kept across watch sessions).
#[derive(Default)]
pub(super) struct Patches(HashMap<Address, Vec<u8>>);

/// The instruction that ends right before `ip` (a debug trap reports the next IP).
/// x86 decoding self-synchronises: decode from several earlier offsets and keep
/// the instruction most decodings agree ends exactly at `ip`, preferring ones that touch memory.
fn instruction_before(bytes: &[u8], base: Address, ip: Address, bitness: u32) -> Option<(Address, usize)> {
    let mut votes: HashMap<(Address, usize), (u32, bool)> = HashMap::new();
    for skip in 0..bytes.len() {
        let start = base + skip as u64;
        let mut d = Decoder::with_ip(bitness, &bytes[skip..], start, DecoderOptions::NONE);
        let mut ins = Instruction::default();
        let mut chain = 0;
        while d.can_decode() {
            d.decode_out(&mut ins);
            if ins.is_invalid() {
                break;
            }
            chain += 1;
            if ins.next_ip() == ip {
                // Longer decode chains have synchronised better: they weigh more.
                let mem = (0..ins.op_count()).any(|i| ins.op_kind(i) == OpKind::Memory) || ins.is_stack_instruction();
                let v = votes.entry((ins.ip(), ins.len())).or_insert((0, mem));
                v.0 += chain;
            }
            if ins.next_ip() >= ip {
                break;
            }
        }
    }
    votes.into_iter().max_by_key(|((start, _), (n, mem))| (*mem, *n, std::cmp::Reverse(*start))).map(|(k, _)| k)
}

fn format(bytes: &[u8], start: Address, bitness: u32) -> String {
    let mut d = Decoder::with_ip(bitness, bytes, start, DecoderOptions::NONE);
    let ins = d.decode();
    let mut out = String::new();
    IntelFormatter::new().format(&ins, &mut out);
    out
}

impl Engine {
    fn bitness(&self) -> u32 {
        if self.ptr_size == 4 { 32 } else { 64 }
    }

    pub(super) fn watch_start(&mut self, addr: &str, ty: &str, access: bool) -> EngineResult {
        let target = self.resolve(&self.parse_target(addr)?)?;
        let size = crate::parse::parse_type(ty)?.size().clamp(1, 8) as u64;
        // Largest power-of-two length ≤ size that the address is aligned to.
        let mut len = size.next_power_of_two().min(8);
        if len > size {
            len /= 2;
        }
        while len > 1 && !target.is_multiple_of(len) {
            len /= 2;
        }
        let pid = self.proc()?.pid();
        self.watch = None;
        let kind = if access { WatchKind::Access } else { WatchKind::Write };
        let watch = Watch::start(pid, target, len, kind).map_err(|e| e.to_string())?;
        let label = match self.describe(target) {
            d if d.contains('+') => d,
            d => format!("{target:X} {d}"),
        };
        let threads = watch.threads();
        self.watch = Some(WatchState { watch, label, kind, hits: HashMap::new(), insns: HashMap::new(), order: Vec::new() });
        let mut r = self.watch_view()?;
        r.messages.push(format!(
            "watching {} ({len} bytes, {threads} threads): now change the value in the game",
            self.describe(target)
        ));
        Ok(r)
    }

    pub(super) fn watch_stop(&mut self) -> EngineResult {
        Ok(Reply::msg(if self.watch.take().is_some() { "watch stopped" } else { "no watch running" }))
    }

    fn watch_collect(&mut self) {
        let bitness = self.bitness();
        let Some(proc) = self.proc.clone() else { return };
        let Some(w) = self.watch.as_mut() else { return };
        for ip in w.watch.poll() {
            let insn = w
                .insns
                .entry(ip)
                .or_insert_with(|| {
                    let back = 15 * 2;
                    let base = ip.saturating_sub(back);
                    let mut b = vec![0u8; back as usize];
                    proc.read(base, &mut b).ok()?;
                    let (start, len) = instruction_before(&b, base, ip, bitness)?;
                    let off = (start - base) as usize;
                    Some(Insn { start, len, text: format(&b[off..off + len], start, bitness) })
                })
                .clone();
            let start = insn.map_or(ip, |i| i.start);
            let n = w.hits.entry(start).or_insert(0);
            if *n == 0 {
                w.order.push(start);
            }
            *n += 1;
        }
    }

    pub(super) fn watch_view(&mut self) -> EngineResult {
        self.watch_collect();
        let Some(w) = &self.watch else {
            return Ok(Reply::data(Data::Watch(WatchView::default())));
        };
        let by_start: HashMap<Address, Insn> = w.insns.values().flatten().map(|i| (i.start, i.clone())).collect();
        let rows = w
            .order
            .iter()
            .map(|&a| {
                let i = by_start.get(&a);
                WatchRow {
                    address: a,
                    location: self.describe(a),
                    count: w.hits[&a],
                    instruction: i.map_or_else(|| "?".into(), |i| i.text.clone()),
                    length: i.map_or(0, |i| i.len),
                    disabled: self.patches.0.contains_key(&a),
                }
            })
            .collect();
        Ok(Reply::data(Data::Watch(WatchView {
            active: true,
            target: w.watch.address(),
            location: w.label.clone(),
            writes_only: w.kind == WatchKind::Write,
            rows,
        })))
    }

    /// Replace an instruction with NOPs (`disable`) or put the original bytes back.
    pub(super) fn watch_patch(&mut self, address: Address, disable: bool) -> EngineResult {
        let proc = self.proc()?.clone();
        if disable {
            if self.patches.0.contains_key(&address) {
                return Err("already disabled".into());
            }
            let len = self
                .watch
                .as_ref()
                .and_then(|w| w.insns.values().flatten().find(|i| i.start == address).map(|i| i.len))
                .ok_or("unknown instruction (watch it first)")?;
            let mut orig = vec![0u8; len];
            proc.read(address, &mut orig).map_err(|e| e.to_string())?;
            proc.write(address, &vec![0x90; len]).map_err(|e| e.to_string())?;
            self.patches.0.insert(address, orig);
            let mut r = self.watch_view()?;
            r.messages.push(format!("instruction at {} disabled ({len} bytes → NOP)", self.describe(address)));
            Ok(r)
        } else {
            let orig = self.patches.0.remove(&address).ok_or("not disabled")?;
            proc.write(address, &orig).map_err(|e| e.to_string())?;
            let mut r = self.watch_view()?;
            r.messages.push(format!("instruction at {} restored", self.describe(address)));
            Ok(r)
        }
    }

    pub(super) fn patches_forget(&mut self) {
        self.patches.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_instruction_before_ip() {
        // mov eax, 1 ; nop dword [rax+0x4954454D] (marker) ; sub [rdi], esi ; ret
        let code = [0xB8, 1, 0, 0, 0, 0x0F, 0x1F, 0x80, 0x4D, 0x45, 0x54, 0x49, 0x29, 0x37, 0xC3];
        let base = 0x1000;
        let ip = base + 14; // after `sub [rdi], esi`
        assert_eq!(instruction_before(&code[..14], base, ip, 64), Some((base + 12, 2)));
        assert_eq!(format(&code[12..14], base + 12, 64), "sub [rdi],esi");
    }
}
