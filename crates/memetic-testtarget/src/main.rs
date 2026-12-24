//! A tiny deterministic "game" used as a target for MeMetic's tests.
//!
//! It keeps values in the places real games keep them (static data, read-only
//! data, heap objects reached through a pointer chain) and talks a line-based
//! protocol on stdin/stdout so tests can drive it:
//!
//! ```text
//! <- READY pid=1234
//! <- ADDR score 0x...      (static, .data)
//! <- ADDR magic 0x...      (static, .rodata)
//! <- ADDR world 0x...      (static pointer -> World)
//! <- ADDR player 0x...     (heap, reached via [world]+PLAYER_OFFSET)
//! <- ADDR health 0x... / mana / gold / speed / name
//! <- END
//! -> get                   <- VAL health=100 mana=50.5 gold=1337 speed=1.25 score=0 magic=0xc0ffee name=MeMeticHero
//! -> hit 7 | heal 7 | earn 10 | score 1 | quit
//! ```
//!
//! `--addr-file <path>` also writes the ADDR lines to a file.
//! With `--demo` it ignores stdin and changes values by itself (gold +7 and
//! health -1 every 500 ms) for manual testing with the CLI.
//!
//! Every value is read with volatile loads so writes made from outside the
//! process are always observed.

use std::io::{self, BufRead, Write};
use std::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};

#[repr(C)]
pub struct Player {
    pub health: i32,
    pub mana: f32,
    pub gold: i64,
    pub speed: f64,
    pub name: [u8; 32],
}

#[repr(C)]
pub struct World {
    pub tick: u64,
    pub seed: u64,
    pub flags: u64,
    /// Offset 0x18: what pointer-chain tests resolve.
    pub player: *mut Player,
}

/// The game's "take damage" routine. On x86-64 it starts with a 7-byte NOP whose
/// displacement spells "MEMETI" (`0F 1F 80 4D 45 54 49`), followed by
/// `sub dword ptr [rdi], esi` (`29 37`): a stable AOB target for Auto Assembler tests.
#[inline(never)]
fn take_damage(hp: *mut i32, n: i32) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `hp` points to the live player's health.
    unsafe {
        std::arch::asm!(
            ".byte 0x0F, 0x1F, 0x80, 0x4D, 0x45, 0x54, 0x49",
            "sub dword ptr [rdi], esi",
            in("rdi") hp,
            in("esi") n,
        );
    }
    #[cfg(not(target_arch = "x86_64"))]
    // SAFETY: as above.
    unsafe {
        write_volatile(hp, read_volatile(hp) - n)
    };
}

static SCORE: AtomicI32 = AtomicI32::new(0);
static MAGIC: u32 = 0x00C0_FFEE;
static WORLD: AtomicPtr<World> = AtomicPtr::new(std::ptr::null_mut());

fn main() {
    let mut name = [0u8; 32];
    name[..11].copy_from_slice(b"MeMeticHero");
    let player = Box::into_raw(Box::new(Player { health: 100, mana: 50.5, gold: 1337, speed: 1.25, name }));
    let world = Box::into_raw(Box::new(World { tick: 0, seed: 0xDEAD_BEEF, flags: 0, player }));
    WORLD.store(world, Ordering::SeqCst);

    // `--noise <MiB>`: allocate pseudo-random memory to benchmark scans on a realistic footprint.
    let args: Vec<String> = std::env::args().collect();
    let noise_mib: usize = args.iter().position(|a| a == "--noise").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut noise = vec![0u64; noise_mib << 17];
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    for v in noise.iter_mut() {
        // xorshift64
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *v = x;
    }
    std::hint::black_box(&noise);

    // `--addr-file <path>`: also write the ADDR lines there (stdout may be discarded).
    let addr_file = args.iter().position(|a| a == "--addr-file").and_then(|i| args.get(i + 1)).cloned();
    let mut sink: Vec<u8> = Vec::new();
    // Engine-style boxed numbers (layouts per memetic-engines::encoding), each with a
    // decoy holding the same bits but the wrong type tag.
    let mut engines: Box<[u64; 16]> = Box::new([0; 16]);
    engines[0] = 2; // Godot Variant { type: INT } ...
    engines[1] = 4242; // ... payload
    engines[2] = 0; // decoy: Variant { type: NIL } with the same payload
    engines[3] = 4242;
    engines[4] = 4242f64.to_bits(); // GameMaker RValue { real 4242.0, flags 0, kind 0 (REAL) }
    engines[5] = 0;
    engines[6] = 4242f64.to_bits(); // decoy: kind 6
    engines[7] = 6u64 << 32;
    engines[8] = 4242; // Lua 5.4 TValue { int 4242, tag 0x03 }
    engines[9] = 0x03;
    engines[10] = 4242; // decoy: tag 0x13 (float)
    engines[11] = 0x13;
    let engines = Box::leak(engines);

    let out = io::stdout();
    let mut out = out.lock();
    let addr = |p: *const u8| p as usize;
    // SAFETY: `player` and `world` are valid, leaked allocations for the whole program.
    unsafe {
        let out = &mut sink;
        writeln!(out, "READY pid={}", std::process::id()).unwrap();
        writeln!(out, "ADDR score {:#x}", addr(SCORE.as_ptr().cast())).unwrap();
        writeln!(out, "ADDR magic {:#x}", addr(addr_of!(MAGIC).cast())).unwrap();
        writeln!(out, "ADDR world {:#x}", addr(WORLD.as_ptr().cast())).unwrap();
        writeln!(out, "ADDR player {:#x}", addr(player.cast())).unwrap();
        writeln!(out, "ADDR health {:#x}", addr(addr_of!((*player).health).cast())).unwrap();
        writeln!(out, "ADDR mana {:#x}", addr(addr_of!((*player).mana).cast())).unwrap();
        writeln!(out, "ADDR gold {:#x}", addr(addr_of!((*player).gold).cast())).unwrap();
        writeln!(out, "ADDR speed {:#x}", addr(addr_of!((*player).speed).cast())).unwrap();
        writeln!(out, "ADDR name {:#x}", addr(addr_of!((*player).name).cast())).unwrap();
        writeln!(out, "ADDR godot {:#x}", addr(addr_of!(engines[1]).cast())).unwrap();
        writeln!(out, "ADDR gamemaker {:#x}", addr(addr_of!(engines[4]).cast())).unwrap();
        writeln!(out, "ADDR lua54 {:#x}", addr(addr_of!(engines[8]).cast())).unwrap();
        writeln!(out, "END").unwrap();
    }
    out.write_all(&sink).unwrap();
    out.flush().unwrap();
    if let Some(path) = addr_file {
        std::fs::write(path, &sink).unwrap();
    }

    if std::env::args().any(|a| a == "--demo") {
        // Standalone mode for manual testing: values change on their own.
        // gold +7 every 500 ms; health cycles 100 → 1; score +1.
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            // SAFETY: see above.
            unsafe {
                let p = WORLD.load(Ordering::SeqCst).as_ref().unwrap().player;
                write_volatile(addr_of_mut!((*p).gold), read_volatile(addr_of!((*p).gold)) + 7);
                let h = read_volatile(addr_of!((*p).health));
                write_volatile(addr_of_mut!((*p).health), if h <= 1 { 100 } else { h - 1 });
            }
            SCORE.fetch_add(1, Ordering::SeqCst);
        }
    }

    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let mut parts = line.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        let n: i64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        // SAFETY: see above; volatile access because other processes write these fields.
        unsafe {
            let p = WORLD.load(Ordering::SeqCst).as_ref().unwrap().player;
            match cmd {
                "get" => {
                    let name = read_volatile(addr_of!((*p).name));
                    let len = name.iter().position(|&b| b == 0).unwrap_or(name.len());
                    writeln!(
                        out,
                        "VAL health={} mana={} gold={} speed={} score={} magic={:#x} name={}",
                        read_volatile(addr_of!((*p).health)),
                        read_volatile(addr_of!((*p).mana)),
                        read_volatile(addr_of!((*p).gold)),
                        read_volatile(addr_of!((*p).speed)),
                        SCORE.load(Ordering::SeqCst),
                        read_volatile(addr_of!(MAGIC)),
                        String::from_utf8_lossy(&name[..len]),
                    )
                    .unwrap();
                }
                "hit" => take_damage(addr_of_mut!((*p).health), n as i32),
                "heal" => write_volatile(addr_of_mut!((*p).health), read_volatile(addr_of!((*p).health)) + n as i32),
                "earn" => write_volatile(addr_of_mut!((*p).gold), read_volatile(addr_of!((*p).gold)) + n),
                "score" => {
                    SCORE.fetch_add(n as i32, Ordering::SeqCst);
                }
                "quit" => break,
                _ => writeln!(out, "ERR unknown command {cmd:?}").unwrap(),
            }
            if cmd != "get" {
                writeln!(out, "OK").unwrap();
            }
        }
        out.flush().unwrap();
    }
}
