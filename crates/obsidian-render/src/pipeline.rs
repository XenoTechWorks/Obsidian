//! Pipelines: sky lookup table, shadow map, HDR scene (sky, opaque,
//! translucent, entities), composite to the display, and the HUD overlay.

use std::ffi::CStr;

use ash::vk;

use crate::Result;
use crate::context::Context;

static TERRAIN_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/terrain.spv"));
static SKY_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sky.spv"));
static COMPOSITE_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/composite.spv"));
static HUD_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hud.spv"));

pub const DEPTH_FORMAT: vk::Format = vk::Format::D32_SFLOAT;
pub const HDR_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
pub const SHADOW_FORMAT: vk::Format = vk::Format::D32_SFLOAT;

/// Push constants (see `Push` in shaders/common.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Push {
    pub origin: [f32; 4],
    pub misc: [f32; 4],
    pub mat: [f32; 16],
    pub extra: [f32; 4],
}

pub const PUSH_SIZE: u32 = std::mem::size_of::<Push>() as u32;

impl Push {
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: repr(C) plain f32 data.
        unsafe { std::slice::from_raw_parts((self as *const Push).cast::<u8>(), std::mem::size_of::<Push>()) }
    }
}

pub struct Pipelines {
    pub set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    pub opaque: vk::Pipeline,
    pub translucent: vk::Pipeline,
    pub shadow: vk::Pipeline,
    pub sky_lut: vk::Pipeline,
    pub sky: vk::Pipeline,
    pub composite: vk::Pipeline,
    pub hud: vk::Pipeline,
    /// Entities: back-face culled, two-sided, blended, and shadow casters.
    pub entity: vk::Pipeline,
    pub entity_nocull: vk::Pipeline,
    pub entity_blend: vk::Pipeline,
    pub entity_shadow: vk::Pipeline,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Vertices {
    None,
    Terrain,
    Entity,
}

#[derive(Clone, Copy)]
struct Desc<'a> {
    module: vk::ShaderModule,
    vs: &'a CStr,
    fs: Option<&'a CStr>,
    vertices: Vertices,
    color: Option<vk::Format>,
    depth: Option<vk::Format>,
    samples: vk::SampleCountFlags,
    blend: bool,
    depth_test: bool,
    depth_write: bool,
    compare: vk::CompareOp,
    cull: vk::CullModeFlags,
    alpha_to_coverage: bool,
    depth_bias: bool,
}

impl Pipelines {
    pub fn new(ctx: &Context, display_format: vk::Format, samples: vk::SampleCountFlags) -> Result<Self> {
        let d = &ctx.device;
        let all = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
        let b = |i: u32, ty: vk::DescriptorType| vk::DescriptorSetLayoutBinding::default().binding(i).descriptor_type(ty).descriptor_count(1).stage_flags(all);
        let bindings = [
            b(0, vk::DescriptorType::SAMPLED_IMAGE),
            b(1, vk::DescriptorType::SAMPLER),
            b(2, vk::DescriptorType::SAMPLED_IMAGE),
            b(3, vk::DescriptorType::SAMPLER),
            b(4, vk::DescriptorType::UNIFORM_BUFFER),
            b(5, vk::DescriptorType::SAMPLED_IMAGE),
            b(6, vk::DescriptorType::SAMPLER),
            b(7, vk::DescriptorType::SAMPLED_IMAGE),
            b(8, vk::DescriptorType::SAMPLED_IMAGE),
            b(9, vk::DescriptorType::SAMPLED_IMAGE),
        ];
        // SAFETY: valid device and create infos; destroyed in `destroy`.
        let set_layout = unsafe { d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)? };
        let ranges = [vk::PushConstantRange::default().stage_flags(all).offset(0).size(PUSH_SIZE)];
        let set_layouts = [set_layout];
        let layout = unsafe { d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts).push_constant_ranges(&ranges), None)? };

        let load = |spv: &[u8]| -> Result<vk::ShaderModule> {
            let code: Vec<u32> = spv.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
            Ok(unsafe { d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)? })
        };
        let terrain = load(TERRAIN_SPV)?;
        let sky = load(SKY_SPV)?;
        let composite = load(COMPOSITE_SPV)?;
        let hud = load(HUD_SPV)?;

        let base = Desc {
            module: terrain,
            vs: c"vs_main",
            fs: Some(c"fs_opaque"),
            vertices: Vertices::Terrain,
            color: Some(HDR_FORMAT),
            depth: Some(DEPTH_FORMAT),
            samples,
            blend: false,
            depth_test: true,
            depth_write: true,
            // Reverse-Z: near = 1, infinity = 0.
            compare: vk::CompareOp::GREATER_OR_EQUAL,
            cull: vk::CullModeFlags::BACK,
            alpha_to_coverage: samples != vk::SampleCountFlags::TYPE_1,
            depth_bias: false,
        };
        let opaque = build(ctx, layout, base)?;
        let translucent = build(ctx, layout, Desc { fs: Some(c"fs_translucent"), blend: true, depth_write: false, alpha_to_coverage: false, ..base })?;
        let shadow = build(
            ctx,
            layout,
            Desc {
                vs: c"vs_shadow",
                fs: Some(c"fs_shadow"),
                color: None,
                depth: Some(SHADOW_FORMAT),
                samples: vk::SampleCountFlags::TYPE_1,
                compare: vk::CompareOp::LESS_OR_EQUAL,
                cull: vk::CullModeFlags::NONE,
                alpha_to_coverage: false,
                depth_bias: true,
                ..base
            },
        )?;
        let fullscreen = Desc {
            module: sky,
            vs: c"vs_full",
            fs: Some(c"fs_sky_lut"),
            vertices: Vertices::None,
            color: Some(HDR_FORMAT),
            depth: None,
            samples: vk::SampleCountFlags::TYPE_1,
            blend: false,
            depth_test: false,
            depth_write: false,
            compare: vk::CompareOp::ALWAYS,
            cull: vk::CullModeFlags::NONE,
            alpha_to_coverage: false,
            depth_bias: false,
        };
        let sky_lut = build(ctx, layout, fullscreen)?;
        let sky_p = build(ctx, layout, Desc { fs: Some(c"fs_sky"), depth: Some(DEPTH_FORMAT), samples, ..fullscreen })?;
        let composite_p = build(ctx, layout, Desc { module: composite, fs: Some(c"fs_composite"), color: Some(display_format), ..fullscreen })?;
        let hud_p = build(
            ctx,
            layout,
            Desc { module: hud, vs: c"vs_hud", fs: Some(c"fs_hud"), vertices: Vertices::Terrain, color: Some(display_format), blend: true, cull: vk::CullModeFlags::BACK, ..fullscreen },
        )?;
        let ent = Desc { vs: c"vs_entity", fs: Some(c"fs_entity"), vertices: Vertices::Entity, ..base };
        let entity = build(ctx, layout, ent)?;
        let entity_nocull = build(ctx, layout, Desc { cull: vk::CullModeFlags::NONE, ..ent })?;
        let entity_blend = build(ctx, layout, Desc { fs: Some(c"fs_entity_blend"), blend: true, depth_write: false, alpha_to_coverage: false, ..ent })?;
        let entity_shadow = build(
            ctx,
            layout,
            Desc {
                vs: c"vs_entity_shadow",
                fs: Some(c"fs_entity_shadow"),
                vertices: Vertices::Entity,
                color: None,
                depth: Some(SHADOW_FORMAT),
                samples: vk::SampleCountFlags::TYPE_1,
                compare: vk::CompareOp::LESS_OR_EQUAL,
                cull: vk::CullModeFlags::NONE,
                alpha_to_coverage: false,
                depth_bias: true,
                ..base
            },
        )?;
        unsafe {
            for m in [terrain, sky, composite, hud] {
                d.destroy_shader_module(m, None);
            }
        }
        Ok(Self { set_layout, layout, opaque, translucent, shadow, sky_lut, sky: sky_p, composite: composite_p, hud: hud_p, entity, entity_nocull, entity_blend, entity_shadow })
    }

    pub fn destroy(&self, ctx: &Context) {
        // SAFETY: device is idle.
        unsafe {
            for p in [self.opaque, self.translucent, self.shadow, self.sky_lut, self.sky, self.composite, self.hud, self.entity, self.entity_nocull, self.entity_blend, self.entity_shadow] {
                ctx.device.destroy_pipeline(p, None);
            }
            ctx.device.destroy_pipeline_layout(self.layout, None);
            ctx.device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

fn build(ctx: &Context, layout: vk::PipelineLayout, p: Desc<'_>) -> Result<vk::Pipeline> {
    let mut stages = vec![vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(p.module).name(p.vs)];
    if let Some(fs) = p.fs {
        stages.push(vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(p.module).name(fs));
    }
    let vb = [vk::VertexInputBindingDescription::default().binding(0).stride(20).input_rate(vk::VertexInputRate::VERTEX)];
    let attrs = [
        vk::VertexInputAttributeDescription::default().location(0).binding(0).format(vk::Format::R16G16B16A16_UINT).offset(0),
        vk::VertexInputAttributeDescription::default().location(1).binding(0).format(vk::Format::R8G8B8A8_UINT).offset(8),
        vk::VertexInputAttributeDescription::default().location(2).binding(0).format(vk::Format::R8G8B8A8_UNORM).offset(12),
        vk::VertexInputAttributeDescription::default().location(3).binding(0).format(vk::Format::R8G8B8A8_UINT).offset(16),
    ];
    // Entity vertices: position f32x3, normal snorm8x4, uv f32x2.
    let evb = [vk::VertexInputBindingDescription::default().binding(0).stride(24).input_rate(vk::VertexInputRate::VERTEX)];
    let eattrs = [
        vk::VertexInputAttributeDescription::default().location(0).binding(0).format(vk::Format::R32G32B32_SFLOAT).offset(0),
        vk::VertexInputAttributeDescription::default().location(1).binding(0).format(vk::Format::R8G8B8A8_SNORM).offset(12),
        vk::VertexInputAttributeDescription::default().location(2).binding(0).format(vk::Format::R32G32_SFLOAT).offset(16),
    ];
    let vertex_input = match p.vertices {
        Vertices::Terrain => vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(&vb).vertex_attribute_descriptions(&attrs),
        Vertices::Entity => vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(&evb).vertex_attribute_descriptions(&eattrs),
        Vertices::None => vk::PipelineVertexInputStateCreateInfo::default(),
    };
    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    // Mesh faces wind counter-clockwise seen from outside; the projection's
    // Y flip keeps that counter-clockwise in Vulkan's framebuffer space.
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(p.cull)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .depth_bias_enable(p.depth_bias)
        .depth_bias_constant_factor(1.5)
        .depth_bias_slope_factor(2.0)
        .line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(p.samples).alpha_to_coverage_enable(p.alpha_to_coverage);
    let depth = vk::PipelineDepthStencilStateCreateInfo::default().depth_test_enable(p.depth_test).depth_write_enable(p.depth_write).depth_compare_op(p.compare);
    let attachment = [if p.blend {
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
    let color_blend = if p.color.is_some() { vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachment) } else { vk::PipelineColorBlendStateCreateInfo::default() };
    let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
    let color_formats: Vec<vk::Format> = p.color.into_iter().collect();
    let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&color_formats).depth_attachment_format(p.depth.unwrap_or(vk::Format::UNDEFINED));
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
