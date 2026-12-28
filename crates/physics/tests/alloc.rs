//! The phase-2 promise: `step_with` and `Physics::sync` reuse their own buffers across ticks.
//!
//! The step's remaining allocations come from the backend: `oxijolt::PhysicsWorld::take_events`
//! hands back an owned `WorldEvents` whose `Vec`s are freshly taken from Jolt's per-step event
//! batch. That is unreachable from this crate without a patched or vendored `oxijolt`
//! (`take_events_into`); the test pumps the same step with contacts off to pin what this crate
//! owns, and records the backend count for the phase report.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use physics::{BodyCommand, Physics, PhysicsSettings, TickHook};
use scene::{CommandBuffer, Scene, TickAccess};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static COUNTING: AtomicBool = AtomicBool::new(false);

// SAFETY: forwards every call to `System`; the counter is the only added work.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: the caller guarantees `layout` is valid, which `System` requires unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` came from a matching `alloc` on this allocator.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `pointer` came from this allocator and `size` is the requested new size.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// The counter is process-wide, so two tests stepping Jolt at once would count each other's
/// allocations. Every test in this file holds this lock for its duration.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// A tick system that writes no body and no structure: the common case.
struct Idle;

impl TickHook for Idle {
    fn tick(
        &mut self,
        _sim: &physics::SimView<'_>,
        _scene: TickAccess<'_>,
        _commands: &mut CommandBuffer,
        out: &mut Vec<BodyCommand>,
    ) {
        out.clear();
    }
}

fn build_scene() -> Scene {
    let mut scene = Scene::new();
    let floor = scene.spawn();
    scene.insert(floor, scene::Collider::default()).unwrap();
    scene
        .insert(floor, scene::RigidBody::new(scene::MotionType::Static))
        .unwrap();
    scene
        .set_local_position(floor, scene::Vec3::new(0.0, -0.5, 0.0))
        .unwrap();
    scene
        .set_local_scale(floor, scene::Vec3::new(20.0, 1.0, 20.0))
        .unwrap();
    for index in 0..32 {
        let cube = scene.spawn();
        scene.insert(cube, scene::Collider::default()).unwrap();
        scene.insert(cube, scene::RigidBody::default()).unwrap();
        scene
            .set_local_position(
                cube,
                scene::Vec3::new((index % 8) as f32, 2.0 + index as f32, (index / 8) as f32),
            )
            .unwrap();
    }
    scene.update();
    scene
}

fn measure(iterations: usize, mut run: impl FnMut()) -> usize {
    COUNTING.store(true, Ordering::Relaxed);
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..iterations {
        run();
    }
    let after = ALLOCATIONS.load(Ordering::Relaxed);
    COUNTING.store(false, Ordering::Relaxed);
    after - before
}

#[test]
fn sync_and_write_back_allocate_nothing_once_warm() {
    let _serial = serial();
    let mut scene = build_scene();
    let mut physics = Physics::new(&PhysicsSettings {
        worker_threads: 1,
        ..PhysicsSettings::default()
    })
    .unwrap();
    physics.sync(&scene);
    // Long enough for every body to settle: creation, teleport and sleeping paths all run once
    // before the measured window.
    for _ in 0..256 {
        physics.step().unwrap();
        physics.write_back(&mut scene);
        scene.update();
        physics.sync(&scene);
    }

    let syncs = measure(64, || physics.sync(&scene));
    assert_eq!(syncs, 0, "{syncs} allocations in 64 warm syncs");

    let writes = measure(64, || physics.write_back(&mut scene));
    assert_eq!(writes, 0, "{writes} allocations in 64 warm write-backs");
}

#[test]
fn a_tick_with_no_structural_command_allocates_nothing_but_the_backend_events() {
    let _serial = serial();
    let mut scene = build_scene();
    let mut physics = Physics::new(&PhysicsSettings {
        worker_threads: 1,
        ..PhysicsSettings::default()
    })
    .unwrap();
    physics.sync(&scene);
    let mut hook = Idle;
    for _ in 0..256 {
        physics.step_with(&mut scene, &mut hook).unwrap();
        physics.write_back(&mut scene);
        scene.update();
    }

    // The empty structural buffer and the idle hook allocate nothing; the rest is one `Vec` per
    // recorded event kind per step. A contact event stops being recorded once the pair is at
    // rest, which is why a settled scene costs less than a constant per tick.
    let with_events = measure(64, || {
        physics.step_with(&mut scene, &mut hook).unwrap();
    });
    eprintln!("step_with, contacts recorded: {with_events} allocations over 64 ticks");
    assert!(
        with_events <= 64 * 6,
        "event batches grew past their known bound: {with_events}"
    );

    // With contacts off the step itself is silent, which also pins the event count as the
    // backend's and nothing of ours.
    physics.set_event_settings(oxijolt::EventSettings::default());
    for _ in 0..64 {
        physics.step_with(&mut scene, &mut hook).unwrap();
    }
    let without_events = measure(64, || {
        physics.step_with(&mut scene, &mut hook).unwrap();
    });
    assert_eq!(
        without_events, 0,
        "{without_events} allocations with contacts off: the step itself allocates"
    );
}
