//! Chunk sources that do not read a saved world.
//!
//! * [`FlatGenerator`] reproduces Bedrock's default superflat layer stack.
//! * [`TestTerrainGenerator`] is engine test content for exercising the
//!   renderer (hills, caves of air, plants). It is **not** Bedrock world
//!   generation, which is not implemented yet.

use obsidian_core::{BlockPos, ChunkPos, Dimension, LocalPos};

use crate::{BlockId, BlockRegistry, ChunkColumn, PalettedStorage, SubChunk};

pub trait ChunkGenerator: Send + Sync {
    fn generate(&self, pos: ChunkPos) -> ChunkColumn;
}

/// Bedrock's default flat world: from Y -64 up, one layer of bedrock, two of
/// dirt and one of grass (the `FlatWorldLayers` default preset).
pub struct FlatGenerator {
    layers: Vec<BlockId>,
}

impl FlatGenerator {
    pub fn bedrock_default(registry: &BlockRegistry) -> Self {
        let bedrock = registry.intern_name("minecraft:bedrock");
        let dirt = registry.intern_name("minecraft:dirt");
        let grass = registry.intern_name("minecraft:grass_block");
        Self { layers: vec![bedrock, dirt, dirt, grass] }
    }
}

impl ChunkGenerator for FlatGenerator {
    fn generate(&self, pos: ChunkPos) -> ChunkColumn {
        let dim = Dimension::Overworld;
        let mut column = ChunkColumn::new(pos, dim);
        let sub = column.subchunk_mut(dim.min_subchunk()).expect("min sub-chunk in range");
        for (y, &block) in self.layers.iter().enumerate() {
            for x in 0..16 {
                for z in 0..16 {
                    sub.set_block(LocalPos::new(x, y as u8, z), block);
                }
            }
        }
        column
    }
}

/// Deterministic hilly test terrain built from value noise.
pub struct TestTerrainGenerator {
    seed: u32,
    stone: BlockId,
    dirt: BlockId,
    grass: BlockId,
    sand: BlockId,
    water: BlockId,
    bedrock: BlockId,
    deepslate: BlockId,
    short_grass: BlockId,
    log: BlockId,
    leaves: BlockId,
}

const SEA_LEVEL: i32 = 62;

impl TestTerrainGenerator {
    pub fn new(registry: &BlockRegistry, seed: u32) -> Self {
        use crate::{BlockState, StateValue};
        Self {
            seed,
            stone: registry.intern_name("minecraft:stone"),
            dirt: registry.intern_name("minecraft:dirt"),
            grass: registry.intern_name("minecraft:grass_block"),
            sand: registry.intern_name("minecraft:sand"),
            water: registry.intern(BlockState::new("minecraft:water", vec![("liquid_depth".into(), StateValue::Int(0))])),
            bedrock: registry.intern_name("minecraft:bedrock"),
            deepslate: registry.intern(BlockState::new(
                "minecraft:deepslate",
                vec![("pillar_axis".into(), StateValue::String("y".into()))],
            )),
            short_grass: registry.intern_name("minecraft:short_grass"),
            log: registry.intern(BlockState::new(
                "minecraft:oak_log",
                vec![("pillar_axis".into(), StateValue::String("y".into()))],
            )),
            leaves: registry.intern(BlockState::new(
                "minecraft:oak_leaves",
                vec![("persistent_bit".into(), StateValue::Byte(0)), ("update_bit".into(), StateValue::Byte(0))],
            )),
        }
    }

    fn hash(&self, x: i32, z: i32, salt: u32) -> u32 {
        let mut h = (x as u32).wrapping_mul(0x85eb_ca6b) ^ (z as u32).wrapping_mul(0xc2b2_ae35) ^ self.seed ^ salt.wrapping_mul(0x27d4_eb2f);
        h ^= h >> 15;
        h = h.wrapping_mul(0x2c1b_3c6d);
        h ^= h >> 12;
        h = h.wrapping_mul(0x297a_2d39);
        h ^ (h >> 15)
    }

    fn value_noise(&self, x: f32, z: f32, cell: f32, salt: u32) -> f32 {
        let (fx, fz) = (x / cell, z / cell);
        let (x0, z0) = (fx.floor() as i32, fz.floor() as i32);
        let (tx, tz) = (fx - x0 as f32, fz - z0 as f32);
        let s = |t: f32| t * t * (3.0 - 2.0 * t);
        let v = |dx, dz| self.hash(x0 + dx, z0 + dz, salt) as f32 / u32::MAX as f32;
        let a = v(0, 0) + (v(1, 0) - v(0, 0)) * s(tx);
        let b = v(0, 1) + (v(1, 1) - v(0, 1)) * s(tx);
        a + (b - a) * s(tz)
    }

    fn height(&self, x: i32, z: i32) -> i32 {
        let (x, z) = (x as f32, z as f32);
        let n = self.value_noise(x, z, 96.0, 1) * 0.6 + self.value_noise(x, z, 32.0, 2) * 0.3 + self.value_noise(x, z, 8.0, 3) * 0.1;
        48 + (n * 48.0) as i32
    }
}

impl ChunkGenerator for TestTerrainGenerator {
    fn generate(&self, pos: ChunkPos) -> ChunkColumn {
        let dim = Dimension::Overworld;
        let mut col = ChunkColumn::new(pos, dim);
        // Fill whole sub-chunks of deepslate below Y 0 directly; it is uniform.
        for sy in dim.min_subchunk()..0 {
            col.set_subchunk(sy, Some(SubChunk::from_layers(vec![PalettedStorage::uniform(self.deepslate)])));
        }
        for lx in 0..16 {
            for lz in 0..16 {
                let (x, z) = (pos.min_block_x() + lx, pos.min_block_z() + lz);
                let h = self.height(x, z);
                col.set_block(BlockPos::new(x, -64, z), self.bedrock);
                for y in 0..=h.max(SEA_LEVEL) {
                    let block = if y <= h {
                        let beach = h <= SEA_LEVEL + 1;
                        if y == h {
                            if beach { self.sand } else { self.grass }
                        } else if y > h - 4 {
                            if beach { self.sand } else { self.dirt }
                        } else {
                            self.stone
                        }
                    } else {
                        self.water
                    };
                    col.set_block(BlockPos::new(x, y, z), block);
                }
                if h > SEA_LEVEL + 1 {
                    let r = self.hash(x, z, 9) % 100;
                    if r < 25 {
                        col.set_block(BlockPos::new(x, h + 1, z), self.short_grass);
                    }
                }
            }
        }
        // Trees, kept 2 blocks from the column edge so they stay in-column.
        for lx in 2..14 {
            for lz in 2..14 {
                let (x, z) = (pos.min_block_x() + lx, pos.min_block_z() + lz);
                let h = self.height(x, z);
                if h <= SEA_LEVEL + 1 || self.hash(x, z, 17) % 160 != 0 {
                    continue;
                }
                for y in h + 1..h + 6 {
                    col.set_block(BlockPos::new(x, y, z), self.log);
                }
                for dy in 3..7 {
                    let r = if dy >= 5 { 1 } else { 2 };
                    for dx in -r..=r {
                        for dz in -r..=r {
                            let p = BlockPos::new(x + dx, h + dy, z + dz);
                            if col.block(p).is_air() || col.block(p) == self.short_grass {
                                col.set_block(p, self.leaves);
                            }
                        }
                    }
                }
            }
        }
        col
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_matches_bedrock_default() {
        let r = BlockRegistry::new();
        let col = FlatGenerator::bedrock_default(&r).generate(ChunkPos::new(3, -2));
        let name = |y| r.state(col.block(BlockPos::new(48, y, -20))).unwrap().name().to_string();
        assert_eq!(name(-64), "minecraft:bedrock");
        assert_eq!(name(-63), "minecraft:dirt");
        assert_eq!(name(-62), "minecraft:dirt");
        assert_eq!(name(-61), "minecraft:grass_block");
        assert_eq!(name(-60), "minecraft:air");
    }

    #[test]
    fn test_terrain_is_deterministic() {
        let r = BlockRegistry::new();
        let g = TestTerrainGenerator::new(&r, 42);
        let a = g.generate(ChunkPos::new(-5, 9));
        let b = g.generate(ChunkPos::new(-5, 9));
        for (y, s) in a.subchunks() {
            assert_eq!(Some(s), b.subchunk(y));
        }
    }
}
