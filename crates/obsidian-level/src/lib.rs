//! Reading Bedrock worlds.
//!
//! A Bedrock world folder contains `level.dat` (an 8-byte header followed by
//! little-endian NBT) and `db/`, a LevelDB database whose keys are either
//! named records (`~local_player`, `AutonomousEntities`, ...) or chunk
//! records:
//!
//! ```text
//! x: i32 LE, z: i32 LE, [dimension: i32 LE, omitted for the Overworld], tag: u8, [sub-chunk y: i8]
//! ```
//!
//! Implemented: `level.dat` fields, chunk discovery, and block data from
//! `SubChunkPrefix` records in formats 1, 8 and 9 (every world saved since
//! 1.2.13), and biomes from `Data3D`. Not implemented yet: legacy pre-1.2.13
//! terrain (formats 0, 2-7 and `LegacyTerrain`), pre-1.18 `Data2D` biomes, pre-1.18.30 `Entity` records, block-state
//! upgrading for worlds saved by older versions. Actors are read from
//! `actorprefix` records (see [`Actor`]).

mod actors;
mod chunk_key;
mod data3d;
mod level_dat;
mod save;
mod subchunk;

use std::path::{Path, PathBuf};

use obsidian_core::{ChunkPos, Dimension};
use obsidian_world::{BlockRegistry, ChunkColumn};
use thiserror::Error;

pub use actors::{Actor, decode_actor};
pub use chunk_key::{ChunkKey, tag};
pub use data3d::{Data3D, decode_data3d};
pub use level_dat::LevelDat;
pub use save::SaveReport;
pub use subchunk::decode_subchunk;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Db(#[from] obsidian_leveldb::Error),
    #[error("cannot read {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("level.dat: {0}")]
    LevelDat(String),
    #[error("chunk {pos:?} sub-chunk {y}: {reason}")]
    SubChunk { pos: ChunkPos, y: i8, reason: String },
    #[error(transparent)]
    Nbt(#[from] obsidian_nbt::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// An open Bedrock world: read-only from [`World::open`], or writable (see
/// [`World::save_blocks`]) from [`World::open_writable`].
pub struct World {
    path: PathBuf,
    level: LevelDat,
    db: obsidian_leveldb::Db,
}

impl World {
    /// Opens the world folder (the one containing `level.dat` and `db/`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let level = LevelDat::read(&path.join("level.dat"))?;
        let db = obsidian_leveldb::Db::open(path.join("db"))?;
        Ok(Self { path, level, db })
    }

    /// Opens the world for writing. Fails with
    /// [`obsidian_leveldb::Error::Locked`] while Bedrock or a server has it
    /// open; holds the lock until dropped.
    pub fn open_writable(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let level = LevelDat::read(&path.join("level.dat"))?;
        let db = obsidian_leveldb::Db::open_writable(path.join("db"))?;
        Ok(Self { path, level, db })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn level(&self) -> &LevelDat {
        &self.level
    }

    /// True if opened with [`World::open_writable`].
    pub fn writable(&self) -> bool {
        self.db.writable()
    }

    pub fn db(&self) -> &obsidian_leveldb::Db {
        &self.db
    }

    /// Every chunk column present in a dimension (those with a chunk version
    /// record). Scans all keys, so call it once and keep the result.
    pub fn chunk_positions(&self, dimension: Dimension) -> Result<Vec<ChunkPos>> {
        let mut out = Vec::new();
        for key in self.db.keys()? {
            if let Some(k) = ChunkKey::parse(&key)
                && k.dimension == dimension
                && k.tag == tag::VERSION
            {
                out.push(k.pos);
            }
        }
        Ok(out)
    }

    /// Loads one column's blocks. `Ok(None)` if the chunk was never saved.
    pub fn load_column(&self, pos: ChunkPos, dimension: Dimension, registry: &BlockRegistry) -> Result<Option<ChunkColumn>> {
        let version_key = ChunkKey::new(pos, dimension, tag::VERSION).encode();
        if self.db.get(&version_key)?.is_none() {
            if self.db.get(&ChunkKey::new(pos, dimension, tag::LEGACY_VERSION).encode())?.is_some() {
                tracing::warn!(?pos, "chunk uses a pre-1.16.100 version record; loading sub-chunks anyway");
            } else {
                return Ok(None);
            }
        }
        let mut column = ChunkColumn::new(pos, dimension);
        let min = dimension.min_subchunk();
        for i in 0..dimension.subchunk_count() {
            let y = min + i as i8;
            let key = ChunkKey::subchunk(pos, dimension, y).encode();
            let Some(value) = self.db.get(&key)? else { continue };
            let sub = decode_subchunk(&value, registry)
                .map_err(|reason| Error::SubChunk { pos, y, reason })?;
            column.set_subchunk(y, Some(sub));
        }
        if let Some(value) = self.db.get(&ChunkKey::new(pos, dimension, tag::DATA_3D).encode())? {
            match decode_data3d(&value, dimension.subchunk_count()) {
                Ok(d) => {
                    for (i, b) in d.biomes.into_iter().enumerate() {
                        column.set_biomes(min + i as i8, b);
                    }
                }
                // Blocks are still usable without biomes.
                Err(reason) => tracing::warn!(?pos, "cannot decode biomes: {reason}"),
            }
        }
        Ok(Some(column))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_world::StateValue;

    /// Loads every chunk of a world made by the real Bedrock Dedicated Server.
    /// Set `OBSIDIAN_TEST_WORLD` to the world folder to run it.
    #[test]
    fn loads_real_world_if_available() {
        let Ok(path) = std::env::var("OBSIDIAN_TEST_WORLD") else { return };
        let world = World::open(&path).unwrap();
        let registry = BlockRegistry::new();
        let positions = world.chunk_positions(Dimension::Overworld).unwrap();
        assert!(!positions.is_empty());
        let mut subchunks = 0;
        let mut biomes = std::collections::BTreeSet::new();
        for pos in &positions {
            let col = world.load_column(*pos, Dimension::Overworld, &registry).unwrap().unwrap();
            subchunks += col.subchunks().count();
            for y in -4..20 {
                if let Some(b) = col.biomes(y) {
                    biomes.extend(b.palette().iter().copied());
                }
            }
        }
        eprintln!("biome ids present: {biomes:?}");
        assert!(!biomes.is_empty(), "no biome data decoded");
        eprintln!(
            "{}: {} columns, {} sub-chunks, {} distinct block states",
            world.level().level_name,
            positions.len(),
            subchunks,
            registry.len()
        );
        assert!(registry.len() > 10);
    }

    /// Edits a copy of a BDS world and reads it back: blocks, a removed
    /// block entity, and heightmaps. (The same edits were also loaded by BDS
    /// 1.26.71.1 itself, which found every block and saved them back
    /// unchanged.) Also checks the heightmap rule against every column.
    #[test]
    fn saves_into_a_copy_of_a_real_world_if_available() {
        let Ok(src) = std::env::var("OBSIDIAN_TEST_WORLD") else { return };
        let dst = std::env::temp_dir().join(format!("obsidian-save-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        copy_dir(Path::new(&src), &dst);
        let r = BlockRegistry::new();
        let d = Dimension::Overworld;

        // Heightmaps as Bedrock wrote them follow `counts_for_height`.
        let w = World::open(&dst).unwrap();
        for pos in w.chunk_positions(d).unwrap() {
            let col = w.load_column(pos, d, &r).unwrap().unwrap();
            let data = w.db().get(&ChunkKey::new(pos, d, tag::DATA_3D).encode()).unwrap().unwrap();
            let hm = decode_data3d(&data, d.subchunk_count()).unwrap().heightmap;
            for x in 0..16 {
                for z in 0..16 {
                    let top = (-64..320).rev().find(|&y| obsidian_world::shape::counts_for_height(&r.state(col.block(obsidian_core::BlockPos::new(pos.x * 16 + x, y, pos.z * 16 + z))).unwrap()));
                    assert_eq!(i32::from(hm[(z * 16 + x) as usize]), top.map_or(0, |y| y + 65), "heightmap at {pos:?} {x},{z}");
                }
            }
        }
        drop(w);

        let w = World::open_writable(&dst).unwrap();
        assert!(matches!(World::open_writable(&dst), Err(Error::Db(obsidian_leveldb::Error::Locked))));
        let chunk = ChunkPos::new(0, 0);
        let mut col = w.load_column(chunk, d, &r).unwrap().unwrap();
        let at = |x, y, z| obsidian_core::BlockPos::new(x, y, z);
        let top = (-64..320).rev().find(|&y| !col.block(at(3, y, 3)).is_air()).unwrap();
        let gold = r.intern_name("minecraft:gold_block");
        let door = r.intern(obsidian_world::BlockState::new(
            "minecraft:wooden_door",
            vec![("minecraft:cardinal_direction".into(), StateValue::String("north".into())), ("open_bit".into(), StateValue::Byte(1)), ("upper_block_bit".into(), StateValue::Byte(0)), ("door_hinge_bit".into(), StateValue::Byte(0))],
        ));
        let changed = [at(3, top + 1, 3), at(3, top + 2, 3), at(3, top - 3, 3), at(3, 200, 3)];
        col.set_block(changed[0], gold);
        col.set_block(changed[1], door);
        col.set_block(changed[2], obsidian_world::BlockId::AIR);
        col.set_block(changed[3], gold); // a sub-chunk that did not exist
        let col = std::sync::Arc::new(col);
        let report = w.save_blocks(d, &|p| (p == chunk).then(|| col.clone()), &changed, &r).unwrap();
        assert_eq!(report.columns, 1);
        drop(w);

        let w = World::open(&dst).unwrap();
        let back = w.load_column(chunk, d, &r).unwrap().unwrap();
        for p in changed {
            assert_eq!(r.state(back.block(p)), r.state(col.block(p)), "{p:?}");
        }
        let data = w.db().get(&ChunkKey::new(chunk, d, tag::DATA_3D).encode()).unwrap().unwrap();
        assert_eq!(decode_data3d(&data, d.subchunk_count()).unwrap().heightmap[3 * 16 + 3], 200 + 65);
        std::fs::remove_dir_all(&dst).unwrap();
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let target = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &target);
            } else if e.file_name() != "LOCK" {
                std::fs::copy(e.path(), target).unwrap();
            }
        }
    }
}
