use std::collections::HashMap;
use std::path::{Path, PathBuf};

use scene::{AssetId, MeshData};

pub struct Entry {
    pub path: PathBuf,
    pub data: MeshData,
    queued: bool,
}

#[derive(Default)]
pub struct MeshTable {
    entries: HashMap<AssetId, Entry>,
}

impl MeshTable {
    pub fn get(&self, id: AssetId) -> Option<&MeshData> {
        self.entries.get(&id).map(|entry| &entry.data)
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
            .is_some_and(|entry| asset::path_key(&entry.path) == asset::path_key(path))
    }

    pub fn apply_moves(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let moved_map: std::collections::HashMap<String, PathBuf> = moved
            .iter()
            .map(|(old, new)| (asset::path_key(old), new.clone()))
            .collect();
        for entry in self.entries.values_mut() {
            if let Some(new_path) = moved_map.get(&asset::path_key(&entry.path)) {
                entry.path = new_path.clone();
            }
        }
    }

    pub fn remove_paths(&mut self, paths: &[PathBuf]) -> Vec<AssetId> {
        let keys: std::collections::HashSet<String> =
            paths.iter().map(|path| asset::path_key(path)).collect();
        let ids: Vec<AssetId> = self
            .entries
            .iter()
            .filter(|(_, entry)| keys.contains(&asset::path_key(&entry.path)))
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            self.entries.remove(id);
        }
        ids
    }

    pub fn retain(&mut self, keep: impl Fn(AssetId, &Entry) -> bool) -> Vec<AssetId> {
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
            Entry {
                path: path.to_path_buf(),
                data,
                queued: false,
            },
        );
    }

    pub fn sync(&mut self, render: &mut render::Context) {
        for (id, entry) in &mut self.entries {
            if entry.queued {
                continue;
            }
            render.queue_mesh(*id, &entry.data);
            entry.queued = true;
        }
    }
}

impl editor::MeshLookup for MeshTable {
    fn mesh(&self, id: AssetId) -> Option<&MeshData> {
        self.get(id)
    }
}
