//! Canonical diagnostics state hashes shared by the old host and the launcher runtime.
//!
//! `TickStateHash` is sampled on a fixed-tick boundary: scene content, exported physics state and
//! project diagnostics, with frame-interpolated poses excluded. `FrameStateHash` is sampled on a
//! frame boundary and adds the presented scene transforms, input state and supported Lua state.
//! Any state the implementation cannot represent is encoded with an incomplete marker and listed
//! in `incomplete_reasons`; a report with incomplete reasons is not proof of full coverage.

use scene::{
    AssetId, ComponentId, ComponentSchema, Entity, FieldKind, FieldSchema, FieldValue, Scene, Vec2,
    Vec3, Vec4,
};

use crate::Runtime;

/// Version of the canonical encoding and report shape.
pub const HASH_FORMAT_VERSION: u32 = 1;
const ALGORITHM: &str = "fnv1a64";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashKind {
    TickStateHash,
    FrameStateHash,
}

impl HashKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TickStateHash => "TickStateHash",
            Self::FrameStateHash => "FrameStateHash",
        }
    }

    fn tag(self) -> u8 {
        match self {
            Self::TickStateHash => 1,
            Self::FrameStateHash => 2,
        }
    }
}

/// Structured hash result. `coverage` states the claims this hash makes; any missing claim is in
/// `incomplete_reasons` and makes the report incomplete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HashReport {
    pub format_version: u32,
    pub kind: HashKind,
    pub frame: u64,
    pub tick: u64,
    pub value: u64,
    pub coverage: Vec<String>,
    pub incomplete_reasons: Vec<String>,
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn json_string_array(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|value| json_string(value)).collect();
    format!("[{}]", items.join(","))
}

impl HashReport {
    pub fn is_complete(&self) -> bool {
        self.incomplete_reasons.is_empty()
    }

    pub fn to_json(&self) -> String {
        format!(
            "{{\"format_version\":{},\"kind\":{},\"frame\":{},\"tick\":{},\"value\":{},\"coverage\":{},\"incomplete_reasons\":{}}}",
            self.format_version,
            json_string(self.kind.as_str()),
            self.frame,
            self.tick,
            self.value,
            json_string_array(&self.coverage),
            json_string_array(&self.incomplete_reasons),
        )
    }

    /// One stdout line shared by both hosts and the replay driver.
    pub fn line(&self) -> String {
        format!("runtime hash {}", self.to_json())
    }
}

struct Hasher {
    value: u64,
}

impl Hasher {
    fn new() -> Self {
        Self {
            value: 0xcbf2_9ce4_8422_2325,
        }
    }

    fn absorb(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.value ^= u64::from(*byte);
            self.value = self.value.wrapping_mul(0x100_0000_01b3);
        }
    }

    fn tag(&mut self, tag: u8) {
        self.absorb(&[tag]);
    }

    fn u8(&mut self, value: u8) {
        self.absorb(&[value]);
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn u16(&mut self, value: u16) {
        self.absorb(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.absorb(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.absorb(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.absorb(&value.to_le_bytes());
    }

    fn f32(&mut self, value: f32) {
        self.absorb(&value.to_bits().to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.u64(bytes.len() as u64);
        self.absorb(bytes);
    }

    fn str(&mut self, text: &str) {
        self.bytes(text.as_bytes());
    }

    fn vec2(&mut self, value: Vec2) {
        self.f32(value.x);
        self.f32(value.y);
    }

    fn vec3(&mut self, value: Vec3) {
        self.f32(value.x);
        self.f32(value.y);
        self.f32(value.z);
    }

    fn vec4(&mut self, value: Vec4) {
        self.f32(value.x);
        self.f32(value.y);
        self.f32(value.z);
        self.f32(value.w);
    }

    fn quat(&mut self, value: scene::Quat) {
        self.f32(value.x);
        self.f32(value.y);
        self.f32(value.z);
        self.f32(value.w);
    }

    fn asset_id(&mut self, value: AssetId) {
        self.absorb(&value.0);
    }

    fn entity(&mut self, entity: Entity) {
        self.u64(entity.packed());
    }

    fn field_value(&mut self, value: &FieldValue) {
        match value {
            FieldValue::Bool(inner) => {
                self.tag(1);
                self.bool(*inner);
            }
            FieldValue::I32(inner) => {
                self.tag(2);
                self.i32(*inner);
            }
            FieldValue::U32(inner) => {
                self.tag(3);
                self.u32(*inner);
            }
            FieldValue::F32(inner) => {
                self.tag(4);
                self.f32(*inner);
            }
            FieldValue::Vec2(inner) => {
                self.tag(5);
                self.vec2(*inner);
            }
            FieldValue::Vec3(inner) => {
                self.tag(6);
                self.vec3(*inner);
            }
            FieldValue::Vec4(inner) => {
                self.tag(7);
                self.vec4(*inner);
            }
            FieldValue::Quat(inner) => {
                self.tag(8);
                self.quat(*inner);
            }
            FieldValue::String(inner) => {
                self.tag(9);
                self.str(inner);
            }
            FieldValue::AssetId(inner) => {
                self.tag(10);
                self.asset_id(*inner);
            }
            FieldValue::Entity(inner) => {
                self.tag(11);
                self.entity(*inner);
            }
            FieldValue::Enum(inner) => {
                self.tag(12);
                self.u32(*inner);
            }
            FieldValue::Option(None) => self.tag(13),
            FieldValue::Option(Some(inner)) => {
                self.tag(14);
                self.field_value(inner);
            }
        }
    }
}

fn field_kind_tag(kind: FieldKind) -> u8 {
    match kind {
        FieldKind::Bool => 1,
        FieldKind::I32 => 2,
        FieldKind::U32 => 3,
        FieldKind::F32 => 4,
        FieldKind::Vec2 => 5,
        FieldKind::Vec3 => 6,
        FieldKind::Vec4 => 7,
        FieldKind::Quat => 8,
        FieldKind::String => 9,
        FieldKind::AssetId => 10,
        FieldKind::Entity => 11,
        FieldKind::Enum => 12,
        FieldKind::Nested => 13,
    }
}

fn push_reason(reasons: &mut Vec<String>, reason: String) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

/// True when `Physics::write_back_interpolated` owns this entity's scene transform, so the scene
/// pose is presentation state between ticks rather than fixed-tick simulation state.
fn physics_owns_transform(scene: &Scene, entity: Entity) -> bool {
    if scene
        .get::<scene::Character>(entity)
        .ok()
        .flatten()
        .is_some()
    {
        return true;
    }
    if scene.get::<scene::Collider>(entity).ok().flatten().is_none() {
        return false;
    }
    let motion = scene
        .get::<scene::RigidBody>(entity)
        .ok()
        .flatten()
        .map(|body| body.motion)
        .unwrap_or(scene::MotionType::Dynamic);
    motion == scene::MotionType::Dynamic
}

fn hash_scene(hasher: &mut Hasher, scene: &Scene, include_presented_transforms: bool, reasons: &mut Vec<String>) {
    let mut entities: Vec<Entity> = scene.live_entities().collect();
    entities.sort_unstable_by_key(|entity| entity.packed());
    hasher.u64(entities.len() as u64);
    for entity in entities {
        hasher.entity(entity);
        let local = match scene.local(entity) {
            Ok(local) => local,
            Err(_) => {
                hasher.tag(0);
                push_reason(reasons, format!("scene: transform unreadable for entity {}", entity.packed()));
                scene::Transform::default()
            }
        };
        if include_presented_transforms || !physics_owns_transform(scene, entity) {
            hasher.tag(1);
            hasher.vec3(local.translation);
            hasher.quat(local.rotation);
            hasher.vec3(local.scale);
        } else {
            hasher.tag(2);
        }
        match scene.parent(entity) {
            Ok(Some(parent)) => {
                hasher.tag(1);
                hasher.entity(parent);
            }
            Ok(None) => hasher.tag(0),
            Err(_) => {
                hasher.tag(2);
                push_reason(reasons, format!("scene: parent unreadable for entity {}", entity.packed()));
            }
        }
        let mask = scene.components(entity).unwrap_or(scene::ComponentMask::EMPTY);
        let mut components: Vec<(ComponentId, &'static ComponentSchema)> = Vec::new();
        for id in mask.iter() {
            match Scene::schema(id) {
                Some(schema) => components.push((id, schema)),
                None => {
                    hasher.tag(0);
                    hasher.u32(u32::from(id.raw()));
                    push_reason(reasons, format!("scene: component id {} has no schema", id.raw()));
                }
            }
        }
        components.sort_unstable_by_key(|(_, schema)| schema.name);
        hasher.u64(components.len() as u64);
        for (id, schema) in components {
            hasher.str(schema.name);
            hasher.u16(schema.version);
            let mut fields: Vec<&'static FieldSchema> = schema.fields.iter().collect();
            fields.sort_unstable_by_key(|field| field.name);
            hasher.u64(fields.len() as u64);
            for field in fields {
                hasher.str(field.name);
                hasher.u8(field_kind_tag(field.kind));
                hasher.bool(field.optional);
                match scene.get_field(entity, id, field) {
                    Some(value) => {
                        hasher.tag(1);
                        hasher.field_value(&value);
                    }
                    None if field.optional => {
                        // Variant-dependent optional fields are routinely absent (`collider.radius`
                        // on a box shape); absence is state, not a coverage gap.
                        hasher.tag(0);
                    }
                    None => {
                        hasher.tag(3);
                        push_reason(
                            reasons,
                            format!(
                                "scene: {}.{} is unreadable for entity {}",
                                schema.name,
                                field.name,
                                entity.packed()
                            ),
                        );
                    }
                }
            }
        }
    }
}

fn hash_physics(hasher: &mut Hasher, runtime: &Runtime<impl game::Project>, reasons: &mut Vec<String>, coverage: &mut Vec<String>) {
    let Some(physics) = runtime.physics.as_ref() else {
        hasher.tag(0);
        push_reason(reasons, "physics: no backend".to_string());
        return;
    };
    hasher.tag(1);
    coverage.push(
        "physics: tick, enabled, gravity, bodies (poses, previous, target, dynamic velocity), characters, sorted contacts and queued commands; solver-internal state excluded".to_string(),
    );
    let snapshot = physics.snapshot_state();
    hasher.u64(snapshot.tick);
    hasher.bool(snapshot.enabled);
    for component in snapshot.gravity {
        hasher.f32(component);
    }
    hasher.u64(snapshot.bodies.len() as u64);
    for body in &snapshot.bodies {
        hasher.entity(body.entity);
        hasher.u32(body.motion.kind());
        hasher.vec3(body.last_pose.translation);
        hasher.quat(body.last_pose.rotation);
        hasher.vec3(body.previous_pose.translation);
        hasher.quat(body.previous_pose.rotation);
        hasher.vec3(body.target.translation);
        hasher.quat(body.target.rotation);
        match body.velocity {
            Some(velocity) => {
                hasher.tag(1);
                hasher.vec3(velocity);
            }
            None => {
                hasher.tag(0);
                if body.motion == scene::MotionType::Dynamic {
                    push_reason(
                        reasons,
                        format!("physics: velocity unavailable for entity {}", body.entity.packed()),
                    );
                }
            }
        }
    }
    hasher.u64(snapshot.characters.len() as u64);
    for character in &snapshot.characters {
        hasher.entity(character.entity);
        hasher.vec3(character.position);
        hasher.vec3(character.velocity);
        hasher.vec3(character.previous);
        hasher.bool(character.on_ground);
    }
    hasher.u64(snapshot.contacts.len() as u64);
    for contact in &snapshot.contacts {
        hasher.entity(contact.a);
        hasher.entity(contact.b);
        hasher.bool(contact.began);
        hasher.bool(contact.sensor);
    }
    hasher.u64(snapshot.queued_commands.len() as u64);
    for command in &snapshot.queued_commands {
        match command {
            physics::BodyCommand::Impulse { entity, impulse } => {
                hasher.tag(1);
                hasher.entity(*entity);
                hasher.vec3(*impulse);
            }
            physics::BodyCommand::ImpulseAt {
                entity,
                impulse,
                point,
            } => {
                hasher.tag(2);
                hasher.entity(*entity);
                hasher.vec3(*impulse);
                hasher.vec3(*point);
            }
            physics::BodyCommand::SetLinearVelocity { entity, velocity } => {
                hasher.tag(3);
                hasher.entity(*entity);
                hasher.vec3(*velocity);
            }
            physics::BodyCommand::CharacterVelocity { entity, velocity } => {
                hasher.tag(4);
                hasher.entity(*entity);
                hasher.vec3(*velocity);
            }
        }
    }
}

fn hash_project(
    hasher: &mut Hasher,
    runtime: &Runtime<impl game::Project>,
    phase: game::DiagnosticsPhase,
    reasons: &mut Vec<String>,
    coverage: &mut Vec<String>,
) {
    let ctx = game::DiagnosticsContext {
        phase,
        frame: runtime.frame,
        tick: runtime.physics.as_ref().map_or(0, |physics| physics.tick().0),
        scene: &runtime.scene,
        resources: &runtime.resources,
    };
    let mut bytes = Vec::new();
    match runtime.project.write_diagnostics(&ctx, &mut bytes) {
        Ok(game::StateCoverage::NotApplicable) => {
            hasher.tag(0);
            coverage.push("project: not applicable".to_string());
        }
        Ok(game::StateCoverage::Covered) => {
            hasher.tag(1);
            hasher.bytes(&bytes);
            coverage.push("project: canonical project bytes".to_string());
        }
        Err(reason) => {
            hasher.tag(2);
            hasher.str(reason);
            push_reason(reasons, format!("project: {reason}"));
        }
    }
}

fn hash_lua(
    hasher: &mut Hasher,
    runtime: &Runtime<impl game::Project>,
    reasons: &mut Vec<String>,
    coverage: &mut Vec<String>,
) {
    let mut bytes = Vec::new();
    let diagnostics = runtime.game.write_lua_diagnostics(&mut bytes);
    if diagnostics.active {
        hasher.tag(1);
        hasher.bytes(&bytes);
        coverage.push(
            "lua: global/instance tables sorted by canonical key with cycle handling; resolved spawn tokens; upvalues and non-data values reported incomplete".to_string(),
        );
        for reason in diagnostics.incomplete {
            push_reason(reasons, format!("lua: {reason}"));
        }
    } else {
        hasher.tag(0);
        coverage.push("lua: not applicable (no script host)".to_string());
    }
}

fn hash_frame_state(hasher: &mut Hasher, runtime: &Runtime<impl game::Project>, coverage: &mut Vec<String>) {
    coverage.push(
        "scene: entities sorted by packed handle, transforms, hierarchy and components sorted by key with schema versions and all fields"
            .to_string(),
    );
    hasher.u32(runtime.playback.state as u32);
    hasher.u64(runtime.game.tick());
    hasher.bool(runtime.game.playing());
    let input = &runtime.input;
    hasher.bool(input.focused());
    hasher.bool(input.cursor_inside());
    let cursor = input.cursor();
    hasher.f32(cursor[0]);
    hasher.f32(cursor[1]);
    let delta = input.mouse_delta();
    hasher.f32(delta[0]);
    hasher.f32(delta[1]);
    let scroll = input.scroll();
    hasher.f32(scroll[0]);
    hasher.f32(scroll[1]);
    for key in input::Key::ALL {
        let bits = u8::from(input.key(key))
            | (u8::from(input.key_pressed(key)) << 1)
            | (u8::from(input.key_released(key)) << 2);
        hasher.u8(bits);
    }
    for button in input::MouseButton::ALL {
        let bits = u8::from(input.mouse_button(button))
            | (u8::from(input.mouse_button_pressed(button)) << 1)
            | (u8::from(input.mouse_button_released(button)) << 2);
        hasher.u8(bits);
    }
    coverage.push("frame: playback state, script tick, input state".to_string());
}

fn compute<P: game::Project>(runtime: &Runtime<P>, kind: HashKind) -> HashReport {
    let mut hasher = Hasher::new();
    hasher.u32(HASH_FORMAT_VERSION);
    hasher.tag(kind.tag());
    hasher.str(ALGORITHM);
    let mut reasons = Vec::new();
    let mut coverage = Vec::new();
    let frame = runtime.frame;
    let tick = runtime.physics.as_ref().map_or(0, |physics| physics.tick().0);
    let phase = match kind {
        HashKind::TickStateHash => game::DiagnosticsPhase::Tick,
        HashKind::FrameStateHash => game::DiagnosticsPhase::Frame,
    };
    if kind == HashKind::FrameStateHash {
        coverage.push("algorithm: fnv1a64 over canonical little-endian encoding".to_string());
        hash_frame_state(&mut hasher, runtime, &mut coverage);
        coverage.push("scene: presented local transforms included for every entity".to_string());
    } else {
        coverage.push("algorithm: fnv1a64 over canonical little-endian encoding".to_string());
        coverage.push("scene: local transforms of physics-owned dynamic bodies and characters excluded; exported physics poses carry them".to_string());
        coverage.push("lua/frame phases excluded from the fixed-tick contract".to_string());
    }
    hasher.tag(1);
    hash_scene(
        &mut hasher,
        &runtime.scene,
        kind == HashKind::FrameStateHash,
        &mut reasons,
    );
    hasher.tag(2);
    hash_physics(&mut hasher, runtime, &mut reasons, &mut coverage);
    hasher.tag(3);
    hash_project(&mut hasher, runtime, phase, &mut reasons, &mut coverage);
    if kind == HashKind::FrameStateHash {
        hasher.tag(4);
        hash_lua(&mut hasher, runtime, &mut reasons, &mut coverage);
    }
    reasons.sort();
    reasons.dedup();
    HashReport {
        format_version: HASH_FORMAT_VERSION,
        kind,
        frame,
        tick,
        value: hasher.value,
        coverage,
        incomplete_reasons: reasons,
    }
}

/// Fixed-tick boundary hash. Call after a tick has been simulated, before interpolated write-back.
pub fn tick_state_hash<P: game::Project>(runtime: &Runtime<P>) -> HashReport {
    compute(runtime, HashKind::TickStateHash)
}

/// Frame boundary hash. Call after `post_physics`; includes presented transforms and Lua state.
pub fn frame_state_hash<P: game::Project>(runtime: &Runtime<P>) -> HashReport {
    compute(runtime, HashKind::FrameStateHash)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::{PlaybackState, Runtime};
    use game::{Project, StateCoverage};
    use scene::{Collider, Entity, RigidBody, Vec3};

    use super::*;

    #[derive(Clone, Debug, PartialEq, scene::Component)]
    #[component(name = "diag_health")]
    struct Health {
        value: i32,
    }

    struct PlainProject;

    impl Project for PlainProject {
        fn register_components(&self, registry: &mut scene::Registry) {
            let _ = registry.register::<Health>();
        }

        fn write_diagnostics(
            &self,
            _ctx: &game::DiagnosticsContext<'_>,
            _out: &mut Vec<u8>,
        ) -> Result<StateCoverage, &'static str> {
            Ok(StateCoverage::NotApplicable)
        }
    }

    struct MissingHookProject;

    impl Project for MissingHookProject {
        fn register_components(&self, registry: &mut scene::Registry) {
            let _ = registry.register::<Health>();
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Counter(u32);

    struct ResourceProject;

    impl Project for ResourceProject {
        fn register_components(&self, registry: &mut scene::Registry) {
            let _ = registry.register::<Health>();
        }

        fn write_diagnostics(
            &self,
            ctx: &game::DiagnosticsContext<'_>,
            out: &mut Vec<u8>,
        ) -> Result<StateCoverage, &'static str> {
            let value = ctx.resources.get::<Counter>().copied().unwrap_or(Counter(0));
            out.extend_from_slice(&value.0.to_le_bytes());
            Ok(StateCoverage::Covered)
        }
    }

    fn playing_runtime<P: Project>(project: P) -> Runtime<P> {
        let mut runtime = Runtime::in_process(project, true).unwrap();
        runtime.init_project().unwrap();
        if let Some(message) =
            runtime.set_playback(PlaybackState::Playing, game::Capture::default())
        {
            panic!("failed to start playback: {message}");
        }
        runtime
    }

    fn temp_project(name: &str, counter_start: u32, capture_closure: bool) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "anchor-diag-{name}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(
            root.join("project.ron"),
            r#"(version: 1, name: "diag", start_scene: "scenes/main.ron",
                scripts: "scripts", assets: "assets",
                rust: (package: "", bin: ""),
                game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
                editor: "editor.ron", engine: "engine.ron")"#,
        )
        .unwrap();
        fs::write(
            root.join("scenes/main.ron"),
            r#"(guid: "00000000-0000-4000-8000-0000000007a1",
                nodes: [
                    (id: 0, name: Some("Counter"),
                     transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
                     script: Some((module: "counter.luau"))),
                ])"#,
        )
        .unwrap();
        let closure = if capture_closure {
            "  self.closure = function() return captured end\n"
        } else {
            ""
        };
        let capture_local = if capture_closure {
            "  local captured = self.count\n"
        } else {
            ""
        };
        fs::write(
            root.join("scripts/counter.luau"),
            format!(
                "local Counter = {{}}\nfunction Counter.start(world, self, me)\n{capture_local}  self.count = {counter_start}\n{closure}end\nfunction Counter.update(world, self, dt, me)\n  self.count = self.count + 1\nend\nreturn Counter\n"
            ),
        )
        .unwrap();
        root
    }

    fn run_one_frame(root: &Path) -> HashReport {
        let mut runtime = Runtime::in_process(game::Empty, true).unwrap();
        runtime.init_project().unwrap();
        runtime.open_project_file(root).unwrap();
        if let Some(message) =
            runtime.set_playback(PlaybackState::Playing, game::Capture::default())
        {
            panic!("failed to start playback: {message}");
        }
        let _ = runtime.simulate_frame(crate::TICK_INTERVAL_NS, game::Capture::default());
        runtime.end_input_frame();
        frame_state_hash(&runtime)
    }

    #[test]
    fn changing_a_custom_component_changes_both_hashes() {
        let mut runtime = playing_runtime(PlainProject);
        let entity = runtime.scene.spawn();
        runtime.scene.insert(entity, Health { value: 10 }).unwrap();
        runtime
            .scene
            .set_local_position(entity, Vec3::new(1.0, 2.0, 3.0))
            .unwrap();
        runtime.scene.update();

        let tick_a = tick_state_hash(&runtime);
        let frame_a = frame_state_hash(&runtime);
        assert!(tick_a.is_complete(), "{:?}", tick_a.incomplete_reasons);
        assert!(frame_a.is_complete(), "{:?}", frame_a.incomplete_reasons);

        runtime.scene.insert(entity, Health { value: 11 }).unwrap();
        runtime.scene.update();
        let tick_b = tick_state_hash(&runtime);
        let frame_b = frame_state_hash(&runtime);
        assert_ne!(tick_a.value, tick_b.value);
        assert_ne!(frame_a.value, frame_b.value);
    }

    #[test]
    fn changing_a_project_resource_changes_both_hashes() {
        let mut runtime = Runtime::in_process(ResourceProject, true).unwrap();
        runtime.init_project().unwrap();
        runtime.resources.insert(Counter(1));
        if let Some(message) =
            runtime.set_playback(PlaybackState::Playing, game::Capture::default())
        {
            panic!("failed to start playback: {message}");
        }
        let tick_a = tick_state_hash(&runtime);
        let frame_a = frame_state_hash(&runtime);
        assert!(tick_a.is_complete(), "{:?}", tick_a.incomplete_reasons);
        assert!(
            frame_a
                .coverage
                .iter()
                .any(|line| line.contains("canonical project bytes")),
            "{:?}",
            frame_a.coverage
        );
        runtime.resources.get_mut::<Counter>().unwrap().0 = 2;
        let tick_b = tick_state_hash(&runtime);
        let frame_b = frame_state_hash(&runtime);
        assert_ne!(tick_a.value, tick_b.value);
        assert_ne!(frame_a.value, frame_b.value);
    }

    fn first_tick_with_velocity(velocity: Vec3) -> (Entity, HashReport) {
        let mut runtime = Runtime::in_process(PlainProject, true).unwrap();
        runtime.init_project().unwrap();
        let entity = runtime.scene.spawn();
        runtime.scene.insert(entity, Collider::default()).unwrap();
        runtime.scene.insert(entity, RigidBody::default()).unwrap();
        runtime
            .scene
            .set_local_position(entity, Vec3::new(0.0, 10.0, 0.0))
            .unwrap();
        runtime.scene.update();
        if let Some(message) =
            runtime.set_playback(PlaybackState::Playing, game::Capture::default())
        {
            panic!("failed to start playback: {message}");
        }
        runtime
            .physics
            .as_mut()
            .unwrap()
            .queue_body_commands(&[physics::BodyCommand::SetLinearVelocity { entity, velocity }]);
        let mut report = None;
        let _ = runtime.simulate_frame_limited(
            crate::TICK_INTERVAL_NS,
            game::Capture::default(),
            Some(1),
            |rt, _| {
                report = Some(tick_state_hash(rt));
            },
        );
        runtime.end_input_frame();
        (entity, report.expect("one tick ran"))
    }

    #[test]
    fn changing_physics_velocity_changes_the_tick_hash() {
        let (_entity, left) = first_tick_with_velocity(Vec3::new(1.0, 0.0, 0.0));
        let (_entity, right) = first_tick_with_velocity(Vec3::new(9.0, 0.0, 0.0));
        assert!(left.is_complete(), "{:?}", left.incomplete_reasons);
        assert!(right.is_complete(), "{:?}", right.incomplete_reasons);
        assert_ne!(left.value, right.value);
    }

    #[test]
    fn changing_lua_self_changes_the_frame_hash() {
        let left_root = temp_project("lua-left", 1, false);
        let right_root = temp_project("lua-right", 2, false);
        let left = run_one_frame(&left_root);
        let right = run_one_frame(&right_root);
        assert!(left.is_complete(), "{:?}", left.incomplete_reasons);
        assert!(right.is_complete(), "{:?}", right.incomplete_reasons);
        assert_ne!(left.value, right.value);
        let _ = fs::remove_dir_all(&left_root);
        let _ = fs::remove_dir_all(&right_root);
    }

    #[test]
    fn unsupported_project_state_reports_incomplete() {
        let runtime = playing_runtime(MissingHookProject);
        let tick = tick_state_hash(&runtime);
        let frame = frame_state_hash(&runtime);
        assert!(!tick.is_complete());
        assert!(!frame.is_complete());
        assert!(
            frame
                .incomplete_reasons
                .iter()
                .any(|reason| reason.starts_with("project:")),
            "{:?}",
            frame.incomplete_reasons
        );
        assert!(!frame.line().is_empty());
    }

    #[test]
    fn unsupported_lua_values_report_incomplete() {
        let root = temp_project("lua-incomplete", 1, true);
        let report = run_one_frame(&root);
        assert!(!report.is_complete());
        assert!(
            report
                .incomplete_reasons
                .iter()
                .any(|reason| reason.contains("lua function with upvalues")),
            "{:?}",
            report.incomplete_reasons
        );
        let _ = fs::remove_dir_all(&root);
    }
}
