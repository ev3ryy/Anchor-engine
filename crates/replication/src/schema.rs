//! Network schema, value quantization and validation against the scene registry.

use std::collections::BTreeMap;

use scene::{AssetId, ComponentId, FieldKind, FieldSchema, FieldValue, Quat, Vec2, Vec3, Vec4};

use crate::Error;
use crate::bits::{BitReader, BitWriter};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetId(pub u32);

impl NetId {
    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Epoch(pub u32);

impl Epoch {
    pub const ZERO: Self = Self(0);

    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArchetypeId(pub u16);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetComponentId(pub u16);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeltaMode {
    /// Send only the fields that differ from the baseline.
    #[default]
    Fields,
    /// Send the whole component when any field differs.
    Whole,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OwnerMode {
    #[default]
    World,
    Owner,
    All,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NetValue {
    Bool(bool),
    I32(i32),
    U32(u32),
    F32(f32),
    Vec2(Vec2),
    Vec3(Vec3),
    Vec4(Vec4),
    Quat(Quat),
    String(String),
    AssetId(AssetId),
    Enum(u32),
}

impl NetValue {
    pub fn from_field(value: &FieldValue) -> Result<Self, Error> {
        match value {
            FieldValue::Bool(v) => Ok(Self::Bool(*v)),
            FieldValue::I32(v) => Ok(Self::I32(*v)),
            FieldValue::U32(v) => Ok(Self::U32(*v)),
            FieldValue::F32(v) => Ok(Self::F32(*v)),
            FieldValue::Vec2(v) => Ok(Self::Vec2(*v)),
            FieldValue::Vec3(v) => Ok(Self::Vec3(*v)),
            FieldValue::Vec4(v) => Ok(Self::Vec4(*v)),
            FieldValue::Quat(v) => Ok(Self::Quat(*v)),
            FieldValue::String(v) => Ok(Self::String(v.clone())),
            FieldValue::AssetId(v) => Ok(Self::AssetId(*v)),
            FieldValue::Enum(v) => Ok(Self::Enum(*v)),
            FieldValue::Entity(_) | FieldValue::Option(_) => {
                Err(Error::Schema("field value kind is not replicable"))
            }
        }
    }

    pub fn to_field(&self) -> FieldValue {
        match self {
            Self::Bool(v) => FieldValue::Bool(*v),
            Self::I32(v) => FieldValue::I32(*v),
            Self::U32(v) => FieldValue::U32(*v),
            Self::F32(v) => FieldValue::F32(*v),
            Self::Vec2(v) => FieldValue::Vec2(*v),
            Self::Vec3(v) => FieldValue::Vec3(*v),
            Self::Vec4(v) => FieldValue::Vec4(*v),
            Self::Quat(v) => FieldValue::Quat(*v),
            Self::String(v) => FieldValue::String(v.clone()),
            Self::AssetId(v) => FieldValue::AssetId(*v),
            Self::Enum(v) => FieldValue::Enum(*v),
        }
    }

    pub fn kind(&self) -> FieldKind {
        match self {
            Self::Bool(_) => FieldKind::Bool,
            Self::I32(_) => FieldKind::I32,
            Self::U32(_) => FieldKind::U32,
            Self::F32(_) => FieldKind::F32,
            Self::Vec2(_) => FieldKind::Vec2,
            Self::Vec3(_) => FieldKind::Vec3,
            Self::Vec4(_) => FieldKind::Vec4,
            Self::Quat(_) => FieldKind::Quat,
            Self::String(_) => FieldKind::String,
            Self::AssetId(_) => FieldKind::AssetId,
            Self::Enum(_) => FieldKind::Enum,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quantizer {
    Bool,
    U32,
    I32,
    /// Raw IEEE-754 f32; non-finite values are rejected.
    F32,
    F32Quantized {
        min: f32,
        max: f32,
        bits: u8,
    },
    Vec2Quantized {
        min: Vec2,
        max: Vec2,
        bits: u8,
    },
    Vec3Quantized {
        min: Vec3,
        max: Vec3,
        bits: u8,
    },
    Vec4Quantized {
        min: Vec4,
        max: Vec4,
        bits: u8,
    },
    QuatSmall,
    Enum {
        bits: u8,
    },
    String {
        max_len: u16,
    },
    AssetId,
}

const MAX_STRING_LEN: u16 = 4096;

impl Quantizer {
    pub fn validate(&self) -> Result<(), Error> {
        match self {
            Self::Bool | Self::U32 | Self::I32 | Self::F32 | Self::QuatSmall | Self::AssetId => {
                Ok(())
            }
            Self::F32Quantized { min, max, bits } => validate_fixed(*min, *max, *bits),
            Self::Vec2Quantized { min, max, bits } => {
                validate_fixed(min.x, max.x, *bits)?;
                validate_fixed(min.y, max.y, *bits)
            }
            Self::Vec3Quantized { min, max, bits } => {
                validate_fixed(min.x, max.x, *bits)?;
                validate_fixed(min.y, max.y, *bits)?;
                validate_fixed(min.z, max.z, *bits)
            }
            Self::Vec4Quantized { min, max, bits } => {
                validate_fixed(min.x, max.x, *bits)?;
                validate_fixed(min.y, max.y, *bits)?;
                validate_fixed(min.z, max.z, *bits)?;
                validate_fixed(min.w, max.w, *bits)
            }
            Self::Enum { bits } => validate_bits(*bits),
            Self::String { max_len } => {
                if *max_len == 0 || *max_len > MAX_STRING_LEN {
                    return Err(Error::Schema("string limit out of range"));
                }
                Ok(())
            }
        }
    }

    pub fn compatible(&self, kind: FieldKind) -> bool {
        matches!(
            (self, kind),
            (Self::Bool, FieldKind::Bool)
                | (Self::U32, FieldKind::U32)
                | (Self::I32, FieldKind::I32)
                | (Self::F32 | Self::F32Quantized { .. }, FieldKind::F32)
                | (Self::Vec2Quantized { .. }, FieldKind::Vec2)
                | (Self::Vec3Quantized { .. }, FieldKind::Vec3)
                | (Self::Vec4Quantized { .. }, FieldKind::Vec4)
                | (Self::QuatSmall, FieldKind::Quat)
                | (Self::String { .. }, FieldKind::String)
                | (Self::AssetId, FieldKind::AssetId)
                | (Self::Enum { .. }, FieldKind::Enum)
        )
    }

    pub fn encode(&self, value: &NetValue, w: &mut BitWriter) -> Result<(), Error> {
        self.validate()?;
        match (self, value) {
            (Self::Bool, NetValue::Bool(v)) => {
                w.write_bit(*v);
            }
            (Self::U32, NetValue::U32(v)) => w.write_u32(*v)?,
            (Self::I32, NetValue::I32(v)) => w.write_u32(*v as u32)?,
            (Self::F32, NetValue::F32(v)) => {
                if !v.is_finite() {
                    return Err(Error::ValueOutOfRange);
                }
                w.write_u32(v.to_bits())?;
            }
            (Self::F32Quantized { min, max, bits }, NetValue::F32(v)) => {
                write_fixed(w, *v, *min, *max, *bits)?;
            }
            (Self::Vec2Quantized { min, max, bits }, NetValue::Vec2(v)) => {
                write_fixed(w, v.x, min.x, max.x, *bits)?;
                write_fixed(w, v.y, min.y, max.y, *bits)?;
            }
            (Self::Vec3Quantized { min, max, bits }, NetValue::Vec3(v)) => {
                write_fixed(w, v.x, min.x, max.x, *bits)?;
                write_fixed(w, v.y, min.y, max.y, *bits)?;
                write_fixed(w, v.z, min.z, max.z, *bits)?;
            }
            (Self::Vec4Quantized { min, max, bits }, NetValue::Vec4(v)) => {
                write_fixed(w, v.x, min.x, max.x, *bits)?;
                write_fixed(w, v.y, min.y, max.y, *bits)?;
                write_fixed(w, v.z, min.z, max.z, *bits)?;
                write_fixed(w, v.w, min.w, max.w, *bits)?;
            }
            (Self::QuatSmall, NetValue::Quat(v)) => {
                let len = v.length();
                if !v.is_finite() || len <= 1.0e-6 {
                    return Err(Error::ValueOutOfRange);
                }
                let q = *v / len;
                for comp in [q.x, q.y, q.z, q.w] {
                    let code = (comp.clamp(-1.0, 1.0) * 32767.0).round() as i32;
                    w.write_bits(code as i16 as u16 as u64, 16)?;
                }
            }
            (Self::Enum { bits }, NetValue::Enum(v)) => {
                if *bits < 32 && u64::from(*v) >= (1u64 << *bits) {
                    return Err(Error::ValueOutOfRange);
                }
                w.write_bits(u64::from(*v), *bits)?;
            }
            (Self::String { max_len }, NetValue::String(v)) => {
                let bytes = v.as_bytes();
                if bytes.len() > usize::from(*max_len) {
                    return Err(Error::ValueOutOfRange);
                }
                w.write_u16(bytes.len() as u16)?;
                w.write_bytes(bytes)?;
            }
            (Self::AssetId, NetValue::AssetId(v)) => {
                w.write_bytes(&v.0)?;
            }
            _ => return Err(Error::Schema("quantizer/value kind mismatch")),
        }
        Ok(())
    }

    pub fn decode(&self, r: &mut BitReader<'_>) -> Result<NetValue, Error> {
        self.validate()?;
        Ok(match self {
            Self::Bool => NetValue::Bool(r.read_bit()?),
            Self::U32 => NetValue::U32(r.read_u32()?),
            Self::I32 => NetValue::I32(r.read_u32()? as i32),
            Self::F32 => {
                let bits = r.read_u32()?;
                let value = f32::from_bits(bits);
                if !value.is_finite() {
                    return Err(Error::ValueOutOfRange);
                }
                NetValue::F32(value)
            }
            Self::F32Quantized { min, max, bits } => {
                NetValue::F32(read_fixed(r, *min, *max, *bits)?)
            }
            Self::Vec2Quantized { min, max, bits } => NetValue::Vec2(Vec2::new(
                read_fixed(r, min.x, max.x, *bits)?,
                read_fixed(r, min.y, max.y, *bits)?,
            )),
            Self::Vec3Quantized { min, max, bits } => NetValue::Vec3(Vec3::new(
                read_fixed(r, min.x, max.x, *bits)?,
                read_fixed(r, min.y, max.y, *bits)?,
                read_fixed(r, min.z, max.z, *bits)?,
            )),
            Self::Vec4Quantized { min, max, bits } => NetValue::Vec4(Vec4::new(
                read_fixed(r, min.x, max.x, *bits)?,
                read_fixed(r, min.y, max.y, *bits)?,
                read_fixed(r, min.z, max.z, *bits)?,
                read_fixed(r, min.w, max.w, *bits)?,
            )),
            Self::QuatSmall => {
                let mut comps = [0.0f32; 4];
                for comp in &mut comps {
                    let raw = r.read_bits(16)? as u16 as i16;
                    *comp = f32::from(raw) / 32767.0;
                }
                let q = Quat::from_xyzw(comps[0], comps[1], comps[2], comps[3]);
                let len = q.length();
                if !q.is_finite() || len <= 1.0e-6 {
                    return Err(Error::ValueOutOfRange);
                }
                NetValue::Quat(q / len)
            }
            Self::Enum { bits } => NetValue::Enum(r.read_bits(*bits)? as u32),
            Self::String { max_len } => {
                let len = usize::from(r.read_u16()?);
                if len > usize::from(*max_len) {
                    return Err(Error::Protocol("string exceeds field limit"));
                }
                let bytes = r.read_bytes(len)?;
                let text =
                    String::from_utf8(bytes).map_err(|_| Error::Protocol("invalid utf8 string"))?;
                NetValue::String(text)
            }
            Self::AssetId => {
                let bytes = r.read_bytes(16)?;
                let mut out = [0u8; 16];
                out.copy_from_slice(&bytes);
                NetValue::AssetId(AssetId(out))
            }
        })
    }

    /// Encodes then decodes the value so callers compare snapped values exactly.
    pub fn quantize(&self, value: &NetValue) -> Result<NetValue, Error> {
        let mut writer = BitWriter::new();
        self.encode(value, &mut writer)?;
        let bytes = writer.into_bytes();
        let mut reader = BitReader::new(&bytes);
        let out = self.decode(&mut reader)?;
        reader.finish()?;
        Ok(out)
    }
}

fn validate_bits(bits: u8) -> Result<(), Error> {
    if bits == 0 || bits > 32 {
        return Err(Error::Schema("quantization bits out of range"));
    }
    Ok(())
}

fn validate_fixed(min: f32, max: f32, bits: u8) -> Result<(), Error> {
    validate_bits(bits)?;
    if !min.is_finite() || !max.is_finite() || min >= max {
        return Err(Error::Schema("invalid quantization range"));
    }
    Ok(())
}

fn write_fixed(w: &mut BitWriter, value: f32, min: f32, max: f32, bits: u8) -> Result<(), Error> {
    if !value.is_finite() || value < min || value > max {
        return Err(Error::ValueOutOfRange);
    }
    let max_code = if bits == 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let normalized = f64::from(value - min) / f64::from(max - min);
    let code = (normalized * max_code as f64).round() as u64;
    w.write_bits(code, bits)?;
    Ok(())
}

fn read_fixed(r: &mut BitReader<'_>, min: f32, max: f32, bits: u8) -> Result<f32, Error> {
    let max_code = if bits == 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let code = r.read_bits(bits)?;
    let normalized = code as f64 / max_code as f64;
    Ok((f64::from(min) + normalized * f64::from(max - min)) as f32)
}

#[derive(Clone, Debug)]
pub struct NetFieldDef {
    pub id: u16,
    pub name: &'static str,
    pub quantizer: Quantizer,
}

impl NetFieldDef {
    pub fn new(id: u16, name: &'static str, quantizer: Quantizer) -> Self {
        Self {
            id,
            name,
            quantizer,
        }
    }
}

#[derive(Clone, Debug)]
pub struct NetComponentDef {
    pub id: NetComponentId,
    pub component: &'static str,
    pub fields: Vec<NetFieldDef>,
    pub delta: DeltaMode,
    pub owner: OwnerMode,
}

impl NetComponentDef {
    pub fn new(id: u16, component: &'static str, delta: DeltaMode, owner: OwnerMode) -> Self {
        Self {
            id: NetComponentId(id),
            component,
            fields: Vec::new(),
            delta,
            owner,
        }
    }

    pub fn field(mut self, id: u16, name: &'static str, quantizer: Quantizer) -> Self {
        self.fields.push(NetFieldDef::new(id, name, quantizer));
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct NetSchema {
    components: BTreeMap<u16, NetComponentDef>,
}

impl NetSchema {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_component(&mut self, def: NetComponentDef) -> Result<(), Error> {
        if self.components.contains_key(&def.id.0) {
            return Err(Error::Schema("duplicate net component id"));
        }
        if self
            .components
            .values()
            .any(|existing| existing.component == def.component)
        {
            return Err(Error::Schema("duplicate net component name"));
        }
        if def.fields.is_empty() {
            return Err(Error::Schema("net component has no fields"));
        }
        let mut field_ids = BTreeMap::new();
        for field in &def.fields {
            if field_ids.insert(field.id, field.name).is_some() {
                return Err(Error::Schema("duplicate net field id"));
            }
            if field_ids
                .values()
                .filter(|name| **name == field.name)
                .count()
                > 1
            {
                return Err(Error::Schema("duplicate net field name"));
            }
            field.quantizer.validate()?;
        }
        self.components.insert(def.id.0, def);
        Ok(())
    }

    pub fn components(&self) -> impl Iterator<Item = &NetComponentDef> {
        self.components.values()
    }

    pub fn hash(&self) -> [u8; 32] {
        use blake2::digest::Digest;

        let mut hasher = blake2::Blake2s256::new();
        Digest::update(&mut hasher, b"anchor-net-replication-schema-v1");
        for def in self.components.values() {
            Digest::update(&mut hasher, &def.id.0.to_le_bytes());
            Digest::update(&mut hasher, def.component.as_bytes());
            Digest::update(&mut hasher, &[def.delta as u8, def.owner as u8]);
            Digest::update(&mut hasher, &(def.fields.len() as u16).to_le_bytes());
            for field in &def.fields {
                Digest::update(&mut hasher, &field.id.to_le_bytes());
                Digest::update(&mut hasher, field.name.as_bytes());
                hash_quantizer(&mut hasher, &field.quantizer);
            }
        }
        let digest = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    pub fn resolve(&self) -> Result<ResolvedSchema, Error> {
        let hash = self.hash();
        scene::with_registry(|registry| {
            let mut components = BTreeMap::new();
            let mut by_scene = BTreeMap::new();
            for def in self.components.values() {
                let component_id = registry
                    .id_named(def.component)
                    .ok_or(Error::Schema("component is not registered in scene"))?;
                let scene_schema = registry
                    .schema(component_id)
                    .ok_or(Error::Schema("component schema missing"))?;
                let mut fields = BTreeMap::new();
                for field in &def.fields {
                    let scene_field: &'static FieldSchema = scene_schema
                        .field(field.name)
                        .ok_or(Error::Schema("field is not in scene schema"))?;
                    if !field.quantizer.compatible(scene_field.kind) {
                        return Err(Error::Schema("quantizer does not match field kind"));
                    }
                    let resolved = ResolvedField {
                        id: field.id,
                        schema: scene_field,
                        quantizer: field.quantizer,
                    };
                    if fields.insert(field.id, resolved).is_some() {
                        return Err(Error::Schema("duplicate field id"));
                    }
                }
                if by_scene.insert(component_id, def.id.0).is_some() {
                    return Err(Error::Schema(
                        "two net components map to one scene component",
                    ));
                }
                components.insert(
                    def.id.0,
                    ResolvedComponent {
                        id: def.id,
                        scene_id: component_id,
                        fields,
                        delta: def.delta,
                        owner: def.owner,
                    },
                );
            }
            Ok(ResolvedSchema {
                components,
                by_scene,
                hash,
            })
        })
    }
}

fn hash_quantizer(hasher: &mut blake2::Blake2s256, quantizer: &Quantizer) {
    use blake2::digest::Digest;

    match quantizer {
        Quantizer::Bool => {
            Digest::update(hasher, [0]);
        }
        Quantizer::U32 => {
            Digest::update(hasher, [1]);
        }
        Quantizer::I32 => {
            Digest::update(hasher, [2]);
        }
        Quantizer::F32 => {
            Digest::update(hasher, [3]);
        }
        Quantizer::F32Quantized { min, max, bits } => {
            Digest::update(hasher, [4]);
            Digest::update(hasher, min.to_bits().to_le_bytes());
            Digest::update(hasher, max.to_bits().to_le_bytes());
            Digest::update(hasher, [*bits]);
        }
        Quantizer::Vec2Quantized { min, max, bits } => {
            Digest::update(hasher, [5]);
            hash_vec(hasher, &min.to_array());
            hash_vec(hasher, &max.to_array());
            Digest::update(hasher, [*bits]);
        }
        Quantizer::Vec3Quantized { min, max, bits } => {
            Digest::update(hasher, [6]);
            hash_vec(hasher, &min.to_array());
            hash_vec(hasher, &max.to_array());
            Digest::update(hasher, [*bits]);
        }
        Quantizer::Vec4Quantized { min, max, bits } => {
            Digest::update(hasher, [7]);
            hash_vec(hasher, &min.to_array());
            hash_vec(hasher, &max.to_array());
            Digest::update(hasher, [*bits]);
        }
        Quantizer::QuatSmall => {
            Digest::update(hasher, [8]);
        }
        Quantizer::Enum { bits } => {
            Digest::update(hasher, [9, *bits]);
        }
        Quantizer::String { max_len } => {
            Digest::update(hasher, [10]);
            Digest::update(hasher, max_len.to_le_bytes());
        }
        Quantizer::AssetId => {
            Digest::update(hasher, [11]);
        }
    }
}

fn hash_vec(hasher: &mut blake2::Blake2s256, values: &[f32]) {
    use blake2::digest::Digest;

    for value in values {
        Digest::update(hasher, value.to_bits().to_le_bytes());
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedField {
    pub id: u16,
    pub schema: &'static FieldSchema,
    pub quantizer: Quantizer,
}

#[derive(Clone, Debug)]
pub struct ResolvedComponent {
    pub id: NetComponentId,
    pub scene_id: ComponentId,
    pub fields: BTreeMap<u16, ResolvedField>,
    pub delta: DeltaMode,
    pub owner: OwnerMode,
}

#[derive(Clone, Debug)]
pub struct ResolvedSchema {
    components: BTreeMap<u16, ResolvedComponent>,
    by_scene: BTreeMap<ComponentId, u16>,
    hash: [u8; 32],
}

impl ResolvedSchema {
    pub fn hash(&self) -> [u8; 32] {
        self.hash
    }

    pub fn component(&self, id: NetComponentId) -> Option<&ResolvedComponent> {
        self.components.get(&id.0)
    }

    pub fn component_by_scene(&self, id: ComponentId) -> Option<&ResolvedComponent> {
        let net_id = self.by_scene.get(&id)?;
        self.components.get(net_id)
    }

    pub fn components(&self) -> impl Iterator<Item = &ResolvedComponent> {
        self.components.values()
    }

    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }
}
