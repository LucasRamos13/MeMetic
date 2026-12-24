//! Byte buffers for scan snapshots: in RAM, or spilled to an unlinked
//! memory-mapped file so huge "unknown value" snapshots cannot exhaust RAM.

use memmap2::MmapMut;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

/// Where to spill and when.
#[derive(Debug, Clone)]
pub struct Spill {
    /// Directory on a real disk (not tmpfs, or spilling gains nothing).
    pub dir: PathBuf,
    /// Spill when the planned snapshot is larger than this many bytes.
    pub budget: usize,
}

pub enum Buf {
    Mem(Vec<u8>),
    /// Backed by an already-unlinked temp file; pages are written back by the
    /// kernel under memory pressure and the file disappears on drop.
    Map(MmapMut),
}

impl Buf {
    /// Move `data` into a file-backed mapping in `dir`. Falls back to RAM on error.
    pub fn spill(data: Vec<u8>, dir: &Path) -> Buf {
        match Self::try_map(data.len(), dir) {
            Ok(mut m) => {
                m.copy_from_slice(&data);
                Buf::Map(m)
            }
            Err(_) => Buf::Mem(data),
        }
    }

    fn try_map(len: usize, dir: &Path) -> std::io::Result<MmapMut> {
        std::fs::create_dir_all(dir)?;
        let f = tempfile::tempfile_in(dir)?;
        f.set_len(len as u64)?;
        // SAFETY: the file is private to us (unlinked temp file) and lives as long as the mapping.
        unsafe { MmapMut::map_mut(&f) }
    }

    pub fn ram_bytes(&self) -> usize {
        match self {
            Buf::Mem(v) => v.capacity(),
            Buf::Map(_) => 0,
        }
    }

    pub fn disk_bytes(&self) -> usize {
        match self {
            Buf::Mem(_) => 0,
            Buf::Map(m) => m.len(),
        }
    }
}

impl Deref for Buf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Buf::Mem(v) => v,
            Buf::Map(m) => m,
        }
    }
}

impl DerefMut for Buf {
    fn deref_mut(&mut self) -> &mut [u8] {
        match self {
            Buf::Mem(v) => v,
            Buf::Map(m) => m,
        }
    }
}
