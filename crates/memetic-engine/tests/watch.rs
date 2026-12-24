//! "What changes this value?": hardware watchpoint → instruction → disable it.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use memetic_engine::protocol::{Data, WatchView};
use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;

fn view(e: &mut Engine) -> WatchView {
    let Data::Watch(v) = e.handle(Request::WatchResults).unwrap().data else { panic!() };
    v
}

#[test]
fn find_what_writes_and_disable_it() {
    let mut t = Target::spawn();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    let addr = format!("{:X}", t.addr("health"));
    if let Err(err) = e.handle(Request::WatchStart { addr, ty: "i32".into(), access: false }) {
        eprintln!("watchpoints unavailable: {err}");
        return;
    }
    t.cmd("hit 3");
    t.cmd("hit 4");
    t.cmd("get");
    let v = view(&mut e);
    assert!(v.active && v.writes_only);
    assert_eq!(v.rows.len(), 1, "{v:#?}");
    let row = &v.rows[0];
    assert_eq!(row.count, 2);
    assert_eq!(row.instruction, "sub [rdi],esi");
    assert_eq!(row.length, 2);
    assert!(row.location.starts_with("memetic-testtarget+"), "{}", row.location);

    // Disable the instruction: taking damage no longer changes health.
    e.handle(Request::WatchPatch { address: row.address, disable: true }).unwrap();
    assert!(view(&mut e).rows[0].disabled);
    t.cmd("hit 50");
    assert_eq!(t.get("health"), "93");
    // "Undo all changes" puts the original code back.
    e.handle(Request::Revert).unwrap();
    t.cmd("hit 3");
    assert_eq!(t.get("health"), "90");
    assert!(!view(&mut e).rows[0].disabled);
    e.handle(Request::WatchStop).unwrap();
    assert!(!view(&mut e).active);
}
