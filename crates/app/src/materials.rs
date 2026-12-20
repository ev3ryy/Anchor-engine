use std::collections::HashMap;
use std::path::Path;

use scene::AssetId;

pub use asset::runtime::MaterialTable;

pub struct GpuSlot {
    pub id: render::MaterialId,
    pub albedo_asset: Option<AssetId>,
    pub albedo_tex: render::TextureId,
    pub normal_asset: Option<AssetId>,
    pub normal_tex: render::TextureId,
    pub orm_asset: Option<AssetId>,
    pub orm_tex: render::TextureId,
}

pub fn sync(
    table: &mut MaterialTable,
    render: &mut render::Context,
    gpu: &mut HashMap<AssetId, GpuSlot>,
) {
    for id in table.dirty_ids() {
        if let Err(err) = upload(table, render, gpu, id) {
            table.note(err.clone());
            if let Some(entry) = table.get_mut(id) {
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
    let Some(entry) = table.get(id) else {
        return Err(format!("missing path {}", id.canonical()));
    };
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

    let albedo = load_map(
        table,
        render,
        &mat_path,
        &document.albedo,
        render::TextureClass::Color,
        albedo_dirty,
        existing.as_ref().map(|(_, map, _, _)| map),
    );
    let normal = load_map(
        table,
        render,
        &mat_path,
        &document.normal,
        render::TextureClass::Normal,
        normal_dirty,
        existing.as_ref().map(|(_, _, map, _)| map),
    );
    let orm = load_map(
        table,
        render,
        &mat_path,
        &document.orm,
        render::TextureClass::Orm,
        orm_dirty,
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
    if let Some(entry) = table.get_mut(id) {
        entry.gpu_dirty = false;
        entry.albedo_dirty = false;
        entry.normal_dirty = false;
        entry.orm_dirty = false;
        entry.error = None;
    }
    Ok(())
}

fn load_map(
    table: &mut MaterialTable,
    render: &mut render::Context,
    mat_path: &Path,
    relative_path: &Option<String>,
    class: render::TextureClass,
    dirty: bool,
    existing: Option<&MapRef>,
) -> MapRef {
    match resolve_map(render, mat_path, relative_path, class, dirty, existing) {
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

fn resolve_map(
    render: &mut render::Context,
    mat_path: &Path,
    relative_path: &Option<String>,
    class: render::TextureClass,
    dirty: bool,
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
    let cooked = match asset::tools::ensure_cooked(&source) {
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
    let texture = render
        .request_texture(cooked.id, class, &cooked.ktx2)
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
