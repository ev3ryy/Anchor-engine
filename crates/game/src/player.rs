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

const PITCH_LIMIT: f32 = std::f32::consts::FRAC_PI_2 - 1.0e-3;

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
        look: bool,
        keyboard_captured: bool,
        sensitivity: f32,
    ) {
        if look {
            let delta = input.mouse_delta();
            self.yaw += delta[0] * sensitivity;
            self.pitch = (self.pitch - delta[1] * sensitivity).clamp(-PITCH_LIMIT, PITCH_LIMIT);
        }

        let mut axis = [0.0; 2];
        let mut buttons = physics::Buttons::NONE;
        if !keyboard_captured {
            if input.key(input::Key::W) {
                axis[1] += 1.0;
            }
            if input.key(input::Key::S) {
                axis[1] -= 1.0;
            }
            if input.key(input::Key::D) {
                axis[0] += 1.0;
            }
            if input.key(input::Key::A) {
                axis[0] -= 1.0;
            }
            if input.key(input::Key::Space) {
                buttons = buttons.with(physics::Buttons::JUMP);
            }
            if input.key(input::Key::ShiftLeft) || input.key(input::Key::ShiftRight) {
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
}
