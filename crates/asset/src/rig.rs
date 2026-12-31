use std::fs;
use std::path::{Path, PathBuf};

use animation_crate::{
    Rig, RigDocument, format_rig_document as crate_format_rig_document,
    parse_rig_document as crate_parse_rig_document,
};
use scene::AssetId;

use crate::Error;

const COOK_REVISION: &str = "rig-v1";
const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedRig {
    pub id: AssetId,
    pub rig: PathBuf,
    pub rebuilt: bool,
}

pub fn parse_rig(text: &str) -> Result<RigDocument, Error> {
    crate_parse_rig_document(text).map_err(|err| Error::Rig(err.to_string()))
}

pub fn load_rig(source: &Path) -> Result<RigDocument, Error> {
    let bytes = read_source(source)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| Error::Rig(format!("{}: {err}", source.display())))?;
    parse_rig(text)
}

pub fn format_rig(document: &RigDocument) -> Result<String, Error> {
    crate_format_rig_document(document).map_err(|err| Error::Rig(err.to_string()))
}

pub fn save_rig(source: &Path, document: &RigDocument) -> Result<(), Error> {
    document
        .validate()
        .map_err(|err| Error::Rig(err.to_string()))?;
    if let Some(parent) = source.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| Error::Rig(err.to_string()))?;
    }
    let text = format_rig(document)?;
    crate::write_atomic(source, text.as_bytes())
        .map_err(|err| Error::Rig(format!("{}: {err}", source.display())))
}

pub fn ensure_cooked(source: &Path) -> Result<CookedRig, Error> {
    let _frame = profile::frame!("cook");
    let bytes = read_source(source)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| Error::Rig(format!("{}: {err}", source.display())))?;
    let document = parse_rig(text)?;
    let rig = document
        .to_rig()
        .map_err(|err| Error::Rig(err.to_string()))?;
    let id = AssetId::parse(&document.guid).ok_or_else(|| Error::Guid(document.guid.clone()))?;
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let cooked_path = directory.join(format!("{stem}.rig"));
    let revision_path = directory.join(format!("{stem}.rev"));
    let revision = format!("{COOK_REVISION}:{:016x}", hash_bytes(&bytes));
    let revision_matches = fs::read_to_string(&revision_path)
        .ok()
        .is_some_and(|text| text.trim() == revision);
    let cooked_matches = fs::read(&cooked_path)
        .ok()
        .and_then(|bytes| Rig::decode(&bytes).ok())
        .is_some_and(|cooked| cooked.rig_hash() == rig.rig_hash() && cooked.name() == rig.name());
    let rebuilt = !(revision_matches && cooked_matches);
    if rebuilt {
        profile::message(&source.display().to_string());
        let encoded = rig
            .encode()
            .map_err(|err| Error::Rig(err.to_string()))?;
        fs::create_dir_all(&directory).map_err(|err| Error::Rig(err.to_string()))?;
        crate::write_atomic(&cooked_path, &encoded)
            .map_err(|err| Error::Rig(format!("{}: {err}", cooked_path.display())))?;
        crate::write_atomic(&revision_path, revision.as_bytes())
            .map_err(|err| Error::Rig(format!("{}: {err}", revision_path.display())))?;
    }
    Ok(CookedRig {
        id,
        rig: cooked_path,
        rebuilt,
    })
}

pub fn load_cooked(path: &Path) -> Result<Rig, Error> {
    let bytes = fs::read(path).map_err(|err| Error::Rig(err.to_string()))?;
    Rig::decode(&bytes).map_err(|err| Error::Rig(err.to_string()))
}

pub(crate) fn read_source(source: &Path) -> Result<Vec<u8>, Error> {
    let meta = fs::metadata(source)
        .map_err(|err| Error::Rig(format!("{}: {err}", source.display())))?;
    if meta.len() > MAX_DOCUMENT_BYTES as u64 {
        return Err(Error::Rig(format!(
            "{}: document is {} bytes, above {MAX_DOCUMENT_BYTES}",
            source.display(),
            meta.len()
        )));
    }
    fs::read(source).map_err(|err| Error::Rig(format!("{}: {err}", source.display())))
}

pub(crate) fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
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

    fn root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("anchor-rig-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn cooking_writes_rig_and_rebuilds_when_source_changes() {
        let root = root("cook");
        let source = root.join("hero.rig.ron");
        fs::write(&source, RIG).unwrap();
        let first = ensure_cooked(&source).expect("cook");
        assert!(first.rebuilt);
        assert_eq!(first.id.canonical(), "11111111-1111-4111-8111-111111111111");
        assert!(first.rig.is_file());
        let rig = load_cooked(&first.rig).unwrap();
        assert_eq!(rig.joint_count(), 2);
        let second = ensure_cooked(&source).expect("cached");
        assert!(!second.rebuilt);
        fs::write(&source, RIG.replace("1.0, 0.0", "2.0, 0.0")).unwrap();
        let third = ensure_cooked(&source).expect("recook");
        assert!(third.rebuilt);
        assert_eq!(load_cooked(&third.rig).unwrap().joint_count(), 2);
        let _ = fs::remove_dir_all(&root);
    }
}

pub fn parse_rig_document(text: &str) -> Result<RigDocument, Error> {
    parse_rig(text)
}

pub fn format_rig_document(document: &RigDocument) -> Result<String, Error> {
    format_rig(document)
}

pub fn load_cooked_rig(path: &Path) -> Result<Rig, Error> {
    load_cooked(path)
}

