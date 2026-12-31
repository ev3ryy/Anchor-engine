use std::ffi::CStr;

use ash::{Device, vk};

use crate::Error;
use crate::shader::state::{BlendMode, GraphicsState};

pub struct Modules {
    pub vertex: vk::ShaderModule,
    pub fragment: vk::ShaderModule,
}

#[derive(Clone, Copy)]
pub struct VertexAttribute {
    pub location: u32,
    pub format: vk::Format,
    pub offset: u32,
}

#[derive(Clone, Copy)]
pub struct VertexLayout {
    pub stride: u32,
    pub attributes: &'static [VertexAttribute],
}

const POSITION_ONLY_VERTEX: VertexLayout = VertexLayout {
    stride: 32,
    attributes: &[VertexAttribute {
        location: 0,
        format: vk::Format::R32G32B32_SFLOAT,
        offset: 0,
    }],
};

const POSITION_UV_VERTEX: VertexLayout = VertexLayout {
    stride: 32,
    attributes: &[
        VertexAttribute {
            location: 0,
            format: vk::Format::R32G32B32_SFLOAT,
            offset: 0,
        },
        VertexAttribute {
            location: 2,
            format: vk::Format::R32G32_SFLOAT,
            offset: 24,
        },
    ],
};

const UI_RECT_VERTEX: VertexLayout = VertexLayout {
    stride: 48,
    attributes: &[
        VertexAttribute {
            location: 0,
            format: vk::Format::R32G32_SFLOAT,
            offset: 0,
        },
        VertexAttribute {
            location: 1,
            format: vk::Format::R32G32B32A32_SFLOAT,
            offset: 8,
        },
        VertexAttribute {
            location: 2,
            format: vk::Format::R32G32B32A32_SFLOAT,
            offset: 24,
        },
        VertexAttribute {
            location: 3,
            format: vk::Format::R32_UINT,
            offset: 40,
        },
        VertexAttribute {
            location: 4,
            format: vk::Format::R32_UINT,
            offset: 44,
        },
    ],
};

const UI_IMAGE_VERTEX: VertexLayout = VertexLayout {
    stride: 32,
    attributes: &[
        VertexAttribute {
            location: 0,
            format: vk::Format::R32G32_SFLOAT,
            offset: 0,
        },
        VertexAttribute {
            location: 1,
            format: vk::Format::R32G32_SFLOAT,
            offset: 8,
        },
        VertexAttribute {
            location: 2,
            format: vk::Format::R32_UINT,
            offset: 16,
        },
        VertexAttribute {
            location: 3,
            format: vk::Format::R32_UINT,
            offset: 20,
        },
        VertexAttribute {
            location: 4,
            format: vk::Format::R32_UINT,
            offset: 24,
        },
        VertexAttribute {
            location: 5,
            format: vk::Format::R32_UINT,
            offset: 28,
        },
    ],
};

pub fn vertex_layout(name: &str) -> Option<VertexLayout> {
    match name {
        "shadow" => Some(POSITION_ONLY_VERTEX),
        "visibility" | "visibility_cutout" | "shadow_cutout" => Some(POSITION_UV_VERTEX),
        "silhouette" => Some(POSITION_ONLY_VERTEX),
        "ui_rect" => Some(UI_RECT_VERTEX),
        "ui_image" => Some(UI_IMAGE_VERTEX),
        _ => None,
    }
}

pub fn create_modules(
    device: &Device,
    vertex: &[u32],
    fragment: Option<&[u32]>,
) -> Result<Modules, Error> {
    let vertex_info = vk::ShaderModuleCreateInfo::default().code(vertex);
    let vertex = unsafe { device.create_shader_module(&vertex_info, None)? };
    let Some(fragment) = fragment else {
        return Ok(Modules {
            vertex,
            fragment: vk::ShaderModule::null(),
        });
    };
    let fragment_info = vk::ShaderModuleCreateInfo::default().code(fragment);
    let fragment = match unsafe { device.create_shader_module(&fragment_info, None) } {
        Ok(fragment) => fragment,
        Err(err) => {
            unsafe { device.destroy_shader_module(vertex, None) };
            return Err(err.into());
        }
    };
    Ok(Modules { vertex, fragment })
}

pub fn create_compute_module(device: &Device, code: &[u32]) -> Result<vk::ShaderModule, Error> {
    let info = vk::ShaderModuleCreateInfo::default().code(code);
    unsafe {
        device
            .create_shader_module(&info, None)
            .map_err(Error::from)
    }
}

fn vertex_input(
    layout: Option<&VertexLayout>,
) -> (
    Vec<vk::VertexInputBindingDescription>,
    Vec<vk::VertexInputAttributeDescription>,
) {
    let Some(layout) = layout else {
        return (Vec::new(), Vec::new());
    };
    let bindings = vec![
        vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(layout.stride)
            .input_rate(vk::VertexInputRate::VERTEX),
    ];
    let attributes = layout
        .attributes
        .iter()
        .map(|attribute| {
            vk::VertexInputAttributeDescription::default()
                .location(attribute.location)
                .binding(0)
                .format(attribute.format)
                .offset(attribute.offset)
        })
        .collect();
    (bindings, attributes)
}

pub fn destroy_module(device: &Device, module: vk::ShaderModule) {
    if module != vk::ShaderModule::null() {
        unsafe { device.destroy_shader_module(module, None) };
    }
}

pub fn create_graphics(
    device: &Device,
    cache: vk::PipelineCache,
    modules: &Modules,
    vertex_entry: &CStr,
    fragment_entry: Option<&CStr>,
    layout: vk::PipelineLayout,
    state: &GraphicsState,
    vertex_layout: Option<&VertexLayout>,
    color_format: Option<vk::Format>,
    depth_format: vk::Format,
    samples: vk::SampleCountFlags,
    spec: &[(u32, u32)],
) -> Result<vk::Pipeline, Error> {
    let spec_entries: Vec<vk::SpecializationMapEntry> = spec
        .iter()
        .enumerate()
        .map(|(index, (id, _))| {
            vk::SpecializationMapEntry::default()
                .constant_id(*id)
                .offset((index * 4) as u32)
                .size(4)
        })
        .collect();
    let spec_data: Vec<u8> = spec
        .iter()
        .flat_map(|(_, value)| value.to_le_bytes())
        .collect();
    let spec_info = vk::SpecializationInfo::default()
        .map_entries(&spec_entries)
        .data(&spec_data);
    let spec_info = (!spec.is_empty()).then_some(spec_info);

    let mut vertex_stage = vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::VERTEX)
        .module(modules.vertex)
        .name(vertex_entry);
    let mut fragment_stage = fragment_entry.map(|name| {
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(modules.fragment)
            .name(name)
    });
    if let Some(spec_info) = spec_info.as_ref() {
        vertex_stage = vertex_stage.specialization_info(spec_info);
        if let Some(stage) = fragment_stage.as_mut() {
            *stage = stage.specialization_info(spec_info);
        }
    }
    let mut stages = vec![vertex_stage];
    if let Some(stage) = fragment_stage {
        stages.push(stage);
    }

    let (bindings, attributes) = vertex_input(vertex_layout);
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&bindings)
        .vertex_attribute_descriptions(&attributes);
    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(state.topology)
        .primitive_restart_enable(false);
    let viewport_state = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(state.cull)
        .front_face(state.front_face)
        .line_width(1.0);
    let multisample =
        vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(samples);
    let write_mask = match state.blend {
        BlendMode::Premultiplied => {
            vk::ColorComponentFlags::R | vk::ColorComponentFlags::G | vk::ColorComponentFlags::B
        }
        BlendMode::AlphaOnly => vk::ColorComponentFlags::A,
        _ => {
            vk::ColorComponentFlags::R
                | vk::ColorComponentFlags::G
                | vk::ColorComponentFlags::B
                | vk::ColorComponentFlags::A
        }
    };
    let mut color_attachment =
        vk::PipelineColorBlendAttachmentState::default().color_write_mask(write_mask);
    if state.blend == BlendMode::Alpha {
        color_attachment = color_attachment
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD);
    } else if state.blend == BlendMode::Add {
        color_attachment = color_attachment
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE)
            .alpha_blend_op(vk::BlendOp::ADD);
    } else if state.blend == BlendMode::Premultiplied {
        color_attachment = color_attachment
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ZERO)
            .alpha_blend_op(vk::BlendOp::ADD);
    } else if state.blend == BlendMode::PremultipliedAlpha {
        color_attachment = color_attachment
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD);
    }
    let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(state.depth_test)
        .depth_write_enable(state.depth_write)
        .depth_compare_op(state.depth_compare);
    let color_formats = color_format.into_iter().collect::<Vec<_>>();
    let color_attachments = if color_formats.is_empty() {
        Vec::new()
    } else {
        vec![color_attachment]
    };
    let color_blend =
        vk::PipelineColorBlendStateCreateInfo::default().attachments(&color_attachments);
    let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic_state =
        vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(&color_formats)
        .depth_attachment_format(depth_format);
    let pipeline_info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&input_assembly)
        .viewport_state(&viewport_state)
        .rasterization_state(&rasterization)
        .multisample_state(&multisample)
        .depth_stencil_state(&depth_stencil)
        .color_blend_state(&color_blend)
        .dynamic_state(&dynamic_state)
        .layout(layout)
        .push_next(&mut rendering);

    match unsafe { device.create_graphics_pipelines(cache, &[pipeline_info], None) } {
        Ok(mut pipelines) => Ok(pipelines.remove(0)),
        Err((pipelines, err)) => {
            unsafe {
                for pipeline in pipelines {
                    if pipeline != vk::Pipeline::null() {
                        device.destroy_pipeline(pipeline, None);
                    }
                }
            }
            Err(err.into())
        }
    }
}
