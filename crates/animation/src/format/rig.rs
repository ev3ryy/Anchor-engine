//! Binary `RIG1` cooked rig format.

use std::collections::BTreeSet;

use crate::error::{Error, RigError};
use crate::math::{Mat4, Quat, Transform, Transformx4, Vec3, affine_inverse};
use crate::rig::{MAX_JOINT_NAME_BYTES, MAX_JOINTS, PARENT_NONE, Rig};

pub const RIG_MAGIC: [u8; 4] = *b"RIG1";
pub const RIG_VERSION: u32 = 1;
pub const RIG_ALIGN: usize = 16;
pub const RIG_SECTION_COUNT: usize = 5;
pub const RIG_HEADER_SIZE: usize = 112;
pub const SECTION_NAMES: usize = 0;
pub const SECTION_PARENTS: usize = 1;
pub const SECTION_REST: usize = 2;
pub const SECTION_INVERSE_BIND: usize = 3;
pub const SECTION_RESERVED: usize = 4;

const REST_FLOATS_PER_BLOCK: usize = 40;
const REST_BYTES_PER_BLOCK: usize = REST_FLOATS_PER_BLOCK * 4;
const MATRIX_FLOATS: usize = 16;

#[derive(Clone, Copy, Debug)]
struct SectionSpan {
    offset: u64,
    length: u64,
}

#[derive(Clone, Copy, Debug)]
struct RigHeader {
    rig_hash: u64,
    joint_count: usize,
    spans: [SectionSpan; RIG_SECTION_COUNT],
}

pub fn encode_rig(rig: &Rig) -> Result<Vec<u8>, Error> {
    let joint_count = rig.joint_count();
    if joint_count == 0 {
        return Err(RigError::Empty.into());
    }
    if joint_count > MAX_JOINTS {
        return Err(RigError::TooManyJoints.into());
    }
    if rig.block_count() != joint_count.div_ceil(4) {
        return Err(RigError::Format("rest block count mismatch".to_string()).into());
    }
    if rig.inverse_binds().len() != joint_count {
        return Err(RigError::Format("inverse bind count mismatch".to_string()).into());
    }
    if rig.computed_hash() != rig.rig_hash() {
        return Err(RigError::HashMismatch {
            stored: rig.rig_hash(),
            computed: rig.computed_hash(),
        }
        .into());
    }

    let mut names_section = Vec::new();
    push_u32(&mut names_section, u32_from_usize(joint_count + 1)?);
    push_string(&mut names_section, rig.name())?;
    for name in rig.names() {
        push_string(&mut names_section, name)?;
    }

    let mut parents_section = Vec::with_capacity(joint_count * 2);
    for parent in rig.parents() {
        parents_section.extend_from_slice(&parent.to_le_bytes());
    }

    let mut rest_section = Vec::with_capacity(rig.block_count() * REST_BYTES_PER_BLOCK);
    for block in rig.rest_blocks() {
        push_f32_slice(&mut rest_section, &block.translation.x);
        push_f32_slice(&mut rest_section, &block.translation.y);
        push_f32_slice(&mut rest_section, &block.translation.z);
        push_f32_slice(&mut rest_section, &block.rotation.x);
        push_f32_slice(&mut rest_section, &block.rotation.y);
        push_f32_slice(&mut rest_section, &block.rotation.z);
        push_f32_slice(&mut rest_section, &block.rotation.w);
        push_f32_slice(&mut rest_section, &block.scale.x);
        push_f32_slice(&mut rest_section, &block.scale.y);
        push_f32_slice(&mut rest_section, &block.scale.z);
    }

    let mut inverse_section = Vec::with_capacity(joint_count * MATRIX_FLOATS * 4);
    for matrix in rig.inverse_binds() {
        conv_matrix_to_bytes(&mut inverse_section, matrix);
    }

    let reserved_section: [u8; 0] = [];
    let sections: [&[u8]; RIG_SECTION_COUNT] = [
        &names_section,
        &parents_section,
        &rest_section,
        &inverse_section,
        &reserved_section,
    ];

    let mut spans = [SectionSpan {
        offset: 0,
        length: 0,
    }; RIG_SECTION_COUNT];
    let mut cursor = RIG_HEADER_SIZE as u64;
    for (index, section) in sections.iter().enumerate() {
        let aligned = align_up_u64(cursor)?;
        let length = section.len() as u64;
        let end = aligned
            .checked_add(length)
            .ok_or_else(|| RigError::Format("section range overflow".to_string()))?;
        spans[index] = SectionSpan {
            offset: aligned,
            length,
        };
        cursor = end;
    }

    let mut out = Vec::with_capacity(cursor as usize);
    out.extend_from_slice(&RIG_MAGIC);
    push_u32(&mut out, RIG_VERSION);
    push_u64(&mut out, rig.rig_hash());
    push_u32(&mut out, u32_from_usize(joint_count)?);
    push_u32(&mut out, RIG_SECTION_COUNT as u32);
    push_u32(&mut out, RIG_HEADER_SIZE as u32);
    push_u32(&mut out, 0);
    for span in spans {
        push_u64(&mut out, span.offset);
        push_u64(&mut out, span.length);
    }
    if out.len() != RIG_HEADER_SIZE {
        return Err(RigError::Format("unexpected header size".to_string()).into());
    }
    for (index, section) in sections.iter().enumerate() {
        let target = spans[index].offset as usize;
        if out.len() > target {
            return Err(RigError::Format("section layout overlaps header".to_string()).into());
        }
        out.resize(target, 0);
        out.extend_from_slice(section);
    }
    if out.len() as u64 != cursor {
        return Err(RigError::Format("encoded size mismatch".to_string()).into());
    }
    Ok(out)
}

pub fn decode_rig(bytes: &[u8]) -> Result<Rig, Error> {
    let header = parse_header(bytes)?;
    let joint_count = header.joint_count;

    let names_section = section_bytes(bytes, header.spans[SECTION_NAMES], "names")?;
    let (rig_name, names) = parse_names(names_section, joint_count)?;

    let parents_section = section_bytes(bytes, header.spans[SECTION_PARENTS], "parents")?;
    let parents = parse_parents(parents_section, joint_count)?;

    let rest_section = section_bytes(bytes, header.spans[SECTION_REST], "rest")?;
    let rest = parse_rest(rest_section, joint_count)?;

    let inverse_section = section_bytes(bytes, header.spans[SECTION_INVERSE_BIND], "inverse bind")?;
    let inverse_bind = parse_inverse_bind(inverse_section, joint_count)?;

    let reserved_section = section_bytes(bytes, header.spans[SECTION_RESERVED], "reserved")?;
    if !reserved_section.is_empty() {
        return Err(RigError::Format("reserved section is not empty".to_string()).into());
    }

    let rig = Rig::from_validated_parts(
        rig_name,
        names,
        parents,
        rest,
        inverse_bind,
        header.rig_hash,
    )?;
    let computed = rig.computed_hash();
    if computed != header.rig_hash {
        return Err(RigError::HashMismatch {
            stored: header.rig_hash,
            computed,
        }
        .into());
    }
    rig.check_bind_consistency()?;
    Ok(rig)
}

fn parse_header(bytes: &[u8]) -> Result<RigHeader, Error> {
    if bytes.len() < RIG_HEADER_SIZE {
        return Err(RigError::Format(format!(
            "truncated header: {} bytes, expected {RIG_HEADER_SIZE}",
            bytes.len()
        ))
        .into());
    }
    let magic = read_bytes(bytes, 0, 4)?;
    if magic != RIG_MAGIC {
        return Err(RigError::Format("bad RIG1 magic".to_string()).into());
    }
    let version = read_u32(bytes, 4)?;
    if version != RIG_VERSION {
        return Err(RigError::InvalidVersion(version).into());
    }
    let rig_hash = read_u64(bytes, 8)?;
    let joint_count_u32 = read_u32(bytes, 16)?;
    let section_count = read_u32(bytes, 20)? as usize;
    let header_size = read_u32(bytes, 24)? as usize;
    let reserved = read_u32(bytes, 28)?;
    if header_size != RIG_HEADER_SIZE {
        return Err(RigError::Format(format!(
            "header size {header_size}, expected {RIG_HEADER_SIZE}"
        ))
        .into());
    }
    if section_count != RIG_SECTION_COUNT {
        return Err(RigError::Format(format!(
            "section count {section_count}, expected {RIG_SECTION_COUNT}"
        ))
        .into());
    }
    if reserved != 0 {
        return Err(RigError::Format("header reserved field is non-zero".to_string()).into());
    }
    let joint_count = joint_count_u32 as usize;
    if joint_count == 0 {
        return Err(RigError::Empty.into());
    }
    if joint_count > MAX_JOINTS {
        return Err(RigError::TooManyJoints.into());
    }
    let mut spans = [SectionSpan {
        offset: 0,
        length: 0,
    }; RIG_SECTION_COUNT];
    let mut max_end = RIG_HEADER_SIZE as u64;
    for (index, span) in spans.iter_mut().enumerate() {
        let base = 32 + index * 16;
        let offset = read_u64(bytes, base)?;
        let length = read_u64(bytes, base + 8)?;
        if offset % RIG_ALIGN as u64 != 0 {
            return Err(RigError::Format(format!(
                "section {index} offset {offset} is not {RIG_ALIGN}-byte aligned"
            ))
            .into());
        }
        if offset < RIG_HEADER_SIZE as u64 {
            return Err(RigError::Format(format!(
                "section {index} offset {offset} overlaps the header"
            ))
            .into());
        }
        let end = offset
            .checked_add(length)
            .ok_or_else(|| RigError::Format(format!("section {index} range overflow")))?;
        if end > bytes.len() as u64 {
            return Err(RigError::Format(format!(
                "section {index} range {offset}..{end} exceeds {} bytes",
                bytes.len()
            ))
            .into());
        }
        if end > max_end {
            max_end = end;
        }
        *span = SectionSpan { offset, length };
    }
    for (left_index, left) in spans.iter().enumerate() {
        if left.length == 0 {
            continue;
        }
        let left_end = left.offset + left.length;
        for (right_index, right) in spans.iter().enumerate().skip(left_index + 1) {
            if right.length == 0 {
                continue;
            }
            let right_end = right.offset + right.length;
            if left.offset < right_end && right.offset < left_end {
                return Err(RigError::Format(format!(
                    "sections {left_index} and {right_index} overlap"
                ))
                .into());
            }
        }
    }
    if max_end != bytes.len() as u64 {
        return Err(RigError::Format(format!(
            "file is {} bytes, sections end at {max_end}",
            bytes.len()
        ))
        .into());
    }
    Ok(RigHeader {
        rig_hash,
        joint_count,
        spans,
    })
}

fn section_bytes<'a>(bytes: &'a [u8], span: SectionSpan, name: &str) -> Result<&'a [u8], Error> {
    let start = usize::try_from(span.offset)
        .map_err(|_| RigError::Format(format!("{name} section offset exceeds address space")))?;
    let length = usize::try_from(span.length)
        .map_err(|_| RigError::Format(format!("{name} section length exceeds address space")))?;
    read_bytes(bytes, start, length)
}

fn parse_names(section: &[u8], joint_count: usize) -> Result<(String, Vec<String>), Error> {
    let count = read_u32(section, 0)? as usize;
    let expected = joint_count
        .checked_add(1)
        .ok_or_else(|| RigError::Format("name count overflow".to_string()))?;
    if count != expected {
        return Err(RigError::Format(format!(
            "names section has {count} strings, expected {expected}"
        ))
        .into());
    }
    let mut cursor = 4usize;
    let mut strings = Vec::with_capacity(count);
    for index in 0..count {
        let length = read_u32(section, cursor)? as usize;
        cursor = cursor
            .checked_add(4)
            .ok_or_else(|| RigError::Format("name length offset overflow".to_string()))?;
        if length == 0 || length > MAX_JOINT_NAME_BYTES {
            return Err(RigError::InvalidName(format!(
                "string {index} has {length} bytes, expected 1..={MAX_JOINT_NAME_BYTES}"
            ))
            .into());
        }
        let raw = read_bytes(section, cursor, length)?;
        cursor = cursor
            .checked_add(length)
            .ok_or_else(|| RigError::Format("name offset overflow".to_string()))?;
        let text = std::str::from_utf8(raw)
            .map_err(|_| RigError::InvalidName(format!("string {index} is not UTF-8")))?;
        if text.contains('\0') {
            return Err(RigError::InvalidName(format!("string {index} contains NUL")).into());
        }
        strings.push(text.to_string());
    }
    if cursor != section.len() {
        return Err(RigError::Format("names section has trailing bytes".to_string()).into());
    }
    let mut iter = strings.into_iter();
    let rig_name = match iter.next() {
        Some(name) => name,
        None => return Err(RigError::Format("missing rig name".to_string()).into()),
    };
    let names: Vec<String> = iter.collect();
    let mut seen = BTreeSet::new();
    for name in &names {
        if !seen.insert(name.clone()) {
            return Err(RigError::DuplicateName(name.clone()).into());
        }
    }
    Ok((rig_name, names))
}

fn parse_parents(section: &[u8], joint_count: usize) -> Result<Vec<u16>, Error> {
    let expected = joint_count
        .checked_mul(2)
        .ok_or_else(|| RigError::Format("parent section size overflow".to_string()))?;
    if section.len() != expected {
        return Err(RigError::Format(format!(
            "parents section is {} bytes, expected {expected}",
            section.len()
        ))
        .into());
    }
    let mut parents = Vec::with_capacity(joint_count);
    for index in 0..joint_count {
        let parent = read_u16(section, index * 2)?;
        if index == 0 {
            if parent != PARENT_NONE {
                return Err(
                    RigError::Format("root joint must have parent NONE".to_string()).into(),
                );
            }
        } else if parent == PARENT_NONE || parent as usize >= index {
            return Err(
                RigError::Format(format!("joint {index} parent {parent} is invalid")).into(),
            );
        }
        parents.push(parent);
    }
    Ok(parents)
}

fn parse_rest(section: &[u8], joint_count: usize) -> Result<Vec<Transformx4>, Error> {
    let blocks = joint_count.div_ceil(4);
    let expected = blocks
        .checked_mul(REST_BYTES_PER_BLOCK)
        .ok_or_else(|| RigError::Format("rest section size overflow".to_string()))?;
    if section.len() != expected {
        return Err(RigError::Format(format!(
            "rest section is {} bytes, expected {expected}",
            section.len()
        ))
        .into());
    }
    let mut out = Vec::with_capacity(blocks);
    for block_index in 0..blocks {
        let base = block_index * REST_BYTES_PER_BLOCK;
        let mut values = [0.0f32; REST_FLOATS_PER_BLOCK];
        for (index, value) in values.iter_mut().enumerate() {
            let read = read_f32(section, base + index * 4)?;
            if !read.is_finite() {
                return Err(RigError::NonFinite(format!("rest block {block_index}")).into());
            }
            *value = read;
        }
        let array4 = |start: usize| -> [f32; 4] {
            [
                values[start],
                values[start + 1],
                values[start + 2],
                values[start + 3],
            ]
        };
        let block = Transformx4 {
            translation: crate::math::Vec3x4 {
                x: array4(0),
                y: array4(4),
                z: array4(8),
            },
            rotation: crate::math::Quatx4 {
                x: array4(12),
                y: array4(16),
                z: array4(20),
                w: array4(24),
            },
            scale: crate::math::Vec3x4 {
                x: array4(28),
                y: array4(32),
                z: array4(36),
            },
        };
        for lane in 0..4 {
            let joint = block_index * 4 + lane;
            let transform = block.lane(lane);
            if joint >= joint_count {
                if !is_identity(&transform) {
                    return Err(RigError::Format(format!(
                        "rest tail lane {joint} is not identity"
                    ))
                    .into());
                }
            } else {
                let rotation = transform.rotation;
                let length_sq = rotation.length_sq();
                if !length_sq.is_finite()
                    || length_sq <= 1.0e-12
                    || (length_sq - 1.0).abs() > 1.0e-3
                {
                    return Err(RigError::InvalidRotation(format!("joint {joint}")).into());
                }
            }
        }
        out.push(block);
    }
    Ok(out)
}

fn parse_inverse_bind(section: &[u8], joint_count: usize) -> Result<Vec<Mat4>, Error> {
    let expected = joint_count
        .checked_mul(MATRIX_FLOATS * 4)
        .ok_or_else(|| RigError::Format("inverse bind section size overflow".to_string()))?;
    if section.len() != expected {
        return Err(RigError::Format(format!(
            "inverse bind section is {} bytes, expected {expected}",
            section.len()
        ))
        .into());
    }
    let mut out = Vec::with_capacity(joint_count);
    for joint in 0..joint_count {
        let base = joint * MATRIX_FLOATS * 4;
        let mut cols = [[0.0f32; 4]; 4];
        for (col_index, col) in cols.iter_mut().enumerate() {
            for (row_index, entry) in col.iter_mut().enumerate() {
                let offset = base + (col_index * 4 + row_index) * 4;
                let value = read_f32(section, offset)?;
                if !value.is_finite() {
                    return Err(RigError::NonFinite(format!("inverse bind joint {joint}")).into());
                }
                *entry = value;
            }
        }
        let matrix = Mat4::from_cols(cols);
        if affine_inverse(matrix).is_none() {
            return Err(RigError::DegenerateBind(joint).into());
        }
        out.push(matrix);
    }
    Ok(out)
}

fn is_identity(transform: &Transform) -> bool {
    transform.translation == Vec3::ZERO
        && transform.rotation == Quat::IDENTITY
        && transform.scale == Vec3::ONE
}

fn read_bytes<'a>(bytes: &'a [u8], offset: usize, length: usize) -> Result<&'a [u8], Error> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| RigError::Format("byte range overflow".to_string()))?;
    bytes.get(offset..end).ok_or_else(|| {
        RigError::Format(format!(
            "unexpected end of data at {offset}..{end} ({} bytes)",
            bytes.len()
        ))
        .into()
    })
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, Error> {
    let raw = read_bytes(bytes, offset, 2)?;
    let array = [raw[0], raw[1]];
    Ok(u16::from_le_bytes(array))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let raw = read_bytes(bytes, offset, 4)?;
    let array = [raw[0], raw[1], raw[2], raw[3]];
    Ok(u32::from_le_bytes(array))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    let raw = read_bytes(bytes, offset, 8)?;
    let array = [
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ];
    Ok(u64::from_le_bytes(array))
}

fn read_f32(bytes: &[u8], offset: usize) -> Result<f32, Error> {
    let raw = read_bytes(bytes, offset, 4)?;
    let array = [raw[0], raw[1], raw[2], raw[3]];
    Ok(f32::from_le_bytes(array))
}

fn u32_from_usize(value: usize) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| RigError::Format("value exceeds u32".to_string()).into())
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_f32_slice(out: &mut Vec<u8>, values: &[f32; 4]) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn push_string(out: &mut Vec<u8>, text: &str) -> Result<(), Error> {
    push_u32(out, u32_from_usize(text.len())?);
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

fn conv_matrix_to_bytes(out: &mut Vec<u8>, matrix: &Mat4) {
    for col in &matrix.cols {
        for value in col {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
}

fn align_up_u64(value: u64) -> Result<u64, Error> {
    let align = RIG_ALIGN as u64;
    value
        .checked_add(align - 1)
        .map(|sum| sum & !(align - 1))
        .ok_or_else(|| RigError::Format("alignment overflow".to_string()).into())
}
