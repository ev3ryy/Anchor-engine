use scene::{Entity, Vec3};

use crate::body::Pose;
use crate::{Error, TICK_INTERVAL, shape};

/// Capsule geometry, copied from [`scene::Character`] so the tick path never touches the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterTuning {
    pub height: f32,
    pub radius: f32,
}

impl From<scene::Character> for CharacterTuning {
    fn from(character: scene::Character) -> Self {
        Self {
            height: character.height,
            radius: character.radius,
        }
    }
}

/// What the engine tracks for a character between ticks. The velocity is whatever the project set
/// through [`BodyCommand::CharacterVelocity`](crate::BodyCommand::CharacterVelocity) last tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterState {
    /// Feet position in world space. Jolt's humanoid shape has its origin at the feet.
    pub position: Vec3,
    pub velocity: Vec3,
    pub on_ground: bool,
}

impl CharacterState {
    pub fn new(position: Vec3) -> Self {
        Self {
            position,
            velocity: Vec3::ZERO,
            on_ground: false,
        }
    }
}

/// What the app reads to place a camera: the feet, a point above them, and whether the capsule is
/// standing on something.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterPose {
    pub position: Vec3,
    pub on_ground: bool,
}

/// One character mirrored from a scene entity.
pub(crate) struct CharacterEntry {
    pub entity: Entity,
    pub id: oxijolt::CharacterId,
    pub tuning: CharacterTuning,
    pub state: CharacterState,
    /// Feet before the last step, so a frame between ticks can blend the two.
    pub previous: Vec3,
    /// The feet pose physics last wrote to the scene, used to detect edits made elsewhere.
    pub last_pose: Pose,
    /// What the last write-back left in the scene, which may be a blend; see `BodyEntry::written`.
    pub written: Pose,
}

impl CharacterEntry {
    pub(crate) fn pose(&self) -> CharacterPose {
        CharacterPose {
            position: self.state.position,
            on_ground: self.state.on_ground,
        }
    }
}

/// Gravity the controller presses characters on their support with. It is not added to the
/// velocity; the engine never accelerates a character. Jolt uses it only to keep a character on
/// the ground it stands on, so it is the world's downward direction, not a movement rule.
pub const CHARACTER_GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);

pub(crate) fn create(
    world: &mut oxijolt::PhysicsWorld,
    entity: Entity,
    tuning: &CharacterTuning,
    feet: Vec3,
) -> Result<oxijolt::CharacterId, Error> {
    if !feet.is_finite() {
        return Err(Error::Invalid("character pose is not finite"));
    }
    let settings = oxijolt::CharacterSettings::humanoid(tuning.height, tuning.radius)?
        .user_data(entity.packed());
    let id = world.create_character(
        &settings,
        shape::rvec3(feet),
        shape::quat(scene::Quat::IDENTITY),
    )?;
    // A new character reports `InAir` until its contacts are first found, and stick-to-floor
    // only acts on a character that was supported before the update.
    world.refresh_character_contacts(id, &oxijolt::QueryFilter::new())?;
    Ok(id)
}

/// Runs one tick of one character: set the velocity the project asked for, move, read back.
pub(crate) fn update(
    world: &mut oxijolt::PhysicsWorld,
    entry: &mut CharacterEntry,
    velocity: Vec3,
) -> Result<(), Error> {
    if !velocity.is_finite() {
        return Err(Error::Invalid("character velocity is not finite"));
    }
    {
        let mut character = world.character_mut(entry.id)?;
        character.set_linear_velocity(shape::vec3(velocity))?;
    }
    entry.previous = entry.state.position;
    world.update_character(
        entry.id,
        TICK_INTERVAL,
        shape::vec3(CHARACTER_GRAVITY),
        &oxijolt::ExtendedUpdateSettings::default(),
        &oxijolt::QueryFilter::new(),
    )?;
    let character = world.character(entry.id)?;
    entry.state.position = shape::scene_rvec3(character.position());
    entry.state.velocity = velocity;
    entry.state.on_ground = character.ground_state() == oxijolt::GroundState::OnGround;
    Ok(())
}

/// Feet for a frame drawn between ticks: `alpha` of the way from the last tick to this one.
pub(crate) fn blended_position(entry: &CharacterEntry, alpha: f32) -> Vec3 {
    entry.previous.lerp(entry.state.position, alpha)
}
