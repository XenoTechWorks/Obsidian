//! Local player: walking physics, collision, and block targeting.
//!
//! Movement runs at Bedrock's 20 ticks per second with the classic
//! constants (gravity 0.08, vertical drag 0.98, jump 0.42, ground friction
//! 0.546, walking acceleration 0.1, sprint x1.3, step height 0.6). These are
//! the values Bedrock and Java share in practice; they have not been
//! measured against Bedrock frame by frame, and there is no server
//! reconciliation yet (no networking).
//!
//! Collision uses [`obsidian_world::shape::collision_of`]: the model boxes,
//! except for blocks Bedrock lets you walk through (torches, buttons,
//! levers...) and the 1.5-block fences, walls and fence gates. Blocks with
//! no model yet (`Unsupported`) are not solid.

use std::collections::HashMap;

use glam::{DVec3, Vec3};
use obsidian_core::BlockPos;
use obsidian_world::shape::{self, Aabb, BlockShape};
use obsidian_world::{BlockId, BlockRegistry, ChunkMap};

pub const TICK: f64 = 1.0 / 20.0;
const HALF_WIDTH: f64 = 0.3;
const HEIGHT: f64 = 1.8;
pub const EYE: f64 = 1.62;
const STEP: f64 = 0.6;
pub const REACH: f64 = 6.0;

#[derive(Clone, Copy, Debug)]
pub struct Box3 {
    pub min: DVec3,
    pub max: DVec3,
}

impl Box3 {
    fn offset(self, d: DVec3) -> Self {
        Box3 { min: self.min + d, max: self.max + d }
    }

    pub fn intersects(&self, o: &Box3) -> bool {
        self.min.x < o.max.x && self.max.x > o.min.x && self.min.y < o.max.y && self.max.y > o.min.y && self.min.z < o.max.z && self.max.z > o.min.z
    }
}

/// Solid boxes of a block, in block units.
pub struct Collision<'a> {
    registry: &'a BlockRegistry,
    cache: HashMap<BlockId, Vec<Aabb>>,
}

impl<'a> Collision<'a> {
    pub fn new(registry: &'a BlockRegistry) -> Self {
        Self { registry, cache: HashMap::new() }
    }

    /// Collision boxes of a block that does not connect to neighbours.
    pub fn boxes(&mut self, id: BlockId) -> &[Aabb] {
        let registry = self.registry;
        self.cache.entry(id).or_insert_with(|| registry.with_state(id, |s| shape::collision_of(s, [false; 4])).unwrap_or_default())
    }

    /// Collision boxes at a position: fences, walls and panes reach toward
    /// the neighbours they connect to.
    fn boxes_at(&mut self, map: &ChunkMap, id: BlockId, x: i32, y: i32, z: i32) -> Vec<Aabb> {
        let registry = self.registry;
        let own = registry.shape(id);
        if own == BlockShape::Door {
            return registry
                .with_state(id, |s| {
                    let dy = if matches!(s.state("upper_block_bit"), Some(obsidian_world::StateValue::Byte(1))) { -1 } else { 1 };
                    let other = registry.state(map.block(BlockPos::new(x, y + dy, z)));
                    shape::door_boxes(s, other.as_ref()).into_iter().map(|b| Aabb::new(b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2])).collect()
                })
                .unwrap_or_default();
        }
        if !own.connects() {
            return self.boxes(id).to_vec();
        }
        let connect = [(0, -1), (1, 0), (0, 1), (-1, 0)].map(|(dx, dz)| {
            let nid = map.block(BlockPos::new(x + dx, y, z + dz));
            let n = registry.shape(nid);
            n == BlockShape::Cube
                || if own == BlockShape::Fence {
                    n == BlockShape::Fence || registry.with_state(nid, shape::is_fence_gate).unwrap_or(false)
                } else {
                    matches!(n, BlockShape::Wall | BlockShape::Pane)
                }
        });
        registry.with_state(id, |s| shape::collision_of(s, connect)).unwrap_or_default()
    }

    fn solids(&mut self, map: &ChunkMap, area: Box3) -> Vec<Box3> {
        let mut out = Vec::new();
        let (lo, hi) = (area.min.floor().as_ivec3(), area.max.floor().as_ivec3());
        for y in lo.y - 1..=hi.y {
            for z in lo.z..=hi.z {
                for x in lo.x..=hi.x {
                    let id = map.block(BlockPos::new(x, y, z));
                    if id.is_air() {
                        continue;
                    }
                    let base = DVec3::new(f64::from(x), f64::from(y), f64::from(z));
                    for b in self.boxes_at(map, id, x, y, z) {
                        let min = base + DVec3::new(b.min[0].into(), b.min[1].into(), b.min[2].into()) / 16.0;
                        let max = base + DVec3::new(b.max[0].into(), b.max[1].into(), b.max[2].into()) / 16.0;
                        out.push(Box3 { min, max });
                    }
                }
            }
        }
        out
    }
}

pub struct Player {
    /// Feet position.
    pub pos: DVec3,
    prev: DVec3,
    pub vel: DVec3,
    pub on_ground: bool,
    pub flying: bool,
    acc: f64,
}

impl Player {
    pub fn new(eye: DVec3) -> Self {
        let pos = eye - DVec3::Y * EYE;
        Self { pos, prev: pos, vel: DVec3::ZERO, on_ground: false, flying: true, acc: 0.0 }
    }

    pub fn aabb(&self) -> Box3 {
        Box3 { min: self.pos - DVec3::new(HALF_WIDTH, 0.0, HALF_WIDTH), max: self.pos + DVec3::new(HALF_WIDTH, HEIGHT, HALF_WIDTH) }
    }

    /// Interpolated eye position for rendering.
    pub fn eye(&self) -> DVec3 {
        self.prev.lerp(self.pos, (self.acc / TICK).clamp(0.0, 1.0)) + DVec3::Y * EYE
    }

    /// Advances by `dt` seconds of input. `wish` is the horizontal input
    /// direction (not normalised), `jump`/`sneak` the vertical keys.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, dt: f64, wish: Vec3, jump: bool, sprint: bool, map: &ChunkMap, col: &mut Collision<'_>, loaded: bool) {
        self.acc += dt;
        while self.acc >= TICK {
            self.acc -= TICK;
            self.prev = self.pos;
            // Do not fall into chunks that are not loaded yet.
            if loaded {
                self.tick(wish, jump, sprint, map, col);
            }
        }
    }

    fn tick(&mut self, wish: Vec3, jump: bool, sprint: bool, map: &ChunkMap, col: &mut Collision<'_>) {
        let wish = if wish.length_squared() > 0.0 { wish.normalize().as_dvec3() } else { DVec3::ZERO };
        let (friction, accel) = if self.on_ground { (0.546, 0.1) } else { (0.91, 0.02) };
        let accel = accel * if sprint { 1.3 } else { 1.0 };
        self.vel.x += wish.x * accel;
        self.vel.z += wish.z * accel;
        if jump && self.on_ground {
            self.vel.y = 0.42;
            if sprint {
                self.vel += wish * 0.2;
            }
        }
        let want = self.vel;
        let (moved, grounded) = self.move_and_collide(want, map, col);
        self.on_ground = grounded;
        if moved.x != want.x {
            self.vel.x = 0.0;
        }
        if moved.z != want.z {
            self.vel.z = 0.0;
        }
        if grounded || moved.y != want.y {
            self.vel.y = 0.0;
        }
        self.vel.y = (self.vel.y - 0.08) * 0.98;
        self.vel.x *= friction;
        self.vel.z *= friction;
    }

    fn sweep(start: Box3, d: DVec3, solids: &[Box3]) -> DVec3 {
        let mut b = start;
        let mut out = DVec3::ZERO;
        for axis in [1usize, 0, 2] {
            let mut m = d[axis];
            for s in solids {
                // Overlap on the other two axes?
                let others = (0..3).filter(|&a| a != axis).all(|a| b.min[a] < s.max[a] - 1e-7 && b.max[a] > s.min[a] + 1e-7);
                if !others {
                    continue;
                }
                if m > 0.0 && b.max[axis] <= s.min[axis] + 1e-7 {
                    m = m.min(s.min[axis] - b.max[axis]);
                } else if m < 0.0 && b.min[axis] >= s.max[axis] - 1e-7 {
                    m = m.max(s.max[axis] - b.min[axis]);
                }
            }
            let mut v = DVec3::ZERO;
            v[axis] = m;
            b = b.offset(v);
            out[axis] = m;
        }
        out
    }

    /// Moves by `d`, returning the movement made and whether the player
    /// ended standing on something.
    fn move_and_collide(&mut self, d: DVec3, map: &ChunkMap, col: &mut Collision<'_>) -> (DVec3, bool) {
        let start = self.aabb();
        let area = Box3 { min: start.min.min(start.min + d) - DVec3::splat(1.0), max: start.max.max(start.max + d) + DVec3::splat(1.0 + STEP) };
        let solids = col.solids(map, area);
        let moved = Self::sweep(start, d, &solids);
        // Step up onto slabs, stairs and single blocks below the step height.
        let blocked = (moved.x - d.x).abs() > 1e-9 || (moved.z - d.z).abs() > 1e-9;
        if blocked && (self.on_ground || d.y < 0.0 && moved.y > d.y) {
            let up = Self::sweep(start, DVec3::new(0.0, STEP, 0.0), &solids);
            let raised = start.offset(up);
            let across = Self::sweep(raised, DVec3::new(d.x, 0.0, d.z), &solids);
            let lifted = raised.offset(across);
            let down = Self::sweep(lifted, DVec3::new(0.0, -STEP - 0.01, 0.0), &solids);
            let stepped = up + across + down;
            if stepped.x.hypot(stepped.z) > moved.x.hypot(moved.z) + 1e-6 {
                self.pos += stepped;
                return (stepped, true);
            }
        }
        self.pos += moved;
        (moved, d.y < 0.0 && moved.y > d.y)
    }
}

/// First targeted block along a ray, and the face normal it was entered by.
pub fn raycast(map: &ChunkMap, registry: &BlockRegistry, origin: DVec3, dir: DVec3, reach: f64) -> Option<(BlockPos, [i32; 3])> {
    let dir = dir.normalize();
    let mut cell = origin.floor().as_ivec3();
    let step = dir.signum().as_ivec3();
    let inv = DVec3::new(1.0 / dir.x.abs(), 1.0 / dir.y.abs(), 1.0 / dir.z.abs());
    let next = |c: i32, o: f64, s: i32| if s > 0 { f64::from(c + 1) - o } else { o - f64::from(c) };
    let mut t_max = DVec3::new(next(cell.x, origin.x, step.x) * inv.x, next(cell.y, origin.y, step.y) * inv.y, next(cell.z, origin.z, step.z) * inv.z);
    let mut normal = [0; 3];
    let mut t = 0.0;
    while t <= reach {
        let pos = BlockPos::new(cell.x, cell.y, cell.z);
        let id = map.block(pos);
        if !id.is_air() && !matches!(registry.shape(id), BlockShape::Liquid | BlockShape::Air) {
            return Some((pos, normal));
        }
        let axis = if t_max.x < t_max.y && t_max.x < t_max.z {
            0
        } else if t_max.y < t_max.z {
            1
        } else {
            2
        };
        t = t_max[axis];
        cell[axis] += step[axis];
        t_max[axis] += inv[axis];
        normal = [0; 3];
        normal[axis] = -step[axis];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_core::{ChunkPos, Dimension};
    use obsidian_world::ChunkColumn;

    fn floor_world(registry: &BlockRegistry) -> ChunkMap {
        let stone = registry.intern_name("minecraft:stone");
        let mut map = ChunkMap::new(Dimension::Overworld);
        let mut c = ChunkColumn::new(ChunkPos::new(0, 0), Dimension::Overworld);
        for x in 0..16 {
            for z in 0..16 {
                c.set_block(BlockPos::new(x, 64, z), stone);
            }
        }
        c.set_block(BlockPos::new(10, 65, 8), stone); // a one-block step
        map.insert(c);
        map
    }

    #[test]
    fn falls_lands_and_steps_up() {
        let r = BlockRegistry::new();
        let map = floor_world(&r);
        let mut col = Collision::new(&r);
        let mut p = Player::new(DVec3::new(8.5, 70.0 + EYE, 8.5));
        p.flying = false;
        p.update(3.0, Vec3::ZERO, false, false, &map, &mut col, true);
        assert!(p.on_ground);
        assert!((p.pos.y - 65.0).abs() < 1e-6, "stands on the floor at {}", p.pos.y);
        // Walk east into the one-block step: too high to step, so blocked.
        p.update(2.0, Vec3::X, false, false, &map, &mut col, true);
        assert!(p.pos.x < 9.71 && p.pos.x > 9.6, "stopped at the block ({})", p.pos.x);
        // Jump onto it.
        for _ in 0..40 {
            p.update(TICK, Vec3::X, true, false, &map, &mut col, true);
        }
        assert!(p.pos.y >= 66.0 - 1e-6, "climbed ({})", p.pos.y);
    }

    #[test]
    fn walking_speed_is_bedrocks() {
        let r = BlockRegistry::new();
        let map = floor_world(&r);
        let mut col = Collision::new(&r);
        let mut p = Player::new(DVec3::new(1.5, 65.0 + EYE, 1.5));
        p.update(1.0, Vec3::ZERO, false, false, &map, &mut col, true);
        let start = p.pos.z;
        p.update(2.0, Vec3::Z, false, false, &map, &mut col, true);
        let v = (p.pos.z - start) / 2.0;
        assert!((3.9..4.4).contains(&v), "about 4.3 m/s, got {v}");
    }

    #[test]
    fn raycast_hits_the_floor_from_above() {
        let r = BlockRegistry::new();
        let map = floor_world(&r);
        let hit = raycast(&map, &r, DVec3::new(3.5, 67.0, 3.5), DVec3::NEG_Y, REACH).unwrap();
        assert_eq!(hit, (BlockPos::new(3, 64, 3), [0, 1, 0]));
        assert!(raycast(&map, &r, DVec3::new(3.5, 80.0, 3.5), DVec3::NEG_Y, REACH).is_none());
    }
}
