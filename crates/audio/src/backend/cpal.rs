use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig, SupportedStreamConfig};

use crate::AudioConfig;
use crate::Error;
use crate::convert::{OutputSample, to_i24_value, to_u24_value, write_frame};
use crate::mixer::Mixer;
use crate::stats::Metrics;
use crate::transport::{AudioThread, Endpoints, VoiceShared, split_queues};

pub(crate) struct OutputInfo {
    pub latency_frames: usize,
}

pub(crate) struct DeviceBackend {
    _stream: Option<cpal::Stream>,
    lost: Arc<AtomicBool>,
}

impl DeviceBackend {
    pub(crate) fn take_lost(&self) -> bool {
        self.lost.swap(false, Ordering::AcqRel)
    }
}

impl OutputSample for cpal::I24 {
    fn silence() -> Self {
        cpal::I24::new_unchecked(0)
    }

    fn from_stereo(left: f32, right: f32, channels: u16, channel: u16) -> Self {
        let value = crate::convert::stereo_channel(left, right, channels, channel);
        cpal::I24::new_unchecked(to_i24_value(value))
    }
}

impl OutputSample for cpal::U24 {
    fn silence() -> Self {
        cpal::U24::new_unchecked(1 << 23)
    }

    fn from_stereo(left: f32, right: f32, channels: u16, channel: u16) -> Self {
        let value = crate::convert::stereo_channel(left, right, channels, channel);
        cpal::U24::new_unchecked(to_u24_value(value) as i32)
    }
}

fn is_device_loss(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::StreamInvalidated
            | cpal::ErrorKind::HostUnavailable
    )
}

fn format_score(format: SampleFormat) -> i32 {
    match format {
        SampleFormat::F32 => 8,
        SampleFormat::F64 => 7,
        SampleFormat::I32 => 6,
        SampleFormat::I24 => 5,
        SampleFormat::I16 => 4,
        SampleFormat::I8 => 3,
        SampleFormat::U32 => 2,
        SampleFormat::U24 => 1,
        SampleFormat::U16 => 1,
        SampleFormat::U8 => 1,
        SampleFormat::I64 | SampleFormat::U64 => 0,
        _ => -1,
    }
}

fn score_config(config: &SupportedStreamConfig) -> i32 {
    let channels = config.channels();
    let channel_score = if channels == 2 {
        4
    } else if channels > 2 {
        3
    } else if channels == 1 {
        2
    } else {
        0
    };
    channel_score * 100 + format_score(config.sample_format())
}

fn select_config(
    device: &cpal::Device,
    preferred_rate: u32,
) -> Result<SupportedStreamConfig, Error> {
    let mut best: Option<(i32, SupportedStreamConfig)> = None;
    if let Ok(ranges) = device.supported_output_configs() {
        for range in ranges {
            if range.sample_format().is_dsd() {
                continue;
            }
            let Some(config) = range.try_with_sample_rate(preferred_rate) else {
                continue;
            };
            let score = score_config(&config);
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
            {
                best = Some((score, config));
            }
        }
    }
    if let Some((_, config)) = best {
        return Ok(config);
    }
    if let Ok(default) = device.default_output_config()
        && !default.sample_format().is_dsd()
    {
        return Ok(default);
    }
    if let Ok(ranges) = device.supported_output_configs() {
        for range in ranges {
            if range.sample_format().is_dsd() {
                continue;
            }
            if let Some(config) = range.try_with_standard_sample_rate() {
                return Ok(config);
            }
            return Ok(range.with_max_sample_rate());
        }
    }
    Err(Error::Device(
        "no supported non-DSD output configuration".to_string(),
    ))
}

fn build_stream<T>(
    device: &cpal::Device,
    stream_config: &StreamConfig,
    channels: u16,
    mut thread: AudioThread,
    lost: Arc<AtomicBool>,
) -> Result<cpal::Stream, Error>
where
    T: cpal::SizedSample + OutputSample + Send + 'static,
{
    let error_lost = Arc::clone(&lost);
    let data_callback = move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
        if channels == 0 {
            return;
        }
        let frame_len = channels as usize;
        let frames = data.len() / frame_len;
        thread.prepare_block();
        for frame_index in 0..frames {
            let (left, right) = thread.next_frame();
            let start = frame_index.saturating_mul(frame_len);
            let end = start.saturating_add(frame_len);
            let Some(frame) = data.get_mut(start..end) else {
                break;
            };
            write_frame(frame, left, right, channels);
        }
        let used = frames.saturating_mul(frame_len);
        if let Some(rest) = data.get_mut(used..) {
            for sample in rest {
                *sample = T::silence();
            }
        }
        thread.finish_block();
    };
    let error_callback = move |error: cpal::Error| {
        if is_device_loss(error.kind()) {
            error_lost.store(true, Ordering::Release);
        }
    };
    let stream = device
        .build_output_stream::<T, _, _>(stream_config.clone(), data_callback, error_callback, None)
        .map_err(|error| Error::Device(error.to_string()))?;
    stream
        .play()
        .map_err(|error| Error::Device(error.to_string()))?;
    Ok(stream)
}

pub(crate) fn open_output(
    config: &AudioConfig,
    shared: Arc<VoiceShared>,
    metrics: Arc<Metrics>,
) -> Result<(DeviceBackend, Endpoints, OutputInfo), Error> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| Error::Device("no default output device".to_string()))?;
    let supported = select_config(&device, config.sample_rate)?;
    let sample_format = supported.sample_format();
    let channels = supported.channels();
    let sample_rate = supported.sample_rate();
    let stream_config = supported.config();
    let (endpoints, mut thread_ends) = split_queues(config);
    let mixer_config = AudioConfig {
        sample_rate,
        ..config.clone()
    };
    let streams = std::mem::take(&mut thread_ends.streams);
    let mixer = Mixer::new(&mixer_config, shared, streams);
    let thread = AudioThread::new(mixer, thread_ends, Arc::clone(&metrics));
    let latency_frames = thread.latency_frames();
    let lost = Arc::new(AtomicBool::new(false));
    let stream = match sample_format {
        SampleFormat::I8 => {
            build_stream::<i8>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::I16 => {
            build_stream::<i16>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::I24 => {
            build_stream::<cpal::I24>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::I32 => {
            build_stream::<i32>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::I64 => {
            build_stream::<i64>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::U8 => {
            build_stream::<u8>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::U16 => {
            build_stream::<u16>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::U24 => {
            build_stream::<cpal::U24>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::U32 => {
            build_stream::<u32>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::U64 => {
            build_stream::<u64>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::F32 => {
            build_stream::<f32>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        SampleFormat::F64 => {
            build_stream::<f64>(&device, &stream_config, channels, thread, Arc::clone(&lost))?
        }
        other => {
            return Err(Error::Device(format!(
                "unsupported output sample format {other}"
            )));
        }
    };
    let info = OutputInfo { latency_frames };
    Ok((
        DeviceBackend {
            _stream: Some(stream),
            lost,
        },
        endpoints,
        info,
    ))
}
