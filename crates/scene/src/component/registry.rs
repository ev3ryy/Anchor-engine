use std::sync::{OnceLock, RwLock};

use super::schema::{ComponentSchema, Error};
use crate::Component;

/// Components a scene can hold. The mask is four `u64` words, so the registry never issues an id
/// past this.
pub const MAX_COMPONENTS: u16 = 256;

/// Ids below this belong to the engine; a project's components are issued from here upward.
pub const FIRST_PROJECT_ID: u16 = 32;

/// A runtime handle for one component type.
///
/// Never written to a file: scenes store [`ComponentKey`] and a schema version. The id is stable
/// only within a process; it indexes the scene's column array and sets one mask bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct ComponentId(u16);

impl ComponentId {
    #[allow(non_upper_case_globals)]
    pub const Name: Self = Self(0);
    #[allow(non_upper_case_globals)]
    pub const Mesh: Self = Self(1);
    #[allow(non_upper_case_globals)]
    pub const Camera: Self = Self(2);
    #[allow(non_upper_case_globals)]
    pub const Light: Self = Self(3);
    #[allow(non_upper_case_globals)]
    pub const Environment: Self = Self(4);
    #[allow(non_upper_case_globals)]
    pub const Collider: Self = Self(5);
    #[allow(non_upper_case_globals)]
    pub const RigidBody: Self = Self(6);
    #[allow(non_upper_case_globals)]
    pub const Character: Self = Self(7);
    #[allow(non_upper_case_globals)]
    pub const Script: Self = Self(8);
    #[allow(non_upper_case_globals)]
    pub const AudioSource: Self = Self(9);
    #[allow(non_upper_case_globals)]
    pub const AudioListener: Self = Self(10);
    #[allow(non_upper_case_globals)]
    pub const ParticleEmitter: Self = Self(11);
    #[allow(non_upper_case_globals)]
    pub const Animator: Self = Self(12);
    #[allow(non_upper_case_globals)]
    pub const JointAttachment: Self = Self(13);

    /// The engine's components in registration order. Ids match the associated constants.
    pub const ENGINE: [Self; 14] = [
        Self::Name,
        Self::Mesh,
        Self::Camera,
        Self::Light,
        Self::Environment,
        Self::Collider,
        Self::RigidBody,
        Self::Character,
        Self::Script,
        Self::AudioSource,
        Self::AudioListener,
        Self::ParticleEmitter,
        Self::Animator,
        Self::JointAttachment,
    ];

    pub const fn from_raw(raw: u16) -> Option<Self> {
        if raw < MAX_COMPONENTS {
            Some(Self(raw))
        } else {
            None
        }
    }

    /// Column index and mask bit position.
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// One bit for [`crate::ComponentMask`].
    pub const fn bit(self) -> u64 {
        1 << (self.0 % 64)
    }

    /// Index of the `u64` word in [`crate::ComponentMask`].
    pub const fn word(self) -> usize {
        (self.0 / 64) as usize
    }

    pub const fn raw(self) -> u16 {
        self.0
    }

    /// Ids used by the engine's own components, which the mask and cooked format assume.
    pub const fn is_engine(self) -> bool {
        self.0 < FIRST_PROJECT_ID
    }

    /// The engine's ids, in registration order.
    pub fn engine_ids() -> impl Iterator<Item = Self> {
        Self::ENGINE.into_iter()
    }

    /// File-form names of the engine's components, indexed like [`Self::ENGINE`].
    pub const ENGINE_NAMES: [&'static str; 14] = [
        "name",
        "mesh",
        "camera",
        "light",
        "environment",
        "collider",
        "rigid_body",
        "character",
        "script",
        "audio_source",
        "audio_listener",
        "particle_emitter",
        "animator",
        "joint_attachment",
    ];

    /// The engine id a stored component name names, or `None` for a project component.
    pub fn for_engine_name(name: &str) -> Option<Self> {
        let index = Self::ENGINE_NAMES.iter().position(|known| *known == name)?;
        ComponentId::from_raw(u16::try_from(index).ok()?)
    }
}

/// A component's stable, snake_case name. Files store this; the registry maps it to a live id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentKey(&'static str);

impl ComponentKey {
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for ComponentKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Which component types exist this run, and what each one's schema is.
///
/// Registration order decides ids, so the engine's components must be registered first and in
/// [`register_engine_components`]'s order. A project adds its own through
/// [`crate::with_registry_mut`] before the first scene loads.
#[derive(Default)]
pub struct Registry {
    schemas: Vec<Option<&'static ComponentSchema>>,
    /// Factories for the dynamic path, which may create a column before the first typed insert.
    columns: Vec<Option<fn() -> Box<dyn super::ErasedColumn>>>,
    next_project: u16,
}

impl Registry {
    pub fn new() -> Self {
        Self {
            schemas: vec![None; MAX_COMPONENTS as usize],
            columns: vec![None; MAX_COMPONENTS as usize],
            next_project: FIRST_PROJECT_ID,
        }
    }

    /// Registers `T` under its key. Registering the same key twice returns the existing id, so
    /// engine registration and test helpers are idempotent.
    pub fn register<T: Component>(&mut self) -> Result<ComponentId, Error> {
        let id = self.register_schema(T::schema())?;
        self.set_factory(id, T::make_column);
        Ok(id)
    }

    pub fn register_schema(
        &mut self,
        schema: &'static ComponentSchema,
    ) -> Result<ComponentId, Error> {
        if let Some(engine) = engine_slot(schema.name) {
            let slot = self.schemas.get_mut(engine.index()).ok_or(Error::Full)?;
            if slot.is_some_and(|stored| stored.name != schema.name) {
                return Err(Error::Duplicate);
            }
            *slot = Some(schema);
            return Ok(engine);
        }
        if let Some(id) = self.find(schema.name) {
            return Ok(id);
        }
        if self.next_project as usize >= self.schemas.len() {
            return Err(Error::Full);
        }
        let id = ComponentId(self.next_project);
        self.next_project += 1;
        let slot = self.schemas.get_mut(id.index()).ok_or(Error::Full)?;
        *slot = Some(schema);
        Ok(id)
    }

    /// A factory for a fresh column of `id`, for the dynamic path; `None` when the id is not
    /// registered.
    pub fn make_column(&self, id: ComponentId) -> Option<fn() -> Box<dyn super::ErasedColumn>> {
        self.columns.get(id.index()).copied().flatten()
    }

    fn set_factory(&mut self, id: ComponentId, make: fn() -> Box<dyn super::ErasedColumn>) {
        if let Some(slot) = self.columns.get_mut(id.index()) {
            *slot = Some(make);
        }
    }

    pub fn id_of(&self, key: ComponentKey) -> Option<ComponentId> {
        self.find(key.as_str())
    }

    /// The id registered under `name`, for a consumer that only has the name at runtime.
    pub fn id_named(&self, name: &str) -> Option<ComponentId> {
        self.find(name)
    }

    pub fn schema(&self, id: ComponentId) -> Option<&'static ComponentSchema> {
        self.schemas.get(id.index()).copied().flatten()
    }

    pub fn key_of(&self, id: ComponentId) -> Option<ComponentKey> {
        self.schema(id).map(|schema| ComponentKey::new(schema.name))
    }

    /// Every registered component, engine first, in id order.
    pub fn iter(&self) -> impl Iterator<Item = (ComponentId, &'static ComponentSchema)> + '_ {
        self.schemas
            .iter()
            .enumerate()
            .filter_map(|(index, schema)| {
                let schema = schema.as_ref()?;
                ComponentId::from_raw(u16::try_from(index).ok()?).map(|id| (id, *schema))
            })
    }

    pub fn len(&self) -> usize {
        self.schemas
            .iter()
            .filter(|schema| schema.is_some())
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn find(&self, name: &str) -> Option<ComponentId> {
        self.schemas.iter().enumerate().find_map(|(index, schema)| {
            let schema = schema.as_ref()?;
            if schema.name != name {
                return None;
            }
            ComponentId::from_raw(u16::try_from(index).ok()?)
        })
    }
}

fn engine_slot(name: &str) -> Option<ComponentId> {
    let index = match name {
        "name" => 0,
        "mesh" => 1,
        "camera" => 2,
        "light" => 3,
        "environment" => 4,
        "collider" => 5,
        "rigid_body" => 6,
        "character" => 7,
        "script" => 8,
        "audio_source" => 9,
        "audio_listener" => 10,
        "particle_emitter" => 11,
        "animator" => 12,
        "joint_attachment" => 13,
        _ => return None,
    };
    Some(ComponentId(index))
}

/// Registers the engine's built-in components. Called once when the process registry is
/// created; ids are the associated constants on [`ComponentId`].
pub fn register_engine_components(registry: &mut Registry) {
    use crate::components::{
        Animator, AudioListener, AudioSource, Camera, Character, Collider, Environment,
        JointAttachment, Light, MeshRenderer, Name, ParticleEmitter, RigidBody, Script,
    };
    let _ = registry.register::<Name>();
    let _ = registry.register::<MeshRenderer>();
    let _ = registry.register::<Camera>();
    let _ = registry.register::<Light>();
    let _ = registry.register::<Environment>();
    let _ = registry.register::<Collider>();
    let _ = registry.register::<RigidBody>();
    let _ = registry.register::<Character>();
    let _ = registry.register::<Script>();
    let _ = registry.register::<AudioSource>();
    let _ = registry.register::<AudioListener>();
    let _ = registry.register::<ParticleEmitter>();
    let _ = registry.register::<Animator>();
    let _ = registry.register::<JointAttachment>();
}

fn global() -> &'static RwLock<Registry> {
    static GLOBAL: OnceLock<RwLock<Registry>> = OnceLock::new();
    GLOBAL.get_or_init(|| {
        let mut registry = Registry::new();
        register_engine_components(&mut registry);
        RwLock::new(registry)
    })
}

/// Reads the process registry. Panics only if a thread panicked while holding the write lock,
/// which no caller can trigger: every write is a short, infallible registration.
pub fn with_registry<R>(f: impl FnOnce(&Registry) -> R) -> R {
    let guard = global().read().unwrap_or_else(|poison| poison.into_inner());
    f(&guard)
}

/// Registers components into the process registry. `app::run` calls this with
/// [`crate::Project::register_components`]-style registration before the first scene exists.
pub fn with_registry_mut<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    let mut guard = global()
        .write()
        .unwrap_or_else(|poison| poison.into_inner());
    f(&mut guard)
}

/// `key`'s id, or `None` if the component was never registered.
pub fn id_of(key: ComponentKey) -> Option<ComponentId> {
    with_registry(|registry| registry.id_of(key))
}

/// `key`'s id, registering the component on first use so a test or a late plugin cannot index a
/// column that does not exist. Projects register explicitly in `Project::register_components`;
/// this path only keeps a missing registration from panicking.
pub(crate) fn id_of_or_register<T: Component>() -> ComponentId {
    if let Some(id) = id_of(T::KEY) {
        return id;
    }
    with_registry_mut(|registry| {
        registry
            .register::<T>()
            .expect("component registry has room for 256 component types")
    })
}
