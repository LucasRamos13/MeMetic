//! Executable formats read straight from process memory, and module enumeration
//! that understands both native ELF libraries and PE images loaded by Wine/Proton.

pub mod elf;
mod modules;
pub mod pe;

pub use modules::{Module, ModuleFormat, enumerate_modules, find_module, parse_module_offset, resolve_module_offset};
