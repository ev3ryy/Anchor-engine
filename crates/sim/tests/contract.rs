use physics::{PhysicsSettings, Tick};
use scene::Scene;
use sim::{Epoch, NetId, NetState, Schedule, SimWorld, Simulation, TickContext, TickPhase};

fn settings() -> PhysicsSettings {
    PhysicsSettings {
        worker_threads: 1,
        ..PhysicsSettings::default()
    }
}

#[test]
fn net_ids_belong_to_one_epoch_and_are_never_reused_within_it() {
    let mut world = SimWorld::new(Empty, &settings()).unwrap();
    let first = world.scene_mut().spawn();
    let second = world.scene_mut().spawn();
    let first_id = world.assign_net_id(first).unwrap();
    let second_id = world.assign_net_id(second).unwrap();
    assert_eq!(first_id, NetId(1));
    assert_eq!(second_id, NetId(2));
    assert_eq!(world.assign_net_id(first), Some(first_id));
    assert_eq!(world.net_id(first), Some(first_id));
    assert_eq!(world.entity_of(first_id), Some(first));
    assert_eq!(world.epoch(), Epoch::ZERO);

    let next_epoch = world.next_epoch();
    assert_eq!(next_epoch, Epoch(1));
    assert_eq!(world.entity_of(first_id), None);
    let fresh = world.scene_mut().spawn();
    let fresh_id = world.assign_net_id(fresh).unwrap();
    assert_eq!(fresh_id, NetId(1));
    assert_eq!(world.entity_of(fresh_id), Some(fresh));

    let mut state = NetState::new();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let id = state.assign(entity).unwrap();
    assert_eq!(state.net_id(entity), Some(id));
    assert!(state.next_epoch() > Epoch::ZERO);
}

#[test]
fn reserved_network_ids_do_not_shift_dynamic_player_ids() {
    let mut world = SimWorld::new(Empty, &settings()).unwrap();
    let authored = world.scene_mut().spawn();
    let authored_id = NetId(0x8000_0001);
    assert!(world.insert_reserved_net_id(authored_id, authored));
    assert_eq!(world.net_id(authored), Some(authored_id));

    let player = world.scene_mut().spawn();
    assert_eq!(world.assign_net_id(player), Some(NetId(1)));
    let second = world.scene_mut().spawn();
    assert_eq!(world.assign_net_id(second), Some(NetId(2)));

    // Inserting a low reserved id ahead of the cursor makes the dynamic allocator skip it.
    let reserved_low = world.scene_mut().spawn();
    assert!(world.insert_reserved_net_id(NetId(3), reserved_low));
    let third = world.scene_mut().spawn();
    assert_eq!(world.assign_net_id(third), Some(NetId(4)));
    assert_eq!(world.entity_of(NetId(3)), Some(reserved_low));
}

#[derive(Default)]
struct Log(Vec<&'static str>);

fn input_system(ctx: &mut TickContext<'_>) {
    if let Some(log) = ctx.resources.get_mut::<Log>() {
        log.0.push("input");
    }
}

fn movement_system(ctx: &mut TickContext<'_>) {
    if let Some(log) = ctx.resources.get_mut::<Log>() {
        log.0.push("movement");
    }
}

fn server_rule_system(ctx: &mut TickContext<'_>) {
    if let Some(log) = ctx.resources.get_mut::<Log>() {
        log.0.push("rules");
    }
}

struct Ordered;

impl Simulation for Ordered {
    type Command = ();

    fn build_schedule(&self) -> Schedule {
        // Registered out of order; phase order must still win.
        Schedule::new()
            .add_tick_in(TickPhase::Rules, server_rule_system)
            .add_tick_in(TickPhase::Actions, movement_system)
            .add_predicted_tick_in(TickPhase::Input, input_system)
    }
}

#[test]
fn phases_run_in_fixed_order_and_prediction_runs_only_whitelisted_systems() {
    let mut world = SimWorld::new(Ordered, &settings()).unwrap();
    world.resources_mut().insert(Log::default());
    let tick = world.step().unwrap();
    assert_eq!(tick, Tick(0));
    assert_eq!(
        world.resources().get::<Log>().unwrap().0,
        ["input", "movement", "rules"]
    );

    let mut predicted = SimWorld::new(Ordered, &settings()).unwrap();
    predicted.resources_mut().insert(Log::default());
    predicted.step_predicted().unwrap();
    assert_eq!(predicted.resources().get::<Log>().unwrap().0, ["input"]);
    assert_eq!(predicted.step_predicted().unwrap(), Tick(1));
}

struct Empty;

impl Simulation for Empty {
    type Command = ();
}

#[test]
fn state_hashes_match_for_identical_worlds_and_change_with_state() {
    let mut first = SimWorld::new(Empty, &settings()).unwrap();
    let mut second = SimWorld::new(Empty, &settings()).unwrap();
    assert_eq!(first.state_hash(), second.state_hash());
    first.step().unwrap();
    second.step().unwrap();
    assert_eq!(first.state_hash(), second.state_hash());
    let entity = second.scene_mut().spawn();
    let _ = second
        .scene_mut()
        .set_local_position(entity, scene::Vec3::new(1.0, 0.0, 0.0));
    second.sync();
    assert_ne!(first.state_hash(), second.state_hash());
}
