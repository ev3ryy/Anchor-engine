//! Deterministic character movement from [`UserCmd`] shared by server and client prediction.
//!
//! The system runs in [`crate::TickPhase::Movement`] and is part of the prediction whitelist when
//! a project registers it with [`crate::Schedule::add_predicted_tick_in`]. It only reads the
//! player's command, the character's previous velocity and grounding from physics, and writes one
//! `CharacterVelocity` per character in ascending `NetId` order. No wall-clock time, hash iteration
//! or allocation enters the tick. Not scriptable: movement is shared Rust simulation, not Lua.

use std::collections::BTreeMap;

use physics::{BodyCommand, TICK_INTERVAL};
use scene::Vec3;

use crate::{
    BUTTON_JUMP, BUTTON_SPRINT, NetId, NetState, Schedule, Simulation, TickContext, TickPhase,
    UserCmd,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementConfig {
    pub walk_speed: f32,
    pub sprint_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    /// Downward velocity pressed on grounded characters so they stay glued to slopes.
    pub ground_stick: f32,
}

impl Default for MovementConfig {
    fn default() -> Self {
        Self {
            walk_speed: 5.0,
            sprint_speed: 8.0,
            jump_speed: 5.0,
            gravity: 9.81,
            ground_stick: 0.25,
        }
    }
}

/// Commands for the current tick keyed by player `NetId`. The server fills it once per tick from
/// each live client's input queue; prediction fills it with the local owner's command.
#[derive(Clone, Debug, Default)]
pub struct MovementInput {
    commands: BTreeMap<NetId, UserCmd>,
}

impl MovementInput {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.commands.clear();
    }

    pub fn set(&mut self, id: NetId, command: UserCmd) {
        self.commands.insert(id, command);
    }

    pub fn get(&self, id: NetId) -> Option<&UserCmd> {
        self.commands.get(&id)
    }

    pub fn remove(&mut self, id: NetId) {
        self.commands.remove(&id);
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Commands in ascending `NetId` order; deterministic iteration for action systems.
    pub fn iter(&self) -> impl Iterator<Item = (NetId, UserCmd)> + '_ {
        self.commands.iter().map(|(id, command)| (*id, *command))
    }
}

fn command_velocity(
    command: UserCmd,
    previous: Vec3,
    on_ground: bool,
    config: &MovementConfig,
) -> Vec3 {
    let [strafe, forward] = command.move_axes();
    let yaw = command.yaw_radians();
    let forward_axis = Vec3::new(yaw.sin(), 0.0, -yaw.cos());
    let right_axis = Vec3::new(yaw.cos(), 0.0, yaw.sin());
    let mut direction = right_axis * strafe + forward_axis * forward;
    let horizontal = direction.length();
    if horizontal > 1.0 {
        direction /= horizontal;
    }
    let speed = if command.buttons & BUTTON_SPRINT != 0 {
        config.sprint_speed
    } else {
        config.walk_speed
    };
    let mut velocity = direction * speed;

    let wants_jump = command.pressed & BUTTON_JUMP != 0 || command.buttons & BUTTON_JUMP != 0;
    let vertical = if on_ground {
        if wants_jump {
            config.jump_speed
        } else if previous.y > 0.0 {
            (previous.y - config.gravity * TICK_INTERVAL).max(0.0)
        } else {
            -config.ground_stick
        }
    } else {
        previous.y - config.gravity * TICK_INTERVAL
    };
    velocity.y = vertical;
    velocity
}

/// Applies one tick of movement to every character entity whose `NetId` is registered in
/// [`NetState`], in ascending `NetId` order. Missing input is an empty command with no sequence.
pub fn movement_system(ctx: &mut TickContext<'_>) {
    let config = ctx
        .resources
        .get::<MovementConfig>()
        .copied()
        .unwrap_or_default();
    let Some(state) = ctx.resources.get::<NetState>() else {
        return;
    };
    let input = ctx.resources.get::<MovementInput>();
    for (id, entity) in state.ids().iter() {
        if !ctx
            .scene
            .has::<scene::Character>(entity)
            .unwrap_or(false)
        {
            continue;
        }
        let command = input.and_then(|input| input.get(id)).copied().unwrap_or_default();
        let previous = ctx
            .physics
            .character_velocity(entity)
            .unwrap_or(Vec3::ZERO);
        let on_ground = ctx
            .physics
            .character_on_ground(entity)
            .unwrap_or(false);
        let velocity = command_velocity(command, previous, on_ground, &config);
        ctx.out.push(BodyCommand::CharacterVelocity { entity, velocity });
    }
}

/// Minimal shared simulation with the predicted movement system, useful as a base schedule.
pub struct MovementSimulation;

impl Simulation for MovementSimulation {
    fn build_schedule(&self) -> Schedule {
        Schedule::new().add_predicted_tick_in(TickPhase::Movement, movement_system)
    }
}

