/// Simulation state driven by the Play/Pause/Stop controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

pub struct Playback {
    pub state: PlaybackState,
    /// Scene as it was when Play started; Stop restores it.
    snapshot: Option<scene::Scene>,
}

impl Playback {
    pub fn new() -> Self {
        Self {
            state: PlaybackState::Stopped,
            snapshot: None,
        }
    }

    pub fn playing(&self) -> bool {
        self.state == PlaybackState::Playing
    }

    /// Changes state and returns true when the physics world must be rebuilt.
    ///
    /// Entering Play snapshots the scene, so Stop can put every body back where it started; both
    /// transitions invalidate the bodies created from the old poses.
    pub fn set(&mut self, scene: &mut scene::Scene, next: PlaybackState) -> bool {
        if next == self.state {
            return false;
        }
        let entering =
            self.state == PlaybackState::Stopped && next == PlaybackState::Playing;
        if entering {
            self.snapshot = Some(scene.snapshot());
        }
        let rebuild = entering || next == PlaybackState::Stopped;
        if next == PlaybackState::Stopped
            && let Some(snapshot) = self.snapshot.take()
        {
            scene.restore(snapshot);
        }
        self.state = next;
        rebuild
    }

    /// Drops the snapshot, for a scene that was replaced wholesale.
    pub fn reset(&mut self) {
        self.state = PlaybackState::Stopped;
        self.snapshot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene_with_cube() -> (scene::Scene, scene::Entity) {
        let mut scene = scene::Scene::new();
        let entity = scene.spawn();
        scene.insert(entity, scene::Name::new("Cube")).unwrap();
        scene
            .set_local_position(entity, scene::Vec3::new(1.0, 2.0, 3.0))
            .unwrap();
        scene.update();
        (scene, entity)
    }

    #[test]
    fn play_snapshots_and_stop_restores_the_scene() {
        let (mut scene, entity) = scene_with_cube();
        let mut playback = Playback::new();
        assert_eq!(playback.state, PlaybackState::Stopped);

        assert!(playback.set(&mut scene, PlaybackState::Playing));
        assert_eq!(playback.state, PlaybackState::Playing);
        assert!(playback.playing());
        let spawned = scene.spawn();
        scene
            .set_local_position(entity, scene::Vec3::new(9.0, 9.0, 9.0))
            .unwrap();
        scene.despawn(entity).unwrap();
        scene.update();
        assert_eq!(scene.live_entities().count(), 1);
        assert!(scene.find_named("Cube").is_none());
        assert!(scene.local(spawned).is_ok());

        assert!(!playback.set(&mut scene, PlaybackState::Paused));
        assert_eq!(playback.state, PlaybackState::Paused);
        assert!(!playback.playing());
        assert!(!playback.set(&mut scene, PlaybackState::Playing));
        assert_eq!(playback.state, PlaybackState::Playing);

        assert!(playback.set(&mut scene, PlaybackState::Stopped));
        assert_eq!(playback.state, PlaybackState::Stopped);
        assert!(!playback.playing());
        assert_eq!(scene.live_entities().count(), 1);
        assert!(scene.local(spawned).is_err());
        let restored = scene.find_named("Cube").expect("snapshot restored the cube");
        assert_eq!(
            scene.local(restored).unwrap().translation,
            scene::Vec3::new(1.0, 2.0, 3.0)
        );
        assert!(!playback.set(&mut scene, PlaybackState::Stopped));
    }

    #[test]
    fn reset_discards_the_snapshot() {
        let (mut scene, entity) = scene_with_cube();
        let mut playback = Playback::new();
        playback.set(&mut scene, PlaybackState::Playing);
        scene
            .set_local_position(entity, scene::Vec3::new(4.0, 5.0, 6.0))
            .unwrap();
        scene.update();
        playback.reset();
        assert_eq!(playback.state, PlaybackState::Stopped);
        assert!(!playback.set(&mut scene, PlaybackState::Stopped));
        assert_eq!(
            scene.local(entity).unwrap().translation,
            scene::Vec3::new(4.0, 5.0, 6.0)
        );
    }
}
