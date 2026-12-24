//! Scalar value types the scanner understands.

use memetic_core::Pod;
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValueType {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
}

impl ValueType {
    pub const ALL: [ValueType; 10] = [
        Self::I8,
        Self::I16,
        Self::I32,
        Self::I64,
        Self::U8,
        Self::U16,
        Self::U32,
        Self::U64,
        Self::F32,
        Self::F64,
    ];

    pub fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 => 8,
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    /// Parse user input (decimal, `0x` hex, negative numbers, floats) as this type.
    pub fn parse(self, s: &str) -> Result<Value, ParseValueError> {
        let s = s.trim();
        let err = || ParseValueError { input: s.to_owned(), ty: self };
        macro_rules! int {
            ($t:ty, $v:ident) => {{
                let (neg, body) = match s.strip_prefix('-') {
                    Some(b) => (true, b),
                    None => (false, s),
                };
                let mag: i128 = match body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
                    Some(h) => i128::from_str_radix(h, 16).map_err(|_| err())?,
                    None => body.parse().map_err(|_| err())?,
                };
                let v = if neg { -mag } else { mag };
                // Accept both signed and unsigned spellings of the same bit pattern
                // (e.g. -1 or 0xFFFFFFFF for u32/i32).
                let bits = <$t>::BITS;
                let min = -(1i128 << (bits - 1));
                let max = (1i128 << bits) - 1;
                if v < min || v > max {
                    return Err(err());
                }
                Value::$v(v as $t)
            }};
        }
        Ok(match self {
            Self::I8 => int!(i8, I8),
            Self::I16 => int!(i16, I16),
            Self::I32 => int!(i32, I32),
            Self::I64 => int!(i64, I64),
            Self::U8 => int!(u8, U8),
            Self::U16 => int!(u16, U16),
            Self::U32 => int!(u32, U32),
            Self::U64 => int!(u64, U64),
            Self::F32 => Value::F32(s.parse().map_err(|_| err())?),
            Self::F64 => Value::F64(s.parse().map_err(|_| err())?),
        })
    }

    /// Decode a value of this type from native-endian bytes.
    pub fn decode(self, b: &[u8]) -> Value {
        macro_rules! d {
            ($t:ty, $v:ident) => {
                Value::$v(<$t>::from_ne_bytes(b[..size_of::<$t>()].try_into().unwrap()))
            };
        }
        match self {
            Self::I8 => d!(i8, I8),
            Self::I16 => d!(i16, I16),
            Self::I32 => d!(i32, I32),
            Self::I64 => d!(i64, I64),
            Self::U8 => d!(u8, U8),
            Self::U16 => d!(u16, U16),
            Self::U32 => d!(u32, U32),
            Self::U64 => d!(u64, U64),
            Self::F32 => d!(f32, F32),
            Self::F64 => d!(f64, F64),
        }
    }
}

impl fmt::Display for ValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for ValueType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let l = s.to_ascii_lowercase();
        let t = match l.as_str() {
            "i8" | "byte" => Self::I8,
            "i16" | "short" | "2bytes" => Self::I16,
            "i32" | "int" | "4bytes" => Self::I32,
            "i64" | "long" | "8bytes" => Self::I64,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "f32" | "float" => Self::F32,
            "f64" | "double" => Self::F64,
            _ => return Err(format!("unknown value type {s:?} (try i32, f32, f64, i64, u8...)")),
        };
        Ok(t)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{input:?} is not a valid {ty}")]
pub struct ParseValueError {
    pub input: String,
    pub ty: ValueType,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    F32(f32),
    F64(f64),
}

impl Value {
    pub fn value_type(&self) -> ValueType {
        match self {
            Self::I8(_) => ValueType::I8,
            Self::I16(_) => ValueType::I16,
            Self::I32(_) => ValueType::I32,
            Self::I64(_) => ValueType::I64,
            Self::U8(_) => ValueType::U8,
            Self::U16(_) => ValueType::U16,
            Self::U32(_) => ValueType::U32,
            Self::U64(_) => ValueType::U64,
            Self::F32(_) => ValueType::F32,
            Self::F64(_) => ValueType::F64,
        }
    }

    /// Native-endian bytes, ready to write into the target.
    pub fn to_bytes(&self) -> Vec<u8> {
        match *self {
            Self::I8(v) => v.to_ne_bytes().to_vec(),
            Self::I16(v) => v.to_ne_bytes().to_vec(),
            Self::I32(v) => v.to_ne_bytes().to_vec(),
            Self::I64(v) => v.to_ne_bytes().to_vec(),
            Self::U8(v) => v.to_ne_bytes().to_vec(),
            Self::U16(v) => v.to_ne_bytes().to_vec(),
            Self::U32(v) => v.to_ne_bytes().to_vec(),
            Self::U64(v) => v.to_ne_bytes().to_vec(),
            Self::F32(v) => v.to_ne_bytes().to_vec(),
            Self::F64(v) => v.to_ne_bytes().to_vec(),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::I8(v) => write!(f, "{v}"),
            Self::I16(v) => write!(f, "{v}"),
            Self::I32(v) => write!(f, "{v}"),
            Self::I64(v) => write!(f, "{v}"),
            Self::U8(v) => write!(f, "{v}"),
            Self::U16(v) => write!(f, "{v}"),
            Self::U32(v) => write!(f, "{v}"),
            Self::U64(v) => write!(f, "{v}"),
            Self::F32(v) => write!(f, "{v}"),
            Self::F64(v) => write!(f, "{v}"),
        }
    }
}

/// Tolerance implied by how a float was typed, in "rounded" mode: `100` matches 99.5..100.5, `50.5` matches 50.45..50.55.
pub fn float_tolerance_for(input: &str) -> f64 {
    let s = input.trim();
    let mantissa = s.split(['e', 'E']).next().unwrap_or(s);
    let decimals = mantissa.split_once('.').map_or(0, |(_, d)| d.len());
    0.5 * 10f64.powi(-(decimals as i32))
}

/// Operations the comparison kernels need, implemented for every scalar type.
pub trait Scalar: Pod + PartialOrd + Send + Sync + 'static {
    fn load(b: &[u8]) -> Self {
        debug_assert!(b.len() >= size_of::<Self>());
        // SAFETY: caller guarantees `b` holds at least size_of::<Self>() bytes; Pod accepts any bits.
        unsafe { std::ptr::read_unaligned(b.as_ptr().cast()) }
    }
    /// Equality, with `tol` used only by floats.
    fn eq_tol(a: Self, b: Self, tol: f64) -> bool;
    /// `a + b`, wrapping for integers.
    fn add(a: Self, b: Self) -> Self;
    fn sub(a: Self, b: Self) -> Self;
}

macro_rules! scalar_int {
    ($($t:ty),*) => {$(
        impl Scalar for $t {
            #[inline(always)]
            fn eq_tol(a: Self, b: Self, _: f64) -> bool { a == b }
            #[inline(always)]
            fn add(a: Self, b: Self) -> Self { a.wrapping_add(b) }
            #[inline(always)]
            fn sub(a: Self, b: Self) -> Self { a.wrapping_sub(b) }
        }
    )*};
}
scalar_int!(i8, i16, i32, i64, u8, u16, u32, u64);

macro_rules! scalar_float {
    ($($t:ty),*) => {$(
        impl Scalar for $t {
            #[inline(always)]
            fn eq_tol(a: Self, b: Self, tol: f64) -> bool { ((a - b) as f64).abs() <= tol }
            #[inline(always)]
            fn add(a: Self, b: Self) -> Self { a + b }
            #[inline(always)]
            fn sub(a: Self, b: Self) -> Self { a - b }
        }
    )*};
}
scalar_float!(f32, f64);

/// Run `$body` with `$T` bound to the Rust type of a [`ValueType`].
#[macro_export]
macro_rules! with_scalar {
    ($vt:expr, $T:ident => $body:expr) => {
        match $vt {
            $crate::ValueType::I8 => { type $T = i8; $body }
            $crate::ValueType::I16 => { type $T = i16; $body }
            $crate::ValueType::I32 => { type $T = i32; $body }
            $crate::ValueType::I64 => { type $T = i64; $body }
            $crate::ValueType::U8 => { type $T = u8; $body }
            $crate::ValueType::U16 => { type $T = u16; $body }
            $crate::ValueType::U32 => { type $T = u32; $body }
            $crate::ValueType::U64 => { type $T = u64; $body }
            $crate::ValueType::F32 => { type $T = f32; $body }
            $crate::ValueType::F64 => { type $T = f64; $body }
        }
    };
}

/// Convert a [`Value`] into a concrete scalar, casting numerically if the types differ.
pub fn value_as<T: Scalar + FromValue>(v: Value) -> T {
    T::from_value(v)
}

pub trait FromValue {
    fn from_value(v: Value) -> Self;
}

macro_rules! from_value {
    ($($t:ty),*) => {$(
        impl FromValue for $t {
            fn from_value(v: Value) -> Self {
                match v {
                    Value::I8(x) => x as $t,
                    Value::I16(x) => x as $t,
                    Value::I32(x) => x as $t,
                    Value::I64(x) => x as $t,
                    Value::U8(x) => x as $t,
                    Value::U16(x) => x as $t,
                    Value::U32(x) => x as $t,
                    Value::U64(x) => x as $t,
                    Value::F32(x) => x as $t,
                    Value::F64(x) => x as $t,
                }
            }
        }
    )*};
}
from_value!(i8, i16, i32, i64, u8, u16, u32, u64, f32, f64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ints() {
        assert_eq!(ValueType::I32.parse("100").unwrap(), Value::I32(100));
        assert_eq!(ValueType::I32.parse("-5").unwrap(), Value::I32(-5));
        assert_eq!(ValueType::I32.parse("0xFFFFFFFF").unwrap(), Value::I32(-1));
        assert_eq!(ValueType::U8.parse("255").unwrap(), Value::U8(255));
        assert_eq!(ValueType::U8.parse("-1").unwrap(), Value::U8(255));
        assert!(ValueType::U8.parse("256").is_err());
        assert!(ValueType::I8.parse("abc").is_err());
    }

    #[test]
    fn tolerance() {
        assert_eq!(float_tolerance_for("100"), 0.5);
        assert!((float_tolerance_for("50.5") - 0.05).abs() < 1e-12);
        assert!((float_tolerance_for("1.25") - 0.005).abs() < 1e-12);
    }

    #[test]
    fn decode_roundtrip() {
        for v in [Value::I32(-7), Value::F64(1.25), Value::U16(65535)] {
            assert_eq!(v.value_type().decode(&v.to_bytes()), v);
        }
    }
}
