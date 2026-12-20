//! C ABI shared by the in-process Rust adapter and the `physics` plugin.
//!
//! The canonical declarations live in `launcher/include/anchor_physics.h`; the layout checks here
//! and the `_Static_assert`s in that header must stay in lockstep.

use std::ffi::c_void;

pub type Status = i32;

pub const OK: Status = 0;
pub const ERROR: Status = 1;
pub const INVALID: Status = 2;
pub const UNAVAILABLE: Status = 3;
pub const OVERFLOW: Status = 6;

pub const VERSION: u32 = 1;
pub const SERVICE_NAME: &std::ffi::CStr = c"anchor.physics";

pub const BODY_CHARACTER: u32 = 1 << 0;
pub const BODY_HAS_MASS: u32 = 1 << 1;
pub const BODY_SENSOR: u32 = 1 << 2;
pub const BODY_ALLOW_SLEEPING: u32 = 1 << 3;
pub const BODY_CONTINUOUS: u32 = 1 << 4;

pub const SHAPE_BOX: u32 = 0;
pub const SHAPE_SPHERE: u32 = 1;
pub const SHAPE_CAPSULE: u32 = 2;
pub const SHAPE_CYLINDER: u32 = 3;
pub const SHAPE_PLANE: u32 = 4;

pub const MOTION_STATIC: u32 = 0;
pub const MOTION_KINEMATIC: u32 = 1;
pub const MOTION_DYNAMIC: u32 = 2;

pub const LAYER_WORLD: u32 = 0;
pub const LAYER_PROP: u32 = 1;
pub const LAYER_CHARACTER: u32 = 2;
pub const LAYER_ANY: u32 = u32::MAX;

pub const COMMAND_IMPULSE: u32 = 0;
pub const COMMAND_IMPULSE_AT: u32 = 1;
pub const COMMAND_SET_LINEAR_VELOCITY: u32 = 2;
pub const COMMAND_CHARACTER_VELOCITY: u32 = 3;

pub const QUERY_RAYCAST: u32 = 0;
pub const QUERY_SHAPE_CAST: u32 = 1;
pub const QUERY_OVERLAP_SPHERE: u32 = 2;
pub const QUERY_LINEAR_VELOCITY: u32 = 3;
pub const QUERY_POSE: u32 = 4;

pub const POSE_CHARACTER: u32 = 1 << 0;

pub const CONTACT_BEGAN: u32 = 1 << 0;
pub const CONTACT_SENSOR: u32 = 1 << 1;

pub const HIT_FOUND: u32 = 1 << 0;
pub const HIT_GROUNDED: u32 = 1 << 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsShape {
    pub kind: u32,
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsBody {
    pub struct_size: u32,
    pub flags: u32,
    pub entity_index: u32,
    pub entity_generation: u32,
    pub motion: u32,
    pub layer: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub shape: AnchorPhysicsShape,
    pub shape_offset: [f32; 3],
    pub shape_rotation: [f32; 4],
    pub mass: f32,
    pub friction: f32,
    pub restitution: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_factor: f32,
    pub character_height: f32,
    pub character_radius: f32,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsWorldConfig {
    pub struct_size: u32,
    pub enabled: u32,
    pub worker_threads: u32,
    pub event_contacts: u32,
    pub gravity: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsCapacity {
    pub struct_size: u32,
    pub reserved: u32,
    pub bodies: u64,
    pub characters: u64,
    pub contacts: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsSettings {
    pub struct_size: u32,
    pub enabled: u32,
    pub worker_threads: u32,
    pub max_steps_per_frame: u32,
    pub event_contacts: u32,
    pub reserved: u32,
    pub gravity: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsStats {
    pub struct_size: u32,
    pub bodies: u32,
    pub characters: u32,
    pub contacts: u32,
    pub shapes: u32,
    pub active: u32,
    pub tick: u64,
    pub queries: u64,
    pub steps: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsCommand {
    pub struct_size: u32,
    pub kind: u32,
    pub entity_index: u32,
    pub entity_generation: u32,
    pub vector: [f32; 3],
    pub point: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsPose {
    pub struct_size: u32,
    pub flags: u32,
    pub entity_index: u32,
    pub entity_generation: u32,
    pub grounded: u32,
    pub motion: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub previous_position: [f32; 3],
    pub previous_rotation: [f32; 4],
    pub velocity: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsContact {
    pub struct_size: u32,
    pub a_index: u32,
    pub a_generation: u32,
    pub b_index: u32,
    pub b_generation: u32,
    pub flags: u32,
    pub tick: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsQuery {
    pub struct_size: u32,
    pub kind: u32,
    pub entity_index: u32,
    pub entity_generation: u32,
    pub layer: u32,
    pub include_characters: u32,
    pub shape_kind: u32,
    pub reserved: u32,
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub rotation: [f32; 4],
    pub max_distance: f32,
    pub radius: f32,
    pub shape_params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorPhysicsHit {
    pub struct_size: u32,
    pub request_index: u32,
    pub flags: u32,
    pub entity_index: u32,
    pub entity_generation: u32,
    pub reserved: u32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
}

pub type OpenWorldFn = unsafe extern "C" fn(
    *mut c_void,
    *const AnchorPhysicsWorldConfig,
    *const AnchorPhysicsCapacity,
) -> Status;
pub type ResetWorldFn = unsafe extern "C" fn(*mut c_void) -> Status;
pub type CloseWorldFn = unsafe extern "C" fn(*mut c_void) -> Status;
pub type ConfigureFn = unsafe extern "C" fn(*mut c_void, *const AnchorPhysicsSettings) -> Status;
pub type GetStatsFn = unsafe extern "C" fn(*mut c_void, *mut AnchorPhysicsStats) -> Status;
pub type ApplyBodyDeltaFn = unsafe extern "C" fn(
    *mut c_void,
    *const u64,
    u32,
    *const AnchorPhysicsBody,
    u32,
) -> Status;
pub type QueryBatchFn = unsafe extern "C" fn(
    *mut c_void,
    *const AnchorPhysicsQuery,
    u32,
    *mut AnchorPhysicsHit,
    u32,
    *mut u32,
) -> Status;
pub type StepFn = unsafe extern "C" fn(
    *mut c_void,
    u64,
    *const AnchorPhysicsCommand,
    u32,
    *mut AnchorPhysicsPose,
    u32,
    *mut u32,
    *mut AnchorPhysicsContact,
    u32,
    *mut u32,
) -> Status;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorPhysics {
    pub struct_size: u32,
    pub version: u32,
    pub open_world: OpenWorldFn,
    pub reset_world: ResetWorldFn,
    pub close_world: CloseWorldFn,
    pub configure: ConfigureFn,
    pub get_stats: GetStatsFn,
    pub apply_body_delta: ApplyBodyDeltaFn,
    pub query_batch: QueryBatchFn,
    pub step: StepFn,
}

// SAFETY: the table contains only function pointers and immutable constants.
unsafe impl Sync for AnchorPhysics {}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};

    macro_rules! layout {
        ($ty:ty, $size:literal, $align:literal, $($field:ident => $offset:literal),+ $(,)?) => {
            const _: () = {
                assert!(size_of::<$ty>() == $size);
                assert!(align_of::<$ty>() == $align);
                $(assert!(offset_of!($ty, $field) == $offset);)+
            };
        };
    }

    layout!(AnchorPhysicsShape, 20, 4, kind => 0, params => 4);
    layout!(
        AnchorPhysicsBody,
        140,
        4,
        struct_size => 0,
        flags => 4,
        entity_index => 8,
        entity_generation => 12,
        motion => 16,
        layer => 20,
        position => 24,
        rotation => 36,
        shape => 52,
        shape_offset => 72,
        shape_rotation => 84,
        mass => 100,
        friction => 104,
        restitution => 108,
        linear_damping => 112,
        angular_damping => 116,
        gravity_factor => 120,
        character_height => 124,
        character_radius => 128,
        reserved => 132,
    );
    layout!(
        AnchorPhysicsWorldConfig,
        28,
        4,
        struct_size => 0,
        enabled => 4,
        worker_threads => 8,
        event_contacts => 12,
        gravity => 16,
    );
    layout!(
        AnchorPhysicsCapacity,
        32,
        8,
        struct_size => 0,
        reserved => 4,
        bodies => 8,
        characters => 16,
        contacts => 24,
    );
    layout!(
        AnchorPhysicsSettings,
        36,
        4,
        struct_size => 0,
        enabled => 4,
        worker_threads => 8,
        max_steps_per_frame => 12,
        event_contacts => 16,
        reserved => 20,
        gravity => 24,
    );
    layout!(
        AnchorPhysicsStats,
        48,
        8,
        struct_size => 0,
        bodies => 4,
        characters => 8,
        contacts => 12,
        shapes => 16,
        active => 20,
        tick => 24,
        queries => 32,
        steps => 40,
    );
    layout!(
        AnchorPhysicsCommand,
        40,
        4,
        struct_size => 0,
        kind => 4,
        entity_index => 8,
        entity_generation => 12,
        vector => 16,
        point => 28,
    );
    layout!(
        AnchorPhysicsPose,
        92,
        4,
        struct_size => 0,
        flags => 4,
        entity_index => 8,
        entity_generation => 12,
        grounded => 16,
        motion => 20,
        position => 24,
        rotation => 36,
        previous_position => 52,
        previous_rotation => 64,
        velocity => 80,
    );
    layout!(
        AnchorPhysicsContact,
        32,
        8,
        struct_size => 0,
        a_index => 4,
        a_generation => 8,
        b_index => 12,
        b_generation => 16,
        flags => 20,
        tick => 24,
    );
    layout!(
        AnchorPhysicsQuery,
        96,
        4,
        struct_size => 0,
        kind => 4,
        entity_index => 8,
        entity_generation => 12,
        layer => 16,
        include_characters => 20,
        shape_kind => 24,
        reserved => 28,
        origin => 32,
        direction => 44,
        rotation => 56,
        max_distance => 72,
        radius => 76,
        shape_params => 80,
    );
    layout!(
        AnchorPhysicsHit,
        92,
        4,
        struct_size => 0,
        request_index => 4,
        flags => 8,
        entity_index => 12,
        entity_generation => 16,
        reserved => 20,
        point => 24,
        normal => 36,
        distance => 48,
        position => 52,
        rotation => 64,
        velocity => 80,
    );
    layout!(
        AnchorPhysics,
        72,
        8,
        struct_size => 0,
        version => 4,
        open_world => 8,
        reset_world => 16,
        close_world => 24,
        configure => 32,
        get_stats => 40,
        apply_body_delta => 48,
        query_batch => 56,
        step => 64,
    );
};
