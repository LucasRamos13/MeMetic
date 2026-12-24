//! Running syscalls inside the target (ptrace), used to allocate code caves
//! for Auto Assembler scripts (`alloc`).
//!
//! The target is briefly stopped (PTRACE_SEIZE + PTRACE_INTERRUPT), a `syscall`
//! instruction already present in its libc is executed with our arguments via
//! single-step, and every register is restored before detaching. Using libc's
//! own `syscall` keeps this compatible with Wine/Proton processes.

use memetic_core::{Address, Error, Pid, ProcessMemory, RegionKind, Result};
use std::io;

use crate::LinuxProcess;

const SYS_MMAP: u64 = 9;
const SYS_MUNMAP: u64 = 11;
const PROT_RWX: u64 = 7;
const MAP_PRIVATE_ANON: u64 = 0x22;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;

fn errno(what: &str) -> Error {
    Error::Io(io::Error::new(io::Error::last_os_error().kind(), format!("{what}: {}", io::Error::last_os_error())))
}

/// Find a `syscall` (0F 05) instruction in an executable mapping of libc.
fn find_syscall_insn(proc: &LinuxProcess) -> Result<Address> {
    let regions = proc.regions()?;
    let mut candidates: Vec<_> = regions
        .iter()
        .filter(|r| r.perms.exec && r.perms.read)
        .filter(|r| matches!(&r.kind, RegionKind::File(p) if p.to_string_lossy().contains("libc.so")))
        .collect();
    // Fall back to any executable file mapping (static binaries).
    if candidates.is_empty() {
        candidates = regions.iter().filter(|r| r.perms.exec && r.perms.read && matches!(r.kind, RegionKind::File(_))).collect();
    }
    for r in candidates {
        let mut buf = vec![0u8; r.len().min(8 << 20) as usize];
        let n = proc.read_partial(r.start, &mut buf).unwrap_or(0);
        if let Some(i) = buf[..n].windows(2).position(|w| w == [0x0F, 0x05]) {
            return Ok(r.start + i as u64);
        }
    }
    Err(Error::Parse("no syscall instruction found in the target".into()))
}

/// Wait for a ptrace stop of `pid` (not exits of other children).
fn wait_stop(pid: Pid) -> Result<i32> {
    let mut status = 0;
    loop {
        // SAFETY: waitpid on our tracee with a valid status pointer.
        let r = unsafe { libc::waitpid(pid as i32, &mut status, libc::__WALL) };
        if r == pid as i32 {
            break;
        }
        if r < 0 && io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return Err(errno("waitpid"));
        }
    }
    if !libc::WIFSTOPPED(status) {
        return Err(Error::ProcessNotFound(pid));
    }
    Ok(status)
}

/// Execute one syscall in the target and return its raw result (negative = -errno).
pub fn remote_syscall(proc: &LinuxProcess, nr: u64, args: [u64; 6]) -> Result<i64> {
    let pid = proc.pid() as i32;
    let insn = find_syscall_insn(proc)?;
    // SAFETY: plain ptrace requests on a process we are allowed to trace;
    // all register state is restored before detaching.
    unsafe {
        if libc::ptrace(libc::PTRACE_SEIZE, pid, 0, 0) != 0 {
            return Err(errno("PTRACE_SEIZE"));
        }
        let detach = |sig: i32| {
            libc::ptrace(libc::PTRACE_DETACH, pid, 0, sig as libc::c_long);
        };
        if libc::ptrace(libc::PTRACE_INTERRUPT, pid, 0, 0) != 0 {
            let e = errno("PTRACE_INTERRUPT");
            detach(0);
            return Err(e);
        }
        if let Err(e) = wait_stop(proc.pid()) {
            detach(0);
            return Err(e);
        }
        let mut saved: libc::user_regs_struct = std::mem::zeroed();
        if libc::ptrace(libc::PTRACE_GETREGS, pid, 0, &mut saved as *mut _) != 0 {
            let e = errno("PTRACE_GETREGS");
            detach(0);
            return Err(e);
        }
        let mut regs = saved;
        regs.rax = nr;
        regs.orig_rax = u64::MAX; // no syscall-restart fixups for our call
        regs.rdi = args[0];
        regs.rsi = args[1];
        regs.rdx = args[2];
        regs.r10 = args[3];
        regs.r8 = args[4];
        regs.r9 = args[5];
        regs.rip = insn;
        let mut result: std::result::Result<i64, Error> = Err(Error::Parse("syscall did not complete".into()));
        let mut pending_signal = 0;
        if libc::ptrace(libc::PTRACE_SETREGS, pid, 0, &regs as *const _) == 0
            && libc::ptrace(libc::PTRACE_SINGLESTEP, pid, 0, 0) == 0
        {
            match wait_stop(proc.pid()) {
                Ok(status) => {
                    let sig = libc::WSTOPSIG(status);
                    if sig == libc::SIGTRAP {
                        let mut after: libc::user_regs_struct = std::mem::zeroed();
                        if libc::ptrace(libc::PTRACE_GETREGS, pid, 0, &mut after as *mut _) == 0 {
                            result = Ok(after.rax as i64);
                        }
                    } else {
                        // A real signal arrived first: give it back to the process.
                        pending_signal = sig;
                        result = Err(Error::Parse(format!("interrupted by signal {sig}; try again")));
                    }
                }
                Err(e) => result = Err(e),
            }
        }
        libc::ptrace(libc::PTRACE_SETREGS, pid, 0, &saved as *const _);
        detach(pending_signal);
        result
    }
}

/// Free gaps between mappings (page-aligned), as (start, end).
fn gaps(proc: &LinuxProcess) -> Result<Vec<(u64, u64)>> {
    let mut rs = proc.regions()?;
    rs.sort_by_key(|r| r.start);
    let mut out = Vec::new();
    let mut prev = 0x10_000u64;
    for r in &rs {
        if r.start > prev {
            out.push((prev, r.start));
        }
        prev = prev.max(r.end);
    }
    out.push((prev, 0x7fff_ffff_0000));
    Ok(out)
}

/// Allocate `len` bytes of RWX memory in the target. With `near`, the block is
/// placed within ±2 GB of it (so a 5-byte `jmp rel32` can reach it).
pub fn remote_alloc(proc: &LinuxProcess, len: u64, near: Option<Address>) -> Result<Address> {
    let a = alloc(proc, len, near)?;
    // Our own memory: "undo all" must never wipe objects the game may now reference.
    proc.journal_ignore(a, len.max(1).next_multiple_of(0x1000));
    Ok(a)
}

fn alloc(proc: &LinuxProcess, len: u64, near: Option<Address>) -> Result<Address> {
    const ALIGN: u64 = 0x10000; // Windows allocation granularity, friendly to Wine
    let len = len.max(1).next_multiple_of(0x1000);
    let mmap = |addr: u64, flags: u64| -> Result<i64> { remote_syscall(proc, SYS_MMAP, [addr, len, PROT_RWX, flags, u64::MAX, 0]) };
    let Some(near) = near else {
        let r = mmap(0, MAP_PRIVATE_ANON)?;
        return if r < 0 { Err(Error::Parse(format!("mmap failed: errno {}", -r))) } else { Ok(r as u64) };
    };
    const RANGE: u64 = 0x7000_0000; // stay well inside ±2 GB
    let lo = near.saturating_sub(RANGE);
    let hi = near.saturating_add(RANGE);
    // Candidate addresses: inside each gap, as close to `near` as possible.
    let mut cands: Vec<u64> = gaps(proc)?
        .into_iter()
        .filter_map(|(s, e)| {
            let s = s.max(lo).next_multiple_of(ALIGN);
            let e = e.min(hi);
            if s + len > e {
                return None;
            }
            let last = (e - len) / ALIGN * ALIGN;
            Some(if near < s { s } else if near > last { last } else { near / ALIGN * ALIGN })
        })
        .collect();
    cands.sort_by_key(|&a| a.abs_diff(near));
    for a in cands.into_iter().take(16) {
        let r = mmap(a, MAP_PRIVATE_ANON | MAP_FIXED_NOREPLACE)?;
        if r >= 0 {
            if r as u64 == a {
                return Ok(a);
            }
            // Old kernels ignore NOREPLACE and may return elsewhere.
            let _ = remote_syscall(proc, SYS_MUNMAP, [r as u64, len, 0, 0, 0, 0]);
        }
    }
    Err(Error::Parse(format!("no free memory within ±2 GB of {near:#x}")))
}

pub fn remote_free(proc: &LinuxProcess, addr: Address, len: u64) -> Result<()> {
    let r = remote_syscall(proc, SYS_MUNMAP, [addr, len.max(1).next_multiple_of(0x1000), 0, 0, 0, 0])?;
    if r < 0 { Err(Error::Parse(format!("munmap failed: errno {}", -r))) } else { Ok(()) }
}
