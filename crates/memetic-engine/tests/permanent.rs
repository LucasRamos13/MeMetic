//! "Make permanent": a heap value found in one run is located again in the next
//! run by majority vote of its pointer paths, and only then frozen.
#![cfg(target_os = "linux")]

use memetic_engine::protocol::Data;
use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;
use std::time::Duration;

fn rows(e: &mut Engine) -> Vec<memetic_engine::protocol::TableRow> {
    let Data::Table { rows } = e.handle(Request::Table).unwrap().data else { panic!() };
    rows
}

#[test]
fn permanent_cheat_is_located_in_the_next_run() {
    let mut e = Engine::new();
    let mut t1 = Target::spawn();
    e.handle(Request::Attach { target: t1.pid().to_string() }).unwrap();
    e.handle(Request::TableAdd { addr: format!("{:X}", t1.addr("gold")), ty: "i64".into(), description: Some("Gold".into()) }).unwrap();
    assert!(rows(&mut e)[0].session_only);
    e.handle(Request::TableFreeze { index: 0, value: Some("4321".into()) }).unwrap();

    let r = e.handle(Request::TablePermanent { index: 0 }).unwrap();
    assert!(r.messages[0].contains("is now permanent"), "{:?}", r.messages);
    let row = &rows(&mut e)[0];
    assert!(!row.session_only && row.frozen, "{row:?}");
    assert_eq!(row.address, Some(t1.addr("gold")));
    t1.cmd("earn 5");
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(t1.get("gold"), "4321", "still frozen, now through the pointer path");
    assert!(e.handle(Request::TablePermanent { index: 0 }).is_err(), "already permanent");
    drop(t1);

    // Next run: the heap address differs; nothing is written until the paths agree.
    let mut t2 = Target::spawn();
    let r = e.handle(Request::Attach { target: t2.pid().to_string() }).unwrap();
    assert!(r.messages.iter().any(|m| m.contains("frozen once located")), "{:?}", r.messages);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(t2.get("gold"), "1337", "not written while locating");
    let row = rows(&mut e).remove(0); // the next request runs the locate step
    assert!(!row.locating, "{row:?}");
    assert_eq!(row.address, Some(t2.addr("gold")));
    let ev = e.handle(Request::Events).unwrap().messages;
    assert!(ev.iter().any(|m| m.starts_with("located \"Gold\"")), "{ev:?}");
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(t2.get("gold"), "4321", "frozen once located");
}
