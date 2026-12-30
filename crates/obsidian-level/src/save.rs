//! Writing block changes back into a world.
//!
//! A save rewrites, for each changed column, in one atomic LevelDB batch:
//!
//! * the `SubChunkPrefix` records that changed, as format 9. Untouched
//!   palette entries keep their original NBT (including the `version` tag
//!   Bedrock wrote); new states get the version of their neighbours, or one
//!   derived from `lastOpenedWithVersion`. Layer 1 (waterlogging) is
//!   cleared at changed positions, since Obsidian does not model it yet.
//! * the block-entity record, without entries for changed positions (a
//!   broken chest's contents must not reappear on another block);
//! * the Data3D heightmap of changed columns (biomes are kept byte for
//!   byte);
//! * a legacy `Checksums` record, if present, is deleted: it would no
//!   longer match.
//!
//! Everything else (entities, pending ticks, level.dat) is left alone.

use std::collections::{BTreeMap, BTreeSet};

use obsidian_core::{BlockPos, ChunkPos, Dimension, LocalPos};
use obsidian_nbt::{Compound, Flavor, Tag};
use obsidian_world::palette::word_count;
use obsidian_world::{BlockRegistry, BlockState, ChunkColumn, PalettedStorage, StateValue, shape};

use crate::chunk_key::{ChunkKey, tag};
use crate::{Error, Result, World};

/// One storage layer with palette entries kept as their original NBT.
struct RawLayer {
    /// Slots index into `entries`.
    storage: PalettedStorage<u32>,
    entries: Vec<Tag>,
}

fn sub_err(pos: ChunkPos, y: i8) -> impl Fn(String) -> Error {
    move |reason| Error::SubChunk { pos, y, reason }
}

fn decode_raw(data: &[u8]) -> std::result::Result<Vec<RawLayer>, String> {
    let mut p = 0usize;
    let byte = |p: &mut usize| -> std::result::Result<u8, String> {
        let b = *data.get(*p).ok_or("record ends early")?;
        *p += 1;
        Ok(b)
    };
    let version = byte(&mut p)?;
    let count = match version {
        1 => 1,
        8 => byte(&mut p)? as usize,
        9 => {
            let c = byte(&mut p)? as usize;
            byte(&mut p)?;
            c
        }
        v => return Err(format!("cannot rewrite sub-chunk format {v}")),
    };
    let mut layers = Vec::new();
    for _ in 0..count {
        let header = byte(&mut p)?;
        if header & 1 != 0 {
            return Err("storage uses runtime ids".into());
        }
        let bits = header >> 1;
        let n = word_count(bits);
        let raw = data.get(p..p + n * 4).ok_or("words end early")?;
        p += n * 4;
        let words: Vec<u32> = raw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        let peek = data.get(p..p + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()));
        let len = if bits == 0 && peek != Some(1) {
            1
        } else {
            p += 4;
            match peek {
                Some(n) if n > 0 && n <= 4096 => n as usize,
                other => return Err(format!("palette length {other:?}")),
            }
        };
        let (entries, used) = obsidian_nbt::from_bytes_multiple(&data[p..], Flavor::LittleEndian, len).map_err(|e| format!("palette NBT: {e}"))?;
        p += used;
        let storage = PalettedStorage::from_raw(bits, words, (0..len as u32).collect()).map_err(|e| format!("{e:?}"))?;
        layers.push(RawLayer { storage, entries });
    }
    Ok(layers)
}

fn encode(layers: &[RawLayer], y: i8) -> Result<Vec<u8>> {
    let mut out = vec![9, layers.len() as u8, y as u8];
    for l in layers {
        let s = &l.storage;
        out.push(s.bits() << 1);
        for w in s.words() {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(&(s.palette().len() as i32).to_le_bytes());
        for &i in s.palette() {
            obsidian_nbt::write_root(&mut out, "", &l.entries[i as usize], Flavor::LittleEndian)?;
        }
    }
    Ok(out)
}

fn entry_matches(tag: &Tag, state: &BlockState) -> bool {
    let Some(c) = tag.as_compound() else { return false };
    if c.get_str("name") != Some(state.name()) {
        return false;
    }
    let empty = Compound::new();
    let states = c.get_compound("states").unwrap_or(&empty);
    states.len() == state.states().len()
        && state.states().iter().all(|(k, v)| match (states.get(k), v) {
            (Some(Tag::Byte(a)), StateValue::Byte(b)) => *a as u8 == *b,
            (Some(Tag::Int(a)), StateValue::Int(b)) => a == b,
            (Some(Tag::String(a)), StateValue::String(b)) => a == b,
            _ => false,
        })
}

fn entry_for(state: &BlockState, version: i32) -> Tag {
    let mut states = Compound::new();
    for (k, v) in state.states() {
        states.insert(
            k.clone(),
            match v {
                StateValue::Byte(b) => Tag::Byte(*b as i8),
                StateValue::Int(i) => Tag::Int(*i),
                StateValue::String(s) => Tag::String(s.clone()),
            },
        );
    }
    let mut c = Compound::new();
    c.insert("name", Tag::String(state.name().to_string()));
    c.insert("states", Tag::Compound(states));
    c.insert("version", Tag::Int(version));
    Tag::Compound(c)
}

impl RawLayer {
    fn air(version: i32) -> Self {
        RawLayer { storage: PalettedStorage::uniform(0), entries: vec![entry_for(&BlockState::simple("minecraft:air"), version)] }
    }

    fn version(&self) -> Option<i32> {
        self.entries.iter().find_map(|t| t.as_compound()?.get_i64("version")).map(|v| v as i32)
    }

    fn set(&mut self, pos: LocalPos, state: &BlockState, version: i32) {
        let i = match self.entries.iter().position(|t| entry_matches(t, state)) {
            Some(i) => i,
            None => {
                self.entries.push(entry_for(state, version));
                self.entries.len() - 1
            }
        };
        self.storage.set(pos, i as u32);
    }

    /// Drops palette entries no slot uses.
    fn compact(&mut self) {
        self.storage.compact();
        let used: Vec<u32> = self.storage.palette().to_vec();
        let entries: Vec<Tag> = used.iter().map(|&i| self.entries[i as usize].clone()).collect();
        let remap: Vec<u32> = (0..used.len() as u32).collect();
        // Rebuild with palette values pointing at the new entry list.
        let words = self.storage.words().to_vec();
        self.storage = PalettedStorage::from_raw(self.storage.bits(), words, remap).expect("compacted storage is valid");
        self.entries = entries;
    }
}

/// Block-state version tag for new palette entries when no neighbour has
/// one: `lastOpenedWithVersion` packed as Bedrock packs it (one byte each).
fn level_version(world: &World) -> i32 {
    let v = &world.level().last_opened_with;
    let b = |i: usize| v.get(i).copied().unwrap_or(0).clamp(0, 255);
    (b(0) << 24) | (b(1) << 16) | (b(2) << 8) | b(3)
}

/// What a save wrote.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SaveReport {
    pub columns: usize,
    pub subchunks: usize,
    pub block_entities_removed: usize,
}

impl World {
    /// Writes the blocks at `changed` positions, as they are in `columns`,
    /// into the world in one atomic batch. Needs [`World::open_writable`].
    /// Positions whose column is not in `columns` are skipped.
    pub fn save_blocks(&self, dimension: Dimension, columns: &dyn Fn(ChunkPos) -> Option<std::sync::Arc<ChunkColumn>>, changed: &[BlockPos], registry: &BlockRegistry) -> Result<SaveReport> {
        let mut by_column: BTreeMap<(i32, i32), Vec<BlockPos>> = BTreeMap::new();
        for p in changed {
            by_column.entry((p.x.div_euclid(16), p.z.div_euclid(16))).or_default().push(*p);
        }
        let fallback_version = level_version(self);
        let mut batch: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
        let mut report = SaveReport::default();
        for ((cx, cz), positions) in by_column {
            let pos = ChunkPos::new(cx, cz);
            let Some(column) = columns(pos) else { continue };
            report.columns += 1;
            let state_at = |p: BlockPos| registry.state(column.block(p)).unwrap_or_else(|| BlockState::simple("minecraft:air"));

            // Sub-chunks.
            let mut by_sub: BTreeMap<i8, Vec<BlockPos>> = BTreeMap::new();
            for p in &positions {
                by_sub.entry(p.y.div_euclid(16) as i8).or_default().push(*p);
            }
            let mut column_version = None;
            for (y, ps) in by_sub {
                let key = ChunkKey::subchunk(pos, dimension, y).encode();
                let mut layers = match self.db.get(&key)? {
                    Some(data) => decode_raw(&data).map_err(sub_err(pos, y))?,
                    None => Vec::new(),
                };
                let version = layers.iter().find_map(RawLayer::version).or(column_version).unwrap_or(fallback_version);
                column_version = Some(version);
                if layers.is_empty() {
                    layers.push(RawLayer::air(version));
                }
                for p in &ps {
                    let local = LocalPos::new(p.x.rem_euclid(16) as u8, p.y.rem_euclid(16) as u8, p.z.rem_euclid(16) as u8);
                    layers[0].set(local, &state_at(*p), version);
                    for extra in layers.iter_mut().skip(1) {
                        extra.set(local, &BlockState::simple("minecraft:air"), version);
                    }
                }
                for l in &mut layers {
                    l.compact();
                }
                // An all-air extra layer carries nothing.
                while layers.len() > 1 && layers.last().is_some_and(|l| l.entries.len() == 1 && entry_matches(&l.entries[0], &BlockState::simple("minecraft:air"))) {
                    layers.pop();
                }
                batch.push((key, Some(encode(&layers, y)?)));
                report.subchunks += 1;
            }

            // Block entities at changed positions.
            let be_key = ChunkKey::new(pos, dimension, tag::BLOCK_ENTITY).encode();
            if let Some(data) = self.db.get(&be_key)? {
                let set: BTreeSet<(i32, i32, i32)> = positions.iter().map(|p| (p.x, p.y, p.z)).collect();
                let mut reader = obsidian_nbt::Reader::new(&data, Flavor::LittleEndian);
                let mut kept = Vec::new();
                let mut removed = 0;
                let mut start = 0;
                while reader.position() < data.len() {
                    let (_, tag) = reader.read_root()?;
                    let end = reader.position();
                    let at = tag.as_compound().map(|c| (c.get_i64("x"), c.get_i64("y"), c.get_i64("z")));
                    match at {
                        Some((Some(x), Some(y), Some(z))) if set.contains(&(x as i32, y as i32, z as i32)) => removed += 1,
                        _ => kept.extend_from_slice(&data[start..end]),
                    }
                    start = end;
                }
                if removed > 0 {
                    report.block_entities_removed += removed;
                    batch.push((be_key, (!kept.is_empty()).then_some(kept)));
                }
            }

            // Heightmap.
            let d3_key = ChunkKey::new(pos, dimension, tag::DATA_3D).encode();
            if let Some(mut data) = self.db.get(&d3_key)?
                && data.len() >= 512
            {
                let (min_y, max_y) = (i32::from(dimension.min_subchunk()) * 16, (i32::from(dimension.min_subchunk()) + dimension.subchunk_count() as i32) * 16);
                let cols: BTreeSet<(i32, i32)> = positions.iter().map(|p| (p.x, p.z)).collect();
                for (x, z) in cols {
                    let mut h = 0;
                    for y in (min_y..max_y).rev() {
                        if shape::counts_for_height(&state_at(BlockPos::new(x, y, z))) {
                            h = y - min_y + 1;
                            break;
                        }
                    }
                    let i = (z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize;
                    data[2 * i..2 * i + 2].copy_from_slice(&(h as i16).to_le_bytes());
                }
                batch.push((d3_key, Some(data)));
            }

            let checksums = ChunkKey::new(pos, dimension, tag::CHECKSUMS).encode();
            if self.db.get(&checksums)?.is_some() {
                batch.push((checksums, None));
            }
        }
        self.db.write(&batch)?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_entries_round_trip_through_the_reader() {
        let r = BlockRegistry::new();
        let mut layer = RawLayer::air(0x0115_3c21);
        let door = BlockState::new("minecraft:wooden_door", vec![("open_bit".into(), StateValue::Byte(1)), ("minecraft:cardinal_direction".into(), StateValue::String("east".into()))]);
        layer.set(LocalPos::new(1, 2, 3), &door, 7);
        layer.set(LocalPos::new(0, 0, 0), &BlockState::simple("minecraft:stone"), 7);
        layer.compact();
        let data = encode(&[layer], -2).unwrap();
        let sub = crate::decode_subchunk(&data, &r).unwrap();
        assert_eq!(r.state(sub.block(LocalPos::new(1, 2, 3))).unwrap(), door);
        assert_eq!(r.state(sub.block(LocalPos::new(0, 0, 0))).unwrap().name(), "minecraft:stone");
        assert_eq!(r.state(sub.block(LocalPos::new(5, 5, 5))).unwrap().name(), "minecraft:air");
        // The untouched air entry kept the version it was created with.
        let raw = decode_raw(&data).unwrap();
        let versions: Vec<i64> = raw[0].entries.iter().filter_map(|t| t.as_compound()?.get_i64("version")).collect();
        assert!(versions.contains(&0x0115_3c21) && versions.contains(&7));
    }
}
