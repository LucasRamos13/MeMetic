//! Auto Assembler scripts of the table: enable/disable against the target.

use super::{Engine, Proc};
use crate::protocol::{Data, Reply, ScriptRow};
use memetic_aa::{Env, Section};
use memetic_binfmt::Module;
use memetic_core::{Address, ProcessMemory, RegionKind};
use memetic_os_linux::inject::{remote_alloc, remote_free};
use memetic_scan::{Pattern, aob_scan};
use memetic_table::Script;
use std::collections::HashMap;
use std::sync::Arc;

/// Allocations made by one script, by (lowercase) name: (address, size).
pub(super) type Allocs = HashMap<String, (Address, u64)>;

struct TargetEnv<'a> {
    proc: Arc<Proc>,
    modules: &'a [Module],
    symbols: &'a mut HashMap<String, Address>,
    allocs: &'a mut Allocs,
}

impl Env for TargetEnv<'_> {
    fn resolve_symbol(&self, name: &str) -> Option<u64> {
        let n = name.trim_matches('"');
        self.modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(n))
            .map(|m| m.base)
            .or_else(|| self.symbols.get(&n.to_ascii_lowercase()).copied())
    }

    fn aob_scan(&self, module: Option<&str>, pattern: &str) -> Result<Vec<u64>, String> {
        let pat = Pattern::parse(pattern)?;
        let mut regions: Vec<_> = self.proc.regions().map_err(|e| e.to_string())?.into_iter().filter(|r| r.perms.read && !matches!(r.kind, RegionKind::Special(_))).collect();
        if let Some(m) = module {
            let m = self.modules.iter().find(|x| x.name.eq_ignore_ascii_case(m)).ok_or_else(|| format!("module {m:?} not loaded"))?;
            regions.retain(|r| r.start < m.end() && m.base < r.end);
            for r in &mut regions {
                r.start = r.start.max(m.base);
                r.end = r.end.min(m.end());
            }
        }
        Ok(aob_scan(&*self.proc, &regions, &pat, 16))
    }

    fn alloc(&mut self, name: &str, size: u64, near: Option<u64>) -> Result<u64, String> {
        let a = remote_alloc(&self.proc, size, near).map_err(|e| format!("alloc({name}): {e}"))?;
        self.allocs.insert(name.to_ascii_lowercase(), (a, size));
        Ok(a)
    }

    fn allocation(&self, name: &str) -> Option<u64> {
        self.allocs.get(&name.to_ascii_lowercase()).map(|a| a.0)
    }

    fn dealloc(&mut self, name: &str) -> Result<(), String> {
        match self.allocs.remove(&name.to_ascii_lowercase()) {
            Some((a, size)) => remote_free(&self.proc, a, size).map_err(|e| format!("dealloc({name}): {e}")),
            None => Ok(()), // unknown deallocs are ignored, as .CT scripts expect
        }
    }

    fn read(&self, addr: u64, len: usize) -> Result<Vec<u8>, String> {
        let mut b = vec![0u8; len];
        self.proc.read(addr, &mut b).map_err(|e| e.to_string())?;
        Ok(b)
    }

    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), String> {
        self.proc.write(addr, data).map_err(|e| e.to_string())
    }

    fn register_symbol(&mut self, name: &str, addr: u64) {
        self.symbols.insert(name.to_ascii_lowercase(), addr);
    }

    fn unregister_symbol(&mut self, name: &str) {
        self.symbols.remove(&name.to_ascii_lowercase());
    }
}

impl Engine {
    pub(super) fn script_rows(&self) -> Reply {
        let rows = self
            .table
            .scripts
            .iter()
            .enumerate()
            .map(|(i, s)| ScriptRow {
                index: i,
                group: s.group.clone(),
                description: s.description.clone(),
                lines: s.code.lines().count(),
                enabled: self.scripts_enabled.contains(&i),
            })
            .collect();
        Reply::data(Data::Scripts { rows })
    }

    pub(super) fn script_set(&mut self, index: usize, enable: bool) -> Result<Reply, String> {
        let script = self.table.scripts.get(index).ok_or_else(|| format!("no script {index} (see 'scripts')"))?.clone();
        if self.scripts_enabled.contains(&index) == enable {
            return Err(format!("script [{index}] is already {}", if enable { "enabled" } else { "disabled" }));
        }
        let proc = self.proc()?.clone();
        // Fresh module list: scripts often target DLLs loaded after attach.
        self.refresh_regions()?;
        let allocs = self.script_allocs.entry(index).or_default();
        let mut env = TargetEnv { proc, modules: &self.modules, symbols: &mut self.user_symbols, allocs };
        let report = memetic_aa::run(&script.code, if enable { Section::Enable } else { Section::Disable }, &mut env)
            .map_err(|e| format!("[{index}] {}: {e}", script.description))?;
        if enable {
            self.scripts_enabled.insert(index);
        } else {
            self.scripts_enabled.remove(&index);
        }
        let mut r = self.script_rows();
        let bytes: usize = report.writes.iter().map(|w| w.1).sum();
        r.messages.push(format!(
            "[{index}] {} {} ({} bytes written{}{})",
            script.description,
            if enable { "enabled" } else { "disabled" },
            bytes,
            if report.allocations.is_empty() { String::new() } else { format!(", {} allocation(s)", report.allocations.len()) },
            if report.registered.is_empty() { String::new() } else { format!(", symbols: {}", report.registered.join(", ")) },
        ));
        Ok(r)
    }

    pub(super) fn script_add(&mut self, description: String, code: String) -> Reply {
        self.table.scripts.push(Script { description, group: None, code });
        self.script_rows()
    }
}
