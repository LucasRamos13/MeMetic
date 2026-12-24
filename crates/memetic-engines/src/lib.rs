//! Engine-aware value access for games built on managed runtimes.

pub mod detect;
pub mod encoding;
pub mod guard;
pub mod python;

pub use encoding::Encoding;
