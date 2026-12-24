//! OS-independent building blocks for MeMetic.
//!
//! Backends (`memetic-os-linux`, `memetic-os-windows`) implement [`ProcessMemory`];
//! everything above them (scanner, tables, scripting) only talks to this crate.

pub mod journal;

use std::fmt;
use std::path::PathBuf;

/// Virtual address inside the target process.
pub type Address = u64;

/// Process identifier.
pub type Pid = u32;

pub use journal::{Journal, Segment};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("process {0} not found")]
    ProcessNotFound(Pid),
    #[error("permission denied accessing process {pid}: {hint}")]
    PermissionDenied { pid: Pid, hint: &'static str },
    #[error("memory at {addr:#x} (len {len}) is not accessible")]
    Unreadable { addr: Address, len: usize },
    #[error("partial transfer at {addr:#x}: {done}/{len} bytes")]
    Partial { addr: Address, len: usize, done: usize },
    #[error("parse error: {0}")]
    Parse(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Page protection of a memory region.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Perms {
    pub read: bool,
    pub write: bool,
    pub exec: bool,
    /// Shared mapping (`s` in /proc/pid/maps, `MEM_MAPPED` on Windows).
    pub shared: bool,
}

impl fmt::Debug for Perms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for Perms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let c = |b, ch| if b { ch } else { '-' };
        write!(
            f,
            "{}{}{}{}",
            c(self.read, 'r'),
            c(self.write, 'w'),
            c(self.exec, 'x'),
            if self.shared { 's' } else { 'p' }
        )
    }
}

/// What a region is backed by. Used to filter noise out of scans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionKind {
    /// Anonymous memory (heap allocations, Wine/Proton heaps, JIT, ...).
    Anonymous,
    /// The `[heap]` brk area.
    Heap,
    /// A thread stack (`[stack]` or `[stack:tid]`).
    Stack,
    /// Kernel-provided special mapping (`[vdso]`, `[vvar]`, `[vsyscall]`).
    Special(String),
    /// Mapped file (executable, shared library, PE loaded by Wine, data file).
    File(PathBuf),
}

/// One contiguous mapping of the target's address space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub start: Address,
    pub end: Address,
    pub perms: Perms,
    /// Offset into the backing file (0 for anonymous mappings).
    pub offset: u64,
    pub kind: RegionKind,
}

impl Region {
    pub fn len(&self) -> u64 {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    pub fn contains(&self, addr: Address) -> bool {
        (self.start..self.end).contains(&addr)
    }

    pub fn file(&self) -> Option<&std::path::Path> {
        match &self.kind {
            RegionKind::File(p) => Some(p),
            _ => None,
        }
    }
}

/// Basic information about a running process.
#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: Pid,
    /// Short name (`comm` on Linux; for Wine processes this is usually the .exe name).
    pub name: String,
    pub cmdline: Vec<String>,
    pub exe: Option<PathBuf>,
}

/// Read/write access to another process' memory.
pub trait ProcessMemory {
    fn pid(&self) -> Pid;

    /// Current memory map of the process.
    fn regions(&self) -> Result<Vec<Region>>;

    /// Read exactly `buf.len()` bytes at `addr`.
    fn read(&self, addr: Address, buf: &mut [u8]) -> Result<()>;

    /// Read as many bytes as possible starting at `addr` (stopping at the first
    /// unreadable page) and return how many were read. Used by the scanner.
    fn read_partial(&self, addr: Address, buf: &mut [u8]) -> Result<usize> {
        self.read(addr, buf).map(|()| buf.len())
    }

    /// Write `data` at `addr`. Implementations should succeed on read-only pages
    /// when the OS allows it (code patching).
    fn write(&self, addr: Address, data: &[u8]) -> Result<()>;

    fn read_pod<T: Pod>(&self, addr: Address) -> Result<T>
    where
        Self: Sized,
    {
        let mut v = T::zeroed();
        self.read(addr, v.as_bytes_mut())?;
        Ok(v)
    }

    fn write_pod<T: Pod>(&self, addr: Address, value: &T) -> Result<()>
    where
        Self: Sized,
    {
        self.write(addr, value.as_bytes())
    }
}

/// Plain-old-data values that can be read/written as raw bytes.
///
/// # Safety
/// Implementors must have no padding and accept every bit pattern.
pub unsafe trait Pod: Copy + 'static {
    fn zeroed() -> Self {
        // SAFETY: every bit pattern (including all zeros) is valid for Pod types.
        unsafe { std::mem::zeroed() }
    }
    fn as_bytes(&self) -> &[u8] {
        // SAFETY: Pod types have no padding.
        unsafe { std::slice::from_raw_parts((self as *const Self).cast(), size_of::<Self>()) }
    }
    fn as_bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: Pod types accept every bit pattern.
        unsafe { std::slice::from_raw_parts_mut((self as *mut Self).cast(), size_of::<Self>()) }
    }
}

macro_rules! impl_pod {
    ($($t:ty),*) => { $(unsafe impl Pod for $t {})* };
}
impl_pod!(u8, i8, u16, i16, u32, i32, u64, i64, u128, i128, f32, f64, usize, isize);
unsafe impl<T: Pod, const N: usize> Pod for [T; N] {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perms_display() {
        let p = Perms { read: true, write: false, exec: true, shared: false };
        assert_eq!(p.to_string(), "r-xp");
    }

    #[test]
    fn pod_roundtrip() {
        let x: f32 = 1.5;
        let mut y = f32::zeroed();
        y.as_bytes_mut().copy_from_slice(x.as_bytes());
        assert_eq!(x, y);
    }
}
