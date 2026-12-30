//! Heads-up display: crosshair and hotbar, built as a small mesh in pixel
//! coordinates and drawn over the world by the renderer's overlay pass.
//!
//! The layout follows Bedrock's proportions (20 GUI-pixel slots, GUI scale
//! from the window height) but is drawn with plain shapes: Bedrock's own HUD
//! textures and the item count/name text are not used yet. Block icons are
//! isometric boxes (the union of the block's model boxes) with the block's
//! own textures; plants and other cross shapes are shown flat.

use glam::{Mat4, Vec2};
use obsidian_assets::{TextureSet, texture::WHITE_LAYER};
use obsidian_mesh::{SectionMesh, Vertex};
use obsidian_world::{BlockRegistry, BlockShape, BlockState};

/// Mesh id reserved for the HUD (section ids never reach it).
pub const HUD_MESH: obsidian_render::MeshId = u64::MAX;

/// Maps pixel coordinates (y down, scaled by 16 in the vertex) to clip space
/// at depth 1, which passes the reverse-Z depth test over everything.
pub fn projection(width: u32, height: u32) -> Mat4 {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    Mat4::from_cols_array(&[2.0 / w, 0.0, 0.0, 0.0, 0.0, 2.0 / h, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, -1.0, 1.0, 1.0])
}

pub fn gui_scale(height: u32) -> f32 {
    (height as f32 / 270.0).round().max(1.0)
}

#[derive(Default)]
struct Builder {
    mesh: SectionMesh,
}

impl Builder {
    /// A quad through four corners (clockwise on screen), with UVs.
    fn quad(&mut self, p: [Vec2; 4], uv: [[u8; 2]; 4], layer: u16, color: [u8; 4], shade: u8) {
        let base = self.mesh.vertices.len() as u32;
        for (c, t) in p.iter().zip(uv) {
            let x = (c.x * 16.0).round().clamp(0.0, 65535.0) as u16;
            let y = (c.y * 16.0).round().clamp(0.0, 65535.0) as u16;
            self.mesh.vertices.push(Vertex { pos: [x, y, 0], layer, uv: t, shade, flags: 1, color });
        }
        // Clockwise on a y-down screen is counter-clockwise for the pipeline's
        // front-face test once the projection maps y down; wind accordingly.
        self.mesh.indices.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
        let p = [Vec2::new(x, y), Vec2::new(x + w, y), Vec2::new(x + w, y + h), Vec2::new(x, y + h)];
        self.quad(p, FULL_UV, WHITE_LAYER, color, 255);
    }

    fn frame(&mut self, x: f32, y: f32, w: f32, h: f32, t: f32, color: [u8; 4]) {
        self.rect(x, y, w, t, color);
        self.rect(x, y + h - t, w, t, color);
        self.rect(x, y + t, t, h - 2.0 * t, color);
        self.rect(x + w - t, y + t, t, h - 2.0 * t, color);
    }
}

const FULL_UV: [[u8; 2]; 4] = [[0, 0], [16, 0], [16, 16], [0, 16]];

pub fn build(width: u32, height: u32, hotbar: &[BlockState], selected: usize, registry: &BlockRegistry, textures: &TextureSet) -> SectionMesh {
    let mut b = Builder::default();
    let s = gui_scale(height);
    let (w, h) = (width as f32, height as f32);

    // Crosshair.
    let (cx, cy) = ((w / 2.0).floor(), (h / 2.0).floor());
    let (arm, t) = (5.0 * s, s.max(2.0));
    let white = [255, 255, 255, 220];
    b.rect(cx - arm, cy - t / 2.0, 2.0 * arm, t, white);
    b.rect(cx - t / 2.0, cy - arm, t, arm - t / 2.0, white);
    b.rect(cx - t / 2.0, cy + t / 2.0, t, arm - t / 2.0, white);

    // Hotbar: 9 slots of 20 GUI pixels, centred at the bottom.
    let slot = 20.0 * s;
    let n = hotbar.len().max(9) as f32;
    let x0 = ((w - n * slot) / 2.0).floor();
    let y0 = h - slot - s;
    b.rect(x0, y0, n * slot, slot, [0, 0, 0, 140]);
    for i in 0..n as usize {
        let x = x0 + i as f32 * slot;
        b.frame(x, y0, slot, slot, s, [90, 90, 90, 200]);
        if let Some(state) = hotbar.get(i) {
            icon(&mut b, x + 3.0 * s, y0 + 3.0 * s, 14.0 * s, state, registry, textures);
        }
    }
    let sel = x0 + selected as f32 * slot;
    b.frame(sel - s, y0 - s, slot + 2.0 * s, slot + 2.0 * s, 2.0 * s, [235, 235, 235, 255]);
    b.mesh
}

fn icon(b: &mut Builder, x: f32, y: f32, size: f32, state: &BlockState, registry: &BlockRegistry, textures: &TextureSet) {
    let id = registry.intern(state.clone());
    let tex = textures.block(state.name());
    let color = |face: usize| if tex.tint_mask & (1 << face) != 0 { [124, 189, 107, 255] } else { [255; 4] };
    let shape = registry.shape(id);
    if matches!(shape, BlockShape::Cross | BlockShape::Unsupported) {
        let p = [Vec2::new(x, y), Vec2::new(x + size, y), Vec2::new(x + size, y + size), Vec2::new(x, y + size)];
        b.quad(p, FULL_UV, tex.layers[2], color(2), 255);
        return;
    }
    // Union of the model boxes, in 1/16 block units.
    let boxes = registry.boxes(id);
    let (mut lo, mut hi) = ([0u8; 3], [16u8; 3]);
    if matches!(shape, BlockShape::Boxes | BlockShape::Fence | BlockShape::Wall | BlockShape::Pane) && !boxes.is_empty() {
        lo = [16; 3];
        hi = [0; 3];
        for bx in &boxes {
            for k in 0..3 {
                lo[k] = lo[k].min(bx.min[k]);
                hi[k] = hi[k].max(bx.max[k]);
            }
        }
    }
    // Isometric projection: +X to the lower right, +Z to the lower left, +Y up.
    let u = size / 32.0;
    let c = Vec2::new(x + size / 2.0, y + size / 2.0);
    let p = |bx: f32, by: f32, bz: f32| {
        let (bx, by, bz) = (bx - 8.0, by - 8.0, bz - 8.0);
        c + Vec2::new((bx - bz) * u * 0.866 * 1.15, ((bx + bz) * 0.5 - by) * u * 1.15)
    };
    let [x0, y0, z0] = lo.map(f32::from);
    let [x1, y1, z1] = hi.map(f32::from);
    let uv = |a: f32, b2: f32, c2: f32, d: f32| [[a as u8, c2 as u8], [b2 as u8, c2 as u8], [b2 as u8, d as u8], [a as u8, d as u8]];
    // Top (Up = face 0), viewed from above: north-west corner at the top.
    b.quad([p(x0, y1, z0), p(x1, y1, z0), p(x1, y1, z1), p(x0, y1, z1)], uv(x0, x1, z0, z1), tex.layers[0], color(0), 255);
    // South face (+Z, face 3), lower left.
    b.quad([p(x0, y1, z1), p(x1, y1, z1), p(x1, y0, z1), p(x0, y0, z1)], uv(x0, x1, 16.0 - y1, 16.0 - y0), tex.layers[3], color(3), 165);
    // East face (+X, face 4), lower right.
    b.quad([p(x1, y1, z1), p(x1, y1, z0), p(x1, y0, z0), p(x1, y0, z1)], uv(16.0 - z1, 16.0 - z0, 16.0 - y1, 16.0 - y0), tex.layers[4], color(4), 205);
}
