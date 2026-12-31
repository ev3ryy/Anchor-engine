use animation::{
    BakeDocument, ClipDocument, EventDocument, InterpolationDocument, Looping, Rig, RigDocument,
    RootMotionMode, RotationChannelDocument, TrackDocument, VectorChannelDocument,
    VectorKeyDocument, decode_anm, decode_rig, format_clip_document, format_rig_document,
    parse_clip_document, parse_rig_document,
};

const ITERATIONS: usize = 12_000;
const ASCII_ALPHABET: &[u8] =
    b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_()[]{}:,\"' .-+\n\t";

fn xorshift(state: &mut u32) -> u32 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 17;
    value ^= value << 5;
    *state = value;
    value
}

fn random_byte(state: &mut u32, ascii_only: bool) -> u8 {
    if ascii_only {
        ASCII_ALPHABET[(xorshift(state) as usize) % ASCII_ALPHABET.len()]
    } else {
        (xorshift(state) % 256) as u8
    }
}

fn mutate(base: &[u8], state: &mut u32, out: &mut Vec<u8>, ascii_only: bool) {
    out.clear();
    out.extend_from_slice(base);
    let operations = 1 + (xorshift(state) % 8) as usize;
    for _ in 0..operations {
        match xorshift(state) % 11 {
            0 | 1 => {
                if !out.is_empty() {
                    let index = (xorshift(state) as usize) % out.len();
                    let bit = 1u8 << (xorshift(state) % 8);
                    out[index] ^= bit;
                    if ascii_only && !out[index].is_ascii() {
                        out[index] = b'?';
                    }
                }
            }
            2 => {
                if !out.is_empty() {
                    let index = (xorshift(state) as usize) % out.len();
                    out[index] = random_byte(state, ascii_only);
                }
            }
            3 => {
                let index = if out.is_empty() {
                    0
                } else {
                    (xorshift(state) as usize) % (out.len() + 1)
                };
                out.insert(index, random_byte(state, ascii_only));
            }
            4 => {
                if out.len() > 1 {
                    let index = (xorshift(state) as usize) % out.len();
                    out.remove(index);
                }
            }
            5 => {
                if !out.is_empty() {
                    let length = (xorshift(state) as usize) % out.len();
                    out.truncate(length);
                }
            }
            6 => {
                if out.len() >= 4 {
                    let slots = out.len() / 4;
                    let slot = (xorshift(state) as usize) % slots;
                    let value = match xorshift(state) % 8 {
                        0 => 0,
                        1 => 1,
                        2 => u32::MAX,
                        3 => 0xFFFF,
                        4 => 0x7FFF_FFFF,
                        5 => base.len() as u32,
                        6 => u32::MAX - 1,
                        _ => xorshift(state),
                    };
                    out[slot * 4..slot * 4 + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
            7 => {
                let repeats = 1 + (xorshift(state) % 32) as usize;
                let byte = random_byte(state, ascii_only);
                let index = if out.is_empty() {
                    0
                } else {
                    (xorshift(state) as usize) % (out.len() + 1)
                };
                out.splice(index..index, std::iter::repeat_n(byte, repeats));
            }
            8 => {
                out.clear();
                let length = (xorshift(state) as usize) % (base.len().max(1) * 2 + 1);
                for _ in 0..length {
                    out.push(random_byte(state, ascii_only));
                }
            }
            9 => {
                if let Some(other) = base.get(..base.len() / 2) {
                    let index = if out.is_empty() {
                        0
                    } else {
                        (xorshift(state) as usize) % (out.len() + 1)
                    };
                    out.splice(index..index, other.iter().copied());
                }
            }
            _ => {
                if !out.is_empty() {
                    let index = (xorshift(state) as usize) % out.len();
                    out.copy_within(index..index + 1, index);
                    out[index] = random_byte(state, ascii_only);
                }
            }
        }
        if out.len() > base.len() * 6 + 256 {
            out.truncate(base.len() * 6 + 256);
        }
    }
}

fn extreme_patches(base: &[u8]) {
    let extremes = [0u32, 1, 0xFFFF, 0x7FFF_FFFF, u32::MAX, base.len() as u32];
    let aligned_len = base.len() / 4 * 4;
    let mut patched = base.to_vec();
    for offset in (0..aligned_len).step_by(4) {
        let original = &base[offset..offset + 4];
        for value in extremes {
            patched[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            let _ = decode_rig(&patched);
            let _ = decode_anm(&patched);
        }
        patched[offset..offset + 4].copy_from_slice(original);
    }
}

fn fuzz_binary_rig(base: &[u8]) {
    let mut state = 0x1234_5678u32;
    let mut buffer = Vec::new();
    for cut in 0..=base.len() {
        let _ = decode_rig(&base[..cut]);
    }
    extreme_patches(base);
    for _ in 0..ITERATIONS {
        mutate(base, &mut state, &mut buffer, false);
        if let Ok(rig) = decode_rig(&buffer) {
            let _ = rig.encode();
        }
    }
}

fn fuzz_binary_clip(base: &[u8]) {
    let mut state = 0xA5A5_5A5Au32;
    let mut buffer = Vec::new();
    for cut in 0..=base.len() {
        let _ = decode_anm(&base[..cut]);
    }
    extreme_patches(base);
    for _ in 0..ITERATIONS {
        mutate(base, &mut state, &mut buffer, false);
        if let Ok(clip) = decode_anm(&buffer) {
            let _ = clip.encode();
        }
    }
}

fn fuzz_rig_document(base: &str) {
    let mut state = 0xDEAD_BEEFu32;
    let mut buffer = Vec::new();
    let base_bytes = base.as_bytes();
    for cut in 0..=base_bytes.len() {
        let _ = parse_rig_document(&base[..cut]);
    }
    for _ in 0..ITERATIONS {
        mutate(base_bytes, &mut state, &mut buffer, true);
        if let Ok(text) = std::str::from_utf8(&buffer) {
            if let Ok(document) = parse_rig_document(text) {
                let _ = document.to_rig();
                let _ = format_rig_document(&document);
            }
        }
    }
}

fn fixture_rig_document() -> RigDocument {
    RigDocument {
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111".to_string(),
        name: "hero".to_string(),
        joints: vec![
            animation::JointDocument {
                name: "root".to_string(),
                parent: None,
                translation: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            animation::JointDocument {
                name: "hips".to_string(),
                parent: Some("root".to_string()),
                translation: [0.0, 1.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
        ],
    }
}

fn fuzz_clip_document(base: &str, rig: &Rig) {
    let mut state = 0x0BAD_F00Du32;
    let mut buffer = Vec::new();
    let base_bytes = base.as_bytes();
    for cut in 0..=base_bytes.len() {
        let _ = parse_clip_document(&base[..cut]);
    }
    for _ in 0..ITERATIONS {
        mutate(base_bytes, &mut state, &mut buffer, true);
        if let Ok(text) = std::str::from_utf8(&buffer) {
            if let Ok(document) = parse_clip_document(text) {
                let _ = document.cook(rig);
                let _ = format_clip_document(&document);
            }
        }
    }
}

#[test]
fn fuzz_cooked_rig_anm_and_ron_documents_without_panics() {
    let rig_doc = fixture_rig_document();
    let rig = rig_doc.to_rig().unwrap();
    let rig_bytes = rig.encode().unwrap();
    fuzz_binary_rig(&rig_bytes);
    fuzz_rig_document(&format_rig_document(&rig_doc).unwrap());

    let clip_doc = ClipDocument {
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222".to_string(),
        name: "run".to_string(),
        rig: "hero.rig.ron".to_string(),
        duration: 0.5,
        looping: Looping::Loop,
        root_motion: RootMotionMode::None,
        additive: false,
        additive_reference: None,
        bake: BakeDocument::default(),
        events: vec![EventDocument {
            time: 0.25,
            name: "step".to_string(),
        }],
        tracks: vec![TrackDocument {
            joint: "hips".to_string(),
            translation: VectorChannelDocument {
                interpolation: InterpolationDocument::Linear,
                keys: vec![
                    VectorKeyDocument {
                        time: 0.0,
                        value: [0.0, 1.0, 0.0],
                    },
                    VectorKeyDocument {
                        time: 0.5,
                        value: [0.0, 2.0, 0.0],
                    },
                ],
            },
            rotation: RotationChannelDocument::default(),
            scale: VectorChannelDocument::default(),
        }],
    };
    let clip = clip_doc.cook(&rig).unwrap().clip;
    let clip_bytes = clip.encode().unwrap();
    fuzz_binary_clip(&clip_bytes);
    fuzz_clip_document(&format_clip_document(&clip_doc).unwrap(), &rig);
}
