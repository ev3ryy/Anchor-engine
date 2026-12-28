//! Deterministic math helpers shared by the simulation and later GPU parity passes.

pub fn sqrt(value: f32) -> f32 {
    value.max(0.0).sqrt()
}

pub fn cbrt(value: f32) -> f32 {
    value.max(0.0).cbrt()
}

pub fn sin_cos(radians: f32) -> (f32, f32) {
    radians.sin_cos()
}

pub fn cos(radians: f32) -> f32 {
    radians.cos()
}

pub fn floor(value: f32) -> f32 {
    value.floor()
}

pub fn fract(value: f32) -> f32 {
    value - value.floor()
}

pub fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
