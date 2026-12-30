use std::collections::HashMap;
use std::sync::Arc;

use obsidian_assets::{BlockTextures, Face, TextureSet};
use obsidian_core::{ChunkPos, LocalPos};
use obsidian_world::{BlockId, BlockRegistry, BlockShape, ChunkColumn};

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
}

/// Padded copy of a section plus one block on every side.
const P: usize = 18;

struct Padded {
    blocks: Vec<BlockId>,
}

impl Padded {
    fn idx(x: i32, y: i32, z: i32) -> usize {
        ((y + 1) as usize * P + (z + 1) as usize) * P + (x + 1) as usize
    }

    fn get(&self, x: i32, y: i32, z: i32) -> BlockId {
        self.blocks[Self::idx(x, y, z)]
    }
}

fn gather(n: &Neighborhood, section_y: i8) -> Padded {
    let center = n.center();
    let base = ChunkPos::new(center.pos().x, center.pos().z);
    let mut blocks = vec![BlockId::AIR; P * P * P];
    for dz in -1i32..=1 {
        for dx in -1i32..=1 {
            let Some(col) = n.columns[(dz + 1) as usize][(dx + 1) as usize].as_deref() else { continue };
            debug_assert_eq!(col.pos(), base.offset(dx, dz));
            let xr = match dx {
                -1 => 15..16,
                0 => 0..16,
                _ => 0..1,
            };
            let zr = match dz {
                -1 => 15..16,
                0 => 0..16,
                _ => 0..1,
            };
            for sy in [section_y as i32 - 1, section_y as i32, section_y as i32 + 1] {
                let Some(sub) = col.subchunk(sy as i8) else { continue };
                let yr = match sy - section_y as i32 {
                    -1 => 15..16,
                    0 => 0..16,
                    _ => 0..1,
                };
                for lx in xr.clone() {
                    for lz in zr.clone() {
                        for ly in yr.clone() {
                            let b = sub.block(LocalPos::new(lx as u8, ly as u8, lz as u8));
                            let x = lx + dx * 16;
                            let z = lz + dz * 16;
                            let y = ly + (sy - section_y as i32) * 16;
                            blocks[Padded::idx(x, y, z)] = b;
                        }
                    }
                }
            }
        }
    }
    Padded { blocks }
}

#[derive(Clone, Copy)]
struct Info {
    shape: BlockShape,
    tex: BlockTextures,
    /// Liquids of the same family merge faces (water with flowing_water).
    liquid_family: u8,
}

struct Cache<'a> {
    registry: &'a BlockRegistry,
    textures: &'a TextureSet,
    map: HashMap<BlockId, Info>,
}

impl Cache<'_> {
    fn info(&mut self, id: BlockId) -> Info {
        if let Some(i) = self.map.get(&id) {
            return *i;
        }
        let shape = self.registry.shape(id);
        let name = self.registry.with_state(id, |s| s.name().to_string()).unwrap_or_default();
        let tex = if matches!(shape, BlockShape::Air | BlockShape::Unsupported) {
            BlockTextures { layers: [0; 6], tint_mask: 0, tint: [255; 3] }
        } else {
            self.textures.block(&name)
        };
        let liquid_family = match name.as_str() {
            "minecraft:water" | "minecraft:flowing_water" => 1,
            "minecraft:lava" | "minecraft:flowing_lava" => 2,
            _ => 0,
        };
        let i = Info { shape, tex, liquid_family };
        self.map.insert(id, i);
        i
    }
}

/// Face directions: normal offset, and the four corners as (u, v) axes.
struct FaceDef {
    face: Face,
    normal: [i32; 3],
    /// Corner positions (in block units, 0 or 1) in counter-clockwise order
    /// seen from outside, starting top-left of the texture.
    corners: [[i32; 3]; 4],
    shade: f32,
}

const FACES: [FaceDef; 6] = [
    FaceDef { face: Face::Up, normal: [0, 1, 0], corners: [[0, 1, 0], [0, 1, 1], [1, 1, 1], [1, 1, 0]], shade: 1.0 },
    FaceDef { face: Face::Down, normal: [0, -1, 0], corners: [[0, 0, 1], [0, 0, 0], [1, 0, 0], [1, 0, 1]], shade: 0.5 },
    FaceDef { face: Face::North, normal: [0, 0, -1], corners: [[1, 1, 0], [1, 0, 0], [0, 0, 0], [0, 1, 0]], shade: 0.8 },
    FaceDef { face: Face::South, normal: [0, 0, 1], corners: [[0, 1, 1], [0, 0, 1], [1, 0, 1], [1, 1, 1]], shade: 0.8 },
    FaceDef { face: Face::East, normal: [1, 0, 0], corners: [[1, 1, 1], [1, 0, 1], [1, 0, 0], [1, 1, 0]], shade: 0.6 },
    FaceDef { face: Face::West, normal: [-1, 0, 0], corners: [[0, 1, 0], [0, 0, 0], [0, 0, 1], [0, 1, 1]], shade: 0.6 },
];

/// Texture coordinates for corners in the order above.
const UVS: [[u8; 2]; 4] = [[0, 0], [0, 16], [16, 16], [16, 0]];

const AO_CURVE: [f32; 4] = [1.0, 0.8, 0.65, 0.5];

/// Builds the mesh of one sub-chunk. Returns `None` if nothing is visible.
pub fn mesh_section(n: &Neighborhood, section_y: i8, registry: &BlockRegistry, textures: &TextureSet) -> Option<SectionMesh> {
    let sub = n.center().subchunk(section_y)?;
    if sub.is_empty() {
        return None;
    }
    let padded = gather(n, section_y);
    let mut cache = Cache { registry, textures, map: HashMap::new() };
    let mut opaque = Builder::default();
    let mut translucent = Builder::default();

    for x in 0..16i32 {
        for z in 0..16i32 {
            for y in 0..16i32 {
                let id = padded.get(x, y, z);
                if id.is_air() {
                    continue;
                }
                let info = cache.info(id);
                match info.shape {
                    BlockShape::Air | BlockShape::Unsupported => {}
                    BlockShape::Cross => opaque.cross(x, y, z, &info.tex),
                    BlockShape::Cube | BlockShape::CutoutCube | BlockShape::TranslucentCube => {
                        let target = if info.shape == BlockShape::TranslucentCube { &mut translucent } else { &mut opaque };
                        for f in &FACES {
                            let [nx, ny, nz] = f.normal;
                            let nid = padded.get(x + nx, y + ny, z + nz);
                            let ninfo = cache.info(nid);
                            let hidden = ninfo.shape.occludes() || (info.shape == BlockShape::TranslucentCube && nid == id);
                            if hidden {
                                continue;
                            }
                            let ao = ambient_occlusion(&padded, &mut cache, x, y, z, f);
                            target.cube_face(x, y, z, f, &info.tex, ao, 16, 255);
                        }
                    }
                    BlockShape::Liquid => {
                        let above = cache.info(padded.get(x, y + 1, z));
                        let top: u16 = if above.liquid_family == info.liquid_family { 16 } else { 14 };
                        let alpha = if info.liquid_family == 1 { 180 } else { 255 };
                        let target = if alpha < 255 { &mut translucent } else { &mut opaque };
                        for f in &FACES {
                            let [nx, ny, nz] = f.normal;
                            let ninfo = cache.info(padded.get(x + nx, y + ny, z + nz));
                            if ninfo.shape.occludes() || ninfo.liquid_family == info.liquid_family {
                                continue;
                            }
                            target.cube_face(x, y, z, f, &info.tex, [1.0; 4], top, alpha);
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

/// AO per corner: the two edge neighbours and the diagonal on the face's
/// outer side. Values index [`AO_CURVE`].
fn ambient_occlusion(p: &Padded, cache: &mut Cache<'_>, x: i32, y: i32, z: i32, f: &FaceDef) -> [f32; 4] {
    let mut out = [1.0; 4];
    let [nx, ny, nz] = f.normal;
    for (i, c) in f.corners.iter().enumerate() {
        // For each tangent axis, step toward the corner: -1 at 0, +1 at 1.
        let mut steps = [[0i32; 3]; 2];
        let mut k = 0;
        for axis in 0..3 {
            if f.normal[axis] == 0 {
                steps[k][axis] = if c[axis] == 1 { 1 } else { -1 };
                k += 1;
            }
        }
        let solid = |cache: &mut Cache<'_>, d: [i32; 3]| cache.info(p.get(x + nx + d[0], y + ny + d[1], z + nz + d[2])).shape.occludes();
        let s1 = solid(cache, steps[0]);
        let s2 = solid(cache, steps[1]);
        let corner = solid(cache, [steps[0][0] + steps[1][0], steps[0][1] + steps[1][1], steps[0][2] + steps[1][2]]);
        let level = if s1 && s2 { 3 } else { s1 as usize + s2 as usize + corner as usize };
        out[i] = AO_CURVE[level];
    }
    out
}

#[derive(Default)]
struct Builder {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl Builder {
    #[allow(clippy::too_many_arguments)]
    fn cube_face(&mut self, x: i32, y: i32, z: i32, f: &FaceDef, tex: &BlockTextures, ao: [f32; 4], top: u16, alpha: u8) {
        let tint = if tex.tinted(f.face) { tex.tint } else { [255; 3] };
        let base = self.vertices.len() as u32;
        let flags = u8::from(alpha < 255);
        for (i, c) in f.corners.iter().enumerate() {
            let py = if c[1] == 1 { top } else { 0 };
            let mut uv = UVS[i];
            if top < 16 && matches!(f.face, Face::North | Face::South | Face::East | Face::West) && c[1] == 1 {
                uv[1] = (16 - top) as u8;
            }
            self.vertices.push(Vertex {
                pos: [(x * 16 + c[0] * 16) as u16, (y * 16) as u16 + py, (z * 16 + c[2] * 16) as u16],
                layer: tex.layer(f.face),
                uv,
                shade: (f.shade * ao[i] * 255.0) as u8,
                flags,
                color: [tint[0], tint[1], tint[2], alpha],
            });
        }
        // Flip the split diagonal so AO interpolates without a visible seam.
        if ao[0] + ao[2] < ao[1] + ao[3] {
            self.indices.extend([base + 1, base + 2, base + 3, base + 1, base + 3, base]);
        } else {
            self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    fn cross(&mut self, x: i32, y: i32, z: i32, tex: &BlockTextures) {
        let tint = if tex.tinted(Face::North) { tex.tint } else { [255; 3] };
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
                    shade: 230,
                    flags: 0,
                    color: [tint[0], tint[1], tint[2], 255],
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
    use obsidian_core::{BlockPos, Dimension};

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
        let m = mesh_section(&hood(c), 0, &r, &t).unwrap();
        assert_eq!(quads(&m), 6);
        assert_eq!(m.translucent_indices(), 0);
        // Fully lit: no neighbours, no AO.
        assert!(m.vertices.iter().any(|v| v.shade == 255));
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
        assert_eq!(quads(&mesh_section(&h, 0, &r, &t).unwrap()), 5);
        assert_eq!(quads(&mesh_section(&h, 1, &r, &t).unwrap()), 5);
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
        assert_eq!(quads(&mesh_section(&h, 0, &r, &t).unwrap()), 5);
    }

    #[test]
    fn water_is_translucent_and_unsupported_is_skipped() {
        let r = BlockRegistry::new();
        let t = TextureSet::placeholders();
        let water = r.intern_name("minecraft:water");
        let stairs = r.intern_name("minecraft:oak_stairs");
        let grass = r.intern_name("minecraft:short_grass");
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        c.set_block(BlockPos::new(0, 0, 0), water);
        c.set_block(BlockPos::new(1, 0, 0), water);
        c.set_block(BlockPos::new(5, 0, 5), stairs);
        c.set_block(BlockPos::new(8, 0, 8), grass);
        let m = mesh_section(&hood(c), 0, &r, &t).unwrap();
        // Two water blocks: 10 faces (shared face removed), all translucent.
        assert_eq!(m.translucent_indices() as usize / 6, 10);
        // Grass: two planes, both windings = 4 quads; stairs: nothing.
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
        let m = mesh_section(&hood(c), 0, &r, &t).unwrap();
        assert!(m.vertices.iter().any(|v| v.shade < 255 && v.pos[1] == 16));
    }
}
