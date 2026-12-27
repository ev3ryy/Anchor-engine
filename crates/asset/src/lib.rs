#[cfg(feature = "alloc-metrics")]
#[global_allocator]
static ANCHOR_ALLOC: profile::TrackingAllocator<std::alloc::System> =
    profile::TrackingAllocator::new(std::alloc::System);

mod convert;
mod cook;
mod document;
mod gltf;
mod material;
mod mesh;
mod pak;
mod plugin_abi;
mod resolve;
mod service;
mod store;
mod table;
mod texture;

pub mod abi;
mod plugin;
pub mod tools;

/// Runtime asset index, generations, leases and file-backed tables.
pub mod runtime {
    pub use crate::service::AssetService;
    pub use crate::store::{AssetStore, locate_cooked_texture};
    pub use crate::table::{
        MaterialEntry, MaterialTable, MaterialView, MeshEntry, MeshTable,
    };
}

pub use abi::{
    AnchorAsset, AnchorAssetChange, AnchorAssetId, AnchorAssetMount, AnchorAssetReady,
    AnchorAssetRequest, AnchorAssetTaskResult, AnchorAssetTools, AnchorAssetView,
};
pub use service::AssetService as ServiceClient;
use std::collections::BTreeMap;
use std::path::Path;

pub use convert::{
    Loaded, document_to_scene, document_to_scene_with_camera, document_to_scene_with_report,
    scene_to_document, scene_to_document_with_camera, scene_to_document_with_lookup,
};
pub use cook::{cook, instantiate_or_recook};
pub use document::{Document, Node};
pub use gltf::{ImportReport, import_model};
pub use material::{
    Material, MaterialSampler, absolute_path, load_material, new_guid, parse_material, relative_to,
    resolve_stored, resolve_stored_in, save_material, scene_material_path,
};
pub use mesh::{parse as parse_mesh, read as read_mesh, write as write_mesh};
pub use pak::{Entry, Kind, Pak, PakFile};
use scene::AssetId;
pub use texture::{
    CookedImage, CookedTexture, ImportSettings, MipFilter, Preview, TextureUsage, ensure_cooked,
    import_path as texture_import_path, load_ktx2, parse_ktx2, prepare_color_texture, prepare_hdri,
    prepare_texture, preview as texture_preview, read_import_settings, thumbnail,
    write_import_settings,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Parse(String),
    Guid(String),
    UnknownAsset(String),
    Cycle(String),
    DuplicateId(u32),
    MissingParent(u32),
    MissingId(u32),
    NodeCycle(u32),
    Rotation(u32),
    PrefabRoot(String),
    PrefabChildren(u32),
    Cook(scene::cooked::Error),
    Pak(&'static str),
    Texture(String),
    Material(String),
    Mesh(String),
    Import(String),
    Script(String),
    /// A loose asset directory or package index could not be read.
    Index(String),
    /// A cooked scene was written against another schema version; the document must be migrated.
    SchemaVersion(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(message) => write!(f, "parse asset: {message}"),
            Self::Guid(message) => write!(f, "asset guid: {message}"),
            Self::UnknownAsset(path) => write!(f, "unknown asset {path}"),
            Self::Cycle(path) => write!(f, "prefab cycle at {path}"),
            Self::DuplicateId(id) => write!(f, "duplicate node {id}"),
            Self::MissingParent(id) => write!(f, "missing parent {id}"),
            Self::MissingId(id) => write!(f, "missing override target {id}"),
            Self::NodeCycle(id) => write!(f, "parent cycle at node {id}"),
            Self::Rotation(id) => write!(f, "node {id} rotation is not normalized"),
            Self::PrefabRoot(path) => write!(f, "prefab {path} must have one root"),
            Self::PrefabChildren(id) => write!(f, "prefab instance {id} has children"),
            Self::Cook(err) => write!(f, "{err}"),
            Self::Pak(message) => write!(f, "pak: {message}"),
            Self::Texture(message) => write!(f, "texture: {message}"),
            Self::Material(message) => write!(f, "material: {message}"),
            Self::Mesh(message) => write!(f, "mesh: {message}"),
            Self::Import(message) => write!(f, "import: {message}"),
            Self::Script(message) => write!(f, "script: {message}"),
            Self::Index(message) => write!(f, "asset index: {message}"),
            Self::SchemaVersion(message) => write!(f, "cooked scene: {message}; migrate the scene document"),
        }
    }
}

pub(crate) fn fresh_guid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&ticks.to_le_bytes());
    bytes[8..].copy_from_slice(&n.wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    scene::AssetId(bytes).canonical()
}

impl std::error::Error for Error {}

impl From<scene::cooked::Error> for Error {
    fn from(value: scene::cooked::Error) -> Self {
        Self::Cook(value)
    }
}

#[derive(Default)]
pub struct Assets {
    scenes: BTreeMap<String, Document>,
    ids: BTreeMap<String, AssetId>,
    paths: BTreeMap<AssetId, String>,
}

impl Assets {
    pub fn insert_scene(
        &mut self,
        path: impl Into<String>,
        document: Document,
    ) -> Result<(), Error> {
        let path = path.into();
        let id = self.bind(&path, &document.guid)?;
        self.ids.insert(path.clone(), id);
        self.scenes.insert(path, document);
        Ok(())
    }

    pub fn insert_material(&mut self, path: impl Into<String>, guid: &str) -> Result<(), Error> {
        let path = path.into();
        let id = self.bind(&path, guid)?;
        self.ids.insert(path, id);
        Ok(())
    }

    pub fn scene(&self, path: &str) -> Option<&Document> {
        self.scenes.get(path)
    }

    pub fn material(&self, reference: &str) -> Result<AssetId, Error> {
        if let Some(id) = AssetId::parse(reference) {
            return Ok(id);
        }
        self.ids
            .get(reference)
            .copied()
            .ok_or_else(|| Error::UnknownAsset(reference.to_string()))
    }

    pub fn path(&self, id: AssetId) -> Option<String> {
        self.paths.get(&id).cloned()
    }

    fn bind(&mut self, path: &str, guid: &str) -> Result<AssetId, Error> {
        let id = AssetId::parse(guid).ok_or_else(|| Error::Guid(guid.to_string()))?;
        self.paths.insert(id, path.to_string());
        Ok(id)
    }
}

pub fn parse_document(text: &str) -> Result<Document, Error> {
    document::parse(text).map_err(|err| Error::Parse(err.to_string()))
}

pub fn format_document(document: &Document) -> Result<String, Error> {
    document::format(document).map_err(|err| Error::Parse(err.to_string()))
}

pub fn write_pak(entries: &[Entry<'_>]) -> Result<scene::cooked::AlignedBytes, Error> {
    pak::write(entries)
}

pub fn open_pak(path: &Path) -> Result<PakFile, Error> {
    PakFile::open(path)
}

#[cfg(test)]
mod tests;
