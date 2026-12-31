mod cache;
#[cfg(any(debug_assertions, test))]
mod compile;
pub(crate) mod layout;
mod reflect;
#[cfg(any(debug_assertions, test))]
mod scan;
mod source;
pub(crate) mod state;
mod words;

use std::collections::HashMap;
use std::ffi::CString;
use std::path::PathBuf;

use ash::{Device, Instance, vk};

// Release still depends on `notify`. Cargo cannot gate that dependency on
// `debug_assertions`, and the watcher itself is debug-only.
#[cfg(not(debug_assertions))]
#[allow(unused_imports)]
use notify as _;

use crate::Error;
use crate::pipeline::{self, Modules};
use layout::{
    FRAME_PUSH_BYTES, FULLSCREEN_PUSH_BYTES, Limits, PARTICLE_PUSH_BYTES, UI_PUSH_BYTES,
    frame_push_stages,
};
use source::Compiled;
use state::GraphicsState;

#[cfg(not(debug_assertions))]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/shaders_gen.rs"));
}

#[cfg(debug_assertions)]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[cfg(debug_assertions)]
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct DrawBinding {
    pub pipeline: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub push_stages: vk::ShaderStageFlags,
    pub push_offset: u32,
    #[allow(dead_code)]
    pub push_size: u32,
}

struct Gpu {
    modules: Modules,
    layout: vk::PipelineLayout,
    pipelines: HashMap<Vec<(u32, u32)>, vk::Pipeline>,
}

impl Gpu {
    fn into_retired(self) -> Retired {
        Retired {
            modules: self.modules,
            pipelines: self.pipelines.into_values().collect(),
        }
    }
}

struct Retired {
    modules: Modules,
    pipelines: Vec<vk::Pipeline>,
}

struct Program {
    vertex: Vec<u32>,
    fragment: Option<Vec<u32>>,
    vertex_entry: String,
    fragment_entry: Option<String>,
    state: GraphicsState,
    vertex_layout: Option<pipeline::VertexLayout>,
    gpu: Gpu,
}

struct ComputeProgram {
    _code: Vec<u32>,
    _entry: String,
    module: vk::ShaderModule,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
}

#[cfg(debug_assertions)]
struct Watch {
    _watcher: notify::RecommendedWatcher,
    dirty: Arc<AtomicBool>,
    since: Option<Instant>,
}

pub struct ShaderSet {
    device: Device,
    cache: vk::PipelineCache,
    cache_path: Option<PathBuf>,
    pipeline_layout: vk::PipelineLayout,
    fullscreen_layout: vk::PipelineLayout,
    particle_layout: vk::PipelineLayout,
    ui_layout: vk::PipelineLayout,
    particle_supported: bool,
    programs: HashMap<String, Program>,
    compute: HashMap<String, ComputeProgram>,
    retired: Vec<Retired>,
    limits: Limits,
    color_format: vk::Format,
    depth_format: vk::Format,
    mesh_samples: vk::SampleCountFlags,
    #[cfg(debug_assertions)]
    watch: Option<Watch>,
}

impl Drop for ShaderSet {
    fn drop(&mut self) {
        self.save_cache();
        self.flush_retired();
        let programs = std::mem::take(&mut self.programs);
        for (_, program) in programs {
            self.destroy_retired(program.gpu.into_retired());
        }
        let compute = std::mem::take(&mut self.compute);
        for (_, program) in compute {
            unsafe {
                self.device.destroy_pipeline(program.pipeline, None);
                self.device.destroy_shader_module(program.module, None);
            }
        }
        unsafe {
            self.device.destroy_pipeline_cache(self.cache, None);
            self.device.destroy_pipeline_layout(self.ui_layout, None);
            self.device
                .destroy_pipeline_layout(self.fullscreen_layout, None);
        }
    }
}

impl ShaderSet {
    pub fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        color_format: vk::Format,
        depth_format: vk::Format,
        pipeline_layout: vk::PipelineLayout,
        fullscreen_layout: vk::PipelineLayout,
        particle_layout: vk::PipelineLayout,
        ui_set_layout: vk::DescriptorSetLayout,
        particle_supported: bool,
    ) -> Result<Self, Error> {
        let properties = unsafe { instance.get_physical_device_properties(physical_device) };
        let limits = Limits {
            max_push_constants_size: properties.limits.max_push_constants_size,
            max_bound_descriptor_sets: properties.limits.max_bound_descriptor_sets,
        };
        let cache = cache::open(device, &properties.pipeline_cache_uuid)?;
        let ui_push = vk::PushConstantRange::default()
            .stage_flags(frame_push_stages())
            .offset(0)
            .size(UI_PUSH_BYTES);
        let ui_layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&ui_set_layout))
            .push_constant_ranges(std::slice::from_ref(&ui_push));
        let ui_layout = match unsafe { device.create_pipeline_layout(&ui_layout_info, None) } {
            Ok(layout) => layout,
            Err(err) => {
                unsafe { device.destroy_pipeline_cache(cache.cache, None) };
                return Err(err.into());
            }
        };
        let mut shaders = Self {
            device: device.clone(),
            cache: cache.cache,
            cache_path: cache.path,
            pipeline_layout,
            fullscreen_layout,
            particle_layout,
            ui_layout,
            particle_supported,
            programs: HashMap::new(),
            compute: HashMap::new(),
            retired: Vec::new(),
            limits,
            color_format,
            depth_format,
            mesh_samples: vk::SampleCountFlags::TYPE_1,
            #[cfg(debug_assertions)]
            watch: None,
        };
        shaders.load_initial()?;
        #[cfg(debug_assertions)]
        shaders.start_watch();
        Ok(shaders)
    }

    pub fn color_format(&self) -> vk::Format {
        self.color_format
    }

    pub fn depth_format(&self) -> vk::Format {
        self.depth_format
    }

    pub fn set_mesh_samples(&mut self, samples: vk::SampleCountFlags) {
        if self.mesh_samples == samples {
            return;
        }
        self.mesh_samples = samples;
        for name in [
            "visibility",
            "visibility_cutout",
            "visibility_skinned",
            "visibility_cutout_skinned",
        ] {
            let Some(program) = self.programs.get_mut(name) else {
                continue;
            };
            let pipelines = std::mem::take(&mut program.gpu.pipelines);
            for pipeline in pipelines.into_values() {
                unsafe { self.device.destroy_pipeline(pipeline, None) };
            }
        }
    }

    fn raster_samples(&self, name: &str) -> vk::SampleCountFlags {
        if matches!(
            name,
            "visibility"
                | "visibility_cutout"
                | "visibility_skinned"
                | "visibility_cutout_skinned"
        ) {
            self.mesh_samples
        } else {
            vk::SampleCountFlags::TYPE_1
        }
    }

    pub fn flush_retired(&mut self) {
        let retired = std::mem::take(&mut self.retired);
        for retired in retired {
            self.destroy_retired(retired);
        }
    }

    pub fn poll(&mut self) {
        #[cfg(debug_assertions)]
        self.poll_debug();
    }

    pub fn recreate(
        &mut self,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> Result<(), Error> {
        if self.color_format == color_format && self.depth_format == depth_format {
            return Ok(());
        }
        self.color_format = color_format;
        self.depth_format = depth_format;
        let names: Vec<String> = self.programs.keys().cloned().collect();
        for name in names {
            self.rebuild(&name)?;
        }
        Ok(())
    }

    pub fn pipeline(&mut self, name: &str, spec: &[(u32, u32)]) -> Result<DrawBinding, Error> {
        let key = spec_key(spec)?;
        let ready = {
            let program = self
                .programs
                .get(name)
                .ok_or_else(|| Error::UnknownShader(name.to_string()))?;
            program.gpu.pipelines.contains_key(&key)
        };
        if !ready {
            self.create_variant(name, &key)?;
        }
        let program = self
            .programs
            .get(name)
            .ok_or_else(|| Error::UnknownShader(name.to_string()))?;
        let pipeline = *program
            .gpu
            .pipelines
            .get(&key)
            .ok_or_else(|| Error::ShaderInterface(format!("{name} is missing its pipeline")))?;
        Ok(DrawBinding {
            pipeline,
            layout: program.gpu.layout,
            push_stages: frame_push_stages(),
            push_offset: 0,
            push_size: if state::is_fullscreen(name) {
                FULLSCREEN_PUSH_BYTES
            } else if state::is_particle_shader(name) {
                PARTICLE_PUSH_BYTES
            } else if state::is_ui_shader(name) {
                UI_PUSH_BYTES
            } else {
                FRAME_PUSH_BYTES
            },
        })
    }

    pub fn compute(&self, name: &str) -> Result<DrawBinding, Error> {
        let program = self
            .compute
            .get(name)
            .ok_or_else(|| Error::UnknownShader(name.to_string()))?;
        Ok(DrawBinding {
            pipeline: program.pipeline,
            layout: program.layout,
            push_stages: frame_push_stages(),
            push_offset: 0,
            push_size: if state::is_particle_shader(name) {
                PARTICLE_PUSH_BYTES
            } else {
                FRAME_PUSH_BYTES
            },
        })
    }

    fn load_initial(&mut self) -> Result<(), Error> {
        let loaded = self.read_sources()?;
        if loaded.is_empty() {
            return Err(Error::ShaderInterface("no shaders found".into()));
        }
        for compiled in loaded {
            self.install(compiled?)?;
        }
        Ok(())
    }

    fn read_sources(&self) -> Result<Vec<Result<Compiled, Error>>, Error> {
        #[cfg(debug_assertions)]
        {
            source::load_directory(shaders_dir(), compile::Optimize::Debug)
        }
        #[cfg(not(debug_assertions))]
        {
            load_embedded()
        }
    }

    fn install(&mut self, compiled: Compiled) -> Result<(), Error> {
        if !self.particle_supported && state::is_particle_shader(compiled.name()) {
            return Ok(());
        }
        match compiled {
            Compiled::Compute { name, entry, code } => self.install_compute(name, entry, code),
            Compiled::Graphics {
                name,
                vertex_entry,
                fragment_entry,
                vertex,
                fragment,
            } => self.install_graphics(name, vertex_entry, fragment_entry, vertex, fragment),
        }
    }

    fn install_compute(
        &mut self,
        name: String,
        entry: String,
        code: Vec<u32>,
    ) -> Result<(), Error> {
        let interface = reflect::reflect_compute(&code, &entry, &self.limits)
            .map_err(Error::ShaderInterface)?;
        if state::is_particle_shader(&name) {
            reflect::validate_particle(&interface).map_err(Error::ShaderInterface)?;
        } else {
            reflect::validate_bindless(&interface).map_err(Error::ShaderInterface)?;
        }
        let layout = if state::is_particle_shader(&name) {
            self.particle_layout
        } else {
            self.pipeline_layout
        };
        let module = pipeline::create_compute_module(&self.device, &code)?;
        let entry_name = match CString::new(entry.as_str()) {
            Ok(entry_name) => entry_name,
            Err(_) => {
                unsafe { self.device.destroy_shader_module(module, None) };
                return Err(Error::ShaderInterface(
                    "compute entry name contains nul".into(),
                ));
            }
        };
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(&entry_name);
        let info = vk::ComputePipelineCreateInfo::default()
            .stage(stage)
            .layout(layout);
        let pipeline = match unsafe {
            self.device
                .create_compute_pipelines(self.cache, &[info], None)
        } {
            Ok(mut pipelines) => pipelines.remove(0),
            Err((pipelines, err)) => {
                unsafe {
                    for pipeline in pipelines {
                        if pipeline != vk::Pipeline::null() {
                            self.device.destroy_pipeline(pipeline, None);
                        }
                    }
                    self.device.destroy_shader_module(module, None);
                }
                return Err(err.into());
            }
        };
        if let Some(old) = self.compute.insert(
            name,
            ComputeProgram {
                _code: code,
                _entry: entry,
                module,
                pipeline,
                layout,
            },
        ) {
            unsafe {
                self.device.destroy_pipeline(old.pipeline, None);
                self.device.destroy_shader_module(old.module, None);
            }
        }
        Ok(())
    }

    fn install_graphics(
        &mut self,
        name: String,
        vertex_entry: String,
        fragment_entry: Option<String>,
        vertex: Vec<u32>,
        fragment: Option<Vec<u32>>,
    ) -> Result<(), Error> {
        let interface = reflect::reflect_graphics(
            &vertex,
            &vertex_entry,
            fragment.as_deref(),
            fragment_entry.as_deref(),
            &self.limits,
        )
        .map_err(Error::ShaderInterface)?;
        if state::is_particle_shader(&name) {
            reflect::validate_particle(&interface).map_err(Error::ShaderInterface)?;
        } else if state::is_ui_shader(&name) {
            reflect::validate_ui(&interface).map_err(Error::ShaderInterface)?;
        } else if !state::is_fullscreen(&name) {
            reflect::validate_bindless(&interface).map_err(Error::ShaderInterface)?;
        }
        let skinned = name.ends_with("_skinned");
        let vertex_layout = pipeline::vertex_layout(&name, skinned);
        check_vertex_inputs(&name, &interface.vertex_inputs, vertex_layout)?;
        let state = state::description(&name);
        let gpu = self.build_gpu(
            &name,
            &vertex,
            fragment.as_deref(),
            &vertex_entry,
            fragment_entry.as_deref(),
            state,
            vertex_layout.as_ref(),
            &[Vec::new()],
        )?;
        let program = Program {
            vertex,
            fragment,
            vertex_entry,
            fragment_entry,
            state,
            vertex_layout,
            gpu,
        };
        if let Some(old) = self.programs.insert(name, program) {
            self.retired.push(old.gpu.into_retired());
        }
        Ok(())
    }

    fn rebuild(&mut self, name: &str) -> Result<(), Error> {
        let _frame = profile::frame!("shader");
        profile::message(&format!("shader {name}"));
        let (vertex, fragment, vertex_entry, fragment_entry, state, vertex_layout, specs) = {
            let program = self
                .programs
                .get(name)
                .ok_or_else(|| Error::UnknownShader(name.to_string()))?;
            (
                program.vertex.clone(),
                program.fragment.clone(),
                program.vertex_entry.clone(),
                program.fragment_entry.clone(),
                program.state,
                program.vertex_layout,
                program.gpu.pipelines.keys().cloned().collect::<Vec<_>>(),
            )
        };
        let gpu = self.build_gpu(
            name,
            &vertex,
            fragment.as_deref(),
            &vertex_entry,
            fragment_entry.as_deref(),
            state,
            vertex_layout.as_ref(),
            &specs,
        )?;
        let program = self
            .programs
            .get_mut(name)
            .ok_or_else(|| Error::UnknownShader(name.to_string()))?;
        let old = std::mem::replace(&mut program.gpu, gpu);
        self.retired.push(old.into_retired());
        Ok(())
    }

    fn build_gpu(
        &mut self,
        name: &str,
        vertex: &[u32],
        fragment: Option<&[u32]>,
        vertex_entry: &str,
        fragment_entry: Option<&str>,
        state: GraphicsState,
        vertex_layout: Option<&pipeline::VertexLayout>,
        specs: &[Vec<(u32, u32)>],
    ) -> Result<Gpu, Error> {
        let modules = pipeline::create_modules(&self.device, vertex, fragment)?;
        let layout = if state::is_fullscreen(name) {
            self.fullscreen_layout
        } else if state::is_particle_shader(name) {
            self.particle_layout
        } else if state::is_ui_shader(name) {
            self.ui_layout
        } else {
            self.pipeline_layout
        };
        let vertex_name = match CString::new(vertex_entry) {
            Ok(entry) => entry,
            Err(_) => {
                self.abandon(modules, Vec::new());
                return Err(Error::ShaderInterface(
                    "vertex entry name contains nul".into(),
                ));
            }
        };
        let fragment_name = match fragment_entry.map(CString::new).transpose() {
            Ok(entry) => entry,
            Err(_) => {
                self.abandon(modules, Vec::new());
                return Err(Error::ShaderInterface(
                    "fragment entry name contains nul".into(),
                ));
            }
        };
        let color_format = program_color(name, self.color_format);
        let depth_format = if state::is_fullscreen(name)
            || state::is_particle_shader(name)
            || state::is_ui_shader(name)
            || matches!(name, "silhouette" | "silhouette_skinned")
        {
            vk::Format::UNDEFINED
        } else {
            self.depth_format
        };
        let mut pipelines = HashMap::new();
        for spec in specs {
            match pipeline::create_graphics(
                &self.device,
                self.cache,
                &modules,
                &vertex_name,
                fragment_name.as_deref(),
                layout,
                &state,
                vertex_layout,
                color_format,
                depth_format,
                self.raster_samples(name),
                spec,
            ) {
                Ok(pipeline) => {
                    pipelines.insert(spec.clone(), pipeline);
                }
                Err(err) => {
                    self.abandon(modules, pipelines.into_values().collect());
                    return Err(err);
                }
            }
        }
        Ok(Gpu {
            modules,
            layout,
            pipelines,
        })
    }

    fn create_variant(&mut self, name: &str, spec: &[(u32, u32)]) -> Result<(), Error> {
        let (vertex_name, fragment_name, modules, layout, state, vertex_layout) = {
            let program = self
                .programs
                .get(name)
                .ok_or_else(|| Error::UnknownShader(name.to_string()))?;
            (
                CString::new(program.vertex_entry.as_str())
                    .map_err(|_| Error::ShaderInterface("vertex entry name contains nul".into()))?,
                program
                    .fragment_entry
                    .as_deref()
                    .map(CString::new)
                    .transpose()
                    .map_err(|_| {
                        Error::ShaderInterface("fragment entry name contains nul".into())
                    })?,
                Modules {
                    vertex: program.gpu.modules.vertex,
                    fragment: program.gpu.modules.fragment,
                },
                program.gpu.layout,
                program.state,
                program.vertex_layout,
            )
        };
        let pipeline = pipeline::create_graphics(
            &self.device,
            self.cache,
            &modules,
            &vertex_name,
            fragment_name.as_deref(),
            layout,
            &state,
            vertex_layout.as_ref(),
            program_color(name, self.color_format),
            if state::is_fullscreen(name)
                || state::is_particle_shader(name)
                || state::is_ui_shader(name)
                || matches!(name, "silhouette" | "silhouette_skinned")
            {
                vk::Format::UNDEFINED
            } else {
                self.depth_format
            },
            self.raster_samples(name),
            spec,
        )?;
        self.programs
            .get_mut(name)
            .ok_or_else(|| Error::UnknownShader(name.to_string()))?
            .gpu
            .pipelines
            .insert(spec.to_vec(), pipeline);
        self.save_cache();
        Ok(())
    }

    fn abandon(&mut self, modules: Modules, pipelines: Vec<vk::Pipeline>) {
        self.destroy_retired(Retired { modules, pipelines });
    }

    fn destroy_retired(&mut self, retired: Retired) {
        unsafe {
            for pipeline in retired.pipelines {
                if pipeline != vk::Pipeline::null() {
                    self.device.destroy_pipeline(pipeline, None);
                }
            }
        }
        destroy_modules(&self.device, retired.modules);
    }

    fn save_cache(&self) {
        let Some(path) = &self.cache_path else {
            return;
        };
        let data = match unsafe { self.device.get_pipeline_cache_data(self.cache) } {
            Ok(data) => data,
            Err(err) => {
                eprintln!("failed to read pipeline cache: {err}");
                return;
            }
        };
        if let Err(err) = cache::store(path, &data) {
            eprintln!("failed to write pipeline cache: {err}");
        }
    }

    #[cfg(debug_assertions)]
    fn start_watch(&mut self) {
        let dirty = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&dirty);
        let mut watcher =
            match notify::recommended_watcher(move |event: Result<notify::Event, notify::Error>| {
                if event.is_ok() {
                    flag.store(true, Ordering::Release);
                }
            }) {
                Ok(watcher) => watcher,
                Err(err) => {
                    eprintln!("shader watcher disabled: {err}");
                    return;
                }
            };
        if let Err(err) = notify::Watcher::watch(
            &mut watcher,
            shaders_dir(),
            notify::RecursiveMode::Recursive,
        ) {
            eprintln!("shader watcher disabled: {err}");
            return;
        }
        self.watch = Some(Watch {
            _watcher: watcher,
            dirty,
            since: None,
        });
    }

    #[cfg(debug_assertions)]
    fn poll_debug(&mut self) {
        let ready = {
            let Some(watch) = self.watch.as_mut() else {
                return;
            };
            if watch.dirty.swap(false, Ordering::AcqRel) {
                watch.since = Some(Instant::now());
            }
            match watch.since {
                Some(since) if since.elapsed() >= Duration::from_millis(100) => {
                    watch.since = None;
                    true
                }
                _ => false,
            }
        };
        if !ready {
            return;
        }
        self.reload();
        if self
            .watch
            .as_ref()
            .is_some_and(|watch| watch.dirty.swap(false, Ordering::AcqRel))
            && let Some(watch) = self.watch.as_mut()
        {
            watch.since = Some(Instant::now());
        }
    }

    #[cfg(debug_assertions)]
    fn reload(&mut self) {
        let _frame = profile::frame!("shader");
        profile::message("shader reload");
        let loaded = match source::load_directory(shaders_dir(), compile::Optimize::Debug) {
            Ok(loaded) => loaded,
            Err(err) => {
                eprintln!("shader reload failed: {err}");
                return;
            }
        };
        let mut changed = false;
        for compiled in loaded {
            match compiled {
                Ok(compiled) => {
                    let name = compiled.name().to_string();
                    if let Err(err) = self.install(compiled) {
                        eprintln!("shader {name}: {err}");
                    } else {
                        changed = true;
                    }
                }
                Err(err) => eprintln!("shader reload: {err}"),
            }
        }
        if changed {
            self.save_cache();
        }
    }
}

fn destroy_modules(device: &Device, modules: Modules) {
    pipeline::destroy_module(device, modules.vertex);
    pipeline::destroy_module(device, modules.fragment);
}

fn spec_key(spec: &[(u32, u32)]) -> Result<Vec<(u32, u32)>, Error> {
    let mut key = spec.to_vec();
    key.sort_by_key(|constant| constant.0);
    for pair in key.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(Error::ShaderInterface(format!(
                "duplicate specialization constant {}",
                pair[0].0
            )));
        }
    }
    Ok(key)
}

#[cfg(debug_assertions)]
fn shaders_dir() -> &'static std::path::Path {
    std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders"))
}

fn check_vertex_inputs(
    name: &str,
    inputs: &[u32],
    layout: Option<pipeline::VertexLayout>,
) -> Result<(), Error> {
    match layout {
        Some(layout) => {
            let expected: Vec<u32> = layout
                .attributes
                .iter()
                .map(|attribute| attribute.location)
                .collect();
            if inputs.iter().any(|location| !expected.contains(location)) {
                return Err(Error::ShaderInterface(format!(
                    "{name} vertex inputs {inputs:?} are outside the mesh layout {expected:?}"
                )));
            }
        }
        None if !inputs.is_empty() => {
            return Err(Error::ShaderInterface(format!(
                "{name} declares vertex inputs at locations {inputs:?} without a vertex layout"
            )));
        }
        None => {}
    }
    Ok(())
}

#[cfg(not(debug_assertions))]
fn load_embedded() -> Result<Vec<Result<Compiled, Error>>, Error> {
    if embedded::PROGRAMS.is_empty() {
        return Err(Error::ShaderInterface("no shaders were embedded".into()));
    }
    let mut loaded = Vec::with_capacity(embedded::PROGRAMS.len());
    for program in embedded::PROGRAMS {
        loaded.push(embedded_program(program));
    }
    Ok(loaded)
}

#[cfg(not(debug_assertions))]
fn embedded_program(program: &embedded::EmbeddedProgram) -> Result<Compiled, Error> {
    if program.compute_entry.is_empty() {
        let fragment = if program.fragment.is_empty() {
            None
        } else {
            Some(words::spirv_words(program.fragment).map_err(|message| {
                Error::ShaderInterface(format!("{} fragment: {message}", program.name))
            })?)
        };
        return Ok(Compiled::Graphics {
            name: program.name.to_string(),
            vertex_entry: program.vertex_entry.to_string(),
            fragment_entry: (!program.fragment_entry.is_empty())
                .then(|| program.fragment_entry.to_string()),
            vertex: words::spirv_words(program.vertex).map_err(|message| {
                Error::ShaderInterface(format!("{} vertex: {message}", program.name))
            })?,
            fragment,
        });
    }
    Ok(Compiled::Compute {
        name: program.name.to_string(),
        entry: program.compute_entry.to_string(),
        code: words::spirv_words(program.compute).map_err(|message| {
            Error::ShaderInterface(format!("{} compute: {message}", program.name))
        })?,
    })
}

fn program_color(name: &str, swapchain: vk::Format) -> Option<vk::Format> {
    match name {
        "shadow" | "shadow_cutout" | "shadow_skinned" | "shadow_cutout_skinned" => None,
        "visibility" | "visibility_cutout" | "visibility_skinned" | "visibility_cutout_skinned" => {
            Some(vk::Format::R32G32_UINT)
        }
        "bloom_down" | "bloom_up" | "particle" | "silhouette" | "silhouette_skinned" => {
            Some(vk::Format::R16G16B16A16_SFLOAT)
        }
        _ => Some(swapchain),
    }
}
