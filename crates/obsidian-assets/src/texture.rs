//! Block textures as layers of one 2D array texture.
//!
//! [`TextureSet`] resolves a block name to six face layers by following the
//! game's own data through a [`PackStack`]: merged `blocks.json` ->
//! merged `terrain_texture.json` (with variant selection) -> image file
//! (PNG or TGA, loose or archived). Each layer is analysed once: its alpha
//! decides the block's [`Material`] (opaque, alpha-tested or blended), so
//! transparency follows the actual art instead of a hand-written list.
//!
//! A face that cannot be resolved gets a generated "missing texture"
//! checkerboard in a hue derived from the block name, and is counted in
//! [`Stats`], so gaps are visible rather than hidden.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use crate::blocks_json::{BlocksJson, FaceKeys};
use crate::stack::PackStack;
use crate::terrain::{TerrainTextures, TextureRef};
use crate::{ResourcePack, Result};

/// Edge length of every layer.
pub const TEXTURE_SIZE: u32 = 16;
const LAYER_BYTES: usize = (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize;
/// A plain white layer, for untextured shapes (HUD).
pub const WHITE_LAYER: u16 = 1;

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

/// Which colour a tinted face takes. Biome-dependent kinds are resolved by
/// the mesher from the biome at the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TintKind {
    None,
    Grass,
    Foliage,
    /// Birch leaves (`textures/colormap/birch.png`).
    Birch,
    /// Spruce leaves (`textures/colormap/evergreen.png`).
    Evergreen,
    /// Leaf litter (`textures/colormap/dry_foliage.png`).
    DryFoliage,
    Water,
}

/// How a block's pixels combine with what is behind them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Material {
    Opaque,
    /// Alpha-tested: pixels are fully on or off (leaves, flowers, glass).
    Cutout,
    /// Alpha-blended (ice, stained glass, water).
    Blend,
}

/// Per-face array layers and how they are coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockTextures {
    pub layers: [u16; 6],
    /// Bit per [`Face`]: multiply by the tint colour.
    pub tint_mask: u8,
    /// Bit per [`Face`]: the layer's alpha is an overlay mask; tint only
    /// where alpha is low, and draw the face opaque.
    pub overlay_mask: u8,
    pub tint: TintKind,
    pub material: Material,
    /// True if any face fell back to a placeholder.
    pub placeholder: bool,
}

impl BlockTextures {
    pub fn layer(&self, face: Face) -> u16 {
        self.layers[face.index()]
    }

    pub fn tinted(&self, face: Face) -> bool {
        self.tint_mask & (1 << face.index()) != 0
    }

    pub fn overlay(&self, face: Face) -> bool {
        self.overlay_mask & (1 << face.index()) != 0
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

/// Alpha analysis of one layer.
#[derive(Clone, Copy, Debug, Default)]
struct LayerInfo {
    /// Some pixels are (nearly) fully transparent.
    transparent: bool,
    /// Enough pixels are partially transparent to need blending.
    translucent: bool,
}

fn analyse(layer: &[u8; LAYER_BYTES]) -> LayerInfo {
    let mut clear = 0;
    let mut partial = 0;
    for px in layer.chunks_exact(4) {
        match px[3] {
            0..=15 => clear += 1,
            16..=239 => partial += 1,
            _ => {}
        }
    }
    LayerInfo { transparent: clear > 0, translucent: partial > 4 }
}

struct PackData {
    stack: PackStack,
    blocks: BlocksJson,
    terrain: TerrainTextures,
}

struct State {
    array: TextureArray,
    infos: Vec<LayerInfo>,
    /// Image path (or `missing:<name>`) -> layer.
    by_path: HashMap<String, u16>,
    by_block: HashMap<String, BlockTextures>,
    unresolved: BTreeSet<String>,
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
    /// Texture set without assets: every block gets a placeholder.
    pub fn placeholders() -> Self {
        Self::with_pack_data(None)
    }

    /// Texture set reading a single pack folder.
    pub fn from_pack(pack: ResourcePack) -> Result<Self> {
        Self::from_stack(PackStack::new(vec![pack]))
    }

    /// Texture set reading a pack stack (see [`crate::Installation`]).
    pub fn from_stack(stack: PackStack) -> Result<Self> {
        let blocks = BlocksJson::from_map(&stack.merged_entries("blocks.json", None)?);
        let terrain = TerrainTextures::from_map(&stack.merged_object("textures/terrain_texture.json", Some("texture_data"))?);
        tracing::info!(blocks = blocks.blocks.len(), textures = terrain.entries.len(), "loaded block texture definitions");
        if terrain.entries.is_empty() {
            tracing::warn!("no terrain_texture.json in the pack stack (the dedicated server ships none); using placeholder textures");
        }
        Ok(Self::with_pack_data(Some(PackData { stack, blocks, terrain })))
    }

    fn with_pack_data(pack: Option<PackData>) -> Self {
        let mut state = State {
            array: TextureArray::default(),
            infos: Vec::new(),
            by_path: HashMap::new(),
            by_block: HashMap::new(),
            unresolved: BTreeSet::new(),
            generation: 0,
            stats: Stats::default(),
        };
        push_layer(&mut state, missing_texture("obsidian:missing"));
        state.by_path.insert("missing:obsidian:missing".into(), 0);
        push_layer(&mut state, [255u8; LAYER_BYTES]);
        Self { pack, state: Mutex::new(state) }
    }

    pub fn has_pack_textures(&self) -> bool {
        self.pack.as_ref().is_some_and(|p| !p.terrain.entries.is_empty())
    }

    /// Short names defined in the merged `blocks.json`.
    pub fn defined_blocks(&self) -> Vec<String> {
        let mut v: Vec<String> = self.pack.as_ref().map(|p| p.blocks.blocks.keys().cloned().collect()).unwrap_or_default();
        v.sort();
        v
    }

    pub fn stats(&self) -> Stats {
        self.state.lock().unwrap().stats
    }

    /// Block names that could not be fully resolved so far.
    pub fn unresolved(&self) -> Vec<String> {
        self.state.lock().unwrap().unresolved.iter().cloned().collect()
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

    /// Reads any image from the pack stack (`textures/colormap/grass`, ...)
    /// without adding it to the array. Tries `.png` then `.tga`.
    pub fn read_image(&self, path: &str) -> Option<image::RgbaImage> {
        read_image(&self.pack.as_ref()?.stack, path)
    }

    /// Textures for a block, by namespaced name (`minecraft:stone`).
    pub fn block(&self, name: &str) -> BlockTextures {
        if let Some(t) = self.state.lock().unwrap().by_block.get(name) {
            return *t;
        }
        let short = name.strip_prefix("minecraft:").unwrap_or(name);
        let resolved: Option<(FaceKeys, usize)> = self.pack.as_ref().and_then(|p| {
            if let Some(k) = p.blocks.blocks.get(short) {
                return Some((k.clone(), engine_variant(short)));
            }
            let (legacy, variant) = legacy_alias(short)?;
            Some((p.blocks.blocks.get(legacy)?.clone(), variant))
        });

        let mut state = self.state.lock().unwrap();
        let mut layers = [0u16; 6];
        let mut placeholder = None;
        let mut real_mask = 0u8;
        let mut overlay_mask = 0u8;
        let mut material = Material::Opaque;
        for face in Face::ALL {
            let tex: Option<TextureRef> = resolved.as_ref().and_then(|(keys, variant)| self.pack.as_ref()?.terrain.get(face_key(keys, face), *variant).cloned());
            let layer = tex.as_ref().and_then(|t| self.image_layer(&mut state, &t.path, t.overlay_color.is_some()));
            layers[face.index()] = match layer {
                Some(l) => {
                    real_mask |= 1 << face.index();
                    state.stats.textured_faces += 1;
                    if tex.as_ref().is_some_and(|t| t.overlay_color.is_some()) {
                        overlay_mask |= 1 << face.index();
                    } else {
                        let info = state.infos[l as usize];
                        let m = if info.translucent {
                            Material::Blend
                        } else if info.transparent {
                            Material::Cutout
                        } else {
                            Material::Opaque
                        };
                        material = material.max(m);
                    }
                    l
                }
                None => {
                    state.stats.placeholder_faces += 1;
                    *placeholder.get_or_insert_with(|| placeholder_layer(&mut state, name))
                }
            };
        }
        if placeholder.is_some() {
            state.unresolved.insert(name.to_string());
            tracing::debug!(block = name, "no texture in the pack stack; using a placeholder");
        }
        // Placeholders already carry a colour, so only real faces are tinted.
        let (tint, tint_faces) = tint_of(short);
        let t = BlockTextures {
            layers,
            tint_mask: tint_faces & real_mask,
            overlay_mask: overlay_mask & tint_faces,
            tint,
            material,
            placeholder: placeholder.is_some(),
        };
        state.stats.blocks += 1;
        state.by_block.insert(name.to_string(), t);
        t
    }

    fn image_layer(&self, state: &mut State, path: &str, overlay: bool) -> Option<u16> {
        let key = if overlay { format!("overlay:{path}") } else { path.to_string() };
        if let Some(&l) = state.by_path.get(&key) {
            return Some(l);
        }
        let img = read_image(&self.pack.as_ref()?.stack, path)?;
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
        // An overlay's clear pixels are visible (the dirt under grass);
        // elsewhere their colour only leaks into mip levels, so fill it in.
        if !overlay {
            bleed_transparent(&mut layer);
        }
        let l = push_layer(state, layer);
        state.by_path.insert(key, l);
        Some(l)
    }
}

fn read_image(stack: &PackStack, path: &str) -> Option<image::RgbaImage> {
    for (ext, format) in [("png", image::ImageFormat::Png), ("tga", image::ImageFormat::Tga)] {
        match stack.read(&format!("{path}.{ext}")) {
            Ok(Some(bytes)) => {
                return match image::load_from_memory_with_format(&bytes, format) {
                    Ok(i) => Some(i.into_rgba8()),
                    Err(e) => {
                        tracing::warn!(path, "cannot decode texture: {e}");
                        None
                    }
                };
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("{e}");
                return None;
            }
        }
    }
    None
}

/// Gives fully transparent pixels the colour of nearby opaque ones (or the
/// average opaque colour), so filtered mip levels do not fade toward
/// whatever RGB the image stored under alpha 0. Alpha is unchanged.
fn bleed_transparent(layer: &mut [u8; LAYER_BYTES]) {
    let n = TEXTURE_SIZE as i32;
    let opaque = |l: &[u8; LAYER_BYTES], i: usize| l[i * 4 + 3] >= 16;
    let (mut sum, mut count) = ([0u32; 3], 0u32);
    for i in 0..(n * n) as usize {
        if opaque(layer, i) {
            for c in 0..3 {
                sum[c] += u32::from(layer[i * 4 + c]);
            }
            count += 1;
        }
    }
    if count == 0 || count == (n * n) as u32 {
        return;
    }
    let avg = sum.map(|s| (s / count) as u8);
    let src = *layer;
    for y in 0..n {
        for x in 0..n {
            let i = (y * n + x) as usize;
            if opaque(&src, i) {
                continue;
            }
            let (mut s, mut k) = ([0u32; 3], 0u32);
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                if (0..n).contains(&nx) && (0..n).contains(&ny) {
                    let j = (ny * n + nx) as usize;
                    if opaque(&src, j) {
                        for c in 0..3 {
                            s[c] += u32::from(src[j * 4 + c]);
                        }
                        k += 1;
                    }
                }
            }
            let rgb = if k > 0 { s.map(|v| (v / k) as u8) } else { avg };
            layer[i * 4..i * 4 + 3].copy_from_slice(&rgb);
        }
    }
}

fn push_layer(state: &mut State, layer: [u8; LAYER_BYTES]) -> u16 {
    let l = u16::try_from(state.array.layers.len()).expect("more than 65535 texture layers");
    state.infos.push(analyse(&layer));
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

/// Which blocks take a biome colour, and on which faces. Bedrock decides
/// this in engine code (no pack file says "tint this block"), so Obsidian
/// keeps its own list; the colours themselves come from the game's colormaps
/// and biome definitions.
fn tint_of(short: &str) -> (TintKind, u8) {
    const ALL: u8 = 0b11_1111;
    const SIDES: u8 = 0b11_1100;
    match short {
        // Top fully tinted; sides carry an overlay mask (see `overlay_mask`).
        "grass_block" | "grass" => (TintKind::Grass, (1 << Face::Up.index()) | SIDES),
        "short_grass" | "tall_grass" | "tallgrass" | "fern" | "large_fern" | "double_plant" | "reeds" | "sugar_cane" => (TintKind::Grass, ALL),
        "water" | "flowing_water" => (TintKind::Water, ALL),
        "vine" | "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves" | "mangrove_leaves" | "leaves" | "leaves2" => (TintKind::Foliage, ALL),
        "birch_leaves" => (TintKind::Birch, ALL),
        "spruce_leaves" => (TintKind::Evergreen, ALL),
        "leaf_litter" => (TintKind::DryFoliage, ALL),
        _ => (TintKind::None, 0),
    }
}

/// Modern identifiers that no `blocks.json` in the stack defines, mapped to
/// the legacy entry the game uses for them (with the variant index into
/// `terrain_texture.json` arrays). Checked only after an exact lookup fails,
/// so newer packs that add the modern name take precedence automatically.
/// Blocks listed in blocks.json under a shared multi-texture key whose
/// variant the game picks itself: the pre-1.20 doors all name `door_upper`
/// / `door_lower` (oak, spruce, birch, jungle, acacia, dark oak, iron).
fn engine_variant(short: &str) -> usize {
    const DOORS: [&str; 7] = ["wooden_door", "spruce_door", "birch_door", "jungle_door", "acacia_door", "dark_oak_door", "iron_door"];
    DOORS.iter().position(|d| *d == short).unwrap_or(0)
}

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
    match short {
        "grass_block" => return Some(("grass", 0)),
        "short_grass" => return Some(("tallgrass", 0)),
        "dandelion" => return Some(("yellow_flower", 0)),
        "red_sand" => return Some(("sand", 1)),
        // Renamed in 1.21.110 when copper chains were added.
        "iron_chain" => return Some(("chain", 0)),
        _ => {}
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
        assert_eq!(t.snapshot().layers.len(), 4);
        assert_eq!(a.tint_mask, 0, "placeholders are not tinted");
        assert!(a.placeholder);
    }

    #[test]
    fn aliases() {
        assert_eq!(legacy_alias("spruce_log"), Some(("log", 1)));
        assert_eq!(legacy_alias("dark_oak_leaves"), Some(("leaves2", 1)));
        assert_eq!(legacy_alias("light_blue_wool"), Some(("wool", 3)));
        assert_eq!(legacy_alias("andesite"), Some(("stone", 5)));
        assert_eq!(legacy_alias("cherry_log"), None);
    }

    fn write_png(path: &std::path::Path, w: u32, h: u32, px: [u8; 4]) {
        image::RgbaImage::from_pixel(w, h, image::Rgba(px)).save(path).unwrap();
    }

    #[test]
    fn resolves_through_a_pack_on_disk() {
        let dir = std::env::temp_dir().join(format!("obsidian-assets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("textures/blocks")).unwrap();
        std::fs::write(dir.join("manifest.json"), "{}").unwrap();
        std::fs::write(
            dir.join("blocks.json"),
            r#"{"grass": {"textures": {"up": "grass_top", "down": "dirt", "side": "grass_side"}}, // comment
            "glass": {"textures": "glass"}, "ice": {"textures": "ice"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("textures/terrain_texture.json"),
            r##"{"texture_data": {
            "grass_top": {"textures": "textures/blocks/grass_top"},
            "grass_side": {"textures": [{"path": "textures/blocks/grass_side", "overlay_color": "#79c05a"}]},
            "glass": {"textures": "textures/blocks/glass"},
            "ice": {"textures": "textures/blocks/ice"}}}"##,
        )
        .unwrap();
        write_png(&dir.join("textures/blocks/grass_top.png"), 16, 32, [200, 10, 10, 255]);
        write_png(&dir.join("textures/blocks/grass_side.png"), 32, 32, [10, 10, 200, 0]);
        let mut glass = image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 255, 255, 0]));
        glass.put_pixel(0, 0, image::Rgba([255, 255, 255, 255]));
        glass.save(dir.join("textures/blocks/glass.png")).unwrap();
        write_png(&dir.join("textures/blocks/ice.png"), 16, 16, [150, 150, 255, 160]);

        let set = TextureSet::from_pack(ResourcePack::open(&dir).unwrap()).unwrap();
        let t = set.block("minecraft:grass_block");
        let arr = set.snapshot();
        assert_eq!(&arr.layers[t.layer(Face::Up) as usize][0..4], &[200, 10, 10, 255]);
        assert_eq!(&arr.layers[t.layer(Face::North) as usize][0..4], &[10, 10, 200, 0], "overlay keeps colour under alpha 0");
        let g = set.block("minecraft:glass");
        assert_eq!(&set.snapshot().layers[g.layer(Face::Up) as usize][4..8], &[255, 255, 255, 0], "bled from the opaque pixel, alpha kept");
        assert_ne!(t.layer(Face::Down), t.layer(Face::Up), "dirt is unresolved -> placeholder");
        assert!(t.tinted(Face::Up) && t.overlay(Face::North) && !t.overlay(Face::Up));
        assert_eq!(t.material, Material::Opaque, "overlay alpha does not make grass transparent");
        assert_eq!(set.block("minecraft:glass").material, Material::Cutout);
        assert_eq!(set.block("minecraft:ice").material, Material::Blend);
        assert_eq!(set.unresolved(), ["minecraft:grass_block"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
