use std::fs;
use std::path::{Component, Path, PathBuf};

use animation_crate::{
    Clip, ClipDocument, format_clip_document as crate_format_clip_document,
    parse_clip_document as crate_parse_clip_document,
};
use scene::AssetId;

use crate::Error;

const COOK_REVISION: &str = "anim-v1";
const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedAnimation {
    pub id: AssetId,
    pub anim: PathBuf,
    pub rebuilt: bool,
}

pub fn parse_clip(text: &str) -> Result<ClipDocument, Error> {
    crate_parse_clip_document(text).map_err(|err| Error::Animation(err.to_string()))
}

pub fn load_clip(source: &Path) -> Result<ClipDocument, Error> {
    let bytes = read_source(source)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| Error::Animation(format!("{}: {err}", source.display())))?;
    parse_clip(text)
}

pub fn format_clip(document: &ClipDocument) -> Result<String, Error> {
    crate_format_clip_document(document).map_err(|err| Error::Animation(err.to_string()))
}

pub fn save_clip(source: &Path, document: &ClipDocument) -> Result<(), Error> {
    if let Some(parent) = source.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| Error::Animation(err.to_string()))?;
    }
    let text = format_clip(document)?;
    crate::write_atomic(source, text.as_bytes())
        .map_err(|err| Error::Animation(format!("{}: {err}", source.display())))
}

/// Resolves `stored` relative to `source` and rejects paths that leave the project root.
pub fn resolve_relative(source: &Path, stored: &str, label: &str) -> Result<PathBuf, Error> {
    if stored.is_empty() || stored.contains('\0') {
        return Err(Error::Animation(format!(
            "{}: {label} path is empty",
            source.display()
        )));
    }
    let path = Path::new(stored);
    if path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
    {
        return Err(Error::Animation(format!(
            "{}: {label} path {stored:?} is absolute",
            source.display()
        )));
    }
    let base = source.parent().unwrap_or_else(|| Path::new("."));
    let resolved = crate::path::lexical_absolute(&base.join(path));
    let root = project_root(source);
    if !crate::is_within(&resolved, &root) {
        return Err(Error::Animation(format!(
            "{}: {label} path {stored:?} leaves the project root",
            source.display()
        )));
    }
    Ok(resolved)
}

fn project_root(source: &Path) -> PathBuf {
    let absolute = crate::path::lexical_absolute(source);
    let directory = absolute.parent().unwrap_or_else(|| Path::new("."));
    let mut cursor = directory.to_path_buf();
    let mut nearest = None;
    loop {
        if cursor.join("project.ron").is_file()
            || cursor.join(".git").exists()
            || cursor.join("Cargo.toml").is_file()
        {
            nearest = Some(cursor.clone());
            break;
        }
        let Some(parent) = cursor.parent() else {
            break;
        };
        let next = parent.to_path_buf();
        if next == cursor {
            break;
        }
        cursor = next;
    }
    if let Some(root) = nearest {
        return root;
    }
    let name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if matches!(name, "animations" | "rigs" | "animation" | "clips")
        && let Some(parent) = directory.parent()
    {
        return parent.to_path_buf();
    }
    directory.to_path_buf()
}

pub fn ensure_cooked(source: &Path) -> Result<CookedAnimation, Error> {
    let mut stack = Vec::new();
    ensure_cooked_inner(source, &mut stack)
}

fn ensure_cooked_inner(source: &Path, stack: &mut Vec<String>) -> Result<CookedAnimation, Error> {
    let _frame = profile::frame!("cook");
    let key = crate::path::path_key(source);
    if stack.iter().any(|entry| entry == &key) {
        return Err(Error::Animation(format!(
            "additive reference cycle at {}",
            source.display()
        )));
    }
    stack.push(key);
    let result = ensure_cooked_step(source, stack);
    stack.pop();
    result
}

fn ensure_cooked_step(source: &Path, stack: &mut Vec<String>) -> Result<CookedAnimation, Error> {
    let bytes = read_source(source)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| Error::Animation(format!("{}: {err}", source.display())))?;
    let document = parse_clip(text)?;
    let id = AssetId::parse(&document.guid).ok_or_else(|| Error::Guid(document.guid.clone()))?;

    let rig_source = resolve_relative(source, &document.rig, "rig")?;
    let cooked_rig = crate::rig::ensure_cooked(&rig_source)?;
    let rig = crate::rig::load_cooked(&cooked_rig.rig)?;

    let mut reference_hash = 0u64;
    let mut reference_clip = None;
    if let Some(reference_path) = document.additive_reference.as_deref() {
        let reference_source = resolve_relative(source, reference_path, "additive_reference")?;
        let reference_cooked = ensure_cooked_inner(&reference_source, stack)?;
        let reference_bytes = fs::read(&reference_cooked.anim)
            .map_err(|err| Error::Animation(err.to_string()))?;
        reference_hash = crate::rig::hash_bytes(&reference_bytes);
        let clip = Clip::decode(&reference_bytes)
            .map_err(|err| Error::Animation(err.to_string()))?;
        reference_clip = Some(clip);
    }

    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let cooked_path = directory.join(format!("{stem}.anim"));
    let revision_path = directory.join(format!("{stem}.rev"));
    let revision = format!(
        "{COOK_REVISION}:{:016x}:{:016x}:{:016x}",
        crate::rig::hash_bytes(&bytes),
        rig.rig_hash(),
        reference_hash
    );
    let revision_matches = fs::read_to_string(&revision_path)
        .ok()
        .is_some_and(|text| text.trim() == revision);
    let cooked_matches = fs::read(&cooked_path)
        .ok()
        .and_then(|bytes| Clip::decode(&bytes).ok())
        .is_some_and(|clip| {
            clip.rig_hash() == rig.rig_hash()
                && clip.name() == document.name
                && clip.joint_count() == rig.joint_count()
        });
    let rebuilt = !(revision_matches && cooked_matches);
    if rebuilt {
        profile::message(&source.display().to_string());
        let cooked = document
            .cook_with_reference(&rig, reference_clip.as_ref())
            .map_err(|err| Error::Animation(err.to_string()))?;
        let encoded = cooked
            .clip
            .encode()
            .map_err(|err| Error::Animation(err.to_string()))?;
        fs::create_dir_all(&directory).map_err(|err| Error::Animation(err.to_string()))?;
        crate::write_atomic(&cooked_path, &encoded)
            .map_err(|err| Error::Animation(format!("{}: {err}", cooked_path.display())))?;
        crate::write_atomic(&revision_path, revision.as_bytes())
            .map_err(|err| Error::Animation(format!("{}: {err}", revision_path.display())))?;
    }
    Ok(CookedAnimation {
        id,
        anim: cooked_path,
        rebuilt,
    })
}

pub fn load_cooked(path: &Path) -> Result<Clip, Error> {
    let bytes = fs::read(path).map_err(|err| Error::Animation(err.to_string()))?;
    Clip::decode(&bytes).map_err(|err| Error::Animation(err.to_string()))
}

fn read_source(source: &Path) -> Result<Vec<u8>, Error> {
    let meta = fs::metadata(source)
        .map_err(|err| Error::Animation(format!("{}: {err}", source.display())))?;
    if meta.len() > MAX_DOCUMENT_BYTES as u64 {
        return Err(Error::Animation(format!(
            "{}: document is {} bytes, above {MAX_DOCUMENT_BYTES}",
            source.display(),
            meta.len()
        )));
    }
    fs::read(source).map_err(|err| Error::Animation(format!("{}: {err}", source.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIG: &str = r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        name: "hero",
        joints: [
            (name: "root", parent: None),
            (name: "hips", parent: Some("root"), translation: [0.0, 1.0, 0.0]),
        ],
    )"#;

    const CLIP: &str = r#"(
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222",
        name: "run",
        rig: "hero.rig.ron",
        duration: 1.0,
        looping: loop,
        tracks: [
            (
                joint: "hips",
                translation: [(time: 0.0, value: [0.0, 1.0, 0.0]), (time: 1.0, value: [0.0, 2.0, 0.0])],
            ),
        ],
    )"#;

    fn root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("anchor-anim-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("animation")).unwrap();
        root
    }

    #[test]
    fn cooking_cooks_the_rig_and_rebuilds_when_either_changes() {
        let root = root("cook");
        let rig = root.join("animation/hero.rig.ron");
        let clip = root.join("animation/run.anim.ron");
        fs::write(&rig, RIG).unwrap();
        fs::write(&clip, CLIP).unwrap();
        let first = ensure_cooked(&clip).expect("cook");
        assert!(first.rebuilt);
        assert!(first.anim.is_file());
        assert!(root.join("animation/cooked/11111111-1111-4111-8111-111111111111.rig").is_file());
        let loaded = load_cooked(&first.anim).unwrap();
        assert_eq!(loaded.name(), "run");
        assert!(!ensure_cooked(&clip).unwrap().rebuilt);
        fs::write(&rig, RIG.replace("1.0", "1.5")).unwrap();
        assert!(ensure_cooked(&clip).unwrap().rebuilt);
        fs::write(&clip, CLIP.replace("2.0", "3.0")).unwrap();
        assert!(ensure_cooked(&clip).unwrap().rebuilt);
        assert_eq!(load_cooked(&root.join("animation/cooked/22222222-2222-4222-8222-222222222222.anim")).unwrap().name(), "run");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_leaving_the_project_are_rejected() {
        let root = root("paths");
        let clip = root.join("animation/run.anim.ron");
        fs::write(&clip, CLIP.replace("hero.rig.ron", "../../../outside.rig.ron")).unwrap();
        assert!(ensure_cooked(&clip).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}

pub fn parse_clip_document(text: &str) -> Result<ClipDocument, Error> {
    parse_clip(text)
}

pub fn format_clip_document(document: &ClipDocument) -> Result<String, Error> {
    format_clip(document)
}

pub fn load_clip_document(source: &Path) -> Result<ClipDocument, Error> {
    load_clip(source)
}

pub fn load_cooked_animation(path: &Path) -> Result<Clip, Error> {
    load_cooked(path)
}

