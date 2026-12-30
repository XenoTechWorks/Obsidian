//! Read-only access to Bedrock world databases.
//!
//! Bedrock stores worlds in Mojang's fork of Google LevelDB. The on-disk
//! format is upstream LevelDB's (write-ahead log, MANIFEST, sorted tables),
//! with two extra block compression types: `2` (zlib) and `4` (raw deflate,
//! which current Bedrock writes). Snappy (`1`) is not used by Bedrock and is
//! rejected.
//!
//! This reader opens a database the way LevelDB recovery does: it replays the
//! MANIFEST to find live table files, then replays the write-ahead logs newer
//! than the MANIFEST's log number into an in-memory table. It never writes to
//! the directory and does not take LevelDB's `LOCK` file, so the world must
//! not be open in the game or a server at the same time.

mod block;
mod coding;
mod crc32c;
mod log;
mod manifest;
mod table;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use thiserror::Error;

pub use crate::log::LogReader;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error on {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("corrupt database: {0}")]
    Corrupt(String),
    #[error("unsupported block compression type {0}")]
    UnsupportedCompression(u8),
    #[error("database uses comparator {0:?}, expected leveldb.BytewiseComparator")]
    Comparator(String),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io { path: path.to_path_buf(), source }
}

/// Value type stored in an internal key's tag.
pub(crate) const TYPE_DELETION: u8 = 0;
pub(crate) const TYPE_VALUE: u8 = 1;

/// The newest entry for a key: a value, or a tombstone.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub seq: u64,
    pub value: Option<Vec<u8>>,
}

/// A read-only open database.
pub struct Db {
    dir: PathBuf,
    /// Entries replayed from live write-ahead logs (the memtable).
    mem: BTreeMap<Vec<u8>, Entry>,
    /// Live table files per level; level 0 sorted newest first.
    levels: Vec<Vec<manifest::FileMeta>>,
    tables: Mutex<HashMap<u64, std::sync::Arc<table::Table>>>,
}

impl Db {
    /// Opens the database in `dir` (a world's `db` folder).
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let current_path = dir.join("CURRENT");
        let current = fs::read_to_string(&current_path).map_err(io_err(&current_path))?;
        let manifest_name = current.trim_end_matches(['\n', '\r']);
        if manifest_name.is_empty() || manifest_name.contains('/') {
            return Err(Error::Corrupt(format!("CURRENT names {manifest_name:?}")));
        }
        let version = manifest::replay(&dir.join(manifest_name))?;

        // Replay every log at or after the MANIFEST's log number, oldest first.
        let mut logs: Vec<u64> = Vec::new();
        for entry in fs::read_dir(&dir).map_err(io_err(&dir))? {
            let entry = entry.map_err(io_err(&dir))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(num) = name.strip_suffix(".log").and_then(|n| n.parse::<u64>().ok())
                && (num >= version.log_number || num == version.prev_log_number)
            {
                logs.push(num);
            }
        }
        logs.sort_unstable();

        let mut mem = BTreeMap::new();
        for num in &logs {
            let path = dir.join(format!("{num:06}.log"));
            let data = fs::read(&path).map_err(io_err(&path))?;
            let mut reader = LogReader::new(&data);
            while let Some(record) = reader.next_record() {
                apply_write_batch(&record, &mut mem)?;
            }
            if reader.dropped_bytes() > 0 {
                tracing::warn!(log = %path.display(), bytes = reader.dropped_bytes(), "skipped corrupt or truncated log data");
            }
        }

        let mut levels = version.levels;
        if let Some(l0) = levels.first_mut() {
            // Newer level-0 files have higher numbers and win on overlap.
            l0.sort_by_key(|f| std::cmp::Reverse(f.number));
        }
        tracing::debug!(
            dir = %dir.display(),
            logs = logs.len(),
            mem_entries = mem.len(),
            tables = levels.iter().map(Vec::len).sum::<usize>(),
            "opened LevelDB"
        );
        Ok(Self { dir, mem, levels, tables: Mutex::new(HashMap::new()) })
    }

    fn table(&self, file: &manifest::FileMeta) -> Result<std::sync::Arc<table::Table>> {
        let mut tables = self.tables.lock().unwrap();
        if let Some(t) = tables.get(&file.number) {
            return Ok(t.clone());
        }
        // Current LevelDB names tables .ldb; older versions used .sst.
        let mut path = self.dir.join(format!("{:06}.ldb", file.number));
        if !path.exists() {
            path = self.dir.join(format!("{:06}.sst", file.number));
        }
        let t = std::sync::Arc::new(table::Table::open(&path, file.size)?);
        tables.insert(file.number, t.clone());
        Ok(t)
    }

    /// Looks up a key. Returns `None` if it is absent or deleted.
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some(e) = self.mem.get(key) {
            return Ok(e.value.clone());
        }
        for (level, files) in self.levels.iter().enumerate() {
            // Level 0 files may overlap: check each that covers the key, newest
            // first. Deeper levels hold disjoint ranges, so at most one matches.
            for file in files.iter().filter(|f| f.covers(key)) {
                if let Some(e) = self.table(file)?.get(key)? {
                    return Ok(e.value);
                }
                if level > 0 {
                    break;
                }
            }
        }
        Ok(None)
    }

    /// Every live key with its value, in key order. Reads the whole database;
    /// meant for tools and tests, not the game loop.
    pub fn for_each(&self, mut f: impl FnMut(&[u8], &[u8])) -> Result<()> {
        let mut newest: BTreeMap<Vec<u8>, Entry> = BTreeMap::new();
        let mut merge = |k: Vec<u8>, e: Entry| match newest.get(&k) {
            Some(old) if old.seq >= e.seq => {}
            _ => {
                newest.insert(k, e);
            }
        };
        for files in &self.levels {
            for file in files {
                self.table(file)?.for_each(&mut merge)?;
            }
        }
        for (k, e) in &self.mem {
            merge(k.clone(), e.clone());
        }
        for (k, e) in &newest {
            if let Some(v) = &e.value {
                f(k, v);
            }
        }
        Ok(())
    }

    /// Every live key, in order (values are not kept).
    pub fn keys(&self) -> Result<Vec<Vec<u8>>> {
        let mut keys = Vec::new();
        self.for_each(|k, _| keys.push(k.to_vec()))?;
        Ok(keys)
    }
}

/// Applies a LevelDB WriteBatch: `seq u64, count u32`, then `count` records of
/// `type u8, key varstring [, value varstring]`.
fn apply_write_batch(batch: &[u8], mem: &mut BTreeMap<Vec<u8>, Entry>) -> Result<()> {
    if batch.len() < 12 {
        return Err(Error::Corrupt("write batch shorter than its header".into()));
    }
    let seq = u64::from_le_bytes(batch[0..8].try_into().unwrap());
    let count = u32::from_le_bytes(batch[8..12].try_into().unwrap());
    let mut input = &batch[12..];
    for i in 0..count {
        let kind = *input.first().ok_or_else(|| Error::Corrupt("truncated write batch".into()))?;
        input = &input[1..];
        let key = coding::get_length_prefixed(&mut input)?.to_vec();
        let seq = seq + u64::from(i);
        let value = match kind {
            TYPE_VALUE => Some(coding::get_length_prefixed(&mut input)?.to_vec()),
            TYPE_DELETION => None,
            other => return Err(Error::Corrupt(format!("write batch record type {other}"))),
        };
        mem.insert(key, Entry { seq, value });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
