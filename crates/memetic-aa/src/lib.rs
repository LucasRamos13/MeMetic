//! Auto Assembler subset: an Intel-syntax x86-64 assembler
//! ([`asm`]) and the script engine ([`script`]) that runs `[ENABLE]`/`[DISABLE]`
//! sections against a target through the [`script::Env`] trait.

pub mod asm;
pub mod script;

pub use script::{Env, RunReport, Section, run};

/// Parse an AOB/byte list with wildcards into `Some(byte)` / `None` (wildcard).
pub fn aob_bytes(s: &str) -> Result<Vec<Option<u8>>, String> {
    let mut out = Vec::new();
    for w in s.split_whitespace() {
        if matches!(w, "?" | "??" | "*" | "xx") {
            out.push(None);
            continue;
        }
        if w.len() % 2 != 0 {
            return Err(format!("bad byte {w:?}"));
        }
        for c in w.as_bytes().chunks(2) {
            let t = std::str::from_utf8(c).unwrap();
            out.push(if t.contains('?') { None } else { Some(u8::from_str_radix(t, 16).map_err(|_| format!("bad byte {t:?}"))?) });
        }
    }
    Ok(out)
}
