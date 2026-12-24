//! End-to-end tests against `memetic-testtarget` running as a child process
//! (being its parent satisfies ptrace_scope=1 without privileges).
#![cfg(target_os = "linux")]

use memetic_core::{ProcessMemory, RegionKind};
use memetic_os_linux::{LinuxProcess, list_processes};
use memetic_testtarget::{Target, target_binary};

#[test]
fn lists_target_process() {
    let t = Target::spawn();
    let procs = list_processes().unwrap();
    let p = procs.iter().find(|p| p.pid == t.pid()).expect("target listed");
    assert_eq!(p.name, "memetic-testtar"); // comm is truncated to 15 chars
}

#[test]
fn reads_values() {
    let t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    assert_eq!(p.read_pod::<i32>(t.addr("health")).unwrap(), 100);
    assert_eq!(p.read_pod::<f32>(t.addr("mana")).unwrap(), 50.5);
    assert_eq!(p.read_pod::<i64>(t.addr("gold")).unwrap(), 1337);
    assert_eq!(p.read_pod::<f64>(t.addr("speed")).unwrap(), 1.25);
    assert_eq!(p.read_pod::<u32>(t.addr("magic")).unwrap(), 0xC0FFEE);
    let name: [u8; 11] = p.read_pod(t.addr("name")).unwrap();
    assert_eq!(&name, b"MeMeticHero");
}

#[test]
fn observes_changes_and_writes() {
    let mut t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    t.cmd("hit 30");
    assert_eq!(p.read_pod::<i32>(t.addr("health")).unwrap(), 70);

    p.write_pod(t.addr("health"), &9999i32).unwrap();
    p.write_pod(t.addr("speed"), &3.5f64).unwrap();
    assert_eq!(t.get("health"), "9999");
    assert_eq!(t.get("speed"), "3.5");
}

#[test]
fn follows_pointer_chain() {
    let t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    // [[world] + 0x18] + 0 == health
    let world: u64 = p.read_pod(t.addr("world")).unwrap();
    let player: u64 = p.read_pod(world + 0x18).unwrap();
    assert_eq!(player, t.addr("player"));
    assert_eq!(p.read_pod::<i32>(player).unwrap(), 100);
}

#[test]
fn writes_read_only_page() {
    let mut t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let magic = t.addr("magic");
    let region = p.regions().unwrap().into_iter().find(|r| r.contains(magic)).unwrap();
    assert!(!region.perms.write, "magic should live in read-only data, got {}", region.perms);
    p.write_pod(magic, &0x1234u32).unwrap();
    assert_eq!(t.get("magic"), "0x1234");
}

#[test]
fn regions_include_executable_and_heap_data() {
    let t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let regions = p.regions().unwrap();
    let exe = target_binary().canonicalize().unwrap();
    let score = regions.iter().find(|r| r.contains(t.addr("score"))).unwrap();
    assert_eq!(score.file(), Some(exe.as_path()), "score is static data of the executable");
    let health = regions.iter().find(|r| r.contains(t.addr("health"))).unwrap();
    assert!(matches!(health.kind, RegionKind::Heap | RegionKind::Anonymous));
}

#[test]
fn unmapped_read_fails_cleanly() {
    let t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let mut buf = [0u8; 8];
    assert!(p.read(0x10, &mut buf).is_err());
}

#[test]
fn remote_alloc_near_module_and_free() {
    use memetic_os_linux::inject::{remote_alloc, remote_free};
    let mut t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let exe = target_binary().canonicalize().unwrap();
    let module = p.regions().unwrap().into_iter().find(|r| r.file() == Some(exe.as_path())).unwrap().start;

    let a = remote_alloc(&p, 0x1000, Some(module)).unwrap();
    assert!(a.abs_diff(module) < 1 << 31, "{a:#x} not within ±2GB of {module:#x}");
    let region = p.regions().unwrap().into_iter().find(|r| r.contains(a)).expect("mapped");
    assert!(region.perms.read && region.perms.write && region.perms.exec);
    p.write(a, b"\x90\xC3hello").unwrap();
    let mut back = [0u8; 7];
    p.read(a, &mut back).unwrap();
    assert_eq!(&back, b"\x90\xC3hello");

    // The target kept running with its registers intact.
    t.cmd("hit 1");
    assert_eq!(t.get("health"), "99");

    remote_free(&p, a, 0x1000).unwrap();
    assert!(p.regions().unwrap().iter().all(|r| !r.contains(a)), "unmapped");
    // Many injections in a row don't disturb it either.
    for _ in 0..20 {
        let b = remote_alloc(&p, 0x2000, None).unwrap();
        remote_free(&p, b, 0x2000).unwrap();
    }
    t.cmd("heal 1");
    assert_eq!(t.get("health"), "100");
}

#[test]
fn watchpoint_reports_the_writing_instruction() {
    use memetic_os_linux::watch::{Watch, WatchKind};
    let mut t = Target::spawn();
    let health = t.addr("health");
    let mut w = match Watch::start(t.pid(), health, 4, WatchKind::Write) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("watchpoints unavailable here: {e}");
            return;
        }
    };
    t.cmd("hit 3");
    t.cmd("hit 4");
    t.cmd("get"); // reads only: not reported for Write
    let ips = w.poll();
    assert_eq!(ips.len(), 2, "{ips:x?}");
    assert_eq!(ips[0], ips[1], "same instruction both times");
    // The IP is right after `sub dword ptr [rdi], esi` (29 37), behind the AOB marker.
    let p = LinuxProcess::open(t.pid()).unwrap();
    let mut b = [0u8; 9];
    p.read(ips[0] - 9, &mut b).unwrap();
    #[cfg(target_arch = "x86_64")]
    assert_eq!(b, [0x0F, 0x1F, 0x80, 0x4D, 0x45, 0x54, 0x49, 0x29, 0x37]);
}
