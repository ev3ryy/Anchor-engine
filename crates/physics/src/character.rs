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
    let position = {
        let character = world.character(entry.id)?;
        entry.state.position = shape::scene_rvec3(character.position());
        entry.state.on_ground = character.ground_state() == oxijolt::GroundState::OnGround;
        entry.state.position
    };
    // Jolt resolves displacement against contacts but keeps the requested velocity. Store the
    // velocity that actually got through walls and ceilings, so the next tick and snapshots see
    // the same physical state the capsule has. Walkable slopes and stairs are excluded by the
    // horizontal progress test: Jolt's stair walk can finish its forward step after touching a
    // riser, and that contact must not cancel the speed.
    let contacts = world.character(entry.id)?.active_contacts();
    entry.state.velocity =
        resolved_velocity(velocity, entry.previous, position, &contacts, TICK_INTERVAL);
    Ok(())
}

fn resolved_velocity(
    velocity: Vec3,
    previous: Vec3,
    position: Vec3,
    contacts: &[oxijolt::CharacterContact],
    dt: f32,
) -> Vec3 {
    let mut resolved = velocity;
    let horizontal = Vec3::new(velocity.x, 0.0, velocity.z);
    let intended = horizontal * dt;
    let intended_len = intended.length();
    let achieved = Vec3::new(position.x - previous.x, 0.0, position.z - previous.z);
    let blocked_horizontally =
        intended_len > 1.0e-6 && achieved.dot(intended) / (intended_len * intended_len) < 0.99;

    for contact in contacts {
        if !contact.had_collision || contact.was_discarded || contact.is_sensor {
            continue;
        }
        let normal = shape::scene_vec3(contact.contact_normal);
        let horizontal_normal = Vec3::new(normal.x, 0.0, normal.z);
        let against_wall = blocked_horizontally
            && horizontal_normal.length_squared() > 1.0e-6
            && horizontal.dot(horizontal_normal) < 0.0;
        let against_ceiling = normal.y < -0.5 && resolved.y > 0.0;
        if !against_wall && !against_ceiling {
            continue;
        }
        let into = resolved.dot(normal);
        if into < 0.0 {
            resolved -= normal * into;
        }
    }
    resolved
}

/// Attempts to change a capsule's height around its fixed feet. Returns whether the new shape fit.
pub(crate) fn resize(
    world: &mut oxijolt::PhysicsWorld,
    entry: &mut CharacterEntry,
    height: f32,
) -> Result<bool, Error> {
    if !height.is_finite() || height <= entry.tuning.radius * 2.0 || height > 16.0 {
        return Ok(false);
    }
    if (height - entry.tuning.height).abs() <= 1.0e-5 {
        return Ok(true);
    }
    let shape =
        oxijolt::Shape::new_capsule(height * 0.5 - entry.tuning.radius, entry.tuning.radius)?;
    let old_height = entry.tuning.height;
    let mut character = world.character_mut(entry.id)?;
    let old_offset = shape::vec3(Vec3::new(0.0, old_height * 0.5, 0.0));
    character.set_shape_offset(shape::vec3(Vec3::new(0.0, height * 0.5, 0.0)))?;
    // Character contacts keep a small padding, so touching the floor is not a penetration.
    // Blocks that truly overlap by more than this tolerance still reject the growth.
    let fits = match character.set_shape(&shape, 0.02, &oxijolt::QueryFilter::new()) {
        Ok(fits) => fits,
        Err(err) => {
            let _ = character.set_shape_offset(old_offset);
            return Err(err.into());
        }
    };
    if fits {
        entry.tuning.height = height;
    } else {
        character.set_shape_offset(old_offset)?;
    }
    Ok(fits)
}

/// Feet for a frame drawn between ticks: `alpha` of the way from the last tick to this one.
pub(crate) fn blended_position(entry: &CharacterEntry, alpha: f32) -> Vec3 {
    entry.previous.lerp(entry.state.position, alpha)
}
