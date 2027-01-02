//! Generic character movement helper driven by a project command payload.
//!
//! The project command type lives in [`crate::TickInput`], filled once per tick from each live
//! client's queue on the server and with the local owner command in prediction. [`movement_system`]
//! is an optional helper for commands built on [`crate::BaseCommand`]: it uses configurable raw
//! button masks and has no hard-coded game bindings. Projects with their own controller can ignore
//! this module and read their own command type from [`crate::TickInput`].

use std::collections::BTreeMap;

use physics::{BodyCommand, TICK_INTERVAL};
use scene::Vec3;

use crate::{
    BaseCommand, NetId, NetState, Schedule, Simulation, TickContext, TickPhase,
};

/// Commands for the current tick keyed by player `NetId`. The server fills it once per tick from
/// each live client's input queue; prediction fills it with the local owner's command.
#[derive(Clone, Debug)]
pub struct TickInput<C> {
    commands: BTreeMap<NetId, C>,
}

impl<C> Default for TickInput<C> {
    fn default() -> Self {
        Self {
            commands: BTreeMap::new(),
        }
    }
}

impl<C> TickInput<C> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.commands.clear();
    }

    pub fn set(&mut self, id: NetId, command: C) {
        self.commands.insert(id, command);
    }

    pub fn get(&self, id: NetId) -> Option<&C> {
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

    /// Commands in ascending `NetId` order; deterministic iteration for systems.
    pub fn iter(&self) -> impl Iterator<Item = (NetId, &C)> + '_ {
        self.commands.iter().map(|(id, command)| (*id, command))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementConfig {
    pub walk_speed: f32,
    pub sprint_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    /// Downward velocity pressed on grounded characters so they stay glued to slopes.
    pub ground_stick: f32,
    /// Raw command button bit that requests sprinting; zero disables sprinting.
    pub sprint_button: u32,
    /// Raw command button bit that requests a jump; zero disables jumping.
    pub jump_button: u32,
}

impl Default for MovementConfig {
    fn default() -> Self {
        Self {
            walk_speed: 5.0,
            sprint_speed: 8.0,
            jump_speed: 5.0,
            gravity: 9.81,
            ground_stick: 0.25,
            sprint_button: 0,
            jump_button: 0,
        }
    }
}

fn command_velocity(
    command: BaseCommand,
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
    let sprinting =
        config.sprint_button != 0 && command.buttons & config.sprint_button != 0;
    let speed = if sprinting {
        config.sprint_speed
    } else {
        config.walk_speed
    };
    let mut velocity = direction * speed;

    let wants_jump = config.jump_button != 0
        && (command.pressed & config.jump_button != 0
            || command.buttons & config.jump_button != 0);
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
    let input = ctx.resources.get::<TickInput<BaseCommand>>();
    for (id, entity) in state.ids().iter() {
        if !ctx
            .scene
            .has::<scene::Character>(entity)
            .unwrap_or(false)
        {
            continue;
        }
        let command = input
            .and_then(|input| input.get(id))
            .copied()
            .unwrap_or_default();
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
    type Command = BaseCommand;

    fn build_schedule(&self) -> Schedule {
        Schedule::new().add_predicted_tick_in(TickPhase::Movement, movement_system)
    }
}

