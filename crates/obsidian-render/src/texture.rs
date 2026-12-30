//! Texture arrays on the GPU: block textures and entity textures.

use ash::vk;
use obsidian_assets::TextureArray;

use crate::context::Context;
use crate::resources::{Buffer, Image, image_barrier};
use crate::Result;

const FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

pub struct GpuTextures {
    pub image: Image,
    pub sampler: vk::Sampler,
    /// Number of array layers uploaded (may be capped by the GPU limit).
    pub layers: u32,
}

impl GpuTextures {
    /// Uploads every layer and builds mipmaps with blits. Blocks until the
    /// upload finishes (texture uploads are rare).
    pub fn upload(ctx: &Context, pool: vk::CommandPool, array: &TextureArray) -> Result<Self> {
        Self::upload_layers(ctx, pool, array.size(), array.layers.len(), array.bytes(), "block textures")
    }

    /// Uploads `layers` square RGBA8 layers of `size` texels, back to back
    /// in `bytes`.
    pub fn upload_layers(ctx: &Context, pool: vk::CommandPool, size: u32, layers: usize, mut bytes: Vec<u8>, name: &str) -> Result<Self> {
        let max_layers = ctx.limits.max_image_array_layers as usize;
        let mut layers = layers.max(1);
        if layers > max_layers {
            tracing::warn!(layers, max_layers, "more texture layers than the GPU allows; extra layers are dropped");
            layers = max_layers;
        }
        let props = unsafe { ctx.instance.get_physical_device_format_properties(ctx.physical, FORMAT) };
        let can_blit = props.optimal_tiling_features.contains(
            vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::BLIT_DST | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        );
        let mips = if can_blit { size.ilog2() + 1 } else { 1 };

        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(FORMAT)
            .extent(vk::Extent3D { width: size, height: size, depth: 1 })
            .mip_levels(mips)
            .array_layers(layers as u32)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = Image::new(ctx, &info, vk::ImageViewType::TYPE_2D_ARRAY, vk::ImageAspectFlags::COLOR, name)?;

        let layer_bytes = (size * size * 4) as usize;
        bytes.truncate(layers * layer_bytes);
        if bytes.is_empty() {
            bytes = vec![255; layer_bytes];
        }
        let staging = Buffer::with_data(ctx, &bytes, vk::BufferUsageFlags::TRANSFER_SRC, "texture staging")?;

        let d = &ctx.device;
        // SAFETY: one-shot command buffer from our pool, waited on below.
        let cmd = unsafe { d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1))?[0] };
        unsafe { d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))? };
        let color = vk::ImageAspectFlags::COLOR;
        let l = layers as u32;
        image_barrier(
            ctx,
            cmd,
            image.image,
            color,
            (vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL),
            (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
            (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_WRITE),
            (0, mips),
            l,
        );
        let region = [vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(color).mip_level(0).base_array_layer(0).layer_count(l))
            .image_extent(vk::Extent3D { width: size, height: size, depth: 1 })];
        unsafe { d.cmd_copy_buffer_to_image(cmd, staging.buffer, image.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &region) };
        for level in 1..mips {
            image_barrier(
                ctx,
                cmd,
                image.image,
                color,
                (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
                (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_WRITE),
                (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_READ),
                (level - 1, 1),
                l,
            );
            let (src, dst) = ((size >> (level - 1)) as i32, (size >> level) as i32);
            let blit = [vk::ImageBlit::default()
                .src_subresource(vk::ImageSubresourceLayers::default().aspect_mask(color).mip_level(level - 1).layer_count(l))
                .src_offsets([vk::Offset3D::default(), vk::Offset3D { x: src, y: src, z: 1 }])
                .dst_subresource(vk::ImageSubresourceLayers::default().aspect_mask(color).mip_level(level).layer_count(l))
                .dst_offsets([vk::Offset3D::default(), vk::Offset3D { x: dst, y: dst, z: 1 }])];
            unsafe { d.cmd_blit_image(cmd, image.image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, image.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &blit, vk::Filter::LINEAR) };
        }
        // Levels 0..mips-1 are TRANSFER_SRC, the last is TRANSFER_DST.
        if mips > 1 {
            image_barrier(
                ctx,
                cmd,
                image.image,
                color,
                (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
                (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_READ),
                (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ),
                (0, mips - 1),
                l,
            );
        }
        image_barrier(
            ctx,
            cmd,
            image.image,
            color,
            (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
            (vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_WRITE),
            (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ),
            (mips - 1, 1),
            l,
        );
        unsafe {
            d.end_command_buffer(cmd)?;
            let fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            d.queue_submit2(ctx.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], fence)?;
            d.wait_for_fences(&[fence], true, u64::MAX)?;
            d.destroy_fence(fence, None);
            d.free_command_buffers(pool, &[cmd]);
        }
        staging.destroy(ctx);

        // Pixel art: nearest magnification keeps texels crisp up close;
        // trilinear + anisotropic minification keeps distant and grazing
        // surfaces sharp without shimmering.
        let aniso = if ctx.anisotropy { ctx.limits.max_sampler_anisotropy.min(16.0) } else { 1.0 };
        let sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::NEAREST)
            .min_filter(vk::Filter::LINEAR)
            .anisotropy_enable(ctx.anisotropy)
            .max_anisotropy(aniso)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::REPEAT)
            .address_mode_v(vk::SamplerAddressMode::REPEAT)
            .address_mode_w(vk::SamplerAddressMode::REPEAT)
            .max_lod(mips as f32);
        let sampler = unsafe { d.create_sampler(&sampler_info, None)? };
        tracing::debug!(layers, mips, "uploaded {name}");
        Ok(Self { image, sampler, layers: l })
    }

    pub fn destroy(self, ctx: &Context) {
        // SAFETY: device idle.
        unsafe { ctx.device.destroy_sampler(self.sampler, None) };
        self.image.destroy(ctx);
    }
}
