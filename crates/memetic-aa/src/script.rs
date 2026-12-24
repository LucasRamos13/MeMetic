//! Auto Assembler script engine (subset).
//!
//! Supported: `[ENABLE]`/`[DISABLE]`, `define`, `aobscan`, `aobscanmodule`,
//! `alloc`/`globalalloc` (with *near* address), `dealloc`, `label`,
//! `registersymbol`/`unregistersymbol`, `assert`, `readmem`, `db/dw/dd/dq`,
//! `nop N`, address lines (`INJECT:`, `"game.exe"+1234:`, `newmem+10:`),
//! instructions (see [`crate::asm`]); `//` and `{ }` comments.
//! Not supported (clear error): `{$lua}` blocks, `createthread`, `loadlibrary`.

use crate::asm::{ParsedInstr, parse_instruction, parse_number};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Enable,
    Disable,
}

/// What the script engine needs from the outside world (the target process).
pub trait Env {
    /// Module names (`game.exe`) and registered symbols.
    fn resolve_symbol(&self, name: &str) -> Option<u64>;
    fn aob_scan(&self, module: Option<&str>, pattern: &str) -> Result<Vec<u64>, String>;
    /// Allocate executable memory, within ±2 GB of `near` when given.
    fn alloc(&mut self, name: &str, size: u64, near: Option<u64>) -> Result<u64, String>;
    /// Address of an allocation made earlier (e.g. by the ENABLE section).
    fn allocation(&self, name: &str) -> Option<u64>;
    fn dealloc(&mut self, name: &str) -> Result<(), String>;
    fn read(&self, addr: u64, len: usize) -> Result<Vec<u8>, String>;
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), String>;
    fn register_symbol(&mut self, name: &str, addr: u64);
    fn unregister_symbol(&mut self, name: &str);
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct RunReport {
    /// (address, bytes written)
    pub writes: Vec<(u64, usize)>,
    pub allocations: Vec<(String, u64)>,
    pub registered: Vec<String>,
}

#[derive(Debug, Clone)]
enum Item {
    Label(String),
    Instr(ParsedInstr),
    Data(Vec<u8>),
    /// Bytes containing symbolic values (dd/dq label), resolved in the final pass.
    DataSym { width: usize, exprs: Vec<String> },
    ReadMem { expr: String, len: usize },
}

impl Item {
    fn size(&self, pc: u64, resolve: &dyn Fn(&str) -> Option<u64>) -> Result<usize, String> {
        Ok(match self {
            Item::Label(_) => 0,
            Item::Instr(i) => i.encode(pc, resolve)?.len(),
            Item::Data(d) => d.len(),
            Item::DataSym { width, exprs } => width * exprs.len(),
            Item::ReadMem { len, .. } => *len,
        })
    }
}

struct Block {
    base_expr: String,
    items: Vec<Item>,
}

/// Strip `//` and `{ }` comments; `{$lua}`-style directives are rejected.
fn strip_comments(src: &str) -> Result<String, String> {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_str: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(q) = in_str {
            out.push(c);
            if c == q {
                in_str = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                in_str = Some(c);
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '{' => {
                if chars.peek() == Some(&'$') {
                    return Err("{$...} blocks (e.g. {$lua}) are not supported yet".into());
                }
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    if c == '\n' {
                        out.push('\n');
                    }
                }
            }
            _ => out.push(c),
        }
    }
    Ok(out)
}

/// Lines of one section (whole script if it has no sections).
pub fn section_lines(script: &str, section: Section) -> Result<Vec<String>, String> {
    let clean = strip_comments(script)?;
    let mut current: Option<Section> = None;
    let mut has_sections = false;
    let mut out = Vec::new();
    for raw in clean.lines() {
        let l = raw.trim();
        match l.to_ascii_uppercase().as_str() {
            "[ENABLE]" => {
                current = Some(Section::Enable);
                has_sections = true;
                continue;
            }
            "[DISABLE]" => {
                current = Some(Section::Disable);
                has_sections = true;
                continue;
            }
            _ => {}
        }
        if !l.is_empty() && (current == Some(section) || current.is_none()) {
            out.push(l.to_owned());
        }
    }
    if !has_sections && section == Section::Disable {
        return Ok(Vec::new());
    }
    Ok(out)
}

/// `name(arg, arg)` → ("name", [args]).
fn call(line: &str) -> Option<(String, Vec<String>)> {
    let open = line.find('(')?;
    let name = line[..open].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || !line.trim_end().ends_with(')') {
        return None;
    }
    let inner = &line[open + 1..line.trim_end().len() - 1];
    Some((name.to_ascii_lowercase(), inner.split(',').map(|a| a.trim().to_owned()).collect()))
}

fn replace_word(line: &str, word: &str, with: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    let lw = word.to_ascii_lowercase();
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        match lower.find(&lw) {
            Some(i) => {
                let before_ok = i == 0 || !rest[..i].chars().last().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                let after = &rest[i + word.len()..];
                let after_ok = !after.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                out.push_str(&rest[..i]);
                out.push_str(if before_ok && after_ok { with } else { &rest[i..i + word.len()] });
                rest = after;
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

fn parse_bytes(args: &str, width: usize) -> Result<Result<Vec<u8>, Vec<String>>, String> {
    let mut out = Vec::new();
    let mut symbolic = Vec::new();
    for tok in args.split([' ', ',']).filter(|t| !t.is_empty()) {
        if width == 1 && (tok.starts_with('\'') || tok.starts_with('"')) {
            out.extend_from_slice(tok.trim_matches(['\'', '"']).as_bytes());
            continue;
        }
        match parse_number(tok) {
            Some(v) => out.extend_from_slice(&(v as u64).to_le_bytes()[..width]),
            None if width >= 4 => symbolic.push(tok.to_owned()),
            None => return Err(format!("bad byte {tok:?}")),
        }
    }
    if !symbolic.is_empty() {
        if !out.is_empty() {
            return Err("mixing numbers and symbols in one data line is not supported".into());
        }
        return Ok(Err(symbolic));
    }
    Ok(Ok(out))
}

/// Run one section of a script against `env`.
pub fn run(script: &str, section: Section, env: &mut dyn Env) -> Result<RunReport, String> {
    let lines = section_lines(script, section)?;
    let mut report = RunReport::default();
    let mut locals: HashMap<String, u64> = HashMap::new();
    let mut labels: Vec<String> = Vec::new();
    let mut defines: Vec<(String, String)> = Vec::new();
    let mut register = Vec::new();
    let mut unregister = Vec::new();
    let mut deallocs = Vec::new();
    let mut asserts = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();

    // Expression: sum of hex numbers, local symbols, allocations, modules, registered symbols.
    fn eval(expr: &str, locals: &HashMap<String, u64>, labels: &HashMap<String, u64>, env: &dyn Env) -> Option<u64> {
        let e = expr.trim();
        if e.is_empty() {
            return None;
        }
        let mut total: u64 = 0;
        let mut neg = false;
        let mut cur = String::new();
        let mut in_q = false;
        let mut term = |t: &str, neg: bool| -> Option<()> {
            let t = t.trim().trim_matches('"');
            let l = t.to_ascii_lowercase();
            let v = parse_number(t)
                .map(|v| v as u64)
                .or_else(|| labels.get(&l).copied())
                .or_else(|| locals.get(&l).copied())
                .or_else(|| env.allocation(t))
                .or_else(|| env.resolve_symbol(t))?;
            total = if neg { total.wrapping_sub(v) } else { total.wrapping_add(v) };
            Some(())
        };
        for c in e.chars() {
            if c == '"' {
                in_q = !in_q;
                cur.push(c);
            } else if (c == '+' || c == '-') && !in_q && !cur.trim().is_empty() {
                term(&cur, neg)?;
                cur.clear();
                neg = c == '-';
            } else {
                cur.push(c);
            }
        }
        term(&cur, neg)?;
        Some(total)
    }

    // Pass 0: directives and structure.
    for raw in lines {
        let mut line = raw.clone();
        for (k, v) in &defines {
            line = replace_word(&line, k, v);
        }
        if let Some((name, args)) = call(&line) {
            let arg = |i: usize| args.get(i).cloned().ok_or_else(|| format!("{name}: missing argument {}", i + 1));
            let no_labels = HashMap::new();
            match name.as_str() {
                "define" => {
                    defines.push((arg(0)?, args[1..].join(",")));
                    continue;
                }
                "aobscan" | "aobscanmodule" => {
                    let (sym, module, pattern) =
                        if name == "aobscan" { (arg(0)?, None, arg(1)?) } else { (arg(0)?, Some(arg(1)?), arg(2)?) };
                    let hits = env.aob_scan(module.as_deref().map(|m| m.trim_matches('"')), &pattern)?;
                    match hits.as_slice() {
                        [] => return Err(format!("{name}({sym}): pattern not found — wrong game version?")),
                        [a] => {
                            locals.insert(sym.to_ascii_lowercase(), *a);
                        }
                        many => return Err(format!("{name}({sym}): pattern is not unique ({} matches)", many.len())),
                    }
                    continue;
                }
                "alloc" | "globalalloc" => {
                    let sym = arg(0)?;
                    let size = parse_number(&arg(1)?).ok_or_else(|| format!("alloc({sym}): bad size"))? as u64;
                    let near = match args.get(2).filter(|a| !a.is_empty()) {
                        Some(e) => Some(eval(e, &locals, &no_labels, env).ok_or_else(|| format!("alloc({sym}): cannot resolve {e:?}"))?),
                        None => None,
                    };
                    let addr = match env.allocation(&sym) {
                        Some(a) => a, // already allocated (script enabled twice): reuse
                        None => env.alloc(&sym, size, near)?,
                    };
                    locals.insert(sym.to_ascii_lowercase(), addr);
                    report.allocations.push((sym.clone(), addr));
                    if name == "globalalloc" {
                        register.push(sym);
                    }
                    continue;
                }
                "dealloc" => {
                    deallocs.push(arg(0)?);
                    continue;
                }
                "label" => {
                    labels.extend(args.iter().filter(|a| !a.is_empty()).map(|a| a.to_ascii_lowercase()));
                    continue;
                }
                "registersymbol" => {
                    register.extend(args.iter().filter(|a| !a.is_empty()).cloned());
                    continue;
                }
                "unregistersymbol" => {
                    unregister.extend(args.iter().filter(|a| !a.is_empty()).cloned());
                    continue;
                }
                "assert" => {
                    asserts.push((arg(0)?, args[1..].join(" ")));
                    continue;
                }
                "fullaccess" => continue, // writes already bypass page protection
                "readmem" => {
                    let len = parse_number(&arg(1)?).ok_or("readmem: bad size")? as usize;
                    blocks.last_mut().ok_or("readmem outside of an address block")?.items.push(Item::ReadMem { expr: arg(0)?, len });
                    continue;
                }
                "createthread" | "loadlibrary" | "loadbinary" | "aobscanregion" => {
                    return Err(format!("{name}() is not supported yet"));
                }
                _ => {} // not a directive: fall through (e.g. an instruction with parentheses)
            }
        }
        if let Some(loc) = line.strip_suffix(':') {
            let loc = loc.trim();
            if labels.contains(&loc.to_ascii_lowercase()) {
                blocks.last_mut().ok_or_else(|| format!("label {loc}: defined before any address"))?.items.push(Item::Label(loc.to_ascii_lowercase()));
            } else {
                blocks.push(Block { base_expr: loc.to_owned(), items: Vec::new() });
            }
            continue;
        }
        let block = blocks.last_mut().ok_or_else(|| format!("{line:?}: code before any address line"))?;
        let lower = line.to_ascii_lowercase();
        let (word, rest) = lower.split_once(char::is_whitespace).map_or((lower.as_str(), ""), |(w, r)| (w, r.trim()));
        let item = match word {
            "db" | "dw" | "dd" | "dq" => {
                let width = match word {
                    "db" => 1,
                    "dw" => 2,
                    "dd" => 4,
                    _ => 8,
                };
                let original_rest = line[2..].trim();
                match parse_bytes(original_rest, width)? {
                    Ok(bytes) => Item::Data(bytes),
                    Err(exprs) => Item::DataSym { width, exprs },
                }
            }
            "nop" if !rest.is_empty() => {
                let n = parse_number(rest).ok_or_else(|| format!("bad nop count {rest:?}"))?;
                Item::Data(vec![0x90; n as usize])
            }
            _ => Item::Instr(parse_instruction(&line)?),
        };
        block.items.push(item);
    }

    // Pass 1: block bases and label addresses (instruction sizes don't depend on symbol values).
    let mut label_addr: HashMap<String, u64> = HashMap::new();
    let mut bases = Vec::new();
    for b in &blocks {
        let base = eval(&b.base_expr, &locals, &label_addr, env).ok_or_else(|| format!("cannot resolve address {:?}", b.base_expr))?;
        bases.push(base);
        let mut pc = base;
        for it in &b.items {
            if let Item::Label(l) = it {
                label_addr.insert(l.clone(), pc);
            }
            pc += it.size(pc, &|_| None)? as u64;
        }
    }
    for l in &labels {
        if !label_addr.contains_key(l) {
            return Err(format!("label {l} declared but never defined"));
        }
    }

    // Pass 2: encode.
    let resolver = |s: &str| eval(s, &locals, &label_addr, env);
    let mut outputs: Vec<(u64, Vec<u8>)> = Vec::new();
    for (b, &base) in blocks.iter().zip(&bases) {
        let mut pc = base;
        let mut bytes = Vec::new();
        for it in &b.items {
            let chunk = match it {
                Item::Label(_) => Vec::new(),
                Item::Instr(i) => i.encode(pc, &resolver)?,
                Item::Data(d) => d.clone(),
                Item::DataSym { width, exprs } => {
                    let mut v = Vec::new();
                    for e in exprs {
                        let a = resolver(e).ok_or_else(|| format!("cannot resolve {e:?}"))?;
                        v.extend_from_slice(&a.to_le_bytes()[..*width]);
                    }
                    v
                }
                Item::ReadMem { expr, len } => env.read(resolver(expr).ok_or_else(|| format!("readmem: cannot resolve {expr:?}"))?, *len)?,
            };
            pc += chunk.len() as u64;
            bytes.extend(chunk);
        }
        if !bytes.is_empty() {
            outputs.push((base, bytes));
        }
    }

    // Asserts before touching memory.
    for (addr, expect) in &asserts {
        let a = resolver(addr).ok_or_else(|| format!("assert: cannot resolve {addr:?}"))?;
        let want = crate::aob_bytes(expect)?;
        let got = env.read(a, want.len())?;
        if !want.iter().zip(&got).all(|(w, g)| w.is_none_or(|w| w == *g)) {
            return Err(format!("assert({addr}) failed: code differs — wrong game version or already enabled?"));
        }
    }

    let registrations: Vec<(String, u64)> = register
        .into_iter()
        .map(|s| resolver(&s).map(|a| (s.clone(), a)).ok_or_else(|| format!("registersymbol: unknown {s:?}")))
        .collect::<Result<_, _>>()?;

    for (addr, bytes) in &outputs {
        env.write(*addr, bytes)?;
        report.writes.push((*addr, bytes.len()));
    }
    for (s, a) in registrations {
        env.register_symbol(&s, a);
        report.registered.push(s);
    }
    for s in unregister {
        env.unregister_symbol(&s);
    }
    for d in deallocs {
        env.dealloc(&d)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake process: one module "game.exe" at 0x140000000 containing the bytes
    /// of a "take damage" routine: 7-byte marker nop + `sub [rdi],esi`.
    struct Fake {
        mem: HashMap<u64, u8>,
        symbols: HashMap<String, u64>,
        allocs: HashMap<String, u64>,
        next_alloc: u64,
    }

    const GAME: u64 = 0x1_4000_0000;
    const ROUTINE: &[u8] = &[0x0F, 0x1F, 0x80, 0x4D, 0x45, 0x54, 0x49, 0x29, 0x37, 0xC3];

    impl Fake {
        fn new() -> Self {
            let mut mem = HashMap::new();
            for (i, b) in ROUTINE.iter().enumerate() {
                mem.insert(GAME + 0x1230 + i as u64, *b);
            }
            Self { mem, symbols: HashMap::new(), allocs: HashMap::new(), next_alloc: GAME + 0x10_0000 }
        }
        fn bytes(&self, a: u64, n: usize) -> Vec<u8> {
            (0..n).map(|i| *self.mem.get(&(a + i as u64)).unwrap_or(&0)).collect()
        }
    }

    impl Env for Fake {
        fn resolve_symbol(&self, name: &str) -> Option<u64> {
            if name.eq_ignore_ascii_case("game.exe") {
                return Some(GAME);
            }
            self.symbols.get(&name.to_ascii_lowercase()).copied()
        }
        fn aob_scan(&self, module: Option<&str>, pattern: &str) -> Result<Vec<u64>, String> {
            assert_eq!(module, Some("game.exe"));
            let want = crate::aob_bytes(pattern)?;
            Ok((GAME..GAME + 0x2000).filter(|&a| want.iter().enumerate().all(|(i, w)| w.is_none_or(|w| self.mem.get(&(a + i as u64)) == Some(&w)))).collect())
        }
        fn alloc(&mut self, name: &str, _size: u64, near: Option<u64>) -> Result<u64, String> {
            assert!(near.is_some_and(|n| n.abs_diff(self.next_alloc) < 1 << 31));
            let a = self.next_alloc;
            self.next_alloc += 0x1000;
            self.allocs.insert(name.to_ascii_lowercase(), a);
            Ok(a)
        }
        fn allocation(&self, name: &str) -> Option<u64> {
            self.allocs.get(&name.to_ascii_lowercase()).copied()
        }
        fn dealloc(&mut self, name: &str) -> Result<(), String> {
            self.allocs.remove(&name.to_ascii_lowercase()).map(|_| ()).ok_or_else(|| format!("no alloc {name}"))
        }
        fn read(&self, addr: u64, len: usize) -> Result<Vec<u8>, String> {
            Ok(self.bytes(addr, len))
        }
        fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), String> {
            for (i, b) in data.iter().enumerate() {
                self.mem.insert(addr + i as u64, *b);
            }
            Ok(())
        }
        fn register_symbol(&mut self, name: &str, addr: u64) {
            self.symbols.insert(name.to_ascii_lowercase(), addr);
        }
        fn unregister_symbol(&mut self, name: &str) {
            self.symbols.remove(&name.to_ascii_lowercase());
        }
    }

    /// The shape of a typical "AOB injection" script.
    const SCRIPT: &str = r#"
{ Game   : game.exe
  Version: test
}
[ENABLE]
aobscanmodule(INJECT,game.exe,0F 1F 80 4D 45 54 49 29 37) // should be unique
alloc(newmem,$1000,INJECT)

label(code)
label(return)

newmem:
  mov dword ptr [rdi],#999

code:
  jmp return

INJECT:
  jmp newmem
  nop 4
return:
registersymbol(INJECT)

[DISABLE]
INJECT:
  db 0F 1F 80 4D 45 54 49 29 37

unregistersymbol(INJECT)
dealloc(newmem)
"#;

    #[test]
    fn enable_and_disable_template() {
        let mut env = Fake::new();
        let inject = GAME + 0x1230;
        let r = run(SCRIPT, Section::Enable, &mut env).unwrap();
        let newmem = env.allocation("newmem").unwrap();
        assert_eq!(r.allocations, vec![("newmem".to_string(), newmem)]);
        assert_eq!(r.registered, vec!["INJECT"]);
        assert_eq!(env.resolve_symbol("inject"), Some(inject));

        // Injection point: jmp newmem (5) + nop 4 = the 9 original bytes.
        let rel = (newmem as i64 - (inject as i64 + 5)) as i32;
        let mut expect = vec![0xE9];
        expect.extend_from_slice(&rel.to_le_bytes());
        expect.extend_from_slice(&[0x90; 4]);
        assert_eq!(env.bytes(inject, 9), expect);
        assert_eq!(env.bytes(inject + 9, 1), vec![0xC3], "untouched after the patch");

        // newmem: mov dword ptr [rdi],999 ; jmp return(=INJECT+9)
        let mut code = vec![0xC7, 0x07, 0xE7, 0x03, 0x00, 0x00, 0xE9];
        let back = ((inject + 9) as i64 - (newmem as i64 + 6 + 5)) as i32;
        code.extend_from_slice(&back.to_le_bytes());
        assert_eq!(env.bytes(newmem, code.len()), code);

        // Disable restores the original bytes and frees the memory.
        run(SCRIPT, Section::Disable, &mut env).unwrap();
        assert_eq!(env.bytes(inject, ROUTINE.len()), ROUTINE);
        assert_eq!(env.allocation("newmem"), None);
        assert_eq!(env.resolve_symbol("INJECT"), None);
    }

    #[test]
    fn readmem_define_assert_and_data() {
        let mut env = Fake::new();
        let script = r#"
define(SPOT,game.exe+1230)
[ENABLE]
assert(SPOT,0F 1F 80 4D 45 54 49)
alloc(saved,100,SPOT)
label(original)
registersymbol(original)
saved:
original:
  readmem(SPOT,9)
  dd (float)1.5
  dq saved
SPOT:
  db 90 90
[DISABLE]
SPOT:
  readmem(original,9)
dealloc(saved)
unregistersymbol(original)
"#;
        run(script, Section::Enable, &mut env).unwrap();
        let saved = env.allocation("saved").unwrap();
        assert_eq!(env.bytes(saved, 9), &ROUTINE[..9]);
        assert_eq!(env.bytes(saved + 9, 4), 1.5f32.to_le_bytes());
        assert_eq!(env.bytes(saved + 13, 8), saved.to_le_bytes());
        assert_eq!(env.bytes(GAME + 0x1230, 2), vec![0x90, 0x90]);
        // A second enable must fail the assert (already patched).
        assert!(run(script, Section::Enable, &mut env).unwrap_err().contains("assert"));
        run(script, Section::Disable, &mut env).unwrap();
        assert_eq!(env.bytes(GAME + 0x1230, 9), &ROUTINE[..9]);
    }

    #[test]
    fn clear_errors() {
        let mut env = Fake::new();
        let not_found = "[ENABLE]\naobscanmodule(X,game.exe,DE AD BE EF)\n[DISABLE]\n";
        assert!(run(not_found, Section::Enable, &mut env).unwrap_err().contains("not found"));
        assert!(run("[ENABLE]\n{$lua}\nprint(1)\n{$asm}\n", Section::Enable, &mut env).unwrap_err().contains("{$"));
        assert!(run("[ENABLE]\nnop\n", Section::Enable, &mut env).unwrap_err().contains("before any address"));
        let undefined = "[ENABLE]\nlabel(x)\ngame.exe+1230:\njmp x\n";
        assert!(run(undefined, Section::Enable, &mut env).unwrap_err().contains("never defined"));
    }

    #[test]
    fn comments_and_sections() {
        let s = "// top\n[ENABLE]\nnop // c\n{ block\n comment }\n[DISABLE]\nret\n";
        assert_eq!(section_lines(s, Section::Enable).unwrap(), vec!["// top".replace("// top", "").trim().to_string(), "nop".into()].into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>());
        assert_eq!(section_lines(s, Section::Disable).unwrap(), vec!["ret"]);
        assert_eq!(replace_word("mov eax,FOO+FOOD", "FOO", "1"), "mov eax,1+FOOD");
    }
}
