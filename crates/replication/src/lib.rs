//! Replication: network ids, schema-driven quantization, baselines, delta snapshots, events and
//! interest/priority hooks. Depends only on `net` and `scene`; knows no physics or gameplay.

pub mod bits;
pub mod events;
pub mod interest;
pub mod protocol;
pub mod schema;
pub mod snapshot;
pub mod state;

use std::fmt;

pub use events::ReplicatedEvent;
pub use interest::{AllVisible, Interest};
pub use protocol::{
    ACK_LANE, BASELINE_LANE, CONTROL_LANE, ControlMessage, INPUT_LANE, RELIABLE_EVENT_LANE,
    SNAPSHOT_LANE, WorldDescriptor,
};
pub use schema::{
    ArchetypeId, DeltaMode, Epoch, NetComponentDef, NetComponentId, NetFieldDef, NetId, NetSchema,
    NetValue, OwnerMode, Quantizer, ResolvedSchema,
};
pub use snapshot::{
    Baseline, Change, ComponentDelta, ComponentFull, EntityDelta, EntitySpawn, OwnerMotion,
    ReplicationLimits, Snapshot,
};
pub use state::{ComponentState, EntityState, TransformState, WorldState, write_entity};

#[derive(Debug)]
pub enum Error {
    Protocol(&'static str),
    Schema(&'static str),
    ValueOutOfRange,
    MissingComponent(&'static str),
    MissingField(&'static str),
    Net(net::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(msg) => write!(f, "replication: protocol: {msg}"),
            Self::Schema(msg) => write!(f, "replication: schema: {msg}"),
            Self::ValueOutOfRange => write!(f, "replication: value out of range"),
            Self::MissingComponent(name) => write!(f, "replication: missing component {name}"),
            Self::MissingField(name) => write!(f, "replication: missing field {name}"),
            Self::Net(err) => write!(f, "replication: net: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<net::Error> for Error {
    fn from(err: net::Error) -> Self {
        Self::Net(err)
    }
}

pub fn schema_hash(schema: &NetSchema) -> [u8; 32] {
    schema.hash()
}
