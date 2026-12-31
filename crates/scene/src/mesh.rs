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

/// Per-vertex skin influences stored after the static geometry (`MSH2`, 12 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkinVertex {
    pub joints: [u16; 4],
    pub weights: [u8; 4],
}

const _: () = assert!(std::mem::size_of::<SkinVertex>() == 12);
const _: () = assert!(std::mem::offset_of!(SkinVertex, weights) == 8);

/// The skinning stream of an imported mesh: the rig it is bound to and one
/// [`SkinVertex`] per static vertex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshSkin {
    pub rig: crate::AssetId,
    pub rig_hash: u64,
    pub joint_count: u16,
    pub vertices: Vec<SkinVertex>,
}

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
    pub skin: Option<MeshSkin>,
}

impl MeshData {
    pub fn from_parts(vertices: Vec<MeshVertex>, indices: Vec<u32>) -> Option<Self> {
        Self::from_parts_with_skin(vertices, indices, None)
    }

    pub fn from_parts_with_skin(
        vertices: Vec<MeshVertex>,
        indices: Vec<u32>,
        skin: Option<MeshSkin>,
    ) -> Option<Self> {
        if vertices.is_empty() || indices.is_empty() || indices.len() % 3 != 0 {
            return None;
        }
        if indices
            .iter()
            .any(|index| *index as usize >= vertices.len())
        {
            return None;
        }
        if let Some(skin) = &skin
            && skin.vertices.len() != vertices.len()
        {
            return None;
        }
        let aabb = Aabb::from_positions(vertices.iter().map(|vertex| vertex.position))?;
        Some(Self {
            vertices,
            indices,
            aabb,
            skin,
        })
    }

    pub fn is_skinned(&self) -> bool {
        self.skin.is_some()
    }
}
