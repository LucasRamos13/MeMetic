#![cfg(target_os = "linux")]

use memetic_binfmt::{ModuleFormat, enumerate_modules, find_module, pe, resolve_module_offset};
use memetic_core::ProcessMemory;
use memetic_os_linux::{LinuxProcess, become_subreaper, is_descendant_of, list_processes};
use memetic_testtarget::Target;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn native_modules_cover_statics() {
    let t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let mods = enumerate_modules(&p, &p.regions().unwrap(), None);
    let exe = mods.iter().find(|m| m.name == "memetic-testtarget").expect("main exe listed");
    assert_eq!(exe.format, ModuleFormat::Elf);
    assert!(mods.iter().any(|m| m.name.starts_with("libc.so")));
    // SCORE is zero-initialised → .bss, which maps as an anonymous region after the file.
    let score = t.addr("score");
    assert_eq!(find_module(&mods, score).map(|m| m.name.as_str()), Some("memetic-testtarget"));
    let off = score - exe.base;
    assert_eq!(resolve_module_offset(&mods, &format!("memetic-testtarget+{off:x}")), Some(score));
}

/// Runs Wine's builtin cmd.exe and checks we see it as a Windows process.
/// `cargo test -p memetic-binfmt -- --ignored` (first run creates a prefix, ~20 s).
#[test]
#[ignore = "needs Wine; slow on first run"]
fn wine_process_modules() {
    if Command::new("wine").arg("--version").output().is_err() {
        eprintln!("wine not installed; skipping");
        return;
    }
    // Wine double-forks new processes; without this cmd.exe would be reparented
    // away from us and ptrace_scope=1 would forbid reading it.
    become_subreaper().unwrap();
    let prefix = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("wineprefix");
    let mut child = Command::new("wine")
        .arg("cmd")
        .env("WINEPREFIX", &prefix)
        .env("WINEDEBUG", "-all")
        .env("WINEDLLOVERRIDES", "mscoree,mshtml=")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(120);
    let pid = loop {
        let found = list_processes()
            .unwrap()
            .into_iter()
            .find(|p| p.name == "cmd.exe" && is_descendant_of(p.pid, std::process::id()));
        if let Some(p) = found {
            break p.pid;
        }
        assert!(Instant::now() < deadline, "cmd.exe did not start");
        std::thread::sleep(Duration::from_millis(250));
    };
    // Let the loader finish mapping DLLs.
    std::thread::sleep(Duration::from_secs(1));

    let p = LinuxProcess::open(pid).unwrap();
    let mods = enumerate_modules(&p, &p.regions().unwrap(), Some("cmd.exe"));
    let names: Vec<_> = mods.iter().map(|m| m.name.to_ascii_lowercase()).collect();
    for want in ["cmd.exe", "ntdll.dll", "kernel32.dll", "kernelbase.dll"] {
        assert!(names.iter().any(|n| n == want), "{want} missing from {names:?}");
    }
    let k32 = mods.iter().find(|m| m.name.eq_ignore_ascii_case("kernel32.dll")).unwrap();
    let info = k32.pe().unwrap();
    assert!(info.is_dll() && info.is_64);
    let exports = pe::read_exports(&p, k32.base, info);
    assert!(exports.len() > 500, "only {} exports", exports.len());
    assert!(exports.iter().any(|e| e.name.as_deref() == Some("CreateFileW")));
    assert_eq!(pe::export_name(&p, k32.base, info).as_deref().map(str::to_ascii_lowercase).as_deref(), Some("kernel32.dll"));

    let _ = writeln!(child.stdin.as_mut().unwrap(), "exit");
    let _ = child.kill();
    let _ = child.wait();
    let _ = Command::new("wineserver").arg("-k").env("WINEPREFIX", &prefix).status();
}
