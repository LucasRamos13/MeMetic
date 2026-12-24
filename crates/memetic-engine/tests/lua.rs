//! Lua API against the fake game.
#![cfg(target_os = "linux")]

use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;

fn lua(e: &mut Engine, code: &str) -> Result<Vec<String>, String> {
    e.handle(Request::Lua { code: code.into() }).map(|r| r.messages)
}

#[test]
fn lua_api_reads_writes_and_scans() {
    let mut t = Target::spawn();
    let mut e = Engine::new();
    e.handle(Request::Attach { target: t.pid().to_string() }).unwrap();
    let health = t.addr("health");
    let world = t.addr("world");

    // Numeric addresses and pointer expressions both work.
    assert_eq!(lua(&mut e, &format!("print(readInteger({health}))")).unwrap(), ["100"]);
    assert_eq!(lua(&mut e, &format!("return readInteger('[[{world:X}]+18]')")).unwrap(), ["=> 100"]);
    assert_eq!(lua(&mut e, &format!("return readFloat({}), readDouble({})", t.addr("mana"), t.addr("speed"))).unwrap(), ["=> 50.5, 1.25"]);
    assert_eq!(lua(&mut e, &format!("return readString({})", t.addr("name"))).unwrap(), ["=> MeMeticHero"]);
    assert_eq!(lua(&mut e, &format!("return readBytes({}, 2)", t.addr("name"))).unwrap(), ["=> 77, 101"]);

    // Writes are visible to the game.
    lua(&mut e, &format!("writeInteger({health}, 4321); writeDouble({}, 9.5)", t.addr("speed"))).unwrap();
    assert_eq!(t.get("health"), "4321");
    assert_eq!(t.get("speed"), "9.5");

    // AOBScan finds the player name ("MeMeticHero").
    let name = t.addr("name");
    let code = format!(
        "local r = AOBScan('4D 65 4D 65 74 69 63 48 65 72 6F'); local found = false; \
         for i = 0, r.Count - 1 do if tonumber(r[i], 16) == {name} then found = true end end; \
         r.destroy(); return r.Count >= 2, found"
    );
    // At least the .rodata literal and the heap copy; the heap copy must be among them.
    assert_eq!(lua(&mut e, &code).unwrap(), ["=> true, true"]);
    assert_eq!(lua(&mut e, "return AOBScanUnique('4D 65 4D 65 74 69 63 48 65 72 6F')").unwrap(), ["=> nil"], "not unique");

    // Freezing from Lua through a pointer chain.
    lua(&mut e, &format!("memetic.freeze('[[{world:X}]+18]', 'i32', 777)")).unwrap();
    t.cmd("hit 50");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(t.get("health"), "777");

    // State persists between chunks.
    lua(&mut e, &format!("function hp() return readInteger(getAddress(string.format('%X', {health}))) end")).unwrap();
    assert_eq!(lua(&mut e, "return hp()").unwrap(), ["=> 777"]);
}

#[test]
fn lua_is_sandboxed() {
    let mut e = Engine::new();
    for code in ["io.open('/etc/passwd')", "os.execute('true')", "require('os')", "dofile('/etc/passwd')", "loadfile('/etc/passwd')"] {
        assert!(lua(&mut e, code).is_err(), "{code} should be blocked");
    }
    assert!(lua(&mut e, "return os.clock() >= 0, string.rep('a', 3), math.max(1, 2)").is_ok());
    let err = lua(&mut e, "error('boom')").unwrap_err();
    assert!(err.contains("boom"));
    // Without a process, reads return nil instead of failing.
    assert_eq!(lua(&mut e, "return readInteger(4096)").unwrap(), ["=> nil"]);
}
