//! Terrain pipelines: opaque (alpha-tested) and translucent (blended).

use ash::vk;

use crate::Result;
use crate::context::Context;
use crate::swapchain::DEPTH_FORMAT;

static TERRAIN_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/terrain.spv"));

/// Push constant block shared by both stages (see shaders/terrain.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Push {
    pub view_proj: [f32; 16],
    pub origin: [f32; 4],
    pub fog_color: [f32; 4],
    pub fog: [f32; 4],
}

pub const PUSH_SIZE: u32 = std::mem::size_of::<Push>() as u32;
pub const ORIGIN_OFFSET: u32 = 64;

pub struct Pipelines {
    pub set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    pub opaque: vk::Pipeline,
    pub translucent: vk::Pipeline,
}

impl Pipelines {
    pub fn new(ctx: &Context, color_format: vk::Format) -> Result<Self> {
        let d = &ctx.device;
        let bindings = [
            vk::DescriptorSetLayoutBinding::default().binding(0).descriptor_type(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(1).stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default().binding(1).descriptor_type(vk::DescriptorType::SAMPLER).descriptor_count(1).stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        // SAFETY: valid device and create infos; destroyed in `destroy`.
        let set_layout = unsafe { d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)? };
        let ranges = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT).offset(0).size(PUSH_SIZE)];
        let set_layouts = [set_layout];
        let layout = unsafe { d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts).push_constant_ranges(&ranges), None)? };

        let code: Vec<u32> = TERRAIN_SPV.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        let module = unsafe { d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)? };

        let opaque = build(ctx, layout, module, color_format, c"fs_opaque", false)?;
        let translucent = build(ctx, layout, module, color_format, c"fs_translucent", true)?;
        unsafe { d.destroy_shader_module(module, None) };
        Ok(Self { set_layout, layout, opaque, translucent })
    }

    pub fn destroy(&self, ctx: &Context) {
        // SAFETY: device is idle.
        unsafe {
            ctx.device.destroy_pipeline(self.opaque, None);
            ctx.device.destroy_pipeline(self.translucent, None);
            ctx.device.destroy_pipeline_layout(self.layout, None);
            ctx.device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

fn build(ctx: &Context, layout: vk::PipelineLayout, module: vk::ShaderModule, color_format: vk::Format, fs: &std::ffi::CStr, blend: bool) -> Result<vk::Pipeline> {
    let stages = [
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(module).name(c"vs_main"),
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(module).name(fs),
    ];
    let vb = [vk::VertexInputBindingDescription::default().binding(0).stride(16).input_rate(vk::VertexInputRate::VERTEX)];
    let attrs = [
        vk::VertexInputAttributeDescription::default().location(0).binding(0).format(vk::Format::R16G16B16A16_UINT).offset(0),
        vk::VertexInputAttributeDescription::default().location(1).binding(0).format(vk::Format::R8G8B8A8_UINT).offset(8),
        vk::VertexInputAttributeDescription::default().location(2).binding(0).format(vk::Format::R8G8B8A8_UNORM).offset(12),
    ];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(&vb).vertex_attribute_descriptions(&attrs);
    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    // Mesh faces wind counter-clockwise seen from outside; the projection's
    // Y flip keeps that counter-clockwise in Vulkan's framebuffer space.
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::BACK)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
    // Reverse-Z: near = 1, infinity = 0.
    let depth = vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(true)
        .depth_write_enable(!blend)
        .depth_compare_op(vk::CompareOp::GREATER_OR_EQUAL);
    let attachment = [if blend {
        vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)
    } else {
        vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA)
    }];
    let color_blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachment);
    let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
    let color_formats = [color_format];
    let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&color_formats).depth_attachment_format(DEPTH_FORMAT);
    let info = [vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&input_assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&multisample)
        .depth_stencil_state(&depth)
        .color_blend_state(&color_blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering)];
    // SAFETY: all referenced state lives until the call returns.
    let pipelines = unsafe { ctx.device.create_graphics_pipelines(vk::PipelineCache::null(), &info, None) }.map_err(|(_, e)| e)?;
    Ok(pipelines[0])
}
