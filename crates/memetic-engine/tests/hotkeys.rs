//! Global hotkeys end to end with a virtual keyboard (uinput).
//! Injects Shift+F24 system-wide (harmless), so it is opt-in:
//! `cargo test -p memetic-engine --test hotkeys -- --ignored`
#![cfg(target_os = "linux")]

use memetic_engine::protocol::Data;
use memetic_engine::{Engine, Request};
use memetic_testtarget::Target;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::time::Duration;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_F24: u16 = 194;

struct VirtualKeyboard(File);

impl VirtualKeyboard {
    fn new() -> std::io::Result<Self> {
        let f = OpenOptions::new().write(true).open("/dev/uinput")?;
        let fd = f.as_raw_fd();
        // SAFETY: uinput ioctls with integer arguments on an open uinput fd.
        unsafe {
            libc::ioctl(fd, 0x4004_5564, EV_KEY as libc::c_int); // UI_SET_EVBIT
            libc::ioctl(fd, 0x4004_5565, KEY_LEFTSHIFT as libc::c_int); // UI_SET_KEYBIT
            libc::ioctl(fd, 0x4004_5565, KEY_F24 as libc::c_int);
        }
        // struct uinput_user_dev: name[80], input_id (4×u16), ff_effects_max u32, abs arrays 4×64 i32.
        let mut dev = vec![0u8; 80 + 8 + 4 + 4 * 64 * 4];
        dev[..23].copy_from_slice(b"memetic-test-keyboard\0\0");
        dev[80..82].copy_from_slice(&0x06u16.to_ne_bytes()); // BUS_VIRTUAL
        (&f).write_all(&dev)?;
        // SAFETY: UI_DEV_CREATE.
        if unsafe { libc::ioctl(fd, 0x5501) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(f))
    }

    fn emit(&mut self, ty: u16, code: u16, value: i32) {
        let mut ev = [0u8; 24];
        ev[16..18].copy_from_slice(&ty.to_ne_bytes());
        ev[18..20].copy_from_slice(&code.to_ne_bytes());
        ev[20..24].copy_from_slice(&value.to_ne_bytes());
        self.0.write_all(&ev).unwrap();
    }

    fn key(&mut self, code: u16, down: bool) {
        self.emit(EV_KEY, code, down as i32);
        self.emit(EV_SYN, 0, 0);
        std::thread::sleep(Duration::from_millis(30));
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        // SAFETY: UI_DEV_DESTROY.
        unsafe { libc::ioctl(self.0.as_raw_fd(), 0x5502) };
    }
}

#[test]
#[ignore = "injects Shift+F24 through /dev/uinput"]
fn shift_f24_toggles_freeze() {
    let mut kb = VirtualKeyboard::new().expect("need write access to /dev/uinput");
    std::thread::sleep(Duration::from_millis(500)); // let udev create /dev/input/eventN

    let mut t = Target::spawn();
    let engine = Engine::shared();
    let call = |r: Request| engine.lock().unwrap().handle(r);
    call(Request::Attach { target: t.pid().to_string() }).unwrap();
    call(Request::TableAdd { addr: format!("{:X}", t.addr("health")), ty: "i32".into(), description: Some("hp".into()) }).unwrap();
    call(Request::HotkeyBind { index: 0, action: "toggle".into(), keys: "Shift+F24".into(), value: Some("555".into()) }).unwrap();
    call(Request::HotkeyBind { index: 0, action: "inc".into(), keys: "F24".into(), value: Some("10".into()) }).unwrap();
    let st = call(Request::Hotkeys { enable: Some(true) }).unwrap();
    let Data::Hotkeys(h) = st.data else { panic!() };
    assert!(h.enabled && h.devices > 0);
    // udev applies the 'input' group shortly after creation; the listener rescans every 3 s.
    std::thread::sleep(Duration::from_millis(3500));

    // Shift+F24 → freeze at 555.
    kb.key(KEY_LEFTSHIFT, true);
    kb.key(KEY_F24, true);
    kb.key(KEY_F24, false);
    kb.key(KEY_LEFTSHIFT, false);
    std::thread::sleep(Duration::from_millis(200));
    t.cmd("hit 40");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(t.get("health"), "555", "frozen by the hotkey");

    // F24 alone → "inc 10" keeps the freeze, at 565.
    kb.key(KEY_F24, true);
    kb.key(KEY_F24, false);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(t.get("health"), "565");

    // Shift+F24 again → unfrozen; the game changes it freely.
    kb.key(KEY_LEFTSHIFT, true);
    kb.key(KEY_F24, true);
    kb.key(KEY_F24, false);
    kb.key(KEY_LEFTSHIFT, false);
    std::thread::sleep(Duration::from_millis(200));
    t.cmd("hit 5");
    assert_eq!(t.get("health"), "560");

    let events = call(Request::Events).unwrap().messages;
    assert_eq!(events.len(), 3, "{events:?}");
    assert!(events[0].contains("frozen") && events[2].contains("unfrozen"), "{events:?}");

    // Disabling stops reacting.
    call(Request::Hotkeys { enable: Some(false) }).unwrap();
    kb.key(KEY_F24, true);
    kb.key(KEY_F24, false);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(t.get("health"), "560");
}
