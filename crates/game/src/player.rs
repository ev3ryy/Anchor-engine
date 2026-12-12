/// Turns per-frame input into one [`physics::UserCmd`].
///
/// The view is accumulated here rather than read from the camera, so releasing the mouse or
/// pausing does not snap the character around. Pitch is bounded by the same limit the controller
/// clamps to.
pub(crate) struct InputSampler {
    yaw: f32,
    pitch: f32,
    cmd: physics::UserCmd,
}

impl InputSampler {
    pub(crate) fn new() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            cmd: physics::UserCmd::EMPTY,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.yaw = 0.0;
        self.pitch = 0.0;
        self.cmd = physics::UserCmd::EMPTY;
    }

    pub(crate) fn sample(
        &mut self,
        input: &input::Input,
        bindings: &crate::Bindings,
        look: bool,
        keyboard_captured: bool,
    ) {
        if look {
            let delta = input.mouse_delta();
            self.yaw += delta[0] * bindings.look_sensitivity;
            self.pitch = (self.pitch - delta[1] * bindings.look_sensitivity)
                .clamp(-physics::PITCH_LIMIT, physics::PITCH_LIMIT);
        }

        let mut axis = [0.0; 2];
        let mut buttons = physics::Buttons::NONE;
        if !keyboard_captured {
            if input.key(bindings.forward) {
                axis[1] += 1.0;
            }
            if input.key(bindings.back) {
                axis[1] -= 1.0;
            }
            if input.key(bindings.right) {
                axis[0] += 1.0;
            }
            if input.key(bindings.left) {
                axis[0] -= 1.0;
            }
            if input.key(bindings.jump) {
                buttons = buttons.with(physics::Buttons::JUMP);
            }
            if input.key(bindings.sprint) || input.key(input::Key::ShiftRight) {
                buttons = buttons.with(physics::Buttons::SPRINT);
            }
        }

        self.cmd.view = [self.yaw, self.pitch];
        self.cmd.move_axis = axis;
        self.cmd.buttons = buttons;
    }

    pub(crate) fn command(&self) -> physics::UserCmd {
        self.cmd
    }

    pub(crate) fn view(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }

    /// Overwrites the accumulated view, so a project that drives the camera itself keeps the
    /// command and the camera on the same angles.
    pub(crate) fn set_view(&mut self, view: [f32; 2]) {
        self.yaw = view[0];
        self.pitch = view[1].clamp(-physics::PITCH_LIMIT, physics::PITCH_LIMIT);
        self.cmd.view = [self.yaw, self.pitch];
    }
}
