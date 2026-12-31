//! Cooking an edited `.anim.ron` document into a validated runtime clip.

use std::collections::{BTreeMap, BTreeSet};

use crate::clip::{
    Clip, ClipEvent, ClipStream, ClipWarning, CookedClip, MAX_CLIP_NAME_BYTES,
    MAX_DURATION_SECONDS, MAX_DURATION_UNITS, MAX_EVENT_NAME_BYTES, MAX_EVENTS,
    MAX_KEYS_PER_STREAM, MAX_SNAPSHOT_SECTION_BYTES, MAX_TIMEPOINTS, NEXT_NONE, STEP_BIT, Snapshot,
    StreamKey, TIME_HZ, TRACK_MASK,
};
use crate::det_math::round_ties_even_i64;
use crate::doc::clip::{
    CLIP_DOCUMENT_VERSION, ChannelDocument, ClipDocument, InterpolationDocument,
    LARGE_ROTATION_GAP_DOT, RotationKeyDocument, TrackDocument, VectorKeyDocument,
};
use crate::doc::rig::valid_guid;
use crate::error::{ClipError, Error};
use crate::math::{Quat, Vec3};
use crate::quantization::{Float3Key, QuatKey};
use crate::rig::Rig;

pub fn cook_clip_document(document: &ClipDocument, rig: &Rig) -> Result<CookedClip, Error> {
    if document.version != CLIP_DOCUMENT_VERSION {
        return Err(ClipError::InvalidVersion(document.version).into());
    }
    if !valid_guid(&document.guid) {
        return Err(ClipError::InvalidGuid(document.guid.clone()).into());
    }
    validate_clip_name(&document.name)?;
    validate_rig_path(&document.name, &document.rig)?;
    validate_bake(document)?;

    let duration_units = duration_to_units(&document.name, document.duration)?;
    let joint_count = rig.joint_count();
    let snapshot_stride_units = choose_snapshot_stride(duration_units, joint_count);
    let mut doc_tracks: Vec<Option<&TrackDocument>> = vec![None; joint_count];
    for track in &document.tracks {
        let joint = match rig.find_joint(&track.joint) {
            Some(joint) => joint,
            None => {
                return Err(ClipError::InvalidTrack(format!(
                    "clip {:?}: unknown joint {:?}",
                    document.name, track.joint
                ))
                .into());
            }
        };
        match doc_tracks.get(joint) {
            Some(Some(_)) => {
                return Err(ClipError::InvalidTrack(format!(
                    "clip {:?}: duplicate track for joint {:?}",
                    document.name, track.joint
                ))
                .into());
            }
            Some(None) => {}
            None => {
                return Err(ClipError::InvalidTrack(format!(
                    "clip {:?}: joint index {joint} is outside the rig",
                    document.name
                ))
                .into());
            }
        }
        if let Some(slot) = doc_tracks.get_mut(joint) {
            *slot = Some(track);
        }
    }

    let mut warnings = Vec::new();
    let translation = cook_stream::<TranslationKind>(
        &document.name,
        document.duration,
        duration_units,
        snapshot_stride_units,
        "translation",
        rig,
        &doc_tracks,
        &mut warnings,
    )?;
    let rotation = cook_stream::<RotationKind>(
        &document.name,
        document.duration,
        duration_units,
        snapshot_stride_units,
        "rotation",
        rig,
        &doc_tracks,
        &mut warnings,
    )?;
    let scale = cook_stream::<ScaleKind>(
        &document.name,
        document.duration,
        duration_units,
        snapshot_stride_units,
        "scale",
        rig,
        &doc_tracks,
        &mut warnings,
    )?;
    let events = cook_events(document, duration_units)?;

    let clip = Clip::from_parts(
        document.name.clone(),
        rig.rig_hash(),
        duration_units,
        joint_count,
        document.looping,
        false,
        document.root_motion,
        snapshot_stride_units,
        translation,
        rotation,
        scale,
        events,
    );
    Ok(CookedClip { clip, warnings })
}

fn choose_snapshot_stride(duration_units: u32, joint_count: usize) -> u32 {
    let entry_bytes = (joint_count.saturating_mul(4).saturating_add(4)) as u64;
    let budget = MAX_SNAPSHOT_SECTION_BYTES as u64;
    let duration_units = u64::from(duration_units);
    let mut stride = u64::from(TIME_HZ);
    loop {
        let count = duration_units / stride + 1;
        let total = count
            .checked_mul(entry_bytes)
            .and_then(|bytes| bytes.checked_mul(3))
            .unwrap_or(u64::MAX);
        if total <= budget {
            return u32::try_from(stride).unwrap_or(0);
        }
        if stride > duration_units {
            return 0;
        }
        stride = match stride.checked_mul(2) {
            Some(next) if next <= u64::from(u32::MAX) => next,
            _ => return 0,
        };
    }
}

fn validate_clip_name(name: &str) -> Result<(), Error> {
    if name.is_empty() || name.len() > MAX_CLIP_NAME_BYTES || name.contains('\0') {
        return Err(ClipError::InvalidName(format!(
            "{name:?}: must be 1..={MAX_CLIP_NAME_BYTES} UTF-8 bytes without NUL"
        ))
        .into());
    }
    Ok(())
}

fn validate_rig_path(clip_name: &str, path: &str) -> Result<(), Error> {
    if path.is_empty() || path.len() > 1024 || path.contains('\0') {
        return Err(ClipError::InvalidInput(format!(
            "clip {clip_name:?}: rig path must be 1..=1024 UTF-8 bytes without NUL"
        ))
        .into());
    }
    Ok(())
}

fn validate_bake(document: &ClipDocument) -> Result<(), Error> {
    let rotation = document.bake.rotation_epsilon_deg;
    let translation = document.bake.translation_epsilon;
    if !rotation.is_finite() || rotation < 0.0 {
        return Err(ClipError::InvalidInput(format!(
            "clip {:?}: bake rotation_epsilon_deg must be finite and non-negative",
            document.name
        ))
        .into());
    }
    if !translation.is_finite() || translation < 0.0 {
        return Err(ClipError::InvalidInput(format!(
            "clip {:?}: bake translation_epsilon must be finite and non-negative",
            document.name
        ))
        .into());
    }
    Ok(())
}

pub(crate) fn duration_to_units(clip_name: &str, duration: f32) -> Result<u32, Error> {
    if !duration.is_finite() {
        return Err(ClipError::InvalidDuration(format!(
            "clip {clip_name:?}: non-finite duration {duration}"
        ))
        .into());
    }
    if duration <= 0.0 || duration > MAX_DURATION_SECONDS {
        return Err(ClipError::InvalidDuration(format!(
            "clip {clip_name:?}: duration {duration} outside (0, {MAX_DURATION_SECONDS}]"
        ))
        .into());
    }
    let units = round_ties_even_i64(f64::from(duration) * f64::from(TIME_HZ));
    if units < 1 || units > i64::from(MAX_DURATION_UNITS) {
        return Err(ClipError::InvalidDuration(format!(
            "clip {clip_name:?}: duration {duration}s rounds to {units} units, expected 1..={MAX_DURATION_UNITS}"
        ))
        .into());
    }
    Ok(units as u32)
}

fn time_to_units(time: f32, duration_units: u32) -> Option<u32> {
    let units = round_ties_even_i64(f64::from(time) * f64::from(TIME_HZ));
    if units < 0 || units > i64::from(duration_units) {
        None
    } else {
        Some(units as u32)
    }
}

fn cook_events(document: &ClipDocument, duration_units: u32) -> Result<Vec<ClipEvent>, Error> {
    if document.events.len() > MAX_EVENTS {
        return Err(ClipError::TooManyEvents.into());
    }
    let mut events = Vec::with_capacity(document.events.len());
    for (index, event) in document.events.iter().enumerate() {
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
        if !event.time.is_finite() || event.time < 0.0 || event.time > document.duration {
            return Err(ClipError::InvalidEvent {
                index,
                reason: format!(
                    "event time {} is outside 0..={} for clip {:?}",
                    event.time, document.duration, document.name
                ),
            }
            .into());
        }
        let time_units = match time_to_units(event.time, duration_units) {
            Some(units) => units,
            None => {
                return Err(ClipError::InvalidEvent {
                    index,
                    reason: format!("event time {} rounds outside the clip", event.time),
                }
                .into());
            }
        };
        events.push(ClipEvent {
            time_units,
            name: event.name.clone(),
        });
    }
    events.sort_by_key(|event| event.time_units);
    Ok(events)
}

trait CookStream {
    type DocKey;
    type Value: Copy;
    type Key: Copy;

    fn channel(track: &TrackDocument) -> &ChannelDocument<Self::DocKey>;
    fn key_time(key: &Self::DocKey) -> f32;
    fn from_doc(key: &Self::DocKey) -> Result<Self::Value, String>;
    fn rest(rig: &Rig, joint: usize) -> Self::Value;
    fn encode(value: Self::Value) -> Result<Self::Key, Error>;
    fn gap_warning(left: Self::Value, right: Self::Value) -> bool {
        let _ = (left, right);
        false
    }
}

struct TranslationKind;

impl CookStream for TranslationKind {
    type DocKey = VectorKeyDocument;
    type Value = Vec3;
    type Key = Float3Key;

    fn channel(track: &TrackDocument) -> &ChannelDocument<VectorKeyDocument> {
        &track.translation
    }

    fn key_time(key: &VectorKeyDocument) -> f32 {
        key.time
    }

    fn from_doc(key: &VectorKeyDocument) -> Result<Vec3, String> {
        let [x, y, z] = key.value;
        let value = Vec3::new(x, y, z);
        if value.is_finite() {
            Ok(value)
        } else {
            Err(format!("non-finite translation value {value:?}"))
        }
    }

    fn rest(rig: &Rig, joint: usize) -> Vec3 {
        rig.rest_pose(joint)
            .map(|transform| transform.translation)
            .unwrap_or(Vec3::ZERO)
    }

    fn encode(value: Vec3) -> Result<Float3Key, Error> {
        Float3Key::encode(value)
    }
}

struct ScaleKind;

impl CookStream for ScaleKind {
    type DocKey = VectorKeyDocument;
    type Value = Vec3;
    type Key = Float3Key;

    fn channel(track: &TrackDocument) -> &ChannelDocument<VectorKeyDocument> {
        &track.scale
    }

    fn key_time(key: &VectorKeyDocument) -> f32 {
        key.time
    }

    fn from_doc(key: &VectorKeyDocument) -> Result<Vec3, String> {
        let [x, y, z] = key.value;
        let value = Vec3::new(x, y, z);
        if value.is_finite() {
            Ok(value)
        } else {
            Err(format!("non-finite scale value {value:?}"))
        }
    }

    fn rest(rig: &Rig, joint: usize) -> Vec3 {
        rig.rest_pose(joint)
            .map(|transform| transform.scale)
            .unwrap_or(Vec3::ONE)
    }

    fn encode(value: Vec3) -> Result<Float3Key, Error> {
        Float3Key::encode(value)
    }
}

struct RotationKind;

impl CookStream for RotationKind {
    type DocKey = RotationKeyDocument;
    type Value = Quat;
    type Key = QuatKey;

    fn channel(track: &TrackDocument) -> &ChannelDocument<RotationKeyDocument> {
        &track.rotation
    }

    fn key_time(key: &RotationKeyDocument) -> f32 {
        key.time
    }

    fn from_doc(key: &RotationKeyDocument) -> Result<Quat, String> {
        let [x, y, z, w] = key.value;
        let value = Quat::new(x, y, z, w);
        if !value.is_finite() {
            return Err(format!("non-finite rotation quaternion {value:?}"));
        }
        let length_sq = value.length_sq();
        if !(length_sq > 1.0e-12) {
            return Err("zero rotation quaternion".to_string());
        }
        Ok(value.normalize_or(Quat::IDENTITY))
    }

    fn rest(rig: &Rig, joint: usize) -> Quat {
        rig.rest_pose(joint)
            .map(|transform| transform.rotation)
            .unwrap_or(Quat::IDENTITY)
    }

    fn encode(value: Quat) -> Result<QuatKey, Error> {
        QuatKey::encode(value)
    }

    fn gap_warning(left: Quat, right: Quat) -> bool {
        left.dot(right).abs() <= LARGE_ROTATION_GAP_DOT
    }
}

fn cook_stream<K: CookStream>(
    clip_name: &str,
    duration: f32,
    duration_units: u32,
    snapshot_stride_units: u32,
    channel_name: &str,
    rig: &Rig,
    doc_tracks: &[Option<&TrackDocument>],
    warnings: &mut Vec<ClipWarning>,
) -> Result<ClipStream<K::Key>, Error> {
    let joint_count = rig.joint_count();
    let mut per_track: Vec<Vec<(u32, K::Value, bool)>> = Vec::with_capacity(joint_count);
    for joint in 0..joint_count {
        let joint_name = rig.name_of(joint).unwrap_or("");
        let mut entries: Vec<(u32, K::Value, bool)> = Vec::new();
        if let Some(track) = doc_tracks.get(joint).and_then(|slot| *slot) {
            let channel = K::channel(track);
            if !channel.keys.is_empty() {
                let mut merged: Vec<(u32, K::Value)> = Vec::with_capacity(channel.keys.len());
                let mut previous_time: Option<f32> = None;
                for (key_index, key) in channel.keys.iter().enumerate() {
                    let context = format!(
                        "clip {clip_name:?} joint {joint_name:?} channel {channel_name} key {key_index}"
                    );
                    let key_time = K::key_time(key);
                    if !key_time.is_finite() {
                        return Err(
                            ClipError::InvalidKey(format!("{context}: non-finite time")).into()
                        );
                    }
                    if key_time < 0.0 || key_time > duration {
                        return Err(ClipError::InvalidKey(format!(
                            "{context}: time {key_time} is outside 0..={duration}"
                        ))
                        .into());
                    }
                    if let Some(previous) = previous_time
                        && !(key_time > previous)
                    {
                        return Err(ClipError::InvalidKey(format!(
                            "{context}: time {key_time} is not strictly greater than previous {previous}"
                        ))
                        .into());
                    }
                    previous_time = Some(key_time);
                    let units = match time_to_units(key_time, duration_units) {
                        Some(units) => units,
                        None => {
                            return Err(ClipError::InvalidKey(format!(
                                "{context}: time {key_time} rounds outside 0..={duration_units} units"
                            ))
                            .into());
                        }
                    };
                    let value = K::from_doc(key)
                        .map_err(|reason| ClipError::InvalidKey(format!("{context}: {reason}")))?;
                    if let Some(last) = merged.last_mut()
                        && last.0 == units
                    {
                        last.1 = value;
                        continue;
                    }
                    merged.push((units, value));
                }
                if let Some(first) = merged.first().copied()
                    && first.0 > 0
                {
                    merged.insert(0, (0, first.1));
                }
                if let Some(last) = merged.last().copied()
                    && last.0 < duration_units
                {
                    merged.push((duration_units, last.1));
                }
                let step_channel = channel.interpolation == InterpolationDocument::Step;
                let key_count = merged.len();
                for (index, (units, value)) in merged.into_iter().enumerate() {
                    entries.push((units, value, step_channel && index + 1 < key_count));
                }
            }
        }
        if entries.is_empty() {
            let rest = K::rest(rig, joint);
            entries.push((0, rest, false));
            entries.push((duration_units, rest, false));
        }
        for pair in entries.windows(2) {
            let (Some(left), Some(right)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            if K::gap_warning(left.1, right.1) {
                warnings.push(ClipWarning::LargeRotationGap {
                    joint,
                    joint_name: joint_name.to_string(),
                    left_time_units: left.0,
                    right_time_units: right.0,
                });
            }
        }
        per_track.push(entries);
    }

    let mut unique_times: BTreeSet<u32> = BTreeSet::new();
    for entries in &per_track {
        for (units, _, _) in entries {
            unique_times.insert(*units);
        }
    }
    if unique_times.len() > MAX_TIMEPOINTS {
        return Err(ClipError::TooManyKeys(format!(
            "clip {clip_name:?} channel {channel_name}: {} unique times exceeds {MAX_TIMEPOINTS}",
            unique_times.len()
        ))
        .into());
    }
    let timepoints: Vec<u32> = unique_times.into_iter().collect();
    let mut time_indices: BTreeMap<u32, u16> = BTreeMap::new();
    for (index, time) in timepoints.iter().enumerate() {
        let time_index = match u16::try_from(index) {
            Ok(value) => value,
            Err(_) => {
                return Err(ClipError::TooManyKeys(format!(
                    "clip {clip_name:?} channel {channel_name}: timepoint index {index} exceeds u16"
                ))
                .into());
            }
        };
        time_indices.insert(*time, time_index);
    }

    let mut total_keys = 0usize;
    for entries in &per_track {
        total_keys = match total_keys.checked_add(entries.len()) {
            Some(count) => count,
            None => {
                return Err(ClipError::TooManyKeys(format!(
                    "clip {clip_name:?} channel {channel_name}: key count overflow"
                ))
                .into());
            }
        };
    }
    if total_keys > MAX_KEYS_PER_STREAM {
        return Err(ClipError::TooManyKeys(format!(
            "clip {clip_name:?} channel {channel_name}: {total_keys} keys exceeds {MAX_KEYS_PER_STREAM}"
        ))
        .into());
    }

    let mut flat: Vec<(u16, u16, bool, K::Value)> = Vec::with_capacity(total_keys);
    for (track_index, entries) in per_track.iter().enumerate() {
        let track = match u16::try_from(track_index) {
            Ok(track) if track & !TRACK_MASK == 0 => track,
            _ => {
                return Err(ClipError::InvalidStream {
                    stream: "clip",
                    reason: format!("track index {track_index} does not fit 10 bits"),
                }
                .into());
            }
        };
        for (units, value, step) in entries {
            let time_index = match time_indices.get(units) {
                Some(index) => *index,
                None => {
                    return Err(ClipError::InvalidStream {
                        stream: "clip",
                        reason: format!("timepoint {units} is missing from the index"),
                    }
                    .into());
                }
            };
            flat.push((time_index, track, *step, *value));
        }
    }
    flat.sort_by_key(|(time_index, track, _, _)| (*time_index, *track));
    for pair in flat.windows(2) {
        let (Some(left), Some(right)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        if (left.0, left.1) == (right.0, right.1) {
            return Err(ClipError::InvalidStream {
                stream: "clip",
                reason: format!(
                    "duplicate key at timepoint {} track {}",
                    timepoints.get(left.0 as usize).copied().unwrap_or(0),
                    left.1
                ),
            }
            .into());
        }
    }

    let key_count = flat.len();
    let mut keys: Vec<StreamKey<K::Key>> = Vec::with_capacity(key_count);
    let mut last_for_track: Vec<u32> = vec![NEXT_NONE; joint_count];
    for (index, (time_index, track, step, value)) in flat.into_iter().enumerate() {
        let encoded = K::encode(value).map_err(|error| {
            let joint_name = rig.name_of(track as usize).unwrap_or("");
            let time_units = timepoints.get(time_index as usize).copied().unwrap_or(0);
            ClipError::InvalidKey(format!(
                "clip {clip_name:?} joint {joint_name:?} channel {channel_name} time {time_units}: {error}"
            ))
        })?;
        let key_index = match u32::try_from(index) {
            Ok(value) => value,
            Err(_) => {
                return Err(ClipError::TooManyKeys(format!(
                    "clip {clip_name:?} channel {channel_name}: key index {index} exceeds u32"
                ))
                .into());
            }
        };
        let track_index = track as usize;
        let previous = match last_for_track.get(track_index) {
            Some(value) => *value,
            None => {
                return Err(ClipError::InvalidStream {
                    stream: "clip",
                    reason: format!("track {track} is outside joint_count.0..={joint_count}"),
                }
                .into());
            }
        };
        if previous != NEXT_NONE {
            match keys.get_mut(previous as usize) {
                Some(previous_key) => previous_key.set_next_same_track(key_index),
                None => {
                    return Err(ClipError::InvalidStream {
                        stream: "clip",
                        reason: format!("previous key index {previous} is missing"),
                    }
                    .into());
                }
            }
        }
        if let Some(slot) = last_for_track.get_mut(track_index) {
            *slot = key_index;
        }
        let track_step = track | if step { STEP_BIT } else { 0 };
        keys.push(StreamKey::new(time_index, track_step, NEXT_NONE, encoded));
    }

    let snapshots = build_snapshots(
        clip_name,
        channel_name,
        &timepoints,
        &keys,
        joint_count,
        duration_units,
        snapshot_stride_units,
    )?;
    Ok(ClipStream::from_parts(timepoints, keys, snapshots))
}

fn build_snapshots<V: Copy>(
    clip_name: &str,
    channel_name: &str,
    timepoints: &[u32],
    keys: &[StreamKey<V>],
    joint_count: usize,
    duration_units: u32,
    stride: u32,
) -> Result<Vec<Snapshot>, Error> {
    if stride == 0 {
        return Ok(Vec::new());
    }
    let snapshot_count = (duration_units / stride + 1) as usize;
    let mut snapshots = Vec::with_capacity(snapshot_count);
    let mut left = vec![NEXT_NONE; joint_count];
    let mut cursor = 0usize;
    for index in 0..snapshot_count {
        let snapshot_time_u64 = (index as u64) * u64::from(stride);
        let snapshot_time = match u32::try_from(snapshot_time_u64) {
            Ok(time) => time,
            Err(_) => {
                return Err(ClipError::InvalidStream {
                    stream: "clip",
                    reason: format!(
                        "clip {clip_name:?} channel {channel_name}: snapshot time overflows u32"
                    ),
                }
                .into());
            }
        };
        while cursor < keys.len() {
            let key = match keys.get(cursor) {
                Some(key) => key,
                None => break,
            };
            let key_time = match timepoints.get(key.time_index() as usize) {
                Some(time) => *time,
                None => {
                    return Err(ClipError::InvalidStream {
                        stream: "clip",
                        reason: format!(
                            "clip {clip_name:?} channel {channel_name}: key {cursor} time_index is out of bounds"
                        ),
                    }
                    .into());
                }
            };
            if key_time > snapshot_time {
                break;
            }
            let track = key.track() as usize;
            let cursor_u32 = match u32::try_from(cursor) {
                Ok(value) => value,
                Err(_) => {
                    return Err(ClipError::TooManyKeys(format!(
                        "clip {clip_name:?} channel {channel_name}: key index {cursor} exceeds u32"
                    ))
                    .into());
                }
            };
            match left.get_mut(track) {
                Some(slot) => *slot = cursor_u32,
                None => {
                    return Err(ClipError::InvalidStream {
                        stream: "clip",
                        reason: format!(
                            "clip {clip_name:?} channel {channel_name}: key {cursor} track {track} is outside joint_count"
                        ),
                    }
                    .into());
                }
            }
            cursor += 1;
        }
        let cursor_u32 = match u32::try_from(cursor) {
            Ok(value) => value,
            Err(_) => {
                return Err(ClipError::TooManyKeys(format!(
                    "clip {clip_name:?} channel {channel_name}: cursor {cursor} exceeds u32"
                ))
                .into());
            }
        };
        snapshots.push(Snapshot::new(left.clone(), cursor_u32));
    }
    Ok(snapshots)
}
