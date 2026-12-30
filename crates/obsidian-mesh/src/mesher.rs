use std::sync::Arc;

use obsidian_assets::biome::BiomeTable;
use obsidian_assets::{BlockTextures, Face, Material, TextureSet, TintKind};
use obsidian_core::LocalPos;
use obsidian_world::shape::{self, Aabb};
use obsidian_world::{BlockId, BlockRegistry, BlockShape, ChunkColumn, StateValue};

use crate::light::{self, LightVolume, O, R, idx};
use crate::vertex::NORMAL_PLANT;
use crate::{SectionMesh, Vertex};

/// A column and its eight neighbours. A missing neighbour is treated as air,
/// so the caller should mesh only when every neighbour that exists in the
/// world has been loaded.
pub struct Neighborhood {
    /// Indexed `[dz + 1][dx + 1]`.
    pub columns: [[Option<Arc<ChunkColumn>>; 3]; 3],
}

impl Neighborhood {
    pub fn center(&self) -> &ChunkColumn {
        self.columns[1][1].as_deref().expect("neighbourhood without a centre column")
    }

    /// Column holding region-relative x/z (-16..32).
    fn column(&self, x: i32, z: i32) -> Option<(&ChunkColumn, u8, u8)> {
        let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
        let col = self.columns.get((cz + 1) as usize)?.get((cx + 1) as usize)?.as_deref()?;
        Some((col, x.rem_euclid(16) as u8, z.rem_euclid(16) as u8))
    }

    /// Biome id at section-relative coordinates (x/z may reach into neighbours).
    fn biome(&self, section_y: i8, x: i32, y: i32, z: i32) -> Option<u32> {
        let (col, lx, lz) = self.column(x, z)?;
        let sy = section_y as i32 + y.div_euclid(16);
        col.biomes(sy as i8).map(|b| b.get(LocalPos::new(lx, y.rem_euclid(16) as u8, lz)))
    }
}

/// Block ids of the light region around one section (see [`light`]).
struct Region {
    ids: Vec<BlockId>,
}

impl Region {
    /// Section-relative coordinates, -16..32 on each axis.
    #[inline]
    fn get(&self, x: i32, y: i32, z: i32) -> BlockId {
        self.ids[ridx(x, y, z)]
    }
}

#[inline]
fn ridx(x: i32, y: i32, z: i32) -> usize {
    idx((x + O) as usize, (y + O) as usize, (z + O) as usize)
}

fn gather(n: &Neighborhood, section_y: i8) -> Region {
    let mut ids = vec![BlockId::AIR; R * R * R];
    for dz in -1i32..=1 {
        for dx in -1i32..=1 {
            let Some(col) = n.columns[(dz + 1) as usize][(dx + 1) as usize].as_deref() else { continue };
            for dy in -1i32..=1 {
                let Some(sub) = col.subchunk((section_y as i32 + dy) as i8) else { continue };
                if sub.is_empty() {
                    continue;
                }
                for ly in 0..16i32 {
                    for lz in 0..16i32 {
                        for lx in 0..16i32 {
                            let b = sub.block(LocalPos::new(lx as u8, ly as u8, lz as u8));
                            if !b.is_air() {
                                ids[ridx(lx + dx * 16, ly + dy * 16, lz + dz * 16)] = b;
                            }
                        }
                    }
                }
            }
        }
    }
    Region { ids }
}

/// Bit in [`Vertex::flags`]: the layer's alpha is an overlay mask; the
/// shader tints only where alpha is set and draws the face opaque.
pub const FLAG_OVERLAY: u8 = 1 << 1;
/// Foliage that sways in the wind (leaves, plants).
pub const FLAG_WAVE: u8 = 1 << 2;
pub const FLAG_WATER: u8 = 1 << 3;
pub const FLAG_LAVA: u8 = 1 << 4;
/// The block emits light: drawn at full brightness and feeds bloom.
pub const FLAG_EMISSIVE: u8 = 1 << 5;

#[derive(Clone)]
struct Info {
    shape: BlockShape,
    tex: BlockTextures,
    /// Liquids of the same family merge faces (water with flowing_water).
    liquid_family: u8,
    /// Hides the faces of neighbours behind it.
    occludes: bool,
    /// Drawn in the blended pass.
    blend: bool,
    /// `pillar_axis` / `axis`: 0 = y (default), 1 = x, 2 = z.
    axis: u8,
    /// Light filtering, 0..=15.
    opacity: u8,
    emit: u8,
    boxes: Vec<Aabb>,
}

impl Info {
    /// Material bits the shader uses: swaying foliage, water, lava, glow.
    fn material_flags(&self) -> u8 {
        let mut f = 0;
        let leafy = matches!(self.tex.tint, TintKind::Foliage | TintKind::Birch | TintKind::Evergreen | TintKind::DryFoliage);
        if self.shape == BlockShape::CutoutCube && leafy {
            f |= FLAG_WAVE;
        }
        match self.liquid_family {
            1 => f |= FLAG_WATER,
            2 => f |= FLAG_LAVA | FLAG_EMISSIVE,
            _ => {}
        }
        if self.emit > 0 {
            f |= FLAG_EMISSIVE;
        }
        f
    }
}

fn air_info() -> Info {
    Info {
        shape: BlockShape::Air,
        tex: BlockTextures { layers: [0; 6], tint_mask: 0, overlay_mask: 0, tint: TintKind::None, material: Material::Opaque, placeholder: false },
        liquid_family: 0,
        occludes: false,
        blend: false,
        axis: 0,
        opacity: 0,
        emit: 0,
        boxes: Vec::new(),

    }
}

struct Cache<'a> {
    registry: &'a BlockRegistry,
    textures: &'a TextureSet,
    infos: Vec<Option<Box<Info>>>,
}

impl Cache<'_> {
    fn info(&mut self, id: BlockId) -> &Info {
        let i = id.0 as usize;
        if i >= self.infos.len() {
            self.infos.resize_with(i + 1, || None);
        }
        if self.infos[i].is_none() {
            self.infos[i] = Some(Box::new(self.build(id)));
        }
        self.infos[i].as_deref().unwrap()
    }

    fn build(&self, id: BlockId) -> Info {
        if id.is_air() {
            return air_info();
        }
        let shape = self.registry.shape(id);
        let (name, axis, lit, candles) = self
            .registry
            .with_state(id, |s| {
                let axis = match s.state("pillar_axis").or_else(|| s.state("axis")) {
                    Some(StateValue::String(a)) if a == "x" => 1,
                    Some(StateValue::String(a)) if a == "z" => 2,
                    _ => 0,
                };
                let flag = |k: &str| matches!(s.state(k), Some(StateValue::Byte(1)) | Some(StateValue::Int(1)));
                let candles = match s.state("candles") {
                    Some(StateValue::Int(n)) => *n,
                    _ => 0,
                };
                (s.name().to_string(), axis, flag("lit"), candles)
            })
            .unwrap_or_default();
        let emit = light::emission(&name, lit, candles);
        if matches!(shape, BlockShape::Air | BlockShape::Unsupported) {
            return Info { shape, emit, ..air_info() };
        }
        let tex = self.textures.block(&name);
        // The texture's alpha decides cube materials; without pack
        // textures fall back to the shape table.
        let material = if tex.placeholder {
            match shape {
                BlockShape::CutoutCube | BlockShape::Cross | BlockShape::Pane => Material::Cutout,
                BlockShape::TranslucentCube => Material::Blend,
                _ => Material::Opaque,
            }
        } else {
            tex.material
        };
        let liquid_family = match name.as_str() {
            "minecraft:water" | "minecraft:flowing_water" => 1,
            "minecraft:lava" | "minecraft:flowing_lava" => 2,
            _ => 0,
        };
        let cube = matches!(shape, BlockShape::Cube | BlockShape::CutoutCube | BlockShape::TranslucentCube);
        let occludes = cube && material == Material::Opaque;
        let opacity = if occludes || liquid_family == 2 {
            15
        } else if liquid_family == 1 {
            2
        } else if cube && name.ends_with("leaves") {
            1
        } else {
            0
        };
        Info {
            shape,
            tex,
            liquid_family,
            occludes,
            blend: ((cube || matches!(shape, BlockShape::Boxes | BlockShape::Door | BlockShape::Pane)) && material == Material::Blend) || liquid_family == 1,
            axis,
            opacity,
            emit,
            boxes: self.registry.boxes(id),

        }
    }
}

/// Face directions: normal offset, and the four corners as (u, v) axes.
struct FaceDef {
    face: Face,
    normal: [i32; 3],
    /// Corner positions (in block units, 0 or 1) in counter-clockwise order
    /// seen from outside, starting top-left of the texture.
    corners: [[i32; 3]; 4],
    /// Normal index stored in the vertex.
    index: u8,
}

const FACES: [FaceDef; 6] = [
    FaceDef { face: Face::Up, normal: [0, 1, 0], corners: [[0, 1, 0], [0, 1, 1], [1, 1, 1], [1, 1, 0]], index: 0 },
    FaceDef { face: Face::Down, normal: [0, -1, 0], corners: [[0, 0, 1], [0, 0, 0], [1, 0, 0], [1, 0, 1]], index: 1 },
    FaceDef { face: Face::North, normal: [0, 0, -1], corners: [[1, 1, 0], [1, 0, 0], [0, 0, 0], [0, 1, 0]], index: 2 },
    FaceDef { face: Face::South, normal: [0, 0, 1], corners: [[0, 1, 1], [0, 0, 1], [1, 0, 1], [1, 1, 1]], index: 3 },
    FaceDef { face: Face::East, normal: [1, 0, 0], corners: [[1, 1, 1], [1, 0, 1], [1, 0, 0], [1, 1, 0]], index: 4 },
    FaceDef { face: Face::West, normal: [-1, 0, 0], corners: [[0, 1, 0], [0, 0, 0], [0, 0, 1], [0, 1, 1]], index: 5 },
];

/// Texture coordinates for corners in the order above.
const UVS: [[u8; 2]; 4] = [[0, 0], [0, 16], [16, 16], [16, 0]];

const AO_CURVE: [f32; 4] = [1.0, 0.8, 0.65, 0.5];

/// Biome colours are averaged over this many blocks around each block
/// (Bedrock blends across biome borders; its exact radius is a setting).
const BLEND_RADIUS: i32 = 2;

struct Ctx<'a> {
    n: &'a Neighborhood,
    section_y: i8,
    region: Region,
    light: LightVolume,
    biomes: &'a BiomeTable,
}

impl Ctx<'_> {

    /// (sky, block) light levels at a region cell.
    fn lights(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        let i = ridx(x, y, z);
        (self.light.sky[i], self.light.block[i])
    }

    /// Brighter of two cells, per channel.
    fn lights_max(&self, a: (i32, i32, i32), b: (i32, i32, i32)) -> [u8; 2] {
        let (s1, b1) = self.lights(a.0, a.1, a.2);
        let (s2, b2) = self.lights(b.0, b.1, b.2);
        [s1.max(s2) * 17, b1.max(b2) * 17]
    }

    /// Biome tint averaged over the blend radius.
    fn tint(&self, x: i32, y: i32, z: i32, kind: TintKind) -> [u8; 4] {
        if kind == TintKind::None {
            return [255; 4];
        }
        let mut sum = [0u32; 4];
        let mut count = 0;
        for dz in -BLEND_RADIUS..=BLEND_RADIUS {
            for dx in -BLEND_RADIUS..=BLEND_RADIUS {
                let b = self.n.biome(self.section_y, x + dx, y, z + dz);
                if b.is_none() && (dx != 0 || dz != 0) {
                    continue;
                }
                let t = self.biomes.tint(b, kind);
                for c in 0..4 {
                    sum[c] += u32::from(t[c]);
                }
                count += 1;
            }
        }
        sum.map(|v| (v / count) as u8)
    }
}

/// Sky and block light over one section's light region (the section plus
/// 16 blocks on each side; see [`light`]), as the mesher computes it.
pub fn section_light(n: &Neighborhood, section_y: i8, registry: &BlockRegistry, textures: &TextureSet) -> LightVolume {
    let region = gather(n, section_y);
    let mut cache = Cache { registry, textures, infos: Vec::new() };
    let mut opacity = vec![0u8; R * R * R];
    let mut emit = vec![0u8; R * R * R];
    for (i, id) in region.ids.iter().enumerate() {
        if !id.is_air() {
            let info = cache.info(*id);
            opacity[i] = info.opacity;
            emit[i] = info.emit;
        }
    }
    let sky_in = sky_entering(n, section_y, &mut cache);
    light::compute(&opacity, &emit, &sky_in)
}

/// Builds the mesh of one sub-chunk. Returns `None` if nothing is visible.
pub fn mesh_section(n: &Neighborhood, section_y: i8, registry: &BlockRegistry, textures: &TextureSet, biomes: &BiomeTable) -> Option<SectionMesh> {
    let sub = n.center().subchunk(section_y)?;
    if sub.is_empty() {
        return None;
    }
    let region = gather(n, section_y);
    let mut cache = Cache { registry, textures, infos: Vec::new() };

    // Light inputs.
    let mut opacity = vec![0u8; R * R * R];
    let mut emit = vec![0u8; R * R * R];
    for (i, id) in region.ids.iter().enumerate() {
        if !id.is_air() {
            let info = cache.info(*id);
            opacity[i] = info.opacity;
            emit[i] = info.emit;
        }
    }
    let sky_in = sky_entering(n, section_y, &mut cache);
    let light = light::compute(&opacity, &emit, &sky_in);
    let ctx = Ctx { n, section_y, region, light, biomes };

    let mut opaque = Builder::default();
    let mut translucent = Builder::default();

    for x in 0..16i32 {
        for z in 0..16i32 {
            for y in 0..16i32 {
                let id = ctx.region.get(x, y, z);
                if id.is_air() {
                    continue;
                }
                let info = cache.info(id).clone();
                if matches!(info.shape, BlockShape::Air | BlockShape::Unsupported) {
                    continue;
                }
                let tint = ctx.tint(x, y, z, info.tex.tint);
                let target = if info.blend { &mut translucent } else { &mut opaque };
                match info.shape {
                    BlockShape::Air | BlockShape::Unsupported => {}
                    BlockShape::Cross => {
                        let (sl, bl) = ctx.lights(x, y, z);
                        opaque.cross(x, y, z, &info, tint, [sl * 17, bl * 17]);
                    }
                    BlockShape::Cube | BlockShape::CutoutCube | BlockShape::TranslucentCube => {
                        for f in &FACES {
                            let [nx, ny, nz] = f.normal;
                            let nid = ctx.region.get(x + nx, y + ny, z + nz);
                            let ninfo = cache.info(nid);
                            // Blended blocks hide faces between copies of themselves; cutout
                            // blocks (leaves) keep them, as Bedrock's fancy mode.
                            if ninfo.occludes || (info.blend && nid == id) {
                                continue;
                            }
                            let shade = corner_shade(&ctx, &mut cache, x, y, z, f);
                            target.cube_face(x, y, z, f, &info, tint, shade, 16, 255);
                        }
                    }
                    BlockShape::Liquid => {
                        let above = cache.info(ctx.region.get(x, y + 1, z)).liquid_family;
                        let top: u16 = if above == info.liquid_family { 16 } else { 14 };
                        // Water opacity comes from the biome; lava is opaque.
                        let alpha = if info.liquid_family == 1 { tint[3] } else { 255 };
                        let target = if alpha < 255 { &mut translucent } else { &mut opaque };
                        for f in &FACES {
                            let [nx, ny, nz] = f.normal;
                            let ninfo = cache.info(ctx.region.get(x + nx, y + ny, z + nz));
                            if ninfo.occludes || ninfo.liquid_family == info.liquid_family {
                                continue;
                            }
                            let l = ctx.lights_max((x + nx, y + ny, z + nz), (x, y, z));
                            let c = Corner { ao: 1.0, sky: f32::from(l[0]), block: f32::from(l[1]) };
                            target.cube_face(x, y, z, f, &info, tint, [c; 4], top, alpha);
                        }
                    }
                    BlockShape::Boxes | BlockShape::Door | BlockShape::Fence | BlockShape::Wall | BlockShape::Pane => {
                        let boxes = match info.shape {
                            BlockShape::Boxes => info.boxes.clone(),
                            BlockShape::Door => registry
                                .with_state(id, |own| {
                                    let dy = if matches!(own.state("upper_block_bit"), Some(StateValue::Byte(1))) { -1 } else { 1 };
                                    let other = registry.state(ctx.region.get(x, y + dy, z));
                                    shape::door_boxes(own, other.as_ref())
                                })
                                .unwrap_or_default(),
                            shape => {
                                let connect = [(0, -1), (1, 0), (0, 1), (-1, 0)].map(|(dx, dz)| {
                                    let nid = ctx.region.get(x + dx, y, z + dz);
                                    let ni = cache.info(nid);
                                    ni.occludes
                                        || match shape {
                                            BlockShape::Fence => ni.shape == BlockShape::Fence || registry.with_state(nid, shape::is_fence_gate).unwrap_or(false),
                                            _ => matches!(ni.shape, BlockShape::Wall | BlockShape::Pane),
                                        }
                                });
                                match shape {
                                    BlockShape::Fence => shape::fence_boxes(connect),
                                    BlockShape::Pane => shape::pane_boxes(connect),
                                    _ => registry.with_state(id, |s| shape::wall_boxes(s, connect)).unwrap_or_default(),
                                }
                            }
                        };
                        for b in &boxes {
                            let tint = if b.flags & Aabb::WATER != 0 { ctx.tint(x, y, z, TintKind::Water) } else { tint };
                            emit_box(&ctx, &mut cache, target, x, y, z, b, &info, tint);
                        }
                    }
                }
            }
        }
    }

    let mut mesh = opaque.finish();
    let opaque_indices = mesh.indices.len() as u32;
    let t = translucent.finish();
    let base = mesh.vertices.len() as u32;
    mesh.vertices.extend(t.vertices);
    mesh.indices.extend(t.indices.iter().map(|i| i + base));
    mesh.opaque_indices = opaque_indices;
    (!mesh.is_empty()).then_some(mesh)
}

/// Sky light entering the top of the region for each region column: walks
/// down from the world's top through the sections above the region.
fn sky_entering(n: &Neighborhood, section_y: i8, cache: &mut Cache<'_>) -> Vec<u8> {
    let mut out = vec![15u8; R * R];
    let top_y = section_y as i32 + 2; // first section above the region
    for rz in 0..R as i32 {
        for rx in 0..R as i32 {
            let Some((col, lx, lz)) = n.column(rx - O, rz - O) else { continue };
            let (min, count) = (col.dimension().min_subchunk() as i32, col.dimension().subchunk_count() as i32);
            let mut v = 15u8;
            'down: for sy in (top_y..min + count).rev() {
                let Some(sub) = col.subchunk(sy as i8) else { continue };
                if sub.is_empty() {
                    continue;
                }
                for ly in (0..16u8).rev() {
                    let op = cache.info(sub.block(LocalPos::new(lx, ly, lz))).opacity;
                    if op >= 15 {
                        v = 0;
                        break 'down;
                    }
                    v = v.saturating_sub(op);
                }
            }
            out[(rx + rz * R as i32) as usize] = v;
        }
    }
    out
}

/// Lighting at one corner of a face: ambient occlusion and smooth sky and
/// block light (0..=255).
#[derive(Clone, Copy, Debug)]
struct Corner {
    ao: f32,
    sky: f32,
    block: f32,
}

/// Per-corner lighting for a cube face: ambient occlusion and smooth light
/// (the average of the four cells touching the corner in front of the face,
/// ignoring opaque ones), sky and block light separately.
fn corner_shade(ctx: &Ctx<'_>, cache: &mut Cache<'_>, x: i32, y: i32, z: i32, f: &FaceDef) -> [Corner; 4] {
    let mut out = [Corner { ao: 1.0, sky: 255.0, block: 0.0 }; 4];
    let [nx, ny, nz] = f.normal;
    let (fx, fy, fz) = (x + nx, y + ny, z + nz);
    for (i, c) in f.corners.iter().enumerate() {
        let mut steps = [[0i32; 3]; 2];
        let mut k = 0;
        for axis in 0..3 {
            if f.normal[axis] == 0 {
                steps[k][axis] = if c[axis] == 1 { 1 } else { -1 };
                k += 1;
            }
        }
        let diag = [steps[0][0] + steps[1][0], steps[0][1] + steps[1][1], steps[0][2] + steps[1][2]];
        let mut solid = [false; 3];
        let (s0, b0) = ctx.lights(fx, fy, fz);
        let (mut ssum, mut bsum) = (u32::from(s0), u32::from(b0));
        let mut cnt = 1;
        for (j, d) in [steps[0], steps[1], diag].iter().enumerate() {
            let (px, py, pz) = (fx + d[0], fy + d[1], fz + d[2]);
            solid[j] = cache.info(ctx.region.get(px, py, pz)).occludes;
            // The diagonal is hidden when both edges are solid.
            if !solid[j] && !(j == 2 && solid[0] && solid[1]) {
                let (sl, bl) = ctx.lights(px, py, pz);
                ssum += u32::from(sl);
                bsum += u32::from(bl);
                cnt += 1;
            }
        }
        let level = if solid[0] && solid[1] { 3 } else { solid[0] as usize + solid[1] as usize + solid[2] as usize };
        out[i] = Corner { ao: AO_CURVE[level], sky: ssum as f32 / cnt as f32 * 17.0, block: bsum as f32 / cnt as f32 * 17.0 };
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn emit_box(ctx: &Ctx<'_>, cache: &mut Cache<'_>, target: &mut Builder, x: i32, y: i32, z: i32, b: &Aabb, info: &Info, tint: [u8; 4]) {
    let own = (x, y, z);
    for f in &FACES {
        let axis = f.normal.iter().position(|&v| v != 0).unwrap();
        let positive = f.normal[axis] > 0;
        let plane_axis = (0..3).find(|&a| b.min[a] == b.max[a]);
        if let Some(pa) = plane_axis
            && pa != axis
        {
            continue;
        }
        let on_edge = if positive { b.max[axis] == 16 } else { b.min[axis] == 0 };
        let l = if on_edge && plane_axis.is_none() {
            let [nx, ny, nz] = f.normal;
            if cache.info(ctx.region.get(x + nx, y + ny, z + nz)).occludes {
                continue;
            }
            ctx.lights_max((x + nx, y + ny, z + nz), own)
        } else {
            ctx.lights_max(own, own)
        };
        target.box_face(x, y, z, f, b, info, tint, l);
    }
}

#[derive(Default)]
struct Builder {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl Builder {
    /// Which texture face and quarter-turn rotation a geometric face takes
    /// for a block lying along `axis`.
    fn oriented(face: Face, axis: u8) -> (Face, usize) {
        match (axis, face) {
            // Along X: the ends face east/west, the bark turns on the other faces.
            (1, Face::East | Face::West) => (Face::Up, 1),
            (1, Face::Up | Face::Down) => (Face::North, 1),
            (1, f) => (f, 1),
            // Along Z: the ends face north/south.
            (2, Face::North | Face::South) => (Face::Up, 0),
            (2, Face::Up | Face::Down) => (Face::North, 0),
            (2, Face::East | Face::West) => (face, 1),
            (_, f) => (f, 0),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn cube_face(&mut self, x: i32, y: i32, z: i32, f: &FaceDef, info: &Info, tint: [u8; 4], shade: [Corner; 4], top: u16, alpha: u8) {
        let tex = &info.tex;
        let (tface, rot) = Self::oriented(f.face, info.axis);
        let color = if tex.tinted(tface) { [tint[0], tint[1], tint[2]] } else { [255; 3] };
        let base = self.vertices.len() as u32;
        let mut flags = u8::from(alpha < 255) | info.material_flags();
        if tex.overlay(tface) {
            flags |= FLAG_OVERLAY;
        }
        for (i, c) in f.corners.iter().enumerate() {
            let py = if c[1] == 1 { top } else { 0 };
            let mut uv = UVS[(i + rot) % 4];
            if top < 16 && matches!(f.face, Face::North | Face::South | Face::East | Face::West) && c[1] == 1 {
                uv[1] = (16 - top) as u8;
            }
            self.vertices.push(Vertex {
                pos: [(x * 16 + c[0] * 16) as u16, (y * 16) as u16 + py, (z * 16 + c[2] * 16) as u16],
                layer: tex.layer(tface),
                uv,
                ao: (shade[i].ao.clamp(0.0, 1.0) * 255.0) as u8,
                flags,
                color: [color[0], color[1], color[2], alpha],
                light: [shade[i].sky.clamp(0.0, 255.0) as u8, shade[i].block.clamp(0.0, 255.0) as u8],
                normal: f.index,
                pad: 0,
            });
        }
        // Flip the split diagonal so shading interpolates without a visible seam.
        let w = |c: &Corner| c.ao * (c.sky.max(c.block) + 16.0);
        if w(&shade[0]) + w(&shade[2]) < w(&shade[1]) + w(&shade[3]) {
            self.indices.extend([base + 1, base + 2, base + 3, base + 1, base + 3, base]);
        } else {
            self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    /// One face of a sub-block box; UVs are the box's position on the face,
    /// so slabs show the matching half of the texture as in Bedrock.
    #[allow(clippy::too_many_arguments)]
    fn box_face(&mut self, x: i32, y: i32, z: i32, f: &FaceDef, b: &Aabb, info: &Info, tint: [u8; 4], light: [u8; 2]) {
        let tex = &info.tex;
        // Which of the block's face textures this box face uses.
        let slot = if matches!(f.face, Face::Up | Face::Down) { b.cap } else { b.tex };
        let src = if slot == 0 { f.face } else { Face::ALL[usize::from(slot - 1)] };
        let color = if tex.tinted(src) || b.flags & Aabb::WATER != 0 { [tint[0], tint[1], tint[2]] } else { [255; 3] };
        let base = self.vertices.len() as u32;
        let flags = if tex.overlay(src) { FLAG_OVERLAY } else { 0 } | u8::from(info.blend) | info.material_flags();
        let alpha = 255;
        // Packed textures are laid out for the upright model: work out the
        // texture coordinates there for boxes turned onto a wall.
        let (mmin, mmax) = {
            let (p, q) = (b.model_point(b.min), b.model_point(b.max));
            ([0, 1, 2].map(|a| p[a].min(q[a])), [0, 1, 2].map(|a| p[a].max(q[a])))
        };
        let [x0, _, z0] = mmin;
        let [x1, y1, z1] = mmax;
        let mut uvs = [[0u8; 2]; 4];
        let mut pos = [[0u8; 3]; 4];
        // The face in the model's frame.
        let model_face = match b.model_dir(f.normal) {
            [0, 1, 0] => Face::Up,
            [0, -1, 0] => Face::Down,
            [0, 0, -1] => Face::North,
            [0, 0, 1] => Face::South,
            [1, 0, 0] => Face::East,
            _ => Face::West,
        };
        for (k, c) in f.corners.iter().enumerate() {
            let p = [0, 1, 2].map(|a| if c[a] == 1 { b.max[a] } else { b.min[a] });
            pos[k] = p;
            let [px, py, pz] = if b.uv.is_some() { b.model_point(p) } else { p };
            uvs[k] = match b.uv {
                // Texture coordinates follow the position in the block, so
                // slabs show the matching half of the texture as in Bedrock.
                None => match f.face {
                    Face::Up => [px, pz],
                    Face::Down => [px, 16 - pz],
                    Face::North => [16 - px, 16 - py],
                    Face::South => [px, 16 - py],
                    Face::East => [16 - pz, 16 - py],
                    Face::West => [pz, 16 - py],
                },
                // Packed textures: a rectangle from the given origin.
                Some([su, sv, tu, tv]) => match model_face {
                    Face::Up => [tu + px - x0, tv + pz - z0],
                    Face::Down => [tu + px - x0, tv + z1 - pz],
                    Face::North => [su + x1 - px, sv + y1 - py],
                    Face::South => [su + px - x0, sv + y1 - py],
                    Face::East => [su + z1 - pz, sv + y1 - py],
                    Face::West => [su + pz - z0, sv + y1 - py],
                },
            };
        }
        if b.is_mirrored() {
            let (lo, hi) = uvs.iter().fold((u8::MAX, 0), |(lo, hi), uv| (lo.min(uv[0]), hi.max(uv[0])));
            for uv in &mut uvs {
                uv[0] = lo + hi - uv[0];
            }
        }
        for k in 0..4 {
            let [px, py, pz] = pos[k];
            self.vertices.push(Vertex {
                pos: [(x * 16) as u16 + u16::from(px), (y * 16) as u16 + u16::from(py), (z * 16) as u16 + u16::from(pz)],
                layer: tex.layer(src),
                uv: uvs[k],
                ao: 255,
                flags,
                color: [color[0], color[1], color[2], alpha],
                light,
                normal: f.index,
                pad: 0,
            });
        }
        self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn cross(&mut self, x: i32, y: i32, z: i32, info: &Info, tint: [u8; 4], light: [u8; 2]) {
        let tex = &info.tex;
        let flags = FLAG_WAVE | info.material_flags();
        let tint = if tex.tinted(Face::North) { [tint[0], tint[1], tint[2]] } else { [255; 3] };
        let layer = tex.layer(Face::North);
        let (bx, by, bz) = ((x * 16) as u16, (y * 16) as u16, (z * 16) as u16);
        // Two diagonal planes; each emitted with both windings.
        let planes = [[(0u16, 0u16), (16, 16)], [(0, 16), (16, 0)]];
        for [(x0, z0), (x1, z1)] in planes {
            let base = self.vertices.len() as u32;
            let corners = [(x0, 16, z0, [0u8, 0u8]), (x0, 0, z0, [0, 16]), (x1, 0, z1, [16, 16]), (x1, 16, z1, [16, 0])];
            for (cx, cy, cz, uv) in corners {
                self.vertices.push(Vertex {
                    pos: [bx + cx, by + cy, bz + cz],
                    layer,
                    uv,
                    ao: 230,
                    flags,
                    color: [tint[0], tint[1], tint[2], 255],
                    light,
                    normal: NORMAL_PLANT,
                    pad: 0,
                });
            }
            self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
            self.indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }

    fn finish(self) -> SectionMesh {
        SectionMesh { opaque_indices: self.indices.len() as u32, vertices: self.vertices, indices: self.indices }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_core::{BlockPos, ChunkPos, Dimension};

    fn hood(col: ChunkColumn) -> Neighborhood {
        let mut columns: [[Option<Arc<ChunkColumn>>; 3]; 3] = Default::default();
        columns[1][1] = Some(Arc::new(col));
        Neighborhood { columns }
    }

    fn quads(m: &SectionMesh) -> usize {
        m.indices.len() / 6
    }

    #[test]
    fn single_cube_has_six_faces() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let stone = r.intern_name("minecraft:stone");
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        c.set_block(BlockPos::new(3, 5, 7), stone);
        let m = mesh_section(&hood(c), 0, &r, &t, &BiomeTable::fallback()).unwrap();
        assert_eq!(quads(&m), 6);
        assert_eq!(m.translucent_indices(), 0);
        // Fully lit: no neighbours, no AO.
        assert!(m.vertices.iter().any(|v| v.ao == 255 && v.light[0] == 255));
    }

    #[test]
    fn adjacent_cubes_share_a_hidden_face_across_sections() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let stone = r.intern_name("minecraft:stone");
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        c.set_block(BlockPos::new(0, 15, 0), stone);
        c.set_block(BlockPos::new(0, 16, 0), stone);
        let h = hood(c);
        assert_eq!(quads(&mesh_section(&h, 0, &r, &t, &BiomeTable::fallback()).unwrap()), 5);
        assert_eq!(quads(&mesh_section(&h, 1, &r, &t, &BiomeTable::fallback()).unwrap()), 5);
    }

    #[test]
    fn neighbour_columns_hide_border_faces() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let stone = r.intern_name("minecraft:stone");
        let mut a = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        a.set_block(BlockPos::new(15, 0, 0), stone);
        let mut b = ChunkColumn::new(ChunkPos::new(1, 0), Dimension::Overworld);
        b.set_block(BlockPos::new(16, 0, 0), stone);
        let mut h = hood(a);
        h.columns[1][2] = Some(Arc::new(b));
        assert_eq!(quads(&mesh_section(&h, 0, &r, &t, &BiomeTable::fallback()).unwrap()), 5);
    }

    #[test]
    fn water_is_translucent_and_unsupported_is_skipped() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let water = r.intern_name("minecraft:water");
        let unsupported = r.intern_name("minecraft:standing_sign");
        let grass = r.intern_name("minecraft:short_grass");
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        c.set_block(BlockPos::new(0, 0, 0), water);
        c.set_block(BlockPos::new(1, 0, 0), water);
        c.set_block(BlockPos::new(5, 0, 5), unsupported);
        c.set_block(BlockPos::new(8, 0, 8), grass);
        let m = mesh_section(&hood(c), 0, &r, &t, &BiomeTable::fallback()).unwrap();
        // Two water blocks: 10 faces (shared face removed), all translucent.
        assert_eq!(m.translucent_indices() as usize / 6, 10);
        // Grass: two planes, both windings = 4 quads; sign (no model yet): nothing.
        assert_eq!(m.opaque_indices as usize / 6, 4);
        // Water top sits at 14/16 with air above.
        assert!(m.vertices.iter().any(|v| v.pos[1] == 14));
    }

    #[test]
    fn ambient_occlusion_darkens_inner_corners() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let stone = r.intern_name("minecraft:stone");
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        for x in 0..3 {
            for z in 0..3 {
                c.set_block(BlockPos::new(x, 0, z), stone);
            }
        }
        c.set_block(BlockPos::new(0, 1, 1), stone); // a wall next to the centre top
        let m = mesh_section(&hood(c), 0, &r, &t, &BiomeTable::fallback()).unwrap();
        assert!(m.vertices.iter().any(|v| v.ao < 255 && v.pos[1] == 16));
    }

    #[test]
    fn sideways_logs_show_their_ends_on_the_axis_faces() {
        assert_eq!(Builder::oriented(Face::Up, 0), (Face::Up, 0));
        assert_eq!(Builder::oriented(Face::East, 1).0, Face::Up);
        assert_eq!(Builder::oriented(Face::West, 1).0, Face::Up);
        assert_eq!(Builder::oriented(Face::Up, 1).0, Face::North);
        assert_eq!(Builder::oriented(Face::North, 2).0, Face::Up);
        assert_eq!(Builder::oriented(Face::East, 2), (Face::East, 1));
    }

    #[test]
    fn a_roof_darkens_the_ground_and_a_torch_lights_it() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let stone = r.intern_name("minecraft:stone");
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        for x in 0..16 {
            for z in 0..16 {
                c.set_block(BlockPos::new(x, 0, z), stone);
                c.set_block(BlockPos::new(x, 8, z), stone);
            }
        }
        let top_shade = |m: &SectionMesh| m.vertices.iter().filter(|v| v.pos[1] == 16 && v.pos[0] == 8 * 16 && v.pos[2] == 8 * 16).map(|v| v.light[0].max(v.light[1])).max().unwrap();
        let dark = top_shade(&mesh_section(&hood(c.clone()), 0, &r, &t, &BiomeTable::fallback()).unwrap());
        c.set_block(BlockPos::new(8, 1, 8), r.intern_name("minecraft:torch"));
        let lit = top_shade(&mesh_section(&hood(c), 0, &r, &t, &BiomeTable::fallback()).unwrap());
        // Sky light leaks in from the open sides: 8 blocks in it is level 7.
        assert!(dark <= 8 * 17, "covered floor is dark ({dark})");
        assert!(lit > dark + 80, "torch lights the floor ({dark} -> {lit})");
    }

    #[test]
    fn slabs_and_fences_have_geometry() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let slab = r.intern(obsidian_world::BlockState::new("minecraft:oak_slab", vec![("minecraft:vertical_half".into(), StateValue::String("bottom".into()))]));
        let fence = r.intern_name("minecraft:oak_fence");
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        c.set_block(BlockPos::new(2, 0, 2), slab);
        let m = mesh_section(&hood(c.clone()), 0, &r, &t, &BiomeTable::fallback()).unwrap();
        assert_eq!(quads(&m), 6);
        assert_eq!(m.vertices.iter().map(|v| v.pos[1]).max(), Some(8), "half height");
        c.set_block(BlockPos::new(5, 0, 5), fence);
        c.set_block(BlockPos::new(6, 0, 5), fence);
        let m = mesh_section(&hood(c), 0, &r, &t, &BiomeTable::fallback()).unwrap();
        // slab 6 + two posts (6 each) + two bars each way (6 each x 2 x 2).
        assert_eq!(quads(&m), 6 + 12 + 24);
    }
}
