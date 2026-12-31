use std::ffi::CStr;

use ash::{Device, vk};

use crate::Error;
use crate::shader::state::{BlendMode, GraphicsState};

pub struct Modules {
    pub vertex: vk::ShaderModule,
    pub fragment: vk::ShaderModule,
}

#[derive(Clone, Copy)]
pub struct VertexBinding {
    pub binding: u32,
    pub stride: u32,
}

#[derive(Clone, Copy)]
pub struct VertexAttribute {
    pub location: u32,
    pub binding: u32,
    pub format: vk::Format,
    pub offset: u32,
}

#[derive(Clone, Copy)]
pub struct VertexLayout {
    pub bindings: &'static [VertexBinding],
    pub attributes: &'static [VertexAttribute],
}

const fn binding(binding: u32, stride: u32) -> VertexBinding {
    VertexBinding { binding, stride }
}

const fn attribute(
    location: u32,
    binding: u32,
    format: vk::Format,
    offset: u32,
) -> VertexAttribute {
    VertexAttribute {
        location,
        binding,
        format,
        offset,
    }
}

const MESH_BINDING: VertexBinding = binding(0, 32);
const SKIN_BINDING: VertexBinding = binding(1, 12);

const POSITION_ONLY_ATTRIBUTES: &[VertexAttribute] = &[attribute(
    0,
    0,
    vk::Format::R32G32B32_SFLOAT,
    0,
)];

const POSITION_UV_ATTRIBUTES: &[VertexAttribute] = &[
    attribute(0, 0, vk::Format::R32G32B32_SFLOAT, 0),
    attribute(2, 0, vk::Format::R32G32_SFLOAT, 24),
];

const POSITION_ONLY_VERTEX: VertexLayout = VertexLayout {
    bindings: &[MESH_BINDING],
    attributes: POSITION_ONLY_ATTRIBUTES,
};

const POSITION_UV_VERTEX: VertexLayout = VertexLayout {
    bindings: &[MESH_BINDING],
    attributes: POSITION_UV_ATTRIBUTES,
};

const POSITION_ONLY_SKINNED: VertexLayout = VertexLayout {
    bindings: &[MESH_BINDING, SKIN_BINDING],
    attributes: &[
        attribute(0, 0, vk::Format::R32G32B32_SFLOAT, 0),
        attribute(3, 1, vk::Format::R16G16B16A16_UINT, 0),
        attribute(4, 1, vk::Format::R8G8B8A8_UNORM, 8),
    ],
};

const POSITION_UV_SKINNED: VertexLayout = VertexLayout {
    bindings: &[MESH_BINDING, SKIN_BINDING],
    attributes: &[
        attribute(0, 0, vk::Format::R32G32B32_SFLOAT, 0),
        attribute(2, 0, vk::Format::R32G32_SFLOAT, 24),
        attribute(3, 1, vk::Format::R16G16B16A16_UINT, 0),
        attribute(4, 1, vk::Format::R8G8B8A8_UNORM, 8),
    ],
};

const UI_MESH_BINDING: VertexBinding = binding(0, 48);
const UI_IMAGE_BINDING: VertexBinding = binding(0, 32);

const UI_RECT_VERTEX: VertexLayout = VertexLayout {
    bindings: &[UI_MESH_BINDING],
    attributes: &[
        attribute(0, 0, vk::Format::R32G32_SFLOAT, 0),
        attribute(1, 0, vk::Format::R32G32B32A32_SFLOAT, 8),
        attribute(2, 0, vk::Format::R32G32B32A32_SFLOAT, 24),
        attribute(3, 0, vk::Format::R32_UINT, 40),
        attribute(4, 0, vk::Format::R32_UINT, 44),
    ],
};

const UI_IMAGE_VERTEX: VertexLayout = VertexLayout {
    bindings: &[UI_IMAGE_BINDING],
    attributes: &[
        attribute(0, 0, vk::Format::R32G32_SFLOAT, 0),
        attribute(1, 0, vk::Format::R32G32_SFLOAT, 8),
        attribute(2, 0, vk::Format::R32_UINT, 16),
        attribute(3, 0, vk::Format::R32_UINT, 20),
        attribute(4, 0, vk::Format::R32_UINT, 24),
        attribute(5, 0, vk::Format::R32_UINT, 28),
    ],
};

pub fn vertex_layout(name: &str, skinned: bool) -> Option<VertexLayout> {
    let base = name.strip_suffix("_skinned").unwrap_or(name);
    match base {
        "shadow" | "silhouette" => Some(if skinned {
            POSITION_ONLY_SKINNED
        } else {
            POSITION_ONLY_VERTEX
        }),
        "visibility" | "visibility_cutout" | "shadow_cutout" => Some(if skinned {
            POSITION_UV_SKINNED
        } else {
            POSITION_UV_VERTEX
        }),
        "ui_rect" if !skinned => Some(UI_RECT_VERTEX),
        "ui_image" if !skinned => Some(UI_IMAGE_VERTEX),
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
    let bindings = layout
        .bindings
        .iter()
        .map(|binding| {
            vk::VertexInputBindingDescription::default()
                .binding(binding.binding)
                .stride(binding.stride)
                .input_rate(vk::VertexInputRate::VERTEX)
        })
        .collect();
    let attributes = layout
        .attributes
        .iter()
        .map(|attribute| {
            vk::VertexInputAttributeDescription::default()
                .location(attribute.location)
                .binding(attribute.binding)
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

#[cfg(test)]
mod tests {
    use ash::vk;

    use super::{VertexLayout, vertex_layout};

    fn attribute(layout: &VertexLayout, location: u32) -> super::VertexAttribute {
        *layout
            .attributes
            .iter()
            .find(|attribute| attribute.location == location)
            .unwrap_or_else(|| panic!("missing attribute {location}"))
    }

    #[test]
    fn static_mesh_layouts_use_only_binding_zero() {
        for (name, expected_locations) in [
            ("shadow", vec![0]),
            ("silhouette", vec![0]),
            ("visibility", vec![0, 2]),
            ("visibility_cutout", vec![0, 2]),
            ("shadow_cutout", vec![0, 2]),
        ] {
            let layout = vertex_layout(name, false).expect("static layout");
            assert_eq!(layout.bindings.len(), 1, "{name}");
            assert_eq!(layout.bindings[0].binding, 0);
            assert_eq!(layout.bindings[0].stride, 32);
            let mut locations: Vec<u32> = layout
                .attributes
                .iter()
                .map(|attribute| attribute.location)
                .collect();
            locations.sort_unstable();
            assert_eq!(locations, expected_locations, "{name}");
            assert!(layout.attributes.iter().all(|attribute| attribute.binding == 0));
        }
    }

    #[test]
    fn skinned_layouts_add_binding_one_joints_and_weights() {
        for name in [
            "shadow",
            "shadow_skinned",
            "silhouette",
            "silhouette_skinned",
        ] {
            let layout = vertex_layout(name, true).expect("skinned position layout");
            assert_eq!(layout.bindings.len(), 2, "{name}");
            assert_eq!(layout.bindings[0].binding, 0);
            assert_eq!(layout.bindings[0].stride, 32);
            assert_eq!(layout.bindings[1].binding, 1);
            assert_eq!(layout.bindings[1].stride, 12);
            let joints = attribute(&layout, 3);
            assert_eq!(joints.binding, 1);
            assert_eq!(joints.format, vk::Format::R16G16B16A16_UINT);
            assert_eq!(joints.offset, 0);
            let weights = attribute(&layout, 4);
            assert_eq!(weights.binding, 1);
            assert_eq!(weights.format, vk::Format::R8G8B8A8_UNORM);
            assert_eq!(weights.offset, 8);
            assert!(
                layout.attributes.iter().all(|attribute| attribute.location != 1),
                "{name}: normals are not a vertex input"
            );
        }
        for name in ["visibility", "visibility_cutout", "shadow_cutout"] {
            let layout = vertex_layout(name, true).expect("skinned uv layout");
            assert_eq!(layout.bindings.len(), 2, "{name}");
            assert_eq!(attribute(&layout, 0).binding, 0);
            assert_eq!(attribute(&layout, 2).binding, 0);
            assert_eq!(attribute(&layout, 2).offset, 24);
            assert_eq!(attribute(&layout, 3).binding, 1);
            assert_eq!(attribute(&layout, 4).binding, 1);
            assert!(!layout
                .attributes
                .iter()
                .any(|attribute| attribute.location == 1));
        }
    }

    #[test]
    fn ui_and_unknown_layouts_ignore_skinning() {
        let rect = vertex_layout("ui_rect", false).expect("ui rect");
        assert_eq!(rect.bindings.len(), 1);
        assert_eq!(rect.bindings[0].stride, 48);
        let image = vertex_layout("ui_image", false).expect("ui image");
        assert_eq!(image.bindings.len(), 1);
        assert_eq!(image.bindings[0].stride, 32);
        assert!(vertex_layout("ui_rect", true).is_none());
        assert!(vertex_layout("ui_image", true).is_none());
        assert!(vertex_layout("post", false).is_none());
        assert!(vertex_layout("post", true).is_none());
    }

    #[test]
    fn skinned_suffix_resolves_to_the_skinned_layout() {
        let layout = vertex_layout("visibility_skinned", true).expect("layout");
        assert_eq!(layout.bindings.len(), 2);
        assert_eq!(attribute(&layout, 3).binding, 1);
    }
}
