//! Mojang's `.brarchive` container, used by current Bedrock packs.
//!
//! Layout (all little-endian), as found in Bedrock Dedicated Server 1.26.71:
//!
//! ```text
//! magic:   u64 = 0x267052a0_b125277d
//! count:   u32
//! version: u32 = 1
//! entries: count * 256 bytes { name_len: u8, name: [u8; 247], offset: u32, size: u32 }
//! data:    concatenated file contents; offsets are relative to the end of the entry table
//! ```
//!
//! An archive at `__brarchive/<dir>.brarchive` holds the files that would
//! otherwise sit directly in `<dir>/`.

use crate::{Error, Result};

pub const MAGIC: u64 = 0x2670_52a0_b125_277d;
const HEADER: usize = 16;
const ENTRY: usize = 256;
const NAME_MAX: usize = 247;

#[derive(Debug)]
pub struct Archive {
    data: Vec<u8>,
    entries: Vec<(String, std::ops::Range<usize>)>,
}

impl Archive {
    pub fn parse(data: Vec<u8>, label: &str) -> Result<Self> {
        let bad = |reason: String| Error::Format { path: label.to_string(), reason };
        if data.len() < HEADER {
            return Err(bad("shorter than the header".into()));
        }
        if u64::from_le_bytes(data[0..8].try_into().unwrap()) != MAGIC {
            return Err(bad("bad magic".into()));
        }
        let count = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
        let version = u32::from_le_bytes(data[12..16].try_into().unwrap());
        if version != 1 {
            return Err(bad(format!("unsupported version {version}")));
        }
        let data_start = count
            .checked_mul(ENTRY)
            .and_then(|t| t.checked_add(HEADER))
            .filter(|&s| s <= data.len())
            .ok_or_else(|| bad(format!("{count} entries do not fit")))?;
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let e = &data[HEADER + i * ENTRY..HEADER + (i + 1) * ENTRY];
            let len = e[0] as usize;
            if len > NAME_MAX {
                return Err(bad(format!("entry {i} name length {len}")));
            }
            let name = std::str::from_utf8(&e[1..1 + len]).map_err(|_| bad(format!("entry {i} name is not UTF-8")))?;
            let offset = u32::from_le_bytes(e[248..252].try_into().unwrap()) as usize;
            let size = u32::from_le_bytes(e[252..256].try_into().unwrap()) as usize;
            let start = data_start + offset;
            let end = start.checked_add(size).filter(|&e| e <= data.len()).ok_or_else(|| bad(format!("entry {name} runs past the end")))?;
            entries.push((name.to_string(), start..end));
        }
        Ok(Self { data, entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(n, _)| n.as_str())
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.entries.iter().find(|(n, _)| n == name).map(|(_, r)| &self.data[r.clone()])
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
pub fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    let mut offset = 0u32;
    for (name, body) in files {
        let mut e = [0u8; ENTRY];
        e[0] = name.len() as u8;
        e[1..1 + name.len()].copy_from_slice(name.as_bytes());
        e[248..252].copy_from_slice(&offset.to_le_bytes());
        e[252..256].copy_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&e);
        offset += body.len() as u32;
    }
    for (_, body) in files {
        out.extend_from_slice(body);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let bytes = build(&[("a.json", b"{}"), ("b.json", b"[1,2]")]);
        let a = Archive::parse(bytes, "test").unwrap();
        assert_eq!(a.names().collect::<Vec<_>>(), ["a.json", "b.json"]);
        assert_eq!(a.get("b.json"), Some(&b"[1,2]"[..]));
        assert_eq!(a.get("c.json"), None);
    }

    #[test]
    fn rejects_truncation() {
        let mut bytes = build(&[("a.json", b"{}")]);
        bytes.pop();
        assert!(Archive::parse(bytes, "test").is_err());
    }
}
