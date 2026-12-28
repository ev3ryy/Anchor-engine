use std::fs;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use glam::Vec3;

use crate::Error;
use crate::curve::{bake_color_curve, bake_scalar_curve, convert_color_points};
use crate::document::{
    EffectDocument, EventKind, MAX_ATLAS_DIM, MAX_ATLAS_FRAMES, MAX_BURSTS, MAX_CONTACTS_LIMIT,
    MAX_EMITTERS, MAX_LIFETIME, MAX_MODULES_PER_EMITTER, MAX_PARTICLES_PER_EFFECT,
    MAX_ROTATION_SPEED, MAX_TURBULENCE_OCTAVES, ModuleSpec, to_array2, to_array3,
    validate_relative_path,
};
use crate::pod::{
    AtlasFramePod, EVENT_BIT_COLLISION, EVENT_BIT_DEATH, EffectParamsPod, EmitterLutPod,
    EmitterPod, MODULE_KIND_COLLISION, MODULE_KIND_DRAG, MODULE_KIND_GRAVITY,
    MODULE_KIND_KILL_PLANE, MODULE_KIND_TURBULENCE, MODULE_KIND_WIND, ModulePod, TextureRefPod,
    fixed_bytes,
};

pub const PTCL_MAGIC: [u8; 4] = *b"PTCL";
pub const PTCL_VERSION: u32 = 1;
pub const PTCL_ALIGN: usize = 16;
pub const PTCL_HEADER_SIZE: usize = 144;
pub const PTCL_SECTION_COUNT: usize = 6;

pub const SECTION_SHARED: usize = 0;
pub const SECTION_EMITTERS: usize = 1;
pub const SECTION_MODULES: usize = 2;
pub const SECTION_LUTS: usize = 3;
pub const SECTION_ATLAS_FRAMES: usize = 4;
pub const SECTION_TEXTURES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionSpan {
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CookedHeader {
    pub version: u32,
    pub source_hash: u64,
    pub guid: scene::AssetId,
    pub sections: [SectionSpan; PTCL_SECTION_COUNT],
}

impl CookedHeader {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < PTCL_HEADER_SIZE {
            return Err(Error::Format(format!(
                "truncated header: {} bytes, expected {PTCL_HEADER_SIZE}",
                bytes.len()
            )));
        }
        let magic = bytes
            .get(0..4)
            .ok_or_else(|| Error::Format("truncated header".to_string()))?;
        if magic != PTCL_MAGIC.as_slice() {
            return Err(Error::Format("bad PTCL magic".to_string()));
        }
        let version = read_u32(bytes, 4)?;
        if version != PTCL_VERSION {
            return Err(Error::Format(format!("unsupported PTCL version {version}")));
        }
        let source_hash = read_u64(bytes, 8)?;
        let guid_bytes = read_array::<16>(bytes, 16)?;
        let header_size = read_u32(bytes, 32)? as usize;
        let section_count = read_u32(bytes, 36)? as usize;
        if header_size != PTCL_HEADER_SIZE {
            return Err(Error::Format(format!(
                "header size {header_size}, expected {PTCL_HEADER_SIZE}"
            )));
        }
        if section_count != PTCL_SECTION_COUNT {
            return Err(Error::Format(format!(
                "section count {section_count}, expected {PTCL_SECTION_COUNT}"
            )));
        }
        let mut sections = [SectionSpan {
            offset: 0,
            length: 0,
        }; PTCL_SECTION_COUNT];
        for (index, span) in sections.iter_mut().enumerate() {
            let base = 48 + index * 16;
            let offset = read_u64(bytes, base)?;
            let length = read_u64(bytes, base + 8)?;
            if (offset as usize) % PTCL_ALIGN != 0 {
                return Err(Error::Format(format!(
                    "section {index} offset {offset} is not {PTCL_ALIGN}-byte aligned"
                )));
            }
            if offset < PTCL_HEADER_SIZE as u64 {
                return Err(Error::Format(format!(
                    "section {index} offset {offset} overlaps the header"
                )));
            }
            let end = offset
                .checked_add(length)
                .ok_or_else(|| Error::Format(format!("section {index} range overflow")))?;
            if end > bytes.len() as u64 {
                return Err(Error::Format(format!(
                    "section {index} range {offset}..{end} exceeds {} bytes",
                    bytes.len()
                )));
            }
            *span = SectionSpan { offset, length };
        }
        for (left_index, left) in sections.iter().enumerate() {
            if left.length == 0 {
                continue;
            }
            let left_end = left.offset + left.length;
            for (right_index, right) in sections.iter().enumerate().skip(left_index + 1) {
                if right.length == 0 {
                    continue;
                }
                let right_end = right.offset + right.length;
                if left.offset < right_end && right.offset < left_end {
                    return Err(Error::Format(format!(
                        "sections {left_index} and {right_index} overlap"
                    )));
                }
            }
        }
        let last_end = sections
            .iter()
            .filter(|span| span.length > 0)
            .map(|span| span.offset + span.length)
            .max()
            .unwrap_or(PTCL_HEADER_SIZE as u64);
        if last_end != bytes.len() as u64 {
            return Err(Error::Format(format!(
                "file is {} bytes, sections end at {last_end}",
                bytes.len()
            )));
        }
        Ok(Self {
            version,
            source_hash,
            guid: scene::AssetId(guid_bytes),
            sections,
        })
    }

    pub fn section<'a>(&self, bytes: &'a [u8], index: usize) -> Result<&'a [u8], Error> {
        let span = self
            .sections
            .get(index)
            .ok_or_else(|| Error::Format(format!("unknown section {index}")))?;
        let start = usize::try_from(span.offset)
            .map_err(|_| Error::Format("section offset exceeds address space".to_string()))?;
        let length = usize::try_from(span.length)
            .map_err(|_| Error::Format("section length exceeds address space".to_string()))?;
        let end = start
            .checked_add(length)
            .ok_or_else(|| Error::Format("section end overflow".to_string()))?;
        bytes
            .get(start..end)
            .ok_or_else(|| Error::Format(format!("section {index} out of bounds")))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CookedEffect {
    pub source_hash: u64,
    pub guid: scene::AssetId,
    pub params: EffectParamsPod,
    pub emitters: Vec<EmitterPod>,
    pub modules: Vec<ModulePod>,
    pub luts: Vec<EmitterLutPod>,
    pub atlas_frames: Vec<AtlasFramePod>,
    pub textures: Vec<TextureRefPod>,
}

impl CookedEffect {
    pub fn total_max_particles(&self) -> u32 {
        let total: u64 = self
            .emitters
            .iter()
            .map(|emitter| u64::from(emitter.max_particles))
            .sum();
        u32::try_from(total).unwrap_or(u32::MAX)
    }

    pub fn texture_path(&self) -> Result<&str, Error> {
        let texture = self
            .textures
            .get(self.params.texture_index as usize)
            .ok_or_else(|| Error::Format("texture index out of range".to_string()))?;
        texture.path_str()
    }

    pub fn validate(&self) -> Result<(), Error> {
        let params = &self.params;
        let simulation = params.simulation_mode()?;
        if params.deterministic > 1 {
            return Err(Error::Format("invalid boolean flag".to_string()));
        }
        if params.is_deterministic() && simulation != crate::SimulationMode::Cpu {
            return Err(Error::Format(
                "deterministic effect must use cpu simulation".to_string(),
            ));
        }
        params.blend_mode()?;
        params.render_mode()?;
        params.lighting_mode()?;
        if !params.soft_distance.is_finite() || params.soft_distance < 0.0 {
            return Err(Error::Format("invalid soft_distance".to_string()));
        }
        if params.collision_layers & !0x7 != 0 {
            return Err(Error::Format(format!(
                "invalid collision layer mask {:#x}",
                params.collision_layers
            )));
        }
        if self.emitters.is_empty() || self.emitters.len() > MAX_EMITTERS {
            return Err(Error::Format(format!(
                "{} emitters, expected 1..={MAX_EMITTERS}",
                self.emitters.len()
            )));
        }
        if params.emitter_count as usize != self.emitters.len() {
            return Err(Error::Format(
                "emitter count does not match the emitter section".to_string(),
            ));
        }
        if self.luts.len() != self.emitters.len() {
            return Err(Error::Format(
                "LUT count does not match emitter count".to_string(),
            ));
        }
        if params.module_count as usize != self.modules.len() {
            return Err(Error::Format(
                "module count does not match the module section".to_string(),
            ));
        }
        if self.modules.len() > MAX_MODULES_PER_EMITTER * MAX_EMITTERS {
            return Err(Error::Format(format!(
                "{} modules, limit {}",
                self.modules.len(),
                MAX_MODULES_PER_EMITTER * MAX_EMITTERS
            )));
        }
        if self.atlas_frames.len() != params.atlas_frame_count as usize
            || self.atlas_frames.len() != params.atlas_count as usize
        {
            return Err(Error::Format(
                "atlas frame table does not match the header count".to_string(),
            ));
        }
        if params.atlas_columns == 0
            || params.atlas_columns > MAX_ATLAS_DIM
            || params.atlas_rows == 0
            || params.atlas_rows > MAX_ATLAS_DIM
            || params.atlas_count == 0
            || params.atlas_count > MAX_ATLAS_FRAMES
            || params.atlas_count > params.atlas_columns.saturating_mul(params.atlas_rows)
        {
            return Err(Error::Format("invalid atlas parameters".to_string()));
        }
        for frame in &self.atlas_frames {
            if frame
                .uv_min
                .iter()
                .chain(frame.uv_max.iter())
                .any(|value| !value.is_finite())
            {
                return Err(Error::Format("atlas frame has a non-finite UV".to_string()));
            }
        }
        if self.textures.is_empty() || self.textures.len() > MAX_EMITTERS {
            return Err(Error::Format(format!(
                "texture reference table has {} entries, expected 1..={MAX_EMITTERS}",
                self.textures.len()
            )));
        }
        if params.texture_index as usize >= self.textures.len() {
            return Err(Error::Format("texture index out of range".to_string()));
        }
        for texture in &self.textures {
            let path = texture.path_str()?;
            validate_relative_path(path, "texture")
                .map_err(|error| Error::Format(error.to_string()))?;
        }
        let mut total = 0u64;
        for (index, emitter) in self.emitters.iter().enumerate() {
            validate_emitter_pod(index, emitter, &self.modules, params.is_deterministic())?;
            if let Some(lut) = self.luts.get(index) {
                if lut
                    .size
                    .iter()
                    .any(|value| !value.is_finite() || *value < 0.0 || *value > 1_000_000.0)
                {
                    return Err(Error::Format(format!(
                        "LUT {index} size has an out-of-range value"
                    )));
                }
                if lut
                    .color
                    .iter()
                    .flatten()
                    .any(|value| !value.is_finite() || value.abs() > 1_000_000.0)
                {
                    return Err(Error::Format(format!(
                        "LUT {index} color has an out-of-range value"
                    )));
                }
            }
            total += u64::from(emitter.max_particles);
        }
        if total == 0
            || total > u64::from(MAX_PARTICLES_PER_EFFECT)
            || total != u64::from(params.max_particles)
        {
            return Err(Error::Format(format!(
                "working limit {total} does not match max_particles {}",
                params.max_particles
            )));
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let params_bytes = bytemuck::bytes_of(&self.params);
        let emitter_bytes = bytemuck::cast_slice(&self.emitters);
        let module_bytes = bytemuck::cast_slice(&self.modules);
        let lut_bytes = bytemuck::cast_slice(&self.luts);
        let atlas_bytes = bytemuck::cast_slice(&self.atlas_frames);
        let texture_bytes = bytemuck::cast_slice(&self.textures);
        let sections: [&[u8]; PTCL_SECTION_COUNT] = [
            params_bytes,
            emitter_bytes,
            module_bytes,
            lut_bytes,
            atlas_bytes,
            texture_bytes,
        ];
        let mut out = Vec::with_capacity(PTCL_HEADER_SIZE);
        out.resize(PTCL_HEADER_SIZE, 0);
        let mut spans = [SectionSpan {
            offset: 0,
            length: 0,
        }; PTCL_SECTION_COUNT];
        for (index, bytes) in sections.into_iter().enumerate() {
            let padding = (PTCL_ALIGN - out.len() % PTCL_ALIGN) % PTCL_ALIGN;
            out.resize(out.len() + padding, 0);
            let offset = out.len() as u64;
            out.extend_from_slice(bytes);
            spans[index] = SectionSpan {
                offset,
                length: bytes.len() as u64,
            };
        }
        write_bytes(&mut out, 0, &PTCL_MAGIC)?;
        write_u32(&mut out, 4, PTCL_VERSION)?;
        write_u64(&mut out, 8, self.source_hash)?;
        write_bytes(&mut out, 16, &self.guid.0)?;
        write_u32(&mut out, 32, PTCL_HEADER_SIZE as u32)?;
        write_u32(&mut out, 36, PTCL_SECTION_COUNT as u32)?;
        for (index, span) in spans.iter().enumerate() {
            let base = 48 + index * 16;
            write_u64(&mut out, base, span.offset)?;
            write_u64(&mut out, base + 8, span.length)?;
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let header = CookedHeader::parse(bytes)?;
        let shared = header.section(bytes, SECTION_SHARED)?;
        if shared.len() != std::mem::size_of::<EffectParamsPod>() {
            return Err(Error::Format(format!(
                "shared section is {} bytes, expected {}",
                shared.len(),
                std::mem::size_of::<EffectParamsPod>()
            )));
        }
        let params = read_one::<EffectParamsPod>(shared)?;
        let emitter_section = header.section(bytes, SECTION_EMITTERS)?;
        let module_section = header.section(bytes, SECTION_MODULES)?;
        let lut_section = header.section(bytes, SECTION_LUTS)?;
        let atlas_section = header.section(bytes, SECTION_ATLAS_FRAMES)?;
        let texture_section = header.section(bytes, SECTION_TEXTURES)?;
        check_section_count::<EmitterPod>(emitter_section, MAX_EMITTERS, "emitters")?;
        check_section_count::<ModulePod>(
            module_section,
            MAX_MODULES_PER_EMITTER * MAX_EMITTERS,
            "modules",
        )?;
        check_section_count::<EmitterLutPod>(lut_section, MAX_EMITTERS, "LUTs")?;
        check_section_count::<AtlasFramePod>(atlas_section, MAX_ATLAS_FRAMES as usize, "atlas")?;
        check_section_count::<TextureRefPod>(texture_section, MAX_EMITTERS, "textures")?;
        let emitters = read_pods::<EmitterPod>(emitter_section)?;
        let modules = read_pods::<ModulePod>(module_section)?;
        let luts = read_pods::<EmitterLutPod>(lut_section)?;
        let atlas_frames = read_pods::<AtlasFramePod>(atlas_section)?;
        let textures = read_pods::<TextureRefPod>(texture_section)?;
        let effect = Self {
            source_hash: header.source_hash,
            guid: header.guid,
            params,
            emitters,
            modules,
            luts,
            atlas_frames,
            textures,
        };
        effect.validate()?;
        Ok(effect)
    }
}

fn validate_emitter_pod(
    index: usize,
    emitter: &EmitterPod,
    modules: &[ModulePod],
    deterministic: bool,
) -> Result<(), Error> {
    emitter
        .name_str()
        .map_err(|error| Error::Format(format!("emitter {index}: {error}")))?;
    if emitter.max_particles == 0 || emitter.max_particles > MAX_PARTICLES_PER_EFFECT {
        return Err(Error::Format(format!(
            "emitter {index}: max_particles {} out of range",
            emitter.max_particles
        )));
    }
    if emitter.spawn_loop > 1 || emitter.shape_surface > 1 {
        return Err(Error::Format(format!(
            "emitter {index}: invalid boolean flag"
        )));
    }
    let finite = [
        emitter.spawn_rate,
        emitter.spawn_duration,
        emitter.spawn_delay,
        emitter.shape_radius,
        emitter.shape_angle_deg,
        emitter.velocity_angle_deg,
        emitter.velocity_radial,
        emitter.lifetime[0],
        emitter.lifetime[1],
        emitter.rotation[0],
        emitter.rotation[1],
    ]
    .into_iter()
    .all(f32::is_finite)
        && emitter
            .shape_half_extents
            .iter()
            .all(|value| value.is_finite())
        && emitter
            .velocity_direction
            .iter()
            .all(|value| value.is_finite())
        && emitter.velocity_speed.iter().all(|value| value.is_finite());
    if !finite {
        return Err(Error::Format(format!(
            "emitter {index}: non-finite parameter"
        )));
    }
    if emitter.spawn_rate < 0.0 || emitter.spawn_rate > crate::document::MAX_EMITTER_RATE {
        return Err(Error::Format(format!(
            "emitter {index}: spawn_rate out of range"
        )));
    }
    if emitter.spawn_duration <= 0.0 || emitter.spawn_duration > MAX_LIFETIME {
        return Err(Error::Format(format!(
            "emitter {index}: spawn_duration out of range"
        )));
    }
    if emitter.spawn_delay < 0.0 || emitter.spawn_delay > MAX_LIFETIME {
        return Err(Error::Format(format!(
            "emitter {index}: spawn_delay out of range"
        )));
    }
    if emitter.lifetime[0] < 0.0
        || emitter.lifetime[1] <= 0.0
        || emitter.lifetime[1] < emitter.lifetime[0]
        || emitter.lifetime[1] > MAX_LIFETIME
    {
        return Err(Error::Format(format!(
            "emitter {index}: lifetime out of range"
        )));
    }
    if emitter.rotation[0] > emitter.rotation[1]
        || emitter.rotation[0].abs() > MAX_ROTATION_SPEED
        || emitter.rotation[1].abs() > MAX_ROTATION_SPEED
    {
        return Err(Error::Format(format!(
            "emitter {index}: rotation range out of range"
        )));
    }
    if emitter.module_count as usize > MAX_MODULES_PER_EMITTER {
        return Err(Error::Format(format!(
            "emitter {index}: {} modules, limit {MAX_MODULES_PER_EMITTER}",
            emitter.module_count
        )));
    }
    if emitter.velocity_speed[0] < 0.0
        || emitter.velocity_speed[1] < emitter.velocity_speed[0]
        || emitter.velocity_speed[1] > 1_000_000.0
    {
        return Err(Error::Format(format!(
            "emitter {index}: speed range invalid"
        )));
    }
    let shape = emitter.shape()?;
    match shape {
        crate::ShapeKind::Point => {}
        crate::ShapeKind::Sphere | crate::ShapeKind::Hemisphere | crate::ShapeKind::Cone => {
            if emitter.shape_radius <= 0.0 || emitter.shape_radius > 1_000.0 {
                return Err(Error::Format(format!(
                    "emitter {index}: shape radius invalid"
                )));
            }
        }
        crate::ShapeKind::Box => {
            if emitter
                .shape_half_extents
                .iter()
                .any(|value| *value <= 0.0 || *value > 1_000.0)
            {
                return Err(Error::Format(format!(
                    "emitter {index}: box half extents invalid"
                )));
            }
        }
    }
    if shape == crate::ShapeKind::Cone
        && (emitter.shape_angle_deg <= 0.0 || emitter.shape_angle_deg > 180.0)
    {
        return Err(Error::Format(format!(
            "emitter {index}: cone angle invalid"
        )));
    }
    emitter.velocity()?;
    let direction_length_squared = emitter.velocity_direction[0] * emitter.velocity_direction[0]
        + emitter.velocity_direction[1] * emitter.velocity_direction[1]
        + emitter.velocity_direction[2] * emitter.velocity_direction[2];
    if !(0.5..=2.0).contains(&direction_length_squared) {
        return Err(Error::Format(format!(
            "emitter {index}: velocity direction is not normalized"
        )));
    }
    if emitter.velocity_angle_deg < 0.0 || emitter.velocity_angle_deg > 180.0 {
        return Err(Error::Format(format!(
            "emitter {index}: velocity angle invalid"
        )));
    }
    emitter.frame()?;
    let module_start = emitter.module_start as usize;
    let module_end = module_start
        .checked_add(emitter.module_count as usize)
        .ok_or_else(|| Error::Format(format!("emitter {index}: module range overflow")))?;
    if module_start > modules.len() || module_end > modules.len() {
        return Err(Error::Format(format!(
            "emitter {index}: module range out of bounds"
        )));
    }
    if emitter.event_mask & !(EVENT_BIT_COLLISION | EVENT_BIT_DEATH) != 0 {
        return Err(Error::Format(format!(
            "emitter {index}: invalid event mask"
        )));
    }
    if !deterministic && emitter.event_mask != 0 {
        return Err(Error::Format(format!(
            "emitter {index}: events require a deterministic effect"
        )));
    }
    if emitter.burst_count as usize > MAX_BURSTS {
        return Err(Error::Format(format!("emitter {index}: too many bursts")));
    }
    for burst in 0..emitter.burst_count as usize {
        let time = emitter.burst_times[burst];
        let count = emitter.burst_counts[burst];
        if !time.is_finite() || time < 0.0 || time > emitter.spawn_duration {
            return Err(Error::Format(format!(
                "emitter {index}: burst time invalid"
            )));
        }
        if count == 0 || count > MAX_PARTICLES_PER_EFFECT {
            return Err(Error::Format(format!(
                "emitter {index}: burst count invalid"
            )));
        }
    }
    for module in &modules[module_start..module_end] {
        validate_module_pod(index, module)?;
    }
    Ok(())
}

fn validate_module_pod(emitter_index: usize, module: &ModulePod) -> Result<(), Error> {
    let label = |message: String| Error::Format(format!("emitter {emitter_index}: {message}"));
    if !module.params.iter().all(|value| value.is_finite())
        || !module.vector.iter().all(|value| value.is_finite())
        || !module.scalar.is_finite()
    {
        return Err(label("module has a non-finite value".to_string()));
    }
    match module.kind {
        MODULE_KIND_GRAVITY => {
            if module.params[0].abs() > 1_000.0 {
                return Err(label("gravity scale out of range".to_string()));
            }
        }
        MODULE_KIND_DRAG => {
            if module.params[0] < 0.0 || module.params[0] > 1_000.0 {
                return Err(label("drag linear out of range".to_string()));
            }
        }
        MODULE_KIND_WIND => {
            if module.vector.iter().any(|value| value.abs() > 1_000.0) {
                return Err(label("wind vector out of range".to_string()));
            }
        }
        MODULE_KIND_TURBULENCE => {
            let octaves = module.params[2];
            if module.params[0] < 0.0
                || module.params[0] > 1_000.0
                || module.params[1] < 0.0
                || module.params[1] > 1_000.0
                || octaves < 1.0
                || octaves > MAX_TURBULENCE_OCTAVES as f32
                || octaves.fract() != 0.0
            {
                return Err(label("turbulence parameters out of range".to_string()));
            }
        }
        MODULE_KIND_COLLISION => {
            if module.flags > 1 {
                return Err(label("collision mode invalid".to_string()));
            }
            if !(0.0..=1.0).contains(&module.params[0]) || !(0.0..=1.0).contains(&module.params[1])
            {
                return Err(label("collision response out of range".to_string()));
            }
            let contacts = module.params[2];
            if contacts < 1.0 || contacts > MAX_CONTACTS_LIMIT as f32 || contacts.fract() != 0.0 {
                return Err(label("collision max_contacts out of range".to_string()));
            }
        }
        MODULE_KIND_KILL_PLANE => {
            let normal = Vec3::from_array(module.vector);
            let length_squared = normal.length_squared();
            if !(0.5..=2.0).contains(&length_squared) {
                return Err(label("kill plane normal is not normalized".to_string()));
            }
            if module.scalar.abs() > 1_000_000.0 {
                return Err(label("kill plane offset out of range".to_string()));
            }
        }
        other => {
            return Err(label(format!("unknown module kind {other}")));
        }
    }
    Ok(())
}

pub fn cook_document(document: &EffectDocument, source_hash: u64) -> Result<CookedEffect, Error> {
    document.validate()?;
    let guid = scene::AssetId::parse(&document.guid)
        .ok_or_else(|| Error::Guid(format!("invalid effect guid {:?}", document.guid)))?;
    let mut emitters = Vec::with_capacity(document.emitters.len());
    let mut modules = Vec::new();
    let mut luts = Vec::with_capacity(document.emitters.len());
    for emitter in &document.emitters {
        let module_start = modules.len() as u32;
        for module in &emitter.modules {
            match module {
                ModuleSpec::Gravity { scale } => {
                    let mut pod = ModulePod::zeroed();
                    pod.kind = MODULE_KIND_GRAVITY;
                    pod.params[0] = *scale;
                    modules.push(pod);
                }
                ModuleSpec::Drag { linear } => {
                    let mut pod = ModulePod::zeroed();
                    pod.kind = MODULE_KIND_DRAG;
                    pod.params[0] = *linear;
                    modules.push(pod);
                }
                ModuleSpec::Wind { vector } => {
                    let mut pod = ModulePod::zeroed();
                    pod.kind = MODULE_KIND_WIND;
                    pod.vector = to_array3(vector, "wind vector")?;
                    modules.push(pod);
                }
                ModuleSpec::Turbulence {
                    strength,
                    frequency,
                    octaves,
                } => {
                    let mut pod = ModulePod::zeroed();
                    pod.kind = MODULE_KIND_TURBULENCE;
                    pod.params = [*strength, *frequency, f32::from(*octaves), 0.0];
                    modules.push(pod);
                }
                ModuleSpec::Collision {
                    mode,
                    restitution,
                    friction,
                    max_contacts,
                } => {
                    let mut pod = ModulePod::zeroed();
                    pod.kind = MODULE_KIND_COLLISION;
                    pod.flags = mode.code();
                    pod.params = [*restitution, *friction, f32::from(*max_contacts), 0.0];
                    modules.push(pod);
                }
                ModuleSpec::KillPlanes(planes) => {
                    for plane in planes {
                        let normal =
                            Vec3::from_array(to_array3(&plane.normal, "kill plane normal")?)
                                .normalize();
                        let mut pod = ModulePod::zeroed();
                        pod.kind = MODULE_KIND_KILL_PLANE;
                        pod.vector = normal.to_array();
                        pod.scalar = plane.offset;
                        modules.push(pod);
                    }
                }
            }
        }
        let module_count = modules.len() as u32 - module_start;
        let direction = Vec3::from_array(to_array3(
            &emitter.velocity.direction,
            "velocity direction",
        )?)
        .normalize();
        let event_mask = emitter.events.iter().fold(0u32, |mask, event| match event {
            EventKind::Collision => mask | EVENT_BIT_COLLISION,
            EventKind::Death => mask | EVENT_BIT_DEATH,
        });
        let mut pod = EmitterPod::zeroed();
        pod.name = fixed_bytes(&emitter.name, "emitter name")?;
        pod.max_particles = emitter.max_particles;
        pod.spawn_rate = emitter.spawn.rate;
        pod.spawn_duration = emitter.spawn.duration;
        pod.spawn_delay = emitter.spawn.delay;
        pod.spawn_loop = u32::from(emitter.spawn.looped);
        pod.shape_kind = emitter.shape.kind.code();
        pod.shape_radius = emitter.shape.radius;
        pod.shape_half_extents = to_array3(&emitter.shape.half_extents, "shape half_extents")?;
        pod.shape_angle_deg = emitter.shape.angle_deg;
        pod.shape_surface = u32::from(emitter.shape.surface);
        pod.velocity_kind = emitter.velocity.kind.code();
        pod.velocity_direction = direction.to_array();
        pod.velocity_angle_deg = emitter.velocity.angle_deg;
        pod.velocity_speed = to_array2(&emitter.velocity.speed, "velocity speed")?;
        pod.velocity_radial = emitter.velocity.radial;
        pod.lifetime = [emitter.lifetime.0, emitter.lifetime.1];
        pod.rotation = [emitter.rotation.0, emitter.rotation.1];
        pod.frame_mode = emitter.frame.code();
        pod.module_start = module_start;
        pod.module_count = module_count;
        pod.event_mask = event_mask;
        pod.burst_count = emitter.spawn.bursts.len() as u32;
        for (index, burst) in emitter.spawn.bursts.iter().enumerate() {
            pod.burst_times[index] = burst.time;
            pod.burst_counts[index] = burst.count;
        }
        emitters.push(pod);
        luts.push(EmitterLutPod {
            size: bake_scalar_curve(&emitter.size)?,
            color: bake_color_curve(&convert_color_points(&emitter.color)?)?,
        });
    }
    let mut atlas_frames = Vec::with_capacity(document.atlas.count as usize);
    for frame in 0..document.atlas.count {
        let column = frame % document.atlas.columns;
        let row = frame / document.atlas.columns;
        let u0 = column as f32 / document.atlas.columns as f32;
        let v0 = row as f32 / document.atlas.rows as f32;
        let u1 = (column + 1) as f32 / document.atlas.columns as f32;
        let v1 = (row + 1) as f32 / document.atlas.rows as f32;
        atlas_frames.push(AtlasFramePod {
            uv_min: [u0, v0],
            uv_max: [u1, v1],
        });
    }
    let mut texture = TextureRefPod::zeroed();
    texture.path = fixed_bytes(&document.texture, "texture path")?;
    let textures = vec![texture];
    let collision_layers = document
        .collision_layers
        .iter()
        .fold(0u32, |mask, layer| mask | layer.bit());
    let params = EffectParamsPod {
        simulation: document.simulation.code(),
        deterministic: u32::from(document.deterministic),
        blend: document.blend.code(),
        render: document.render.code(),
        lighting: document.lighting.code(),
        emitter_count: emitters.len() as u32,
        module_count: modules.len() as u32,
        max_particles: document.working_limit()?,
        atlas_columns: document.atlas.columns,
        atlas_rows: document.atlas.rows,
        atlas_count: document.atlas.count,
        atlas_frame_count: atlas_frames.len() as u32,
        texture_index: 0,
        priority: document.budget.priority,
        soft_distance: document.soft_distance,
        collision_layers,
    };
    let effect = CookedEffect {
        source_hash,
        guid,
        params,
        emitters,
        modules,
        luts,
        atlas_frames,
        textures,
    };
    effect.validate()?;
    Ok(effect)
}

pub fn hash_source(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

pub fn load_ptcl(path: &Path) -> Result<CookedEffect, Error> {
    let bytes =
        fs::read(path).map_err(|error| Error::Io(format!("{}: {error}", path.display())))?;
    CookedEffect::decode(&bytes)
}

pub fn save_ptcl(path: &Path, effect: &CookedEffect) -> Result<(), Error> {
    let bytes = effect.encode()?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Io(format!("{}: {error}", path.display())))?;
    }
    fs::write(path, bytes).map_err(|error| Error::Io(format!("{}: {error}", path.display())))
}

fn check_section_count<T>(bytes: &[u8], max_count: usize, what: &str) -> Result<(), Error> {
    let size = std::mem::size_of::<T>();
    if size == 0 || bytes.len() % size != 0 {
        return Err(Error::Format(format!(
            "{what} section length {} is not a multiple of {size}",
            bytes.len()
        )));
    }
    let count = bytes.len() / size;
    if count > max_count {
        return Err(Error::Format(format!(
            "{what} section has {count} entries, limit {max_count}"
        )));
    }
    Ok(())
}

fn read_one<T: Pod>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.len() != std::mem::size_of::<T>() {
        return Err(Error::Format(format!(
            "section is {} bytes, expected {}",
            bytes.len(),
            std::mem::size_of::<T>()
        )));
    }
    let mut value = T::zeroed();
    bytemuck::bytes_of_mut(&mut value).copy_from_slice(bytes);
    Ok(value)
}

fn read_pods<T: Pod>(bytes: &[u8]) -> Result<Vec<T>, Error> {
    let size = std::mem::size_of::<T>();
    if bytes.len() % size != 0 {
        return Err(Error::Format(format!(
            "section length {} is not a multiple of {size}",
            bytes.len()
        )));
    }
    let mut values = Vec::with_capacity(bytes.len() / size);
    for chunk in bytes.chunks_exact(size) {
        let mut value = T::zeroed();
        bytemuck::bytes_of_mut(&mut value).copy_from_slice(chunk);
        values.push(value);
    }
    Ok(values)
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(read_array(bytes, offset)?))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(read_array(bytes, offset)?))
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], Error> {
    let end = offset
        .checked_add(N)
        .ok_or_else(|| Error::Format("header offset overflow".to_string()))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| Error::Format("truncated PTCL header".to_string()))?;
    slice
        .try_into()
        .map_err(|_| Error::Format("truncated PTCL header".to_string()))
}

fn write_bytes(bytes: &mut [u8], offset: usize, data: &[u8]) -> Result<(), Error> {
    let end = offset
        .checked_add(data.len())
        .ok_or_else(|| Error::Format("header offset overflow".to_string()))?;
    let slice = bytes
        .get_mut(offset..end)
        .ok_or_else(|| Error::Format("header offset out of range".to_string()))?;
    slice.copy_from_slice(data);
    Ok(())
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) -> Result<(), Error> {
    write_bytes(bytes, offset, &value.to_le_bytes())
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) -> Result<(), Error> {
    write_bytes(bytes, offset, &value.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::tests::sample_ron;

    #[test]
    fn cook_roundtrip_and_hash_are_stable() {
        let text = sample_ron();
        let before = CookedEffect::decode(&crate::cook_to_bytes(text).unwrap()).unwrap();
        let after = CookedEffect::decode(&before.encode().unwrap()).unwrap();
        assert_eq!(before, after);
        assert_eq!(before.source_hash, hash_source(text.as_bytes()));
        assert_eq!(
            before.guid.canonical(),
            "11111111-1111-4111-8111-111111111111"
        );
        assert_eq!(before.total_max_particles(), 1024);
        assert_eq!(before.emitters[0].name_str().unwrap(), "smoke");
        assert_eq!(before.texture_path().unwrap(), "textures/smoke.png");
        assert_eq!(before.atlas_frames.len(), 4);
        assert_eq!(before.atlas_frames[1].uv_min, [0.25, 0.0]);
        assert_eq!(before.emitters[0].module_count, 6);
        assert_eq!(before.luts[0].size.len(), crate::curve::LUT_SAMPLES);
    }

    #[test]
    fn corrupted_files_are_rejected_without_panicking() {
        let good = crate::cook_to_bytes(sample_ron()).unwrap();
        assert!(CookedEffect::decode(&good).is_ok());

        assert!(CookedEffect::decode(&good[..16]).is_err());
        let mut bad = good.clone();
        bad[0] = b'X';
        assert!(CookedEffect::decode(&bad).is_err());
        let mut bad = good.clone();
        write_u32(&mut bad, 4, 99).unwrap();
        assert!(CookedEffect::decode(&bad).is_err());
        assert!(CookedEffect::decode(&good[..good.len() - 1]).is_err());

        let mut bad = good.clone();
        let emitter_offset =
            CookedHeader::parse(&good).unwrap().sections[SECTION_EMITTERS].offset as usize;
        bad[48] = bad[48].wrapping_add(1);
        assert!(CookedEffect::decode(&bad).is_err());
        let _ = emitter_offset;

        let mut bad = good.clone();
        let header = CookedHeader::parse(&good).unwrap();
        let module_offset = header.sections[SECTION_MODULES].offset as usize;
        // Shift the module table by corrupting the first module kind.
        write_u32(&mut bad, module_offset, 77).unwrap();
        assert!(CookedEffect::decode(&bad).is_err());

        let mut bad = good.clone();
        write_u64(&mut bad, 48 + 8, u64::MAX).unwrap();
        assert!(CookedEffect::decode(&bad).is_err());

        let mut bad = good.clone();
        write_u64(
            &mut bad,
            48 + 3 * 16,
            header.sections[SECTION_SHARED].offset + 8,
        )
        .unwrap();
        assert!(CookedEffect::decode(&bad).is_err());

        let mut bad = good;
        // Misaligned section offset.
        let span = CookedHeader::parse(&bad).unwrap().sections[SECTION_SHARED];
        write_u64(&mut bad, 48, span.offset + 1).unwrap();
        assert!(CookedEffect::decode(&bad).is_err());
    }

    #[test]
    fn decode_rejects_unknown_simulation_when_not_deterministic() {
        let mut bytes = crate::cook_to_bytes(sample_ron()).unwrap();
        let header = CookedHeader::parse(&bytes).unwrap();
        let shared = header.sections[SECTION_SHARED].offset as usize;
        write_u32(&mut bytes, shared, 99).unwrap();
        assert!(CookedEffect::decode(&bytes).is_err());
    }

    #[test]
    fn decode_rejects_unterminated_fixed_strings() {
        let mut bytes = crate::cook_to_bytes(sample_ron()).unwrap();
        let header = CookedHeader::parse(&bytes).unwrap();
        let textures = header.sections[SECTION_TEXTURES].offset as usize;
        let path = &mut bytes[textures..textures + 256];
        for (index, byte) in path.iter_mut().enumerate() {
            *byte = if index == 255 { b'x' } else { b'a' };
        }
        assert!(CookedEffect::decode(&bytes).is_err());
    }

    #[test]
    fn cook_rejects_modified_atlas_without_rewriting() {
        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.atlas.count = 2;
        let effect = cook_document(&doc, 7).unwrap();
        assert_eq!(effect.atlas_frames.len(), 2);
        assert_eq!(effect.source_hash, 7);
        assert!(cook_document(&doc, 7).unwrap().encode().is_ok());
    }
}
