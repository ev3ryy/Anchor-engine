//! A project derives a component through the facade, exactly as its `main.rs` will.

use anchor::scene::{Component, ComponentKey, FieldKind, Registry, Scene};

#[derive(Clone, Debug, PartialEq, anchor::scene::Component)]
#[component(name = "test_anchor_health", version = 2)]
struct Health {
    current: f32,
    max: f32,
}

#[test]
fn a_project_registers_and_uses_a_derived_component() {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Health {
                current: 10.0,
                max: 20.0,
            },
        )
        .unwrap();
    assert_eq!(
        scene
            .get::<Health>(entity)
            .unwrap()
            .map(|health| health.current),
        Some(10.0)
    );
    let schema = Health::schema();
    assert_eq!(schema.name, "test_anchor_health");
    assert_eq!(schema.version, 2);
    let fields: Vec<&str> = schema.fields.iter().map(|field| field.name).collect();
    assert_eq!(fields, vec!["current", "max"]);
    assert_eq!(schema.field("current").unwrap().kind, FieldKind::F32);
    assert_eq!(Health::KEY, ComponentKey::new("test_anchor_health"));
}

#[test]
fn a_project_registers_components_before_the_first_scene() {
    let mut registry = Registry::new();
    anchor::scene::register_engine_components(&mut registry);
    let id = registry.register::<Health>().unwrap();
    assert_eq!(registry.key_of(id), Some(Health::KEY));
    assert!(id.raw() >= 32);
}
