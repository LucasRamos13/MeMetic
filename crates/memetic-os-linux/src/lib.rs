//! Linux backend for MeMetic.
//!
//! * Reads go through `process_vm_readv` (no ptrace-stop, fastest path).
//! * Writes go through `/proc/<pid>/mem`, which uses `FOLL_FORCE` and therefore
//!   also works on read-only pages (code patching) without `mprotect`.
//!
//! Both require ptrace access to the target. With `kernel.yama.ptrace_scope = 1`
//! (CachyOS/Arch default) that means: be an ancestor of the target, or hold
//! `CAP_SYS_PTRACE`.
#![cfg(target_os = "linux")]

pub mod inject;
pub mod steam;
pub mod watch;
mod maps;
mod process;
mod procs;

pub use maps::parse_maps;
pub use process::{LinuxProcess, UndoReport};
pub use procs::{become_subreaper, internet_peers, is_descendant_of, list_processes, mem_available, parent_pid, process_info, ptrace_scope, reap_orphans};
