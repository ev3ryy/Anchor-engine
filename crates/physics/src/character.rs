use scene::{Entity, Vec3};

use crate::body::Pose;
use crate::{Error, TICK_INTERVAL, UserCmd, shape};

/// Movement tuning, copied from [`scene::Character`] so the tick path never touches the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterTuning {
    pub height: f32,
    pub radius: f32,
    pub eye_height: f32,
    pub walk_speed: f32,
    pub sprint_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
}

impl From<scene::Character> for CharacterTuning {
    fn from(character: scene::Character) -> Self {
        Self {
            height: character.height,
            radius: character.radius,
            eye_height: character.eye_height,
            walk_speed: character.walk_speed,
            sprint_speed: character.sprint_speed,
            jump_speed: character.jump_speed,
            gravity: character.gravity,
        }
    }
}

/// Controller state that survives a tick and participates in the replay hash.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterState {
    /// Feet position in world space. Jolt's humanoid shape has its origin at the feet.
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub vertical_velocity: f32,
    pub on_ground: bool,
}

impl CharacterState {
    pub fn new(position: Vec3) -> Self {
        Self {
            position,
            yaw: 0.0,
            pitch: 0.0,
            vertical_velocity: 0.0,
            on_ground: false,
        }
    }

    /// Eye position, which is what a first-person camera wants.
    pub fn eye(&self, tuning: &CharacterTuning) -> Vec3 {
        self.position + Vec3::Y * tuning.eye_height
    }
}

/// What the app reads to place a first-person camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterPose {
    pub eye: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}

/// Largest pitch the controller accepts, in radians. Input sampling clamps to the same limit so
/// the accumulated view never sits outside it.
pub const PITCH_LIMIT: f32 = std::f32::consts::FRAC_PI_2 - 1.0e-3;

/// Turns one command into a desired linear velocity and updates the controller state.
///
/// Pure: same state and same command give the same velocity, with no clock, no RNG and no
/// allocation. Gravity is integrated here because Jolt's `update_character` only presses the
/// character against its support; it never adds to the velocity it is given.
pub fn process_user_cmd(
    state: &mut CharacterState,
    cmd: &UserCmd,
    tuning: &CharacterTuning,
) -> Vec3 {
    state.yaw = cmd.view[0];
    state.pitch = cmd.view[1].clamp(-PITCH_LIMIT, PITCH_LIMIT);

    let (sin_yaw, cos_yaw) = state.yaw.sin_cos();
    // Yaw 0 looks down -Z, matching `glam::Mat4::look_to_rh` and the camera's view matrix.
    let forward = Vec3::new(-sin_yaw, 0.0, -cos_yaw);
    let right = Vec3::new(cos_yaw, 0.0, -sin_yaw);

    let mut wish = forward * cmd.move_axis[1] + right * cmd.move_axis[0];
    wish.y = 0.0;
    if wish.length_squared() > 1.0 {
        wish = wish.normalize();
    }
    let speed = if cmd.buttons.contains(crate::Buttons::SPRINT) {
        tuning.sprint_speed
    } else {
        tuning.walk_speed
    };
    let horizontal = wish * speed;

    if state.on_ground && cmd.buttons.contains(crate::Buttons::JUMP) {
        state.vertical_velocity = tuning.jump_speed;
        state.on_ground = false;
    } else if !state.on_ground {
        state.vertical_velocity -= tuning.gravity * TICK_INTERVAL;
    }

    Vec3::new(horizontal.x, state.vertical_velocity, horizontal.z)
}

/// One character mirrored from a scene entity.
pub(crate) struct CharacterEntry {
    pub entity: Entity,
    pub id: oxijolt::CharacterId,
    pub tuning: CharacterTuning,
    pub state: CharacterState,
    /// The feet pose physics last wrote to the scene, used to detect edits made elsewhere.
    pub last_pose: Pose,
}

impl CharacterEntry {
    pub(crate) fn pose(&self) -> CharacterPose {
        CharacterPose {
            eye: self.state.eye(&self.tuning),
            yaw: self.state.yaw,
            pitch: self.state.pitch,
            on_ground: self.state.on_ground,
        }
    }
}

pub(crate) fn create(
    world: &mut oxijolt::PhysicsWorld,
    entity: Entity,
    tuning: &CharacterTuning,
    feet: Vec3,
    yaw: f32,
) -> Result<oxijolt::CharacterId, Error> {
    if !feet.is_finite() || !yaw.is_finite() {
        return Err(Error::Invalid("character pose is not finite"));
    }
    let settings = oxijolt::CharacterSettings::humanoid(tuning.height, tuning.radius)?
        .user_data(entity.packed());
    let rotation = scene::Quat::from_rotation_y(yaw);
    let id = world.create_character(&settings, shape::rvec3(feet), shape::quat(rotation))?;
    // A new character reports `InAir` until its contacts are first found, and stick-to-floor
    // only acts on a character that was supported before the update.
    world.refresh_character_contacts(id, &oxijolt::QueryFilter::new())?;
    Ok(id)
}

/// Runs one tick of the controller: set the velocity, move, then read back the result.
pub(crate) fn update(
    world: &mut oxijolt::PhysicsWorld,
    entry: &mut CharacterEntry,
    cmd: &UserCmd,
) -> Result<(), Error> {
    let velocity = process_user_cmd(&mut entry.state, cmd, &entry.tuning);
    {
        let mut character = world.character_mut(entry.id)?;
        character.set_linear_velocity(shape::vec3(velocity))?;
    }
    world.update_character(
        entry.id,
        TICK_INTERVAL,
        shape::vec3(Vec3::new(0.0, -entry.tuning.gravity, 0.0)),
        &oxijolt::ExtendedUpdateSettings::default(),
        &oxijolt::QueryFilter::new(),
    )?;
    let character = world.character(entry.id)?;
    entry.state.position = shape::scene_rvec3(character.position());
    entry.state.on_ground = character.ground_state() == oxijolt::GroundState::OnGround;
    Ok(())
}
