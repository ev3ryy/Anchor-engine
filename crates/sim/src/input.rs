//! Project-defined player commands shared by the server queue, client prediction and the wire.
//!
//! The engine owns the command envelope: sequence numbers, packet framing, bounded repetition,
//! ordering and deduplication. A project owns the command payload through [`InputCommand`];
//! [`BaseCommand`] is an optional ready-made payload for first-person actions (move axes, view
//! angles, raw buttons, view time). Commands carry only intent, never authoritative state.

use std::collections::BTreeMap;
use std::fmt;

use scene::Vec3;

pub const MAX_COMMANDS_PER_PACKET: usize = 24;
/// Server-side default for how many commands ahead of the expected sequence are kept.
pub const DEFAULT_MAX_INPUT_PENDING: usize = 8;
/// Server-side default for how far ahead of the expected sequence a packet may place commands.
pub const DEFAULT_MAX_INPUT_AHEAD: u32 = 64;
/// Server-side default for empty ticks tolerated before a missing sequence is skipped forever.
pub const DEFAULT_MISSING_WAIT_TICKS: u32 = 2;

const PACKET_VERSION: u8 = 2;
const PACKET_HEADER_BYTES: usize = 6;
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

/// Byte writer a project command encodes itself into.
#[derive(Debug, Default)]
pub struct InputWriter {
    bytes: Vec<u8>,
}

impl InputWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(capacity),
        }
    }

    pub fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    pub fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub fn i16(&mut self, value: i16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub fn bytes(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Bounds-checked byte reader for project command decoding.
pub struct InputReader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> InputReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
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

    pub fn u8(&mut self) -> Result<u8, InputError> {
        Ok(self.take::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16, InputError> {
        Ok(u16::from_le_bytes(self.take::<2>()?))
    }

    pub fn i16(&mut self) -> Result<i16, InputError> {
        Ok(i16::from_le_bytes(self.take::<2>()?))
    }

    pub fn u32(&mut self) -> Result<u32, InputError> {
        Ok(u32::from_le_bytes(self.take::<4>()?))
    }

    pub fn bytes(&mut self, len: usize) -> Result<&'a [u8], InputError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(InputError::Protocol("input offset overflow"))?;
        let slice = self
            .data
            .get(self.offset..end)
            .ok_or(InputError::Protocol("truncated input packet"))?;
        self.offset = end;
        Ok(slice)
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.offset)
    }

    pub fn finish(&self) -> Result<(), InputError> {
        if self.offset == self.data.len() {
            Ok(())
        } else {
            Err(InputError::Protocol("trailing input packet bytes"))
        }
    }
}

/// One project command payload on the wire and in server/client queues.
///
/// The engine assigns and tracks the sequence number separately; a command only describes what
/// the player wants this tick. `encode`/`decode` own the payload layout, and `sanitize` normalizes
/// untrusted values from the network. The default view-time hooks let lag compensation work for
/// commands that use it without requiring it from every project.
pub trait InputCommand: Copy + Default + PartialEq + Eq + 'static {
    fn encode(&self, writer: &mut InputWriter);
    fn decode(reader: &mut InputReader<'_>) -> Result<Self, InputError>;
    fn sanitize(&mut self, max_interp_delay: u8);

    fn view_time(&self) -> Option<ViewTime> {
        None
    }

    fn set_view_time(&mut self, _view_time: ViewTime) {}

    fn interp_delay(&self) -> u8 {
        0
    }
}

/// Empty payload for simulations that do not consume player commands.
impl InputCommand for () {
    fn encode(&self, _writer: &mut InputWriter) {}

    fn decode(_reader: &mut InputReader<'_>) -> Result<Self, InputError> {
        Ok(())
    }

    fn sanitize(&mut self, _max_interp_delay: u8) {}
}

/// Optional ready-made command payload for humanoid first-person controls.
///
/// The raw button bits carry no engine-defined meaning; projects bind keys and interpret them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BaseCommand {
    /// Quantized movement axes in `[-1, 1]`: x is strafe right, y is forward.
    pub r#move: [i16; 2],
    /// Full-turn yaw: `0` is `-Z`, increasing clockwise in 1/65536 turns.
    pub yaw: u16,
    /// Pitch in the same fixed scale; the server limits it to `[-16384, 16384]`.
    pub pitch: i16,
    pub buttons: u32,
    /// Buttons whose press edge belongs to exactly this command.
    pub pressed: u32,
    pub view_time: ViewTime,
    /// Diagnostic interpolation delay claimed by the client, clamped by the server.
    pub interp_delay: u8,
}

impl BaseCommand {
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

    /// Unit look direction from the sanitized command angles. Yaw 0 points toward -Z.
    pub fn look_direction(self) -> Vec3 {
        let yaw = self.yaw_radians();
        let pitch = self.pitch_radians();
        let horizontal = pitch.cos();
        Vec3::new(yaw.sin() * horizontal, pitch.sin(), -yaw.cos() * horizontal)
    }
}

impl InputCommand for BaseCommand {
    fn encode(&self, writer: &mut InputWriter) {
        writer.i16(self.r#move[0]);
        writer.i16(self.r#move[1]);
        writer.u16(self.yaw);
        writer.i16(self.pitch);
        writer.u32(self.buttons);
        writer.u32(self.pressed);
        writer.u32(self.view_time.tick);
        writer.u16(self.view_time.fraction);
        writer.u8(self.interp_delay);
    }

    fn decode(reader: &mut InputReader<'_>) -> Result<Self, InputError> {
        Ok(Self {
            r#move: [reader.i16()?, reader.i16()?],
            yaw: reader.u16()?,
            pitch: reader.i16()?,
            buttons: reader.u32()?,
            pressed: reader.u32()?,
            view_time: ViewTime {
                tick: reader.u32()?,
                fraction: reader.u16()?,
            },
            interp_delay: reader.u8()?,
        })
    }

    /// Normalizes an untrusted command from the wire into the accepted range.
    fn sanitize(&mut self, max_interp_delay: u8) {
        self.r#move[0] = self.r#move[0].clamp(-MAX_MOVE, MAX_MOVE);
        self.r#move[1] = self.r#move[1].clamp(-MAX_MOVE, MAX_MOVE);
        self.pitch = self.pitch.clamp(-MAX_PITCH, MAX_PITCH);
        self.interp_delay = self.interp_delay.min(max_interp_delay);
    }

    fn view_time(&self) -> Option<ViewTime> {
        Some(self.view_time)
    }

    fn set_view_time(&mut self, view_time: ViewTime) {
        self.view_time = view_time;
    }

    fn interp_delay(&self) -> u8 {
        self.interp_delay
    }
}

/// A project command paired with the engine-assigned session sequence number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequencedCommand<C> {
    pub seq: u32,
    pub command: C,
}

/// One unreliable input payload: the last `K` commands, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputPacket<C: InputCommand> {
    pub epoch: u32,
    pub commands: Vec<SequencedCommand<C>>,
}

impl<C: InputCommand> InputPacket<C> {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.clear();
        out.push(PACKET_VERSION);
        out.extend_from_slice(&self.epoch.to_le_bytes());
        let count = self.commands.len().min(MAX_COMMANDS_PER_PACKET);
        out.push(count as u8);
        for entry in &self.commands[..count] {
            out.extend_from_slice(&entry.seq.to_le_bytes());
            let mut payload = InputWriter::new();
            entry.command.encode(&mut payload);
            out.extend_from_slice(&payload.into_bytes());
        }
    }

    pub fn decode(data: &[u8]) -> Result<Self, InputError> {
        let mut reader = InputReader::new(data);
        let version = reader.u8()?;
        if version != PACKET_VERSION {
            return Err(InputError::Protocol("unsupported input packet version"));
        }
        let epoch = reader.u32()?;
        let count = usize::from(reader.u8()?);
        if count == 0 || count > MAX_COMMANDS_PER_PACKET {
            return Err(InputError::Protocol("invalid input command count"));
        }
        if data.len() < PACKET_HEADER_BYTES {
            return Err(InputError::Protocol("truncated input packet"));
        }
        let mut commands = Vec::with_capacity(count);
        for _ in 0..count {
            let seq = reader.u32()?;
            let command = C::decode(&mut reader)?;
            commands.push(SequencedCommand { seq, command });
        }
        reader.finish()?;
        Ok(Self { epoch, commands })
    }
}

/// Encodes a bounded command window into a reused buffer.
pub fn encode_input_packet<C: InputCommand>(
    epoch: u32,
    commands: &[SequencedCommand<C>],
    out: &mut Vec<u8>,
) {
    let packet = InputPacket {
        epoch,
        commands: commands.to_vec(),
    };
    packet.encode_into(out);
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
pub struct InputQueue<C: InputCommand> {
    next_seq: u32,
    pending: BTreeMap<u32, C>,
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

impl<C: InputCommand> Default for InputQueue<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: InputCommand> InputQueue<C> {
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

    pub fn accept(&mut self, seq: u32, mut command: C, max_interp_delay: u8) -> InputAccept {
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
        command.sanitize(max_interp_delay);
        self.pending.insert(seq, command);
        self.accepted += 1;
        InputAccept::Accepted
    }

    /// Selects the command for server tick `tick`, or `None` for an empty tick.
    pub fn poll(&mut self, tick: u32) -> Option<C> {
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

#[cfg(test)]
mod tests {
    use super::*;

    const BUTTON_SPRINT: u32 = 1 << 4;
    const BUTTON_JUMP: u32 = 1 << 2;

    fn cmd(move_forward: i16) -> BaseCommand {
        BaseCommand {
            r#move: [0, move_forward],
            yaw: 12_345,
            pitch: -2_000,
            buttons: BUTTON_SPRINT,
            pressed: BUTTON_JUMP,
            view_time: ViewTime::new(77, 0x8000),
            interp_delay: 2,
        }
    }

    fn entry(seq: u32, move_forward: i16) -> SequencedCommand<BaseCommand> {
        SequencedCommand {
            seq,
            command: cmd(move_forward),
        }
    }

    #[test]
    fn packet_roundtrip_and_checked_decode() {
        let packet = InputPacket {
            epoch: 9,
            commands: vec![entry(1, 32767), entry(2, -32767)],
        };
        let bytes = packet.encode();
        assert_eq!(InputPacket::decode(&bytes).unwrap(), packet);
        let mut truncated = bytes.clone();
        truncated.pop();
        assert!(InputPacket::<BaseCommand>::decode(&truncated).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(InputPacket::<BaseCommand>::decode(&extra).is_err());
        let mut zero = bytes.clone();
        zero[5] = 0;
        assert!(InputPacket::<BaseCommand>::decode(&zero).is_err());
        let mut huge = bytes.clone();
        huge[5] = 255;
        assert!(InputPacket::<BaseCommand>::decode(&huge).is_err());
    }

    #[test]
    fn angle_and_axis_conversion_clamps_pitch_and_axes() {
        let command = BaseCommand {
            r#move: [-32_767, 32_767],
            yaw: 16_384,
            pitch: 30_000,
            ..BaseCommand::default()
        };
        assert_eq!(command.move_axes(), [-1.0, 1.0]);
        assert!((command.yaw_radians() - std::f32::consts::FRAC_PI_2).abs() < 1.0e-5);
        assert!((command.pitch_radians() - std::f32::consts::FRAC_PI_2).abs() < 1.0e-5);
        let mut wire = cmd(10);
        wire.pitch = -30_000;
        wire.interp_delay = 200;
        wire.sanitize(8);
        assert_eq!(wire.pitch, -16_384);
        assert_eq!(wire.interp_delay, 8);
    }

    #[test]
    fn queue_handles_duplicates_reorder_and_stale_commands() {
        let mut queue = InputQueue::new();
        assert_eq!(queue.accept(2, cmd(1), 8), InputAccept::Accepted);
        assert_eq!(queue.accept(2, cmd(1), 8), InputAccept::Duplicate);
        assert_eq!(queue.accept(0, cmd(1), 8), InputAccept::Stale);
        assert_eq!(queue.accept(1, cmd(1), 8), InputAccept::Accepted);

        assert!(queue.poll(10).is_some());
        assert_eq!(queue.last_cmd_seq(), 1);
        assert_eq!(queue.last_cmd_tick(), 10);
        assert!(queue.poll(11).is_some());
        assert_eq!(queue.last_cmd_seq(), 2);
        assert_eq!(queue.last_cmd_tick(), 11);
        assert!(queue.poll(12).is_none());
        assert_eq!(queue.last_cmd_tick(), 11);
        assert_eq!(queue.accept(1, cmd(1), 8), InputAccept::Stale);
    }

    #[test]
    fn queue_waits_two_ticks_for_gap_then_skips_it_forever() {
        let mut queue = InputQueue::new();
        assert_eq!(queue.accept(1, cmd(1), 8), InputAccept::Accepted);
        assert_eq!(queue.accept(3, cmd(1), 8), InputAccept::Accepted);
        assert!(queue.poll(1).is_some());
        assert_eq!(queue.last_cmd_seq(), 1);
        assert!(queue.poll(2).is_none());
        assert!(queue.poll(3).is_none());
        assert!(queue.poll(4).is_some());
        assert_eq!(queue.last_cmd_seq(), 3);
        assert_eq!(queue.skipped, 1);
        assert_eq!(queue.last_cmd_tick(), 4);
        assert_eq!(queue.accept(2, cmd(1), 8), InputAccept::Stale);
    }

    #[test]
    fn queue_bounds_ahead_and_evicts_the_oldest_at_capacity() {
        let mut queue = InputQueue::with_limits(2, 4, 2);
        assert_eq!(queue.accept(100, cmd(1), 8), InputAccept::TooFarAhead);
        assert_eq!(queue.accept(1, cmd(1), 8), InputAccept::Accepted);
        assert_eq!(queue.accept(2, cmd(1), 8), InputAccept::Accepted);
        assert_eq!(queue.accept(3, cmd(1), 8), InputAccept::Accepted);
        assert_eq!(queue.pending_len(), 2);
        assert_eq!(queue.evicted, 1);
        assert_eq!(queue.skipped, 1);
        assert!(queue.poll(1).is_some());
        assert_eq!(queue.last_cmd_seq(), 2);
        assert!(queue.poll(2).is_some());
        assert_eq!(queue.last_cmd_seq(), 3);
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct CustomCommand {
        slot: u8,
        amount: u16,
    }

    impl InputCommand for CustomCommand {
        fn encode(&self, writer: &mut InputWriter) {
            writer.u8(self.slot);
            writer.u16(self.amount);
        }

        fn decode(reader: &mut InputReader<'_>) -> Result<Self, InputError> {
            Ok(Self {
                slot: reader.u8()?,
                amount: reader.u16()?,
            })
        }

        fn sanitize(&mut self, _max_interp_delay: u8) {
            self.slot = self.slot.min(31);
        }
    }

    #[test]
    fn custom_command_payload_roundtrips_without_engine_knowledge() {
        let packet = InputPacket {
            epoch: 3,
            commands: vec![SequencedCommand {
                seq: 7,
                command: CustomCommand {
                    slot: 12,
                    amount: 900,
                },
            }],
        };
        let decoded = InputPacket::<CustomCommand>::decode(&packet.encode()).unwrap();
        assert_eq!(decoded, packet);
    }
}
