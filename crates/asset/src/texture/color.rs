//! Pixels are filtered in linear light, then packed back to UNORM or sRGB bytes.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkingSpace {
    /// sRGB bytes were decoded. Filter in linear, encode back to sRGB.
    Srgb,
    /// Data is already linear UNORM, including packed ORM.
    Linear,
    /// XY are a decoded normal. Z is reconstructed and the vector is renormalized.
    Normal,
}

#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

pub fn from_rgba8(width: u32, height: u32, rgba: &[[u8; 4]], space: WorkingSpace) -> Image {
    let pixels = rgba
        .iter()
        .map(|pixel| match space {
            WorkingSpace::Srgb => [
                srgb_to_linear(pixel[0]),
                srgb_to_linear(pixel[1]),
                srgb_to_linear(pixel[2]),
                pixel[3] as f32 / 255.0,
            ],
            WorkingSpace::Linear => pixel.map(|channel| channel as f32 / 255.0),
            WorkingSpace::Normal => decode_normal(pixel[0], pixel[1]),
        })
        .collect();
    Image {
        width,
        height,
        pixels,
    }
}

pub fn to_rgba8(image: &Image, space: WorkingSpace) -> Vec<[u8; 4]> {
    image
        .pixels
        .iter()
        .map(|pixel| match space {
            WorkingSpace::Srgb => [
                linear_to_srgb(pixel[0]),
                linear_to_srgb(pixel[1]),
                linear_to_srgb(pixel[2]),
                unorm(pixel[3]),
            ],
            WorkingSpace::Linear => pixel.map(unorm),
            WorkingSpace::Normal => encode_normal(*pixel),
        })
        .collect()
}

pub fn fit(image: Image, max_extent: u32, space: WorkingSpace) -> Image {
    let longest = image.width.max(image.height);
    if max_extent == 0 || longest <= max_extent {
        return image;
    }
    let scale = max_extent as f32 / longest as f32;
    let width = (image.width as f32 * scale).round().max(1.0) as u32;
    let height = (image.height as f32 * scale).round().max(1.0) as u32;
    resize(&image, width, height, space)
}

pub fn chain(base: Image, space: WorkingSpace) -> Vec<Image> {
    let count = mip_count(base.width, base.height);
    let mut levels = Vec::with_capacity(count as usize);
    levels.push(base);
    while levels.len() < count as usize {
        let previous = levels.last().expect("base level");
        levels.push(halve(previous, space));
    }
    levels
}

pub fn resize(image: &Image, width: u32, height: u32, space: WorkingSpace) -> Image {
    if image.width == width && image.height == height {
        return image.clone();
    }
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let y0 = y * image.height / height;
        let y1 = ((y + 1) * image.height / height).max(y0 + 1);
        for x in 0..width {
            let x0 = x * image.width / width;
            let x1 = ((x + 1) * image.width / width).max(x0 + 1);
            pixels.push(average(image, x0, x1, y0, y1, space));
        }
    }
    Image {
        width,
        height,
        pixels,
    }
}

pub fn mip_count(width: u32, height: u32) -> u32 {
    let extent = width.max(height).max(1);
    u32::BITS - extent.leading_zeros()
}

fn halve(image: &Image, space: WorkingSpace) -> Image {
    let width = (image.width / 2).max(1);
    let height = (image.height / 2).max(1);
    resize(image, width, height, space)
}

fn average(image: &Image, x0: u32, x1: u32, y0: u32, y1: u32, space: WorkingSpace) -> [f32; 4] {
    let mut sum = [0.0; 4];
    let mut count = 0.0f32;
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = image.pixels[(y * image.width + x) as usize];
            for channel in 0..4 {
                sum[channel] += pixel[channel];
            }
            count += 1.0;
        }
    }
    let mut averaged = sum.map(|channel| channel / count);
    if space == WorkingSpace::Normal {
        let length =
            (averaged[0] * averaged[0] + averaged[1] * averaged[1] + averaged[2] * averaged[2])
                .sqrt()
                .max(1.0e-8);
        averaged[0] /= length;
        averaged[1] /= length;
        averaged[2] /= length;
        averaged[3] = 1.0;
    }
    averaged
}

pub fn srgb_to_linear(encoded: u8) -> f32 {
    let s = encoded as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(linear: f32) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let encoded = if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    unorm(encoded)
}

fn unorm(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn decode_normal(red: u8, green: u8) -> [f32; 4] {
    let x = red as f32 / 255.0 * 2.0 - 1.0;
    let y = green as f32 / 255.0 * 2.0 - 1.0;
    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
    [x, y, z, 1.0]
}

fn encode_normal(pixel: [f32; 4]) -> [u8; 4] {
    [
        unorm(pixel[0].clamp(-1.0, 1.0) * 0.5 + 0.5),
        unorm(pixel[1].clamp(-1.0, 1.0) * 0.5 + 0.5),
        0,
        255,
    ]
}

#[cfg(test)]
mod tests {
    use super::{Image, WorkingSpace, chain, from_rgba8, linear_to_srgb, mip_count, to_rgba8};

    #[test]
    fn eight_square_has_four_mips_and_five_by_three_has_three() {
        assert_eq!(mip_count(8, 8), 4);
        assert_eq!(mip_count(5, 3), 3);
        let image = Image {
            width: 5,
            height: 3,
            pixels: vec![[0.0; 4]; 15],
        };
        let levels = chain(image, WorkingSpace::Linear);
        assert_eq!(
            levels
                .iter()
                .map(|level| (level.width, level.height))
                .collect::<Vec<_>>(),
            [(5, 3), (2, 1), (1, 1)]
        );
    }

    #[test]
    fn srgb_mip_averages_in_linear_light() {
        let image = from_rgba8(
            2,
            1,
            &[[0, 0, 0, 255], [255, 255, 255, 255]],
            WorkingSpace::Srgb,
        );
        let levels = chain(image, WorkingSpace::Srgb);
        let averaged = to_rgba8(&levels[1], WorkingSpace::Srgb);
        let expected = linear_to_srgb(0.5);
        assert_eq!(averaged[0][0], expected);
        assert_ne!(expected, 128);
        assert!(expected > 170);
    }
}
