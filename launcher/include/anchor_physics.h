#ifndef ANCHOR_PHYSICS_ABI_H
#define ANCHOR_PHYSICS_ABI_H

#include "launcher.h"

#ifdef __cplusplus
extern "C" {
#endif

#define ANCHOR_PHYSICS "anchor.physics"
#define ANCHOR_PHYSICS_ABI_VERSION 1u

enum {
    ANCHOR_PHYSICS_OVERFLOW = 6,
};

enum {
    ANCHOR_PHYSICS_BODY_CHARACTER = 1u << 0,
    ANCHOR_PHYSICS_BODY_HAS_MASS = 1u << 1,
    ANCHOR_PHYSICS_BODY_SENSOR = 1u << 2,
    ANCHOR_PHYSICS_BODY_ALLOW_SLEEPING = 1u << 3,
    ANCHOR_PHYSICS_BODY_CONTINUOUS = 1u << 4,
};

enum {
    ANCHOR_PHYSICS_SHAPE_BOX = 0,
    ANCHOR_PHYSICS_SHAPE_SPHERE = 1,
    ANCHOR_PHYSICS_SHAPE_CAPSULE = 2,
    ANCHOR_PHYSICS_SHAPE_CYLINDER = 3,
    ANCHOR_PHYSICS_SHAPE_PLANE = 4,
};

enum {
    ANCHOR_PHYSICS_MOTION_STATIC = 0,
    ANCHOR_PHYSICS_MOTION_KINEMATIC = 1,
    ANCHOR_PHYSICS_MOTION_DYNAMIC = 2,
};

enum {
    ANCHOR_PHYSICS_LAYER_WORLD = 0,
    ANCHOR_PHYSICS_LAYER_PROP = 1,
    ANCHOR_PHYSICS_LAYER_CHARACTER = 2,
};

#define ANCHOR_PHYSICS_LAYER_ANY 0xffffffffu

enum {
    ANCHOR_PHYSICS_COMMAND_IMPULSE = 0,
    ANCHOR_PHYSICS_COMMAND_IMPULSE_AT = 1,
    ANCHOR_PHYSICS_COMMAND_SET_LINEAR_VELOCITY = 2,
    ANCHOR_PHYSICS_COMMAND_CHARACTER_VELOCITY = 3,
};

enum {
    ANCHOR_PHYSICS_QUERY_RAYCAST = 0,
    ANCHOR_PHYSICS_QUERY_SHAPE_CAST = 1,
    ANCHOR_PHYSICS_QUERY_OVERLAP_SPHERE = 2,
    ANCHOR_PHYSICS_QUERY_LINEAR_VELOCITY = 3,
    ANCHOR_PHYSICS_QUERY_POSE = 4,
};

enum {
    ANCHOR_PHYSICS_POSE_CHARACTER = 1u << 0,
};

enum {
    ANCHOR_PHYSICS_CONTACT_BEGAN = 1u << 0,
    ANCHOR_PHYSICS_CONTACT_SENSOR = 1u << 1,
};

enum {
    ANCHOR_PHYSICS_HIT_FOUND = 1u << 0,
    ANCHOR_PHYSICS_HIT_GROUNDED = 1u << 1,
};

typedef struct AnchorPhysicsShape {
    uint32_t kind;
    float params[4]; /* box: half extents; sphere: radius; capsule/cylinder: half height, radius;
                        plane: normal xyz, constant. */
} AnchorPhysicsShape;

typedef struct AnchorPhysicsBody {
    uint32_t struct_size;
    uint32_t flags;
    uint32_t entity_index;
    uint32_t entity_generation;
    uint32_t motion;
    uint32_t layer;
    float position[3];
    float rotation[4]; /* xyzw */
    AnchorPhysicsShape shape; /* already scaled to world space */
    float shape_offset[3];
    float shape_rotation[4]; /* xyzw */
    float mass; /* read when ANCHOR_PHYSICS_BODY_HAS_MASS is set */
    float friction;
    float restitution;
    float linear_damping;
    float angular_damping;
    float gravity_factor;
    float character_height;
    float character_radius;
    uint32_t reserved[2];
} AnchorPhysicsBody;

typedef struct AnchorPhysicsWorldConfig {
    uint32_t struct_size;
    uint32_t enabled;
    uint32_t worker_threads;
    uint32_t event_contacts;
    float gravity[3];
} AnchorPhysicsWorldConfig;

typedef struct AnchorPhysicsCapacity {
    uint32_t struct_size;
    uint32_t reserved;
    uint64_t bodies;
    uint64_t characters;
    uint64_t contacts;
} AnchorPhysicsCapacity;

typedef struct AnchorPhysicsSettings {
    uint32_t struct_size;
    uint32_t enabled;
    uint32_t worker_threads;
    uint32_t max_steps_per_frame;
    uint32_t event_contacts;
    uint32_t reserved;
    float gravity[3];
} AnchorPhysicsSettings;

typedef struct AnchorPhysicsStats {
    uint32_t struct_size;
    uint32_t bodies;
    uint32_t characters;
    uint32_t contacts;
    uint32_t shapes;
    uint32_t active;
    uint64_t tick;
    uint64_t queries;
    uint64_t steps;
} AnchorPhysicsStats;

typedef struct AnchorPhysicsCommand {
    uint32_t struct_size;
    uint32_t kind;
    uint32_t entity_index;
    uint32_t entity_generation;
    float vector[3]; /* impulse (N*s) or velocity (m/s) */
    float point[3];  /* world-space point for IMPULSE_AT */
} AnchorPhysicsCommand;

typedef struct AnchorPhysicsPose {
    uint32_t struct_size;
    uint32_t flags;
    uint32_t entity_index;
    uint32_t entity_generation;
    uint32_t grounded;
    uint32_t motion;
    float position[3];          /* body translation or character feet, world space, metres */
    float rotation[4];          /* xyzw; character is identity */
    float previous_position[3]; /* pose before the tick just stepped */
    float previous_rotation[4];
    float velocity[3];
} AnchorPhysicsPose;

typedef struct AnchorPhysicsContact {
    uint32_t struct_size;
    uint32_t a_index;
    uint32_t a_generation;
    uint32_t b_index;
    uint32_t b_generation;
    uint32_t flags;
    uint64_t tick; /* tick the contact belongs to */
} AnchorPhysicsContact;

typedef struct AnchorPhysicsQuery {
    uint32_t struct_size;
    uint32_t kind;
    uint32_t entity_index;
    uint32_t entity_generation;
    uint32_t layer; /* ANCHOR_PHYSICS_LAYER_ANY or a layer constant */
    uint32_t include_characters;
    uint32_t shape_kind;
    uint32_t reserved;
    float origin[3];
    float direction[3];
    float rotation[4];
    float max_distance;
    float radius;
    float shape_params[4];
} AnchorPhysicsQuery;

typedef struct AnchorPhysicsHit {
    uint32_t struct_size;
    uint32_t request_index;
    uint32_t flags; /* ANCHOR_PHYSICS_HIT_FOUND, ANCHOR_PHYSICS_HIT_GROUNDED */
    uint32_t entity_index;
    uint32_t entity_generation;
    uint32_t reserved;
    float point[3];
    float normal[3];
    float distance;
    float position[3];
    float rotation[4];
    float velocity[3];
} AnchorPhysicsHit;

typedef struct AnchorPhysics {
    uint32_t struct_size;
    uint32_t version;
    LauncherStatus (*open_world)(void* state, const AnchorPhysicsWorldConfig* config,
                                 const AnchorPhysicsCapacity* capacity);
    LauncherStatus (*reset_world)(void* state);
    LauncherStatus (*close_world)(void* state);
    LauncherStatus (*configure)(void* state, const AnchorPhysicsSettings* settings);
    LauncherStatus (*get_stats)(void* state, AnchorPhysicsStats* out);
    LauncherStatus (*apply_body_delta)(void* state, const uint64_t* removals,
                                       uint32_t removal_count,
                                       const AnchorPhysicsBody* upserts, uint32_t upsert_count);
    LauncherStatus (*query_batch)(void* state, const AnchorPhysicsQuery* requests,
                                  uint32_t request_count, AnchorPhysicsHit* out_hits,
                                  uint32_t hit_capacity, uint32_t* out_hit_count);
    LauncherStatus (*step)(void* state, uint64_t tick, const AnchorPhysicsCommand* commands,
                           uint32_t command_count, AnchorPhysicsPose* out_poses,
                           uint32_t pose_capacity, uint32_t* out_pose_count,
                           AnchorPhysicsContact* out_contacts, uint32_t contact_capacity,
                           uint32_t* out_contact_count);
} AnchorPhysics;

#ifdef __cplusplus
}
#define ANCHOR_PHYSICS_ASSERT static_assert
#define ANCHOR_PHYSICS_ALIGN alignof
#else
#define ANCHOR_PHYSICS_ASSERT _Static_assert
#define ANCHOR_PHYSICS_ALIGN _Alignof
#endif

#define ANCHOR_PHYSICS_LAYOUT(type, size, alignment, last, offset) \
    ANCHOR_PHYSICS_ASSERT(sizeof(type) == size && ANCHOR_PHYSICS_ALIGN(type) == alignment && \
                          offsetof(type, last) == offset, #type " layout")
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsShape, 20, 4, params, 4);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsBody, 140, 4, reserved, 132);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsWorldConfig, 28, 4, gravity, 16);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsCapacity, 32, 8, contacts, 24);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsSettings, 36, 4, gravity, 24);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsStats, 48, 8, steps, 40);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsCommand, 40, 4, point, 28);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsPose, 92, 4, velocity, 80);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsContact, 32, 8, tick, 24);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsQuery, 96, 4, shape_params, 80);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysicsHit, 92, 4, velocity, 80);
ANCHOR_PHYSICS_LAYOUT(AnchorPhysics, 72, 8, step, 64);
#undef ANCHOR_PHYSICS_LAYOUT
#undef ANCHOR_PHYSICS_ALIGN
#undef ANCHOR_PHYSICS_ASSERT

#endif
