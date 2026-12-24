//! Import `.CT` tables (XML).
//!
//! Semantics of the format:
//! * `<Offsets>` are stored as `offsets[0..n]` and resolved from the **last**
//!   one to the first (`for i:=offsetCount-1 downto 0`), so the first `<Offset>`
//!   in the file is the one added last.
//! * `<ShowAsSigned>` only overrides the global setting when present; without
//!   it we display integers as signed (what game values usually are).
//! * Hotkeys store Windows virtual-key codes.

use crate::pointer::{Op, PointerPath};
use crate::table::{Entry, Hotkey, HotkeyAction, Script, Table};
use memetic_scan::ValueType;
use roxmltree::{Document, Node};

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ImportReport {
    pub entries: usize,
    pub scripts: usize,
    pub groups: usize,
    pub hotkeys: usize,
    pub has_lua: bool,
    /// Entries that could not be imported, with the reason.
    pub skipped: Vec<String>,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} entries, {} Auto Assembler scripts, {} groups, {} hotkeys{}",
            self.entries,
            self.scripts,
            self.groups,
            self.hotkeys,
            if self.has_lua { ", table Lua script" } else { "" }
        );
        if !self.skipped.is_empty() {
            s.push_str(&format!("; {} skipped", self.skipped.len()));
        }
        s
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CtError {
    #[error("invalid XML: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("not a .CT table (root is <{0}>)")]
    NotCt(String),
}

fn child<'a>(n: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    n.children().find(|c| c.has_tag_name(name))
}

fn text<'a>(n: Node<'a, 'a>, name: &str) -> Option<String> {
    child(n, name).map(|c| c.text().unwrap_or("").to_owned())
}

/// `.CT` files write descriptions as `"Health"`.
fn unquote(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(t).to_owned()
}

/// Windows virtual-key code → key name used by MeMetic hotkeys.
pub fn vk_name(vk: u32) -> String {
    let named = match vk {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x10 | 0xA0 | 0xA1 => "Shift",
        0x11 | 0xA2 | 0xA3 => "Ctrl",
        0x12 | 0xA4 | 0xA5 => "Alt",
        0x13 => "Pause",
        0x14 => "CapsLock",
        0x1B => "Esc",
        0x20 => "Space",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x2D => "Insert",
        0x2E => "Delete",
        0x6A => "Num*",
        0x6B => "Num+",
        0x6D => "Num-",
        0x6E => "Num.",
        0x6F => "Num/",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).unwrap().to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => format!("VK_{vk:02X}"),
    }
}

fn value_type(vt: &str, signed: bool) -> Option<ValueType> {
    Some(match (vt.trim().to_ascii_lowercase().as_str(), signed) {
        ("byte", true) => ValueType::I8,
        ("byte", false) => ValueType::U8,
        ("2 bytes", true) => ValueType::I16,
        ("2 bytes", false) => ValueType::U16,
        ("4 bytes", true) => ValueType::I32,
        ("4 bytes", false) => ValueType::U32,
        ("8 bytes", true) => ValueType::I64,
        ("8 bytes", false) => ValueType::U64,
        ("float", _) => ValueType::F32,
        ("double", _) => ValueType::F64,
        // Shown as an address; 32-bit games only use the low half.
        ("pointer", _) => ValueType::U64,
        _ => return None,
    })
}

fn parse_offset(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    let v = i64::from_str_radix(t, 16).ok()?;
    Some(if neg { -v } else { v })
}

struct Ctx {
    table: Table,
    report: ImportReport,
}

fn walk(ctx: &mut Ctx, entries: Node, group: Option<&str>) {
    for e in entries.children().filter(|c| c.has_tag_name("CheatEntry")) {
        let desc = text(e, "Description").map(|d| unquote(&d)).unwrap_or_default();
        let vt = text(e, "VariableType").unwrap_or_default();
        let is_group = text(e, "GroupHeader").as_deref() == Some("1");
        let path_here = match group {
            Some(g) => format!("{g} / {desc}"),
            None => desc.clone(),
        };

        if vt.eq_ignore_ascii_case("Auto Assembler Script") {
            let code = text(e, "AssemblerScript").unwrap_or_default();
            ctx.table.scripts.push(Script { description: desc.clone(), group: group.map(str::to_owned), code });
            ctx.report.scripts += 1;
        } else if is_group && text(e, "Address").is_none() {
            ctx.report.groups += 1;
        } else {
            match entry(e, &desc, &vt, group) {
                Ok(en) => {
                    ctx.report.hotkeys += en.hotkeys.len();
                    ctx.table.entries.push(en);
                    ctx.report.entries += 1;
                }
                Err(why) => ctx.report.skipped.push(format!("{path_here}: {why}")),
            }
        }
        if let Some(children) = child(e, "CheatEntries") {
            walk(ctx, children, Some(&path_here));
        }
    }
}

fn entry(e: Node, desc: &str, vt: &str, group: Option<&str>) -> Result<Entry, String> {
    let signed = text(e, "ShowAsSigned").is_none_or(|s| s == "1");
    let ty = value_type(vt, signed).ok_or_else(|| {
        let custom = text(e, "CustomType").map(|c| format!(" ({c})")).unwrap_or_default();
        format!("type {vt:?}{custom} not supported yet")
    })?;
    let addr = text(e, "Address").ok_or("no address")?;
    let mut path = PointerPath::parse(addr.trim()).map_err(|err| err.to_string())?;
    if let Some(offs) = child(e, "Offsets") {
        let list: Vec<&str> = offs.children().filter(|c| c.has_tag_name("Offset")).map(|c| c.text().unwrap_or("")).collect();
        // Last offset in the file is applied first (see module docs).
        for o in list.iter().rev() {
            let v = parse_offset(o).ok_or_else(|| format!("offset {o:?} is an expression, not supported yet"))?;
            path.ops.push(Op::Deref);
            if v != 0 {
                path.ops.push(Op::Add(v));
            }
        }
    }
    let mut hotkeys = Vec::new();
    if let Some(hks) = child(e, "Hotkeys") {
        for hk in hks.children().filter(|c| c.has_tag_name("Hotkey")) {
            let action = match text(hk, "Action").as_deref().map(str::trim) {
                Some("Activate") => HotkeyAction::Freeze,
                Some("Deactivate") => HotkeyAction::Unfreeze,
                Some("Set Value") => HotkeyAction::SetValue,
                Some("Increase Value") => HotkeyAction::IncreaseValue,
                Some("Decrease Value") => HotkeyAction::DecreaseValue,
                _ => HotkeyAction::ToggleFreeze,
            };
            let keys = child(hk, "Keys")
                .map(|k| {
                    k.children()
                        .filter(|c| c.has_tag_name("Key"))
                        .filter_map(|c| c.text()?.trim().parse::<u32>().ok())
                        .map(vk_name)
                        .collect()
                })
                .unwrap_or_default();
            hotkeys.push(Hotkey { action, keys, value: text(hk, "Value").filter(|v| !v.is_empty()) });
        }
    }
    Ok(Entry {
        description: desc.to_owned(),
        address: path,
        ty,
        freeze: None,
        hex: text(e, "ShowAsHex").as_deref() == Some("1"),
        group: group.map(str::to_owned),
        hotkeys,
        encoding: None,
        alternatives: Vec::new(),
    })
}

/// Convert a `.CT` document into a MeMetic table.
pub fn import(xml: &str) -> Result<(Table, ImportReport), CtError> {
    let doc = Document::parse(xml)?;
    let root = doc.root_element();
    if !root.has_tag_name("CheatTable") {
        return Err(CtError::NotCt(root.tag_name().name().to_owned()));
    }
    let mut ctx = Ctx { table: Table::default(), report: ImportReport::default() };
    if let Some(entries) = child(root, "CheatEntries") {
        walk(&mut ctx, entries, None);
    }
    if let Some(lua) = text(root, "LuaScript").filter(|l| !l.trim().is_empty()) {
        ctx.table.lua = Some(lua);
        ctx.report.has_lua = true;
    }
    Ok((ctx.table, ctx.report))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<CheatTable>
  <CheatEntries>
    <CheatEntry>
      <ID>0</ID>
      <Description>"Infinite Health"</Description>
      <VariableType>Auto Assembler Script</VariableType>
      <AssemblerScript>[ENABLE]
aobscan(hp, 89 83 ?? ?? 00 00)
registersymbol(hp)
[DISABLE]
unregistersymbol(hp)
</AssemblerScript>
    </CheatEntry>
    <CheatEntry>
      <ID>1</ID>
      <Description>"Player"</Description>
      <Options moHideChildren="1"/>
      <GroupHeader>1</GroupHeader>
      <CheatEntries>
        <CheatEntry>
          <ID>2</ID>
          <Description>"Health"</Description>
          <ShowAsSigned>0</ShowAsSigned>
          <VariableType>4 Bytes</VariableType>
          <Address>"Game.exe"+01A2B3C4</Address>
          <Offsets>
            <Offset>8</Offset>
            <Offset>10</Offset>
          </Offsets>
          <Hotkeys>
            <Hotkey>
              <Action>Set Value</Action>
              <Keys><Key>17</Key><Key>112</Key></Keys>
              <Value>999</Value>
              <ID>0</ID>
            </Hotkey>
            <Hotkey>
              <Action>Toggle Activation</Action>
              <Keys><Key>97</Key></Keys>
              <ID>1</ID>
            </Hotkey>
          </Hotkeys>
        </CheatEntry>
        <CheatEntry>
          <ID>3</ID>
          <Description>"Speed"</Description>
          <VariableType>Float</VariableType>
          <Address>UnityPlayer.dll+1234</Address>
        </CheatEntry>
        <CheatEntry>
          <ID>4</ID>
          <Description>"Name"</Description>
          <VariableType>String</VariableType>
          <Length>16</Length>
          <Address>Game.exe+10</Address>
        </CheatEntry>
        <CheatEntry>
          <ID>5</ID>
          <Description>"Ammo"</Description>
          <VariableType>4 Bytes</VariableType>
          <Address>Game.exe+20</Address>
          <Offsets><Offset>-8</Offset></Offsets>
        </CheatEntry>
      </CheatEntries>
    </CheatEntry>
  </CheatEntries>
  <LuaScript>print("hello from table")</LuaScript>
</CheatTable>
"#;

    #[test]
    fn imports_sample() {
        let (t, r) = import(SAMPLE).unwrap();
        assert_eq!(r.entries, 3, "{r:?}");
        assert_eq!(r.scripts, 1);
        assert_eq!(r.groups, 1);
        assert_eq!(r.hotkeys, 2);
        assert!(r.has_lua);
        assert_eq!(r.skipped.len(), 1, "string type skipped");
        assert!(r.skipped[0].contains("Player / Name"));

        let hp = &t.entries[0];
        assert_eq!(hp.description, "Health");
        assert_eq!(hp.group.as_deref(), Some("Player"));
        assert_eq!(hp.ty, ValueType::U32, "ShowAsSigned=0 → unsigned");
        // XML offsets [8, 10]: 10 is applied first, 8 last.
        assert_eq!(hp.address.to_string(), "[[Game.exe+1A2B3C4]+10]+8");
        assert_eq!(hp.hotkeys[0], Hotkey { action: HotkeyAction::SetValue, keys: vec!["Ctrl".into(), "F1".into()], value: Some("999".into()) });
        assert_eq!(hp.hotkeys[1].keys, vec!["Num1"]);
        assert_eq!(hp.hotkeys[1].action, HotkeyAction::ToggleFreeze);

        assert_eq!(t.entries[1].ty, ValueType::F32);
        assert_eq!(t.entries[1].address.to_string(), "UnityPlayer.dll+1234");
        assert_eq!(t.entries[2].ty, ValueType::I32, "no ShowAsSigned → signed");
        assert_eq!(t.entries[2].address.to_string(), "[Game.exe+20]+-8");

        assert!(t.scripts[0].code.contains("aobscan(hp"));
        assert_eq!(t.lua.as_deref(), Some("print(\"hello from table\")"));

        // Survives a round trip through .mmt.
        let back = Table::from_toml(&t.to_toml().unwrap()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn rejects_non_ct() {
        assert!(matches!(import("<html/>"), Err(CtError::NotCt(_))));
        assert!(import("not xml").is_err());
    }

    #[test]
    fn vk_names() {
        assert_eq!(vk_name(0x41), "A");
        assert_eq!(vk_name(0x70), "F1");
        assert_eq!(vk_name(0x87), "F24");
        assert_eq!(vk_name(0x61), "Num1");
        assert_eq!(vk_name(0xA2), "Ctrl");
        assert_eq!(vk_name(0xFF), "VK_FF");
    }
}
