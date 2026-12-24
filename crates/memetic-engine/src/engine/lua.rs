//! Lua scripting with the memory API used by `.CT` table scripts.
//!
//! Sandboxed: no `io`, no `os.execute`, no `package`/`require`, no `dofile`/
//! `loadfile` — tables downloaded from the internet carry Lua code, and it must
//! not be able to touch the system. Memory access goes through the session.

use super::Engine;
use crate::protocol::Reply;
use memetic_core::{Address, ProcessMemory, RegionKind};
use memetic_scan::{Pattern, Value, ValueType, aob_scan};
use mlua::{Lua, LuaOptions, MultiValue, StdLib, Value as LV, Variadic};
use std::cell::RefCell;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) fn new_lua() -> Lua {
    let lua = Lua::new_with(StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE, LuaOptions::default())
        .expect("create Lua state");
    let setup = || -> mlua::Result<()> {
        let g = lua.globals();
        g.set("dofile", LV::Nil)?;
        g.set("loadfile", LV::Nil)?;
        // A harmless subset of `os`.
        let os = lua.create_table()?;
        let start = Instant::now();
        os.set("clock", lua.create_function(move |_, ()| Ok(start.elapsed().as_secs_f64()))?)?;
        os.set(
            "time",
            lua.create_function(|_, ()| Ok(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)))?,
        )?;
        g.set("os", os)?;
        Ok(())
    };
    setup().expect("set up Lua sandbox");
    lua
}

fn rt(e: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(e.to_string())
}

fn to_lua_value(v: Value) -> LV {
    match v {
        Value::F32(f) => LV::Number(f as f64),
        Value::F64(f) => LV::Number(f),
        Value::U64(u) => LV::Integer(u as i64),
        Value::I64(i) => LV::Integer(i),
        other => LV::Integer(match other {
            Value::I8(x) => x as i64,
            Value::I16(x) => x as i64,
            Value::I32(x) => x as i64,
            Value::U8(x) => x as i64,
            Value::U16(x) => x as i64,
            Value::U32(x) => x as i64,
            _ => unreachable!(),
        }),
    }
}

fn lua_display(lua: &Lua, v: &LV) -> String {
    match v {
        LV::Nil => "nil".into(),
        LV::Boolean(b) => b.to_string(),
        LV::Integer(i) => i.to_string(),
        LV::Table(_) | LV::Function(_) | LV::Thread(_) | LV::UserData(_) | LV::LightUserData(_) => {
            format!("{}: {:p}", v.type_name(), v.to_pointer())
        }
        other => lua.coerce_string(other.clone()).ok().flatten().map_or_else(|| format!("{other:?}"), |s| s.to_string_lossy()),
    }
}

impl Engine {
    /// Address argument: number, or any address expression (`"Game.exe+10"`, `"[[a+1]+2]"`, `"#3"`).
    fn lua_addr(&self, v: &LV) -> mlua::Result<Address> {
        match v {
            LV::Integer(i) => Ok(*i as u64),
            LV::Number(f) => Ok(*f as u64),
            LV::String(s) => {
                let s = s.to_str()?;
                self.resolve(&self.parse_target(&s).map_err(rt)?).map_err(rt)
            }
            other => Err(rt(format!("expected an address, got {}", other.type_name()))),
        }
    }

    fn lua_read(&self, v: &LV, ty: ValueType) -> mlua::Result<LV> {
        let Some(proc) = &self.proc else { return Ok(LV::Nil) };
        let Ok(addr) = self.lua_addr(v) else { return Ok(LV::Nil) };
        let mut b = vec![0u8; ty.size()];
        Ok(match proc.read(addr, &mut b) {
            Ok(()) => to_lua_value(ty.decode(&b)),
            Err(_) => LV::Nil,
        })
    }

    fn lua_write(&self, v: &LV, ty: ValueType, value: &LV) -> mlua::Result<bool> {
        let Some(proc) = &self.proc else { return Ok(false) };
        let addr = self.lua_addr(v)?;
        let val = match (value, ty.is_float()) {
            (LV::Integer(i), false) => ty.parse(&i.to_string()).map_err(rt)?,
            (LV::Number(f), false) => ty.parse(&(*f as i64).to_string()).map_err(rt)?,
            (LV::Integer(i), true) => ty.parse(&i.to_string()).map_err(rt)?,
            (LV::Number(f), true) => ty.parse(&f.to_string()).map_err(rt)?,
            (LV::String(s), _) => ty.parse(&s.to_str()?).map_err(rt)?,
            (other, _) => return Err(rt(format!("expected a number, got {}", other.type_name()))),
        };
        Ok(proc.write(addr, &val.to_bytes()).is_ok())
    }

    fn lua_aob(&self, pattern: &str, max: usize) -> mlua::Result<Vec<Address>> {
        let pat = Pattern::parse(pattern).map_err(rt)?;
        let Some(p) = &self.proc else { return Ok(Vec::new()) };
        let regions: Vec<_> = p.regions().map_err(rt)?.into_iter().filter(|r| !matches!(r.kind, RegionKind::Special(_))).collect();
        Ok(aob_scan(&**p, &regions, &pat, max))
    }

    /// Run a chunk of Lua. `print` output and returned values come back as messages.
    pub(super) fn run_lua(&self, code: &str, chunk_name: &str) -> Result<Reply, String> {
        let out = RefCell::new(Vec::<String>::new());
        let lua = &self.lua;
        let result = lua.scope(|scope| {
            let g = lua.globals();
            macro_rules! reader {
                ($name:literal, $ty:expr) => {
                    g.set($name, scope.create_function(|_, a: LV| self.lua_read(&a, $ty))?)?;
                };
            }
            macro_rules! writer {
                ($name:literal, $ty:expr) => {
                    g.set($name, scope.create_function(|_, (a, v): (LV, LV)| self.lua_write(&a, $ty, &v))?)?;
                };
            }
            reader!("readByte", ValueType::U8);
            reader!("readSmallInteger", ValueType::I16);
            reader!("readInteger", ValueType::I32);
            reader!("readQword", ValueType::I64);
            reader!("readFloat", ValueType::F32);
            reader!("readDouble", ValueType::F64);
            writer!("writeByte", ValueType::U8);
            writer!("writeSmallInteger", ValueType::I16);
            writer!("writeInteger", ValueType::I32);
            writer!("writeQword", ValueType::I64);
            writer!("writeFloat", ValueType::F32);
            writer!("writeDouble", ValueType::F64);
            let ptr_ty = if self.ptr_size == 4 { ValueType::U32 } else { ValueType::U64 };
            g.set("readPointer", scope.create_function(move |_, a: LV| self.lua_read(&a, ptr_ty))?)?;

            g.set(
                "readBytes",
                scope.create_function(|lua, (a, n, as_table): (LV, usize, Option<bool>)| {
                    let mut buf = vec![0u8; n.min(1 << 20)];
                    let ok = match (&self.proc, self.lua_addr(&a)) {
                        (Some(p), Ok(addr)) => p.read(addr, &mut buf).is_ok(),
                        _ => false,
                    };
                    if !ok {
                        return Ok(MultiValue::from_vec(vec![LV::Nil]));
                    }
                    if as_table.unwrap_or(false) {
                        let t = lua.create_sequence_from(buf.iter().map(|&b| b as i64))?;
                        Ok(MultiValue::from_vec(vec![LV::Table(t)]))
                    } else {
                        Ok(buf.into_iter().map(|b| LV::Integer(b as i64)).collect())
                    }
                })?,
            )?;
            g.set(
                "writeBytes",
                scope.create_function(|_, (a, rest): (LV, Variadic<LV>)| {
                    let mut bytes = Vec::new();
                    for v in rest.iter() {
                        match v {
                            LV::Table(t) => {
                                for b in t.sequence_values::<i64>() {
                                    bytes.push(b? as u8);
                                }
                            }
                            LV::Integer(i) => bytes.push(*i as u8),
                            LV::Number(f) => bytes.push(*f as u8),
                            other => return Err(rt(format!("writeBytes: unexpected {}", other.type_name()))),
                        }
                    }
                    let Some(p) = &self.proc else { return Ok(false) };
                    Ok(p.write(self.lua_addr(&a)?, &bytes).is_ok())
                })?,
            )?;
            g.set(
                "readString",
                scope.create_function(|_, (a, max, wide): (LV, Option<usize>, Option<bool>)| {
                    let (Some(p), Ok(addr)) = (&self.proc, self.lua_addr(&a)) else { return Ok(None) };
                    let max = max.unwrap_or(1000).min(1 << 16);
                    let wide = wide.unwrap_or(false);
                    let mut buf = vec![0u8; if wide { max * 2 } else { max }];
                    let n = p.read_partial(addr, &mut buf).unwrap_or(0);
                    let s = if wide {
                        let units: Vec<u16> = buf[..n].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
                        String::from_utf16_lossy(&units)
                    } else {
                        let end = buf[..n].iter().position(|&b| b == 0).unwrap_or(n);
                        String::from_utf8_lossy(&buf[..end]).into_owned()
                    };
                    Ok(Some(s))
                })?,
            )?;
            g.set("getAddress", scope.create_function(|_, a: LV| Ok(self.lua_addr(&a)? as i64))?)?;
            g.set("getAddressSafe", scope.create_function(|_, a: LV| Ok(self.lua_addr(&a).ok().map(|x| x as i64)))?)?;
            g.set("getOpenedProcessID", scope.create_function(|_, ()| Ok(self.info.as_ref().map_or(0, |i| i.pid)))?)?;

            // Table scripts expect a stringlist: r.Count, r[0], r.destroy().
            g.set(
                "AOBScan",
                scope.create_function(|lua, (pattern, _rest): (String, Variadic<LV>)| {
                    let hits = self.lua_aob(&pattern, 100_000)?;
                    if hits.is_empty() {
                        return Ok(LV::Nil);
                    }
                    let t = lua.create_table()?;
                    t.set("Count", hits.len())?;
                    for (i, h) in hits.iter().enumerate() {
                        t.raw_set(i as i64, format!("{h:X}"))?;
                    }
                    t.set("destroy", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
                    t.set("getString", lua.create_function(|_, (t, i): (mlua::Table, i64)| t.raw_get::<Option<String>>(i))?)?;
                    Ok(LV::Table(t))
                })?,
            )?;
            g.set(
                "AOBScanUnique",
                scope.create_function(|_, (pattern, _rest): (String, Variadic<LV>)| {
                    let hits = self.lua_aob(&pattern, 2)?;
                    Ok(if hits.len() == 1 { Some(hits[0] as i64) } else { None })
                })?,
            )?;

            g.set(
                "print",
                scope.create_function(|lua, args: Variadic<LV>| {
                    out.borrow_mut().push(args.iter().map(|v| lua_display(lua, v)).collect::<Vec<_>>().join("\t"));
                    Ok(())
                })?,
            )?;
            g.set(
                "showMessage",
                scope.create_function(|lua, v: LV| {
                    out.borrow_mut().push(lua_display(lua, &v));
                    Ok(())
                })?,
            )?;
            g.set("sleep", scope.create_function(|_, ms: u64| {
                std::thread::sleep(Duration::from_millis(ms.min(60_000)));
                Ok(())
            })?)?;

            // MeMetic extensions.
            let mm = lua.create_table()?;
            mm.set(
                "freeze",
                scope.create_function(|_, (a, ty, value): (LV, String, Option<LV>)| {
                    let ty: ValueType = ty.parse().map_err(rt)?;
                    let path = match &a {
                        LV::String(s) => self.parse_target(&s.to_str()?).map_err(rt)?,
                        other => memetic_table::PointerPath::absolute(self.lua_addr(other)?),
                    };
                    let value = match value {
                        None | Some(LV::Nil) => None,
                        Some(LV::Integer(i)) => Some(ty.parse(&i.to_string()).map_err(rt)?),
                        Some(LV::Number(f)) => Some(ty.parse(&f.to_string()).map_err(rt)?),
                        Some(LV::String(s)) => Some(ty.parse(&s.to_str()?).map_err(rt)?),
                        Some(other) => return Err(rt(format!("bad freeze value {}", other.type_name()))),
                    };
                    self.start_freeze(path.to_string(), &path, ty, value, None).map_err(rt)?;
                    Ok(true)
                })?,
            )?;
            mm.set(
                "unfreeze",
                scope.create_function(|_, a: LV| {
                    let key = match &a {
                        LV::String(s) => self.parse_target(&s.to_str()?).map_err(rt)?.to_string(),
                        other => memetic_table::PointerPath::absolute(self.lua_addr(other)?).to_string(),
                    };
                    Ok(self.freezer.remove(&key))
                })?,
            )?;
            g.set("memetic", mm)?;

            let ret: MultiValue = lua.load(code).set_name(chunk_name).eval()?;
            Ok(ret.iter().map(|v| lua_display(lua, v)).collect::<Vec<_>>())
        });
        let mut messages = out.into_inner();
        match result {
            Ok(vals) => {
                if !vals.is_empty() {
                    messages.push(format!("=> {}", vals.join(", ")));
                }
                Ok(Reply { messages, data: crate::protocol::Data::None })
            }
            Err(e) => {
                messages.push(format!("lua error: {e}"));
                Err(messages.join("\n"))
            }
        }
    }
}
