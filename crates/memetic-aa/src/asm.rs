//! Intel-syntax x86-64 assembler (one instruction at a time) on top of iced-x86,
//! following the Auto Assembler conventions:
//!
//! * numbers are **hexadecimal by default**; `#100` is decimal, `$64`/`0x64` hex;
//! * `(float)1.5` / `(double)1.5` give the IEEE bits, `(int)100` is decimal;
//! * symbols (labels, allocations, `module+offset`) may appear as immediates,
//!   branch targets and memory displacements (`[label]` becomes RIP-relative).
//!
//! Sizes are deterministic so the script engine can lay out code in two passes:
//! branches always use rel32 (`jmp` = 5 bytes, `jcc` = 6) unless written
//! `jmp short x`; immediates that are symbols always use the 32/64-bit forms.

use iced_x86::{Code, Encoder, Instruction, MemoryOperand, Mnemonic, OpCodeOperandKind as K, Register};
use std::collections::HashMap;
use std::sync::OnceLock;

/// Resolves a symbol to an address. Returning `None` during the sizing pass is fine.
pub type Resolver<'a> = &'a dyn Fn(&str) -> Option<u64>;

#[derive(Debug, Clone, PartialEq)]
enum Num {
    Value(i64),
    /// Unresolved symbol expression (e.g. `newmem`, `game.exe+10`).
    Symbol(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Mem {
    size: Option<usize>,
    seg: Register,
    base: Register,
    index: Register,
    scale: u32,
    displ: i64,
    /// Symbolic displacement (absolute address → RIP-relative).
    symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum Operand {
    Reg(Register),
    Mem(Mem),
    Imm(Num),
}

fn registers() -> &'static HashMap<String, Register> {
    static R: OnceLock<HashMap<String, Register>> = OnceLock::new();
    R.get_or_init(|| Register::values().filter(|r| *r != Register::None).map(|r| (format!("{r:?}").to_ascii_lowercase(), r)).collect())
}

fn mnemonics() -> &'static HashMap<String, Vec<Code>> {
    static M: OnceLock<HashMap<String, Vec<Code>>> = OnceLock::new();
    M.get_or_init(|| {
        let mut m: HashMap<String, Vec<Code>> = HashMap::new();
        for code in Code::values() {
            let info = code.op_code();
            if !info.mode64() || code.mnemonic() == Mnemonic::INVALID {
                continue;
            }
            m.entry(format!("{:?}", code.mnemonic()).to_ascii_lowercase()).or_default().push(code);
        }
        m
    })
}

fn alias(m: &str) -> &str {
    match m {
        "jz" => "je",
        "jnz" => "jne",
        "jc" | "jnae" => "jb",
        "jnc" | "jnb" => "jae",
        "jna" => "jbe",
        "jnbe" => "ja",
        "jnge" => "jl",
        "jnl" => "jge",
        "jng" => "jle",
        "jnle" => "jg",
        "jpe" => "jp",
        "jpo" => "jnp",
        "setz" => "sete",
        "setnz" => "setne",
        "cmovz" => "cmove",
        "cmovnz" => "cmovne",
        "retn" => "ret",
        other => other,
    }
}

/// Parse an Auto Assembler number: hex by default, `#dec`, `$hex`, `0xhex`, `(float)`, `(double)`, `(int)`.
pub fn parse_number(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r.trim()),
        None => (false, t),
    };
    let lower = t.to_ascii_lowercase();
    let v = if let Some(f) = lower.strip_prefix("(float)") {
        (f.trim().parse::<f32>().ok()?.to_bits()) as i64
    } else if let Some(f) = lower.strip_prefix("(double)") {
        f.trim().parse::<f64>().ok()?.to_bits() as i64
    } else if let Some(d) = lower.strip_prefix("(int)").or_else(|| lower.strip_prefix('#')) {
        d.trim().parse::<i64>().ok()?
    } else {
        let h = lower.strip_prefix("0x").or_else(|| lower.strip_prefix('$')).unwrap_or(&lower);
        if h.is_empty() || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(h, 16).ok()? as i64
    };
    Some(if neg { v.wrapping_neg() } else { v })
}

fn parse_num(s: &str) -> Num {
    match parse_number(s) {
        Some(v) => Num::Value(v),
        None => Num::Symbol(s.trim().to_owned()),
    }
}

fn mem_size(word: &str) -> Option<usize> {
    Some(match word {
        "byte" => 1,
        "word" => 2,
        "dword" | "float" => 4,
        "qword" | "double" => 8,
        "tword" | "tbyte" => 10,
        "xmmword" | "oword" => 16,
        "ymmword" => 32,
        _ => return None,
    })
}

fn parse_mem(text: &str) -> Result<Mem, String> {
    let lower = text.trim().to_ascii_lowercase();
    let open = lower.find('[').ok_or("expected '['")?;
    let close = lower.rfind(']').ok_or("missing ']'")?;
    let prefix = lower[..open].trim();
    let mut size = None;
    let mut seg = Register::None;
    for w in prefix.split(|c: char| c.is_whitespace() || c == ':').filter(|w| !w.is_empty()) {
        if w == "ptr" {
            continue;
        }
        if let Some(s) = mem_size(w) {
            size = Some(s);
        } else if let Some(&r) = registers().get(w).filter(|r| r.is_segment_register()) {
            seg = r;
        } else {
            return Err(format!("unexpected {w:?} before memory operand"));
        }
    }
    let inner = &text.trim()[open + 1..close];
    let mut m = Mem { size, seg, base: Register::None, index: Register::None, scale: 1, displ: 0, symbol: None };
    // Split into signed terms.
    let mut terms: Vec<(bool, String)> = Vec::new();
    let mut cur = String::new();
    let mut neg = false;
    for c in inner.chars() {
        if (c == '+' || c == '-') && !cur.trim().is_empty() && !cur.trim_end().ends_with('*') {
            terms.push((neg, std::mem::take(&mut cur)));
            neg = c == '-';
        } else if (c == '+' || c == '-') && cur.trim().is_empty() {
            neg = c == '-';
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        terms.push((neg, cur));
    }
    let mut symbol_parts: Vec<String> = Vec::new();
    for (neg, t) in terms {
        let t = t.trim();
        let tl = t.to_ascii_lowercase();
        if let Some((a, b)) = tl.split_once('*') {
            let (reg, sc) = if registers().contains_key(a.trim()) { (a.trim(), b.trim()) } else { (b.trim(), a.trim()) };
            let r = *registers().get(reg).ok_or_else(|| format!("bad index register {reg:?}"))?;
            m.index = r;
            m.scale = sc.parse().map_err(|_| format!("bad scale {sc:?}"))?;
        } else if let Some(&r) = registers().get(tl.as_str()) {
            if m.base == Register::None {
                m.base = r;
            } else {
                m.index = r;
            }
        } else if let Some(v) = parse_number(t) {
            m.displ = m.displ.wrapping_add(if neg { v.wrapping_neg() } else { v });
        } else {
            symbol_parts.push(format!("{}{}", if neg { "-" } else { "+" }, t));
        }
    }
    if !symbol_parts.is_empty() {
        let joined = symbol_parts.concat();
        m.symbol = Some(joined.strip_prefix('+').unwrap_or(&joined).to_owned());
    }
    Ok(m)
}

/// Split operands on top-level commas (not inside brackets/quotes).
fn split_operands(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|o| o.trim().to_owned()).collect()
}

fn parse_operand(s: &str) -> Result<Operand, String> {
    if s.contains('[') {
        return parse_mem(s).map(Operand::Mem);
    }
    let l = s.trim().to_ascii_lowercase();
    if let Some(&r) = registers().get(l.as_str()) {
        return Ok(Operand::Reg(r));
    }
    Ok(Operand::Imm(parse_num(s)))
}

fn fits_i8(v: i64) -> bool {
    (-128..=127).contains(&v)
}

/// Can operand `op` be used where the opcode expects `kind`?
fn compatible(kind: K, op: &Operand, code: Code) -> bool {
    match op {
        Operand::Reg(r) => {
            let r = *r;
            match kind {
                K::r8_reg | K::r8_or_mem | K::r8_opcode => r.is_gpr8(),
                K::r16_reg | K::r16_or_mem | K::r16_opcode | K::r16_rm | K::r16_reg_mem => r.is_gpr16(),
                K::r32_reg | K::r32_or_mem | K::r32_opcode | K::r32_rm | K::r32_reg_mem | K::r32_vvvv => r.is_gpr32(),
                K::r64_reg | K::r64_or_mem | K::r64_opcode | K::r64_rm | K::r64_reg_mem | K::r64_vvvv => r.is_gpr64(),
                K::xmm_reg | K::xmm_rm | K::xmm_or_mem | K::xmm_vvvv => r.is_xmm(),
                K::ymm_reg | K::ymm_rm | K::ymm_or_mem | K::ymm_vvvv => r.is_ymm(),
                K::mm_reg | K::mm_rm | K::mm_or_mem => r.is_mm(),
                K::seg_reg => r.is_segment_register(),
                K::al => r == Register::AL,
                K::cl => r == Register::CL,
                K::ax => r == Register::AX,
                K::dx => r == Register::DX,
                K::eax => r == Register::EAX,
                K::rax => r == Register::RAX,
                K::st0 => r == Register::ST0,
                K::sti_opcode => r.is_st(),
                _ => false,
            }
        }
        Operand::Mem(m) => {
            let accepts_mem = matches!(
                kind,
                K::mem | K::r8_or_mem | K::r16_or_mem | K::r32_or_mem | K::r64_or_mem | K::xmm_or_mem | K::ymm_or_mem | K::mm_or_mem
            );
            accepts_mem && m.size.is_none_or(|s| code.op_code().memory_size().size() == s || kind == K::mem && code.op_code().memory_size().size() == 0)
        }
        Operand::Imm(Num::Value(v)) => {
            let v = *v;
            match kind {
                K::imm8 => (-128..=255).contains(&v),
                K::imm8sex16 | K::imm8sex32 | K::imm8sex64 => fits_i8(v),
                K::imm8_const_1 => v == 1,
                K::imm16 => (-32768..=65535).contains(&v),
                K::imm32 => (i32::MIN as i64..=u32::MAX as i64).contains(&v),
                K::imm32sex64 => (i32::MIN as i64..=i32::MAX as i64).contains(&v),
                K::imm64 => true,
                K::br64_4 => true,
                _ => false,
            }
        }
        // Symbols resolve later: only forms wide enough for any address.
        Operand::Imm(Num::Symbol(_)) => matches!(kind, K::imm64 | K::imm32 | K::br64_4),
    }
}

/// One parsed instruction, ready to be encoded at any address.
#[derive(Debug, Clone)]
pub struct ParsedInstr {
    text: String,
    candidates: Vec<Code>,
    ops: Vec<Operand>,
    short_branch: bool,
}

pub fn parse_instruction(line: &str) -> Result<ParsedInstr, String> {
    let text = line.trim();
    let (mn, rest) = match text.split_once(char::is_whitespace) {
        Some((m, r)) => (m, r.trim()),
        None => (text, ""),
    };
    let mn_l = mn.to_ascii_lowercase();
    let mnemonic = alias(&mn_l);
    let mut rest = rest.to_owned();
    let mut short_branch = false;
    if let Some(r) = rest.strip_prefix("short ").or_else(|| rest.strip_prefix("SHORT ")) {
        short_branch = true;
        rest = r.trim().to_owned();
    }
    let ops: Vec<Operand> = if rest.is_empty() { Vec::new() } else { split_operands(&rest).iter().map(|o| parse_operand(o)).collect::<Result<_, _>>()? };
    let all = mnemonics().get(mnemonic).ok_or_else(|| format!("unknown instruction {mn:?}"))?;
    let mut candidates: Vec<Code> = all
        .iter()
        .copied()
        .filter(|c| {
            let info = c.op_code();
            info.op_count() as usize == ops.len()
                && (0..ops.len()).all(|i| {
                    let k = info.op_kind(i as u32);
                    if short_branch {
                        return k == K::br64_1 || !matches!(k, K::br64_4);
                    }
                    compatible(k, &ops[i], *c)
                })
        })
        .collect();
    if short_branch {
        candidates.retain(|c| (0..c.op_code().op_count()).any(|i| c.op_code().op_kind(i) == K::br64_1));
    }
    // Memory operand without size and only immediates to infer it from: default to dword.
    if let Some(Operand::Mem(m)) = ops.iter().find(|o| matches!(o, Operand::Mem(_)))
        && m.size.is_none()
        && !ops.iter().any(|o| matches!(o, Operand::Reg(_)))
    {
        let sizes: std::collections::HashSet<usize> = candidates.iter().map(|c| c.op_code().memory_size().size()).collect();
        if sizes.len() > 1 {
            candidates.retain(|c| c.op_code().memory_size().size() == 4);
        }
    }
    if candidates.is_empty() {
        return Err(format!("invalid operands for {mn:?}: {text:?}"));
    }
    Ok(ParsedInstr { text: text.to_owned(), candidates, ops, short_branch })
}

fn resolve_num(n: &Num, resolve: Resolver) -> Result<(i64, bool), String> {
    match n {
        Num::Value(v) => Ok((*v, true)),
        Num::Symbol(s) => match resolve(s) {
            Some(a) => Ok((a as i64, true)),
            None => Ok((0, false)),
        },
    }
}

fn build(code: Code, ops: &[Operand], ip: u64, resolve: Resolver) -> Result<(Instruction, bool), String> {
    let info = code.op_code();
    let all_resolved = std::cell::Cell::new(true);
    let mem_op = |m: &Mem| -> Result<MemoryOperand, String> {
        let mut displ = m.displ;
        let mut base = m.base;
        if let Some(sym) = &m.symbol {
            let (v, ok) = resolve_num(&Num::Symbol(sym.clone()), resolve)?;
            all_resolved.set(all_resolved.get() && ok);
            displ = displ.wrapping_add(if ok { v } else { ip as i64 });
            if base == Register::None && m.index == Register::None {
                base = Register::RIP; // absolute address → RIP-relative
            }
        }
        let displ_size = if displ == 0 && base != Register::RIP { 0 } else if fits_i8(displ) && base != Register::RIP { 1 } else { 8 };
        Ok(MemoryOperand::new(base, m.index, m.scale, displ, displ_size, false, m.seg))
    };
    // Branches.
    if (0..info.op_count()).any(|i| matches!(info.op_kind(i), K::br64_4 | K::br64_1)) {
        let Some(Operand::Imm(n)) = ops.first() else { return Err("branch needs a target".into()) };
        let (t, ok) = resolve_num(n, resolve)?;
        let target = if ok { t as u64 } else { ip };
        return Instruction::with_branch(code, target).map(|i| (i, ok)).map_err(|e| e.to_string());
    }
    let imm = |n: &Num| -> Result<i64, String> {
        let (v, ok) = resolve_num(n, resolve)?;
        all_resolved.set(all_resolved.get() && ok);
        Ok(v)
    };
    let r = match ops {
        [] => Ok(Instruction::with(code)),
        [Operand::Reg(a)] => Instruction::with1(code, *a),
        [Operand::Mem(m)] => Instruction::with1(code, mem_op(m)?),
        [Operand::Imm(n)] => Instruction::with1(code, imm(n)? as i32),
        [Operand::Reg(a), Operand::Reg(b)] => Instruction::with2(code, *a, *b),
        [Operand::Reg(a), Operand::Mem(m)] => Instruction::with2(code, *a, mem_op(m)?),
        [Operand::Mem(m), Operand::Reg(b)] => Instruction::with2(code, mem_op(m)?, *b),
        [Operand::Reg(a), Operand::Imm(n)] => {
            let v = imm(n)?;
            if info.op_kind(1) == K::imm64 { Instruction::with2(code, *a, v as u64) } else { Instruction::with2(code, *a, v as i32) }
        }
        [Operand::Mem(m), Operand::Imm(n)] => {
            let v = imm(n)?;
            Instruction::with2(code, mem_op(m)?, v as i32)
        }
        [Operand::Reg(a), Operand::Reg(b), Operand::Reg(c)] => Instruction::with3(code, *a, *b, *c),
        [Operand::Reg(a), Operand::Reg(b), Operand::Imm(n)] => Instruction::with3(code, *a, *b, imm(n)? as i32),
        [Operand::Reg(a), Operand::Reg(b), Operand::Mem(m)] => Instruction::with3(code, *a, *b, mem_op(m)?),
        [Operand::Reg(a), Operand::Mem(m), Operand::Imm(n)] => {
            let v = imm(n)?;
            Instruction::with3(code, *a, mem_op(m)?, v as i32)
        }
        [Operand::Mem(m), Operand::Reg(b), Operand::Imm(n)] => {
            let v = imm(n)?;
            Instruction::with3(code, mem_op(m)?, *b, v as i32)
        }
        _ => return Err("unsupported operand combination".into()),
    };
    r.map(|i| (i, all_resolved.get())).map_err(|e| e.to_string())
}

impl ParsedInstr {
    /// Encode at `ip`. With unresolved symbols (sizing pass) placeholders are used;
    /// the returned length is the same once they resolve.
    pub fn encode(&self, ip: u64, resolve: Resolver) -> Result<Vec<u8>, String> {
        let mut best: Option<Vec<u8>> = None;
        let mut last_err = String::new();
        for &code in &self.candidates {
            let (instr, _) = match build(code, &self.ops, ip, resolve) {
                Ok(x) => x,
                Err(e) => {
                    last_err = e;
                    continue;
                }
            };
            let mut enc = Encoder::new(64);
            match enc.encode(&instr, ip) {
                Ok(_) => {
                    let bytes = enc.take_buffer();
                    if best.as_ref().is_none_or(|b| bytes.len() < b.len()) {
                        best = Some(bytes);
                    }
                }
                Err(e) => last_err = e.to_string(),
            }
            // Symbols / branches must keep a fixed size: take the first valid form.
            let symbolic = self.ops.iter().any(|o| matches!(o, Operand::Imm(Num::Symbol(_)) | Operand::Mem(Mem { symbol: Some(_), .. })));
            if best.is_some() && (symbolic || self.short_branch || code.op_code().op_count() > 0 && (0..code.op_code().op_count()).any(|i| code.op_code().op_kind(i) == K::br64_4)) {
                break;
            }
        }
        best.ok_or_else(|| format!("cannot encode {:?}: {last_err}", self.text))
    }
}

/// Assemble one line at `ip` (convenience for tests and Lua).
pub fn assemble(line: &str, ip: u64, resolve: Resolver) -> Result<Vec<u8>, String> {
    parse_instruction(line)?.encode(ip, resolve)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asm(s: &str) -> Vec<u8> {
        assemble(s, 0x1000, &|_| None).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_number("100"), Some(0x100));
        assert_eq!(parse_number("#100"), Some(100));
        assert_eq!(parse_number("$64"), Some(0x64));
        assert_eq!(parse_number("-8"), Some(-8));
        assert_eq!(parse_number("(float)1.5"), Some(0x3FC0_0000));
        assert_eq!(parse_number("(int)10"), Some(10));
        assert_eq!(parse_number("newmem"), None);
    }

    #[test]
    fn common_instructions() {
        assert_eq!(asm("nop"), hex("90"));
        assert_eq!(asm("ret"), hex("C3"));
        assert_eq!(asm("mov eax,ecx"), hex("89 C8"));
        assert_eq!(asm("mov rax,[rbx+10]"), hex("48 8B 43 10"));
        assert_eq!(asm("mov [rbx+00000818],eax"), hex("89 83 18 08 00 00"));
        assert_eq!(asm("sub dword ptr [rdi],esi"), hex("29 37"));
        assert_eq!(asm("mov dword ptr [rdi],#999"), hex("C7 07 E7 03 00 00"));
        assert_eq!(asm("mov [rdi],3E7"), hex("C7 07 E7 03 00 00"), "no size → dword, hex default");
        assert_eq!(asm("add eax,5"), hex("83 C0 05"), "imm8 form is shortest");
        assert_eq!(asm("cmp byte ptr [rax+rcx*4-8],1"), hex("80 7C 88 F8 01"));
        assert_eq!(asm("movss xmm0,[rcx+10]"), hex("F3 0F 10 41 10"));
        assert_eq!(asm("movss [rcx+10],xmm1"), hex("F3 0F 11 49 10"));
        assert_eq!(asm("mov eax,(float)100"), hex("B8 00 00 C8 42"));
        assert_eq!(asm("push rbx"), hex("53"));
        assert_eq!(asm("pop r12"), hex("41 5C"));
        assert_eq!(asm("lea rcx,[rsp+20]"), hex("48 8D 4C 24 20"));
        assert_eq!(asm("xor r8d,r8d"), hex("45 31 C0"));
        assert_eq!(asm("inc dword ptr [rax]"), hex("FF 00"));
        assert_eq!(asm("mov rax,123456789ABC"), hex("48 B8 BC 9A 78 56 34 12 00 00"));
    }

    #[test]
    fn branches_and_symbols() {
        let syms = |s: &str| match s {
            "newmem" => Some(0x2000u64),
            "back" => Some(0x1000 - 0x10),
            "game.exe" => Some(0x4FF0),
            _ => None,
        };
        let a = |s: &str| assemble(s, 0x1000, &syms).unwrap();
        // jmp rel32 from 0x1000 to 0x2000: E9 + (0x2000 - 0x1005)
        assert_eq!(a("jmp newmem"), hex("E9 FB 0F 00 00"));
        assert_eq!(a("je newmem"), hex("0F 84 FA 0F 00 00"));
        assert_eq!(a("jz newmem"), hex("0F 84 FA 0F 00 00"), "alias");
        assert_eq!(a("jmp short back"), hex("EB EE"));
        assert_eq!(a("call newmem"), hex("E8 FB 0F 00 00"));
        // [symbol] → RIP-relative: 0x5000 - (0x1000 + 6)
        assert_eq!(a("mov eax,[game.exe+10]"), hex("8B 05 FA 3F 00 00"));
        // Symbol immediate uses a fixed-size form even when unresolved.
        let unresolved = assemble("mov rax,later", 0x1000, &|_| None).unwrap();
        let resolved = assemble("mov rax,later", 0x1000, &|_| Some(0x7fff_0000_1234)).unwrap();
        assert_eq!(unresolved.len(), resolved.len());
        assert_eq!(assemble("jmp later", 0x1000, &|_| None).unwrap().len(), 5);
    }

    #[test]
    fn errors() {
        assert!(assemble("frobnicate eax", 0, &|_| None).is_err());
        assert!(assemble("mov eax,rbx", 0, &|_| None).is_err());
        assert!(assemble("mov [rax", 0, &|_| None).is_err());
    }
}
