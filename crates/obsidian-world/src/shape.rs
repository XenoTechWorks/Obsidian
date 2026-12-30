//! How a block occupies its cell: for meshing, light and collision.
//!
//! Vanilla Bedrock block geometry is engine code, not pack data, so Obsidian
//! keeps its own models here, driven by the block's states
//! (`minecraft:vertical_half`, `weirdo_direction`, `facing_direction`, ...).
//! Blocks without a model are [`BlockShape::Unsupported`]: they are neither
//! drawn nor solid, instead of being drawn as cubes they are not.
//!
//! Boxes are in 1/16 block units. A box with zero size on one axis is a
//! double-sided plane (vines, ladders, flat plants).

use crate::{BlockState, StateValue};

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
    /// Fixed boxes from the block state ([`model_of`]).
    Boxes,
    /// Post plus arms toward connecting neighbours.
    Fence,
    /// Post (if `wall_post_bit`) plus arms from `wall_connection_type_*`.
    Wall,
    /// Glass panes and iron bars: thin post plus arms toward neighbours.
    Pane,
    /// Geometry not implemented yet.
    Unsupported,
}

impl BlockShape {
    /// Whether this block fully hides the face of a neighbour behind it.
    pub fn occludes(self) -> bool {
        matches!(self, BlockShape::Cube)
    }

    /// Fences, walls and panes connect to each other and to full blocks.
    pub fn connects(self) -> bool {
        matches!(self, BlockShape::Fence | BlockShape::Wall | BlockShape::Pane)
    }
}

/// Axis-aligned box in 1/16 block units, `min <= max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Aabb {
    pub min: [u8; 3],
    pub max: [u8; 3],
}

impl Aabb {
    pub const FULL: Aabb = Aabb { min: [0; 3], max: [16; 3] };

    pub const fn new(x0: u8, y0: u8, z0: u8, x1: u8, y1: u8, z1: u8) -> Self {
        Aabb { min: [x0, y0, z0], max: [x1, y1, z1] }
    }

    /// Rotates about the vertical axis by quarter turns (clockwise seen from above).
    pub fn rotate_y(self, quarters: u8) -> Self {
        let mut b = self;
        for _ in 0..quarters % 4 {
            // (x, z) -> (16 - z, x)
            b = Aabb { min: [16 - b.max[2], b.min[1], b.min[0]], max: [16 - b.min[2], b.max[1], b.max[0]] };
        }
        b
    }

    pub fn flip_y(self) -> Self {
        Aabb { min: [self.min[0], 16 - self.max[1], self.min[2]], max: [self.max[0], 16 - self.min[1], self.max[2]] }
    }

    pub fn is_plane(&self) -> bool {
        (0..3).any(|a| self.min[a] == self.max[a])
    }
}

const AIR: &[&str] = &["air", "structure_void", "barrier", "light_block"];

const LIQUID: &[&str] = &["water", "flowing_water", "lava", "flowing_lava"];

const CROSS: &[&str] = &[
    "short_grass", "tall_grass", "fern", "large_fern", "deadbush", "dandelion", "poppy", "blue_orchid", "allium",
    "azure_bluet", "red_tulip", "orange_tulip", "white_tulip", "pink_tulip", "oxeye_daisy", "cornflower",
    "lily_of_the_valley", "wither_rose", "sunflower", "lilac", "rose_bush", "peony", "torchflower", "brown_mushroom",
    "red_mushroom", "crimson_roots", "warped_roots", "nether_sprouts", "crimson_fungus", "warped_fungus", "seagrass",
    "kelp", "reeds", "sweet_berry_bush", "bush", "firefly_bush", "short_dry_grass", "tall_dry_grass", "cactus_flower",
    "hanging_roots", "cobweb", "web", "pitcher_plant", "open_eyeblossom", "closed_eyeblossom", "bamboo_sapling",
    "wheat", "carrots", "potatoes", "beetroot", "nether_wart", "mangrove_propagule", "small_dripleaf_block",
    "amethyst_cluster", "large_amethyst_bud", "medium_amethyst_bud", "small_amethyst_bud", "cave_vines",
    "cave_vines_body_with_berries", "cave_vines_head_with_berries", "weeping_vines", "twisting_vines",
    "torchflower_crop", "pitcher_crop", "pale_hanging_moss", "brain_coral", "bubble_coral", "fire_coral", "horn_coral",
    "tube_coral", "dead_brain_coral", "dead_bubble_coral", "dead_fire_coral", "dead_horn_coral", "dead_tube_coral",
];

const TRANSLUCENT: &[&str] = &["glass", "ice", "slime", "honey_block", "tinted_glass"];

/// Full cubes whose names would otherwise match a non-cube family below.
const CUBE_EXCEPTIONS: &[&str] = &["piston", "sticky_piston", "observer", "chorus_flower", "scaffolding", "mob_spawner", "trial_spawner", "vault"];

/// Name fragments of block families with no model yet.
const NON_CUBE_FRAGMENTS: &[&str] = &[
    "fence_gate", "door", "sign", "_bed", "banner", "skull", "head", "anvil", "bell", "campfire", "lectern",
    "grindstone", "brewing_stand", "cauldron", "dragon_egg", "bamboo", "pointed_dripstone", "coral_fan", "coral_wall_fan",
    "sea_pickle", "glow_lichen", "sculk_vein", "big_dripleaf", "spore_blossom", "azalea", "frogspawn",
    "turtle_egg", "sniffer_egg", "decorated_pot", "conduit", "beacon", "trip_wire", "tripwire_hook", "piston_arm",
    "lever", "redstone_wire", "chorus_plant", "frame", "heavy_core", "creaking_heart", "resin_clump", "dried_ghast",
    "shelf", "melon_stem", "pumpkin_stem", "cocoa", "end_portal_frame", "moving_block", "trapdoor",
];

fn int(s: &BlockState, k: &str) -> Option<i32> {
    match s.state(k)? {
        StateValue::Int(v) => Some(*v),
        StateValue::Byte(v) => Some(i32::from(*v)),
        StateValue::String(_) => None,
    }
}

fn string<'a>(s: &'a BlockState, k: &str) -> Option<&'a str> {
    match s.state(k)? {
        StateValue::String(v) => Some(v),
        _ => None,
    }
}

/// Quarter turns from north for a horizontal direction name.
fn quarters(dir: &str) -> u8 {
    match dir {
        "east" => 1,
        "south" => 2,
        "west" => 3,
        _ => 0,
    }
}

/// `facing_direction`: 0 down, 1 up, 2 north, 3 south, 4 west, 5 east.
/// Returns the box of thickness `t` attached to the side opposite the facing.
fn attached(facing: i32, b: Aabb) -> Aabb {
    // `b` is given as attached to the floor (facing up).
    let [x0, y0, z0] = b.min;
    let [x1, y1, z1] = b.max;
    match facing {
        0 => b.flip_y(),
        // Facing north: on the south wall; the box's height becomes depth.
        2 => Aabb::new(x0, z0, 16 - y1, x1, z1, 16 - y0),
        3 => Aabb::new(x0, z0, y0, x1, z1, y1),
        4 => Aabb::new(16 - y1, z0, x0, 16 - y0, z1, x1),
        5 => Aabb::new(y0, z0, x0, y1, z1, x1),
        _ => Aabb::new(x0, y0, z0, x1, y1, z1),
    }
}

/// Stairs. `weirdo_direction` 0..3 = east, west, south, north (the side
/// the full-height step is on); `minecraft:corner` adds or removes a quarter.
fn stairs(s: &BlockState) -> Vec<Aabb> {
    let dir = int(s, "weirdo_direction").unwrap_or(0);
    let upside = int(s, "upside_down_bit").unwrap_or(0) == 1;
    let corner = string(s, "minecraft:corner").unwrap_or("none");
    // Model for a step on the north side, then rotate.
    let q = match dir {
        0 => 1,
        1 => 3,
        2 => 2,
        _ => 0,
    };
    let mut boxes = vec![Aabb::new(0, 0, 0, 16, 8, 16)];
    // Upper quarters (west-north, east-north, west-south, east-south) for a north step.
    // Left of "facing north" is west.
    let upper: &[Aabb] = match corner {
        "outer_left" => &[Aabb::new(0, 8, 0, 8, 16, 8)],
        "outer_right" => &[Aabb::new(8, 8, 0, 16, 16, 8)],
        "inner_left" => &[Aabb::new(0, 8, 0, 16, 16, 8), Aabb::new(0, 8, 8, 8, 16, 16)],
        "inner_right" => &[Aabb::new(0, 8, 0, 16, 16, 8), Aabb::new(8, 8, 8, 16, 16, 16)],
        _ => &[Aabb::new(0, 8, 0, 16, 16, 8)],
    };
    boxes.extend_from_slice(upper);
    boxes.into_iter().map(|b| b.rotate_y(q)).map(|b| if upside { b.flip_y() } else { b }).collect()
}

/// The shape and, for [`BlockShape::Boxes`], the boxes of a block state.
pub fn model_of(state: &BlockState) -> (BlockShape, Vec<Aabb>) {
    let name = state.name().strip_prefix("minecraft:").unwrap_or(state.name());
    let s = state;
    let boxes = |v: Vec<Aabb>| (BlockShape::Boxes, v);
    if AIR.contains(&name) || name.starts_with("light_block") {
        return (BlockShape::Air, vec![]);
    }
    if LIQUID.contains(&name) {
        return (BlockShape::Liquid, vec![]);
    }
    if CROSS.contains(&name) || name.ends_with("_tulip") || name.ends_with("_sapling") || name.ends_with("_mushroom") && !name.ends_with("_block") {
        return (BlockShape::Cross, vec![]);
    }
    if TRANSLUCENT.contains(&name) || name.ends_with("_stained_glass") {
        return (BlockShape::TranslucentCube, vec![]);
    }
    if name.ends_with("leaves") || name == "mangrove_roots" || name.ends_with("_grate") || CUBE_EXCEPTIONS.contains(&name) && name.contains("spawner") {
        return (BlockShape::CutoutCube, vec![]);
    }
    if CUBE_EXCEPTIONS.contains(&name) {
        return (BlockShape::Cube, vec![]);
    }
    if name.ends_with("_double_slab") {
        return (BlockShape::Cube, vec![]);
    }
    if name.ends_with("_slab") || name == "slab" {
        let top = string(s, "minecraft:vertical_half") == Some("top") || int(s, "top_slot_bit") == Some(1);
        return boxes(vec![if top { Aabb::new(0, 8, 0, 16, 16, 16) } else { Aabb::new(0, 0, 0, 16, 8, 16) }]);
    }
    if name.ends_with("_stairs") {
        return boxes(stairs(s));
    }
    if name.ends_with("_fence") {
        return (BlockShape::Fence, vec![]);
    }
    if name.ends_with("_wall") && !name.contains("sign") && !name.contains("banner") && !name.contains("fan") && !name.contains("torch") {
        return (BlockShape::Wall, vec![]);
    }
    if name.ends_with("_pane") || name == "glass_pane" || name == "iron_bars" || name.ends_with("_bars") {
        return (BlockShape::Pane, vec![]);
    }
    if name.ends_with("carpet") {
        return boxes(vec![Aabb::new(0, 0, 0, 16, 1, 16)]);
    }
    if name == "snow_layer" {
        let h = (int(s, "height").unwrap_or(0).clamp(0, 7) as u8 + 1) * 2;
        return boxes(vec![Aabb::new(0, 0, 0, 16, h, 16)]);
    }
    if name.ends_with("pressure_plate") {
        return boxes(vec![Aabb::new(1, 0, 1, 15, 1, 15)]);
    }
    if name.ends_with("_button") {
        let f = int(s, "facing_direction").unwrap_or(1);
        return boxes(vec![attached(f, Aabb::new(5, 0, 6, 11, 2, 10))]);
    }
    if name == "ladder" {
        let f = int(s, "facing_direction").unwrap_or(2);
        return boxes(vec![attached(f, Aabb::new(0, 1, 0, 16, 1, 16))]);
    }
    if name == "vine" {
        let bits = int(s, "vine_direction_bits").unwrap_or(0);
        // 1 south, 2 west, 4 north, 8 east: plane against that side.
        let mut v = Vec::new();
        for (bit, b) in [(1, Aabb::new(0, 0, 15, 16, 16, 15)), (2, Aabb::new(1, 0, 0, 1, 16, 16)), (4, Aabb::new(0, 0, 1, 16, 16, 1)), (8, Aabb::new(15, 0, 0, 15, 16, 16))] {
            if bits & bit != 0 {
                v.push(b);
            }
        }
        if v.is_empty() {
            v.push(Aabb::new(0, 15, 0, 16, 15, 16));
        }
        return boxes(v);
    }
    if name.contains("torch") && !name.contains("torchflower") {
        return boxes(vec![match string(s, "torch_facing_direction").unwrap_or("top") {
            // A wall torch leans out from the wall; drawn upright against it.
            "north" => Aabb::new(7, 3, 11, 9, 13, 13),
            "south" => Aabb::new(7, 3, 3, 9, 13, 5),
            "west" => Aabb::new(11, 3, 7, 13, 13, 9),
            "east" => Aabb::new(3, 3, 7, 5, 13, 9),
            _ => Aabb::new(7, 0, 7, 9, 10, 9),
        }]);
    }
    if name.ends_with("lantern") && name != "sea_lantern" && name != "jack_o_lantern" {
        let hanging = int(s, "hanging").unwrap_or(0) == 1;
        let y = u8::from(hanging);
        return boxes(vec![Aabb::new(5, y, 5, 11, y + 7, 11), Aabb::new(6, y + 7, 6, 10, y + 9, 10)]);
    }
    if name == "flower_pot" {
        return boxes(vec![Aabb::new(5, 0, 5, 11, 6, 11)]);
    }
    if name.ends_with("candle") {
        let n = int(s, "candles").unwrap_or(0).clamp(0, 3) as usize + 1;
        const SPOTS: [(u8, u8); 4] = [(7, 7), (5, 9), (9, 5), (9, 10)];
        return boxes(SPOTS[..n].iter().map(|&(x, z)| Aabb::new(x, 0, z, x + 2, 6, z + 2)).collect());
    }
    if name.ends_with("chest") {
        return boxes(vec![Aabb::new(1, 0, 1, 15, 14, 15)]);
    }
    if name == "cactus" {
        return boxes(vec![Aabb::new(1, 0, 1, 15, 16, 15)]);
    }
    if name == "farmland" || name == "grass_path" || name == "dirt_path" {
        return boxes(vec![Aabb::new(0, 0, 0, 16, 15, 16)]);
    }
    if name == "cake" {
        return boxes(vec![Aabb::new(1, 0, 1, 15, 8, 15)]);
    }
    if name == "enchanting_table" {
        return boxes(vec![Aabb::new(0, 0, 0, 16, 12, 16)]);
    }
    if name == "stonecutter_block" || name == "stonecutter" {
        return boxes(vec![Aabb::new(0, 0, 0, 16, 9, 16)]);
    }
    if name.contains("daylight_detector") {
        return boxes(vec![Aabb::new(0, 0, 0, 16, 6, 16)]);
    }
    if name.contains("repeater") || name.contains("comparator") {
        return boxes(vec![Aabb::new(0, 0, 0, 16, 2, 16)]);
    }
    if name == "hopper" {
        return boxes(vec![Aabb::new(0, 10, 0, 16, 16, 16), Aabb::new(4, 4, 4, 12, 10, 12), Aabb::new(6, 0, 6, 10, 4, 10)]);
    }
    if name == "end_rod" || name == "lightning_rod" || name.ends_with("_lightning_rod") {
        return boxes(vec![Aabb::new(7, 0, 7, 9, 16, 9)]);
    }
    if name.ends_with("chain") {
        // Two crossed planes along the chain's axis.
        let planes = [Aabb::new(8, 0, 6, 8, 16, 10), Aabb::new(6, 0, 8, 10, 16, 8)];
        let axis = string(s, "pillar_axis").unwrap_or("y");
        let rot = |b: Aabb| match axis {
            "x" => Aabb::new(b.min[1], b.min[0], b.min[2], b.max[1], b.max[0], b.max[2]),
            "z" => Aabb::new(b.min[0], b.min[2], b.min[1], b.max[0], b.max[2], b.max[1]),
            _ => b,
        };
        return boxes(planes.into_iter().map(rot).collect());
    }
    if matches!(name, "leaf_litter" | "pink_petals" | "wildflowers" | "waterlily" | "lily_pad") || name.ends_with("_rail") || name == "rail" {
        return boxes(vec![Aabb::new(0, 1, 0, 16, 1, 16)]);
    }
    let full_block_family = ["_planks", "_block", "_log", "_wood", "_mosaic", "_bricks"].iter().any(|e| name.ends_with(e));
    if !full_block_family && NON_CUBE_FRAGMENTS.iter().any(|f| name.contains(f)) {
        return (BlockShape::Unsupported, vec![]);
    }
    (BlockShape::Cube, vec![])
}

/// Classifies a block state (see [`model_of`]).
pub fn shape_of(state: &BlockState) -> BlockShape {
    model_of(state).0
}

/// Fence post and arm boxes; `connect` is [north, east, south, west].
pub fn fence_boxes(connect: [bool; 4]) -> Vec<Aabb> {
    let mut v = vec![Aabb::new(6, 0, 6, 10, 16, 10)];
    for (i, c) in connect.iter().enumerate() {
        if *c {
            for (y0, y1) in [(6, 9), (12, 15)] {
                v.push(Aabb::new(7, y0, 0, 9, y1, 6).rotate_y(i as u8));
            }
        }
    }
    v
}

/// Pane centre and arms; `connect` is [north, east, south, west].
pub fn pane_boxes(connect: [bool; 4]) -> Vec<Aabb> {
    let mut v = vec![Aabb::new(7, 0, 7, 9, 16, 9)];
    for (i, c) in connect.iter().enumerate() {
        if *c {
            v.push(Aabb::new(7, 0, 0, 9, 16, 7).rotate_y(i as u8));
        }
    }
    v
}

/// Wall boxes from the state's own connection data.
pub fn wall_boxes(state: &BlockState, connect: [bool; 4]) -> Vec<Aabb> {
    let post = int(state, "wall_post_bit").is_none_or(|v| v == 1);
    let mut v = Vec::new();
    if post {
        v.push(Aabb::new(4, 0, 4, 12, 16, 12));
    }
    for (i, dir) in ["north", "east", "south", "west"].iter().enumerate() {
        let kind = string(state, &format!("wall_connection_type_{dir}"));
        let h = match kind {
            Some("tall") => 16,
            Some("short") => 14,
            Some(_) => continue,
            // No state (older data): connect like a fence would.
            None if connect[i] => 14,
            None => continue,
        };
        v.push(Aabb::new(5, 0, 0, 11, h, 8).rotate_y(i as u8));
    }
    if v.is_empty() {
        v.push(Aabb::new(4, 0, 4, 12, 16, 12));
    }
    v
}

/// Quarter turns for `minecraft:cardinal_direction` (exposed for models).
pub fn cardinal_quarters(state: &BlockState) -> u8 {
    quarters(string(state, "minecraft:cardinal_direction").unwrap_or("north"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: &str) -> BlockShape {
        shape_of(&BlockState::simple(n))
    }

    fn st(n: &str, states: Vec<(&str, StateValue)>) -> BlockState {
        BlockState::new(n, states.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    #[test]
    fn classification() {
        assert_eq!(s("minecraft:air"), BlockShape::Air);
        assert_eq!(s("minecraft:stone"), BlockShape::Cube);
        assert_eq!(s("minecraft:grass_block"), BlockShape::Cube);
        assert_eq!(s("minecraft:oak_leaves"), BlockShape::CutoutCube);
        assert_eq!(s("minecraft:short_grass"), BlockShape::Cross);
        assert_eq!(s("minecraft:oak_sapling"), BlockShape::Cross);
        assert_eq!(s("minecraft:water"), BlockShape::Liquid);
        assert_eq!(s("minecraft:oak_stairs"), BlockShape::Boxes);
        assert_eq!(s("minecraft:oak_fence"), BlockShape::Fence);
        assert_eq!(s("minecraft:oak_fence_gate"), BlockShape::Unsupported);
        assert_eq!(s("minecraft:cobblestone_wall"), BlockShape::Wall);
        assert_eq!(s("minecraft:glass_pane"), BlockShape::Pane);
        assert_eq!(s("minecraft:bamboo_planks"), BlockShape::Cube);
        assert_eq!(s("minecraft:oak_log"), BlockShape::Cube);
        assert_eq!(s("minecraft:waxed_copper_grate"), BlockShape::CutoutCube);
        assert_eq!(s("minecraft:white_stained_glass"), BlockShape::TranslucentCube);
        assert_eq!(s("minecraft:stone_double_slab"), BlockShape::Cube);
    }

    #[test]
    fn slabs_follow_vertical_half() {
        let top = model_of(&st("minecraft:oak_slab", vec![("minecraft:vertical_half", StateValue::String("top".into()))])).1;
        assert_eq!(top, vec![Aabb::new(0, 8, 0, 16, 16, 16)]);
        let bottom = model_of(&st("minecraft:oak_slab", vec![("minecraft:vertical_half", StateValue::String("bottom".into()))])).1;
        assert_eq!(bottom, vec![Aabb::new(0, 0, 0, 16, 8, 16)]);
    }

    #[test]
    fn stairs_step_side_follows_weirdo_direction() {
        let east = model_of(&st("minecraft:oak_stairs", vec![("weirdo_direction", StateValue::Int(0)), ("upside_down_bit", StateValue::Byte(0))])).1;
        assert_eq!(east[1], Aabb::new(8, 8, 0, 16, 16, 16), "step on the east half");
        let north_up = model_of(&st("minecraft:oak_stairs", vec![("weirdo_direction", StateValue::Int(3)), ("upside_down_bit", StateValue::Byte(1))])).1;
        assert_eq!(north_up[0], Aabb::new(0, 8, 0, 16, 16, 16));
        assert_eq!(north_up[1], Aabb::new(0, 0, 0, 16, 8, 8));
    }

    #[test]
    fn rotation() {
        let b = Aabb::new(7, 0, 0, 9, 16, 6); // north arm
        assert_eq!(b.rotate_y(1), Aabb::new(10, 0, 7, 16, 16, 9), "east arm");
        assert_eq!(b.rotate_y(2), Aabb::new(7, 0, 10, 9, 16, 16), "south arm");
        assert_eq!(b.rotate_y(3), Aabb::new(0, 0, 7, 6, 16, 9), "west arm");
    }
}
