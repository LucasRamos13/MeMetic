#![cfg(target_os = "linux")]

use memetic_binfmt::enumerate_modules;
use memetic_core::{ProcessMemory, RegionKind};
use memetic_os_linux::LinuxProcess;
use memetic_ptr::{FindOptions, PointerMap, StaticRange, rescan};
use memetic_testtarget::Target;

fn map_for(p: &LinuxProcess) -> (PointerMap, Vec<memetic_binfmt::Module>) {
    let regions = p.regions().unwrap();
    let modules = enumerate_modules(p, &regions, None);
    let scan: Vec<_> = regions
        .iter()
        .filter(|r| r.perms.read && r.perms.write && !matches!(r.kind, RegionKind::Special(_)))
        .cloned()
        .collect();
    let statics = modules.iter().map(|m| StaticRange { name: m.name.clone(), base: m.base, end: m.end(), priority: 0 }).collect();
    (PointerMap::build(p, &scan, &regions, statics, 8), modules)
}

#[test]
fn finds_health_chain_and_survives_restart() {
    let t1 = Target::spawn();
    let p1 = LinuxProcess::open(t1.pid()).unwrap();
    let (map, mods) = map_for(&p1);
    let exe = mods.iter().find(|m| m.name == "memetic-testtarget").unwrap();
    let expected = format!("[[memetic-testtarget+{:X}]+18]", t1.addr("world") - exe.base);

    let chains = map.find(t1.addr("health"), &FindOptions::default());
    let paths: Vec<String> = chains.iter().map(|c| c.to_path().to_string()).collect();
    assert!(paths.contains(&expected), "expected {expected} among {} chains: {:?}", paths.len(), &paths[..paths.len().min(20)]);

    // New process: different heap and module addresses (ASLR).
    let t2 = Target::spawn();
    let p2 = LinuxProcess::open(t2.pid()).unwrap();
    let mods2 = enumerate_modules(&p2, &p2.regions().unwrap(), None);
    assert_ne!(t1.addr("health"), t2.addr("health"));
    let base = |n: &str| mods2.iter().find(|m| m.name == n).map(|m| m.base);
    let kept = rescan(&chains, &p2, 8, base, t2.addr("health"));
    let kept_paths: Vec<String> = kept.iter().map(|c| c.to_path().to_string()).collect();
    assert!(kept_paths.contains(&expected), "{kept_paths:?}");
    assert!(kept.len() <= chains.len());
    eprintln!("pointer map: {} pointers; {} chains found, {} survive restart", map.len(), chains.len(), kept.len());
}
