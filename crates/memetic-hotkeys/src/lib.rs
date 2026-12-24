//! Global hotkeys read straight from the kernel's input devices (evdev).
//!
//! Works under Wayland (where X11-style global grabs don't exist), in
//! fullscreen games, and with gamepads — including Steam Input's virtual pad.
//! Needs read access to `/dev/input/event*` (the `input` group).
//!
//! Privacy: events are only compared against the configured combos and never
//! stored; the listener thread exists only while hotkeys are enabled.
#![cfg(target_os = "linux")]

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;
/// D-pad hats are reported as these key codes (same as BTN_DPAD_*).
const DPAD_UP: u16 = 0x220;
const DPAD_DOWN: u16 = 0x221;
const DPAD_LEFT: u16 = 0x222;
const DPAD_RIGHT: u16 = 0x223;

/// Linux key codes a key name can match (e.g. "Ctrl" → left or right Ctrl).
pub fn key_codes(name: &str) -> Option<Vec<u16>> {
    let n = name.trim();
    let lower = n.to_ascii_lowercase();
    let one = |c: u16| Some(vec![c]);
    // Letters and digits.
    if n.len() == 1 {
        let c = n.as_bytes()[0].to_ascii_uppercase();
        const ROWS: [(&[u8], u16); 3] = [(b"QWERTYUIOP", 16), (b"ASDFGHJKL", 30), (b"ZXCVBNM", 44)];
        for (row, start) in ROWS {
            if let Some(i) = row.iter().position(|&r| r == c) {
                return one(start + i as u16);
            }
        }
        if c.is_ascii_digit() {
            return one(if c == b'0' { 11 } else { (c - b'1') as u16 + 2 });
        }
    }
    if let Some(f) = lower.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
        return match f {
            1..=10 => one(58 + f),
            11 => one(87),
            12 => one(88),
            13..=24 => one(183 + f - 13),
            _ => None,
        };
    }
    if let Some(d) = lower.strip_prefix("num").and_then(|d| d.parse::<u16>().ok()) {
        const KP: [u16; 10] = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73];
        return KP.get(d as usize).map(|&c| vec![c]);
    }
    let codes: &[u16] = match lower.as_str() {
        "ctrl" | "control" => &[29, 97],
        "shift" => &[42, 54],
        "alt" => &[56, 100],
        "esc" | "escape" => &[1],
        "tab" => &[15],
        "enter" | "return" => &[28, 96],
        "space" => &[57],
        "backspace" => &[14],
        "capslock" => &[58],
        "pause" => &[119],
        "insert" => &[110],
        "delete" => &[111],
        "home" => &[102],
        "end" => &[107],
        "pageup" => &[104],
        "pagedown" => &[109],
        "up" => &[103],
        "down" => &[108],
        "left" => &[105],
        "right" => &[106],
        "num*" => &[55],
        "num+" => &[78],
        "num-" => &[74],
        "num." => &[83],
        "num/" => &[98],
        "-" => &[12],
        "=" => &[13],
        "[" => &[26],
        "]" => &[27],
        ";" => &[39],
        "'" => &[40],
        "`" => &[41],
        "\\" => &[43],
        "," => &[51],
        "." => &[52],
        "/" => &[53],
        // Gamepad (Linux gamepad API / xpad names).
        "pada" => &[0x130],
        "padb" => &[0x131],
        "padx" => &[0x133],
        "pady" => &[0x134],
        "padlb" => &[0x136],
        "padrb" => &[0x137],
        "padlt" => &[0x138],
        "padrt" => &[0x139],
        "padback" | "padselect" => &[0x13a],
        "padstart" => &[0x13b],
        "padguide" => &[0x13c],
        "padl3" => &[0x13d],
        "padr3" => &[0x13e],
        "padup" => &[DPAD_UP],
        "paddown" => &[DPAD_DOWN],
        "padleft" => &[DPAD_LEFT],
        "padright" => &[DPAD_RIGHT],
        _ => return None,
    };
    Some(codes.to_vec())
}

/// Validate a combo, e.g. `["Ctrl", "F1"]`; returns the unknown key names.
pub fn unknown_keys(keys: &[String]) -> Vec<String> {
    keys.iter().filter(|k| key_codes(k).is_none()).cloned().collect()
}

const MODIFIERS: [(&str, [u16; 2]); 3] = [("ctrl", [29, 97]), ("shift", [42, 54]), ("alt", [56, 100])];

/// A combo fires when its last key goes down while all its other keys are held,
/// and the held modifiers (Ctrl/Shift/Alt) are exactly the combo's: `F1` does not
/// fire on `Shift+F1`. Other held keys (e.g. W while walking) are ignored.
pub fn combo_matches(keys: &[String], pressed: &HashSet<u16>, just_pressed: u16) -> bool {
    let Some((last, others)) = keys.split_last() else { return false };
    let held = |codes: &[u16]| codes.iter().any(|k| pressed.contains(k));
    let modifiers_ok = MODIFIERS.iter().all(|(name, codes)| {
        let wanted = keys.iter().any(|k| k.eq_ignore_ascii_case(name) || (*name == "ctrl" && k.eq_ignore_ascii_case("control")));
        wanted == held(codes)
    });
    modifiers_ok
        && key_codes(last).is_some_and(|c| c.contains(&just_pressed))
        && others.iter().all(|m| key_codes(m).is_some_and(|c| held(&c)))
}

/// Background reader of every input device; `on_press(pressed, key)` runs on each key-down.
pub struct Listener {
    stop: Arc<AtomicBool>,
    devices: Arc<std::sync::atomic::AtomicUsize>,
}

impl Listener {
    pub fn start(on_press: impl Fn(&HashSet<u16>, u16) + Send + 'static) -> io::Result<Self> {
        // Fail early with a useful message if no device is readable.
        let n = open_devices(&mut HashMap::new());
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "cannot read /dev/input/event* (add your user to the 'input' group and log in again)",
            ));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let devices = Arc::new(std::sync::atomic::AtomicUsize::new(n));
        let (s, d) = (stop.clone(), devices.clone());
        std::thread::Builder::new().name("memetic-hotkeys".into()).spawn(move || run(s, d, on_press))?;
        Ok(Self { stop, devices })
    }

    /// Number of input devices being watched.
    pub fn device_count(&self) -> usize {
        self.devices.load(Ordering::Relaxed)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Open any new `/dev/input/event*`; returns how many are open.
fn open_devices(open: &mut HashMap<PathBuf, File>) -> usize {
    if let Ok(dir) = std::fs::read_dir("/dev/input") {
        for e in dir.flatten() {
            let p = e.path();
            if !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")) || open.contains_key(&p) {
                continue;
            }
            if let Ok(f) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&p) {
                open.insert(p, f);
            }
        }
    }
    open.len()
}

fn run(stop: Arc<AtomicBool>, count: Arc<std::sync::atomic::AtomicUsize>, on_press: impl Fn(&HashSet<u16>, u16)) {
    let mut devs: HashMap<PathBuf, File> = HashMap::new();
    let mut pressed: HashSet<u16> = HashSet::new();
    let mut last_rescan = Instant::now() - Duration::from_secs(60);
    let mut buf = [0u8; 24 * 64];
    while !stop.load(Ordering::SeqCst) {
        if last_rescan.elapsed() > Duration::from_secs(3) {
            count.store(open_devices(&mut devs), Ordering::Relaxed);
            last_rescan = Instant::now();
        }
        let paths: Vec<PathBuf> = devs.keys().cloned().collect();
        let mut fds: Vec<libc::pollfd> = paths.iter().map(|p| libc::pollfd { fd: devs[p].as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        // SAFETY: fds is a valid array of pollfd for its length.
        let r = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 200) };
        if r <= 0 {
            continue;
        }
        for (pfd, path) in fds.iter().zip(&paths) {
            if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                devs.remove(path); // unplugged
                continue;
            }
            if pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            let Some(f) = devs.get_mut(path) else { continue };
            let n = match f.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => {
                    devs.remove(path);
                    continue;
                }
            };
            // struct input_event on 64-bit: timeval (16) + type u16 + code u16 + value i32.
            for ev in buf[..n].as_chunks::<24>().0 {
                let ty = u16::from_ne_bytes([ev[16], ev[17]]);
                let code = u16::from_ne_bytes([ev[18], ev[19]]);
                let value = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
                let mut key_event = |code: u16, down: bool| {
                    if down {
                        // Stopped while blocked in poll: drop pending events.
                        if pressed.insert(code) && !stop.load(Ordering::SeqCst) {
                            on_press(&pressed, code);
                        }
                    } else {
                        pressed.remove(&code);
                    }
                };
                match (ty, code) {
                    // value: 1 = down, 0 = up, 2 = autorepeat (ignored).
                    (EV_KEY, _) if value != 2 => key_event(code, value == 1),
                    (EV_ABS, ABS_HAT0X) => {
                        key_event(DPAD_LEFT, value < 0);
                        key_event(DPAD_RIGHT, value > 0);
                    }
                    (EV_ABS, ABS_HAT0Y) => {
                        key_event(DPAD_UP, value < 0);
                        key_event(DPAD_DOWN, value > 0);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names() {
        assert_eq!(key_codes("A"), Some(vec![30]));
        assert_eq!(key_codes("q"), Some(vec![16]));
        assert_eq!(key_codes("M"), Some(vec![50]));
        assert_eq!(key_codes("1"), Some(vec![2]));
        assert_eq!(key_codes("0"), Some(vec![11]));
        assert_eq!(key_codes("F1"), Some(vec![59]));
        assert_eq!(key_codes("F10"), Some(vec![68]));
        assert_eq!(key_codes("F12"), Some(vec![88]));
        assert_eq!(key_codes("Num1"), Some(vec![79]));
        assert_eq!(key_codes("ctrl"), Some(vec![29, 97]));
        assert_eq!(key_codes("PadLB"), Some(vec![0x136]));
        assert_eq!(key_codes("VK_FF"), None);
        assert_eq!(unknown_keys(&["Ctrl".into(), "Banana".into()]), vec!["Banana"]);
    }

    #[test]
    fn combos() {
        let combo = vec!["Ctrl".to_string(), "F1".to_string()];
        let held: HashSet<u16> = [97, 59].into();
        assert!(combo_matches(&combo, &held, 59), "right ctrl + F1");
        assert!(!combo_matches(&combo, &[59].into(), 59), "F1 alone");
        assert!(!combo_matches(&combo, &held, 97), "fires on the last key only");
        let f1 = vec!["F1".to_string()];
        assert!(combo_matches(&f1, &[59, 17].into(), 59), "W held while walking is fine");
        assert!(!combo_matches(&f1, &[59, 42].into(), 59), "Shift+F1 is a different hotkey");
        assert!(!combo_matches(&combo, &[29, 42, 59].into(), 59), "Ctrl+Shift+F1 is not Ctrl+F1");
        let pad = vec!["PadLB".to_string(), "PadUp".to_string()];
        assert!(combo_matches(&pad, &[0x136, DPAD_UP].into(), DPAD_UP));
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use std::sync::Mutex;

    /// Debug aid: prints key-downs for a few seconds (inject keys meanwhile).
    #[test]
    #[ignore = "manual: needs key presses"]
    fn print_keys() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let l = Listener::start(move |p, k| s.lock().unwrap().push((k, p.len()))).unwrap();
        eprintln!("devices: {}", l.device_count());
        std::thread::sleep(Duration::from_secs(8));
        eprintln!("seen: {:?}", seen.lock().unwrap());
    }
}
