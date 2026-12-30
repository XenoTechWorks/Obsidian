//! MANIFEST replay: a log of VersionEdit records describing live table files.

use std::collections::BTreeMap;
use std::path::Path;

use crate::coding::{get_length_prefixed, get_varint32, get_varint64};
use crate::log::LogReader;
use crate::{Error, Result, io_err};

const NUM_LEVELS: usize = 7;

#[derive(Clone, Debug)]
pub struct FileMeta {
    pub number: u64,
    pub size: u64,
    /// Smallest and largest *user* keys in the file.
    pub smallest: Vec<u8>,
    pub largest: Vec<u8>,
}

impl FileMeta {
    pub fn covers(&self, key: &[u8]) -> bool {
        self.smallest.as_slice() <= key && key <= self.largest.as_slice()
    }
}

pub struct Version {
    pub levels: Vec<Vec<FileMeta>>,
    pub log_number: u64,
    pub prev_log_number: u64,
    pub next_file_number: u64,
    pub last_sequence: u64,
}

fn user_key(ikey: &[u8]) -> Result<Vec<u8>> {
    Ok(crate::coding::parse_internal_key(ikey)?.0.to_vec())
}

pub fn replay(path: &Path) -> Result<Version> {
    let data = std::fs::read(path).map_err(io_err(path))?;
    let mut reader = LogReader::new(&data);
    let mut files: Vec<BTreeMap<u64, FileMeta>> = vec![BTreeMap::new(); NUM_LEVELS];
    let mut log_number = 0;
    let mut prev_log_number = 0;
    let mut next_file_number = 0;
    let mut last_sequence = 0;

    while let Some(record) = reader.next_record() {
        let mut input = record.as_slice();
        while !input.is_empty() {
            let tag = get_varint32(&mut input)?;
            match tag {
                1 => {
                    let name = get_length_prefixed(&mut input)?;
                    if name != b"leveldb.BytewiseComparator" {
                        return Err(Error::Comparator(String::from_utf8_lossy(name).into_owned()));
                    }
                }
                2 => log_number = get_varint64(&mut input)?,
                3 => next_file_number = get_varint64(&mut input)?,
                4 => last_sequence = get_varint64(&mut input)?,
                5 => {
                    get_varint32(&mut input)?; // compact pointer: level, key
                    get_length_prefixed(&mut input)?;
                }
                6 => {
                    let level = get_varint32(&mut input)? as usize;
                    let number = get_varint64(&mut input)?;
                    if let Some(l) = files.get_mut(level) {
                        l.remove(&number);
                    }
                }
                7 => {
                    let level = get_varint32(&mut input)? as usize;
                    let number = get_varint64(&mut input)?;
                    let size = get_varint64(&mut input)?;
                    let smallest = user_key(get_length_prefixed(&mut input)?)?;
                    let largest = user_key(get_length_prefixed(&mut input)?)?;
                    let l = files
                        .get_mut(level)
                        .ok_or_else(|| Error::Corrupt(format!("MANIFEST names level {level}")))?;
                    l.insert(number, FileMeta { number, size, smallest, largest });
                }
                9 => prev_log_number = get_varint64(&mut input)?,
                other => return Err(Error::Corrupt(format!("unknown MANIFEST tag {other}"))),
            }
        }
    }
    if reader.dropped_bytes() > 0 {
        tracing::warn!(manifest = %path.display(), bytes = reader.dropped_bytes(), "MANIFEST had corrupt records");
    }

    let levels = files
        .into_iter()
        .map(|l| {
            let mut v: Vec<FileMeta> = l.into_values().collect();
            v.sort_by(|a, b| a.smallest.cmp(&b.smallest));
            v
        })
        .collect();
    Ok(Version { levels, log_number, prev_log_number, next_file_number, last_sequence })
}
