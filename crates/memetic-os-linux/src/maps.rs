use memetic_core::{Error, Perms, Region, RegionKind, Result};
use std::path::PathBuf;

/// Parse the contents of `/proc/<pid>/maps`.
pub fn parse_maps(text: &str) -> Result<Vec<Region>> {
    text.lines().filter(|l| !l.trim().is_empty()).map(parse_line).collect()
}

fn parse_line(line: &str) -> Result<Region> {
    let bad = || Error::Parse(format!("bad maps line: {line:?}"));

    // Fields: range perms offset dev inode [path]. The path may contain spaces,
    // so split the first five fields off manually.
    let mut rest = line;
    let mut fields = [""; 5];
    for f in &mut fields {
        rest = rest.trim_start();
        let end = rest.find(' ').unwrap_or(rest.len());
        *f = &rest[..end];
        rest = &rest[end..];
    }
    let path = rest.trim_start();

    let (start, end) = fields[0].split_once('-').ok_or_else(bad)?;
    let start = u64::from_str_radix(start, 16).map_err(|_| bad())?;
    let end = u64::from_str_radix(end, 16).map_err(|_| bad())?;

    let p = fields[1].as_bytes();
    if p.len() != 4 {
        return Err(bad());
    }
    let perms = Perms { read: p[0] == b'r', write: p[1] == b'w', exec: p[2] == b'x', shared: p[3] == b's' };
    let offset = u64::from_str_radix(fields[2], 16).map_err(|_| bad())?;
    let inode: u64 = fields[4].parse().map_err(|_| bad())?;

    let kind = if path.is_empty() {
        RegionKind::Anonymous
    } else if path == "[heap]" {
        RegionKind::Heap
    } else if path.starts_with("[stack") {
        RegionKind::Stack
    } else if path.starts_with('[') {
        RegionKind::Special(path.to_owned())
    } else if !path.starts_with('/') {
        // "anon_inode:[dmabuf]", "anon_inode:i915.gem" (GPU buffers), etc.
        let _ = inode;
        RegionKind::Special(path.to_owned())
    } else {
        RegionKind::File(PathBuf::from(path))
    };

    Ok(Region { start, end, perms, offset, kind })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
5583f6a00000-5583f6a02000 r--p 00000000 00:1f 1234   /usr/bin/cat
5583f6a02000-5583f6a07000 r-xp 00002000 00:1f 1234   /usr/bin/cat
5583f8000000-5583f8021000 rw-p 00000000 00:00 0      [heap]
7f0000000000-7f0000100000 rw-p 00000000 00:00 0 
7f1000000000-7f1000010000 r--s 00000000 00:1f 99     /home/u/My Games/data file.bin (deleted)
7ffd00000000-7ffd00021000 rw-p 00000000 00:00 0      [stack]
7ffd000fe000-7ffd00100000 r-xp 00000000 00:00 0      [vdso]
";

    #[test]
    fn parses_sample() {
        let r = parse_maps(SAMPLE).unwrap();
        assert_eq!(r.len(), 7);
        assert_eq!(r[1].start, 0x5583f6a02000);
        assert_eq!(r[1].perms.to_string(), "r-xp");
        assert_eq!(r[1].offset, 0x2000);
        assert_eq!(r[1].file().unwrap().to_str(), Some("/usr/bin/cat"));
        assert_eq!(r[2].kind, RegionKind::Heap);
        assert_eq!(r[3].kind, RegionKind::Anonymous);
        assert_eq!(
            r[4].file().unwrap().to_str(),
            Some("/home/u/My Games/data file.bin (deleted)")
        );
        assert!(r[4].perms.shared);
        assert_eq!(r[5].kind, RegionKind::Stack);
        assert_eq!(r[6].kind, RegionKind::Special("[vdso]".into()));
    }

    #[test]
    fn parses_self() {
        let text = std::fs::read_to_string("/proc/self/maps").unwrap();
        let r = parse_maps(&text).unwrap();
        assert!(r.iter().any(|r| r.kind == RegionKind::Stack));
    }
}
