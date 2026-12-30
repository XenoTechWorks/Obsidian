//! `level.dat`: `storage_version: i32 LE, length: i32 LE`, then a
//! little-endian NBT compound.

use std::path::Path;

use obsidian_nbt::{Compound, Flavor, Tag};

use crate::{Error, Result};

#[derive(Clone, Debug)]
pub struct LevelDat {
    pub storage_version: i32,
    pub level_name: String,
    pub seed: Option<i64>,
    pub spawn: Option<(i32, i32, i32)>,
    /// `lastOpenedWithVersion`, e.g. `[1, 26, 71, 1, 0]`.
    pub last_opened_with: Vec<i32>,
    /// Generator type: 0 old/limited, 1 infinite, 2 flat, 5 void.
    pub generator: Option<i64>,
    /// The full tag tree, for fields not mapped above.
    pub root: Compound,
}

impl LevelDat {
    pub fn read(path: &Path) -> Result<Self> {
        let data = std::fs::read(path).map_err(|source| Error::Io { path: path.to_path_buf(), source })?;
        Self::parse(&data)
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 8 {
            return Err(Error::LevelDat("file shorter than its header".into()));
        }
        let storage_version = i32::from_le_bytes(data[0..4].try_into().unwrap());
        let len = i32::from_le_bytes(data[4..8].try_into().unwrap());
        let body = usize::try_from(len)
            .ok()
            .and_then(|l| data.get(8..8 + l))
            .ok_or_else(|| Error::LevelDat(format!("header says {len} bytes, file has {}", data.len() - 8)))?;
        let (_, tag) = obsidian_nbt::from_bytes(body, Flavor::LittleEndian)?;
        let Tag::Compound(root) = tag else {
            return Err(Error::LevelDat("root is not a compound".into()));
        };
        let int = |k: &str| root.get_i64(k).map(|v| v as i32);
        let spawn = match (int("SpawnX"), int("SpawnY"), int("SpawnZ")) {
            (Some(x), Some(y), Some(z)) => Some((x, y, z)),
            _ => None,
        };
        let last_opened_with = match root.get("lastOpenedWithVersion") {
            Some(Tag::List(l)) => l.items.iter().filter_map(|t| t.as_i64().map(|v| v as i32)).collect(),
            _ => Vec::new(),
        };
        Ok(Self {
            storage_version,
            level_name: root.get_str("LevelName").unwrap_or_default().to_string(),
            seed: root.get_i64("RandomSeed"),
            spawn,
            last_opened_with,
            generator: root.get_i64("Generator"),
            root,
        })
    }
}
