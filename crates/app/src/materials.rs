use std::collections::HashMap;
use std::path::{Path, PathBuf};

use scene::AssetId;

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub document: asset::Material,
    pub error: Option<String>,
    pub gpu_dirty: bool,
    pub albedo_dirty: bool,
}

#[derive(Clone, Debug)]
pub struct View {
    pub id: AssetId,
    pub path: PathBuf,
    pub document: asset::Material,
    pub error: Option<String>,
}

pub struct GpuSlot {
    pub id: render::MaterialId,
    pub albedo_asset: Option<AssetId>,
    pub albedo_tex: render::TextureId,
}

#[derive(Default)]
pub struct MaterialTable {
    entries: HashMap<AssetId, Entry>,
    reads: u32,
    status: Option<String>,
}

impl MaterialTable {
    #[cfg(test)]
    pub fn reads(&self) -> u32 {
        self.reads
    }

    pub fn get(&self, id: AssetId) -> Option<&Entry> {
        self.entries.get(&id)
    }

    pub fn views(&self) -> Vec<View> {
        let mut views: Vec<_> = self
            .entries
            .iter()
            .map(|(id, entry)| View {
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

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Reads the file. A later [`load_if_absent`] for the same id does not.
    pub fn load(&mut self, path: &Path) -> Result<AssetId, String> {
        self.reads += 1;
        let document = asset::load_material(path).map_err(|err| err.to_string())?;
        let id = AssetId::parse(&document.guid)
            .ok_or_else(|| format!("asset guid: {}", document.guid))?;
        self.insert_loaded(id, path, document);
        Ok(id)
    }

    fn load_as(&mut self, id: AssetId, path: &Path) -> Result<(), String> {
        if self.entries.contains_key(&id) {
            return Ok(());
        }
        self.reads += 1;
        match asset::load_material(path) {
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

    pub fn load_if_absent(&mut self, id: AssetId, path: &Path) -> Result<(), String> {
        self.load_as(id, path)
    }

    pub fn edit(
        &mut self,
        path: &Path,
        document: &asset::Material,
        write_disk: bool,
    ) -> Result<AssetId, String> {
        let id = AssetId::parse(&document.guid)
            .ok_or_else(|| format!("asset guid: {}", document.guid))?;
        if write_disk {
            asset::save_material(path, document).map_err(|err| err.to_string())?;
        }
        let albedo_changed = self
            .entries
            .get(&id)
            .map(|entry| entry.document.albedo != document.albedo)
            .unwrap_or(true);
        let path = asset::absolute_path(path);
        match self.entries.get_mut(&id) {
            Some(entry) => {
                entry.path = path;
                entry.document = document.clone();
                entry.error = None;
                entry.gpu_dirty = true;
                entry.albedo_dirty |= albedo_changed;
            }
            None => {
                self.entries.insert(
                    id,
                    Entry {
                        path,
                        document: document.clone(),
                        error: None,
                        gpu_dirty: true,
                        albedo_dirty: true,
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

    pub fn sync(&mut self, render: &mut render::Context, gpu: &mut HashMap<AssetId, GpuSlot>) {
        let dirty: Vec<AssetId> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.gpu_dirty && entry.error.is_none())
            .map(|(id, _)| *id)
            .collect();
        for id in dirty {
            if let Err(err) = upload(self, render, gpu, id) {
                self.note(err.clone());
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.error = Some(err);
                    entry.gpu_dirty = false;
                    entry.albedo_dirty = false;
                }
                release_slot(render, gpu.remove(&id));
            }
        }
    }

    fn insert_loaded(&mut self, id: AssetId, path: &Path, document: asset::Material) {
        self.entries.insert(
            id,
            Entry {
                path: asset::absolute_path(path),
                document,
                error: None,
                gpu_dirty: true,
                albedo_dirty: true,
            },
        );
    }

    fn fail(&mut self, id: AssetId, path: &Path, message: String) {
        self.note(message.clone());
        self.entries.insert(
            id,
            Entry {
                path: if path.as_os_str().is_empty() {
                    PathBuf::new()
                } else {
                    asset::absolute_path(path)
                },
                document: asset::Material::white(id.canonical()),
                error: Some(message),
                gpu_dirty: false,
                albedo_dirty: false,
            },
        );
    }
}

fn upload(
    table: &mut MaterialTable,
    render: &mut render::Context,
    gpu: &mut HashMap<AssetId, GpuSlot>,
    id: AssetId,
) -> Result<(), String> {
    let entry = table
        .entries
        .get(&id)
        .ok_or_else(|| format!("missing path {}", id.canonical()))?;
    let document = entry.document.clone();
    let mat_path = entry.path.clone();
    let albedo_dirty = entry.albedo_dirty;
    let existing = gpu
        .get(&id)
        .map(|slot| (slot.albedo_asset, slot.albedo_tex, slot.id));

    let (albedo, albedo_asset, warning) = match resolve_albedo(
        render,
        &mat_path,
        &document.albedo,
        albedo_dirty,
        existing.map(|(asset, tex, _)| (asset, tex)),
    ) {
        Ok(resolved) => resolved,
        Err(err) => {
            table.note(err);
            let fallback = render.fallback_texture(render::TextureClass::Color);
            match existing {
                Some((asset, tex, _)) => (tex, asset, None),
                None => (fallback, None, None),
            }
        }
    };
    if let Some(warning) = warning {
        table.note(warning);
    }

    let desc = render::MaterialDesc::Unlit {
        color: document.color,
        albedo,
        sampler: sampler(document.sampler),
    };
    let material_id = if let Some((_, _, current)) = existing {
        match render.update_material(current, desc) {
            Ok(()) => current,
            Err(err) => {
                abandon_albedo(render, existing, albedo_asset);
                return Err(err.to_string());
            }
        }
    } else {
        match render.create_material(desc) {
            Ok(id) => id,
            Err(err) => {
                abandon_albedo(render, existing, albedo_asset);
                return Err(err.to_string());
            }
        }
    };
    if let Some(previous) = existing.and_then(|(asset, _, _)| asset)
        && Some(previous) != albedo_asset
    {
        let _ = render.release_texture(previous);
    }
    gpu.insert(
        id,
        GpuSlot {
            id: material_id,
            albedo_asset,
            albedo_tex: albedo,
        },
    );
    if let Some(entry) = table.entries.get_mut(&id) {
        entry.gpu_dirty = false;
        entry.albedo_dirty = false;
        entry.error = None;
    }
    Ok(())
}

fn resolve_albedo(
    render: &mut render::Context,
    mat_path: &Path,
    albedo: &Option<String>,
    dirty: bool,
    existing: Option<(Option<AssetId>, render::TextureId)>,
) -> Result<(render::TextureId, Option<AssetId>, Option<String>), String> {
    let Some(relative) = albedo else {
        return Ok((
            render.fallback_texture(render::TextureClass::Color),
            None,
            None,
        ));
    };
    if !dirty && let Some((asset, texture)) = existing {
        return Ok((texture, asset, None));
    }
    let directory = mat_path.parent().unwrap_or_else(|| Path::new("."));
    let source = asset::resolve_stored(relative, directory);
    let cooked = match asset::ensure_cooked(&source) {
        Ok(cooked) => cooked,
        Err(err) => return Err(err.to_string()),
    };
    if let Some((Some(asset), texture)) = existing
        && asset == cooked.id
    {
        if cooked.rebuilt {
            let bytes = std::fs::read(&cooked.ktx2).map_err(|err| err.to_string())?;
            render
                .reload_texture(cooked.id, &bytes)
                .map_err(|err| err.to_string())?;
        }
        return Ok((texture, Some(cooked.id), None));
    }
    let texture = render
        .request_texture(cooked.id, render::TextureClass::Color, &cooked.ktx2)
        .map_err(|err| err.to_string())?;
    Ok((texture, Some(cooked.id), None))
}

fn abandon_albedo(
    render: &mut render::Context,
    existing: Option<(Option<AssetId>, render::TextureId, render::MaterialId)>,
    albedo_asset: Option<AssetId>,
) {
    if let Some(asset) = albedo_asset
        && existing.and_then(|(previous, _, _)| previous) != Some(asset)
    {
        let _ = render.release_texture(asset);
    }
}

fn sampler(sampler: asset::MaterialSampler) -> render::SamplerId {
    match sampler {
        asset::MaterialSampler::LinearRepeat => render::SamplerId::LinearRepeat,
        asset::MaterialSampler::LinearClamp => render::SamplerId::LinearClamp,
        asset::MaterialSampler::NearestRepeat => render::SamplerId::NearestRepeat,
        asset::MaterialSampler::NearestClamp => render::SamplerId::NearestClamp,
    }
}

pub fn release_all(render: &mut render::Context, gpu: &mut HashMap<AssetId, GpuSlot>) {
    let slots: Vec<_> = gpu.drain().map(|(_, slot)| slot).collect();
    for slot in slots {
        release_slot(render, Some(slot));
    }
}

fn release_slot(render: &mut render::Context, slot: Option<GpuSlot>) {
    let Some(slot) = slot else {
        return;
    };
    if let Some(asset) = slot.albedo_asset {
        let _ = render.release_texture(asset);
    }
    let _ = render.free_material(slot.id);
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
        let material = asset::Material::white(asset::new_guid());
        asset::save_material(&path, &material).unwrap();
        let mut table = MaterialTable::default();
        let id = table.load(&path).unwrap();
        assert_eq!(table.reads(), 1);
        table.load_if_absent(id, &path).unwrap();
        assert_eq!(table.reads(), 1);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
