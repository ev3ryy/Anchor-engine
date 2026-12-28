use std::fs::File;
use std::path::Path;

use lewton::inside_ogg::OggStreamReader;
use lewton::samples::InterleavedSamples;

use crate::Error;

use super::{
    Format, Limits, Sink, audio_error, check_frames, sanitize, validate_format,
};

pub(crate) fn decode(
    path: &Path,
    limits: &Limits,
    sink: &mut dyn Sink,
) -> Result<(Format, u64), Error> {
    let file = File::open(path)
        .map_err(|err| audio_error(format!("ogg {}: {err}", path.display())))?;
    let mut reader = OggStreamReader::new(file)
        .map_err(|err| audio_error(format!("ogg {}: {err}", path.display())))?;
    let channels = u16::from(reader.ident_hdr.audio_channels);
    let sample_rate = reader.ident_hdr.audio_sample_rate;
    validate_format(limits, channels, sample_rate)?;
    let format = Format {
        channels,
        sample_rate,
    };
    sink.begin(format)?;
    let channels_usize = usize::from(channels);
    let mut frames: u64 = 0;
    loop {
        let packet: Option<InterleavedSamples<f32>> = reader
            .read_dec_packet_generic()
            .map_err(|err| audio_error(format!("ogg {}: {err}", path.display())))?;
        let Some(mut packet) = packet else {
            break;
        };
        if packet.channel_count != channels_usize {
            return Err(audio_error("ogg stream changed channel count"));
        }
        if packet.samples.len() % channels_usize != 0 {
            return Err(audio_error("ogg packet is not frame aligned"));
        }
        let packet_frames = (packet.samples.len() / channels_usize) as u64;
        frames = frames
            .checked_add(packet_frames)
            .ok_or_else(|| audio_error("ogg frame count overflow"))?;
        check_frames(limits, sample_rate, frames)?;
        for sample in &mut packet.samples {
            *sample = sanitize(*sample);
        }
        sink.samples(&packet.samples)?;
        if sink.done() {
            break;
        }
    }
    Ok((format, frames))
}
