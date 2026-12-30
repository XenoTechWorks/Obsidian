//! Chunk streaming: decides which columns to load, loads or generates them
//! on worker threads, meshes them once their neighbours are known, and keeps
//! the renderer's meshes in step.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use obsidian_assets::TextureSet;
use obsidian_assets::biome::BiomeTable;
use obsidian_core::{ChunkPos, Dimension};
use obsidian_mesh::{Neighborhood, SectionMesh, mesh_section};
use obsidian_render::{MeshId, Renderer};
use obsidian_world::generator::ChunkGenerator;
use obsidian_world::{BlockRegistry, ChunkColumn, ChunkMap};

/// Where columns come from.
pub enum Source {
    Generator(Box<dyn ChunkGenerator>),
    /// A saved Bedrock world. `available` lists the columns it contains;
    /// anything else is permanently absent (and meshes as air).
    Level { world: Box<obsidian_level::World>, available: HashSet<ChunkPos> },
}

impl Source {
    fn has(&self, pos: ChunkPos) -> bool {
        match self {
            Source::Generator(_) => true,
            Source::Level { available, .. } => available.contains(&pos),
        }
    }
}

enum Job {
    Load(ChunkPos),
    Mesh(ChunkPos, Box<Neighborhood>, Vec<i8>),
}

enum Done {
    Loaded(ChunkPos, Option<ChunkColumn>, Vec<obsidian_level::Actor>),
    Meshed(ChunkPos, Vec<(i8, SectionMesh)>, usize, f64),
}

pub fn mesh_id(pos: ChunkPos, y: i8) -> MeshId {
    ((pos.x as u64 & 0xff_ffff) << 40) | ((pos.z as u64 & 0xff_ffff) << 16) | u64::from(y as u8)
}

#[derive(Default, Clone, Copy)]
pub struct StreamStats {
    pub loaded: usize,
    pub meshed: usize,
    pub loading: usize,
    pub meshing: usize,
    pub load_errors: usize,
    /// Sections meshed since start, and worker time spent on them.
    pub sections_meshed: usize,
    pub mesh_ms_total: f64,
}

pub struct Streamer {
    pub map: ChunkMap,
    /// Actors saved in each loaded column.
    pub actors: HashMap<ChunkPos, Vec<obsidian_level::Actor>>,
    source: Arc<Source>,
    registry: Arc<BlockRegistry>,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    loading: HashSet<ChunkPos>,
    meshing: HashSet<ChunkPos>,
    /// Columns with meshes uploaded, and the section Ys that have one.
    meshed: HashMap<ChunkPos, Vec<i8>>,
    /// Meshed columns to rebuild after an edit (light reaches 15 blocks, so
    /// the neighbours of an edited column are included).
    dirty: HashSet<ChunkPos>,
    view_distance: i32,
    load_errors: usize,
    max_in_flight: usize,
    sections_meshed: usize,
    mesh_ms_total: f64,
    /// Edited positions not yet written to the world.
    unsaved: HashSet<obsidian_core::BlockPos>,
    last_save: std::time::Instant,
}

/// How often edits are written to a writable world.
const SAVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

impl Streamer {
    pub fn new(source: Source, registry: Arc<BlockRegistry>, textures: Arc<TextureSet>, biomes: Arc<BiomeTable>, view_distance: i32, threads: usize) -> Self {
        let (job_tx, job_rx) = crossbeam_channel::unbounded::<Job>();
        let (done_tx, done_rx) = crossbeam_channel::unbounded::<Done>();
        let source = Arc::new(source);
        for i in 0..threads {
            let (rx, tx) = (job_rx.clone(), done_tx.clone());
            let (source, registry, textures, biomes) = (source.clone(), registry.clone(), textures.clone(), biomes.clone());
            std::thread::Builder::new()
                .name(format!("chunk-worker-{i}"))
                .spawn(move || worker(rx, tx, source, registry, textures, biomes))
                .expect("spawn chunk worker");
        }
        Self {
            map: ChunkMap::new(Dimension::Overworld),
            actors: HashMap::new(),
            source,
            registry,
            jobs: job_tx,
            done: done_rx,
            loading: HashSet::new(),
            meshing: HashSet::new(),
            meshed: HashMap::new(),
            dirty: HashSet::new(),
            sections_meshed: 0,
            mesh_ms_total: 0.0,
            view_distance,
            load_errors: 0,
            max_in_flight: threads * 4,
            unsaved: HashSet::new(),
            last_save: std::time::Instant::now(),
        }
    }

    fn writable_world(&self) -> Option<&obsidian_level::World> {
        match &*self.source {
            Source::Level { world, .. } if world.writable() => Some(world),
            _ => None,
        }
    }

    /// Writes edited blocks into the world (if it was opened writable).
    pub fn save(&mut self) {
        self.last_save = std::time::Instant::now();
        if self.unsaved.is_empty() {
            return;
        }
        let Some(world) = self.writable_world() else {
            self.unsaved.clear();
            return;
        };
        let positions: Vec<_> = self.unsaved.iter().copied().collect();
        let map = &self.map;
        match world.save_blocks(map.dimension(), &|c| map.get(c).cloned(), &positions, &self.registry) {
            Ok(report) => {
                tracing::info!(blocks = positions.len(), subchunks = report.subchunks, block_entities_removed = report.block_entities_removed, "saved edits");
                self.unsaved.clear();
            }
            // Kept for the next attempt.
            Err(e) => tracing::error!("saving the world failed: {e}"),
        }
    }

    /// A loaded column with its neighbours, once every neighbour the world
    /// has is loaded too.
    pub fn neighborhood(&self, p: ChunkPos) -> Option<Neighborhood> {
        let mut columns: [[Option<Arc<ChunkColumn>>; 3]; 3] = Default::default();
        for dz in -1..=1i32 {
            for dx in -1..=1i32 {
                let n = p.offset(dx, dz);
                match self.map.get(n) {
                    Some(c) => columns[(dz + 1) as usize][(dx + 1) as usize] = Some(c.clone()),
                    None if (dx, dz) == (0, 0) || self.source.has(n) => return None,
                    None => {}
                }
            }
        }
        Some(Neighborhood { columns })
    }

    pub fn registry(&self) -> &Arc<BlockRegistry> {
        &self.registry
    }

    pub fn stats(&self) -> StreamStats {
        StreamStats {
            loaded: self.map.len(),
            meshed: self.meshed.len(),
            loading: self.loading.len(),
            meshing: self.meshing.len(),
            load_errors: self.load_errors,
            sections_meshed: self.sections_meshed,
            mesh_ms_total: self.mesh_ms_total,
        }
    }

    /// True once every column the source has within view is meshed.
    pub fn settled(&self, center: ChunkPos) -> bool {
        if !self.loading.is_empty() || !self.meshing.is_empty() {
            return false;
        }
        let r = self.view_distance;
        (-r..=r).all(|dz| {
            (-r..=r).all(|dx| {
                let p = center.offset(dx, dz);
                !self.source.has(p) || self.meshed.contains_key(&p)
            })
        })
    }

    /// Section Ys with meshes, per meshed column.
    pub fn meshed_sections(&self) -> impl Iterator<Item = (ChunkPos, &[i8])> {
        self.meshed.iter().map(|(p, ys)| (*p, ys.as_slice()))
    }

    /// Changes a block, schedules the affected meshes for rebuilding and,
    /// for a writable world, the change for saving.
    pub fn set_block(&mut self, pos: obsidian_core::BlockPos, block: obsidian_world::BlockId) -> bool {
        if !self.map.set_block(pos, block) {
            return false;
        }
        if self.writable_world().is_some() {
            self.unsaved.insert(pos);
        }
        let c = pos.chunk();
        for dz in -1..=1 {
            for dx in -1..=1 {
                let p = c.offset(dx, dz);
                if self.meshed.contains_key(&p) {
                    self.dirty.insert(p);
                }
            }
        }
        true
    }

    /// Per-frame update: apply finished work, queue new work around `center`.
    pub fn update(&mut self, center: ChunkPos, renderer: &mut Renderer) {
        for done in self.done.try_iter().collect::<Vec<_>>() {
            match done {
                Done::Loaded(pos, column, actors) => {
                    self.loading.remove(&pos);
                    match column {
                        Some(c) => {
                            self.map.insert(c);
                            if !actors.is_empty() {
                                self.actors.insert(pos, actors);
                            }
                        }
                        None => self.load_errors += 1,
                    }
                }
                Done::Meshed(pos, sections, count, ms) => {
                    self.meshing.remove(&pos);
                    self.sections_meshed += count;
                    self.mesh_ms_total += ms;
                    if !self.map.contains(pos) {
                        continue; // unloaded while meshing
                    }
                    let old = self.meshed.remove(&pos).unwrap_or_default();
                    for y in old {
                        renderer.remove_mesh(mesh_id(pos, y));
                    }
                    let mut ys = Vec::new();
                    for (y, mesh) in &sections {
                        if let Err(e) = renderer.upload_mesh(mesh_id(pos, *y), mesh) {
                            tracing::error!(?pos, y, "mesh upload failed: {e}");
                            continue;
                        }
                        ys.push(*y);
                    }
                    self.meshed.insert(pos, ys);
                }
            }
        }

        let r = self.view_distance;
        // Unload far columns (with a margin so walking back and forth does
        // not thrash).
        let far: Vec<ChunkPos> = self.map.positions().filter(|p| p.chebyshev(center) > r + 2).collect();
        // Edits must be written before their column is dropped.
        if self.last_save.elapsed() >= SAVE_INTERVAL || self.unsaved.iter().any(|p| far.contains(&p.chunk())) {
            self.save();
        }
        for pos in far {
            self.map.remove(pos);
            self.actors.remove(&pos);
            self.dirty.remove(&pos);
            if let Some(ys) = self.meshed.remove(&pos) {
                for y in ys {
                    renderer.remove_mesh(mesh_id(pos, y));
                }
            }
        }

        // Load: view distance plus one ring, so edge columns can be meshed.
        let mut wanted: Vec<ChunkPos> = Vec::new();
        for dz in -(r + 1)..=(r + 1) {
            for dx in -(r + 1)..=(r + 1) {
                let p = center.offset(dx, dz);
                if self.source.has(p) && !self.map.contains(p) && !self.loading.contains(&p) {
                    wanted.push(p);
                }
            }
        }
        wanted.sort_by_key(|p| (p.x - center.x).pow(2) + (p.z - center.z).pow(2));
        for p in wanted {
            if self.loading.len() + self.meshing.len() >= self.max_in_flight {
                break;
            }
            self.loading.insert(p);
            let _ = self.jobs.send(Job::Load(p));
        }

        // Mesh: loaded columns within view whose neighbours are all resolved;
        // edited columns first.
        let mut ready: Vec<ChunkPos> = self
            .map
            .positions()
            .filter(|p| p.chebyshev(center) <= r && (!self.meshed.contains_key(p) || self.dirty.contains(p)) && !self.meshing.contains(p))
            .filter(|p| {
                (-1..=1).all(|dz| (-1..=1).all(|dx| {
                    let n = p.offset(dx, dz);
                    self.map.contains(n) || !self.source.has(n)
                }))
            })
            .collect();
        ready.sort_by_key(|p| (!self.dirty.contains(p), (p.x - center.x).pow(2) + (p.z - center.z).pow(2)));
        for p in ready {
            if self.loading.len() + self.meshing.len() >= self.max_in_flight && !self.dirty.contains(&p) {
                break;
            }
            self.dirty.remove(&p);
            let mut columns: [[Option<Arc<ChunkColumn>>; 3]; 3] = Default::default();
            for dz in -1..=1i32 {
                for dx in -1..=1i32 {
                    columns[(dz + 1) as usize][(dx + 1) as usize] = self.map.get(p.offset(dx, dz)).cloned();
                }
            }
            let ys: Vec<i8> = columns[1][1].as_ref().map(|c| c.subchunks().map(|(y, _)| y).collect()).unwrap_or_default();
            if ys.is_empty() {
                self.meshed.insert(p, Vec::new());
                continue;
            }
            self.meshing.insert(p);
            let _ = self.jobs.send(Job::Mesh(p, Box::new(Neighborhood { columns }), ys));
        }
    }
}

fn worker(jobs: Receiver<Job>, done: Sender<Done>, source: Arc<Source>, registry: Arc<BlockRegistry>, textures: Arc<TextureSet>, biomes: Arc<BiomeTable>) {
    for job in jobs {
        let result = match job {
            Job::Load(pos) => {
                let (column, actors) = match &*source {
                    Source::Generator(g) => (Some(g.generate(pos)), Vec::new()),
                    Source::Level { world, .. } => match world.load_column(pos, Dimension::Overworld, &registry) {
                        Ok(c) => {
                            let actors = world.actors(pos, Dimension::Overworld).unwrap_or_else(|e| {
                                tracing::warn!(?pos, "cannot load actors: {e}");
                                Vec::new()
                            });
                            (c, actors)
                        }
                        Err(e) => {
                            tracing::warn!(?pos, "cannot load chunk: {e}");
                            (None, Vec::new())
                        }
                    },
                };
                Done::Loaded(pos, column, actors)
            }
            Job::Mesh(pos, hood, ys) => {
                let t = std::time::Instant::now();
                let count = ys.len();
                let meshes = ys.into_iter().filter_map(|y| mesh_section(&hood, y, &registry, &textures, &biomes).map(|m| (y, m))).collect();
                Done::Meshed(pos, meshes, count, t.elapsed().as_secs_f64() * 1000.0)
            }
        };
        if done.send(result).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_core::BlockPos;

    /// Edits through the streamer land in the world on save, and only when
    /// it was opened writable. Uses a copy of `OBSIDIAN_TEST_WORLD`.
    #[test]
    fn edits_are_saved_to_a_writable_world_if_available() {
        let Ok(src) = std::env::var("OBSIDIAN_TEST_WORLD") else { return };
        let dst = std::env::temp_dir().join(format!("obsidian-streamer-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        std::fs::create_dir_all(dst.join("db")).unwrap();
        std::fs::copy(std::path::Path::new(&src).join("level.dat"), dst.join("level.dat")).unwrap();
        for e in std::fs::read_dir(std::path::Path::new(&src).join("db")).unwrap() {
            let e = e.unwrap();
            if e.file_name() != "LOCK" {
                std::fs::copy(e.path(), dst.join("db").join(e.file_name())).unwrap();
            }
        }
        let registry = Arc::new(BlockRegistry::new());
        let chunk = ChunkPos::new(0, 0);
        let pos = BlockPos::new(5, 150, 5);
        let gold = registry.intern_name("minecraft:gold_block");
        for writable in [false, true] {
            let world = if writable { obsidian_level::World::open_writable(&dst) } else { obsidian_level::World::open(&dst) }.unwrap();
            let column = world.load_column(chunk, Dimension::Overworld, &registry).unwrap().unwrap();
            let available = [chunk].into_iter().collect();
            let mut s = Streamer::new(Source::Level { world: Box::new(world), available }, registry.clone(), Arc::new(TextureSet::placeholders()), Arc::new(BiomeTable::fallback()), 2, 1);
            s.map.insert(column);
            assert!(s.set_block(pos, gold));
            s.save();
            drop(s);
            let back = obsidian_level::World::open(&dst).unwrap().load_column(chunk, Dimension::Overworld, &registry).unwrap().unwrap();
            assert_eq!(back.block(pos) == gold, writable, "writable = {writable}");
        }
        std::fs::remove_dir_all(&dst).unwrap();
    }
}
