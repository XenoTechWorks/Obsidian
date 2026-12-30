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
    /// Door half: its boxes depend on the other half ([`door_boxes`]).
    Door,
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

/// Texture slots: which of the block's six face textures (`blocks.json`
/// `up`, `down`, `north`, ...) a model box uses on all its faces.
pub mod slot {
    pub const UP: u8 = 1;
    pub const DOWN: u8 = 2;
    pub const NORTH: u8 = 3;
    pub const SOUTH: u8 = 4;
    pub const EAST: u8 = 5;
    pub const WEST: u8 = 6;
}

/// Axis-aligned box in 1/16 block units, `min <= max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Aabb {
    pub min: [u8; 3],
    pub max: [u8; 3],
    /// 0: each face takes the block's texture for that face; otherwise a
    /// [`slot`] used on the box's side faces.
    pub tex: u8,
    /// The same for the top and bottom faces.
    pub cap: u8,
    /// [`Aabb::GHOST`], [`Aabb::MIRROR`].
    pub flags: u8,
    /// Texture origin (u, v) of the side faces and of the top/bottom faces,
    /// for textures that pack several parts (lantern, candle, end rod).
    /// `None`: texture coordinates are the box's position in the block.
    pub uv: Option<[u8; 4]>,
    /// Set by [`attached`]: 1 + the `facing_direction` the box was turned
    /// to from its upright model, so packed textures stay on the right
    /// faces ([`Aabb::model_point`]).
    pub tilt: u8,
}

impl Aabb {
    pub const FULL: Aabb = Aabb::new(0, 0, 0, 16, 16, 16);
    /// Drawn but not solid (torch, lever handle, redstone dust).
    pub const GHOST: u8 = 1;
    /// Texture mirrored horizontally (door hinges).
    pub const MIRROR: u8 = 2;
    /// Tinted with the biome's water colour (cauldron water).
    pub const WATER: u8 = 4;

    pub const fn new(x0: u8, y0: u8, z0: u8, x1: u8, y1: u8, z1: u8) -> Self {
        Aabb { min: [x0, y0, z0], max: [x1, y1, z1], tex: 0, cap: 0, flags: 0, uv: None, tilt: 0 }
    }

    /// One texture slot on every face.
    pub const fn with_tex(self, slot: u8) -> Self {
        Aabb { tex: slot, cap: slot, ..self }
    }

    /// Texture slots for the sides and for the top/bottom.
    pub const fn with_slots(self, side: u8, cap: u8) -> Self {
        Aabb { tex: side, cap, ..self }
    }

    /// Texture origins: sides at (su, sv), top/bottom at (tu, tv).
    pub const fn with_uv(self, su: u8, sv: u8, tu: u8, tv: u8) -> Self {
        Aabb { uv: Some([su, sv, tu, tv]), ..self }
    }

    pub const fn ghost(self) -> Self {
        Aabb { flags: self.flags | Aabb::GHOST, ..self }
    }

    pub const fn mirrored(self, on: bool) -> Self {
        if on { Aabb { flags: self.flags | Aabb::MIRROR, ..self } } else { self }
    }

    pub fn is_ghost(&self) -> bool {
        self.flags & Aabb::GHOST != 0
    }

    pub fn is_mirrored(&self) -> bool {
        self.flags & Aabb::MIRROR != 0
    }

    /// Rotates about the vertical axis by quarter turns (clockwise seen from above).
    pub fn rotate_y(self, quarters: u8) -> Self {
        let mut b = self;
        for _ in 0..quarters % 4 {
            // (x, z) -> (16 - z, x)
            b = Aabb { min: [16 - b.max[2], b.min[1], b.min[0]], max: [16 - b.min[2], b.max[1], b.max[0]], ..b };
        }
        b
    }

    pub fn flip_y(self) -> Self {
        Aabb { min: [self.min[0], 16 - self.max[1], self.min[2]], max: [self.max[0], 16 - self.min[1], self.max[2]], ..self }
    }

    /// A point of the placed box (1/16 units) back in the upright model's
    /// frame: the inverse of [`attached`].
    pub fn model_point(&self, p: [u8; 3]) -> [u8; 3] {
        let [x, y, z] = p;
        match self.tilt {
            1 => [x, 16 - y, z],
            3 => [x, 16 - z, y],
            4 => [x, z, y],
            5 => [z, 16 - x, y],
            6 => [z, x, y],
            _ => p,
        }
    }

    /// A direction of the placed box in the upright model's frame.
    pub fn model_dir(&self, d: [i32; 3]) -> [i32; 3] {
        let [x, y, z] = d;
        match self.tilt {
            1 => [x, -y, z],
            3 => [x, -z, y],
            4 => [x, z, y],
            5 => [z, -x, y],
            6 => [z, x, y],
            _ => d,
        }
    }

    /// Moves down by `d` (fence gates in walls).
    pub fn lower(self, d: u8) -> Self {
        Aabb { min: [self.min[0], self.min[1] - d, self.min[2]], max: [self.max[0], self.max[1] - d, self.max[2]], ..self }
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
    let keep = |n: Aabb| Aabb { min: n.min, max: n.max, tilt: facing.clamp(0, 5) as u8 + 1, ..b };
    keep(match facing {
        0 => b.flip_y(),
        // Facing north: on the south wall; the box's height becomes depth.
        2 => Aabb::new(x0, z0, 16 - y1, x1, z1, 16 - y0),
        3 => Aabb::new(x0, z0, y0, x1, z1, y1),
        4 => Aabb::new(16 - y1, z0, x0, 16 - y0, z1, x1),
        5 => Aabb::new(y0, z0, x0, y1, z1, x1),
        _ => Aabb::new(x0, y0, z0, x1, y1, z1),
    })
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

fn flag(s: &BlockState, k: &str) -> bool {
    int(s, k) == Some(1)
}

/// Door boxes. Bedrock keeps the direction and `open_bit` in the lower half
/// and `door_hinge_bit` in the upper half (the other half's copies keep
/// defaults), so a half needs its partner (`other`: the block below an upper
/// half, above a lower half). Closed, cardinal_direction north, east, south,
/// west puts the panel on the east, south, west, north edge; open, it swings
/// to the side given by the hinge (measured on BDS 1.26.71 by dropping
/// armor stands onto doors). `up`/`down` in blocks.json name the lower
/// half's texture, `side` the upper half's.
pub fn door_boxes(own: &BlockState, other: Option<&BlockState>) -> Vec<Aabb> {
    let upper = flag(own, "upper_block_bit");
    let partner = other.filter(|o| o.name() == own.name() && flag(o, "upper_block_bit") != upper);
    let (lower_half, upper_half) = match (upper, partner) {
        (true, Some(p)) => (p, own),
        (false, Some(p)) => (own, p),
        _ => (own, own),
    };
    door(lower_half, upper_half, upper)
}

fn door(lower: &BlockState, upper_half: &BlockState, upper: bool) -> Vec<Aabb> {
    // The way the door faces: a quarter turn anticlockwise from the state.
    let facing = (quarters(string(lower, "minecraft:cardinal_direction").unwrap_or("east")) + 3) % 4;
    let open = flag(lower, "open_bit");
    let right = flag(upper_half, "door_hinge_bit");
    // Facing north: closed on the south edge; open swings to the hinge side.
    let b = match (open, right) {
        (false, _) => Aabb::new(0, 0, 13, 16, 16, 16),
        (true, false) => Aabb::new(0, 0, 0, 3, 16, 16),
        (true, true) => Aabb::new(13, 0, 0, 16, 16, 16),
    };
    let slot = if upper { slot::NORTH } else { slot::UP };
    vec![b.rotate_y(facing).with_tex(slot).mirrored(right != open)]
}

/// Trapdoors: open, the panel stands on the west, east, north or south
/// edge for `direction` 0..3 (measured on BDS 1.26.71 by dropping armor
/// stands onto them).
fn trapdoor(s: &BlockState) -> Vec<Aabb> {
    let q = [1, 3, 2, 0][int(s, "direction").unwrap_or(0).clamp(0, 3) as usize];
    let b = if flag(s, "open_bit") {
        Aabb::new(0, 0, 13, 16, 16, 16).rotate_y(q)
    } else if flag(s, "upside_down_bit") {
        Aabb::new(0, 13, 0, 16, 16, 16)
    } else {
        Aabb::new(0, 0, 0, 16, 3, 16)
    };
    vec![b]
}

/// Fence gates: posts at both ends, two leaves that swing out toward the
/// facing when open; 3 lower when joined to walls.
fn fence_gate(s: &BlockState) -> Vec<Aabb> {
    let q = quarters(string(s, "minecraft:cardinal_direction").unwrap_or("south"));
    let mut v = vec![Aabb::new(0, 5, 7, 2, 16, 9), Aabb::new(14, 5, 7, 16, 16, 9)];
    if flag(s, "open_bit") {
        for x in [0, 14] {
            v.extend([Aabb::new(x, 6, 1, x + 2, 15, 3), Aabb::new(x, 6, 3, x + 2, 9, 7), Aabb::new(x, 12, 3, x + 2, 15, 7)]);
        }
    } else {
        v.extend([
            Aabb::new(6, 6, 7, 8, 15, 9),
            Aabb::new(8, 6, 7, 10, 15, 9),
            Aabb::new(2, 6, 7, 6, 9, 9),
            Aabb::new(2, 12, 7, 6, 15, 9),
            Aabb::new(10, 6, 7, 14, 9, 9),
            Aabb::new(10, 12, 7, 14, 15, 9),
        ]);
    }
    let low = if flag(s, "in_wall_bit") { 3 } else { 0 };
    v.into_iter().map(|b| b.lower(low).rotate_y(q)).collect()
}

/// Levers: a cobblestone base (the `east` texture slot) and the handle,
/// drawn upright in three steps leaning toward the on or off side.
fn lever(s: &BlockState) -> Vec<Aabb> {
    let dir = string(s, "lever_direction").unwrap_or("up_north_south");
    let on = flag(s, "open_bit");
    // Model on the floor, base long along z, handle leaning north when on.
    let mut v = vec![Aabb::new(5, 0, 4, 11, 3, 12).with_tex(slot::EAST)];
    let lean: [i8; 3] = if on { [0, -1, -2] } else { [0, 1, 2] };
    for (i, d) in lean.iter().enumerate() {
        let z = (7 + d) as u8;
        let y = 3 + 3 * i as u8;
        v.push(Aabb::new(7, y, z, 9, y + 3, z + 2).with_tex(slot::UP).with_uv(7, 6 + 3 * (2 - i as u8), 7, 6).ghost());
    }
    let (face, q) = match dir {
        "up_north_south" => (1, 0),
        "up_east_west" => (1, 1),
        "down_north_south" => (0, 0),
        "down_east_west" => (0, 1),
        "north" => (2, 0),
        "south" => (3, 0),
        "west" => (4, 0),
        "east" => (5, 0),
        _ => (1, 0),
    };
    v.into_iter().map(|b| attached(face, b.rotate_y(q))).collect()
}

/// Cauldron: four walls on legs; the liquid surface at its fill level.
fn cauldron(s: &BlockState) -> Vec<Aabb> {
    use slot::*;
    let wall = |b: Aabb| b.with_slots(NORTH, UP);
    let mut v = vec![
        wall(Aabb::new(0, 3, 0, 2, 16, 16)),
        wall(Aabb::new(14, 3, 0, 16, 16, 16)),
        wall(Aabb::new(2, 3, 0, 14, 16, 2)),
        wall(Aabb::new(2, 3, 14, 14, 16, 16)),
        Aabb::new(2, 3, 2, 14, 4, 14).with_slots(SOUTH, SOUTH),
    ];
    for (x, z) in [(0, 0), (12, 0), (0, 12), (12, 12)] {
        v.push(Aabb::new(x, 0, z, x + 4, 3, z + 4).with_slots(NORTH, DOWN));
    }
    let level = int(s, "fill_level").unwrap_or(0).clamp(0, 6) as u8;
    if level > 0 && string(s, "cauldron_liquid").unwrap_or("water") == "water" {
        let y = 4 + level * 2 - level / 3;
        v.push(Aabb { flags: Aabb::GHOST | Aabb::WATER, ..Aabb::new(2, y, 2, 14, y, 14).with_tex(WEST) });
    }
    v
}

/// Anvils: base, neck and a top long along the facing axis.
fn anvil(s: &BlockState) -> Vec<Aabb> {
    let q = quarters(string(s, "minecraft:cardinal_direction").unwrap_or("south"));
    use slot::*;
    let body = |b: Aabb| b.with_slots(NORTH, NORTH);
    [
        body(Aabb::new(2, 0, 2, 14, 4, 14)),
        body(Aabb::new(4, 4, 3, 12, 5, 13)),
        body(Aabb::new(6, 5, 4, 10, 10, 12)),
        Aabb::new(3, 10, 0, 13, 16, 16).with_slots(NORTH, UP),
    ]
    .into_iter()
    .map(|b| b.rotate_y(q))
    .collect()
}

/// Chorus plant: a core and arms toward its connections.
fn chorus_plant(s: &BlockState) -> Vec<Aabb> {
    let mut v = vec![Aabb::new(4, 4, 4, 12, 12, 12)];
    let c = |d: &str| flag(s, &format!("minecraft:connection_{d}")) || flag(s, &format!("connection_{d}"));
    if c("up") {
        v.push(Aabb::new(4, 12, 4, 12, 16, 12));
    }
    if c("down") {
        v.push(Aabb::new(4, 0, 4, 12, 4, 12));
    }
    for (i, d) in ["north", "east", "south", "west"].iter().enumerate() {
        if c(d) {
            v.push(Aabb::new(4, 4, 0, 12, 12, 4).rotate_y(i as u8));
        }
    }
    v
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
        return boxes(vec![Aabb::new(5, y, 5, 11, y + 7, 11).with_uv(0, 2, 0, 9), Aabb::new(6, y + 7, 6, 10, y + 9, 10).with_uv(1, 0, 1, 10)]);
    }
    if name == "flower_pot" {
        return boxes(vec![Aabb::new(5, 0, 5, 11, 6, 11)]);
    }
    if name.ends_with("candle") {
        let n = int(s, "candles").unwrap_or(0).clamp(0, 3) as usize + 1;
        const SPOTS: [(u8, u8); 4] = [(7, 7), (5, 9), (9, 5), (9, 10)];
        return boxes(SPOTS[..n].iter().map(|&(x, z)| Aabb::new(x, 0, z, x + 2, 6, z + 2).with_uv(0, 8, 0, 6)).collect());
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
    if name == "end_rod" {
        // facing_direction is where the rod points; the base is on the other end.
        let f = int(s, "facing_direction").unwrap_or(1);
        return boxes([Aabb::new(6, 0, 6, 10, 1, 10).with_uv(2, 6, 2, 2), Aabb::new(7, 1, 7, 9, 16, 9).with_uv(0, 0, 2, 0)].into_iter().map(|b| attached(f, b)).collect());
    }
    if name == "lightning_rod" || name.ends_with("_lightning_rod") {
        let f = int(s, "facing_direction").unwrap_or(1);
        return boxes(vec![attached(f, Aabb::new(7, 0, 7, 9, 16, 9))]);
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
    if name.ends_with("_door") && !name.ends_with("trapdoor") {
        return (BlockShape::Door, door(s, s, flag(s, "upper_block_bit")));
    }
    if name.ends_with("trapdoor") {
        return boxes(trapdoor(s));
    }
    if is_fence_gate(s) {
        return boxes(fence_gate(s));
    }
    if name == "lever" {
        return boxes(lever(s));
    }
    if name == "cauldron" {
        return boxes(cauldron(s));
    }
    if name.ends_with("anvil") {
        return boxes(anvil(s));
    }
    if name == "chorus_plant" {
        return boxes(chorus_plant(s));
    }
    if matches!(name, "glow_lichen" | "sculk_vein" | "resin_clump") {
        // multi_face_direction_bits: down, up, north, south, west, east.
        let bits = int(s, "multi_face_direction_bits").unwrap_or(0);
        let faces = [
            Aabb::new(0, 1, 0, 16, 1, 16),
            Aabb::new(0, 15, 0, 16, 15, 16),
            Aabb::new(0, 0, 1, 16, 16, 1),
            Aabb::new(0, 0, 15, 16, 16, 15),
            Aabb::new(1, 0, 0, 1, 16, 16),
            Aabb::new(15, 0, 0, 15, 16, 16),
        ];
        return boxes(faces.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).map(|(_, b)| b.ghost()).collect());
    }
    if name == "end_portal_frame" {
        return boxes(vec![Aabb::new(0, 0, 0, 16, 13, 16)]);
    }
    if name == "composter" {
        use slot::*;
        let mut v = vec![Aabb::new(0, 0, 0, 16, 2, 16).with_slots(NORTH, DOWN)];
        for b in [Aabb::new(0, 2, 0, 2, 16, 16), Aabb::new(14, 2, 0, 16, 16, 16), Aabb::new(2, 2, 0, 14, 16, 2), Aabb::new(2, 2, 14, 14, 16, 16)] {
            v.push(b.with_slots(NORTH, UP));
        }
        return boxes(v);
    }
    if name == "dragon_egg" {
        // A rounded egg from stacked layers.
        let layers = [(6, 15, 16), (5, 14, 15), (4, 13, 14), (3, 11, 13), (2, 8, 11), (1, 3, 8), (2, 1, 3), (3, 0, 1)];
        return boxes(layers.iter().map(|&(a, y0, y1)| Aabb::new(a, y1.min(y0), a, 16 - a, y1.max(y0), 16 - a)).collect());
    }
    let full_block_family = ["_planks", "_block", "_log", "_wood", "_mosaic", "_bricks"].iter().any(|e| name.ends_with(e));
    if !full_block_family && NON_CUBE_FRAGMENTS.iter().any(|f| name.contains(f)) {
        return (BlockShape::Unsupported, vec![]);
    }
    (BlockShape::Cube, vec![])
}

/// Whether a block counts for a column's height (Data3D heightmap):
/// Bedrock skips air and plants (grass, flowers, two-tall plants, flat
/// plants like leaf litter); checked against every column of a BDS world.
pub fn counts_for_height(state: &BlockState) -> bool {
    let (shape, boxes) = model_of(state);
    match shape {
        BlockShape::Air | BlockShape::Cross => false,
        BlockShape::Boxes => !boxes.iter().all(|b| b.is_plane()),
        _ => true,
    }
}

/// Fences connect to fence gates.
pub fn is_fence_gate(state: &BlockState) -> bool {
    let name = state.name().strip_prefix("minecraft:").unwrap_or(state.name());
    name == "fence_gate" || name.ends_with("_fence_gate")
}

/// Blocks you walk through although they are drawn with boxes.
fn passable(name: &str) -> bool {
    (name.contains("torch") && !name.contains("torchflower"))
        || name.ends_with("_button")
        || name.ends_with("pressure_plate")
        || name == "lever"
        || name.ends_with("_rail")
        || name == "rail"
}

/// Solid boxes for collision, in 1/16 block units (may reach above the
/// block: fences, walls and closed fence gates are 1.5 blocks tall to jump
/// over, as in Bedrock). `connect` is [north, east, south, west] for
/// fences, walls and panes.
pub fn collision_of(state: &BlockState, connect: [bool; 4]) -> Vec<Aabb> {
    let name = state.name().strip_prefix("minecraft:").unwrap_or(state.name());
    let (shape, boxes) = model_of(state);
    match shape {
        BlockShape::Cube | BlockShape::CutoutCube | BlockShape::TranslucentCube => vec![Aabb::FULL],
        BlockShape::Fence => {
            let mut v = vec![Aabb::new(6, 0, 6, 10, 24, 10)];
            v.extend(connect.iter().enumerate().filter(|c| *c.1).map(|(i, _)| Aabb::new(6, 0, 0, 10, 24, 6).rotate_y(i as u8)));
            v
        }
        BlockShape::Wall => {
            let mut v = vec![Aabb::new(4, 0, 4, 12, 24, 12)];
            v.extend(connect.iter().enumerate().filter(|c| *c.1).map(|(i, _)| Aabb::new(5, 0, 0, 11, 24, 4).rotate_y(i as u8)));
            v
        }
        BlockShape::Pane => pane_boxes(connect),
        BlockShape::Boxes if is_fence_gate(state) => {
            if flag(state, "open_bit") {
                vec![]
            } else {
                let q = quarters(string(state, "minecraft:cardinal_direction").unwrap_or("south"));
                vec![Aabb::new(0, 0, 6, 16, 24, 10).rotate_y(q)]
            }
        }
        BlockShape::Boxes if passable(name) => vec![],
        BlockShape::Door => boxes.into_iter().map(|b| Aabb::new(b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2])).collect(),
        BlockShape::Boxes => boxes.into_iter().filter(|b| !b.is_plane() && !b.is_ghost()).map(|b| Aabb::new(b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2])).collect(),
        _ => vec![],
    }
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
        assert_eq!(s("minecraft:fence_gate"), BlockShape::Boxes);
        assert_eq!(s("minecraft:spruce_door"), BlockShape::Door);
        assert_eq!(s("minecraft:iron_trapdoor"), BlockShape::Boxes);
        assert_eq!(s("minecraft:standing_sign"), BlockShape::Unsupported);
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

    /// Shapes measured on BDS 1.26.71 (armor stands dropped on each edge).
    #[test]
    fn doors_and_trapdoors_match_the_reference_server() {
        let door = |dir: &str, open: u8, hinge: u8| {
            let lower = st("minecraft:wooden_door", vec![("minecraft:cardinal_direction", StateValue::String(dir.into())), ("open_bit", StateValue::Byte(open)), ("upper_block_bit", StateValue::Byte(0)), ("door_hinge_bit", StateValue::Byte(0))]);
            // The upper half keeps a default direction and the real hinge.
            let upper = st("minecraft:wooden_door", vec![("minecraft:cardinal_direction", StateValue::String("east".into())), ("open_bit", StateValue::Byte(0)), ("upper_block_bit", StateValue::Byte(1)), ("door_hinge_bit", StateValue::Byte(hinge))]);
            let b = door_boxes(&upper, Some(&lower))[0];
            assert_eq!(b, door_boxes(&lower, Some(&upper))[0].with_tex(slot::NORTH).mirrored(b.is_mirrored()), "halves agree");
            (b.min, b.max)
        };
        const E: ([u8; 3], [u8; 3]) = ([13, 0, 0], [16, 16, 16]);
        const S: ([u8; 3], [u8; 3]) = ([0, 0, 13], [16, 16, 16]);
        const W: ([u8; 3], [u8; 3]) = ([0, 0, 0], [3, 16, 16]);
        const N: ([u8; 3], [u8; 3]) = ([0, 0, 0], [16, 16, 3]);
        assert_eq!(door("north", 0, 0), E);
        assert_eq!(door("east", 0, 0), S);
        assert_eq!(door("south", 0, 0), W);
        assert_eq!(door("west", 0, 0), N);
        assert_eq!(door("north", 1, 0), S);
        assert_eq!(door("north", 0, 1), E);
        assert_eq!(door("north", 1, 1), N);
        for (d, edge) in [(0, W), (1, E), (2, N), (3, S)] {
            let t = model_of(&st("minecraft:trapdoor", vec![("direction", StateValue::Int(d)), ("open_bit", StateValue::Byte(1)), ("upside_down_bit", StateValue::Byte(0))])).1[0];
            assert_eq!((t.min, t.max), edge, "trapdoor direction {d}");
        }
        // Fence gates block across their facing axis; anvils lie along it.
        let gate = collision_of(&st("minecraft:fence_gate", vec![("minecraft:cardinal_direction", StateValue::String("north".into())), ("open_bit", StateValue::Byte(0)), ("in_wall_bit", StateValue::Byte(0))]), [false; 4]);
        assert_eq!((gate[0].min, gate[0].max), ([0, 0, 6], [16, 24, 10]));
        let anvil = model_of(&st("minecraft:anvil", vec![("minecraft:cardinal_direction", StateValue::String("north".into()))])).1;
        assert_eq!((anvil[3].min[2], anvil[3].max[2]), (0, 16));
    }

    #[test]
    fn attached_boxes_map_back_to_the_model() {
        let b = Aabb::new(7, 1, 6, 9, 16, 10);
        for f in 0..6 {
            let a = attached(f, b);
            let (p, q) = (a.model_point(a.min), a.model_point(a.max));
            let back = Aabb::new(p[0].min(q[0]), p[1].min(q[1]), p[2].min(q[2]), p[0].max(q[0]), p[1].max(q[1]), p[2].max(q[2]));
            assert_eq!((back.min, back.max), (b.min, b.max), "facing {f}");
        }
    }

    #[test]
    fn rotation() {
        let b = Aabb::new(7, 0, 0, 9, 16, 6); // north arm
        assert_eq!(b.rotate_y(1), Aabb::new(10, 0, 7, 16, 16, 9), "east arm");
        assert_eq!(b.rotate_y(2), Aabb::new(7, 0, 10, 9, 16, 16), "south arm");
        assert_eq!(b.rotate_y(3), Aabb::new(0, 0, 7, 6, 16, 9), "west arm");
    }
}
