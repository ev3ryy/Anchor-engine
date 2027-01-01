use replication::bits::{BitReader, BitWriter};
use replication::events::{decode_event_batch, encode_event_batch};
use replication::{
    ArchetypeId, Baseline, Change, ComponentDelta, ComponentFull, ComponentState, DeltaMode,
    EntityDelta, EntitySpawn, EntityState, Epoch, NetComponentDef, NetComponentId, NetId,
    NetSchema, NetValue, OwnerMode, OwnerMotion, Quantizer, ReplicatedEvent, ReplicationLimits,
    Snapshot, TransformState, WorldState,
};
use scene::{Quat, Vec3};

#[derive(Clone, Copy, Debug, Default, PartialEq, scene::Component)]
#[component(name = "codec_probe", default = true)]
struct CodecProbe {
    value: u32,
    heat: f32,
    tag: bool,
}

fn schema() -> replication::ResolvedSchema {
    scene::with_registry_mut(|registry| {
        let _ = registry.register::<CodecProbe>();
    });
    let mut schema = NetSchema::new();
    schema
        .add_component(
            NetComponentDef::new(1, "codec_probe", DeltaMode::Fields, OwnerMode::World)
                .field(0, "value", Quantizer::U32)
                .field(
                    1,
                    "heat",
                    Quantizer::F32Quantized {
                        min: -10.0,
                        max: 90.0,
                        bits: 10,
                    },
                )
                .field(2, "tag", Quantizer::Bool),
        )
        .unwrap();
    schema.resolve().unwrap()
}

fn encode_decode(q: &Quantizer, value: &NetValue) -> NetValue {
    let mut w = BitWriter::new();
    q.encode(value, &mut w).unwrap();
    let bytes = w.into_bytes();
    let mut r = BitReader::new(&bytes);
    let out = q.decode(&mut r).unwrap();
    r.finish().unwrap();
    out
}

#[test]
fn quantizers_reject_bad_values_and_roundtrip() {
    let q = Quantizer::F32Quantized {
        min: 0.0,
        max: 100.0,
        bits: 12,
    };
    let mut w = BitWriter::new();
    assert!(q.encode(&NetValue::F32(f32::NAN), &mut w).is_err());
    assert!(q.encode(&NetValue::F32(f32::INFINITY), &mut w).is_err());
    assert!(q.encode(&NetValue::F32(-0.1), &mut w).is_err());
    assert!(q.encode(&NetValue::F32(100.1), &mut w).is_err());
    let snapped = encode_decode(&q, &NetValue::F32(42.5));
    let NetValue::F32(v) = snapped else {
        panic!("wrong kind");
    };
    assert!((v - 42.5).abs() < 0.1);

    let quat = Quat::from_rotation_y(0.7);
    let snapped = encode_decode(&Quantizer::QuatSmall, &NetValue::Quat(quat));
    let NetValue::Quat(q2) = snapped else {
        panic!("wrong kind");
    };
    assert!((q2.length() - 1.0).abs() < 1.0e-3);
    assert!(quat.dot(q2).abs() > 0.999);
    let mut w = BitWriter::new();
    assert!(
        Quantizer::QuatSmall
            .encode(&NetValue::Quat(Quat::IDENTITY * 0.0), &mut w)
            .is_err()
    );

    let string_q = Quantizer::String { max_len: 4 };
    let mut w = BitWriter::new();
    assert!(
        string_q
            .encode(&NetValue::String("hello".to_string()), &mut w)
            .is_err()
    );
    assert_eq!(
        encode_decode(&string_q, &NetValue::String("hi".to_string())),
        NetValue::String("hi".to_string())
    );
    // Invalid UTF-8 in a length-valid string must fail decode, not panic.
    let mut w = BitWriter::new();
    w.write_u16(1).unwrap();
    w.write_u8(0xFF).unwrap();
    let bytes = w.into_bytes();
    let mut r = BitReader::new(&bytes);
    assert!(string_q.decode(&mut r).is_err());

    let mut w = BitWriter::new();
    string_q
        .encode(&NetValue::String("hi".to_string()), &mut w)
        .unwrap();
    let bytes = w.into_bytes();
    let mut r = BitReader::new(&bytes[..1]);
    assert!(string_q.decode(&mut r).is_err());

    let vec_q = Quantizer::Vec3Quantized {
        min: Vec3::splat(-5.0),
        max: Vec3::splat(5.0),
        bits: 16,
    };
    let NetValue::Vec3(v) = encode_decode(&vec_q, &NetValue::Vec3(Vec3::new(1.0, -5.0, 5.0)))
    else {
        panic!("wrong kind");
    };
    assert!((v - Vec3::new(1.0, -5.0, 5.0)).length() < 0.001);
    let mut w = BitWriter::new();
    assert!(
        vec_q
            .encode(&NetValue::Vec3(Vec3::new(6.0, 0.0, 0.0)), &mut w)
            .is_err()
    );

    assert!(Quantizer::Enum { bits: 2 }.validate().is_ok());
    let mut w = BitWriter::new();
    assert!(
        Quantizer::Enum { bits: 2 }
            .encode(&NetValue::Enum(4), &mut w)
            .is_err()
    );
}

#[test]
fn quantizer_decode_fuzz_never_panics() {
    let quantizers = [
        Quantizer::Bool,
        Quantizer::U32,
        Quantizer::I32,
        Quantizer::F32,
        Quantizer::F32Quantized {
            min: 0.0,
            max: 1.0,
            bits: 7,
        },
        Quantizer::Vec3Quantized {
            min: Vec3::ZERO,
            max: Vec3::ONE,
            bits: 11,
        },
        Quantizer::QuatSmall,
        Quantizer::Enum { bits: 5 },
        Quantizer::String { max_len: 8 },
        Quantizer::AssetId,
    ];
    let mut rng = 0xDEAD_BEEF_1234_5678u64;
    let mut next = || {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        (rng >> 33) as u32
    };
    for _ in 0..10_000 {
        let len = (next() % 24) as usize;
        let mut bytes = vec![0u8; len];
        for byte in &mut bytes {
            *byte = next() as u8;
        }
        for q in &quantizers {
            let mut r = BitReader::new(&bytes);
            let _ = q.decode(&mut r);
        }
    }
}

fn sample_state(schema: &replication::ResolvedSchema) -> EntityState {
    let component = schema.component(NetComponentId(1)).unwrap();
    let mut components = std::collections::BTreeMap::new();
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(0, NetValue::U32(42));
    fields.insert(
        1,
        component.fields[&1]
            .quantizer
            .quantize(&NetValue::F32(12.5))
            .unwrap(),
    );
    fields.insert(2, NetValue::Bool(true));
    components.insert(NetComponentId(1), ComponentState { fields });
    EntityState {
        archetype: ArchetypeId(3),
        transform: TransformState {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_x(0.25),
            scale: Vec3::ONE,
        }
        .quantized()
        .unwrap(),
        components,
    }
}

#[test]
fn baseline_snapshot_roundtrip_and_delta_apply() {
    let schema = schema();
    let limits = ReplicationLimits {
        max_entities: 16,
        max_components_per_entity: 4,
        max_fields_per_component: 8,
        max_removed: 8,
        max_events: 8,
        max_event_payload: 32,
        max_snapshot_bytes: 4096,
    };
    let mut world = WorldState::new();
    let entity1 = sample_state(&schema);
    world.insert(NetId(1), entity1.clone());
    let baseline = Baseline {
        epoch: Epoch(2),
        baseline_id: 1,
        tick: 10,
        state: world.clone(),
    };
    let bytes = baseline.encode(&schema, &limits).unwrap();
    let decoded = Baseline::decode(&bytes, &schema, &limits).unwrap();
    assert_eq!(decoded, baseline);

    // Spawn + delta update + removal.
    let mut entity2 = sample_state(&schema);
    entity2.transform.translation = Vec3::new(-4.0, 0.0, 2.0);
    entity2.transform = entity2.transform.quantized().unwrap();
    entity2
        .components
        .get_mut(&NetComponentId(1))
        .unwrap()
        .fields
        .insert(0, NetValue::U32(7));
    let snapshot = Snapshot {
        epoch: Epoch(2),
        snapshot_id: 2,
        tick: 11,
        baseline_id: 1,
        last_cmd_seq: 0,
        last_cmd_tick: 0,
        owner_state: Some((NetId(1), entity1.clone())),
        owner_motion: Some(OwnerMotion {
            linear_velocity: Vec3::new(-64.0, 64.0, -64.0),
            on_ground: true,
        }),
        removed: vec![],
        changes: vec![
            Change::Spawn(EntitySpawn {
                id: NetId(2),
                archetype: ArchetypeId(3),
                transform: entity2.transform,
                components: vec![ComponentFull {
                    id: NetComponentId(1),
                    fields: entity2.components[&NetComponentId(1)].fields.clone(),
                }],
            }),
            Change::Update(EntityDelta {
                id: NetId(1),
                transform: None,
                components: vec![ComponentDelta {
                    id: NetComponentId(1),
                    removed: false,
                    full: false,
                    fields: vec![(0, NetValue::U32(99))],
                }],
            }),
        ],
        events: vec![ReplicatedEvent {
            epoch: Epoch(2),
            tick: 11,
            event_id: 5,
            kind: 3,
            payload: b"boom".to_vec(),
        }],
    };
    let bytes = snapshot.encode(&schema, &limits).unwrap();
    let decoded = Snapshot::decode(&bytes, &schema, &limits).unwrap();
    assert_eq!(decoded, snapshot);
    let next = snapshot.apply_to(&world, &schema).unwrap();
    assert_eq!(next.len(), 2);
    assert_eq!(
        next.get(NetId(1)).unwrap().components[&NetComponentId(1)].fields[&0],
        NetValue::U32(99)
    );
    assert_eq!(
        next.get(NetId(2)).unwrap().components[&NetComponentId(1)].fields[&0],
        NetValue::U32(7)
    );

    // Removal in the next delta.
    let remove = Snapshot {
        epoch: Epoch(2),
        snapshot_id: 3,
        tick: 12,
        baseline_id: 2,
        last_cmd_seq: 0,
        last_cmd_tick: 0,
        owner_state: None,
        owner_motion: None,
        removed: vec![NetId(2)],
        changes: vec![],
        events: vec![],
    };
    let next2 = remove.apply_to(&next, &schema).unwrap();
    assert!(next2.get(NetId(2)).is_none());
    assert!(next2.get(NetId(1)).is_some());

    // A component can be removed and a whole component replaced.
    let component_remove = Snapshot {
        epoch: Epoch(2),
        snapshot_id: 4,
        tick: 13,
        baseline_id: 3,
        last_cmd_seq: 0,
        last_cmd_tick: 0,
        owner_state: None,
        owner_motion: None,
        removed: vec![],
        changes: vec![Change::Update(EntityDelta {
            id: NetId(1),
            transform: Some(TransformState::default()),
            components: vec![ComponentDelta {
                id: NetComponentId(1),
                removed: true,
                full: false,
                fields: vec![],
            }],
        })],
        events: vec![],
    };
    let next3 = component_remove.apply_to(&next2, &schema).unwrap();
    assert!(next3.get(NetId(1)).unwrap().components.is_empty());

    // Events roundtrip and enforce limits.
    let batch = encode_event_batch(&snapshot.events, 8, 32).unwrap();
    assert_eq!(decode_event_batch(&batch, 8, 32).unwrap(), snapshot.events);
    assert!(decode_event_batch(&batch, 0, 32).is_err());
    assert!(
        encode_event_batch(
            &[ReplicatedEvent {
                epoch: Epoch(0),
                tick: 0,
                event_id: 1,
                kind: 1,
                payload: vec![0; 33],
            }],
            8,
            32
        )
        .is_err()
    );
}

#[test]
fn snapshot_and_baseline_reject_malformed_and_truncated_data() {
    let schema = schema();
    let limits = ReplicationLimits {
        max_entities: 8,
        max_components_per_entity: 2,
        max_fields_per_component: 4,
        max_removed: 4,
        max_events: 4,
        max_event_payload: 16,
        max_snapshot_bytes: 256,
    };
    let mut world = WorldState::new();
    world.insert(NetId(1), sample_state(&schema));
    let baseline = Baseline {
        epoch: Epoch(0),
        baseline_id: 1,
        tick: 1,
        state: world.clone(),
    };
    let bytes = baseline.encode(&schema, &limits).unwrap();
    for cut in 0..bytes.len() {
        let _ = Baseline::decode(&bytes[..cut], &schema, &limits);
    }
    // Trailing non-zero bits must be rejected.
    let mut extended = bytes.clone();
    extended.push(0x80);
    assert!(Baseline::decode(&extended, &schema, &limits).is_err());
    // Oversized input reject before parsing.
    let huge = vec![0u8; 257];
    assert!(Baseline::decode(&huge, &schema, &limits).is_err());
    assert!(Snapshot::decode(&huge, &schema, &limits).is_err());

    // Snapshot update for a missing entity fails apply without panic.
    let missing = Snapshot {
        epoch: Epoch(0),
        snapshot_id: 2,
        tick: 2,
        baseline_id: 1,
        last_cmd_seq: 0,
        last_cmd_tick: 0,
        owner_state: None,
        owner_motion: None,
        removed: vec![],
        changes: vec![Change::Update(EntityDelta {
            id: NetId(99),
            transform: None,
            components: vec![],
        })],
        events: vec![],
    };
    assert!(missing.apply_to(&world, &schema).is_err());

    // Partial delta for a component that is not in the entity is invalid.
    let bad_partial = Snapshot {
        epoch: Epoch(0),
        snapshot_id: 3,
        tick: 3,
        baseline_id: 1,
        last_cmd_seq: 0,
        last_cmd_tick: 0,
        owner_state: None,
        owner_motion: None,
        removed: vec![],
        changes: vec![Change::Update(EntityDelta {
            id: NetId(1),
            transform: None,
            components: vec![ComponentDelta {
                id: NetComponentId(1),
                removed: true,
                full: false,
                fields: vec![],
            }],
        })],
        events: vec![],
    };
    // Removal of an existing component is valid; a partial update after it is not.
    let removed_world = bad_partial.apply_to(&world, &schema).unwrap();
    let bad_partial2 = Snapshot {
        epoch: Epoch(0),
        snapshot_id: 4,
        tick: 4,
        baseline_id: 3,
        last_cmd_seq: 0,
        last_cmd_tick: 0,
        owner_state: None,
        owner_motion: None,
        removed: vec![],
        changes: vec![Change::Update(EntityDelta {
            id: NetId(1),
            transform: None,
            components: vec![ComponentDelta {
                id: NetComponentId(1),
                removed: false,
                full: false,
                fields: vec![(0, NetValue::U32(1))],
            }],
        })],
        events: vec![],
    };
    assert!(bad_partial2.apply_to(&removed_world, &schema).is_err());

    let mut rng = 0x1357_9BDF_2468_ACE0u64;
    let mut next = || {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        (rng >> 33) as u32
    };
    for _ in 0..20_000 {
        let len = (next() % 200) as usize;
        let mut data = vec![0u8; len];
        for byte in &mut data {
            *byte = next() as u8;
        }
        let _ = Snapshot::decode(&data, &schema, &limits);
        let _ = Baseline::decode(&data, &schema, &limits);
        let _ = decode_event_batch(&data, 8, 32);
    }
}
