//! How game engines store numbers in place, so classic scans can find them.
//!
//! | encoding | engine | layout of a number |
//! |---|---|---|
//! | `smi` | V8 with pointer compression (Chrome, NW.js → RPG Maker MV/MZ, Electron) | 32-bit slot = `v << 1` |
//! | `smi64` | V8 without pointer compression (Node.js) | 64-bit slot = `v << 32` |
//! | `godot` | Godot 3/4 `Variant` | `u32 type` (2 = int, 3 = float) … payload at +8 |
//! | `gamemaker` | GameMaker `RValue` | `f64` + `u32 flags` + `u32 kind` (0 = real) |
//! | `lua54` | Lua 5.4 `TValue` | 8-byte value + tag byte (0x03 int, 0x13 float) |
//! | `lua53` | Lua 5.3 `TValue` | 8-byte value + tag (0x13 int, 0x03 float) |
//!
//! LuaJIT (LÖVE) and Unity/IL2CPP fields are plain doubles/ints: no encoding needed.

use memetic_scan::{Value, ValueType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    #[default]
    Plain,
    Smi,
    Smi64,
    Godot,
    GameMaker,
    Lua54,
    Lua53,
}

impl Encoding {
    pub const ALL: [Encoding; 7] = [Self::Plain, Self::Smi, Self::Smi64, Self::Godot, Self::GameMaker, Self::Lua54, Self::Lua53];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "plain" | "none" | "raw" => Self::Plain,
            "smi" | "v8" | "rpgmaker" => Self::Smi,
            "smi64" | "v8-64" | "node" => Self::Smi64,
            "godot" | "variant" => Self::Godot,
            "gamemaker" | "gm" | "rvalue" => Self::GameMaker,
            "lua54" | "lua" => Self::Lua54,
            "lua53" => Self::Lua53,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Smi => "smi",
            Self::Smi64 => "smi64",
            Self::Godot => "godot",
            Self::GameMaker => "gamemaker",
            Self::Lua54 => "lua54",
            Self::Lua53 => "lua53",
        }
    }

    /// Type actually stored in memory for a value the user thinks of as `user`.
    pub fn raw_type(self, user: ValueType) -> ValueType {
        match self {
            Self::Plain => user,
            Self::Smi => ValueType::I32,
            Self::Smi64 => ValueType::I64,
            Self::Godot | Self::Lua54 | Self::Lua53 => {
                if user.is_float() {
                    ValueType::F64
                } else {
                    ValueType::I64
                }
            }
            Self::GameMaker => ValueType::F64, // GML numbers are doubles
        }
    }

    /// The user-facing type for this encoding (smi only holds integers...).
    pub fn user_type(self, requested: ValueType) -> ValueType {
        match self {
            Self::Smi | Self::Smi64 => {
                if requested.is_float() {
                    ValueType::I32
                } else {
                    requested
                }
            }
            _ => requested,
        }
    }

    /// Bytes that must surround a raw value: (offset from the value, bytes).
    pub fn tag(self, user: ValueType) -> Option<(i64, Vec<u8>)> {
        match self {
            Self::Godot => Some((-8, vec![if user.is_float() { 3 } else { 2 }, 0, 0, 0])),
            Self::GameMaker => Some((12, vec![0, 0, 0, 0])),
            Self::Lua54 => Some((8, vec![if user.is_float() { 0x13 } else { 0x03 }])),
            Self::Lua53 => Some((8, vec![if user.is_float() { 0x03 } else { 0x13 }])),
            _ => None,
        }
    }

    /// User value → raw value as stored.
    pub fn encode(self, user: Value) -> Value {
        let as_i64 = |v: Value| -> i64 {
            match v {
                Value::F32(f) => f as i64,
                Value::F64(f) => f as i64,
                other => other.to_string().parse().unwrap_or(0),
            }
        };
        let as_f64 = |v: Value| -> f64 { v.to_string().parse().unwrap_or(0.0) };
        match self {
            Self::Plain => user,
            Self::Smi => Value::I32((as_i64(user) as i32).wrapping_shl(1)),
            Self::Smi64 => Value::I64(as_i64(user).wrapping_shl(32)),
            Self::Godot | Self::Lua54 | Self::Lua53 => {
                if user.value_type().is_float() {
                    Value::F64(as_f64(user))
                } else {
                    Value::I64(as_i64(user))
                }
            }
            Self::GameMaker => Value::F64(as_f64(user)),
        }
    }

    /// Raw stored value → user value of type `user`.
    pub fn decode(self, raw: Value, user: ValueType) -> Value {
        let back = |s: String| user.parse(&s).unwrap_or(raw);
        match (self, raw) {
            (Self::Plain, v) => v,
            (Self::Smi, Value::I32(r)) => back((r >> 1).to_string()),
            (Self::Smi64, Value::I64(r)) => back((r >> 32).to_string()),
            (_, Value::F64(f)) if !user.is_float() => back((f.round() as i64).to_string()),
            (_, v) => back(v.to_string()),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Plain => "plain values",
            Self::Smi => "V8 Smi, compressed pointers (NW.js/RPG Maker MV/MZ, Electron, Chrome)",
            Self::Smi64 => "V8 Smi, 64-bit (Node.js)",
            Self::Godot => "Godot Variant (int/float)",
            Self::GameMaker => "GameMaker RValue (real)",
            Self::Lua54 => "Lua 5.4 TValue",
            Self::Lua53 => "Lua 5.3 TValue",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let cases = [
            (Encoding::Smi, ValueType::I32, Value::I32(640), Value::I32(1280)),
            (Encoding::Smi, ValueType::I32, Value::I32(-3), Value::I32(-6)),
            (Encoding::Smi64, ValueType::I32, Value::I32(640), Value::I64(640 << 32)),
            (Encoding::Godot, ValueType::I32, Value::I32(640), Value::I64(640)),
            (Encoding::Godot, ValueType::F32, Value::F32(2.5), Value::F64(2.5)),
            (Encoding::GameMaker, ValueType::I32, Value::I32(640), Value::F64(640.0)),
            (Encoding::Lua54, ValueType::I64, Value::I64(7), Value::I64(7)),
        ];
        for (enc, user, v, raw) in cases {
            assert_eq!(enc.encode(v), raw, "{enc:?} encode {v:?}");
            assert_eq!(enc.raw_type(user), raw.value_type());
            assert_eq!(enc.decode(raw, user), v, "{enc:?} decode {raw:?}");
        }
        assert_eq!(Encoding::Lua54.tag(ValueType::I32), Some((8, vec![0x03])));
        assert_eq!(Encoding::Lua53.tag(ValueType::I32), Some((8, vec![0x13])));
        assert_eq!(Encoding::Godot.tag(ValueType::F64), Some((-8, vec![3, 0, 0, 0])));
        assert_eq!(Encoding::parse("RPGMaker"), Some(Encoding::Smi));
    }
}
