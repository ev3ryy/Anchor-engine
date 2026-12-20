#[allow(unused_imports)]
pub use runtime::{Playback, PlaybackState};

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
