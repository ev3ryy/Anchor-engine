/// The free-fly editor camera plus the scene camera the game renders from.
pub struct Viewer {
    pub free: render::Camera,
    /// Saved game camera, restored from the scene document.
    pub game: Option<scene::Entity>,
}

impl Viewer {
    pub fn new() -> Self {
        Self {
            free: render::Camera::new(),
            game: None,
        }
    }

    /// Full-flight controls. `looking` requires the right mouse button; `keyboard_captured` is set
    /// while egui owns the keyboard.
    pub fn drive(&mut self, input: &input::Input, dt: f32, looking: bool, keyboard_captured: bool) {
        let mut wish = [0.0; 3];
        if !keyboard_captured {
            let ctrl = input.key(input::Key::ControlLeft) || input.key(input::Key::ControlRight);
            if input.key(input::Key::D) && !ctrl {
                wish[0] += 1.0;
            }
            if input.key(input::Key::A) {
                wish[0] -= 1.0;
            }
            if input.key(input::Key::E) {
                wish[1] += 1.0;
            }
            if input.key(input::Key::Q) {
                wish[1] -= 1.0;
            }
            if input.key(input::Key::W) {
                wish[2] += 1.0;
            }
            if input.key(input::Key::S) && !ctrl {
                wish[2] -= 1.0;
            }
        }

        let look = if looking {
            input.mouse_delta()
        } else {
            [0.0, 0.0]
        };
        let boost = if input.key(input::Key::ShiftLeft) || input.key(input::Key::ShiftRight) {
            4.0
        } else {
            1.0
        };
        self.free.scroll_speed(input.scroll()[1]);
        self.free.fly(wish, look, dt, boost);
    }

    /// The saved game camera if it still exists, otherwise the first camera in entity order.
    pub fn active_game(&self, scene: &scene::Scene) -> Option<scene::Entity> {
        if let Some(entity) = self.game
            && scene
                .get::<scene::Camera>(entity)
                .ok()
                .flatten()
                .is_some()
        {
            return Some(entity);
        }
        scene
            .iter::<scene::Camera>()
            .map(|(entity, _)| entity)
            .min_by_key(|entity| entity.index())
    }

    /// Places the free camera exactly, for a first-person view driven by a character controller.
    pub fn apply_character(&mut self, eye: scene::Vec3, view: [f32; 2]) {
        self.free.set_pose(eye, view[0], view[1]);
    }

    /// Places the free camera on the game camera. Does nothing while stopped, so the editor keeps
    /// its own view outside play mode.
    pub fn apply_game(&mut self, scene: &scene::Scene, active: bool) {
        if !active {
            return;
        }
        let Some(entity) = self.active_game(scene) else {
            return;
        };
        let Ok(world) = scene.world(entity) else {
            return;
        };
        let Some(camera) = scene.get::<scene::Camera>(entity).ok().flatten().copied() else {
            return;
        };
        let (_, rotation, translation) = world.to_scale_rotation_translation();
        let forward = rotation * scene::Vec3::NEG_Z;
        let yaw = forward.x.atan2(-forward.z);
        let pitch = forward.y.clamp(-1.0, 1.0).asin();
        self.free.set_pose(translation, yaw, pitch);
        self.free.set_lens(camera.fov_y, camera.near, camera.far);
    }
}
