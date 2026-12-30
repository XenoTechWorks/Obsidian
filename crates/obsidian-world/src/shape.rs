//! How a block occupies its cell, for meshing and (later) collision.
//!
//! Vanilla Bedrock block geometry is defined in engine code, not in resource
//! packs, so Obsidian keeps its own table. It is incomplete: blocks whose
//! geometry is not implemented yet are classed [`BlockShape::Unsupported`]
//! and are neither drawn nor treated as occluders, instead of being drawn
//! as full cubes they are not.

use crate::BlockState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockShape {
    /// Nothing to draw, never occludes.
    Air,
    /// Full opaque cube; hides neighbouring faces.
    Cube,
    /// Full cube with alpha-tested texture (leaves); does not hide neighbours.
    CutoutCube,
    /// Full cube drawn with blending (glass, ice); hides faces of the same block.
    TranslucentCube,
    /// Two diagonal quads (grass, flowers, saplings).
    Cross,
    /// Water or lava.
    Liquid,
    /// Geometry not implemented yet.
    Unsupported,
}

impl BlockShape {
    /// Whether this block fully hides the face of a neighbour behind it.
    pub fn occludes(self) -> bool {
        matches!(self, BlockShape::Cube)
    }
}

const AIR: &[&str] = &["air", "structure_void", "barrier"];

const LIQUID: &[&str] = &["water", "flowing_water", "lava", "flowing_lava"];

const CROSS: &[&str] = &[
    "short_grass", "tall_grass", "fern", "large_fern", "deadbush", "dandelion", "poppy", "blue_orchid", "allium",
    "azure_bluet", "red_tulip", "orange_tulip", "white_tulip", "pink_tulip", "oxeye_daisy", "cornflower",
    "lily_of_the_valley", "wither_rose", "sunflower", "lilac", "rose_bush", "peony", "torchflower", "brown_mushroom",
    "red_mushroom", "crimson_roots", "warped_roots", "nether_sprouts", "crimson_fungus", "warped_fungus", "seagrass",
    "kelp", "reeds", "sweet_berry_bush", "bush", "firefly_bush", "short_dry_grass", "tall_dry_grass", "cactus_flower",
    "hanging_roots", "cobweb", "web", "pitcher_plant", "open_eyeblossom", "closed_eyeblossom", "bamboo_sapling",
];

const TRANSLUCENT: &[&str] = &["glass", "ice", "slime", "honey_block", "tinted_glass"];

/// Name fragments of block families whose geometry is not a full cube.
const NON_CUBE_FRAGMENTS: &[&str] = &[
    "_slab", "_stairs", "_fence", "_wall", "torch", "door", "button", "pressure_plate", "sign", "carpet", "rail",
    "_pane", "iron_bars", "lantern", "chain", "flower_pot", "_bed", "banner", "skull", "head", "candle",
    "snow_layer", "vine", "ladder", "lever", "redstone_wire", "repeater", "comparator", "cake", "cactus", "chest",
    "anvil", "bell", "campfire", "lectern", "grindstone", "stonecutter", "enchanting_table", "end_rod",
    "brewing_stand", "cauldron", "hopper", "dragon_egg", "scaffolding", "bamboo", "pointed_dripstone", "amethyst_bud",
    "amethyst_cluster", "coral", "sea_pickle", "lily_pad", "waterlily", "leaf_litter", "pink_petals", "wildflowers",
    "glow_lichen", "sculk_vein", "big_dripleaf", "small_dripleaf", "spore_blossom", "azalea", "frogspawn",
    "turtle_egg", "sniffer_egg", "decorated_pot", "conduit", "beacon", "daylight_detector", "trip_wire",
    "tripwire_hook", "farmland", "grass_path", "dirt_path", "piston", "observer_",
    "_crop", "wheat", "carrots", "potatoes", "beetroot", "melon_stem", "pumpkin_stem", "nether_wart", "cocoa",
    "sapling", "mangrove_propagule", "chorus", "weeping_vines", "twisting_vines", "cave_vines", "frame",
    "trapdoor", "_grate", "copper_bulb", "heavy_core", "vault", "trial_spawner", "mob_spawner", "creaking_heart",
    "resin_clump", "pale_moss_carpet", "pale_hanging_moss", "dried_ghast", "lightning_rod", "shelf",
];

const CUTOUT: &[&str] = &["leaves", "mangrove_roots"];

/// Classifies a block state. Exact names are checked before family fragments,
/// so e.g. `bamboo_sapling` is a cross and `bamboo_planks` stays a cube.
pub fn shape_of(state: &BlockState) -> BlockShape {
    let name = state.name().strip_prefix("minecraft:").unwrap_or(state.name());
    if AIR.contains(&name) || name.starts_with("light_block") {
        return BlockShape::Air;
    }
    if LIQUID.contains(&name) {
        return BlockShape::Liquid;
    }
    if CROSS.contains(&name) || name.ends_with("_tulip") {
        return BlockShape::Cross;
    }
    if TRANSLUCENT.contains(&name) || name.ends_with("_stained_glass") {
        return BlockShape::TranslucentCube;
    }
    if CUTOUT.iter().any(|c| name.ends_with(c)) {
        return BlockShape::CutoutCube;
    }
    let is_full_block_variant = name.ends_with("_planks") || name.ends_with("_block") || name.ends_with("_log") || name.ends_with("_wood") || name.ends_with("_mosaic") || name.ends_with("_bricks");
    if !is_full_block_variant && NON_CUBE_FRAGMENTS.iter().any(|f| name.contains(f)) {
        return BlockShape::Unsupported;
    }
    BlockShape::Cube
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: &str) -> BlockShape {
        shape_of(&BlockState::simple(n))
    }

    #[test]
    fn classification() {
        assert_eq!(s("minecraft:air"), BlockShape::Air);
        assert_eq!(s("minecraft:stone"), BlockShape::Cube);
        assert_eq!(s("minecraft:grass_block"), BlockShape::Cube);
        assert_eq!(s("minecraft:oak_leaves"), BlockShape::CutoutCube);
        assert_eq!(s("minecraft:short_grass"), BlockShape::Cross);
        assert_eq!(s("minecraft:water"), BlockShape::Liquid);
        assert_eq!(s("minecraft:oak_stairs"), BlockShape::Unsupported);
        assert_eq!(s("minecraft:bamboo_planks"), BlockShape::Cube);
        assert_eq!(s("minecraft:bamboo_block"), BlockShape::Cube);
        assert_eq!(s("minecraft:oak_log"), BlockShape::Cube);
        assert_eq!(s("minecraft:white_stained_glass"), BlockShape::TranslucentCube);
    }
}
