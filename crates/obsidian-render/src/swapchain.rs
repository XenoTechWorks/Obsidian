//! Swapchain and depth buffer.

use ash::vk;

use crate::context::Context;
use crate::resources::Image;
use crate::Result;

pub const DEPTH_FORMAT: vk::Format = vk::Format::D32_SFLOAT;

pub struct Swapchain {
    pub swapchain: vk::SwapchainKHR,
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    pub images: Vec<vk::Image>,
    pub views: Vec<vk::ImageView>,
    /// Signalled when rendering to image i finishes; waited on by present.
    /// One per image, because presentation may hold a semaphore until that
    /// image is acquired again.
    pub render_finished: Vec<vk::Semaphore>,
    pub depth: Image,
    pub supports_capture: bool,
}

impl Swapchain {
    pub fn new(ctx: &Context, size: (u32, u32), vsync: bool, old: vk::SwapchainKHR) -> Result<Self> {
        // SAFETY: all handles are owned by `ctx` and valid.
        let caps = unsafe { ctx.surface_fn.get_physical_device_surface_capabilities(ctx.physical, ctx.surface)? };
        let formats = unsafe { ctx.surface_fn.get_physical_device_surface_formats(ctx.physical, ctx.surface)? };
        let modes = unsafe { ctx.surface_fn.get_physical_device_surface_present_modes(ctx.physical, ctx.surface)? };

        let format = formats
            .iter()
            .find(|f| matches!(f.format, vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB) && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR)
            .copied()
            .unwrap_or(formats[0]);
        let present_mode = if vsync {
            vk::PresentModeKHR::FIFO
        } else if modes.contains(&vk::PresentModeKHR::MAILBOX) {
            vk::PresentModeKHR::MAILBOX
        } else if modes.contains(&vk::PresentModeKHR::IMMEDIATE) {
            vk::PresentModeKHR::IMMEDIATE
        } else {
            vk::PresentModeKHR::FIFO
        };
        let extent = if caps.current_extent.width != u32::MAX {
            caps.current_extent
        } else {
            vk::Extent2D {
                width: size.0.clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: size.1.clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        };
        let mut image_count = caps.min_image_count + 1;
        if caps.max_image_count > 0 {
            image_count = image_count.min(caps.max_image_count);
        }
        let supports_capture = caps.supported_usage_flags.contains(vk::ImageUsageFlags::TRANSFER_SRC);
        let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT;
        if supports_capture {
            usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        }
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(ctx.surface)
            .min_image_count(image_count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
            .present_mode(present_mode)
            .clipped(true)
            .old_swapchain(old);
        let swapchain = unsafe { ctx.swapchain_fn.create_swapchain(&info, None)? };
        let images = unsafe { ctx.swapchain_fn.get_swapchain_images(swapchain)? };
        let mut views = Vec::with_capacity(images.len());
        let mut render_finished = Vec::with_capacity(images.len());
        for &image in &images {
            let vi = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format.format)
                .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1));
            views.push(unsafe { ctx.device.create_image_view(&vi, None)? });
            render_finished.push(unsafe { ctx.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)? });
        }
        let depth_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(DEPTH_FORMAT)
            .extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let depth = Image::new(ctx, &depth_info, vk::ImageViewType::TYPE_2D, vk::ImageAspectFlags::DEPTH, "depth")?;
        tracing::info!(width = extent.width, height = extent.height, ?present_mode, format = ?format.format, images = images.len(), "swapchain created");
        Ok(Self { swapchain, format: format.format, extent, images, views, render_finished, depth, supports_capture })
    }

    pub fn destroy(self, ctx: &Context) {
        // SAFETY: the device is idle when a swapchain is destroyed.
        unsafe {
            for v in &self.views {
                ctx.device.destroy_image_view(*v, None);
            }
            for s in &self.render_finished {
                ctx.device.destroy_semaphore(*s, None);
            }
            ctx.swapchain_fn.destroy_swapchain(self.swapchain, None);
        }
        self.depth.destroy(ctx);
    }
}
