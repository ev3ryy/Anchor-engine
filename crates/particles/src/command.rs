use std::collections::VecDeque;
use std::sync::Arc;

use scene::Entity;

use crate::budget::Backend;
use crate::{CookedEffect, hash_u32};

pub const MAX_PENDING_COMMANDS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstanceParams {
    pub playing: bool,
    pub tint: [f32; 4],
    pub rate_scale: f32,
    pub time_scale: f32,
    pub size_scale: f32,
}

impl Default for InstanceParams {
    fn default() -> Self {
        Self {
            playing: true,
            tint: [1.0; 4],
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CpuInstanceDesc {
    pub effect: Arc<CookedEffect>,
    pub backend: Backend,
    pub playing: bool,
    /// Component seed; deterministic instances derive their RNG seed from it together with the
    /// game seed, stable order and effect GUID.
    pub seed: u32,
    pub component_seed: u32,
    pub game_seed: u64,
    pub stable_order: u64,
    pub world: glam::Mat4,
    pub tint: [f32; 4],
    pub rate_scale: f32,
    pub time_scale: f32,
    pub size_scale: f32,
    pub entity: Option<Entity>,
    /// `true` for an instance mirrored from a scene `ParticleEmitter` component.
    pub from_component: bool,
}

impl CpuInstanceDesc {
    pub fn new(effect: Arc<CookedEffect>) -> Self {
        let backend = if effect.params.is_deterministic() {
            Backend::CpuDeterministic
        } else {
            Backend::CpuVisual
        };
        Self {
            effect,
            backend,
            playing: true,
            seed: 0,
            component_seed: 0,
            game_seed: 0,
            stable_order: 0,
            world: glam::Mat4::IDENTITY,
            tint: [1.0; 4],
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
            entity: None,
            from_component: false,
        }
    }

    pub fn sanitize(&mut self) {
        if self.component_seed == 0 && self.seed != 0 {
            self.component_seed = self.seed;
        }
        for channel in &mut self.tint {
            if !channel.is_finite() {
                *channel = 1.0;
            }
        }
        self.rate_scale = sanitize_scale(self.rate_scale, 64.0, 1.0);
        self.time_scale = sanitize_scale(self.time_scale, 4.0, 1.0);
        self.size_scale = sanitize_scale(self.size_scale, 1024.0, 1.0);
        if !self.world.is_finite() {
            self.world = glam::Mat4::IDENTITY;
        }
    }
}

pub fn sanitize_scale(value: f32, max: f32, default: f32) -> f32 {
    if !value.is_finite() {
        default
    } else {
        value.clamp(0.0, max)
    }
}

pub fn effective_seed(desc: &CpuInstanceDesc) -> u32 {
    if desc.backend.is_deterministic() {
        crate::rng::deterministic_seed(
            desc.game_seed,
            desc.stable_order,
            desc.component_seed,
            desc.effect.guid,
        )
    } else {
        desc.component_seed
    }
}

#[derive(Clone)]
pub enum ParticleCommand {
    Start {
        instance: u64,
    },
    Stop {
        instance: u64,
    },
    SetPlaying {
        instance: u64,
        playing: bool,
    },
    SetParams {
        instance: u64,
        params: InstanceParams,
    },
    Burst {
        instance: u64,
        emitter: u32,
        count: u32,
    },
    CreateDeterministic {
        id: u64,
        desc: CpuInstanceDesc,
    },
    Remove {
        instance: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pop_due_preserves_out_of_order_commands_until_their_tick() {
        let mut queue = ParticleCommandBuffer::new();
        assert!(queue.push_at(5, ParticleCommand::Start { instance: 2 }));
        assert!(queue.push_at(1, ParticleCommand::Start { instance: 1 }));
        assert!(queue.pop_due(0).is_none());
        assert!(matches!(
            queue.pop_due(1),
            Some(ParticleCommand::Start { instance: 1 })
        ));
        assert!(queue.pop_due(4).is_none());
        assert!(matches!(
            queue.pop_due(5),
            Some(ParticleCommand::Start { instance: 2 })
        ));
        assert!(queue.is_empty());
    }

    #[test]
    fn command_hash_covers_the_full_world_matrix() {
        let effect = std::sync::Arc::new(
            crate::cook_text(crate::document::tests::sample_ron()).unwrap(),
        );
        let mut first = CpuInstanceDesc::new(effect.clone());
        let mut second = CpuInstanceDesc::new(effect);
        first.world = glam::Mat4::from_translation(glam::Vec3::new(1.0, 2.0, 3.0));
        second.world = glam::Mat4::from_translation(glam::Vec3::new(1.0, 2.0, 4.0));
        let mut a = ParticleCommandBuffer::new();
        let mut b = ParticleCommandBuffer::new();
        assert!(a.push_at(
            0,
            ParticleCommand::CreateDeterministic { id: 1, desc: first }
        ));
        assert!(b.push_at(
            0,
            ParticleCommand::CreateDeterministic { id: 1, desc: second }
        ));
        assert_ne!(a.state_hash(), b.state_hash());
    }
}

#[derive(Clone, Debug)]
pub struct QueuedCommand {
    pub tick: u64,
    pub command: ParticleCommand,
}

#[derive(Debug)]
pub struct ParticleCommandBuffer {
    queue: VecDeque<QueuedCommand>,
    next_tick: u64,
    dropped: u64,
}

impl Default for ParticleCommandBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl ParticleCommandBuffer {
    pub fn new() -> Self {
        Self {
            queue: VecDeque::with_capacity(MAX_PENDING_COMMANDS),
            next_tick: 0,
            dropped: 0,
        }
    }

    pub fn set_next_tick(&mut self, tick: u64) {
        self.next_tick = tick;
    }

    pub fn next_tick(&self) -> u64 {
        self.next_tick
    }

    /// Queues a command for the configured next tick. Returns `false` on overflow.
    pub fn push(&mut self, command: ParticleCommand) -> bool {
        let tick = self.next_tick;
        self.push_at(tick, command)
    }

    pub fn push_at(&mut self, tick: u64, command: ParticleCommand) -> bool {
        if self.queue.len() >= MAX_PENDING_COMMANDS {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        self.queue.push_back(QueuedCommand { tick, command });
        true
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.dropped = 0;
        self.next_tick = 0;
    }

    pub fn pending(&self) -> impl Iterator<Item = &QueuedCommand> {
        self.queue.iter()
    }

    pub(crate) fn pop_due(&mut self, tick: u64) -> Option<ParticleCommand> {
        let index = self.queue.iter().position(|queued| queued.tick <= tick)?;
        self.queue.remove(index).map(|queued| queued.command)
    }

    pub fn state_hash(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        absorb_u64(&mut hash, self.next_tick);
        absorb_u64(&mut hash, self.dropped);
        absorb_u64(&mut hash, self.queue.len() as u64);
        for queued in &self.queue {
            absorb_u64(&mut hash, queued.tick);
            hash_command(&mut hash, &queued.command);
        }
        hash
    }
}

fn absorb_u64(hash: &mut u64, value: u64) {
    for byte in value.to_le_bytes() {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

fn absorb_f32(hash: &mut u64, value: f32) {
    absorb_u64(hash, u64::from(value.to_bits()));
}

fn hash_command(hash: &mut u64, command: &ParticleCommand) {
    match command {
        ParticleCommand::Start { instance } => {
            absorb_u64(hash, 1);
            absorb_u64(hash, *instance);
        }
        ParticleCommand::Stop { instance } => {
            absorb_u64(hash, 2);
            absorb_u64(hash, *instance);
        }
        ParticleCommand::SetPlaying { instance, playing } => {
            absorb_u64(hash, 3);
            absorb_u64(hash, *instance);
            absorb_u64(hash, u64::from(*playing));
        }
        ParticleCommand::SetParams { instance, params } => {
            absorb_u64(hash, 4);
            absorb_u64(hash, *instance);
            absorb_u64(hash, u64::from(params.playing));
            for channel in params.tint {
                absorb_f32(hash, channel);
            }
            absorb_f32(hash, params.rate_scale);
            absorb_f32(hash, params.time_scale);
            absorb_f32(hash, params.size_scale);
        }
        ParticleCommand::Burst {
            instance,
            emitter,
            count,
        } => {
            absorb_u64(hash, 5);
            absorb_u64(hash, *instance);
            absorb_u64(hash, u64::from(*emitter));
            absorb_u64(hash, u64::from(*count));
        }
        ParticleCommand::CreateDeterministic { id, desc } => {
            absorb_u64(hash, 6);
            absorb_u64(hash, *id);
            absorb_u64(hash, desc.effect.source_hash);
            for byte in desc.effect.guid.0 {
                absorb_u64(hash, u64::from(byte));
            }
            absorb_u64(
                hash,
                match desc.backend {
                    Backend::CpuDeterministic => 0,
                    Backend::CpuVisual => 1,
                    Backend::Gpu => 2,
                },
            );
            absorb_u64(hash, desc.seed as u64);
            absorb_u64(hash, desc.component_seed as u64);
            absorb_u64(hash, desc.game_seed);
            absorb_u64(hash, desc.stable_order);
            absorb_u64(hash, u64::from(desc.playing));
            absorb_u64(hash, u64::from(desc.from_component));
            absorb_u64(
                hash,
                desc.entity
                    .map_or(0, |entity| entity.packed().wrapping_add(1)),
            );
            for channel in desc.tint {
                absorb_f32(hash, channel);
            }
            absorb_f32(hash, desc.rate_scale);
            absorb_f32(hash, desc.time_scale);
            absorb_f32(hash, desc.size_scale);
            for value in desc.world.to_cols_array() {
                absorb_f32(hash, value);
            }
        }
        ParticleCommand::Remove { instance } => {
            absorb_u64(hash, 7);
            absorb_u64(hash, *instance);
        }
    }
    // Keep the hash sensitive to the shape even when fields collide.
    absorb_u64(hash, hash_u32(1, 2, 3, 4) as u64);
}

impl std::fmt::Debug for ParticleCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Start { instance } => write!(f, "Start({instance})"),
            Self::Stop { instance } => write!(f, "Stop({instance})"),
            Self::SetPlaying { instance, playing } => {
                write!(f, "SetPlaying({instance}, {playing})")
            }
            Self::SetParams { instance, params } => {
                write!(f, "SetParams({instance}, {:?})", params)
            }
            Self::Burst {
                instance,
                emitter,
                count,
            } => write!(f, "Burst({instance}, {emitter}, {count})"),
            Self::CreateDeterministic { id, desc } => {
                write!(
                    f,
                    "CreateDeterministic({id}, {})",
                    desc.effect.guid.canonical()
                )
            }
            Self::Remove { instance } => write!(f, "Remove({instance})"),
        }
    }
}
