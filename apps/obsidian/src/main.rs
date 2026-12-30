//! Obsidian client.
//!
//! ```text
//! obsidian [options]            open a window and fly around
//! obsidian info <world dir>     print a Bedrock world's level.dat summary
//! ```
//!
//! See `obsidian --help` for options.

mod assets;
mod camera;
mod frustum;
mod streaming;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use glam::{DVec3, Vec3};
use obsidian_assets::TextureSet;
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

WORLD (pick one; default is --test-terrain):
    --world <DIR>          Open a Bedrock world folder (contains level.dat and db/), read-only
    --flat                 Bedrock's default superflat layers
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
    --size <WxH>           Window size [default: 1280x720]

OTHER:
    --threads <N>          Chunk worker threads [default: half the CPUs, at most 4]
    --log-file <FILE>      Also write the log to a file (filter: OBSIDIAN_LOG)

CONTROLS:
    Click to capture the mouse, Esc to release. WASD move, Space/Shift up/down,
    Ctrl faster, mouse wheel changes speed, F2 screenshot.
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
    packs: Vec<PathBuf>,
    view_distance: i32,
    pos: Option<DVec3>,
    look: Option<(f32, f32)>,
    gpu: Option<usize>,
    vsync: bool,
    validation: bool,
    capture: Option<PathBuf>,
    size: (u32, u32),
    threads: usize,
    log_file: Option<PathBuf>,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args {
        world: WorldChoice::Test(1),
        assets: None,
        no_assets: false,
        packs: Vec::new(),
        view_distance: 8,
        pos: None,
        look: None,
        gpu: None,
        vsync: true,
        validation: cfg!(debug_assertions),
        capture: None,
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
}

impl App {
    fn new(args: Args) -> Result<Self> {
        let assets::Loaded { textures, biomes } = assets::load(args.assets.as_deref(), args.no_assets, &args.packs)?;
        let (pos, look) = (args.pos, args.look);
        let camera = Camera::new(pos.unwrap_or(DVec3::new(0.5, 100.0, 0.5)), look.map_or(-45.0, |l| l.0), look.map_or(25.0, |l| l.1));
        Ok(Self {
            args,
            window: None,
            renderer: None,
            streamer: None,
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
        })
    }

    fn init(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let attrs = Window::default_attributes()
            .with_title("Obsidian")
            .with_inner_size(PhysicalSize::new(self.args.size.0, self.args.size.1));
        let window = Arc::new(event_loop.create_window(attrs)?);
        let size = window.inner_size();
        let options = RendererOptions { vsync: self.args.vsync, validation: self.args.validation, gpu_index: self.args.gpu };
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
                let world = obsidian_level::World::open(path).with_context(|| format!("cannot open world {}", path.display()))?;
                let available: HashSet<ChunkPos> = world.chunk_positions(Dimension::Overworld)?.into_iter().collect();
                tracing::info!(name = world.level().level_name, chunks = available.len(), "opened Bedrock world (read-only)");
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
        if self.input.mouse_pressed(MouseButton::Left) && !self.grabbed {
            self.grabbed = set_cursor_grab(&window, true);
        }
        if self.grabbed {
            let (dx, dy) = self.input.mouse_delta();
            self.camera.look(dx as f32 * 0.12, dy as f32 * 0.12);
        }
        if self.input.scroll() != 0.0 {
            self.speed = (self.speed * 1.2f32.powf(self.input.scroll())).clamp(1.0, 500.0);
        }
        let (forward, right) = self.camera.flat_axes();
        let mut wish = Vec3::ZERO;
        for (key, dir) in [(KeyCode::KeyW, forward), (KeyCode::KeyS, -forward), (KeyCode::KeyD, right), (KeyCode::KeyA, -right), (KeyCode::Space, Vec3::Y), (KeyCode::ShiftLeft, Vec3::NEG_Y)] {
            if self.input.held(key) {
                wish += dir;
            }
        }
        if wish != Vec3::ZERO {
            let boost = if self.input.held(KeyCode::ControlLeft) { 4.0 } else { 1.0 };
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
        let size = window.inner_size();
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
        // Bedrock's clear-day sky, as linear RGB.
        let sky = srgb_to_linear([0x78, 0xa7, 0xff]);
        renderer.render(&FrameInput { view_proj, sky, fog_start: fog_end * 0.6, fog_end, opaque: &opaque, translucent: &translucent })?;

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

        // Title bar stats.
        self.frames += 1;
        let elapsed = self.title_timer.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let fps = f64::from(self.frames) / elapsed.as_secs_f64();
            let s = streamer.stats();
            let r = renderer.stats();
            let p = self.camera.position;
            window.set_title(&format!(
                "Obsidian | {fps:.0} fps | {:.1} {:.1} {:.1} | yaw {:.0} pitch {:.0} | chunks {}/{} (queue {}+{}, {} failed) | draws {} | {:.1}k tris | {} blocks | speed {:.0}",
                p.x, p.y, p.z, self.camera.yaw, self.camera.pitch, s.meshed, s.loaded, s.loading, s.meshing, s.load_errors, r.draws, r.triangles as f64 / 1000.0, streamer.registry().len(), self.speed
            ));
            tracing::debug!(target: "obsidian::stats", "{}", window.title());
            self.frames = 0;
            self.title_timer = Instant::now();
        }
        Ok(())
    }
}

fn srgb_to_linear(c: [u8; 3]) -> [f32; 3] {
    c.map(|v| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    })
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
