//! Bedrock-layout paletted block storage.

use obsidian_core::LocalPos;

use crate::BlockId;

pub const VOLUME: usize = 4096;

/// Bit widths Bedrock accepts for packed palette indices. `0` means the whole
/// storage is one value and has no index words.
pub const VALID_BITS: [u8; 9] = [0, 1, 2, 3, 4, 5, 6, 8, 16];

/// Number of `u32` words used at a given bit width. Indices never span two
/// words, so e.g. 3 bits give 10 per word and 410 words.
pub const fn word_count(bits: u8) -> usize {
    if bits == 0 {
        return 0;
    }
    let per_word = 32 / bits as usize;
    VOLUME.div_ceil(per_word)
}

/// 4096 slots packed as palette indices. `T` is [`BlockId`] for blocks and
/// `u32` biome ids for biome storages, which use the same layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PalettedStorage<T = BlockId> {
    bits: u8,
    words: Box<[u32]>,
    palette: Vec<T>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FromRawError {
    BadBitWidth(u8),
    WrongWordCount { expected: usize, found: usize },
    IndexOutOfPalette { index: u32, palette_len: usize },
    EmptyPalette,
}

impl<T: Copy + PartialEq> PalettedStorage<T> {
    /// A storage filled with one block.
    pub fn uniform(block: T) -> Self {
        Self { bits: 0, words: Box::new([]), palette: vec![block] }
    }

    /// Builds a storage from decoded Bedrock data, validating every index.
    pub fn from_raw(bits: u8, words: Vec<u32>, palette: Vec<T>) -> Result<Self, FromRawError> {
        if !VALID_BITS.contains(&bits) {
            return Err(FromRawError::BadBitWidth(bits));
        }
        if palette.is_empty() {
            return Err(FromRawError::EmptyPalette);
        }
        if words.len() != word_count(bits) {
            return Err(FromRawError::WrongWordCount { expected: word_count(bits), found: words.len() });
        }
        let s = Self { bits, words: words.into_boxed_slice(), palette };
        if bits > 0 {
            for i in 0..VOLUME {
                let index = s.index_at(i);
                if index as usize >= s.palette.len() {
                    return Err(FromRawError::IndexOutOfPalette { index, palette_len: s.palette.len() });
                }
            }
        }
        Ok(s)
    }

    pub fn bits(&self) -> u8 {
        self.bits
    }

    pub fn palette(&self) -> &[T] {
        &self.palette
    }

    pub fn words(&self) -> &[u32] {
        &self.words
    }

    pub fn is_uniform(&self) -> bool {
        self.bits == 0
    }

    #[inline]
    fn index_at(&self, i: usize) -> u32 {
        if self.bits == 0 {
            return 0;
        }
        let per_word = 32 / self.bits as usize;
        let word = self.words[i / per_word];
        let shift = (i % per_word) * self.bits as usize;
        (word >> shift) & ((1u32 << self.bits) - 1)
    }

    #[inline]
    fn set_index_at(&mut self, i: usize, index: u32) {
        let per_word = 32 / self.bits as usize;
        let shift = (i % per_word) * self.bits as usize;
        let mask = ((1u32 << self.bits) - 1) << shift;
        let w = &mut self.words[i / per_word];
        *w = (*w & !mask) | (index << shift);
    }

    /// Block at a Bedrock-order index (`x << 8 | z << 4 | y`).
    #[inline]
    pub fn get_index(&self, i: usize) -> T {
        self.palette[self.index_at(i) as usize]
    }

    #[inline]
    pub fn get(&self, pos: LocalPos) -> T {
        self.get_index(pos.index())
    }

    pub fn set(&mut self, pos: LocalPos, block: T) {
        let i = pos.index();
        let index = match self.palette.iter().position(|&b| b == block) {
            Some(_) if self.bits == 0 => return,
            Some(p) => p as u32,
            None => {
                self.palette.push(block);
                let needed = self.palette.len();
                if needed > (1usize << self.bits) || self.bits == 0 {
                    self.grow_to(bits_for(needed));
                }
                (needed - 1) as u32
            }
        };
        self.set_index_at(i, index);
    }

    /// Repacks at a wider bit width. Palette entries keep their positions.
    fn grow_to(&mut self, bits: u8) {
        let old = std::mem::replace(self, Self { bits, words: vec![0; word_count(bits)].into_boxed_slice(), palette: Vec::new() });
        self.palette = old.palette.clone();
        for i in 0..VOLUME {
            self.set_index_at(i, old.index_at(i));
        }
    }

    /// Drops unused palette entries and repacks at the narrowest width.
    pub fn compact(&mut self) {
        let mut used = vec![false; self.palette.len()];
        for i in 0..VOLUME {
            used[self.index_at(i) as usize] = true;
        }
        let mut remap = vec![0u32; self.palette.len()];
        let mut palette = Vec::new();
        for (old, &u) in used.iter().enumerate() {
            if u {
                remap[old] = palette.len() as u32;
                palette.push(self.palette[old]);
            }
        }
        let bits = if palette.len() == 1 { 0 } else { bits_for(palette.len()) };
        let mut out = Self { bits, words: vec![0; word_count(bits)].into_boxed_slice(), palette };
        if bits > 0 {
            for i in 0..VOLUME {
                out.set_index_at(i, remap[self.index_at(i) as usize]);
            }
        }
        *self = out;
    }

    /// True if every slot holds `block`.
    pub fn is_all(&self, block: T) -> bool {
        if self.bits == 0 {
            return self.palette[0] == block;
        }
        (0..VOLUME).all(|i| self.get_index(i) == block)
    }
}

/// Smallest valid bit width that can index `palette_len` entries.
pub fn bits_for(palette_len: usize) -> u8 {
    VALID_BITS
        .iter()
        .copied()
        .find(|&b| b > 0 && (1usize << b) >= palette_len)
        .expect("palette larger than 65536 entries")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_counts_match_bedrock() {
        let expected = [(1, 128), (2, 256), (3, 410), (4, 512), (5, 683), (6, 820), (8, 1024), (16, 2048)];
        for (bits, words) in expected {
            assert_eq!(word_count(bits), words, "bits {bits}");
        }
    }

    #[test]
    fn grows_through_every_width_and_compacts() {
        let mut s = PalettedStorage::uniform(BlockId(0));
        for i in 0..VOLUME {
            let pos = LocalPos::from_index(i);
            s.set(pos, BlockId((i % 300) as u32));
        }
        assert_eq!(s.bits(), 16);
        for i in 0..VOLUME {
            assert_eq!(s.get_index(i), BlockId((i % 300) as u32));
        }
        // Overwrite everything with 3 values: compact should pick 2 bits.
        for i in 0..VOLUME {
            s.set(LocalPos::from_index(i), BlockId((i % 3) as u32 + 1000));
        }
        s.compact();
        assert_eq!(s.bits(), 2);
        assert_eq!(s.palette().len(), 3);
        for i in 0..VOLUME {
            assert_eq!(s.get_index(i), BlockId((i % 3) as u32 + 1000));
        }
        // And to uniform.
        for i in 0..VOLUME {
            s.set(LocalPos::from_index(i), BlockId(5));
        }
        s.compact();
        assert!(s.is_uniform());
        assert!(s.is_all(BlockId(5)));
    }

    #[test]
    fn odd_widths_do_not_span_words() {
        // 3 bits: 10 entries per word, top 2 bits unused.
        let mut words = vec![0u32; word_count(3)];
        words[0] = 0b111 << 27; // slot 9 = 7
        let palette = (0..8).map(BlockId).collect();
        let s = PalettedStorage::from_raw(3, words, palette).unwrap();
        assert_eq!(s.get_index(9), BlockId(7));
        assert_eq!(s.get_index(10), BlockId(0));
    }

    #[test]
    fn from_raw_rejects_bad_indices() {
        let words = vec![u32::MAX; word_count(1)];
        let err = PalettedStorage::from_raw(1, words, vec![BlockId(0)]).unwrap_err();
        assert_eq!(err, FromRawError::IndexOutOfPalette { index: 1, palette_len: 1 });
    }
}
