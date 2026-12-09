/// Simulation state driven by the Play/Pause/Stop controls.
pub struct Playback {
    pub state: editor::PlaybackState,
    /// Scene as it was when Play started; Stop restores it.
    snapshot: Option<scene::Scene>,
}

impl Playback {
    pub fn new() -> Self {
        Self {
            state: editor::PlaybackState::Stopped,
            snapshot: None,
        }
    }

    pub fn playing(&self) -> bool {
        self.state == editor::PlaybackState::Playing
    }

    /// Changes state and returns true when the physics world must be rebuilt.
    ///
    /// Entering Play snapshots the scene, so Stop can put every body back where it started; both
    /// transitions invalidate the bodies created from the old poses.
    pub fn set(&mut self, scene: &mut scene::Scene, next: editor::PlaybackState) -> bool {
        if next == self.state {
            return false;
        }
        let entering = self.state == editor::PlaybackState::Stopped
            && next == editor::PlaybackState::Playing;
        if entering {
            self.snapshot = Some(scene.snapshot());
        }
        let rebuild = entering || next == editor::PlaybackState::Stopped;
        if next == editor::PlaybackState::Stopped
            && let Some(snapshot) = self.snapshot.take()
        {
            scene.restore(snapshot);
        }
        self.state = next;
        rebuild
    }

    /// Drops the snapshot, for a scene that was replaced wholesale.
    pub fn reset(&mut self) {
        self.state = editor::PlaybackState::Stopped;
        self.snapshot = None;
    }
}
