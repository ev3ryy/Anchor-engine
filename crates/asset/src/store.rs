use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(not(windows))]
use memmap2::Mmap;
use scene::AssetId;

use crate::abi::*;
use crate::pak::{Kind, Pak};
#[cfg(not(windows))]
use crate::pak::PakFile;
use crate::Error;

pub(crate) const KTX2_IDENTIFIER: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];

pub(crate) struct DirectoryEntry {
    pub path: PathBuf,
    pub kind: u32,
}

struct PakEntry {
    kind: u32,
    offset: usize,
    len: usize,
}

#[derive(Clone)]
pub(crate) enum Backing {
    #[cfg(not(windows))]
    Mapped(Arc<Mmap>),
    Owned(Arc<[u8]>),
}

impl Backing {
    fn bytes(&self) -> &[u8] {
        match self {
            #[cfg(not(windows))]
            Self::Mapped(map) => map,
            Self::Owned(bytes) => bytes,
        }
    }
}

enum SourceData {
    Directory {
        entries: BTreeMap<AssetId, DirectoryEntry>,
    },
    Pak {
        backing: Backing,
        entries: BTreeMap<AssetId, PakEntry>,
    },
}

struct MountedSource {
    key: PathBuf,
    generation: u64,
    data: SourceData,
}

pub(crate) enum Location {
    File(PathBuf),
    Bytes {
        backing: Backing,
        offset: usize,
        len: usize,
    },
}

pub(crate) struct EntryLookup {
    pub kind: u32,
    pub generation: u64,
    pub source_key: PathBuf,
    pub location: Location,
}

#[derive(Clone)]
pub(crate) enum Payload {
    Owned(Arc<[u8]>),
    Bytes {
        backing: Backing,
        offset: usize,
        len: usize,
    },
}

impl Payload {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Bytes {
                backing,
                offset,
                len,
            } => {
                let all = backing.bytes();
                &all[*offset..*offset + *len]
            }
        }
    }
}

pub(crate) struct BlobRecord {
    pub kind: u32,
    payload: Payload,
    lease_count: u32,
    retired: bool,
}

pub(crate) struct Acquired {
    pub kind: u32,
    pub generation: u64,
    pub lease: u64,
    pub ptr: *const u8,
    pub len: usize,
}

#[derive(Default)]
pub struct AssetStore {
    sources: Vec<MountedSource>,
    next_generation: u64,
    records: BTreeMap<(AssetId, u64), BlobRecord>,
    current: BTreeMap<AssetId, u64>,
    leases: HashMap<u64, (AssetId, u64)>,
    next_lease: u64,
}

impl AssetStore {
    pub fn mount(&mut self, path: &Path) -> Result<AnchorAssetMount, Error> {
        let key = crate::absolute_path(path);
        let (kind, entries_count, data) = if key.is_dir() {
            let entries = scan_directory(&key)?;
            let count = entries.len() as u64;
            (
                MOUNT_DIRECTORY,
                count,
                SourceData::Directory { entries },
            )
        } else if key.is_file() {
            // Windows keeps a mapped section locked against replacement; packages are copied
            // there so an active old generation cannot block a new package file.
            #[cfg(windows)]
            let backing = {
                let bytes = std::fs::read(&key).map_err(|err| Error::Index(err.to_string()))?;
                Backing::Owned(Arc::from(bytes.into_boxed_slice()))
            };
            #[cfg(not(windows))]
            let backing = {
                let file = PakFile::open(&key)?;
                Backing::Mapped(Arc::new(file.into_map()))
            };
            let (entries, count) = {
                let pak = Pak::parse(backing.bytes())?;
                pak.validate()?;
                let list = pak.list()?;
                let mut entries = BTreeMap::new();
                for (id, pak_kind) in list {
                    let (_, offset, len) = pak.locate(id)?;
                    entries.insert(
                        id,
                        PakEntry {
                            kind: pak_kind_to_abi(pak_kind),
                            offset,
                            len,
                        },
                    );
                }
                let count = entries.len() as u64;
                (entries, count)
            };
            (
                MOUNT_PAK,
                count,
                SourceData::Pak { backing, entries },
            )
        } else {
            return Err(Error::Index(format!("source does not exist: {}", key.display())));
        };

        let generation = self.next_generation.saturating_add(1).max(1);
        self.next_generation = generation;
        if let Some(index) = self.sources.iter().position(|source| source.key == key) {
            let old = self.sources[index].generation;
            self.retire_generation(old);
            self.sources[index] = MountedSource {
                key,
                generation,
                data,
            };
        } else {
            self.sources.push(MountedSource {
                key,
                generation,
                data,
            });
        }
        Ok(AnchorAssetMount {
            struct_size: std::mem::size_of::<AnchorAssetMount>() as u32,
            kind,
            generation,
            entries: entries_count,
        })
    }

    pub fn unmount(&mut self, path: &Path) -> Result<(), Error> {
        let key = crate::absolute_path(path);
        let Some(index) = self.sources.iter().position(|source| source.key == key) else {
            return Ok(());
        };
        let source = self.sources.remove(index);
        self.retire_generation(source.generation);
        Ok(())
    }

    pub(crate) fn lookup(&self, id: AssetId) -> Option<EntryLookup> {
        for source in self.sources.iter().rev() {
            match &source.data {
                SourceData::Directory { entries, .. } => {
                    if let Some(entry) = entries.get(&id) {
                        return Some(EntryLookup {
                            kind: entry.kind,
                            generation: source.generation,
                            source_key: source.key.clone(),
                            location: Location::File(entry.path.clone()),
                        });
                    }
                }
                SourceData::Pak { backing, entries } => {
                    if let Some(entry) = entries.get(&id) {
                        return Some(EntryLookup {
                            kind: entry.kind,
                            generation: source.generation,
                            source_key: source.key.clone(),
                            location: Location::Bytes {
                                backing: backing.clone(),
                                offset: entry.offset,
                                len: entry.len,
                            },
                        });
                    }
                }
            }
        }
        None
    }

    pub(crate) fn has_current_record(&self, id: AssetId, generation: u64) -> bool {
        self.current.get(&id) == Some(&generation)
            && self.records.contains_key(&(id, generation))
    }

    pub(crate) fn source_generation(&self, source_key: &Path) -> Option<u64> {
        self.sources
            .iter()
            .find(|source| source.key == source_key)
            .map(|source| source.generation)
    }

    pub(crate) fn publish(
        &mut self,
        id: AssetId,
        generation: u64,
        kind: u32,
        payload: Payload,
    ) -> Result<u64, Status> {
        if self.current.get(&id) == Some(&generation)
            && self.records.contains_key(&(id, generation))
        {
            return Ok(generation);
        }
        if let Some(previous) = self.current.get(&id).copied() {
            if previous != generation {
                self.retire_record(id, previous);
            }
        }
        self.records.insert(
            (id, generation),
            BlobRecord {
                kind,
                payload,
                lease_count: 0,
                retired: false,
            },
        );
        self.current.insert(id, generation);
        Ok(generation)
    }

    fn retire_record(&mut self, id: AssetId, generation: u64) {
        let key = (id, generation);
        if let Some(record) = self.records.get_mut(&key) {
            record.retired = true;
        }
        if self
            .records
            .get(&key)
            .is_some_and(|record| record.lease_count == 0)
        {
            self.records.remove(&key);
        }
    }

    fn retire_generation(&mut self, generation: u64) {
        let current: Vec<AssetId> = self
            .current
            .iter()
            .filter(|(_, value)| **value == generation)
            .map(|(id, _)| *id)
            .collect();
        for id in current {
            self.current.remove(&id);
        }
        let keys: Vec<(AssetId, u64)> = self
            .records
            .keys()
            .copied()
            .filter(|(_, record_generation)| *record_generation == generation)
            .collect();
        for key in keys {
            if let Some(record) = self.records.get_mut(&key) {
                record.retired = true;
            }
            if self
                .records
                .get(&key)
                .is_some_and(|record| record.lease_count == 0)
            {
                self.records.remove(&key);
            }
        }
    }

    pub(crate) fn acquire(
        &mut self,
        id: AssetId,
        generation: u64,
    ) -> Result<Acquired, Status> {
        let target = if generation == 0 {
            self.current.get(&id).copied().ok_or(MISSING)?
        } else {
            generation
        };
        let record = self
            .records
            .get(&(id, target))
            .ok_or_else(|| {
                if self.current.get(&id).is_some_and(|current| *current > target) {
                    STALE
                } else {
                    MISSING
                }
            })?;
        let kind = record.kind;
        let bytes = record.payload.bytes();
        let ptr = bytes.as_ptr();
        let len = bytes.len();
        let record = self
            .records
            .get_mut(&(id, target))
            .ok_or(MISSING)?;
        record.lease_count = record.lease_count.saturating_add(1);
        let lease = self.next_lease;
        self.next_lease = self.next_lease.wrapping_add(1).max(1);
        self.leases.insert(lease, (id, target));
        Ok(Acquired {
            kind,
            generation: target,
            lease,
            ptr,
            len,
        })
    }

    pub(crate) fn release(&mut self, lease: u64) -> Result<(), Status> {
        let (id, generation) = self.leases.remove(&lease).ok_or(INVALID)?;
        let key = (id, generation);
        let record = self.records.get_mut(&key).ok_or(INVALID)?;
        record.lease_count = record.lease_count.saturating_sub(1);
        if record.retired && record.lease_count == 0 {
            self.records.remove(&key);
        }
        Ok(())
    }
}

pub(crate) fn validate_blob(kind: u32, path: &Path, bytes: &[u8]) -> Result<(), Status> {
    if bytes.is_empty() && kind != KIND_BLOB {
        return Err(ERROR);
    }
    match kind {
        KIND_MATERIAL => {
            let text = std::str::from_utf8(bytes).map_err(|_| ERROR)?;
            crate::parse_material(text).map(|_| ()).map_err(|_| ERROR)
        }
        KIND_MESH => crate::parse_mesh(bytes).map(|_| ()).map_err(|_| ERROR),
        KIND_TEXTURE => {
            let is_ktx2 = bytes.starts_with(&KTX2_IDENTIFIER)
                || path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("ktx2"));
            if is_ktx2 {
                crate::parse_ktx2(bytes).map(|_| ()).map_err(|_| ERROR)
            } else {
                Ok(())
            }
        }
        KIND_SCENE | KIND_PREFAB => {
            let textual = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("ron")
                        || extension.eq_ignore_ascii_case("prefab")
                });
            if textual {
                let text = std::str::from_utf8(bytes).map_err(|_| ERROR)?;
                crate::parse_document(text).map(|_| ()).map_err(|_| ERROR)
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

pub(crate) fn map_io_error(error: &std::io::Error) -> Status {
    match error.kind() {
        std::io::ErrorKind::NotFound => MISSING,
        _ => ERROR,
    }
}

/// Locates an existing cooked KTX2 for a loose texture source without compiling or rewriting it.
/// Cooking and sidecar creation belong to `asset::tools`.
pub fn locate_cooked_texture(source: &Path) -> Result<crate::CookedTexture, Error> {
    let sidecar = crate::texture::import_path(source);
    let text = std::fs::read_to_string(&sidecar).map_err(|err| Error::Texture(err.to_string()))?;
    let settings: crate::ImportSettings = ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(&text)
        .map_err(|err| Error::Texture(err.to_string()))?;
    let id = AssetId::parse(&settings.guid).ok_or_else(|| Error::Guid(settings.guid.clone()))?;
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let ktx2 = directory.join(format!("{stem}.ktx2"));
    let thumb = directory.join(format!("{stem}.thumb"));
    if !ktx2.is_file() {
        return Err(Error::Texture(format!(
            "{} is not cooked; run cook_texture",
            source.display()
        )));
    }
    Ok(crate::CookedTexture {
        id,
        ktx2,
        thumb,
        rebuilt: false,
    })
}

fn pak_kind_to_abi(kind: Kind) -> u32 {
    match kind {
        Kind::Scene => KIND_SCENE,
        Kind::Prefab => KIND_PREFAB,
        Kind::Texture => KIND_TEXTURE,
        Kind::Mesh => KIND_MESH,
        Kind::Material => KIND_MATERIAL,
    }
}

pub(crate) fn abi_kind_to_pak(kind: u32) -> Result<Kind, Error> {
    match kind {
        KIND_SCENE => Ok(Kind::Scene),
        KIND_PREFAB => Ok(Kind::Prefab),
        KIND_TEXTURE => Ok(Kind::Texture),
        KIND_MESH => Ok(Kind::Mesh),
        KIND_MATERIAL => Ok(Kind::Material),
        _ => Err(Error::Pak("unknown asset kind")),
    }
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let read = std::fs::read_dir(&directory)
            .map_err(|err| Error::Index(format!("read {}: {err}", directory.display())))?;
        let mut children = Vec::new();
        for entry in read {
            let entry = entry.map_err(|err| Error::Index(err.to_string()))?;
            children.push(entry.path());
        }
        children.sort();
        for path in children {
            if path.is_dir() {
                directories.push(path);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(())
}

/// Indexes a loose asset directory: scene/material documents expose their guids, sidecars map
/// imported textures to their cooked KTX2, and scene tables map material/mesh guids to files.
pub(crate) fn scan_directory(root: &Path) -> Result<BTreeMap<AssetId, DirectoryEntry>, Error> {
    let mut files = Vec::new();
    collect_files(root, &mut files)?;
    let mut entries: BTreeMap<AssetId, DirectoryEntry> = BTreeMap::new();
    let mut table_refs: Vec<(AssetId, PathBuf, u32)> = Vec::new();
    let mut cooked_scenes: Vec<(AssetId, PathBuf)> = Vec::new();

    for path in &files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("");
        if name.ends_with(".import.ron") {
            let Some(source_name) = name.strip_suffix(".import.ron") else {
                continue;
            };
            let Some(parent) = path.parent() else {
                continue;
            };
            let source = parent.join(source_name);
            if let Ok(Some(settings)) = crate::texture::read_import_settings(&source)
                && let Some(id) = AssetId::parse(&settings.guid)
            {
                let cooked = parent
                    .join("cooked")
                    .join(format!("{}.ktx2", id.canonical()));
                if cooked.is_file() {
                    entries
                        .entry(id)
                        .or_insert(DirectoryEntry {
                            path: cooked,
                            kind: KIND_TEXTURE,
                        });
                } else if source.is_file() {
                    entries
                        .entry(id)
                        .or_insert(DirectoryEntry {
                            path: source,
                            kind: KIND_TEXTURE,
                        });
                }
            }
            continue;
        }
        match extension.to_ascii_lowercase().as_str() {
            "ron" | "prefab" => {
                let Ok(text) = std::fs::read_to_string(path) else {
                    continue;
                };
                if let Ok(material) = crate::parse_material(&text) {
                    if let Some(id) = AssetId::parse(&material.guid) {
                        entries
                            .entry(id)
                            .or_insert(DirectoryEntry {
                                path: path.clone(),
                                kind: KIND_MATERIAL,
                            });
                    }
                    continue;
                }
                let Ok(document) = crate::parse_document(&text) else {
                    continue;
                };
                let Some(id) = AssetId::parse(&document.guid) else {
                    continue;
                };
                let kind = if extension.eq_ignore_ascii_case("prefab") {
                    KIND_PREFAB
                } else {
                    KIND_SCENE
                };
                entries
                    .entry(id)
                    .or_insert(DirectoryEntry {
                        path: path.clone(),
                        kind,
                    });
                let directory = path.parent().unwrap_or_else(|| Path::new("."));
                for (guid, stored) in &document.materials {
                    if let Some(asset) = AssetId::parse(guid) {
                        let resolved = crate::resolve_stored_in(stored, &[directory, root]);
                        if resolved.is_file() {
                            table_refs.push((asset, resolved, KIND_MATERIAL));
                        }
                    }
                }
                for (guid, stored) in &document.meshes {
                    if let Some(asset) = AssetId::parse(guid) {
                        let resolved = crate::resolve_stored_in(stored, &[directory, root]);
                        if resolved.is_file() {
                            table_refs.push((asset, resolved, KIND_MESH));
                        }
                    }
                }
            }
            "mesh" => {
                if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
                    && let Some(id) = AssetId::parse(stem)
                {
                    entries
                        .entry(id)
                        .or_insert(DirectoryEntry {
                            path: path.clone(),
                            kind: KIND_MESH,
                        });
                }
            }
            "ktx2" => {
                if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
                    && let Some(id) = AssetId::parse(stem)
                {
                    entries
                        .entry(id)
                        .or_insert(DirectoryEntry {
                            path: path.clone(),
                            kind: KIND_TEXTURE,
                        });
                }
            }
            "scene" => {
                if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
                    && let Some(id) = AssetId::parse(stem)
                {
                    cooked_scenes.push((id, path.clone()));
                }
            }
            _ => {}
        }
    }
    for (id, path, kind) in table_refs {
        entries
            .entry(id)
            .or_insert(DirectoryEntry { path, kind });
    }
    for (id, path) in cooked_scenes {
        entries.entry(id).or_insert(DirectoryEntry {
            path,
            kind: KIND_SCENE,
        });
    }
    Ok(entries)
}
