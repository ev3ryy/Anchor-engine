use std::ops::Range;

use scene::{Draw, Model};

use crate::Error;
use crate::culling::{self, Bounds, LayerCull};

pub(crate) const CAPACITY: usize = 16384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Batch {
    pub material_index: u32,
    pub begin: u32,
    pub count: u32,
    pub slot: u32,
    pub index_count: u32,
}

pub(crate) fn plan_draws(
    draws: &[Draw],
    mut resolve: impl FnMut(scene::MaterialRef) -> Option<u32>,
    mut index_count: impl FnMut(Model) -> u32,
    order: &mut Vec<usize>,
    batches: &mut Vec<Batch>,
) -> Result<(), Error> {
    order.clear();
    batches.clear();
    for (index, draw) in draws.iter().enumerate() {
        if resolve(draw.material).is_some() && index_count(draw.model) > 0 {
            order.push(index);
        }
    }
    if order.len() > CAPACITY {
        order.clear();
        return Err(Error::OutOfInstances);
    }
    order.sort_by(|&left, &right| {
        draws[left]
            .model
            .cmp(&draws[right].model)
            .then(draws[left].material.cmp(&draws[right].material))
    });
    let mut cursor = 0;
    while cursor < order.len() {
        let draw = &draws[order[cursor]];
        let material_index = resolve(draw.material).expect("live material");
        let model = draw.model;
        let material = draw.material;
        let begin = cursor;
        cursor += 1;
        while cursor < order.len() {
            let next = &draws[order[cursor]];
            if next.model != model || next.material != material {
                break;
            }
            cursor += 1;
        }
        batches.push(Batch {
            material_index,
            begin: begin as u32,
            count: (cursor - begin) as u32,
            slot: crate::primitive::slot(model),
            index_count: index_count(model),
        });
    }
    Ok(())
}

/// Flat batch list. `ranges[0]` is the camera visibility pass. Later ranges are shadow
/// atlas layers, in the same order as [`LayerCull`] slices passed to [`fill_draw_list`].
#[derive(Clone, Debug, Default)]
pub(crate) struct DrawList {
    pub batches: Vec<Batch>,
    pub ranges: Vec<Range<u32>>,
}

impl DrawList {
    pub(crate) fn new() -> Self {
        Self {
            batches: Vec::new(),
            ranges: Vec::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.batches.clear();
        self.ranges.clear();
    }
}

/// Appends consecutive survivor runs. `begin` is the slot in `order` / `worlds[]`.
/// A hole, or a model/material change, starts a new batch.
pub(crate) fn append_runs(
    draws: &[Draw],
    order: &[usize],
    survivors: &[u32],
    resolve: &mut impl FnMut(scene::MaterialRef) -> Option<u32>,
    index_count: &mut impl FnMut(Model) -> u32,
    batches: &mut Vec<Batch>,
) -> Range<u32> {
    let start = batches.len() as u32;
    let mut cursor = 0;
    while cursor < survivors.len() {
        let slot = survivors[cursor] as usize;
        let Some(draw) = order.get(slot).and_then(|&index| draws.get(index)) else {
            cursor += 1;
            continue;
        };
        let Some(material_index) = resolve(draw.material) else {
            cursor += 1;
            continue;
        };
        let indices = index_count(draw.model);
        if indices == 0 {
            cursor += 1;
            continue;
        }
        let model = draw.model;
        let material = draw.material;
        let begin = slot;
        cursor += 1;
        let mut end_slot = slot;
        while cursor < survivors.len() {
            let next_slot = survivors[cursor] as usize;
            if next_slot != end_slot + 1 {
                break;
            }
            let Some(next) = order.get(next_slot).and_then(|&index| draws.get(index)) else {
                break;
            };
            if next.model != model || next.material != material {
                break;
            }
            if resolve(next.material) != Some(material_index) || index_count(next.model) == 0 {
                break;
            }
            end_slot = next_slot;
            cursor += 1;
        }
        batches.push(Batch {
            material_index,
            begin: begin as u32,
            count: (end_slot - begin + 1) as u32,
            slot: crate::primitive::slot(model),
            index_count: indices,
        });
    }
    start..batches.len() as u32
}

pub(crate) fn fill_draw_list(
    draws: &[Draw],
    order: &[usize],
    bounds: &[Bounds],
    camera: &culling::Frustum,
    layers: &[LayerCull],
    mut resolve: impl FnMut(scene::MaterialRef) -> Option<u32>,
    mut index_count: impl FnMut(Model) -> u32,
    list: &mut DrawList,
    survivors: &mut Vec<u32>,
) {
    list.clear();
    collect_slots(
        bounds,
        |bounds| culling::intersects_frustum(bounds, camera),
        survivors,
    );
    list.ranges.push(append_runs(
        draws,
        order,
        survivors,
        &mut resolve,
        &mut index_count,
        &mut list.batches,
    ));
    for layer in layers {
        if layer.matrix.is_none() {
            let at = list.batches.len() as u32;
            list.ranges.push(at..at);
            continue;
        }
        collect_slots(
            bounds,
            |bounds| culling::visible_to_layer(bounds, layer),
            survivors,
        );
        list.ranges.push(append_runs(
            draws,
            order,
            survivors,
            &mut resolve,
            &mut index_count,
            &mut list.batches,
        ));
    }
}

fn collect_slots(bounds: &[Bounds], mut keep: impl FnMut(&Bounds) -> bool, slots: &mut Vec<u32>) {
    slots.clear();
    for (slot, bounds) in bounds.iter().enumerate() {
        if keep(bounds) {
            slots.push(slot as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use scene::{AssetId, Extract, MaterialRef, MeshRenderer, Model, Primitive, Scene, Vec3};

    fn counts(model: Model) -> u32 {
        crate::primitive::index_count(model)
    }

    fn asset(index: u32, generation: u32) -> AssetId {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&index.to_le_bytes());
        bytes[4..8].copy_from_slice(&generation.to_le_bytes());
        AssetId(bytes)
    }

    fn bind(asset: AssetId) -> Option<MaterialRef> {
        let index = u32::from_le_bytes(asset.0[..4].try_into().unwrap());
        let generation = u32::from_le_bytes(asset.0[4..8].try_into().unwrap());
        Some(MaterialRef { index, generation })
    }

    use super::plan_draws;
    use crate::material::MaterialStore;
    use crate::texture::SamplerId;
    use crate::{Error, MaterialId};

    fn draws(count: usize, stale_tail: usize) -> Vec<scene::Draw> {
        let mut scene = Scene::new();
        for index in 0..count {
            let entity = scene.spawn();
            let generation = if index >= count - stale_tail { 0 } else { 1 };
            scene
                .insert(
                    entity,
                    MeshRenderer {
                        model: Model::Primitive(Primitive::Cube),
                        material: asset(index as u32, generation),
                    },
                )
                .unwrap();
            scene
                .set_local_position(entity, Vec3::new(index as f32, 0.0, 0.0))
                .unwrap();
        }
        scene.update();
        let mut extract = Extract::default();
        scene.extract_into(&mut extract, bind);
        extract.draws
    }

    fn same_material(count: usize) -> Vec<scene::Draw> {
        let mut scene = Scene::new();
        let material = asset(1, 1);
        for index in 0..count {
            let entity = scene.spawn();
            scene
                .insert(
                    entity,
                    MeshRenderer {
                        model: Model::Primitive(Primitive::Cube),
                        material,
                    },
                )
                .unwrap();
            scene
                .set_local_position(entity, Vec3::new(index as f32, 0.0, 0.0))
                .unwrap();
        }
        scene.update();
        let mut extract = Extract::default();
        scene.extract_into(&mut extract, bind);
        extract.draws
    }

    #[test]
    fn too_many_live_instances_is_an_error() {
        let draws = draws(super::CAPACITY + 1, 0);
        let mut order = Vec::new();
        let mut batches = Vec::new();
        let error = plan_draws(
            &draws,
            |material| Some(material.index),
            counts,
            &mut order,
            &mut batches,
        );
        assert!(matches!(error, Err(Error::OutOfInstances)));
        assert!(order.is_empty());
    }

    #[test]
    fn stale_draws_do_not_count_toward_the_cap() {
        let draws = draws(super::CAPACITY + 1, 1);
        let mut order = Vec::new();
        let mut batches = Vec::new();
        plan_draws(
            &draws,
            |material| (material.generation != 0).then_some(material.index),
            counts,
            &mut order,
            &mut batches,
        )
        .expect("capacity live");
        assert_eq!(order.len(), super::CAPACITY);
        assert!(batches.iter().map(|batch| batch.count).sum::<u32>() == super::CAPACITY as u32);
    }

    #[test]
    fn stale_generation_is_left_out_of_the_batch() {
        let mut store = MaterialStore::new(4);
        let stale = store
            .create(0, SamplerId::LinearRepeat, [1.0, 1.0, 1.0, 1.0])
            .expect("material");
        store.free(stale).unwrap();
        let live = store
            .create(0, SamplerId::LinearRepeat, [1.0, 1.0, 1.0, 1.0])
            .expect("material");
        let mut scene = Scene::new();
        let kept = scene.spawn();
        let dropped = scene.spawn();
        scene.set_local_position(kept, Vec3::Y).unwrap();
        scene.set_local_position(dropped, Vec3::X).unwrap();
        scene
            .insert(
                kept,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material: asset(live.index, live.generation),
                },
            )
            .unwrap();
        scene
            .insert(
                dropped,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material: asset(stale.index, stale.generation),
                },
            )
            .unwrap();
        scene.update();
        let mut extract = Extract::default();
        scene.extract_into(&mut extract, bind);
        let mut order = Vec::new();
        let mut batches = Vec::new();
        plan_draws(
            &extract.draws,
            |material| {
                store
                    .index(MaterialId {
                        index: material.index,
                        generation: material.generation,
                    })
                    .ok()
            },
            counts,
            &mut order,
            &mut batches,
        )
        .unwrap();
        assert_eq!(order.len(), 1);
        assert_eq!(extract.draws[order[0]].entity, kept);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].material_index, live.index);
        assert_eq!(batches[0].begin, 0);
        assert_eq!(batches[0].count, 1);
    }

    #[test]
    fn worlds_follow_sorted_batch_order() {
        let mut scene = Scene::new();
        let later = scene.spawn();
        let earlier = scene.spawn();
        scene.set_local_position(later, Vec3::X).unwrap();
        scene.set_local_position(earlier, Vec3::Y).unwrap();
        scene
            .insert(
                later,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material: asset(4, 1),
                },
            )
            .unwrap();
        scene
            .insert(
                earlier,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material: asset(1, 1),
                },
            )
            .unwrap();
        scene.update();
        let mut extract = Extract::default();
        scene.extract_into(&mut extract, bind);
        let mut order = Vec::new();
        let mut batches = Vec::new();
        plan_draws(
            &extract.draws,
            |material| Some(material.index),
            counts,
            &mut order,
            &mut batches,
        )
        .unwrap();
        assert_eq!(extract.draws[order[0]].entity, earlier);
        assert_eq!(extract.draws[order[1]].entity, later);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].begin, 0);
        assert_eq!(batches[1].begin, 1);
        let worlds: Vec<_> = order
            .iter()
            .map(|&index| extract.draws[index].world)
            .collect();
        assert_eq!(worlds[0], scene.world(earlier).unwrap());
        assert_eq!(worlds[1], scene.world(later).unwrap());
    }

    #[test]
    fn different_primitives_are_separate_batches() {
        let mut scene = Scene::new();
        let cube = scene.spawn();
        let sphere = scene.spawn();
        scene
            .insert(
                cube,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material: asset(1, 1),
                },
            )
            .unwrap();
        scene
            .insert(
                sphere,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Sphere),
                    material: asset(1, 1),
                },
            )
            .unwrap();
        scene.update();
        let mut extract = Extract::default();
        scene.extract_into(&mut extract, bind);
        let mut order = Vec::new();
        let mut batches = Vec::new();
        plan_draws(
            &extract.draws,
            |material| Some(material.index),
            counts,
            &mut order,
            &mut batches,
        )
        .unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].slot, Primitive::Cube.kind());
        assert_eq!(batches[1].slot, Primitive::Sphere.kind());
        assert_eq!(
            batches[0].index_count,
            counts(Model::Primitive(Primitive::Cube))
        );
        assert_eq!(
            batches[1].index_count,
            counts(Model::Primitive(Primitive::Sphere))
        );
        assert_ne!(batches[0].index_count, batches[1].index_count);
    }

    #[test]
    fn different_imported_meshes_are_separate_batches() {
        let mut scene = Scene::new();
        let first = asset(3, 1);
        let second = asset(4, 1);
        let material = asset(1, 1);
        for id in [first, second] {
            let entity = scene.spawn();
            scene
                .insert(
                    entity,
                    MeshRenderer {
                        model: Model::Mesh(id),
                        material,
                    },
                )
                .unwrap();
        }
        scene.update();
        let mut extract = Extract::default();
        scene.extract_into(&mut extract, bind);
        let mut order = Vec::new();
        let mut batches = Vec::new();
        plan_draws(
            &extract.draws,
            |material| Some(material.index),
            |model| match model {
                Model::Mesh(id) if id == first => 3,
                Model::Mesh(id) if id == second => 6,
                _ => 0,
            },
            &mut order,
            &mut batches,
        )
        .unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].index_count, 3);
        assert_eq!(batches[1].index_count, 6);
        assert_eq!(batches[0].count, 1);
        assert_eq!(batches[1].count, 1);
    }

    #[test]
    fn a_hole_splits_the_run_and_begin_is_the_slot() {
        let draws = same_material(3);
        let order = vec![0, 1, 2];
        let mut batches = Vec::new();
        let mut resolve = |material: MaterialRef| Some(material.index);
        let mut count = |model| counts(model);
        let range = super::append_runs(
            &draws,
            &order,
            &[0, 2],
            &mut resolve,
            &mut count,
            &mut batches,
        );
        assert_eq!(range, 0..2);
        assert_eq!(batches[0].begin, 0);
        assert_eq!(batches[0].count, 1);
        assert_eq!(batches[1].begin, 2);
        assert_eq!(batches[1].count, 1);
    }

    #[test]
    fn contiguous_survivors_stay_one_batch() {
        let draws = same_material(3);
        let order = vec![0, 1, 2];
        let mut batches = Vec::new();
        let mut resolve = |material: MaterialRef| Some(material.index);
        let mut count = |model| counts(model);
        super::append_runs(
            &draws,
            &order,
            &[0, 1, 2],
            &mut resolve,
            &mut count,
            &mut batches,
        );
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].begin, 0);
        assert_eq!(batches[0].count, 3);
    }

    #[test]
    fn an_empty_shadow_layer_keeps_a_range_without_batches() {
        let draws = draws(1, 0);
        let order = vec![0];
        let local = crate::primitive::bounds(Primitive::Cube);
        let bounds = vec![crate::culling::transform_bounds(local, draws[0].world)];
        let camera = crate::camera::Camera::new();
        let extent = ash::vk::Extent2D {
            width: 1280,
            height: 720,
        };
        let view = crate::culling::frustum_from_matrix(camera.view_proj(extent));
        let miss = crate::culling::LayerCull {
            matrix: Some(glam::Mat4::from_scale(glam::Vec3::splat(0.001))),
            sphere: Some((glam::Vec3::new(100.0, 0.0, 0.0), 1.0)),
        };
        let mut list = super::DrawList::new();
        let mut survivors = Vec::new();
        super::fill_draw_list(
            &draws,
            &order,
            &bounds,
            &view,
            &[crate::culling::LayerCull::none(), miss],
            |material| Some(material.index),
            counts,
            &mut list,
            &mut survivors,
        );
        assert_eq!(list.ranges.len(), 3);
        assert!(
            !list.ranges[0].is_empty(),
            "the cube at the origin is in view"
        );
        assert!(list.ranges[1].is_empty());
        assert!(list.ranges[2].is_empty());
        assert_eq!(list.batches.len(), list.ranges[0].end as usize);
        assert_eq!(list.ranges[1].start, list.ranges[1].end);
        assert_eq!(list.ranges[2].start, list.batches.len() as u32);
    }
}
