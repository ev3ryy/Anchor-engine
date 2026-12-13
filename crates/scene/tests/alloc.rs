//! A counting allocator pins the phase-1 promise: reading and writing components through the
//! typed and dynamic paths performs no heap allocation once the columns exist.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use scene::{Component, ComponentId, FieldSchema, FieldValue, Scene};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards every call to `System`; the counter is the only added work.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller guarantees `layout` is valid, which `System` requires unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` came from a matching `alloc` on this allocator.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `pointer` came from this allocator and `size` is the requested new size.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[derive(Clone, Debug, scene_macros::Component)]
#[component(name = "alloc_health", crate = scene)]
struct Health {
    current: f32,
}

#[derive(Clone, Debug, scene_macros::Component)]
#[component(name = "alloc_timer", crate = scene)]
struct Timer {
    remaining: f32,
}

#[test]
fn typed_and_dynamic_component_access_is_allocation_free_after_warmup() {
    let mut scene = Scene::with_capacity(256, 8);
    let mut entities = Vec::with_capacity(256);
    for _ in 0..256 {
        let entity = scene.spawn();
        scene.insert(entity, Health { current: 1.0 }).unwrap();
        scene.insert(entity, Timer { remaining: 1.0 }).unwrap();
        entities.push(entity);
    }
    scene.update();
    let field: &'static FieldSchema = <Timer as Component>::schema()
        .field("remaining")
        .expect("remaining is a field");

    // Warm every path once so any latent first-touch allocation (dense growth, scratch buffers)
    // is out of the measured window.
    for _ in 0..2 {
        run(&mut scene, &entities, field);
    }
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..16 {
        run(&mut scene, &entities, field);
    }
    let after = ALLOCATIONS.load(Ordering::Relaxed);
    assert_eq!(
        after - before,
        0,
        "{} allocations in 16 warm iterations",
        after - before
    );
}

fn run(scene: &mut Scene, entities: &[scene::Entity], field: &'static FieldSchema) {
    for &entity in entities {
        if let Some(mut health) = scene.get_mut::<Health>(entity).unwrap() {
            health.current += 1.0;
        }
        scene
            .set_field(entity, Timer::id(), field, &FieldValue::F32(2.0))
            .unwrap();
    }
    scene.for_each_mut::<(&mut Health, &mut Timer)>(|_, (mut health, mut timer)| {
        health.current = health.current.max(0.0);
        timer.remaining -= 0.5;
    });
    let _read: usize = scene.query::<(&Health, &Timer)>().count();
    let _ = ComponentId::Name;
}

#[test]
fn derived_engine_components_describe_their_fields() {
    use scene::{Camera, Character, Environment, RigidBody, Script};

    let cases: [(&str, &[&str]); 5] = [
        (
            <Camera as Component>::KEY.as_str(),
            &["fov_y", "near", "far"],
        ),
        (
            <Character as Component>::KEY.as_str(),
            &[
                "height",
                "radius",
                "eye_height",
                "walk_speed",
                "sprint_speed",
                "jump_speed",
                "gravity",
            ],
        ),
        (
            <Environment as Component>::KEY.as_str(),
            &[
                "sky",
                "ground",
                "ambient_intensity",
                "skybox",
                "skybox_intensity",
                "skybox_rotation",
            ],
        ),
        (
            <RigidBody as Component>::KEY.as_str(),
            &[
                "motion",
                "mass",
                "friction",
                "restitution",
                "linear_damping",
                "angular_damping",
                "gravity_factor",
                "allow_sleeping",
                "continuous",
            ],
        ),
        (<Script as Component>::KEY.as_str(), &["module"]),
    ];
    for (name, fields) in cases {
        let found = scene::with_registry(|registry| {
            registry
                .iter()
                .find(|(_, schema)| schema.name == name)
                .map(|(_, schema)| {
                    schema.fields.iter().map(|field| field.name).collect::<Vec<_>>()
                })
        })
        .unwrap_or_else(|| panic!("{name} is registered"));
        assert_eq!(found, fields, "{name} fields");
    }

    let body = RigidBody::default();
    assert_eq!(body.field_value("mass"), Some(scene::FieldValue::Option(None)));
    let mut body = body;
    body.set_field_named("mass", &scene::FieldValue::Option(Some(Box::new(scene::FieldValue::F32(5.0)))))
        .unwrap();
    assert_eq!(body.mass, Some(5.0));
}

