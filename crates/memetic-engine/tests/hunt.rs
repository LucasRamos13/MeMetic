//! The GUI's guided flow (Games + Hunt*), end to end.
#![cfg(target_os = "linux")]

use memetic_engine::protocol::{Data, HuntView};
use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;

fn view(e: &mut Engine, r: Request) -> HuntView {
    match e.handle(r).unwrap().data {
        Data::Hunt(v) => v,
        other => panic!("{other:?}"),
    }
}

#[test]
fn games_lists_our_child_as_attachable_game() {
    let t = Target::spawn();
    let mut e = Engine::new();
    let Data::Games { rows } = e.handle(Request::Games { all: false }).unwrap().data else { panic!() };
    let g = rows.iter().find(|g| g.pid == t.pid()).expect("child listed as a probable game");
    assert!(g.likely_game && g.attachable);
    assert_eq!(g.name, "memetic-testtarget");
}

#[test]
fn hunt_set_and_freeze_native() {
    let mut t = Target::spawn();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    let v = view(&mut e, Request::HuntStart { value: Some("100".into()) });
    assert!(v.active && v.count > 1, "{v:?}");
    assert!(v.strategy.contains("inteiro") && v.strategy.contains("decimal"), "{}", v.strategy);
    t.cmd("hit 30");
    let v = view(&mut e, Request::HuntRefine { how: "70".into() });
    t.cmd("hit 1");
    let v = if v.count > 3 { view(&mut e, Request::HuntRefine { how: "decreased".into() }) } else { view(&mut e, Request::HuntResults { limit: 50 }) };
    let c = v.rows.iter().find(|c| c.address == Some(t.addr("health"))).unwrap_or_else(|| panic!("health among {v:#?}"));
    assert_eq!(c.kind, "inteiro");
    assert_eq!(c.value, "69");
    e.handle(Request::HuntSet { id: c.id.clone(), value: "5000".into() }).unwrap();
    assert_eq!(t.get("health"), "5000");
    e.handle(Request::HuntFreeze { id: c.id.clone(), value: Some("777".into()) }).unwrap();
    t.cmd("hit 10");
    std::thread::sleep(std::time::Duration::from_millis(60));
    assert_eq!(t.get("health"), "777");
    let Data::Table { rows } = e.handle(Request::Table).unwrap().data else { panic!() };
    assert!(rows[0].frozen, "frozen cheat added to the table");
}

#[test]
fn hunt_unknown_value_by_direction() {
    let mut t = Target::spawn();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    view(&mut e, Request::HuntStart { value: None });
    for _ in 0..6 {
        t.cmd("earn 5");
        view(&mut e, Request::HuntRefine { how: "increased".into() });
        t.cmd("get");
        view(&mut e, Request::HuntRefine { how: "unchanged".into() });
    }
    // gold is i64 (not searched as i32 low half... the low 32 bits still increase).
    let v = view(&mut e, Request::HuntResults { limit: 50 });
    assert!(v.count <= 50, "{} left", v.count);
    assert!(v.rows.iter().any(|c| c.address == Some(t.addr("gold"))), "{v:#?}");
}

#[test]
fn hunt_python_variables() {
    use std::io::{BufRead, BufReader, Write};
    let src = "import sys\nclass Player:\n  def __init__(s): s.money = 640.4\np = Player()\nprint('READY', flush=True)\n\
               for l in sys.stdin:\n  c = l.split()\n  if c and c[0] == 'spend': p.money -= float(c[1])\n  print(p.money, flush=True)\n";
    let Ok(mut child) = std::process::Command::new("python3")
        .args(["-c", src])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
    else {
        return;
    };
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut inp = child.stdin.take().unwrap();
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let mut cmd = |s: &str| {
        writeln!(inp, "{s}").unwrap();
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        l.trim().to_owned()
    };
    let mut e = Engine::new();
    e.handle(Request::Attach { target: child.id().to_string() }).unwrap();
    let v = view(&mut e, Request::HuntStart { value: Some("640".into()) });
    assert!(v.strategy.contains("Python"), "{}", v.strategy);
    cmd("spend 300");
    let v = view(&mut e, Request::HuntRefine { how: "decreased".into() });
    let c = v.rows.iter().find(|c| c.label == "Player.money").unwrap_or_else(|| panic!("{v:#?}"));
    assert_eq!(c.kind, "decimal");
    e.handle(Request::HuntSet { id: c.id.clone(), value: "100000".into() }).unwrap();
    assert_eq!(cmd("noop"), "100000.0");
    let _ = child.kill();
    let _ = child.wait();
}
