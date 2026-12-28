use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rtrb::RingBuffer;
use scene::{AudioBus, Vec3};

use crate::command::{Event, LoopMode, VoiceGroup, VoiceId, VoiceParams};
use crate::dsp::StereoBiquad;
use crate::limiter::Limiter;
use crate::resample::{FRACTION_ONE, MAX_PITCH, MIN_PITCH, sample, step_fixed};
use crate::spatial::{self, SpatialParams};
use crate::stats::Metrics;
use crate::transport::EventBus;
use crate::{Audio, AudioConfig, AudioEvent, Clip, ClipLoop, Error, Listener, OutputStatus};

fn config(max_voices: usize, max_clips: usize) -> AudioConfig {
    AudioConfig {
        max_voices,
        max_clips,
        max_streams: 4,
        sample_rate: 48_000,
    }
}

static TEMP_ID: AtomicU64 = AtomicU64::new(1);

fn write_snd(
    tag: &str,
    channels: u16,
    sample_rate: u32,
    samples: &[i16],
    loop_markers: Option<(u32, u32)>,
) -> PathBuf {
    let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "engine-audio-stream-{}-{tag}-{id}.snd",
        std::process::id()
    ));
    let frames = (samples.len() / channels as usize) as u32;
    let data_size = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(32 + samples.len() * 2);
    bytes.extend_from_slice(b"SND1");
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&(channels as u32).to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&frames.to_le_bytes());
    bytes.extend_from_slice(&data_size.to_le_bytes());
    match loop_markers {
        Some((start, end)) => {
            bytes.extend_from_slice(&start.to_le_bytes());
            bytes.extend_from_slice(&end.to_le_bytes());
        }
        None => {
            bytes.extend_from_slice(&u32::MAX.to_le_bytes());
            bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        }
    }
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(&path, bytes).unwrap();
    path
}

fn stream_config(max_voices: usize, max_clips: usize, max_streams: usize) -> AudioConfig {
    AudioConfig {
        max_voices,
        max_clips,
        max_streams,
        sample_rate: 48_000,
    }
}

fn constant_clip(sample_rate: u32, frames: u32, value: f32) -> Clip {
    Clip::from_samples(1, sample_rate, vec![value; frames as usize], None).unwrap()
}

fn play_params() -> VoiceParams {
    VoiceParams::default()
}

fn render(audio: &mut Audio, frames: usize) -> Vec<f32> {
    let mut buffer = vec![0.0f32; frames * 2];
    audio.render_offline(&mut buffer).unwrap();
    buffer
}

fn max_abs(buffer: &[f32]) -> f32 {
    buffer
        .iter()
        .fold(0.0f32, |max, &value| max.max(value.abs()))
}

fn max_step(buffer: &[f32], mut previous: f32) -> f32 {
    let mut max = 0.0f32;
    for pair in buffer.chunks_exact(2) {
        let delta = (pair[0] - previous).abs();
        max = max.max(delta);
        previous = pair[0];
    }
    max
}

fn rms(buffer: &[f32]) -> f32 {
    if buffer.is_empty() {
        return 0.0;
    }
    let sum: f64 = buffer
        .iter()
        .map(|&value| f64::from(value) * f64::from(value))
        .sum();
    (sum / buffer.len() as f64).sqrt() as f32
}

fn last_frame_level(buffer: &[f32]) -> f32 {
    buffer.last().copied().unwrap_or(0.0)
}

#[test]
fn resample_bypass_is_exact_copy() {
    let data = vec![0.1f32, -0.2, 0.3, -0.4, 0.5, -0.6, 0.7, -0.8];
    let clip = Clip::from_samples(2, 48_000, data.clone(), None).unwrap();
    let step = step_fixed(48_000, 48_000, 1.0);
    assert_eq!(step, FRACTION_ONE);
    for frame in 0..4u64 {
        let (left, right) = sample(&clip, frame << 32, step, None, false);
        assert_eq!(left, data[frame as usize * 2]);
        assert_eq!(right, data[frame as usize * 2 + 1]);
    }
    let mono = Clip::from_samples(1, 48_000, vec![0.25, -0.5, 0.75], None).unwrap();
    for frame in 0..3u64 {
        let (left, right) = sample(&mono, frame << 32, step, None, false);
        assert_eq!(left, right);
        assert_eq!(left, mono.samples()[frame as usize]);
    }
}

#[test]
fn resample_pitch_changes_frequency_and_duration() {
    let rate = 48_000u32;
    let frames = 48_000u32;
    let samples: Vec<f32> = (0..frames)
        .map(|index| {
            let t = index as f32 / rate as f32;
            (std::f32::consts::TAU * 1_000.0 * t).sin() * 0.5
        })
        .collect();
    let clip = Clip::from_samples(1, rate, samples, None).unwrap();
    for pitch in [1.0f32, 2.0f32] {
        let step = step_fixed(rate, rate, pitch);
        let mut cursor = 0u64;
        let mut previous = 0.0f32;
        let mut crossings = 0u32;
        let output_frames = 12_000u32;
        for _ in 0..output_frames {
            let (value, _) = sample(&clip, cursor, step, None, false);
            if previous <= 0.0 && value > 0.0 {
                crossings += 1;
            }
            previous = value;
            cursor = cursor.saturating_add(step);
        }
        let seconds = output_frames as f32 / rate as f32;
        let expected = 1_000.0 * pitch * seconds;
        let error = (crossings as f32 - expected).abs();
        assert!(
            error <= 4.0,
            "pitch {pitch}: crossings {crossings}, expected {expected}"
        );
        let consumed = cursor as f64 / FRACTION_ONE as f64;
        let expected_consumed = f64::from(output_frames) * f64::from(pitch);
        assert!((consumed - expected_consumed).abs() < 1.0);
    }
}

#[test]
fn resample_filters_aliasing_above_nyquist() {
    let rate = 48_000u32;
    let frames = 4_800u32;
    let samples: Vec<f32> = (0..frames)
        .map(|index| {
            let t = index as f32 / rate as f32;
            (std::f32::consts::TAU * 20_000.0 * t).sin()
        })
        .collect();
    let clip = Clip::from_samples(1, rate, samples, None).unwrap();
    let step = step_fixed(rate, rate, 2.0);
    let mut cursor = 0u64;
    let mut output = Vec::with_capacity(2_000);
    for _ in 0..2_000 {
        let (value, _) = sample(&clip, cursor, step, None, false);
        output.push(value);
        cursor += step;
    }
    let level = rms(&output);
    assert!(level < 0.15, "aliased high tone passed at rms {level}");
    assert!(
        output.iter().all(|value| value.is_finite()),
        "filter produced non-finite output"
    );
}

#[test]
fn resample_loop_boundary_is_continuous() {
    let clip = Clip::from_samples(1, 44_100, vec![0.5; 100], None).unwrap();
    let loop_region = Some((0, 100u64 << 32));
    let step = step_fixed(44_100, 48_000, 1.0);
    let mut cursor = 98u64 << 32;
    for _ in 0..500 {
        let (value, _) = sample(&clip, cursor, step, loop_region, true);
        assert!((value - 0.5).abs() < 0.01, "boundary sample {value}");
        cursor += step;
        let end = 100u64 << 32;
        if cursor >= end {
            cursor -= end;
        }
    }
    let mut data = vec![0.2f32; 150];
    for value in &mut data[50..100] {
        *value = 0.8;
    }
    let marked = Clip::from_samples(1, 48_000, data, None).unwrap();
    let region = Some((50u64 << 32, 100u64 << 32));
    let (inside, _) = sample(&marked, 60u64 << 32, FRACTION_ONE, region, true);
    assert!((inside - 0.8).abs() < 1.0e-4);
    let (wrapped, _) = sample(&marked, 100u64 << 32, FRACTION_ONE, region, true);
    assert!((wrapped - 0.8).abs() < 1.0e-4);
}

#[test]
fn spatial_pan_attenuation_and_listener_sanitization() {
    let listener = Listener::new(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y);
    let params = SpatialParams {
        enabled: true,
        min_distance: 2.0,
        max_distance: 20.0,
        rolloff: 1.0,
        spread: 1.0,
        low_pass: false,
    };
    let right = spatial::evaluate(listener.frame(), Vec3::new(5.0, 0.0, 0.0), params, 48_000);
    assert!(right.right > right.left);
    assert!(right.left < 0.1);
    let left = spatial::evaluate(listener.frame(), Vec3::new(-5.0, 0.0, 0.0), params, 48_000);
    assert!(left.left > left.right);
    assert!((right.left * right.left + right.right * right.right - 1.0).abs() < 1.0e-3);

    let distances = [0.0f32, 1.0, 2.0, 4.0, 8.0, 12.0, 16.0, 19.5, 20.0, 30.0];
    let mut previous = 1.0f32;
    let mut samples = Vec::new();
    for distance in distances {
        let output = spatial::evaluate(
            listener.frame(),
            Vec3::new(distance, 0.0, 0.0),
            params,
            48_000,
        );
        assert!(output.attenuation.is_finite());
        assert!(output.attenuation <= previous + 1.0e-6);
        assert!((output.left * output.left + output.right * output.right - 1.0).abs() < 1.0e-3);
        previous = output.attenuation;
        samples.push(output.attenuation);
    }
    assert!((samples[0] - 1.0).abs() < 1.0e-6);
    assert!((samples[2] - 1.0).abs() < 1.0e-6);
    assert_eq!(samples[8], 0.0);
    assert_eq!(samples[9], 0.0);

    let center = spatial::evaluate(listener.frame(), Vec3::ZERO, params, 48_000);
    assert!(center.left.is_finite() && center.right.is_finite());
    assert!((center.left - center.right).abs() < 1.0e-6);
    assert!((center.attenuation - 1.0).abs() < 1.0e-6);

    let nan_source = spatial::evaluate(
        listener.frame(),
        Vec3::new(f32::NAN, 0.0, 0.0),
        params,
        48_000,
    );
    assert!(nan_source.left.is_finite() && nan_source.attenuation.is_finite());

    let degenerate = Listener::new(Vec3::NAN, Vec3::ZERO, Vec3::ZERO);
    let output = spatial::evaluate(degenerate.frame(), Vec3::new(5.0, 0.0, 0.0), params, 48_000);
    assert!(output.left.is_finite() && output.right.is_finite());
    let parallel = Listener::new(Vec3::ZERO, Vec3::Y, Vec3::Y);
    let output = spatial::evaluate(parallel.frame(), Vec3::new(5.0, 0.0, 0.0), params, 48_000);
    assert!(output.left.is_finite() && output.right.is_finite());

    let huge = Listener::new(
        Vec3::new(-3.0e38, 0.0, 0.0),
        Vec3::new(f32::MAX, 0.0, 0.0),
        Vec3::new(0.0, f32::MAX, 0.0),
    );
    assert!((huge.forward.length() - 1.0).abs() < 1.0e-3);
    assert!((huge.up.length() - 1.0).abs() < 1.0e-3);
    let far = spatial::evaluate(
        huge.frame(),
        Vec3::new(3.0e38, 0.0, 0.0),
        params,
        48_000,
    );
    assert_eq!(far.attenuation, 0.0);
    assert!(far.left.is_finite() && far.right.is_finite());

    let spread_zero = spatial::evaluate(
        listener.frame(),
        Vec3::new(5.0, 0.0, 0.0),
        SpatialParams {
            spread: 0.0,
            ..params
        },
        48_000,
    );
    assert!((spread_zero.left - spread_zero.right).abs() < 1.0e-6);
}

#[test]
fn limiter_bounds_sum_and_recovers_without_sticking() {
    let mut limiter = Limiter::new(48_000);
    let latency = limiter.latency_frames();
    assert!((48..=96).contains(&latency), "unexpected latency {latency}");
    for _ in 0..2_000 {
        let (left, right) = limiter.process_frame(2.0, -2.0);
        assert!(left.is_finite() && right.is_finite());
        assert!(left.abs() <= 1.0 && right.abs() <= 1.0);
    }
    let mut tail = 0.0f32;
    for _ in 0..20_000 {
        let (left, right) = limiter.process_frame(0.2, 0.2);
        assert!(left.is_finite() && right.is_finite());
        assert!(left.abs() <= 1.0 && right.abs() <= 1.0);
        tail = left;
    }
    assert!((tail - 0.2).abs() < 0.02, "limiter stuck at {tail}");
    let (left, right) = limiter.process_frame(f32::NAN, f32::INFINITY);
    assert!(left.is_finite() && right.is_finite());
}

#[test]
fn limiter_bounds_many_full_scale_voices() {
    let mut audio = Audio::new_offline(config(64, 1)).unwrap();
    let clip = constant_clip(48_000, 48_000, 1.0);
    let clip_id = audio.add_clip(clip).unwrap();
    for _ in 0..64 {
        audio.play(clip_id, play_params()).unwrap();
    }
    let buffer = render(&mut audio, 3_000);
    assert!(buffer.iter().all(|value| value.is_finite()));
    let peak = max_abs(&buffer);
    assert!(peak <= 1.0, "peak {peak} exceeded full scale");
    assert!(peak > 0.5, "limiter silenced too much: {peak}");
    audio.stop_all(None).unwrap();
    let tail = render(&mut audio, 20_000);
    assert!(last_frame_level(&tail).abs() < 0.01);
}

#[test]
fn envelope_start_stop_steal_and_pause_have_no_clicks() {
    let mut audio = Audio::new_offline(config(1, 4)).unwrap();
    let clip = constant_clip(48_000, 48_000, 0.6);
    let clip_id = audio.add_clip(clip).unwrap();
    let voice = audio.play(clip_id, play_params()).unwrap();
    let started = render(&mut audio, 2_000);
    let mut last = started.last().copied().unwrap_or(0.0);
    assert!(max_step(&started, 0.0) < 0.02);

    audio.stop(voice).unwrap();
    let stopped = render(&mut audio, 1_000);
    assert!(max_step(&stopped, last) < 0.02);
    last = stopped.last().copied().unwrap_or(last);

    let _ = last;
    let stolen = audio.play(clip_id, play_params()).unwrap();
    let running = render(&mut audio, 1_000);
    let before_steal = running.last().copied().unwrap_or(0.0);
    assert!(before_steal.is_finite());

    let replacement = audio.play(clip_id, play_params()).unwrap();
    let stolen_buffer = render(&mut audio, 2_000);
    assert!(max_step(&stolen_buffer, before_steal) < 0.02);
    assert!(matches!(
        audio.set_volume(stolen, 0.5),
        Err(Error::StaleVoice)
    ));
    assert!(audio.set_volume(replacement, 0.5).is_ok());

    let before_pause = stolen_buffer.last().copied().unwrap_or(0.0);
    audio.set_paused(true).unwrap();
    let paused = render(&mut audio, 1_000);
    assert!(max_step(&paused, before_pause) < 0.02);
    audio.set_paused(false).unwrap();
    let resumed = render(&mut audio, 1_000);
    assert!(max_step(&resumed, paused.last().copied().unwrap_or(0.0)) < 0.02);
}

#[test]
fn pause_freezes_and_resumes_positions_and_skips_preview() {
    let mut audio = Audio::new_offline(config(2, 2)).unwrap();
    let game_clip = constant_clip(48_000, 48_000, 0.5);
    let preview_clip = constant_clip(48_000, 48_000, 0.5);
    let game_id_clip = audio.add_clip(game_clip).unwrap();
    let preview_clip_id = audio.add_clip(preview_clip).unwrap();
    let mut game_params = play_params();
    game_params.volume = 0.5;
    let game = audio.play(game_id_clip, game_params).unwrap();
    let mut preview_params = play_params();
    preview_params.group = VoiceGroup::Preview;
    preview_params.bus = AudioBus::Ui;
    preview_params.volume = 0.2;
    audio.play(preview_clip_id, preview_params).unwrap();
    let running = render(&mut audio, 2_000);
    assert!((last_frame_level(&running) - 0.35).abs() < 0.02);

    audio.set_paused(true).unwrap();
    render(&mut audio, 500);
    let cursor_one = audio.cursor_of(game);
    let _ = render(&mut audio, 1_000);
    let cursor_two = audio.cursor_of(game);
    assert_eq!(cursor_one, cursor_two, "paused voice kept advancing");
    let paused = render(&mut audio, 5_000);
    assert!((last_frame_level(&paused) - 0.1).abs() < 0.02);
    let cursor_three = audio.cursor_of(game);
    assert_eq!(cursor_two, cursor_three);

    audio.set_paused(false).unwrap();
    let resumed = render(&mut audio, 2_000);
    assert!((last_frame_level(&resumed) - 0.35).abs() < 0.02);
    assert!(audio.cursor_of(game) > cursor_three);
}

#[test]
fn voice_priority_age_and_capacity() {
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let mut high = play_params();
    high.priority = 5;
    let a = audio.play(clip, play_params()).unwrap();
    let b = audio.play(clip, high).unwrap();
    let mut middle = play_params();
    middle.priority = 2;
    let c = audio.play(clip, middle).unwrap();
    assert!(matches!(audio.set_volume(a, 0.5), Err(Error::StaleVoice)));
    assert!(audio.set_volume(b, 0.5).is_ok());
    assert!(audio.set_volume(c, 0.5).is_ok());

    let mut equal = Audio::new_offline(config(2, 4)).unwrap();
    let clip2 = equal.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let first = equal.play(clip2, play_params()).unwrap();
    let second = equal.play(clip2, play_params()).unwrap();
    let third = equal.play(clip2, play_params()).unwrap();
    assert!(matches!(
        equal.set_volume(first, 0.5),
        Err(Error::StaleVoice)
    ));
    assert!(equal.set_volume(second, 0.5).is_ok());
    assert!(equal.set_volume(third, 0.5).is_ok());

    let mut single = Audio::new_offline(config(1, 2)).unwrap();
    let clip3 = single.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let mut important = play_params();
    important.priority = 5;
    let held = single.play(clip3, important).unwrap();
    assert!(matches!(
        single.play(clip3, play_params()),
        Err(Error::VoiceCapacity)
    ));
    assert!(single.set_volume(held, 0.5).is_ok());
}

#[test]
fn voice_steals_quietest_before_oldest() {
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let loud_clip = audio.add_clip(constant_clip(48_000, 4_800, 0.8)).unwrap();
    let quiet_clip = audio
        .add_clip(Clip::from_samples(1, 48_000, vec![0.02; 4_800], None).unwrap())
        .unwrap();
    let loud = audio.play(loud_clip, play_params()).unwrap();
    let quiet = audio.play(quiet_clip, play_params()).unwrap();
    let _ = render(&mut audio, 500);
    let new = audio.play(loud_clip, play_params()).unwrap();
    assert!(matches!(
        audio.set_volume(quiet, 0.5),
        Err(Error::StaleVoice)
    ));
    assert!(audio.set_volume(loud, 0.5).is_ok());
    assert!(audio.set_volume(new, 0.5).is_ok());
}

#[test]
fn voice_completion_emits_event_and_stales_handle() {
    let mut audio = Audio::new_offline(config(1, 2)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 64, 0.5)).unwrap();
    let voice = audio.play(clip, play_params()).unwrap();
    let _ = render(&mut audio, 200);
    audio.pump();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::VoiceStarted { voice }));
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    assert!(matches!(
        audio.set_volume(voice, 0.5),
        Err(Error::StaleVoice)
    ));
    assert!(matches!(audio.stop(voice), Err(Error::StaleVoice)));
}

#[test]
fn clip_unload_retires_and_reuses_slot() {
    let mut audio = Audio::new_offline(config(2, 1)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    audio.unload_clip(clip).unwrap();
    let _ = render(&mut audio, 4);
    audio.pump();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::ClipRetired { clip }));
    assert!(audio.add_clip(constant_clip(48_000, 4_800, 0.5)).is_ok());
    assert!(matches!(
        audio.play(clip, play_params()),
        Err(Error::StaleClip)
    ));

    let mut active = Audio::new_offline(config(2, 1)).unwrap();
    let clip = active.add_clip(constant_clip(48_000, 48_000, 0.5)).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = active.play(clip, params).unwrap();
    let _ = render(&mut active, 200);
    active.unload_clip(clip).unwrap();
    let _ = render(&mut active, 200);
    active.pump();
    assert!(
        !active
            .events()
            .iter()
            .any(|event| matches!(event, AudioEvent::ClipRetired { .. }))
    );
    active.stop(voice).unwrap();
    let _ = render(&mut active, 2_000);
    active.pump();
    assert!(active.events().iter().any(
        |event| matches!(event, AudioEvent::ClipRetired { clip: retired } if *retired == clip)
    ));
    assert!(active.add_clip(constant_clip(48_000, 4_800, 0.5)).is_ok());
}

#[test]
fn device_loss_restarts_loops_and_finishes_one_shots() {
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let loop_clip = audio.add_clip(constant_clip(48_000, 48_000, 0.5)).unwrap();
    let one_shot_clip = audio.add_clip(constant_clip(48_000, 48_000, 0.5)).unwrap();
    audio.set_bus_volume(AudioBus::Sfx, 0.5).unwrap();
    let mut loop_params = play_params();
    loop_params.loop_mode = LoopMode::Whole;
    let looping = audio.play(loop_clip, loop_params).unwrap();
    let one_shot = audio.play(one_shot_clip, play_params()).unwrap();
    let _ = render(&mut audio, 1_000);
    let cursor_before = audio.cursor_of(looping);
    assert!(cursor_before > 500u64 << 32);

    audio.simulate_output_loss();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::VoiceEnded { voice: one_shot }));
    assert!(!events.contains(&AudioEvent::VoiceEnded { voice: looping }));
    assert!(matches!(
        audio.set_volume(one_shot, 0.5),
        Err(Error::StaleVoice)
    ));
    assert!(audio.set_volume(looping, 0.6).is_ok());

    let _ = render(&mut audio, 500);
    let cursor_after = audio.cursor_of(looping);
    assert!(
        cursor_after >= cursor_before + (100u64 << 32),
        "loop restarted at {cursor_after}, snapshot was {cursor_before}"
    );
    let steady = render(&mut audio, 3_000);
    assert!((last_frame_level(&steady) - 0.15).abs() < 0.02);
}

#[test]
fn bus_volume_and_mute_are_applied_and_restored_after_loss() {
    let mut audio = Audio::new_offline(config(1, 2)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 48_000, 0.5)).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let _voice = audio.play(clip, params).unwrap();
    let base = render(&mut audio, 2_000);
    assert!((last_frame_level(&base) - 0.5).abs() < 0.02);
    audio.set_bus_volume(AudioBus::Sfx, 0.5).unwrap();
    let half = render(&mut audio, 2_000);
    assert!((last_frame_level(&half) - 0.25).abs() < 0.02);
    audio.set_bus_mute(AudioBus::Sfx, true).unwrap();
    let muted = render(&mut audio, 2_000);
    assert!(last_frame_level(&muted).abs() < 0.01);
    audio.set_bus_mute(AudioBus::Sfx, false).unwrap();
    let unmuted = render(&mut audio, 2_000);
    assert!((last_frame_level(&unmuted) - 0.25).abs() < 0.02);
}

#[test]
fn queue_overflow_is_counted_and_reported() {
    let mut audio = Audio::new_offline(config(1, 1)).unwrap();
    let mut full = false;
    for _ in 0..200 {
        match audio.set_bus_volume(AudioBus::Master, 0.5) {
            Ok(()) => {}
            Err(Error::QueueFull) => {
                full = true;
                break;
            }
            Err(other) => panic!("unexpected error {other}"),
        }
    }
    assert!(full, "command queue never overflowed");
    assert!(audio.stats().dropped_commands >= 1);
    let _ = render(&mut audio, 4);
    assert!(audio.set_bus_volume(AudioBus::Master, 0.5).is_ok());

    let metrics = Arc::new(Metrics::new());
    let (producer, _consumer) = RingBuffer::new(1);
    let mut events = EventBus::new(producer, Arc::clone(&metrics));
    let voice = VoiceId::new(0, 1);
    events.send(Event::VoiceEnded { voice });
    events.send(Event::VoiceEnded { voice });
    assert_eq!(metrics.snapshot().dropped_events, 1);
}

#[test]
fn silent_fallback_accepts_inert_playback() {
    let mut audio = Audio::new_silent(config(1, 1)).unwrap();
    assert_eq!(audio.status(), OutputStatus::Silent);
    let clip = audio.add_clip(constant_clip(48_000, 64, 0.5)).unwrap();
    let voice = audio.play(clip, play_params()).unwrap();
    assert!(voice.is_inert());
    assert!(audio.set_volume(voice, 0.5).is_ok());
    assert!(audio.stop(voice).is_ok());
    audio.set_bus_volume(AudioBus::Sfx, 0.5).unwrap();
    audio.unload_clip(clip).unwrap();
    assert!(matches!(
        audio.render_offline(&mut [0.0; 4]),
        Err(Error::NotOffline)
    ));
    assert!(
        audio
            .take_events()
            .contains(&AudioEvent::ClipRetired { clip })
    );
}

#[test]
fn non_finite_and_stale_inputs_are_rejected() {
    let mut audio = Audio::new_offline(config(1, 2)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let mut params = play_params();
    params.volume = f32::NAN;
    assert!(matches!(audio.play(clip, params), Err(Error::NonFinite)));
    let voice = audio.play(clip, play_params()).unwrap();
    assert!(matches!(
        audio.set_volume(voice, f32::INFINITY),
        Err(Error::NonFinite)
    ));
    assert!(matches!(
        audio.set_pitch(voice, f32::NAN),
        Err(Error::NonFinite)
    ));
    assert!(matches!(
        audio.set_position(voice, Vec3::new(f32::NAN, 0.0, 0.0)),
        Err(Error::NonFinite)
    ));
    assert!(matches!(
        audio.set_spatial(
            voice,
            SpatialParams {
                min_distance: f32::NAN,
                ..SpatialParams::default()
            }
        ),
        Err(Error::NonFinite)
    ));
    let listener = Listener {
        position: Vec3::new(f32::NAN, 0.0, 0.0),
        forward: Vec3::ZERO,
        up: Vec3::new(f32::NAN, 0.0, 0.0),
    };
    assert!(audio.set_listener(listener).is_ok());
    let output = render(&mut audio, 500);
    assert!(output.iter().all(|value| value.is_finite()));
    assert!(matches!(
        audio.render_offline(&mut [0.0; 3]),
        Err(Error::InvalidBuffer)
    ));
    assert!(matches!(
        Clip::from_samples(3, 48_000, vec![0.0; 3], None),
        Err(Error::Clip(_))
    ));
    assert!(matches!(
        Clip::from_samples(1, 100, vec![0.0; 4], None),
        Err(Error::Clip(_))
    ));
    let _ = Clip::from_samples(1, 48_000, vec![0.0; 4], Some(ClipLoop { start: 3, end: 1 }))
        .unwrap_err();
    assert!(matches!(
        Audio::new_offline(AudioConfig {
            max_voices: 0,
            ..AudioConfig::default()
        }),
        Err(Error::InvalidConfig(_))
    ));
}

#[test]
fn pitch_and_volume_are_clamped() {
    assert_eq!(MIN_PITCH, 0.25);
    assert_eq!(MAX_PITCH, 4.0);
    let mut audio = Audio::new_offline(config(1, 2)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let voice = audio.play(clip, play_params()).unwrap();
    audio.set_pitch(voice, 100.0).unwrap();
    audio.set_volume(voice, 100.0).unwrap();
    let output = render(&mut audio, 1_000);
    assert!(output.iter().all(|value| value.is_finite()));
    assert!(max_abs(&output) <= 1.0);
}

#[cfg(feature = "device")]
#[test]
fn cpal_24bit_sample_conversion() {
    use crate::convert::OutputSample;
    let i24 = <cpal::I24 as OutputSample>::from_stereo(1.0, 0.0, 2, 0);
    assert_eq!(i24.inner(), 8_388_607);
    let u24 = <cpal::U24 as OutputSample>::from_stereo(0.0, 0.0, 2, 0);
    assert_eq!(u24.inner(), 8_388_608);
    assert_eq!(<cpal::I24 as OutputSample>::silence().inner(), 0);
    assert_eq!(<cpal::U24 as OutputSample>::silence().inner(), 8_388_608);
}

#[test]
fn spatial_pan_through_mixer() {
    let mut audio = Audio::new_offline(config(1, 1)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 48_000, 0.5)).unwrap();
    let mut params = play_params();
    params.spatial = SpatialParams {
        enabled: true,
        min_distance: 100.0,
        max_distance: 200.0,
        rolloff: 1.0,
        spread: 1.0,
        low_pass: false,
    };
    params.position = Vec3::new(10.0, 0.0, 0.0);
    audio.play(clip, params).unwrap();
    let buffer = render(&mut audio, 2_000);
    let last = &buffer[buffer.len() - 2..];
    assert!(last[1] > 0.4, "right channel {}", last[1]);
    assert!(last[0].abs() < 0.02, "left channel {}", last[0]);
}

#[test]
fn output_conversion_handles_all_formats_and_channels() {
    use crate::convert::{OutputSample, write_frame};

    let mut f32_frame = [0.0f32; 2];
    write_frame(&mut f32_frame, 0.5, -0.25, 2);
    assert_eq!(f32_frame, [0.5, -0.25]);

    let mut mono = [0.0f32; 1];
    write_frame(&mut mono, 1.0, 0.0, 1);
    assert!((mono[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1.0e-6);

    let mut surround = [0.0f32; 6];
    write_frame(&mut surround, 0.25, -0.5, 6);
    assert_eq!(surround, [0.25, -0.5, 0.0, 0.0, 0.0, 0.0]);
    assert_eq!(crate::convert::stereo_channel(0.25, -0.5, 2, 2), 0.0);

    let mut clamped = [0.0f32; 2];
    write_frame(&mut clamped, 5.0, f32::NAN, 2);
    assert_eq!(clamped, [1.0, 0.0]);
    assert_eq!(<i8 as OutputSample>::from_stereo(2.0, 0.0, 2, 0), i8::MAX);
    assert_eq!(<u8 as OutputSample>::from_stereo(-2.0, 0.0, 2, 0), 0);

    macro_rules! check_full_scale {
        ($ty:ty, $max:expr, $min:expr) => {{
            let mut frame = [<$ty>::default(); 2];
            write_frame(&mut frame, 1.0, 1.0, 2);
            assert_eq!(frame, [$max, $max]);
            write_frame(&mut frame, -1.0, -1.0, 2);
            assert_eq!(frame, [$min, $min]);
        }};
    }
    check_full_scale!(i8, i8::MAX, i8::MIN);
    check_full_scale!(i16, i16::MAX, i16::MIN);
    check_full_scale!(i32, i32::MAX, i32::MIN);
    check_full_scale!(i64, i64::MAX, i64::MIN);
    check_full_scale!(u8, u8::MAX, 0);
    check_full_scale!(u16, u16::MAX, 0);
    check_full_scale!(u32, u32::MAX, 0);
    check_full_scale!(u64, u64::MAX, 0);
    check_full_scale!(f32, 1.0, -1.0);
    check_full_scale!(f64, 1.0, -1.0);

    let mut u16_frame = [0u16; 2];
    write_frame(&mut u16_frame, 0.0, 0.0, 2);
    assert_eq!(u16_frame, [32_768, 32_768]);
    assert_eq!(<i8 as OutputSample>::silence(), 0);
    assert_eq!(<u8 as OutputSample>::silence(), 128);
    assert_eq!(<u16 as OutputSample>::silence(), 32_768);
    assert_eq!(<u32 as OutputSample>::silence(), 2_147_483_648);
    assert_eq!(<u64 as OutputSample>::silence(), 1u64 << 63);
    assert_eq!(<f32 as OutputSample>::silence(), 0.0);
    assert_eq!(
        <u8 as OutputSample>::silence(),
        <u8 as OutputSample>::from_stereo(0.0, 0.0, 2, 0)
    );
    assert_eq!(
        <u16 as OutputSample>::silence(),
        <u16 as OutputSample>::from_stereo(0.0, 0.0, 2, 0)
    );
    assert_eq!(
        <u32 as OutputSample>::silence(),
        <u32 as OutputSample>::from_stereo(0.0, 0.0, 2, 0)
    );
    assert_eq!(
        <u64 as OutputSample>::silence(),
        <u64 as OutputSample>::from_stereo(0.0, 0.0, 2, 0)
    );
    assert!(crate::convert::to_i24_value(1.0) == 8_388_607);
    assert!(crate::convert::to_i24_value(-1.0) == -8_388_608);
    assert!(crate::convert::to_u24_value(1.0) == 16_777_215);
    assert!(crate::convert::to_u24_value(0.0) == 8_388_608);
}

#[test]
fn biquad_clamps_parameters_and_flushes_denormals() {
    let mut filter = StereoBiquad::new();
    filter.set_lowpass(48_000.0, f32::NAN, f32::NAN);
    let (left, right) = filter.process(1.0, -1.0);
    assert!(left.is_finite() && right.is_finite());
    filter.set_lowpass(48_000.0, 1_000.0, 1000.0);
    let first = filter.process(1.0, 1.0);
    assert!(first.0.is_finite() && first.1.is_finite());
    let mut last = first;
    for _ in 0..50_000 {
        last = filter.process(0.0, 0.0);
    }
    assert_eq!(last, (0.0, 0.0));
}

#[test]
fn clip_from_sound_round_trips() {
    let sound = asset::SndClip {
        channels: 2,
        sample_rate: 44_100,
        frames: 3,
        loop_start: Some(1),
        loop_end: Some(3),
        pcm: vec![0, 16384, -16384, 32767, 1000, -1000],
    };
    let clip = Clip::from_snd(&sound).unwrap();
    assert_eq!(clip.channels(), 2);
    assert_eq!(clip.sample_rate(), 44_100);
    assert_eq!(clip.frames(), 3);
    assert_eq!(clip.loop_region(), Some(ClipLoop { start: 1, end: 3 }));
    assert_eq!(clip.samples().len(), 6);
    assert!((clip.samples()[0]).abs() < 1.0e-6);
    assert!((clip.samples()[1] - 0.5).abs() < 1.0e-4);
}

#[test]
fn stream_loops_whole_clip_seamlessly_and_keeps_stereo() {
    let mono = vec![16_384i16; 1_200];
    let path = write_snd("loop-mono", 1, 48_000, &mono, None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let _voice = audio.play(clip, params).unwrap();
    let buffer = render(&mut audio, 4_000);
    for frame in 600..3_900 {
        let left = buffer[frame * 2];
        assert!(
            (left - 0.5).abs() < 0.02,
            "loop gap at frame {frame}: {left}"
        );
    }
    let _ = fs::remove_file(&path);

    let mut stereo = Vec::with_capacity(2_400);
    for _ in 0..1_200 {
        stereo.push(16_384i16);
        stereo.push(-16_384i16);
    }
    let path = write_snd("stereo", 2, 48_000, &stereo, None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let _voice = audio.play(clip, params).unwrap();
    let buffer = render(&mut audio, 1_500);
    let last = &buffer[buffer.len() - 2..];
    assert!((last[0] - 0.5).abs() < 0.02, "left {}", last[0]);
    assert!((last[1] + 0.5).abs() < 0.02, "right {}", last[1]);
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_seek_and_marker_loop() {
    let mut samples = vec![6_554i16; 2_500];
    for sample in &mut samples[1_000..2_000] {
        *sample = 26_214;
    }
    for sample in &mut samples[2_000..] {
        *sample = 13_107;
    }
    let path = write_snd("markers", 1, 48_000, &samples, Some((1_000, 2_000)));
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Markers;
    let voice = audio.play(clip, params).unwrap();
    let buffer = render(&mut audio, 1_500);
    for frame in 400..900 {
        let value = buffer[frame * 2];
        assert!((value - 0.2).abs() < 0.03, "intro frame {frame}: {value}");
    }
    for frame in 1_200..1_450 {
        let value = buffer[frame * 2];
        assert!((value - 0.8).abs() < 0.03, "loop frame {frame}: {value}");
    }

    audio.seek(voice, 1_500).unwrap();
    let buffer = render(&mut audio, 1_200);
    for frame in 200..1_100 {
        let value = buffer[frame * 2];
        assert!((value - 0.8).abs() < 0.03, "seek in loop: {value}");
    }

    audio.seek(voice, 500).unwrap();
    let buffer = render(&mut audio, 1_200);
    for frame in 150..420 {
        let value = buffer[frame * 2];
        assert!(
            (value - 0.2).abs() < 0.03,
            "seek intro frame {frame}: {value}"
        );
    }
    for frame in 750..1_000 {
        let value = buffer[frame * 2];
        assert!(
            (value - 0.8).abs() < 0.03,
            "seek loop frame {frame}: {value}"
        );
    }
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_keeps_playing_after_loop_mode_changes() {
    let path = write_snd("mode-change", 1, 48_000, &vec![16_384i16; 900], None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let voice = audio.play(clip, play_params()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    audio.set_loop_mode(voice, LoopMode::Whole).unwrap();
    let buffer = render(&mut audio, 2_500);
    audio.pump();
    let events = audio.take_events();
    assert!(
        !events.iter().any(
            |event| matches!(event, AudioEvent::VoiceEnded { voice: ended } if *ended == voice)
        )
    );
    let last = &buffer[buffer.len() - 2..];
    assert!((last[0] - 0.5).abs() < 0.03);
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_missing_file_reports_error_and_invalidates_clip() {
    let samples = vec![16_384i16; 48_000];
    let path = write_snd("vanish", 1, 48_000, &samples, None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = audio.play(clip, params).unwrap();
    let first = render(&mut audio, 1_000);
    assert!(last_frame_level(&first) > 0.4);
    fs::remove_file(&path).unwrap();
    let _tail = render(&mut audio, 40_000);
    audio.pump();
    let events = audio.take_events();
    assert!(events.iter().any(
        |event| matches!(event, AudioEvent::StreamError { clip: failed, voice: failed_voice }
            if *failed == clip && *failed_voice == voice)
    ));
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    assert!(matches!(
        audio.play(clip, play_params()),
        Err(Error::ClipFailed(_))
    ));
    assert!(audio.take_status_message().is_some());
}

#[test]
fn stream_rejects_truncated_and_replaced_files() {
    let path = write_snd("truncated", 1, 4_000, &vec![0i16; 400], None);
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() - 2]).unwrap();
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    assert!(matches!(audio.add_stream(&path), Err(Error::Asset(_))));

    let path = write_snd("replaced", 1, 48_000, &vec![16_384i16; 4_000], None);
    let clip = audio.add_stream(&path).unwrap();
    let replacement = write_snd("replacement", 1, 48_000, &vec![8_192i16; 1_000], None);
    fs::copy(&replacement, &path).unwrap();
    let _ = fs::remove_file(&replacement);
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = audio.play(clip, params).unwrap();
    let _ = render(&mut audio, 500);
    audio.pump();
    let events = audio.take_events();
    assert!(events.iter().any(
        |event| matches!(event, AudioEvent::StreamError { clip: failed, .. } if *failed == clip)
    ));
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_slots_are_limited_and_reused_after_stop() {
    let path = write_snd("slots", 1, 48_000, &vec![16_384i16; 2_400], None);
    let mut audio = Audio::new_offline(stream_config(2, 4, 1)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = audio.play(clip, params).unwrap();
    let _ = render(&mut audio, 200);
    assert!(matches!(
        audio.play(clip, params),
        Err(Error::StreamCapacity)
    ));
    audio.stop(voice).unwrap();
    let _ = render(&mut audio, 500);
    audio.pump();
    let voice = audio.play(clip, params).unwrap();
    let _ = render(&mut audio, 500);
    audio.stop(voice).unwrap();
    let _ = render(&mut audio, 500);
    audio.pump();
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_recovers_after_device_loss_and_restarts_from_snapshot() {
    let path = write_snd("recover", 1, 48_000, &vec![16_384i16; 48_000], None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = audio.play(clip, params).unwrap();
    let _ = render(&mut audio, 2_000);
    let before = audio.source_frame_of(voice);
    assert!(before > 100);
    audio.simulate_output_loss();
    let events = audio.take_events();
    assert!(
        !events.iter().any(
            |event| matches!(event, AudioEvent::VoiceEnded { voice: ended } if *ended == voice)
        )
    );
    assert!(audio.set_volume(voice, 0.5).is_ok());
    let steady = render(&mut audio, 3_000);
    let after = audio.source_frame_of(voice);
    assert!(
        after > before + 1_000,
        "stream restarted at {after}, snapshot was {before}"
    );
    assert!((last_frame_level(&steady) - 0.25).abs() < 0.03);
    audio.pump();
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_one_shot_ends_on_device_loss() {
    let path = write_snd("oneshot", 1, 48_000, &vec![16_384i16; 48_000], None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let voice = audio.play(clip, play_params()).unwrap();
    let _ = render(&mut audio, 1_000);
    audio.simulate_output_loss();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    assert!(matches!(
        audio.set_volume(voice, 0.5),
        Err(Error::StaleVoice)
    ));
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_invalid_config_is_rejected() {
    assert!(matches!(
        Audio::new_offline(AudioConfig {
            max_streams: 0,
            ..AudioConfig::default()
        }),
        Err(Error::InvalidConfig(_))
    ));
}

#[test]
fn stream_refills_ring_buffers_beyond_capacity() {
    let path = write_snd("long", 1, 48_000, &vec![16_384i16; 60_000], None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let voice = audio.play(clip, play_params()).unwrap();
    let first = render(&mut audio, 50_000);
    assert!(first.iter().all(|value| value.is_finite()));
    assert!((last_frame_level(&first) - 0.5).abs() < 0.03);
    audio.pump();
    let events = audio.take_events();
    assert!(
        !events.iter().any(
            |event| matches!(event, AudioEvent::VoiceEnded { voice: ended } if *ended == voice)
        )
    );
    let _ = render(&mut audio, 20_000);
    audio.pump();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    assert!(matches!(
        audio.set_volume(voice, 0.5),
        Err(Error::StaleVoice)
    ));
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_replacement_with_same_header_is_detected() {
    let path = write_snd("same-header", 1, 48_000, &vec![16_384i16; 4_000], None);
    let mut audio = Audio::new_offline(config(2, 4)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let replacement = write_snd("same-header-new", 1, 48_000, &vec![8_192i16; 4_000], None);
    fs::copy(&replacement, &path).unwrap();
    let _ = fs::remove_file(&replacement);
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = audio.play(clip, params).unwrap();
    let _ = render(&mut audio, 500);
    audio.pump();
    let events = audio.take_events();
    assert!(events.iter().any(
        |event| matches!(event, AudioEvent::StreamError { clip: failed, .. } if *failed == clip)
    ));
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_unload_queue_full_keeps_clip_usable() {
    let path = write_snd("unload-full", 1, 48_000, &vec![16_384i16; 48_000], None);
    let mut audio = Audio::new_offline(config(1, 1)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = audio.play(clip, params).unwrap();
    let _ = render(&mut audio, 200);
    let mut full = false;
    for _ in 0..200 {
        match audio.set_bus_volume(AudioBus::Master, 0.5) {
            Ok(()) => {}
            Err(Error::QueueFull) => {
                full = true;
                break;
            }
            Err(other) => panic!("unexpected error {other}"),
        }
    }
    assert!(full, "command queue never overflowed");
    assert!(matches!(audio.unload_clip(clip), Err(Error::QueueFull)));
    let _ = render(&mut audio, 4);
    assert!(audio.set_volume(voice, 0.5).is_ok());
    assert!(
        !audio
            .events()
            .iter()
            .any(|event| matches!(event, AudioEvent::ClipRetired { .. }))
    );
    audio.unload_clip(clip).unwrap();
    let _ = render(&mut audio, 2_000);
    audio.pump();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    assert!(events.contains(&AudioEvent::ClipRetired { clip }));
    let _ = fs::remove_file(&path);
}

#[test]
fn retired_clip_slot_is_reclaimed_without_manual_pump() {
    let mut audio = Audio::new_offline(config(1, 1)).unwrap();
    let clip = audio
        .add_clip(constant_clip(48_000, 4_800, 0.5))
        .unwrap();
    audio.unload_clip(clip).unwrap();
    let _ = render(&mut audio, 4);
    let replacement = audio
        .add_clip(constant_clip(48_000, 4_800, 0.5))
        .unwrap();
    assert_ne!(replacement, clip);
    assert!(matches!(
        audio.play(clip, play_params()),
        Err(Error::StaleClip)
    ));
}

#[test]
fn stream_high_resample_step_stays_playable() {
    let path = write_snd(
        "high-step",
        1,
        384_000,
        &vec![16_384i16; 60_000],
        None,
    );
    // Output at 1 kHz with 384 kHz source and pitch 4 advances 1536 source frames per output
    // sample, far more than the 256-frame mixer window.
    let mut config = stream_config(1, 2, 1);
    config.sample_rate = 1_000;
    let mut audio = Audio::new_offline(config).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.pitch = MAX_PITCH;
    params.loop_mode = LoopMode::Whole;
    audio.play(clip, params).unwrap();
    let buffer = render(&mut audio, 64);
    let last = &buffer[buffer.len() - 2..];
    assert!(
        last[0].abs() > 0.2,
        "high-ratio stream fell silent: {last:?}"
    );
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_unload_stops_voice_and_retires_clip() {
    let path = write_snd("unload", 1, 48_000, &vec![16_384i16; 48_000], None);
    let mut audio = Audio::new_offline(config(2, 1)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut params = play_params();
    params.loop_mode = LoopMode::Whole;
    let voice = audio.play(clip, params).unwrap();
    let _ = render(&mut audio, 500);
    audio.unload_clip(clip).unwrap();
    let _ = render(&mut audio, 2_000);
    audio.pump();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::VoiceEnded { voice }));
    assert!(events.contains(&AudioEvent::ClipRetired { clip }));
    let replacement = write_snd(
        "unload-replacement",
        1,
        48_000,
        &vec![8_192i16; 1_000],
        None,
    );
    assert!(audio.add_stream(&replacement).is_ok());
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(&replacement);
}

#[test]
fn stolen_voice_reports_ended_and_frees_its_stream_slot() {
    let path = write_snd("steal-event", 1, 48_000, &vec![16_384i16; 4_800], None);
    let mut audio = Audio::new_offline(stream_config(1, 2, 1)).unwrap();
    let resident = audio.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let stream = audio.add_stream(&path).unwrap();
    let mut looped = play_params();
    looped.loop_mode = LoopMode::Whole;
    let stolen = audio.play(stream, looped).unwrap();
    let _ = render(&mut audio, 200);

    let replacement = audio.play(resident, play_params()).unwrap();
    let events = audio.take_events();
    assert!(
        events.contains(&AudioEvent::VoiceEnded { voice: stolen }),
        "stealing must report the old voice as ended: {events:?}"
    );
    assert!(matches!(
        audio.set_volume(stolen, 0.5),
        Err(Error::StaleVoice)
    ));

    let _ = render(&mut audio, 1_000);
    audio.pump();
    let later = audio.take_events();
    assert!(
        !later.contains(&AudioEvent::VoiceEnded { voice: stolen }),
        "the ended event must not be emitted twice: {later:?}"
    );
    assert!(audio.set_volume(replacement, 0.5).is_ok());
    let again = audio.play(stream, looped).unwrap();
    assert!(audio.set_volume(again, 0.5).is_ok());
    let _ = fs::remove_file(&path);
}

#[test]
fn stream_unload_queue_full_is_atomic_for_every_voice() {
    let path = write_snd("unload-atomic", 1, 48_000, &vec![16_384i16; 48_000], None);
    let mut audio = Audio::new_offline(stream_config(2, 2, 2)).unwrap();
    let clip = audio.add_stream(&path).unwrap();
    let mut looped = play_params();
    looped.loop_mode = LoopMode::Whole;
    let first = audio.play(clip, looped).unwrap();
    let second = audio.play(clip, looped).unwrap();
    let _ = render(&mut audio, 200);
    audio.take_events();

    let capacity = 2 + 64;
    for index in 0..capacity - 1 {
        audio
            .set_bus_volume(AudioBus::Master, 0.5)
            .unwrap_or_else(|err| panic!("command {index} must fit: {err}"));
    }
    assert!(matches!(audio.unload_clip(clip), Err(Error::QueueFull)));

    let _ = render(&mut audio, 1_000);
    audio.pump();
    let events = audio.take_events();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AudioEvent::VoiceEnded { .. })),
        "a failed unload must not stop any voice: {events:?}"
    );
    assert!(audio.set_volume(first, 0.4).is_ok());
    assert!(audio.set_volume(second, 0.4).is_ok());

    audio.unload_clip(clip).unwrap();
    let _ = render(&mut audio, 2_000);
    audio.pump();
    let events = audio.take_events();
    assert!(events.contains(&AudioEvent::VoiceEnded { voice: first }));
    assert!(events.contains(&AudioEvent::VoiceEnded { voice: second }));
    assert!(events.contains(&AudioEvent::ClipRetired { clip }));
    let _ = fs::remove_file(&path);
}

#[test]
fn stats_report_voice_stream_counts_and_mix_time() {
    let path = write_snd("stats", 1, 48_000, &vec![16_384i16; 4_800], None);
    let mut audio = Audio::new_offline(stream_config(2, 4, 1)).unwrap();
    assert_eq!(audio.stats().active_voices, 0);
    let resident = audio.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let stream = audio.add_stream(&path).unwrap();
    audio.play(resident, play_params()).unwrap();
    let _ = render(&mut audio, 300);
    let stats = audio.stats();
    assert_eq!(stats.active_voices, 1);
    assert_eq!(stats.active_streams, 0);
    assert!(stats.last_mix_ms > 0.0);
    assert!(stats.max_mix_ms >= stats.last_mix_ms);

    let mut looped = play_params();
    looped.loop_mode = LoopMode::Whole;
    audio.play(stream, looped).unwrap();
    let _ = render(&mut audio, 300);
    let stats = audio.stats();
    assert_eq!(stats.active_voices, 2);
    assert_eq!(stats.active_streams, 1);

    audio.stop_all(None).unwrap();
    let _ = render(&mut audio, 3_000);
    audio.pump();
    let stats = audio.stats();
    assert_eq!(stats.active_voices, 0);
    assert_eq!(stats.active_streams, 0);
    let _ = fs::remove_file(&path);
}

#[test]
fn stress_command_flood_keeps_voice_events_and_latest_handle_consistent() {
    let mut audio = Audio::new_offline(config(1, 2)).unwrap();
    let clip = audio.add_clip(constant_clip(48_000, 4_800, 0.5)).unwrap();
    let mut latest = None;
    let mut accepted = 0;
    for _ in 0..500 {
        match audio.play(clip, play_params()) {
            Ok(voice) => {
                latest = Some(voice);
                accepted += 1;
            }
            Err(Error::QueueFull) => break,
            Err(other) => panic!("unexpected error {other}"),
        }
    }
    assert!(accepted > 0);
    let _ = render(&mut audio, 4);
    audio.pump();
    assert_eq!(audio.stats().dropped_events, 0);
    assert!(audio.set_volume(latest.expect("a voice started"), 0.5).is_ok());
    let _ = render(&mut audio, 1_000);
    audio.pump();
    assert!(audio.stats().dropped_events == 0);
    assert_eq!(audio.stats().active_voices, 1);
    audio.stop_all(None).unwrap();
    let _ = render(&mut audio, 1_000);
    audio.pump();
    assert_eq!(audio.stats().active_voices, 0);
}

#[test]
fn stress_full_voice_pool_and_streams_stays_bounded() {
    let mut samples = Vec::with_capacity(8_000 * 2);
    for index in 0..8_000 {
        let value = if index % 2 == 0 { 12_000 } else { -12_000 };
        samples.push(value);
        samples.push(-value / 2);
    }
    let path = write_snd("stress", 2, 48_000, &samples, None);
    let mut audio = Audio::new_offline(AudioConfig {
        max_voices: 64,
        max_clips: 8,
        max_streams: 4,
        sample_rate: 48_000,
    })
    .unwrap();
    let resident = audio
        .add_clip(Clip::from_samples(2, 48_000, vec![0.25; 48_000 * 2], None).unwrap())
        .unwrap();
    let stream = audio.add_stream(&path).unwrap();
    let mut looped = play_params();
    looped.loop_mode = LoopMode::Whole;
    for _ in 0..4 {
        audio.play(stream, looped).unwrap();
    }
    for index in 0..60 {
        let mut params = play_params();
        params.volume = 0.05;
        params.pitch = 0.5 + index as f32 * 0.05;
        params.spatial.enabled = true;
        params.spatial.max_distance = 100.0;
        params.position = Vec3::new(index as f32, 0.0, -2.0);
        audio.play(resident, params).unwrap();
    }
    let buffer = render(&mut audio, 4_800);
    assert!(buffer.iter().all(|value| value.is_finite()));
    assert!(max_abs(&buffer) <= 1.0);
    let stats = audio.stats();
    assert_eq!(stats.active_voices, 64);
    assert_eq!(stats.active_streams, 4);
    assert!(stats.last_mix_ms > 0.0);
    assert!(stats.max_mix_ms >= stats.last_mix_ms);

    audio.stop_all(None).unwrap();
    let _ = render(&mut audio, 3_000);
    audio.pump();
    let stats = audio.stats();
    assert_eq!(stats.active_voices, 0);
    assert_eq!(stats.active_streams, 0);
    let _ = fs::remove_file(&path);
}
