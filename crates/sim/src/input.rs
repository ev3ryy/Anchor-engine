//! Player input commands shared by the server queue, client prediction and the wire format.
//!
//! `UserCmd` carries only intent: quantized movement axes, view angles, buttons and the view time
//! used by later lag compensation. It never carries position, velocity, a target or damage. This
//! module has no transport dependency; the bytes are a compact bounded packet payload the client
//! sends over an unreliable net lane. Not scriptable: player input is an untrusted network
//! boundary, never a server Lua call.

use std::collections::BTreeMap;
use std::fmt;

pub const BUTTON_FIRE: u32 = 1 << 0;
pub const BUTTON_INTERACT: u32 = 1 << 1;
pub const BUTTON_JUMP: u32 = 1 << 2;
pub const BUTTON_CROUCH: u32 = 1 << 3;
pub const BUTTON_SPRINT: u32 = 1 << 4;
pub const BUTTON_USE: u32 = 1 << 5;
pub const BUTTON_RELOAD: u32 = 1 << 6;

/// Commands repeated in every input packet. Losing one packet is healed by the next one carrying
/// the same sequences, so input never goes over the reliable channel.
pub const MAX_COMMANDS_PER_PACKET: usize = 24;
/// Server-side default for how many commands ahead of the expected sequence are kept.
pub const DEFAULT_MAX_INPUT_PENDING: usize = 8;
/// Server-side default for how far ahead of the expected sequence a packet may place commands.
pub const DEFAULT_MAX_INPUT_AHEAD: u32 = 64;
/// Server-side default for empty ticks tolerated before a missing sequence is skipped forever.
pub const DEFAULT_MISSING_WAIT_TICKS: u32 = 2;

const PACKET_VERSION: u8 = 1;
const PACKET_HEADER_BYTES: usize = 6;
const COMMAND_BYTES: usize = 27;
const MAX_PITCH: i16 = 16_384;
const MAX_MOVE: i16 = 32_767;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewTime {
    /// Server tick of the snapshot the player was looking at.
    pub tick: u32,
    /// Fraction of that snapshot interval in fixed point over 65536, never a float from the wire.
    pub fraction: u16,
}

impl ViewTime {
    pub const fn new(tick: u32, fraction: u16) -> Self {
        Self { tick, fraction }
    }

    /// Interpolation weight in `[0, 1)` between `tick` and `tick + 1`.
    pub fn fraction_f32(self) -> f32 {
        f32::from(self.fraction) / 65_536.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserCmd {
    /// Monotonic command number within the client session.
    pub seq: u32,
    /// Quantized movement axes in `[-1, 1]`: x is strafe right, y is forward.
    pub r#move: [i16; 2],
    /// Full-turn yaw: `0` is `-Z`, increasing clockwise in 1/65536 turns.
    pub yaw: u16,
    /// Pitch in the same fixed scale; server limits it to `[-16384, 16384]`.
    pub pitch: i16,
    pub buttons: u32,
    /// Buttons whose press edge belongs to exactly this command.
    pub pressed: u32,
    pub view_time: ViewTime,
    /// Diagnostic interpolation delay claimed by the client, clamped by the server.
    pub interp_delay: u8,
}

impl UserCmd {
    pub fn move_axes(self) -> [f32; 2] {
        let clamp = |value: i16| (f32::from(value) / f32::from(MAX_MOVE)).clamp(-1.0, 1.0);
        [clamp(self.r#move[0]), clamp(self.r#move[1])]
    }

    pub fn yaw_radians(self) -> f32 {
        f32::from(self.yaw) / 65_536.0 * std::f32::consts::TAU
    }

    pub fn pitch_radians(self) -> f32 {
        let ticks = f32::from(self.pitch.clamp(-MAX_PITCH, MAX_PITCH));
        (ticks / f32::from(MAX_PITCH)) * (std::f32::consts::FRAC_PI_2)
    }

    /// Normalizes an untrusted command from the wire into the accepted range.
    pub fn sanitize(&mut self, max_interp_delay: u8) {
        self.r#move[0] = self.r#move[0].clamp(-MAX_MOVE, MAX_MOVE);
        self.r#move[1] = self.r#move[1].clamp(-MAX_MOVE, MAX_MOVE);
        self.pitch = self.pitch.clamp(-MAX_PITCH, MAX_PITCH);
        self.interp_delay = self.interp_delay.min(max_interp_delay);
    }

    fn decode(r: &mut PacketReader<'_>) -> Result<Self, InputError> {
        Ok(Self {
            seq: r.u32()?,
            r#move: [r.i16()?, r.i16()?],
            yaw: r.u16()?,
            pitch: r.i16()?,
            buttons: r.u32()?,
            pressed: r.u32()?,
            view_time: ViewTime {
                tick: r.u32()?,
                fraction: r.u16()?,
            },
            interp_delay: r.u8()?,
        })
    }
}

/// One unreliable input payload: the last `K` commands, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputPacket {
    pub epoch: u32,
    pub commands: Vec<UserCmd>,
}

impl InputPacket {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.encoded_len());
        encode_input_packet(self.epoch, &self.commands, &mut out);
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, InputError> {
        let mut r = PacketReader::new(data);
        let version = r.u8()?;
        if version != PACKET_VERSION {
            return Err(InputError::Protocol("unsupported input packet version"));
        }
        let epoch = r.u32()?;
        let count = usize::from(r.u8()?);
        if count == 0 || count > MAX_COMMANDS_PER_PACKET {
            return Err(InputError::Protocol("invalid input command count"));
        }
        let expected = PACKET_HEADER_BYTES + count * COMMAND_BYTES;
        if data.len() != expected {
            return Err(InputError::Protocol("input packet length mismatch"));
        }
        let mut commands = Vec::with_capacity(count);
        for _ in 0..count {
            commands.push(UserCmd::decode(&mut r)?);
        }
        if !r.finished() {
            return Err(InputError::Protocol("trailing input packet bytes"));
        }
        Ok(Self { epoch, commands })
    }

    pub fn encoded_len(&self) -> usize {
        PACKET_HEADER_BYTES + self.commands.len().min(MAX_COMMANDS_PER_PACKET) * COMMAND_BYTES
    }
}

/// Encodes the bounded command window into a reused buffer without allocating.
pub fn encode_input_packet(epoch: u32, commands: &[UserCmd], out: &mut Vec<u8>) {
    let count = commands.len().min(MAX_COMMANDS_PER_PACKET);
    out.clear();
    out.reserve(PACKET_HEADER_BYTES + count * COMMAND_BYTES);
    out.push(PACKET_VERSION);
    out.extend_from_slice(&epoch.to_le_bytes());
    out.push(count as u8);
    for command in &commands[..count] {
        out.extend_from_slice(&command.seq.to_le_bytes());
        out.extend_from_slice(&command.r#move[0].to_le_bytes());
        out.extend_from_slice(&command.r#move[1].to_le_bytes());
        out.extend_from_slice(&command.yaw.to_le_bytes());
        out.extend_from_slice(&command.pitch.to_le_bytes());
        out.extend_from_slice(&command.buttons.to_le_bytes());
        out.extend_from_slice(&command.pressed.to_le_bytes());
        out.extend_from_slice(&command.view_time.tick.to_le_bytes());
        out.extend_from_slice(&command.view_time.fraction.to_le_bytes());
        out.push(command.interp_delay);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputAccept {
    Accepted,
    Duplicate,
    Stale,
    TooFarAhead,
    QueueFull,
    InvalidSequence,
}

/// Bounded server-side reorder queue for one connection.
///
/// It delivers at most one command per tick, in increasing `seq`. A missing expected command with
/// later ones behind it inserts at most `missing_wait` empty ticks before the gap is skipped
/// forever. With no buffered commands at all the tick is empty without consuming a sequence.
pub struct InputQueue {
    next_seq: u32,
    pending: BTreeMap<u32, UserCmd>,
    wait_ticks: u32,
    last_cmd_seq: u32,
    last_cmd_tick: u32,
    max_pending: usize,
    max_ahead: u32,
    missing_wait: u32,
    pub accepted: u64,
    pub duplicates: u64,
    pub stale: u64,
    pub dropped_far: u64,
    pub dropped_full: u64,
    pub evicted: u64,
    pub skipped: u64,
    pub empty_ticks: u64,
}

impl Default for InputQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl InputQueue {
    pub fn new() -> Self {
        Self {
            next_seq: 1,
            pending: BTreeMap::new(),
            wait_ticks: 0,
            last_cmd_seq: 0,
            last_cmd_tick: 0,
            max_pending: DEFAULT_MAX_INPUT_PENDING,
            max_ahead: DEFAULT_MAX_INPUT_AHEAD,
            missing_wait: DEFAULT_MISSING_WAIT_TICKS,
            accepted: 0,
            duplicates: 0,
            stale: 0,
            dropped_far: 0,
            dropped_full: 0,
            evicted: 0,
            skipped: 0,
            empty_ticks: 0,
        }
    }

    pub fn with_limits(max_pending: usize, max_ahead: u32, missing_wait: u32) -> Self {
        Self {
            max_pending: max_pending.max(1),
            max_ahead,
            missing_wait,
            ..Self::new()
        }
    }

    pub fn reset(&mut self) {
        self.next_seq = 1;
        self.pending.clear();
        self.wait_ticks = 0;
        self.last_cmd_seq = 0;
        self.last_cmd_tick = 0;
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
        self.wait_ticks = 0;
    }

    pub fn accept(&mut self, mut command: UserCmd) -> InputAccept {
        let seq = command.seq;
        if seq == 0 || seq < self.next_seq {
            self.stale += 1;
            return InputAccept::Stale;
        }
        if seq > self.next_seq.saturating_add(self.max_ahead) {
            self.dropped_far += 1;
            return InputAccept::TooFarAhead;
        }
        if self.pending.contains_key(&seq) {
            self.duplicates += 1;
            return InputAccept::Duplicate;
        }
        if self.pending.len() >= self.max_pending {
            // Keep the buffer bounded by dropping the stalest command, not the freshest one:
            // rejecting new input at capacity leaves old queued commands to rot and grows latency.
            self.dropped_full += 1;
            if let Some(oldest) = self.pending.keys().next().copied() {
                self.pending.remove(&oldest);
                self.evicted += 1;
                if oldest == self.next_seq {
                    self.next_seq = self.next_seq.saturating_add(1);
                    self.skipped += 1;
                    self.wait_ticks = 0;
                }
            }
        }
        command.sanitize(u8::MAX);
        self.pending.insert(seq, command);
        self.accepted += 1;
        InputAccept::Accepted
    }

    /// Selects the command for server tick `tick`, or `None` for an empty tick.
    pub fn poll(&mut self, tick: u32) -> Option<UserCmd> {
        if let Some(command) = self.pending.remove(&self.next_seq) {
            self.last_cmd_seq = self.next_seq;
            self.last_cmd_tick = tick;
            self.next_seq = self.next_seq.saturating_add(1);
            self.wait_ticks = 0;
            return Some(command);
        }
        let first = self.pending.keys().next().copied();
        let Some(first) = first else {
            self.wait_ticks = 0;
            self.empty_ticks += 1;
            return None;
        };
        if self.wait_ticks < self.missing_wait {
            self.wait_ticks += 1;
            self.empty_ticks += 1;
            return None;
        }
        self.skipped += u64::from(first.saturating_sub(self.next_seq));
        let command = self.pending.remove(&first)?;
        self.next_seq = first.saturating_add(1);
        self.wait_ticks = 0;
        self.last_cmd_seq = first;
        self.last_cmd_tick = tick;
        Some(command)
    }

    pub fn last_cmd_seq(&self) -> u32 {
        self.last_cmd_seq
    }

    pub fn last_cmd_tick(&self) -> u32 {
        self.last_cmd_tick
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn next_seq(&self) -> u32 {
        self.next_seq
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InputError {
    Protocol(&'static str),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(message) => write!(f, "input: protocol: {message}"),
        }
    }
}

impl std::error::Error for InputError {}

struct PacketReader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> PacketReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], InputError> {
        let end = self
            .offset
            .checked_add(N)
            .ok_or(InputError::Protocol("input offset overflow"))?;
        let slice = self
            .data
            .get(self.offset..end)
            .ok_or(InputError::Protocol("truncated input packet"))?;
        self.offset = end;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, InputError> {
        Ok(self.take::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, InputError> {
        Ok(u16::from_le_bytes(self.take::<2>()?))
    }

    fn i16(&mut self) -> Result<i16, InputError> {
        Ok(i16::from_le_bytes(self.take::<2>()?))
    }

    fn u32(&mut self) -> Result<u32, InputError> {
        Ok(u32::from_le_bytes(self.take::<4>()?))
    }

    fn finished(&self) -> bool {
        self.offset == self.data.len()
    }
}

impl UserCmd {
    pub fn encode_packet(epoch: u32, commands: &[UserCmd]) -> Vec<u8> {
        InputPacket {
            epoch,
            commands: commands.to_vec(),
        }
        .encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(seq: u32, move_forward: i16) -> UserCmd {
        UserCmd {
            seq,
            r#move: [0, move_forward],
            yaw: 12_345,
            pitch: -2_000,
            buttons: BUTTON_SPRINT,
            pressed: BUTTON_JUMP,
            view_time: ViewTime::new(77, 0x8000),
            interp_delay: 2,
            ..UserCmd::default()
        }
    }

    #[test]
    fn packet_roundtrip_and_checked_decode() {
        let packet = InputPacket {
            epoch: 9,
            commands: vec![cmd(1, 32767), cmd(2, -32767)],
        };
        let bytes = packet.encode();
        assert_eq!(bytes.len(), packet.encoded_len());
        assert_eq!(InputPacket::decode(&bytes).unwrap(), packet);
        let mut truncated = bytes.clone();
        truncated.pop();
        assert!(InputPacket::decode(&truncated).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(InputPacket::decode(&extra).is_err());
        let mut zero = bytes.clone();
        zero[5] = 0;
        assert!(InputPacket::decode(&zero).is_err());
        let mut huge = bytes.clone();
        huge[5] = 255;
        assert!(InputPacket::decode(&huge).is_err());
    }

    #[test]
    fn angle_and_axis_conversion_clamps_pitch_and_axes() {
        let command = UserCmd {
            r#move: [-32_767, 32_767],
            yaw: 16_384,
            pitch: 30_000,
            ..UserCmd::default()
        };
        assert_eq!(command.move_axes(), [-1.0, 1.0]);
        assert!((command.yaw_radians() - std::f32::consts::FRAC_PI_2).abs() < 1.0e-5);
        assert!((command.pitch_radians() - std::f32::consts::FRAC_PI_2).abs() < 1.0e-5);
        let mut wire = cmd(1, 10);
        wire.pitch = -30_000;
        wire.interp_delay = 200;
        wire.sanitize(8);
        assert_eq!(wire.pitch, -16_384);
        assert_eq!(wire.interp_delay, 8);
    }

    #[test]
    fn queue_handles_duplicates_reorder_and_stale_commands() {
        let mut queue = InputQueue::new();
        assert_eq!(queue.accept(cmd(2, 1)), InputAccept::Accepted);
        assert_eq!(queue.accept(cmd(2, 1)), InputAccept::Duplicate);
        assert_eq!(queue.accept(cmd(0, 1)), InputAccept::Stale);
        assert_eq!(queue.accept(cmd(1, 1)), InputAccept::Accepted);

        let first = queue.poll(10).unwrap();
        assert_eq!(first.seq, 1);
        assert_eq!(queue.last_cmd_seq(), 1);
        assert_eq!(queue.last_cmd_tick(), 10);
        let second = queue.poll(11).unwrap();
        assert_eq!(second.seq, 2);
        assert_eq!(queue.last_cmd_seq(), 2);
        assert_eq!(queue.last_cmd_tick(), 11);
        assert!(queue.poll(12).is_none());
        assert_eq!(queue.last_cmd_tick(), 11);
        assert_eq!(queue.accept(cmd(1, 1)), InputAccept::Stale);
    }

    #[test]
    fn queue_waits_two_ticks_for_gap_then_skips_it_forever() {
        let mut queue = InputQueue::new();
        assert_eq!(queue.accept(cmd(1, 1)), InputAccept::Accepted);
        assert_eq!(queue.accept(cmd(3, 1)), InputAccept::Accepted);
        assert_eq!(queue.poll(1).unwrap().seq, 1);
        assert!(queue.poll(2).is_none());
        assert!(queue.poll(3).is_none());
        assert_eq!(queue.poll(4).unwrap().seq, 3);
        assert_eq!(queue.skipped, 1);
        assert_eq!(queue.last_cmd_seq(), 3);
        assert_eq!(queue.last_cmd_tick(), 4);
        assert_eq!(queue.accept(cmd(2, 1)), InputAccept::Stale);
    }

    #[test]
    fn queue_bounds_ahead_and_evicts_the_oldest_at_capacity() {
        let mut queue = InputQueue::with_limits(2, 4, 2);
        assert_eq!(queue.accept(cmd(100, 1)), InputAccept::TooFarAhead);
        assert_eq!(queue.accept(cmd(1, 1)), InputAccept::Accepted);
        assert_eq!(queue.accept(cmd(2, 1)), InputAccept::Accepted);
        assert_eq!(queue.accept(cmd(3, 1)), InputAccept::Accepted);
        assert_eq!(queue.pending_len(), 2);
        assert_eq!(queue.evicted, 1);
        assert_eq!(queue.skipped, 1);
        assert_eq!(queue.poll(1).unwrap().seq, 2);
        assert_eq!(queue.poll(2).unwrap().seq, 3);
    }
}
