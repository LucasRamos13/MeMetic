use crate::{elf, pe};
use memetic_core::{Address, ProcessMemory, Region, RegionKind};
use std::path::{Path, PathBuf};

/// PE images are always mapped at 64 KiB-aligned bases.
const PE_ALIGN: u64 = 0x10000;

#[derive(Debug, Clone, PartialEq)]
pub enum ModuleFormat {
    Elf,
    Pe(pe::PeInfo),
}

/// A loaded executable image (native `.so`/exe, or a Windows `.exe`/`.dll` under Wine).
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    /// File name (`libc.so.6`, `Game.exe`, `UnityPlayer.dll`).
    pub name: String,
    /// Backing file, when the image is file-mapped.
    pub path: Option<PathBuf>,
    pub base: Address,
    pub size: u64,
    pub format: ModuleFormat,
}

impl Module {
    pub fn end(&self) -> Address {
        self.base + self.size
    }
    pub fn contains(&self, addr: Address) -> bool {
        (self.base..self.end()).contains(&addr)
    }
    pub fn pe(&self) -> Option<&pe::PeInfo> {
        match &self.format {
            ModuleFormat::Pe(i) => Some(i),
            ModuleFormat::Elf => None,
        }
    }
}

fn real_file(r: &Region) -> Option<&Path> {
    // memfd mappings (e.g. "/memfd:wine-mapping (deleted)") are not real modules.
    r.file().filter(|p| !p.to_string_lossy().starts_with("/memfd:"))
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Find every loaded module.
///
/// `main_exe` is the process' own image name as Windows sees it (`Game.exe`,
/// usually the basename of argv[0] for Wine processes). It names the main PE
/// image when Wine had to load it into anonymous memory, which happens for
/// most real games (MSVC's default FileAlignment of 0x200 prevents mmap).
pub fn enumerate_modules<M: ProcessMemory>(mem: &M, regions: &[Region], main_exe: Option<&str>) -> Vec<Module> {
    let mut out: Vec<Module> = Vec::new();
    let mut covered_until = 0u64;
    let mut head = vec![0u8; 0x1000];

    for r in regions {
        if r.start < covered_until || !r.perms.read {
            continue;
        }
        let file = real_file(r);
        let file_head = file.is_some() && r.offset == 0;
        let anon_candidate = matches!(r.kind, RegionKind::Anonymous) && r.start % PE_ALIGN == 0;
        if !file_head && !anon_candidate {
            continue;
        }
        let n = match mem.read_partial(r.start, &mut head) {
            Ok(n) if n >= 0x40 => n,
            _ => continue,
        };
        let head = &head[..n];

        if let Some(info) = pe::parse_headers(head) {
            let name = match file {
                Some(p) => file_name(p),
                None if !info.is_dll() && main_exe.is_some() => main_exe.unwrap().to_owned(),
                None => pe::export_name(mem, r.start, &info).unwrap_or_else(|| format!("pe_{:x}", r.start)),
            };
            let size = (info.size_of_image as u64).next_multiple_of(0x1000);
            covered_until = r.start + size;
            out.push(Module {
                name,
                path: file.map(Path::to_path_buf),
                base: r.start,
                size,
                format: ModuleFormat::Pe(info),
            });
        } else if let (Some(path), true) = (file, file_head && elf::looks_like_elf(head)) {
            let size = elf::image_size(mem, r.start, head).unwrap_or_else(|| {
                // Fallback: contiguous span of mappings of the same file.
                regions
                    .iter()
                    .skip_while(|o| o.start != r.start)
                    .take_while(|o| o.start == r.start || real_file(o) == Some(path))
                    .last()
                    .map_or(r.len(), |last| last.end - r.start)
            });
            out.push(Module { name: file_name(path), path: Some(path.to_path_buf()), base: r.start, size, format: ModuleFormat::Elf });
        }
    }
    out
}

/// Module containing `addr`.
pub fn find_module(modules: &[Module], addr: Address) -> Option<&Module> {
    modules.iter().find(|m| m.contains(addr))
}

/// Parse `name+0xOFF` / `"name with spaces"+OFF` (offset in hex; `0x` optional).
pub fn parse_module_offset(s: &str) -> Option<(&str, u64)> {
    let (name, off) = s.rsplit_once('+')?;
    let name = name.trim().trim_matches('"');
    let off = off.trim();
    let off = off.strip_prefix("0x").or_else(|| off.strip_prefix("0X")).unwrap_or(off);
    Some((name, u64::from_str_radix(off, 16).ok()?))
}

/// Resolve `module+offset`. Names compare case-insensitively (Windows semantics);
/// when a name is loaded more than once, the first mapping wins.
pub fn resolve_module_offset(modules: &[Module], s: &str) -> Option<Address> {
    let (name, off) = parse_module_offset(s)?;
    let m = modules.iter().find(|m| m.name.eq_ignore_ascii_case(name))?;
    Some(m.base + off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pe::testpe;
    use memetic_core::{Error, Perms, Pid};

    struct Mem(Vec<(Address, Vec<u8>)>);
    impl ProcessMemory for Mem {
        fn pid(&self) -> Pid {
            1
        }
        fn regions(&self) -> memetic_core::Result<Vec<Region>> {
            unimplemented!()
        }
        fn read(&self, addr: Address, buf: &mut [u8]) -> memetic_core::Result<()> {
            match self.read_partial(addr, buf)? {
                n if n == buf.len() => Ok(()),
                done => Err(Error::Partial { addr, len: buf.len(), done }),
            }
        }
        fn read_partial(&self, addr: Address, buf: &mut [u8]) -> memetic_core::Result<usize> {
            for (b, d) in &self.0 {
                if addr >= *b && addr < b + d.len() as u64 {
                    let off = (addr - b) as usize;
                    let n = buf.len().min(d.len() - off);
                    buf[..n].copy_from_slice(&d[off..off + n]);
                    return Ok(n);
                }
            }
            Err(Error::Unreadable { addr, len: buf.len() })
        }
        fn write(&self, _: Address, _: &[u8]) -> memetic_core::Result<()> {
            unimplemented!()
        }
    }

    fn region(start: Address, len: u64, kind: RegionKind, offset: u64) -> Region {
        Region { start, end: start + len, perms: Perms { read: true, write: false, exec: false, shared: false }, offset, kind }
    }

    #[test]
    fn finds_anonymous_and_file_backed_pe() {
        let exe = testpe::build(0x3000, false, None, &[]);
        let dll = testpe::build(0x3000, true, Some("UnityPlayer.dll"), &[("UnityMain", 0x1000)]);
        let wine_dll = testpe::build(0x3000, true, Some("KERNEL32.dll"), &[]);
        let mem = Mem(vec![(0x140000000, exe.bytes), (0x180000000, dll.bytes), (0x6f0000000000, wine_dll.bytes)]);
        let regions = vec![
            region(0x140000000, 0x1000, RegionKind::Anonymous, 0),
            region(0x140001000, 0x2000, RegionKind::Anonymous, 0),
            region(0x180000000, 0x3000, RegionKind::Anonymous, 0),
            region(0x6f0000000000, 0x3000, RegionKind::File("/usr/lib/wine/x86_64-windows/kernel32.dll".into()), 0),
        ];
        let mods = enumerate_modules(&mem, &regions, Some("Game.exe"));
        let names: Vec<_> = mods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Game.exe", "UnityPlayer.dll", "kernel32.dll"]);
        assert_eq!(mods[0].size, 0x3000);
        assert!(mods[2].path.is_some());

        assert_eq!(resolve_module_offset(&mods, "game.exe+0x1234"), Some(0x140001234));
        assert_eq!(resolve_module_offset(&mods, "UnityPlayer.dll+10"), Some(0x180000010));
        assert_eq!(find_module(&mods, 0x180002fff).unwrap().name, "UnityPlayer.dll");
        assert!(find_module(&mods, 0x180003000).is_none());
    }

    #[test]
    fn parses_module_offsets() {
        assert_eq!(parse_module_offset("a.exe+0x10"), Some(("a.exe", 0x10)));
        assert_eq!(parse_module_offset("\"My Game.exe\"+1F"), Some(("My Game.exe", 0x1f)));
        assert_eq!(parse_module_offset("nooffset"), None);
    }
}
