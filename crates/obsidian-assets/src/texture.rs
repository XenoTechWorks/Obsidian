//! Block textures as layers of one 2D array texture.
//!
//! [`TextureSet`] resolves a block name to six face layers. With a resource
//! pack it follows `blocks.json` -> `terrain_texture.json` -> image file. A
//! face it cannot resolve (or every face, without a pack) gets a generated
//! "missing texture" checkerboard tinted per block name, so blocks stay
//! distinguishable and nothing pretends to be the real art.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::blocks_json::{BlocksJson, FaceKeys};
use crate::terrain::TerrainTextures;
use crate::{ResourcePack, Result};

/// Edge length of every layer.
pub const TEXTURE_SIZE: u32 = 16;
const LAYER_BYTES: usize = (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    /// +Y
    Up,
    /// -Y
    Down,
    /// -Z
    North,
    /// +Z
    South,
    /// +X
    East,
    /// -X
    West,
}

impl Face {
    pub const ALL: [Face; 6] = [Face::Up, Face::Down, Face::North, Face::South, Face::East, Face::West];

    pub fn index(self) -> usize {
        self as usize
    }
}

/// Per-face array layers, plus which faces take the biome colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockTextures {
    pub layers: [u16; 6],
    /// Bit per [`Face`]: multiply by the biome tint.
    pub tint_mask: u8,
    /// RGB tint applied to masked faces.
    pub tint: [u8; 3],
}

impl BlockTextures {
    pub fn layer(&self, face: Face) -> u16 {
        self.layers[face.index()]
    }

    pub fn tinted(&self, face: Face) -> bool {
        self.tint_mask & (1 << face.index()) != 0
    }
}

/// RGBA8 layers, all `TEXTURE_SIZE` square.
#[derive(Clone, Debug, Default)]
pub struct TextureArray {
    pub layers: Vec<[u8; LAYER_BYTES]>,
}

impl TextureArray {
    pub fn size(&self) -> u32 {
        TEXTURE_SIZE
    }

    /// All layers back to back, ready for upload.
    pub fn bytes(&self) -> Vec<u8> {
        self.layers.iter().flat_map(|l| l.iter().copied()).collect()
    }
}

struct PackData {
    pack: ResourcePack,
    blocks: BlocksJson,
    terrain: TerrainTextures,
}

struct State {
    array: TextureArray,
    /// Image path (or `missing:<name>`) -> layer.
    by_path: HashMap<String, u16>,
    by_block: HashMap<String, BlockTextures>,
    /// Bumped whenever a layer is added, so the renderer knows to re-upload.
    generation: u64,
    stats: Stats,
}

/// How many faces were resolved from the pack versus placeholders.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub blocks: usize,
    pub textured_faces: usize,
    pub placeholder_faces: usize,
}

/// Resolves block textures, loading images lazily as blocks are first seen.
pub struct TextureSet {
    pack: Option<PackData>,
    state: Mutex<State>,
}

impl TextureSet {
    /// Texture set without a pack: every block gets a placeholder.
    pub fn placeholders() -> Self {
        Self::with_pack_data(None)
    }

    /// Texture set reading from a resource pack. A pack without
    /// `textures/terrain_texture.json` (the dedicated server's) still works
    /// but every face falls back to a placeholder.
    pub fn from_pack(pack: ResourcePack) -> Result<Self> {
        let blocks = pack.read_json("blocks.json")?.map(|v| BlocksJson::from_value(&v)).unwrap_or_default();
        let terrain = pack.read_json("textures/terrain_texture.json")?.map(|v| TerrainTextures::from_value(&v)).unwrap_or_default();
        tracing::info!(
            pack = %pack.root().display(),
            blocks = blocks.blocks.len(),
            textures = terrain.entries.len(),
            "loaded resource pack definitions"
        );
        if terrain.entries.is_empty() {
            tracing::warn!("pack has no terrain_texture.json (the dedicated server ships none); using placeholder textures");
        }
        Ok(Self::with_pack_data(Some(PackData { pack, blocks, terrain })))
    }

    fn with_pack_data(pack: Option<PackData>) -> Self {
        let mut state = State { array: TextureArray::default(), by_path: HashMap::new(), by_block: HashMap::new(), generation: 0, stats: Stats::default() };
        // Layer 0: generic missing texture.
        state.array.layers.push(missing_texture("obsidian:missing"));
        state.by_path.insert("missing:obsidian:missing".into(), 0);
        Self { pack, state: Mutex::new(state) }
    }

    pub fn has_pack_textures(&self) -> bool {
        self.pack.as_ref().is_some_and(|p| !p.terrain.entries.is_empty())
    }

    pub fn stats(&self) -> Stats {
        self.state.lock().unwrap().stats
    }

    /// Current layer count and generation (changes when layers are added).
    pub fn generation(&self) -> (u64, usize) {
        let s = self.state.lock().unwrap();
        (s.generation, s.array.layers.len())
    }

    /// A copy of the current array.
    pub fn snapshot(&self) -> TextureArray {
        self.state.lock().unwrap().array.clone()
    }

    /// Textures for a block, by namespaced name (`minecraft:stone`).
    pub fn block(&self, name: &str) -> BlockTextures {
        if let Some(t) = self.state.lock().unwrap().by_block.get(name) {
            return *t;
        }
        let short = name.strip_prefix("minecraft:").unwrap_or(name);
        let resolved = self.pack.as_ref().and_then(|p| {
            let (keys, variant) = match p.blocks.blocks.get(short) {
                Some(k) => (k, 0),
                None => {
                    let (legacy, variant) = legacy_alias(short)?;
                    (p.blocks.blocks.get(legacy)?, variant)
                }
            };
            Some((keys.clone(), variant))
        });

        let mut state = self.state.lock().unwrap();
        let mut layers = [0u16; 6];
        let mut placeholder = None;
        let mut real_mask = 0u8;
        for face in Face::ALL {
            let path = resolved.as_ref().and_then(|(keys, variant)| {
                let key = face_key(keys, face);
                self.pack.as_ref()?.terrain.path(key, *variant).map(str::to_string)
            });
            let layer = path.and_then(|p| self.image_layer(&mut state, &p));
            layers[face.index()] = match layer {
                Some(l) => {
                    real_mask |= 1 << face.index();
                    state.stats.textured_faces += 1;
                    l
                }
                None => {
                    state.stats.placeholder_faces += 1;
                    *placeholder.get_or_insert_with(|| placeholder_layer(&mut state, name))
                }
            };
        }
        // Only real textures are tinted; placeholders already carry a colour.
        let (tint_mask, tint) = default_tint(short);
        let tint_mask = tint_mask & real_mask;
        let t = BlockTextures { layers, tint_mask, tint };
        state.stats.blocks += 1;
        state.by_block.insert(name.to_string(), t);
        t
    }

    fn image_layer(&self, state: &mut State, path: &str) -> Option<u16> {
        if let Some(&l) = state.by_path.get(path) {
            return Some(l);
        }
        let pack = &self.pack.as_ref()?.pack;
        let mut found = None;
        for ext in ["png", "tga"] {
            match pack.read(&format!("{path}.{ext}")) {
                Ok(Some(bytes)) => {
                    found = Some((bytes, ext));
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!("{e}");
                    return None;
                }
            }
        }
        let (bytes, ext) = found?;
        let format = if ext == "png" { image::ImageFormat::Png } else { image::ImageFormat::Tga };
        let img = match image::load_from_memory_with_format(&bytes, format) {
            Ok(i) => i.into_rgba8(),
            Err(e) => {
                tracing::warn!(path, "cannot decode texture: {e}");
                return None;
            }
        };
        // Animated textures are vertical strips of square frames: use frame 0.
        let w = img.width();
        let frame = image::imageops::crop_imm(&img, 0, 0, w, w.min(img.height())).to_image();
        let frame = if frame.width() == TEXTURE_SIZE && frame.height() == TEXTURE_SIZE {
            frame
        } else {
            image::imageops::resize(&frame, TEXTURE_SIZE, TEXTURE_SIZE, image::imageops::FilterType::Nearest)
        };
        let mut layer = [0u8; LAYER_BYTES];
        layer.copy_from_slice(frame.as_raw());
        let l = push_layer(state, layer);
        state.by_path.insert(path.to_string(), l);
        Some(l)
    }
}

fn push_layer(state: &mut State, layer: [u8; LAYER_BYTES]) -> u16 {
    let l = u16::try_from(state.array.layers.len()).expect("more than 65535 texture layers");
    state.array.layers.push(layer);
    state.generation += 1;
    l
}

fn placeholder_layer(state: &mut State, name: &str) -> u16 {
    let key = format!("missing:{name}");
    if let Some(&l) = state.by_path.get(&key) {
        return l;
    }
    let l = push_layer(state, missing_texture(name));
    state.by_path.insert(key, l);
    l
}

fn face_key(keys: &FaceKeys, face: Face) -> &str {
    match face {
        Face::Up => &keys.up,
        Face::Down => &keys.down,
        Face::North => &keys.north,
        Face::South => &keys.south,
        Face::East => &keys.east,
        Face::West => &keys.west,
    }
}

fn fnv1a(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Checkerboard in a hue derived from the block name, with a dark border.
fn missing_texture(name: &str) -> [u8; LAYER_BYTES] {
    let h = fnv1a(name);
    let hue = (h % 360) as f32;
    let rgb = |l: f32| hsl_to_rgb(hue, 0.55, l);
    let (light, dark, edge) = (rgb(0.62), rgb(0.45), rgb(0.25));
    let mut out = [0u8; LAYER_BYTES];
    for y in 0..TEXTURE_SIZE {
        for x in 0..TEXTURE_SIZE {
            let c = if x == 0 || y == 0 || x == TEXTURE_SIZE - 1 || y == TEXTURE_SIZE - 1 {
                edge
            } else if ((x / 4) + (y / 4)) % 2 == 0 {
                light
            } else {
                dark
            };
            let i = ((y * TEXTURE_SIZE + x) * 4) as usize;
            out[i..i + 3].copy_from_slice(&c);
            out[i + 3] = 255;
        }
    }
    out
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    [((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8]
}

/// Biome tint for blocks whose textures are greyscale. Biomes are not loaded
/// yet, so this uses Bedrock's plains colours for every location.
fn default_tint(short: &str) -> (u8, [u8; 3]) {
    const ALL: u8 = 0b11_1111;
    const GRASS: [u8; 3] = [0x91, 0xbd, 0x59];
    const FOLIAGE: [u8; 3] = [0x77, 0xab, 0x2f];
    const WATER: [u8; 3] = [0x44, 0xaf, 0xf5];
    match short {
        "grass_block" | "grass" => (1 << Face::Up.index(), GRASS),
        "short_grass" | "tall_grass" | "tallgrass" | "fern" | "large_fern" | "double_plant" => (ALL, GRASS),
        "water" | "flowing_water" => (ALL, WATER),
        "vine" => (ALL, FOLIAGE),
        s if s.ends_with("leaves") && !matches!(s, "cherry_leaves" | "azalea_leaves" | "azalea_leaves_flowered" | "pale_oak_leaves" | "spruce_leaves" | "birch_leaves") => (ALL, FOLIAGE),
        "spruce_leaves" => (ALL, [0x61, 0x99, 0x61]),
        "birch_leaves" => (ALL, [0x80, 0xa7, 0x55]),
        _ => (0, [255; 3]),
    }
}

/// Modern identifiers whose `blocks.json` entry still uses the pre-flattening
/// name, with the variant index into `terrain_texture.json` arrays.
fn legacy_alias(short: &str) -> Option<(&'static str, usize)> {
    const WOOD4: [&str; 4] = ["oak", "spruce", "birch", "jungle"];
    const WOOD6: [&str; 6] = ["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"];
    const COLORS: [&str; 16] = [
        "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black",
    ];
    const STONE: [&str; 7] = ["stone", "granite", "polished_granite", "diorite", "polished_diorite", "andesite", "polished_andesite"];
    const RED_FLOWER: [&str; 11] = [
        "poppy", "blue_orchid", "allium", "azure_bluet", "red_tulip", "orange_tulip", "white_tulip", "pink_tulip", "oxeye_daisy", "cornflower", "lily_of_the_valley",
    ];
    let idx = |list: &[&str], s: &str| list.iter().position(|w| *w == s);
    if short == "grass_block" {
        return Some(("grass", 0));
    }
    if short == "short_grass" {
        return Some(("tallgrass", 0));
    }
    if short == "dandelion" {
        return Some(("yellow_flower", 0));
    }
    if short == "red_sand" {
        return Some(("sand", 1));
    }
    if let Some(i) = idx(&STONE[1..], short) {
        return Some(("stone", i + 1));
    }
    if let Some(i) = idx(&RED_FLOWER, short) {
        return Some(("red_flower", i));
    }
    if let Some(w) = short.strip_suffix("_log") {
        return match w {
            "acacia" => Some(("log2", 0)),
            "dark_oak" => Some(("log2", 1)),
            w => idx(&WOOD4, w).map(|i| ("log", i)),
        };
    }
    if let Some(w) = short.strip_suffix("_leaves") {
        return match w {
            "acacia" => Some(("leaves2", 0)),
            "dark_oak" => Some(("leaves2", 1)),
            w => idx(&WOOD4, w).map(|i| ("leaves", i)),
        };
    }
    if let Some(w) = short.strip_suffix("_planks") {
        return idx(&WOOD6, w).map(|i| ("planks", i));
    }
    if let Some(c) = short.strip_suffix("_wool") {
        return idx(&COLORS, c).map(|i| ("wool", i));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_stable_per_name() {
        let t = TextureSet::placeholders();
        let a = t.block("minecraft:stone");
        let b = t.block("minecraft:dirt");
        assert_eq!(a, t.block("minecraft:stone"));
        assert_ne!(a.layers[0], b.layers[0]);
        assert!(a.layers.iter().all(|&l| l == a.layers[0]));
        assert_eq!(t.snapshot().layers.len(), 3);
        assert_eq!(a.tint_mask, 0, "placeholders are not tinted");
    }

    #[test]
    fn aliases() {
        assert_eq!(legacy_alias("spruce_log"), Some(("log", 1)));
        assert_eq!(legacy_alias("dark_oak_leaves"), Some(("leaves2", 1)));
        assert_eq!(legacy_alias("light_blue_wool"), Some(("wool", 3)));
        assert_eq!(legacy_alias("andesite"), Some(("stone", 5)));
        assert_eq!(legacy_alias("cherry_log"), None);
    }

    #[test]
    fn resolves_through_a_pack_on_disk() {
        let dir = std::env::temp_dir().join(format!("obsidian-assets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("textures/blocks")).unwrap();
        std::fs::write(dir.join("manifest.json"), "{}").unwrap();
        std::fs::write(dir.join("blocks.json"), r#"{"grass": {"textures": {"up": "grass_top", "down": "dirt", "side": "grass_side"}}, // comment
            }"#).unwrap();
        std::fs::write(dir.join("textures/terrain_texture.json"), r#"{"texture_data": {
            "grass_top": {"textures": "textures/blocks/grass_top"},
            "grass_side": {"textures": "textures/blocks/grass_side"}}}"#).unwrap();
        let red = image::RgbaImage::from_pixel(16, 32, image::Rgba([200, 10, 10, 255]));
        red.save(dir.join("textures/blocks/grass_top.png")).unwrap();
        let blue = image::RgbaImage::from_pixel(32, 32, image::Rgba([10, 10, 200, 255]));
        blue.save(dir.join("textures/blocks/grass_side.png")).unwrap();

        let set = TextureSet::from_pack(ResourcePack::open(&dir).unwrap()).unwrap();
        let t = set.block("minecraft:grass_block");
        let arr = set.snapshot();
        assert_eq!(&arr.layers[t.layer(Face::Up) as usize][0..4], &[200, 10, 10, 255]);
        assert_eq!(&arr.layers[t.layer(Face::North) as usize][0..4], &[10, 10, 200, 255]);
        // "dirt" has no terrain entry -> placeholder for the bottom face.
        assert_ne!(t.layer(Face::Down), t.layer(Face::Up));
        assert!(t.tinted(Face::Up) && !t.tinted(Face::North));
        assert_eq!(set.stats().placeholder_faces, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Opens the dedicated server's vanilla pack (definitions, no images).
    #[test]
    fn opens_dedicated_server_pack_if_available() {
        let Ok(dir) = std::env::var("OBSIDIAN_TEST_BDS") else { return };
        let path = ResourcePack::find_vanilla(dir).expect("vanilla pack");
        let pack = ResourcePack::open(&path).unwrap();
        assert!(pack.read("texts/languages.json").unwrap().is_some(), "archived file");
        let set = TextureSet::from_pack(pack).unwrap();
        assert!(!set.has_pack_textures());
        let _ = set.block("minecraft:stone");
    }
}
