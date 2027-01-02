mod project_shared;

use physics::PhysicsSettings;
use scene::{Character, Collider, ColliderShape, Entity, RigidBody, Scene, Vec3};
use sim::{BaseCommand, LagConfig, NetId, SimWorld, TickInput, ViewTime};
use project_shared::{
    BUTTON_FIRE, BUTTON_INTERACT, CombatEvent, Door, Health, ProjectShared, Weapon, ZONE_BODY,
    ZONE_HEAD, prepare_resources,
};

fn settings() -> PhysicsSettings {
    PhysicsSettings {
        worker_threads: 1,
        ..PhysicsSettings::default()
    }
}

fn add_floor(scene: &mut Scene) -> Entity {
    let floor = scene.spawn();
    scene
        .set_local_position(floor, Vec3::new(0.0, -0.5, 0.0))
        .unwrap();
    scene
        .insert(
            floor,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(100.0, 0.5, 100.0),
                },
                layer: scene::CollisionLayer::World,
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(
            floor,
            RigidBody {
                motion: scene::MotionType::Static,
                ..RigidBody::default()
            },
        )
        .unwrap();
    floor
}

fn add_wall(scene: &mut Scene, position: Vec3, half_extent: Vec3) -> Entity {
    let wall = scene.spawn();
    scene.set_local_position(wall, position).unwrap();
    scene
        .insert(
            wall,
            Collider {
                shape: ColliderShape::Box { half_extent },
                layer: scene::CollisionLayer::World,
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(
            wall,
            RigidBody {
                motion: scene::MotionType::Static,
                ..RigidBody::default()
            },
        )
        .unwrap();
    wall
}

fn add_player(scene: &mut Scene, position: Vec3, weapon: Weapon) -> Entity {
    let player = scene.spawn();
    scene.set_local_position(player, position).unwrap();
    scene.insert(player, Character::default()).unwrap();
    scene.insert(player, Health::default()).unwrap();
    scene.insert(player, weapon).unwrap();
    player
}

fn add_door(scene: &mut Scene, position: Vec3) -> Entity {
    let door = scene.spawn();
    scene.set_local_position(door, position).unwrap();
    scene.insert(door, Door::default()).unwrap();
    scene
        .insert(
            door,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(0.25, 2.0, 0.1),
                },
                layer: scene::CollisionLayer::Prop,
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(
            door,
            RigidBody {
                motion: scene::MotionType::Kinematic,
                ..RigidBody::default()
            },
        )
        .unwrap();
    door
}

struct Arena {
    world: SimWorld<ProjectShared>,
    shooter: Entity,
    target: Entity,
    door: Option<Entity>,
}

impl Arena {
    fn new(weapon: Weapon, cover_guard: bool) -> Self {
        let mut world = SimWorld::new(ProjectShared, &settings()).unwrap();
        project_shared::register_project();
        add_floor(world.scene_mut());
        let shooter = add_player(world.scene_mut(), Vec3::new(0.0, 0.05, 0.0), weapon);
        let target = add_player(
            world.scene_mut(),
            Vec3::new(0.0, 0.05, -4.0),
            Weapon::default(),
        );
        world.insert_net_id(NetId(1), shooter);
        world.insert_net_id(NetId(2), target);
        let mut lag = LagConfig::default();
        lag.cover_guard = cover_guard;
        world.configure_lag(lag);
        prepare_resources(&mut world);
        world.sync();
        Self {
            world,
            shooter,
            target,
            door: None,
        }
    }

    fn with_door(mut self) -> Self {
        let door = add_door(self.world.scene_mut(), Vec3::new(3.0, 1.0, -2.0));
        self.world.insert_net_id(NetId(3), door);
        self.world.sync();
        self.door = Some(door);
        self
    }

    fn step_idle(&mut self) -> u64 {
        self.world
            .resources_mut()
            .get_or_insert_with(TickInput::<BaseCommand>::new)
            .clear();
        let tick = self.world.step().unwrap().0;
        tick
    }

    fn step_command(&mut self, actor: NetId, command: BaseCommand) -> u64 {
        let input = self
            .world
            .resources_mut()
            .get_or_insert_with(TickInput::new);
        input.clear();
        input.set(actor, command);
        self.world.step().unwrap().0
    }

    fn health(&self, entity: Entity) -> f32 {
        self.world
            .scene()
            .get::<Health>(entity)
            .unwrap()
            .unwrap()
            .current
    }

    fn events(&mut self) -> Vec<CombatEvent> {
        self.world
            .resources_mut()
            .get_mut::<project_shared::CombatEvents>()
            .unwrap()
            .take()
    }
}

fn fire_command(pitch: i16, view_time: ViewTime) -> BaseCommand {
    BaseCommand {
        buttons: BUTTON_FIRE,
        pressed: BUTTON_FIRE,
        pitch,
        view_time,
        interp_delay: 2,
        ..BaseCommand::default()
    }
}

fn pitch_toward(dy: f32, distance: f32) -> i16 {
    let angle = (dy / distance).atan();
    ((angle / std::f32::consts::FRAC_PI_2) * 16384.0).round() as i16
}

#[test]
fn moving_target_is_hit_at_view_time_not_current_pose() {
    let mut arena = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            ..Weapon::default()
        },
        true,
    );
    // Establish history with the target at its old pose for ticks 0..=2.
    for _ in 0..3 {
        arena.step_idle();
    }
    // Teleport the target sideways at tick 3.
    arena
        .world
        .scene_mut()
        .set_local_position(arena.target, Vec3::new(3.0, 0.05, -4.0))
        .unwrap();
    arena.world.sync();
    arena.step_idle();

    // At tick 4, look at the target's pose from tick 2. The current pose is out of the ray.
    let hit_tick = arena.step_command(NetId(1), fire_command(0, ViewTime::new(2, 0)));
    assert_eq!(hit_tick, 4);
    assert_eq!(arena.health(arena.target), 50.0, "head zone multiplier 2");
    let events = arena.events();
    assert!(events.iter().any(|event| matches!(
        event,
        CombatEvent::Damage {
            target,
            zone,
            damage,
            ..
        } if *target == NetId(2) && *zone == ZONE_HEAD && (*damage - 50.0).abs() < 0.01
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, CombatEvent::Effect { .. }))
    );

    // The same ray with the current view time misses the moved target.
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(4, 0)));
    assert_eq!(
        arena.health(arena.target),
        50.0,
        "current pose must not be hit"
    );
    assert!(
        arena
            .events()
            .iter()
            .all(|event| !matches!(event, CombatEvent::Damage { .. }))
    );

    let history = arena.world.lag_history().unwrap();
    assert_eq!(history.metrics().hits, 1);
    assert!(history.metrics().max_rewind_used_ticks >= 2);
}

#[test]
fn fixed_point_fraction_interpolates_between_ticks() {
    let mut arena = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            range: 64.0,
            ..Weapon::default()
        },
        true,
    );
    arena.step_idle(); // tick 0: target x = 0
    arena
        .world
        .scene_mut()
        .set_local_position(arena.target, Vec3::new(4.0, 0.05, -4.0))
        .unwrap();
    arena.world.sync();
    arena.step_idle(); // tick 1: target x = 4
    arena
        .world
        .scene_mut()
        .set_local_position(arena.target, Vec3::new(4.0, 0.05, -4.0))
        .unwrap();
    arena.world.sync();

    // Place the shooter at x = 2 so a -Z ray hits the midpoint between tick 0 and tick 1.
    arena
        .world
        .scene_mut()
        .set_local_position(arena.shooter, Vec3::new(2.0, 0.05, 0.0))
        .unwrap();
    arena.world.sync();
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(0, 0x8000)));
    assert_eq!(
        arena.health(arena.target),
        50.0,
        "interpolated hitbox at x = 2 must be hit"
    );
}

#[test]
fn head_and_body_zones_apply_different_multipliers() {
    let mut arena = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            ..Weapon::default()
        },
        true,
    );
    let pitch = pitch_toward(0.9 - 1.68, 4.0);
    arena.step_command(NetId(1), fire_command(pitch, ViewTime::new(0, 0)));
    assert_eq!(arena.health(arena.target), 75.0, "body zone multiplier 1");
    let events = arena.events();
    assert!(events.iter().any(|event| matches!(
        event,
        CombatEvent::Damage { zone, .. } if *zone == ZONE_BODY
    )));
}

#[test]
fn static_wall_blocks_shot_even_when_target_ray_is_clear_in_history() {
    let mut arena = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            ..Weapon::default()
        },
        false,
    );
    arena.step_idle();
    add_wall(
        arena.world.scene_mut(),
        Vec3::new(0.0, 1.0, -2.0),
        Vec3::new(2.0, 2.0, 0.1),
    );
    arena.world.sync();
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(0, 0)));
    assert_eq!(arena.health(arena.target), 100.0);
    let events = arena.events();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, CombatEvent::Damage { .. }))
    );
    assert_eq!(
        arena.world.lag_history().unwrap().metrics().blocked_static,
        1
    );
}

#[test]
fn closing_door_triggers_cover_guard_and_opening_at_view_time_is_honored() {
    let mut guarded = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            ..Weapon::default()
        },
        true,
    )
    .with_door();
    let door = guarded.door.unwrap();
    guarded.step_idle(); // tick 0, door open to the side
    guarded.step_idle(); // tick 1, door open to the side
    guarded
        .world
        .scene_mut()
        .set_local_position(door, Vec3::new(0.0, 1.0, -2.0))
        .unwrap();
    guarded.world.sync();
    guarded.step_idle(); // tick 2: kinematic door starts closing
    guarded.step_idle(); // tick 3: door current state is closed

    // View time tick 1 saw the door open; current state at tick 4 has it closed.
    guarded.step_command(NetId(1), fire_command(0, ViewTime::new(1, 0)));
    assert_eq!(guarded.health(guarded.target), 100.0);
    assert_eq!(
        guarded
            .world
            .lag_history()
            .unwrap()
            .metrics()
            .cover_guard_rejections,
        1
    );

    // With cover_guard disabled the same shot lands on the historical pose.
    let mut unguarded = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            ..Weapon::default()
        },
        false,
    )
    .with_door();
    let door = unguarded.door.unwrap();
    unguarded.step_idle();
    unguarded.step_idle();
    unguarded
        .world
        .scene_mut()
        .set_local_position(door, Vec3::new(0.0, 1.0, -2.0))
        .unwrap();
    unguarded.world.sync();
    unguarded.step_idle();
    unguarded.step_idle();
    unguarded.step_command(NetId(1), fire_command(0, ViewTime::new(1, 0)));
    assert_eq!(unguarded.health(unguarded.target), 50.0);

    // A door closed at view time but open now blocks the base view-time check.
    let mut opened = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            ..Weapon::default()
        },
        false,
    )
    .with_door();
    let door = opened.door.unwrap();
    opened
        .world
        .scene_mut()
        .set_local_position(door, Vec3::new(0.0, 1.0, -2.0))
        .unwrap();
    opened.world.sync();
    opened.step_idle(); // tick 0: kinematic target set, body still at the old open pose
    opened.step_idle(); // tick 1: body reaches closed pose
    opened
        .world
        .scene_mut()
        .set_local_position(door, Vec3::new(3.0, 1.0, -2.0))
        .unwrap();
    opened.world.sync();
    opened.step_idle(); // tick 2: body still closed in the captured frame
    opened.step_idle(); // tick 3: body open again
    opened.step_command(NetId(1), fire_command(0, ViewTime::new(1, 0)));
    assert_eq!(opened.health(opened.target), 100.0);
    assert_eq!(
        opened
            .world
            .lag_history()
            .unwrap()
            .metrics()
            .blocked_occluder,
        1
    );
}

#[test]
fn despawn_epoch_and_out_of_window_remove_old_targets() {
    let mut arena = Arena::new(
        Weapon {
            cooldown_ticks: 0,
            rewind_ticks: 2,
            ..Weapon::default()
        },
        true,
    );
    arena.step_idle(); // tick 0
    arena.step_idle(); // tick 1
    // Kill/despawn the target before the shot; history still has its old hitboxes.
    arena
        .world
        .scene_mut()
        .get_mut::<Health>(arena.target)
        .unwrap()
        .unwrap()
        .current = 0.0;
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(0, 0)));
    assert_eq!(
        arena.health(arena.target),
        0.0,
        "dead target is not a lag target"
    );

    // Epoch change clears history and ids.
    arena
        .world
        .scene_mut()
        .get_mut::<Health>(arena.target)
        .unwrap()
        .unwrap()
        .current = 100.0;
    let epoch = arena.world.next_epoch();
    assert_eq!(epoch.0, 1);
    // Position is still in the ray; re-register ids for the new epoch.
    assert!(arena.world.insert_net_id(NetId(1), arena.shooter));
    assert!(arena.world.insert_net_id(NetId(2), arena.target));
    let old_tick = 2u32;
    let epoch_tick = arena.world.physics().tick().0 as u32;
    // A view time from the previous epoch has no sample in the cleared ring.
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(old_tick, 0)));
    assert_eq!(
        arena.health(arena.target),
        100.0,
        "old epoch sample must not resolve"
    );
    let tick_now = arena.world.physics().tick().0 as u32;
    assert!(tick_now > epoch_tick);
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(tick_now, 0)));
    assert_eq!(
        arena.health(arena.target),
        50.0,
        "current epoch sample hits"
    );

    // Action rewind window: target moves away at tick_now + 2, but the weapon only rewinds 2
    // ticks. Firing later with view tick_now would hit the old pose if unclamped; the action
    // window clamps it to a tick where the target already moved.
    arena.step_idle();
    arena.step_idle();
    arena
        .world
        .scene_mut()
        .set_local_position(arena.target, Vec3::new(4.0, 0.05, -4.0))
        .unwrap();
    arena.world.sync();
    arena.step_idle();
    arena.step_idle();
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(tick_now, 0)));
    assert_eq!(
        arena.health(arena.target),
        50.0,
        "action rewind window clamps the old view time to the moved pose"
    );
}

#[test]
fn cooldown_range_and_interactive_door_are_enforced() {
    let mut arena = Arena::new(
        Weapon {
            damage: 10.0,
            range: 64.0,
            cooldown_ticks: 8,
            rewind_ticks: 13,
        },
        true,
    );
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(0, 0)));
    assert_eq!(
        arena.health(arena.target),
        80.0,
        "head shot: 10 base damage x2"
    );
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(0, 0)));
    assert_eq!(
        arena.health(arena.target),
        80.0,
        "cooldown blocks immediate refire"
    );
    for _ in 0..7 {
        arena.step_idle();
    }
    arena.step_command(NetId(1), fire_command(0, ViewTime::new(0, 0)));
    assert_eq!(
        arena.health(arena.target),
        60.0,
        "cooldown elapses in ticks"
    );

    // Out-of-range weapon cannot hit.
    let mut short = Arena::new(
        Weapon {
            range: 2.0,
            cooldown_ticks: 0,
            ..Weapon::default()
        },
        true,
    );
    short.step_command(NetId(1), fire_command(0, ViewTime::new(0, 0)));
    assert_eq!(short.health(short.target), 100.0);

    // Interact ray toggles a door and emits presentation events.
    let mut interact = Arena::new(Weapon::default(), true).with_door();
    let door = interact.door.unwrap();
    interact
        .world
        .scene_mut()
        .set_local_position(door, Vec3::new(0.0, 1.0, -2.0))
        .unwrap();
    interact.world.sync();
    interact.step_idle();
    let command = BaseCommand {
        pressed: BUTTON_INTERACT,
        buttons: BUTTON_INTERACT,
        view_time: ViewTime::new(0, 0),
        ..BaseCommand::default()
    };
    interact.step_command(NetId(1), command);
    assert!(
        interact
            .world
            .scene()
            .get::<Door>(door)
            .unwrap()
            .unwrap()
            .open
    );
    let events = interact.events();
    assert!(events.iter().any(|event| matches!(
        event,
        CombatEvent::DoorToggled { door: id, open: true, .. } if *id == NetId(3)
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, CombatEvent::Effect { .. }))
    );
}

#[test]
fn direct_raycast_hitboxes_have_expected_distances() {
    // Engine-level sanity for the geometry helpers used by lag compensation.
    use sim::{HitShape, Hitbox};
    let head = Hitbox {
        zone: ZONE_HEAD,
        multiplier: 2.0,
        shape: HitShape::Sphere { radius: 0.25 },
        position: Vec3::new(0.0, 1.5, 0.0),
        rotation: scene::Quat::IDENTITY,
    };
    assert!(
        head.ray_hit(Vec3::new(0.0, 1.5, 4.0), Vec3::new(0.0, 0.0, -1.0), 10.0)
            .is_some()
    );
    assert!(
        head.ray_hit(Vec3::new(0.0, 0.5, 4.0), Vec3::new(0.0, 0.0, -1.0), 10.0)
            .is_none()
    );
}
