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

    pub fn load(&mut self, id: AssetId, path: &Path) -> Result<(), String> {
        if self.entries.contains_key(&id) {
            return Ok(());
        }
        let data = asset::read_mesh(path).map_err(|err| err.to_string())?;
        self.entries.insert(
            id,
            Entry {
                path: path.to_path_buf(),
                data,
                queued: false,
            },
        );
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
