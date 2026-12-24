//! Per-game profiles: autosave, restore on the next run, automatic reconnect.
//! (Single test in this binary: it sets MEMETIC_PROFILES_DIR for the process.)
#![cfg(target_os = "linux")]

use memetic_engine::protocol::Data;
use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;
use std::time::{Duration, Instant};

#[test]
fn profile_survives_restart_and_reconnects() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("profiles-{}", std::process::id()));
    // SAFETY: the only test in this binary; set before any other thread reads the environment.
    unsafe { std::env::set_var("MEMETIC_PROFILES_DIR", &dir) };
    let shared = Engine::shared();
    let mut e = shared.lock().unwrap();

    let mut t1 = Target::spawn();
    e.handle(Request::Attach { target: t1.pid().to_string() }).unwrap();
    // Static (module+offset: survives restarts) and heap (this run only).
    e.handle(Request::TableAdd { addr: format!("{:X}", t1.addr("score")), ty: "i32".into(), description: Some("Score".into()) }).unwrap();
    e.handle(Request::TableAdd { addr: format!("{:X}", t1.addr("gold")), ty: "i64".into(), description: Some("Gold".into()) }).unwrap();
    e.handle(Request::TableFreeze { index: 0, value: Some("5".into()) }).unwrap();
    let Data::Status(st) = e.handle(Request::Status).unwrap().data else { panic!() };
    let file = std::path::PathBuf::from(st.profile.expect("profile path"));
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("Score") && saved.contains("Gold"), "{saved}");

    // The game closes: MeMetic notices and detaches.
    t1.cmd("quit");
    drop(t1);
    std::thread::sleep(Duration::from_millis(2100));
    let Data::Status(st) = e.handle(Request::Status).unwrap().data else { panic!() };
    assert!(st.attached.is_none());

    // The game starts again: MeMetic reconnects by itself and restores the valid cheats.
    let mut t2 = Target::spawn();
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let Data::Status(st) = e.handle(Request::Status).unwrap().data else { panic!() };
        if st.attached.as_ref().is_some_and(|a| a.pid == t2.pid()) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(6), "did not reconnect");
    }
    let events = e.handle(Request::Events).unwrap().messages;
    assert!(events.iter().any(|m| m.starts_with("reconnected")), "{events:?}");
    assert!(events.iter().any(|m| m.contains("1 cheat(s) pointed to temporary addresses")), "{events:?}");
    let Data::Table { rows } = e.handle(Request::Table).unwrap().data else { panic!() };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].description, "Score");
    assert!(rows[0].frozen);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(t2.get("score"), "5", "freeze restored in the new run");

    // An explicit detach stops following the game.
    e.handle(Request::Detach).unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let Data::Status(st) = e.handle(Request::Status).unwrap().data else { panic!() };
    assert!(st.attached.is_none());
    drop(e);
    std::fs::remove_dir_all(dir).ok();
}
