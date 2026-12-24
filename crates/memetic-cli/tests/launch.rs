//! `memetic-launch` + agent end to end: launch the fake game the way Steam
//! would, let `--table` auto-attach and freeze, then drive the agent over its socket.
#![cfg(target_os = "linux")]

use memetic_engine::Request;
use memetic_engine::agent::AgentClient;
use memetic_engine::protocol::{Data, Status};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn launcher_agent_with_table() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("launch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = memetic_testtarget::target_binary();

    // Learn the module offset of WORLD from a throwaway run (same binary → same offset).
    let addr_file = dir.join("addrs.txt");
    let mut probe = Command::new(target).arg("--demo").arg("--addr-file").arg(&addr_file).stdout(Stdio::null()).spawn().unwrap();
    let t0 = Instant::now();
    while !std::fs::read_to_string(&addr_file).is_ok_and(|s| s.contains("END")) {
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    let addrs = std::fs::read_to_string(&addr_file).unwrap();
    let world = u64::from_str_radix(addrs.lines().find_map(|l| l.strip_prefix("ADDR world 0x")).unwrap(), 16).unwrap();
    let maps = std::fs::read_to_string(format!("/proc/{}/maps", probe.id())).unwrap();
    let base = u64::from_str_radix(maps.lines().find(|l| l.contains("memetic-testtarget")).unwrap().split('-').next().unwrap(), 16).unwrap();
    probe.kill().unwrap();
    probe.wait().unwrap();

    let table = dir.join("game.mmt");
    std::fs::write(
        &table,
        format!(
            "format = 1\n[game]\nprocess = \"memetic-testtar\"\n[[entry]]\ndescription = \"hp\"\naddress = \"[[memetic-testtarget+{:X}]+18]\"\ntype = \"i32\"\nfreeze = \"4242\"\n",
            world - base
        ),
    )
    .unwrap();

    let mut launcher = Command::new(env!("CARGO_BIN_EXE_memetic-launch"))
        .env("MEMETIC_PROFILES_DIR", "off")
        .arg("--table")
        .arg(&table)
        .arg(target)
        .arg("--demo")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(launcher.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    let sock = line.split("agent at ").nth(1).and_then(|r| r.split(" — ").next()).unwrap_or_else(|| panic!("no socket in {line:?}"));
    let mut client = AgentClient::connect(std::path::Path::new(sock)).unwrap();

    // --table polls every 2 s: wait until it attached and froze hp.
    let t0 = Instant::now();
    loop {
        let st = client.call(&Request::Status).unwrap();
        if let Data::Status(Status { attached: Some(_), frozen: 1, .. }) = st.data {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(15), "launcher never applied the table: {st:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_millis(1200)); // demo would have changed hp twice
    let rows = match client.call(&Request::Table).unwrap().data {
        Data::Table { rows } => rows,
        other => panic!("{other:?}"),
    };
    assert!(rows[0].frozen);
    assert_eq!(rows[0].value.as_deref(), Some("4242"));

    // The same session also scans through the socket.
    let r = client.call(&Request::Scan { args: vec!["i32".into(), "4242".into()] }).unwrap();
    let Data::Scan(sum) = r.data else { panic!() };
    assert!(sum.preview.iter().any(|p| Some(p.address) == rows[0].address));

    // Killing the game ends the launcher with the game's status.
    let st = client.call(&Request::Status).unwrap();
    let Data::Status(Status { attached: Some(a), .. }) = st.data else { panic!() };
    unsafe { libc::kill(a.pid as i32, libc::SIGTERM) };
    let status = launcher.wait().unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM));
    assert!(!std::path::Path::new(sock).exists(), "socket removed on exit");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Steam stops games by signalling the launcher: it must forward the signal,
/// exit with the game's status and clean up its socket.
#[test]
fn launcher_forwards_sigterm() {
    let target = memetic_testtarget::target_binary();
    let mut launcher = Command::new(env!("CARGO_BIN_EXE_memetic-launch"))
        .env("MEMETIC_PROFILES_DIR", "off")
        .arg(target)
        .arg("--demo")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(launcher.stderr.take().unwrap()).read_line(&mut line).unwrap();
    let sock = line.split("agent at ").nth(1).and_then(|r| r.split(" — ").next()).unwrap().to_owned();
    std::thread::sleep(Duration::from_millis(300));
    unsafe { libc::kill(launcher.id() as i32, libc::SIGTERM) };
    let status = launcher.wait().unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM), "game got SIGTERM and its status propagated");
    assert!(!std::path::Path::new(&sock).exists(), "socket removed");
}

/// Without `--table` (the usual Steam setup) the launcher connects by itself to the
/// game process, skipping the wrappers around it (here: `sh`).
#[test]
fn launcher_connects_to_the_game_by_itself() {
    let Some(python) = which("python3") else { return };
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("auto-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let game = dir.join("demogame");
    std::fs::copy(std::fs::canonicalize(python).unwrap(), &game).unwrap();
    let lib = dir.join("UnityPlayer.so");
    std::fs::write(&lib, [0u8; 4096]).unwrap();
    let py = "import mmap,sys,time\nf=open(sys.argv[1],'rb')\nm=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)\ntime.sleep(60)";
    let script = format!("'{}' -c \"$0\" '{}'; exit 0", game.display(), lib.display());
    let mut launcher = Command::new(env!("CARGO_BIN_EXE_memetic-launch"))
        .env("MEMETIC_PROFILES_DIR", "off")
        .args(["sh", "-c", &script, py])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(launcher.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    let sock = line.split("agent at ").nth(1).and_then(|r| r.split(" — ").next()).unwrap().to_owned();
    let mut client = AgentClient::connect(std::path::Path::new(&sock)).unwrap();
    let t0 = Instant::now();
    let attached = loop {
        if let Ok(r) = client.call(&Request::Status)
            && let Data::Status(Status { attached: Some(a), .. }) = r.data
        {
            break a;
        }
        assert!(t0.elapsed() < Duration::from_secs(15), "launcher did not connect");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(attached.name, "demogame");
    // SAFETY: plain kills on processes this test started.
    unsafe {
        libc::kill(attached.pid as i32, libc::SIGKILL);
        libc::kill(launcher.id() as i32, libc::SIGTERM);
    }
    launcher.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}
