use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use scene::AssetId;

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub document: asset::Material,
    pub error: Option<String>,
    pub gpu_dirty: bool,
    pub albedo_dirty: bool,
    pub normal_dirty: bool,
    pub orm_dirty: bool,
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
    pub normal_asset: Option<AssetId>,
    pub normal_tex: render::TextureId,
    pub orm_asset: Option<AssetId>,
    pub orm_tex: render::TextureId,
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
                paths.push(asset::resolve_stored(relative, directory));
            }
        }
        paths
    }

    pub fn path_matches(&self, id: AssetId, path: &Path) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|entry| asset::path_key(&entry.path) == asset::path_key(path))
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

    pub fn insert_loaded_doc(&mut self, id: AssetId, path: &Path, document: asset::Material) {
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
        let document = asset::load_material(path).map_err(|err| err.to_string())?;
        let id = AssetId::parse(&document.guid)
            .ok_or_else(|| format!("asset guid: {}", document.guid))?;
        self.insert_loaded(id, path, document);
        Ok(id)
    }

    #[cfg(test)]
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

    #[cfg(test)]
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
            let _guard = asset::lock_file_ops();
            asset::save_material(path, document).map_err(|err| err.to_string())?;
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
        let path = asset::absolute_path(path);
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
                    Entry {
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

    pub fn apply_moves(&mut self, moved: &[(PathBuf, PathBuf)], rewritten: &[PathBuf]) {
        let moved_map: HashMap<String, PathBuf> = moved
            .iter()
            .map(|(old, new)| (asset::path_key(old), new.clone()))
            .collect();
        let rewritten_keys: HashSet<String> =
            rewritten.iter().map(|path| asset::path_key(path)).collect();
        for entry in self.entries.values_mut() {
            if entry.path.as_os_str().is_empty() {
                continue;
            }
            let old_key = asset::path_key(&entry.path);
            let moved_to = moved_map.get(&old_key).cloned();
            let path_changed = moved_to.is_some();
            if let Some(new_path) = moved_to {
                entry.path = new_path;
            }
            if path_changed || rewritten_keys.contains(&old_key) {
                match asset::load_material(&entry.path) {
                    Ok(document) => {
                        entry.document = document;
                        entry.error = None;
                    }
                    Err(err) => {
                        entry.error = Some(err.to_string());
                    }
                }
                entry.gpu_dirty = true;
                entry.albedo_dirty = true;
                entry.normal_dirty = true;
                entry.orm_dirty = true;
            }
        }
        for (_, new_path) in moved {
            let name = new_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if !name.ends_with(".mat.ron") {
                continue;
            }
            let Ok(document) = asset::load_material(new_path) else {
                continue;
            };
            let Some(id) = AssetId::parse(&document.guid) else {
                continue;
            };
            let Some(entry) = self.entries.get_mut(&id) else {
                continue;
            };
            let new_path = asset::lexical_absolute(new_path);
            if asset::path_key(&entry.path) == asset::path_key(&new_path) && entry.error.is_none() {
                continue;
            }
            entry.path = new_path;
            entry.document = document;
            entry.error = None;
            entry.gpu_dirty = true;
            entry.albedo_dirty = true;
            entry.normal_dirty = true;
            entry.orm_dirty = true;
        }
    }

    pub fn remove_paths(&mut self, paths: &[PathBuf]) -> Vec<AssetId> {
        let keys: HashSet<String> = paths.iter().map(|path| asset::path_key(path)).collect();
        let ids: Vec<AssetId> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                !entry.path.as_os_str().is_empty() && keys.contains(&asset::path_key(&entry.path))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            self.entries.remove(id);
        }
        ids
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
                    entry.normal_dirty = false;
                    entry.orm_dirty = false;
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
                normal_dirty: true,
                orm_dirty: true,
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
                normal_dirty: false,
                orm_dirty: false,
            },
        );
    }
}

struct MapRef {
    asset: Option<AssetId>,
    texture: render::TextureId,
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
    let normal_dirty = entry.normal_dirty;
    let orm_dirty = entry.orm_dirty;
    let existing = gpu.get(&id).map(|slot| {
        (
            slot.id,
            MapRef {
                asset: slot.albedo_asset,
                texture: slot.albedo_tex,
            },
            MapRef {
                asset: slot.normal_asset,
                texture: slot.normal_tex,
            },
            MapRef {
                asset: slot.orm_asset,
                texture: slot.orm_tex,
            },
        )
    });

    let pinned = document.pinned;
    let albedo = load_map(
        table,
        render,
        &mat_path,
        &document.albedo,
        render::TextureClass::Color,
        albedo_dirty,
        pinned,
        existing.as_ref().map(|(_, map, _, _)| map),
    );
    let normal = load_map(
        table,
        render,
        &mat_path,
        &document.normal,
        render::TextureClass::Normal,
        normal_dirty,
        pinned,
        existing.as_ref().map(|(_, _, map, _)| map),
    );
    let orm = load_map(
        table,
        render,
        &mat_path,
        &document.orm,
        render::TextureClass::Orm,
        orm_dirty,
        pinned,
        existing.as_ref().map(|(_, _, _, map)| map),
    );

    let desc = render::MaterialDesc::Pbr {
        color: document.color,
        metallic: document.metallic,
        roughness: document.roughness,
        alpha_cutoff: document.alpha_cutoff,
        albedo: albedo.texture,
        normal: normal.texture,
        orm: orm.texture,
        sampler: sampler(document.sampler),
    };
    let material_id = if let Some((current, _, _, _)) = existing {
        match render.update_material(current, desc) {
            Ok(()) => current,
            Err(err) => {
                abandon_maps(render, existing.as_ref(), &albedo, &normal, &orm);
                return Err(err.to_string());
            }
        }
    } else {
        match render.create_material(desc) {
            Ok(id) => id,
            Err(err) => {
                abandon_maps(render, existing.as_ref(), &albedo, &normal, &orm);
                return Err(err.to_string());
            }
        }
    };
    if let Some((_, previous_albedo, previous_normal, previous_orm)) = &existing {
        release_replaced(render, previous_albedo.asset, albedo.asset);
        release_replaced(render, previous_normal.asset, normal.asset);
        release_replaced(render, previous_orm.asset, orm.asset);
    }
    let policy = if document.pinned {
        render::TexturePolicy::Pinned
    } else {
        render::TexturePolicy::Streamed
    };
    for asset in [albedo.asset, normal.asset, orm.asset].into_iter().flatten() {
        let _ = render.set_texture_policy(asset, policy);
    }
    gpu.insert(
        id,
        GpuSlot {
            id: material_id,
            albedo_asset: albedo.asset,
            albedo_tex: albedo.texture,
            normal_asset: normal.asset,
            normal_tex: normal.texture,
            orm_asset: orm.asset,
            orm_tex: orm.texture,
        },
    );
    if let Some(entry) = table.entries.get_mut(&id) {
        entry.gpu_dirty = false;
        entry.albedo_dirty = false;
        entry.normal_dirty = false;
        entry.orm_dirty = false;
        entry.error = None;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn load_map(
    table: &mut MaterialTable,
    render: &mut render::Context,
    mat_path: &Path,
    relative_path: &Option<String>,
    class: render::TextureClass,
    dirty: bool,
    pinned: bool,
    existing: Option<&MapRef>,
) -> MapRef {
    match resolve_map(render, mat_path, relative_path, class, dirty, pinned, existing) {
        Ok((texture, asset, warning)) => {
            if let Some(warning) = warning {
                table.note(warning);
            }
            MapRef { asset, texture }
        }
        Err(err) => {
            table.note(err);
            match existing {
                Some(map) => MapRef {
                    asset: map.asset,
                    texture: map.texture,
                },
                None => MapRef {
                    asset: None,
                    texture: render.fallback_texture(class),
                },
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_map(
    render: &mut render::Context,
    mat_path: &Path,
    relative_path: &Option<String>,
    class: render::TextureClass,
    dirty: bool,
    pinned: bool,
    existing: Option<&MapRef>,
) -> Result<(render::TextureId, Option<AssetId>, Option<String>), String> {
    let Some(relative) = relative_path else {
        return Ok((render.fallback_texture(class), None, None));
    };
    if !dirty && let Some(map) = existing {
        return Ok((map.texture, map.asset, None));
    }
    let directory = mat_path.parent().unwrap_or_else(|| Path::new("."));
    let source = asset::resolve_stored(relative, directory);
    let cooked = {
        let _guard = asset::lock_file_ops();
        asset::ensure_cooked(&source)
    };
    let cooked = match cooked {
        Ok(cooked) => cooked,
        Err(err) => return Err(err.to_string()),
    };
    if let Some(map) = existing
        && map.asset == Some(cooked.id)
    {
        if cooked.rebuilt {
            let bytes = std::fs::read(&cooked.ktx2).map_err(|err| err.to_string())?;
            render
                .reload_texture(cooked.id, &bytes)
                .map_err(|err| err.to_string())?;
        }
        return Ok((map.texture, Some(cooked.id), None));
    }
    let policy = if pinned {
        render::TexturePolicy::Pinned
    } else {
        render::TexturePolicy::Streamed
    };
    let texture = render
        .request_texture(cooked.id, class, &cooked.ktx2, policy)
        .map_err(|err| err.to_string())?;
    Ok((texture, Some(cooked.id), None))
}

fn abandon_maps(
    render: &mut render::Context,
    existing: Option<&(render::MaterialId, MapRef, MapRef, MapRef)>,
    albedo: &MapRef,
    normal: &MapRef,
    orm: &MapRef,
) {
    release_new(render, existing.and_then(|slot| slot.1.asset), albedo.asset);
    release_new(render, existing.and_then(|slot| slot.2.asset), normal.asset);
    release_new(render, existing.and_then(|slot| slot.3.asset), orm.asset);
}

fn release_new(render: &mut render::Context, previous: Option<AssetId>, current: Option<AssetId>) {
    if let Some(asset) = current
        && previous != Some(asset)
    {
        let _ = render.release_texture(asset);
    }
}

fn release_replaced(
    render: &mut render::Context,
    previous: Option<AssetId>,
    current: Option<AssetId>,
) {
    if let Some(asset) = previous
        && current != Some(asset)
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

pub fn release_slot_for(render: Option<&mut render::Context>, slot: Option<GpuSlot>) {
    let Some(render) = render else {
        return;
    };
    release_slot(render, slot);
}

fn release_slot(render: &mut render::Context, slot: Option<GpuSlot>) {
    let Some(slot) = slot else {
        return;
    };
    if let Some(asset) = slot.albedo_asset {
        let _ = render.release_texture(asset);
    }
    if let Some(asset) = slot.normal_asset {
        let _ = render.release_texture(asset);
    }
    if let Some(asset) = slot.orm_asset {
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
