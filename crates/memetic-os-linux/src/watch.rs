//! Hardware watchpoints through `perf_event_open(PERF_TYPE_BREAKPOINT)`.
//!
//! The CPU's debug registers trap the instruction that writes (or reads) the
//! watched bytes; the kernel records the instruction pointer in a ring buffer
//! without stopping the game (no ptrace, nothing for Wine's exception handling
//! to trip over). Needs the same permission as reading the game's memory
//! (`kernel.perf_event_paranoid` ≤ 2 for user-space events).

use memetic_core::{Address, Error, Pid, Result};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const PERF_TYPE_BREAKPOINT: u32 = 5;
const HW_BREAKPOINT_R: u32 = 1;
const HW_BREAKPOINT_W: u32 = 2;
const PERF_SAMPLE_IP: u64 = 1;
const PERF_SAMPLE_TID: u64 = 2;
const PERF_RECORD_SAMPLE: u32 = 9;
const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 8;
/// attr flags: exclude_kernel (bit 5) | exclude_hv (bit 6).
const FLAGS: u64 = (1 << 5) | (1 << 6);
/// Ring buffer data pages (power of two).
const DATA_PAGES: usize = 16;

#[repr(C)]
#[derive(Default)]
struct PerfEventAttr {
    ty: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    bp_addr: u64,
    bp_len: u64,
    branch_sample_type: u64,
    sample_regs_user: u64,
    sample_stack_user: u32,
    clockid: i32,
    sample_regs_intr: u64,
    aux_watermark: u32,
    sample_max_stack: u16,
    reserved: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchKind {
    /// Instructions that write the bytes.
    Write,
    /// Instructions that read or write them.
    Access,
}

struct Ring {
    fd: OwnedFd,
    base: *mut u8,
    len: usize,
    page: usize,
}

// SAFETY: the mapping is owned by this struct and only touched through &mut self.
unsafe impl Send for Ring {}

impl Drop for Ring {
    fn drop(&mut self) {
        // SAFETY: base/len come from a successful mmap.
        unsafe { libc::munmap(self.base.cast(), self.len) };
    }
}

impl Ring {
    /// Drain the samples' instruction pointers.
    fn drain(&mut self, out: &mut Vec<u64>) {
        // SAFETY: the first page is the perf_event_mmap_page; data_head at 1024, data_tail at 1032.
        unsafe {
            let head_p = self.base.add(1024) as *const u64;
            let tail_p = self.base.add(1032) as *mut u64;
            let head = std::ptr::read_volatile(head_p);
            std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
            let mut tail = std::ptr::read_volatile(tail_p);
            let data = self.base.add(self.page);
            let size = (self.len - self.page) as u64;
            let read = |off: u64, buf: &mut [u8]| {
                for (i, b) in buf.iter_mut().enumerate() {
                    *b = *data.add(((off + i as u64) % size) as usize);
                }
            };
            while tail + 8 <= head {
                let mut h = [0u8; 8];
                read(tail, &mut h);
                let ty = u32::from_le_bytes(h[0..4].try_into().unwrap());
                let sz = u16::from_le_bytes(h[6..8].try_into().unwrap()) as u64;
                if sz < 8 {
                    tail = head;
                    break;
                }
                if ty == PERF_RECORD_SAMPLE && sz >= 16 {
                    let mut ip = [0u8; 8];
                    read(tail + 8, &mut ip);
                    out.push(u64::from_le_bytes(ip));
                }
                tail += sz;
            }
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            std::ptr::write_volatile(tail_p, tail);
        }
    }
}

/// An active watchpoint on every thread of a process.
pub struct Watch {
    pid: Pid,
    attr_addr: Address,
    attr_len: u64,
    kind: WatchKind,
    rings: HashMap<i32, Ring>,
}

fn open_event(tid: i32, addr: Address, len: u64, kind: WatchKind) -> std::io::Result<OwnedFd> {
    let attr = PerfEventAttr {
        ty: PERF_TYPE_BREAKPOINT,
        size: size_of::<PerfEventAttr>() as u32,
        sample_period: 1,
        sample_type: PERF_SAMPLE_IP | PERF_SAMPLE_TID,
        flags: FLAGS,
        bp_type: match kind {
            WatchKind::Write => HW_BREAKPOINT_W,
            WatchKind::Access => HW_BREAKPOINT_R | HW_BREAKPOINT_W,
        },
        bp_addr: addr,
        bp_len: len,
        ..Default::default()
    };
    // SAFETY: attr is a valid perf_event_attr of the declared size.
    let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &attr as *const PerfEventAttr, tid, -1, -1, PERF_FLAG_FD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a fresh fd returned by the kernel.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

fn map_ring(fd: OwnedFd) -> std::io::Result<Ring> {
    // SAFETY: sysconf has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    let len = page * (1 + DATA_PAGES);
    // SAFETY: mapping a perf fd as documented in perf_event_open(2).
    let base = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
    if base == libc::MAP_FAILED {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Ring { fd, base: base.cast(), len, page })
}

fn threads(pid: Pid) -> Vec<i32> {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .map(|rd| rd.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
        .unwrap_or_default()
}

impl Watch {
    /// Watch `len` (1, 2, 4 or 8, aligned) bytes at `addr` in every thread of `pid`.
    pub fn start(pid: Pid, addr: Address, len: u64, kind: WatchKind) -> Result<Self> {
        if !matches!(len, 1 | 2 | 4 | 8) || !addr.is_multiple_of(len) {
            return Err(Error::Parse(format!("a watchpoint covers 1, 2, 4 or 8 aligned bytes ({addr:#x}, {len})")));
        }
        let mut w = Watch { pid, attr_addr: addr, attr_len: len, kind, rings: HashMap::new() };
        let mut last_err = None;
        for tid in threads(pid) {
            if let Err(e) = w.add_thread(tid) {
                last_err = Some(e);
            }
        }
        if w.rings.is_empty() {
            let e = last_err.unwrap_or_else(|| std::io::Error::from_raw_os_error(libc::ESRCH));
            return Err(match e.raw_os_error() {
                Some(libc::EACCES) | Some(libc::EPERM) => Error::PermissionDenied {
                    pid,
                    hint: "hardware watchpoints need the same access as memory (game opened by MeMetic) and kernel.perf_event_paranoid <= 2",
                },
                Some(libc::ENOSPC) => Error::Parse("no free debug register (another debugger or watchpoint is using them)".into()),
                _ => Error::Io(e),
            });
        }
        Ok(w)
    }

    fn add_thread(&mut self, tid: i32) -> std::io::Result<()> {
        let fd = open_event(tid, self.attr_addr, self.attr_len, self.kind)?;
        let ring = map_ring(fd)?;
        self.rings.insert(tid, ring);
        Ok(())
    }

    /// Instruction pointers recorded since the last call (the instruction *after* the access).
    pub fn poll(&mut self) -> Vec<u64> {
        // Threads started after the watch began get their own event.
        let live = threads(self.pid);
        for tid in &live {
            if !self.rings.contains_key(tid) {
                let _ = self.add_thread(*tid);
            }
        }
        self.rings.retain(|tid, _| live.contains(tid));
        let mut out = Vec::new();
        for r in self.rings.values_mut() {
            r.drain(&mut out);
        }
        out
    }

    pub fn address(&self) -> Address {
        self.attr_addr
    }

    pub fn threads(&self) -> usize {
        self.rings.len()
    }

    #[doc(hidden)]
    pub fn fds(&self) -> usize {
        self.rings.values().filter(|r| r.fd.as_raw_fd() >= 0).count()
    }
}
