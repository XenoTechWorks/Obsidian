//! Vulkan renderer.
//!
//! Vulkan 1.3 core with dynamic rendering and synchronization2, through ash.
//! The renderer owns GPU copies of section and entity meshes (keyed by
//! caller-chosen ids), the block texture array and the entity texture
//! array; each frame the caller supplies the camera, the time of day, the
//! sections and the entities to draw.
//!
//! Frame: (1) a sky lookup table from a physically based atmosphere, (2) a
//! shadow map from the sun or moon, (3) the scene in HDR with MSAA (sky,
//! opaque terrain with alpha-to-coverage, entities, translucent terrain),
//! resolved,
//! (4) exposure + ACES tonemapping to the display, then the HUD.
//!
//! Resource lifetime: two frames in flight. Anything the GPU might still be
//! reading (replaced meshes, staging buffers) goes on a retire list tagged
//! with the last frame that used it, and is destroyed once that frame's
//! fence has signalled.

mod context;
mod pipeline;
mod resources;
pub mod sky;
mod swapchain;
mod texture;

use std::collections::HashMap;
use std::path::PathBuf;

use ash::vk;
use glam::{DMat4, DVec3, Mat4, Vec3};
use gpu_allocator::MemoryLocation;
use obsidian_assets::TextureArray;
use obsidian_mesh::entity::EntityVertex;
use obsidian_mesh::{SectionMesh, Vertex};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use thiserror::Error;

use crate::context::Context;
use crate::pipeline::{DEPTH_FORMAT, HDR_FORMAT, Pipelines, Push, SHADOW_FORMAT};
use crate::resources::{Buffer, Image, image_barrier};
use crate::swapchain::Swapchain;
use crate::texture::GpuTextures;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Vulkan error: {0}")]
    Vk(#[from] vk::Result),
    #[error("renderer initialisation failed: {0}")]
    Init(String),
    #[error("GPU memory allocation failed: {0}")]
    Alloc(String),
    #[error("screenshot failed: {0}")]
    Capture(String),
}

pub type Result<T> = std::result::Result<T, Error>;

const FRAMES_IN_FLIGHT: usize = 2;

pub type MeshId = u64;

#[derive(Clone, Debug)]
pub struct RendererOptions {
    pub vsync: bool,
    pub validation: bool,
    pub gpu_index: Option<usize>,
    /// MSAA samples (1, 2, 4 or 8; lowered to what the GPU supports).
    pub msaa: u32,
    /// Shadow map size in texels; 0 turns shadows off.
    pub shadow_resolution: u32,
    /// Half-width of the shadowed area around the camera, in blocks.
    pub shadow_distance: f32,
}

impl Default for RendererOptions {
    fn default() -> Self {
        Self { vsync: true, validation: false, gpu_index: None, msaa: 4, shadow_resolution: 4096, shadow_distance: 96.0 }
    }
}

/// One section to draw: mesh id and its minimum corner relative to the camera.
#[derive(Clone, Copy, Debug)]
pub struct Draw {
    pub mesh: MeshId,
    pub origin: Vec3,
}

/// How an entity part is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityPass {
    /// Opaque or cut out, back faces culled.
    Culled,
    /// Opaque or cut out, two-sided.
    TwoSided,
    /// Alpha blended, after opaque geometry.
    Blended,
}

/// Material flags for [`EntityDraw::flags`].
pub mod entity_flags {
    pub const ALPHA_TEST: u32 = 1;
    pub const COLOR_MASK: u32 = 2;
    pub const EMISSIVE: u32 = 4;
}

/// One entity mesh to draw.
#[derive(Clone, Copy, Debug)]
pub struct EntityDraw {
    pub mesh: MeshId,
    /// Model matrix relative to the camera position (blocks).
    pub model: Mat4,
    /// Layer of the entity texture array and the texture's size relative to
    /// the layer (the texture sits in the layer's top-left corner).
    pub layer: u32,
    pub uv_scale: [f32; 2],
    /// Colour-mask tint, linear RGB.
    pub tint: [f32; 3],
    /// Sky and block light at the entity, 0..1.
    pub light: [f32; 2],
    pub flags: u32,
    pub pass: EntityPass,
}

pub struct FrameInput<'a> {
    /// Camera-relative view-projection (reverse-Z).
    pub view_proj: Mat4,
    /// Camera position in the world (for the shadow map and noise).
    pub camera: DVec3,
    /// Time of day in ticks (0 sunrise, 6000 noon, 18000 midnight).
    pub time_of_day: f64,
    /// Seconds since start, for animation (waves, wind, clouds).
    pub seconds: f32,
    pub fog_start: f32,
    pub fog_end: f32,
    pub opaque: &'a [Draw],
    /// Drawn after opaque, in the given order (far to near).
    pub translucent: &'a [Draw],
    /// Sections that may cast shadows into view (not frustum culled).
    pub shadow_casters: &'a [Draw],
    /// Entity meshes (also drawn into the shadow map).
    pub entities: &'a [EntityDraw],
    /// Screen overlay (HUD): a mesh drawn last, blended, with its own
    /// projection and no fog. All its indices count as translucent.
    pub overlay: Option<(MeshId, Mat4)>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub meshes: usize,
    pub mesh_bytes: u64,
    pub draws: usize,
    pub triangles: u64,
}

/// Per-frame uniforms (see `Globals` in shaders/common.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Globals {
    view_proj: [f32; 16],
    inv_view_proj: [f32; 16],
    shadow_mat: [f32; 16],
    sun_dir: [f32; 4],
    moon_dir: [f32; 4],
    light_dir: [f32; 4],
    light_color: [f32; 4],
    fog: [f32; 4],
    camera: [f32; 4],
    params: [f32; 4],
    screen: [f32; 4],
    block_light: [f32; 4],
    params2: [f32; 4],
    sun_color: [f32; 4],
    moon_color: [f32; 4],
}

const SKY_LUT_SIZE: (u32, u32) = (256, 128);
/// Clouds' height (world y).
const CLOUD_Y: f64 = 192.0;

/// Screen-sized render targets, recreated with the swapchain.
struct Targets {
    /// Multisampled scene colour (absent without MSAA: draw into `hdr`).
    color_msaa: Option<Image>,
    depth: Image,
    /// Single-sample copy of the opaque depth, read by water.
    depth_resolved: Image,
    /// Resolved HDR scene, read by the composite pass.
    hdr: Image,
}

#[allow(clippy::too_many_arguments)]
fn image_2d(ctx: &Context, w: u32, h: u32, format: vk::Format, usage: vk::ImageUsageFlags, samples: vk::SampleCountFlags, aspect: vk::ImageAspectFlags, name: &str) -> Result<Image> {
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D { width: w.max(1), height: h.max(1), depth: 1 })
        .mip_levels(1)
        .array_layers(1)
        .samples(samples)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .initial_layout(vk::ImageLayout::UNDEFINED);
    Image::new(ctx, &info, vk::ImageViewType::TYPE_2D, aspect, name)
}

impl Targets {
    fn new(ctx: &Context, extent: vk::Extent2D, samples: vk::SampleCountFlags) -> Result<Self> {
        let (w, h) = (extent.width, extent.height);
        let color = vk::ImageAspectFlags::COLOR;
        let msaa = samples != vk::SampleCountFlags::TYPE_1;
        let color_msaa = if msaa { Some(image_2d(ctx, w, h, HDR_FORMAT, vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSIENT_ATTACHMENT, samples, color, "scene msaa")?) } else { None };
        let depth = image_2d(ctx, w, h, DEPTH_FORMAT, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC, samples, vk::ImageAspectFlags::DEPTH, "scene depth")?;
        let depth_resolved = image_2d(
            ctx,
            w,
            h,
            DEPTH_FORMAT,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            vk::SampleCountFlags::TYPE_1,
            vk::ImageAspectFlags::DEPTH,
            "scene depth resolved",
        )?;
        let hdr = image_2d(ctx, w, h, HDR_FORMAT, vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED, vk::SampleCountFlags::TYPE_1, color, "scene hdr")?;
        Ok(Self { color_msaa, depth, depth_resolved, hdr })
    }

    fn destroy(self, ctx: &Context) {
        if let Some(i) = self.color_msaa {
            i.destroy(ctx);
        }
        self.depth.destroy(ctx);
        self.depth_resolved.destroy(ctx);
        self.hdr.destroy(ctx);
    }
}

struct GpuMesh {
    buffer: Buffer,
    index_offset: u64,
    opaque: u32,
    translucent: u32,
}

struct Frame {
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    image_available: vk::Semaphore,
    fence: vk::Fence,
}

struct PendingCopy {
    staging: Buffer,
    dst: vk::Buffer,
}

enum Retired {
    Buffer(Buffer),
}

pub struct Renderer {
    // Field order matters only for documentation; Drop tears down explicitly.
    ctx: Context,
    swapchain: Option<Swapchain>,
    pipelines: Pipelines,
    descriptor_pool: vk::DescriptorPool,
    /// One per frame in flight (each points at its own uniform buffer).
    sets: Vec<vk::DescriptorSet>,
    uniforms: Vec<Buffer>,
    textures: Option<GpuTextures>,
    entity_textures: Option<GpuTextures>,
    targets: Option<Targets>,
    sky_lut: Image,
    shadow: Image,
    shadow_resolution: u32,
    shadow_distance: f32,
    samples: vk::SampleCountFlags,
    linear_sampler: vk::Sampler,
    shadow_sampler: vk::Sampler,
    upload_pool: vk::CommandPool,
    frames: Vec<Frame>,
    frame_number: u64,
    meshes: HashMap<MeshId, GpuMesh>,
    pending: Vec<PendingCopy>,
    retired: Vec<(u64, Retired)>,
    size: (u32, u32),
    needs_resize: bool,
    vsync: bool,
    capture: Option<PathBuf>,
    stats: Stats,
}

impl Renderer {
    /// # Safety
    /// `display` and `window` must be valid handles of a window that outlives
    /// the renderer.
    pub unsafe fn new(display: RawDisplayHandle, window: RawWindowHandle, size: (u32, u32), options: &RendererOptions) -> Result<Self> {
        // SAFETY: forwarded caller contract.
        let ctx = unsafe { Context::new(display, window, options.validation, options.gpu_index)? };
        let swapchain = Swapchain::new(&ctx, size, options.vsync, vk::SwapchainKHR::null())?;
        let samples = pick_samples(&ctx, options.msaa);
        let pipelines = Pipelines::new(&ctx, swapchain.format, samples)?;
        let d = &ctx.device;

        let n = FRAMES_IN_FLIGHT as u32;
        let pool_sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(6 * n),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLER).descriptor_count(3 * n),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::UNIFORM_BUFFER).descriptor_count(n),
        ];
        // SAFETY: valid device; objects destroyed in Drop.
        let descriptor_pool = unsafe { d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(n).pool_sizes(&pool_sizes), None)? };
        let layouts = vec![pipelines.set_layout; FRAMES_IN_FLIGHT];
        let sets = unsafe { d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(descriptor_pool).set_layouts(&layouts))? };
        let mut uniforms = Vec::new();
        for _ in 0..FRAMES_IN_FLIGHT {
            uniforms.push(Buffer::new(&ctx, std::mem::size_of::<Globals>() as u64, vk::BufferUsageFlags::UNIFORM_BUFFER, MemoryLocation::CpuToGpu, "globals")?);
        }
        let shadow_resolution = options.shadow_resolution.min(ctx.limits.max_image_dimension2_d);
        let shadow = image_2d(
            &ctx,
            shadow_resolution.max(16),
            shadow_resolution.max(16),
            SHADOW_FORMAT,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::SampleCountFlags::TYPE_1,
            vk::ImageAspectFlags::DEPTH,
            "shadow map",
        )?;
        let sky_lut = image_2d(
            &ctx,
            SKY_LUT_SIZE.0,
            SKY_LUT_SIZE.1,
            HDR_FORMAT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::SampleCountFlags::TYPE_1,
            vk::ImageAspectFlags::COLOR,
            "sky lut",
        )?;
        let targets = Targets::new(&ctx, swapchain.extent, samples)?;
        let linear_sampler = unsafe {
            d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::REPEAT)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?
        };
        let shadow_sampler = unsafe {
            d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .compare_enable(true)
                    .compare_op(vk::CompareOp::LESS_OR_EQUAL),
                None,
            )?
        };
        tracing::info!(msaa = ?samples, shadow_resolution, "renderer settings");

        let upload_pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.queue_family).flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )?
        };
        let mut frames = Vec::new();
        for _ in 0..FRAMES_IN_FLIGHT {
            let pool = unsafe { d.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(ctx.queue_family), None)? };
            let cmd = unsafe {
                d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1))?[0]
            };
            let image_available = unsafe { d.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)? };
            let fence = unsafe { d.create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None)? };
            frames.push(Frame { pool, cmd, image_available, fence });
        }

        let mut r = Self {
            ctx,
            swapchain: Some(swapchain),
            pipelines,
            descriptor_pool,
            sets,
            uniforms,
            textures: None,
            entity_textures: None,
            targets: Some(targets),
            sky_lut,
            shadow,
            shadow_resolution,
            shadow_distance: options.shadow_distance,
            samples,
            linear_sampler,
            shadow_sampler,
            upload_pool,
            frames,
            frame_number: 0,
            meshes: HashMap::new(),
            pending: Vec::new(),
            retired: Vec::new(),
            size,
            needs_resize: false,
            vsync: options.vsync,
            capture: None,
            stats: Stats::default(),
        };
        // A one-layer white array so the descriptor set is valid before the
        // caller uploads real textures.
        let mut placeholder = TextureArray::default();
        placeholder.layers.push([255; 16 * 16 * 4]);
        r.entity_textures = Some(GpuTextures::upload_layers(&r.ctx, r.upload_pool, 16, 1, vec![255; 16 * 16 * 4], "entity textures")?);
        r.set_textures(&placeholder)?;
        Ok(r)
    }

    pub fn device_name(&self) -> &str {
        &self.ctx.device_name
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.size = (width, height);
        self.needs_resize = true;
    }

    /// Saves the next presented frame to a PNG file.
    pub fn request_capture(&mut self, path: PathBuf) {
        self.capture = Some(path);
    }

    /// Replaces the block texture array. Waits for the GPU to go idle.
    pub fn set_textures(&mut self, array: &TextureArray) -> Result<()> {
        // SAFETY: waiting for idle makes it safe to replace in-use objects.
        unsafe { self.ctx.device.device_wait_idle()? };
        let new = GpuTextures::upload(&self.ctx, self.upload_pool, array)?;
        if let Some(old) = self.textures.replace(new) {
            old.destroy(&self.ctx);
        }
        self.write_descriptors();
        Ok(())
    }

    /// Replaces the entity texture array: `layers` square RGBA8 layers of
    /// `size` texels, back to back.
    pub fn set_entity_textures(&mut self, size: u32, layers: usize, bytes: Vec<u8>) -> Result<()> {
        // SAFETY: waiting for idle makes it safe to replace in-use objects.
        unsafe { self.ctx.device.device_wait_idle()? };
        let new = GpuTextures::upload_layers(&self.ctx, self.upload_pool, size, layers, bytes, "entity textures")?;
        if let Some(old) = self.entity_textures.replace(new) {
            old.destroy(&self.ctx);
        }
        self.write_descriptors();
        Ok(())
    }

    /// Points every frame's descriptor set at the current resources. Call
    /// with the device idle.
    fn write_descriptors(&self) {
        let (Some(tex), Some(etex), Some(targets)) = (&self.textures, &self.entity_textures, &self.targets) else { return };
        let ro = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        let img = |view| [vk::DescriptorImageInfo::default().image_view(view).image_layout(ro)];
        let smp = |s| [vk::DescriptorImageInfo::default().sampler(s)];
        let (t0, t1, t2, t3, t5, t6, t7) = (img(tex.image.view), smp(tex.sampler), img(self.shadow.view), smp(self.shadow_sampler), img(self.sky_lut.view), smp(self.linear_sampler), img(targets.hdr.view));
        let t8 = img(targets.depth_resolved.view);
        let t9 = img(etex.image.view);
        for (set, ubo) in self.sets.iter().zip(&self.uniforms) {
            let b4 = [vk::DescriptorBufferInfo::default().buffer(ubo.buffer).offset(0).range(std::mem::size_of::<Globals>() as u64)];
            let w = |binding: u32, ty: vk::DescriptorType| vk::WriteDescriptorSet::default().dst_set(*set).dst_binding(binding).descriptor_type(ty);
            let writes = [
                w(0, vk::DescriptorType::SAMPLED_IMAGE).image_info(&t0),
                w(1, vk::DescriptorType::SAMPLER).image_info(&t1),
                w(2, vk::DescriptorType::SAMPLED_IMAGE).image_info(&t2),
                w(3, vk::DescriptorType::SAMPLER).image_info(&t3),
                w(4, vk::DescriptorType::UNIFORM_BUFFER).buffer_info(&b4),
                w(5, vk::DescriptorType::SAMPLED_IMAGE).image_info(&t5),
                w(6, vk::DescriptorType::SAMPLER).image_info(&t6),
                w(7, vk::DescriptorType::SAMPLED_IMAGE).image_info(&t7),
                w(8, vk::DescriptorType::SAMPLED_IMAGE).image_info(&t8),
                w(9, vk::DescriptorType::SAMPLED_IMAGE).image_info(&t9),
            ];
            // SAFETY: the device is idle; all referenced objects are alive.
            unsafe { self.ctx.device.update_descriptor_sets(&writes, &[]) };
        }
    }

    /// Uniforms for one frame: camera, sun and moon, shadow projection, fog.
    fn globals(&self, input: &FrameInput<'_>, extent: vk::Extent2D) -> (Globals, bool) {
        let cel = sky::celestial(input.time_of_day);
        let v4 = |v: Vec3, w: f32| [v.x, v.y, v.z, w];
        let half = self.shadow_distance;
        let res = self.shadow_resolution.max(16) as f32;
        let texel = 2.0 * half / res;
        let shadows = self.shadow_resolution > 0 && cel.light_on;
        // Light space, centred on the camera and snapped to whole texels so
        // shadow edges do not crawl as the camera moves.
        let fwd = (-cel.light_dir).as_dvec3();
        let up = if fwd.y.abs() > 0.99 { DVec3::Z } else { DVec3::Y };
        let view = DMat4::look_to_rh(DVec3::ZERO, fwd, up);
        let c = view.transform_point3(input.camera);
        let t = f64::from(texel);
        let delta = DVec3::new((c.x / t).floor() * t - c.x, (c.y / t).floor() * t - c.y, 0.0);
        let shadow_view = DMat4::from_translation(-delta) * view;
        let proj = Mat4::orthographic_rh(-half, half, -half, half, -320.0, 320.0);
        let shadow_mat = proj * shadow_view.as_mat4();
        let cam = input.camera;
        let g = Globals {
            view_proj: input.view_proj.to_cols_array(),
            inv_view_proj: input.view_proj.inverse().to_cols_array(),
            shadow_mat: shadow_mat.to_cols_array(),
            sun_dir: v4(cel.sun_dir, sky::SUN_INTENSITY),
            moon_dir: v4(cel.moon_dir, sky::MOON_INTENSITY),
            light_dir: v4(cel.light_dir, if shadows { 1.0 } else { 0.0 }),
            light_color: v4(cel.light_color, if cel.light_on { 1.0 } else { 0.0 }),
            fog: [input.fog_start, input.fog_end, 1.0 / 1600.0, 0.0],
            camera: [cam.x.rem_euclid(4096.0) as f32, cam.y as f32, cam.z.rem_euclid(4096.0) as f32, input.seconds],
            params: [cel.exposure, half, (CLOUD_Y - cam.y) as f32, cel.stars],
            screen: [extent.width as f32, extent.height as f32, 1.0 / extent.width as f32, 1.0 / extent.height as f32],
            block_light: [1.0 * 7.0, 0.66 * 7.0, 0.36 * 7.0, 0.0],
            params2: [texel, 0.42, 0.0, 0.0],
            sun_color: v4(cel.sun_color, 0.0),
            moon_color: v4(cel.moon_color, 0.0),
        };
        (g, shadows)
    }

    /// Uploads (or replaces) a section mesh. The copy is recorded into the
    /// next frame's command buffer, so the mesh is drawable that frame.
    pub fn upload_mesh(&mut self, id: MeshId, mesh: &SectionMesh) -> Result<()> {
        self.remove_mesh(id);
        if mesh.is_empty() {
            return Ok(());
        }
        let vbytes = Vertex::slice_as_bytes(&mesh.vertices);
        let ibytes = mesh.index_bytes();
        let mut data = Vec::with_capacity(vbytes.len() + ibytes.len());
        data.extend_from_slice(vbytes);
        data.extend_from_slice(ibytes);
        let staging = Buffer::with_data(&self.ctx, &data, vk::BufferUsageFlags::TRANSFER_SRC, "mesh staging")?;
        let buffer = Buffer::new(
            &self.ctx,
            data.len() as u64,
            vk::BufferUsageFlags::VERTEX_BUFFER | vk::BufferUsageFlags::INDEX_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
            MemoryLocation::GpuOnly,
            "section mesh",
        )?;
        self.pending.push(PendingCopy { staging, dst: buffer.buffer });
        self.stats.mesh_bytes += buffer.size;
        self.meshes.insert(id, GpuMesh { buffer, index_offset: vbytes.len() as u64, opaque: mesh.opaque_indices, translucent: mesh.translucent_indices() });
        Ok(())
    }

    /// Uploads (or replaces) an entity mesh.
    pub fn upload_entity_mesh(&mut self, id: MeshId, vertices: &[EntityVertex], indices: &[u32]) -> Result<()> {
        self.remove_mesh(id);
        if indices.is_empty() {
            return Ok(());
        }
        let vbytes = EntityVertex::slice_as_bytes(vertices);
        let mut data = Vec::with_capacity(vbytes.len() + indices.len() * 4);
        data.extend_from_slice(vbytes);
        data.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
        let staging = Buffer::with_data(&self.ctx, &data, vk::BufferUsageFlags::TRANSFER_SRC, "entity mesh staging")?;
        let buffer = Buffer::new(
            &self.ctx,
            data.len() as u64,
            vk::BufferUsageFlags::VERTEX_BUFFER | vk::BufferUsageFlags::INDEX_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
            MemoryLocation::GpuOnly,
            "entity mesh",
        )?;
        self.pending.push(PendingCopy { staging, dst: buffer.buffer });
        self.stats.mesh_bytes += buffer.size;
        self.meshes.insert(id, GpuMesh { buffer, index_offset: vbytes.len() as u64, opaque: indices.len() as u32, translucent: 0 });
        Ok(())
    }

    pub fn remove_mesh(&mut self, id: MeshId) {
        if let Some(m) = self.meshes.remove(&id) {
            self.stats.mesh_bytes -= m.buffer.size;
            // The previous frame may still read it.
            self.retired.push((self.frame_number.saturating_sub(1), Retired::Buffer(m.buffer)));
        }
    }

    pub fn has_mesh(&self, id: MeshId) -> bool {
        self.meshes.contains_key(&id)
    }

    fn collect_garbage(&mut self) {
        // After waiting on this slot's fence, every frame up to
        // frame_number - FRAMES_IN_FLIGHT has completed.
        let done = self.frame_number.checked_sub(FRAMES_IN_FLIGHT as u64);
        let mut keep = Vec::new();
        for (last_use, r) in self.retired.drain(..) {
            if done.is_some_and(|d| last_use <= d) {
                match r {
                    Retired::Buffer(b) => b.destroy(&self.ctx),
                }
            } else {
                keep.push((last_use, r));
            }
        }
        self.retired = keep;
    }

    fn recreate_swapchain(&mut self) -> Result<()> {
        if self.size.0 == 0 || self.size.1 == 0 {
            return Ok(());
        }
        // SAFETY: idle device before swapchain replacement.
        unsafe { self.ctx.device.device_wait_idle()? };
        let old = self.swapchain.take();
        let new = Swapchain::new(&self.ctx, self.size, self.vsync, old.as_ref().map_or(vk::SwapchainKHR::null(), |s| s.swapchain));
        if let Some(old) = old {
            old.destroy(&self.ctx);
        }
        self.swapchain = Some(new?);
        if let Some(t) = self.targets.take() {
            t.destroy(&self.ctx);
        }
        let extent = self.swapchain.as_ref().unwrap().extent;
        self.targets = Some(Targets::new(&self.ctx, extent, self.samples)?);
        self.write_descriptors();
        self.needs_resize = false;
        Ok(())
    }

    /// Records and presents one frame.
    pub fn render(&mut self, input: &FrameInput<'_>) -> Result<()> {
        if self.size.0 == 0 || self.size.1 == 0 {
            return Ok(());
        }
        if self.needs_resize || self.swapchain.is_none() {
            self.recreate_swapchain()?;
        }
        let slot = (self.frame_number % FRAMES_IN_FLIGHT as u64) as usize;
        let frame_fence = self.frames[slot].fence;
        let d = self.ctx.device.clone();
        // SAFETY: fence belongs to this device.
        unsafe { d.wait_for_fences(&[frame_fence], true, u64::MAX)? };
        self.collect_garbage();

        let sc = self.swapchain.as_ref().expect("swapchain exists");
        let acquired = unsafe { self.ctx.swapchain_fn.acquire_next_image(sc.swapchain, u64::MAX, self.frames[slot].image_available, vk::Fence::null()) };
        let image_index = match acquired {
            Ok((i, _suboptimal)) => i as usize,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.needs_resize = true;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let (image, view, extent, render_finished, can_capture) = (sc.images[image_index], sc.views[image_index], sc.extent, sc.render_finished[image_index], sc.supports_capture);

        // Uniforms for this frame slot (its previous use has completed).
        let (globals, shadows) = self.globals(input, extent);
        {
            let slice = self.uniforms[slot].allocation.as_mut().and_then(|a| a.mapped_slice_mut()).ok_or_else(|| Error::Alloc("uniform buffer is not host-mapped".into()))?;
            // SAFETY: Globals is repr(C) plain f32 data.
            let bytes = unsafe { std::slice::from_raw_parts((&globals as *const Globals).cast::<u8>(), std::mem::size_of::<Globals>()) };
            slice[..bytes.len()].copy_from_slice(bytes);
        }
        let set = self.sets[slot];

        let frame = &self.frames[slot];
        let cmd = frame.cmd;
        unsafe {
            d.reset_fences(&[frame_fence])?;
            d.reset_command_pool(frame.pool, vk::CommandPoolResetFlags::empty())?;
            d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
        }

        // Mesh uploads.
        if !self.pending.is_empty() {
            for p in &self.pending {
                let region = [vk::BufferCopy::default().size(p.staging.size)];
                unsafe { d.cmd_copy_buffer(cmd, p.staging.buffer, p.dst, &region) };
            }
            let barrier = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT | vk::PipelineStageFlags2::INDEX_INPUT)
                .dst_access_mask(vk::AccessFlags2::VERTEX_ATTRIBUTE_READ | vk::AccessFlags2::INDEX_READ)];
            unsafe { d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&barrier)) };
            let frame_number = self.frame_number;
            for p in self.pending.drain(..) {
                self.retired.push((frame_number, Retired::Buffer(p.staging)));
            }
        }

        let color = vk::ImageAspectFlags::COLOR;
        let depth_aspect = vk::ImageAspectFlags::DEPTH;
        let stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
        let layout = self.pipelines.layout;
        let ro = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        let attach = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        let depth_attach = vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL;
        let all = (vk::PipelineStageFlags2::ALL_COMMANDS, vk::AccessFlags2::NONE);
        let color_write = (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE);
        let depth_tests = vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS;
        let depth_write = (depth_tests, vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE);
        let sampled = (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
        let rect = |w: u32, h: u32| vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: w, height: h } };
        let viewport = |w: u32, h: u32| [vk::Viewport { x: 0.0, y: 0.0, width: w as f32, height: h as f32, min_depth: 0.0, max_depth: 1.0 }];
        let default_push = Push::default();

        let mut draws = 0usize;
        let mut triangles = 0u64;
        let meshes = &self.meshes;
        // Draws the opaque or translucent part of each listed section.
        let draw_sections = |list: &[Draw], translucent: bool, draws: &mut usize, triangles: &mut u64| {
            for draw in list {
                let Some(m) = meshes.get(&draw.mesh) else { continue };
                let (count, first) = if translucent { (m.translucent, m.opaque) } else { (m.opaque, 0) };
                if count == 0 {
                    continue;
                }
                let push = Push { origin: [draw.origin.x, draw.origin.y, draw.origin.z, 0.0], ..Push::default() };
                // SAFETY: recording state; buffers are alive for this frame.
                unsafe {
                    d.cmd_push_constants(cmd, layout, stages, 0, &push.bytes()[..32]);
                    d.cmd_bind_vertex_buffers(cmd, 0, &[m.buffer.buffer], &[0]);
                    d.cmd_bind_index_buffer(cmd, m.buffer.buffer, m.index_offset, vk::IndexType::UINT32);
                    d.cmd_draw_indexed(cmd, count, 1, first, 0, 0);
                }
                *draws += 1;
                *triangles += u64::from(count / 3);
            }
        };

        // Draws the entities of the given passes with the bound pipeline.
        let draw_entities = |passes: &[EntityPass], draws: &mut usize, triangles: &mut u64| {
            for e in input.entities.iter().filter(|e| passes.contains(&e.pass)) {
                let Some(m) = meshes.get(&e.mesh) else { continue };
                let push = Push {
                    origin: [e.tint[0], e.tint[1], e.tint[2], e.flags as f32],
                    misc: [e.light[0], e.light[1], e.layer as f32, 0.0],
                    mat: e.model.to_cols_array(),
                    extra: [e.uv_scale[0], e.uv_scale[1], 0.0, 0.0],
                };
                // SAFETY: recording state; buffers are alive for this frame.
                unsafe {
                    d.cmd_push_constants(cmd, layout, stages, 0, push.bytes());
                    d.cmd_bind_vertex_buffers(cmd, 0, &[m.buffer.buffer], &[0]);
                    d.cmd_bind_index_buffer(cmd, m.buffer.buffer, m.index_offset, vk::IndexType::UINT32);
                    d.cmd_draw_indexed(cmd, m.opaque, 1, 0, 0, 0);
                }
                *draws += 1;
                *triangles += u64::from(m.opaque / 3);
            }
        };

        // 1. Sky lookup table.
        let (lw, lh) = SKY_LUT_SIZE;
        image_barrier(&self.ctx, cmd, self.sky_lut.image, color, (vk::ImageLayout::UNDEFINED, attach), all, color_write, (0, 1), 1);
        let lut_att = [vk::RenderingAttachmentInfo::default().image_view(self.sky_lut.view).image_layout(attach).load_op(vk::AttachmentLoadOp::DONT_CARE).store_op(vk::AttachmentStoreOp::STORE)];
        unsafe {
            d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(rect(lw, lh)).layer_count(1).color_attachments(&lut_att));
            d.cmd_set_viewport(cmd, 0, &viewport(lw, lh));
            d.cmd_set_scissor(cmd, 0, &[rect(lw, lh)]);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.sky_lut);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
            d.cmd_push_constants(cmd, layout, stages, 0, default_push.bytes());
            d.cmd_draw(cmd, 3, 1, 0, 0);
            d.cmd_end_rendering(cmd);
        }
        image_barrier(&self.ctx, cmd, self.sky_lut.image, color, (attach, ro), color_write, sampled, (0, 1), 1);

        // 2. Shadow map (always cleared, so it is valid to sample).
        let sres = self.shadow_resolution.max(16);
        image_barrier(&self.ctx, cmd, self.shadow.image, depth_aspect, (vk::ImageLayout::UNDEFINED, depth_attach), all, depth_write, (0, 1), 1);
        let shadow_att = vk::RenderingAttachmentInfo::default()
            .image_view(self.shadow.view)
            .image_layout(depth_attach)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
        unsafe {
            d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(rect(sres, sres)).layer_count(1).depth_attachment(&shadow_att));
            if shadows {
                d.cmd_set_viewport(cmd, 0, &viewport(sres, sres));
                d.cmd_set_scissor(cmd, 0, &[rect(sres, sres)]);
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.shadow);
                d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
                d.cmd_push_constants(cmd, layout, stages, 0, default_push.bytes());
                let (mut sd, mut st) = (0, 0);
                draw_sections(input.shadow_casters, false, &mut sd, &mut st);
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.entity_shadow);
                draw_entities(&[EntityPass::Culled, EntityPass::TwoSided], &mut sd, &mut st);
            }
            d.cmd_end_rendering(cmd);
        }
        image_barrier(&self.ctx, cmd, self.shadow.image, depth_aspect, (depth_attach, ro), (vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS, vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE), sampled, (0, 1), 1);

        // 3. Scene, in HDR with MSAA, resolved into `hdr`.
        let targets = self.targets.as_ref().expect("render targets exist");
        let (w, h) = (extent.width, extent.height);
        let scene_target = targets.color_msaa.as_ref().unwrap_or(&targets.hdr);
        image_barrier(&self.ctx, cmd, scene_target.image, color, (vk::ImageLayout::UNDEFINED, attach), all, color_write, (0, 1), 1);
        if targets.color_msaa.is_some() {
            image_barrier(&self.ctx, cmd, targets.hdr.image, color, (vk::ImageLayout::UNDEFINED, attach), all, color_write, (0, 1), 1);
        }
        image_barrier(&self.ctx, cmd, targets.depth.image, depth_aspect, (vk::ImageLayout::UNDEFINED, depth_attach), all, depth_write, (0, 1), 1);
        let msaa = targets.color_msaa.is_some();
        // 3a. Sky and opaque terrain. The opaque depth is resolved (or copied)
        // into `depth_resolved` so water can measure its own thickness.
        let opaque_color = [vk::RenderingAttachmentInfo::default()
            .image_view(scene_target.view)
            .image_layout(attach)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)];
        let mut opaque_depth = vk::RenderingAttachmentInfo::default()
            .image_view(targets.depth.view)
            .image_layout(depth_attach)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 0.0, stencil: 0 } });
        if msaa {
            image_barrier(&self.ctx, cmd, targets.depth_resolved.image, depth_aspect, (vk::ImageLayout::UNDEFINED, depth_attach), all, depth_write, (0, 1), 1);
            opaque_depth = opaque_depth.resolve_mode(vk::ResolveModeFlags::SAMPLE_ZERO).resolve_image_view(targets.depth_resolved.view).resolve_image_layout(depth_attach);
        }
        unsafe {
            d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(rect(w, h)).layer_count(1).color_attachments(&opaque_color).depth_attachment(&opaque_depth));
            d.cmd_set_viewport(cmd, 0, &viewport(w, h));
            d.cmd_set_scissor(cmd, 0, &[rect(w, h)]);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.sky);
            d.cmd_push_constants(cmd, layout, stages, 0, default_push.bytes());
            d.cmd_draw(cmd, 3, 1, 0, 0);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.opaque);
            draw_sections(input.opaque, false, &mut draws, &mut triangles);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.entity);
            draw_entities(&[EntityPass::Culled], &mut draws, &mut triangles);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.entity_nocull);
            draw_entities(&[EntityPass::TwoSided], &mut draws, &mut triangles);
            d.cmd_end_rendering(cmd);
        }
        let attachments_done = (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT | depth_tests,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
        );
        if msaa {
            image_barrier(&self.ctx, cmd, targets.depth_resolved.image, depth_aspect, (depth_attach, ro), attachments_done, sampled, (0, 1), 1);
        } else {
            let transfer_read = (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_READ);
            let transfer_write = (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_WRITE);
            image_barrier(&self.ctx, cmd, targets.depth.image, depth_aspect, (depth_attach, vk::ImageLayout::TRANSFER_SRC_OPTIMAL), attachments_done, transfer_read, (0, 1), 1);
            image_barrier(&self.ctx, cmd, targets.depth_resolved.image, depth_aspect, (vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL), all, transfer_write, (0, 1), 1);
            let sub = vk::ImageSubresourceLayers::default().aspect_mask(depth_aspect).layer_count(1);
            let region = [vk::ImageCopy::default().src_subresource(sub).dst_subresource(sub).extent(vk::Extent3D { width: w, height: h, depth: 1 })];
            unsafe {
                d.cmd_copy_image(cmd, targets.depth.image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, targets.depth_resolved.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &region);
            }
            image_barrier(&self.ctx, cmd, targets.depth.image, depth_aspect, (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, depth_attach), transfer_read, depth_write, (0, 1), 1);
            image_barrier(&self.ctx, cmd, targets.depth_resolved.image, depth_aspect, (vk::ImageLayout::TRANSFER_DST_OPTIMAL, ro), transfer_write, sampled, (0, 1), 1);
        }
        // The second pass continues on the same attachments.
        let continue_barrier = [vk::MemoryBarrier2::default()
            .src_stage_mask(attachments_done.0)
            .src_access_mask(attachments_done.1)
            .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT | depth_tests)
            .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ)];
        unsafe { d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&continue_barrier)) };

        // 3b. Translucent terrain, then resolve the colour into `hdr`.
        let mut blend_color = vk::RenderingAttachmentInfo::default()
            .image_view(scene_target.view)
            .image_layout(attach)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(if msaa { vk::AttachmentStoreOp::DONT_CARE } else { vk::AttachmentStoreOp::STORE });
        if msaa {
            blend_color = blend_color.resolve_mode(vk::ResolveModeFlags::AVERAGE).resolve_image_view(targets.hdr.view).resolve_image_layout(attach);
        }
        let blend_color = [blend_color];
        let blend_depth =
            vk::RenderingAttachmentInfo::default().image_view(targets.depth.view).image_layout(depth_attach).load_op(vk::AttachmentLoadOp::LOAD).store_op(vk::AttachmentStoreOp::DONT_CARE);
        unsafe {
            d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(rect(w, h)).layer_count(1).color_attachments(&blend_color).depth_attachment(&blend_depth));
            d.cmd_set_viewport(cmd, 0, &viewport(w, h));
            d.cmd_set_scissor(cmd, 0, &[rect(w, h)]);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.entity_blend);
            draw_entities(&[EntityPass::Blended], &mut draws, &mut triangles);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.translucent);
            draw_sections(input.translucent, true, &mut draws, &mut triangles);
            d.cmd_end_rendering(cmd);
        }
        image_barrier(&self.ctx, cmd, targets.hdr.image, color, (attach, ro), color_write, sampled, (0, 1), 1);

        // 4. Tonemap to the display, then the HUD.
        image_barrier(&self.ctx, cmd, image, color, (vk::ImageLayout::UNDEFINED, attach), all, color_write, (0, 1), 1);
        let out_att = [vk::RenderingAttachmentInfo::default().image_view(view).image_layout(attach).load_op(vk::AttachmentLoadOp::DONT_CARE).store_op(vk::AttachmentStoreOp::STORE)];
        unsafe {
            d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(rect(w, h)).layer_count(1).color_attachments(&out_att));
            d.cmd_set_viewport(cmd, 0, &viewport(w, h));
            d.cmd_set_scissor(cmd, 0, &[rect(w, h)]);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.composite);
            d.cmd_push_constants(cmd, layout, stages, 0, default_push.bytes());
            d.cmd_draw(cmd, 3, 1, 0, 0);
            if let Some((id, proj)) = input.overlay
                && let Some(m) = self.meshes.get(&id)
                && m.translucent > 0
            {
                let hud = Push { mat: proj.to_cols_array(), ..Push::default() };
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.hud);
                d.cmd_push_constants(cmd, layout, stages, 0, hud.bytes());
                d.cmd_bind_vertex_buffers(cmd, 0, &[m.buffer.buffer], &[0]);
                d.cmd_bind_index_buffer(cmd, m.buffer.buffer, m.index_offset, vk::IndexType::UINT32);
                d.cmd_draw_indexed(cmd, m.translucent, 1, m.opaque, 0, 0);
                draws += 1;
            }
            d.cmd_end_rendering(cmd);
        }

        // Optional capture: copy the image into a host buffer before present.
        let capture = match self.capture.take() {
            Some(path) if can_capture => {
                let size = u64::from(extent.width) * u64::from(extent.height) * 4;
                let buf = Buffer::new(&self.ctx, size, vk::BufferUsageFlags::TRANSFER_DST, MemoryLocation::GpuToCpu, "capture")?;
                image_barrier(
                    &self.ctx,
                    cmd,
                    image,
                    color,
                    (vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
                    (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
                    (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_READ),
                    (0, 1),
                    1,
                );
                let region = [vk::BufferImageCopy::default()
                    .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(color).layer_count(1))
                    .image_extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })];
                unsafe { d.cmd_copy_image_to_buffer(cmd, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buf.buffer, &region) };
                image_barrier(
                    &self.ctx,
                    cmd,
                    image,
                    color,
                    (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR),
                    (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_READ),
                    (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
                    (0, 1),
                    1,
                );
                Some((path, buf))
            }
            Some(path) => {
                tracing::error!(path = %path.display(), "this swapchain cannot be read back; screenshot skipped");
                None
            }
            None => {
                image_barrier(
                    &self.ctx,
                    cmd,
                    image,
                    color,
                    (vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR),
                    (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
                    (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
                    (0, 1),
                    1,
                );
                None
            }
        };

        unsafe {
            d.end_command_buffer(cmd)?;
            let wait = [vk::SemaphoreSubmitInfo::default().semaphore(self.frames[slot].image_available).stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)];
            let signal = [vk::SemaphoreSubmitInfo::default().semaphore(render_finished).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            let submit = [vk::SubmitInfo2::default().wait_semaphore_infos(&wait).signal_semaphore_infos(&signal).command_buffer_infos(&cmds)];
            d.queue_submit2(self.ctx.queue, &submit, frame_fence)?;
        }
        self.frame_number += 1;
        self.stats.draws = draws;
        self.stats.triangles = triangles;
        self.stats.meshes = self.meshes.len();

        let swapchains = [self.swapchain.as_ref().unwrap().swapchain];
        let indices = [image_index as u32];
        let waits = [render_finished];
        let present = vk::PresentInfoKHR::default().wait_semaphores(&waits).swapchains(&swapchains).image_indices(&indices);
        match unsafe { self.ctx.swapchain_fn.queue_present(self.ctx.queue, &present) } {
            Ok(false) => {}
            Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.needs_resize = true,
            Err(e) => return Err(e.into()),
        }

        if let Some((path, mut buf)) = capture {
            unsafe { d.wait_for_fences(&[frame_fence], true, u64::MAX)? };
            let format = self.swapchain.as_ref().unwrap().format;
            let result = save_capture(&mut buf, extent, format, &path);
            buf.destroy(&self.ctx);
            result?;
            tracing::info!(path = %path.display(), "saved screenshot");
        }
        Ok(())
    }
}

fn save_capture(buf: &mut Buffer, extent: vk::Extent2D, format: vk::Format, path: &std::path::Path) -> Result<()> {
    let data = buf.allocation.as_mut().and_then(|a| a.mapped_slice_mut()).ok_or_else(|| Error::Capture("readback buffer is not mapped".into()))?;
    let len = (extent.width * extent.height * 4) as usize;
    let mut pixels = data[..len].to_vec();
    if matches!(format, vk::Format::B8G8R8A8_SRGB | vk::Format::B8G8R8A8_UNORM) {
        for px in pixels.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }
    for px in pixels.chunks_exact_mut(4) {
        px[3] = 255;
    }
    image::save_buffer(path, &pixels, extent.width, extent.height, image::ColorType::Rgba8).map_err(|e| Error::Capture(e.to_string()))
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: wait for the GPU, then destroy everything this renderer created.
        unsafe {
            let _ = self.ctx.device.device_wait_idle();
        }
        for p in std::mem::take(&mut self.pending) {
            p.staging.destroy(&self.ctx);
        }
        for (_, r) in std::mem::take(&mut self.retired) {
            match r {
                Retired::Buffer(b) => b.destroy(&self.ctx),
            }
        }
        for (_, m) in std::mem::take(&mut self.meshes) {
            m.buffer.destroy(&self.ctx);
        }
        for t in [self.textures.take(), self.entity_textures.take()].into_iter().flatten() {
            t.destroy(&self.ctx);
        }
        if let Some(t) = self.targets.take() {
            t.destroy(&self.ctx);
        }
        for u in std::mem::take(&mut self.uniforms) {
            u.destroy(&self.ctx);
        }
        // Placeholders keep the fields valid after the real images are gone.
        let sky_lut = std::mem::replace(&mut self.sky_lut, Image { image: vk::Image::null(), view: vk::ImageView::null(), allocation: None });
        sky_lut.destroy(&self.ctx);
        let shadow = std::mem::replace(&mut self.shadow, Image { image: vk::Image::null(), view: vk::ImageView::null(), allocation: None });
        shadow.destroy(&self.ctx);
        unsafe {
            self.ctx.device.destroy_sampler(self.linear_sampler, None);
            self.ctx.device.destroy_sampler(self.shadow_sampler, None);
        }
        if let Some(s) = self.swapchain.take() {
            s.destroy(&self.ctx);
        }
        unsafe {
            let d = &self.ctx.device;
            for f in &self.frames {
                d.destroy_fence(f.fence, None);
                d.destroy_semaphore(f.image_available, None);
                d.destroy_command_pool(f.pool, None);
            }
            d.destroy_command_pool(self.upload_pool, None);
            d.destroy_descriptor_pool(self.descriptor_pool, None);
        }
        self.pipelines.destroy(&self.ctx);
        // `ctx` drops last (field drop after this body).
    }
}

/// The largest supported sample count not above the request.
fn pick_samples(ctx: &Context, wanted: u32) -> vk::SampleCountFlags {
    let ok = ctx.limits.framebuffer_color_sample_counts & ctx.limits.framebuffer_depth_sample_counts;
    for (n, flag) in [(8, vk::SampleCountFlags::TYPE_8), (4, vk::SampleCountFlags::TYPE_4), (2, vk::SampleCountFlags::TYPE_2)] {
        if wanted >= n && ok.contains(flag) {
            return flag;
        }
    }
    vk::SampleCountFlags::TYPE_1
}

impl Renderer {
    /// Texture layers currently on the GPU.
    pub fn texture_layers(&self) -> u32 {
        self.textures.as_ref().map_or(0, |t| t.layers)
    }
}
