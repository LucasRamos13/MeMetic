//! Drives the `memetic` binary end to end: spawn the fake game, follow a
//! two-level pointer chain, freeze through it, save the table.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn pointer_table_freeze_and_save() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let addr_file = dir.join("addrs.txt");
    let table = dir.join("t.mmt");
    let target = memetic_testtarget::target_binary();

    let mut cli = Command::new(env!("CARGO_BIN_EXE_memetic"))
        .env("MEMETIC_PROFILES_DIR", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = cli.stdin.take().unwrap();
    writeln!(stdin, "spawn {} --demo --addr-file {}", target.display(), addr_file.display()).unwrap();

    // Wait for the fake game to publish its addresses.
    let t0 = Instant::now();
    let addrs = loop {
        if let Ok(s) = std::fs::read_to_string(&addr_file)
            && s.contains("END")
        {
            break s;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "target did not start");
        std::thread::sleep(Duration::from_millis(50));
    };
    let field = |key: &str| -> String {
        addrs.lines().find_map(|l| l.strip_prefix(key)).unwrap().trim().to_owned()
    };
    let pid = field("READY pid=");
    let world = u64::from_str_radix(field("ADDR world").trim_start_matches("0x"), 16).unwrap();
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap();
    let base_hex = maps.lines().find(|l| l.contains("memetic-testtarget")).unwrap().split('-').next().unwrap();
    let off = world - u64::from_str_radix(base_hex, 16).unwrap();

    for cmd in [
        format!("add [[memetic-testtarget+{off:X}]+18] i32 hp"),
        "tfreeze 0 777".into(),
        "sleep 1200".into(), // the demo decrements health every 500 ms
        "t".into(),
        format!("save {}", table.display()),
        "quit".into(),
    ] {
        writeln!(stdin, "{cmd}").unwrap();
    }
    drop(stdin);
    let mut out = String::new();
    cli.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    assert!(cli.wait().unwrap().success());

    let row = out.lines().find(|l| l.starts_with("[ 0]")).unwrap_or_else(|| panic!("no table row in:\n{out}"));
    assert!(row.contains('❄') && row.trim_end().ends_with("777"), "health not frozen: {row}");
    let saved = std::fs::read_to_string(&table).unwrap();
    assert!(saved.contains(&format!("address = \"[[memetic-testtarget+{off:X}]+18]\"")), "{saved}");
    assert!(saved.contains("freeze = \"777\""), "{saved}");
    std::fs::remove_dir_all(&dir).unwrap();
}
