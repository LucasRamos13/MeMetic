//! CPython variables against a real interpreter (the system python3).
#![cfg(target_os = "linux")]

use memetic_binfmt::enumerate_modules;
use memetic_core::ProcessMemory;
use memetic_engines::python::{self, PyNum};
use memetic_os_linux::LinuxProcess;
use memetic_ptr::PointerMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const GAME: &str = r#"
import sys
class Player:
    def __init__(self):
        self.name = "Hero"
        self.money = 640.4
        self.gold = 1234567
        self.hp = 77
store = {"coins": 5555, "level": 3}
p = Player()
print("READY", flush=True)
for line in sys.stdin:
    c = line.split()
    if c[0] == "spend": p.money -= float(c[1])
    elif c[0] == "earn": p.gold += int(c[1])
    elif c[0] == "coin": store["coins"] += int(c[1])
    print(p.money, p.gold, store["coins"], flush=True)
"#;

struct Py(Child, ChildStdin, BufReader<ChildStdout>);

impl Py {
    fn spawn() -> Option<Self> {
        let mut c = Command::new("python3").arg("-c").arg(GAME).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
        let i = c.stdin.take().unwrap();
        let mut o = BufReader::new(c.stdout.take().unwrap());
        let mut l = String::new();
        o.read_line(&mut l).unwrap();
        assert_eq!(l.trim(), "READY");
        Some(Py(c, i, o))
    }
    fn cmd(&mut self, s: &str) -> Vec<String> {
        writeln!(self.1, "{s}").unwrap();
        let mut l = String::new();
        self.2.read_line(&mut l).unwrap();
        l.split_whitespace().map(str::to_owned).collect()
    }
}

impl Drop for Py {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn finds_names_tracks_and_writes() {
    let Some(mut py) = Py::spawn() else {
        eprintln!("python3 not available; skipping");
        return;
    };
    let p = LinuxProcess::open(py.0.id()).unwrap();
    let regions = p.regions().unwrap();
    let modules = enumerate_modules(&p, &regions, None);
    let (rt, log) = python::diagnose(&p, &regions, &modules);
    let rt = rt.unwrap_or_else(|| panic!("CPython not detected: {log:#?}"));
    eprintln!("runtime: {rt:?}");
    let heap = python::heap_regions(&regions);
    let map = PointerMap::build(&p, &heap, &regions, Vec::new(), 8);

    let names = |vars: &[python::PyVar]| vars.iter().filter_map(|v| v.name.clone()).collect::<Vec<_>>();

    // "640" on screen is really 640.4: tolerance finds it, with its attribute name.
    let money = python::find_vars(&rt, &p, &heap, &map, 640.0, 1.0);
    assert!(names(&money).contains(&"Player.money".to_string()), "{money:#?}");
    let gold = python::find_vars(&rt, &p, &heap, &map, 1234567.0, 0.0);
    assert!(names(&gold).contains(&"Player.gold".to_string()), "{gold:#?}");
    let coins = python::find_vars(&rt, &p, &heap, &map, 5555.0, 0.0);
    assert!(names(&coins).contains(&"coins".to_string()), "{coins:#?}");

    // The game assigns a new float object; tracking by slot follows it.
    py.cmd("spend 300");
    let money = python::refine(&rt, &p, &money, 340.0, 1.0);
    let v = money.iter().find(|v| v.name.as_deref() == Some("Player.money")).expect("still tracked");
    assert_eq!(v.value, PyNum::Float(640.4 - 300.0));
    // Private object (refcount 1): changed in place.
    assert!(rt.write_in_place(&p, v.slot, PyNum::Float(100000.0)).unwrap());
    assert_eq!(py.cmd("noop")[0], "100000.0");

    let g = gold.iter().find(|v| v.name.as_deref() == Some("Player.gold")).unwrap();
    py.cmd("earn 1");
    let g = python::refine(&rt, &p, std::slice::from_ref(g), 1234568.0, 0.0).pop().unwrap();
    assert!(rt.write_in_place(&p, g.slot, PyNum::Int(999999)).unwrap());
    assert_eq!(py.cmd("noop")[1], "999999");

    // Small ints are shared/immortal: refuse to mutate them in place.
    let level = python::find_vars(&rt, &p, &heap, &map, 3.0, 0.0);
    let lv = level.iter().find(|v| v.name.as_deref() == Some("level")).expect("level found");
    assert!(!rt.write_in_place(&p, lv.slot, PyNum::Int(50)).unwrap(), "never mutate the shared small int 3 in place");
    // New immortal objects are well-formed Python numbers.
    let bytes = rt.new_object_bytes(PyNum::Int(1 << 40)).unwrap();
    assert_eq!(bytes.len(), 32);
}
