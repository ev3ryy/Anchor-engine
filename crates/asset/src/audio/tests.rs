use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use scene::AssetId;

use crate::pak::Pak;
use crate::{Entry, Error, Kind, write_pak};

use super::{
    AudioImportSettings, CookedAudio, DEFAULT_LIMITS, Limits, MAX_FRAMES, MAX_SAMPLE_RATE,
    MIN_SAMPLE_RATE, PeakSink, SndClip, ensure_cooked, ensure_import_settings,
    format_import_settings, load_snd, parse_import_settings, parse_snd, prepare_audio,
    read_import_settings, write_import_settings,
};

const GUID: &str = "12345678-1234-4234-8234-123456789abc";
const OGG_BEEP: &[u8] = include_bytes!("testdata/beep.ogg");
const EXTENSIBLE_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("engine-audio-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn cleanup(root: &Path) {
    let _ = fs::remove_dir_all(root);
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn wrap_wav(fmt: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    push_u32(&mut out, 0);
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    push_u32(&mut out, fmt.len() as u32);
    out.extend_from_slice(fmt);
    if fmt.len() % 2 == 1 {
        out.push(0);
    }
    out.extend_from_slice(b"data");
    push_u32(&mut out, data.len() as u32);
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    out
}

fn standard_fmt(rate: u32, channels: u16, bits: u16, tag: u16) -> Vec<u8> {
    let align = channels * (bits / 8);
    let mut fmt = Vec::new();
    push_u16(&mut fmt, tag);
    push_u16(&mut fmt, channels);
    push_u32(&mut fmt, rate);
    push_u32(&mut fmt, rate * u32::from(align));
    push_u16(&mut fmt, align);
    push_u16(&mut fmt, bits);
    fmt
}

fn wav(rate: u32, channels: u16, bits: u16, tag: u16, data: &[u8]) -> Vec<u8> {
    wrap_wav(&standard_fmt(rate, channels, bits, tag), data)
}

fn extensible_fmt(
    rate: u32,
    channels: u16,
    bits: u16,
    valid_bits: u16,
    subformat_tag: u32,
) -> Vec<u8> {
    let align = channels * (bits / 8);
    let mut fmt = Vec::new();
    push_u16(&mut fmt, 0xFFFE);
    push_u16(&mut fmt, channels);
    push_u32(&mut fmt, rate);
    push_u32(&mut fmt, rate * u32::from(align));
    push_u16(&mut fmt, align);
    push_u16(&mut fmt, bits);
    push_u16(&mut fmt, 22);
    push_u16(&mut fmt, valid_bits);
    push_u32(&mut fmt, 4);
    push_u32(&mut fmt, subformat_tag);
    fmt.extend_from_slice(&EXTENSIBLE_TAIL);
    fmt
}

fn pcm16(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn pcm24(samples: &[i32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 3);
    for sample in samples {
        let bytes = sample.to_le_bytes();
        out.extend_from_slice(&bytes[..3]);
    }
    out
}

fn pcm32(samples: &[i32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn float32(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn settings(guid: &str) -> AudioImportSettings {
    AudioImportSettings {
        guid: guid.to_string(),
        normalize: false,
        loop_start: None,
        loop_end: None,
    }
}

fn cook_source(
    root: &Path,
    name: &str,
    bytes: &[u8],
    settings: &AudioImportSettings,
) -> Result<CookedAudio, Error> {
    let source = root.join(name);
    fs::write(&source, bytes).unwrap();
    write_import_settings(&source, settings)?;
    ensure_cooked(&source)
}

fn patch_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn patch_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn close(actual: i16, expected: f32) -> bool {
    (f32::from(actual) - expected).abs() <= 1.5
}

fn snd_bytes(channels: u16, rate: u32, loop_range: (u32, u32), pcm: &[i16]) -> Vec<u8> {
    let frames = (pcm.len() / usize::from(channels)) as u32;
    let data_size = (pcm.len() * 2) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"SND1");
    push_u32(&mut out, 1);
    push_u32(&mut out, u32::from(channels));
    push_u32(&mut out, rate);
    push_u32(&mut out, frames);
    push_u32(&mut out, data_size);
    push_u32(&mut out, loop_range.0);
    push_u32(&mut out, loop_range.1);
    for sample in pcm {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

#[test]
fn prepare_creates_a_stable_guid_cooks_and_packs_audio() {
    let root = temp_root("prepare");
    let source = root.join("hit.wav");
    let samples = [0i16, 16384, -16384, 32767, -32768, 8192, -8192, 0];
    fs::write(&source, wav(8000, 2, 16, 1, &pcm16(&samples))).unwrap();

    let first = prepare_audio(&source).expect("first cook");
    assert!(first.rebuilt);
    assert_eq!(
        first.snd,
        root.join("cooked")
            .join(format!("{}.snd", first.id.canonical()))
    );
    let saved = read_import_settings(&source).unwrap().expect("sidecar");
    assert_eq!(first.id, AssetId::parse(&saved.guid).unwrap());

    let cooked_bytes = fs::read(&first.snd).unwrap();
    let clip = parse_snd(&cooked_bytes).unwrap();
    assert_eq!(clip.channels, 2);
    assert_eq!(clip.sample_rate, 8000);
    assert_eq!(clip.frames, 4);
    assert_eq!(clip.loop_start, None);
    assert_eq!(clip.loop_end, None);
    assert_eq!(clip.pcm.len(), 8);
    let expected = [
        0.0, 16384.0, -16384.0, 32767.0, -32768.0, 8192.0, -8192.0, 0.0,
    ];
    for (actual, expected) in clip.pcm.iter().zip(expected) {
        assert!(close(*actual, expected), "{actual} vs {expected}");
    }

    let second = prepare_audio(&source).expect("cached cook");
    assert!(!second.rebuilt);
    assert_eq!(second.id, first.id);
    assert_eq!(
        read_import_settings(&source).unwrap().unwrap().guid,
        saved.guid
    );

    let packed = write_pak(&[Entry {
        id: first.id,
        kind: Kind::Audio,
        bytes: &cooked_bytes,
    }])
    .unwrap();
    let pak = Pak::parse(packed.as_slice()).unwrap();
    let (kind, payload) = pak.get(first.id).unwrap();
    assert_eq!(kind, Kind::Audio);
    assert_eq!(payload, cooked_bytes.as_slice());
    assert_eq!(parse_snd(payload).unwrap(), clip);
    cleanup(&root);
}

#[test]
fn wav_decodes_every_supported_sample_format() {
    let root = temp_root("formats");
    let mut index = 0;
    let mut check = |bytes: Vec<u8>, expected: &[f32]| {
        index += 1;
        let name = format!("format{index}.wav");
        let cooked = cook_source(&root, &name, &bytes, &settings(GUID)).expect(&name);
        let clip = load_snd(&cooked.snd).expect(&name);
        assert_eq!(clip.pcm.len(), expected.len(), "{name}");
        for (actual, expected) in clip.pcm.iter().zip(expected) {
            assert!(close(*actual, *expected), "{name}: {actual} vs {expected}");
        }
    };

    check(
        wav(8000, 1, 8, 1, &[128, 255, 0]),
        &[0.0, 32512.0, -32768.0],
    );
    check(
        wav(8000, 1, 16, 1, &pcm16(&[16384, -16384, 0])),
        &[16384.0, -16384.0, 0.0],
    );
    check(
        wav(8000, 1, 24, 1, &pcm24(&[0x7F_FFFF, 0, -0x80_0000])),
        &[32767.0, 0.0, -32768.0],
    );
    check(
        wav(8000, 1, 32, 1, &pcm32(&[1 << 30, -(1 << 30), 0])),
        &[16384.0, -16384.0, 0.0],
    );
    check(
        wav(
            8000,
            1,
            32,
            3,
            &float32(&[0.25, -0.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
        ),
        &[8192.0, -16384.0, 0.0, 0.0, 0.0],
    );
    check(
        wrap_wav(
            &extensible_fmt(8000, 1, 16, 16, 1),
            &pcm16(&[16384, -16384]),
        ),
        &[16384.0, -16384.0],
    );
    check(
        wrap_wav(&extensible_fmt(8000, 1, 32, 32, 3), &float32(&[0.5, -0.5])),
        &[16384.0, -16384.0],
    );
    cleanup(&root);
}

#[test]
fn float_wav_clamps_peaks_and_dithers_without_wrapping() {
    let root = temp_root("dither");
    let mut samples = vec![2.0f32, -2.0];
    samples.extend(std::iter::repeat_n(0.5f32, 1024));
    let cooked = cook_source(
        &root,
        "clamp.wav",
        &wav(8000, 1, 32, 3, &float32(&samples)),
        &settings(GUID),
    )
    .expect("cook");
    let clip = load_snd(&cooked.snd).unwrap();
    assert!(clip.pcm[0] >= 32766, "positive clamp: {}", clip.pcm[0]);
    assert!(clip.pcm[1] <= -32767, "negative clamp: {}", clip.pcm[1]);
    let tail = &clip.pcm[2..];
    assert!(tail.iter().all(|value| (16382..=16385).contains(value)));
    let distinct = tail
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        distinct.len() >= 2,
        "TPDF dither should spread a constant half-LSB level: {distinct:?}"
    );
    cleanup(&root);
}

#[test]
fn normalize_sidecar_scales_the_peak_to_full_scale() {
    let root = temp_root("normalize");
    let mut sidecar = settings(GUID);
    sidecar.normalize = true;
    let cooked = cook_source(
        &root,
        "quiet.wav",
        &wav(8000, 1, 32, 3, &float32(&[0.25, -0.5, 0.125, -0.25])),
        &sidecar,
    )
    .expect("normalized cook");
    let clip = load_snd(&cooked.snd).unwrap();
    let expected = [16384.0, -32768.0, 8192.0, -16384.0];
    for (actual, expected) in clip.pcm.iter().zip(expected) {
        assert!(close(*actual, expected), "{actual} vs {expected}");
    }
    cleanup(&root);
}

#[test]
fn normalize_handles_a_subnormal_peak() {
    let root = temp_root("normalize-subnormal");
    let mut sidecar = settings(GUID);
    sidecar.normalize = true;
    let sample = f32::from_bits(1);
    let cooked = cook_source(
        &root,
        "tiny.wav",
        &wav(8000, 1, 32, 3, &float32(&[sample, 0.0])),
        &sidecar,
    )
    .expect("normalized subnormal cook");
    let clip = load_snd(&cooked.snd).unwrap();
    assert!(
        clip.pcm.iter().any(|value| value.abs() > 30_000),
        "normalized subnormal stayed quiet: {:?}",
        clip.pcm
    );
    cleanup(&root);
}

#[test]
fn loop_markers_are_resolved_stored_and_validated() {
    let root = temp_root("loops");
    let data = pcm16(&vec![1000i16; 100]);
    let mut sidecar = settings(GUID);
    sidecar.loop_start = Some(10);
    let cooked =
        cook_source(&root, "loop.wav", &wav(8000, 1, 16, 1, &data), &sidecar).expect("loop cook");
    let clip = load_snd(&cooked.snd).unwrap();
    assert_eq!(clip.loop_start, Some(10));
    assert_eq!(clip.loop_end, Some(100));

    let mut open_end = settings(GUID);
    open_end.loop_end = Some(50);
    let cooked = cook_source(
        &root,
        "open_end.wav",
        &wav(8000, 1, 16, 1, &data),
        &open_end,
    )
    .expect("open end cook");
    let clip = load_snd(&cooked.snd).unwrap();
    assert_eq!(clip.loop_start, Some(0));
    assert_eq!(clip.loop_end, Some(50));

    for (start, end) in [
        (Some(50), Some(50)),
        (Some(60), Some(40)),
        (Some(0), Some(101)),
    ] {
        let mut bad = settings(GUID);
        bad.loop_start = start;
        bad.loop_end = end;
        let result = cook_source(
            &root,
            &format!("bad_{}_{}.wav", start.unwrap_or(999), end.unwrap_or(999)),
            &wav(8000, 1, 16, 1, &data),
            &bad,
        );
        assert!(matches!(result, Err(Error::Audio(_))), "{start:?}..{end:?}");
    }
    cleanup(&root);
}

#[test]
fn malformed_wav_files_are_rejected_without_panicking() {
    let root = temp_root("bad-wav");
    let valid = wav(8000, 1, 16, 1, &pcm16(&[0, 100, -100]));
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    let mut push = |name: &str, bytes: Vec<u8>| cases.push((name.to_string(), bytes));

    push("empty", Vec::new());
    push("short_header", b"RIFF".to_vec());
    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    push("bad_magic", bad_magic);
    let mut bad_wave = valid.clone();
    bad_wave[8] = b'X';
    push("bad_wave", bad_wave);
    let mut riff_mismatch = valid.clone();
    patch_u32(&mut riff_mismatch, 4, (valid.len() - 8 + 1) as u32);
    push("riff_mismatch", riff_mismatch);
    let mut truncated = valid.clone();
    truncated.pop();
    push("truncated", truncated);
    let mut data_past_end = valid.clone();
    patch_u32(&mut data_past_end, 40, 1000);
    push("data_past_end", data_past_end);
    let mut no_fmt = valid.clone();
    no_fmt[12..16].copy_from_slice(b"list");
    push("no_fmt", no_fmt);
    let mut no_data = valid.clone();
    no_data[36..40].copy_from_slice(b"list");
    push("no_data", no_data);
    let mut bad_tag = valid.clone();
    patch_u16(&mut bad_tag, 20, 2);
    push("bad_tag", bad_tag);
    let mut bad_bits = valid.clone();
    patch_u16(&mut bad_bits, 34, 12);
    push("bad_bits", bad_bits);
    let mut bad_float_bits = valid.clone();
    patch_u16(&mut bad_float_bits, 20, 3);
    patch_u16(&mut bad_float_bits, 34, 64);
    push("bad_float_bits", bad_float_bits);
    let mut zero_channels = valid.clone();
    patch_u16(&mut zero_channels, 22, 0);
    push("zero_channels", zero_channels);
    let mut three_channels = valid.clone();
    patch_u16(&mut three_channels, 22, 3);
    push("three_channels", three_channels);
    let mut zero_rate = valid.clone();
    patch_u32(&mut zero_rate, 24, 0);
    push("zero_rate", zero_rate);
    let mut high_rate = valid.clone();
    patch_u32(&mut high_rate, 24, MAX_SAMPLE_RATE + 1);
    push("high_rate", high_rate);
    let mut bad_byte_rate = valid.clone();
    patch_u32(&mut bad_byte_rate, 28, 12345);
    push("bad_byte_rate", bad_byte_rate);
    let mut bad_align = valid.clone();
    patch_u16(&mut bad_align, 32, 4);
    push("bad_align", bad_align);
    push("unaligned_data", wav(8000, 1, 16, 1, &[0u8; 3]));
    push("short_extensible", wav(8000, 1, 16, 0xFFFE, &pcm16(&[0])));
    let mut bad_guid_fmt = extensible_fmt(8000, 1, 16, 16, 1);
    bad_guid_fmt[27] ^= 0xff;
    push("bad_extensible_guid", wrap_wav(&bad_guid_fmt, &pcm16(&[0])));
    push(
        "zero_valid_bits",
        wrap_wav(&extensible_fmt(8000, 1, 16, 0, 1), &pcm16(&[0])),
    );
    push(
        "supported_but_too_long",
        wav(1000, 1, 16, 1, &pcm16(&vec![0i16; 900_001])),
    );
    let mut too_many_chunks = wav(8000, 1, 16, 1, &pcm16(&[0]));
    for _ in 0..5_000 {
        too_many_chunks.extend_from_slice(b"JUNK");
        push_u32(&mut too_many_chunks, 0);
    }
    let riff_size = (too_many_chunks.len() - 8) as u32;
    patch_u32(&mut too_many_chunks, 4, riff_size);
    push("too_many_chunks", too_many_chunks);

    for (name, bytes) in cases {
        let result = cook_source(&root, &format!("{name}.wav"), &bytes, &settings(GUID));
        match result {
            Err(Error::Audio(message)) => {
                assert!(!message.is_empty(), "{name}");
            }
            Err(other) => panic!("{name}: expected audio error, got {other:?}"),
            Ok(_) => panic!("{name}: malformed wav was accepted"),
        }
    }
    if let Ok(entries) = fs::read_dir(root.join("cooked")) {
        assert_eq!(entries.count(), 0, "failed cooks must leave no output");
    }
    assert!(
        !root.join("cooked").exists()
            || fs::read_dir(root.join("cooked")).unwrap().next().is_none()
    );
    cleanup(&root);
}

#[test]
fn sidecars_validate_guid_and_unknown_fields() {
    assert!(
        read_import_settings(Path::new("missing.wav"))
            .unwrap()
            .is_none()
    );

    let root = temp_root("sidecar-limit");
    let source = root.join("huge.wav");
    fs::write(&source, b"").unwrap();
    let mut text = format!(r#"(guid: "{GUID}")"#);
    text.push_str(&" ".repeat(super::MAX_SIDECAR_BYTES as usize + 1));
    fs::write(super::import_path(&source), text).unwrap();
    assert!(matches!(
        read_import_settings(&source),
        Err(Error::Audio(_))
    ));
    cleanup(&root);

    let parsed = parse_import_settings(&format!(r#"(guid: "{GUID}")"#)).unwrap();
    assert_eq!(parsed, settings(GUID));
    let text = format_import_settings(&parsed).unwrap();
    assert_eq!(parse_import_settings(&text).unwrap(), parsed);
    let unknown = parse_import_settings(&format!(
        r#"(guid: "{GUID}", normalize: false, mystery: 1)"#
    ));
    assert!(matches!(unknown, Err(Error::Audio(_))));
    let bad_syntax = parse_import_settings("(guid:");
    assert!(matches!(bad_syntax, Err(Error::Audio(_))));

    let root = temp_root("sidecar");
    let source = root.join("x.wav");
    fs::write(&source, wav(8000, 1, 16, 1, &pcm16(&[0]))).unwrap();
    assert!(read_import_settings(&source).unwrap().is_none());
    write_import_settings(&source, &settings("not-a-guid")).unwrap();
    let result = ensure_cooked(&source);
    assert!(matches!(result, Err(Error::Guid(_))));
    assert!(!root.join("cooked").exists());

    fs::write(source.with_file_name("x.wav.import.ron"), "(guid: \"\"").unwrap();
    let result = ensure_cooked(&source);
    assert!(matches!(result, Err(Error::Audio(_))));
    cleanup(&root);
}

#[test]
fn ensure_import_settings_creates_only_a_missing_sidecar() {
    let root = temp_root("ensure-sidecar");
    let source = root.join("music.ogg");
    fs::write(&source, b"ogg").unwrap();
    assert!(read_import_settings(&source).unwrap().is_none());

    let created = ensure_import_settings(&source).expect("missing sidecar is created");
    assert!(AssetId::parse(&created.guid).is_some());
    assert_eq!(
        read_import_settings(&source).unwrap(),
        Some(created.clone())
    );
    assert_eq!(ensure_import_settings(&source).unwrap(), created);

    let customized = AudioImportSettings {
        guid: GUID.to_string(),
        normalize: true,
        loop_start: Some(4),
        loop_end: Some(64),
    };
    write_import_settings(&source, &customized).unwrap();
    assert_eq!(ensure_import_settings(&source).unwrap(), customized);
    assert_eq!(read_import_settings(&source).unwrap(), Some(customized));

    let broken = "(guid:";
    fs::write(super::import_path(&source), broken).unwrap();
    assert!(matches!(
        ensure_import_settings(&source),
        Err(Error::Audio(_))
    ));
    assert_eq!(
        fs::read_to_string(super::import_path(&source)).unwrap(),
        broken
    );

    let unsupported = root.join("clip.mp3");
    fs::write(&unsupported, b"mp3").unwrap();
    assert!(matches!(
        ensure_import_settings(&unsupported),
        Err(Error::Audio(_))
    ));
    assert!(!super::import_path(&unsupported).exists());
    cleanup(&root);
}

#[test]
fn rebuild_tracks_revision_and_inputs_and_replaces_atomically() {
    let root = temp_root("rebuild");
    let source = root.join("tone.wav");
    let bytes = wav(8000, 1, 32, 3, &float32(&[0.5, -0.5]));
    fs::write(&source, &bytes).unwrap();
    write_import_settings(&source, &settings(GUID)).unwrap();

    let first = ensure_cooked(&source).unwrap();
    assert!(first.rebuilt);
    let stem = first.id.canonical();
    let cooked_dir = root.join("cooked");
    let revision = cooked_dir.join(format!("{stem}.rev"));
    assert_eq!(fs::read_to_string(&revision).unwrap(), super::COOK_REVISION);
    let original = fs::read(&first.snd).unwrap();

    assert!(!ensure_cooked(&source).unwrap().rebuilt);

    fs::write(&revision, "old-revision").unwrap();
    let rebuilt = ensure_cooked(&source).unwrap();
    assert!(rebuilt.rebuilt);
    assert_eq!(fs::read(&rebuilt.snd).unwrap(), original);
    assert_eq!(fs::read_to_string(&revision).unwrap(), super::COOK_REVISION);

    std::thread::sleep(Duration::from_millis(30));
    let mut normalized = settings(GUID);
    normalized.normalize = true;
    write_import_settings(&source, &normalized).unwrap();
    let rebuilt = ensure_cooked(&source).unwrap();
    assert!(rebuilt.rebuilt);
    let normalized_bytes = fs::read(&rebuilt.snd).unwrap();
    assert_ne!(normalized_bytes, original);
    assert_eq!(load_snd(&rebuilt.snd).unwrap().frames, 2);

    let names = fs::read_dir(&cooked_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.iter().any(|name| name.ends_with(".snd")));
    assert!(names.iter().any(|name| name.ends_with(".rev")));
    assert!(
        names
            .iter()
            .all(|name| !name.ends_with(".tmp") && !name.ends_with(".bak"))
    );
    cleanup(&root);
}

#[test]
fn snd1_parser_accepts_valid_clips_and_rejects_corrupt_blobs() {
    let valid = snd_bytes(2, 48000, (0, 1), &[100, -100, 200, -200]);
    let clip = parse_snd(&valid).expect("valid snd");
    assert_eq!(
        clip,
        SndClip {
            channels: 2,
            sample_rate: 48000,
            frames: 2,
            loop_start: Some(0),
            loop_end: Some(1),
            pcm: vec![100, -100, 200, -200],
        }
    );

    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    let mut push = |name: &str, bytes: Vec<u8>| cases.push((name.to_string(), bytes));
    push("empty", Vec::new());
    push("header_only", valid[..16].to_vec());
    let mut bad_magic = valid.clone();
    bad_magic[0] ^= 0xff;
    push("magic", bad_magic);
    let mut version = valid.clone();
    patch_u32(&mut version, 4, 2);
    push("version", version);
    for channels in [0u32, 3, u32::MAX] {
        let mut bad = valid.clone();
        patch_u32(&mut bad, 8, channels);
        push(&format!("channels_{channels}"), bad);
    }
    for rate in [0u32, 999, MAX_SAMPLE_RATE + 1] {
        let mut bad = valid.clone();
        patch_u32(&mut bad, 12, rate);
        push(&format!("rate_{rate}"), bad);
    }
    let mut too_many_frames = valid.clone();
    patch_u32(&mut too_many_frames, 16, MAX_FRAMES + 1);
    patch_u32(&mut too_many_frames, 20, 0);
    push("frames_limit", too_many_frames);
    let mut too_long = valid.clone();
    patch_u32(&mut too_long, 12, MIN_SAMPLE_RATE);
    patch_u32(&mut too_long, 16, 1_000_000);
    patch_u32(&mut too_long, 20, 1_000_000 * 4);
    push("duration_limit", too_long);
    let mut overflow_frames = valid.clone();
    patch_u32(&mut overflow_frames, 16, 0x7fff_ffff);
    patch_u32(&mut overflow_frames, 20, 0);
    push("frames_overflow", overflow_frames);
    let mut bad_size = valid.clone();
    patch_u32(&mut bad_size, 20, 6);
    push("data_size", bad_size);
    let mut truncated = valid.clone();
    truncated.pop();
    push("truncated", truncated);
    let mut trailing = valid.clone();
    trailing.push(0);
    push("trailing", trailing);
    let mut bad_loop = valid.clone();
    patch_u32(&mut bad_loop, 24, 1);
    patch_u32(&mut bad_loop, 28, 1);
    push("loop_start_ge_end", bad_loop);
    let mut loop_past_end = valid.clone();
    patch_u32(&mut loop_past_end, 24, 0);
    patch_u32(&mut loop_past_end, 28, 3);
    push("loop_past_end", loop_past_end);
    let mut one_loop_sentinel = valid.clone();
    patch_u32(&mut one_loop_sentinel, 28, super::snd::NO_LOOP);
    push("half_loop_sentinel", one_loop_sentinel);

    for (name, bytes) in cases {
        let result = parse_snd(&bytes);
        match result {
            Err(Error::Audio(message)) => assert!(!message.is_empty(), "{name}"),
            other => panic!("{name}: expected audio error, got {other:?}"),
        }
    }
    let err = parse_snd(b"nope").unwrap_err();
    assert!(err.to_string().starts_with("audio: "), "{err}");
    assert!(matches!(
        load_snd(Path::new("missing.snd")),
        Err(Error::Audio(_))
    ));

    let root = temp_root("snd-load");
    let truncated = root.join("truncated.snd");
    fs::write(&truncated, &valid[..valid.len() - 2]).unwrap();
    assert!(matches!(load_snd(&truncated), Err(Error::Audio(_))));
    cleanup(&root);
}

#[test]
fn ogg_streaming_cook_decodes_the_fixture() {
    let root = temp_root("ogg");
    let source = root.join("beep.ogg");
    fs::write(&source, OGG_BEEP).unwrap();
    let cooked = prepare_audio(&source).expect("ogg cook");
    assert!(cooked.rebuilt);
    let clip = load_snd(&cooked.snd).unwrap();
    assert_eq!(clip.channels, 1);
    assert_eq!(clip.sample_rate, 8000);
    assert_eq!(clip.frames, 1792);
    assert_eq!(clip.loop_start, None);
    assert_eq!(clip.loop_end, None);
    let peak = clip
        .pcm
        .iter()
        .map(|sample| sample.unsigned_abs())
        .max()
        .unwrap();
    assert!(peak > 8000, "fixture sine peak too quiet: {peak}");
    cleanup(&root);
}

#[test]
fn ogg_and_wav_reject_bombs_and_malformed_streams() {
    let root = temp_root("bombs");

    let ogg = root.join("beep.ogg");
    fs::write(&ogg, OGG_BEEP).unwrap();
    let tiny = Limits {
        max_channels: 2,
        min_sample_rate: 1_000,
        max_sample_rate: 384_000,
        max_frames: 2,
        max_duration_seconds: 900,
    };
    let mut sink = PeakSink::default();
    let result = super::ogg::decode(&ogg, &tiny, &mut sink);
    match result {
        Err(Error::Audio(message)) => assert!(message.contains("exceeds limit"), "{message}"),
        other => panic!("ogg limit: {other:?}"),
    }

    let header_only = root.join("short.ogg");
    fs::write(&header_only, &OGG_BEEP[..40]).unwrap();
    let result = super::ogg::decode(&header_only, &DEFAULT_LIMITS, &mut sink);
    assert!(matches!(result, Err(Error::Audio(_))));

    let garbage = root.join("garbage.ogg");
    fs::write(&garbage, b"not an ogg stream at all").unwrap();
    let result = super::ogg::decode(&garbage, &DEFAULT_LIMITS, &mut sink);
    assert!(matches!(result, Err(Error::Audio(_))));

    let wav_path = root.join("long.wav");
    let wav_bytes = wav(8000, 1, 16, 1, &pcm16(&[1000; 4]));
    fs::write(&wav_path, &wav_bytes).unwrap();
    let result = super::wav::decode(&wav_path, &tiny, &mut sink);
    match result {
        Err(Error::Audio(message)) => assert!(message.contains("exceeds limit"), "{message}"),
        other => panic!("wav limit: {other:?}"),
    }

    let unsupported = root.join("clip.mp3");
    fs::write(&unsupported, b"ID3").unwrap();
    assert!(matches!(prepare_audio(&unsupported), Err(Error::Audio(_))));
    assert!(!super::import_path(&unsupported).exists());
    cleanup(&root);
}

#[test]
fn waveform_caps_decoded_frames_and_metadata_reads_the_cooked_header() {
    let root = temp_root("waveform");
    let source = root.join("tone.wav");
    fs::write(&source, wav(8_000, 1, 16, 1, &pcm16(&[16_384; 160]))).unwrap();
    prepare_audio(&source).expect("cook");

    let meta = super::metadata(&source).expect("metadata");
    assert_eq!(meta.channels, 1);
    assert_eq!(meta.sample_rate, 8_000);
    assert_eq!(meta.frames, 160);
    assert!((meta.duration_seconds() - 0.02).abs() < 1.0e-6);

    let full = super::waveform(&source, 16, 1_000).expect("waveform");
    assert_eq!(full.peaks.len(), 16);
    assert_eq!(full.decoded_frames, 160);
    assert!(!full.truncated);
    assert!(full.peaks.iter().all(|peak| *peak > 0.4 && *peak <= 1.0));

    let capped = super::waveform(&source, 16, 32).expect("capped waveform");
    assert_eq!(capped.peaks.len(), 16);
    assert_eq!(capped.decoded_frames, 32);
    assert!(capped.truncated);
    assert!(capped.peaks.iter().all(|peak| *peak > 0.4 && *peak <= 1.0));
    assert!(matches!(
        super::waveform(&source, super::MAX_WAVEFORM_BUCKETS + 1, 1_000),
        Err(Error::Audio(_))
    ));
    cleanup(&root);
}

#[test]
fn waveform_reports_a_broken_source_without_panicking() {
    let root = temp_root("waveform-broken");
    let source = root.join("broken.ogg");
    fs::write(&source, b"not an ogg").unwrap();
    assert!(matches!(
        super::waveform(&source, 8, 1_000),
        Err(Error::Audio(_))
    ));
    assert!(matches!(
        super::waveform(&source, 0, 1_000),
        Err(Error::Audio(_))
    ));
    cleanup(&root);
}
