//! Minimal PE (Portable Executable) parser that works on *loaded images*:
//! headers are read from process memory and every RVA is an offset from the
//! module base. Covers what a memory tool needs: size, sections, exports.

use memetic_core::{Address, ProcessMemory};

pub const IMAGE_FILE_DLL: u16 = 0x2000;
pub const MACHINE_I386: u16 = 0x14c;
pub const MACHINE_AMD64: u16 = 0x8664;
pub const MACHINE_ARM64: u16 = 0xaa64;

const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const SCN_MEM_READ: u32 = 0x4000_0000;
const SCN_MEM_WRITE: u32 = 0x8000_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub rva: u32,
    pub virtual_size: u32,
    pub characteristics: u32,
}

impl Section {
    pub fn is_exec(&self) -> bool {
        self.characteristics & SCN_MEM_EXECUTE != 0
    }
    pub fn is_write(&self) -> bool {
        self.characteristics & SCN_MEM_WRITE != 0
    }
    pub fn is_read(&self) -> bool {
        self.characteristics & SCN_MEM_READ != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeInfo {
    pub machine: u16,
    pub is_64: bool,
    pub characteristics: u16,
    pub timestamp: u32,
    pub entry_rva: u32,
    /// Preferred base from the header (the actual base may differ after relocation).
    pub image_base: u64,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub file_alignment: u32,
    pub checksum: u32,
    pub sections: Vec<Section>,
    /// (rva, size) of the export directory, if present.
    pub export_dir: Option<(u32, u32)>,
}

impl PeInfo {
    pub fn is_dll(&self) -> bool {
        self.characteristics & IMAGE_FILE_DLL != 0
    }

    pub fn section_for_rva(&self, rva: u32) -> Option<&Section> {
        self.sections.iter().find(|s| rva >= s.rva && rva < s.rva + s.virtual_size.max(1))
    }
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

/// Quick check for an `MZ` + `PE\0\0` header.
pub fn looks_like_pe(b: &[u8]) -> bool {
    parse_headers(b).is_some()
}

/// Parse DOS/NT/section headers from the start of a loaded image.
pub fn parse_headers(b: &[u8]) -> Option<PeInfo> {
    if b.get(0..2)? != b"MZ" {
        return None;
    }
    let nt = u32_at(b, 0x3c)? as usize;
    if !(0x40..=0x1000).contains(&nt) || b.get(nt..nt + 4)? != b"PE\0\0" {
        return None;
    }
    let coff = nt + 4;
    let machine = u16_at(b, coff)?;
    let nsections = u16_at(b, coff + 2)? as usize;
    let timestamp = u32_at(b, coff + 4)?;
    let opt_size = u16_at(b, coff + 16)? as usize;
    let characteristics = u16_at(b, coff + 18)?;
    let opt = coff + 20;
    let magic = u16_at(b, opt)?;
    let is_64 = match magic {
        0x20b => true,
        0x10b => false,
        _ => return None,
    };
    let entry_rva = u32_at(b, opt + 16)?;
    let image_base = if is_64 { u64_at(b, opt + 24)? } else { u32_at(b, opt + 28)? as u64 };
    let file_alignment = u32_at(b, opt + 36)?;
    let size_of_image = u32_at(b, opt + 56)?;
    let size_of_headers = u32_at(b, opt + 60)?;
    let checksum = u32_at(b, opt + 64)?;
    let (ndirs_off, dirs_off) = if is_64 { (opt + 108, opt + 112) } else { (opt + 92, opt + 96) };
    let ndirs = u32_at(b, ndirs_off)?;
    let export_dir = if ndirs >= 1 {
        let rva = u32_at(b, dirs_off)?;
        let size = u32_at(b, dirs_off + 4)?;
        (rva != 0 && size != 0).then_some((rva, size))
    } else {
        None
    };
    if size_of_image == 0 || nsections > 96 {
        return None;
    }

    let mut sections = Vec::with_capacity(nsections);
    let sec = opt + opt_size;
    for i in 0..nsections {
        let s = sec + i * 40;
        let raw = b.get(s..s + 8)?;
        let name_len = raw.iter().position(|&c| c == 0).unwrap_or(8);
        sections.push(Section {
            name: String::from_utf8_lossy(&raw[..name_len]).into_owned(),
            virtual_size: u32_at(b, s + 8)?,
            rva: u32_at(b, s + 12)?,
            characteristics: u32_at(b, s + 36)?,
        });
    }

    Some(PeInfo {
        machine,
        is_64,
        characteristics,
        timestamp,
        entry_rva,
        image_base,
        size_of_image,
        size_of_headers,
        file_alignment,
        checksum,
        sections,
        export_dir,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: Option<String>,
    pub ordinal: u32,
    pub rva: u32,
    /// `"OTHERDLL.Function"` when the export is forwarded (then `rva` points at the string).
    pub forwarder: Option<String>,
}

/// Read a NUL-terminated ASCII string at `addr` (max `max` bytes).
fn read_cstr<M: ProcessMemory>(mem: &M, addr: Address, max: usize) -> Option<String> {
    let mut buf = vec![0u8; max];
    let n = mem.read_partial(addr, &mut buf).ok()?;
    let end = buf[..n].iter().position(|&c| c == 0)?;
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

/// The DLL name recorded in the export directory (e.g. `"UnityPlayer.dll"`).
pub fn export_name<M: ProcessMemory>(mem: &M, base: Address, info: &PeInfo) -> Option<String> {
    let (rva, _) = info.export_dir?;
    let mut dir = [0u8; 40];
    mem.read(base + rva as u64, &mut dir).ok()?;
    let name_rva = u32_at(&dir, 12)?;
    let name = read_cstr(mem, base + name_rva as u64, 256)?;
    (!name.is_empty()).then_some(name)
}

/// Read the full export table of a loaded module.
pub fn read_exports<M: ProcessMemory>(mem: &M, base: Address, info: &PeInfo) -> Vec<Export> {
    let Some((dir_rva, dir_size)) = info.export_dir else { return Vec::new() };
    let mut dir = [0u8; 40];
    if mem.read(base + dir_rva as u64, &mut dir).is_err() {
        return Vec::new();
    }
    let (Some(ord_base), Some(nfuncs), Some(nnames), Some(funcs), Some(names), Some(ords)) = (
        u32_at(&dir, 16),
        u32_at(&dir, 20),
        u32_at(&dir, 24),
        u32_at(&dir, 28),
        u32_at(&dir, 32),
        u32_at(&dir, 36),
    ) else {
        return Vec::new();
    };
    // Sanity limits against garbage headers.
    if nfuncs > 1 << 16 || nnames > nfuncs {
        return Vec::new();
    }
    let read_u32s = |rva: u32, n: u32| -> Vec<u32> {
        let mut raw = vec![0u8; n as usize * 4];
        if mem.read(base + rva as u64, &mut raw).is_err() {
            return Vec::new();
        }
        raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
    };
    let func_rvas = read_u32s(funcs, nfuncs);
    let name_rvas = read_u32s(names, nnames);
    let mut ord_raw = vec![0u8; nnames as usize * 2];
    if func_rvas.len() != nfuncs as usize || mem.read(base + ords as u64, &mut ord_raw).is_err() {
        return Vec::new();
    }
    let name_ords: Vec<u16> = ord_raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();

    let mut names_by_index: Vec<Option<String>> = vec![None; nfuncs as usize];
    for (name_rva, &idx) in name_rvas.iter().zip(&name_ords) {
        if let Some(slot) = names_by_index.get_mut(idx as usize) {
            *slot = read_cstr(mem, base + *name_rva as u64, 512);
        }
    }

    func_rvas
        .iter()
        .enumerate()
        .filter(|(_, rva)| **rva != 0)
        .map(|(i, &rva)| {
            let forwarded = rva >= dir_rva && rva < dir_rva + dir_size;
            Export {
                name: names_by_index[i].take(),
                ordinal: ord_base + i as u32,
                rva,
                forwarder: forwarded.then(|| read_cstr(mem, base + rva as u64, 512)).flatten(),
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod testpe {
    //! Builder for synthetic in-memory PE images used by unit tests.

    pub struct Image {
        pub bytes: Vec<u8>,
    }

    /// A PE32+ image of `size` bytes with one .text section and, if `dll_name`
    /// is given, an export directory exporting `exports` (name, rva).
    pub fn build(size: usize, dll: bool, dll_name: Option<&str>, exports: &[(&str, u32)]) -> Image {
        let mut b = vec![0u8; size];
        b[0..2].copy_from_slice(b"MZ");
        let nt = 0x80usize;
        b[0x3c..0x40].copy_from_slice(&(nt as u32).to_le_bytes());
        b[nt..nt + 4].copy_from_slice(b"PE\0\0");
        let coff = nt + 4;
        let put16 = |b: &mut Vec<u8>, o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let put32 = |b: &mut Vec<u8>, o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put16(&mut b, coff, super::MACHINE_AMD64);
        put16(&mut b, coff + 2, 1);
        put16(&mut b, coff + 16, 240);
        put16(&mut b, coff + 18, if dll { super::IMAGE_FILE_DLL | 0x22 } else { 0x22 });
        let opt = coff + 20;
        put16(&mut b, opt, 0x20b);
        put32(&mut b, opt + 16, 0x1000);
        b[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
        put32(&mut b, opt + 36, 0x200);
        put32(&mut b, opt + 56, size as u32);
        put32(&mut b, opt + 60, 0x400);
        put32(&mut b, opt + 108, 16);
        let sec = opt + 240;
        b[sec..sec + 5].copy_from_slice(b".text");
        put32(&mut b, sec + 8, 0x1000);
        put32(&mut b, sec + 12, 0x1000);
        put32(&mut b, sec + 36, 0x6000_0020);

        if let Some(name) = dll_name {
            // Export directory at 0x2000, tables after it, strings at 0x2400+.
            let dir = 0x2000usize;
            let n = exports.len() as u32;
            let funcs = 0x2100u32;
            let names = 0x2200u32;
            let ords = 0x2300u32;
            let mut strs = 0x2400usize;
            let mut put_str = |b: &mut Vec<u8>, s: &str| -> u32 {
                let at = strs;
                b[at..at + s.len()].copy_from_slice(s.as_bytes());
                strs += s.len() + 1;
                at as u32
            };
            let name_rva = put_str(&mut b, name);
            put32(&mut b, dir + 12, name_rva);
            put32(&mut b, dir + 16, 1);
            put32(&mut b, dir + 20, n);
            put32(&mut b, dir + 24, n);
            put32(&mut b, dir + 28, funcs);
            put32(&mut b, dir + 32, names);
            put32(&mut b, dir + 36, ords);
            for (i, (ename, rva)) in exports.iter().enumerate() {
                put32(&mut b, funcs as usize + i * 4, *rva);
                let r = put_str(&mut b, ename);
                put32(&mut b, names as usize + i * 4, r);
                put16(&mut b, ords as usize + i * 2, i as u16);
            }
            put32(&mut b, opt + 112, dir as u32);
            put32(&mut b, opt + 116, 0x600);
        }
        Image { bytes: b }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_headers() {
        let img = testpe::build(0x3000, true, Some("test.dll"), &[("Foo", 0x1010)]);
        let info = parse_headers(&img.bytes).unwrap();
        assert!(info.is_64 && info.is_dll());
        assert_eq!(info.machine, MACHINE_AMD64);
        assert_eq!(info.size_of_image, 0x3000);
        assert_eq!(info.image_base, 0x1_4000_0000);
        assert_eq!(info.sections.len(), 1);
        assert_eq!(info.sections[0].name, ".text");
        assert!(info.sections[0].is_exec());
        assert_eq!(info.section_for_rva(0x1500).unwrap().name, ".text");
        assert_eq!(info.export_dir, Some((0x2000, 0x600)));
    }

    #[test]
    fn rejects_non_pe() {
        assert!(!looks_like_pe(b"\x7fELF\x02\x01\x01"));
        assert!(!looks_like_pe(&[0u8; 0x200]));
        let mut fake = vec![0u8; 0x200];
        fake[0..2].copy_from_slice(b"MZ");
        fake[0x3c] = 0x80;
        assert!(!looks_like_pe(&fake), "MZ without PE signature");
    }

    #[test]
    fn parses_real_wine_dll_if_present() {
        // Wine's builtin DLLs are real PE files; use one when available.
        let Ok(bytes) = std::fs::read("/usr/lib/wine/x86_64-windows/kernel32.dll") else { return };
        let info = parse_headers(&bytes).unwrap();
        assert!(info.is_64 && info.is_dll());
        assert!(info.sections.iter().any(|s| s.name == ".text"));
        assert!(info.export_dir.is_some());
    }
}
