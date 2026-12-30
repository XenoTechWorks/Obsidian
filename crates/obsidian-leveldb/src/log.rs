//! LevelDB log format (used by write-ahead logs and the MANIFEST).
//!
//! The file is a sequence of 32 KiB blocks. Each physical record is
//! `crc32c u32 (masked, over type+payload), length u16, type u8, payload`;
//! a logical record is one FULL record or a FIRST, MIDDLE..., LAST run.
//! A record header never straddles a block: fewer than 7 bytes left in a
//! block are zero padding.

use crate::crc32c;

const BLOCK_SIZE: usize = 32 * 1024;
const HEADER_SIZE: usize = 7;

const FULL: u8 = 1;
const FIRST: u8 = 2;
const MIDDLE: u8 = 3;
const LAST: u8 = 4;

pub struct LogReader<'a> {
    data: &'a [u8],
    pos: usize,
    dropped: usize,
}

impl<'a> LogReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, dropped: 0 }
    }

    /// Bytes skipped because of checksum errors or truncation.
    pub fn dropped_bytes(&self) -> usize {
        self.dropped
    }

    /// Next physical record as (type, payload), or None at end of data.
    fn physical(&mut self) -> Option<(u8, &'a [u8])> {
        loop {
            let block_left = BLOCK_SIZE - self.pos % BLOCK_SIZE;
            if block_left < HEADER_SIZE {
                self.pos += block_left;
            }
            if self.pos + HEADER_SIZE > self.data.len() {
                self.dropped += self.data.len().saturating_sub(self.pos);
                self.pos = self.data.len();
                return None;
            }
            let h = &self.data[self.pos..self.pos + HEADER_SIZE];
            let crc = u32::from_le_bytes(h[0..4].try_into().unwrap());
            let len = u16::from_le_bytes(h[4..6].try_into().unwrap()) as usize;
            let ty = h[6];
            if ty == 0 && len == 0 {
                // Zero-filled tail of a preallocated block: skip to next block.
                self.pos += BLOCK_SIZE - self.pos % BLOCK_SIZE;
                continue;
            }
            let start = self.pos + HEADER_SIZE;
            let end = start + len;
            if end > self.data.len() || HEADER_SIZE + len > BLOCK_SIZE - self.pos % BLOCK_SIZE {
                // Truncated write at the end of the log, or a bad length:
                // drop the rest of this block, as LevelDB does.
                let skip = (BLOCK_SIZE - self.pos % BLOCK_SIZE).min(self.data.len() - self.pos);
                self.dropped += skip;
                self.pos += skip;
                continue;
            }
            let actual = crc32c::extend(crc32c::value(&[ty]), &self.data[start..end]);
            self.pos = end;
            if actual != crc32c::unmask(crc) {
                self.dropped += HEADER_SIZE + len;
                continue;
            }
            return Some((ty, &self.data[start..end]));
        }
    }

    /// Next complete logical record.
    pub fn next_record(&mut self) -> Option<Vec<u8>> {
        let mut assembling: Option<Vec<u8>> = None;
        loop {
            let (ty, payload) = self.physical()?;
            match ty {
                FULL => {
                    if let Some(partial) = assembling.take() {
                        self.dropped += partial.len();
                    }
                    return Some(payload.to_vec());
                }
                FIRST => {
                    if let Some(partial) = assembling.replace(payload.to_vec()) {
                        self.dropped += partial.len();
                    }
                }
                MIDDLE | LAST => match assembling.as_mut() {
                    Some(buf) => {
                        buf.extend_from_slice(payload);
                        if ty == LAST {
                            return assembling;
                        }
                    }
                    None => self.dropped += payload.len(),
                },
                _ => self.dropped += payload.len(),
            }
        }
    }
}

#[cfg(test)]
pub fn write_log(records: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for rec in records {
        append_record(&mut out, 0, rec);
    }
    out
}

/// Encodes one logical record as it is appended to a log whose current
/// length is `offset`: zero padding when fewer than 7 bytes are left in the
/// block, then FULL or FIRST/MIDDLE.../LAST fragments.
pub fn append_record(out: &mut Vec<u8>, offset: usize, rec: &[u8]) {
    let mut rest: &[u8] = rec;
    let mut first = true;
    loop {
        let left = BLOCK_SIZE - (offset + out.len()) % BLOCK_SIZE;
        if left < HEADER_SIZE {
            out.resize(out.len() + left, 0);
            continue;
        }
        let avail = left - HEADER_SIZE;
        let n = rest.len().min(avail);
        let last = n == rest.len();
        let ty = match (first, last) {
            (true, true) => FULL,
            (true, false) => FIRST,
            (false, true) => LAST,
            (false, false) => MIDDLE,
        };
        let crc = crc32c::mask(crc32c::extend(crc32c::value(&[ty]), &rest[..n]));
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(n as u16).to_le_bytes());
        out.push(ty);
        out.extend_from_slice(&rest[..n]);
        rest = &rest[n..];
        first = false;
        if last {
            return;
        }
    }
}

/// Zero bytes that move a log of length `offset` to the next block, which
/// readers skip; used before appending after a damaged tail.
pub fn pad_to_block(offset: usize) -> usize {
    match offset % BLOCK_SIZE {
        0 => 0,
        r => BLOCK_SIZE - r,
    }
}
