use std::fmt;

/// What a [`FieldSchema`] holds. The vocabulary the inspector, `.ron` extensions and Lua defs
/// share; it is not serialized with a scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldKind {
    Bool,
    I32,
    U32,
    F32,
    Vec2,
    Vec3,
    Vec4,
    Quat,
    String,
    AssetId,
    Entity,
    Enum,
    Nested,
}

/// One field of a component, as the inspector, schema consumers and Lua see it.
///
/// Metadata lives in memory only. Adding a field to this list never breaks an existing scene:
/// files are read by component name and schema version, and a field a blob does not carry reads
/// as `Default`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldSchema {
    pub name: &'static str,
    pub kind: FieldKind,
    /// Names of the values a [`FieldKind::Enum`] field accepts, by discriminant. Empty means the
    /// field has no names and the dynamic path writes and reads the raw number.
    pub variants: &'static [&'static str],
    /// The field is `Option<T>`, so an absent dynamic value means `None`, not an error.
    pub optional: bool,
}

impl FieldSchema {
    pub const fn new(name: &'static str, kind: FieldKind) -> Self {
        Self {
            name,
            kind,
            variants: &[],
            optional: false,
        }
    }

    pub const fn variants(mut self, variants: &'static [&'static str]) -> Self {
        self.variants = variants;
        self
    }

    pub const fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    /// Inspector label: the field name with underscores turned into spaces.
    pub fn label(&self) -> String {
        self.name.replace('_', " ")
    }

    /// The discriminant for a variant name, or `None` when the name is not one of the field's.
    pub fn variant_kind(&self, name: &str) -> Option<u32> {
        let index = self.variants.iter().position(|variant| *variant == name)?;
        u32::try_from(index).ok()
    }

    /// The name for a discriminant, or `None` when the field has no name for it.
    pub fn variant_name(&self, kind: u32) -> Option<&'static str> {
        self.variants.get(kind as usize).copied()
    }
}

/// A component's stable name, its schema version and its fields.
///
/// `name` is what `.ron` and cooked files write; the numeric [`super::ComponentId`] is a runtime
/// handle and never appears in a file. `version` is bumped by hand on an incompatible field
/// change; a scene written with another version is an explicit error. Field metadata is not
/// serialized, so adding a field does not bump the version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentSchema {
    pub name: &'static str,
    pub version: u16,
    pub fields: &'static [FieldSchema],
}

impl ComponentSchema {
    pub const fn new(name: &'static str, version: u16, fields: &'static [FieldSchema]) -> Self {
        Self {
            name,
            version,
            fields,
        }
    }

    pub fn field(&self, name: &str) -> Option<&'static FieldSchema> {
        self.fields.iter().find(|field| field.name == name)
    }

    /// FNV-1a hash of the field names, kinds and flags, stored in a cooked scene.
    ///
    /// It covers what the format serializes, so a field added or retyped within one schema
    /// version invalidates a cooked blob. Enum variant names are editor/Lua metadata and are
    /// deliberately excluded: renaming one must not force a rebuild.
    pub fn hash(&self) -> u64 {
        fn absorb(hash: &mut u64, bytes: &[u8]) {
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x100_0000_01b3);
            }
        }
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        absorb(&mut hash, self.name.as_bytes());
        absorb(&mut hash, &self.version.to_le_bytes());
        for field in self.fields {
            absorb(&mut hash, field.name.as_bytes());
            absorb(&mut hash, kind_tag(field.kind));
            absorb(&mut hash, &[field.optional as u8]);
        }
        hash
    }
}

fn kind_tag(kind: FieldKind) -> &'static [u8] {
    match kind {
        FieldKind::Bool => b"bool\0",
        FieldKind::I32 => b"i32\0",
        FieldKind::U32 => b"u32\0",
        FieldKind::F32 => b"f32\0",
        FieldKind::Vec2 => b"vec2\0",
        FieldKind::Vec3 => b"vec3\0",
        FieldKind::Vec4 => b"vec4\0",
        FieldKind::Quat => b"quat\0",
        FieldKind::String => b"string\0",
        FieldKind::AssetId => b"asset_id\0",
        FieldKind::Entity => b"entity\0",
        FieldKind::Enum => b"enum\0",
        FieldKind::Nested => b"nested\0",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No component with that name is registered. A project that owns the component did not
    /// register it before the scene loaded.
    UnknownName,
    UnknownField,
    /// The field exists but the value came from a different schema version.
    Version,
    /// The numeric id was never issued by the registry.
    UnknownId,
    /// The column's value type is not the one the caller expects.
    TypeMismatch,
    /// A project component was registered twice.
    Duplicate,
    /// All 256 ids are in use.
    Full,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownName => write!(f, "component: unknown component name"),
            Self::UnknownField => write!(f, "component: unknown field"),
            Self::Version => write!(f, "component: schema version mismatch"),
            Self::UnknownId => write!(f, "component: id was never registered"),
            Self::TypeMismatch => write!(f, "component: component type mismatch"),
            Self::Duplicate => write!(f, "component: component registered twice"),
            Self::Full => write!(f, "component: no free component ids"),
        }
    }
}

impl std::error::Error for Error {}
