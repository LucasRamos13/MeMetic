//! Background thread that keeps frozen values in place.
//!
//! Items hold a pointer path (with its module base already resolved), so a
//! frozen `[[Game.exe+10]+8]+4` follows the object when the game reallocates it.

use memetic_core::ProcessMemory;
use memetic_os_linux::LinuxProcess;
use memetic_scan::ValueType;
use memetic_table::PointerPath;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const INTERVAL: Duration = Duration::from_millis(20);

#[derive(Clone)]
pub struct Item {
    /// Identity used to replace/remove (e.g. `"entry:3"` or the expression).
    pub key: String,
    pub path: PointerPath,
    pub ty: ValueType,
    pub bytes: Vec<u8>,
    /// Only write while the u64 at this path equals the value (e.g. Python: the
    /// slot still points to a float object, so a moved slot is never clobbered).
    pub guard: Option<(PointerPath, u64)>,
}

#[derive(Default)]
struct State {
    proc: Option<Arc<LinuxProcess>>,
    ptr_size: usize,
    items: Vec<Item>,
}

pub struct Freezer {
    state: Arc<Mutex<State>>,
}

impl Freezer {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(State { ptr_size: 8, ..Default::default() }));
        let s = state.clone();
        std::thread::spawn(move || {
            loop {
                {
                    let g = s.lock().unwrap();
                    if let Some(p) = &g.proc {
                        for it in &g.items {
                            // Chains may be temporarily invalid (loading screens); just retry next tick.
                            if let Some((guard, expected)) = &it.guard {
                                let ok = guard
                                    .resolve(&**p, g.ptr_size, |_| None)
                                    .ok()
                                    .and_then(|a| p.read_pod::<u64>(a).ok())
                                    == Some(*expected);
                                if !ok {
                                    continue;
                                }
                            }
                            if let Ok(addr) = it.path.resolve(&**p, g.ptr_size, |_| None) {
                                let _ = p.write(addr, &it.bytes);
                            }
                        }
                    }
                }
                std::thread::sleep(INTERVAL);
            }
        });
        Self { state }
    }

    pub fn set_process(&self, proc: Option<Arc<LinuxProcess>>, ptr_size: usize) {
        let mut g = self.state.lock().unwrap();
        g.proc = proc;
        g.ptr_size = ptr_size;
        g.items.clear();
    }

    pub fn insert(&self, item: Item) {
        let mut g = self.state.lock().unwrap();
        g.items.retain(|i| i.key != item.key);
        g.items.push(item);
    }

    pub fn remove(&self, key: &str) -> bool {
        let mut g = self.state.lock().unwrap();
        let before = g.items.len();
        g.items.retain(|i| i.key != key);
        g.items.len() != before
    }

    pub fn clear(&self) {
        self.state.lock().unwrap().items.clear();
    }

    pub fn contains(&self, key: &str) -> bool {
        self.state.lock().unwrap().items.iter().any(|i| i.key == key)
    }

    pub fn items(&self) -> Vec<Item> {
        self.state.lock().unwrap().items.clone()
    }
}
