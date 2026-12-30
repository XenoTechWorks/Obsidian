//! Entity models (Bedrock `*.geo.json`) to triangles.
//!
//! Geometry files use pixels (1/16 block) and an X axis that is mirrored
//! relative to a right-handed frame; like Blockbench, Obsidian works in the
//! right-handed frame: origins and pivots have X negated and rotations
//! become `(-x, -y, z)` degrees, applied Z·Y·X. Models face -Z there; the
//! output is turned to face +Z (Bedrock's yaw 0) and scaled to blocks.
//!
//! Box UVs follow the standard Bedrock unwrap; per-face UVs give each face's
//! corner and size, with `up` and `down` flipped as the format specifies.

use std::collections::HashMap;

use glam::{Mat4, Vec2, Vec3};
use obsidian_assets::geometry::{Bone, Cube, CubeUv, Model};

/// One entity vertex: 24 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityVertex {
    /// Entity-local position in blocks (feet at the origin, facing +Z).
    pub pos: [f32; 3],
    /// Unit normal, snorm8; w unused.
    pub normal: [i8; 4],
    /// Texture coordinates, 0..1 over the model's texture size.
    pub uv: [f32; 2],
}

const _: () = assert!(std::mem::size_of::<EntityVertex>() == 24);

impl EntityVertex {
    pub fn slice_as_bytes(v: &[EntityVertex]) -> &[u8] {
        // SAFETY: repr(C), 24 bytes of f32/i8 fields with no padding
        // (checked by the size assertion above).
        unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v)) }
    }
}

/// Animation offsets for one bone, in file conventions (degrees, pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    pub rotation: Vec3,
    pub position: Vec3,
    pub scale: Vec3,
}

impl Default for BonePose {
    fn default() -> Self {
        BonePose { rotation: Vec3::ZERO, position: Vec3::ZERO, scale: Vec3::ONE }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EntityMesh {
    pub vertices: Vec<EntityVertex>,
    pub indices: Vec<u32>,
}

fn rot(deg: Vec3) -> Mat4 {
    // File rotation (x, y, z) in the right-handed frame is (-x, -y, z), Z·Y·X.
    Mat4::from_rotation_z((deg.z).to_radians()) * Mat4::from_rotation_y((-deg.y).to_radians()) * Mat4::from_rotation_x((-deg.x).to_radians())
}

fn flip(p: [f32; 3]) -> Vec3 {
    Vec3::new(-p[0], p[1], p[2])
}

/// Faces in the right-handed frame: east (+X), west, up, down, south (+Z),
/// north. Corners are top-left, top-right, bottom-right, bottom-left as seen
/// from outside, selected from the box's min (0) / max (1) per axis.
const FACES: [(&str, [[u8; 3]; 4]); 6] = [
    ("east", [[1, 1, 1], [1, 1, 0], [1, 0, 0], [1, 0, 1]]),
    ("west", [[0, 1, 0], [0, 1, 1], [0, 0, 1], [0, 0, 0]]),
    ("up", [[0, 1, 0], [1, 1, 0], [1, 1, 1], [0, 1, 1]]),
    ("down", [[0, 0, 1], [1, 0, 1], [1, 0, 0], [0, 0, 0]]),
    ("south", [[0, 1, 1], [1, 1, 1], [1, 0, 1], [0, 0, 1]]),
    ("north", [[1, 1, 0], [0, 1, 0], [0, 0, 0], [1, 0, 0]]),
];

/// Texture rectangle (u1, v1, u2, v2) in pixels for a box-UV face.
fn box_uv(face: &str, uv: [f32; 2], size: Vec3, mirror: bool) -> [f32; 4] {
    // Bedrock floors box sizes when unwrapping.
    let (w, h, d) = (size.x.floor(), size.y.floor(), size.z.floor());
    let (u, v) = (uv[0], uv[1]);
    let face = match (mirror, face) {
        (true, "east") => "west",
        (true, "west") => "east",
        (_, f) => f,
    };
    let r = match face {
        "east" => [u, v + d, u + d, v + d + h],
        "north" => [u + d, v + d, u + d + w, v + d + h],
        "west" => [u + d + w, v + d, u + d + w + d, v + d + h],
        "south" => [u + d + w + d, v + d, u + 2.0 * d + 2.0 * w, v + d + h],
        "up" => [u + d + w, v + d, u + d, v],
        "down" => [u + d + 2.0 * w, v, u + d + w, v + d],
        _ => unreachable!(),
    };
    if mirror { [r[2], r[1], r[0], r[3]] } else { r }
}

struct Baker<'a> {
    model: &'a Model,
    by_name: HashMap<String, usize>,
    pose: &'a HashMap<String, BonePose>,
    world: HashMap<usize, Mat4>,
}

impl Baker<'_> {
    fn bone_matrix(&mut self, i: usize, depth: usize) -> Mat4 {
        if let Some(m) = self.world.get(&i) {
            return *m;
        }
        let b = &self.model.bones[i];
        let parent = match b.parent.as_ref().and_then(|p| self.by_name.get(&p.to_ascii_lowercase())) {
            Some(&p) if depth < 64 && p != i => self.bone_matrix(p, depth + 1),
            _ => Mat4::IDENTITY,
        };
        let pose = self.pose.get(&b.name.to_ascii_lowercase()).copied().unwrap_or_default();
        let pivot = flip(b.pivot);
        let local = Mat4::from_translation(flip(pose.position.into()))
            * Mat4::from_translation(pivot)
            * rot(Vec3::from(b.rotation) + pose.rotation)
            * Mat4::from_scale(pose.scale)
            * Mat4::from_translation(-pivot);
        let m = parent * local;
        self.world.insert(i, m);
        m
    }
}

fn cube(mesh: &mut EntityMesh, c: &Cube, bone: &Bone, m: Mat4, tex: Vec2) {
    let inflate = if c.inflate != 0.0 { c.inflate } else { bone.inflate };
    let size = Vec3::from(c.size);
    let o = Vec3::from(c.origin);
    // Right-handed min corner: X runs from -(ox + w) to -ox.
    let lo = Vec3::new(-(o.x + size.x), o.y, o.z) - Vec3::splat(inflate);
    let hi = Vec3::new(-o.x, o.y + size.y, o.z + size.z) + Vec3::splat(inflate);
    let cm = match (c.pivot, c.rotation) {
        (Some(p), Some(r)) => {
            let p = flip(p);
            m * Mat4::from_translation(p) * rot(r.into()) * Mat4::from_translation(-p)
        }
        // Without a pivot a cube turns about its own centre.
        (None, Some(r)) => {
            let p = (lo + hi) / 2.0;
            m * Mat4::from_translation(p) * rot(r.into()) * Mat4::from_translation(-p)
        }
        _ => m,
    };
    let mirror = c.mirror.unwrap_or(bone.mirror);
    for (name, corners) in FACES {
        let r = match &c.uv {
            CubeUv::Box(uv) => box_uv(name, *uv, size, mirror),
            CubeUv::PerFace(faces) => {
                let Some(&(uv, sz)) = faces.get(name) else { continue };
                if name == "up" || name == "down" {
                    [uv[0] + sz[0], uv[1] + sz[1], uv[0], uv[1]]
                } else {
                    [uv[0], uv[1], uv[0] + sz[0], uv[1] + sz[1]]
                }
            }
        };
        // Zero-area faces of flat cubes are still drawn (wings, ears), but
        // degenerate ones (both extents zero) are not.
        let pick = |k: [u8; 3]| Vec3::new([lo.x, hi.x][k[0] as usize], [lo.y, hi.y][k[1] as usize], [lo.z, hi.z][k[2] as usize]);
        let p: Vec<Vec3> = corners.iter().map(|k| cm.transform_point3(pick(*k))).collect();
        let n = (p[1] - p[0]).cross(p[3] - p[0]);
        if n.length_squared() < 1e-12 {
            continue;
        }
        // The cross product of TL->TR and TL->BL points into the box for an
        // outside-viewed clockwise quad; the outward normal is its opposite.
        let n = -n.normalize();
        let uvs = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]];
        let base = mesh.vertices.len() as u32;
        for (q, uv) in p.iter().zip(uvs) {
            // Face +Z and convert pixels to blocks.
            let w = Vec3::new(-q.x, q.y, -q.z) / 16.0;
            let nn = Vec3::new(-n.x, n.y, -n.z) * 127.0;
            mesh.vertices.push(EntityVertex {
                pos: w.into(),
                normal: [nn.x.round() as i8, nn.y.round() as i8, nn.z.round() as i8, 0],
                uv: [uv[0] / tex.x, uv[1] / tex.y],
            });
        }
        // The corners run clockwise seen from outside; triangles are wound
        // counter-clockwise like terrain faces.
        mesh.indices.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    }
}

/// Bakes the bones `include` accepts (lower-case names) in the given pose.
pub fn bake(model: &Model, pose: &HashMap<String, BonePose>, include: &dyn Fn(&str) -> bool) -> EntityMesh {
    let by_name = model.bones.iter().enumerate().map(|(i, b)| (b.name.to_ascii_lowercase(), i)).collect();
    let mut baker = Baker { model, by_name, pose, world: HashMap::new() };
    let mut mesh = EntityMesh::default();
    let tex = Vec2::new(model.texture_width.max(1.0), model.texture_height.max(1.0));
    for (i, b) in model.bones.iter().enumerate() {
        if b.never_render || b.cubes.is_empty() || !include(&b.name.to_ascii_lowercase()) {
            continue;
        }
        let mut m = baker.bone_matrix(i, 0);
        if let Some(r) = b.bind_pose_rotation {
            let p = flip(b.pivot);
            m = m * Mat4::from_translation(p) * rot(r.into()) * Mat4::from_translation(-p);
        }
        for c in &b.cubes {
            cube(&mut mesh, c, b, m, tex);
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(cube: Cube, bone_rot: [f32; 3]) -> Model {
        Model {
            identifier: "geometry.test".into(),
            parent: None,
            texture_width: 64.0,
            texture_height: 32.0,
            bones: vec![Bone { name: "body".into(), pivot: [0.0, 0.0, 0.0], rotation: bone_rot, cubes: vec![cube], ..Default::default() }],
        }
    }

    fn unit_cube(origin: [f32; 3]) -> Cube {
        Cube { origin, size: [4.0, 8.0, 2.0], uv: CubeUv::Box([0.0, 0.0]), inflate: 0.0, mirror: None, pivot: None, rotation: None }
    }

    #[test]
    fn a_box_becomes_six_outward_faces_in_blocks() {
        let m = bake(&model(unit_cube([-2.0, 0.0, -1.0]), [0.0; 3]), &HashMap::new(), &|_| true);
        assert_eq!(m.vertices.len(), 24);
        assert_eq!(m.indices.len(), 36);
        // 4 x 8 x 2 pixels, centred on the origin in X and Z.
        let max = m.vertices.iter().fold(Vec3::splat(-9.0), |a, v| a.max(Vec3::from(v.pos)));
        let min = m.vertices.iter().fold(Vec3::splat(9.0), |a, v| a.min(Vec3::from(v.pos)));
        assert!((max - Vec3::new(0.125, 0.5, 0.0625)).abs().max_element() < 1e-6);
        assert!((min - Vec3::new(-0.125, 0.0, -0.0625)).abs().max_element() < 1e-6);
        // Every normal points away from the box centre.
        let centre = (max + min) / 2.0;
        for q in m.vertices.chunks(4) {
            let c = q.iter().map(|v| Vec3::from(v.pos)).sum::<Vec3>() / 4.0;
            let n = Vec3::new(q[0].normal[0] as f32, q[0].normal[1] as f32, q[0].normal[2] as f32);
            assert!((c - centre).dot(n) > 0.0);
        }
    }

    #[test]
    fn file_x_is_mirrored_and_models_turn_to_face_plus_z() {
        // A cube at file +X and -Z (in front of a model facing -Z): after
        // the mirror and the half turn it sits at +X and +Z.
        let m = bake(&model(unit_cube([4.0, 0.0, -6.0]), [0.0; 3]), &HashMap::new(), &|_| true);
        let c = m.vertices.iter().map(|v| Vec3::from(v.pos)).sum::<Vec3>() / m.vertices.len() as f32;
        assert!(c.x > 0.0 && c.z > 0.0, "{c}");
    }

    #[test]
    fn box_uv_layout() {
        let s = Vec3::new(4.0, 8.0, 2.0);
        assert_eq!(box_uv("north", [0.0, 0.0], s, false), [2.0, 2.0, 6.0, 10.0]);
        assert_eq!(box_uv("east", [0.0, 0.0], s, false), [0.0, 2.0, 2.0, 10.0]);
        assert_eq!(box_uv("south", [0.0, 0.0], s, false), [8.0, 2.0, 12.0, 10.0]);
        assert_eq!(box_uv("up", [0.0, 0.0], s, false), [6.0, 2.0, 2.0, 0.0]);
        // Mirroring swaps east and west and flips U.
        assert_eq!(box_uv("east", [0.0, 0.0], s, true), [8.0, 2.0, 6.0, 10.0]);
    }

    #[test]
    fn bone_rotation_turns_cubes_about_the_pivot() {
        // A cube along +Y rotated 90 degrees about X lies along the Z axis.
        let m = bake(&model(unit_cube([-2.0, 0.0, -1.0]), [90.0, 0.0, 0.0]), &HashMap::new(), &|_| true);
        let max = m.vertices.iter().fold(Vec3::splat(-9.0), |a, v| a.max(Vec3::from(v.pos).abs()));
        assert!((max.z - 0.5).abs() < 1e-5 && max.y < 0.07, "{max}");
    }
}
