//! Binary `ANM1` cooked animation clip format.

use std::collections::BTreeSet;

use crate::clip::{
    Clip, ClipEvent, ClipStream, Looping, MAX_CLIP_NAME_BYTES, MAX_COOKED_CLIP_BYTES,
    MAX_DURATION_UNITS, MAX_EVENT_NAME_BYTES, MAX_EVENTS, MAX_KEYS_PER_STREAM, MAX_TIMEPOINTS,
    NEXT_NONE, RootMotionMode, Snapshot, StreamKey, TIME_HZ, TRACK_MASK, TRACK_RESERVED_MASK,
};
use crate::error::{ClipError, Error};
use crate::quantization::{Float3Key, QuatKey};
use crate::rig::MAX_JOINTS;
use crate::root_motion::{RootMotionKey, RootMotionTrack};

pub const ANM_MAGIC: [u8; 4] = *b"ANM1";
pub const ANM_VERSION: u32 = 1;
pub const ANM_ALIGN: usize = 16;
pub const ANM_SECTION_COUNT: usize = 7;
pub const ANM_HEADER_PREFIX: usize = 192;
pub const ANM_HEADER_SIZE: usize = ANM_HEADER_PREFIX + ANM_SECTION_COUNT * 16;
pub const SECTION_TRANSLATION: usize = 0;
pub const SECTION_ROTATION: usize = 1;
pub const SECTION_SCALE: usize = 2;
pub const SECTION_EVENT_NAMES: usize = 3;
pub const SECTION_EVENTS: usize = 4;
pub const SECTION_ROOT_MOTION: usize = 5;
pub const SECTION_ADDITIVE_METADATA: usize = 6;

pub const FLAG_DEFAULT_LOOP: u16 = 1 << 0;
pub const FLAG_ADDITIVE: u16 = 1 << 1;
pub const FLAG_ROOT_MOTION: u16 = 1 << 2;
pub const FLAG_PING_PONG: u16 = 1 << 3;
const FLAG_MASK: u16 = 0x000F;

const STREAM_HEADER_SIZE: usize = 12;
const KEY_BYTES: usize = 6;
const KEY_RECORD_BYTES: usize = 2 + 2 + 4 + KEY_BYTES;

#[derive(Clone, Copy, Debug)]
struct SectionSpan {
    offset: u64,
    length: u64,
}

#[derive(Clone, Debug)]
struct ClipHeader {
    rig_hash: u64,
    duration_units: u32,
    joint_count: usize,
    looping: Looping,
    additive: bool,
    root_motion: RootMotionMode,
    snapshot_stride_units: u32,
    event_count: usize,
    name: String,
    spans: [SectionSpan; ANM_SECTION_COUNT],
}

trait KeyBytes: Copy {
    fn write_key(self, out: &mut Vec<u8>);
    fn read_key(bytes: &[u8], offset: usize) -> Result<Self, Error>;
    fn is_finite(self) -> bool;
}

impl KeyBytes for Float3Key {
    fn write_key(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_bytes());
    }

    fn read_key(bytes: &[u8], offset: usize) -> Result<Self, Error> {
        let raw = read_exact_6(bytes, offset)?;
        Ok(Float3Key::from_bytes(raw))
    }

    fn is_finite(self) -> bool {
        self.decode().is_finite()
    }
}

impl KeyBytes for QuatKey {
    fn write_key(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_bytes());
    }

    fn read_key(bytes: &[u8], offset: usize) -> Result<Self, Error> {
        let raw = read_exact_6(bytes, offset)?;
        Ok(QuatKey::from_bytes(raw))
    }

    fn is_finite(self) -> bool {
        self.decode().is_finite()
    }
}

fn read_exact_6(bytes: &[u8], offset: usize) -> Result<[u8; KEY_BYTES], Error> {
    let raw = read_bytes(bytes, offset, KEY_BYTES)?;
    let mut out = [0u8; KEY_BYTES];
    out.copy_from_slice(raw);
    Ok(out)
}

pub fn encode_anm(clip: &Clip) -> Result<Vec<u8>, Error> {
    let joint_count = clip.joint_count();
    if joint_count == 0 {
        return Err(ClipError::InvalidInput("clip has no joints".to_string()).into());
    }
    if joint_count > MAX_JOINTS {
        return Err(ClipError::InvalidInput(format!(
            "clip has {joint_count} joints, max {MAX_JOINTS}"
        ))
        .into());
    }
    let duration_units = clip.duration_units();
    if duration_units == 0 || duration_units > MAX_DURATION_UNITS {
        return Err(ClipError::InvalidDuration(format!(
            "clip has invalid duration_units {duration_units}"
        ))
        .into());
    }
    let name = clip.name();
    if name.is_empty() || name.len() > MAX_CLIP_NAME_BYTES || name.contains('\0') {
        return Err(ClipError::InvalidName(format!(
            "{name:?}: must be 1..={MAX_CLIP_NAME_BYTES} UTF-8 bytes without NUL"
        ))
        .into());
    }
    validate_snapshot_stride(clip)?;
    validate_events(clip)?;

    let translation = encode_stream(clip.translation(), joint_count)?;
    let rotation = encode_stream(clip.rotation(), joint_count)?;
    let scale = encode_stream(clip.scale(), joint_count)?;
    let (event_names, events) = encode_events(clip)?;
    let root_motion = encode_root_motion(clip)?;
    let empty: [u8; 0] = [];
    let sections: [&[u8]; ANM_SECTION_COUNT] = [
        &translation,
        &rotation,
        &scale,
        &event_names,
        &events,
        &root_motion,
        &empty,
    ];

    let mut spans = [SectionSpan {
        offset: 0,
        length: 0,
    }; ANM_SECTION_COUNT];
    let mut cursor = ANM_HEADER_SIZE as u64;
    for (index, section) in sections.iter().enumerate() {
        let aligned = align_up_u64(cursor)?;
        let length = section.len() as u64;
        let end = aligned
            .checked_add(length)
            .ok_or_else(|| ClipError::Format("section range overflow".to_string()))?;
        spans[index] = SectionSpan {
            offset: aligned,
            length,
        };
        cursor = end;
    }
    if cursor > MAX_COOKED_CLIP_BYTES as u64 {
        return Err(ClipError::TooLarge(cursor as usize).into());
    }

    let flags = flags_for_clip(clip);
    let name_bytes = name.as_bytes();
    let mut out = Vec::with_capacity(cursor as usize);
    out.extend_from_slice(&ANM_MAGIC);
    push_u32(&mut out, ANM_VERSION);
    push_u64(&mut out, clip.rig_hash());
    push_u32(&mut out, duration_units);
    push_u16(&mut out, u16_from_usize(joint_count, "joint count")?);
    push_u16(&mut out, flags);
    push_u32(&mut out, clip.snapshot_stride_units());
    push_u32(&mut out, ANM_SECTION_COUNT as u32);
    push_u32(&mut out, ANM_HEADER_SIZE as u32);
    push_u32(
        &mut out,
        u32_from_usize(clip.events().len(), "event count")?,
    );
    push_u32(&mut out, u32_from_usize(name_bytes.len(), "name length")?);
    if out.len() != 44 {
        return Err(ClipError::Format("unexpected header prefix size".to_string()).into());
    }
    out.extend_from_slice(name_bytes);
    out.resize(44 + MAX_CLIP_NAME_BYTES, 0);
    out.resize(ANM_HEADER_PREFIX, 0);
    if out.len() != ANM_HEADER_PREFIX {
        return Err(ClipError::Format("unexpected header name size".to_string()).into());
    }
    for span in spans {
        push_u64(&mut out, span.offset);
        push_u64(&mut out, span.length);
    }
    if out.len() != ANM_HEADER_SIZE {
        return Err(ClipError::Format("unexpected header size".to_string()).into());
    }
    for (index, section) in sections.iter().enumerate() {
        let target = spans[index].offset as usize;
        if out.len() > target {
            return Err(ClipError::Format("section layout overlaps header".to_string()).into());
        }
        out.resize(target, 0);
        out.extend_from_slice(section);
    }
    if out.len() as u64 != cursor {
        return Err(ClipError::Format("encoded size mismatch".to_string()).into());
    }
    if out.len() > MAX_COOKED_CLIP_BYTES {
        return Err(ClipError::TooLarge(out.len()).into());
    }
    Ok(out)
}

fn encode_root_motion(clip: &Clip) -> Result<Vec<u8>, Error> {
    let Some(track) = clip.root_motion_track() else {
        return Ok(Vec::new());
    };
    if track.is_empty() {
        return Ok(Vec::new());
    }
    track.validate(clip.duration_units())?;
    let keys = track.keys();
    let mut out = Vec::with_capacity(ROOT_MOTION_HEADER_BYTES + keys.len() * ROOT_MOTION_KEY_BYTES);
    push_u32(&mut out, u32_from_usize(keys.len(), "root motion key count")?);
    push_u32(&mut out, 0);
    for key in keys {
        push_u32(&mut out, key.time_units);
        out.push(key.flags);
        out.extend_from_slice(&[0u8; 3]);
        for value in [
            key.translation.x,
            key.translation.y,
            key.translation.z,
            key.rotation.x,
            key.rotation.y,
            key.rotation.z,
            key.rotation.w,
        ] {
            push_u32(&mut out, value.to_bits());
        }
    }
    Ok(out)
}

const ROOT_MOTION_HEADER_BYTES: usize = 8;
const ROOT_MOTION_KEY_BYTES: usize = 4 + 1 + 3 + 7 * 4;

fn decode_root_motion(
    section: &[u8],
    duration_units: u32,
    root_motion: RootMotionMode,
) -> Result<Option<RootMotionTrack>, Error> {
    if section.is_empty() {
        return Ok(None);
    }
    if root_motion != RootMotionMode::Extract {
        return Err(ClipError::Format(
            "root motion section is present without the root_motion flag".to_string(),
        )
        .into());
    }
    if section.len() < ROOT_MOTION_HEADER_BYTES {
        return Err(ClipError::InvalidStream {
            stream: "root motion",
            reason: format!(
                "section is {} bytes, shorter than the {ROOT_MOTION_HEADER_BYTES}-byte header",
                section.len()
            ),
        }
        .into());
    }
    let key_count = read_u32(section, 0)? as usize;
    if key_count > MAX_KEYS_PER_STREAM {
        return Err(ClipError::TooManyKeys(format!(
            "root motion stream has {key_count} keys, max {MAX_KEYS_PER_STREAM}"
        ))
        .into());
    }
    if read_u32(section, 4)? != 0 {
        return Err(ClipError::Format(
            "root motion section reserved field is non-zero".to_string(),
        )
        .into());
    }
    let expected = ROOT_MOTION_HEADER_BYTES
        .checked_add(
            key_count
                .checked_mul(ROOT_MOTION_KEY_BYTES)
                .ok_or_else(|| ClipError::InvalidStream {
                    stream: "root motion",
                    reason: "section size overflow".to_string(),
                })?,
        )
        .ok_or_else(|| ClipError::InvalidStream {
            stream: "root motion",
            reason: "section size overflow".to_string(),
        })?;
    if section.len() != expected {
        return Err(ClipError::InvalidStream {
            stream: "root motion",
            reason: format!(
                "section is {} bytes, expected {expected}",
                section.len()
            ),
        }
        .into());
    }
    let mut keys = Vec::with_capacity(key_count);
    let mut previous_time: Option<u32> = None;
    for index in 0..key_count {
        let offset = ROOT_MOTION_HEADER_BYTES + index * ROOT_MOTION_KEY_BYTES;
        let time_units = read_u32(section, offset)?;
        if let Some(previous) = previous_time
            && time_units <= previous
        {
            return Err(ClipError::InvalidStream {
                stream: "root motion",
                reason: format!(
                    "key {index} time {time_units} is not strictly greater than previous {previous}"
                ),
            }
            .into());
        }
        previous_time = Some(time_units);
        let flags = *section
            .get(offset + 4)
            .ok_or_else(|| ClipError::Format("root motion key flag is missing".to_string()))?;
        for pad in 0..3 {
            if section.get(offset + 5 + pad).copied().unwrap_or(1) != 0 {
                return Err(ClipError::Format(
                    "root motion key padding is non-zero".to_string(),
                )
                .into());
            }
        }
        let mut values = [0.0f32; 7];
        for (component, slot) in values.iter_mut().enumerate() {
            let bits = read_u32(section, offset + 8 + component * 4)?;
            let value = f32::from_bits(bits);
            if !value.is_finite() {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: format!("key {index} has a non-finite value"),
                }
                .into());
            }
            *slot = value;
        }
        let translation = crate::math::Vec3::new(values[0], values[1], values[2]);
        let rotation = crate::math::Quat::new(values[3], values[4], values[5], values[6]);
        if !(rotation.length_sq() > 1e-12) {
            return Err(ClipError::InvalidStream {
                stream: "root motion",
                reason: format!("key {index} has a zero rotation quaternion"),
            }
            .into());
        }
        if flags & !(crate::root_motion::ROOT_STEP_TRANSLATION
            | crate::root_motion::ROOT_STEP_ROTATION)
            != 0
        {
            return Err(ClipError::InvalidStream {
                stream: "root motion",
                reason: format!("key {index} has reserved step bits"),
            }
            .into());
        }
        keys.push(RootMotionKey::new(time_units, translation, rotation, flags));
    }
    let track = RootMotionTrack::from_keys(keys);
    track.validate(duration_units)?;
    Ok(Some(track))
}

fn flags_for_clip(clip: &Clip) -> u16 {
    let mut flags = 0u16;
    match clip.looping() {
        Looping::Once => {}
        Looping::Loop => flags |= FLAG_DEFAULT_LOOP,
        Looping::PingPong => flags |= FLAG_DEFAULT_LOOP | FLAG_PING_PONG,
    }
    if clip.is_additive() {
        flags |= FLAG_ADDITIVE;
    }
    if clip.root_motion() == RootMotionMode::Extract {
        flags |= FLAG_ROOT_MOTION;
    }
    flags
}

fn validate_snapshot_stride(clip: &Clip) -> Result<(), Error> {
    let stride = clip.snapshot_stride_units();
    if stride != 0 && stride % TIME_HZ != 0 {
        return Err(ClipError::InvalidInput(format!(
            "snapshot stride {stride} is not a multiple of TIME_HZ"
        ))
        .into());
    }
    let expected = expected_snapshot_count(clip.duration_units(), stride);
    for (name, count) in [
        ("translation", clip.translation().snapshots().len()),
        ("rotation", clip.rotation().snapshots().len()),
        ("scale", clip.scale().snapshots().len()),
    ] {
        if count as u32 != expected {
            return Err(ClipError::InvalidInput(format!(
                "{name} stream has {count} snapshots, expected {expected}"
            ))
            .into());
        }
    }
    Ok(())
}

fn validate_events(clip: &Clip) -> Result<(), Error> {
    if clip.events().len() > MAX_EVENTS {
        return Err(ClipError::TooManyEvents.into());
    }
    let mut previous_time: Option<u32> = None;
    for (index, event) in clip.events().iter().enumerate() {
        if event.name.is_empty()
            || event.name.len() > MAX_EVENT_NAME_BYTES
            || event.name.contains('\0')
        {
            return Err(ClipError::InvalidEvent {
                index,
                reason: format!(
                    "event name must be 1..={MAX_EVENT_NAME_BYTES} UTF-8 bytes without NUL"
                ),
            }
            .into());
        }
        if event.time_units > clip.duration_units() {
            return Err(ClipError::InvalidEvent {
                index,
                reason: format!(
                    "time {} is outside 0..={}",
                    event.time_units,
                    clip.duration_units()
                ),
            }
            .into());
        }
        if let Some(previous) = previous_time
            && event.time_units < previous
        {
            return Err(ClipError::InvalidEvent {
                index,
                reason: "events are not sorted by time".to_string(),
            }
            .into());
        }
        previous_time = Some(event.time_units);
    }
    Ok(())
}

fn encode_events(clip: &Clip) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let mut names: Vec<&str> = Vec::new();
    let mut indices = std::collections::BTreeMap::<String, u32>::new();
    let mut event_bytes = Vec::with_capacity(clip.events().len() * 8);
    for event in clip.events() {
        let name_index = match indices.get(&event.name) {
            Some(index) => *index,
            None => {
                let index = u32_from_usize(names.len(), "event name index")?;
                names.push(event.name.as_str());
                indices.insert(event.name.clone(), index);
                index
            }
        };
        push_u32(&mut event_bytes, event.time_units);
        push_u32(&mut event_bytes, name_index);
    }
    let mut name_bytes = Vec::new();
    push_u32(&mut name_bytes, u32_from_usize(names.len(), "event name count")?);
    for name in &names {
        push_u32(&mut name_bytes, u32_from_usize(name.len(), "event name length")?);
        name_bytes.extend_from_slice(name.as_bytes());
    }
    Ok((name_bytes, event_bytes))
}

fn encode_stream<V: KeyBytes>(stream: &ClipStream<V>, joint_count: usize) -> Result<Vec<u8>, Error> {
    let timepoints = stream.timepoints();
    let keys = stream.keys();
    let snapshots = stream.snapshots();
    if timepoints.len() < 2 || timepoints.len() > MAX_TIMEPOINTS {
        return Err(ClipError::TooManyKeys(format!(
            "stream has {} timepoints, expected 2..={MAX_TIMEPOINTS}",
            timepoints.len()
        ))
        .into());
    }
    if keys.len() > MAX_KEYS_PER_STREAM {
        return Err(ClipError::TooManyKeys(format!(
            "stream has {} keys, max {MAX_KEYS_PER_STREAM}",
            keys.len()
        ))
        .into());
    }
    let mut out = Vec::new();
    push_u32(&mut out, u32_from_usize(timepoints.len(), "timepoint count")?);
    push_u32(&mut out, u32_from_usize(keys.len(), "key count")?);
    push_u32(&mut out, u32_from_usize(snapshots.len(), "snapshot count")?);
    for time in timepoints {
        push_u32(&mut out, *time);
    }
    for key in keys {
        push_u16(&mut out, key.time_index());
    }
    for key in keys {
        push_u16(&mut out, key.track_step());
    }
    for key in keys {
        push_u32(&mut out, key.next_same_track());
    }
    for key in keys {
        key.value().write_key(&mut out);
    }
    for snapshot in snapshots {
        if snapshot.left().len() != joint_count {
            return Err(ClipError::InvalidSnapshot {
                stream: "clip",
                index: 0,
                reason: format!(
                    "snapshot has {} left entries, expected {joint_count}",
                    snapshot.left().len()
                ),
            }
            .into());
        }
        for entry in snapshot.left() {
            push_u32(&mut out, *entry);
        }
        push_u32(&mut out, snapshot.cursor());
    }
    Ok(out)
}

pub fn decode_anm(bytes: &[u8]) -> Result<Clip, Error> {
    if bytes.len() > MAX_COOKED_CLIP_BYTES {
        return Err(ClipError::TooLarge(bytes.len()).into());
    }
    let header = parse_header(bytes)?;
    let translation_section = section_bytes(
        bytes,
        header.spans[SECTION_TRANSLATION],
        "translation",
    )?;
    let rotation_section = section_bytes(bytes, header.spans[SECTION_ROTATION], "rotation")?;
    let scale_section = section_bytes(bytes, header.spans[SECTION_SCALE], "scale")?;
    let event_names_section =
        section_bytes(bytes, header.spans[SECTION_EVENT_NAMES], "event names")?;
    let events_section = section_bytes(bytes, header.spans[SECTION_EVENTS], "events")?;
    let root_motion_section =
        section_bytes(bytes, header.spans[SECTION_ROOT_MOTION], "root motion")?;
    let additive_section = section_bytes(
        bytes,
        header.spans[SECTION_ADDITIVE_METADATA],
        "additive metadata",
    )?;
    if !additive_section.is_empty() {
        return Err(ClipError::Format(
            "additive metadata section is not supported in this build".to_string(),
        )
        .into());
    }

    let translation = decode_stream::<Float3Key>(
        translation_section,
        header.joint_count,
        header.duration_units,
        header.snapshot_stride_units,
        "translation",
    )?;
    let rotation = decode_stream::<QuatKey>(
        rotation_section,
        header.joint_count,
        header.duration_units,
        header.snapshot_stride_units,
        "rotation",
    )?;
    let scale = decode_stream::<Float3Key>(
        scale_section,
        header.joint_count,
        header.duration_units,
        header.snapshot_stride_units,
        "scale",
    )?;
    let events = decode_events(
        event_names_section,
        events_section,
        header.event_count,
        header.duration_units,
    )?;
    let root_motion_track = decode_root_motion(
        root_motion_section,
        header.duration_units,
        header.root_motion,
    )?;
    Ok(Clip::from_parts(
        header.name,
        header.rig_hash,
        header.duration_units,
        header.joint_count,
        header.looping,
        header.additive,
        header.root_motion,
        header.snapshot_stride_units,
        translation,
        rotation,
        scale,
        events,
        root_motion_track,
    ))
}

fn parse_header(bytes: &[u8]) -> Result<ClipHeader, Error> {
    if bytes.len() < ANM_HEADER_SIZE {
        return Err(ClipError::Format(format!(
            "truncated header: {} bytes, expected {ANM_HEADER_SIZE}",
            bytes.len()
        ))
        .into());
    }
    let magic = read_bytes(bytes, 0, 4)?;
    if magic != ANM_MAGIC {
        return Err(ClipError::Format("bad ANM1 magic".to_string()).into());
    }
    let version = read_u32(bytes, 4)?;
    if version != ANM_VERSION {
        return Err(ClipError::InvalidVersion(version).into());
    }
    let rig_hash = read_u64(bytes, 8)?;
    let duration_units = read_u32(bytes, 16)?;
    if duration_units == 0 || duration_units > MAX_DURATION_UNITS {
        return Err(ClipError::InvalidDuration(format!(
            "duration_units {duration_units} is outside 1..={MAX_DURATION_UNITS}"
        ))
        .into());
    }
    let joint_count = read_u16(bytes, 20)? as usize;
    if joint_count == 0 || joint_count > MAX_JOINTS {
        return Err(ClipError::Format(format!(
            "joint_count {joint_count} is outside 1..={MAX_JOINTS}"
        ))
        .into());
    }
    let flags = read_u16(bytes, 22)?;
    if flags & !FLAG_MASK != 0 {
        return Err(ClipError::Format(format!(
            "unknown header flag bits {:#x}",
            flags & !FLAG_MASK
        ))
        .into());
    }
    if flags & FLAG_PING_PONG != 0 && flags & FLAG_DEFAULT_LOOP == 0 {
        return Err(
            ClipError::Format("ping_pong flag requires default_loop".to_string()).into(),
        );
    }
    let looping = if flags & FLAG_DEFAULT_LOOP == 0 {
        Looping::Once
    } else if flags & FLAG_PING_PONG != 0 {
        Looping::PingPong
    } else {
        Looping::Loop
    };
    let additive = flags & FLAG_ADDITIVE != 0;
    let root_motion = if flags & FLAG_ROOT_MOTION != 0 {
        RootMotionMode::Extract
    } else {
        RootMotionMode::None
    };
    let snapshot_stride_units = read_u32(bytes, 24)?;
    if snapshot_stride_units != 0 && snapshot_stride_units % TIME_HZ != 0 {
        return Err(ClipError::Format(format!(
            "snapshot stride {snapshot_stride_units} is not a multiple of {TIME_HZ}"
        ))
        .into());
    }
    let section_count = read_u32(bytes, 28)? as usize;
    if section_count != ANM_SECTION_COUNT {
        return Err(ClipError::Format(format!(
            "section count {section_count}, expected {ANM_SECTION_COUNT}"
        ))
        .into());
    }
    let header_size = read_u32(bytes, 32)? as usize;
    if header_size != ANM_HEADER_SIZE {
        return Err(ClipError::Format(format!(
            "header size {header_size}, expected {ANM_HEADER_SIZE}"
        ))
        .into());
    }
    let event_count = read_u32(bytes, 36)? as usize;
    if event_count > MAX_EVENTS {
        return Err(ClipError::TooManyEvents.into());
    }
    let name_len = read_u32(bytes, 40)? as usize;
    if name_len == 0 || name_len > MAX_CLIP_NAME_BYTES {
        return Err(ClipError::InvalidName(format!(
            "name length {name_len} is outside 1..={MAX_CLIP_NAME_BYTES}"
        ))
        .into());
    }
    let name_field = read_bytes(bytes, 44, MAX_CLIP_NAME_BYTES)?;
    let name_raw = name_field
        .get(..name_len)
        .ok_or_else(|| ClipError::Format("name length exceeds header field".to_string()))?;
    let name = std::str::from_utf8(name_raw)
        .map_err(|_| ClipError::InvalidName("name is not UTF-8".to_string()))?
        .to_string();
    if name.contains('\0') {
        return Err(ClipError::InvalidName("name contains NUL".to_string()).into());
    }
    for padding in name_field.get(name_len..).unwrap_or(&[]) {
        if *padding != 0 {
            return Err(ClipError::Format("name padding is non-zero".to_string()).into());
        }
    }
    let reserved = read_bytes(bytes, 44 + MAX_CLIP_NAME_BYTES, ANM_HEADER_PREFIX - 44 - MAX_CLIP_NAME_BYTES)?;
    if reserved.iter().any(|byte| *byte != 0) {
        return Err(ClipError::Format("header reserved bytes are non-zero".to_string()).into());
    }

    let mut spans = [SectionSpan {
        offset: 0,
        length: 0,
    }; ANM_SECTION_COUNT];
    let mut max_end = ANM_HEADER_SIZE as u64;
    for (index, span) in spans.iter_mut().enumerate() {
        let base = ANM_HEADER_PREFIX + index * 16;
        let offset = read_u64(bytes, base)?;
        let length = read_u64(bytes, base + 8)?;
        if offset % ANM_ALIGN as u64 != 0 {
            return Err(ClipError::Format(format!(
                "section {index} offset {offset} is not {ANM_ALIGN}-byte aligned"
            ))
            .into());
        }
        if offset < ANM_HEADER_SIZE as u64 {
            return Err(ClipError::Format(format!(
                "section {index} offset {offset} overlaps the header"
            ))
            .into());
        }
        let end = offset
            .checked_add(length)
            .ok_or_else(|| ClipError::Format(format!("section {index} range overflow")))?;
        if end > bytes.len() as u64 {
            return Err(ClipError::Format(format!(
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
                return Err(ClipError::Format(format!(
                    "sections {left_index} and {right_index} overlap"
                ))
                .into());
            }
        }
    }
    if max_end != bytes.len() as u64 {
        return Err(ClipError::Format(format!(
            "file is {} bytes, sections end at {max_end}",
            bytes.len()
        ))
        .into());
    }
    Ok(ClipHeader {
        rig_hash,
        duration_units,
        joint_count,
        looping,
        additive,
        root_motion,
        snapshot_stride_units,
        event_count,
        name,
        spans,
    })
}

fn section_bytes<'a>(bytes: &'a [u8], span: SectionSpan, name: &str) -> Result<&'a [u8], Error> {
    let start = usize::try_from(span.offset)
        .map_err(|_| ClipError::Format(format!("{name} section offset exceeds address space")))?;
    let length = usize::try_from(span.length)
        .map_err(|_| ClipError::Format(format!("{name} section length exceeds address space")))?;
    read_bytes(bytes, start, length)
}

fn expected_snapshot_count(duration_units: u32, stride: u32) -> u32 {
    if stride == 0 {
        0
    } else {
        duration_units / stride + 1
    }
}

fn key_time<V: Copy>(key: &StreamKey<V>, timepoints: &[u32]) -> u32 {
    timepoints
        .get(key.time_index() as usize)
        .copied()
        .unwrap_or(u32::MAX)
}

fn decode_stream<V: KeyBytes>(
    section: &[u8],
    joint_count: usize,
    duration_units: u32,
    snapshot_stride_units: u32,
    stream_name: &'static str,
) -> Result<ClipStream<V>, Error> {
    if section.len() < STREAM_HEADER_SIZE {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: format!(
                "section is {} bytes, shorter than the {STREAM_HEADER_SIZE}-byte header",
                section.len()
            ),
        }
        .into());
    }
    let timepoint_count = read_u32(section, 0)? as usize;
    if !(2..=MAX_TIMEPOINTS).contains(&timepoint_count) {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: format!(
                "timepoint count {timepoint_count} is outside 2..={MAX_TIMEPOINTS}"
            ),
        }
        .into());
    }
    let key_count = read_u32(section, 4)? as usize;
    if key_count > MAX_KEYS_PER_STREAM {
        return Err(ClipError::TooManyKeys(format!(
            "{stream_name} stream has {key_count} keys, max {MAX_KEYS_PER_STREAM}"
        ))
        .into());
    }
    let snapshot_count = read_u32(section, 8)? as usize;
    let expected_snapshots = expected_snapshot_count(duration_units, snapshot_stride_units);
    if snapshot_count as u32 != expected_snapshots {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: format!(
                "snapshot count {snapshot_count} does not match stride {snapshot_stride_units} (expected {expected_snapshots})"
            ),
        }
        .into());
    }

    let timepoint_bytes = timepoint_count
        .checked_mul(4)
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "timepoint byte size overflow".to_string(),
        })?;
    let key_bytes = key_count
        .checked_mul(KEY_RECORD_BYTES)
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "key byte size overflow".to_string(),
        })?;
    let snapshot_entry_bytes = joint_count
        .checked_mul(4)
        .and_then(|value| value.checked_add(4))
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "snapshot entry size overflow".to_string(),
        })?;
    let snapshot_bytes = snapshot_count
        .checked_mul(snapshot_entry_bytes)
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "snapshot section size overflow".to_string(),
        })?;
    let expected_len = STREAM_HEADER_SIZE
        .checked_add(timepoint_bytes)
        .and_then(|value| value.checked_add(key_bytes))
        .and_then(|value| value.checked_add(snapshot_bytes))
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "stream section size overflow".to_string(),
        })?;
    if section.len() != expected_len {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: format!(
                "section is {} bytes, expected {expected_len}",
                section.len()
            ),
        }
        .into());
    }

    let timepoints_offset = STREAM_HEADER_SIZE;
    let time_index_offset = timepoints_offset + timepoint_bytes;
    let track_step_offset = time_index_offset + key_count * 2;
    let next_offset = track_step_offset + key_count * 2;
    let values_offset = next_offset + key_count * 4;
    let snapshots_offset = values_offset + key_count * KEY_BYTES;

    let mut timepoints = Vec::with_capacity(timepoint_count);
    let mut previous_time: Option<u32> = None;
    for index in 0..timepoint_count {
        let time = read_u32(section, timepoints_offset + index * 4)?;
        if let Some(previous) = previous_time
            && time <= previous
        {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!("timepoints are not strictly increasing at {index}"),
            }
            .into());
        }
        previous_time = Some(time);
        timepoints.push(time);
    }
    if timepoints.first().copied() != Some(0) {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: "timepoints must start at 0".to_string(),
        }
        .into());
    }
    if timepoints.last().copied() != Some(duration_units) {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: format!("timepoints must end at duration {duration_units}"),
        }
        .into());
    }

    let mut keys = Vec::with_capacity(key_count);
    let mut previous_pair: Option<(u16, u16)> = None;
    for index in 0..key_count {
        let time_index = read_u16(section, time_index_offset + index * 2)?;
        let track_step = read_u16(section, track_step_offset + index * 2)?;
        let next_same_track = read_u32(section, next_offset + index * 4)?;
        let value = V::read_key(section, values_offset + index * KEY_BYTES)?;
        if track_step & TRACK_RESERVED_MASK != 0 {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!(
                    "key {index} has reserved track_step bits {:#x}",
                    track_step & TRACK_RESERVED_MASK
                ),
            }
            .into());
        }
        let track = track_step & TRACK_MASK;
        if track as usize >= joint_count {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!(
                    "key {index} track {track} is outside joint_count {joint_count}"
                ),
            }
            .into());
        }
        if time_index as usize >= timepoint_count {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!(
                    "key {index} time_index {time_index} is outside {timepoint_count} timepoints"
                ),
            }
            .into());
        }
        if !value.is_finite() {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!("key {index} has a non-finite value"),
            }
            .into());
        }
        let pair = (time_index, track);
        if let Some(previous) = previous_pair
            && pair <= previous
        {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!("keys are not sorted strictly by (time, track) at key {index}"),
            }
            .into());
        }
        previous_pair = Some(pair);
        keys.push(StreamKey::new(
            time_index,
            track_step,
            next_same_track,
            value,
        ));
    }
    validate_stream_keys(&keys, &timepoints, joint_count, stream_name)?;

    let mut snapshots = Vec::with_capacity(snapshot_count);
    for index in 0..snapshot_count {
        let offset = snapshots_offset + index * snapshot_entry_bytes;
        let snapshot_time_u64 = (index as u64) * u64::from(snapshot_stride_units);
        let snapshot_time = match u32::try_from(snapshot_time_u64) {
            Ok(time) if time <= duration_units => time,
            _ => {
                return Err(ClipError::InvalidSnapshot {
                    stream: stream_name,
                    index,
                    reason: "snapshot time is beyond duration".to_string(),
                }
                .into());
            }
        };
        let mut left = Vec::with_capacity(joint_count);
        for track in 0..joint_count {
            left.push(read_u32(section, offset + track * 4)?);
        }
        let cursor = read_u32(section, offset + joint_count * 4)?;
        validate_snapshot(
            &left,
            cursor,
            snapshot_time,
            &keys,
            &timepoints,
            joint_count,
            stream_name,
            index,
        )?;
        snapshots.push(Snapshot::new(left, cursor));
    }
    Ok(ClipStream::from_parts(timepoints, keys, snapshots))
}

fn validate_stream_keys<V: Copy>(
    keys: &[StreamKey<V>],
    timepoints: &[u32],
    joint_count: usize,
    stream_name: &'static str,
) -> Result<(), Error> {
    let timepoint_count = timepoints.len();
    let mut last_for_track: Vec<u32> = vec![NEXT_NONE; joint_count];
    for (index, key) in keys.iter().enumerate() {
        let track = key.track() as usize;
        let next = key.next_same_track();
        if next != NEXT_NONE {
            let next_index = next as usize;
            if next_index <= index {
                return Err(ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!("key {index} next_same_track {next} does not advance"),
                }
                .into());
            }
            let target = keys.get(next_index).ok_or_else(|| ClipError::InvalidStream {
                stream: stream_name,
                reason: format!("key {index} next_same_track {next} is out of bounds"),
            })?;
            if target.track() as usize != track {
                return Err(ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!(
                        "key {index} next_same_track {next} points to track {} instead of {track}",
                        target.track()
                    ),
                }
                .into());
            }
            if target.time_index() <= key.time_index() {
                return Err(ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!(
                        "key {index} next_same_track {next} does not move forward in time"
                    ),
                }
                .into());
            }
        }
        let previous = match last_for_track.get(track) {
            Some(previous) => *previous,
            None => {
                return Err(ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!("key {index} track {track} is outside joint_count"),
                }
                .into());
            }
        };
        if previous == NEXT_NONE {
            if key.time_index() != 0 {
                return Err(ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!("track {track} has no key at time 0"),
                }
                .into());
            }
        } else {
            let previous_key = keys
                .get(previous as usize)
                .ok_or_else(|| ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!("previous key index {previous} is missing"),
                })?;
            if previous_key.next_same_track() != index as u32 {
                return Err(ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!(
                        "key {previous} next_same_track {} is not the immediately following key {index} of track {track}",
                        previous_key.next_same_track()
                    ),
                }
                .into());
            }
        }
        if let Some(slot) = last_for_track.get_mut(track) {
            *slot = index as u32;
        }
    }
    for track in 0..joint_count {
        let last_index = match last_for_track.get(track) {
            Some(value) => *value,
            None => NEXT_NONE,
        };
        if last_index == NEXT_NONE {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!("track {track} has no keys"),
            }
            .into());
        }
        let last_key = keys
            .get(last_index as usize)
            .ok_or_else(|| ClipError::InvalidStream {
                stream: stream_name,
                reason: format!("last key index {last_index} is missing"),
            })?;
        if last_key.next_same_track() != NEXT_NONE {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!(
                    "last key of track {track} has next_same_track {}",
                    last_key.next_same_track()
                ),
            }
            .into());
        }
        if last_key.time_index() as usize != timepoint_count - 1 {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: format!("track {track} has no key at the clip duration"),
            }
            .into());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_snapshot<V: Copy>(
    left: &[u32],
    cursor: u32,
    snapshot_time: u32,
    keys: &[StreamKey<V>],
    timepoints: &[u32],
    joint_count: usize,
    stream_name: &'static str,
    snapshot_index: usize,
) -> Result<(), Error> {
    if left.len() != joint_count {
        return Err(ClipError::InvalidSnapshot {
            stream: stream_name,
            index: snapshot_index,
            reason: format!(
                "left has {} entries, expected {joint_count}",
                left.len()
            ),
        }
        .into());
    }
    let expected_cursor = keys.partition_point(|key| key_time(key, timepoints) <= snapshot_time);
    if cursor as usize != expected_cursor {
        return Err(ClipError::InvalidSnapshot {
            stream: stream_name,
            index: snapshot_index,
            reason: format!(
                "cursor {cursor}, expected {expected_cursor} (first key after time {snapshot_time})"
            ),
        }
        .into());
    }
    for track in 0..joint_count {
        let left_index = match left.get(track) {
            Some(index) => *index as usize,
            None => {
                return Err(ClipError::InvalidSnapshot {
                    stream: stream_name,
                    index: snapshot_index,
                    reason: format!("left for track {track} is missing"),
                }
                .into());
            }
        };
        let key = keys
            .get(left_index)
            .ok_or_else(|| ClipError::InvalidSnapshot {
                stream: stream_name,
                index: snapshot_index,
                reason: format!("left[{track}] = {left_index} is out of bounds"),
            })?;
        if key.track() as usize != track {
            return Err(ClipError::InvalidSnapshot {
                stream: stream_name,
                index: snapshot_index,
                reason: format!(
                    "left[{track}] = {left_index} belongs to track {}",
                    key.track()
                ),
            }
            .into());
        }
        if key_time(key, timepoints) > snapshot_time {
            return Err(ClipError::InvalidSnapshot {
                stream: stream_name,
                index: snapshot_index,
                reason: format!(
                    "left[{track}] = {left_index} is after snapshot time {snapshot_time}"
                ),
            }
            .into());
        }
        let next = key.next_same_track();
        if next != NEXT_NONE {
            let next_key = keys.get(next as usize).ok_or_else(|| {
                ClipError::InvalidSnapshot {
                    stream: stream_name,
                    index: snapshot_index,
                    reason: format!("left[{track}] next_same_track {next} is out of bounds"),
                }
            })?;
            if key_time(next_key, timepoints) <= snapshot_time {
                return Err(ClipError::InvalidSnapshot {
                    stream: stream_name,
                    index: snapshot_index,
                    reason: format!(
                        "left[{track}] = {left_index} is not the latest key at or before time {snapshot_time}"
                    ),
                }
                .into());
            }
        }
    }
    Ok(())
}

fn decode_events(
    names_section: &[u8],
    events_section: &[u8],
    event_count: usize,
    duration_units: u32,
) -> Result<Vec<ClipEvent>, Error> {
    if names_section.len() < 4 {
        return Err(
            ClipError::Format("event names section is shorter than 4 bytes".to_string()).into(),
        );
    }
    let name_count = read_u32(names_section, 0)? as usize;
    if name_count > MAX_EVENTS {
        return Err(ClipError::TooManyEvents.into());
    }
    let mut cursor = 4usize;
    let mut names: Vec<String> = Vec::with_capacity(name_count);
    let mut seen = BTreeSet::new();
    for index in 0..name_count {
        let length = read_u32(names_section, cursor)? as usize;
        cursor = cursor
            .checked_add(4)
            .ok_or_else(|| ClipError::Format("event name offset overflow".to_string()))?;
        if length == 0 || length > MAX_EVENT_NAME_BYTES {
            return Err(ClipError::InvalidEvent {
                index,
                reason: format!(
                    "event name length {length} is outside 1..={MAX_EVENT_NAME_BYTES}"
                ),
            }
            .into());
        }
        let raw = read_bytes(names_section, cursor, length)?;
        cursor = cursor
            .checked_add(length)
            .ok_or_else(|| ClipError::Format("event name offset overflow".to_string()))?;
        let text = std::str::from_utf8(raw)
            .map_err(|_| ClipError::Format(format!("event name {index} is not UTF-8")))?;
        if text.contains('\0') {
            return Err(
                ClipError::Format(format!("event name {index} contains NUL")).into(),
            );
        }
        if !seen.insert(text.to_string()) {
            return Err(
                ClipError::Format(format!("duplicate event name {text:?}")).into(),
            );
        }
        names.push(text.to_string());
    }
    if cursor != names_section.len() {
        return Err(ClipError::Format("event names section has trailing bytes".to_string()).into());
    }
    if event_count == 0 {
        if !names.is_empty() {
            return Err(ClipError::Format(
                "event names table is non-empty without events".to_string(),
            )
            .into());
        }
        if !events_section.is_empty() {
            return Err(ClipError::Format("events section is not empty".to_string()).into());
        }
        return Ok(Vec::new());
    }
    if names.is_empty() {
        return Err(ClipError::Format(
            "events reference an empty event name table".to_string(),
        )
        .into());
    }
    let expected_len = event_count
        .checked_mul(8)
        .ok_or_else(|| ClipError::Format("event section size overflow".to_string()))?;
    if events_section.len() != expected_len {
        return Err(ClipError::Format(format!(
            "events section is {} bytes, expected {expected_len}",
            events_section.len()
        ))
        .into());
    }
    let mut events = Vec::with_capacity(event_count);
    let mut previous_time: Option<u32> = None;
    for index in 0..event_count {
        let base = index * 8;
        let time_units = read_u32(events_section, base)?;
        let name_index = read_u32(events_section, base + 4)? as usize;
        if time_units > duration_units {
            return Err(ClipError::InvalidEvent {
                index,
                reason: format!("time {time_units} is outside 0..={duration_units}"),
            }
            .into());
        }
        if let Some(previous) = previous_time
            && time_units < previous
        {
            return Err(ClipError::InvalidEvent {
                index,
                reason: "events are not sorted by time".to_string(),
            }
            .into());
        }
        previous_time = Some(time_units);
        let name = names
            .get(name_index)
            .ok_or_else(|| ClipError::InvalidEvent {
                index,
                reason: format!("name index {name_index} is outside {} names", names.len()),
            })?
            .clone();
        events.push(ClipEvent { time_units, name });
    }
    Ok(events)
}

fn read_bytes<'a>(bytes: &'a [u8], offset: usize, length: usize) -> Result<&'a [u8], Error> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| ClipError::Format("byte range overflow".to_string()))?;
    bytes.get(offset..end).ok_or_else(|| {
        ClipError::Format(format!(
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

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn u16_from_usize(value: usize, what: &str) -> Result<u16, Error> {
    u16::try_from(value)
        .map_err(|_| ClipError::Format(format!("{what} {value} exceeds u16")).into())
}

fn u32_from_usize(value: usize, what: &str) -> Result<u32, Error> {
    u32::try_from(value)
        .map_err(|_| ClipError::Format(format!("{what} {value} exceeds u32")).into())
}

fn align_up_u64(value: u64) -> Result<u64, Error> {
    let align = ANM_ALIGN as u64;
    value
        .checked_add(align - 1)
        .map(|sum| sum & !(align - 1))
        .ok_or_else(|| ClipError::Format("alignment overflow".to_string()).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Quat, Vec3};
    use crate::quantization::{Float3Key, QuatKey};

    fn snapshot_list() -> Vec<Snapshot> {
        vec![
            Snapshot::new(vec![0, 1], 2),
            Snapshot::new(vec![0, 1], 2),
            Snapshot::new(vec![2, 3], 4),
        ]
    }

    fn float_keys(value: Vec3) -> Vec<StreamKey<Float3Key>> {
        let value = Float3Key::encode(value).unwrap();
        vec![
            StreamKey::new(0, 0, 2, value),
            StreamKey::new(0, 1, 3, value),
            StreamKey::new(1, 0, NEXT_NONE, value),
            StreamKey::new(1, 1, NEXT_NONE, value),
        ]
    }

    fn quat_keys() -> Vec<StreamKey<QuatKey>> {
        let value = QuatKey::encode(Quat::IDENTITY).unwrap();
        vec![
            StreamKey::new(0, 0, 2, value),
            StreamKey::new(0, 1, 3, value),
            StreamKey::new(1, 0, NEXT_NONE, value),
            StreamKey::new(1, 1, NEXT_NONE, value),
        ]
    }

    fn snapshot_clip() -> Clip {
        let duration = 2 * TIME_HZ;
        let timepoints = vec![0, duration];
        Clip::from_parts(
            "snap".to_string(),
            0x1234,
            duration,
            2,
            Looping::Loop,
            false,
            RootMotionMode::None,
            TIME_HZ,
            ClipStream::from_parts(
                timepoints.clone(),
                float_keys(Vec3::ZERO),
                snapshot_list(),
            ),
            ClipStream::from_parts(timepoints.clone(), quat_keys(), snapshot_list()),
            ClipStream::from_parts(timepoints, float_keys(Vec3::ONE), snapshot_list()),
            Vec::new(),
            None,
        )
    }

    fn first_snapshot_offset(bytes: &[u8], section: usize) -> usize {
        let base = ANM_HEADER_PREFIX + section * 16;
        let offset = u64::from_le_bytes(
            bytes[base..base + 8]
                .try_into()
                .expect("section offset bytes"),
        ) as usize;
        let tp_count = u32::from_le_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .expect("timepoint count bytes"),
        ) as usize;
        let key_count = u32::from_le_bytes(
            bytes[offset + 4..offset + 8]
                .try_into()
                .expect("key count bytes"),
        ) as usize;
        offset + 12 + tp_count * 4 + key_count * KEY_RECORD_BYTES
    }

    #[test]
    fn snapshot_sections_roundtrip_and_validate() {
        let valid = snapshot_list();
        let clip = snapshot_clip();
        let bytes = encode_anm(&clip).unwrap();
        let decoded = decode_anm(&bytes).unwrap();
        assert_eq!(decoded, clip);
        assert_eq!(decoded.translation().snapshots(), valid.as_slice());
        assert_eq!(decoded.rotation().snapshots(), valid.as_slice());
        assert_eq!(decoded.scale().snapshots(), valid.as_slice());

        let snapshot_offset = first_snapshot_offset(&bytes, SECTION_TRANSLATION);
        let cursor_offset = snapshot_offset + 2 * 4;
        let mut bad = bytes.clone();
        bad[cursor_offset..cursor_offset + 4].copy_from_slice(&3u32.to_le_bytes());
        assert!(decode_anm(&bad).is_err());

        let mut bad = bytes.clone();
        bad[snapshot_offset..snapshot_offset + 4].copy_from_slice(&1u32.to_le_bytes());
        assert!(decode_anm(&bad).is_err());

        let mut bad = bytes.clone();
        bad[snapshot_offset..snapshot_offset + 4].copy_from_slice(&2u32.to_le_bytes());
        assert!(decode_anm(&bad).is_err());

        let mut bad = bytes.clone();
        bad[snapshot_offset..snapshot_offset + 4].copy_from_slice(&99u32.to_le_bytes());
        assert!(decode_anm(&bad).is_err());

        let last_snapshot = snapshot_offset + 2 * (2 * 4 + 4);
        let last_cursor = last_snapshot + 2 * 4;
        let mut bad = bytes;
        bad[last_cursor..last_cursor + 4].copy_from_slice(&3u32.to_le_bytes());
        assert!(decode_anm(&bad).is_err());
    }
}
