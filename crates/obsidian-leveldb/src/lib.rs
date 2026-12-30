//! Access to Bedrock world databases: reading, and writing by appending to
//! the write-ahead log.
//!
//! Bedrock stores worlds in Mojang's fork of Google LevelDB. The on-disk
//! format is upstream LevelDB's (write-ahead log, MANIFEST, sorted tables),
//! with two extra block compression types: `2` (zlib) and `4` (raw deflate,
//! which current Bedrock writes). Snappy (`1`) is not used by Bedrock and is
//! rejected.
//!
//! This reader opens a database the way LevelDB recovery does: it replays the
//! MANIFEST to find live table files, then replays the write-ahead logs newer
//! than the MANIFEST's log number into an in-memory table. A read-only open
//! never writes to the directory and does not take LevelDB's `LOCK` file, so
//! the world must not be changed by the game or a server at the same time.
//!
//! [`Db::open_writable`] takes `LOCK` the way LevelDB does (an fcntl write
//! lock), so it fails while Bedrock or BDS has the world open, and
//! [`Db::write`] appends WriteBatch records to the live log, exactly as
//! LevelDB's own writes do before a compaction: the next open (Obsidian's or
//! Bedrock's) replays them. Tables and the MANIFEST are never modified.

mod block;
mod coding;
mod crc32c;
mod log;
mod manifest;
mod table;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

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
    #[error("the world is open in another program (its LevelDB LOCK is held)")]
    Locked,
    #[error("database was opened read-only")]
    ReadOnly,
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
    /// Entries replayed from live write-ahead logs (the memtable), plus
    /// this session's writes.
    mem: RwLock<BTreeMap<Vec<u8>, Entry>>,
    /// Live table files per level; level 0 sorted newest first.
    levels: Vec<Vec<manifest::FileMeta>>,
    tables: Mutex<HashMap<u64, std::sync::Arc<table::Table>>>,
    /// Log appends: one writer at a time.
    writer: Mutex<WriterState>,
    /// Held for writable opens; released when the database is dropped.
    lock: Option<fs::File>,
}

struct WriterState {
    /// Highest sequence number in the MANIFEST or the logs.
    last_sequence: u64,
    /// The newest live log, appended to by [`Db::write`].
    log: Option<LogState>,
    next_file_number: u64,
}

struct LogState {
    number: u64,
    len: u64,
    /// The log's tail did not parse cleanly: start the next write on a
    /// fresh block so readers do not drop it along with the damage.
    damaged_tail: bool,
}

impl Drop for Db {
    fn drop(&mut self) {
        if self.lock.take().is_some() {
            let path = self.dir.join("LOCK");
            let key = path.canonicalize().unwrap_or(path);
            // Closing the file released the fcntl lock.
            LOCKED.lock().unwrap().retain(|p| *p != key);
        }
    }
}

/// A set of changes applied atomically: `None` deletes the key.
pub type Batch = [(Vec<u8>, Option<Vec<u8>>)];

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
        let mut last_sequence = version.last_sequence;
        let mut log = None;
        for num in &logs {
            let path = dir.join(format!("{num:06}.log"));
            let data = fs::read(&path).map_err(io_err(&path))?;
            let mut reader = LogReader::new(&data);
            while let Some(record) = reader.next_record() {
                last_sequence = last_sequence.max(apply_write_batch(&record, &mut mem)?);
            }
            if reader.dropped_bytes() > 0 {
                tracing::warn!(log = %path.display(), bytes = reader.dropped_bytes(), "skipped corrupt or truncated log data");
            }
            log = Some(LogState { number: *num, len: data.len() as u64, damaged_tail: reader.dropped_bytes() > 0 });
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
        let next_file_number = version.next_file_number.max(logs.last().map_or(0, |n| n + 1));
        Ok(Self { dir, mem: RwLock::new(mem), levels, tables: Mutex::new(HashMap::new()), writer: Mutex::new(WriterState { last_sequence, log, next_file_number }), lock: None })
    }

    /// Opens the database for writing: takes LevelDB's `LOCK` (failing with
    /// [`Error::Locked`] while the game or a server has the world open),
    /// then reads it as [`Db::open`] does.
    pub fn open_writable(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let lock = lock_file(&dir.join("LOCK"))?;
        let mut db = Self::open(dir)?;
        db.lock = Some(lock);
        Ok(db)
    }

    pub fn writable(&self) -> bool {
        self.lock.is_some()
    }

    /// Applies `batch` atomically: appends one WriteBatch record to the
    /// live log and syncs it to disk.
    pub fn write(&self, batch: &Batch) -> Result<()> {
        if self.lock.is_none() {
            return Err(Error::ReadOnly);
        }
        if batch.is_empty() {
            return Ok(());
        }
        let mut w = self.writer.lock().unwrap();
        let first = w.last_sequence + 1;
        let mut rec = Vec::new();
        rec.extend_from_slice(&first.to_le_bytes());
        rec.extend_from_slice(&(batch.len() as u32).to_le_bytes());
        for (key, value) in batch {
            rec.push(if value.is_some() { TYPE_VALUE } else { TYPE_DELETION });
            coding::put_length_prefixed(&mut rec, key);
            if let Some(v) = value {
                coding::put_length_prefixed(&mut rec, v);
            }
        }

        // Append to the newest live log; without one, start a new log with
        // a fresh file number (recovery replays every log at or after the
        // MANIFEST's log number).
        let state = match w.log.take() {
            Some(s) => s,
            None => {
                let number = w.next_file_number;
                w.next_file_number += 1;
                LogState { number, len: 0, damaged_tail: false }
            }
        };
        let path = self.dir.join(format!("{:06}.log", state.number));
        let mut out = Vec::new();
        if state.damaged_tail {
            out.resize(log::pad_to_block(state.len as usize), 0);
        }
        let offset = state.len as usize + out.len();
        let mut frame = Vec::new();
        log::append_record(&mut frame, offset, &rec);
        out.extend_from_slice(&frame);

        use std::io::Write;
        let appended = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new().create(true).append(true).open(&path)?;
            file.write_all(&out)?;
            file.sync_data()
        })();
        if let Err(e) = appended {
            // The tail may now be partial: pad before the next attempt.
            let len = fs::metadata(&path).map(|m| m.len()).unwrap_or(state.len);
            w.log = Some(LogState { number: state.number, len, damaged_tail: true });
            return Err(io_err(&path)(e));
        }

        w.log = Some(LogState { number: state.number, len: state.len + out.len() as u64, damaged_tail: false });
        let mut mem = self.mem.write().unwrap();
        for (i, (key, value)) in batch.iter().enumerate() {
            mem.insert(key.clone(), Entry { seq: first + i as u64, value: value.clone() });
        }
        w.last_sequence = first + batch.len() as u64 - 1;
        Ok(())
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
        if let Some(e) = self.mem.read().unwrap().get(key) {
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
        for (k, e) in self.mem.read().unwrap().iter() {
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

/// Takes LevelDB's lock: an fcntl write lock on the whole `LOCK` file, as
/// LevelDB's POSIX environment does (flock would not see it).
/// fcntl locks belong to the process, so a second lock from this process
/// would succeed: like LevelDB, also keep a table of locked paths.
static LOCKED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn lock_file(path: &Path) -> Result<fs::File> {
    let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    {
        let mut locked = LOCKED.lock().unwrap();
        if locked.contains(&key) {
            return Err(Error::Locked);
        }
        locked.push(key.clone());
    }
    let release = || LOCKED.lock().unwrap().retain(|p| *p != key);
    let file = match fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path) {
        Ok(f) => f,
        Err(e) => {
            release();
            return Err(io_err(path)(e));
        }
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: zeroed flock is a valid "whole file" request once filled in.
        let mut fl: libc::flock = unsafe { std::mem::zeroed() };
        fl.l_type = libc::F_WRLCK as _;
        fl.l_whence = libc::SEEK_SET as _;
        // SAFETY: fcntl with F_SETLK and a valid flock on an open descriptor.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &fl) } != 0 {
            release();
            return Err(Error::Locked);
        }
    }
    Ok(file)
}

/// Applies a LevelDB WriteBatch: `seq u64, count u32`, then `count` records of
/// `type u8, key varstring [, value varstring]`. Returns the batch's last
/// sequence number.
fn apply_write_batch(batch: &[u8], mem: &mut BTreeMap<Vec<u8>, Entry>) -> Result<u64> {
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
    Ok((seq + u64::from(count)).saturating_sub(1))
}

#[cfg(test)]
mod tests;
