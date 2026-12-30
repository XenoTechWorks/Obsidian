//! Buffers and images backed by gpu-allocator.

use ash::vk;
use gpu_allocator::MemoryLocation;
use gpu_allocator::vulkan::{Allocation, AllocationCreateDesc, AllocationScheme};

use crate::context::Context;
use crate::{Error, Result};

pub struct Buffer {
    pub buffer: vk::Buffer,
    pub allocation: Option<Allocation>,
    pub size: u64,
}

impl Buffer {
    pub fn new(ctx: &Context, size: u64, usage: vk::BufferUsageFlags, location: MemoryLocation, name: &str) -> Result<Self> {
        let info = vk::BufferCreateInfo::default().size(size.max(4)).usage(usage).sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: valid device and create info; the buffer is destroyed in `destroy`.
        let buffer = unsafe { ctx.device.create_buffer(&info, None)? };
        let requirements = unsafe { ctx.device.get_buffer_memory_requirements(buffer) };
        let allocation = ctx
            .allocator
            .lock()
            .unwrap()
            .allocate(&AllocationCreateDesc { name, requirements, location, linear: true, allocation_scheme: AllocationScheme::GpuAllocatorManaged })
            .map_err(|e| {
                unsafe { ctx.device.destroy_buffer(buffer, None) };
                Error::Alloc(e.to_string())
            })?;
        // SAFETY: memory comes from the allocator for these requirements.
        unsafe { ctx.device.bind_buffer_memory(buffer, allocation.memory(), allocation.offset())? };
        Ok(Self { buffer, allocation: Some(allocation), size })
    }

    /// Creates a host-visible buffer filled with `data`.
    pub fn with_data(ctx: &Context, data: &[u8], usage: vk::BufferUsageFlags, name: &str) -> Result<Self> {
        let mut b = Self::new(ctx, data.len() as u64, usage, MemoryLocation::CpuToGpu, name)?;
        let slice = b.allocation.as_mut().and_then(|a| a.mapped_slice_mut()).ok_or_else(|| Error::Alloc("staging buffer is not host-mapped".into()))?;
        slice[..data.len()].copy_from_slice(data);
        Ok(b)
    }

    pub fn destroy(mut self, ctx: &Context) {
        if let Some(a) = self.allocation.take() {
            let _ = ctx.allocator.lock().unwrap().free(a);
        }
        // SAFETY: callers only destroy buffers the GPU has finished using.
        unsafe { ctx.device.destroy_buffer(self.buffer, None) };
    }
}

pub struct Image {
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub allocation: Option<Allocation>,
}

impl Image {
    pub fn new(ctx: &Context, info: &vk::ImageCreateInfo<'_>, view_type: vk::ImageViewType, aspect: vk::ImageAspectFlags, name: &str) -> Result<Self> {
        // SAFETY: valid create info; destroyed in `destroy`.
        let image = unsafe { ctx.device.create_image(info, None)? };
        let requirements = unsafe { ctx.device.get_image_memory_requirements(image) };
        let allocation = ctx
            .allocator
            .lock()
            .unwrap()
            .allocate(&AllocationCreateDesc {
                name,
                requirements,
                location: MemoryLocation::GpuOnly,
                linear: false,
                allocation_scheme: AllocationScheme::GpuAllocatorManaged,
            })
            .map_err(|e| Error::Alloc(e.to_string()))?;
        unsafe { ctx.device.bind_image_memory(image, allocation.memory(), allocation.offset())? };
        let view_info = vk::ImageViewCreateInfo::default().image(image).view_type(view_type).format(info.format).subresource_range(
            vk::ImageSubresourceRange::default().aspect_mask(aspect).base_mip_level(0).level_count(info.mip_levels).base_array_layer(0).layer_count(info.array_layers),
        );
        let view = unsafe { ctx.device.create_image_view(&view_info, None)? };
        Ok(Self { image, view, allocation: Some(allocation) })
    }

    pub fn destroy(mut self, ctx: &Context) {
        // SAFETY: callers only destroy images the GPU has finished using.
        unsafe {
            ctx.device.destroy_image_view(self.view, None);
            ctx.device.destroy_image(self.image, None);
        }
        if let Some(a) = self.allocation.take() {
            let _ = ctx.allocator.lock().unwrap().free(a);
        }
    }
}

/// A synchronization2 image layout transition.
#[allow(clippy::too_many_arguments)]
pub fn image_barrier(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    (old, new): (vk::ImageLayout, vk::ImageLayout),
    (src_stage, src_access): (vk::PipelineStageFlags2, vk::AccessFlags2),
    (dst_stage, dst_access): (vk::PipelineStageFlags2, vk::AccessFlags2),
    mips: (u32, u32),
    layers: u32,
) {
    let barrier = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(src_stage)
        .src_access_mask(src_access)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(aspect).base_mip_level(mips.0).level_count(mips.1).base_array_layer(0).layer_count(layers))];
    // SAFETY: cmd is in the recording state.
    unsafe { ctx.device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&barrier)) };
}
