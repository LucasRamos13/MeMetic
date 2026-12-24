//! Cheat tables (`.mmt`, TOML) and pointer-path expressions.

pub mod ct;
mod pointer;
mod table;

pub use pointer::{Base, Op, PathError, PointerPath};
pub use table::{Entry, GameInfo, Hotkey, HotkeyAction, Script, TABLE_FORMAT, Table, TableError};
