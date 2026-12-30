//! `Data3D` records: heightmap plus per-sub-chunk biome storages.
//!
//! ```text
//! heightmap: 256 x i16 LE
//! then, for each sub-chunk from the lowest up:
//!   0xff                         same biomes as the storage below
//!   header u8 = bits << 1 | 1    (the low bit is set: palette entries are ids, not NBT)
//!   bits = 0: id i32 LE          (single value, no palette length)
//!   bits > 0: words u32 LE * word_count(bits), palette_len i32 LE, ids i32 LE * palette_len
//! ```
//!
//! Layout confirmed against a world written by BDS 1.26.71.1 (24 storages in
//! the Overworld, single-value storages as `01 <id i32>`).

use obsidian_world::PalettedStorage;
use obsidian_world::palette::{VALID_BITS, word_count};

pub struct Data3D {
    pub heightmap: [i16; 256],
    /// One entry per sub-chunk from the dimension's lowest. `None` where the
    /// record ends early.
    pub biomes: Vec<Option<PalettedStorage<u32>>>,
}

pub fn decode_data3d(data: &[u8], subchunks: usize) -> Result<Data3D, String> {
    if data.len() < 512 {
        return Err(format!("Data3D record is {} bytes, shorter than its heightmap", data.len()));
    }
    let mut heightmap = [0i16; 256];
    for (i, h) in heightmap.iter_mut().enumerate() {
        *h = i16::from_le_bytes([data[2 * i], data[2 * i + 1]]);
    }
    let mut p = 512;
    let i32_at = |p: usize| -> Result<i32, String> {
        data.get(p..p + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap())).ok_or_else(|| "biome storage ends early".to_string())
    };
    let mut biomes: Vec<Option<PalettedStorage<u32>>> = Vec::with_capacity(subchunks);
    while biomes.len() < subchunks && p < data.len() {
        let header = data[p];
        p += 1;
        if header == 0xff {
            let prev = biomes.last().cloned().flatten().ok_or("first biome storage refers to a previous one")?;
            biomes.push(Some(prev));
            continue;
        }
        let bits = header >> 1;
        if !VALID_BITS.contains(&bits) {
            return Err(format!("biome storage bit width {bits}"));
        }
        let storage = if bits == 0 {
            let id = i32_at(p)?;
            p += 4;
            PalettedStorage::uniform(id as u32)
        } else {
            let n = word_count(bits);
            let raw = data.get(p..p + n * 4).ok_or("biome words end early")?;
            p += n * 4;
            let words = raw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
            let len = i32_at(p)?;
            p += 4;
            if len <= 0 || len > 4096 {
                return Err(format!("biome palette length {len}"));
            }
            let mut palette = Vec::with_capacity(len as usize);
            for _ in 0..len {
                palette.push(i32_at(p)? as u32);
                p += 4;
            }
            PalettedStorage::from_raw(bits, words, palette).map_err(|e| format!("{e:?}"))?
        };
        biomes.push(Some(storage));
    }
    biomes.resize(subchunks, None);
    Ok(Data3D { heightmap, biomes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_values_and_repeats() {
        let mut d = vec![0u8; 512];
        d.extend([0x01, 4, 0, 0, 0]); // forest
        d.extend([0xff]);
        d.extend([0x01, 0, 0, 0, 0]); // ocean
        let r = decode_data3d(&d, 24).unwrap();
        assert_eq!(r.biomes.len(), 24);
        assert_eq!(r.biomes[0].as_ref().unwrap().get_index(0), 4);
        assert_eq!(r.biomes[1].as_ref().unwrap().get_index(4095), 4);
        assert_eq!(r.biomes[2].as_ref().unwrap().get_index(7), 0);
        assert!(r.biomes[3].is_none());
    }

    #[test]
    fn paletted() {
        let mut d = vec![0u8; 512];
        d.push((1 << 1) | 1);
        let mut words = vec![0u32; word_count(1)];
        words[0] = 1; // slot 0 = palette[1]
        for w in words {
            d.extend(w.to_le_bytes());
        }
        d.extend(2i32.to_le_bytes());
        d.extend(1i32.to_le_bytes());
        d.extend(7i32.to_le_bytes());
        let r = decode_data3d(&d, 1).unwrap();
        let s = r.biomes[0].as_ref().unwrap();
        assert_eq!((s.get_index(0), s.get_index(1)), (7, 1));
    }
}
