use scene::{AssetId, MeshData};

/// App-side handle over the file-backed mesh table; GPU upload stays with the renderer.
#[derive(Default)]
pub struct MeshTable(asset::runtime::MeshTable);

impl std::ops::Deref for MeshTable {
    type Target = asset::runtime::MeshTable;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for MeshTable {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl MeshTable {
    pub fn sync(&mut self, render: &mut render::Context) {
        self.0
            .upload_pending(|id, data| render.queue_mesh(id, data));
    }
}

impl editor::MeshLookup for MeshTable {
    fn mesh(&self, id: AssetId) -> Option<&MeshData> {
        self.0.get(id)
    }
}
