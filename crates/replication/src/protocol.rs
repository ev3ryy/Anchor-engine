//! Control plane messages carried over reliable net channels.

use net::wire::{Cursor, Writer};

use crate::Error;
use crate::schema::Epoch;

pub const CONTROL_LANE: u8 = 0;
pub const BASELINE_LANE: u8 = 1;
pub const RELIABLE_EVENT_LANE: u8 = 2;

pub const SNAPSHOT_LANE: u8 = 10;
pub const ACK_LANE: u8 = 11;
/// Client-to-server unreliable command packets, never retransmitted.
pub const INPUT_LANE: u8 = 12;

pub const MAX_BASELINE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_BASELINE_CHUNK: usize = 16 * 1024;

const TAG_PREPARE_WORLD: u8 = 1;
const TAG_WORLD_READY: u8 = 2;
const TAG_BASELINE_REQUEST: u8 = 3;
const TAG_BASELINE_ACK: u8 = 4;
const TAG_CLIENT_ACK: u8 = 5;
const TAG_BASELINE_CHUNK: u8 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldDescriptor {
    pub epoch: Epoch,
    pub map_id: u32,
    pub content_revision: u32,
    pub build_id: [u8; 32],
    pub schema_hash: [u8; 32],
    pub seed: u64,
    pub rules_hash: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlMessage {
    PrepareWorld(WorldDescriptor),
    WorldReady {
        epoch: Epoch,
    },
    BaselineRequest {
        epoch: Epoch,
    },
    BaselineAck {
        epoch: Epoch,
        baseline_id: u32,
        tick: u64,
    },
    ClientAck {
        epoch: Epoch,
        snapshot_id: u32,
        baseline_id: u32,
        applied_tick: u64,
    },
    BaselineChunk {
        epoch: Epoch,
        baseline_id: u32,
        tick: u64,
        index: u16,
        count: u16,
        total_len: u32,
        data: Vec<u8>,
    },
}

impl ControlMessage {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Self::PrepareWorld(desc) => {
                w.put_u8(TAG_PREPARE_WORLD);
                w.put_u32(desc.epoch.0);
                w.put_u32(desc.map_id);
                w.put_u32(desc.content_revision);
                w.put_bytes(&desc.build_id);
                w.put_bytes(&desc.schema_hash);
                w.put_u64(desc.seed);
                w.put_u64(desc.rules_hash);
            }
            Self::WorldReady { epoch } => {
                w.put_u8(TAG_WORLD_READY);
                w.put_u32(epoch.0);
            }
            Self::BaselineRequest { epoch } => {
                w.put_u8(TAG_BASELINE_REQUEST);
                w.put_u32(epoch.0);
            }
            Self::BaselineAck {
                epoch,
                baseline_id,
                tick,
            } => {
                w.put_u8(TAG_BASELINE_ACK);
                w.put_u32(epoch.0);
                w.put_u32(*baseline_id);
                w.put_u64(*tick);
            }
            Self::ClientAck {
                epoch,
                snapshot_id,
                baseline_id,
                applied_tick,
            } => {
                w.put_u8(TAG_CLIENT_ACK);
                w.put_u32(epoch.0);
                w.put_u32(*snapshot_id);
                w.put_u32(*baseline_id);
                w.put_u64(*applied_tick);
            }
            Self::BaselineChunk {
                epoch,
                baseline_id,
                tick,
                index,
                count,
                total_len,
                data,
            } => {
                w.put_u8(TAG_BASELINE_CHUNK);
                w.put_u32(epoch.0);
                w.put_u32(*baseline_id);
                w.put_u64(*tick);
                w.put_u16(*index);
                w.put_u16(*count);
                w.put_u32(*total_len);
                w.put_u32(data.len() as u32);
                w.put_bytes(data);
            }
        }
        w.into_vec()
    }

    pub fn decode(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data);
        let tag = c
            .read_u8()
            .map_err(|_| Error::Protocol("truncated control message"))?;
        let message = match tag {
            TAG_PREPARE_WORLD => {
                let epoch = Epoch(c.read_u32().map_err(map_wire)?);
                let map_id = c.read_u32().map_err(map_wire)?;
                let content_revision = c.read_u32().map_err(map_wire)?;
                let build_id = c.read_array::<32>().map_err(map_wire)?;
                let schema_hash = c.read_array::<32>().map_err(map_wire)?;
                let seed = c.read_u64().map_err(map_wire)?;
                let rules_hash = c.read_u64().map_err(map_wire)?;
                Self::PrepareWorld(WorldDescriptor {
                    epoch,
                    map_id,
                    content_revision,
                    build_id,
                    schema_hash,
                    seed,
                    rules_hash,
                })
            }
            TAG_WORLD_READY => Self::WorldReady {
                epoch: Epoch(c.read_u32().map_err(map_wire)?),
            },
            TAG_BASELINE_REQUEST => Self::BaselineRequest {
                epoch: Epoch(c.read_u32().map_err(map_wire)?),
            },
            TAG_BASELINE_ACK => {
                let epoch = Epoch(c.read_u32().map_err(map_wire)?);
                let baseline_id = c.read_u32().map_err(map_wire)?;
                let tick = c.read_u64().map_err(map_wire)?;
                Self::BaselineAck {
                    epoch,
                    baseline_id,
                    tick,
                }
            }
            TAG_CLIENT_ACK => {
                let epoch = Epoch(c.read_u32().map_err(map_wire)?);
                let snapshot_id = c.read_u32().map_err(map_wire)?;
                let baseline_id = c.read_u32().map_err(map_wire)?;
                let applied_tick = c.read_u64().map_err(map_wire)?;
                Self::ClientAck {
                    epoch,
                    snapshot_id,
                    baseline_id,
                    applied_tick,
                }
            }
            TAG_BASELINE_CHUNK => {
                let epoch = Epoch(c.read_u32().map_err(map_wire)?);
                let baseline_id = c.read_u32().map_err(map_wire)?;
                let tick = c.read_u64().map_err(map_wire)?;
                let index = c.read_u16().map_err(map_wire)?;
                let count = c.read_u16().map_err(map_wire)?;
                let total_len = c.read_u32().map_err(map_wire)?;
                let data_len = c.read_u32().map_err(map_wire)? as usize;
                if count == 0 || index >= count {
                    return Err(Error::Protocol("bad baseline chunk index"));
                }
                if total_len as usize > MAX_BASELINE_BYTES {
                    return Err(Error::Protocol("baseline exceeds limit"));
                }
                if data_len > MAX_BASELINE_CHUNK || (data_len as u32) > total_len {
                    return Err(Error::Protocol("baseline chunk too large"));
                }
                let bytes = c.read_bytes(data_len).map_err(map_wire)?.to_vec();
                Self::BaselineChunk {
                    epoch,
                    baseline_id,
                    tick,
                    index,
                    count,
                    total_len,
                    data: bytes,
                }
            }
            _ => return Err(Error::Protocol("unknown control message")),
        };
        c.finish().map_err(map_wire)?;
        Ok(message)
    }
}

fn map_wire(_: net::Error) -> Error {
    Error::Protocol("malformed control message")
}
