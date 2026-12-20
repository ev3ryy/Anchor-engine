//! Import, cooking and package-building operations. Runtime loading never calls into this module.

use std::path::Path;

pub use crate::cook::{cook, instantiate_or_recook};
pub use crate::gltf::{ImportReport, import_model};
pub use crate::texture::{
    CookedTexture, ImportSettings, MipFilter, Preview, TextureUsage, ensure_cooked,
    import_path as texture_import_path, load_ktx2, prepare_color_texture, prepare_hdri,
    prepare_texture, preview, preview as texture_preview, read_import_settings, thumbnail,
    write_import_settings,
};

use crate::abi::*;
use crate::{Entry, Error, write_pak};

/// Builds a PAK from every indexed asset in a loose directory.
pub fn build_pak(source: &Path, output: &Path) -> Result<usize, Error> {
    let index = crate::store::scan_directory(source)?;
    let mut blobs: Vec<(scene::AssetId, crate::Kind, Vec<u8>)> = Vec::with_capacity(index.len());
    for (id, entry) in index {
        let bytes = std::fs::read(&entry.path).map_err(|err| Error::Index(err.to_string()))?;
        blobs.push((id, crate::store::abi_kind_to_pak(entry.kind)?, bytes));
    }
    let entries: Vec<Entry<'_>> = blobs
        .iter()
        .map(|(id, kind, bytes)| Entry {
            id: *id,
            kind: *kind,
            bytes,
        })
        .collect();
    let packed = write_pak(&entries)?;
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|_| Error::Pak("create output directory"))?;
    }
    std::fs::write(output, packed.as_slice()).map_err(|_| Error::Pak("write"))?;
    Ok(blobs.len())
}

pub fn cook_texture(source: &Path, mode: u32) -> Result<CookedTexture, Error> {
    match mode {
        COOK_KEEP => ensure_cooked(source),
        COOK_COLOR => prepare_texture(source, TextureUsage::Color),
        COOK_NORMAL => prepare_texture(source, TextureUsage::Normal),
        COOK_LINEAR => prepare_texture(source, TextureUsage::Linear),
        COOK_ORM => prepare_texture(source, TextureUsage::Orm),
        COOK_HDRI => prepare_hdri(source),
        _ => Err(Error::Texture("unknown cook mode".into())),
    }
}

/// Cooks raw skybox sources referenced by a legacy scene document before the runtime reads it.
pub fn cook_scene_skyboxes(scene_path: &Path) -> Result<(), Error> {
    let text = std::fs::read_to_string(scene_path)
        .map_err(|err| Error::Parse(err.to_string()))?;
    let document = crate::parse_document(&text)?;
    let directory = scene_path.parent().unwrap_or_else(|| Path::new("."));
    for node in &document.nodes {
        let Some(reference) = node
            .environment
            .as_ref()
            .and_then(|environment| environment.skybox.as_deref())
        else {
            continue;
        };
        if scene::AssetId::parse(reference).is_some() {
            continue;
        }
        let absolute = crate::resolve_stored(reference, directory);
        ensure_cooked(&absolute)?;
    }
    Ok(())
}
