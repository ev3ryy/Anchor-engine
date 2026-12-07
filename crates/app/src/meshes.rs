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

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn path_matches(&self, id: AssetId, path: &Path) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|entry| entry.path == path)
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

    pub fn load(&mut self, id: AssetId, path: &Path) -> Result<(), String> {
        if self.entries.contains_key(&id) {
            return Ok(());
        }
        let data = asset::read_mesh(path).map_err(|err| err.to_string())?;
        self.insert_loaded(id, path, data);
        Ok(())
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
