//! Obsidian client.
//!
//! ```text
//! obsidian [options]            open a window and fly around
//! obsidian info <world dir>     print a Bedrock world's level.dat summary
//! ```
//!
//! See `obsidian --help` for options.

mod assets;
mod audio;
mod camera;
mod entities;
mod frustum;
mod hud;
mod player;
mod streaming;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use glam::{DVec3, Vec3};
use obsidian_assets::TextureSet;
use obsidian_core::BlockPos;
use obsidian_world::{BlockId, BlockShape, BlockState, StateValue};
use player::{Collision, Player};
use obsidian_assets::biome::BiomeTable;
use obsidian_core::{ChunkPos, Dimension};
use obsidian_platform::winit::application::ApplicationHandler;
use obsidian_platform::winit::dpi::PhysicalSize;
use obsidian_platform::winit::event::{DeviceEvent, DeviceId, MouseButton, WindowEvent};
use obsidian_platform::winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use obsidian_platform::winit::keyboard::KeyCode;
use obsidian_platform::winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use obsidian_platform::winit::window::{Window, WindowId};
use obsidian_platform::{Input, set_cursor_grab};
use obsidian_render::{Draw, FrameInput, Renderer, RendererOptions};
use obsidian_world::BlockRegistry;
use obsidian_world::generator::{FlatGenerator, TestTerrainGenerator};

use crate::camera::Camera;
use crate::frustum::Frustum;
use crate::streaming::{Source, Streamer, mesh_id};

const HELP: &str = "\
Obsidian: an independent Minecraft Bedrock Edition engine (early development)

USAGE:
    obsidian [OPTIONS]
    obsidian info <WORLD_DIR>
    obsidian assets [--assets <DIR>] [--world <DIR>]   Report what the asset importer finds
    obsidian connect <HOST[:PORT]>   Ping a server and run the first connection steps
                                     (RakNet + network settings; login is not implemented)

WORLD (pick one; default is --test-terrain):
    --world <DIR>          Open a Bedrock world folder (contains level.dat and db/); block
                           changes are saved into it (see --read-only)
    --read-only            Do not save changes to the world (also implied by --capture
                           and --benchmark, and when the world is open in Bedrock/BDS)
    --flat                 Bedrock's default superflat layers
    --mute                 No sound (also implied by --capture and --benchmark)
    --inventory            Start with the inventory screen open
    --time <TICKS>         Time of day (0 sunrise, 6000 noon, 12000 sunset, 18000
                           midnight); default: the world's time, or noon
    --freeze-time          Stop the day/night cycle
    --msaa <N>             Multisample anti-aliasing: 1, 2, 4 (default) or 8
    --shadows <RES>        Shadow map resolution (default 4096; 0 = no shadows)
    --shadow-distance <B>  Shadowed radius in blocks (default 96)
    --test-terrain         Engine test terrain (not Bedrock world generation)
    --seed <N>             Seed for --test-terrain [default: 1]

ASSETS:
    --assets <DIR>         Bedrock installation to import from (a folder with resource_packs/,
                           e.g. an MCPELauncher version folder). Default: $OBSIDIAN_BEDROCK_DIR,
                           else the MCPELauncher version matching Obsidian's target (or newest).
    --pack <DIR>           Extra resource pack on top of vanilla (repeatable)
    --no-assets            Use generated missing-texture patterns

VIEW:
    --view-distance <N>    Chunk radius [default: 8]
    --pos <X,Y,Z>          Start position
    --look <YAW,PITCH>     Start orientation in degrees (Bedrock convention)

RENDERING:
    --gpu <INDEX>          Use a specific GPU (indices are logged at startup)
    --no-vsync             Present without waiting for vblank
    --validation           Enable the Vulkan validation layer (default in debug builds)
    --no-validation        Disable it
    --capture <FILE.png>   Save a screenshot once the view has loaded, then exit
    --benchmark <SECS>     Fly forward for SECS seconds, print frame and meshing statistics, exit
    --size <WxH>           Window size [default: 1280x720]

OTHER:
    --threads <N>          Chunk worker threads [default: half the CPUs, at most 4]
    --log-file <FILE>      Also write the log to a file (filter: OBSIDIAN_LOG)

CONTROLS:
    Click to capture the mouse, Esc to release. F toggles flying/walking.
    Flying: WASD move, Space/Shift up/down, Ctrl faster, wheel changes speed.
    Walking: WASD, Space jump, Ctrl sprint.
    Left click breaks the targeted block, right click places the selected one,
    middle click picks it; 1-9 select a slot; E opens the inventory (wheel
    pages, click puts a block in the selected slot). Edits stay in memory only.
    F2 screenshot.
";

enum WorldChoice {
    Test(u32),
    Flat,
    Level(PathBuf),
}

struct Args {
    world: WorldChoice,
    assets: Option<PathBuf>,
    no_assets: bool,
    mute: bool,
    read_only: bool,
    inventory: bool,
    /// Time of day in ticks; None = the world's own time (noon otherwise).
    time: Option<f64>,
    freeze_time: bool,
    msaa: u32,
    shadow_resolution: u32,
    shadow_distance: f32,
    packs: Vec<PathBuf>,
    view_distance: i32,
    pos: Option<DVec3>,
    look: Option<(f32, f32)>,
    gpu: Option<usize>,
    vsync: bool,
    validation: bool,
    capture: Option<PathBuf>,
    benchmark: Option<f32>,
    size: (u32, u32),
    threads: usize,
    log_file: Option<PathBuf>,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args {
        world: WorldChoice::Test(1),
        assets: None,
        no_assets: false,
        mute: false,
        read_only: false,
        inventory: false,
        time: None,
        freeze_time: false,
        msaa: 4,
        shadow_resolution: 4096,
        shadow_distance: 96.0,
        packs: Vec::new(),
        view_distance: 8,
        pos: None,
        look: None,
        gpu: None,
        vsync: true,
        validation: cfg!(debug_assertions),
        capture: None,
        benchmark: None,
        size: (1280, 720),
        threads: std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4)),
        log_file: None,
    };
    let mut seed = 1;
    let mut test = true;
    while let Some(arg) = it.next() {
        let mut value = || it.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "--world" => {
                a.world = WorldChoice::Level(value()?.into());
                test = false;
            }
            "--flat" => {
                a.world = WorldChoice::Flat;
                test = false;
            }
            "--test-terrain" => test = true,
            "--seed" => seed = value()?.parse()?,
            "--assets" => a.assets = Some(value()?.into()),
            "--no-assets" => a.no_assets = true,
            "--mute" => a.mute = true,
            "--read-only" => a.read_only = true,
            "--inventory" => a.inventory = true,
            "--time" => a.time = Some(value()?.parse()?),
            "--freeze-time" => a.freeze_time = true,
            "--msaa" => a.msaa = value()?.parse()?,
            "--shadows" => a.shadow_resolution = value()?.parse()?,
            "--shadow-distance" => a.shadow_distance = value()?.parse()?,
            "--pack" => a.packs.push(value()?.into()),
            "--view-distance" => a.view_distance = value()?.parse::<i32>()?.clamp(2, 64),
            "--pos" => {
                let v: Vec<f64> = value()?.split(',').map(str::parse).collect::<Result<_, _>>()?;
                let [x, y, z] = v[..] else { bail!("--pos takes X,Y,Z") };
                a.pos = Some(DVec3::new(x, y, z));
            }
            "--look" => {
                let v: Vec<f32> = value()?.split(',').map(str::parse).collect::<Result<_, _>>()?;
                let [yaw, pitch] = v[..] else { bail!("--look takes YAW,PITCH") };
                a.look = Some((yaw, pitch));
            }
            "--gpu" => a.gpu = Some(value()?.parse()?),
            "--no-vsync" => a.vsync = false,
            "--validation" => a.validation = true,
            "--no-validation" => a.validation = false,
            "--capture" => a.capture = Some(value()?.into()),
            "--benchmark" => a.benchmark = Some(value()?.parse()?),
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').context("--size takes WxH")?;
                a.size = (w.parse()?, h.parse()?);
            }
            "--threads" => a.threads = value()?.parse::<usize>()?.max(1),
            "--log-file" => a.log_file = Some(value()?.into()),
            other => bail!("unknown option {other:?} (see --help)"),
        }
    }
    if test && matches!(a.world, WorldChoice::Test(_)) {
        a.world = WorldChoice::Test(seed);
    }
    Ok(a)
}

fn info(path: &str) -> Result<()> {
    let world = obsidian_level::World::open(path)?;
    let l = world.level();
    println!("name:              {}", l.level_name);
    println!("storage version:   {}", l.storage_version);
    println!("last opened with:  {:?}", l.last_opened_with);
    println!("generator:         {:?}", l.generator);
    println!("seed:              {:?}", l.seed);
    println!("spawn:             {:?}", l.spawn);
    for dim in [Dimension::Overworld, Dimension::Nether, Dimension::End] {
        println!("{dim:?} chunks: {}", world.chunk_positions(dim)?.len());
    }
    Ok(())
}

struct App {
    args: Args,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    streamer: Option<Streamer>,
    entities: entities::Entities,
    textures: Arc<TextureSet>,
    biomes: Arc<BiomeTable>,
    texture_generation: u64,
    last_texture_upload: Instant,
    camera: Camera,
    input: Input,
    grabbed: bool,
    speed: f32,
    last_frame: Instant,
    title_timer: Instant,
    frames: u32,
    started: Instant,
    capture_requested: bool,
    snap_to_surface: bool,
    error: Option<anyhow::Error>,
    player: Player,
    hotbar: Vec<BlockState>,
    selected: usize,
    /// What the uploaded HUD mesh was built from.
    hud_key: Option<HudKey>,
    sounds: Arc<obsidian_assets::sound::SoundTable>,
    audio: Option<audio::Audio>,
    sound_seed: u32,
    /// Ticks; advances 20 per second unless frozen.
    time_of_day: f64,
    /// Inventory screen: open, page, and the block list (built on first open).
    inventory_open: bool,
    inventory_page: usize,
    inventory_items: Vec<BlockState>,
    target: Option<(BlockPos, [i32; 3])>,
    bench: Option<Bench>,
}

/// Block choices for 1-9.
fn default_hotbar() -> Vec<BlockState> {
    let slab = BlockState::new("minecraft:oak_slab", vec![("minecraft:vertical_half".into(), StateValue::String("bottom".into()))]);
    let torch = BlockState::new("minecraft:torch", vec![("torch_facing_direction".into(), StateValue::String("top".into()))]);
    let mut v: Vec<BlockState> = ["stone", "dirt", "oak_planks", "cobblestone", "glass", "oak_log"].iter().map(|n| BlockState::simple(&format!("minecraft:{n}"))).collect();
    v.push(torch);
    v.push(slab);
    v.push(BlockState::simple("minecraft:oak_fence"));
    v
}

/// Window size, selected slot, hotbar, texture generation, and the open
/// inventory's page and hovered slot: the HUD mesh is rebuilt when any change.
type HudKey = (u32, u32, usize, Vec<BlockState>, u64, Option<(usize, Option<usize>)>);

#[derive(Default)]
struct Bench {
    frame_ms: Vec<f32>,
    started: Option<Instant>,
    sections_at_start: usize,
}

impl App {
    /// Every placeable block the imported pack defines (blocks.json), with
    /// default states, in name order. Blocks Obsidian cannot draw yet and
    /// liquids are left out. Bedrock's creative categories are not used yet.
    fn inventory_list(&self) -> Vec<BlockState> {
        let Some(streamer) = self.streamer.as_ref() else { return Vec::new() };
        let registry = streamer.registry();
        self.textures
            .defined_blocks()
            .into_iter()
            .map(|n| BlockState::new(n, Vec::new()))
            .filter(|st| {
                let id = registry.intern(st.clone());
                !matches!(registry.shape(id), BlockShape::Air | BlockShape::Liquid | BlockShape::Unsupported) && !self.textures.block(st.name()).placeholder
            })
            .collect()
    }

    /// Plays a block's sound event (`break`, `place`) with Bedrock's random
    /// variant and pitch range.
    fn block_sound(sounds: &obsidian_assets::sound::SoundTable, audio: Option<&audio::Audio>, seed: &mut u32, block: &str, event: &str) {
        let Some(audio) = audio else { return };
        let Some(ev) = sounds.block_event(block, event) else { return };
        // xorshift: variety only, not security relevant.
        let mut next = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            *seed
        };
        let variant = &ev.variants[next() as usize % ev.variants.len()];
        let t = (next() % 1000) as f32 / 1000.0;
        let pitch = ev.pitch.0 + (ev.pitch.1 - ev.pitch.0) * t;
        if let Some(clip) = sounds.clip(variant) {
            audio.play(clip, ev.volume, pitch);
        }
    }

    fn new(args: Args) -> Result<Self> {
        let assets::Loaded { textures, biomes, sounds, entities } = assets::load(args.assets.as_deref(), args.no_assets, &args.packs)?;
        let (pos, look) = (args.pos, args.look);
        let start_inventory = args.inventory;
        let args_time = args.time;
        let args_no_sound = args.mute || args.capture.is_some() || args.benchmark.is_some();
        let camera = Camera::new(pos.unwrap_or(DVec3::new(0.5, 100.0, 0.5)), look.map_or(-45.0, |l| l.0), look.map_or(25.0, |l| l.1));
        let camera_eye = camera.position;
        let args_bench = args.benchmark.is_some();
        Ok(Self {
            args,
            window: None,
            renderer: None,
            streamer: None,
            entities: entities::Entities::new(entities, textures.clone()),
            textures,
            biomes,
            texture_generation: 0,
            last_texture_upload: Instant::now(),
            camera,
            input: Input::new(),
            grabbed: false,
            speed: 10.0,
            last_frame: Instant::now(),
            title_timer: Instant::now(),
            frames: 0,
            started: Instant::now(),
            capture_requested: false,
            snap_to_surface: pos.is_none(),
            error: None,
            player: Player::new(camera_eye),
            hotbar: default_hotbar(),
            selected: 0,
            hud_key: None,
            sounds,
            audio: if args_no_sound { None } else {
                match audio::Audio::open() {
                    Ok(a) => Some(a),
                    Err(e) => {
                        tracing::warn!("no sound: {e:#}");
                        None
                    }
                }
            },
            sound_seed: 0x2545_f491,
            time_of_day: args_time.unwrap_or(6000.0),
            inventory_open: start_inventory,
            inventory_page: 0,
            inventory_items: Vec::new(),
            target: None,
            bench: args_bench.then(Bench::default),
        })
    }

    fn init(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let attrs = Window::default_attributes()
            .with_title("Obsidian")
            .with_inner_size(PhysicalSize::new(self.args.size.0, self.args.size.1));
        let window = Arc::new(event_loop.create_window(attrs)?);
        let size = window.inner_size();
        let options = RendererOptions {
            vsync: self.args.vsync,
            validation: self.args.validation,
            gpu_index: self.args.gpu,
            msaa: self.args.msaa,
            shadow_resolution: self.args.shadow_resolution,
            shadow_distance: self.args.shadow_distance,
        };
        let display = window.display_handle()?.as_raw();
        let handle = window.window_handle()?.as_raw();
        // SAFETY: the window is kept alive in `self.window` for as long as the
        // renderer exists (the renderer is dropped first in `exiting`).
        let renderer = unsafe { Renderer::new(display, handle, (size.width, size.height), &options)? };
        tracing::info!(gpu = renderer.device_name(), "renderer ready");

        let registry = Arc::new(BlockRegistry::new());
        let source = match &self.args.world {
            WorldChoice::Test(seed) => Source::Generator(Box::new(TestTerrainGenerator::new(&registry, *seed))),
            WorldChoice::Flat => {
                if self.args.pos.is_none() {
                    self.camera.position = DVec3::new(0.5, -55.0, 0.5);
                }
                Source::Generator(Box::new(FlatGenerator::bedrock_default(&registry)))
            }
            WorldChoice::Level(path) => {
                let read_only = self.args.read_only || self.args.capture.is_some() || self.args.benchmark.is_some();
                let world = if read_only {
                    obsidian_level::World::open(path)
                } else {
                    match obsidian_level::World::open_writable(path) {
                        Err(obsidian_level::Error::Db(obsidian_leveldb::Error::Locked)) => {
                            tracing::warn!("the world is open in another program (Bedrock or a server): opening it read-only, changes will not be saved");
                            obsidian_level::World::open(path)
                        }
                        other => other,
                    }
                }
                .with_context(|| format!("cannot open world {}", path.display()))?;
                let available: HashSet<ChunkPos> = world.chunk_positions(Dimension::Overworld)?.into_iter().collect();
                tracing::info!(name = world.level().level_name, chunks = available.len(), saving = world.writable(), "opened Bedrock world");
                if self.args.time.is_none()
                    && let Some(t) = world.level().root.get_i64("Time")
                {
                    self.time_of_day = (t.rem_euclid(24000)) as f64;
                }
                if self.args.pos.is_none() {
                    let start = world.level().spawn.map(|(x, _, z)| ChunkPos::new(x >> 4, z >> 4)).filter(|c| available.contains(c));
                    // Spawn chunk if saved, else the middle of the saved area.
                    let c = start.unwrap_or_else(|| {
                        let n = available.len().max(1) as i64;
                        let (sx, sz) = available.iter().fold((0i64, 0i64), |(x, z), c| (x + i64::from(c.x), z + i64::from(c.z)));
                        ChunkPos::new((sx / n) as i32, (sz / n) as i32)
                    });
                    self.camera.position = DVec3::new(f64::from(c.min_block_x()) + 8.5, 120.0, f64::from(c.min_block_z()) + 8.5);
                }
                Source::Level { world: Box::new(world), available }
            }
        };
        self.streamer = Some(Streamer::new(source, registry, self.textures.clone(), self.biomes.clone(), self.args.view_distance, self.args.threads));
        self.renderer = Some(renderer);
        self.window = Some(window);
        self.started = Instant::now();
        Ok(())
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        let window = self.window.clone().expect("window");

        // Input.
        if self.input.pressed(KeyCode::Escape) && self.grabbed {
            self.grabbed = set_cursor_grab(&window, false);
        }
        if self.input.pressed(KeyCode::KeyE) || (self.inventory_open && self.input.pressed(KeyCode::Escape)) {
            self.inventory_open = !self.inventory_open;
            if self.inventory_open && self.inventory_items.is_empty() {
                self.inventory_items = self.inventory_list();
            }
            self.grabbed = set_cursor_grab(&window, !self.inventory_open);
            self.input.end_frame();
        }
        if self.inventory_open && self.inventory_items.is_empty() {
            self.inventory_items = self.inventory_list();
        }
        let size = window.inner_size();
        let inventory_pages = self.inventory_items.len().div_ceil(hud::INV_COLS * hud::INV_ROWS).max(1);
        let hover = if self.inventory_open {
            let (cx, cy) = self.input.cursor();
            hud::inventory_slot_at(size.width, size.height, cx, cy)
        } else {
            None
        };
        if self.inventory_open {
            if self.input.scroll() != 0.0 {
                let step = if self.input.scroll() < 0.0 { 1 } else { inventory_pages - 1 };
                self.inventory_page = (self.inventory_page + step) % inventory_pages;
            }
            if self.input.mouse_pressed(MouseButton::Left)
                && let Some(i) = hover
                && let Some(item) = self.inventory_items.get(self.inventory_page * hud::INV_COLS * hud::INV_ROWS + i)
            {
                self.hotbar[self.selected] = item.clone();
            }
        } else if self.input.mouse_pressed(MouseButton::Left) && !self.grabbed {
            self.grabbed = set_cursor_grab(&window, true);
        }
        if self.grabbed {
            let (dx, dy) = self.input.mouse_delta();
            self.camera.look(dx as f32 * 0.12, dy as f32 * 0.12);
        }
        if self.input.scroll() != 0.0 && !self.inventory_open {
            self.speed = (self.speed * 1.2f32.powf(self.input.scroll())).clamp(1.0, 500.0);
        }
        if self.input.pressed(KeyCode::KeyT) {
            self.time_of_day = (self.time_of_day + 1000.0).rem_euclid(24000.0);
        }
        if !self.args.freeze_time && self.args.capture.is_none() && self.bench.is_none() {
            self.time_of_day = (self.time_of_day + f64::from(dt) * 20.0).rem_euclid(24000.0);
        }
        if self.input.pressed(KeyCode::KeyF) {
            self.player.flying = !self.player.flying;
            self.player.vel = DVec3::ZERO;
        }
        for (i, key) in [KeyCode::Digit1, KeyCode::Digit2, KeyCode::Digit3, KeyCode::Digit4, KeyCode::Digit5, KeyCode::Digit6, KeyCode::Digit7, KeyCode::Digit8, KeyCode::Digit9].iter().enumerate() {
            if self.input.pressed(*key) && i < self.hotbar.len() {
                self.selected = i;
            }
        }
        let (forward, right) = self.camera.flat_axes();
        let mut wish = Vec3::ZERO;
        let mut flat = Vec3::ZERO;
        for (key, dir) in [(KeyCode::KeyW, forward), (KeyCode::KeyS, -forward), (KeyCode::KeyD, right), (KeyCode::KeyA, -right), (KeyCode::Space, Vec3::Y), (KeyCode::ShiftLeft, Vec3::NEG_Y)] {
            if self.input.held(key) {
                wish += dir;
                if dir.y == 0.0 {
                    flat += dir;
                }
            }
        }
        if self.inventory_open {
            wish = Vec3::ZERO;
            flat = Vec3::ZERO;
        }
        if self.bench.is_some() {
            wish = forward;
        }
        let edit_click = (self.grabbed && self.input.mouse_pressed(MouseButton::Left), self.grabbed && self.input.mouse_pressed(MouseButton::Right), self.grabbed && self.input.mouse_pressed(MouseButton::Middle));
        let (jump, sprint) = (self.input.held(KeyCode::Space) && !self.inventory_open, self.input.held(KeyCode::ControlLeft));
        if self.player.flying && wish != Vec3::ZERO {
            let boost = if sprint { 4.0 } else { 1.0 };
            self.camera.position += (wish.normalize() * self.speed * boost * dt).as_dvec3();
        }
        if self.input.pressed(KeyCode::F2) {
            let name = format!("obsidian-{}.png", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
            self.renderer.as_mut().unwrap().request_capture(PathBuf::from(name));
        }
        self.input.end_frame();

        // World.
        let center = ChunkPos::containing(self.camera.position.x, self.camera.position.z);
        let streamer = self.streamer.as_mut().unwrap();
        let renderer = self.renderer.as_mut().unwrap();
        streamer.update(center, renderer);

        // Walking physics, then block targeting and edits.
        if self.player.flying {
            self.player = Player::new(self.camera.position);
        } else {
            let mut col = Collision::new(streamer.registry());
            let loaded = streamer.map.contains(center);
            self.player.update(f64::from(dt), flat, jump, sprint, &streamer.map, &mut col, loaded);
            self.camera.position = self.player.eye();
        }
        let registry = streamer.registry().clone();
        self.target = player::raycast(&streamer.map, &registry, self.camera.position, self.camera.forward().as_dvec3(), player::REACH);
        if let Some((pos, normal)) = self.target {
            let (brk, place, pick) = edit_click;
            if brk {
                if let Some(state) = registry.state(streamer.map.block(pos)) {
                    Self::block_sound(&self.sounds, self.audio.as_ref(), &mut self.sound_seed, state.name(), "break");
                }
                streamer.set_block(pos, BlockId::AIR);
            } else if place {
                let at = BlockPos::new(pos.x + normal[0], pos.y + normal[1], pos.z + normal[2]);
                let id = registry.intern(self.hotbar[self.selected].clone());
                let cell = player::Box3 { min: DVec3::new(at.x.into(), at.y.into(), at.z.into()), max: DVec3::new((at.x + 1).into(), (at.y + 1).into(), (at.z + 1).into()) };
                let mut col = Collision::new(&registry);
                let solid = !col.boxes(id).is_empty();
                let inside = solid && !self.player.flying && self.player.aabb().intersects(&cell);
                let replaceable = matches!(registry.shape(streamer.map.block(at)), BlockShape::Air | BlockShape::Liquid | BlockShape::Cross);
                if !inside && replaceable {
                    Self::block_sound(&self.sounds, self.audio.as_ref(), &mut self.sound_seed, self.hotbar[self.selected].name(), "place");
                    streamer.set_block(at, id);
                }
            } else if pick && let Some(state) = registry.state(streamer.map.block(pos)) {
                self.hotbar[self.selected] = state;
            }
        }

        if self.snap_to_surface {
            if let Some(col) = streamer.map.get(center) {
                let (x, z) = (self.camera.position.x.floor() as i32, self.camera.position.z.floor() as i32);
                let top = (-64..320).rev().find(|&y| !col.block(obsidian_core::BlockPos::new(x, y, z)).is_air());
                if let Some(top) = top {
                    self.camera.position.y = f64::from(top) + 12.0;
                }
                self.snap_to_surface = false;
            }
        }

        // Textures grow as blocks are first seen; re-upload at most twice a second.
        let (generation, _) = self.textures.generation();
        if generation != self.texture_generation && (self.last_texture_upload.elapsed() > Duration::from_millis(500) || streamer.settled(center)) {
            renderer.set_textures(&self.textures.snapshot())?;
            self.texture_generation = generation;
            self.last_texture_upload = Instant::now();
        }

        // Visible sections.
        let inv_state = self.inventory_open.then_some((self.inventory_page, hover));
        let hud_key = (size.width, size.height, self.selected, self.hotbar.clone(), generation, inv_state);
        if self.hud_key.as_ref() != Some(&hud_key) {
            let view = self.inventory_open.then(|| hud::InventoryView { items: &self.inventory_items, page: self.inventory_page, pages: inventory_pages, hover });
            let mesh = hud::build(size.width, size.height, &self.hotbar, self.selected, view, &registry, &self.textures);
            renderer.upload_mesh(hud::HUD_MESH, &mesh)?;
            self.hud_key = Some(hud_key);
        }
        let aspect = size.width.max(1) as f32 / size.height.max(1) as f32;
        let view_proj = self.camera.view_proj(aspect);
        let frustum = Frustum::new(view_proj);
        let cam = self.camera.position;
        let mut opaque = Vec::new();
        let mut translucent = Vec::new();
        for (pos, ys) in streamer.meshed_sections() {
            for &y in ys {
                let origin = DVec3::new(f64::from(pos.min_block_x()), f64::from(y) * 16.0, f64::from(pos.min_block_z())) - cam;
                let origin = origin.as_vec3();
                if !frustum.intersects_box(origin, origin + Vec3::splat(16.0)) {
                    continue;
                }
                let draw = Draw { mesh: mesh_id(pos, y), origin };
                opaque.push(draw);
                translucent.push(draw);
            }
        }
        // Opaque front to back (early depth rejection), translucent back to front.
        let dist = |d: &Draw| (d.origin + Vec3::splat(8.0)).length_squared();
        opaque.sort_by(|a, b| dist(a).total_cmp(&dist(b)));
        translucent.sort_by(|a, b| dist(b).total_cmp(&dist(a)));

        let fog_end = (self.args.view_distance * 16) as f32;
        // Shadow casters: everything near the camera, in view or not.
        let reach = f64::from(self.args.shadow_distance) + 24.0;
        let mut casters = Vec::new();
        if self.args.shadow_resolution > 0 {
            for (pos, ys) in streamer.meshed_sections() {
                let (cx, cz) = (f64::from(pos.min_block_x()) + 8.0 - cam.x, f64::from(pos.min_block_z()) + 8.0 - cam.z);
                if cx.abs() > reach || cz.abs() > reach {
                    continue;
                }
                for &y in ys {
                    let origin = (DVec3::new(f64::from(pos.min_block_x()), f64::from(y) * 16.0, f64::from(pos.min_block_z())) - cam).as_vec3();
                    casters.push(Draw { mesh: mesh_id(pos, y), origin });
                }
            }
        }
        self.entities.sync(streamer, renderer);
        let entity_draws = self.entities.draws(cam, f64::from(fog_end) + 16.0);
        renderer.render(&FrameInput {
            view_proj,
            camera: cam,
            time_of_day: self.time_of_day,
            seconds: self.started.elapsed().as_secs_f32(),
            fog_start: fog_end * 0.7,
            fog_end,
            opaque: &opaque,
            translucent: &translucent,
            shadow_casters: &casters,
            entities: &entity_draws,
            overlay: Some((hud::HUD_MESH, hud::projection(size.width, size.height))),
        })?;

        // Headless capture: once everything in view is meshed and the
        // textures are current, save a frame and quit.
        if let Some(path) = &self.args.capture {
            let ready = streamer.settled(center) && generation == self.texture_generation;
            if self.capture_requested {
                event_loop.exit();
            } else if ready || self.started.elapsed() > Duration::from_secs(60) {
                if !ready {
                    tracing::warn!("capture timed out waiting for chunks; saving what is loaded");
                }
                renderer.request_capture(path.clone());
                self.capture_requested = true;
            }
        }

        if let Some(b) = &mut self.bench {
            let s = streamer.stats();
            match b.started {
                // Start timing once the initial view has loaded.
                None if streamer.settled(center) => {
                    b.started = Some(Instant::now());
                    b.sections_at_start = s.sections_meshed;
                }
                None => {}
                Some(t0) => {
                    b.frame_ms.push(dt * 1000.0);
                    if t0.elapsed().as_secs_f32() >= self.args.benchmark.unwrap_or(0.0) {
                        report_benchmark(b, &s, t0.elapsed().as_secs_f64(), renderer.stats().triangles, &self.args);
                        event_loop.exit();
                    }
                }
            }
        }

        // Title bar stats.
        self.frames += 1;
        let elapsed = self.title_timer.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let fps = f64::from(self.frames) / elapsed.as_secs_f64();
            let s = streamer.stats();
            let r = renderer.stats();
            let p = self.camera.position;
            window.set_title(&format!(
                "Obsidian | {fps:.0} fps | {:.1} {:.1} {:.1} | yaw {:.0} pitch {:.0} | chunks {}/{} (queue {}+{}, {} failed) | draws {} | {:.1}k tris | {} entities | {} blocks | {} | [{}] {} | target {}",
                p.x, p.y, p.z, self.camera.yaw, self.camera.pitch, s.meshed, s.loaded, s.loading, s.meshing, s.load_errors, r.draws, r.triangles as f64 / 1000.0, self.entities.count(), streamer.registry().len(),
                if self.player.flying { format!("flying {:.0}", self.speed) } else { "walking".to_string() },
                self.selected + 1,
                self.hotbar[self.selected].name().trim_start_matches("minecraft:"),
                self.target.map_or("-".to_string(), |(b, _)| streamer.registry().with_state(streamer.map.block(b), |st| st.name().trim_start_matches("minecraft:").to_string()).unwrap_or_default())
            ));
            tracing::debug!(target: "obsidian::stats", "{}", window.title());
            self.frames = 0;
            self.title_timer = Instant::now();
        }
        Ok(())
    }
}

fn report_benchmark(b: &mut Bench, s: &streaming::StreamStats, secs: f64, triangles: u64, args: &Args) {
    let mut ms = b.frame_ms.clone();
    ms.sort_by(f32::total_cmp);
    let pct = |p: f64| ms[((ms.len() - 1) as f64 * p) as usize];
    let n = ms.len().max(1);
    let avg = ms.iter().sum::<f32>() / n as f32;
    let low1: f32 = ms[ms.len() - ms.len().div_ceil(100)..].iter().sum::<f32>() / ms.len().div_ceil(100) as f32;
    let rss_kb = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|t| t.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()))
        .unwrap_or(0);
    let sections = s.sections_meshed - b.sections_at_start;
    println!("Obsidian benchmark ({secs:.1} s, view distance {}, {} worker threads, vsync {})", args.view_distance, args.threads, args.vsync);
    println!("  frames         {} ({:.0} fps average, {:.0} fps 1% low)", ms.len(), 1000.0 / avg, 1000.0 / low1);
    println!("  frame time     p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms", pct(0.5), pct(0.99), ms.last().copied().unwrap_or(0.0));
    println!("  streaming      {} sections meshed ({:.0}/s), mean {:.2} ms per section on a worker", sections, sections as f64 / secs, s.mesh_ms_total / s.sections_meshed.max(1) as f64);
    println!("  scene          {} columns loaded, {:.0}k triangles drawn in the last frame", s.loaded, triangles as f64 / 1000.0);
    println!("  memory         {:.0} MiB resident", rss_kb as f64 / 1024.0);
}

fn connect(addr: &str) -> Result<()> {
    use obsidian_core::version::{TARGET_PROTOCOL, TARGET_VERSION};
    use obsidian_net::{game, raknet};
    let timeout = Duration::from_secs(5);
    // Since 1.26, BDS signals over HTTP on TCP server-port and carries the game
    // over WebRTC ("NetherNet"). Detect that before trying RakNet.
    if let Some(sock) = std::net::ToSocketAddrs::to_socket_addrs(addr)?.next()
        && let Ok(mut tcp) = std::net::TcpStream::connect_timeout(&sock, Duration::from_secs(2))
    {
        use std::io::{Read, Write};
        tcp.set_read_timeout(Some(Duration::from_secs(2)))?;
        let _ = tcp.write_all(b"GET / HTTP/1.1\r\nHost: obsidian\r\nConnection: close\r\n\r\n");
        let mut head = [0u8; 16];
        let n = tcp.read(&mut head).unwrap_or(0);
        if head[..n].starts_with(b"HTTP/") {
            println!("{addr}: answers HTTP on TCP: a NetherNet server (WebRTC transport with HTTP/SDP signaling, Bedrock 1.26+).");
            println!("Obsidian does not implement NetherNet yet, so it cannot connect to this server. See docs/research/protocol.md.");
            return Ok(());
        }
    }
    let pong = raknet::ping(addr, timeout)?;
    println!("{addr}: {} \"{}\" version {} protocol {} ({} / {} players, world \"{}\", {})", pong.edition, pong.motd, pong.version, pong.protocol.map_or("?".into(), |p| p.to_string()), pong.players.unwrap_or(0), pong.max_players.unwrap_or(0), pong.level_name, pong.game_mode);
    if pong.protocol != Some(TARGET_PROTOCOL as u32) {
        println!("note: Obsidian targets {TARGET_VERSION} (protocol {TARGET_PROTOCOL})");
    }
    let mut conn = raknet::Connection::connect(addr, timeout)?;
    println!("RakNet: connected (server guid {}, MTU {})", conn.server_guid, conn.mtu);
    let settings = game::request_network_settings(&mut conn, TARGET_PROTOCOL as u32)?;
    println!(
        "NetworkSettings: compression {} above {} bytes, client throttle {}",
        match settings.compression_algorithm {
            0 => "zlib".to_string(),
            1 => "snappy".to_string(),
            0xffff => "none".to_string(),
            a => format!("algorithm {a}"),
        },
        settings.compression_threshold,
        settings.client_throttle
    );
    println!("Stopping here: the Login packet (signed identity chain) is not implemented yet.");
    Ok(())
}


impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        if let Err(e) = self.init(event_loop) {
            self.error = Some(e);
            event_loop.exit();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        self.input.window_event(&event);
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = self.renderer.as_mut() {
                    r.resize(size.width, size.height);
                }
            }
            WindowEvent::Focused(false) => {
                if let Some(w) = &self.window {
                    self.grabbed = set_cursor_grab(w, false);
                }
            }
            WindowEvent::RedrawRequested => {
                if self.renderer.is_some()
                    && let Err(e) = self.frame(event_loop)
                {
                    self.error = Some(e);
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _event_loop: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        self.input.device_event(&event);
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(s) = self.streamer.as_mut() {
            s.save();
        }
        // Renderer before window: the surface must go before the window does.
        self.renderer = None;
        self.window = None;
    }
}

fn main() -> Result<()> {
    let mut argv = std::env::args().skip(1).peekable();
    if argv.peek().map(String::as_str) == Some("assets") {
        argv.next();
        obsidian_log::init(None)?;
        return assets::report(argv);
    }
    if argv.peek().map(String::as_str) == Some("connect") {
        argv.next();
        let mut addr = argv.next().context("usage: obsidian connect <host[:port]>")?;
        if !addr.contains(':') {
            addr.push_str(":19132");
        }
        return connect(&addr);
    }
    if argv.peek().map(String::as_str) == Some("info") {
        argv.next();
        let path = argv.next().context("usage: obsidian info <WORLD_DIR>")?;
        return info(&path);
    }
    let args = parse_args(argv)?;
    obsidian_log::init(args.log_file.as_deref())?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        target_bedrock = %obsidian_core::version::TARGET_VERSION,
        protocol = obsidian_core::version::TARGET_PROTOCOL,
        "Obsidian starting"
    );
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App::new(args)?;
    event_loop.run_app(&mut app)?;
    match app.error.take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
