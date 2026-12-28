//! Conversion between [`FieldValue`] and `ron::Value`, with the scene-side application of a
//! saved node's component extensions.
//!
//! A scene document stores a project component as `Node.extensions: { name: { field: value } }`;
//! the asset crate parses it, `scene` applies it by schema so neither crate depends on the other's
//! storage.

use std::collections::BTreeMap;

use crate::component::{
    ComponentId, ComponentSchema, FieldKind, FieldSchema, FieldValue, Registry,
};
use crate::{AssetId, Entity, Quat, Scene, Vec2, Vec3, Vec4};

/// A component field value as RON. A `Vec4` is a map, matching `AssetId`'s canonical string and
/// keeping the file self-describing.
pub fn to_ron(value: &FieldValue, field: &FieldSchema) -> ron::Value {
    match value {
        FieldValue::Bool(inner) => ron::Value::Bool(*inner),
        FieldValue::I32(inner) => ron::Value::Number((*inner).into()),
        FieldValue::U32(inner) => ron::Value::Number((*inner).into()),
        FieldValue::F32(inner) => ron::Value::Number(f64::from(*inner).into()),
        FieldValue::Vec2(inner) => ron::Value::Seq(vec![
            ron::Value::Number(f64::from(inner.x).into()),
            ron::Value::Number(f64::from(inner.y).into()),
        ]),
        FieldValue::Vec3(inner) => ron::Value::Seq(vec![
            ron::Value::Number(f64::from(inner.x).into()),
            ron::Value::Number(f64::from(inner.y).into()),
            ron::Value::Number(f64::from(inner.z).into()),
        ]),
        FieldValue::Vec4(inner) => ron::Value::Seq(vec![
            ron::Value::Number(f64::from(inner.x).into()),
            ron::Value::Number(f64::from(inner.y).into()),
            ron::Value::Number(f64::from(inner.z).into()),
            ron::Value::Number(f64::from(inner.w).into()),
        ]),
        FieldValue::Quat(inner) => ron::Value::Seq(vec![
            ron::Value::Number(f64::from(inner.x).into()),
            ron::Value::Number(f64::from(inner.y).into()),
            ron::Value::Number(f64::from(inner.z).into()),
            ron::Value::Number(f64::from(inner.w).into()),
        ]),
        FieldValue::String(inner) => ron::Value::String(inner.clone()),
        FieldValue::AssetId(inner) => ron::Value::String(inner.canonical()),
        FieldValue::Entity(inner) => ron::Value::Number(u64::from(inner.index()).into()),
        FieldValue::Enum(inner) => match field.variant_name(*inner) {
            Some(name) => ron::Value::String(name.to_string()),
            None => ron::Value::Number(u64::from(*inner).into()),
        },
        FieldValue::Option(None) => ron::Value::Unit,
        FieldValue::Option(Some(inner)) => to_ron(inner, field),
    }
}

/// A RON value as a component field, validated against `field`.
///
/// An `Enum` accepts a variant name the schema knows, the discriminant, or `None`/`Unit` for an
/// `Option`-shaped enum; a string the schema does not know and a number out of range are
/// [`ValueError::Kind`].
pub fn from_ron(value: &ron::Value, field: &FieldSchema) -> Result<FieldValue, ValueError> {
    if let ron::Value::Option(inner) = value {
        let inner = match inner {
            Some(inner) => from_ron(inner, field)?,
            None => {
                if field.optional {
                    return Ok(FieldValue::Option(None));
                }
                return Err(ValueError::Kind);
            }
        };
        return if field.optional {
            Ok(FieldValue::Option(Some(Box::new(inner))))
        } else {
            Ok(inner)
        };
    }
    if field.kind == FieldKind::Enum {
        let kind = match value {
            ron::Value::String(name) => field.variant_kind(name).ok_or(ValueError::Kind)?,
            ron::Value::Number(number) => number_as_u32(number).ok_or(ValueError::Kind)?,
            _ => return Err(ValueError::Kind),
        };
        return Ok(FieldValue::Enum(kind));
    }
    let inner = match field.kind {
        FieldKind::Bool => FieldValue::Bool(match value {
            ron::Value::Bool(inner) => *inner,
            _ => return Err(ValueError::Kind),
        }),
        FieldKind::I32 => FieldValue::I32(match value {
            ron::Value::Number(number) => number_as_i64(number)
                .and_then(|inner| i32::try_from(inner).ok())
                .ok_or(ValueError::Kind)?,
            _ => return Err(ValueError::Kind),
        }),
        FieldKind::U32 => FieldValue::U32(match value {
            ron::Value::Number(number) => number_as_u32(number).ok_or(ValueError::Kind)?,
            _ => return Err(ValueError::Kind),
        }),
        FieldKind::F32 => FieldValue::F32(match value {
            ron::Value::Number(number) => number_as_f32(number).ok_or(ValueError::Kind)?,
            _ => return Err(ValueError::Kind),
        }),
        FieldKind::Vec2 => {
            let [x, y] = vec2(value)?;
            FieldValue::Vec2(Vec2::new(x, y))
        }
        FieldKind::Vec3 => {
            let [x, y, z] = vec3(value)?;
            FieldValue::Vec3(Vec3::new(x, y, z))
        }
        FieldKind::Vec4 => {
            let [x, y, z, w] = vec4(value)?;
            FieldValue::Vec4(Vec4::new(x, y, z, w))
        }
        FieldKind::Quat => {
            let [x, y, z, w] = vec4(value)?;
            let rotation = Quat::from_xyzw(x, y, z, w);
            if !rotation.is_finite() || rotation.length_squared() <= 1.0e-16 {
                return Err(ValueError::Kind);
            }
            FieldValue::Quat(rotation)
        }
        FieldKind::String => FieldValue::String(match value {
            ron::Value::String(inner) => inner.clone(),
            _ => return Err(ValueError::Kind),
        }),
        FieldKind::AssetId => {
            let text = match value {
                ron::Value::String(inner) => inner,
                _ => return Err(ValueError::Kind),
            };
            FieldValue::AssetId(AssetId::parse(text).ok_or(ValueError::Kind)?)
        }
        FieldKind::Entity => FieldValue::Entity(Entity::from_saved(match value {
            ron::Value::Number(number) => number_as_u32(number).ok_or(ValueError::Kind)?,
            _ => return Err(ValueError::Kind),
        })),
        FieldKind::Enum => unreachable!("handled above"),
        FieldKind::Nested => return Err(ValueError::Kind),
    };
    if field.optional && !matches!(inner, FieldValue::Option(_)) {
        return Ok(FieldValue::Option(Some(Box::new(inner))));
    }
    Ok(inner)
}

fn floats(value: &ron::Value, count: usize) -> Result<Vec<f32>, ValueError> {
    let ron::Value::Seq(items) = value else {
        return Err(ValueError::Kind);
    };
    if items.len() != count {
        return Err(ValueError::Kind);
    }
    items
        .iter()
        .map(|item| match item {
            ron::Value::Number(number) => number_as_f32(number).ok_or(ValueError::Kind),
            _ => Err(ValueError::Kind),
        })
        .collect()
}

fn vec2(value: &ron::Value) -> Result<[f32; 2], ValueError> {
    let values = floats(value, 2)?;
    Ok([values[0], values[1]])
}

fn vec3(value: &ron::Value) -> Result<[f32; 3], ValueError> {
    let values = floats(value, 3)?;
    Ok([values[0], values[1], values[2]])
}

fn vec4(value: &ron::Value) -> Result<[f32; 4], ValueError> {
    let values = floats(value, 4)?;
    Ok([values[0], values[1], values[2], values[3]])
}

fn number_as_i64(number: &ron::Number) -> Option<i64> {
    match number {
        ron::Number::I8(inner) => Some(i64::from(*inner)),
        ron::Number::I16(inner) => Some(i64::from(*inner)),
        ron::Number::I32(inner) => Some(i64::from(*inner)),
        ron::Number::I64(inner) => Some(*inner),
        ron::Number::U8(inner) => Some(i64::from(*inner)),
        ron::Number::U16(inner) => Some(i64::from(*inner)),
        ron::Number::U32(inner) => Some(i64::from(*inner)),
        ron::Number::U64(inner) => i64::try_from(*inner).ok(),
        ron::Number::F32(inner) => Some(f64::from(inner.get()) as i64),
        ron::Number::F64(inner) => Some(inner.get() as i64),
        _ => None,
    }
}

fn number_as_u32(number: &ron::Number) -> Option<u32> {
    match number {
        ron::Number::I8(inner) => u32::try_from(*inner).ok(),
        ron::Number::I16(inner) => u32::try_from(*inner).ok(),
        ron::Number::I32(inner) => u32::try_from(*inner).ok(),
        ron::Number::I64(inner) => u32::try_from(*inner).ok(),
        ron::Number::U8(inner) => Some(u32::from(*inner)),
        ron::Number::U16(inner) => Some(u32::from(*inner)),
        ron::Number::U32(inner) => Some(*inner),
        ron::Number::U64(inner) => u32::try_from(*inner).ok(),
        ron::Number::F32(inner) => Some(inner.get() as u32),
        ron::Number::F64(inner) => Some(inner.get() as u32),
        _ => None,
    }
}

fn number_as_f32(number: &ron::Number) -> Option<f32> {
    match number {
        ron::Number::I8(inner) => Some(f32::from(*inner)),
        ron::Number::I16(inner) => Some(f32::from(*inner)),
        ron::Number::I32(inner) => Some(*inner as f32),
        ron::Number::I64(inner) => Some(*inner as f32),
        ron::Number::U8(inner) => Some(f32::from(*inner)),
        ron::Number::U16(inner) => Some(f32::from(*inner)),
        ron::Number::U32(inner) => Some(*inner as f32),
        ron::Number::U64(inner) => Some(*inner as f32),
        ron::Number::F32(inner) => Some(inner.get()),
        ron::Number::F64(inner) => Some(inner.get() as f32),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueError {
    /// The value's shape does not match the field's kind.
    Kind,
    /// The field's component type cannot be created from fields.
    NotCreatable,
}

impl std::fmt::Display for ValueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Kind => write!(f, "value: field kind does not match"),
            Self::NotCreatable => write!(f, "value: component has no field constructor"),
        }
    }
}

impl std::error::Error for ValueError {}

/// Replaces every saved entity handle inside `value` (including inside an `Option`) with the live
/// entity `resolve` names. `false` when one names no node, which drops the whole field.
fn resolve_saved_entities(
    value: &mut FieldValue,
    resolve: &impl Fn(u32) -> Option<Entity>,
) -> bool {
    match value {
        FieldValue::Entity(saved) => match resolve(saved.index()) {
            Some(target) => {
                *saved = target;
                true
            }
            None => false,
        },
        FieldValue::Option(Some(inner)) => resolve_saved_entities(inner, resolve),
        _ => true,
    }
}

/// One node's project components, as `name -> field -> value`.
///
/// `scene_to_document` writes it back; a name the registry does not know is dropped with a
/// warning on load rather than failing the scene.
pub type Extensions = BTreeMap<String, BTreeMap<String, ron::Value>>;

/// Reads `entity`'s project components into `Extensions`.
///
/// An entity-valued field is written as the target's index from `entity_index`, or dropped when
/// `entity_index` has no entry (a target outside the saved node list).
pub fn read_extensions(
    scene: &Scene,
    entity: Entity,
    entity_index: impl Fn(Entity) -> Option<u32>,
    asset_path: impl Fn(AssetId) -> Option<String>,
) -> Extensions {
    let mut extensions = Extensions::new();
    let Ok(mask) = scene.components(entity) else {
        return extensions;
    };
    for id in mask.iter() {
        if id.is_engine() {
            continue;
        }
        let Some(schema) = crate::Scene::schema(id) else {
            continue;
        };
        let mut fields = BTreeMap::new();
        for field in schema.fields {
            let Some(value) = scene.get_field(entity, id, field) else {
                continue;
            };
            if field.kind == FieldKind::Entity {
                let FieldValue::Entity(target) = &value else {
                    continue;
                };
                let Some(index) = entity_index(*target) else {
                    continue;
                };
                fields.insert(
                    field.name.to_string(),
                    ron::Value::Number(u64::from(index).into()),
                );
                continue;
            }
            if field.kind == FieldKind::AssetId {
                let FieldValue::AssetId(id) = &value else {
                    continue;
                };
                let stored = asset_path(*id).unwrap_or_else(|| id.canonical());
                fields.insert(field.name.to_string(), ron::Value::String(stored));
                continue;
            }
            fields.insert(field.name.to_string(), to_ron(&value, field));
        }
        if !fields.is_empty() {
            extensions.insert(schema.name.to_string(), fields);
        }
    }
    extensions
}

/// A component type the loader could not place on an entity: a name no registry entry has, or a
/// value of the wrong kind. The loader reports these; the scene keeps the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionWarning {
    pub component: String,
    pub field: Option<String>,
    pub reason: &'static str,
}

/// Applies `extensions` to `entity` by schema. An unknown component name, or a field whose value
/// does not fit, is returned as a warning; everything else is inserted.
pub fn apply_extensions(
    scene: &mut Scene,
    entity: Entity,
    extensions: &Extensions,
    registry: &Registry,
    resolve_entity: impl Fn(u32) -> Option<Entity>,
) -> Vec<ExtensionWarning> {
    let mut warnings = Vec::new();
    for (name, fields) in extensions {
        let Some(id) = registry.id_named(name) else {
            warnings.push(ExtensionWarning {
                component: name.clone(),
                field: None,
                reason: "unknown component",
            });
            continue;
        };
        let Some(schema) = registry.schema(id) else {
            warnings.push(ExtensionWarning {
                component: name.clone(),
                field: None,
                reason: "unknown component",
            });
            continue;
        };
        push_component(
            scene,
            entity,
            id,
            schema,
            name,
            fields,
            registry,
            &resolve_entity,
            &mut warnings,
        );
    }
    warnings
}

fn push_component(
    scene: &mut Scene,
    entity: Entity,
    id: ComponentId,
    schema: &ComponentSchema,
    name: &str,
    fields: &BTreeMap<String, ron::Value>,
    registry: &Registry,
    resolve_entity: &impl Fn(u32) -> Option<Entity>,
    warnings: &mut Vec<ExtensionWarning>,
) {
    let mut values: Vec<(&'static FieldSchema, FieldValue)> = Vec::with_capacity(fields.len());
    for (field_name, raw) in fields {
        let Some(field) = schema.field(field_name) else {
            warnings.push(ExtensionWarning {
                component: name.to_string(),
                field: Some(field_name.clone()),
                reason: "unknown field",
            });
            continue;
        };
        match from_ron(raw, field) {
            Ok(mut value) => {
                if !resolve_saved_entities(&mut value, &resolve_entity) {
                    warnings.push(ExtensionWarning {
                        component: name.to_string(),
                        field: Some(field_name.clone()),
                        reason: "entity field names no node",
                    });
                    continue;
                }
                values.push((field, value));
            }
            Err(_) => warnings.push(ExtensionWarning {
                component: name.to_string(),
                field: Some(field_name.clone()),
                reason: "value does not match the field",
            }),
        }
    }
    let Some(make_column) = registry.make_column(id) else {
        warnings.push(ExtensionWarning {
            component: name.to_string(),
            field: None,
            reason: "component has no column factory",
        });
        return;
    };
    if scene.insert_value_with(entity, id, make_column, &values) == Ok(false) {
        warnings.push(ExtensionWarning {
            component: name.to_string(),
            field: None,
            reason: "component has no field constructor",
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, crate::Component)]
    #[component(name = "test_values", crate = crate)]
    struct Values {
        flag: bool,
        count: i32,
        ordinal: u32,
        ratio: f32,
        position: Vec3,
        rotation: Quat,
        label: String,
        material: AssetId,
        target: Option<Entity>,
        mode: crate::MotionType,
        spare: Option<f32>,
    }

    /// `Values` has no `Default`: a scene holds it only after `TestValues::from_field` builds one
    /// from the schema, so the fixture registers a defaulted mirror of the same shape.
    #[derive(Clone, Debug, PartialEq, crate::Component)]
    #[component(name = "test_values_dev", crate = crate, default = true)]
    struct Defaulted {
        flag: bool,
        count: i32,
        ordinal: u32,
        ratio: f32,
        position: Vec3,
        rotation: Quat,
        label: String,
        material: AssetId,
        target: Option<Entity>,
        mode: crate::MotionType,
        spare: Option<f32>,
    }

    impl Default for Defaulted {
        fn default() -> Self {
            Self {
                flag: false,
                count: 0,
                ordinal: 0,
                ratio: 0.0,
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                label: String::new(),
                material: AssetId([0; 16]),
                target: None,
                mode: crate::MotionType::Dynamic,
                spare: None,
            }
        }
    }

    fn schema() -> &'static ComponentSchema {
        crate::with_registry_mut(|registry| {
            registry.register::<Values>().unwrap();
            registry.register::<Defaulted>().unwrap();
        });
        <Values as crate::Component>::schema()
    }

    #[test]
    fn every_field_kind_roundtrips_through_ron() {
        let schema = schema();
        let value = Values {
            flag: true,
            count: -4,
            ordinal: 9,
            ratio: 0.75,
            position: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_y(0.5),
            label: "hello".to_string(),
            material: AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap(),
            target: Some(Entity::from_saved(5)),
            mode: crate::MotionType::Kinematic,
            spare: Some(2.5),
        };
        for field in schema.fields {
            let original = crate::Component::get_field(&value, field).unwrap();
            let ron = to_ron(&original, field);
            let parsed = from_ron(&ron, field).unwrap();
            // Entity handles carry a generation the format does not store; compare the slot.
            match (&original, &parsed) {
                (FieldValue::Entity(left), FieldValue::Entity(right)) => {
                    assert_eq!(left.index(), right.index(), "{}", field.name);
                }
                _ => assert_eq!(original, parsed, "{}", field.name),
            }
        }
    }

    #[test]
    fn a_value_of_the_wrong_kind_is_rejected() {
        let schema = schema();
        let ratio = schema.field("ratio").unwrap();
        assert!(from_ron(&ron::Value::Bool(true), ratio).is_err());
        let mode = schema.field("mode").unwrap();
        assert!(from_ron(&ron::Value::String("nope".into()), mode).is_err());
        assert!(from_ron(&ron::Value::String("kinematic".into()), mode).is_ok());
    }

    #[test]
    fn extensions_roundtrip_through_a_scene() {
        schema();
        let mut scene = Scene::new();
        let target = scene.spawn();
        let holder = scene.spawn();
        let mut fields = BTreeMap::new();
        fields.insert("ratio".to_string(), ron::Value::Number(0.25f64.into()));
        fields.insert(
            "target".to_string(),
            ron::Value::Number(u64::from(target.index()).into()),
        );
        let mut extensions = Extensions::new();
        extensions.insert("test_values_dev".to_string(), fields);

        let warnings = crate::with_registry(|registry| {
            apply_extensions(&mut scene, holder, &extensions, registry, |saved| {
                (saved == target.index()).then_some(target)
            })
        });
        assert!(warnings.is_empty(), "{warnings:?}");
        let values = scene.get::<Defaulted>(holder).unwrap().unwrap();
        assert_eq!(values.ratio, 0.25);
        assert_eq!(values.target, Some(target));

        let written = read_extensions(
            &scene,
            holder,
            |entity| Some(entity.index()),
            |id| Some(id.canonical()),
        );
        assert_eq!(
            written
                .get("test_values_dev")
                .and_then(|fields| fields.get("ratio"))
                .and_then(|value| match value {
                    ron::Value::Number(number) => match number {
                        ron::Number::F64(inner) => Some(inner.get()),
                        _ => None,
                    },
                    _ => None,
                }),
            Some(0.25)
        );
    }

    #[test]
    fn an_unknown_component_and_field_are_warnings() {
        crate::with_registry_mut(|registry| {
            registry.register::<Values>().unwrap();
        });
        let mut scene = Scene::new();
        let entity = scene.spawn();
        let mut fields = BTreeMap::new();
        fields.insert("ratio".to_string(), ron::Value::Number(0.5f64.into()));
        fields.insert("nope".to_string(), ron::Value::Unit);
        let mut extensions = Extensions::new();
        extensions.insert("test_values_dev".to_string(), fields);
        extensions.insert("elsewhere".to_string(), BTreeMap::new());
        let warnings = crate::with_registry(|registry| {
            apply_extensions(&mut scene, entity, &extensions, registry, |_| None)
        });
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        // The known field still landed.
        assert_eq!(
            scene
                .get::<Defaulted>(entity)
                .unwrap()
                .map(|values| values.ratio),
            Some(0.5)
        );
    }
}
