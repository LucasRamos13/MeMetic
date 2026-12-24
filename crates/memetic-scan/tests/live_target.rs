//! Scanner end-to-end against the fake game (Linux).
#![cfg(target_os = "linux")]

use memetic_os_linux::LinuxProcess;
use memetic_scan::{Compare, Scan, ScanOptions, Value, ValueType, float_tolerance_for};
use memetic_testtarget::Target;

#[test]
fn finds_health_with_exact_scans() {
    let mut t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let mut s = Scan::first(&p, ScanOptions::new(ValueType::I32), Compare::Exact(Value::I32(100))).unwrap();
    assert!(s.results().any(|r| r.address == t.addr("health")));
    t.cmd("hit 37");
    s.next(&p, Compare::Exact(Value::I32(63))).unwrap();
    t.cmd("heal 5");
    s.next(&p, Compare::IncreasedBy(Value::I32(5))).unwrap();
    let hits: Vec<_> = s.results().map(|r| r.address).collect();
    assert_eq!(hits, vec![t.addr("health")], "should narrow to exactly the health field");
}

#[test]
fn finds_gold_from_unknown_value() {
    let mut t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let mut s = Scan::first(&p, ScanOptions::new(ValueType::I64), Compare::Unknown).unwrap();
    let mut rounds = 0;
    while s.count() > 1 && rounds < 12 {
        t.cmd("earn 3");
        s.next(&p, Compare::Increased).unwrap();
        t.cmd("get");
        s.next(&p, Compare::Unchanged).unwrap();
        rounds += 1;
    }
    assert!(s.results().any(|r| r.address == t.addr("gold")), "gold lost after {rounds} rounds");
    assert!(s.count() <= 4, "too many candidates left: {}", s.count());
}

#[test]
fn finds_float_mana_with_rounding() {
    let t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    let mut o = ScanOptions::new(ValueType::F32);
    o.float_tolerance = float_tolerance_for("50.5");
    let s = Scan::first(&p, o, Compare::Exact(Value::F32(50.5))).unwrap();
    assert!(s.results().any(|r| r.address == t.addr("mana")));
}

#[test]
fn static_score_in_exe_data() {
    let mut t = Target::spawn();
    let p = LinuxProcess::open(t.pid()).unwrap();
    t.cmd("score 424242");
    let s = Scan::first(&p, ScanOptions::new(ValueType::I32), Compare::Exact(Value::I32(424242))).unwrap();
    assert!(s.results().any(|r| r.address == t.addr("score")));
}
