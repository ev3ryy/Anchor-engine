// C++/Jolt alternative provider for `anchor.physics/v1`.
//
// It speaks the same C ABI as the Rust `physics` plugin and drives Jolt through
// joltc directly. The persistent state lives in host memory (one pointer to the
// heap-allocated backend); every operation that can fail is wrapped so no C++
// exception crosses the C ABI.

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <cstddef>
#include <limits>
#include <map>
#include <mutex>
#include <unordered_map>
#include <vector>

#include "anchor_physics.h"
#include "joltc.h"
#include "joltc_ext.h"
#include "plugin/plugin.h"

namespace anchor_physics_cpp {

using Status = LauncherStatus;

constexpr Status kOk = LAUNCHER_OK;
constexpr Status kError = LAUNCHER_ERROR;
constexpr Status kInvalid = LAUNCHER_INVALID;

constexpr uint32_t kLayerWorld = 0;
constexpr uint32_t kLayerProp = 1;
constexpr uint32_t kLayerCharacter = 2;
constexpr uint32_t kLayerStaticProp = 3;

constexpr float kTickInterval = 1.0f / 64.0f;
constexpr float kCharacterGravityY = -9.81f;
constexpr uint8_t kRetiredAges = 2;
constexpr uint32_t kInvalidBodyId = 0xffffffffu;

uint32_t bits(float value) {
    uint32_t out = 0;
    std::memcpy(&out, &value, sizeof out);
    return out;
}

float unbits(uint32_t value) {
    float out = 0.0f;
    std::memcpy(&out, &value, sizeof out);
    return out;
}

struct Vec3 {
    float x = 0.0f;
    float y = 0.0f;
    float z = 0.0f;
};

struct Quat {
    float x = 0.0f;
    float y = 0.0f;
    float z = 0.0f;
    float w = 1.0f;
};

struct Pose {
    Vec3 translation;
    Quat rotation;
};

inline Vec3 operator+(Vec3 a, Vec3 b) { return {a.x + b.x, a.y + b.y, a.z + b.z}; }
inline Vec3 operator-(Vec3 a, Vec3 b) { return {a.x - b.x, a.y - b.y, a.z - b.z}; }
inline Vec3 operator*(Vec3 a, float s) { return {a.x * s, a.y * s, a.z * s}; }
inline Vec3 operator/(Vec3 a, float s) { return {a.x / s, a.y / s, a.z / s}; }
inline float dot(Vec3 a, Vec3 b) { return a.x * b.x + a.y * b.y + a.z * b.z; }
inline float length(Vec3 v) { return std::sqrt(dot(v, v)); }
inline bool finite(Vec3 v) { return std::isfinite(v.x) && std::isfinite(v.y) && std::isfinite(v.z); }
inline bool finite(Quat q) {
    return std::isfinite(q.x) && std::isfinite(q.y) && std::isfinite(q.z) && std::isfinite(q.w);
}
inline bool finite(const float* values, size_t count) {
    for (size_t i = 0; i < count; ++i) {
        if (!std::isfinite(values[i])) return false;
    }
    return true;
}

inline Vec3 vec3(const float* v) { return {v[0], v[1], v[2]}; }
inline Quat quat(const float* v) { return {v[0], v[1], v[2], v[3]}; }
inline float* put3(float* out, Vec3 v) {
    out[0] = v.x;
    out[1] = v.y;
    out[2] = v.z;
    return out;
}
inline float* put4(float* out, Quat q) {
    out[0] = q.x;
    out[1] = q.y;
    out[2] = q.z;
    out[3] = q.w;
    return out;
}
inline JPH_Vec3 jph(Vec3 v) { return {v.x, v.y, v.z}; }
inline JPH_RVec3 jph_r(Vec3 v) { return jph(v); }
inline JPH_Quat jph(Quat q) { return {q.x, q.y, q.z, q.w}; }
inline Vec3 scene_vec(JPH_Vec3 v) { return {v.x, v.y, v.z}; }
inline Quat scene_quat(JPH_Quat q) { return {q.x, q.y, q.z, q.w}; }

inline uint64_t pack_entity(uint32_t index, uint32_t generation) {
    return (uint64_t(generation) << 32) | uint64_t(index);
}

inline bool valid_entity(uint64_t packed) {
    return uint32_t(packed >> 32) != 0 && uint32_t(packed) != 0xffffffffu;
}

inline uint32_t entity_index(uint64_t packed) { return uint32_t(packed); }
inline uint32_t entity_generation(uint64_t packed) { return uint32_t(packed >> 32); }

inline bool close_enough(const Pose& a, const Pose& b) {
    Vec3 delta = a.translation - b.translation;
    if (dot(delta, delta) >= 1.0e-6f) return false;
    float rotation_dot = a.rotation.x * b.rotation.x + a.rotation.y * b.rotation.y +
                         a.rotation.z * b.rotation.z + a.rotation.w * b.rotation.w;
    return std::fabs(std::fabs(rotation_dot) - 1.0f) < 1.0e-6f;
}

inline bool unit_quat(Quat q) {
    if (!finite(q)) return false;
    float n = q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w;
    return std::fabs(n - 1.0f) <= 1.0e-5f;
}

inline bool unit_vec(Vec3 v) {
    return finite(v) && std::fabs(dot(v, v) - 1.0f) <= 1.0e-5f;
}

struct ShapeKey {
    uint32_t kind = 0;
    uint32_t params[4] = {0, 0, 0, 0};
    uint32_t offset[3] = {0, 0, 0};
    uint32_t rotation[4] = {0, 0, 0, bits(1.0f)};

    bool operator==(const ShapeKey& other) const {
        return std::memcmp(this, &other, sizeof *this) == 0;
    }
    bool operator<(const ShapeKey& other) const {
        return std::memcmp(this, &other, sizeof *this) < 0;
    }
};

struct RigidConfig {
    uint32_t motion = ANCHOR_PHYSICS_MOTION_STATIC;
    uint32_t layer = ANCHOR_PHYSICS_LAYER_WORLD;
    bool sensor = false;
    bool has_mass = false;
    float mass = 0.0f;
    float friction = 0.0f;
    float restitution = 0.0f;
    float linear_damping = 0.0f;
    float angular_damping = 0.0f;
    float gravity_factor = 0.0f;
    bool allow_sleeping = false;
    bool continuous = false;

    bool operator==(const RigidConfig& other) const {
        return motion == other.motion && layer == other.layer && sensor == other.sensor &&
               has_mass == other.has_mass && mass == other.mass && friction == other.friction &&
               restitution == other.restitution && linear_damping == other.linear_damping &&
               angular_damping == other.angular_damping &&
               gravity_factor == other.gravity_factor &&
               allow_sleeping == other.allow_sleeping && continuous == other.continuous;
    }
};

struct BodyEntry {
    uint64_t entity = 0;
    JPH_BodyID body = kInvalidBodyId;
    ShapeKey key;
    RigidConfig config;
    Pose last_pose;
    Pose previous_pose;
    Pose target;
};

struct CharacterTuning {
    float height = 0.0f;
    float radius = 0.0f;

    bool operator==(const CharacterTuning& other) const {
        return height == other.height && radius == other.radius;
    }
};

struct CharacterState {
    Vec3 position;
    Vec3 velocity;
    bool on_ground = false;
};

struct CharacterEntry {
    uint64_t entity = 0;
    JPH_CharacterVirtual* character = nullptr;
    CharacterTuning tuning;
    CharacterState state;
    Vec3 previous;
    Pose last_pose;
    Pose written;
};

struct RetiredBody {
    JPH_BodyID body = kInvalidBodyId;
    uint64_t entity = 0;
    bool sensor = false;
    uint8_t age = 0;
};

struct Contact {
    uint64_t a = 0;
    uint64_t b = 0;
    bool began = false;
    bool sensor = false;

    bool operator==(const Contact& other) const {
        return a == other.a && b == other.b && began == other.began && sensor == other.sensor;
    }
};

struct PendingContact {
    JPH_BodyID a = kInvalidBodyId;
    JPH_BodyID b = kInvalidBodyId;
    bool began = false;
    bool sensor = false;
};

struct LayerFilterState {
    uint32_t mask = 0;
};

bool JPH_API_CALL layer_should_collide(void* user_data, JPH_ObjectLayer layer) {
    if (user_data == nullptr || layer >= 32) return false;
    const LayerFilterState* state = static_cast<const LayerFilterState*>(user_data);
    return (state->mask & (1u << layer)) != 0;
}

const JPH_ObjectLayerFilter_Procs kLayerProcs = {layer_should_collide};

struct Backend;

struct PluginState {
    Backend* backend = nullptr;
    EngineAPI* api = nullptr;
};

struct Backend {
    JPH_PhysicsSystem* system = nullptr;
    JPH_JobSystem* jobs = nullptr;
    JPH_TempAllocator* temp_allocator = nullptr;
    JPH_ContactListener* listener = nullptr;

    std::vector<BodyEntry> bodies;
    std::unordered_map<uint64_t, uint32_t> lookup;
    std::vector<CharacterEntry> characters;
    std::unordered_map<uint64_t, uint32_t> character_lookup;
    std::map<ShapeKey, JPH_Shape*> shapes;
    std::map<ShapeKey, JPH_Shape*> cast_shapes;
    std::vector<Contact> contacts;
    std::vector<RetiredBody> retired;
    std::vector<JPH_BodyID> wake_candidates;
    std::vector<JPH_RayCastResult> ray_hits;
    std::vector<JPH_BodyID> overlap_bodies;
    std::vector<uint64_t> overlap_entities;

    std::mutex event_lock;
    std::vector<PendingContact> pending;
    std::vector<PendingContact> pending_work;
    LayerFilterState filter_state;
    JPH_ObjectLayerFilter* layer_filter_object = nullptr;

    bool initialized = false;
    bool enabled = true;
    bool event_contacts = false;
    Vec3 gravity = {0.0f, -9.81f, 0.0f};
    uint64_t tick = 0;
    uint64_t queries = 0;
    uint64_t steps = 0;
    uint32_t next_character_id = 1;

    ~Backend() { destroy(); }

    void record_contact(JPH_BodyID a, JPH_BodyID b, bool began, bool sensor) {
        std::lock_guard<std::mutex> lock(event_lock);
        pending.push_back({a, b, began, sensor});
    }

    static void install_procs();

    bool ensure_jolt() {
        static std::once_flag flag;
        static bool ok = false;
        std::call_once(flag, []() { ok = JPH_Init(); });
        return ok;
    }

    void destroy_features() {
        if (layer_filter_object != nullptr) {
            JPH_ObjectLayerFilter_Destroy(layer_filter_object);
            layer_filter_object = nullptr;
        }
        if (system != nullptr && listener != nullptr) {
            JPH_PhysicsSystem_SetContactListener(system, nullptr);
        }
        if (listener != nullptr) {
            JPH_ContactListener_Destroy(listener);
            listener = nullptr;
        }
        for (CharacterEntry& entry : characters) {
            if (entry.character != nullptr) {
                JPH_CharacterBase_Destroy(reinterpret_cast<JPH_CharacterBase*>(entry.character));
                entry.character = nullptr;
            }
        }
        characters.clear();
        character_lookup.clear();
        bodies.clear();
        lookup.clear();
        if (system != nullptr) {
            JPH_PhysicsSystem_Destroy(system);
            system = nullptr;
        }
        if (jobs != nullptr) {
            JPH_JobSystem_Destroy(jobs);
            jobs = nullptr;
        }
        if (temp_allocator != nullptr) {
            JPH_TempAllocator_Destroy(temp_allocator);
            temp_allocator = nullptr;
        }
        for (auto& item : shapes) JPH_Shape_Destroy(item.second);
        shapes.clear();
        for (auto& item : cast_shapes) JPH_Shape_Destroy(item.second);
        cast_shapes.clear();
        contacts.clear();
        retired.clear();
    }

    void destroy() {
        destroy_features();
        initialized = false;
    }

    void attach_listener(bool contacts_on) {
        if (system == nullptr) return;
        event_contacts = contacts_on;
        if (contacts_on) {
            if (listener == nullptr) {
                listener = JPH_ContactListener_Create(this);
            }
            JPH_PhysicsSystem_SetContactListener(system, listener);
        } else if (listener != nullptr) {
            JPH_PhysicsSystem_SetContactListener(system, nullptr);
        }
        if (!contacts_on) {
            std::lock_guard<std::mutex> lock(event_lock);
            pending.clear();
        }
    }

    Status initialize(const AnchorPhysicsWorldConfig* config, const AnchorPhysicsCapacity* capacity) {
        (void)capacity;

        Vec3 gravity_value = vec3(config->gravity);
        if (!finite(gravity_value)) return kError;
        if (config->worker_threads > 64) return kError;
        install_procs();
        if (!ensure_jolt()) return kError;

        temp_allocator = JPH_TempAllocator_Create(10u * 1024u * 1024u);
        if (temp_allocator == nullptr) return kError;
        layer_filter_object = JPH_ObjectLayerFilter_Create(&filter_state);
        if (layer_filter_object == nullptr) return kError;

        uint32_t workers = config->worker_threads == 0 ? 1u : config->worker_threads;
        JobSystemThreadPoolConfig job_config{};
        job_config.maxJobs = 0;
        job_config.maxBarriers = 0;
        job_config.numThreads = static_cast<int32_t>(workers);
        jobs = JPH_JobSystemThreadPool_Create(&job_config);
        if (jobs == nullptr) return kError;

        JPH_ObjectLayerPairFilter* pair_filter = JPH_ObjectLayerPairFilterTable_Create(4);
        if (pair_filter == nullptr) return kError;
        JPH_ObjectLayerPairFilterTable_EnableCollision(pair_filter, kLayerProp, kLayerWorld);
        JPH_ObjectLayerPairFilterTable_EnableCollision(pair_filter, kLayerProp, kLayerProp);
        JPH_ObjectLayerPairFilterTable_EnableCollision(pair_filter, kLayerProp,
                                                       kLayerCharacter);
        JPH_ObjectLayerPairFilterTable_EnableCollision(pair_filter, kLayerCharacter,
                                                       kLayerWorld);
        JPH_ObjectLayerPairFilterTable_EnableCollision(pair_filter, kLayerCharacter,
                                                       kLayerCharacter);
        JPH_ObjectLayerPairFilterTable_EnableCollision(pair_filter, kLayerProp,
                                                       kLayerStaticProp);
        JPH_ObjectLayerPairFilterTable_EnableCollision(pair_filter, kLayerCharacter,
                                                       kLayerStaticProp);

        JPH_BroadPhaseLayerInterface* broad_phase =
            JPH_BroadPhaseLayerInterfaceTable_Create(4, 2);
        if (broad_phase == nullptr) {
            JPH_ObjectLayerPairFilter_Destroy(pair_filter);
            return kError;
        }
        JPH_BroadPhaseLayerInterfaceTable_MapObjectToBroadPhaseLayer(
            broad_phase, kLayerWorld, JPH_BroadPhaseLayer(0));
        JPH_BroadPhaseLayerInterfaceTable_MapObjectToBroadPhaseLayer(
            broad_phase, kLayerProp, JPH_BroadPhaseLayer(1));
        JPH_BroadPhaseLayerInterfaceTable_MapObjectToBroadPhaseLayer(
            broad_phase, kLayerCharacter, JPH_BroadPhaseLayer(1));
        JPH_BroadPhaseLayerInterfaceTable_MapObjectToBroadPhaseLayer(
            broad_phase, kLayerStaticProp, JPH_BroadPhaseLayer(0));

        JPH_ObjectVsBroadPhaseLayerFilter* object_vs_broad_phase =
            JPH_ObjectVsBroadPhaseLayerFilterTable_Create(broad_phase, 2, pair_filter, 4);
        if (object_vs_broad_phase == nullptr) {
            JPH_BroadPhaseLayerInterface_Destroy(broad_phase);
            JPH_ObjectLayerPairFilter_Destroy(pair_filter);
            return kError;
        }

        JPH_PhysicsSystemSettings settings{};
        settings.maxBodies = 10240;
        settings.numBodyMutexes = 0;
        settings.maxBodyPairs = 65536;
        settings.maxContactConstraints = 10240;
        settings._padding = 0;
        settings.broadPhaseLayerInterface = broad_phase;
        settings.objectLayerPairFilter = pair_filter;
        settings.objectVsBroadPhaseLayerFilter = object_vs_broad_phase;
        system = JPH_PhysicsSystem_Create(&settings);
        if (system == nullptr) {
            JPH_ObjectVsBroadPhaseLayerFilter_Destroy(object_vs_broad_phase);
            JPH_BroadPhaseLayerInterface_Destroy(broad_phase);
            JPH_ObjectLayerPairFilter_Destroy(pair_filter);
            return kError;
        }
        // The physics system owns the three layer tables from here on.

        JPH_Vec3 jolt_gravity = jph(gravity_value);
        JPH_PhysicsSystem_SetGravity(system, &jolt_gravity);
        JPH_PhysicsSettings physics_settings{};
        JPH_PhysicsSystem_GetPhysicsSettings(system, &physics_settings);
        physics_settings.numVelocitySteps = 10;
        physics_settings.numPositionSteps = 2;
        physics_settings.penetrationSlop = 0.02f;
        physics_settings.speculativeContactDistance = 0.02f;
        JPH_PhysicsSystem_SetPhysicsSettings(system, &physics_settings);

        enabled = config->enabled != 0;
        gravity = gravity_value;
        event_contacts = config->event_contacts != 0;
        if (event_contacts) {
            listener = JPH_ContactListener_Create(this);
            if (listener == nullptr) return kError;
            JPH_PhysicsSystem_SetContactListener(system, listener);
        }
        initialized = true;
        return kOk;
    }

    JPH_BodyInterface* body_interface() const {
        return JPH_PhysicsSystem_GetBodyInterface(system);
    }
    const JPH_NarrowPhaseQuery* narrow_phase_query() const {
        return JPH_PhysicsSystem_GetNarrowPhaseQuery(system);
    }

    uint64_t packed_of(const AnchorPhysicsBody& desc) const {
        return pack_entity(desc.entity_index, desc.entity_generation);
    }

    void remove_body_at(size_t index) {
        BodyEntry entry = bodies[index];
        bodies.erase(bodies.begin() + static_cast<ptrdiff_t>(index));
        lookup.erase(entry.entity);
        retired.push_back({entry.body, entry.entity, entry.config.sensor, 0});
        // Mirror oxijolt::PhysicsWorld::remove_body: destroy and wake non-static bodies whose
        // exact world bounds overlap the removed body's bounds widened by speculative distance.
        JPH_AABox removed_bounds{};
        const JPH_Body* pointer = JPH_PhysicsSystem_GetBodyPtr(system, entry.body);
        if (pointer != nullptr) {
            JPH_Body_GetWorldSpaceBounds(pointer, &removed_bounds);
            const float margin = 0.02f;
            const float min_x = removed_bounds.min.x - margin;
            const float min_y = removed_bounds.min.y - margin;
            const float min_z = removed_bounds.min.z - margin;
            const float max_x = removed_bounds.max.x + margin;
            const float max_y = removed_bounds.max.y + margin;
            const float max_z = removed_bounds.max.z + margin;
            wake_candidates.clear();
            for (const BodyEntry& other : bodies) {
                if (other.config.motion == ANCHOR_PHYSICS_MOTION_STATIC) continue;
                const JPH_Body* other_pointer = JPH_PhysicsSystem_GetBodyPtr(system, other.body);
                if (other_pointer == nullptr) continue;
                JPH_AABox bounds{};
                JPH_Body_GetWorldSpaceBounds(other_pointer, &bounds);
                const bool overlap =
                    min_x <= bounds.max.x && bounds.min.x <= max_x &&
                    min_y <= bounds.max.y && bounds.min.y <= max_y &&
                    min_z <= bounds.max.z && bounds.min.z <= max_z;
                if (overlap) wake_candidates.push_back(other.body);
            }
            std::sort(wake_candidates.begin(), wake_candidates.end());
            wake_candidates.erase(
                std::unique(wake_candidates.begin(), wake_candidates.end()),
                wake_candidates.end());
            if (!wake_candidates.empty()) {
                JPH_BodyInterface_ActivateBodies(body_interface(), wake_candidates.data(),
                                                static_cast<uint32_t>(wake_candidates.size()));
            }
        }
        JPH_BodyInterface_RemoveAndDestroyBody(body_interface(), entry.body);
        for (size_t slot = index; slot < bodies.size(); ++slot) {
            lookup[bodies[slot].entity] = static_cast<uint32_t>(slot);
        }
    }

    void remove_character_at(size_t index) {
        CharacterEntry entry = characters[index];
        characters.erase(characters.begin() + static_cast<ptrdiff_t>(index));
        character_lookup.erase(entry.entity);
        if (entry.character != nullptr) {
            JPH_CharacterBase_Destroy(reinterpret_cast<JPH_CharacterBase*>(entry.character));
        }
        for (size_t slot = index; slot < characters.size(); ++slot) {
            character_lookup[characters[slot].entity] = static_cast<uint32_t>(slot);
        }
    }

    void reset_world() {
        for (CharacterEntry& entry : characters) {
            if (entry.character != nullptr) {
                JPH_CharacterBase_Destroy(reinterpret_cast<JPH_CharacterBase*>(entry.character));
                entry.character = nullptr;
            }
        }
        characters.clear();
        character_lookup.clear();
        for (BodyEntry& entry : bodies) {
            JPH_BodyInterface_RemoveAndDestroyBody(body_interface(), entry.body);
        }
        bodies.clear();
        lookup.clear();
        for (auto& item : shapes) JPH_Shape_Destroy(item.second);
        shapes.clear();
        for (auto& item : cast_shapes) JPH_Shape_Destroy(item.second);
        cast_shapes.clear();
        contacts.clear();
        retired.clear();
        {
            std::lock_guard<std::mutex> lock(event_lock);
            pending.clear();
        }
        tick = 0;
        queries = 0;
        steps = 0;
    }

    bool parse_shape(const AnchorPhysicsShape& shape, const float* offset, const float* rotation,
                     ShapeKey& out) const {
        if (!finite(shape.params, 4)) return false;
        if (!finite(offset, 3) || !finite(rotation, 4)) return false;
        out = ShapeKey{};
        out.kind = shape.kind;
        switch (shape.kind) {
            case ANCHOR_PHYSICS_SHAPE_BOX:
                out.params[0] = bits(shape.params[0]);
                out.params[1] = bits(shape.params[1]);
                out.params[2] = bits(shape.params[2]);
                break;
            case ANCHOR_PHYSICS_SHAPE_SPHERE:
                out.params[0] = bits(shape.params[0]);
                break;
            case ANCHOR_PHYSICS_SHAPE_CAPSULE:
            case ANCHOR_PHYSICS_SHAPE_CYLINDER:
                out.params[0] = bits(shape.params[0]);
                out.params[1] = bits(shape.params[1]);
                break;
            case ANCHOR_PHYSICS_SHAPE_PLANE:
                out.params[0] = bits(shape.params[0]);
                out.params[1] = bits(shape.params[1]);
                out.params[2] = bits(shape.params[2]);
                out.params[3] = bits(shape.params[3]);
                break;
            default:
                return false;
        }
        if (shape.kind != ANCHOR_PHYSICS_SHAPE_PLANE) {
            for (int i = 0; i < 3; ++i) out.offset[i] = bits(offset[i]);
            for (int i = 0; i < 4; ++i) out.rotation[i] = bits(rotation[i]);
        }
        return true;
    }

    JPH_Shape* build_shape(const ShapeKey& key) {
        JPH_Shape* base = nullptr;
        switch (key.kind) {
            case ANCHOR_PHYSICS_SHAPE_BOX: {
                Vec3 half = {unbits(key.params[0]), unbits(key.params[1]),
                             unbits(key.params[2])};
                if (!finite(half) || half.x <= 0.0f || half.y <= 0.0f || half.z <= 0.0f) {
                    return nullptr;
                }
                JPH_Vec3 extent = jph(half);
                base = reinterpret_cast<JPH_Shape*>(
                    JPH_BoxShape_Create(&extent, JPH_DEFAULT_CONVEX_RADIUS));
                break;
            }
            case ANCHOR_PHYSICS_SHAPE_SPHERE: {
                float radius = unbits(key.params[0]);
                if (!std::isfinite(radius) || radius <= 0.0f) return nullptr;
                base = reinterpret_cast<JPH_Shape*>(JPH_SphereShape_Create(radius));
                break;
            }
            case ANCHOR_PHYSICS_SHAPE_CAPSULE: {
                float half_height = unbits(key.params[0]);
                float radius = unbits(key.params[1]);
                if (!std::isfinite(half_height) || !std::isfinite(radius) || half_height <= 0.0f ||
                    radius <= 0.0f) {
                    return nullptr;
                }
                base = reinterpret_cast<JPH_Shape*>(
                    JPH_CapsuleShape_Create(half_height, radius));
                break;
            }
            case ANCHOR_PHYSICS_SHAPE_CYLINDER: {
                float half_height = unbits(key.params[0]);
                float radius = unbits(key.params[1]);
                if (!std::isfinite(half_height) || !std::isfinite(radius) || half_height <= 0.0f ||
                    radius <= 0.0f) {
                    return nullptr;
                }
                JPH_CylinderShapeSettings* settings = JPH_CylinderShapeSettings_Create(
                    half_height, radius, JPH_DEFAULT_CONVEX_RADIUS);
                if (settings == nullptr) return nullptr;
                char message[192] = {};
                base = JPH_ShapeSettings_CreateShapeWithError(
                    reinterpret_cast<const JPH_ShapeSettings*>(settings), message,
                    sizeof message);
                JPH_ShapeSettings_Destroy(reinterpret_cast<JPH_ShapeSettings*>(settings));
                break;
            }
            case ANCHOR_PHYSICS_SHAPE_PLANE: {
                Vec3 normal = {unbits(key.params[0]), unbits(key.params[1]),
                               unbits(key.params[2])};
                float constant = unbits(key.params[3]);
                if (!unit_vec(normal) || !std::isfinite(constant)) return nullptr;
                JPH_Plane plane{{normal.x, normal.y, normal.z}, constant};
                base = reinterpret_cast<JPH_Shape*>(
                    JPH_PlaneShape_Create(&plane, nullptr, 1000.0f));
                break;
            }
            default:
                return nullptr;
        }
        if (base == nullptr) return nullptr;

        Vec3 offset = {unbits(key.offset[0]), unbits(key.offset[1]), unbits(key.offset[2])};
        Quat rotation = {unbits(key.rotation[0]), unbits(key.rotation[1]),
                         unbits(key.rotation[2]), unbits(key.rotation[3])};
        if (key.kind == ANCHOR_PHYSICS_SHAPE_PLANE ||
            (offset.x == 0.0f && offset.y == 0.0f && offset.z == 0.0f &&
             rotation.x == 0.0f && rotation.y == 0.0f && rotation.z == 0.0f &&
             rotation.w == 1.0f)) {
            return base;
        }
        if (!finite(offset) || !finite(rotation)) {
            JPH_Shape_Destroy(base);
            return nullptr;
        }
        JPH_MutableCompoundShapeSettings* settings = JPH_MutableCompoundShapeSettings_Create();
        if (settings == nullptr) {
            JPH_Shape_Destroy(base);
            return nullptr;
        }
        JPH_Vec3 j_position = jph(offset);
        JPH_Quat j_rotation = jph(rotation);
        JPH_CompoundShapeSettings_AddShape2(
            reinterpret_cast<JPH_CompoundShapeSettings*>(settings), &j_position, &j_rotation,
            base, 0);
        char message[192] = {};
        JPH_Shape* compound = JPH_ShapeSettings_CreateShapeWithError(
            reinterpret_cast<const JPH_ShapeSettings*>(settings), message, sizeof message);
        JPH_ShapeSettings_Destroy(reinterpret_cast<JPH_ShapeSettings*>(settings));
        JPH_Shape_Destroy(base);
        return compound;
    }

    JPH_Shape* cached_shape(const ShapeKey& key, bool cast_cache) {
        auto& cache = cast_cache ? cast_shapes : shapes;
        auto found = cache.find(key);
        if (found != cache.end()) return found->second;
        JPH_Shape* shape = build_shape(key);
        if (shape == nullptr) return nullptr;
        cache.emplace(key, shape);
        return shape;
    }

    bool parse_rigid(const AnchorPhysicsBody& desc, RigidConfig& config) const {
        if (!finite(desc.position, 3) || !finite(desc.rotation, 4)) return false;
        uint32_t flags = desc.flags;
        config.motion = desc.motion;
        config.layer = desc.layer;
        config.sensor = (flags & ANCHOR_PHYSICS_BODY_SENSOR) != 0;
        config.has_mass = (flags & ANCHOR_PHYSICS_BODY_HAS_MASS) != 0;
        config.mass = desc.mass;
        config.friction = desc.friction;
        config.restitution = desc.restitution;
        config.linear_damping = desc.linear_damping;
        config.angular_damping = desc.angular_damping;
        config.gravity_factor = desc.gravity_factor;
        config.allow_sleeping = (flags & ANCHOR_PHYSICS_BODY_ALLOW_SLEEPING) != 0;
        config.continuous = (flags & ANCHOR_PHYSICS_BODY_CONTINUOUS) != 0;
        return true;
    }

    JPH_ObjectLayer body_layer(const RigidConfig& config) const {
        if (config.motion == ANCHOR_PHYSICS_MOTION_STATIC && config.layer == ANCHOR_PHYSICS_LAYER_PROP) {
            return kLayerStaticProp;
        }
        return config.layer;
    }

    Status create_body(const AnchorPhysicsBody& desc) {
        uint64_t packed = packed_of(desc);
        if (!valid_entity(packed)) return kInvalid;
        RigidConfig config{};
        if (!parse_rigid(desc, config)) return kInvalid;
        if (config.motion > ANCHOR_PHYSICS_MOTION_DYNAMIC || config.layer > ANCHOR_PHYSICS_LAYER_CHARACTER) return kInvalid;
        if (config.has_mass && !std::isfinite(config.mass)) return kInvalid;
        ShapeKey key{};
        if (!parse_shape(desc.shape, desc.shape_offset, desc.shape_rotation, key)) return kInvalid;
        Pose pose{vec3(desc.position), quat(desc.rotation)};
        if (!unit_quat(pose.rotation)) return kError;

        JPH_Shape* shape = cached_shape(key, false);
        if (shape == nullptr) return kError;

        JPH_RVec3 j_position = jph_r(pose.translation);
        JPH_Quat j_rotation = jph(pose.rotation);
        JPH_MotionType motion = static_cast<JPH_MotionType>(config.motion);
        JPH_ObjectLayer layer = body_layer(config);
        JPH_BodyCreationSettings* settings =
            JPH_BodyCreationSettings_Create3(shape, &j_position, &j_rotation, motion, layer);
        if (settings == nullptr) return kError;
        JPH_BodyCreationSettings_SetFriction(settings, config.friction);
        JPH_BodyCreationSettings_SetRestitution(settings, config.restitution);
        JPH_BodyCreationSettings_SetLinearDamping(settings, config.linear_damping);
        JPH_BodyCreationSettings_SetAngularDamping(settings, config.angular_damping);
        JPH_BodyCreationSettings_SetGravityFactor(settings, config.gravity_factor);
        JPH_BodyCreationSettings_SetAllowSleeping(settings, config.allow_sleeping);
        JPH_BodyCreationSettings_SetIsSensor(settings, config.sensor);
        JPH_BodyCreationSettings_SetMotionQuality(
            settings, config.continuous ? JPH_MotionQuality_LinearCast : JPH_MotionQuality_Discrete);
        JPH_BodyCreationSettings_SetAllowedDOFs(settings, JPH_AllowedDOFs_All);
        JPH_BodyCreationSettings_SetUserData(settings, packed);
        if (config.has_mass) {
            JPH_MassProperties mass_properties{};
            mass_properties.mass = config.mass;
            JPH_BodyCreationSettings_SetOverrideMassProperties(
                settings, JPH_OverrideMassProperties_CalculateInertia);
            JPH_BodyCreationSettings_SetMassPropertiesOverride(settings, &mass_properties);
        }
        JPH_BodyID body =
            JPH_BodyInterface_CreateAndAddBody(body_interface(), settings, JPH_Activation_Activate);
        JPH_BodyCreationSettings_Destroy(settings);
        if (body == kInvalidBodyId) return kError;

        Pose actual = pose;
        {
            JPH_RVec3 p{};
            JPH_Quat r{};
            JPH_BodyInterface_GetPositionAndRotation(body_interface(), body, &p, &r);
            actual.translation = scene_vec(p);
            actual.rotation = scene_quat(r);
        }
        lookup[packed] = static_cast<uint32_t>(bodies.size());
        bodies.push_back({packed, body, key, config, actual, actual, actual});
        return kOk;
    }

    Status create_character(const AnchorPhysicsBody& desc) {
        uint64_t packed = packed_of(desc);
        if (!valid_entity(packed)) return kInvalid;
        Vec3 feet = vec3(desc.position);
        if (!finite(feet) || !std::isfinite(desc.character_height) ||
            !std::isfinite(desc.character_radius) || desc.character_height <= 0.0f ||
            desc.character_radius <= 0.0f) {
            return kInvalid;
        }
        CharacterTuning tuning{desc.character_height, desc.character_radius};
        if (!(tuning.height > 2.0f * tuning.radius)) return kError;
        float half_height = tuning.height * 0.5f - tuning.radius;
        if (!std::isfinite(half_height) || half_height <= 0.0f) return kError;
        JPH_CapsuleShape* capsule = JPH_CapsuleShape_Create(half_height, tuning.radius);
        if (capsule == nullptr) return kError;
        if (next_character_id == 0xffffffffu) {
            JPH_Shape_Destroy(reinterpret_cast<JPH_Shape*>(capsule));
            return kError;
        }
        JPH_CharacterVirtualSettings settings{};
        JPH_CharacterVirtualSettings_Init(&settings);
        settings.base.shape = reinterpret_cast<const JPH_Shape*>(capsule);
        settings.base.up = JPH_Vec3{0.0f, 1.0f, 0.0f};
        settings.base.supportingVolume.normal = JPH_Vec3{0.0f, 1.0f, 0.0f};
        settings.base.supportingVolume.distance = -1.0e10f;
        settings.base.maxSlopeAngle = 50.0f * (3.14159265358979323846f / 180.0f);
        settings.base.enhancedInternalEdgeRemoval = false;
        settings.ID = next_character_id;
        settings.mass = 70.0f;
        settings.maxStrength = 100.0f;
        settings.shapeOffset = JPH_Vec3{0.0f, tuning.height * 0.5f, 0.0f};
        settings.backFaceMode = JPH_BackFaceMode_CollideWithBackFaces;
        settings.predictiveContactDistance = 0.1f;
        settings.maxCollisionIterations = 5;
        settings.maxConstraintIterations = 15;
        settings.minTimeRemaining = 1.0e-4f;
        settings.collisionTolerance = 1.0e-3f;
        settings.characterPadding = 0.02f;
        settings.maxNumHits = 256;
        settings.hitReductionCosMaxAngle = 0.999f;
        settings.penetrationRecoverySpeed = 1.0f;
        settings.innerBodyShape = nullptr;
        settings.innerBodyIDOverride = 0xffffffffu;
        settings.innerBodyLayer = 0;
        JPH_RVec3 j_feet = jph_r(feet);
        JPH_Quat identity = jph(Quat{});
        JPH_CharacterVirtual* character =
            JPH_CharacterVirtual_Create(&settings, &j_feet, &identity, packed, system);
        JPH_Shape_Destroy(reinterpret_cast<JPH_Shape*>(capsule));
        if (character == nullptr) return kError;
        next_character_id += 1;
        JPH_CharacterVirtual_RefreshContacts2(character, nullptr, nullptr, nullptr, nullptr,
                                              temp_allocator);
        Pose written{feet, Quat{}};
        character_lookup[packed] = static_cast<uint32_t>(characters.size());
        characters.push_back({packed, character, tuning, {feet, Vec3{}, false}, feet, written,
                              written});
        return kOk;
    }

    Status configure(const AnchorPhysicsSettings& settings) {
        Vec3 gravity_value = vec3(settings.gravity);
        if (!finite(gravity_value)) return kInvalid;
        JPH_Vec3 j_gravity = jph(gravity_value);
        JPH_PhysicsSystem_SetGravity(system, &j_gravity);
        enabled = settings.enabled != 0;
        gravity = gravity_value;
        const bool contacts = settings.event_contacts != 0;
        if (contacts != event_contacts) attach_listener(contacts);
        return kOk;
    }

    Status apply_body_delta(const uint64_t* removals, uint32_t removal_count,
                            const AnchorPhysicsBody* upserts, uint32_t upsert_count) {
        for (uint32_t i = 0; i < removal_count; ++i) {
            const uint64_t key = removals[i];
            auto body_it = lookup.find(key);
            if (body_it != lookup.end()) {
                remove_body_at(body_it->second);
            }
            auto character_it = character_lookup.find(key);
            if (character_it != character_lookup.end()) {
                remove_character_at(character_it->second);
            }
        }
        for (uint32_t i = 0; i < upsert_count; ++i) {
            const AnchorPhysicsBody& desc = upserts[i];
            if (desc.struct_size < sizeof(AnchorPhysicsBody)) return kInvalid;
            const bool is_character = (desc.flags & ANCHOR_PHYSICS_BODY_CHARACTER) != 0;
            if (is_character) {
                uint64_t packed = packed_of(desc);
                if (!valid_entity(packed)) return kInvalid;
                Vec3 feet = vec3(desc.position);
                if (!finite(feet) || !std::isfinite(desc.character_height) ||
                    !std::isfinite(desc.character_radius) || desc.character_height <= 0.0f ||
                    desc.character_radius <= 0.0f) {
                    return kInvalid;
                }
                CharacterTuning tuning{desc.character_height, desc.character_radius};
                if (!(tuning.height > 2.0f * tuning.radius)) return kError;
                auto body_it = lookup.find(packed);
                if (body_it != lookup.end()) remove_body_at(body_it->second);
                auto character_it = character_lookup.find(packed);
                if (character_it != character_lookup.end()) {
                    size_t slot = character_it->second;
                    if (characters[slot].tuning == tuning) {
                        JPH_RVec3 j_feet = jph_r(feet);
                        JPH_CharacterVirtual_SetPosition(characters[slot].character, &j_feet);
                        CharacterEntry& entry = characters[slot];
                        entry.state.position = feet;
                        entry.previous = feet;
                        entry.last_pose = Pose{feet, Quat{}};
                        entry.written = entry.last_pose;
                        continue;
                    }
                    remove_character_at(slot);
                }
                Status status = create_character(desc);
                if (status != kOk) return status;
            } else {
                uint64_t packed = packed_of(desc);
                if (!valid_entity(packed)) return kInvalid;
                RigidConfig config{};
                if (!parse_rigid(desc, config)) return kInvalid;
                if (config.motion > ANCHOR_PHYSICS_MOTION_DYNAMIC || config.layer > ANCHOR_PHYSICS_LAYER_CHARACTER) {
                    return kInvalid;
                }
                if (config.has_mass && !std::isfinite(config.mass)) return kInvalid;
                ShapeKey shape_key{};
                if (!parse_shape(desc.shape, desc.shape_offset, desc.shape_rotation, shape_key)) {
                    return kInvalid;
                }
                Pose pose{vec3(desc.position), quat(desc.rotation)};
                if (!unit_quat(pose.rotation)) return kError;
                auto character_it = character_lookup.find(packed);
                if (character_it != character_lookup.end()) {
                    remove_character_at(character_it->second);
                }
                auto body_it = lookup.find(packed);
                if (body_it != lookup.end()) {
                    size_t slot = body_it->second;
                    if (bodies[slot].key == shape_key && bodies[slot].config == config) {
                        if (config.motion == ANCHOR_PHYSICS_MOTION_KINEMATIC) {
                            bodies[slot].target = pose;
                        } else {
                            JPH_RVec3 j_position = jph_r(pose.translation);
                            JPH_Quat j_rotation = jph(pose.rotation);
                            JPH_BodyInterface_SetPositionAndRotation(
                                body_interface(), bodies[slot].body, &j_position, &j_rotation,
                                JPH_Activation_Activate);
                            bodies[slot].last_pose = pose;
                            bodies[slot].previous_pose = pose;
                        }
                        continue;
                    }
                    remove_body_at(slot);
                }
                Status status = create_body(desc);
                if (status != kOk) return status;
            }
        }
        return kOk;
    }

    void drive_kinematic() {
        for (BodyEntry& entry : bodies) {
            if (entry.config.motion != ANCHOR_PHYSICS_MOTION_KINEMATIC) continue;
            JPH_RVec3 position = jph_r(entry.target.translation);
            JPH_Quat rotation = jph(entry.target.rotation);
            JPH_BodyInterface_MoveKinematic(body_interface(), entry.body, &position, &rotation,
                                            kTickInterval);
            entry.last_pose = entry.target;
        }
    }

    Status update_characters(const AnchorPhysicsCommand* commands, uint32_t command_count) {
        JPH_ExtendedUpdateSettings update_settings{};
        update_settings.stickToFloorStepDown = JPH_Vec3{0.0f, -0.5f, 0.0f};
        update_settings.walkStairsStepUp = JPH_Vec3{0.0f, 0.4f, 0.0f};
        update_settings.walkStairsMinStepForward = 0.02f;
        update_settings.walkStairsStepForwardTest = 0.15f;
        update_settings.walkStairsCosAngleForwardContact =
            std::cos(75.0f * (3.14159265358979323846f / 180.0f));
        update_settings.walkStairsStepDownExtra = JPH_Vec3{0.0f, 0.0f, 0.0f};
        JPH_Vec3 character_gravity{0.0f, kCharacterGravityY, 0.0f};

        for (CharacterEntry& entry : characters) {
            Vec3 velocity{};
            for (uint32_t index = command_count; index > 0; --index) {
                const AnchorPhysicsCommand& command = commands[index - 1];
                if (command.kind != ANCHOR_PHYSICS_COMMAND_CHARACTER_VELOCITY) continue;
                uint64_t key = pack_entity(command.entity_index, command.entity_generation);
                if (!valid_entity(key) || key != entry.entity) continue;
                velocity = vec3(command.vector);
                break;
            }
            if (!finite(velocity)) return kInvalid;
            JPH_Vec3 j_velocity = jph(velocity);
            JPH_CharacterVirtual_SetLinearVelocity(entry.character, &j_velocity);
            entry.previous = entry.state.position;
            JPH_CharacterVirtual_ExtendedUpdate2(entry.character, kTickInterval, &character_gravity,
                                                 &update_settings, nullptr, nullptr, nullptr,
                                                 nullptr, temp_allocator);
            JPH_RVec3 position{};
            JPH_CharacterVirtual_GetPosition(entry.character, &position);
            entry.state.position = scene_vec(position);
            entry.state.velocity = velocity;
            entry.state.on_ground =
                JPH_CharacterBase_GetGroundState(reinterpret_cast<JPH_CharacterBase*>(
                    entry.character)) == JPH_GroundState_OnGround;
        }
        return kOk;
    }

    void apply_body_commands(const AnchorPhysicsCommand* commands, uint32_t command_count) {
        for (uint32_t i = 0; i < command_count; ++i) {
            const AnchorPhysicsCommand& command = commands[i];
            uint64_t key = pack_entity(command.entity_index, command.entity_generation);
            if (!valid_entity(key)) continue;
            auto found = lookup.find(key);
            if (found == lookup.end()) continue;
            BodyEntry& entry = bodies[found->second];
            if (entry.config.motion != ANCHOR_PHYSICS_MOTION_DYNAMIC) continue;
            switch (command.kind) {
                case ANCHOR_PHYSICS_COMMAND_IMPULSE: {
                    Vec3 impulse = vec3(command.vector);
                    if (finite(impulse)) {
                        JPH_Vec3 j_impulse = jph(impulse);
                        JPH_BodyInterface_AddImpulse(body_interface(), entry.body, &j_impulse);
                    }
                    break;
                }
                case ANCHOR_PHYSICS_COMMAND_IMPULSE_AT: {
                    Vec3 impulse = vec3(command.vector);
                    Vec3 point = vec3(command.point);
                    if (finite(impulse) && finite(point)) {
                        JPH_Vec3 j_impulse = jph(impulse);
                        JPH_RVec3 j_point = jph_r(point);
                        JPH_BodyInterface_AddImpulse2(body_interface(), entry.body, &j_impulse,
                                                      &j_point);
                    }
                    break;
                }
                case ANCHOR_PHYSICS_COMMAND_SET_LINEAR_VELOCITY: {
                    Vec3 velocity = vec3(command.vector);
                    if (finite(velocity)) {
                        JPH_Vec3 j_velocity = jph(velocity);
                        JPH_BodyInterface_SetLinearVelocity(body_interface(), entry.body,
                                                            &j_velocity);
                    }
                    break;
                }
                default:
                    break;
            }
        }
    }

    Pose body_pose(JPH_BodyID body) const {
        JPH_RVec3 position{};
        JPH_Quat rotation{};
        JPH_BodyInterface_GetPositionAndRotation(body_interface(), body, &position, &rotation);
        return Pose{scene_vec(position), scene_quat(rotation)};
    }

    Vec3 body_linear_velocity(JPH_BodyID body) const {
        JPH_Vec3 velocity{};
        JPH_BodyInterface_GetLinearVelocity(body_interface(), body, &velocity);
        return scene_vec(velocity);
    }

    void snapshot_previous() {
        for (BodyEntry& entry : bodies) {
            if (entry.config.motion != ANCHOR_PHYSICS_MOTION_DYNAMIC) continue;
            entry.previous_pose = body_pose(entry.body);
        }
    }

    bool body_sensor(JPH_BodyID body) const {
        for (const BodyEntry& entry : bodies) {
            if (entry.body == body) return entry.config.sensor;
        }
        for (const RetiredBody& entry : retired) {
            if (entry.body == body) return entry.sensor;
        }
        return false;
    }

    bool entity_of_body(JPH_BodyID body, uint64_t& entity) const {
        for (const BodyEntry& entry : bodies) {
            if (entry.body == body) {
                entity = entry.entity;
                auto found = lookup.find(entity);
                if (found != lookup.end() && found->second < bodies.size() &&
                    bodies[found->second].body == body) {
                    return true;
                }
                return found == lookup.end();
            }
        }
        for (const RetiredBody& entry : retired) {
            if (entry.body == body) {
                entity = entry.entity;
                auto found = lookup.find(entity);
                if (found == lookup.end()) return true;
                return found->second < bodies.size() && bodies[found->second].body == body;
            }
        }
        const JPH_Body* pointer = JPH_PhysicsSystem_GetBodyPtr(system, body);
        if (pointer == nullptr) return false;
        uint64_t packed = JPH_Body_GetUserData(const_cast<JPH_Body*>(pointer));
        if (!valid_entity(packed)) return false;
        entity = packed;
        auto found = lookup.find(entity);
        if (found == lookup.end()) return true;
        return found->second < bodies.size() && bodies[found->second].body == body;
    }

    void drain_contacts() {
        {
            std::lock_guard<std::mutex> lock(event_lock);
            pending_work.swap(pending);
        }
        contacts.clear();
        for (const PendingContact& event : pending_work) {
            uint64_t a = 0;
            uint64_t b = 0;
            if (!entity_of_body(event.a, a) || !entity_of_body(event.b, b)) continue;
            bool sensor = event.sensor;
            if (!event.began) {
                sensor = body_sensor(event.a) || body_sensor(event.b);
            }
            contacts.push_back({a, b, event.began, sensor});
        }
        pending_work.clear();
        for (RetiredBody& entry : retired) entry.age += 1;
        retired.erase(
            std::remove_if(retired.begin(), retired.end(),
                           [](const RetiredBody& entry) { return entry.age >= kRetiredAges; }),
            retired.end());
        std::sort(contacts.begin(), contacts.end(), [](const Contact& left, const Contact& right) {
            const uint32_t la = entity_index(left.a);
            const uint32_t lb = entity_index(left.b);
            const uint32_t ra = entity_index(right.a);
            const uint32_t rb = entity_index(right.b);
            if (la != ra) return la < ra;
            if (lb != rb) return lb < rb;
            if (left.began != right.began) return !left.began;
            return left.sensor < right.sensor;
        });
        contacts.erase(std::unique(contacts.begin(), contacts.end()), contacts.end());
    }

    Status step(uint64_t step_tick, const AnchorPhysicsCommand* commands, uint32_t command_count,
                AnchorPhysicsPose* out_poses, uint32_t pose_capacity, uint32_t* out_pose_count,
                AnchorPhysicsContact* out_contacts, uint32_t contact_capacity,
                uint32_t* out_contact_count) {
        drive_kinematic();
        Status character_status = update_characters(commands, command_count);
        if (character_status != kOk) return character_status;
        apply_body_commands(commands, command_count);
        snapshot_previous();
        JPH_PhysicsSystem_Update2(system, kTickInterval, 1, temp_allocator, jobs);
        drain_contacts();
        tick = step_tick + 1;
        steps = steps + 1;

        uint32_t pose_count = 0;
        auto write_pose = [&](const AnchorPhysicsPose& pose) {
            if (pose_count < pose_capacity) out_poses[pose_count] = pose;
            if (pose_count != UINT32_MAX) pose_count += 1;
        };
        for (const BodyEntry& entry : bodies) {
            Pose current = body_pose(entry.body);
            Vec3 velocity = body_linear_velocity(entry.body);
            AnchorPhysicsPose pose{};
            pose.struct_size = sizeof(AnchorPhysicsPose);
            pose.entity_index = entity_index(entry.entity);
            pose.entity_generation = entity_generation(entry.entity);
            pose.motion = entry.config.motion;
            put3(pose.position, current.translation);
            put4(pose.rotation, current.rotation);
            put3(pose.previous_position, entry.previous_pose.translation);
            put4(pose.previous_rotation, entry.previous_pose.rotation);
            put3(pose.velocity, velocity);
            write_pose(pose);
        }
        for (const CharacterEntry& entry : characters) {
            AnchorPhysicsPose pose{};
            pose.struct_size = sizeof(AnchorPhysicsPose);
            pose.flags = ANCHOR_PHYSICS_POSE_CHARACTER;
            pose.entity_index = entity_index(entry.entity);
            pose.entity_generation = entity_generation(entry.entity);
            pose.grounded = entry.state.on_ground ? 1u : 0u;
            pose.motion = ANCHOR_PHYSICS_MOTION_DYNAMIC;
            put3(pose.position, entry.state.position);
            put4(pose.rotation, Quat{});
            put3(pose.previous_position, entry.previous);
            put4(pose.previous_rotation, Quat{});
            put3(pose.velocity, entry.state.velocity);
            write_pose(pose);
        }

        const uint32_t contact_count = static_cast<uint32_t>(contacts.size());
        const uint32_t written = std::min(contact_count, contact_capacity);
        for (uint32_t slot = 0; slot < written; ++slot) {
            const Contact& contact = contacts[slot];
            AnchorPhysicsContact out{};
            out.struct_size = sizeof(AnchorPhysicsContact);
            out.a_index = entity_index(contact.a);
            out.a_generation = entity_generation(contact.a);
            out.b_index = entity_index(contact.b);
            out.b_generation = entity_generation(contact.b);
            out.flags = (contact.began ? ANCHOR_PHYSICS_CONTACT_BEGAN : 0u) |
                        (contact.sensor ? ANCHOR_PHYSICS_CONTACT_SENSOR : 0u);
            out.tick = step_tick;
            out_contacts[slot] = out;
        }
        *out_pose_count = pose_count;
        *out_contact_count = contact_count;
        return (pose_count > pose_capacity || contact_count > contact_capacity)
                   ? ANCHOR_PHYSICS_OVERFLOW
                   : kOk;
    }

    JPH_BodyLockInterface* lock_interface() const {
        return const_cast<JPH_BodyLockInterface*>(
            JPH_PhysicsSystem_GetBodyLockInterface(system));
    }

    JPH_Shape* query_shape_from_request(const AnchorPhysicsQuery& request, ShapeKey& key) {
        AnchorPhysicsShape shape{};
        shape.kind = request.shape_kind;
        for (int i = 0; i < 4; ++i) shape.params[i] = request.shape_params[i];
        if (!finite(shape.params, 4)) return nullptr;
        const float zero[3] = {0.0f, 0.0f, 0.0f};
        const float identity[4] = {0.0f, 0.0f, 0.0f, 1.0f};
        if (!parse_shape(shape, zero, identity, key)) return nullptr;
        return cached_shape(key, true);
    }

    bool layer_filter(uint32_t layer, JPH_ObjectLayerFilter*& filter) {
        filter = nullptr;
        if (layer == ANCHOR_PHYSICS_LAYER_ANY) return true;
        switch (layer) {
            case ANCHOR_PHYSICS_LAYER_WORLD:
                filter_state.mask = 1u << kLayerWorld;
                break;
            case ANCHOR_PHYSICS_LAYER_PROP:
                filter_state.mask = (1u << kLayerProp) | (1u << kLayerStaticProp);
                break;
            case ANCHOR_PHYSICS_LAYER_CHARACTER:
                filter_state.mask = 1u << kLayerCharacter;
                break;
            default:
                return false;
        }
        filter = layer_filter_object;
        return filter != nullptr;
    }

    static bool total_less(float a, float b) {
        if (a < b) return true;
        if (b < a) return false;
        if (a == b) return false;
        // NaN ordering is irrelevant for finite simulation data; keep a deterministic fallback.
        return bits(a) < bits(b);
    }

    struct QueryHit {
        uint64_t entity = 0;
        Vec3 point;
        Vec3 normal;
        float distance = 0.0f;
    };

    bool raycast_body_internal(Vec3 origin, Vec3 direction, float max_distance, uint32_t raw_layer,
                               QueryHit& out) {
        const float direction_length = length(direction);
        Vec3 unit = direction / direction_length;
        float scaled_x = unit.x * max_distance;
        float scaled_y = unit.y * max_distance;
        float scaled_z = unit.z * max_distance;
        JPH_RVec3 j_origin = jph_r(origin);
        JPH_Vec3 j_direction = {scaled_x, scaled_y, scaled_z};
        JPH_RayCastSettings settings{};
        settings.backFaceModeTriangles = JPH_BackFaceMode_CollideWithBackFaces;
        settings.backFaceModeConvex = JPH_BackFaceMode_IgnoreBackFaces;
        settings.treatConvexAsSolid = true;

        JPH_ObjectLayerFilter* filter = nullptr;
        if (!layer_filter(raw_layer, filter)) return false;

        ray_hits.clear();
        struct RayCollector {
            std::vector<JPH_RayCastResult>* hits;
        } collector{&ray_hits};
        // Use JPH_NarrowPhaseQuery_CastRay3 with an all-hit collector so ties sort deterministically.
        JPH_NarrowPhaseQuery_CastRay3(
            narrow_phase_query(), &j_origin, &j_direction, &settings,
            JPH_CollisionCollectorType_AllHit,
            [](void* context, const JPH_RayCastResult* result) {
                auto* c = static_cast<RayCollector*>(context);
                if (c != nullptr && result != nullptr) c->hits->push_back(*result);
            },
            &collector, nullptr, filter, nullptr, nullptr);
        if (ray_hits.empty()) return false;
        std::sort(ray_hits.begin(), ray_hits.end(),
                  [](const JPH_RayCastResult& left, const JPH_RayCastResult& right) {
                      if (left.fraction != right.fraction) {
                          return total_less(left.fraction, right.fraction);
                      }
                      if (left.bodyID != right.bodyID) return left.bodyID < right.bodyID;
                      return left.subShapeID2 < right.subShapeID2;
                  });
        const JPH_RayCastResult& hit = ray_hits.front();
        uint64_t entity = 0;
        if (!entity_of_body(hit.bodyID, entity)) return false;
        float fraction = hit.fraction;
        out.entity = entity;
        out.point = {origin.x + scaled_x * fraction, origin.y + scaled_y * fraction,
                     origin.z + scaled_z * fraction};
        const double dx = double(scaled_x);
        const double dy = double(scaled_y);
        const double dz = double(scaled_z);
        out.distance =
            static_cast<float>(std::sqrt(dx * dx + dy * dy + dz * dz) * double(fraction));
        const JPH_Body* body = JPH_PhysicsSystem_GetBodyPtr(system, hit.bodyID);
        JPH_Vec3 normal{};
        if (body != nullptr) {
            JPH_RVec3 point = jph_r(out.point);
            JPH_Body_GetWorldSpaceSurfaceNormal(body, hit.subShapeID2, &point, &normal);
        }
        out.normal = scene_vec(normal);
        return true;
    }

    struct ShapeCastCollector {
        bool found = false;
        JPH_ShapeCastResult result{};
    };

    bool shape_cast_internal(const AnchorPhysicsQuery& request, QueryHit& out) {
        Vec3 origin = vec3(request.origin);
        Vec3 direction = vec3(request.direction);
        Quat rotation = quat(request.rotation);
        if (!finite(origin) || !finite(direction) || !finite(rotation)) return false;
        if (!(request.max_distance > 0.0f) || !std::isfinite(request.max_distance)) return false;
        float direction_length = length(direction);
        if (direction_length <= 1.1920929e-7f) return false;
        Vec3 unit = direction / direction_length;
        ShapeKey key{};
        JPH_Shape* shape = query_shape_from_request(request, key);
        if (shape == nullptr) return false;
        JPH_ShapeCastSettings settings{};
        JPH_ShapeCastSettings_Init(&settings);
        JPH_RMat4 transform{};
        JPH_Quat j_rotation = jph(rotation);
        JPH_RVec3 j_origin = jph_r(origin);
        JPH_Mat4_RotationTranslation(&transform, &j_rotation, &j_origin);
        JPH_Vec3 j_direction = jph(unit * request.max_distance);
        JPH_RVec3 base_offset = j_origin;
        ShapeCastCollector collector{};
        JPH_ObjectLayerFilter* filter = nullptr;
        if (!layer_filter(request.layer, filter)) return false;
        JPH_NarrowPhaseQuery_CastShape2(
            narrow_phase_query(), shape, &transform, &j_direction, &settings, &base_offset,
            JPH_CollisionCollectorType_ClosestHit,
            [](void* context, const JPH_ShapeCastResult* result) {
                auto* c = static_cast<ShapeCastCollector*>(context);
                if (c != nullptr && result != nullptr) {
                    if (!c->found) {
                        c->found = true;
                        c->result = *result;
                    }
                }
            },
            &collector, nullptr, filter, nullptr, nullptr);
        if (!collector.found) return false;
        uint64_t entity = 0;
        if (!entity_of_body(collector.result.bodyID2, entity)) return false;
        out.entity = entity;
        out.point = {origin.x + collector.result.contactPointOn2.x,
                     origin.y + collector.result.contactPointOn2.y,
                     origin.z + collector.result.contactPointOn2.z};
        Vec3 axis = scene_vec(collector.result.penetrationAxis);
        float axis_length = length(axis);
        if (axis_length > 0.0f && std::isfinite(axis_length)) {
            out.normal = axis / axis_length * -1.0f;
        } else {
            out.normal = {0.0f, 0.0f, 0.0f};
        }
        const float scaled_x = unit.x * request.max_distance;
        const float scaled_y = unit.y * request.max_distance;
        const float scaled_z = unit.z * request.max_distance;
        const double dx = double(scaled_x);
        const double dy = double(scaled_y);
        const double dz = double(scaled_z);
        out.distance = static_cast<float>(
            std::sqrt(dx * dx + dy * dy + dz * dz) * double(collector.result.fraction));
        return true;
    }

    bool overlap_sphere_into(Vec3 center, float radius, uint32_t raw_layer, bool include_characters,
                             std::vector<uint64_t>& out) {
        if (!finite(center)) return false;
        if (!(radius > 0.0f) || !std::isfinite(radius)) return false;
        ShapeKey sphere_key{};
        sphere_key.kind = ANCHOR_PHYSICS_SHAPE_SPHERE;
        sphere_key.params[0] = bits(radius);
        JPH_Shape* sphere = cached_shape(sphere_key, true);
        if (sphere == nullptr) return false;
        JPH_CollideShapeSettings settings{};
        JPH_CollideShapeSettings_Init(&settings);
        settings.maxSeparationDistance = 0.0f;
        settings.backFaceMode = JPH_BackFaceMode_IgnoreBackFaces;
        JPH_Quat identity = jph(Quat{});
        JPH_RVec3 j_center = jph_r(center);
        JPH_RMat4 transform{};
        JPH_Mat4_RotationTranslation(&transform, &identity, &j_center);
        JPH_Vec3 scale{1.0f, 1.0f, 1.0f};
        JPH_RVec3 base_offset = j_center;
        struct OverlapCollector {
            std::vector<JPH_BodyID>* bodies;
        } collector{&overlap_bodies};
        overlap_bodies.clear();
        JPH_ObjectLayerFilter* filter = nullptr;
        if (!layer_filter(raw_layer, filter)) return false;
        JPH_NarrowPhaseQuery_CollideShape2(
            narrow_phase_query(), sphere, &scale, &transform, &settings, &base_offset,
            JPH_CollisionCollectorType_AllHit,
            [](void* context, const JPH_CollideShapeResult* result) {
                auto* c = static_cast<OverlapCollector*>(context);
                if (c != nullptr && result != nullptr) c->bodies->push_back(result->bodyID2);
            },
            &collector, nullptr, filter, nullptr, nullptr);
        for (JPH_BodyID body : overlap_bodies) {
            uint64_t entity = 0;
            if (entity_of_body(body, entity)) out.push_back(entity);
        }
        if (include_characters &&
            (raw_layer == ANCHOR_PHYSICS_LAYER_ANY || raw_layer == ANCHOR_PHYSICS_LAYER_CHARACTER)) {
            for (const CharacterEntry& entry : characters) {
                Vec3 feet = entry.state.position;
                Vec3 a = {feet.x, feet.y + entry.tuning.radius, feet.z};
                Vec3 b = {feet.x, feet.y + entry.tuning.height - entry.tuning.radius, feet.z};
                Vec3 ab = b - a;
                float length_sq = dot(ab, ab);
                float distance = 0.0f;
                if (length_sq <= 1.1920929e-7f) {
                    Vec3 delta = center - a;
                    distance = length(delta);
                } else {
                    float t = std::clamp(dot(center - a, ab) / length_sq, 0.0f, 1.0f);
                    distance = length(center - (a + ab * t));
                }
                if (distance <= radius + entry.tuning.radius) out.push_back(entry.entity);
            }
        }
        std::sort(out.begin(), out.end(), [](uint64_t left, uint64_t right) {
            if (entity_index(left) != entity_index(right)) {
                return entity_index(left) < entity_index(right);
            }
            return left < right;
        });
        out.erase(std::unique(out.begin(), out.end()), out.end());
        return true;
    }

    Status query_batch(const AnchorPhysicsQuery* requests, uint32_t request_count,
                       AnchorPhysicsHit* out_hits, uint32_t hit_capacity, uint32_t* out_hit_count) {
        uint32_t total = 0;
        auto push = [&](const AnchorPhysicsHit& hit) {
            if (total < hit_capacity) out_hits[total] = hit;
            if (total != UINT32_MAX) total += 1;
        };
        overlap_entities.clear();
        for (uint32_t request_index = 0; request_index < request_count; ++request_index) {
            const AnchorPhysicsQuery& request = requests[request_index];
            if (request.struct_size < sizeof(AnchorPhysicsQuery)) return kInvalid;
            queries += 1;
            switch (request.kind) {
                case ANCHOR_PHYSICS_QUERY_RAYCAST: {
                    Vec3 origin = vec3(request.origin);
                    Vec3 direction = vec3(request.direction);
                    if (!finite(origin) || !finite(direction)) return kInvalid;
                    if (!(request.max_distance > 0.0f) || !std::isfinite(request.max_distance)) {
                        return kInvalid;
                    }
                    float direction_length = length(direction);
                    if (direction_length <= 1.1920929e-7f) return kInvalid;
                    QueryHit hit{};
                    bool found = raycast_body_internal(origin, direction, request.max_distance,
                                                       request.layer, hit);
                    if (request.include_characters != 0 &&
                        (request.layer == ANCHOR_PHYSICS_LAYER_ANY ||
                         request.layer == ANCHOR_PHYSICS_LAYER_CHARACTER)) {
                        Vec3 unit = direction / direction_length;
                        for (const CharacterEntry& entry : characters) {
                            Vec3 feet = entry.state.position;
                            Vec3 a = {feet.x, feet.y + entry.tuning.radius, feet.z};
                            Vec3 b = {feet.x,
                                      feet.y + entry.tuning.height - entry.tuning.radius,
                                      feet.z};
                            Vec3 segment = b - a;
                            float e = dot(segment, segment);
                            float t = 0.0f;
                            float distance_sq = 0.0f;
                            if (e <= 1.1920929e-7f) {
                                t = std::max(dot(a - origin, unit), 0.0f);
                                Vec3 p = origin + unit * t - a;
                                distance_sq = dot(p, p);
                            } else {
                                Vec3 r = origin - a;
                                float c = dot(unit, r);
                                float f = dot(segment, r);
                                float b_dot = dot(unit, segment);
                                float denominator = e - b_dot * b_dot;
                                float u = std::fabs(denominator) > 1.0e-6f
                                              ? std::clamp((f - b_dot * c) / denominator,
                                                           0.0f, 1.0f)
                                              : 0.0f;
                                t = std::max(b_dot * u - c, 0.0f);
                                if (t > 0.0f) {
                                    u = std::clamp((f + b_dot * t) / e, 0.0f, 1.0f);
                                }
                                Vec3 closest = a + segment * u;
                                Vec3 p = origin + unit * t - closest;
                                distance_sq = dot(p, p);
                            }
                            float capsule_radius = entry.tuning.radius;
                            if (distance_sq > capsule_radius * capsule_radius ||
                                t > request.max_distance) {
                                continue;
                            }
                            float half_chord =
                                std::sqrt(capsule_radius * capsule_radius - distance_sq);
                            float entry_distance =
                                std::clamp(t - half_chord, 0.0f, request.max_distance);
                            float u = 0.0f;
                            if (e > 1.1920929e-7f) {
                                u = std::clamp(
                                    dot(origin + unit * entry_distance - a, segment) / e,
                                    0.0f, 1.0f);
                            }
                            Vec3 axis_point = a + segment * u;
                            Vec3 normal = origin + unit * entry_distance - axis_point;
                            float normal_length = length(normal);
                            normal = normal_length <= 1.1920929e-7f
                                         ? unit * -1.0f
                                         : normal / normal_length;
                            if (!found || entry_distance < hit.distance) {
                                hit.entity = entry.entity;
                                hit.point = origin + unit * entry_distance;
                                hit.normal = normal;
                                hit.distance = entry_distance;
                                found = true;
                            }
                        }
                    }
                    if (found) {
                        AnchorPhysicsHit out{};
                        out.struct_size = sizeof(AnchorPhysicsHit);
                        out.request_index = request_index;
                        out.flags = ANCHOR_PHYSICS_HIT_FOUND;
                        out.entity_index = entity_index(hit.entity);
                        out.entity_generation = entity_generation(hit.entity);
                        put3(out.point, hit.point);
                        put3(out.normal, hit.normal);
                        out.distance = hit.distance;
                        push(out);
                    }
                    break;
                }
                case ANCHOR_PHYSICS_QUERY_SHAPE_CAST: {
                    QueryHit hit{};
                    if (shape_cast_internal(request, hit)) {
                        AnchorPhysicsHit out{};
                        out.struct_size = sizeof(AnchorPhysicsHit);
                        out.request_index = request_index;
                        out.flags = ANCHOR_PHYSICS_HIT_FOUND;
                        out.entity_index = entity_index(hit.entity);
                        out.entity_generation = entity_generation(hit.entity);
                        put3(out.point, hit.point);
                        put3(out.normal, hit.normal);
                        out.distance = hit.distance;
                        push(out);
                    }
                    break;
                }
                case ANCHOR_PHYSICS_QUERY_OVERLAP_SPHERE: {
                    Vec3 center = vec3(request.origin);
                    if (!finite(center)) return kInvalid;
                    if (!(request.radius > 0.0f) || !std::isfinite(request.radius)) return kInvalid;
                    overlap_entities.clear();
                    if (!overlap_sphere_into(center, request.radius, request.layer,
                                             request.include_characters != 0,
                                             overlap_entities)) {
                        return kInvalid;
                    }
                    for (uint64_t entity : overlap_entities) {
                        AnchorPhysicsHit out{};
                        out.struct_size = sizeof(AnchorPhysicsHit);
                        out.request_index = request_index;
                        out.flags = ANCHOR_PHYSICS_HIT_FOUND;
                        out.entity_index = entity_index(entity);
                        out.entity_generation = entity_generation(entity);
                        push(out);
                    }
                    break;
                }
                case ANCHOR_PHYSICS_QUERY_LINEAR_VELOCITY: {
                    uint64_t entity = pack_entity(request.entity_index, request.entity_generation);
                    if (!valid_entity(entity)) return kInvalid;
                    bool found = false;
                    Vec3 velocity{};
                    auto body_it = lookup.find(entity);
                    if (body_it != lookup.end()) {
                        const BodyEntry& entry = bodies[body_it->second];
                        if (entry.config.motion == ANCHOR_PHYSICS_MOTION_DYNAMIC) {
                            velocity = body_linear_velocity(entry.body);
                            found = true;
                        }
                    } else {
                        auto character_it = character_lookup.find(entity);
                        if (character_it != character_lookup.end()) {
                            const CharacterEntry& entry = characters[character_it->second];
                            JPH_Vec3 j_velocity{};
                            JPH_CharacterVirtual_GetLinearVelocity(entry.character, &j_velocity);
                            velocity = scene_vec(j_velocity);
                            found = true;
                        }
                    }
                    if (found) {
                        AnchorPhysicsHit out{};
                        out.struct_size = sizeof(AnchorPhysicsHit);
                        out.request_index = request_index;
                        out.flags = ANCHOR_PHYSICS_HIT_FOUND;
                        out.entity_index = entity_index(entity);
                        out.entity_generation = entity_generation(entity);
                        put3(out.velocity, velocity);
                        push(out);
                    }
                    break;
                }
                case ANCHOR_PHYSICS_QUERY_POSE: {
                    uint64_t entity = pack_entity(request.entity_index, request.entity_generation);
                    if (!valid_entity(entity)) return kInvalid;
                    auto body_it = lookup.find(entity);
                    if (body_it != lookup.end()) {
                        const BodyEntry& entry = bodies[body_it->second];
                        AnchorPhysicsHit out{};
                        out.struct_size = sizeof(AnchorPhysicsHit);
                        out.request_index = request_index;
                        out.flags = ANCHOR_PHYSICS_HIT_FOUND;
                        out.entity_index = entity_index(entity);
                        out.entity_generation = entity_generation(entity);
                        Pose pose = body_pose(entry.body);
                        put3(out.position, pose.translation);
                        put4(out.rotation, pose.rotation);
                        put3(out.velocity, body_linear_velocity(entry.body));
                        push(out);
                    } else {
                        auto character_it = character_lookup.find(entity);
                        if (character_it != character_lookup.end()) {
                            const CharacterEntry& entry = characters[character_it->second];
                            AnchorPhysicsHit out{};
                            out.struct_size = sizeof(AnchorPhysicsHit);
                            out.request_index = request_index;
                            out.flags = ANCHOR_PHYSICS_HIT_FOUND |
                                        (entry.state.on_ground ? ANCHOR_PHYSICS_HIT_GROUNDED : 0u);
                            out.entity_index = entity_index(entity);
                            out.entity_generation = entity_generation(entity);
                            put3(out.position, entry.state.position);
                            put4(out.rotation, Quat{});
                            JPH_Vec3 j_velocity{};
                            JPH_CharacterVirtual_GetLinearVelocity(entry.character, &j_velocity);
                            put3(out.velocity, scene_vec(j_velocity));
                            push(out);
                        }
                    }
                    break;
                }
                default:
                    return kInvalid;
            }
        }
        *out_hit_count = total;
        return total > hit_capacity ? ANCHOR_PHYSICS_OVERFLOW : kOk;
    }

    void stats(AnchorPhysicsStats* out) const {
        bool active = false;
        for (const BodyEntry& entry : bodies) {
            if (entry.config.motion == ANCHOR_PHYSICS_MOTION_DYNAMIC) {
                if (JPH_BodyInterface_IsActive(body_interface(), entry.body)) {
                    active = true;
                    break;
                }
            } else if (entry.config.motion == ANCHOR_PHYSICS_MOTION_KINEMATIC) {
                if (!close_enough(entry.target, entry.last_pose)) {
                    active = true;
                    break;
                }
            }
        }
        out->struct_size = sizeof(AnchorPhysicsStats);
        out->bodies = static_cast<uint32_t>(bodies.size());
        out->characters = static_cast<uint32_t>(characters.size());
        out->contacts = static_cast<uint32_t>(contacts.size());
        out->shapes = static_cast<uint32_t>(shapes.size());
        out->active = active ? 1u : 0u;
        out->tick = tick;
        out->queries = queries;
        out->steps = steps;
    }
};

void JPH_API_CALL on_contact_added(void* user_data, const JPH_Body* body1, const JPH_Body* body2,
                                   const JPH_ContactManifold* manifold,
                                   JPH_ContactSettings* settings) {
    (void)manifold;
    Backend* backend = static_cast<Backend*>(user_data);
    if (backend == nullptr || body1 == nullptr || body2 == nullptr) return;
    bool sensor = settings != nullptr && settings->isSensor != 0;
    backend->record_contact(JPH_Body_GetID(body1), JPH_Body_GetID(body2), true, sensor);
}

void JPH_API_CALL on_contact_removed(void* user_data, const JPH_SubShapeIDPair* pair) {
    Backend* backend = static_cast<Backend*>(user_data);
    if (backend == nullptr || pair == nullptr) return;
    backend->record_contact(JPH_SubShapeIDPair_GetBody1ID(pair), JPH_SubShapeIDPair_GetBody2ID(pair),
                            false, false);
}

const JPH_ContactListener_Procs kContactProcs = {
    nullptr,
    on_contact_added,
    nullptr,
    on_contact_removed,
};

void Backend::install_procs() {
    static std::once_flag flag;
    std::call_once(flag, []() {
        JPH_ObjectLayerFilter_SetProcs(&kLayerProcs);
        JPH_ContactListener_SetProcs(&kContactProcs);
    });
}

template <typename Fn>
Status guard(Fn&& fn) {
    try {
        return fn();
    } catch (...) {
        return kError;
    }
}

Backend* backend_of(void* state) {
    if (state == nullptr) return nullptr;
    return static_cast<PluginState*>(state)->backend;
}

Status open_world(void* state, const AnchorPhysicsWorldConfig* config,
                  const AnchorPhysicsCapacity* capacity) {
    return guard([&]() -> Status {
        if (state == nullptr || config == nullptr || capacity == nullptr) return kInvalid;
        if (config->struct_size < sizeof(AnchorPhysicsWorldConfig) ||
            capacity->struct_size < sizeof(AnchorPhysicsCapacity)) {
            return kInvalid;
        }
        PluginState* plugin = static_cast<PluginState*>(state);
        if (plugin->backend != nullptr) return kError;
        Backend* backend = new Backend();
        Status status = backend->initialize(config, capacity);
        if (status != kOk) {
            delete backend;
            return status;
        }
        plugin->backend = backend;
        return kOk;
    });
}

Status reset_world(void* state) {
    return guard([&]() -> Status {
        Backend* backend = backend_of(state);
        if (backend == nullptr) return LAUNCHER_UNAVAILABLE;
        backend->reset_world();
        return kOk;
    });
}

Status close_world(void* state) {
    return guard([&]() -> Status {
        if (state == nullptr) return kInvalid;
        PluginState* plugin = static_cast<PluginState*>(state);
        delete plugin->backend;
        plugin->backend = nullptr;
        return kOk;
    });
}

Status configure(void* state, const AnchorPhysicsSettings* settings) {
    return guard([&]() -> Status {
        if (settings == nullptr || settings->struct_size < sizeof(AnchorPhysicsSettings)) {
            return kInvalid;
        }
        Backend* backend = backend_of(state);
        if (backend == nullptr) return LAUNCHER_UNAVAILABLE;
        return backend->configure(*settings);
    });
}

Status get_stats(void* state, AnchorPhysicsStats* out) {
    return guard([&]() -> Status {
        if (out == nullptr || out->struct_size < sizeof(AnchorPhysicsStats)) return kInvalid;
        Backend* backend = backend_of(state);
        if (backend == nullptr) return LAUNCHER_UNAVAILABLE;
        backend->stats(out);
        return kOk;
    });
}

Status apply_body_delta(void* state, const uint64_t* removals, uint32_t removal_count,
                        const AnchorPhysicsBody* upserts, uint32_t upsert_count) {
    return guard([&]() -> Status {
        if ((removal_count != 0 && removals == nullptr) ||
            (upsert_count != 0 && upserts == nullptr)) {
            return kInvalid;
        }
        Backend* backend = backend_of(state);
        if (backend == nullptr) return LAUNCHER_UNAVAILABLE;
        return backend->apply_body_delta(removals, removal_count, upserts, upsert_count);
    });
}

Status query_batch(void* state, const AnchorPhysicsQuery* requests, uint32_t request_count,
                   AnchorPhysicsHit* out_hits, uint32_t hit_capacity, uint32_t* out_hit_count) {
    return guard([&]() -> Status {
        if (out_hit_count == nullptr || (request_count != 0 && requests == nullptr) ||
            (hit_capacity != 0 && out_hits == nullptr)) {
            return kInvalid;
        }
        Backend* backend = backend_of(state);
        if (backend == nullptr) return LAUNCHER_UNAVAILABLE;
        return backend->query_batch(requests, request_count, out_hits, hit_capacity,
                                    out_hit_count);
    });
}

Status step(void* state, uint64_t tick, const AnchorPhysicsCommand* commands,
            uint32_t command_count, AnchorPhysicsPose* out_poses, uint32_t pose_capacity,
            uint32_t* out_pose_count, AnchorPhysicsContact* out_contacts,
            uint32_t contact_capacity, uint32_t* out_contact_count) {
    return guard([&]() -> Status {
        if (out_pose_count == nullptr || out_contact_count == nullptr ||
            (command_count != 0 && commands == nullptr) ||
            (pose_capacity != 0 && out_poses == nullptr) ||
            (contact_capacity != 0 && out_contacts == nullptr)) {
            return kInvalid;
        }
        Backend* backend = backend_of(state);
        if (backend == nullptr) return LAUNCHER_UNAVAILABLE;
        return backend->step(tick, commands, command_count, out_poses, pose_capacity,
                             out_pose_count, out_contacts, contact_capacity, out_contact_count);
    });
}

AnchorPhysics vtable() {
    AnchorPhysics table{};
    table.struct_size = sizeof(AnchorPhysics);
    table.version = ANCHOR_PHYSICS_ABI_VERSION;
    table.open_world = open_world;
    table.reset_world = reset_world;
    table.close_world = close_world;
    table.configure = configure;
    table.get_stats = get_stats;
    table.apply_body_delta = apply_body_delta;
    table.query_batch = query_batch;
    table.step = step;
    return table;
}

const AnchorPhysics kPhysicsVtable = vtable();

b32 plugin_init(EngineAPI* api, void* state) {
    if (api == nullptr || state == nullptr) return 0;
    if (api->api_version != PLUGIN_API_VERSION ||
        api->struct_size < sizeof(EngineAPI)) {
        return 0;
    }
    PluginState* plugin = static_cast<PluginState*>(state);
    plugin->api = api;
    return api->service_register(api, ANCHOR_PHYSICS, ANCHOR_PHYSICS_ABI_VERSION,
                                 const_cast<AnchorPhysics*>(&kPhysicsVtable));
}

b32 plugin_update(ThreadCtx* ctx, void* state, f32 dt) {
    (void)ctx;
    (void)state;
    (void)dt;
    return 1;
}

void plugin_shutdown(void* state) {
    if (state == nullptr) return;
    PluginState* plugin = static_cast<PluginState*>(state);
    delete plugin->backend;
    plugin->backend = nullptr;
    plugin->api = nullptr;
}

const PluginDesc kDesc = {
    PLUGIN_API_VERSION,
    sizeof(PluginDesc),
    "physics_cpp",
    1,
    sizeof(PluginState),
    {nullptr},
    plugin_init,
    plugin_update,
    plugin_shutdown,
    nullptr,
    nullptr,
};

}  // namespace anchor_physics_cpp

extern "C" PLUGIN_EXPORT PluginDesc* plugin_get_desc_physics_cpp(void) {
    return const_cast<PluginDesc*>(&anchor_physics_cpp::kDesc);
}
