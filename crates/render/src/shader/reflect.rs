use ash::vk;
use spirq::ReflectConfig;
use spirq::entry_point::ExecutionModel;
use spirq::ty::{DescriptorType, Type};
use spirq::var::Variable;

use super::layout::{
    Binding, FRAME_PUSH_BYTES, Limits, PARTICLE_PUSH_BYTES, PushRange, SetPlan, StageBinding,
    StageInterval, UI_PUSH_BYTES, merge_push_ranges, plan_sets,
};

const BINDLESS_TEXTURES: u32 = 0;
const BINDLESS_SAMPLERS: u32 = 1;
const BINDLESS_MATERIALS: u32 = 2;
const BINDLESS_PARAMS: u32 = 3;
const BINDLESS_WORLDS: u32 = 4;
const BINDLESS_LIGHTS: u32 = 5;
const BINDLESS_SKIN_MATRICES: u32 = 6;
const BINDLESS_TEXTURE_STREAMING: u32 = 7;
const SAMPLER_COUNT: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub push: Vec<PushRange>,
    pub sets: Vec<Vec<Binding>>,
    pub vertex_inputs: Vec<u32>,
}

pub fn reflect_graphics(
    vertex: &[u32],
    vertex_entry: &str,
    fragment: Option<&[u32]>,
    fragment_entry: Option<&str>,
    limits: &Limits,
) -> Result<Interface, String> {
    let vertex_stage = reflect_stage(vertex, vertex_entry, vk::ShaderStageFlags::VERTEX)?;
    if vertex_stage.execution != ExecutionModel::Vertex {
        return Err(format!(
            "{vertex_entry} is {:?}, expected a vertex shader",
            vertex_stage.execution
        ));
    }
    let fragment_stage = match (fragment, fragment_entry) {
        (Some(fragment), Some(entry)) => {
            let stage = reflect_stage(fragment, entry, vk::ShaderStageFlags::FRAGMENT)?;
            if stage.execution != ExecutionModel::Fragment {
                return Err(format!(
                    "{entry} is {:?}, expected a fragment shader",
                    stage.execution
                ));
            }
            Some(stage)
        }
        (None, None) => None,
        _ => return Err("fragment words and entry must be provided together".into()),
    };

    let mut intervals = vertex_stage.intervals;
    let mut bindings = vertex_stage.bindings;
    if let Some(stage) = &fragment_stage {
        intervals.extend(stage.intervals.clone());
        bindings.extend(stage.bindings.clone());
    }
    let push = merge_push_ranges(&intervals, limits.max_push_constants_size)?;
    let SetPlan { sets } = plan_sets(&bindings, limits.max_bound_descriptor_sets)?;
    let mut vertex_inputs = vertex_stage.inputs;
    vertex_inputs.sort_unstable();
    vertex_inputs.dedup();
    Ok(Interface {
        push,
        sets,
        vertex_inputs,
    })
}

pub fn reflect_compute(code: &[u32], entry: &str, limits: &Limits) -> Result<Interface, String> {
    let stage = reflect_stage(code, entry, vk::ShaderStageFlags::COMPUTE)?;
    if stage.execution != ExecutionModel::GLCompute {
        return Err(format!(
            "{entry} is {:?}, expected a compute shader",
            stage.execution
        ));
    }
    let push = merge_push_ranges(&stage.intervals, limits.max_push_constants_size)?;
    let SetPlan { sets } = plan_sets(&stage.bindings, limits.max_bound_descriptor_sets)?;
    Ok(Interface {
        push,
        sets,
        vertex_inputs: Vec::new(),
    })
}

struct StageReflect {
    execution: ExecutionModel,
    intervals: Vec<StageInterval>,
    bindings: Vec<StageBinding>,
    inputs: Vec<u32>,
}

fn reflect_stage(
    words: &[u32],
    entry: &str,
    stage: vk::ShaderStageFlags,
) -> Result<StageReflect, String> {
    let mut config = ReflectConfig::new();
    let entries = config
        .spv(words)
        .reflect()
        .map_err(|err| format!("{entry}: {err}"))?;
    let found = entries
        .iter()
        .find(|candidate| candidate.name == entry)
        .ok_or_else(|| {
            let names: Vec<_> = entries
                .iter()
                .map(|candidate| candidate.name.as_str())
                .collect();
            format!("{entry} was not found in SPIR-V (entries: {names:?})")
        })?;

    let mut intervals = Vec::new();
    let mut bindings = Vec::new();
    let mut inputs = Vec::new();
    for variable in &found.vars {
        match variable {
            Variable::PushConstant { ty, .. } => {
                let (offset, size) = push_span(ty)?;
                intervals.push(StageInterval {
                    stage,
                    offset,
                    size,
                });
            }
            Variable::Descriptor {
                desc_bind,
                desc_ty,
                nbind,
                ..
            } => {
                bindings.push(StageBinding {
                    set: desc_bind.set(),
                    binding: desc_bind.bind(),
                    ty: descriptor_type(desc_ty)?,
                    count: *nbind,
                    runtime_array: *nbind == 0,
                    stages: stage,
                });
            }
            Variable::Input { location, .. } if stage == vk::ShaderStageFlags::VERTEX => {
                inputs.push(location.loc());
            }
            Variable::Input { .. } | Variable::Output { .. } | Variable::SpecConstant { .. } => {}
        }
    }

    Ok(StageReflect {
        execution: found.exec_model,
        intervals,
        bindings,
        inputs,
    })
}

fn push_span(ty: &Type) -> Result<(u32, u32), String> {
    let structure = ty
        .as_struct()
        .ok_or_else(|| "push constant is not a struct".to_string())?;
    if structure.members.is_empty() {
        return Err("push constant struct is empty".into());
    }
    let mut min_offset = None;
    let mut max_end = 0u32;
    for member in &structure.members {
        let offset = u32::try_from(
            member
                .offset
                .ok_or_else(|| "push constant member has no offset".to_string())?,
        )
        .map_err(|_| "push constant offset does not fit in u32".to_string())?;
        let size = u32::try_from(
            member
                .ty
                .nbyte()
                .ok_or_else(|| "push constant member has no size".to_string())?,
        )
        .map_err(|_| "push constant member size does not fit in u32".to_string())?;
        min_offset = Some(min_offset.map_or(offset, |current: u32| current.min(offset)));
        max_end = max_end.max(offset.saturating_add(size));
    }
    let offset = min_offset.unwrap_or(0);
    let size = max_end.saturating_sub(offset).div_ceil(4) * 4;
    Ok((offset, size))
}

pub fn validate_bindless(interface: &Interface) -> Result<(), String> {
    if interface.sets.len() > 2 {
        return Err(format!(
            "shader declares descriptor set {}; only bindless set 0 and frame set 1 are available",
            interface.sets.len() - 1
        ));
    }
    if let Some(set) = interface.sets.first() {
        for binding in set {
            match canonical(binding) {
                Ok(()) => {}
                Err(message) => return Err(message),
            }
        }
    }
    for range in &interface.push {
        let end = range
            .offset
            .checked_add(range.size)
            .ok_or_else(|| "push constant range overflows".to_string())?;
        if end > FRAME_PUSH_BYTES {
            return Err(format!(
                "push constant range {}..{end} is outside the frame block 0..{FRAME_PUSH_BYTES}",
                range.offset
            ));
        }
    }
    Ok(())
}

pub fn validate_particle(interface: &Interface) -> Result<(), String> {
    if interface.sets.len() > 3 {
        return Err(format!(
            "particle shader declares descriptor set {}; only sets 0, 1 and 2 are available",
            interface.sets.len() - 1
        ));
    }
    if let Some(set) = interface.sets.first() {
        for binding in set {
            canonical(binding)?;
        }
    }
    if let Some(set) = interface.sets.get(2) {
        for binding in set {
            particle_binding(binding)?;
        }
    }
    for range in &interface.push {
        let end = range
            .offset
            .checked_add(range.size)
            .ok_or_else(|| "push constant range overflows".to_string())?;
        if end > PARTICLE_PUSH_BYTES {
            return Err(format!(
                "particle push constant range {}..{end} is outside the particle block 0..{PARTICLE_PUSH_BYTES}",
                range.offset
            ));
        }
    }
    Ok(())
}

pub fn validate_ui(interface: &Interface) -> Result<(), String> {
    if interface.sets.len() > 1 {
        return Err(format!(
            "UI shader declares descriptor set {}; only the UI set 0 is available",
            interface.sets.len() - 1
        ));
    }
    if let Some(set) = interface.sets.first() {
        for binding in set {
            ui_binding(binding)?;
        }
    }
    for range in &interface.push {
        let end = range
            .offset
            .checked_add(range.size)
            .ok_or_else(|| "push constant range overflows".to_string())?;
        if end > UI_PUSH_BYTES {
            return Err(format!(
                "UI push constant range {}..{end} is outside the UI block 0..{UI_PUSH_BYTES}",
                range.offset
            ));
        }
    }
    Ok(())
}

fn ui_binding(binding: &Binding) -> Result<(), String> {
    let (ty, count) = match binding.binding {
        0 => (
            vk::DescriptorType::SAMPLED_IMAGE,
            crate::ui::TEXTURE_CAPACITY,
        ),
        1 => (vk::DescriptorType::SAMPLER, crate::ui::SAMPLER_COUNT),
        other => {
            return Err(format!(
                "descriptor set 0 binding {other} is not part of the UI texture table"
            ));
        }
    };
    if binding.ty != ty {
        return Err(format!(
            "descriptor set 0 binding {} has type {:?}, UI layout declares {ty:?}",
            binding.binding, binding.ty
        ));
    }
    if binding.runtime_array {
        return Err(format!(
            "descriptor set 0 binding {} cannot be a runtime array",
            binding.binding
        ));
    }
    if binding.count != count {
        return Err(format!(
            "descriptor set 0 binding {} count is {}, UI layout declares {count}",
            binding.binding, binding.count
        ));
    }
    Ok(())
}

fn particle_binding(binding: &Binding) -> Result<(), String> {
    let expected = match binding.binding {
        0..=10 | 14..=27 => vk::DescriptorType::STORAGE_BUFFER,
        11 => vk::DescriptorType::STORAGE_IMAGE,
        12 | 13 => vk::DescriptorType::SAMPLED_IMAGE,
        other => {
            return Err(format!(
                "descriptor set 2 binding {other} is not part of the particle layout"
            ));
        }
    };
    if binding.ty != expected {
        return Err(format!(
            "descriptor set 2 binding {} has type {:?}, particle layout declares {expected:?}",
            binding.binding, binding.ty
        ));
    }
    if binding.runtime_array {
        return Err(format!(
            "descriptor set 2 binding {} cannot be a runtime array",
            binding.binding
        ));
    }
    if binding.count != 1 {
        return Err(format!(
            "descriptor set 2 binding {} count is {}, expected 1",
            binding.binding, binding.count
        ));
    }
    Ok(())
}

fn canonical(binding: &Binding) -> Result<(), String> {
    let (ty, runtime_array, count) = match binding.binding {
        BINDLESS_TEXTURES => (vk::DescriptorType::SAMPLED_IMAGE, true, 0),
        BINDLESS_SAMPLERS => (vk::DescriptorType::SAMPLER, false, SAMPLER_COUNT),
        BINDLESS_MATERIALS
        | BINDLESS_PARAMS
        | BINDLESS_WORLDS
        | BINDLESS_LIGHTS
        | BINDLESS_SKIN_MATRICES
        | BINDLESS_TEXTURE_STREAMING => (vk::DescriptorType::STORAGE_BUFFER, false, 1),
        other => {
            return Err(format!(
                "descriptor set 0 binding {other} is not part of the bindless layout"
            ));
        }
    };
    if binding.ty != ty {
        return Err(format!(
            "descriptor set 0 binding {} has type {:?}, bindless layout declares {ty:?}",
            binding.binding, binding.ty
        ));
    }
    if runtime_array {
        if !binding.runtime_array {
            return Err(format!(
                "descriptor set 0 binding {} must be a runtime array",
                binding.binding
            ));
        }
        return Ok(());
    }
    if binding.runtime_array {
        return Err(format!(
            "descriptor set 0 binding {} cannot be a runtime array",
            binding.binding
        ));
    }
    if binding.count != count {
        return Err(format!(
            "descriptor set 0 binding {} count is {}, bindless layout declares {count}",
            binding.binding, binding.count
        ));
    }
    Ok(())
}

fn descriptor_type(ty: &DescriptorType) -> Result<vk::DescriptorType, String> {
    Ok(match ty {
        DescriptorType::Sampler() => vk::DescriptorType::SAMPLER,
        DescriptorType::CombinedImageSampler() => vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        DescriptorType::SampledImage() => vk::DescriptorType::SAMPLED_IMAGE,
        DescriptorType::StorageImage(_) => vk::DescriptorType::STORAGE_IMAGE,
        DescriptorType::UniformTexelBuffer() => vk::DescriptorType::UNIFORM_TEXEL_BUFFER,
        DescriptorType::StorageTexelBuffer(_) => vk::DescriptorType::STORAGE_TEXEL_BUFFER,
        DescriptorType::UniformBuffer() => vk::DescriptorType::UNIFORM_BUFFER,
        DescriptorType::StorageBuffer(_) => vk::DescriptorType::STORAGE_BUFFER,
        DescriptorType::InputAttachment(_) => vk::DescriptorType::INPUT_ATTACHMENT,
        DescriptorType::AccelStruct() => {
            return Err("acceleration structure descriptors are not supported".into());
        }
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use ash::vk;

    use super::{
        reflect_compute, reflect_graphics, validate_bindless, validate_particle, validate_ui,
    };
    use crate::shader::compile::{self, Optimize};
    use crate::shader::layout::{Binding, Limits, UI_PUSH_BYTES};
    use crate::shader::words;

    #[test]
    fn reflects_the_bindless_frame_contract() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let temp = std::env::temp_dir().join("engine-shader-reflect");
        fs::create_dir_all(&temp).expect("temp dir");
        let vertex_path = temp.join("triangle.vert.spv");
        let fragment_path = temp.join("triangle.frag.spv");
        let mut debug_interface = None;
        for optimize in [Optimize::Debug, Optimize::Release] {
            compile::compile_stage(
                &dir.join("visibility_cutout.slang"),
                "vertexMain",
                "vertex",
                &dir,
                optimize,
                &vertex_path,
            )
            .expect("vertex slangc");
            compile::compile_stage(
                &dir.join("visibility_cutout.slang"),
                "fragmentMain",
                "fragment",
                &dir,
                optimize,
                &fragment_path,
            )
            .expect("fragment slangc");
            let vertex = words::spirv_words(&fs::read(&vertex_path).expect("read vertex"))
                .expect("vertex words");
            let fragment = words::spirv_words(&fs::read(&fragment_path).expect("read fragment"))
                .expect("fragment words");
            let interface = reflect_graphics(
                &vertex,
                "vertexMain",
                Some(&fragment),
                Some("fragmentMain"),
                &Limits {
                    max_push_constants_size: 128,
                    max_bound_descriptor_sets: 4,
                },
            )
            .expect("reflect");
            assert_eq!(interface.vertex_inputs, vec![0, 2], "{optimize:?}");
            if matches!(optimize, Optimize::Debug) {
                debug_interface = Some(interface);
            }
        }
        let visibility = debug_interface.expect("debug reflect");
        validate_bindless(&visibility).expect("visibility contract");
        assert!(
            visibility
                .push
                .iter()
                .any(|range| range.offset == 0 && range.size >= 64),
            "{:?}",
            visibility.push
        );
        let compute_path = temp.join("shade.comp.spv");
        compile::compile_stage(
            &dir.join("shade.slang"),
            "shadeMain",
            "compute",
            &dir,
            Optimize::Debug,
            &compute_path,
        )
        .expect("shade slangc");
        let compute =
            words::spirv_words(&fs::read(&compute_path).expect("read shade")).expect("shade words");
        let interface = reflect_compute(
            &compute,
            "shadeMain",
            &Limits {
                max_push_constants_size: 128,
                max_bound_descriptor_sets: 4,
            },
        )
        .expect("reflect shade");
        validate_bindless(&interface).expect("bindless contract");
        assert!(interface.sets.len() <= 2);
        let set = interface.sets.first().expect("set 0");
        let textures = find_binding(set, 0);
        assert_eq!(textures.ty, vk::DescriptorType::SAMPLED_IMAGE);
        assert!(textures.runtime_array);
        assert_eq!(textures.count, 0);
        let samplers = find_binding(set, 1);
        assert_eq!(samplers.ty, vk::DescriptorType::SAMPLER);
        assert_eq!(samplers.count, 4);
        assert!(!samplers.runtime_array);
        assert_eq!(find_binding(set, 2).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set, 2).count, 1);
        assert_eq!(find_binding(set, 3).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set, 3).count, 1);
        assert_eq!(find_binding(set, 4).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set, 4).count, 1);
        assert_eq!(find_binding(set, 5).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set, 5).count, 1);
        assert_eq!(find_binding(set, 6).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set, 6).count, 1);
        assert_eq!(find_binding(set, 7).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set, 7).count, 1);
    }

    #[test]
    fn reflects_the_ui_contract() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let temp = std::env::temp_dir().join("engine-shader-reflect-ui");
        fs::create_dir_all(&temp).expect("temp dir");
        let limits = Limits {
            max_push_constants_size: 128,
            max_bound_descriptor_sets: 4,
        };
        let compile = |name: &str, stage: &str, entry: &str| {
            let output = temp.join(format!("{name}.{stage}.spv"));
            compile::compile_stage(
                &dir.join(format!("{name}.slang")),
                entry,
                stage,
                &dir,
                Optimize::Debug,
                &output,
            )
            .expect("ui slangc");
            words::spirv_words(&fs::read(&output).expect("read ui spv")).expect("ui words")
        };

        let rect_vertex = compile("ui_rect", "vertex", "vertexMain");
        let rect_fragment = compile("ui_rect", "fragment", "fragmentMain");
        let rect = reflect_graphics(
            &rect_vertex,
            "vertexMain",
            Some(&rect_fragment),
            Some("fragmentMain"),
            &limits,
        )
        .expect("reflect ui_rect");
        validate_ui(&rect).expect("ui_rect contract");
        assert_eq!(rect.vertex_inputs, vec![0, 1, 2, 3, 4]);
        assert!(
            rect.push
                .iter()
                .all(|range| range.offset + range.size <= UI_PUSH_BYTES)
        );
        assert!(rect.sets.is_empty());

        let image_vertex = compile("ui_image", "vertex", "vertexMain");
        let image_fragment = compile("ui_image", "fragment", "fragmentMain");
        let image = reflect_graphics(
            &image_vertex,
            "vertexMain",
            Some(&image_fragment),
            Some("fragmentMain"),
            &limits,
        )
        .expect("reflect ui_image");
        validate_ui(&image).expect("ui_image contract");
        assert_eq!(image.vertex_inputs, vec![0, 1, 2, 3, 4, 5]);
        assert!(validate_bindless(&image).is_err());
        assert_eq!(image.sets.len(), 1);
        let textures = find_binding(&image.sets[0], 0);
        assert_eq!(textures.ty, vk::DescriptorType::SAMPLED_IMAGE);
        assert_eq!(textures.count, crate::ui::TEXTURE_CAPACITY);
        assert!(!textures.runtime_array);
        let samplers = find_binding(&image.sets[0], 1);
        assert_eq!(samplers.ty, vk::DescriptorType::SAMPLER);
        assert_eq!(samplers.count, crate::ui::SAMPLER_COUNT);
        assert!(!samplers.runtime_array);
        assert!(
            image
                .push
                .iter()
                .all(|range| range.offset + range.size <= UI_PUSH_BYTES)
        );
    }

    fn find_binding(set: &[Binding], binding: u32) -> &Binding {
        set.iter()
            .find(|slot| slot.binding == binding)
            .unwrap_or_else(|| panic!("missing binding {binding}"))
    }

    #[test]
    fn reflects_the_skinned_pass_contracts() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let temp = std::env::temp_dir().join("engine-shader-reflect-skin");
        fs::create_dir_all(&temp).expect("temp dir");
        let limits = Limits {
            max_push_constants_size: 128,
            max_bound_descriptor_sets: 4,
        };
        let compile = |name: &str, stage: &str, entry: &str| {
            let output = temp.join(format!("{name}.{stage}.spv"));
            compile::compile_stage(
                &dir.join(format!("{name}.slang")),
                entry,
                stage,
                &dir,
                Optimize::Debug,
                &output,
            )
            .expect("skinned slangc");
            words::spirv_words(&fs::read(&output).expect("read skinned spv"))
                .expect("skinned words")
        };
        let cases: &[(&str, bool, &[u32])] = &[
            ("visibility_skinned", true, &[0, 2, 3, 4]),
            ("visibility_cutout_skinned", true, &[0, 2, 3, 4]),
            ("shadow_skinned", false, &[0, 3, 4]),
            ("shadow_cutout_skinned", true, &[0, 2, 3, 4]),
            ("silhouette_skinned", false, &[0, 3, 4]),
        ];
        for &(name, has_fragment, expected_inputs) in cases {
            let vertex = compile(name, "vertex", "vertexMain");
            let fragment = has_fragment.then(|| compile(name, "fragment", "fragmentMain"));
            let interface = reflect_graphics(
                &vertex,
                "vertexMain",
                fragment.as_deref(),
                has_fragment.then_some("fragmentMain"),
                &limits,
            )
            .expect("reflect skinned");
            validate_bindless(&interface).expect("skinned bindless contract");
            assert_eq!(interface.vertex_inputs, expected_inputs, "{name}");
            let set = interface.sets.first().expect("set 0");
            let skin = find_binding(set, 6);
            assert_eq!(skin.ty, vk::DescriptorType::STORAGE_BUFFER, "{name}");
            assert_eq!(skin.count, 1, "{name}");
            assert!(!skin.runtime_array, "{name}");
        }
    }

    #[test]
    fn reflects_the_particle_contract() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let temp = std::env::temp_dir().join("engine-shader-reflect-particles");
        fs::create_dir_all(&temp).expect("temp dir");
        let limits = Limits {
            max_push_constants_size: 128,
            max_bound_descriptor_sets: 4,
        };
        let vertex_path = temp.join("particle.vert.spv");
        let fragment_path = temp.join("particle.frag.spv");
        compile::compile_stage(
            &dir.join("particle.slang"),
            "vertexMain",
            "vertex",
            &dir,
            Optimize::Debug,
            &vertex_path,
        )
        .expect("particle vertex slangc");
        compile::compile_stage(
            &dir.join("particle.slang"),
            "fragmentMain",
            "fragment",
            &dir,
            Optimize::Debug,
            &fragment_path,
        )
        .expect("particle fragment slangc");
        let vertex =
            words::spirv_words(&fs::read(&vertex_path).expect("read vertex")).expect("words");
        let fragment =
            words::spirv_words(&fs::read(&fragment_path).expect("read fragment")).expect("words");
        let graphics = reflect_graphics(
            &vertex,
            "vertexMain",
            Some(&fragment),
            Some("fragmentMain"),
            &limits,
        )
        .expect("reflect particle");
        validate_particle(&graphics).expect("particle contract");
        assert!(graphics.vertex_inputs.is_empty());
        assert_eq!(graphics.sets.len(), 3);
        assert!(graphics.push.iter().any(|range| range.size <= 64));
        let set2 = &graphics.sets[2];
        assert_eq!(find_binding(set2, 1).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set2, 2).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set2, 5).ty, vk::DescriptorType::STORAGE_BUFFER);
        assert_eq!(find_binding(set2, 12).ty, vk::DescriptorType::SAMPLED_IMAGE);

        let compute_path = temp.join("particle_expand.comp.spv");
        compile::compile_stage(
            &dir.join("particle_expand.slang"),
            "expandMain",
            "compute",
            &dir,
            Optimize::Debug,
            &compute_path,
        )
        .expect("expand slangc");
        let compute =
            words::spirv_words(&fs::read(&compute_path).expect("read expand")).expect("words");
        let interface = reflect_compute(&compute, "expandMain", &limits).expect("reflect expand");
        validate_particle(&interface).expect("expand contract");
        assert_eq!(interface.sets.len(), 3);
        assert!(interface.sets[2].iter().any(|binding| binding.binding == 0));
        assert!(interface.push.iter().any(|range| range.size <= 64));

        let depth_path = temp.join("particle_depth.comp.spv");
        compile::compile_stage(
            &dir.join("particle_depth.slang"),
            "depthMain",
            "compute",
            &dir,
            Optimize::Debug,
            &depth_path,
        )
        .expect("depth slangc");
        let depth = words::spirv_words(&fs::read(&depth_path).expect("read depth")).expect("words");
        let interface = reflect_compute(&depth, "depthMain", &limits).expect("reflect depth");
        validate_particle(&interface).expect("depth contract");
        assert_eq!(interface.sets.len(), 3);
        assert_eq!(
            find_binding(&interface.sets[2], 11).ty,
            vk::DescriptorType::STORAGE_IMAGE
        );
        assert_eq!(
            find_binding(&interface.sets[2], 13).ty,
            vk::DescriptorType::SAMPLED_IMAGE
        );
    }
}
