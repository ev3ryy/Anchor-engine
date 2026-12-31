use scene::{AssetId, MeshData, MeshSkin, MeshVertex, SkinVertex};

const ITERATIONS: usize = 12_000;

fn xorshift(state: &mut u32) -> u32 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 17;
    value ^= value << 5;
    *state = value;
    value
}

fn mutate(base: &[u8], state: &mut u32, out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(base);
    let operations = 1 + (xorshift(state) % 8) as usize;
    for _ in 0..operations {
        match xorshift(state) % 10 {
            0 | 1 => {
                if !out.is_empty() {
                    let index = (xorshift(state) as usize) % out.len();
                    out[index] ^= 1u8 << (xorshift(state) % 8);
                }
            }
            2 => {
                if !out.is_empty() {
                    let index = (xorshift(state) as usize) % out.len();
                    out[index] = (xorshift(state) % 256) as u8;
                }
            }
            3 => {
                let index = if out.is_empty() {
                    0
                } else {
                    (xorshift(state) as usize) % (out.len() + 1)
                };
                out.insert(index, (xorshift(state) % 256) as u8);
            }
            4 => {
                if out.len() > 1 {
                    let index = (xorshift(state) as usize) % out.len();
                    out.remove(index);
                }
            }
            5 => {
                if !out.is_empty() {
                    let length = (xorshift(state) as usize) % out.len();
                    out.truncate(length);
                }
            }
            6 => {
                if out.len() >= 4 {
                    let slots = out.len() / 4;
                    let slot = (xorshift(state) as usize) % slots;
                    let value = match xorshift(state) % 8 {
                        0 => 0,
                        1 => 1,
                        2 => u32::MAX,
                        3 => 0xFFFF,
                        4 => 0x7FFF_FFFF,
                        5 => base.len() as u32,
                        6 => u32::MAX - 1,
                        _ => xorshift(state),
                    };
                    out[slot * 4..slot * 4 + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
            7 => {
                let repeats = 1 + (xorshift(state) % 32) as usize;
                let byte = (xorshift(state) % 256) as u8;
                let index = if out.is_empty() {
                    0
                } else {
                    (xorshift(state) as usize) % (out.len() + 1)
                };
                out.splice(index..index, std::iter::repeat_n(byte, repeats));
            }
            8 => {
                out.clear();
                let length = (xorshift(state) as usize) % (base.len().max(1) * 2 + 1);
                for _ in 0..length {
                    out.push((xorshift(state) % 256) as u8);
                }
            }
            _ => {
                if let Some(other) = base.get(..base.len() / 2) {
                    let index = if out.is_empty() {
                        0
                    } else {
                        (xorshift(state) as usize) % (out.len() + 1)
                    };
                    out.splice(index..index, other.iter().copied());
                }
            }
        }
        if out.len() > base.len() * 6 + 256 {
            out.truncate(base.len() * 6 + 256);
        }
    }
}

fn mesh_bytes(mesh: &MeshData, tag: &str) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!(
        "anchor-asset-fuzz-{tag}-{}.mesh",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    asset::write_mesh(&path, mesh).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    bytes
}

fn vertices() -> Vec<MeshVertex> {
    vec![
        MeshVertex {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0, 0.0],
        },
        MeshVertex {
            position: [1.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [1.0, 0.0],
        },
        MeshVertex {
            position: [0.0, 1.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 1.0],
        },
    ]
}

fn fuzz_bytes(base: &[u8], seed: u32, tag: &str) {
    let mut state = seed;
    let mut buffer = Vec::new();
    for cut in 0..=base.len() {
        let _ = asset::parse_mesh(&base[..cut]);
    }
    let extremes = [0u32, 1, 0xFFFF, 0x7FFF_FFFF, u32::MAX, base.len() as u32];
    let aligned_len = base.len() / 4 * 4;
    let mut patched = base.to_vec();
    for offset in (0..aligned_len).step_by(4) {
        let original = &base[offset..offset + 4];
        for value in extremes {
            patched[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            let _ = asset::parse_mesh(&patched);
        }
        patched[offset..offset + 4].copy_from_slice(original);
    }
    for _ in 0..ITERATIONS {
        mutate(base, &mut state, &mut buffer);
        let _ = asset::parse_mesh(&buffer);
    }
    let _ = tag;
}

#[test]
fn fuzz_msh2_static_and_skinned_meshes_without_panics() {
    let static_mesh = MeshData::from_parts(vertices(), vec![0, 1, 2]).unwrap();
    let static_bytes = mesh_bytes(&static_mesh, "static");
    assert_eq!(&static_bytes[..4], b"MSH2");
    fuzz_bytes(&static_bytes, 0x1357_9BDF, "static");

    let skinned_mesh = MeshData::from_parts_with_skin(
        vertices(),
        vec![0, 1, 2],
        Some(MeshSkin {
            rig: AssetId([7; 16]),
            rig_hash: 0x1234_5678_9ABC_DEF0,
            joint_count: 3,
            vertices: vec![
                SkinVertex {
                    joints: [0, 1, 2, 0],
                    weights: [255, 0, 0, 0],
                },
                SkinVertex {
                    joints: [0, 1, 2, 0],
                    weights: [0, 128, 127, 0],
                },
                SkinVertex {
                    joints: [2, 2, 0, 0],
                    weights: [255, 0, 0, 0],
                },
            ],
        }),
    )
    .unwrap();
    let skinned_bytes = mesh_bytes(&skinned_mesh, "skinned");
    assert_eq!(&skinned_bytes[..4], b"MSH2");
    fuzz_bytes(&skinned_bytes, 0x2468_ACE0, "skinned");
}
