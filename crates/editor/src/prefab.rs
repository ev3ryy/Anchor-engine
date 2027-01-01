//! Prefab instance bindings owned beside the edited scene.
//!
//! Bindings are keyed by generational entity handles and survive undo/redo with the scene
//! snapshot; a fresh entity never reuses a live key.

use std::path::{Path, PathBuf};

use scene::Entity;

#[derive(Clone, Debug)]
pub struct PrefabInstanceRecord {
    pub root: Entity,
    /// Absolute path of the prefab file.
    pub source_path: PathBuf,
    /// `(source prefab node id, live entity)` for nodes declared directly by the prefab.
    pub nodes: Vec<(u32, Entity)>,
}

impl PrefabInstanceRecord {
    pub fn node_id(&self, entity: Entity) -> Option<u32> {
        self.nodes
            .iter()
            .find_map(|(id, candidate)| (*candidate == entity).then_some(*id))
    }

    pub fn root_node_id(&self) -> Option<u32> {
        self.node_id(self.root)
    }
}

#[derive(Default, Clone, Debug)]
pub struct PrefabInstances {
    records: Vec<PrefabInstanceRecord>,
}

impl PrefabInstances {
    pub fn clear(&mut self) {
        self.records.clear();
    }

    pub fn insert(&mut self, record: PrefabInstanceRecord) {
        if let Some(existing) = self
            .records
            .iter_mut()
            .find(|candidate| candidate.root == record.root)
        {
            *existing = record;
        } else {
            self.records.push(record);
        }
    }

    pub fn records(&self) -> &[PrefabInstanceRecord] {
        &self.records
    }

    pub fn root(&self, entity: Entity) -> Option<&PrefabInstanceRecord> {
        self.records.iter().find(|record| record.root == entity)
    }

    pub fn containing(&self, entity: Entity) -> Option<&PrefabInstanceRecord> {
        self.records
            .iter()
            .find(|record| record.node_id(entity).is_some())
    }

    pub fn remove(&mut self, root: Entity) -> Option<PrefabInstanceRecord> {
        let index = self.records.iter().position(|record| record.root == root)?;
        Some(self.records.remove(index))
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// Expands a prefab file into `scene` under `anchor` at `pose` and records the instance.
pub fn spawn_prefab_file(
    instances: &mut PrefabInstances,
    scene: &mut scene::Scene,
    path: &Path,
    anchor: Option<Entity>,
    pose: scene::Transform,
) -> Result<Entity, String> {
    let absolute = asset::lexical_absolute(path);
    let (document, bundle) = asset::load_prefab_document(&absolute).map_err(|err| err.to_string())?;
    let directory = absolute.parent().unwrap_or_else(|| Path::new("."));
    let spawned = asset::instantiate_prefab_in(
        scene,
        &document,
        &bundle.assets,
        absolute.file_name().and_then(|name| name.to_str()),
        Some(directory),
        anchor,
        pose,
    )
    .map_err(|err| err.to_string())?;
    for warning in &spawned.warnings {
        eprintln!(
            "prefab component {} skipped: {}",
            warning.component, warning.reason
        );
    }
    instances.insert(PrefabInstanceRecord {
        root: spawned.root,
        source_path: absolute,
        nodes: spawned.nodes,
    });
    Ok(spawned.root)
}
