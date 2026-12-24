//! Test harness: spawns the `memetic-testtarget` binary as a child process
//! (being its parent satisfies `ptrace_scope=1`) and drives it over stdin/stdout.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

/// Build (once per test process) and return the path of the target binary.
pub fn target_binary() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        // Separate target dir so we don't contend for the outer cargo's build lock.
        let target_dir = root.join("target/testtarget");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = Command::new(cargo)
            .args(["build", "--quiet", "-p", "memetic-testtarget", "--target-dir"])
            .arg(&target_dir)
            .current_dir(&root)
            .status()
            .expect("run cargo");
        assert!(status.success(), "building memetic-testtarget failed");
        target_dir.join("debug/memetic-testtarget")
    })
}

pub struct Target {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    addrs: HashMap<String, u64>,
}

impl Target {
    pub fn spawn() -> Self {
        let mut child = Command::new(target_binary())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn target");
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut addrs = HashMap::new();
        let mut line = String::new();
        loop {
            line.clear();
            stdout.read_line(&mut line).unwrap();
            let l = line.trim();
            if l == "END" {
                break;
            }
            if let Some(rest) = l.strip_prefix("ADDR ") {
                let (name, hex) = rest.split_once(' ').unwrap();
                addrs.insert(name.to_owned(), u64::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap());
            }
        }
        Self { child, stdin, stdout, addrs }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn addr(&self, name: &str) -> u64 {
        self.addrs[name]
    }

    pub fn cmd(&mut self, c: &str) -> String {
        writeln!(self.stdin, "{c}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        line.trim().to_owned()
    }

    pub fn get(&mut self, key: &str) -> String {
        let line = self.cmd("get");
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(&format!("{key}=")).map(str::to_owned))
            .unwrap_or_else(|| panic!("{key} missing in {line}"))
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

