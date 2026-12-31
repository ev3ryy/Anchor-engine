//! Reference clip sampler: per-track key index lists with binary search and
//! uncached decoding. Used as the oracle for the optimized sampler in phase 4.

use crate::clip::Clip;
use crate::clip::ClipStream;
use crate::error::{ClipError, Error};
use crate::math::{Quat, Transform, Vec3};
use crate::pose::Pose;
use crate::quantization::{Float3Key, QuatKey};

trait SampleKey: Copy {
    type Output: Copy;

    fn decode(self) -> Self::Output;
    fn interpolate(left: Self::Output, right: Self::Output, alpha: f32) -> Self::Output;
}

impl SampleKey for Float3Key {
    type Output = Vec3;

    fn decode(self) -> Vec3 {
        Float3Key::decode(self)
    }

    fn interpolate(left: Vec3, right: Vec3, alpha: f32) -> Vec3 {
        Vec3::lerp(left, right, alpha)
    }
}

impl SampleKey for QuatKey {
    type Output = Quat;

    fn decode(self) -> Quat {
        QuatKey::decode(self)
    }

    fn interpolate(left: Quat, right: Quat, alpha: f32) -> Quat {
        left.nlerp(right, alpha)
    }
}

fn sample_stream<V: SampleKey>(
    clip: &Clip,
    stream: &ClipStream<V>,
    time_units: u32,
    stream_name: &'static str,
) -> Result<Vec<V::Output>, Error> {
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

fn sample_track<V: SampleKey>(
    stream: &ClipStream<V>,
    track_keys: &[u32],
    time_units: u32,
    duration_units: u32,
    stream_name: &'static str,
) -> Result<V::Output, Error> {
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
    let last_key = keys.get(last_index).ok_or_else(|| ClipError::InvalidStream {
        stream: stream_name,
        reason: format!("last key index {last_index} is out of bounds"),
    })?;
    if time_units == duration_units {
        return Ok(last_key.value().decode());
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
    let left_index = track_keys
        .get(right_position - 1)
        .copied()
        .ok_or_else(|| ClipError::InvalidStream {
            stream: stream_name,
            reason: "left key index is missing".to_string(),
        })? as usize;
    let right_index = track_keys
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
        return Ok(left.value().decode());
    }
    if left.is_step() {
        return Ok(left.value().decode());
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
        left.value().decode(),
        right.value().decode(),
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
