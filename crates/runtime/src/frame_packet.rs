//! CPU frame-packet preparation: converts stable extracted scene slices to the C-layout render
//! packet. Serial and chunked (launcher.jobs) paths write the same bytes.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use render::{
    AnchorRenderDebugLine, AnchorRenderDraw, AnchorRenderEnvironment, AnchorRenderLight,
    AnchorAssetId,
};
use scene::{AssetId, MaterialRef, Model};

use crate::jobs::{ChunkFn, JobsService};
use crate::prep::FramePrepMode;

pub struct PackDrawContext {
    pub source: *const scene::Draw,
    pub output: *mut AnchorRenderDraw,
    pub materials: *const HashMap<MaterialRef, AssetId>,
}

pub unsafe extern "C" fn pack_draw_range(context: *mut c_void, begin: u64, end: u64) {
    if context.is_null() {
        return;
    }
    // SAFETY: the launcher invokes this callback with the caller's context and disjoint ranges.
    let context = unsafe { &*context.cast::<PackDrawContext>() };
    for index in begin as usize..end as usize {
        let draw = context.convert_at(index);
        // SAFETY: index is inside the pre-allocated output slice.
        unsafe { context.output.add(index).write(draw) };
    }
}

impl PackDrawContext {
    fn convert_at(&self, index: usize) -> AnchorRenderDraw {
        // SAFETY: same invariant as `convert`.
        unsafe {
            let draw = &*self.source.add(index);
            let materials = &*self.materials;
            let material = materials
                .get(&draw.material)
                .copied()
                .unwrap_or(scene::DEFAULT_MATERIAL);
            let (model_kind, model, mesh) = match draw.model {
                Model::Primitive(primitive) => (
                    render::abi::MODEL_PRIMITIVE,
                    primitive.kind(),
                    AnchorAssetId::default(),
                ),
                Model::Mesh(id) => (
                    render::abi::MODEL_MESH,
                    0,
                    AnchorAssetId { bytes: id.0 },
                ),
            };
            AnchorRenderDraw {
                struct_size: size_of::<AnchorRenderDraw>() as u32,
                model_kind,
                entity: draw.entity.packed(),
                world: draw.world.to_cols_array(),
                model,
                reserved: 0,
                mesh,
                material: AnchorAssetId {
                    bytes: material.0,
                },
            }
        }
    }
}

/// Outcome of one frame-packet draw conversion.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrepOutcome {
    /// The job service accepted and ran the chunked path.
    pub jobs_used: bool,
    /// Jobs or jobs-mode preparation was requested but fell back to the serial path.
    pub fallback: bool,
    /// Time spent inside the `run_chunks` call, including waiting for workers.
    pub jobs_wait_ms: f64,
}

/// Fills `out` with converted draws. Returns the prep path and job wait time.
pub fn pack_draws(
    draws: &[scene::Draw],
    materials: &HashMap<MaterialRef, AssetId>,
    out: &mut Vec<AnchorRenderDraw>,
    mode: FramePrepMode,
    jobs: Option<&JobsService>,
) -> PrepOutcome {
    out.clear();
    out.resize(draws.len(), AnchorRenderDraw::default());
    if draws.is_empty() {
        return PrepOutcome::default();
    }
    let mut context = PackDrawContext {
        source: draws.as_ptr(),
        output: out.as_mut_ptr(),
        materials: materials as *const _,
    };
    let mut outcome = PrepOutcome::default();
    if mode != FramePrepMode::Serial {
        if let Some(jobs) = jobs {
            let started = std::time::Instant::now();
            let result = jobs.run_chunks(
                draws.len() as u64,
                size_of::<AnchorRenderDraw>() as u64,
                pack_draw_range as ChunkFn,
                (&mut context as *mut PackDrawContext).cast::<c_void>(),
            );
            outcome.jobs_wait_ms = started.elapsed().as_secs_f64() * 1000.0;
            if result.is_ok() {
                outcome.jobs_used = true;
                return outcome;
            }
            outcome.fallback = true;
        } else if mode == FramePrepMode::Jobs {
            outcome.fallback = true;
        }
    }
    let out_ptr = out.as_mut_ptr();
    for (index, draw) in draws.iter().enumerate() {
        let context = PackDrawContext {
            source: std::ptr::from_ref(draw),
            output: std::ptr::null_mut(),
            materials: materials as *const _,
        };
        let converted = context.convert_at(0);
        // SAFETY: index < draws.len() == out.len().
        unsafe {
            out_ptr.add(index).write(converted);
        }
    }
    outcome
}

pub fn pack_lights(
    lights: &[scene::ExtractedLight],
    out: &mut Vec<AnchorRenderLight>,
) {
    out.clear();
    out.reserve(lights.len());
    for light in lights {
        out.push(AnchorRenderLight {
            struct_size: size_of::<AnchorRenderLight>() as u32,
            light_type: light.light_type,
            entity: light.entity.packed(),
            position: light.position.to_array(),
            intensity: light.intensity,
            direction: light.direction.to_array(),
            range: light.range,
            color: light.color.to_array(),
            inner_cone_cos: light.inner_cone_cos,
            outer_cone_cos: light.outer_cone_cos,
            reserved_float: 0.0,
        });
    }
}

pub fn pack_environment(
    environment: Option<scene::ExtractedEnvironment>,
    out: &mut AnchorRenderEnvironment,
) {
    match environment {
        Some(environment) => {
            let skybox = environment.skybox.unwrap_or(AssetId([0; 16]));
            *out = AnchorRenderEnvironment {
                struct_size: size_of::<AnchorRenderEnvironment>() as u32,
                present: 1,
                sky: environment.sky.to_array(),
                ambient_intensity: environment.ambient_intensity,
                ground: environment.ground.to_array(),
                skybox_intensity: environment.skybox_intensity,
                skybox_rotation: environment.skybox_rotation,
                skybox_present: u32::from(environment.skybox.is_some()),
                skybox: AnchorAssetId { bytes: skybox.0 },
                skybox_generation: 0,
            };
        }
        None => {
            let mut next = AnchorRenderEnvironment::default();
            next.struct_size = size_of::<AnchorRenderEnvironment>() as u32;
            *out = next;
        }
    }
}

pub fn pack_debug_lines(
    lines: impl IntoIterator<Item = (scene::Vec3, scene::Vec3, [f32; 4])>,
    out: &mut Vec<AnchorRenderDebugLine>,
) {
    out.clear();
    for (a, b, color) in lines {
        out.push(AnchorRenderDebugLine {
            a: a.to_array(),
            b: b.to_array(),
            color,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scene::Primitive;
    use std::collections::HashMap;

    fn sample_draws() -> (Vec<scene::Draw>, HashMap<MaterialRef, AssetId>) {
        let mut scene = scene::Scene::new();
        let mut draws = Vec::new();
        for index in 0..17 {
            let entity = scene.spawn();
            let material = AssetId([index as u8; 16]);
            scene
                .insert(
                    entity,
                    scene::MeshRenderer {
                        model: if index % 3 == 0 {
                            Model::Mesh(AssetId([7; 16]))
                        } else {
                            Model::Primitive(Primitive::from_kind((index % 7) as u32).unwrap())
                        },
                        material,
                    },
                )
                .unwrap();
            scene
                .set_local_position(entity, scene::Vec3::new(index as f32, 1.0, -2.0))
                .unwrap();
        }
        scene.update();
        let mut materials = HashMap::new();
        for (index, (entity, mesh)) in scene.iter::<scene::MeshRenderer>().enumerate() {
            let slot = MaterialRef {
                index: index as u32 + 1,
                generation: 1,
            };
            materials.insert(slot, mesh.material);
            draws.push(scene::Draw {
                entity,
                world: scene.world(entity).unwrap(),
                model: mesh.model,
                material: slot,
            });
        }
        (draws, materials)
    }

    #[test]
    fn serial_and_chunked_packets_are_identical() {
        let (draws, materials) = sample_draws();
        let mut serial = Vec::new();
        pack_draws(&draws, &materials, &mut serial, FramePrepMode::Serial, None);

        let mut chunked = vec![AnchorRenderDraw::default(); draws.len()];
        let mut context = PackDrawContext {
            source: draws.as_ptr(),
            output: chunked.as_mut_ptr(),
            materials: &materials as *const _,
        };
        for begin in (0..draws.len()).step_by(3) {
            let end = (begin + 3).min(draws.len());
            // SAFETY: test owns the output and ranges are disjoint.
            unsafe {
                pack_draw_range(
                    (&mut context as *mut PackDrawContext).cast(),
                    begin as u64,
                    end as u64,
                );
            }
        }
        assert_eq!(serial.len(), chunked.len());
        for (left, right) in serial.iter().zip(chunked.iter()) {
            assert_eq!(left.model_kind, right.model_kind);
            assert_eq!(left.entity, right.entity);
            assert_eq!(left.world, right.world);
            assert_eq!(left.model, right.model);
            assert_eq!(left.mesh.bytes, right.mesh.bytes);
            assert_eq!(left.material.bytes, right.material.bytes);
        }
    }
}
