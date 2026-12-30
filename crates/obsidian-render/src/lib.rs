//! Vulkan renderer.
//!
//! Vulkan 1.3 core with dynamic rendering and synchronization2, through ash.
//! The renderer owns GPU copies of section meshes (keyed by caller-chosen
//! ids) and the block texture array; each frame the caller supplies the
//! camera and the list of sections to draw.
//!
//! Resource lifetime: two frames in flight. Anything the GPU might still be
//! reading (replaced meshes, staging buffers) goes on a retire list tagged
//! with the last frame that used it, and is destroyed once that frame's
//! fence has signalled.

mod context;
mod pipeline;
mod resources;
mod swapchain;
mod texture;

use std::collections::HashMap;
use std::path::PathBuf;

use ash::vk;
use glam::{Mat4, Vec3};
use gpu_allocator::MemoryLocation;
use obsidian_assets::TextureArray;
use obsidian_mesh::{SectionMesh, Vertex};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use thiserror::Error;

use crate::context::Context;
use crate::pipeline::{ORIGIN_OFFSET, Pipelines, Push};
use crate::resources::{Buffer, image_barrier};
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
}

/// One section to draw: mesh id and its minimum corner relative to the camera.
#[derive(Clone, Copy, Debug)]
pub struct Draw {
    pub mesh: MeshId,
    pub origin: Vec3,
}

pub struct FrameInput<'a> {
    pub view_proj: Mat4,
    /// Linear-space sky colour; also the fog colour.
    pub sky: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
    pub opaque: &'a [Draw],
    /// Drawn after opaque, in the given order (far to near).
    pub translucent: &'a [Draw],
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
    descriptor_set: vk::DescriptorSet,
    textures: Option<GpuTextures>,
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
        let pipelines = Pipelines::new(&ctx, swapchain.format)?;
        let d = &ctx.device;

        let pool_sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(1),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLER).descriptor_count(1),
        ];
        // SAFETY: valid device; objects destroyed in Drop.
        let descriptor_pool = unsafe { d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&pool_sizes), None)? };
        let layouts = [pipelines.set_layout];
        let descriptor_set = unsafe { d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(descriptor_pool).set_layouts(&layouts))?[0] };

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
            descriptor_set,
            textures: None,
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
        let image_info = [vk::DescriptorImageInfo::default().image_view(new.image.view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let sampler_info = [vk::DescriptorImageInfo::default().sampler(new.sampler)];
        let writes = [
            vk::WriteDescriptorSet::default().dst_set(self.descriptor_set).dst_binding(0).descriptor_type(vk::DescriptorType::SAMPLED_IMAGE).image_info(&image_info),
            vk::WriteDescriptorSet::default().dst_set(self.descriptor_set).dst_binding(1).descriptor_type(vk::DescriptorType::SAMPLER).image_info(&sampler_info),
        ];
        unsafe { self.ctx.device.update_descriptor_sets(&writes, &[]) };
        if let Some(old) = self.textures.replace(new) {
            old.destroy(&self.ctx);
        }
        Ok(())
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
        let (image, view, extent, depth_image, depth_view, render_finished, can_capture) =
            (sc.images[image_index], sc.views[image_index], sc.extent, sc.depth.image, sc.depth.view, sc.render_finished[image_index], sc.supports_capture);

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
        image_barrier(
            &self.ctx,
            cmd,
            image,
            color,
            (vk::ImageLayout::UNDEFINED, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
            (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::NONE),
            (vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
            (0, 1),
            1,
        );
        image_barrier(
            &self.ctx,
            cmd,
            depth_image,
            vk::ImageAspectFlags::DEPTH,
            (vk::ImageLayout::UNDEFINED, vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL),
            (vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS, vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
            (vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS, vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
            (0, 1),
            1,
        );

        let color_attachment = [vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [input.sky[0], input.sky[1], input.sky[2], 1.0] } })];
        let depth_attachment = vk::RenderingAttachmentInfo::default()
            .image_view(depth_view)
            .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::DONT_CARE)
            .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 0.0, stencil: 0 } });
        let render_area = vk::Rect2D { offset: vk::Offset2D::default(), extent };
        let rendering = vk::RenderingInfo::default().render_area(render_area).layer_count(1).color_attachments(&color_attachment).depth_attachment(&depth_attachment);

        let push = Push {
            view_proj: input.view_proj.to_cols_array(),
            origin: [0.0; 4],
            fog_color: [input.sky[0], input.sky[1], input.sky[2], 1.0],
            fog: [input.fog_start, input.fog_end, 0.0, 0.0],
        };
        // SAFETY: Push is repr(C) plain f32 data.
        let push_bytes = unsafe { std::slice::from_raw_parts((&push as *const Push).cast::<u8>(), std::mem::size_of::<Push>()) };
        let stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;

        let mut draws = 0usize;
        let mut triangles = 0u64;
        unsafe {
            d.cmd_begin_rendering(cmd, &rendering);
            d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_set_scissor(cmd, 0, &[render_area]);
            for (pipeline, list, translucent) in [(self.pipelines.opaque, input.opaque, false), (self.pipelines.translucent, input.translucent, true)] {
                if list.is_empty() {
                    continue;
                }
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
                d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.layout, 0, &[self.descriptor_set], &[]);
                d.cmd_push_constants(cmd, self.pipelines.layout, stages, 0, push_bytes);
                for draw in list {
                    let Some(m) = self.meshes.get(&draw.mesh) else { continue };
                    let (count, first) = if translucent { (m.translucent, m.opaque) } else { (m.opaque, 0) };
                    if count == 0 {
                        continue;
                    }
                    let origin = [draw.origin.x, draw.origin.y, draw.origin.z, 0.0];
                    let origin_bytes = std::slice::from_raw_parts(origin.as_ptr().cast::<u8>(), 16);
                    d.cmd_push_constants(cmd, self.pipelines.layout, stages, ORIGIN_OFFSET, origin_bytes);
                    d.cmd_bind_vertex_buffers(cmd, 0, &[m.buffer.buffer], &[0]);
                    d.cmd_bind_index_buffer(cmd, m.buffer.buffer, m.index_offset, vk::IndexType::UINT32);
                    d.cmd_draw_indexed(cmd, count, 1, first, 0, 0);
                    draws += 1;
                    triangles += u64::from(count / 3);
                }
            }
            if let Some((id, proj)) = input.overlay
                && let Some(m) = self.meshes.get(&id)
                && m.translucent > 0
            {
                let hud = Push { view_proj: proj.to_cols_array(), origin: [0.0; 4], fog_color: [0.0; 4], fog: [f32::MAX, f32::MAX, 0.0, 0.0] };
                let hud_bytes = std::slice::from_raw_parts((&hud as *const Push).cast::<u8>(), std::mem::size_of::<Push>());
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.translucent);
                d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipelines.layout, 0, &[self.descriptor_set], &[]);
                d.cmd_push_constants(cmd, self.pipelines.layout, stages, 0, hud_bytes);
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
        if let Some(t) = self.textures.take() {
            t.destroy(&self.ctx);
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

impl Renderer {
    /// Texture layers currently on the GPU.
    pub fn texture_layers(&self) -> u32 {
        self.textures.as_ref().map_or(0, |t| t.layers)
    }
}
