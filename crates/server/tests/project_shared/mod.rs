//! Representative `project-shared` combat fixture for server integration tests.
//!
//! This is deliberately test-only: `project-shared` is a consumer crate outside the engine. It
//! shows the intended wiring of a project's shared Rust simulation: project components and
//! schedules, a tick system that publishes hitboxes/occluders into `LagHistory`, and an action
//! system that validates cooldowns, range, lag-compensated hits and interaction events. It does
//! not expose anything to Lua.

use physics::Physics;
use scene::{Character, Collider, Entity, Vec3};
use sim::{
    ActionClock, BaseCommand, HitShape, Hitbox, HitscanRequest, LagCompMode, LagHistory, NetState,
    Schedule, ShotOutcome, Simulation, TickContext, TickInput, TickPhase,
};

pub const BUTTON_FIRE: u32 = 1 << 0;
pub const BUTTON_INTERACT: u32 = 1 << 1;

pub const ZONE_HEAD: u16 = 0;
pub const ZONE_BODY: u16 = 1;
pub const ACTION_FIRE: u16 = 0;
pub const ACTION_INTERACT: u16 = 1;
pub const INTERACT_COOLDOWN_TICKS: u32 = 4;
pub const INTERACT_RANGE: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, scene::Component)]
#[component(name = "combat_health", default = true)]
pub struct Health {
    pub current: f32,
    pub max: f32,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            current: 100.0,
            max: 100.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, scene::Component)]
#[component(name = "combat_weapon", default = true)]
pub struct Weapon {
    pub damage: f32,
    pub range: f32,
    pub cooldown_ticks: u32,
    pub rewind_ticks: u32,
}

impl Default for Weapon {
    fn default() -> Self {
        Self {
            damage: 25.0,
            range: 64.0,
            cooldown_ticks: 8,
            rewind_ticks: 13,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, scene::Component)]
#[component(name = "combat_door", default = true)]
pub struct Door {
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CombatEvent {
    Damage {
        tick: u64,
        shooter: sim::NetId,
        target: sim::NetId,
        damage: f32,
        zone: u16,
        point: Vec3,
    },
    Death {
        tick: u64,
        target: sim::NetId,
    },
    Effect {
        tick: u64,
        kind: u16,
        point: Vec3,
    },
    DoorToggled {
        tick: u64,
        door: sim::NetId,
        open: bool,
    },
}

pub const EFFECT_HIT: u16 = 1;
pub const EFFECT_INTERACT: u16 = 2;

pub struct CombatEvents {
    events: Vec<CombatEvent>,
}

impl Default for CombatEvents {
    fn default() -> Self {
        Self {
            events: Vec::with_capacity(64),
        }
    }
}

impl CombatEvents {
    pub fn take(&mut self) -> Vec<CombatEvent> {
        std::mem::take(&mut self.events)
    }

    fn push(&mut self, event: CombatEvent) {
        if self.events.len() < 256 {
            self.events.push(event);
        }
    }
}

struct Scratch {
    ids: Vec<(sim::NetId, Entity)>,
    commands: Vec<(sim::NetId, BaseCommand)>,
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            ids: Vec::with_capacity(256),
            commands: Vec::with_capacity(64),
        }
    }
}

pub struct ProjectShared;

impl Simulation for ProjectShared {
    type Command = BaseCommand;

    fn register_components(&self, registry: &mut scene::Registry) {
        let _ = registry.register::<Health>();
        let _ = registry.register::<Weapon>();
        let _ = registry.register::<Door>();
    }

    fn build_schedule(&self) -> Schedule {
        Schedule::new()
            .add_predicted_tick_in(TickPhase::Movement, sim::movement_system)
            .add_tick_in(TickPhase::Actions, capture_lag_frame)
            .add_tick_in(TickPhase::Actions, combat_actions)
    }
}

pub fn register_project() {
    scene::with_registry_mut(|registry| {
        let _ = registry.register::<Health>();
        let _ = registry.register::<Weapon>();
        let _ = registry.register::<Door>();
    });
}

pub fn prepare_resources<S: Simulation>(world: &mut sim::SimWorld<S>) {
    world.resources_mut().insert(ActionClock::new());
    world.resources_mut().insert(CombatEvents::default());
    world.resources_mut().insert(Scratch::default());
}

/// Publishes current tick hitboxes and dynamic door occluders into the authoritative lag history.
pub fn capture_lag_frame(ctx: &mut TickContext<'_>) {
    let mut ids = ctx
        .resources
        .get_mut::<Scratch>()
        .map(|scratch| std::mem::take(&mut scratch.ids))
        .unwrap_or_default();
    ids.clear();
    if let Some(state) = ctx.resources.get::<NetState>() {
        ids.extend(state.ids().iter());
    }
    let history = match ctx.resources.get_mut::<LagHistory>() {
        Some(history) => history,
        None => return,
    };
    for (net_id, entity) in ids.iter().copied() {
        let alive = ctx
            .scene
            .get::<Health>(entity)
            .ok()
            .flatten()
            .is_none_or(|health| health.current > 0.0);
        if alive {
            if let Some(character) = ctx.scene.get::<Character>(entity).ok().flatten().copied() {
                if let Some(pose) = ctx.physics.character_pose(entity) {
                    let feet = pose.position;
                    let radius = character.radius.max(0.05);
                    let height = character.height.max(radius * 2.0);
                    let head_radius = (radius * 0.85).min(height * 0.25).max(0.05);
                    let body_height = (height - head_radius * 2.0).max(radius * 2.0);
                    let half_height = ((body_height * 0.5) - radius).max(0.01);
                    let body = Hitbox {
                        zone: ZONE_BODY,
                        multiplier: 1.0,
                        shape: HitShape::Capsule {
                            half_height,
                            radius,
                        },
                        position: feet + Vec3::Y * (body_height * 0.5),
                        rotation: scene::Quat::IDENTITY,
                    };
                    let _ = history.push_target(sim::NetId(net_id.raw()), body);
                    let head = Hitbox {
                        zone: ZONE_HEAD,
                        multiplier: 2.0,
                        shape: HitShape::Sphere {
                            radius: head_radius,
                        },
                        position: feet + Vec3::Y * (height - head_radius),
                        rotation: scene::Quat::IDENTITY,
                    };
                    let _ = history.push_target(sim::NetId(net_id.raw()), head);
                }
            }
        }
        let is_door = ctx.scene.get::<Door>(entity).ok().flatten().is_some();
        if !is_door {
            continue;
        }
        let Some(collider) = ctx.scene.get::<Collider>(entity).ok().flatten().copied() else {
            continue;
        };
        let Some(world_matrix) = entity_world(ctx.physics, entity) else {
            continue;
        };
        let (scale, rotation, translation) = world_matrix.to_scale_rotation_translation();
        let Some(shape) = HitShape::from_collider(&collider.shape, scale) else {
            continue;
        };
        let position = translation + rotation * (collider.offset * scale);
        let orientation = rotation * collider.rotation;
        let _ = history.push_occluder(sim::NetId(net_id.raw()), shape, position, orientation);
    }
    if let Some(scratch) = ctx.resources.get_mut::<Scratch>() {
        scratch.ids = ids;
    }
}

fn entity_world(physics: &Physics, entity: Entity) -> Option<scene::Mat4> {
    physics.entity_world(entity)
}

/// Processes fire and interact commands. Cooldowns, range, occlusion and lag compensation are
/// server-authoritative; hits mutate replicated health and publish presentation events.
pub fn combat_actions(ctx: &mut TickContext<'_>) {
    if !ctx.resources.contains::<ActionClock>() {
        ctx.resources.insert(ActionClock::new());
    }
    if !ctx.resources.contains::<CombatEvents>() {
        ctx.resources.insert(CombatEvents::default());
    }
    let mut commands = ctx
        .resources
        .get_mut::<Scratch>()
        .map(|scratch| std::mem::take(&mut scratch.commands))
        .unwrap_or_default();
    commands.clear();
    if let Some(input) = ctx.resources.get::<TickInput<BaseCommand>>() {
        commands.extend(input.iter().map(|(id, command)| (id, *command)));
    }

    for (actor, command) in commands.iter().copied() {
        let Some(actor_entity) = ctx
            .resources
            .get::<NetState>()
            .and_then(|state| state.entity(actor))
        else {
            continue;
        };
        let alive = ctx
            .scene
            .get::<Health>(actor_entity)
            .ok()
            .flatten()
            .is_none_or(|health| health.current > 0.0);
        if !alive {
            continue;
        }
        let Some(character) = ctx
            .scene
            .get::<Character>(actor_entity)
            .ok()
            .flatten()
            .copied()
        else {
            continue;
        };
        let Some(weapon) = ctx
            .scene
            .get::<Weapon>(actor_entity)
            .ok()
            .flatten()
            .copied()
        else {
            continue;
        };
        let Some(pose) = ctx.physics.character_pose(actor_entity) else {
            continue;
        };
        let eye = pose.position + Vec3::Y * (character.height - 0.12);
        let direction = command.look_direction();

        if command.buttons & BUTTON_FIRE != 0 {
            let can_fire = ctx.resources.get_mut::<ActionClock>().is_some_and(|clock| {
                clock.try_start(actor, ACTION_FIRE, ctx.tick.0, weapon.cooldown_ticks)
            });
            if can_fire {
                let request = HitscanRequest {
                    shooter: Some(actor),
                    origin: eye,
                    direction,
                    max_distance: weapon.range,
                    view_time: command.view_time,
                    lag_comp: LagCompMode::TargetRewind {
                        max_ticks: weapon.rewind_ticks,
                    },
                };
                let outcome = ctx
                    .resources
                    .get_mut::<LagHistory>()
                    .map(|history| history.resolve_hitscan(&request, ctx.physics))
                    .unwrap_or(ShotOutcome::Miss);
                if let ShotOutcome::Hit(hit) = outcome {
                    let target_entity = ctx
                        .resources
                        .get::<NetState>()
                        .and_then(|state| state.entity(hit.target));
                    if let Some(target_entity) = target_entity {
                        let damage = weapon.damage * hit.multiplier;
                        let died = if let Ok(Some(mut health)) =
                            ctx.scene.get_mut::<Health>(target_entity)
                        {
                            health.current = (health.current - damage).max(0.0);
                            health.current <= 0.0
                        } else {
                            false
                        };
                        if let Some(events) = ctx.resources.get_mut::<CombatEvents>() {
                            events.push(CombatEvent::Damage {
                                tick: ctx.tick.0,
                                shooter: actor,
                                target: hit.target,
                                damage,
                                zone: hit.zone,
                                point: hit.point,
                            });
                            events.push(CombatEvent::Effect {
                                tick: ctx.tick.0,
                                kind: EFFECT_HIT,
                                point: hit.point,
                            });
                            if died {
                                events.push(CombatEvent::Death {
                                    tick: ctx.tick.0,
                                    target: hit.target,
                                });
                            }
                        }
                    }
                }
            }
        }

        if command.pressed & BUTTON_INTERACT != 0 {
            let can_use = ctx.resources.get_mut::<ActionClock>().is_some_and(|clock| {
                clock.try_start(actor, ACTION_INTERACT, ctx.tick.0, INTERACT_COOLDOWN_TICKS)
            });
            if !can_use {
                continue;
            }
            let hit = ctx
                .physics
                .raycast(eye, direction, INTERACT_RANGE, None)
                .ok()
                .flatten();
            let Some(hit) = hit else {
                continue;
            };
            let Some(door_id) = ctx
                .resources
                .get::<NetState>()
                .and_then(|state| state.net_id(hit.entity))
            else {
                continue;
            };
            let toggled = if let Ok(Some(mut door)) = ctx.scene.get_mut::<Door>(hit.entity) {
                door.open = !door.open;
                Some(door.open)
            } else {
                None
            };
            if let Some(open) = toggled {
                if let Some(events) = ctx.resources.get_mut::<CombatEvents>() {
                    events.push(CombatEvent::DoorToggled {
                        tick: ctx.tick.0,
                        door: door_id,
                        open,
                    });
                    events.push(CombatEvent::Effect {
                        tick: ctx.tick.0,
                        kind: EFFECT_INTERACT,
                        point: hit.point,
                    });
                }
            }
        }
    }

    if let Some(scratch) = ctx.resources.get_mut::<Scratch>() {
        scratch.commands = commands;
    }
}
