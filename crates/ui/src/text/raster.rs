use cosmic_text::{CacheKey, FontSystem, SwashCache, SwashContent};

#[derive(Clone, Debug, Default)]
pub(crate) struct RasterGlyph {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) data: Vec<u8>,
}

impl RasterGlyph {
    fn empty() -> Self {
        Self::default()
    }
}

pub(crate) fn rasterize(
    font_system: &mut FontSystem,
    cache: &mut SwashCache,
    cache_key: CacheKey,
    stroke_q: u32,
) -> RasterGlyph {
    let Some(image) = cache.get_image_uncached(font_system, cache_key) else {
        return RasterGlyph::empty();
    };
    let placement = image.placement;
    if placement.width == 0 || placement.height == 0 {
        return RasterGlyph::empty();
    }
    if !matches!(image.content, SwashContent::Mask) {
        return RasterGlyph::empty();
    }
    let expected = (placement.width as usize).saturating_mul(placement.height as usize);
    let Some(data) = image.data.get(..expected) else {
        return RasterGlyph::empty();
    };
    let base = RasterGlyph {
        width: placement.width,
        height: placement.height,
        left: placement.left,
        top: placement.top,
        data: data.to_vec(),
    };
    if stroke_q == 0 {
        base
    } else {
        dilate(&base, stroke_q as f32 / 4.0)
    }
}

fn dilate(source: &RasterGlyph, radius: f32) -> RasterGlyph {
    if source.width == 0 || source.height == 0 {
        return RasterGlyph::empty();
    }
    let pad = radius.ceil().max(1.0) as i32;
    let width = source.width.saturating_add((pad as u32).saturating_mul(2));
    let height = source.height.saturating_add((pad as u32).saturating_mul(2));
    let radius_sq = radius.max(0.5) * radius.max(0.5);
    let mut data = vec![0u8; (width as usize).saturating_mul(height as usize)];
    let source_w = source.width as i32;
    let source_h = source.height as i32;
    let ranges = -pad..=pad;
    for dy in 0..height as i32 {
        for dx in 0..width as i32 {
            let mut coverage = 0u8;
            for oy in ranges.clone() {
                if (oy * oy) as f32 > radius_sq {
                    continue;
                }
                let sy = dy - pad + oy;
                if sy < 0 || sy >= source_h {
                    continue;
                }
                for ox in ranges.clone() {
                    if (ox * ox + oy * oy) as f32 > radius_sq {
                        continue;
                    }
                    let sx = dx - pad + ox;
                    if sx < 0 || sx >= source_w {
                        continue;
                    }
                    let index = (sy as usize) * (source.width as usize) + sx as usize;
                    if let Some(&value) = source.data.get(index) {
                        coverage = coverage.max(value);
                    }
                }
            }
            let index = (dy as usize) * (width as usize) + dx as usize;
            if let Some(slot) = data.get_mut(index) {
                *slot = coverage;
            }
        }
    }
    RasterGlyph {
        width,
        height,
        left: source.left.saturating_sub(pad),
        top: source.top.saturating_add(pad),
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dilation_expands_the_glyph_bounds_and_covers_more_pixels() {
        let source = RasterGlyph {
            width: 1,
            height: 1,
            left: 0,
            top: 0,
            data: vec![255],
        };
        let dilated = dilate(&source, 1.0);
        assert_eq!((dilated.width, dilated.height), (3, 3));
        assert_eq!((dilated.left, dilated.top), (-1, 1));
        assert_eq!(dilated.data.iter().filter(|&&p| p == 255).count(), 5);
        let farther = dilate(&source, 2.0);
        assert!(farther.data.iter().filter(|&&p| p > 0).count() > 5);
    }
}
