//! Just enough ELF to size a loaded image from its program headers.

use memetic_core::{Address, ProcessMemory};

pub fn looks_like_elf(b: &[u8]) -> bool {
    b.starts_with(b"\x7fELF")
}

/// Size in memory of the image mapped at `base`: span of its PT_LOAD segments,
/// including .bss (which /proc/pid/maps shows as an anonymous region).
pub fn image_size<M: ProcessMemory>(mem: &M, base: Address, head: &[u8]) -> Option<u64> {
    const PT_LOAD: u32 = 1;
    if !looks_like_elf(head) || head.get(4) != Some(&2) {
        return None; // only ELF64 for now
    }
    let rd16 = |o: usize| head.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let phoff = u64::from_le_bytes(head.get(0x20..0x28)?.try_into().ok()?);
    let phentsize = rd16(0x36)? as usize;
    let phnum = rd16(0x38)? as usize;
    if phentsize < 0x38 || phnum == 0 || phnum > 256 {
        return None;
    }
    let mut ph = vec![0u8; phentsize * phnum];
    mem.read(base + phoff, &mut ph).ok()?;
    let (mut lo, mut hi) = (u64::MAX, 0u64);
    for e in ph.chunks_exact(phentsize) {
        let p_type = u32::from_le_bytes(e[0..4].try_into().ok()?);
        if p_type != PT_LOAD {
            continue;
        }
        let vaddr = u64::from_le_bytes(e[0x10..0x18].try_into().ok()?);
        let memsz = u64::from_le_bytes(e[0x28..0x30].try_into().ok()?);
        lo = lo.min(vaddr & !0xfff);
        hi = hi.max(vaddr + memsz);
    }
    (hi > lo).then(|| (hi - lo).next_multiple_of(0x1000))
}
