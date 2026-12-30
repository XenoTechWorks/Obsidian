//! Actors (entities) stored in a world.
//!
//! Since 1.18.30 each actor is its own record, `actorprefix` + an 8-byte
//! id, holding little-endian NBT. A per-chunk digest, `digp` + the chunk key
//! without a tag byte (x, z, [dimension]), lists the ids of the actors in
//! that chunk, 8 bytes each. Older worlds stored actors in per-chunk
//! `Entity` (tag 50) records; those are not read yet.

use obsidian_core::{ChunkPos, Dimension};
use obsidian_nbt::{Compound, Flavor, Tag};

use crate::{Result, World};

/// One stored actor.
#[derive(Clone, Debug)]
pub struct Actor {
    /// The 8-byte storage key suffix.
    pub key: [u8; 8],
    pub identifier: String,
    /// Position of the actor's feet.
    pub pos: [f64; 3],
    /// Body yaw and pitch in degrees (yaw 0 faces +Z).
    pub rotation: [f32; 2],
    /// The full record, for type-specific fields (`Variant`, `IsBaby`...).
    pub nbt: Compound,
}

fn floats(c: &Compound, key: &str) -> Option<Vec<f64>> {
    match c.get(key)? {
        Tag::List(l) => l
            .items
            .iter()
            .map(|t| match t {
                Tag::Float(f) => Some(f64::from(*f)),
                Tag::Double(d) => Some(*d),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// Decodes one `actorprefix` record.
pub fn decode_actor(key: [u8; 8], value: &[u8]) -> Result<Option<Actor>> {
    let (_, tag) = obsidian_nbt::from_bytes(value, Flavor::LittleEndian)?;
    let Some(nbt) = tag.as_compound().cloned() else { return Ok(None) };
    let Some(identifier) = nbt.get_str("identifier").map(str::to_string) else { return Ok(None) };
    let Some(pos) = floats(&nbt, "Pos").filter(|p| p.len() == 3) else { return Ok(None) };
    let rot = floats(&nbt, "Rotation").filter(|r| r.len() == 2).unwrap_or_else(|| vec![0.0, 0.0]);
    Ok(Some(Actor { key, identifier, pos: [pos[0], pos[1], pos[2]], rotation: [rot[0] as f32, rot[1] as f32], nbt }))
}

impl World {
    /// The actors saved in one chunk.
    pub fn actors(&self, pos: ChunkPos, dimension: Dimension) -> Result<Vec<Actor>> {
        let mut key = b"digp".to_vec();
        key.extend_from_slice(&pos.x.to_le_bytes());
        key.extend_from_slice(&pos.z.to_le_bytes());
        if dimension != Dimension::Overworld {
            key.extend_from_slice(&dimension.id().to_le_bytes());
        }
        let Some(ids) = self.db().get(&key)? else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for id in ids.chunks_exact(8) {
            let id: [u8; 8] = id.try_into().unwrap();
            let mut k = b"actorprefix".to_vec();
            k.extend_from_slice(&id);
            let Some(v) = self.db().get(&k)? else { continue };
            match decode_actor(id, &v) {
                Ok(Some(a)) => out.push(a),
                Ok(None) => {}
                Err(e) => tracing::warn!(?pos, "cannot decode actor: {e}"),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_nbt::List;

    #[test]
    fn decodes_an_actor_record() {
        let mut c = Compound::new();
        c.insert("identifier", Tag::String("minecraft:cow".into()));
        let f = |v: &[f32]| Tag::List(List { element_type: obsidian_nbt::tag_id::FLOAT, items: v.iter().map(|x| Tag::Float(*x)).collect() });
        c.insert("Pos", f(&[1.5, 64.0, -3.25]));
        c.insert("Rotation", f(&[90.0, 0.0]));
        c.insert("IsBaby", Tag::Byte(1));
        let bytes = obsidian_nbt::to_bytes("", &Tag::Compound(c), Flavor::LittleEndian).unwrap();
        let a = decode_actor([7; 8], &bytes).unwrap().unwrap();
        assert_eq!(a.identifier, "minecraft:cow");
        assert_eq!(a.pos, [1.5, 64.0, -3.25]);
        assert_eq!(a.rotation, [90.0, 0.0]);
        assert_eq!(a.nbt.get_i64("IsBaby"), Some(1));
    }

    /// Reads every actor of a world saved by BDS, through the per-chunk
    /// digests. Set OBSIDIAN_TEST_ACTOR_WORLD to a world with mobs in it.
    #[test]
    fn finds_every_actor_through_chunk_digests_if_available() {
        let Ok(path) = std::env::var("OBSIDIAN_TEST_ACTOR_WORLD") else { return };
        let w = World::open(path).unwrap();
        let mut stored = 0;
        w.db().for_each(|k, _| stored += usize::from(k.starts_with(b"actorprefix"))).unwrap();
        let mut found = 0;
        for pos in w.chunk_positions(Dimension::Overworld).unwrap() {
            found += w.actors(pos, Dimension::Overworld).unwrap().len();
        }
        assert!(stored > 0);
        assert_eq!(found, stored);
    }
}
