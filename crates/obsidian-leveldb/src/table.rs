//! Sorted table files (`.ldb`).

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use crate::block::Block;
use crate::coding::{get_varint64, parse_internal_key};
use crate::{Entry, Error, Result, TYPE_DELETION, TYPE_VALUE, crc32c, io_err};

const FOOTER_SIZE: usize = 48;
const MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const BLOCK_TRAILER: usize = 5;

#[derive(Clone, Copy, Debug)]
struct Handle {
    offset: u64,
    size: u64,
}

impl Handle {
    fn decode(input: &mut &[u8]) -> Result<Self> {
        Ok(Self { offset: get_varint64(input)?, size: get_varint64(input)? })
    }
}

pub struct Table {
    file: File,
    path: PathBuf,
    /// Index entries: (separator internal key, data block handle).
    index: Vec<(Vec<u8>, Handle)>,
}

impl Table {
    pub fn open(path: &Path, size: u64) -> Result<Self> {
        let file = File::open(path).map_err(io_err(path))?;
        if (size as usize) < FOOTER_SIZE {
            return Err(Error::Corrupt(format!("{} is too small", path.display())));
        }
        let mut footer = [0u8; FOOTER_SIZE];
        file.read_exact_at(&mut footer, size - FOOTER_SIZE as u64).map_err(io_err(path))?;
        if u64::from_le_bytes(footer[40..48].try_into().unwrap()) != MAGIC {
            return Err(Error::Corrupt(format!("{} has a bad table magic", path.display())));
        }
        let mut input = &footer[..40];
        let _metaindex = Handle::decode(&mut input)?;
        let index_handle = Handle::decode(&mut input)?;

        let mut t = Self { file, path: path.to_path_buf(), index: Vec::new() };
        let index_block = t.read_block(index_handle)?;
        let mut index = Vec::new();
        index_block.for_each(|k, v| {
            let mut v = v;
            index.push((k.to_vec(), Handle::decode(&mut v)?));
            Ok(true)
        })?;
        t.index = index;
        Ok(t)
    }

    fn read_block(&self, h: Handle) -> Result<Block> {
        let len = usize::try_from(h.size)
            .ok()
            .and_then(|s| s.checked_add(BLOCK_TRAILER))
            .ok_or_else(|| Error::Corrupt("block handle too large".into()))?;
        let mut raw = vec![0u8; len];
        self.file.read_exact_at(&mut raw, h.offset).map_err(io_err(&self.path))?;
        let n = h.size as usize;
        let kind = raw[n];
        let stored = u32::from_le_bytes(raw[n + 1..n + 5].try_into().unwrap());
        if crc32c::unmask(stored) != crc32c::value(&raw[..n + 1]) {
            return Err(Error::Corrupt(format!("block checksum mismatch in {} at {}", self.path.display(), h.offset)));
        }
        raw.truncate(n);
        let data = match kind {
            0 => raw,
            2 => inflate(flate2::read::ZlibDecoder::new(raw.as_slice()), &self.path)?,
            4 => inflate(flate2::read::DeflateDecoder::new(raw.as_slice()), &self.path)?,
            other => return Err(Error::UnsupportedCompression(other)),
        };
        Block::new(data)
    }

    /// Newest entry for `key` in this table, if the table has one.
    pub fn get(&self, key: &[u8]) -> Result<Option<Entry>> {
        // Index separators are >= every key in their block, so the first
        // block whose separator's user key is >= `key` is the only candidate
        // (the user key could continue into the next block only with older
        // sequence numbers, which never win).
        let start = self.index.partition_point(|(sep, _)| {
            parse_internal_key(sep).map(|(u, _, _)| u < key).unwrap_or(true)
        });
        for (_, handle) in self.index.iter().skip(start) {
            let block = self.read_block(*handle)?;
            let mut found = None;
            let mut past = false;
            block.for_each(|ikey, value| {
                let (user, seq, kind) = parse_internal_key(ikey)?;
                match user.cmp(key) {
                    std::cmp::Ordering::Less => Ok(true),
                    std::cmp::Ordering::Greater => {
                        past = true;
                        Ok(false)
                    }
                    std::cmp::Ordering::Equal => {
                        found = Some(entry(seq, kind, value)?);
                        Ok(false)
                    }
                }
            })?;
            if found.is_some() || past {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// Every entry in the table (all sequence numbers).
    pub fn for_each(&self, f: &mut impl FnMut(Vec<u8>, Entry)) -> Result<()> {
        for (_, handle) in &self.index {
            self.read_block(*handle)?.for_each(|ikey, value| {
                let (user, seq, kind) = parse_internal_key(ikey)?;
                f(user.to_vec(), entry(seq, kind, value)?);
                Ok(true)
            })?;
        }
        Ok(())
    }
}

fn entry(seq: u64, kind: u8, value: &[u8]) -> Result<Entry> {
    match kind {
        TYPE_VALUE => Ok(Entry { seq, value: Some(value.to_vec()) }),
        TYPE_DELETION => Ok(Entry { seq, value: None }),
        other => Err(Error::Corrupt(format!("internal key type {other}"))),
    }
}

fn inflate(mut r: impl Read, path: &Path) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    r.read_to_end(&mut out).map_err(|e| Error::Corrupt(format!("bad compressed block in {}: {e}", path.display())))?;
    Ok(out)
}
