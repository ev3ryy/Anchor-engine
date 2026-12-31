//! Runtime rig description: DFS-ordered joints, rest pose in SoA4 blocks and
//! inverse bind matrices. Immutable after construction.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::error::{Error, RigError};
use crate::math::{Mat4, Quat, Transform, Transformx4, Vec3, affine_inverse, local_matrix};

pub const MAX_JOINTS: usize = 1024;
pub const SOFT_JOINT_LIMIT: usize = 256;
pub const MAX_JOINT_NAME_BYTES: usize = 128;
pub const PARENT_NONE: u16 = u16::MAX;

#[derive(Clone, Debug, PartialEq)]
pub struct RigJoint {
    pub name: String,
    pub parent: Option<String>,
    pub rest: Transform,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rig {
    name: String,
    names: Vec<String>,
    parents: Vec<u16>,
    rest: Vec<Transformx4>,
    inverse_bind: Vec<Mat4>,
    subtree_ends: Vec<u32>,
    rig_hash: u64,
}

impl Rig {
    pub fn from_joints(name: &str, joints: Vec<RigJoint>) -> Result<Self, Error> {
        validate_name("rig name", name)?;
        let joint_count = joints.len();
        if joint_count == 0 {
            return Err(RigError::Empty.into());
        }
        if joint_count > MAX_JOINTS {
            return Err(RigError::TooManyJoints.into());
        }

        let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
        for (index, joint) in joints.iter().enumerate() {
            validate_name(&format!("joint {index} name"), &joint.name)?;
            if by_name.insert(joint.name.clone(), index).is_some() {
                return Err(RigError::DuplicateName(joint.name.clone()).into());
            }
        }

        let mut root: Option<usize> = None;
        for (index, joint) in joints.iter().enumerate() {
            match &joint.parent {
                None => {
                    if root.is_some() {
                        return Err(RigError::MultipleRoots.into());
                    }
                    root = Some(index);
                }
                Some(parent) => {
                    if !by_name.contains_key(parent) {
                        return Err(RigError::MissingParent(parent.clone()).into());
                    }
                }
            }
        }
        let root = root.ok_or(RigError::MultipleRoots)?;

        let mut children: Vec<Vec<usize>> = vec![Vec::new(); joint_count];
        for (index, joint) in joints.iter().enumerate() {
            if let Some(parent) = &joint.parent {
                let parent_index = match by_name.get(parent) {
                    Some(index) => *index,
                    None => return Err(RigError::MissingParent(parent.clone()).into()),
                };
                children[parent_index].push(index);
            }
        }

        let mut order: Vec<usize> = Vec::with_capacity(joint_count);
        let mut visited = vec![false; joint_count];
        let mut stack = vec![root];
        while let Some(index) = stack.pop() {
            if visited[index] {
                return Err(RigError::Cycle.into());
            }
            visited[index] = true;
            order.push(index);
            for child in children[index].iter().rev() {
                stack.push(*child);
            }
        }
        if order.len() != joint_count {
            return Err(RigError::Cycle.into());
        }

        let mut dfs_index = vec![0usize; joint_count];
        for (position, original) in order.iter().enumerate() {
            dfs_index[*original] = position;
        }

        let mut names = Vec::with_capacity(joint_count);
        let mut parents = Vec::with_capacity(joint_count);
        let mut rest_values = Vec::with_capacity(joint_count);
        for (position, original) in order.iter().enumerate() {
            let joint = &joints[*original];
            names.push(joint.name.clone());
            let parent = match &joint.parent {
                None => PARENT_NONE,
                Some(parent_name) => {
                    let parent_original = match by_name.get(parent_name) {
                        Some(index) => *index,
                        None => return Err(RigError::MissingParent(parent_name.clone()).into()),
                    };
                    let parent_position = dfs_index[parent_original];
                    if parent_position >= position {
                        return Err(RigError::Cycle.into());
                    }
                    parent_position as u16
                }
            };
            parents.push(parent);
            rest_values.push(normalize_rest(position, joint.rest)?);
        }

        let block_count = joint_count.div_ceil(4);
        let mut rest_blocks = vec![Transformx4::IDENTITY; block_count];
        for (index, value) in rest_values.iter().enumerate() {
            rest_blocks[index / 4].set_lane(index % 4, *value);
        }

        let mut rest_models = vec![Mat4::IDENTITY; joint_count];
        let mut inverse_bind = Vec::with_capacity(joint_count);
        for index in 0..joint_count {
            let local = local_matrix(&rest_values[index]);
            let model = match parents[index] {
                PARENT_NONE => local,
                parent => rest_models[parent as usize].mul(local),
            };
            rest_models[index] = model;
            let inverse = match affine_inverse(model) {
                Some(inverse) => inverse,
                None => return Err(RigError::DegenerateBind(index).into()),
            };
            inverse_bind.push(clean_zero_mat4(inverse));
        }

        let subtree_ends = compute_subtree_ends(&parents)?;
        let rig_hash = compute_rig_hash(name, &names, &parents, &rest_blocks, &inverse_bind);
        Ok(Self {
            name: name.to_string(),
            names,
            parents,
            rest: rest_blocks,
            inverse_bind,
            subtree_ends,
            rig_hash,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn rig_hash(&self) -> u64 {
        self.rig_hash
    }

    pub fn joint_count(&self) -> usize {
        self.names.len()
    }

    pub fn block_count(&self) -> usize {
        self.rest.len()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn name_of(&self, joint: usize) -> Option<&str> {
        self.names.get(joint).map(String::as_str)
    }

    pub fn find_joint(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|candidate| candidate == name)
    }

    pub fn parents(&self) -> &[u16] {
        &self.parents
    }

    pub fn parent(&self, joint: usize) -> Option<usize> {
        let parent = *self.parents.get(joint)?;
        if parent == PARENT_NONE {
            None
        } else {
            Some(parent as usize)
        }
    }

    pub fn rest_blocks(&self) -> &[Transformx4] {
        &self.rest
    }

    pub fn rest_pose(&self, joint: usize) -> Option<Transform> {
        if joint >= self.joint_count() {
            return None;
        }
        let block = self.rest.get(joint / 4)?;
        Some(block.lane(joint % 4))
    }

    pub fn inverse_binds(&self) -> &[Mat4] {
        &self.inverse_bind
    }

    pub fn inverse_bind(&self, joint: usize) -> Option<Mat4> {
        self.inverse_bind.get(joint).copied()
    }

    pub fn subtree_range(&self, joint: usize) -> Option<Range<usize>> {
        if joint >= self.joint_count() {
            return None;
        }
        let end = *self.subtree_ends.get(joint)? as usize;
        Some(joint..end)
    }

    pub fn rest_model_matrices(&self) -> Vec<Mat4> {
        let joint_count = self.joint_count();
        let mut models = vec![Mat4::IDENTITY; joint_count];
        for index in 0..joint_count {
            let local = match self.rest_pose(index) {
                Some(transform) => local_matrix(&transform),
                None => Mat4::IDENTITY,
            };
            models[index] = match self.parent(index) {
                None => local,
                Some(parent) => models[parent].mul(local),
            };
        }
        models
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        crate::format::rig::encode_rig(self)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        crate::format::rig::decode_rig(bytes)
    }

    pub fn from_document(document: &crate::doc::rig::RigDocument) -> Result<Self, Error> {
        document.to_rig()
    }

    pub(crate) fn from_validated_parts(
        name: String,
        names: Vec<String>,
        parents: Vec<u16>,
        rest: Vec<Transformx4>,
        inverse_bind: Vec<Mat4>,
        rig_hash: u64,
    ) -> Result<Self, Error> {
        let subtree_ends = compute_subtree_ends(&parents)?;
        Ok(Self {
            name,
            names,
            parents,
            rest,
            inverse_bind,
            subtree_ends,
            rig_hash,
        })
    }

    pub(crate) fn check_bind_consistency(&self) -> Result<(), Error> {
        let models = self.rest_model_matrices();
        for (joint, model) in models.iter().enumerate() {
            let inverse = match self.inverse_bind.get(joint) {
                Some(inverse) => *inverse,
                None => {
                    return Err(RigError::Format("inverse bind table is short".to_string()).into());
                }
            };
            let product = model.mul(inverse);
            let mut scale = 1.0f32;
            for col in 0..4 {
                for row in 0..4 {
                    scale = scale.max(model.cols[col][row].abs());
                    scale = scale.max(inverse.cols[col][row].abs());
                }
            }
            let tolerance = 1.0e-4 * scale;
            for col in 0..4 {
                for row in 0..4 {
                    let expected = if col == row { 1.0 } else { 0.0 };
                    let value = product.cols[col][row];
                    if !value.is_finite() || (value - expected).abs() > tolerance {
                        return Err(RigError::BindMismatch(joint).into());
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn computed_hash(&self) -> u64 {
        compute_rig_hash(
            &self.name,
            &self.names,
            &self.parents,
            &self.rest,
            &self.inverse_bind,
        )
    }
}

pub(crate) fn validate_name(field: &str, name: &str) -> Result<(), Error> {
    if name.is_empty() || name.len() > MAX_JOINT_NAME_BYTES || name.contains('\0') {
        return Err(RigError::InvalidName(format!(
            "{field} must be 1..={MAX_JOINT_NAME_BYTES} UTF-8 bytes without NUL"
        ))
        .into());
    }
    Ok(())
}

fn normalize_rest(position: usize, transform: Transform) -> Result<Transform, Error> {
    if !transform.translation.is_finite() {
        return Err(RigError::NonFinite(format!("joint {position} translation")).into());
    }
    if !transform.scale.is_finite() {
        return Err(RigError::NonFinite(format!("joint {position} scale")).into());
    }
    if !transform.rotation.is_finite() {
        return Err(RigError::NonFinite(format!("joint {position} rotation")).into());
    }
    let length_sq = transform.rotation.length_sq();
    if !(length_sq > 1.0e-12) || !length_sq.is_finite() {
        return Err(RigError::InvalidRotation(format!("joint {position}")).into());
    }
    let rotation = transform
        .rotation
        .normalize_or(Quat::IDENTITY)
        .canonicalize();
    Ok(Transform {
        translation: clean_zero_vec3(transform.translation),
        rotation,
        scale: clean_zero_vec3(transform.scale),
    })
}

fn compute_subtree_ends(parents: &[u16]) -> Result<Vec<u32>, Error> {
    let joint_count = parents.len();
    if joint_count == 0 {
        return Err(RigError::Empty.into());
    }
    let mut ends = vec![joint_count as u32; joint_count];
    let mut stack: Vec<usize> = Vec::with_capacity(joint_count);
    for (index, raw_parent) in parents.iter().enumerate() {
        let parent = *raw_parent;
        if index == 0 {
            if parent != PARENT_NONE {
                return Err(RigError::Format("root joint must have no parent".to_string()).into());
            }
            stack.push(0);
            continue;
        }
        if parent == PARENT_NONE || parent as usize >= index {
            return Err(RigError::Format(format!(
                "joint {index} parent {parent} is not before it"
            ))
            .into());
        }
        let parent_index = parent as usize;
        loop {
            let top = match stack.last() {
                Some(top) => *top,
                None => {
                    return Err(
                        RigError::Format("joint order is not DFS preorder".to_string()).into(),
                    );
                }
            };
            if top == parent_index {
                break;
            }
            if let Some(closed) = stack.pop() {
                ends[closed] = index as u32;
            }
        }
        stack.push(index);
    }
    for closed in stack {
        ends[closed] = joint_count as u32;
    }
    Ok(ends)
}

pub(crate) fn clean_zero_f32(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

pub(crate) fn canonical_f32_bits(value: f32) -> u32 {
    clean_zero_f32(value).to_bits()
}

pub(crate) fn clean_zero_vec3(value: Vec3) -> Vec3 {
    Vec3::new(
        clean_zero_f32(value.x),
        clean_zero_f32(value.y),
        clean_zero_f32(value.z),
    )
}

pub(crate) fn clean_zero_mat4(value: Mat4) -> Mat4 {
    let mut cols = value.cols;
    for col in &mut cols {
        for entry in col {
            *entry = clean_zero_f32(*entry);
        }
    }
    Mat4::from_cols(cols)
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn hash_u16(hash: u64, value: u16) -> u64 {
    fnv1a_update(hash, &value.to_le_bytes())
}

fn hash_u32(hash: u64, value: u32) -> u64 {
    fnv1a_update(hash, &value.to_le_bytes())
}

fn hash_f32(hash: u64, value: f32) -> u64 {
    fnv1a_update(hash, &canonical_f32_bits(value).to_le_bytes())
}

fn hash_string(mut hash: u64, value: &str) -> u64 {
    hash = hash_u32(hash, value.len() as u32);
    fnv1a_update(hash, value.as_bytes())
}

fn compute_rig_hash(
    name: &str,
    names: &[String],
    parents: &[u16],
    rest: &[Transformx4],
    inverse_bind: &[Mat4],
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    hash = hash_string(hash, name);
    hash = hash_u32(hash, names.len() as u32);
    for (index, joint_name) in names.iter().enumerate() {
        hash = hash_string(hash, joint_name);
        let parent = parents.get(index).copied().unwrap_or(PARENT_NONE);
        hash = hash_u16(hash, parent);
        if let Some(block) = rest.get(index / 4) {
            let transform = block.lane(index % 4);
            hash = hash_f32(hash, transform.translation.x);
            hash = hash_f32(hash, transform.translation.y);
            hash = hash_f32(hash, transform.translation.z);
            let rotation = transform.rotation.canonicalize();
            hash = hash_f32(hash, rotation.x);
            hash = hash_f32(hash, rotation.y);
            hash = hash_f32(hash, rotation.z);
            hash = hash_f32(hash, rotation.w);
            hash = hash_f32(hash, transform.scale.x);
            hash = hash_f32(hash, transform.scale.y);
            hash = hash_f32(hash, transform.scale.z);
        }
        if let Some(matrix) = inverse_bind.get(index) {
            for col in 0..4 {
                for row in 0..4 {
                    hash = hash_f32(hash, matrix.cols[col][row]);
                }
            }
        }
    }
    hash
}
