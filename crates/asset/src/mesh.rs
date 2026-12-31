use std::fs;
use std::path::Path;

use scene::{Aabb, AssetId, MeshData, MeshSkin, MeshVertex, SkinVertex};

use crate::Error;

const MAGIC_V1: u32 = u32::from_le_bytes(*b"MSH1");
const MAGIC_V2: u32 = u32::from_le_bytes(*b"MSH2");
const VERSION_V1: u32 = 1;
const VERSION_V2: u32 = 2;
const HEADER_V1: usize = 48;
const HEADER_V2: usize = 72;
const FLAG_SKIN: u32 = 1;
const VERTEX_BYTES: usize = 32;
const SKIN_VERTEX_BYTES: usize = 12;

pub fn write(path: &Path, mesh: &MeshData) -> Result<(), Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| Error::Mesh(err.to_string()))?;
    }
    fs::write(path, bytes_v2(mesh)).map_err(|err| Error::Mesh(err.to_string()))
}

pub fn read(path: &Path) -> Result<MeshData, Error> {
    let file = fs::read(path).map_err(|err| Error::Mesh(err.to_string()))?;
    parse(&file)
}

pub fn parse(bytes: &[u8]) -> Result<MeshData, Error> {
    if bytes.len() < 8 {
        return Err(Error::Mesh("truncated mesh".into()));
    }
    let magic = read_u32(bytes, 0)?;
    let version = read_u32(bytes, 4)?;
    match (magic, version) {
        (MAGIC_V1, VERSION_V1) => parse_v1(bytes),
        (MAGIC_V2, VERSION_V2) => parse_v2(bytes),
        (MAGIC_V1 | MAGIC_V2, _) => Err(Error::Mesh("mesh version".into())),
        _ => Err(Error::Mesh("mesh magic".into())),
    }
}

fn parse_v1(bytes: &[u8]) -> Result<MeshData, Error> {
    if bytes.len() < HEADER_V1 {
        return Err(Error::Mesh("truncated mesh".into()));
    }
    let vertex_count = read_u32(bytes, 8)? as usize;
    let index_count = read_u32(bytes, 12)? as usize;
    let vertex_bytes = vertex_count
        .checked_mul(VERTEX_BYTES)
        .ok_or_else(|| Error::Mesh("mesh vertex count".into()))?;
    let index_bytes = index_count
        .checked_mul(4)
        .ok_or_else(|| Error::Mesh("mesh index count".into()))?;
    let end = HEADER_V1
        .checked_add(vertex_bytes)
        .and_then(|offset| offset.checked_add(index_bytes))
        .ok_or_else(|| Error::Mesh("mesh size".into()))?;
    if bytes.len() != end {
        return Err(Error::Mesh("mesh size".into()));
    }
    let vertices = read_vertices(bytes, HEADER_V1, vertex_count)?;
    let index_start = HEADER_V1 + vertex_bytes;
    let indices = read_indices(bytes, index_start, index_count)?;
    finish(vertices, indices, None)
}

fn parse_v2(bytes: &[u8]) -> Result<MeshData, Error> {
    if bytes.len() < HEADER_V2 {
        return Err(Error::Mesh("truncated mesh".into()));
    }
    let vertex_count = read_u32(bytes, 8)? as usize;
    let index_count = read_u32(bytes, 12)? as usize;
    let flags = read_u32(bytes, 40)?;
    if flags & !FLAG_SKIN != 0 {
        return Err(Error::Mesh("mesh flags".into()));
    }
    let stored = Aabb {
        min: read_vec3(bytes, 16)?,
        max: read_vec3(bytes, 28)?,
    };
    let joint_count = read_u32(bytes, 44)?;
    let rig_guid = read_guid(bytes, 48)?;
    let rig_hash = read_u64(bytes, 64)?;
    let skinned = flags & FLAG_SKIN != 0;
    if skinned {
        if !(1..=1024).contains(&joint_count) {
            return Err(Error::Mesh("mesh skin joint count".into()));
        }
        if rig_guid.is_none() {
            return Err(Error::Mesh("mesh skin rig".into()));
        }
    } else if joint_count != 0 || rig_guid.is_some() || rig_hash != 0 {
        return Err(Error::Mesh("mesh skin header".into()));
    }
    let skin_bytes = if skinned {
        vertex_count
            .checked_mul(SKIN_VERTEX_BYTES)
            .ok_or_else(|| Error::Mesh("mesh skin count".into()))?
    } else {
        0
    };
    let vertex_bytes = vertex_count
        .checked_mul(VERTEX_BYTES)
        .ok_or_else(|| Error::Mesh("mesh vertex count".into()))?;
    let index_bytes = index_count
        .checked_mul(4)
        .ok_or_else(|| Error::Mesh("mesh index count".into()))?;
    let vertex_start = HEADER_V2
        .checked_add(skin_bytes)
        .ok_or_else(|| Error::Mesh("mesh size".into()))?;
    let index_start = vertex_start
        .checked_add(vertex_bytes)
        .ok_or_else(|| Error::Mesh("mesh size".into()))?;
    let end = index_start
        .checked_add(index_bytes)
        .ok_or_else(|| Error::Mesh("mesh size".into()))?;
    if bytes.len() != end {
        return Err(Error::Mesh("mesh size".into()));
    }
    let skin = if skinned {
        let limit = joint_count as u16;
        let mut vertices = Vec::with_capacity(vertex_count);
        for chunk in bytes[HEADER_V2..vertex_start].chunks_exact(SKIN_VERTEX_BYTES) {
            let joints = [
                read_u16(chunk, 0)?,
                read_u16(chunk, 2)?,
                read_u16(chunk, 4)?,
                read_u16(chunk, 6)?,
            ];
            let weights = [chunk[8], chunk[9], chunk[10], chunk[11]];
            if joints.iter().any(|joint| *joint >= limit) {
                return Err(Error::Mesh("mesh skin joint index".into()));
            }
            if u32::from(weights[0]) + u32::from(weights[1]) + u32::from(weights[2]) + u32::from(weights[3])
                != 255
            {
                return Err(Error::Mesh("mesh skin weights".into()));
            }
            vertices.push(SkinVertex { joints, weights });
        }
        Some(MeshSkin {
            rig: rig_guid.ok_or_else(|| Error::Mesh("mesh skin rig".into()))?,
            rig_hash,
            joint_count: limit,
            vertices,
        })
    } else {
        None
    };
    let vertices = read_vertices(bytes, vertex_start, vertex_count)?;
    let indices = read_indices(bytes, index_start, index_count)?;
    let mesh = finish(vertices, indices, skin)?;
    if mesh.aabb != stored {
        return Err(Error::Mesh("mesh bounds".into()));
    }
    Ok(mesh)
}

fn finish(
    vertices: Vec<MeshVertex>,
    indices: Vec<u32>,
    skin: Option<MeshSkin>,
) -> Result<MeshData, Error> {
    MeshData::from_parts_with_skin(vertices, indices, skin)
        .ok_or_else(|| Error::Mesh("mesh data".into()))
}

fn read_vertices(
    bytes: &[u8],
    start: usize,
    vertex_count: usize,
) -> Result<Vec<MeshVertex>, Error> {
    let end = start
        .checked_add(vertex_count * VERTEX_BYTES)
        .ok_or_else(|| Error::Mesh("mesh vertex count".into()))?;
    let slice = bytes
        .get(start..end)
        .ok_or_else(|| Error::Mesh("truncated mesh".into()))?;
    let mut vertices = Vec::with_capacity(vertex_count);
    for chunk in slice.chunks_exact(VERTEX_BYTES) {
        vertices.push(MeshVertex {
            position: read_vec3(chunk, 0)?,
            normal: read_vec3(chunk, 12)?,
            uv: [read_f32(chunk, 24)?, read_f32(chunk, 28)?],
        });
    }
    Ok(vertices)
}

fn read_indices(bytes: &[u8], start: usize, index_count: usize) -> Result<Vec<u32>, Error> {
    let end = start
        .checked_add(index_count * 4)
        .ok_or_else(|| Error::Mesh("mesh index count".into()))?;
    let slice = bytes
        .get(start..end)
        .ok_or_else(|| Error::Mesh("truncated mesh".into()))?;
    let mut indices = Vec::with_capacity(index_count);
    for chunk in slice.chunks_exact(4) {
        indices.push(read_u32(chunk, 0)?);
    }
    Ok(indices)
}

fn bytes_v2(mesh: &MeshData) -> Vec<u8> {
    let skin_bytes = mesh
        .skin
        .as_ref()
        .map_or(0, |skin| skin.vertices.len() * SKIN_VERTEX_BYTES);
    let mut out = Vec::with_capacity(
        HEADER_V2
            + skin_bytes
            + mesh.vertices.len() * VERTEX_BYTES
            + mesh.indices.len() * 4,
    );
    out.extend(MAGIC_V2.to_le_bytes());
    out.extend(VERSION_V2.to_le_bytes());
    out.extend((mesh.vertices.len() as u32).to_le_bytes());
    out.extend((mesh.indices.len() as u32).to_le_bytes());
    write_vec3(&mut out, mesh.aabb.min);
    write_vec3(&mut out, mesh.aabb.max);
    out.extend(if mesh.skin.is_some() { FLAG_SKIN } else { 0 }.to_le_bytes());
    out.extend(
        mesh.skin
            .as_ref()
            .map_or(0u32, |skin| u32::from(skin.joint_count))
            .to_le_bytes(),
    );
    match &mesh.skin {
        Some(skin) => {
            out.extend(skin.rig.0);
            out.extend(skin.rig_hash.to_le_bytes());
            for vertex in &skin.vertices {
                for joint in vertex.joints {
                    out.extend(joint.to_le_bytes());
                }
                out.extend(vertex.weights);
            }
        }
        None => {
            out.extend([0u8; 16]);
            out.extend(0u64.to_le_bytes());
        }
    }
    for vertex in &mesh.vertices {
        for value in vertex.position {
            out.extend(value.to_le_bytes());
        }
        for value in vertex.normal {
            out.extend(value.to_le_bytes());
        }
        for value in vertex.uv {
            out.extend(value.to_le_bytes());
        }
    }
    for index in &mesh.indices {
        out.extend(index.to_le_bytes());
    }
    out
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, Error> {
    let slice: [u8; 2] = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| Error::Mesh("truncated mesh".into()))?
        .try_into()
        .map_err(|_| Error::Mesh("truncated mesh".into()))?;
    Ok(u16::from_le_bytes(slice))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let slice: [u8; 4] = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| Error::Mesh("truncated mesh".into()))?
        .try_into()
        .map_err(|_| Error::Mesh("truncated mesh".into()))?;
    Ok(u32::from_le_bytes(slice))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    let slice: [u8; 8] = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| Error::Mesh("truncated mesh".into()))?
        .try_into()
        .map_err(|_| Error::Mesh("truncated mesh".into()))?;
    Ok(u64::from_le_bytes(slice))
}

fn read_f32(bytes: &[u8], offset: usize) -> Result<f32, Error> {
    let value = f32::from_bits(read_u32(bytes, offset)?);
    if value.is_finite() {
        Ok(value)
    } else {
        Err(Error::Mesh("mesh non-finite value".into()))
    }
}

fn read_vec3(bytes: &[u8], offset: usize) -> Result<[f32; 3], Error> {
    Ok([
        read_f32(bytes, offset)?,
        read_f32(bytes, offset + 4)?,
        read_f32(bytes, offset + 8)?,
    ])
}

fn read_guid(bytes: &[u8], offset: usize) -> Result<Option<AssetId>, Error> {
    let raw: [u8; 16] = bytes
        .get(offset..offset + 16)
        .ok_or_else(|| Error::Mesh("truncated mesh".into()))?
        .try_into()
        .map_err(|_| Error::Mesh("truncated mesh".into()))?;
    if raw == [0; 16] {
        Ok(None)
    } else {
        Ok(Some(AssetId(raw)))
    }
}

fn write_vec3(out: &mut Vec<u8>, value: [f32; 3]) {
    for channel in value {
        out.extend(channel.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::parse;
    use scene::{Aabb, AssetId, MeshData, MeshSkin, MeshVertex, SkinVertex};

    fn triangle() -> MeshData {
        MeshData::from_parts(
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
                    position: [0.0, 2.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    uv: [0.0, 1.0],
                },
            ],
            vec![0, 1, 2],
        )
        .unwrap()
    }

    #[test]
    fn roundtrip_keeps_vertices_indices_and_bounds() {
        let mesh = triangle();
        assert_eq!(mesh.aabb.min, [0.0, 0.0, 0.0]);
        assert_eq!(mesh.aabb.max, [1.0, 2.0, 0.0]);
        let file = super::bytes_v2(&mesh);
        assert_eq!(&file[..4], b"MSH2");
        assert_eq!(parse(&file).unwrap(), mesh);
    }

    #[test]
    fn roundtrip_keeps_the_skin_stream() {
        let vertices = triangle().vertices;
        let skin = MeshSkin {
            rig: AssetId([7; 16]),
            rig_hash: 0x1234_5678,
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
        };
        let mesh = MeshData::from_parts_with_skin(vertices, vec![0, 1, 2], Some(skin)).unwrap();
        let file = super::bytes_v2(&mesh);
        assert_eq!(parse(&file).unwrap(), mesh);
    }

    #[test]
    fn v1_meshes_still_load() {
        let mut out = Vec::new();
        out.extend(super::MAGIC_V1.to_le_bytes());
        out.extend(super::VERSION_V1.to_le_bytes());
        out.extend(3u32.to_le_bytes());
        out.extend(3u32.to_le_bytes());
        super::write_vec3(&mut out, [0.0, 0.0, 0.0]);
        out.extend(0u32.to_le_bytes());
        super::write_vec3(&mut out, [1.0, 2.0, 0.0]);
        out.extend(0u32.to_le_bytes());
        for vertex in &triangle().vertices {
            for value in vertex.position {
                out.extend(value.to_le_bytes());
            }
            for value in vertex.normal {
                out.extend(value.to_le_bytes());
            }
            for value in vertex.uv {
                out.extend(value.to_le_bytes());
            }
        }
        for index in [0u32, 1, 2] {
            out.extend(index.to_le_bytes());
        }
        let mesh = parse(&out).unwrap();
        assert_eq!(mesh.skin, None);
        assert_eq!(mesh.aabb, Aabb { min: [0.0; 3], max: [1.0, 2.0, 0.0] });
    }

    #[test]
    fn invalid_skin_streams_are_rejected() {
        let vertices = triangle().vertices;
        let skin = MeshSkin {
            rig: AssetId([1; 16]),
            rig_hash: 1,
            joint_count: 2,
            vertices: vec![
                SkinVertex {
                    joints: [0, 1, 1, 0],
                    weights: [255, 0, 0, 0],
                };
                3
            ],
        };
        let mesh = MeshData::from_parts_with_skin(vertices.clone(), vec![0, 1, 2], Some(skin)).unwrap();
        let mut bytes = super::bytes_v2(&mesh);
        let weights_at = super::HEADER_V2 + 8;
        bytes[weights_at] = 254;
        assert!(parse(&bytes).is_err());
        let mut bytes = super::bytes_v2(&mesh);
        let joint_at = super::HEADER_V2;
        bytes[joint_at..joint_at + 2].copy_from_slice(&9u16.to_le_bytes());
        assert!(parse(&bytes).is_err());
    }
}
