//! C-layout scene model packets shared by `anchor.scene/v1` and `anchor.editor/v1`.
//!
//! Layouts mirror `launcher/include/anchor.h`.

#![allow(non_camel_case_types)]

use std::mem::size_of;
use std::ptr;

use scene::{Entity, FieldValue};

pub use asset::abi::AnchorAssetId;

pub const FIELD_BOOL: u32 = 0;
pub const FIELD_I32: u32 = 1;
pub const FIELD_U32: u32 = 2;
pub const FIELD_F32: u32 = 3;
pub const FIELD_VEC2: u32 = 4;
pub const FIELD_VEC3: u32 = 5;
pub const FIELD_VEC4: u32 = 6;
pub const FIELD_QUAT: u32 = 7;
pub const FIELD_STRING: u32 = 8;
pub const FIELD_ASSET_ID: u32 = 9;
pub const FIELD_ENTITY: u32 = 10;
pub const FIELD_ENUM: u32 = 11;

pub const FIELD_OPTIONAL: u32 = 1 << 0;
pub const FIELD_NONE: u32 = 1 << 1;

pub const SCENE_RESET: u32 = 1 << 0;

pub const EDIT_SPAWN: u32 = 1;
pub const EDIT_DESPAWN: u32 = 2;
pub const EDIT_DUPLICATE: u32 = 3;
pub const EDIT_SET_PARENT: u32 = 4;
pub const EDIT_SET_TRANSFORM: u32 = 5;
pub const EDIT_SET_NAME: u32 = 6;
pub const EDIT_SET_FIELD: u32 = 7;
pub const EDIT_ADD_COMPONENT: u32 = 8;
pub const EDIT_REMOVE_COMPONENT: u32 = 9;
pub const EDIT_SET_GAME_CAMERA: u32 = 10;
pub const EDIT_RESTORE_SNAPSHOT: u32 = 11;

pub const EDIT_HAS_PARENT: u32 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorFieldValue {
    pub struct_size: u32,
    pub kind: u32,
    pub flags: u32,
    pub enum_variant: u32,
    pub integer: i64,
    pub real: [f32; 4],
    pub text: *const u8,
    pub text_len: u64,
    pub asset: AnchorAssetId,
    pub entity: u64,
}

impl Default for AnchorFieldValue {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: 0,
            flags: 0,
            enum_variant: 0,
            integer: 0,
            real: [0.0; 4],
            text: ptr::null(),
            text_len: 0,
            asset: AnchorAssetId::default(),
            entity: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorFieldModel {
    pub struct_size: u32,
    pub reserved: u32,
    pub name: *const u8,
    pub name_len: u64,
    pub value: AnchorFieldValue,
}

impl Default for AnchorFieldModel {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            reserved: 0,
            name: ptr::null(),
            name_len: 0,
            value: AnchorFieldValue::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorComponentModel {
    pub struct_size: u32,
    pub version: u32,
    pub key: *const u8,
    pub key_len: u64,
    pub fields: *const AnchorFieldModel,
    pub field_count: u32,
    pub reserved: u32,
}

impl Default for AnchorComponentModel {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            version: 0,
            key: ptr::null(),
            key_len: 0,
            fields: ptr::null(),
            field_count: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorEntityModel {
    pub struct_size: u32,
    pub flags: u32,
    pub entity: u64,
    pub parent: u64,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub components: *const AnchorComponentModel,
    pub component_count: u32,
    pub reserved: u32,
}

impl Default for AnchorEntityModel {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            flags: 0,
            entity: 0,
            parent: 0,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            components: ptr::null(),
            component_count: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorSceneSnapshot {
    pub struct_size: u32,
    pub flags: u32,
    pub revision: u64,
    pub world: u64,
    pub game_camera: u64,
    pub entities: *const AnchorEntityModel,
    pub entity_count: u32,
    pub reserved: u32,
}

impl Default for AnchorSceneSnapshot {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            flags: 0,
            revision: 0,
            world: 0,
            game_camera: 0,
            entities: ptr::null(),
            entity_count: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorSceneChanges {
    pub struct_size: u32,
    pub flags: u32,
    pub revision: u64,
    pub world: u64,
    pub removed: *const u64,
    pub removed_count: u32,
    pub reserved0: u32,
    pub upserts: *const AnchorEntityModel,
    pub upsert_count: u32,
    pub reserved1: u32,
}

impl Default for AnchorSceneChanges {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            flags: 0,
            revision: 0,
            world: 0,
            removed: ptr::null(),
            removed_count: 0,
            reserved0: 0,
            upserts: ptr::null(),
            upsert_count: 0,
            reserved1: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorSceneEdit {
    pub struct_size: u32,
    pub kind: u32,
    pub entity: u64,
    pub parent: u64,
    pub flags: u32,
    pub reserved: u32,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub component: *const u8,
    pub component_len: u64,
    pub field: *const u8,
    pub field_len: u64,
    pub value: AnchorFieldValue,
}

impl Default for AnchorSceneEdit {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: 0,
            entity: 0,
            parent: 0,
            flags: 0,
            reserved: 0,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            component: ptr::null(),
            component_len: 0,
            field: ptr::null(),
            field_len: 0,
            value: AnchorFieldValue::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorSceneEditResult {
    pub struct_size: u32,
    pub status: i32,
    pub changed: u32,
    pub reserved: u32,
    pub revision: u64,
    pub world: u64,
    pub undo_token: u64,
    pub created: *const u64,
    pub created_count: u32,
    pub reserved2: u32,
}

impl Default for AnchorSceneEditResult {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            status: 0,
            changed: 0,
            reserved: 0,
            revision: 0,
            world: 0,
            undo_token: 0,
            created: ptr::null(),
            created_count: 0,
            reserved2: 0,
        }
    }
}

const _: () = {
    assert!(size_of::<AnchorFieldValue>() == 80);
    assert!(std::mem::offset_of!(AnchorFieldValue, entity) == 72);
    assert!(size_of::<AnchorFieldModel>() == 104);
    assert!(std::mem::offset_of!(AnchorFieldModel, value) == 24);
    assert!(size_of::<AnchorComponentModel>() == 40);
    assert!(std::mem::offset_of!(AnchorComponentModel, reserved) == 36);
    assert!(size_of::<AnchorEntityModel>() == 80);
    assert!(std::mem::offset_of!(AnchorEntityModel, reserved) == 76);
    assert!(size_of::<AnchorSceneSnapshot>() == 48);
    assert!(std::mem::offset_of!(AnchorSceneSnapshot, reserved) == 44);
    assert!(size_of::<AnchorSceneChanges>() == 56);
    assert!(std::mem::offset_of!(AnchorSceneChanges, reserved1) == 52);
    assert!(size_of::<AnchorSceneEdit>() == 184);
    assert!(std::mem::offset_of!(AnchorSceneEdit, value) == 104);
    assert!(size_of::<AnchorSceneEditResult>() == 56);
    assert!(std::mem::offset_of!(AnchorSceneEditResult, reserved2) == 52);
};

/// Owns the byte and struct buffers behind a snapshot or delta packet.
pub struct SceneArena {
    strings: Vec<Box<[u8]>>,
    fields: Vec<AnchorFieldModel>,
    components: Vec<AnchorComponentModel>,
    component_ranges: Vec<(usize, usize)>,
    entities: Vec<AnchorEntityModel>,
    entity_ranges: Vec<(usize, usize)>,
    removed: Vec<u64>,
    pub snapshot: AnchorSceneSnapshot,
    pub changes: AnchorSceneChanges,
}

impl Default for SceneArena {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneArena {
    pub fn new() -> Self {
        Self {
            strings: Vec::new(),
            fields: Vec::new(),
            components: Vec::new(),
            component_ranges: Vec::new(),
            entities: Vec::new(),
            entity_ranges: Vec::new(),
            removed: Vec::new(),
            snapshot: AnchorSceneSnapshot::default(),
            changes: AnchorSceneChanges::default(),
        }
    }

    fn clear_entities(&mut self) {
        self.strings.clear();
        self.fields.clear();
        self.components.clear();
        self.component_ranges.clear();
        self.entities.clear();
        self.entity_ranges.clear();
    }

    fn string(&mut self, bytes: &[u8]) -> (*const u8, u64) {
        if bytes.is_empty() {
            return (ptr::null(), 0);
        }
        let boxed: Box<[u8]> = bytes.to_vec().into_boxed_slice();
        let ptr = boxed.as_ptr();
        let len = boxed.len() as u64;
        self.strings.push(boxed);
        (ptr, len)
    }

    pub fn encode_value(&mut self, value: &FieldValue) -> AnchorFieldValue {
        let mut out = AnchorFieldValue::default();
        match value {
            FieldValue::Option(inner) => {
                out.flags |= FIELD_OPTIONAL;
                match inner {
                    Some(inner) => {
                        let mut encoded = self.encode_value(inner);
                        encoded.flags |= FIELD_OPTIONAL;
                        return encoded;
                    }
                    None => {
                        out.flags |= FIELD_NONE;
                        return out;
                    }
                }
            }
            FieldValue::Bool(value) => {
                out.kind = FIELD_BOOL;
                out.integer = i64::from(*value);
            }
            FieldValue::I32(value) => {
                out.kind = FIELD_I32;
                out.integer = i64::from(*value);
            }
            FieldValue::U32(value) => {
                out.kind = FIELD_U32;
                out.integer = i64::from(*value);
            }
            FieldValue::F32(value) => {
                out.kind = FIELD_F32;
                out.real[0] = *value;
            }
            FieldValue::Vec2(value) => {
                out.kind = FIELD_VEC2;
                out.real = [value.x, value.y, 0.0, 0.0];
            }
            FieldValue::Vec3(value) => {
                out.kind = FIELD_VEC3;
                out.real = [value.x, value.y, value.z, 0.0];
            }
            FieldValue::Vec4(value) => {
                out.kind = FIELD_VEC4;
                out.real = [value.x, value.y, value.z, value.w];
            }
            FieldValue::Quat(value) => {
                out.kind = FIELD_QUAT;
                out.real = [value.x, value.y, value.z, value.w];
            }
            FieldValue::String(value) => {
                out.kind = FIELD_STRING;
                let (text, len) = self.string(value.as_bytes());
                out.text = text;
                out.text_len = len;
            }
            FieldValue::AssetId(value) => {
                out.kind = FIELD_ASSET_ID;
                out.asset = AnchorAssetId { bytes: value.0 };
            }
            FieldValue::Entity(value) => {
                out.kind = FIELD_ENTITY;
                out.entity = value.packed();
            }
            FieldValue::Enum(value) => {
                out.kind = FIELD_ENUM;
                out.enum_variant = *value;
                out.integer = i64::from(*value);
            }
        }
        out
    }

    fn encode_entities(&mut self, entities: &[crate::edit::EntityModel]) {
        for model in entities {
            let parent_present = model.parent.is_some();
            let parent = model.parent.map_or(0, |parent| parent.packed());
            let entity_start = self.components.len();
            for component in &model.components {
                let (key, key_len) = self.string(component.key.as_bytes());
                let field_start = self.fields.len();
                for field in &component.fields {
                    let (name, name_len) = self.string(field.name.as_bytes());
                    let value = self.encode_value(&field.value);
                    self.fields.push(AnchorFieldModel {
                        struct_size: size_of::<AnchorFieldModel>() as u32,
                        reserved: 0,
                        name,
                        name_len,
                        value,
                    });
                }
                let field_count = self.fields.len() - field_start;
                self.component_ranges.push((field_start, field_count));
                self.components.push(AnchorComponentModel {
                    struct_size: size_of::<AnchorComponentModel>() as u32,
                    version: u32::from(component.version),
                    key,
                    key_len,
                    fields: ptr::null(),
                    field_count: field_count as u32,
                    reserved: 0,
                });
            }
            let component_count = self.components.len() - entity_start;
            self.entity_ranges.push((entity_start, component_count));
            self.entities.push(AnchorEntityModel {
                struct_size: size_of::<AnchorEntityModel>() as u32,
                flags: u32::from(parent_present),
                entity: model.entity.packed(),
                parent,
                translation: model.translation.to_array(),
                rotation: model.rotation.to_array(),
                scale: model.scale.to_array(),
                components: ptr::null(),
                component_count: component_count as u32,
                reserved: 0,
            });
        }
        // Ranges are recorded in the same order as their parent vectors.
        for (index, (start, count)) in self.component_ranges.iter().enumerate() {
            if let Some(component) = self.components.get_mut(index) {
                component.fields = if *count == 0 {
                    ptr::null()
                } else {
                    // SAFETY: fields is fully populated before pointers are taken.
                    unsafe { self.fields.as_ptr().add(*start) }
                };
                let _ = component;
            }
        }
        for (index, (start, count)) in self.entity_ranges.iter().enumerate() {
            let base = self.components.as_ptr();
            if let Some(entity) = self.entities.get_mut(index) {
                entity.components = if *count == 0 {
                    ptr::null()
                } else {
                    if base.is_null() {
                        ptr::null()
                    } else {
                        // SAFETY: components is fully populated before pointers are taken.
                        unsafe { base.add(*start) }
                    }
                };
            }
        }
    }

    pub fn fill_snapshot(&mut self, model: &crate::edit::SceneModel) -> AnchorSceneSnapshot {
        self.clear_entities();
        self.encode_entities(&model.entities);
        self.snapshot = AnchorSceneSnapshot {
            struct_size: size_of::<AnchorSceneSnapshot>() as u32,
            flags: 0,
            revision: model.revision,
            world: model.world,
            game_camera: model.game_camera.map_or(0, |entity| entity.packed()),
            entities: if self.entities.is_empty() {
                ptr::null()
            } else {
                self.entities.as_ptr()
            },
            entity_count: self.entities.len() as u32,
            reserved: 0,
        };
        self.snapshot
    }

    pub fn fill_changes(&mut self, changes: &crate::edit::SceneChanges) -> AnchorSceneChanges {
        self.clear_entities();
        self.encode_entities(&changes.upserts);
        self.removed.clear();
        self.removed
            .extend(changes.removed.iter().map(|entity| entity.packed()));
        self.changes = AnchorSceneChanges {
            struct_size: size_of::<AnchorSceneChanges>() as u32,
            flags: if changes.reset { SCENE_RESET } else { 0 },
            revision: changes.revision,
            world: changes.world,
            removed: if self.removed.is_empty() {
                ptr::null()
            } else {
                self.removed.as_ptr()
            },
            removed_count: self.removed.len() as u32,
            reserved0: 0,
            upserts: if self.entities.is_empty() {
                ptr::null()
            } else {
                self.entities.as_ptr()
            },
            upsert_count: self.entities.len() as u32,
            reserved1: 0,
        };
        self.changes
    }
}

pub unsafe fn bytes<'a>(data: *const u8, len: u64) -> Result<&'a [u8], ()> {
    if len > isize::MAX as u64 {
        return Err(());
    }
    if len == 0 {
        return Ok(&[]);
    }
    if data.is_null() {
        return Err(());
    }
    // SAFETY: callers borrow string bytes for the call/phase.
    Ok(unsafe { std::slice::from_raw_parts(data, len as usize) })
}

pub unsafe fn text<'a>(data: *const u8, len: u64) -> Result<&'a str, ()> {
    // SAFETY: same borrow rules as bytes.
    let bytes = unsafe { bytes(data, len) }?;
    std::str::from_utf8(bytes).map_err(|_| ())
}

pub fn decode_value(value: &AnchorFieldValue) -> Result<FieldValue, ()> {
    if value.struct_size < size_of::<AnchorFieldValue>() as u32 {
        return Err(());
    }
    if value.flags & FIELD_OPTIONAL != 0 {
        if value.flags & FIELD_NONE != 0 {
            return Ok(FieldValue::Option(None));
        }
        let mut inner = *value;
        inner.flags &= !FIELD_OPTIONAL;
        return Ok(FieldValue::Option(Some(Box::new(decode_value(&inner)?))));
    }
    Ok(match value.kind {
        FIELD_BOOL => FieldValue::Bool(value.integer != 0),
        FIELD_I32 => FieldValue::I32(i32::try_from(value.integer).map_err(|_| ())?),
        FIELD_U32 => FieldValue::U32(u32::try_from(value.integer).map_err(|_| ())?),
        FIELD_F32 => FieldValue::F32(value.real[0]),
        FIELD_VEC2 => FieldValue::Vec2(scene::Vec2::new(value.real[0], value.real[1])),
        FIELD_VEC3 => FieldValue::Vec3(scene::Vec3::new(
            value.real[0],
            value.real[1],
            value.real[2],
        )),
        FIELD_VEC4 => FieldValue::Vec4(scene::Vec4::new(
            value.real[0],
            value.real[1],
            value.real[2],
            value.real[3],
        )),
        FIELD_QUAT => {
            let rotation = scene::Quat::from_xyzw(
                value.real[0],
                value.real[1],
                value.real[2],
                value.real[3],
            );
            if !rotation.is_finite() || rotation.length_squared() < 1.0e-16 {
                return Err(());
            }
            FieldValue::Quat(rotation.normalize())
        }
        FIELD_STRING => FieldValue::String(
            // SAFETY: value.text is borrowed for the call and UTF-8 checked.
            unsafe { text(value.text, value.text_len) }?.to_string(),
        ),
        FIELD_ASSET_ID => FieldValue::AssetId(scene::AssetId(value.asset.bytes)),
        FIELD_ENTITY => FieldValue::Entity(Entity::unpacked(value.entity).ok_or(())?),
        FIELD_ENUM => FieldValue::Enum(value.enum_variant),
        _ => return Err(()),
    })
}

pub fn string_ptr(data: &[u8]) -> (*const u8, u64) {
    if data.is_empty() {
        (ptr::null(), 0)
    } else {
        (data.as_ptr(), data.len() as u64)
    }
}
