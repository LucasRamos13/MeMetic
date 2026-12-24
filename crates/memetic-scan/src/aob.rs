//! Array-of-bytes search with wildcards (`48 8B ?? 05 4? *`), as used by
//! Lua's `AOBScan` and Auto Assembler `aobscan`.

use memetic_core::{Address, ProcessMemory, Region};
use rayon::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    bytes: Vec<u8>,
    masks: Vec<u8>,
}

impl Pattern {
    /// Parse space-separated hex bytes; `??`, `?`, `*`, `xx` are full wildcards,
    /// `4?` / `?F` are nibble wildcards. Spaces are optional between full bytes
    /// (`488B05` works too).
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut tokens: Vec<String> = Vec::new();
        for word in s.split_whitespace() {
            if matches!(word, "?" | "*" | "??" | "xx" | "XX") {
                tokens.push("??".into());
            } else if word.len() % 2 == 0 {
                tokens.extend(word.as_bytes().chunks(2).map(|c| String::from_utf8_lossy(c).into_owned()));
            } else {
                return Err(format!("bad AOB token {word:?}"));
            }
        }
        let mut bytes = Vec::new();
        let mut masks = Vec::new();
        for t in &tokens {
            let (mut b, mut m) = (0u8, 0u8);
            for (i, c) in t.chars().enumerate() {
                let shift = if i == 0 { 4 } else { 0 };
                match c {
                    '?' | '*' | 'x' | 'X' => {}
                    c => {
                        let d = c.to_digit(16).ok_or_else(|| format!("bad AOB token {t:?}"))? as u8;
                        b |= d << shift;
                        m |= 0xF << shift;
                    }
                }
            }
            bytes.push(b);
            masks.push(m);
        }
        while masks.last() == Some(&0) {
            bytes.pop();
            masks.pop();
        }
        if masks.first() == Some(&0) || masks.is_empty() {
            return Err("AOB pattern must start with a known byte".into());
        }
        Ok(Self { bytes, masks })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn matches_at(&self, hay: &[u8]) -> bool {
        hay.len() >= self.bytes.len() && self.bytes.iter().zip(&self.masks).zip(hay).all(|((b, m), h)| h & m == *b)
    }

    /// Offsets of all matches in `hay`.
    pub fn find_all(&self, hay: &[u8]) -> Vec<usize> {
        let first = self.bytes[0];
        let full_first = self.masks[0] == 0xFF;
        let mut out = Vec::new();
        let mut i = 0;
        while i + self.bytes.len() <= hay.len() {
            if full_first {
                match hay[i..=hay.len() - self.bytes.len()].iter().position(|&b| b == first) {
                    Some(p) => i += p,
                    None => break,
                }
            }
            if self.matches_at(&hay[i..]) {
                out.push(i);
            }
            i += 1;
        }
        out
    }
}

/// Search `regions` for `pattern`; results sorted, at most `max_results`.
pub fn aob_scan<M: ProcessMemory + Sync>(mem: &M, regions: &[Region], pattern: &Pattern, max_results: usize) -> Vec<Address> {
    const CHUNK: usize = 4 << 20;
    let overlap = pattern.len().saturating_sub(1);
    let chunks: Vec<(Address, usize, usize)> = regions
        .iter()
        .filter(|r| r.perms.read)
        .flat_map(|r| {
            (r.start..r.end).step_by(CHUNK).map(move |b| {
                let owned = ((r.end - b) as usize).min(CHUNK);
                (b, owned, ((r.end - b) as usize).min(CHUNK + overlap))
            })
        })
        .collect();
    let mut hits: Vec<Address> = chunks
        .par_iter()
        .flat_map_iter(|&(base, owned, len)| {
            let mut buf = vec![0u8; len];
            let n = mem.read_partial(base, &mut buf).unwrap_or(0);
            pattern.find_all(&buf[..n]).into_iter().filter(move |&o| o < owned).map(move |o| base + o as u64)
        })
        .collect();
    hits.sort_unstable();
    hits.truncate(max_results);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_patterns() {
        let p = Pattern::parse("48 8B ?? 05 4? * ?F").unwrap();
        assert_eq!(p.bytes, vec![0x48, 0x8B, 0, 0x05, 0x40, 0, 0x0F]);
        assert_eq!(p.masks, vec![0xFF, 0xFF, 0, 0xFF, 0xF0, 0, 0x0F]);
        assert_eq!(Pattern::parse("488B05").unwrap().len(), 3);
        assert_eq!(Pattern::parse("90 90 ?? ??").unwrap().len(), 2, "trailing wildcards dropped");
        assert!(Pattern::parse("?? 90").is_err());
        assert!(Pattern::parse("9G").is_err());
        assert!(Pattern::parse("909").is_err());
    }

    #[test]
    fn finds_matches() {
        let p = Pattern::parse("89 83 ?? ?? 00 00").unwrap();
        let hay = [0x90, 0x89, 0x83, 0x10, 0x02, 0x00, 0x00, 0x89, 0x83, 0x10, 0x02, 0x01, 0x00, 0x89, 0x83, 0xAA, 0xBB, 0x00, 0x00];
        assert_eq!(p.find_all(&hay), vec![1, 13]);
        let nib = Pattern::parse("8? 83").unwrap();
        assert_eq!(nib.find_all(&hay), vec![1, 7, 13]);
    }
}
