//! `SubChunkPrefix` records.
//!
//! ```text
//! format 1:  version=1, storage
//! format 8:  version=8, storage_count u8, storage * count
//! format 9:  version=9, storage_count u8, y_index i8, storage * count
//!
//! storage:   header u8 = bits_per_block << 1 | runtime_flag (0 on disk)
//!            words: u32 LE * word_count(bits)      (none when bits = 0)
//!            palette_len: i32 LE
//!            palette: little-endian NBT compound * palette_len
//!                     { name: String, states: Compound, version: Int }
//! ```

use obsidian_nbt::{Flavor, Tag};
use obsidian_world::palette::word_count;
use obsidian_world::{BlockRegistry, BlockState, PalettedStorage, StateValue, SubChunk};

/// Decodes a sub-chunk record, interning its block states.
pub fn decode_subchunk(data: &[u8], registry: &BlockRegistry) -> Result<SubChunk, String> {
    let mut r = Cursor { data, pos: 0 };
    let version = r.u8()?;
    let count = match version {
        1 => 1,
        8 => r.u8()? as usize,
        9 => {
            let count = r.u8()? as usize;
            let _y = r.u8()? as i8; // also in the key; the key is authoritative
            count
        }
        0 | 2..=7 => return Err(format!("legacy sub-chunk format {version} is not supported yet")),
        other => return Err(format!("unknown sub-chunk format {other}")),
    };
    let mut layers = Vec::with_capacity(count);
    for _ in 0..count {
        layers.push(read_storage(&mut r, registry)?);
    }
    Ok(SubChunk::from_layers(layers))
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.data.get(self.pos..self.pos + n).ok_or("record ends early")?;
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn peek_i32(&self) -> Option<i32> {
        self.data.get(self.pos..self.pos + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()))
    }
}

fn read_storage(r: &mut Cursor<'_>, registry: &BlockRegistry) -> Result<PalettedStorage, String> {
    let header = r.u8()?;
    if header & 1 != 0 {
        return Err("storage uses runtime ids, which are not valid on disk".into());
    }
    let bits = header >> 1;
    let n_words = word_count(bits);
    let raw = r.take(n_words * 4)?;
    let words: Vec<u32> = raw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();

    // A single-value storage may omit the palette length; the entry then
    // starts directly with an NBT compound tag (0x0a).
    let palette_len = if bits == 0 && r.peek_i32() != Some(1) {
        1
    } else {
        let n = r.i32()?;
        if n <= 0 || n as usize > 4096 {
            return Err(format!("palette length {n}"));
        }
        n as usize
    };

    let (tags, used) = obsidian_nbt::from_bytes_multiple(&r.data[r.pos..], Flavor::LittleEndian, palette_len)
        .map_err(|e| format!("palette NBT: {e}"))?;
    r.pos += used;
    let palette = tags.iter().map(|t| block_state(t).map(|s| registry.intern(s))).collect::<Result<Vec<_>, _>>()?;
    PalettedStorage::from_raw(bits, words, palette).map_err(|e| format!("{e:?}"))
}

fn block_state(tag: &Tag) -> Result<BlockState, String> {
    let c = tag.as_compound().ok_or("palette entry is not a compound")?;
    let name = c.get_str("name").ok_or("palette entry has no name")?;
    let mut states = Vec::new();
    match c.get("states") {
        Some(Tag::Compound(s)) => {
            for (k, v) in s.iter() {
                let v = match v {
                    Tag::Byte(b) => StateValue::Byte(*b as u8),
                    Tag::Int(i) => StateValue::Int(*i),
                    Tag::String(s) => StateValue::String(s.clone()),
                    other => return Err(format!("state {k} has tag type {}", other.id())),
                };
                states.push((k.to_string(), v));
            }
        }
        Some(_) => return Err("states is not a compound".into()),
        None if c.get("val").is_some() => {
            return Err(format!("{name} uses a pre-1.13 data value; block-state upgrading is not implemented yet"));
        }
        None => {}
    }
    Ok(BlockState::new(name, states))
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_nbt::{Compound, to_bytes};

    fn entry(name: &str) -> Vec<u8> {
        let mut c = Compound::new();
        c.insert("name", Tag::String(name.into()));
        c.insert("states", Tag::Compound(Compound::new()));
        c.insert("version", Tag::Int(18_168_865));
        to_bytes("", &Tag::Compound(c), Flavor::LittleEndian).unwrap()
    }

    #[test]
    fn decodes_format_9_with_two_layers() {
        let r = BlockRegistry::new();
        let mut d = vec![9, 2, 0xfc];
        // Layer 0: 1 bit, slot 0 = stone, rest air.
        d.push(1 << 1);
        let mut words = vec![0u32; word_count(1)];
        words[0] = 0b10;
        for w in &words {
            d.extend_from_slice(&w.to_le_bytes());
        }
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend(entry("minecraft:stone"));
        d.extend(entry("minecraft:air"));
        // Layer 1: uniform water, with palette length.
        d.push(0);
        d.extend_from_slice(&1i32.to_le_bytes());
        d.extend(entry("minecraft:water"));

        let sub = decode_subchunk(&d, &r).unwrap();
        let name = |id| r.state(id).unwrap().name().to_string();
        assert_eq!(name(sub.block_index(0)), "minecraft:stone");
        assert_eq!(name(sub.block_index(1)), "minecraft:air");
        assert_eq!(sub.layers().len(), 2);
        assert_eq!(name(sub.layers()[1].get_index(100)), "minecraft:water");
    }

    #[test]
    fn rejects_legacy_formats() {
        assert!(decode_subchunk(&[0], &BlockRegistry::new()).unwrap_err().contains("legacy"));
    }
}
