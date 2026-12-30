//! Checks the numeric biome table against a world written by the official
//! dedicated server.
//!
//! Set `OBSIDIAN_TEST_BIOME_WORLD` to a BDS world folder and
//! `OBSIDIAN_TEST_BIOME_LIST` to a file of `name x y z` lines, one per biome,
//! where the coordinates came from that server's `/locate biome
//! minecraft:<name>` and the chunk was then generated (for example with a
//! temporary `/tickingarea add circle x y z 0`, plus a `/setblock` in the
//! chunk so the server saves it). Skipped when unset.
//!
//! Last run: BDS 1.26.71.1, 53 overworld biomes located, all 53 ids match.

use obsidian_assets::biome::biome_ids;
use obsidian_core::{BlockPos, ChunkPos, Dimension};
use obsidian_level::World;
use obsidian_world::BlockRegistry;

#[test]
fn biome_ids_match_the_dedicated_server() {
    let (Ok(world), Ok(list)) = (std::env::var("OBSIDIAN_TEST_BIOME_WORLD"), std::env::var("OBSIDIAN_TEST_BIOME_LIST")) else { return };
    let world = World::open(&world).unwrap();
    let registry = BlockRegistry::new();
    let table = biome_ids();
    let mut checked = 0;
    let mut mismatches = Vec::new();
    for line in std::fs::read_to_string(list).unwrap().lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [name, x, y, z] = f[..] else { continue };
        let pos = BlockPos::new(x.parse().unwrap(), y.parse().unwrap(), z.parse().unwrap());
        let Some(col) = world.load_column(ChunkPos::new(pos.x.div_euclid(16), pos.z.div_euclid(16)), Dimension::Overworld, &registry).unwrap() else {
            eprintln!("{name}: chunk not generated, skipped");
            continue;
        };
        let stored = col.biome(pos);
        let expected = table.iter().find(|(_, n)| *n == name).map(|(id, _)| *id);
        // `/locate` searches a coarse grid, so its point can sit just
        // outside a small patch (deep_dark): accept the id anywhere in that
        // sub-chunk's biome palette.
        let section = col.biomes(pos.subchunk_y()).map(|b| b.palette().to_vec()).unwrap_or_default();
        checked += 1;
        if stored != expected && !expected.is_some_and(|e| section.contains(&e)) {
            let stored_name = stored.and_then(|s| table.iter().find(|(id, _)| *id == s).map(|(_, n)| *n));
            mismatches.push(format!("{name} at {x} {y} {z}: world has {stored:?} ({stored_name:?}), table says {expected:?}"));
        }
    }
    eprintln!("checked {checked} biomes, {} mismatches", mismatches.len());
    assert!(checked > 0);
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

