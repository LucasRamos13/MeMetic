use crate::maps::parse_maps;
use memetic_core::{Address, Error, Journal, Pid, ProcessMemory, Region, Result, Segment};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::{Mutex, OnceLock};

const PERM_HINT: &str = "kernel.yama.ptrace_scope restricts access; launch the target through \
memetic (so it is a child process), run the agent with CAP_SYS_PTRACE, or run as root";

/// Handle to a running Linux process (native or Wine/Proton).
pub struct LinuxProcess {
    pid: Pid,
    /// `/proc/<pid>/mem`, opened read-write on first write.
    mem: OnceLock<File>,
    /// Original bytes of everything written through this handle (see [`Journal`]).
    journal: Mutex<Journal>,
}

impl LinuxProcess {
    /// Open a process and verify that its memory is accessible.
    pub fn open(pid: Pid) -> Result<Self> {
        let p = Self { pid, mem: OnceLock::new(), journal: Mutex::default() };
        // Probe access early so callers get a clear error instead of failures on first read.
        p.mem_file()?;
        Ok(p)
    }

    fn map_err(&self, e: io::Error, addr: Address, len: usize) -> Error {
        match e.raw_os_error() {
            Some(libc::EPERM) | Some(libc::EACCES) => Error::PermissionDenied { pid: self.pid, hint: PERM_HINT },
            Some(libc::ESRCH) | Some(libc::ENOENT) => Error::ProcessNotFound(self.pid),
            Some(libc::EFAULT) | Some(libc::EIO) => Error::Unreadable { addr, len },
            _ => Error::Io(e),
        }
    }

    fn mem_file(&self) -> Result<&File> {
        if let Some(f) = self.mem.get() {
            return Ok(f);
        }
        let path = format!("/proc/{}/mem", self.pid);
        let f = OpenOptions::new().read(true).write(true).open(&path).map_err(|e| self.map_err(e, 0, 0))?;
        Ok(self.mem.get_or_init(|| f))
    }

    /// Number of changed spots that "undo all" could restore.
    pub fn changes(&self) -> usize {
        self.journal.lock().unwrap().len()
    }

    /// Never journal `start..start+len` (memory MeMetic allocated in the target).
    pub fn journal_ignore(&self, start: Address, len: u64) {
        self.journal.lock().unwrap().ignore(start..start + len);
    }

    /// Restore every journaled change that still holds what MeMetic wrote.
    /// Segments containing an address in `ours` (values MeMetic was still
    /// freezing there) are restored even if the game touched them in between.
    pub fn undo_all(&self, ours: &[Address]) -> UndoReport {
        let segs: Vec<Segment> = self.journal.lock().unwrap().take();
        let mut r = UndoReport::default();
        for s in segs {
            let mut cur = vec![0u8; s.last.len()];
            if ProcessMemory::read(self, s.addr, &mut cur).is_err() {
                r.gone += 1;
            } else if cur == s.original {
                r.already += 1;
            } else if cur != s.last && !ours.iter().any(|&a| a >= s.addr && a < s.addr + s.last.len() as u64) {
                r.changed_by_game += 1;
            } else if self.write_raw(s.addr, &s.original).is_ok() {
                r.restored += 1;
            } else {
                r.gone += 1;
            }
        }
        r
    }

    fn write_raw(&self, addr: Address, data: &[u8]) -> Result<()> {
        let f = self.mem_file()?;
        let mut done = 0;
        while done < data.len() {
            match f.write_at(&data[done..], addr + done as u64) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if done == 0 => return Err(self.map_err(e, addr, data.len())),
                Err(_) => break,
            }
        }
        if done == data.len() { Ok(()) } else { Err(Error::Partial { addr, len: data.len(), done }) }
    }

    /// Read as many bytes as possible; returns the number of bytes read.
    /// Useful for scanning regions that may be partially unmapped.
    pub fn read_partial(&self, addr: Address, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let local = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
        let remote = libc::iovec { iov_base: addr as *mut libc::c_void, iov_len: buf.len() };
        // SAFETY: `local` points to a valid, writable buffer of the given length;
        // the remote iovec is only interpreted by the kernel in the target's address space.
        let n = unsafe { libc::process_vm_readv(self.pid as libc::pid_t, &local, 1, &remote, 1, 0) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOSYS) {
            // Kernels without CONFIG_CROSS_MEMORY_ATTACH: fall back to /proc/pid/mem.
            return self.mem_file()?.read_at(buf, addr).map_err(|e| self.map_err(e, addr, buf.len()));
        }
        Err(self.map_err(err, addr, buf.len()))
    }
}

impl ProcessMemory for LinuxProcess {
    fn pid(&self) -> Pid {
        self.pid
    }

    fn regions(&self) -> Result<Vec<Region>> {
        let text = std::fs::read_to_string(format!("/proc/{}/maps", self.pid)).map_err(|e| self.map_err(e, 0, 0))?;
        parse_maps(&text)
    }

    fn read_partial(&self, addr: Address, buf: &mut [u8]) -> Result<usize> {
        LinuxProcess::read_partial(self, addr, buf)
    }

    fn read(&self, addr: Address, buf: &mut [u8]) -> Result<()> {
        let done = LinuxProcess::read_partial(self, addr, buf)?;
        if done == buf.len() {
            Ok(())
        } else if done == 0 {
            Err(Error::Unreadable { addr, len: buf.len() })
        } else {
            Err(Error::Partial { addr, len: buf.len(), done })
        }
    }

    fn write(&self, addr: Address, data: &[u8]) -> Result<()> {
        let mut j = self.journal.lock().unwrap();
        let before = if j.needs_original(addr, data.len()) {
            let mut b = vec![0u8; data.len()];
            ProcessMemory::read(self, addr, &mut b).ok().map(|()| b)
        } else {
            None
        };
        self.write_raw(addr, data)?;
        j.record(addr, before.as_deref(), data);
        Ok(())
    }
}

/// Outcome of [`LinuxProcess::undo_all`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct UndoReport {
    pub restored: usize,
    /// Already back to the original value.
    pub already: usize,
    /// The game wrote something else there since: left alone.
    pub changed_by_game: usize,
    /// Memory no longer accessible.
    pub gone: usize,
}
