//! Table hotkeys: binding, enabling the evdev listener, firing actions.

use super::Engine;
use crate::protocol::{Data, HotkeyRow, HotkeyStatus, Reply};
use memetic_core::ProcessMemory;
use memetic_hotkeys::{Listener, combo_matches, unknown_keys};
use memetic_scan::{Value, ValueType};
use memetic_table::{Hotkey, HotkeyAction};
use std::collections::HashSet;

fn parse_action(s: &str) -> Result<HotkeyAction, String> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "toggle" | "toggle_freeze" => HotkeyAction::ToggleFreeze,
        "freeze" => HotkeyAction::Freeze,
        "unfreeze" => HotkeyAction::Unfreeze,
        "set" | "set_value" => HotkeyAction::SetValue,
        "inc" | "increase" | "increase_value" => HotkeyAction::IncreaseValue,
        "dec" | "decrease" | "decrease_value" => HotkeyAction::DecreaseValue,
        _ => return Err(format!("unknown action {s:?} (toggle, freeze, unfreeze, set, inc, dec)")),
    })
}

fn action_name(a: HotkeyAction) -> &'static str {
    match a {
        HotkeyAction::ToggleFreeze => "toggle",
        HotkeyAction::Freeze => "freeze",
        HotkeyAction::Unfreeze => "unfreeze",
        HotkeyAction::SetValue => "set",
        HotkeyAction::IncreaseValue => "inc",
        HotkeyAction::DecreaseValue => "dec",
    }
}

/// `cur + delta` (or minus) in the entry's type.
fn add_delta(ty: ValueType, cur: Value, delta: &str, negative: bool) -> Result<Value, String> {
    if ty.is_float() {
        let c: f64 = cur.to_string().parse().map_err(|_| "bad current value")?;
        let d: f64 = delta.parse().map_err(|_| format!("bad step {delta:?}"))?;
        ty.parse(&(if negative { c - d } else { c + d }).to_string()).map_err(|e| e.to_string())
    } else {
        let c: i128 = cur.to_string().parse().map_err(|_| "bad current value")?;
        let d: i128 = delta.parse().map_err(|_| format!("bad step {delta:?}"))?;
        ty.parse(&(if negative { c - d } else { c + d }).to_string()).map_err(|e| e.to_string())
    }
}

impl Engine {
    pub(super) fn hotkey_status(&self) -> Reply {
        let bindings = self
            .table
            .entries
            .iter()
            .enumerate()
            .flat_map(|(i, e)| {
                e.hotkeys.iter().map(move |h| HotkeyRow {
                    entry: i,
                    description: e.description.clone(),
                    action: action_name(h.action).into(),
                    keys: h.keys.join("+"),
                    value: h.value.clone(),
                    unknown_keys: unknown_keys(&h.keys),
                })
            })
            .collect();
        Reply::data(Data::Hotkeys(HotkeyStatus {
            enabled: self.hotkeys.is_some(),
            devices: self.hotkeys.as_ref().map_or(0, Listener::device_count),
            bindings,
        }))
    }

    pub(super) fn hotkeys_enable(&mut self, enable: Option<bool>) -> Result<Reply, String> {
        match enable {
            Some(true) if self.hotkeys.is_none() => {
                let me = self.me.clone().ok_or("hotkeys need a shared engine (internal error)")?;
                let listener = Listener::start(move |pressed, key| {
                    if let Some(engine) = me.upgrade() {
                        engine.lock().unwrap_or_else(|p| p.into_inner()).on_key(pressed, key);
                    }
                })
                .map_err(|e| e.to_string())?;
                self.hotkeys = Some(listener);
            }
            Some(false) => self.hotkeys = None,
            _ => {}
        }
        Ok(self.hotkey_status())
    }

    pub(super) fn hotkey_bind(&mut self, index: usize, action: &str, keys: &str, value: Option<String>) -> Result<Reply, String> {
        self.entry(index)?;
        let action = parse_action(action)?;
        let keys: Vec<String> = keys.split('+').map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).collect();
        let unknown = unknown_keys(&keys);
        if keys.is_empty() || !unknown.is_empty() {
            return Err(format!("unknown key(s) {unknown:?}; examples: Ctrl+F1, Alt+Num1, PadLB+PadUp"));
        }
        if matches!(action, HotkeyAction::SetValue) && value.is_none() {
            return Err("'set' needs a value".into());
        }
        self.table.entries[index].hotkeys.push(Hotkey { action, keys, value });
        let mut r = self.hotkey_status();
        if self.hotkeys.is_none() {
            r.messages.push("hotkeys are off: enable with 'hotkeys on'".into());
        }
        Ok(r)
    }

    pub(super) fn hotkey_unbind(&mut self, index: usize) -> Result<Reply, String> {
        self.entry(index)?;
        let n = std::mem::take(&mut self.table.entries[index].hotkeys).len();
        Ok(self.hotkey_status().with_msg(format!("[{index}] {n} hotkey(s) removed")))
    }

    /// Called by the listener thread on every key-down.
    fn on_key(&mut self, pressed: &HashSet<u16>, key: u16) {
        if self.hotkeys.is_none() {
            return; // disabled while the listener thread was delivering
        }
        let fired: Vec<(usize, Hotkey)> = self
            .table
            .entries
            .iter()
            .enumerate()
            .flat_map(|(i, e)| e.hotkeys.iter().filter(|h| combo_matches(&h.keys, pressed, key)).map(move |h| (i, h.clone())))
            .collect();
        for (i, hk) in fired {
            let msg = match self.fire(i, &hk) {
                Ok(m) => m,
                Err(e) => format!("hotkey {}: {e}", hk.keys.join("+")),
            };
            self.push_event(msg);
        }
    }

    fn fire(&mut self, i: usize, hk: &Hotkey) -> Result<String, String> {
        let e = self.entry(i)?.clone();
        let key = format!("entry:{i}");
        let frozen = self.freezer.contains(&key);
        let label = format!("[{i}] {}", e.description);
        match hk.action {
            HotkeyAction::ToggleFreeze if frozen => {
                self.handle(crate::Request::TableUnfreeze { index: i })?;
                Ok(format!("{label}: unfrozen"))
            }
            HotkeyAction::ToggleFreeze | HotkeyAction::Freeze => {
                self.table_freeze(i, hk.value.as_deref().or(e.freeze.as_deref()))?;
                Ok(format!("{label}: frozen"))
            }
            HotkeyAction::Unfreeze => {
                if frozen {
                    self.handle(crate::Request::TableUnfreeze { index: i })?;
                }
                Ok(format!("{label}: unfrozen"))
            }
            HotkeyAction::SetValue | HotkeyAction::IncreaseValue | HotkeyAction::DecreaseValue => {
                let new = match hk.action {
                    HotkeyAction::SetValue => e.ty.parse(hk.value.as_deref().unwrap_or("0")).map_err(|e| e.to_string())?,
                    _ => {
                        let addr = self.resolve(&e.address)?;
                        let (enc, raw) = super::entry_codec(&e);
                        let mut b = vec![0u8; raw.size()];
                        self.proc()?.read(addr, &mut b).map_err(|e| e.to_string())?;
                        let step = hk.value.as_deref().unwrap_or("1");
                        add_delta(e.ty, enc.decode(raw.decode(&b), e.ty), step, hk.action == HotkeyAction::DecreaseValue)?
                    }
                };
                // A frozen entry keeps its freeze, at the new value.
                if frozen {
                    self.table_freeze(i, Some(&new.to_string()))?;
                } else {
                    self.table_set(i, &new.to_string())?;
                }
                Ok(format!("{label} := {new}"))
            }
        }
    }

    pub(super) fn push_event(&mut self, msg: String) {
        self.events.push_back(msg);
        while self.events.len() > 100 {
            self.events.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deltas() {
        assert_eq!(add_delta(ValueType::I32, Value::I32(10), "5", false).unwrap(), Value::I32(15));
        assert_eq!(add_delta(ValueType::I32, Value::I32(10), "1", true).unwrap(), Value::I32(9));
        assert_eq!(add_delta(ValueType::F32, Value::F32(1.5), "0.25", false).unwrap(), Value::F32(1.75));
        assert!(add_delta(ValueType::U8, Value::U8(0), "1", true).is_ok(), "u8 accepts -1 as 255");
        assert!(parse_action("banana").is_err());
    }
}
