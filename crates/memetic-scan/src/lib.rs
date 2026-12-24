//! MeMetic scan engine.
//!
//! ```ignore
//! let mut scan = Scan::first(&proc, ScanOptions::new(ValueType::I32), Compare::Exact(Value::I32(100)))?;
//! // ... value changes in game ...
//! scan.next(&proc, Compare::Decreased)?;
//! for r in scan.results() { println!("{:#x} = {}", r.address, r.value); }
//! ```

pub mod aob;
mod scan;
mod storage;
mod value;

pub use scan::{CHUNK_SIZE, Compare, RegionFilter, Result, Scan, ScanError, ScanOptions, ScanResult};
pub use aob::{Pattern, aob_scan};
pub use storage::Spill;
pub use value::{FromValue, ParseValueError, Scalar, Value, ValueType, float_tolerance_for, value_as};
