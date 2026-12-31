//! Clip sampling: the reference sampler (per-track binary search, uncached
//! decoding) and the optimized SoA4 cache-based sampler.

use std::ops::Range;

use crate::clip::{Clip, ClipStream, NEXT_NONE};
use crate::error::{ClipError, Error};
use crate::math::{Quat, Quatx4, Transform, Vec3, Vec3x4};
use crate::pose::Pose;
use crate::quantization::{Float3Key, QuatKey};

trait KeyCodec: Copy {
    type Value: Copy;
    type Block: Copy;

    fn decode(key: Self) -> Self::Value;
    fn interpolate(left: Self::Value, right: Self::Value, alpha: f32) -> Self::Value;
    fn block_lane(block: &Self::Block, lane: usize) -> Self::Value;
    fn set_block_lane(block: &mut Self::Block, lane: usize, value: Self::Value);
    fn identity_block() -> Self::Block;
}

impl KeyCodec for Float3Key {
    type Value = Vec3;
    type Block = Vec3x4;

    fn decode(key: Self) -> Vec3 {
        Float3Key::decode(key)
    }

    fn interpolate(left: Vec3, right: Vec3, alpha: f32) -> Vec3 {
        Vec3::lerp(left, right, alpha)
    }

    fn block_lane(block: &Vec3x4, lane: usize) -> Vec3 {
        block.lane(lane)
    }

    fn set_block_lane(block: &mut Vec3x4, lane: usize, value: Vec3) {
        block.set_lane(lane, value);
    }

    fn identity_block() -> Vec3x4 {
        Vec3x4::ZERO
    }
}

impl KeyCodec for QuatKey {
    type Value = Quat;
    type Block = Quatx4;

    fn decode(key: Self) -> Quat {
        QuatKey::decode(key)
    }

    fn interpolate(left: Quat, right: Quat, alpha: f32) -> Quat {
        left.nlerp(right, alpha)
    }

    fn block_lane(block: &Quatx4, lane: usize) -> Quat {
        block.lane(lane)
    }

    fn set_block_lane(block: &mut Quatx4, lane: usize, value: Quat) {
        block.set_lane(lane, value);
    }

    fn identity_block() -> Quatx4 {
        Quatx4::IDENTITY
    }
}

fn invalid_stream(stream: &'static str, reason: String) -> Error {
    ClipError::InvalidStream { stream, reason }.into()
}

fn sample_stream<V: KeyCodec>(
    clip: &Clip,
    stream: &ClipStream<V>,
    time_units: u32,
    stream_name: &'static str,
) -> Result<Vec<V::Value>, Error> {
    let joint_count = clip.joint_count();
    let keys = stream.keys();
    let mut track_lists: Vec<Vec<u32>> = vec![Vec::new(); joint_count];
    for (index, key) in keys.iter().enumerate() {
        let track = key.track() as usize;
        let key_index = u32::try_from(index).map_err(|_| ClipError::InvalidStream {
            stream: stream_name,
            reason: format!("key index {index} exceeds u32"),
        })?;
        match track_lists.get_mut(track) {
            Some(list) => list.push(key_index),
            None => {
                return Err(ClipError::InvalidStream {
                    stream: stream_name,
                    reason: format!("key {index} has track {track} outside joint_count"),
                }
                .into());
            }
        }
    }
    let mut outputs = Vec::with_capacity(joint_count);
    for track in 0..joint_count {
        let list = track_lists.get(track).map(Vec::as_slice).unwrap_or(&[]);
        let value = sample_track(stream, list, time_units, clip.duration_units(), stream_name)?;
        outputs.push(value);
    }
    Ok(outputs)
}

fn sample_track<V: KeyCodec>(
    stream: &ClipStream<V>,
    track_keys: &[u32],
    time_units: u32,
    duration_units: u32,
    stream_name: &'static str,
) -> Result<V::Value, Error> {
    let keys = stream.keys();
    let timepoints = stream.timepoints();
    let last_index = match track_keys.last().copied() {
        Some(index) => index as usize,
        None => {
            return Err(ClipError::InvalidStream {
                stream: stream_name,
                reason: "track has no keys".to_string(),
            }
            .into());
        }
    };
    let last_key = keys
        .get(last_index)
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: format!("last key index {last_index} is out of bounds"),
        })?;
    if time_units == duration_units {
        return Ok(V::decode(last_key.value()));
    }
    let right_position = track_keys.partition_point(|&key_index| {
        let key_time = keys
            .get(key_index as usize)
            .and_then(|key| timepoints.get(key.time_index() as usize))
            .copied()
            .unwrap_or(u32::MAX);
        key_time <= time_units
    });
    if right_position == 0 || right_position >= track_keys.len() {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: format!(
                "track has no enclosing key pair at time {time_units} (position {right_position} of {})",
                track_keys.len()
            ),
        }
        .into());
    }
    let left_index =
        track_keys
            .get(right_position - 1)
            .copied()
            .ok_or_else(|| ClipError::InvalidStream {
                stream: stream_name,
                reason: "left key index is missing".to_string(),
            })? as usize;
    let right_index =
        track_keys
            .get(right_position)
            .copied()
            .ok_or_else(|| ClipError::InvalidStream {
                stream: stream_name,
                reason: "right key index is missing".to_string(),
            })? as usize;
    let left = keys
        .get(left_index)
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: format!("left key index {left_index} is out of bounds"),
        })?;
    let right = keys
        .get(right_index)
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: format!("right key index {right_index} is out of bounds"),
        })?;
    let left_time = timepoints
        .get(left.time_index() as usize)
        .copied()
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "left key time_index is out of bounds".to_string(),
        })?;
    let right_time = timepoints
        .get(right.time_index() as usize)
        .copied()
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "right key time_index is out of bounds".to_string(),
        })?;
    if time_units == left_time {
        return Ok(V::decode(left.value()));
    }
    if left.is_step() {
        return Ok(V::decode(left.value()));
    }
    if right_time <= left_time {
        return Err(ClipError::InvalidStream {
            stream: stream_name,
            reason: format!("key times are not increasing: {left_time} -> {right_time}"),
        }
        .into());
    }
    let alpha = ((time_units - left_time) as f32) / ((right_time - left_time) as f32);
    Ok(V::interpolate(
        V::decode(left.value()),
        V::decode(right.value()),
        alpha,
    ))
}

pub fn sample_reference(clip: &Clip, time_units: u32) -> Result<Pose, Error> {
    if time_units > clip.duration_units() {
        return Err(ClipError::InvalidTime {
            time: time_units,
            duration: clip.duration_units(),
        }
        .into());
    }
    let translation = sample_stream(clip, clip.translation(), time_units, "translation")?;
    let rotation = sample_stream(clip, clip.rotation(), time_units, "rotation")?;
    let scale = sample_stream(clip, clip.scale(), time_units, "scale")?;
    let joint_count = clip.joint_count();
    let mut pose = Pose::new(joint_count);
    for joint in 0..joint_count {
        let (Some(translation), Some(rotation), Some(scale)) = (
            translation.get(joint).copied(),
            rotation.get(joint).copied(),
            scale.get(joint).copied(),
        ) else {
            return Err(ClipError::InvalidStream {
                stream: "reference",
                reason: format!("stream output is missing joint {joint}"),
            }
            .into());
        };
        let transform = Transform {
            translation,
            rotation,
            scale,
        };
        if !pose.set_joint(joint, transform) {
            return Err(ClipError::InvalidStream {
                stream: "reference",
                reason: format!("pose rejected joint {joint}"),
            }
            .into());
        }
    }
    Ok(pose)
}

struct StreamCache<K: KeyCodec> {
    joint_count: usize,
    block_count: usize,
    left: Vec<u32>,
    cursor: u32,
    last_time: Option<u32>,
    valid: bool,
    dirty: Vec<u64>,
    decoded_left: Vec<u32>,
    decoded_right: Vec<u32>,
    left_values: Vec<K::Block>,
    right_values: Vec<K::Block>,
    left_times: Vec<[u32; 4]>,
    right_times: Vec<[u32; 4]>,
    left_step: Vec<[bool; 4]>,
    has_right: Vec<[bool; 4]>,
    decoded_keys: u64,
}

impl<K: KeyCodec> StreamCache<K> {
    fn new() -> Self {
        Self {
            joint_count: 0,
            block_count: 0,
            left: Vec::new(),
            cursor: 0,
            last_time: None,
            valid: false,
            dirty: Vec::new(),
            decoded_left: Vec::new(),
            decoded_right: Vec::new(),
            left_values: Vec::new(),
            right_values: Vec::new(),
            left_times: Vec::new(),
            right_times: Vec::new(),
            left_step: Vec::new(),
            has_right: Vec::new(),
            decoded_keys: 0,
        }
    }

    fn configure(&mut self, joint_count: usize) {
        self.joint_count = joint_count;
        self.block_count = joint_count.div_ceil(4);
        self.left.clear();
        self.left.resize(joint_count, NEXT_NONE);
        self.decoded_left.clear();
        self.decoded_left.resize(joint_count, NEXT_NONE);
        self.decoded_right.clear();
        self.decoded_right.resize(joint_count, NEXT_NONE);
        self.left_values.clear();
        self.left_values
            .resize(self.block_count, K::identity_block());
        self.right_values.clear();
        self.right_values
            .resize(self.block_count, K::identity_block());
        self.left_times.clear();
        self.left_times.resize(self.block_count, [0; 4]);
        self.right_times.clear();
        self.right_times.resize(self.block_count, [0; 4]);
        self.left_step.clear();
        self.left_step.resize(self.block_count, [false; 4]);
        self.has_right.clear();
        self.has_right.resize(self.block_count, [false; 4]);
        self.dirty.clear();
        self.dirty.resize(self.block_count.div_ceil(64), 0);
        self.cursor = 0;
        self.last_time = None;
        self.valid = false;
        self.decoded_keys = 0;
        self.mark_all_dirty();
    }

    fn mark_all_dirty(&mut self) {
        self.dirty.fill(0);
        for block in 0..self.block_count {
            if let Some(word) = self.dirty.get_mut(block / 64) {
                *word |= 1u64 << (block % 64);
            }
        }
    }

    fn mark_block_dirty(&mut self, block: usize) {
        if let Some(word) = self.dirty.get_mut(block / 64) {
            *word |= 1u64 << (block % 64);
        }
    }

    fn is_block_dirty(&self, block: usize) -> bool {
        self.dirty
            .get(block / 64)
            .map(|word| (word >> (block % 64)) & 1 != 0)
            .unwrap_or(false)
    }

    fn clear_block_dirty(&mut self, block: usize) {
        if let Some(word) = self.dirty.get_mut(block / 64) {
            *word &= !(1u64 << (block % 64));
        }
    }

    fn begin_time(
        &mut self,
        stream: &ClipStream<K>,
        time: u32,
        snapshot_stride_units: u32,
        stream_name: &'static str,
    ) -> Result<(), Error> {
        let need_seek = if !self.valid {
            true
        } else {
            match self.last_time {
                None => true,
                Some(last) => {
                    time < last
                        || (snapshot_stride_units != 0
                            && time.saturating_sub(last) > snapshot_stride_units / 2)
                }
            }
        };
        if need_seek {
            if snapshot_stride_units != 0 && !stream.snapshots().is_empty() {
                let index = (time / snapshot_stride_units) as usize;
                let snapshot =
                    stream
                        .snapshots()
                        .get(index)
                        .ok_or_else(|| ClipError::InvalidSnapshot {
                            stream: stream_name,
                            index,
                            reason: format!(
                                "no snapshot for time {time} with stride {snapshot_stride_units}"
                            ),
                        })?;
                if snapshot.left().len() != self.joint_count {
                    return Err(ClipError::InvalidSnapshot {
                        stream: stream_name,
                        index,
                        reason: format!(
                            "snapshot has {} left entries, expected {}",
                            snapshot.left().len(),
                            self.joint_count
                        ),
                    }
                    .into());
                }
                self.left.copy_from_slice(snapshot.left());
                self.cursor = snapshot.cursor();
            } else {
                self.left.fill(NEXT_NONE);
                self.cursor = 0;
            }
            self.mark_all_dirty();
            self.valid = true;
        }

        let keys = stream.keys();
        let timepoints = stream.timepoints();
        while (self.cursor as usize) < keys.len() {
            let key = match keys.get(self.cursor as usize) {
                Some(key) => key,
                None => break,
            };
            let key_time = timepoints
                .get(key.time_index() as usize)
                .copied()
                .ok_or_else(|| {
                    invalid_stream(
                        stream_name,
                        format!(
                            "key {} time_index {} is out of bounds",
                            self.cursor,
                            key.time_index()
                        ),
                    )
                })?;
            if key_time > time {
                break;
            }
            let track = key.track() as usize;
            if track >= self.joint_count {
                return Err(invalid_stream(
                    stream_name,
                    format!("key {} track {track} is outside joint_count", self.cursor),
                ));
            }
            match self.left.get_mut(track) {
                Some(slot) => *slot = self.cursor,
                None => {
                    return Err(invalid_stream(
                        stream_name,
                        format!("track {track} is outside joint_count"),
                    ));
                }
            }
            self.mark_block_dirty(track / 4);
            self.cursor += 1;
        }
        self.last_time = Some(time);
        Ok(())
    }

    fn sync_block(
        &mut self,
        stream: &ClipStream<K>,
        block: usize,
        stream_name: &'static str,
    ) -> Result<(), Error> {
        if !self.is_block_dirty(block) {
            return Ok(());
        }
        let keys = stream.keys();
        let timepoints = stream.timepoints();
        let base = block * 4;
        for lane in 0..4 {
            let track = base + lane;
            if track >= self.joint_count {
                break;
            }
            let new_left = match self.left.get(track) {
                Some(value) if *value != NEXT_NONE => *value,
                _ => {
                    return Err(invalid_stream(
                        stream_name,
                        format!("track {track} has no key at the sampled time"),
                    ));
                }
            };
            let cached_left = self.decoded_left.get(track).copied().unwrap_or(NEXT_NONE);
            if cached_left == new_left {
                continue;
            }
            let left_key = keys.get(new_left as usize).ok_or_else(|| {
                invalid_stream(
                    stream_name,
                    format!("left key index {new_left} is out of bounds"),
                )
            })?;
            let left_time = timepoints
                .get(left_key.time_index() as usize)
                .copied()
                .ok_or_else(|| {
                    invalid_stream(
                        stream_name,
                        format!(
                            "left key {new_left} time_index {} is out of bounds",
                            left_key.time_index()
                        ),
                    )
                })?;
            let reused = self.decoded_right.get(track).copied().unwrap_or(NEXT_NONE) == new_left;
            if reused {
                let value = match self.right_values.get(block) {
                    Some(right_block) => K::block_lane(right_block, lane),
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("right block {block} is missing"),
                        ));
                    }
                };
                match self.left_values.get_mut(block) {
                    Some(left_block) => K::set_block_lane(left_block, lane, value),
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("left block {block} is missing"),
                        ));
                    }
                }
            } else {
                let value = K::decode(left_key.value());
                match self.left_values.get_mut(block) {
                    Some(left_block) => K::set_block_lane(left_block, lane, value),
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("left block {block} is missing"),
                        ));
                    }
                }
                self.decoded_keys += 1;
            }
            match self.left_times.get_mut(block) {
                Some(times) => times[lane] = left_time,
                None => {
                    return Err(invalid_stream(
                        stream_name,
                        format!("left times block {block} is missing"),
                    ));
                }
            }
            match self.left_step.get_mut(block) {
                Some(steps) => steps[lane] = left_key.is_step(),
                None => {
                    return Err(invalid_stream(
                        stream_name,
                        format!("left step block {block} is missing"),
                    ));
                }
            }
            let next = left_key.next_same_track();
            if next != NEXT_NONE {
                let right_key = keys.get(next as usize).ok_or_else(|| {
                    invalid_stream(
                        stream_name,
                        format!("right key index {next} is out of bounds"),
                    )
                })?;
                let right_time = timepoints
                    .get(right_key.time_index() as usize)
                    .copied()
                    .ok_or_else(|| {
                        invalid_stream(
                            stream_name,
                            format!(
                                "right key {next} time_index {} is out of bounds",
                                right_key.time_index()
                            ),
                        )
                    })?;
                let value = K::decode(right_key.value());
                match self.right_values.get_mut(block) {
                    Some(right_block) => K::set_block_lane(right_block, lane, value),
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("right block {block} is missing"),
                        ));
                    }
                }
                self.decoded_keys += 1;
                match self.right_times.get_mut(block) {
                    Some(times) => times[lane] = right_time,
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("right times block {block} is missing"),
                        ));
                    }
                }
                match self.has_right.get_mut(block) {
                    Some(flags) => flags[lane] = true,
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("has_right block {block} is missing"),
                        ));
                    }
                }
            } else {
                match self.right_times.get_mut(block) {
                    Some(times) => times[lane] = left_time,
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("right times block {block} is missing"),
                        ));
                    }
                }
                match self.has_right.get_mut(block) {
                    Some(flags) => flags[lane] = false,
                    None => {
                        return Err(invalid_stream(
                            stream_name,
                            format!("has_right block {block} is missing"),
                        ));
                    }
                }
            }
            match self.decoded_left.get_mut(track) {
                Some(slot) => *slot = new_left,
                None => {
                    return Err(invalid_stream(
                        stream_name,
                        format!("decoded_left track {track} is missing"),
                    ));
                }
            }
            match self.decoded_right.get_mut(track) {
                Some(slot) => *slot = next,
                None => {
                    return Err(invalid_stream(
                        stream_name,
                        format!("decoded_right track {track} is missing"),
                    ));
                }
            }
        }
        self.clear_block_dirty(block);
        Ok(())
    }

    fn value_at(
        &self,
        block: usize,
        lane: usize,
        time: u32,
        stream_name: &'static str,
    ) -> Result<K::Value, Error> {
        let left_block = self.left_values.get(block).ok_or_else(|| {
            invalid_stream(stream_name, format!("left values block {block} is missing"))
        })?;
        let left = K::block_lane(left_block, lane);
        let left_time = self
            .left_times
            .get(block)
            .and_then(|times| times.get(lane))
            .copied()
            .ok_or_else(|| {
                invalid_stream(
                    stream_name,
                    format!("left time block {block} lane {lane} is missing"),
                )
            })?;
        if time == left_time {
            return Ok(left);
        }
        let is_step = self
            .left_step
            .get(block)
            .and_then(|flags| flags.get(lane))
            .copied()
            .unwrap_or(false);
        if is_step {
            return Ok(left);
        }
        let has_right = self
            .has_right
            .get(block)
            .and_then(|flags| flags.get(lane))
            .copied()
            .unwrap_or(false);
        if !has_right {
            return Ok(left);
        }
        let right_time = self
            .right_times
            .get(block)
            .and_then(|times| times.get(lane))
            .copied()
            .ok_or_else(|| {
                invalid_stream(
                    stream_name,
                    format!("right time block {block} lane {lane} is missing"),
                )
            })?;
        if right_time <= left_time {
            return Err(invalid_stream(
                stream_name,
                format!("key times are not increasing: {left_time} -> {right_time}"),
            ));
        }
        let right_block = self.right_values.get(block).ok_or_else(|| {
            invalid_stream(
                stream_name,
                format!("right values block {block} is missing"),
            )
        })?;
        let right = K::block_lane(right_block, lane);
        let alpha = ((time - left_time) as f32) / ((right_time - left_time) as f32);
        Ok(K::interpolate(left, right, alpha))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StreamBinding {
    timepoints_ptr: usize,
    timepoints_len: usize,
    keys_ptr: usize,
    keys_len: usize,
    snapshots_len: usize,
}

impl StreamBinding {
    fn of<K>(stream: &ClipStream<K>) -> Self {
        Self {
            timepoints_ptr: stream.timepoints().as_ptr() as usize,
            timepoints_len: stream.timepoints().len(),
            keys_ptr: stream.keys().as_ptr() as usize,
            keys_len: stream.keys().len(),
            snapshots_len: stream.snapshots().len(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClipBinding {
    clip_ptr: usize,
    rig_hash: u64,
    duration_units: u32,
    joint_count: usize,
    snapshot_stride_units: u32,
    translation: StreamBinding,
    rotation: StreamBinding,
    scale: StreamBinding,
}

impl ClipBinding {
    fn of(clip: &Clip) -> Self {
        Self {
            clip_ptr: clip as *const Clip as usize,
            rig_hash: clip.rig_hash(),
            duration_units: clip.duration_units(),
            joint_count: clip.joint_count(),
            snapshot_stride_units: clip.snapshot_stride_units(),
            translation: StreamBinding::of(clip.translation()),
            rotation: StreamBinding::of(clip.rotation()),
            scale: StreamBinding::of(clip.scale()),
        }
    }
}

pub struct SamplingCache {
    binding: Option<ClipBinding>,
    staged: Option<(ClipBinding, u32)>,
    translation: StreamCache<Float3Key>,
    rotation: StreamCache<QuatKey>,
    scale: StreamCache<Float3Key>,
    outputs: Vec<Pose>,
}

impl Default for SamplingCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SamplingCache {
    pub fn new() -> Self {
        Self {
            binding: None,
            staged: None,
            translation: StreamCache::new(),
            rotation: StreamCache::new(),
            scale: StreamCache::new(),
            outputs: Vec::new(),
        }
    }

    pub fn decoded_key_count(&self) -> u64 {
        self.translation.decoded_keys + self.rotation.decoded_keys + self.scale.decoded_keys
    }

    pub fn reset_decode_count(&mut self) {
        self.translation.decoded_keys = 0;
        self.rotation.decoded_keys = 0;
        self.scale.decoded_keys = 0;
    }

    fn reset_for_clip(&mut self, joint_count: usize) {
        self.translation.configure(joint_count);
        self.rotation.configure(joint_count);
        self.scale.configure(joint_count);
        self.staged = None;
    }

    pub fn begin_sample(&mut self, clip: &Clip, time: u32) -> Result<(), Error> {
        if time > clip.duration_units() {
            return Err(ClipError::InvalidTime {
                time,
                duration: clip.duration_units(),
            }
            .into());
        }
        let binding = ClipBinding::of(clip);
        if self.binding != Some(binding) {
            self.binding = Some(binding);
            self.reset_for_clip(clip.joint_count());
        }
        let stride = clip.snapshot_stride_units();
        self.translation
            .begin_time(clip.translation(), time, stride, "translation")?;
        self.rotation
            .begin_time(clip.rotation(), time, stride, "rotation")?;
        self.scale.begin_time(clip.scale(), time, stride, "scale")?;
        self.staged = Some((binding, time));
        Ok(())
    }

    pub fn sample_block_range(
        &mut self,
        clip: &Clip,
        time: u32,
        blocks: Range<usize>,
        out: &mut Pose,
    ) -> Result<(), Error> {
        let binding = ClipBinding::of(clip);
        if self.staged != Some((binding, time)) {
            return Err(ClipError::InvalidInput(
                "sample_block_range requires begin_sample for the same clip and time".to_string(),
            )
            .into());
        }
        if out.joint_count() != clip.joint_count() {
            return Err(ClipError::InvalidInput(format!(
                "output pose has {} joints, clip has {}",
                out.joint_count(),
                clip.joint_count()
            ))
            .into());
        }
        let block_count = clip.joint_count().div_ceil(4);
        if blocks.start > blocks.end || blocks.end > block_count {
            return Err(ClipError::InvalidInput(format!(
                "block range {}..{} exceeds 0..{block_count}",
                blocks.start, blocks.end
            ))
            .into());
        }
        let SamplingCache {
            translation,
            rotation,
            scale,
            ..
        } = self;
        sample_blocks(translation, rotation, scale, clip, time, blocks, out)
    }

    pub fn sample_into(&mut self, clip: &Clip, time: u32, out: &mut Pose) -> Result<(), Error> {
        if out.joint_count() != clip.joint_count() {
            return Err(ClipError::InvalidInput(format!(
                "output pose has {} joints, clip has {}",
                out.joint_count(),
                clip.joint_count()
            ))
            .into());
        }
        self.begin_sample(clip, time)?;
        let block_count = clip.joint_count().div_ceil(4);
        self.sample_block_range(clip, time, 0..block_count, out)
    }

    pub fn sample(&mut self, clip: &Clip, time: u32) -> Result<&Pose, Error> {
        self.begin_sample(clip, time)?;
        let joint_count = clip.joint_count();
        let slot = match self
            .outputs
            .iter()
            .position(|pose| pose.joint_count() == joint_count)
        {
            Some(index) => index,
            None => {
                self.outputs.push(Pose::new(joint_count));
                self.outputs.len().checked_sub(1).ok_or_else(|| {
                    ClipError::InvalidInput("output pose pool has no slot".to_string())
                })?
            }
        };
        let block_count = joint_count.div_ceil(4);
        let SamplingCache {
            translation,
            rotation,
            scale,
            outputs,
            ..
        } = self;
        let out = outputs.get_mut(slot).ok_or_else(|| {
            ClipError::InvalidInput(format!("output pose slot {slot} is missing"))
        })?;
        sample_blocks(
            translation,
            rotation,
            scale,
            clip,
            time,
            0..block_count,
            out,
        )?;
        Ok(out)
    }
}

fn sample_blocks(
    translation: &mut StreamCache<Float3Key>,
    rotation: &mut StreamCache<QuatKey>,
    scale: &mut StreamCache<Float3Key>,
    clip: &Clip,
    time: u32,
    blocks: Range<usize>,
    out: &mut Pose,
) -> Result<(), Error> {
    let joint_count = clip.joint_count();
    for block in blocks {
        translation.sync_block(clip.translation(), block, "translation")?;
        rotation.sync_block(clip.rotation(), block, "rotation")?;
        scale.sync_block(clip.scale(), block, "scale")?;
        let base = block * 4;
        let lane_count = joint_count.saturating_sub(base).min(4);
        let mut out_block = match out.blocks().get(block) {
            Some(block_value) => *block_value,
            None => {
                return Err(invalid_stream(
                    "pose",
                    format!("output block {block} is missing"),
                ));
            }
        };
        for lane in 0..lane_count {
            let translation_value = translation.value_at(block, lane, time, "translation")?;
            let rotation_value = rotation.value_at(block, lane, time, "rotation")?;
            let scale_value = scale.value_at(block, lane, time, "scale")?;
            out_block.set_lane(
                lane,
                Transform {
                    translation: translation_value,
                    rotation: rotation_value,
                    scale: scale_value,
                },
            );
        }
        match out.blocks_mut().get_mut(block) {
            Some(slot) => *slot = out_block,
            None => {
                return Err(invalid_stream(
                    "pose",
                    format!("output block {block} is missing"),
                ));
            }
        }
        for lane in 0..lane_count {
            out.mark_joint_valid(base + lane);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::{Looping, RootMotionMode};
    use crate::cook::cook_clip_document;
    use crate::doc::clip::{
        BakeDocument, ChannelDocument, ClipDocument, InterpolationDocument, RotationKeyDocument,
        TrackDocument, VectorKeyDocument,
    };
    use crate::math::quat_from_axis_angle;
    use crate::rig::{Rig, RigJoint};
    use crate::sampler::sample_reference;

    fn pose_bits(pose: &Pose) -> Vec<u32> {
        let mut bits = Vec::new();
        for block in pose.blocks() {
            for lane in 0..4 {
                let transform = block.lane(lane);
                for value in [
                    transform.translation.x,
                    transform.translation.y,
                    transform.translation.z,
                    transform.rotation.x,
                    transform.rotation.y,
                    transform.rotation.z,
                    transform.rotation.w,
                    transform.scale.x,
                    transform.scale.y,
                    transform.scale.z,
                ] {
                    bits.push(value.to_bits());
                }
            }
        }
        bits
    }

    fn test_clip() -> Clip {
        let rig = Rig::from_joints(
            "hero",
            (0..7)
                .map(|index| RigJoint {
                    name: format!("joint_{index}"),
                    parent: if index == 0 {
                        None
                    } else {
                        Some("joint_0".to_string())
                    },
                    rest: Transform {
                        translation: Vec3::new(0.1 * index as f32, index as f32, 0.0),
                        rotation: if index == 0 {
                            Quat::IDENTITY
                        } else {
                            quat_from_axis_angle(Vec3::Y, 0.1 * index as f32)
                        },
                        scale: Vec3::ONE,
                    },
                })
                .collect(),
        )
        .unwrap();
        let tracks = (0..7)
            .map(|index| TrackDocument {
                joint: format!("joint_{index}"),
                translation: ChannelDocument {
                    interpolation: InterpolationDocument::Linear,
                    keys: vec![
                        VectorKeyDocument {
                            time: 0.0,
                            value: [0.0, index as f32, 0.0],
                        },
                        VectorKeyDocument {
                            time: 0.5 + 0.05 * index as f32,
                            value: [2.0 + index as f32, 0.5, 0.25],
                        },
                        VectorKeyDocument {
                            time: 1.0,
                            value: [0.0, index as f32, 0.0],
                        },
                    ],
                },
                rotation: ChannelDocument {
                    interpolation: InterpolationDocument::Linear,
                    keys: vec![
                        RotationKeyDocument {
                            time: 0.0,
                            value: [0.0, 0.0, 0.0, 1.0],
                        },
                        RotationKeyDocument {
                            time: 0.33 + 0.04 * index as f32,
                            value: [0.0, 0.70710677, 0.0, 0.70710677],
                        },
                        RotationKeyDocument {
                            time: 1.0,
                            value: [0.0, 0.0, 0.0, 1.0],
                        },
                    ],
                },
                scale: ChannelDocument {
                    interpolation: InterpolationDocument::Linear,
                    keys: vec![
                        VectorKeyDocument {
                            time: 0.0,
                            value: [1.0, 1.0, 1.0],
                        },
                        VectorKeyDocument {
                            time: 0.7,
                            value: [1.5, 0.75, 1.25],
                        },
                        VectorKeyDocument {
                            time: 1.0,
                            value: [1.0, 1.0, 1.0],
                        },
                    ],
                },
            })
            .collect();
        let document = ClipDocument {
            version: 1,
            guid: "22222222-2222-4222-8222-222222222222".to_string(),
            name: "test".to_string(),
            rig: "hero.rig.ron".to_string(),
            duration: 1.0,
            looping: Looping::Loop,
            root_motion: RootMotionMode::None,
            additive: false,
            additive_reference: None,
            bake: BakeDocument::default(),
            events: Vec::new(),
            tracks,
        };
        cook_clip_document(&document, &rig).unwrap().clip
    }

    fn without_snapshots(clip: &Clip) -> Clip {
        Clip::from_parts(
            clip.name().to_string(),
            clip.rig_hash(),
            clip.duration_units(),
            clip.joint_count(),
            clip.looping(),
            clip.is_additive(),
            clip.root_motion(),
            0,
            ClipStream::from_parts(
                clip.translation().timepoints().to_vec(),
                clip.translation().keys().to_vec(),
                Vec::new(),
            ),
            ClipStream::from_parts(
                clip.rotation().timepoints().to_vec(),
                clip.rotation().keys().to_vec(),
                Vec::new(),
            ),
            ClipStream::from_parts(
                clip.scale().timepoints().to_vec(),
                clip.scale().keys().to_vec(),
                Vec::new(),
            ),
            clip.events().to_vec(),
            clip.root_motion_track().cloned(),
        )
    }

    #[test]
    fn optimized_matches_reference_without_snapshots() {
        let clip = without_snapshots(&test_clip());
        assert!(clip.translation().snapshots().is_empty());
        let mut cache = SamplingCache::new();
        let mut out = Pose::new(clip.joint_count());
        let mut state = 0x9E37_79B9u32;
        let duration = clip.duration_units();
        for time in [
            0,
            1,
            32768,
            duration / 3,
            duration,
            duration / 2,
            123,
            65535,
            duration - 1,
            duration / 3,
        ] {
            let reference = sample_reference(&clip, time).unwrap();
            cache.sample_into(&clip, time, &mut out).unwrap();
            assert_eq!(pose_bits(&out), pose_bits(&reference), "time {time}");
        }
        for _ in 0..200 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let time = state % (duration + 1);
            let reference = sample_reference(&clip, time).unwrap();
            cache.sample_into(&clip, time, &mut out).unwrap();
            assert_eq!(pose_bits(&out), pose_bits(&reference), "time {time}");
        }
    }

    #[test]
    fn snapshots_on_and_off_match_reference_bitwise() {
        let with_snapshots = test_clip();
        let without_snapshots = without_snapshots(&with_snapshots);
        let mut cached_with = SamplingCache::new();
        let mut cached_without = SamplingCache::new();
        let mut out_with = Pose::new(with_snapshots.joint_count());
        let mut out_without = Pose::new(without_snapshots.joint_count());
        let mut state = 0xCAFE_BABEu32;
        for _ in 0..256 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let time = state % (with_snapshots.duration_units() + 1);
            cached_with
                .sample_into(&with_snapshots, time, &mut out_with)
                .unwrap();
            cached_without
                .sample_into(&without_snapshots, time, &mut out_without)
                .unwrap();
            let reference = sample_reference(&with_snapshots, time).unwrap();
            assert_eq!(pose_bits(&out_with), pose_bits(&reference), "time {time}");
            assert_eq!(
                pose_bits(&out_without),
                pose_bits(&reference),
                "without snapshots time {time}"
            );
        }
    }

    #[test]
    fn snapshot_restore_matches_forward_roll() {
        let clip = test_clip();
        assert_eq!(clip.snapshot_stride_units(), crate::clip::TIME_HZ);
        let duration = clip.duration_units();
        let mut state = 0x1234_5678u32;
        for _ in 0..32 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let target = state % (duration + 1);
            let mut fresh = SamplingCache::new();
            let mut out_fresh = Pose::new(clip.joint_count());
            fresh.sample_into(&clip, target, &mut out_fresh).unwrap();

            let mut rolled = SamplingCache::new();
            let mut out_rolled = Pose::new(clip.joint_count());
            let step = (clip.snapshot_stride_units() / 2).max(1);
            let mut time = 0u32;
            loop {
                rolled.sample_into(&clip, time, &mut out_rolled).unwrap();
                if time >= target {
                    break;
                }
                time = (time + step).min(target);
            }
            assert_eq!(pose_bits(&out_fresh), pose_bits(&out_rolled));
            let reference = sample_reference(&clip, target).unwrap();
            assert_eq!(pose_bits(&out_fresh), pose_bits(&reference));
        }
    }
}
