//! Safety features: "undo all changes" (write journal) and the anti-cheat guard.
#![cfg(target_os = "linux")]

use memetic_engine::protocol::Data;
use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn changes(e: &mut Engine) -> usize {
    let Data::Status(s) = e.handle(Request::Status).unwrap().data else { panic!() };
    s.changes
}

#[test]
fn revert_restores_only_what_the_game_did_not_change() {
    let mut t = Target::spawn();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    assert_eq!(changes(&mut e), 0);

    let w = |e: &mut Engine, addr: u64, ty: &str, v: &str| {
        e.handle(Request::Write { addr: format!("{addr:X}"), ty: ty.into(), value: v.into() }).unwrap();
    };
    w(&mut e, t.addr("gold"), "i64", "9999");
    w(&mut e, t.addr("gold"), "i64", "8888"); // second write: original stays 1337
    w(&mut e, t.addr("health"), "i32", "500");
    w(&mut e, t.addr("magic"), "u32", "4660"); // read-only page
    e.handle(Request::Freeze { addr: format!("{:X}", t.addr("score")), ty: "i32".into(), value: Some("42".into()) }).unwrap();
    std::thread::sleep(Duration::from_millis(60));
    t.cmd("heal 5"); // the game changes health itself afterwards: 505
    assert_eq!(t.get("gold"), "8888");
    assert_eq!(t.get("score"), "42");
    assert_eq!(changes(&mut e), 4);

    // A frozen value the game keeps changing between two freezer writes is still ours.
    e.handle(Request::Freeze { addr: format!("{:X}", t.addr("gold")), ty: "i64".into(), value: Some("7777".into()) }).unwrap();
    std::thread::sleep(Duration::from_millis(60));
    t.cmd("earn 3");
    let r = e.handle(Request::Revert).unwrap();
    assert!(r.messages[0].starts_with("3 change(s) undone"), "{:?}", r.messages);
    assert!(r.messages[0].contains("1 left alone"), "{:?}", r.messages);
    assert_eq!(t.get("gold"), "1337");
    assert_eq!(t.get("magic"), "0xc0ffee");
    assert_eq!(t.get("score"), "0", "unfrozen and restored");
    assert_eq!(t.get("health"), "505", "value the game changed since is left alone");
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(t.get("score"), "0", "no longer frozen");
    assert_eq!(changes(&mut e), 0);
}

/// A process that maps a file named like an anti-cheat module after `delay_ms`.
fn fake_protected(delay_ms: u64) -> (Child, std::path::PathBuf) {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ac-{}-{delay_ms}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let so = dir.join("easyanticheat_x64.so");
    std::fs::write(&so, [0u8; 4096]).unwrap();
    let py = "import mmap,sys,time\ntime.sleep(int(sys.argv[2])/1000)\nf=open(sys.argv[1],'rb')\nm=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)\nprint('ok',flush=True)\ntime.sleep(30)";
    let mut c = Command::new("python3").args(["-c", py]).arg(&so).arg(delay_ms.to_string()).stdout(Stdio::piped()).spawn().unwrap();
    if delay_ms == 0 {
        let mut line = String::new();
        BufReader::new(c.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    }
    (c, dir)
}

#[test]
fn refuses_games_with_running_anticheat() {
    if Command::new("python3").arg("-V").output().is_err() {
        return;
    }
    let (mut c, dir) = fake_protected(0);
    let mut e = Engine::new();
    let err = e.handle(Request::Attach { target: c.id().to_string() }).unwrap_err();
    assert!(err.contains("Easy Anti-Cheat") && err.contains("single-player"), "{err}");
    let Data::Status(s) = e.handle(Request::Status).unwrap().data else { panic!() };
    assert!(s.attached.is_none());
    c.kill().ok();
    c.wait().ok();
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn disconnects_when_anticheat_starts_later() {
    if Command::new("python3").arg("-V").output().is_err() {
        return;
    }
    let (mut c, dir) = fake_protected(400);
    let mut e = Engine::new();
    e.handle(Request::Attach { target: c.id().to_string() }).unwrap();
    std::thread::sleep(Duration::from_millis(2300));
    let Data::Status(s) = e.handle(Request::Status).unwrap().data else { panic!() };
    assert!(s.attached.is_none(), "guard detached");
    let ev = e.handle(Request::Events).unwrap().messages;
    assert!(ev.iter().any(|m| m.contains("Easy Anti-Cheat")), "{ev:?}");
    c.kill().ok();
    c.wait().ok();
    std::fs::remove_dir_all(dir).ok();
}
