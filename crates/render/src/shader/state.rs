use ash::vk;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlendMode {
    Opaque,
    Alpha,
    Add,
    Premultiplied,
    PremultipliedAlpha,
    AlphaOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GraphicsState {
    pub topology: vk::PrimitiveTopology,
    pub cull: vk::CullModeFlags,
    pub front_face: vk::FrontFace,
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_compare: vk::CompareOp,
    pub blend: BlendMode,
}

impl GraphicsState {
    pub fn opaque_mesh() -> Self {
        Self {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            // view_proj flips Y; viewport flips again, so CCW world faces stay CCW in the framebuffer.
            cull: vk::CullModeFlags::BACK,
            front_face: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_test: true,
            depth_write: true,
            depth_compare: vk::CompareOp::LESS,
            blend: BlendMode::Opaque,
        }
    }
}

pub fn description(name: &str) -> GraphicsState {
    match name {
        // Point-cube faces have no Y-flip; CSM/spot do. Skip cull so both stay valid.
        "shadow" | "shadow_cutout" | "shadow_skinned" | "shadow_cutout_skinned" => GraphicsState {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            cull: vk::CullModeFlags::NONE,
            front_face: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_test: true,
            depth_write: true,
            depth_compare: vk::CompareOp::LESS,
            blend: BlendMode::Opaque,
        },
        "bloom_up" => GraphicsState {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            cull: vk::CullModeFlags::NONE,
            front_face: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_test: false,
            depth_write: false,
            depth_compare: vk::CompareOp::ALWAYS,
            blend: BlendMode::Add,
        },
        "bloom_down" | "post" | "fxaa" => GraphicsState {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            cull: vk::CullModeFlags::NONE,
            front_face: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_test: false,
            depth_write: false,
            depth_compare: vk::CompareOp::ALWAYS,
            blend: BlendMode::Opaque,
        },
        "particle" => GraphicsState {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            cull: vk::CullModeFlags::NONE,
            front_face: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_test: false,
            depth_write: false,
            depth_compare: vk::CompareOp::ALWAYS,
            blend: BlendMode::Premultiplied,
        },
        "ui_rect" | "ui_image" => GraphicsState {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            cull: vk::CullModeFlags::NONE,
            front_face: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_test: false,
            depth_write: false,
            depth_compare: vk::CompareOp::ALWAYS,
            blend: BlendMode::PremultipliedAlpha,
        },
        "silhouette" | "silhouette_skinned" => GraphicsState {
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            cull: vk::CullModeFlags::NONE,
            front_face: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_test: false,
            depth_write: false,
            depth_compare: vk::CompareOp::ALWAYS,
            blend: BlendMode::AlphaOnly,
        },
        _ => GraphicsState::opaque_mesh(),
    }
}

pub fn is_fullscreen(name: &str) -> bool {
    matches!(name, "bloom_down" | "bloom_up" | "post" | "fxaa")
}

pub fn is_ui_shader(name: &str) -> bool {
    matches!(name, "ui_rect" | "ui_image")
}

pub fn is_particle_shader(name: &str) -> bool {
    matches!(
        name,
        "particle"
            | "particle_depth"
            | "particle_depth_msaa"
            | "particle_expand"
            | "particle_sim"
            | "particle_compact"
            | "particle_emit_prepass"
            | "particle_emit"
            | "particle_gpu_expand"
            | "particle_radix_hist"
            | "particle_radix_prefix"
            | "particle_radix_scatter"
            | "particle_args"
    )
}
