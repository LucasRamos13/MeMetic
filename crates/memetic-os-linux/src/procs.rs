use memetic_core::{Error, Pid, ProcessInfo, Result};
use std::fs;
use std::path::PathBuf;

/// Value of `kernel.yama.ptrace_scope`, if Yama is enabled.
pub fn ptrace_scope() -> Option<u8> {
    fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").ok()?.trim().parse().ok()
}

/// Info for a single process.
pub fn process_info(pid: Pid) -> Result<ProcessInfo> {
    let base = PathBuf::from(format!("/proc/{pid}"));
    let name = fs::read_to_string(base.join("comm")).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::ProcessNotFound(pid),
        _ => Error::Io(e),
    })?;
    let cmdline = fs::read(base.join("cmdline"))
        .map(|raw| {
            raw.split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect()
        })
        .unwrap_or_default();
    // Not readable for other users' processes without privileges; that's fine.
    let exe = fs::read_link(base.join("exe")).ok();
    Ok(ProcessInfo { pid, name: name.trim_end().to_owned(), cmdline, exe })
}

/// All processes currently visible in `/proc`, sorted by pid.
pub fn list_processes() -> Result<Vec<ProcessInfo>> {
    let mut out = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let Ok(entry) = entry else { continue };
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<Pid>().ok()) else {
            continue;
        };
        // Processes may exit while we iterate.
        if let Ok(info) = process_info(pid) {
            out.push(info);
        }
    }
    out.sort_by_key(|p| p.pid);
    Ok(out)
}

/// Make this process a *child subreaper* (`PR_SET_CHILD_SUBREAPER`).
///
/// Wine starts every Windows process (`CreateProcess`) with a double fork, so a
/// game launched through Proton/Wine is orphaned and would normally be
/// reparented to the session's reaper — losing the ancestor relationship that
/// `ptrace_scope=1` requires. As a subreaper, those orphans are reparented to
/// us instead and stay attachable without privileges.
///
/// Callers should periodically reap exited orphans with [`reap_orphans`].
pub fn become_subreaper() -> std::io::Result<()> {
    // SAFETY: plain prctl call with integer arguments.
    let r = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Reap any exited children (non-blocking). Returns how many were reaped.
///
/// Uses `waitid(WEXITED)` so it never consumes ptrace stop notifications
/// (which `waitpid(-1)` would steal from code injecting into a tracee).
pub fn reap_orphans() -> usize {
    let mut n = 0;
    loop {
        // SAFETY: zeroed siginfo is a valid out-parameter for waitid.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid with a valid siginfo pointer.
        let r = unsafe { libc::waitid(libc::P_ALL, 0, &mut info, libc::WEXITED | libc::WNOHANG | libc::__WALL) };
        // SAFETY: si_pid is valid to read for WEXITED results.
        if r != 0 || unsafe { info.si_pid() } == 0 {
            return n;
        }
        n += 1;
    }
}

/// Parent pid from `/proc/<pid>/stat`.
pub fn parent_pid(pid: Pid) -> Option<Pid> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm may contain spaces/parens: fields resume after the last ')'.
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// Whether `pid` descends from `ancestor` (what Yama's ptrace_scope=1 checks).
pub fn is_descendant_of(mut pid: Pid, ancestor: Pid) -> bool {
    for _ in 0..256 {
        if pid == ancestor {
            return true;
        }
        match parent_pid(pid) {
            Some(p) if p > 1 => pid = p,
            _ => return false,
        }
    }
    false
}

/// `MemAvailable` from /proc/meminfo, in bytes.
pub fn mem_available() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_self() {
        let me = std::process::id();
        let procs = list_processes().unwrap();
        let mine = procs.iter().find(|p| p.pid == me).expect("own pid listed");
        assert!(mine.exe.is_some());
        assert!(!mine.cmdline.is_empty());
    }

    #[test]
    fn missing_process() {
        assert!(matches!(process_info(u32::MAX - 1), Err(Error::ProcessNotFound(_))));
    }
}

/// Remote (non-loopback) peers the process is connected to: established TCP
/// connections and connected UDP sockets. Reads /proc only, no ptrace needed.
pub fn internet_peers(pid: Pid) -> Vec<std::net::SocketAddr> {
    use std::collections::HashSet;
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { return Vec::new() };
    let inodes: HashSet<u64> = fds
        .flatten()
        .filter_map(|e| std::fs::read_link(e.path()).ok())
        .filter_map(|l| l.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok())
        .collect();
    if inodes.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (file, tcp) in [("tcp", true), ("tcp6", true), ("udp", false), ("udp6", false)] {
        let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/net/{file}")) else { continue };
        out.extend(parse_net_table(&text, tcp, &inodes));
    }
    out.sort();
    out.dedup();
    out
}

/// Parse /proc/net/{tcp,udp}[6], keeping sockets in `inodes` with a remote peer.
fn parse_net_table(text: &str, tcp: bool, inodes: &std::collections::HashSet<u64>) -> Vec<std::net::SocketAddr> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    let parse_addr = |s: &str| -> Option<SocketAddr> {
        let (ip, port) = s.split_once(':')?;
        let port = u16::from_str_radix(port, 16).ok()?;
        let ip = match ip.len() {
            8 => IpAddr::V4(Ipv4Addr::from(u32::from_str_radix(ip, 16).ok()?.to_le_bytes())),
            32 => {
                // Four 32-bit words, each in host (little-endian) order.
                let mut b = [0u8; 16];
                for i in 0..4 {
                    let w = u32::from_str_radix(&ip[i * 8..i * 8 + 8], 16).ok()?;
                    b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
                }
                let v6 = Ipv6Addr::from(b);
                v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4)
            }
            _ => return None,
        };
        Some(SocketAddr::new(ip, port))
    };
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (remote, state, inode) = (f.get(2)?, f.get(3)?, f.get(9)?.parse::<u64>().ok()?);
            // TCP: ESTABLISHED (01) or SYN_SENT (02). UDP: any socket with a peer.
            if tcp && *state != "01" && *state != "02" {
                return None;
            }
            if !inodes.contains(&inode) {
                return None;
            }
            let peer = parse_addr(remote)?;
            (!peer.ip().is_unspecified() && !peer.ip().is_loopback() && peer.port() != 0).then_some(peer)
        })
        .collect()
}

#[cfg(test)]
mod net_tests {
    use super::*;

    #[test]
    fn parses_proc_net_tables() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 0100007F:D431 01 00000000:00000000 00:00000000 00000000  1000        0 11 1 0 20 4 30 10 -1\n\
   1: 0A00A8C0:C350 22D8B85D:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 22 1 0 20 4 30 10 -1\n\
   2: 0A00A8C0:C351 22D8B85D:01BB 06 00000000:00000000 00:00000000 00000000  1000        0 33 1 0 20 4 30 10 -1\n";
        let inodes = [11, 22, 33].into_iter().collect();
        let peers = parse_net_table(tcp, true, &inodes);
        assert_eq!(peers, vec!["93.184.216.34:443".parse().unwrap()]);
        let udp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops\n\
  0: 00000000000000000000000000000000:14E9 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000  1000        0 44 2 0 0\n\
  1: 0000000000000000FFFF00000A00A8C0:A000 0000000000000000FFFF000022D8B85D:0D05 01 00000000:00000000 00:00000000 00000000  1000        0 55 2 0 0\n";
        let inodes = [44, 55].into_iter().collect();
        assert_eq!(parse_net_table(udp6, false, &inodes), vec!["93.184.216.34:3333".parse().unwrap()]);
    }

    #[test]
    fn own_connection_is_seen() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let _c = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        // Loopback only: not "internet".
        assert!(internet_peers(std::process::id()).is_empty());
    }
}
