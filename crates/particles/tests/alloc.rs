//! Fixed-tick CPU simulation promises no heap allocation once the pool and its buffers are warm.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use glam::{Quat, Vec3};
use particles::{
    AnalyticCollider, AnalyticShape, ColliderSnapshot, CpuInstanceDesc, CpuRuntime,
    ParticleCommandBuffer, cook_text,
};

struct Counting;

static TRACK: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACK.load(Ordering::Relaxed) {
            let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        }
        // SAFETY: forwarding a valid allocation request to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if TRACK.load(Ordering::Relaxed) {
            let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        }
        // SAFETY: forwarding a valid allocation request to the system allocator.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if TRACK.load(Ordering::Relaxed) {
            let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        }
        // SAFETY: `pointer` came from this allocator and `size` is the new size.
        unsafe { System.realloc(pointer, layout, size) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` came from a matching allocation through this allocator.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn count_allocations(run: impl FnOnce()) -> usize {
    ALLOCS.with(|count| count.set(0));
    TRACK.store(true, Ordering::SeqCst);
    run();
    TRACK.store(false, Ordering::SeqCst);
    ALLOCS.with(Cell::get)
}

#[test]
fn sixteen_thousand_particles_tick_without_allocations() {
    let ron = r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        simulation: cpu,
        deterministic: true,
        budget: (priority: 0),
        blend: alpha,
        render: billboard,
        lighting: unlit,
        texture: "textures/smoke.png",
        atlas: (columns: 1, rows: 1, count: 1),
        soft_distance: 0.0,
        collision_layers: [world],
        emitters: [(
            name: "cloud",
            max_particles: 16384,
            spawn: (rate: 0.0, bursts: [(time: 0.0, count: 16000)], duration: 1.0, loop: false, delay: 0.0),
            shape: (kind: box, half_extents: [2.0, 2.0, 2.0], surface: false),
            velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 30.0, speed: [0.5, 2.0]),
            lifetime: (10.0, 10.0),
            size: [(0.0, 0.2), (1.0, 0.2)],
            color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
            rotation: (0.0, 1.0),
            frame: random,
            modules: [
                gravity(scale: 1.0),
                drag(linear: 0.1),
                wind(vector: [0.1, 0.0, 0.0]),
                turbulence(strength: 0.2, frequency: 0.5, octaves: 2),
                collision(mode: bounce, restitution: 0.2, friction: 0.1, max_contacts: 2),
                kill_planes([(normal: [0, -1, 0], offset: -20.0)])
            ],
            events: [collision, death]
        )]
    )"#;
    let cooked = std::sync::Arc::new(cook_text(ron).unwrap());
    let mut runtime = CpuRuntime::new();
    let mut desc = CpuInstanceDesc::new(cooked);
    desc.seed = 42;
    runtime.activate(desc).unwrap();
    let mut commands = ParticleCommandBuffer::new();
    let snapshot = ColliderSnapshot::from_colliders(
        2.0,
        [AnalyticCollider {
            shape: AnalyticShape::Plane {
                normal: Vec3::Y,
                constant: 0.0,
            },
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            layer: 1,
            entity: None,
        }],
    );
    // Warm: spawn everything and run one integration tick so every scratch buffer grows once.
    runtime.step(0, &snapshot, &mut commands);
    runtime.step(1, &snapshot, &mut commands);
    assert!(runtime.alive_count() >= 16_000);

    let allocations = count_allocations(|| {
        for tick in 2..34 {
            runtime.step(tick, &snapshot, &mut commands);
        }
    });
    assert_eq!(allocations, 0, "{allocations} allocations in 32 warm ticks");
}
