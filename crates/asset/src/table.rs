//! File-backed material and mesh tables shared by the windowed launch and the runtime service.
//!
//! GPU residency stays with the consumer; these tables own only paths, parsed documents and
//! change flags.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use scene::{AssetId, MeshData};

#[derive(Clone, Debug)]
pub struct MaterialEntry {
    pub path: PathBuf,
    pub document: crate::Material,
    pub error: Option<String>,
    pub gpu_dirty: bool,
    pub albedo_dirty: bool,
    pub normal_dirty: bool,
    pub orm_dirty: bool,
}

#[derive(Clone, Debug)]
pub struct MaterialView {
    pub id: AssetId,
    pub path: PathBuf,
    pub document: crate::Material,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct MaterialTable {
    entries: HashMap<AssetId, MaterialEntry>,
    reads: u32,
    status: Option<String>,
}

impl MaterialTable {
    pub fn reads(&self) -> u32 {
        self.reads
    }

    pub fn get(&self, id: AssetId) -> Option<&MaterialEntry> {
        self.entries.get(&id)
    }

    pub fn get_mut(&mut self, id: AssetId) -> Option<&mut MaterialEntry> {
        self.entries.get_mut(&id)
    }

    pub fn entries(&self) -> impl Iterator<Item = (AssetId, &MaterialEntry)> {
        self.entries.iter().map(|(id, entry)| (*id, entry))
    }

    pub fn dirty_ids(&self) -> Vec<AssetId> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.gpu_dirty && entry.error.is_none())
            .map(|(id, _)| *id)
            .collect()
    }

    pub fn views(&self) -> Vec<MaterialView> {
        let mut views: Vec<_> = self
            .entries
            .iter()
            .map(|(id, entry)| MaterialView {
                id: *id,
                path: entry.path.clone(),
                document: entry.document.clone(),
                error: entry.error.clone(),
            })
            .collect();
        views.sort_by_key(|view| view.id);
        views
    }

    pub fn files(&self) -> Vec<(AssetId, PathBuf)> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.error.is_none() && !entry.path.as_os_str().is_empty())
            .map(|(id, entry)| (*id, entry.path.clone()))
            .collect()
    }

    pub fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    pub fn note(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.status.is_none() {
            self.status = Some(message);
        }
    }

    pub fn texture_sources(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for entry in self.entries.values() {
            if entry.error.is_some() || entry.path.as_os_str().is_empty() {
                continue;
            }
            let directory = entry.path.parent().unwrap_or_else(|| Path::new("."));
            for relative in [
                &entry.document.albedo,
                &entry.document.normal,
                &entry.document.orm,
            ] {
                let Some(relative) = relative else {
                    continue;
                };
                paths.push(crate::resolve_stored(relative, directory));
            }
        }
        paths
    }

    pub fn path_matches(&self, id: AssetId, path: &Path) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|entry| entry.path == crate::absolute_path(path))
    }

    pub fn retain(&mut self, keep: impl Fn(AssetId, &MaterialEntry) -> bool) -> Vec<AssetId> {
        let drop: Vec<AssetId> = self
            .entries
            .iter()
            .filter(|(id, entry)| !keep(**id, entry))
            .map(|(id, _)| *id)
            .collect();
        for id in &drop {
            self.entries.remove(id);
        }
        drop
    }

    pub fn insert_loaded_doc(&mut self, id: AssetId, path: &Path, document: crate::Material) {
        self.reads += 1;
        self.insert_loaded(id, path, document);
    }

    pub fn insert_failed(&mut self, id: AssetId, path: &Path, message: String) {
        self.note(message.clone());
        self.fail(id, path, message);
    }

    /// Reads the file. A later [`load_if_absent`] for the same id does not.
    pub fn load(&mut self, path: &Path) -> Result<AssetId, String> {
        self.reads += 1;
        let document = crate::load_material(path).map_err(|err| err.to_string())?;
        let id = AssetId::parse(&document.guid)
            .ok_or_else(|| format!("asset guid: {}", document.guid))?;
        self.insert_loaded(id, path, document);
        Ok(id)
    }

    pub fn load_if_absent(&mut self, id: AssetId, path: &Path) -> Result<(), String> {
        if self.entries.contains_key(&id) {
            return Ok(());
        }
        self.reads += 1;
        match crate::load_material(path) {
            Ok(document) => {
                self.insert_loaded(id, path, document);
                Ok(())
            }
            Err(err) => {
                self.fail(id, path, err.to_string());
                Err(err.to_string())
            }
        }
    }

    pub fn edit(
        &mut self,
        path: &Path,
        document: &crate::Material,
        write_disk: bool,
    ) -> Result<AssetId, String> {
        let id = AssetId::parse(&document.guid)
            .ok_or_else(|| format!("asset guid: {}", document.guid))?;
        if write_disk {
            crate::save_material(path, document).map_err(|err| err.to_string())?;
        }
        let (albedo_changed, normal_changed, orm_changed) = self
            .entries
            .get(&id)
            .map(|entry| {
                (
                    entry.document.albedo != document.albedo,
                    entry.document.normal != document.normal,
                    entry.document.orm != document.orm,
                )
            })
            .unwrap_or((true, true, true));
        let path = crate::absolute_path(path);
        match self.entries.get_mut(&id) {
            Some(entry) => {
                entry.path = path;
                entry.document = document.clone();
                entry.error = None;
                entry.gpu_dirty = true;
                entry.albedo_dirty |= albedo_changed;
                entry.normal_dirty |= normal_changed;
                entry.orm_dirty |= orm_changed;
            }
            None => {
                self.entries.insert(
                    id,
                    MaterialEntry {
                        path,
                        document: document.clone(),
                        error: None,
                        gpu_dirty: true,
                        albedo_dirty: true,
                        normal_dirty: true,
                        orm_dirty: true,
                    },
                );
            }
        }
        Ok(id)
    }

    pub fn mark_missing(&mut self, id: AssetId) {
        if self.entries.contains_key(&id) {
            return;
        }
        self.fail(
            id,
            Path::new(""),
            format!("missing path {}", id.canonical()),
        );
    }

    fn insert_loaded(&mut self, id: AssetId, path: &Path, document: crate::Material) {
        self.entries.insert(
            id,
            MaterialEntry {
                path: crate::absolute_path(path),
                document,
                error: None,
                gpu_dirty: true,
                albedo_dirty: true,
                normal_dirty: true,
                orm_dirty: true,
            },
        );
    }

    fn fail(&mut self, id: AssetId, path: &Path, message: String) {
        self.note(message.clone());
        self.entries.insert(
            id,
            MaterialEntry {
                path: if path.as_os_str().is_empty() {
                    PathBuf::new()
                } else {
                    crate::absolute_path(path)
                },
                document: crate::Material::white(id.canonical()),
                error: Some(message),
                gpu_dirty: false,
                albedo_dirty: false,
                normal_dirty: false,
                orm_dirty: false,
            },
        );
    }
}

pub struct MeshEntry {
    pub path: PathBuf,
    pub data: MeshData,
    queued: bool,
}

#[derive(Default)]
pub struct MeshTable {
    entries: HashMap<AssetId, MeshEntry>,
}

impl MeshTable {
    pub fn get(&self, id: AssetId) -> Option<&MeshData> {
        self.entries.get(&id).map(|entry| &entry.data)
    }

    pub fn path(&self, id: AssetId) -> Option<&Path> {
        self.entries.get(&id).map(|entry| entry.path.as_path())
    }

    pub fn entries(&self) -> impl Iterator<Item = (AssetId, &Path, &MeshData)> {
        self.entries
            .iter()
            .map(|(id, entry)| (*id, entry.path.as_path(), &entry.data))
    }

    pub fn files(&self) -> Vec<(AssetId, PathBuf)> {
        self.entries
            .iter()
            .map(|(id, entry)| (*id, entry.path.clone()))
            .collect()
    }

    pub fn path_matches(&self, id: AssetId, path: &Path) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|entry| entry.path == path)
    }

    pub fn retain(&mut self, keep: impl Fn(AssetId, &MeshEntry) -> bool) -> Vec<AssetId> {
        let drop: Vec<AssetId> = self
            .entries
            .iter()
            .filter(|(id, entry)| !keep(**id, entry))
            .map(|(id, _)| *id)
            .collect();
        for id in &drop {
            self.entries.remove(id);
        }
        drop
    }

    pub fn insert_loaded(&mut self, id: AssetId, path: &Path, data: MeshData) {
        if self.entries.contains_key(&id) {
            return;
        }
        self.entries.insert(
            id,
            MeshEntry {
                path: path.to_path_buf(),
                data,
                queued: false,
            },
        );
    }

    /// Hands each not-yet-queued mesh to the GPU consumer without cloning its data.
    pub fn upload_pending(&mut self, mut upload: impl FnMut(AssetId, &MeshData)) {
        for (id, entry) in &mut self.entries {
            if entry.queued {
                continue;
            }
            upload(*id, &entry.data);
            entry.queued = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_ensure_does_not_read_the_file() {
        let directory =
            std::env::temp_dir().join(format!("engine-mat-cache-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("white.mat.ron");
        let material = crate::Material::white(crate::new_guid());
        crate::save_material(&path, &material).unwrap();
        let mut table = MaterialTable::default();
        let id = table.load(&path).unwrap();
        assert_eq!(table.reads(), 1);
        table.load_if_absent(id, &path).unwrap();
        assert_eq!(table.reads(), 1);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
