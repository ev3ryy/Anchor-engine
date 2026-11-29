#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

const _: () = assert!(std::mem::size_of::<MeshVertex>() == 32);
const _: () = assert!(std::mem::offset_of!(MeshVertex, normal) == 12);
const _: () = assert!(std::mem::offset_of!(MeshVertex, uv) == 24);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    pub fn from_positions(positions: impl IntoIterator<Item = [f32; 3]>) -> Option<Self> {
        let mut bounds: Option<Self> = None;
        for position in positions {
            if !position.iter().all(|value| value.is_finite()) {
                return None;
            }
            bounds = Some(match bounds {
                None => Self {
                    min: position,
                    max: position,
                },
                Some(mut bounds) => {
                    for axis in 0..3 {
                        bounds.min[axis] = bounds.min[axis].min(position[axis]);
                        bounds.max[axis] = bounds.max[axis].max(position[axis]);
                    }
                    bounds
                }
            });
        }
        bounds
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshData {
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    pub aabb: Aabb,
}

impl MeshData {
    pub fn from_parts(vertices: Vec<MeshVertex>, indices: Vec<u32>) -> Option<Self> {
        if vertices.is_empty() || indices.is_empty() || indices.len() % 3 != 0 {
            return None;
        }
        if indices
            .iter()
            .any(|index| *index as usize >= vertices.len())
        {
            return None;
        }
        let aabb = Aabb::from_positions(vertices.iter().map(|vertex| vertex.position))?;
        Some(Self {
            vertices,
            indices,
            aabb,
        })
    }
}
