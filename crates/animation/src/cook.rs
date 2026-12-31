//! Cooking an edited `.anim.ron` document into a validated runtime clip.

use std::collections::{BTreeMap, BTreeSet};

use crate::clip::{
    Clip, ClipEvent, ClipStream, ClipWarning, CookedClip, MAX_CLIP_NAME_BYTES,
    MAX_DURATION_SECONDS, MAX_DURATION_UNITS, MAX_EVENT_NAME_BYTES, MAX_EVENTS,
    MAX_KEYS_PER_STREAM, MAX_SNAPSHOT_SECTION_BYTES, MAX_TIMEPOINTS, NEXT_NONE, RootMotionMode,
    STEP_BIT, Snapshot, StreamKey, TIME_HZ, TRACK_MASK,
};
use crate::det_math::round_ties_even_i64;
use crate::doc::clip::{
    CLIP_DOCUMENT_VERSION, ChannelDocument, ClipDocument, InterpolationDocument,
    LARGE_ROTATION_GAP_DOT, RotationKeyDocument, TrackDocument, VectorKeyDocument,
};
use crate::doc::rig::valid_guid;
use crate::error::{ClipError, Error};
use crate::math::{Quat, Transform, Vec3};
use crate::pose::Pose;
use crate::quantization::{Float3Key, QuatKey};
use crate::rig::Rig;
use crate::root_motion::{
    ROOT_STEP_ROTATION, ROOT_STEP_TRANSLATION, RootMotionKey, RootMotionTrack,
};
use crate::sampler::SamplingCache;

pub fn cook_clip_document(document: &ClipDocument, rig: &Rig) -> Result<CookedClip, Error> {
    cook_clip_document_with_reference(document, rig, None)
}

pub fn cook_clip_document_with_reference(
    document: &ClipDocument,
    rig: &Rig,
    reference: Option<&Clip>,
) -> Result<CookedClip, Error> {
    if document.version != CLIP_DOCUMENT_VERSION {
        return Err(ClipError::InvalidVersion(document.version).into());
    }
    if !valid_guid(&document.guid) {
        return Err(ClipError::InvalidGuid(document.guid.clone()).into());
    }
    validate_clip_name(&document.name)?;
    validate_rig_path(&document.name, &document.rig)?;
    if let Some(reference_path) = &document.additive_reference {
        validate_reference_path(&document.name, reference_path)?;
        if !document.additive {
            return Err(ClipError::InvalidInput(format!(
                "clip {:?}: additive_reference requires additive: true",
                document.name
            ))
            .into());
        }
    }
    validate_bake(document)?;

    let duration_units = duration_to_units(&document.name, document.duration)?;
    let snapshot_stride_units = choose_snapshot_stride(duration_units, rig.joint_count());
    let mut warnings = Vec::new();
    if document.additive && document.additive_reference.is_some() {
        let reference_path = document
            .additive_reference
            .as_deref()
            .unwrap_or_default();
        let reference_clip = match reference {
            Some(clip) => clip,
            None => {
                return Err(ClipError::InvalidInput(format!(
                    "clip {:?}: additive reference {reference_path:?} was not supplied to the cook",
                    document.name
                ))
                .into());
            }
        };
        if reference_clip.is_additive() {
            return Err(ClipError::InvalidInput(format!(
                "clip {:?}: additive reference {reference_path:?} is itself additive",
                document.name
            ))
            .into());
        }
        reference_clip.check_rig(rig)?;
        if duration_units > reference_clip.duration_units() {
            return Err(ClipError::InvalidInput(format!(
                "clip {:?}: duration {} units exceeds additive reference {reference_path:?} duration {} units",
                document.name,
                duration_units,
                reference_clip.duration_units()
            ))
            .into());
        }
        let target = cook_plain_clip(
            document,
            rig,
            duration_units,
            snapshot_stride_units,
            false,
            &mut warnings,
        )?;
        let clip = cook_additive_relative(
            document,
            rig,
            duration_units,
            snapshot_stride_units,
            &target,
            reference_clip,
        )?;
        return Ok(CookedClip { clip, warnings });
    }

    let clip = cook_plain_clip(
        document,
        rig,
        duration_units,
        snapshot_stride_units,
        document.additive,
        &mut warnings,
    )?;
    Ok(CookedClip { clip, warnings })
}

fn cook_plain_clip(
    document: &ClipDocument,
    rig: &Rig,
    duration_units: u32,
    snapshot_stride_units: u32,
    additive: bool,
    warnings: &mut Vec<ClipWarning>,
) -> Result<Clip, Error> {
    let joint_count = rig.joint_count();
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

    let extract_root = document.root_motion == RootMotionMode::Extract;
    let root_motion_track = if extract_root {
        Some(build_root_motion_track(
            document,
            rig,
            duration_units,
            &doc_tracks,
        )?)
    } else {
        None
    };
    let translation = cook_stream::<TranslationKind>(
        &document.name,
        document.duration,
        duration_units,
        snapshot_stride_units,
        "translation",
        rig,
        &doc_tracks,
        warnings,
        extract_root,
    )?;
    let rotation = cook_stream::<RotationKind>(
        &document.name,
        document.duration,
        duration_units,
        snapshot_stride_units,
        "rotation",
        rig,
        &doc_tracks,
        warnings,
        extract_root,
    )?;
    let scale = cook_stream::<ScaleKind>(
        &document.name,
        document.duration,
        duration_units,
        snapshot_stride_units,
        "scale",
        rig,
        &doc_tracks,
        warnings,
        extract_root,
    )?;
    let events = cook_events(document, duration_units)?;

    Ok(Clip::from_parts(
        document.name.clone(),
        rig.rig_hash(),
        duration_units,
        joint_count,
        document.looping,
        additive,
        document.root_motion,
        snapshot_stride_units,
        translation,
        rotation,
        scale,
        events,
        root_motion_track,
    ))
}

fn build_root_motion_track(
    document: &ClipDocument,
    rig: &Rig,
    duration_units: u32,
    doc_tracks: &[Option<&TrackDocument>],
) -> Result<RootMotionTrack, Error> {
    let translation = collect_doc_entries::<TranslationKind>(
        &document.name,
        "translation",
        document.duration,
        duration_units,
        rig,
        doc_tracks,
        0,
    )?;
    let rotation = collect_doc_entries::<RotationKind>(
        &document.name,
        "rotation",
        document.duration,
        duration_units,
        rig,
        doc_tracks,
        0,
    )?;
    let mut times = BTreeSet::new();
    for (time, _, _) in &translation {
        times.insert(*time);
    }
    for (time, _, _) in &rotation {
        times.insert(*time);
    }
    if times.len() > MAX_KEYS_PER_STREAM {
        return Err(ClipError::TooManyKeys(format!(
            "clip {:?} root motion: {} keys exceeds {MAX_KEYS_PER_STREAM}",
            document.name,
            times.len()
        ))
        .into());
    }
    let mut keys = Vec::with_capacity(times.len());
    for time in times {
        let value_t = evaluate_vec(&translation, time);
        let value_r = evaluate_quat(&rotation, time);
        let mut flags = 0u8;
        if step_at(&translation, time) {
            flags |= ROOT_STEP_TRANSLATION;
        }
        if step_at(&rotation, time) {
            flags |= ROOT_STEP_ROTATION;
        }
        keys.push(RootMotionKey::new(time, value_t, value_r, flags));
    }
    Ok(RootMotionTrack::from_keys(keys))
}

fn entries_left<V: Copy>(entries: &[(u32, V, bool)], time: u32) -> Option<usize> {
    let position = entries.partition_point(|entry| entry.0 <= time);
    if position == 0 {
        None
    } else {
        Some(position - 1)
    }
}

fn evaluate_vec(entries: &[(u32, Vec3, bool)], time: u32) -> Vec3 {
    let Some(left_index) = entries_left(entries, time) else {
        return Vec3::ZERO;
    };
    let Some(left) = entries.get(left_index).copied() else {
        return Vec3::ZERO;
    };
    let Some(right) = entries.get(left_index + 1).copied() else {
        return left.1;
    };
    if left.0 == time || left.2 {
        return left.1;
    }
    if right.0 <= left.0 {
        return left.1;
    }
    let alpha = ((time - left.0) as f32) / ((right.0 - left.0) as f32);
    Vec3::lerp(left.1, right.1, alpha)
}

fn evaluate_quat(entries: &[(u32, Quat, bool)], time: u32) -> Quat {
    let Some(left_index) = entries_left(entries, time) else {
        return Quat::IDENTITY;
    };
    let Some(left) = entries.get(left_index).copied() else {
        return Quat::IDENTITY;
    };
    let Some(right) = entries.get(left_index + 1).copied() else {
        return left.1;
    };
    if left.0 == time || left.2 {
        return left.1;
    }
    if right.0 <= left.0 {
        return left.1;
    }
    let alpha = ((time - left.0) as f32) / ((right.0 - left.0) as f32);
    left.1.nlerp(right.1, alpha)
}

fn step_at<V: Copy>(entries: &[(u32, V, bool)], time: u32) -> bool {
    let Some(left_index) = entries_left(entries, time) else {
        return false;
    };
    match entries.get(left_index) {
        Some(entry) => entry.2 && left_index + 1 < entries.len(),
        None => false,
    }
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

fn validate_reference_path(clip_name: &str, path: &str) -> Result<(), Error> {
    validate_rig_path(clip_name, path)?;
    if path.starts_with('/')
        || path.starts_with('\\')
        || path.contains(':')
        || path.split(['/', '\\']).any(|segment| segment == "..")
    {
        return Err(ClipError::InvalidInput(format!(
            "clip {clip_name:?}: additive reference path {path:?} must stay within the project root"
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

#[allow(clippy::too_many_arguments)]
fn cook_stream<K: CookStream>(
    clip_name: &str,
    duration: f32,
    duration_units: u32,
    snapshot_stride_units: u32,
    channel_name: &str,
    rig: &Rig,
    doc_tracks: &[Option<&TrackDocument>],
    warnings: &mut Vec<ClipWarning>,
    neutralize_root: bool,
) -> Result<ClipStream<K::Key>, Error> {
    let joint_count = rig.joint_count();
    let mut per_track: Vec<Vec<(u32, K::Value, bool)>> = Vec::with_capacity(joint_count);
    for joint in 0..joint_count {
        let joint_name = rig.name_of(joint).unwrap_or("");
        let mut entries = collect_doc_entries::<K>(
            clip_name,
            channel_name,
            duration,
            duration_units,
            rig,
            doc_tracks,
            joint,
        )?;
        if neutralize_root && joint == 0 {
            let rest = K::rest(rig, 0);
            entries.clear();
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

    encode_stream_from_values(
        clip_name,
        channel_name,
        duration_units,
        snapshot_stride_units,
        rig,
        per_track,
        K::encode,
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_doc_entries<K: CookStream>(
    clip_name: &str,
    channel_name: &str,
    duration: f32,
    duration_units: u32,
    rig: &Rig,
    doc_tracks: &[Option<&TrackDocument>],
    joint: usize,
) -> Result<Vec<(u32, K::Value, bool)>, Error> {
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
    Ok(entries)
}

fn encode_stream_from_values<V: Copy, Key: Copy, F>(
    clip_name: &str,
    channel_name: &str,
    duration_units: u32,
    snapshot_stride_units: u32,
    rig: &Rig,
    per_track: Vec<Vec<(u32, V, bool)>>,
    encode: F,
) -> Result<ClipStream<Key>, Error>
where
    F: Fn(V) -> Result<Key, Error>,
{
    let joint_count = rig.joint_count();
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

    let mut flat: Vec<(u16, u16, bool, V)> = Vec::with_capacity(total_keys);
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
    let mut keys: Vec<StreamKey<Key>> = Vec::with_capacity(key_count);
    let mut last_for_track: Vec<u32> = vec![NEXT_NONE; joint_count];
    for (index, (time_index, track, step, value)) in flat.into_iter().enumerate() {
        let encoded = encode(value).map_err(|error| {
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

fn cook_additive_relative(
    document: &ClipDocument,
    rig: &Rig,
    duration_units: u32,
    snapshot_stride_units: u32,
    target: &Clip,
    reference: &Clip,
) -> Result<Clip, Error> {
    let translation = derive_stream(
        &document.name,
        "translation",
        rig,
        duration_units,
        snapshot_stride_units,
        target,
        reference,
        target.translation(),
        reference.translation(),
        |target, reference| Ok(target.translation.sub(reference.translation)),
        Float3Key::encode,
    )?;
    let rotation = derive_stream(
        &document.name,
        "rotation",
        rig,
        duration_units,
        snapshot_stride_units,
        target,
        reference,
        target.rotation(),
        reference.rotation(),
        |target, reference| {
            let delta = reference
                .rotation
                .normalize_or(Quat::IDENTITY)
                .conjugate()
                .mul(target.rotation.normalize_or(Quat::IDENTITY))
                .normalize_or(Quat::IDENTITY)
                .positive_w();
            Ok(delta)
        },
        QuatKey::encode,
    )?;
    let scale = derive_stream(
        &document.name,
        "scale",
        rig,
        duration_units,
        snapshot_stride_units,
        target,
        reference,
        target.scale(),
        reference.scale(),
        |target, reference| {
            let mut result = [1.0f32; 3];
            for (index, component) in [
                (target.scale.x, reference.scale.x),
                (target.scale.y, reference.scale.y),
                (target.scale.z, reference.scale.z),
            ]
            .into_iter()
            .enumerate()
            {
                let (target_value, reference_value) = component;
                if reference_value.abs() < 1.0e-6 || !reference_value.is_finite() {
                    return Err(format!(
                        "additive reference scale component {index} is near zero ({reference_value})"
                    ));
                }
                result[index] = target_value / reference_value;
            }
            Ok(Vec3::new(result[0], result[1], result[2]))
        },
        Float3Key::encode,
    )?;
    Ok(Clip::from_parts(
        document.name.clone(),
        rig.rig_hash(),
        duration_units,
        rig.joint_count(),
        document.looping,
        true,
        document.root_motion,
        snapshot_stride_units,
        translation,
        rotation,
        scale,
        target.events().to_vec(),
        target.root_motion_track().cloned(),
    ))
}

#[allow(clippy::too_many_arguments)]
fn derive_stream<TK: Copy, RK: Copy, V: Copy, Key: Copy>(
    clip_name: &str,
    channel_name: &str,
    rig: &Rig,
    duration_units: u32,
    snapshot_stride_units: u32,
    target: &Clip,
    reference: &Clip,
    target_stream: &ClipStream<TK>,
    reference_stream: &ClipStream<RK>,
    mut delta: impl FnMut(Transform, Transform) -> Result<V, String>,
    encode: impl Fn(V) -> Result<Key, Error>,
) -> Result<ClipStream<Key>, Error> {
    let joint_count = rig.joint_count();
    let mut track_times: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); joint_count];
    collect_stream_times(
        clip_name,
        channel_name,
        target_stream,
        target_stream.timepoints(),
        joint_count,
        duration_units,
        &mut track_times,
    )?;
    collect_stream_times(
        clip_name,
        channel_name,
        reference_stream,
        reference_stream.timepoints(),
        joint_count,
        duration_units,
        &mut track_times,
    )?;
    let mut target_cache = SamplingCache::new();
    let mut reference_cache = SamplingCache::new();
    let mut target_pose = Pose::new(joint_count);
    let mut reference_pose = Pose::new(joint_count);
    let mut per_track: Vec<Vec<(u32, V, bool)>> = Vec::with_capacity(joint_count);
    for (joint, times) in track_times.iter().enumerate() {
        let mut entries = Vec::with_capacity(times.len());
        for &time in times {
            target_cache.sample_into(target, time, &mut target_pose)?;
            reference_cache.sample_into(reference, time, &mut reference_pose)?;
            let target_joint = target_pose.joint(joint).ok_or_else(|| {
                ClipError::InvalidInput(format!(
                    "clip {clip_name:?} channel {channel_name}: target pose has no joint {joint}"
                ))
            })?;
            let reference_joint = reference_pose.joint(joint).ok_or_else(|| {
                ClipError::InvalidInput(format!(
                    "clip {clip_name:?} channel {channel_name}: additive reference pose has no joint {joint}"
                ))
            })?;
            let value = delta(target_joint, reference_joint).map_err(|reason| {
                ClipError::InvalidInput(format!(
                    "clip {clip_name:?} joint {:?} channel {channel_name} time {time}: {reason}",
                    rig.name_of(joint).unwrap_or("")
                ))
            })?;
            entries.push((time, value, false));
        }
        per_track.push(entries);
    }
    encode_stream_from_values(
        clip_name,
        channel_name,
        duration_units,
        snapshot_stride_units,
        rig,
        per_track,
        encode,
    )
}

fn collect_stream_times<TK: Copy>(
    clip_name: &str,
    channel_name: &str,
    stream: &ClipStream<TK>,
    timepoints: &[u32],
    joint_count: usize,
    duration_units: u32,
    track_times: &mut [BTreeSet<u32>],
) -> Result<(), Error> {
    for (index, key) in stream.keys().iter().enumerate() {
        let track = key.track() as usize;
        let time = timepoints
            .get(key.time_index() as usize)
            .copied()
            .ok_or_else(|| {
                ClipError::InvalidStream {
                    stream: "clip",
                    reason: format!(
                        "clip {clip_name:?} channel {channel_name}: key {index} time index {} is out of bounds",
                        key.time_index()
                    ),
                }
            })?;
        if time > duration_units {
            continue;
        }
        let slot = track_times.get_mut(track).ok_or_else(|| {
            ClipError::InvalidStream {
                stream: "clip",
                reason: format!(
                    "clip {clip_name:?} channel {channel_name}: key {index} track {track} is outside joint_count {joint_count}"
                ),
            }
        })?;
        slot.insert(time);
    }
    for times in track_times.iter_mut() {
        times.insert(0);
        times.insert(duration_units);
    }
    Ok(())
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
