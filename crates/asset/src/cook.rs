use scene::cooked::{self, AlignedBytes, CookedScene};
use scene::{Registry, Scene};

use crate::document::Document;
use crate::{Assets, Error};

pub fn cook(
    document: &Document,
    assets: &Assets,
    path: Option<&str>,
) -> Result<AlignedBytes, Error> {
    let _frame = profile::frame!("cook");
    if let Some(path) = path {
        profile::message(path);
    }
    // Resolve first so a prefab cycle names the file; the scene build validates the rest.
    crate::resolve::resolve(document, assets, path)?;
    let (scene, _) = crate::convert::document_to_scene_with_camera(document, assets)?;
    scene::cooked::write_scene(&scene).map_err(Error::Cook)
}

/// The scene a cooked blob describes, rebuilt from `document` when the blob's schema disagrees
/// with the live registry.
///
/// Returns the scene and the blob to store: the input blob when it still matches, or a fresh cook
/// when a component's schema hash moved. A schema *version* mismatch is an error naming both
/// versions: the author must migrate the document, not rely on a silent rebuild.
pub fn instantiate_or_recook(
    bytes: &[u8],
    document: &Document,
    assets: &Assets,
    path: Option<&str>,
    registry: &Registry,
) -> Result<(Scene, Option<AlignedBytes>), Error> {
    // A blob from an older container version has a different engine-section layout, so it cannot
    // be trusted field for field; rebuild it from the document, which the caller wrote alongside.
    if !scene::cooked::is_current(bytes) {
        profile::message("cooked scene rebuilt: container version changed");
        eprintln!(
            "cooked scene rebuilt from {}: container version changed",
            path.unwrap_or("scene")
        );
        let fresh = cook(document, assets, path)?;
        let scene = CookedScene::validate(fresh.as_slice())
            .map_err(Error::Cook)?
            .instantiate_with(registry)
            .map_err(Error::Cook)?;
        return Ok((scene, Some(fresh)));
    }
    let cooked = CookedScene::validate(bytes).map_err(Error::Cook)?;
    match cooked.schema_status(registry) {
        Ok(()) => Ok((
            cooked.instantiate_with(registry).map_err(Error::Cook)?,
            None,
        )),
        Err(cooked::Error::SchemaHash) => {
            profile::message("cooked scene rebuilt: schema changed");
            eprintln!(
                "cooked scene rebuilt from {}: a component schema changed",
                path.unwrap_or("scene")
            );
            let fresh = cook(document, assets, path)?;
            let scene = CookedScene::validate(fresh.as_slice())
                .map_err(Error::Cook)?
                .instantiate_with(registry)
                .map_err(Error::Cook)?;
            Ok((scene, Some(fresh)))
        }
        Err(other @ cooked::Error::SchemaVersion { .. }) => {
            Err(Error::SchemaVersion(other.to_string()))
        }
        Err(err) => Err(Error::Cook(err)),
    }
}
