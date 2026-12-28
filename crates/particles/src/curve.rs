use crate::Error;

pub const LUT_SAMPLES: usize = 64;
pub const MAX_CURVE_POINTS: usize = 8;
const MAX_SCALAR: f32 = 1_000_000.0;

pub type ScalarLut = [f32; LUT_SAMPLES];
pub type ColorLut = [[f32; 4]; LUT_SAMPLES];

fn check_time(previous: Option<f32>, time: f32, index: usize) -> Result<(), Error> {
    if !time.is_finite() {
        return Err(Error::Curve(format!("point {index} time is not finite")));
    }
    if !(0.0..=1.0).contains(&time) {
        return Err(Error::Curve(format!(
            "point {index} time {time} outside 0..=1"
        )));
    }
    if let Some(previous) = previous
        && time <= previous
    {
        return Err(Error::Curve(format!(
            "point {index} time {time} does not increase past {previous}"
        )));
    }
    Ok(())
}

pub fn validate_scalar_curve(points: &[(f32, f32)]) -> Result<(), Error> {
    if points.is_empty() || points.len() > MAX_CURVE_POINTS {
        return Err(Error::Curve(format!(
            "scalar curve has {} points, expected 1..={MAX_CURVE_POINTS}",
            points.len()
        )));
    }
    let mut previous = None;
    for (index, &(time, value)) in points.iter().enumerate() {
        check_time(previous, time, index)?;
        if !value.is_finite() || value.abs() > MAX_SCALAR {
            return Err(Error::Curve(format!(
                "point {index} value {value} outside finite range"
            )));
        }
        previous = Some(time);
    }
    Ok(())
}

pub fn convert_color_points(points: &[(f32, Vec<f32>)]) -> Result<Vec<(f32, [f32; 4])>, Error> {
    let mut out = Vec::with_capacity(points.len());
    for (index, (time, color)) in points.iter().enumerate() {
        let array: [f32; 4] = color.as_slice().try_into().map_err(|_| {
            Error::Curve(format!(
                "point {index} color has {} channels, expected 4",
                color.len()
            ))
        })?;
        out.push((*time, array));
    }
    Ok(out)
}

pub fn validate_color_curve(points: &[(f32, [f32; 4])]) -> Result<(), Error> {
    if points.is_empty() || points.len() > MAX_CURVE_POINTS {
        return Err(Error::Curve(format!(
            "color curve has {} points, expected 1..={MAX_CURVE_POINTS}",
            points.len()
        )));
    }
    let mut previous = None;
    for (index, &(time, color)) in points.iter().enumerate() {
        check_time(previous, time, index)?;
        if color
            .iter()
            .any(|channel| !channel.is_finite() || channel.abs() > MAX_SCALAR)
        {
            return Err(Error::Curve(format!("point {index} color is not finite")));
        }
        previous = Some(time);
    }
    Ok(())
}

fn segment(len: usize, time: impl Fn(usize) -> f32, t: f32) -> (usize, f32) {
    let t = t.clamp(0.0, 1.0);
    if len == 0 || t <= time(0) {
        return (0, 0.0);
    }
    let last = len - 1;
    if t >= time(last) {
        return (last, 0.0);
    }
    for index in 1..len {
        let t1 = time(index);
        if t <= t1 {
            let t0 = time(index - 1);
            let span = t1 - t0;
            let alpha = if span > 0.0 { (t - t0) / span } else { 0.0 };
            return (index - 1, alpha);
        }
    }
    (last, 0.0)
}

pub fn eval_scalar_curve(points: &[(f32, f32)], t: f32) -> f32 {
    if points.is_empty() {
        return 0.0;
    }
    let (index, alpha) = segment(points.len(), |i| points[i].0, t);
    let a = points[index].1;
    match points.get(index + 1) {
        Some(&(_, b)) if alpha > 0.0 => a + (b - a) * alpha,
        _ => a,
    }
}

pub fn eval_color_curve(points: &[(f32, [f32; 4])], t: f32) -> [f32; 4] {
    if points.is_empty() {
        return [0.0; 4];
    }
    let (index, alpha) = segment(points.len(), |i| points[i].0, t);
    let a = points[index].1;
    match points.get(index + 1) {
        Some(&(_, b)) if alpha > 0.0 => {
            let mut out = [0.0; 4];
            for channel in 0..4 {
                out[channel] = a[channel] + (b[channel] - a[channel]) * alpha;
            }
            out
        }
        _ => a,
    }
}

pub fn bake_scalar_curve(points: &[(f32, f32)]) -> Result<ScalarLut, Error> {
    validate_scalar_curve(points)?;
    let mut lut = [0.0; LUT_SAMPLES];
    for (index, sample) in lut.iter_mut().enumerate() {
        let t = index as f32 / (LUT_SAMPLES - 1) as f32;
        *sample = eval_scalar_curve(points, t);
    }
    Ok(lut)
}

pub fn bake_color_curve(points: &[(f32, [f32; 4])]) -> Result<ColorLut, Error> {
    validate_color_curve(points)?;
    let mut lut = [[0.0; 4]; LUT_SAMPLES];
    for (index, sample) in lut.iter_mut().enumerate() {
        let t = index as f32 / (LUT_SAMPLES - 1) as f32;
        *sample = eval_color_curve(points, t);
    }
    Ok(lut)
}

#[inline(always)]
pub fn sample_scalar_lut(lut: &ScalarLut, t: f32) -> f32 {
    let scaled = t.clamp(0.0, 1.0) * (LUT_SAMPLES - 1) as f32;
    let index = scaled.floor() as usize;
    if index >= LUT_SAMPLES - 1 {
        return lut[LUT_SAMPLES - 1];
    }
    let fraction = scaled - index as f32;
    lut[index] + (lut[index + 1] - lut[index]) * fraction
}

#[inline(always)]
pub fn sample_color_lut(lut: &ColorLut, t: f32) -> [f32; 4] {
    let scaled = t.clamp(0.0, 1.0) * (LUT_SAMPLES - 1) as f32;
    let index = scaled.floor() as usize;
    if index >= LUT_SAMPLES - 1 {
        return lut[LUT_SAMPLES - 1];
    }
    let fraction = scaled - index as f32;
    let a = lut[index];
    let b = lut[index + 1];
    let mut out = [0.0; 4];
    for channel in 0..4 {
        out[channel] = a[channel] + (b[channel] - a[channel]) * fraction;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) {
        assert!((a - b).abs() <= eps, "{a} vs {b}");
    }

    #[test]
    fn lut_matches_the_piecewise_curve_at_its_samples() {
        let points = [(0.0, 0.15), (0.3, 0.45), (1.0, 0.8)];
        let lut = bake_scalar_curve(&points).unwrap();
        for (index, sample) in lut.iter().enumerate() {
            let t = index as f32 / (LUT_SAMPLES - 1) as f32;
            close(*sample, eval_scalar_curve(&points, t), 1.0e-6);
        }
        close(eval_scalar_curve(&points, 0.15), 0.3, 1.0e-6);
        close(sample_scalar_lut(&lut, 0.15), 0.3, 1.0e-4);
        close(sample_scalar_lut(&lut, 0.5), 0.55, 1.0e-4);
    }

    #[test]
    fn lut_interpolates_linearly_between_samples() {
        for i in 0..(LUT_SAMPLES - 1) {
            let t0 = i as f32 / (LUT_SAMPLES - 1) as f32;
            let t1 = (i + 1) as f32 / (LUT_SAMPLES - 1) as f32;
            let mid = (t0 + t1) * 0.5;
            let expected = 0.25 + 1.5 * mid;
            let points = [(0.0, 0.25), (1.0, 1.75)];
            let lut = bake_scalar_curve(&points).unwrap();
            close(sample_scalar_lut(&lut, mid), expected, 1.0e-4);
        }
    }

    #[test]
    fn color_curve_bakes_all_four_channels() {
        let points = [(0.0, [0.8, 0.8, 0.8, 1.0]), (1.0, [0.25, 0.25, 0.25, 0.0])];
        let lut = bake_color_curve(&points).unwrap();
        let mid = sample_color_lut(&lut, 0.5);
        for channel in 0..4 {
            close(
                mid[channel],
                (points[0].1[channel] + points[1].1[channel]) * 0.5,
                1.0e-4,
            );
        }
    }

    #[test]
    fn curve_validation_rejects_bad_points() {
        assert!(validate_scalar_curve(&[]).is_err());
        assert!(validate_scalar_curve(&[(0.0, 1.0); 9]).is_err());
        assert!(validate_scalar_curve(&[(0.5, 1.0), (0.5, 2.0)]).is_err());
        assert!(validate_scalar_curve(&[(1.0, 1.0), (0.5, 2.0)]).is_err());
        assert!(validate_scalar_curve(&[(0.0, f32::NAN)]).is_err());
        assert!(validate_scalar_curve(&[(1.1, 1.0)]).is_err());
        assert!(bake_color_curve(&[(0.0, [1.0, 1.0, 1.0, f32::INFINITY])]).is_err());
    }
}
