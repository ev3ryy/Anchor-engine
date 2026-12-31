//! Transport for the Anchor network layer: UDP, Noise handshake, AEAD, reliability and pacing.
//!
//! The crate is independent of the simulation: it moves opaque messages over a session and knows
//! nothing about scenes, entities, snapshots or gameplay. All untrusted input is checked through
//! [`wire::Cursor`] before allocation.

pub mod client;
pub mod congestion;
pub mod crypto;
pub mod handshake;
pub mod identity;
pub mod payload;
pub mod reassembly;
pub mod server;
pub mod session;
pub mod udp;
pub mod virtual_net;
pub mod wire;

use std::fmt;

pub use client::{Client, ClientEvent};
pub use identity::{IdentityFingerprint, ServerIdentity, ServerPin};
pub use server::{Server, ServerEvent, ServerMetrics};
pub use session::{ConnectionId, Event, SessionMetrics};
pub use virtual_net::{LinkProfile, VirtualNetwork};

pub const PROTOCOL_VERSION: u16 = 1;
/// Largest UDP payload the protocol emits; avoids IP fragmentation for every packet.
pub const MAX_DATAGRAM_BYTES: usize = 1200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Unreliable sequenced stream: older sequences are discarded. Used for input and snapshots.
    Unreliable(u8),
    /// Reliable, delivered out of order and deduplicated.
    ReliableUnordered(u8),
    /// Reliable, delivered in order inside its own lane.
    ReliableOrdered(u8),
}

impl Channel {
    pub const fn kind(self) -> u8 {
        match self {
            Self::Unreliable(_) => 0,
            Self::ReliableUnordered(_) => 1,
            Self::ReliableOrdered(_) => 2,
        }
    }

    pub const fn lane(self) -> u8 {
        match self {
            Self::Unreliable(id) | Self::ReliableUnordered(id) | Self::ReliableOrdered(id) => id,
        }
    }

    pub fn from_parts(kind: u8, lane: u8) -> Option<Self> {
        match kind {
            0 => Some(Self::Unreliable(lane)),
            1 => Some(Self::ReliableUnordered(lane)),
            2 => Some(Self::ReliableOrdered(lane)),
            _ => None,
        }
    }
}

/// Scheduling class. `High` (control, input) bypasses the byte budget and is never dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Low,
    Normal,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectCode {
    ProtocolVersion,
    BuildMismatch,
    ServerFull,
    Banned,
    Shutdown,
    Unsupported,
    AuthFailed,
    Unknown(u16),
}

impl RejectCode {
    pub const fn raw(self) -> u16 {
        match self {
            Self::ProtocolVersion => 1,
            Self::BuildMismatch => 2,
            Self::ServerFull => 3,
            Self::Banned => 4,
            Self::Shutdown => 5,
            Self::Unsupported => 6,
            Self::AuthFailed => 7,
            Self::Unknown(code) => code,
        }
    }

    pub const fn from_raw(raw: u16) -> Self {
        match raw {
            1 => Self::ProtocolVersion,
            2 => Self::BuildMismatch,
            3 => Self::ServerFull,
            4 => Self::Banned,
            5 => Self::Shutdown,
            6 => Self::Unsupported,
            7 => Self::AuthFailed,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reject {
    pub code: RejectCode,
    pub server_protocol: u16,
    pub server_build: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisconnectReason {
    Local,
    Timeout,
    PeerShutdown,
    PeerClosed(u16),
    ProtocolError(&'static str),
    Rejected(Reject),
    IdentityChanged {
        expected: IdentityFingerprint,
        got: IdentityFingerprint,
    },
    ServerFull,
}

impl DisconnectReason {
    pub const fn code(self) -> u16 {
        match self {
            Self::Local | Self::PeerShutdown => 0,
            Self::Timeout => 1,
            Self::ProtocolError(_) => 2,
            Self::Rejected(reject) => 3 + reject.code.raw(),
            Self::PeerClosed(code) => code,
            Self::IdentityChanged { .. } => 100,
            Self::ServerFull => 101,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Protocol(&'static str),
    Crypto(&'static str),
    NotConnected,
    AlreadyConnected,
    MessageTooLarge { len: usize, max: usize },
    TooManyFragments { fragments: usize, max: usize },
    QueueFull,
    ChannelClosed,
    Disconnected(DisconnectReason),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "net: io: {err}"),
            Self::Protocol(msg) => write!(f, "net: protocol: {msg}"),
            Self::Crypto(msg) => write!(f, "net: crypto: {msg}"),
            Self::NotConnected => write!(f, "net: not connected"),
            Self::AlreadyConnected => write!(f, "net: already connected"),
            Self::MessageTooLarge { len, max } => {
                write!(f, "net: message too large: {len} > {max}")
            }
            Self::TooManyFragments { fragments, max } => {
                write!(f, "net: too many fragments: {fragments} > {max}")
            }
            Self::QueueFull => write!(f, "net: queue full"),
            Self::ChannelClosed => write!(f, "net: channel closed"),
            Self::Disconnected(reason) => write!(f, "net: disconnected: {reason:?}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

#[derive(Clone, Debug)]
pub struct NetConfig {
    pub protocol_version: u16,
    pub build_id: [u8; 32],
    pub mtu: usize,
    pub handshake_retry_ms: u64,
    pub handshake_timeout_ms: u64,
    pub idle_timeout_ms: u64,
    pub heartbeat_ms: u64,
    pub disconnect_linger_ms: u64,
    pub require_cookie: bool,
    pub max_connections: usize,
    pub max_message_bytes: usize,
    pub max_fragments: usize,
    pub max_reliable_queue: usize,
    pub max_unreliable_queue: usize,
    pub max_receive_queue: usize,
    pub reassembly_timeout_ms: u64,
    pub reliable_rto_min_ms: u64,
    pub reliable_rto_max_ms: u64,
    /// Token bucket budget for `Normal`/`Low` traffic. Zero disables the budget.
    pub send_budget_bytes_per_sec: u64,
    pub send_burst_bytes: u64,
    pub rekey_after_packets: u64,
    pub rekey_after_ms: u64,
    pub snapshot_hz_max: u16,
    pub snapshot_hz_min: u16,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            build_id: [0; 32],
            mtu: MAX_DATAGRAM_BYTES,
            handshake_retry_ms: 150,
            handshake_timeout_ms: 5_000,
            idle_timeout_ms: 10_000,
            heartbeat_ms: 250,
            disconnect_linger_ms: 1_000,
            require_cookie: false,
            max_connections: 64,
            max_message_bytes: 256 * 1024,
            max_fragments: 512,
            max_reliable_queue: 1024,
            max_unreliable_queue: 64,
            max_receive_queue: 1024,
            reassembly_timeout_ms: 2_000,
            reliable_rto_min_ms: 100,
            reliable_rto_max_ms: 1_000,
            send_budget_bytes_per_sec: 0,
            send_burst_bytes: 0,
            rekey_after_packets: 1 << 30,
            rekey_after_ms: 3_600_000,
            snapshot_hz_max: 64,
            snapshot_hz_min: 20,
        }
    }
}

impl NetConfig {
    pub fn validate(&self) -> Result<(), Error> {
        if self.mtu < 128 || self.mtu > MAX_DATAGRAM_BYTES {
            return Err(Error::Protocol("mtu out of range"));
        }
        if self.protocol_version == 0 {
            return Err(Error::Protocol("protocol version must be non-zero"));
        }
        if self.max_message_bytes == 0 || self.max_fragments == 0 {
            return Err(Error::Protocol("zero message limits"));
        }
        if self.rekey_after_packets == 0 || self.rekey_after_ms == 0 {
            return Err(Error::Protocol("zero rekey limit"));
        }
        if self.snapshot_hz_min == 0 || self.snapshot_hz_min > self.snapshot_hz_max {
            return Err(Error::Protocol("invalid snapshot rate range"));
        }
        Ok(())
    }
}
