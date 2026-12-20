use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use asset::abi::*;
use asset::runtime::AssetService;
use asset::{AnchorAssetReady, Entry};
use scene::AssetId;

fn temp_root(name: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "anchor-asset-{name}-{}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn wait_ready(service: &AssetService) -> AnchorAssetReady {
    let mut out = [AnchorAssetReady::default(); 1];
    for _ in 0..1000 {
        let (status, count) = service.poll_ready(&mut out);
        if count > 0 {
            assert!(status == OK || status == OVERFLOW, "poll status {status}");
            return out[0];
        }
        if status != OK {
            panic!("poll failed with status {status}");
        }
        std::thread::yield_now();
    }
    panic!("asset request did not complete");
}

fn pak_bytes(entries: &[(AssetId, asset::Kind, &[u8])]) -> Vec<u8> {
    let list: Vec<Entry<'_>> = entries
        .iter()
        .map(|(id, kind, bytes)| Entry {
            id: *id,
            kind: *kind,
            bytes,
        })
        .collect();
    asset::write_pak(&list).unwrap().as_slice().to_vec()
}

fn replace_file(path: &std::path::Path, bytes: &[u8]) {
    let temp = path.with_extension("new");
    fs::write(&temp, bytes).unwrap();
    fs::rename(&temp, path).unwrap();
}

#[test]
fn old_loose_resources_load_without_migration() {
    let root = temp_root("loose");
    let material_id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
    let mesh_id = AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
    let scene_id = AssetId::parse("33333333-3333-4333-8333-333333333333").unwrap();
    fs::create_dir_all(root.join("materials")).unwrap();
    fs::create_dir_all(root.join("meshes")).unwrap();
    // Legacy material file: no PBR fields, imported with defaults.
    fs::write(
        root.join("materials/old.mat.ron"),
        r#"(guid: "11111111-1111-4111-8111-111111111111", color: (1.0, 0.8, 0.6, 1.0))"#,
    )
    .unwrap();
    // Old MSH1 file mapped by the scene's mesh table (its name has no guid).
    let mesh = scene::MeshData::from_parts(
        vec![
            scene::MeshVertex {
                position: [0.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
            },
            scene::MeshVertex {
                position: [1.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                uv: [1.0, 0.0],
            },
            scene::MeshVertex {
                position: [0.0, 1.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 1.0],
            },
        ],
        vec![0, 1, 2],
    )
    .unwrap();
    asset::write_mesh(&root.join("meshes/old.mesh"), &mesh).unwrap();
    let mesh_bytes = fs::read(root.join("meshes/old.mesh")).unwrap();
    let mut materials = BTreeMap::new();
    materials.insert(
        material_id.canonical(),
        "materials/old.mat.ron".to_string(),
    );
    let mut meshes = BTreeMap::new();
    meshes.insert(mesh_id.canonical(), "meshes/old.mesh".to_string());
    let document = asset::Document {
        guid: scene_id.canonical(),
        nodes: Vec::new(),
        materials,
        meshes,
        game_camera: None,
    };
    fs::write(
        root.join("old.scene.ron"),
        ron::ser::to_string(&document).unwrap(),
    )
    .unwrap();

    let service = AssetService::open_in_process();
    let mount = service.mount(&root).unwrap();
    assert!(mount.generation > 0);
    assert!(mount.entries >= 3, "indexed {} entries", mount.entries);
    let accepted = service.request_batch(&[material_id, mesh_id]).unwrap();
    assert_eq!(accepted, 2);
    let mat = wait_ready(&service);
    assert_eq!(mat.id.bytes, material_id.0);
    assert_eq!(mat.status, OK);
    let lease = service.acquire(material_id, mat.generation).unwrap();
    assert_eq!(lease.kind, KIND_MATERIAL);
    let text = std::str::from_utf8(lease.as_slice()).unwrap();
    assert!(text.contains("11111111-1111-4111-8111-111111111111"));
    drop(lease);
    let reply = wait_ready(&service);
    assert_eq!(reply.status, OK);
    assert_eq!(reply.id.bytes, mesh_id.0);
    let lease = service.acquire(mesh_id, reply.generation).unwrap();
    assert_eq!(lease.kind, KIND_MESH);
    assert_eq!(lease.as_slice(), mesh_bytes.as_slice());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn replacement_is_atomic_and_old_generation_lives_while_leased() {
    let root = temp_root("replace");
    let id = AssetId::parse("44444444-4444-4444-8444-444444444444").unwrap();
    let path = root.join("package.pak");
    fs::write(&path, pak_bytes(&[(id, asset::Kind::Texture, b"first")])).unwrap();

    let service = AssetService::open_in_process();
    let first_mount = service.mount(&path).unwrap();
    assert_eq!(first_mount.generation, 1);
    service.request_batch(&[id]).unwrap();
    let ready = wait_ready(&service);
    assert_eq!(ready.status, OK);
    assert_eq!(ready.generation, 1);
    let old = service.acquire(id, ready.generation).unwrap();
    assert_eq!(old.as_slice(), b"first");

    let second_mount = service.mount(&path).unwrap();
    assert!(second_mount.generation > first_mount.generation);
    // Old reader still observes the old bytes after the new package is mounted.
    assert_eq!(old.as_slice(), b"first");

    // Successful replacement publishes the whole new package.
    replace_file(&path, &pak_bytes(&[(id, asset::Kind::Texture, b"second")]));
    let third_mount = service.mount(&path).unwrap();
    assert!(third_mount.generation > second_mount.generation);
    service.request_batch(&[id]).unwrap();
    let ready = wait_ready(&service);
    assert_eq!(ready.status, OK);
    assert!(ready.generation > first_mount.generation);
    let new = service.acquire(id, ready.generation).unwrap();
    assert_eq!(new.as_slice(), b"second");
    assert_eq!(old.as_slice(), b"first");

    // A failed replacement keeps the working generation.
    let mut corrupt = pak_bytes(&[(id, asset::Kind::Texture, b"broken")]);
    corrupt[64] ^= 0xff;
    replace_file(&path, &corrupt);
    assert!(service.mount(&path).is_err());
    let still = service.acquire(id, 0).unwrap();
    assert_eq!(still.as_slice(), b"second");

    let first_generation = first_mount.generation;
    drop(old);
    drop(new);
    drop(still);
    // The retired first generation is released once its last reader drops.
    assert!(service.acquire(id, first_generation).is_err());
    let _ = fs::remove_dir_all(&root);
}
