use std::fs;
use std::path::Path;

use scene::{Aabb, MeshData, MeshVertex};

use crate::Error;

const MAGIC: u32 = u32::from_le_bytes(*b"MSH1");
const VERSION: u32 = 1;
const HEADER: usize = 48;

pub fn write(path: &Path, mesh: &MeshData) -> Result<(), Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| Error::Mesh(err.to_string()))?;
    }
    fs::write(path, bytes(mesh)).map_err(|err| Error::Mesh(err.to_string()))
}

pub fn read(path: &Path) -> Result<MeshData, Error> {
    let file = fs::read(path).map_err(|err| Error::Mesh(err.to_string()))?;
    parse(&file)
}

pub fn parse(bytes: &[u8]) -> Result<MeshData, Error> {
    if bytes.len() < HEADER {
        return Err(Error::Mesh("truncated mesh".into()));
    }
    let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if magic != MAGIC {
        return Err(Error::Mesh("mesh magic".into()));
    }
    if version != VERSION {
        return Err(Error::Mesh("mesh version".into()));
    }
    let vertex_count = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let index_count = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let vertex_bytes = vertex_count
        .checked_mul(std::mem::size_of::<MeshVertex>())
        .ok_or_else(|| Error::Mesh("mesh vertex count".into()))?;
    let index_bytes = index_count
        .checked_mul(4)
        .ok_or_else(|| Error::Mesh("mesh index count".into()))?;
    let end = HEADER
        .checked_add(vertex_bytes)
        .and_then(|offset| offset.checked_add(index_bytes))
        .ok_or_else(|| Error::Mesh("mesh size".into()))?;
    if bytes.len() != end {
        return Err(Error::Mesh("mesh size".into()));
    }
    let mut vertices = Vec::with_capacity(vertex_count);
    for chunk in bytes[HEADER..HEADER + vertex_bytes].chunks_exact(32) {
        let position = [
            f32::from_le_bytes(chunk[0..4].try_into().unwrap()),
            f32::from_le_bytes(chunk[4..8].try_into().unwrap()),
            f32::from_le_bytes(chunk[8..12].try_into().unwrap()),
        ];
        let normal = [
            f32::from_le_bytes(chunk[12..16].try_into().unwrap()),
            f32::from_le_bytes(chunk[16..20].try_into().unwrap()),
            f32::from_le_bytes(chunk[20..24].try_into().unwrap()),
        ];
        let uv = [
            f32::from_le_bytes(chunk[24..28].try_into().unwrap()),
            f32::from_le_bytes(chunk[28..32].try_into().unwrap()),
        ];
        vertices.push(MeshVertex {
            position,
            normal,
            uv,
        });
    }
    let index_start = HEADER + vertex_bytes;
    let mut indices = Vec::with_capacity(index_count);
    for chunk in bytes[index_start..].chunks_exact(4) {
        indices.push(u32::from_le_bytes(chunk.try_into().unwrap()));
    }
    let stored = Aabb {
        min: read_vec3(&bytes[16..28]),
        max: read_vec3(&bytes[32..44]),
    };
    let mesh = MeshData::from_parts(vertices, indices).ok_or_else(|| Error::Mesh("mesh data".into()))?;
    if mesh.aabb != stored {
        return Err(Error::Mesh("mesh bounds".into()));
    }
    Ok(mesh)
}

fn bytes(mesh: &MeshData) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        HEADER + mesh.vertices.len() * 32 + mesh.indices.len() * 4,
    );
    out.extend(MAGIC.to_le_bytes());
    out.extend(VERSION.to_le_bytes());
    out.extend((mesh.vertices.len() as u32).to_le_bytes());
    out.extend((mesh.indices.len() as u32).to_le_bytes());
    write_vec3(&mut out, mesh.aabb.min);
    out.extend(0u32.to_le_bytes());
    write_vec3(&mut out, mesh.aabb.max);
    out.extend(0u32.to_le_bytes());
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

fn read_vec3(bytes: &[u8]) -> [f32; 3] {
    [
        f32::from_le_bytes(bytes[0..4].try_into().unwrap()),
        f32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        f32::from_le_bytes(bytes[8..12].try_into().unwrap()),
    ]
}

fn write_vec3(out: &mut Vec<u8>, value: [f32; 3]) {
    for channel in value {
        out.extend(channel.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::parse;
    use scene::{MeshData, MeshVertex};

    #[test]
    fn roundtrip_keeps_vertices_indices_and_bounds() {
        let mesh = MeshData::from_parts(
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
        .unwrap();
        assert_eq!(mesh.aabb.min, [0.0, 0.0, 0.0]);
        assert_eq!(mesh.aabb.max, [1.0, 2.0, 0.0]);
        let file = super::bytes(&mesh);
        assert_eq!(file.len(), 48 + 96 + 12);
        assert_eq!(&file[..4], b"MSH1");
        assert_eq!(parse(&file).unwrap(), mesh);
    }
}
