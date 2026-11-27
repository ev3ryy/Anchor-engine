//! Offline BCn. BC7 is mode 6 only: one subset, no partition search.

const WEIGHTS: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

pub fn encode_bc7(pixels: &[[u8; 4]]) -> Vec<u8> {
    debug_assert!(pixels.len() % 16 == 0);
    let mut out = Vec::with_capacity(pixels.len());
    for block in pixels.chunks_exact(16) {
        let mut solid = [[0u8; 4]; 16];
        solid.copy_from_slice(block);
        out.extend_from_slice(&encode_bc7_mode6(&solid));
    }
    out
}

pub fn encode_bc5(pixels: &[[u8; 4]]) -> Vec<u8> {
    debug_assert!(pixels.len() % 16 == 0);
    let mut out = Vec::with_capacity(pixels.len());
    for block in pixels.chunks_exact(16) {
        let mut red = [0u8; 16];
        let mut green = [0u8; 16];
        for (index, pixel) in block.iter().enumerate() {
            red[index] = pixel[0];
            green[index] = pixel[1];
        }
        out.extend_from_slice(&encode_bc4_block(&red));
        out.extend_from_slice(&encode_bc4_block(&green));
    }
    out
}

pub fn encode_bc4(pixels: &[[u8; 4]]) -> Vec<u8> {
    debug_assert!(pixels.len() % 16 == 0);
    let mut out = Vec::with_capacity(pixels.len() / 2);
    for block in pixels.chunks_exact(16) {
        let mut channel = [0u8; 16];
        for (index, pixel) in block.iter().enumerate() {
            channel[index] = pixel[0];
        }
        out.extend_from_slice(&encode_bc4_block(&channel));
    }
    out
}

fn encode_bc4_block(channel: &[u8; 16]) -> [u8; 8] {
    let mut min = 255u8;
    let mut max = 0u8;
    for value in channel {
        min = min.min(*value);
        max = max.max(*value);
    }
    let (endpoint0, endpoint1) = (max, min);
    let palette = bc4_palette(endpoint0, endpoint1);
    let mut indices = [0u8; 16];
    for (index, value) in channel.iter().enumerate() {
        indices[index] = nearest(*value, &palette);
    }
    let mut out = [0u8; 8];
    out[0] = endpoint0;
    out[1] = endpoint1;
    let mut bit = 16usize;
    for index in indices {
        write_bits(&mut out, bit, index as u32, 3);
        bit += 3;
    }
    debug_assert_eq!(bit, 64);
    out
}

fn bc4_palette(endpoint0: u8, endpoint1: u8) -> [u8; 8] {
    let e0 = endpoint0 as i32;
    let e1 = endpoint1 as i32;
    if endpoint0 > endpoint1 {
        [
            endpoint0,
            endpoint1,
            ((6 * e0 + e1) / 7) as u8,
            ((5 * e0 + 2 * e1) / 7) as u8,
            ((4 * e0 + 3 * e1) / 7) as u8,
            ((3 * e0 + 4 * e1) / 7) as u8,
            ((2 * e0 + 5 * e1) / 7) as u8,
            ((e0 + 6 * e1) / 7) as u8,
        ]
    } else {
        [
            endpoint0,
            endpoint1,
            ((4 * e0 + e1) / 5) as u8,
            ((3 * e0 + 2 * e1) / 5) as u8,
            ((2 * e0 + 3 * e1) / 5) as u8,
            ((e0 + 4 * e1) / 5) as u8,
            0,
            255,
        ]
    }
}

fn nearest(value: u8, palette: &[u8; 8]) -> u8 {
    let mut best = 0u8;
    let mut best_err = i32::MAX;
    for (index, color) in palette.iter().enumerate() {
        let err = (*color as i32 - value as i32).abs();
        if err < best_err {
            best_err = err;
            best = index as u8;
        }
    }
    best
}

fn encode_bc7_mode6(pixels: &[[u8; 4]; 16]) -> [u8; 16] {
    let mut low = [255u8; 4];
    let mut high = [0u8; 4];
    for pixel in pixels {
        for channel in 0..4 {
            low[channel] = low[channel].min(pixel[channel]);
            high[channel] = high[channel].max(pixel[channel]);
        }
    }
    let (q0, p0) = quantize_endpoint(low);
    let (q1, p1) = quantize_endpoint(high);
    let e0 = decode_endpoint(q0, p0);
    let e1 = decode_endpoint(q1, p1);
    let mut indices = [0u8; 16];
    for (index, pixel) in pixels.iter().enumerate() {
        indices[index] = best_index(*pixel, e0, e1);
    }
    let (q0, p0, q1, p1, indices) = if indices[0] > 7 {
        let mut flipped = [0u8; 16];
        for (index, value) in indices.into_iter().enumerate() {
            flipped[index] = 15 - value;
        }
        (q1, p1, q0, p0, flipped)
    } else {
        (q0, p0, q1, p1, indices)
    };

    let mut block = [0u8; 16];
    let mut bit = 0usize;
    write_bits(&mut block, bit, 0b1111110, 7);
    bit += 7;
    for quant in [q0, q1] {
        for channel in quant {
            write_bits(&mut block, bit, channel as u32, 7);
            bit += 7;
        }
    }
    write_bits(&mut block, bit, p0 as u32, 1);
    bit += 1;
    write_bits(&mut block, bit, p1 as u32, 1);
    bit += 1;
    write_bits(&mut block, bit, indices[0] as u32, 3);
    bit += 3;
    for index in &indices[1..] {
        write_bits(&mut block, bit, *index as u32, 4);
        bit += 4;
    }
    debug_assert_eq!(bit, 128);
    block
}

fn quantize_endpoint(value: [u8; 4]) -> ([u8; 4], u8) {
    let mut best_p = 0u8;
    let mut best_q = [0u8; 4];
    let mut best_err = i32::MAX;
    for p in 0..2u8 {
        let mut quant = [0u8; 4];
        let mut err = 0i32;
        for channel in 0..4 {
            let (q, channel_err) = quantize_channel(value[channel], p);
            quant[channel] = q;
            err += channel_err;
        }
        if err < best_err {
            best_err = err;
            best_p = p;
            best_q = quant;
        }
    }
    (best_q, best_p)
}

fn quantize_channel(value: u8, p: u8) -> (u8, i32) {
    let decoded = match (value, p) {
        (0, 1) => 1,
        (255, 0) => 254,
        (value, p) if (value & 1) == p => value,
        (value, 1) => value.saturating_add(1),
        (value, _) => value.saturating_sub(1),
    };
    (decoded >> 1, (decoded as i32 - value as i32).abs())
}

fn decode_endpoint(quant: [u8; 4], p: u8) -> [u8; 4] {
    let mut out = [0u8; 4];
    for channel in 0..4 {
        out[channel] = (quant[channel] << 1) | p;
    }
    out
}

fn best_index(pixel: [u8; 4], e0: [u8; 4], e1: [u8; 4]) -> u8 {
    let mut best = 0u8;
    let mut best_err = i32::MAX;
    for index in 0..16u32 {
        let color = interpolate(e0, e1, index);
        let mut err = 0i32;
        for channel in 0..4 {
            err += (color[channel] as i32 - pixel[channel] as i32).abs();
        }
        if err < best_err {
            best_err = err;
            best = index as u8;
        }
    }
    best
}

fn interpolate(e0: [u8; 4], e1: [u8; 4], index: u32) -> [u8; 4] {
    let weight = WEIGHTS[index as usize];
    let mut out = [0u8; 4];
    for channel in 0..4 {
        let value = (e0[channel] as u32 * (64 - weight) + e1[channel] as u32 * weight + 32) >> 6;
        out[channel] = value as u8;
    }
    out
}

fn write_bits(bytes: &mut [u8], mut bit: usize, value: u32, count: usize) {
    for shift in 0..count {
        if value & (1 << shift) != 0 {
            bytes[bit / 8] |= 1 << (bit % 8);
        }
        bit += 1;
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn decode_bc7_mode6(block: &[u8; 16]) -> [[u8; 4]; 16] {
    let mut bit = 0usize;
    let mode = read_bits(block, &mut bit, 7);
    assert_eq!(mode, 0b1111110);
    let mut q0 = [0u8; 4];
    let mut q1 = [0u8; 4];
    for quant in [&mut q0, &mut q1] {
        for channel in quant.iter_mut() {
            *channel = read_bits(block, &mut bit, 7) as u8;
        }
    }
    let p0 = read_bits(block, &mut bit, 1) as u8;
    let p1 = read_bits(block, &mut bit, 1) as u8;
    let mut indices = [0u8; 16];
    indices[0] = read_bits(block, &mut bit, 3) as u8;
    for index in &mut indices[1..] {
        *index = read_bits(block, &mut bit, 4) as u8;
    }
    let e0 = decode_endpoint(q0, p0);
    let e1 = decode_endpoint(q1, p1);
    let mut pixels = [[0u8; 4]; 16];
    for (index, pixel) in pixels.iter_mut().enumerate() {
        *pixel = interpolate(e0, e1, indices[index] as u32);
    }
    pixels
}

#[cfg_attr(not(test), allow(dead_code))]
fn read_bits(bytes: &[u8], bit: &mut usize, count: usize) -> u32 {
    let mut value = 0u32;
    for shift in 0..count {
        let current = *bit;
        if bytes[current / 8] & (1 << (current % 8)) != 0 {
            value |= 1 << shift;
        }
        *bit += 1;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{decode_bc7_mode6, encode_bc4, encode_bc5, encode_bc7_mode6};

    #[test]
    fn mode6_solid_color_roundtrips_within_one() {
        let color = [200, 10, 20, 255];
        let pixels = [color; 16];
        let decoded = decode_bc7_mode6(&encode_bc7_mode6(&pixels));
        for pixel in decoded {
            for channel in 0..4 {
                assert!((pixel[channel] as i32 - color[channel] as i32).abs() <= 1);
            }
        }
    }

    #[test]
    fn bc4_and_bc5_blocks_have_the_spec_sizes() {
        let pixels = [[10, 200, 0, 255]; 16];
        assert_eq!(encode_bc4(&pixels).len(), 8);
        assert_eq!(encode_bc5(&pixels).len(), 16);
    }
}
