//! Engine-aware features against real runtimes where available (node, luajit,
//! python3) and the fake game's engine-style layouts otherwise.
#![cfg(target_os = "linux")]

use memetic_engine::protocol::{Data, ScanSummary};
use memetic_engine::{Engine, Request};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Proc(Child, ChildStdin, BufReader<ChildStdout>);

impl Proc {
    fn spawn(cmd: &str, args: &[&str]) -> Option<Self> {
        let mut c = Command::new(cmd).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let i = c.stdin.take().unwrap();
        let mut o = BufReader::new(c.stdout.take().unwrap());
        let mut l = String::new();
        o.read_line(&mut l).ok()?;
        (l.trim() == "READY").then_some(Proc(c, i, o))
    }
    fn cmd(&mut self, s: &str) -> String {
        writeln!(self.1, "{s}").unwrap();
        let mut l = String::new();
        self.2.read_line(&mut l).unwrap();
        l.trim().to_owned()
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn scan(e: &mut Engine, req: Request) -> ScanSummary {
    match e.handle(req).unwrap().data {
        Data::Scan(s) => s,
        other => panic!("{other:?}"),
    }
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn node_v8_smi() {
    let js = "const o = {name: 'hero', gold: 640, hp: 77};\
              console.log('READY');\
              require('readline').createInterface({input: process.stdin}).on('line', l => {\
                const c = l.split(' '); if (c[0] === 'earn') o.gold += +c[1]; console.log(o.gold); });";
    let Some(mut node) = Proc::spawn("node", &["-e", js]) else {
        eprintln!("node not available; skipping");
        return;
    };
    let mut e = Engine::new();
    let r = e.handle(Request::Attach { target: node.0.id().to_string() }).unwrap();
    assert!(r.messages.iter().any(|m| m.contains("V8")), "engine detected: {:?}", r.messages);
    let first = scan(&mut e, Request::Scan { args: words("i32 640") });
    assert!(first.count > 0);
    node.cmd("earn 60");
    let s = scan(&mut e, Request::Next { args: words("700") });
    let s = if s.count > 1 {
        node.cmd("earn 5");
        scan(&mut e, Request::Next { args: words("705") })
    } else {
        s
    };
    assert!(s.count >= 1 && s.count <= 4, "{} candidates", s.count);
    assert!(matches!(s.preview[0].current.as_deref(), Some("700" | "705")), "{:?}", s.preview);
    e.handle(Request::SetAll { value: "100000".into() }).unwrap();
    assert_eq!(node.cmd("earn 0"), "100000");
}

#[test]
fn luajit_plain_doubles() {
    let lua = "local o = {gold = 640.5}; print('READY'); io.stdout:flush(); \
               for l in io.lines() do o.gold = o.gold + (tonumber(l) or 0); print(o.gold); io.stdout:flush() end";
    let Some(mut lj) = Proc::spawn("luajit", &["-e", lua]) else {
        eprintln!("luajit not available; skipping");
        return;
    };
    let mut e = Engine::new();
    let r = e.handle(Request::Attach { target: lj.0.id().to_string() }).unwrap();
    assert!(r.messages.iter().any(|m| m.contains("LuaJIT")), "{:?}", r.messages);
    scan(&mut e, Request::Scan { args: words("f64 640.5") });
    lj.cmd("100");
    let s = scan(&mut e, Request::Next { args: words("740.5") });
    assert!(s.count >= 1);
    e.handle(Request::SetAll { value: "100000".into() }).unwrap();
    assert_eq!(lj.cmd("0"), "100000");
}

#[test]
fn python_variables_by_name() {
    // `history` keeps extra references, like Ren'Py's rollback log: the money
    // object is shared (refcount > 1) and lives = 3 is an immortal small int.
    let py = "import sys\nclass Player:\n  def __init__(s): s.money = 640.4; s.lives = 3\np = Player()\nhistory = [p.money]\n\
              print('READY', flush=True)\n\
              for l in sys.stdin:\n  c = l.split()\n  if c and c[0] == 'spend': p.money -= float(c[1]); history.append(p.money)\n  \
              print(p.money, p.lives, history[0], p.money + 1, flush=True)\n";
    let Some(mut py) = Proc::spawn("python3", &["-c", py]) else {
        eprintln!("python3 not available; skipping");
        return;
    };
    let mut e = Engine::new();
    e.handle(Request::Attach { target: py.0.id().to_string() }).unwrap();
    let Data::PyVars { rows, .. } = e.handle(Request::PyFind { value: "640".into(), tolerance: None }).unwrap().data else { panic!() };
    assert!(rows.iter().any(|r| r.name.as_deref() == Some("Player.money")), "{rows:#?}");
    py.cmd("spend 300");
    let Data::PyVars { rows, .. } = e.handle(Request::PyNext { value: "340".into() }).unwrap().data else { panic!() };
    let money = rows.iter().find(|r| r.name.as_deref() == Some("Player.money")).expect("tracked").index;

    // Shared object: MeMetic builds a new object and repoints the variable.
    e.handle(Request::PySet { index: money, value: "100000".into() }).unwrap();
    let out: Vec<String> = py.cmd("noop").split_whitespace().map(str::to_owned).collect();
    assert_eq!(out[0], "100000.0");
    assert_eq!(out[2], "640.4", "the other reference (rollback-like) is untouched");
    assert_eq!(out[3], "100001.0", "the new object works in Python arithmetic");

    // Small ints are immortal/shared: still editable now (new object).
    let Data::PyVars { rows, .. } = e.handle(Request::PyFind { value: "3".into(), tolerance: Some(0.0) }).unwrap().data else { panic!() };
    let lives = rows.iter().find(|r| r.name.as_deref() == Some("Player.lives")).expect("lives found").index;
    e.handle(Request::PySet { index: lives, value: "50".into() }).unwrap();
    assert_eq!(py.cmd("noop").split_whitespace().nth(1), Some("50"));

    // Table entry + freeze: survives the game assigning new objects.
    let Data::PyVars { .. } = e.handle(Request::PyFind { value: "100000".into(), tolerance: None }).unwrap().data else { panic!() };
    let Data::PyVars { rows, .. } = e.handle(Request::PyVars).unwrap().data else { panic!() };
    let money = rows.iter().find(|r| r.name.as_deref() == Some("Player.money")).unwrap().index;
    e.handle(Request::PyAdd { index: money, description: None }).unwrap();
    e.handle(Request::TableFreeze { index: 0, value: Some("5000".into()) }).unwrap();
    for _ in 0..3 {
        py.cmd("spend 10");
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    assert_eq!(py.cmd("noop").split_whitespace().next(), Some("5000.0"), "frozen");
    e.handle(Request::TableUnfreeze { index: 0 }).unwrap();
    py.cmd("spend 10");
    assert_eq!(py.cmd("noop").split_whitespace().next(), Some("4990.0"), "unfrozen: the game changes it again");
    e.handle(Request::TableSet { index: 0, value: "777".into() }).unwrap();
    assert_eq!(py.cmd("noop").split_whitespace().next(), Some("777.0"));

    // Undo all: the variables point to their original objects again (kept alive by
    // the reference the slot always held), and Python keeps working.
    let r = e.handle(Request::Revert).unwrap();
    assert!(r.messages[0].starts_with("2 change(s) undone"), "{:?}", r.messages);
    let out: Vec<String> = py.cmd("noop").split_whitespace().map(str::to_owned).collect();
    assert_eq!((out[0].as_str(), out[1].as_str()), ("340.4", "3"), "{out:?}");
    py.cmd("spend 40");
    assert_eq!(py.cmd("noop").split_whitespace().next(), Some("300.4"));
}

#[test]
fn tagged_layouts_in_fake_game() {
    let t = memetic_testtarget::Target::spawn();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    for (enc, ty, expect) in [("godot", "i64", "godot"), ("gamemaker", "i32", "gamemaker"), ("lua54", "i64", "lua54")] {
        e.handle(Request::ScanOpt { key: Some("encoding".into()), value: Some(enc.into()) }).unwrap();
        let s = scan(&mut e, Request::Scan { args: words(&format!("{ty} 4242")) });
        let addrs: Vec<u64> = s.preview.iter().map(|r| r.address).collect();
        assert!(addrs.contains(&t.addr(expect)), "{enc}: {addrs:x?} should contain {:#x}", t.addr(expect));
        // The decoy (same bits, wrong tag) sits 16 bytes later and must be filtered out.
        assert!(!addrs.contains(&(t.addr(expect) + 16)), "{enc}: decoy not filtered");
        assert!(s.preview.iter().all(|r| r.current.as_deref() == Some("4242")), "{enc}: {:?}", s.preview);
    }
}
