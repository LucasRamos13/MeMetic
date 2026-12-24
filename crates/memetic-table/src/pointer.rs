//! Address expressions (`.CT` table syntax).
//!
//! ```text
//! 7ff6a0001234                  absolute (hex, 0x optional)
//! Game.exe+1A2B                 module + offset
//! [Game.exe+1A2B]+10            read pointer at Game.exe+1A2B, add 0x10
//! [[Game.exe+1A2B]+10]+8        two-level pointer chain
//! [[libgame.so+40]+-8]          negative offsets with +-
//! "My Game.exe"+10              quoted names (spaces)
//! ```
//!
//! All numbers are hexadecimal. The chain is re-evaluated
//! every time, so it keeps working after the game reallocates the object.

use memetic_core::{Address, ProcessMemory};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Base {
    Absolute(Address),
    /// Module (or, later, symbol) name, resolved through a callback.
    Symbol(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add(i64),
    /// Replace the current address with the pointer stored there.
    Deref,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerPath {
    pub base: Base,
    pub ops: Vec<Op>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PathError {
    #[error("bad address expression {expr:?}: {msg}")]
    Syntax { expr: String, msg: &'static str },
    #[error("unknown module or symbol {0:?}")]
    UnknownSymbol(String),
    #[error("cannot read pointer at {0:#x}")]
    BadPointer(Address),
}

impl PointerPath {
    pub fn absolute(addr: Address) -> Self {
        Self { base: Base::Absolute(addr), ops: Vec::new() }
    }

    /// Number of dereferences (0 = static address).
    pub fn depth(&self) -> usize {
        self.ops.iter().filter(|o| **o == Op::Deref).count()
    }

    pub fn parse(expr: &str) -> Result<Self, PathError> {
        let mut p = Parser { s: expr.as_bytes(), i: 0, expr };
        let path = p.expr()?;
        p.ws();
        if p.i != p.s.len() {
            return Err(p.err("unexpected trailing characters"));
        }
        Ok(path)
    }

    /// Resolve the base only (module lookup), keeping the ops: lets callers
    /// re-evaluate the chain cheaply without module lookups (e.g. a freezer thread).
    pub fn with_resolved_base(&self, resolve: impl Fn(&str) -> Option<Address>) -> Result<Self, PathError> {
        let base = match &self.base {
            Base::Absolute(a) => *a,
            Base::Symbol(s) => resolve(s).ok_or_else(|| PathError::UnknownSymbol(s.clone()))?,
        };
        Ok(Self { base: Base::Absolute(base), ops: self.ops.clone() })
    }

    /// Evaluate the chain. `ptr_size` is 8 for 64-bit targets, 4 for 32-bit ones.
    pub fn resolve<M: ProcessMemory>(
        &self,
        mem: &M,
        ptr_size: usize,
        resolve_symbol: impl Fn(&str) -> Option<Address>,
    ) -> Result<Address, PathError> {
        let mut addr = match &self.base {
            Base::Absolute(a) => *a,
            Base::Symbol(s) => resolve_symbol(s).ok_or_else(|| PathError::UnknownSymbol(s.clone()))?,
        };
        for op in &self.ops {
            match *op {
                Op::Add(d) => addr = addr.wrapping_add_signed(d),
                Op::Deref => {
                    let mut b = [0u8; 8];
                    mem.read(addr, &mut b[..ptr_size]).map_err(|_| PathError::BadPointer(addr))?;
                    addr = u64::from_le_bytes(b);
                }
            }
        }
        Ok(addr)
    }
}

impl fmt::Display for PointerPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Rebuild "[[base+a]+b]+c" by opening one bracket per Deref.
        for _ in 0..self.depth() {
            f.write_str("[")?;
        }
        match &self.base {
            Base::Absolute(a) => write!(f, "{a:X}")?,
            Base::Symbol(s) if s.contains([' ', '+', ']', '[']) => write!(f, "\"{s}\"")?,
            Base::Symbol(s) => f.write_str(s)?,
        }
        for op in &self.ops {
            match op {
                Op::Add(d) if *d < 0 => write!(f, "+-{:X}", d.unsigned_abs())?,
                Op::Add(d) => write!(f, "+{d:X}")?,
                Op::Deref => f.write_str("]")?,
            }
        }
        Ok(())
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    expr: &'a str,
}

impl Parser<'_> {
    fn err(&self, msg: &'static str) -> PathError {
        PathError::Syntax { expr: self.expr.to_owned(), msg }
    }

    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }

    /// expr := primary ('+' ['-'] hex)*
    fn expr(&mut self) -> Result<PointerPath, PathError> {
        let mut path = self.primary()?;
        while self.peek() == Some(b'+') || self.peek() == Some(b'-') {
            let neg_op = self.s[self.i] == b'-';
            self.i += 1;
            let mut neg = neg_op;
            if self.peek() == Some(b'-') {
                self.i += 1;
                neg = !neg;
            }
            let n = self.hex()? as i64;
            path.ops.push(Op::Add(if neg { -n } else { n }));
        }
        Ok(path)
    }

    /// primary := '[' expr ']' | atom
    fn primary(&mut self) -> Result<PointerPath, PathError> {
        match self.peek() {
            Some(b'[') => {
                self.i += 1;
                let mut inner = self.expr()?;
                if self.peek() != Some(b']') {
                    return Err(self.err("missing ']'"));
                }
                self.i += 1;
                inner.ops.push(Op::Deref);
                Ok(inner)
            }
            Some(b'"') => {
                self.i += 1;
                let start = self.i;
                while self.s.get(self.i).is_some_and(|&c| c != b'"') {
                    self.i += 1;
                }
                if self.i >= self.s.len() {
                    return Err(self.err("unterminated quote"));
                }
                let name = String::from_utf8_lossy(&self.s[start..self.i]).into_owned();
                self.i += 1;
                Ok(PointerPath { base: Base::Symbol(name), ops: Vec::new() })
            }
            Some(_) => {
                // Atom runs until an operator or bracket. '-' is part of names
                // (e.g. "libfoo-1.so"); subtract with "+-".
                let start = self.i;
                while self.s.get(self.i).is_some_and(|&c| !matches!(c, b'+' | b']' | b'[') && !c.is_ascii_whitespace()) {
                    self.i += 1;
                }
                let atom = std::str::from_utf8(&self.s[start..self.i]).map_err(|_| self.err("invalid UTF-8"))?;
                let hex = atom.strip_prefix("0x").or_else(|| atom.strip_prefix("0X")).unwrap_or(atom);
                let base = match u64::from_str_radix(hex, 16) {
                    Ok(a) => Base::Absolute(a),
                    Err(_) => Base::Symbol(atom.to_owned()),
                };
                Ok(PointerPath { base, ops: Vec::new() })
            }
            None => Err(self.err("expected an address")),
        }
    }

    fn hex(&mut self) -> Result<u64, PathError> {
        self.ws();
        if self.s[self.i..].starts_with(b"0x") || self.s[self.i..].starts_with(b"0X") {
            self.i += 2;
        }
        let start = self.i;
        while self.s.get(self.i).is_some_and(u8::is_ascii_hexdigit) {
            self.i += 1;
        }
        if start == self.i {
            return Err(self.err("expected a hex offset"));
        }
        let txt = std::str::from_utf8(&self.s[start..self.i]).unwrap();
        u64::from_str_radix(txt, 16).map_err(|_| self.err("offset too large"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memetic_core::{Error, Pid, Region};
    use std::collections::HashMap;

    fn p(s: &str) -> PointerPath {
        PointerPath::parse(s).unwrap()
    }

    #[test]
    fn parses_forms() {
        assert_eq!(p("7ff6a0001234"), PointerPath::absolute(0x7ff6a0001234));
        assert_eq!(p("0x10"), PointerPath::absolute(0x10));
        assert_eq!(p("Game.exe+1A2B"), PointerPath { base: Base::Symbol("Game.exe".into()), ops: vec![Op::Add(0x1a2b)] });
        assert_eq!(
            p("[[Game.exe+1A2B]+10]+8"),
            PointerPath {
                base: Base::Symbol("Game.exe".into()),
                ops: vec![Op::Add(0x1a2b), Op::Deref, Op::Add(0x10), Op::Deref, Op::Add(8)]
            }
        );
        assert_eq!(p("[libfoo-1.so+0x40]+-8").ops, vec![Op::Add(0x40), Op::Deref, Op::Add(-8)]);
        assert_eq!(p("[ 1000 ] - 8").ops, vec![Op::Deref, Op::Add(-8)]);
        assert_eq!(p("\"My Game.exe\"+10").base, Base::Symbol("My Game.exe".into()));
        assert_eq!(p("[[a+1]+2]").depth(), 2);
    }

    #[test]
    fn rejects_garbage() {
        for bad in ["", "[a+1", "a+", "a+zz", "\"open", "a]"] {
            assert!(PointerPath::parse(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn display_roundtrips() {
        for s in ["[[Game.exe+1A2B]+10]+8", "7FF6A0001234", "[libfoo-1.so+40]+-8", "\"My Game.exe\"+10", "[[[A+0]+0]+0]"] {
            assert_eq!(p(s).to_string(), s);
            assert_eq!(p(&p(s).to_string()), p(s));
        }
    }

    struct Mem(HashMap<Address, u64>);
    impl ProcessMemory for Mem {
        fn pid(&self) -> Pid {
            1
        }
        fn regions(&self) -> memetic_core::Result<Vec<Region>> {
            Ok(vec![])
        }
        fn read(&self, addr: Address, buf: &mut [u8]) -> memetic_core::Result<()> {
            let v = self.0.get(&addr).ok_or(Error::Unreadable { addr, len: buf.len() })?;
            buf.copy_from_slice(&v.to_le_bytes()[..buf.len()]);
            Ok(())
        }
        fn write(&self, _: Address, _: &[u8]) -> memetic_core::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn resolves_chain() {
        let mem = Mem(HashMap::from([(0x1000 + 0x20, 0x5000), (0x5000 + 0x10, 0x9000)]));
        let modules = |n: &str| (n.eq_ignore_ascii_case("game.exe")).then_some(0x1000);
        assert_eq!(p("[[Game.exe+20]+10]+8").resolve(&mem, 8, modules), Ok(0x9008));
        assert_eq!(p("[[Game.exe+20]+10]+8").resolve(&mem, 4, modules), Ok(0x9008), "32-bit pointers");
        assert_eq!(p("[Game.exe+24]").resolve(&mem, 8, modules), Err(PathError::BadPointer(0x1024)));
        assert_eq!(p("Nope.dll+1").resolve(&mem, 8, modules), Err(PathError::UnknownSymbol("Nope.dll".into())));
        let pre = p("[[Game.exe+20]+10]+8").with_resolved_base(modules).unwrap();
        assert_eq!(pre.base, Base::Absolute(0x1020 - 0x20));
        assert_eq!(pre.resolve(&mem, 8, |_| None), Ok(0x9008));
    }
}
