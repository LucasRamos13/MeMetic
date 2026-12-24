//! The `.mmt` table format: plain TOML, friendly to git diffs and hand editing.
//!
//! ```toml
//! format = 1
//!
//! [game]
//! name = "Some Indie Game"
//! process = "Game.exe"
//!
//! [[entry]]
//! description = "Health"
//! address = "[[Game.exe+1A2B40]+10]+8"
//! type = "i32"
//! freeze = "100"          # optional: frozen at this value when the table loads
//! ```

use crate::pointer::{PathError, PointerPath};
use memetic_scan::ValueType;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::Path;

pub const TABLE_FORMAT: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum TableError {
    #[error("cannot read/write table: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid table: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("cannot serialise table: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("table format {0} is newer than this MeMetic supports ({TABLE_FORMAT})")]
    TooNew(u32),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Process name to attach to (`Game.exe`, `game.x86_64`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub description: String,
    #[serde(serialize_with = "ser_path", deserialize_with = "de_path")]
    pub address: PointerPath,
    #[serde(rename = "type", serialize_with = "ser_type", deserialize_with = "de_type")]
    pub ty: ValueType,
    /// Value to keep frozen, as typed by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hex: bool,
    /// Group path ("Player / Stats"), from `.CT` group headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hotkeys: Vec<Hotkey>,
    /// Engine encoding of the stored value (`smi`, `godot`, `lua54`, `python`...; see memetic-engines).
    /// `python`: the address is `[slot]+off`; writes/freezes go through the slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    /// Other pointer chains that led to the same value when it was made permanent.
    /// In a new run of the game, the address most of them agree on wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty", serialize_with = "ser_paths", deserialize_with = "de_paths")]
    pub alternatives: Vec<PointerPath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    ToggleFreeze,
    Freeze,
    Unfreeze,
    SetValue,
    IncreaseValue,
    DecreaseValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hotkey {
    pub action: HotkeyAction,
    /// Key names, e.g. ["Ctrl", "F1"].
    pub keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// An Auto Assembler script (kept verbatim; executed by the AA engine).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Script {
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Table {
    pub format: u32,
    #[serde(default, skip_serializing_if = "is_default_game")]
    pub game: GameInfo,
    #[serde(default, rename = "entry")]
    pub entries: Vec<Entry>,
    #[serde(default, rename = "script", skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<Script>,
    /// Table-level Lua script (runs when the table is loaded and the user allows it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lua: Option<String>,
}

fn is_default_game(g: &GameInfo) -> bool {
    *g == GameInfo::default()
}

impl Default for Table {
    fn default() -> Self {
        Self { format: TABLE_FORMAT, game: GameInfo::default(), entries: Vec::new(), scripts: Vec::new(), lua: None }
    }
}

impl Table {
    pub fn from_toml(text: &str) -> Result<Self, TableError> {
        let t: Table = toml::from_str(text)?;
        if t.format > TABLE_FORMAT {
            return Err(TableError::TooNew(t.format));
        }
        Ok(t)
    }

    pub fn to_toml(&self) -> Result<String, TableError> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, TableError> {
        Self::from_toml(&std::fs::read_to_string(path)?)
    }

    /// Write atomically (temp file + rename) so a crash never truncates a table.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), TableError> {
        let path = path.as_ref();
        let tmp = path.with_extension("mmt.tmp");
        std::fs::write(&tmp, self.to_toml()?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

fn ser_path<S: Serializer>(p: &PointerPath, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&p.to_string())
}
fn de_path<'de, D: Deserializer<'de>>(d: D) -> Result<PointerPath, D::Error> {
    let s = String::deserialize(d)?;
    PointerPath::parse(&s).map_err(|e: PathError| serde::de::Error::custom(e))
}
fn ser_paths<S: Serializer>(p: &[PointerPath], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(p.iter().map(ToString::to_string))
}
fn de_paths<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PointerPath>, D::Error> {
    Vec::<String>::deserialize(d)?
        .iter()
        .map(|s| PointerPath::parse(s).map_err(|e: PathError| serde::de::Error::custom(e)))
        .collect()
}
fn ser_type<S: Serializer>(t: &ValueType, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(t.name())
}
fn de_type<'de, D: Deserializer<'de>>(d: D) -> Result<ValueType, D::Error> {
    String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
format = 1

[game]
name = "Test"
process = "Game.exe"

[[entry]]
description = "Health"
address = "[[Game.exe+1A2B40]+10]+8"
type = "i32"
freeze = "100"

[[entry]]
description = "Speed"
address = "7FF6A0001234"
type = "float"
"#;

    #[test]
    fn parses_and_roundtrips() {
        let t = Table::from_toml(SAMPLE).unwrap();
        assert_eq!(t.game.process.as_deref(), Some("Game.exe"));
        assert_eq!(t.entries.len(), 2);
        assert_eq!(t.entries[0].address.depth(), 2);
        assert_eq!(t.entries[0].freeze.as_deref(), Some("100"));
        assert_eq!(t.entries[1].ty, ValueType::F32);
        let again = Table::from_toml(&t.to_toml().unwrap()).unwrap();
        assert_eq!(t, again);
        assert!(t.to_toml().unwrap().contains("address = \"[[Game.exe+1A2B40]+10]+8\""));
    }

    #[test]
    fn rejects_bad_tables() {
        assert!(Table::from_toml("format = 99").is_err());
        let bad_addr = "format = 1\n[[entry]]\ndescription='x'\naddress='[a+'\ntype='i32'";
        assert!(Table::from_toml(bad_addr).is_err());
        let bad_type = "format = 1\n[[entry]]\ndescription='x'\naddress='10'\ntype='i33'";
        assert!(Table::from_toml(bad_type).is_err());
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("memetic-table-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mmt");
        let t = Table::from_toml(SAMPLE).unwrap();
        t.save(&path).unwrap();
        assert_eq!(Table::load(&path).unwrap(), t);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
