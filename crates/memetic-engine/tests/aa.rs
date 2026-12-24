//! Auto Assembler end to end: an "infinite health" script
//! (AOB injection template) applied to the running fake game.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use memetic_engine::protocol::Data;
use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;

const SCRIPT: &str = r#"
{ Game   : memetic-testtarget
  Template: AOB injection }
[ENABLE]
aobscanmodule(INJECT,memetic-testtarget,0F 1F 80 4D 45 54 49 29 37) // should be unique
alloc(newmem,$1000,INJECT)

label(code)
label(return)

newmem:
  mov dword ptr [rdi],#999
code:
  jmp return

INJECT:
  jmp newmem
  nop 4
return:
registersymbol(INJECT)

[DISABLE]
INJECT:
  db 0F 1F 80 4D 45 54 49 29 37

unregistersymbol(INJECT)
dealloc(newmem)
"#;

#[test]
fn infinite_health_script() {
    let mut t = Target::spawn();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    e.handle(Request::ScriptAdd { description: "Vida infinita".into(), code: SCRIPT.into() }).unwrap();

    t.cmd("hit 10");
    assert_eq!(t.get("health"), "90", "original code runs before enabling");

    let r = e.handle(Request::ScriptEnable { index: 0 }).unwrap();
    assert!(r.messages[0].contains("enabled"), "{:?}", r.messages);
    t.cmd("hit 30");
    assert_eq!(t.get("health"), "999", "the injected code replaced the subtraction");

    // The registered symbol is usable in table entries: first byte at INJECT is now a jmp (E9).
    e.handle(Request::TableAdd { addr: "INJECT".into(), ty: "u8".into(), description: Some("patch".into()) }).unwrap();
    let Data::Table { rows } = e.handle(Request::Table).unwrap().data else { panic!() };
    assert_eq!(rows[0].value.as_deref(), Some("233"));

    assert!(e.handle(Request::ScriptEnable { index: 0 }).is_err(), "double enable refused");

    e.handle(Request::ScriptDisable { index: 0 }).unwrap();
    t.cmd("hit 30");
    assert_eq!(t.get("health"), "969", "original code restored");
    let Data::Table { rows } = e.handle(Request::Table).unwrap().data else { panic!() };
    assert!(rows[0].error.is_some(), "INJECT was unregistered");

    // Enable/disable cycles keep working (allocation freed and redone).
    for _ in 0..3 {
        e.handle(Request::ScriptEnable { index: 0 }).unwrap();
        e.handle(Request::ScriptDisable { index: 0 }).unwrap();
    }
    t.cmd("hit 9");
    assert_eq!(t.get("health"), "960");
}

#[test]
fn script_from_cheat_engine_table() {
    let mut t = Target::spawn();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("aa-ct-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ct = dir.join("game.CT");
    let escaped = SCRIPT.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    std::fs::write(
        &ct,
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<CheatTable>
  <CheatEntries>
    <CheatEntry><ID>0</ID><Description>"Infinite Health"</Description><VariableType>Auto Assembler Script</VariableType>
      <AssemblerScript>{escaped}</AssemblerScript>
    </CheatEntry>
  </CheatEntries>
</CheatTable>"#
        ),
    )
    .unwrap();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    e.handle(Request::Load { path: ct.display().to_string() }).unwrap();
    e.handle(Request::ScriptEnable { index: 0 }).unwrap();
    t.cmd("hit 50");
    assert_eq!(t.get("health"), "999");
    e.handle(Request::ScriptDisable { index: 0 }).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
