use std::collections::HashSet;
use std::path::{Path, PathBuf};

use scene::AssetId;

use crate::browser::AssetKind;

/// Every path a rename or move touches: the asset, then the sidecar or cooked output that follows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovePlan {
    pub from: PathBuf,
    pub to: PathBuf,
    /// `(from, to)` pairs for the files that follow the move.
    pub follow: Vec<(PathBuf, PathBuf)>,
    pub kind: AssetKind,
}

/// Moves `path` into `target_dir`, keeping its file name and moving its sidecar/cooked output.
pub fn move_plan(path: &Path, target_dir: &Path, kind: AssetKind) -> MovePlan {
    let name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    let to = target_dir.join(name);
    plan_to(path, to, kind)
}

/// A texture's import sidecar is keyed by file name, so renaming the image renames it too.
pub(crate) fn rename_plan(path: &Path, new_stem: &str, kind: AssetKind) -> MovePlan {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let extension = path.extension().and_then(|extension| extension.to_str());
    let to = match (extension, kind) {
        // `.mat.ron` and `.particle.ron` have two components: the stem is everything before them.
        (_, AssetKind::Material) => parent.join(format!("{new_stem}.mat.ron")),
        (_, AssetKind::Particle) => parent.join(format!("{new_stem}.particle.ron")),
        (_, AssetKind::Rig) => parent.join(format!("{new_stem}.rig.ron")),
        (_, AssetKind::Animation) => parent.join(format!("{new_stem}.anim.ron")),
        (_, AssetKind::Prefab) => parent.join(format!("{new_stem}.prefab.ron")),
        (Some(extension), _) => parent.join(format!("{new_stem}.{extension}")),
        (None, _) => parent.join(new_stem),
    };
    plan_to(path, to, kind)
}

fn plan_to(path: &Path, to: PathBuf, kind: AssetKind) -> MovePlan {
    let old_parent = path.parent().unwrap_or_else(|| Path::new("."));
    let new_parent = to.parent().unwrap_or_else(|| Path::new("."));
    let different_folder = asset::path_key(old_parent) != asset::path_key(new_parent);
    let mut follow = Vec::new();
    if matches!(kind, AssetKind::Texture | AssetKind::Hdri) {
        let sidecar = asset::texture_import_path(path);
        if sidecar.exists() {
            follow.push((sidecar, asset::texture_import_path(&to)));
        }
        if different_folder && let Some(id) = texture_id(path) {
            let old_cooked = old_parent.join("cooked");
            let new_cooked = new_parent.join("cooked");
            for extension in ["ktx2", "thumb", "rev"] {
                let source = old_cooked.join(format!("{}.{extension}", id.canonical()));
                if source.exists() {
                    follow.push((
                        source,
                        new_cooked.join(format!("{}.{extension}", id.canonical())),
                    ));
                }
            }
        }
    } else if kind == AssetKind::Audio {
        let sidecar = asset::audio_import_path(path);
        if sidecar.exists() {
            follow.push((sidecar, asset::audio_import_path(&to)));
        }
        if different_folder && let Some(id) = audio_id(path) {
            let old_cooked = old_parent.join("cooked");
            let new_cooked = new_parent.join("cooked");
            for extension in ["snd", "rev"] {
                let source = old_cooked.join(format!("{}.{extension}", id.canonical()));
                if source.exists() {
                    follow.push((
                        source,
                        new_cooked.join(format!("{}.{extension}", id.canonical())),
                    ));
                }
            }
        }
    } else if kind == AssetKind::Particle
        && different_folder
        && let Ok(text) = std::fs::read_to_string(path)
        && let Ok(document) = asset::particle::parse_effect(&text)
        && let Some(id) = AssetId::parse(&document.guid)
    {
        let old_cooked = old_parent.join("cooked");
        let new_cooked = new_parent.join("cooked");
        for extension in ["ptcl", "rev"] {
            let source = old_cooked.join(format!("{}.{extension}", id.canonical()));
            if source.exists() {
                follow.push((
                    source,
                    new_cooked.join(format!("{}.{extension}", id.canonical())),
                ));
            }
        }
    } else if matches!(kind, AssetKind::Rig | AssetKind::Animation)
        && different_folder
        && let Some(id) = animation_id(path, kind)
    {
        let old_cooked = old_parent.join("cooked");
        let new_cooked = new_parent.join("cooked");
        let extensions: &[&str] = if kind == AssetKind::Rig {
            &["rig", "rev"]
        } else {
            &["anim", "rev"]
        };
        for extension in extensions {
            let source = old_cooked.join(format!("{}.{extension}", id.canonical()));
            if source.exists() {
                follow.push((
                    source,
                    new_cooked.join(format!("{}.{extension}", id.canonical())),
                ));
            }
        }
    } else if kind == AssetKind::Scene
        && different_folder
        && let Some(guid) = scene_guid(path)
    {
        let source = old_parent
            .join("cooked")
            .join(format!("{}.scene", guid.canonical()));
        if source.exists() {
            follow.push((
                source,
                new_parent
                    .join("cooked")
                    .join(format!("{}.scene", guid.canonical())),
            ));
        }
    }
    MovePlan {
        from: path.to_path_buf(),
        to,
        follow,
        kind,
    }
}

/// `<stem><suffix>` in `directory`, avoiding disk collisions and names already taken in `reserved`.
#[allow(dead_code)]
pub(crate) fn unique_name(
    directory: &Path,
    stem: &str,
    suffix: &str,
    reserved: &mut HashSet<String>,
) -> PathBuf {
    asset::unique_name(directory, stem, suffix, reserved)
}

/// Every path a delete removes: the file plus its cooked and sidecar output.
pub(crate) fn delete_plan(path: &Path, kind: AssetKind) -> Vec<PathBuf> {
    let mut plan = vec![path.to_path_buf()];
    match kind {
        AssetKind::Texture | AssetKind::Hdri => {
            let sidecar = asset::texture_import_path(path);
            if sidecar.exists() {
                plan.push(sidecar);
            }
            if let Some(id) = texture_id(path) {
                let cooked = path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("cooked");
                for extension in ["ktx2", "thumb", "rev"] {
                    plan.push(cooked.join(format!("{}.{extension}", id.canonical())));
                }
            }
        }
        AssetKind::Audio => {
            let sidecar = asset::audio_import_path(path);
            if sidecar.exists() {
                plan.push(sidecar);
            }
            if let Some(id) = audio_id(path) {
                let cooked = path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("cooked");
                for extension in ["snd", "rev"] {
                    plan.push(cooked.join(format!("{}.{extension}", id.canonical())));
                }
            }
        }
        AssetKind::Scene => {
            if let Some(guid) = scene_guid(path) {
                let cooked = path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("cooked");
                plan.push(cooked.join(format!("{}.scene", guid.canonical())));
            }
        }
        AssetKind::Particle => {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(document) = asset::particle::parse_effect(&text)
                && let Some(id) = AssetId::parse(&document.guid)
            {
                let cooked = path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("cooked");
                for extension in ["ptcl", "rev"] {
                    plan.push(cooked.join(format!("{}.{extension}", id.canonical())));
                }
            }
        }
        AssetKind::Rig | AssetKind::Animation => {
            if let Some(id) = animation_id(path, kind) {
                let cooked = path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("cooked");
                let extension = if kind == AssetKind::Rig { "rig" } else { "anim" };
                for ext in [extension, "rev"] {
                    plan.push(cooked.join(format!("{}.{ext}", id.canonical())));
                }
            }
        }
        AssetKind::Material | AssetKind::Mesh | AssetKind::Script | AssetKind::Model | AssetKind::Prefab => {}
    }
    plan
}

fn animation_id(path: &Path, kind: AssetKind) -> Option<AssetId> {
    let text = std::fs::read_to_string(path).ok()?;
    let guid = if kind == AssetKind::Rig {
        asset::rig::parse_rig(&text).ok()?.guid
    } else {
        asset::animation::parse_clip(&text).ok()?.guid
    };
    AssetId::parse(&guid)
}

/// A fresh material path beside `directory`, never colliding with an existing file.
pub(crate) fn unique_material_path(directory: &Path, stem: &str) -> PathBuf {
    let base = directory.join(format!("{stem}-unique.mat.ron"));
    if !base.exists() {
        return base;
    }
    for suffix in 2.. {
        let candidate = directory.join(format!("{stem}-unique-{suffix}.mat.ron"));
        if !candidate.exists() {
            return candidate;
        }
    }
    base
}

fn texture_id(path: &Path) -> Option<scene::AssetId> {
    asset::read_import_settings(path)
        .ok()
        .flatten()
        .and_then(|settings| scene::AssetId::parse(&settings.guid))
}

fn audio_id(path: &Path) -> Option<scene::AssetId> {
    asset::read_audio_import_settings(path)
        .ok()
        .flatten()
        .and_then(|settings| scene::AssetId::parse(&settings.guid))
}

fn scene_guid(path: &Path) -> Option<scene::AssetId> {
    let text = std::fs::read_to_string(path).ok()?;
    let document = asset::parse_document(&text).ok()?;
    scene::AssetId::parse(&document.guid)
}

#[cfg(test)]
mod tests {
    use super::{delete_plan, move_plan, rename_plan, unique_material_path};
    use crate::browser::AssetKind;
    use std::path::{Path, PathBuf};

    const GUID: &str = "00112233-4455-6677-8899-aabbccddeeff";

    fn root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("engine-ops-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn deleting_a_texture_takes_its_sidecar_and_three_cooked_files() {
        let root = root("delete-texture");
        let source = root.join("wood.png");
        std::fs::write(&source, b"png").unwrap();
        std::fs::write(
            root.join("wood.png.import.ron"),
            format!("(guid: \"{GUID}\", usage: Color, max_extent: 2048)"),
        )
        .unwrap();
        let plan = delete_plan(&source, AssetKind::Texture);
        let names: Vec<_> = plan
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(plan.len(), 5, "{names:?}");
        assert!(names.contains(&"wood.png".to_string()));
        assert!(names.contains(&"wood.png.import.ron".to_string()));
        assert!(names.contains(&format!("{GUID}.ktx2")));
        assert!(names.contains(&format!("{GUID}.thumb")));
        assert!(names.contains(&format!("{GUID}.rev")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn deleting_a_scene_takes_its_cooked_blob() {
        let root = root("delete-scene");
        let scene = root.join("main.ron");
        std::fs::write(&scene, format!("(guid: \"{GUID}\", nodes: [])")).unwrap();
        let plan = delete_plan(&scene, AssetKind::Scene);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[1], root.join("cooked").join(format!("{GUID}.scene")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn renaming_a_texture_moves_its_sidecar() {
        let root = root("rename-texture");
        let source = root.join("wood.png");
        std::fs::write(&source, b"png").unwrap();
        std::fs::write(root.join("wood.png.import.ron"), b"(guid: \"x\")").unwrap();
        let plan = rename_plan(&source, "oak", AssetKind::Texture);
        assert_eq!(plan.to, root.join("oak.png"));
        assert_eq!(
            plan.follow,
            vec![(
                root.join("wood.png.import.ron"),
                root.join("oak.png.import.ron")
            )]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn renaming_a_material_keeps_the_mat_suffix_and_no_guid_changes() {
        let root = root("rename-material");
        let source = root.join("wood.mat.ron");
        std::fs::write(&source, b"(guid: \"x\")").unwrap();
        let plan = rename_plan(&source, "oak", AssetKind::Material);
        assert_eq!(plan.to, root.join("oak.mat.ron"));
        assert!(plan.follow.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_unique_material_never_overwrites() {
        let root = root("unique");
        assert_eq!(
            unique_material_path(&root, "wood"),
            root.join("wood-unique.mat.ron")
        );
        std::fs::write(root.join("wood-unique.mat.ron"), b"").unwrap();
        assert_eq!(
            unique_material_path(&root, "wood"),
            root.join("wood-unique-2.mat.ron")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_sidecar_is_not_in_the_plan() {
        let root = root("no-sidecar");
        let source = root.join("plain.png");
        std::fs::write(&source, b"png").unwrap();
        assert_eq!(
            rename_plan(&source, "other", AssetKind::Texture)
                .follow
                .len(),
            0
        );
        assert_eq!(delete_plan(&source, AssetKind::Texture).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A rename that keeps the same stem is the collision case the browser refuses.
    #[test]
    fn a_rename_to_the_same_stem_targets_the_same_path() {
        let plan = rename_plan(Path::new("wood.png"), "wood", AssetKind::Texture);
        assert_eq!(plan.to, PathBuf::from("wood.png"));
    }

    #[test]
    fn a_scene_without_a_guid_still_deletes_its_file() {
        let root = root("bad-scene");
        let scene = root.join("bad.ron");
        std::fs::write(&scene, b"not ron").unwrap();
        assert_eq!(delete_plan(&scene, AssetKind::Scene), vec![scene]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rename_plan_keeps_the_original_path() {
        let plan = rename_plan(Path::new("a/b.png"), "c", AssetKind::Texture);
        assert_eq!(plan.from, PathBuf::from("a/b.png"));
        assert_eq!(plan.kind, AssetKind::Texture);
    }

    #[test]
    fn unique_name_uses_the_asset_suffix() {
        let root = root("unique-name");
        let mut reserved = std::collections::HashSet::new();
        let first = super::unique_name(&root, "new_material", ".mat.ron", &mut reserved);
        assert_eq!(first, root.join("new_material.mat.ron"));
        let second = super::unique_name(&root, "new_material", ".mat.ron", &mut reserved);
        assert_eq!(second, root.join("new_material_2.mat.ron"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn moving_a_texture_to_another_folder_follows_sidecar_and_cooked() {
        let root = root("move-texture");
        let source = root.join("wood.png");
        std::fs::write(&source, b"png").unwrap();
        std::fs::write(
            root.join("wood.png.import.ron"),
            format!("(guid: \"{GUID}\", usage: Color, max_extent: 2048)"),
        )
        .unwrap();
        let cooked = root.join("cooked");
        std::fs::create_dir_all(&cooked).unwrap();
        for extension in ["ktx2", "thumb", "rev"] {
            std::fs::write(cooked.join(format!("{GUID}.{extension}")), b"x").unwrap();
        }
        let target = root.join("moved");
        let plan = super::move_plan(&source, &target, AssetKind::Texture);
        assert_eq!(plan.to, target.join("wood.png"));
        assert!(plan.follow.contains(&(
            root.join("wood.png.import.ron"),
            target.join("wood.png.import.ron")
        )));
        for extension in ["ktx2", "thumb", "rev"] {
            assert!(plan.follow.contains(&(
                cooked.join(format!("{GUID}.{extension}")),
                target.join("cooked").join(format!("{GUID}.{extension}"))
            )));
        }
        let rename = super::rename_plan(&source, "oak", AssetKind::Texture);
        assert!(rename.follow.iter().all(|(_, to)| !to.ends_with("ktx2")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn audio_rename_move_and_delete_follow_sidecar_and_cooked_output() {
        let root = root("audio-ops");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        let source = root.join("assets/hit.wav");
        std::fs::write(&source, b"wav").unwrap();
        asset::write_audio_import_settings(
            &source,
            &asset::AudioImportSettings {
                guid: GUID.to_string(),
                normalize: true,
                loop_start: None,
                loop_end: None,
            },
        )
        .unwrap();
        let cooked = root.join("assets/cooked");
        std::fs::create_dir_all(&cooked).unwrap();
        for extension in ["snd", "rev"] {
            std::fs::write(cooked.join(format!("{GUID}.{extension}")), b"x").unwrap();
        }
        let renamed = rename_plan(&source, "boom", AssetKind::Audio);
        assert_eq!(renamed.to, root.join("assets/boom.wav"));
        assert_eq!(
            renamed.follow,
            vec![(
                root.join("assets/hit.wav.import.ron"),
                root.join("assets/boom.wav.import.ron")
            )]
        );
        let target = root.join("audio");
        let moved = move_plan(&source, &target, AssetKind::Audio);
        assert_eq!(moved.to, target.join("hit.wav"));
        assert!(moved.follow.contains(&(
            root.join("assets/hit.wav.import.ron"),
            target.join("hit.wav.import.ron")
        )));
        for extension in ["snd", "rev"] {
            assert!(moved.follow.contains(&(
                cooked.join(format!("{GUID}.{extension}")),
                target.join("cooked").join(format!("{GUID}.{extension}"))
            )));
        }
        let deleted = delete_plan(&source, AssetKind::Audio);
        assert!(deleted.contains(&root.join("assets/hit.wav.import.ron")));
        assert!(deleted.contains(&cooked.join(format!("{GUID}.snd"))));
        assert!(deleted.contains(&cooked.join(format!("{GUID}.rev"))));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rig_and_animation_move_rename_and_delete_follow_cooked_output() {
        let root = root("animation-ops");
        let rig = root.join("hero.rig.ron");
        let clip = root.join("run.anim.ron");
        std::fs::write(
            &rig,
            format!(
                "(version: 1, guid: \"{GUID}\", name: \"hero\", joints: [(name: \"root\", parent: None)])"
            ),
        )
        .unwrap();
        std::fs::write(
            &clip,
            format!(
                "(version: 1, guid: \"11111111-2222-4333-8444-555555555555\", name: \"run\", rig: \"hero.rig.ron\", duration: 1.0, tracks: [])"
            ),
        )
        .unwrap();
        let cooked = root.join("cooked");
        std::fs::create_dir_all(&cooked).unwrap();
        for extension in ["rig", "rev"] {
            std::fs::write(cooked.join(format!("{GUID}.{extension}")), b"x").unwrap();
        }
        let clip_guid = "11111111-2222-4333-8444-555555555555";
        for extension in ["anim", "rev"] {
            std::fs::write(cooked.join(format!("{clip_guid}.{extension}")), b"x").unwrap();
        }
        let target = root.join("moved");
        let moved_rig = move_plan(&rig, &target, AssetKind::Rig);
        assert_eq!(moved_rig.to, target.join("hero.rig.ron"));
        assert!(moved_rig.follow.contains(&(
            cooked.join(format!("{GUID}.rig")),
            target.join("cooked").join(format!("{GUID}.rig"))
        )));
        assert!(moved_rig.follow.contains(&(
            cooked.join(format!("{GUID}.rev")),
            target.join("cooked").join(format!("{GUID}.rev"))
        )));
        let renamed_clip = rename_plan(&clip, "walk", AssetKind::Animation);
        assert_eq!(renamed_clip.to, root.join("walk.anim.ron"));
        assert!(renamed_clip.follow.is_empty());
        let deleted_rig = delete_plan(&rig, AssetKind::Rig);
        let deleted_clip = delete_plan(&clip, AssetKind::Animation);
        assert!(deleted_rig.contains(&cooked.join(format!("{GUID}.rig"))));
        assert!(deleted_rig.contains(&cooked.join(format!("{GUID}.rev"))));
        assert!(deleted_clip.contains(&cooked.join(format!("{clip_guid}.anim"))));
        assert!(deleted_clip.contains(&cooked.join(format!("{clip_guid}.rev"))));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn moving_a_scene_follows_its_cooked_blob() {
        let root = root("move-scene");
        let source = root.join("room.ron");
        std::fs::write(&source, format!("(guid: \"{GUID}\", nodes: [])")).unwrap();
        let cooked = root.join("cooked");
        std::fs::create_dir_all(&cooked).unwrap();
        std::fs::write(cooked.join(format!("{GUID}.scene")), b"blob").unwrap();
        let target = root.join("levels");
        let plan = super::move_plan(&source, &target, AssetKind::Scene);
        assert_eq!(
            plan.follow,
            vec![(
                cooked.join(format!("{GUID}.scene")),
                target.join("cooked").join(format!("{GUID}.scene"))
            )]
        );
        let rename = super::rename_plan(&source, "other", AssetKind::Scene);
        assert!(rename.follow.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}

