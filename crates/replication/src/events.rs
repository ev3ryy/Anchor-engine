//! Replicated presentation events; state never depends on them.

use crate::Error;
use crate::bits::{BitReader, BitWriter};
use crate::schema::Epoch;

pub fn encode_event_batch(
    events: &[ReplicatedEvent],
    max_events: usize,
    max_payload: usize,
) -> Result<Vec<u8>, Error> {
    if events.len() > max_events || events.len() > u16::MAX as usize {
        return Err(Error::Protocol("event batch exceeds limit"));
    }
    let mut w = BitWriter::with_capacity(64);
    w.write_u16(events.len() as u16)?;
    for event in events {
        event.encode(&mut w, max_payload)?;
    }
    Ok(w.into_bytes())
}

pub fn decode_event_batch(
    data: &[u8],
    max_events: usize,
    max_payload: usize,
) -> Result<Vec<ReplicatedEvent>, Error> {
    let mut r = BitReader::new(data);
    let count = usize::from(r.read_u16()?);
    if count > max_events {
        return Err(Error::Protocol("event batch exceeds limit"));
    }
    let mut events = Vec::with_capacity(count);
    for _ in 0..count {
        events.push(ReplicatedEvent::decode(&mut r, max_payload)?);
    }
    r.finish()?;
    Ok(events)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplicatedEvent {
    pub epoch: Epoch,
    pub tick: u64,
    pub event_id: u32,
    pub kind: u16,
    pub payload: Vec<u8>,
}

impl ReplicatedEvent {
    pub fn encode(&self, w: &mut BitWriter, max_payload: usize) -> Result<(), Error> {
        if self.payload.len() > max_payload {
            return Err(Error::Protocol("event payload exceeds limit"));
        }
        w.write_u32(self.epoch.0)?;
        w.write_u64(self.tick)?;
        w.write_u32(self.event_id)?;
        w.write_u16(self.kind)?;
        w.write_u16(self.payload.len() as u16)?;
        w.write_bytes(&self.payload)?;
        Ok(())
    }

    pub fn decode(r: &mut BitReader<'_>, max_payload: usize) -> Result<Self, Error> {
        let epoch = Epoch(r.read_u32()?);
        let tick = r.read_u64()?;
        let event_id = r.read_u32()?;
        let kind = r.read_u16()?;
        let len = usize::from(r.read_u16()?);
        if len > max_payload {
            return Err(Error::Protocol("event payload exceeds limit"));
        }
        let payload = r.read_bytes(len)?;
        Ok(Self {
            epoch,
            tick,
            event_id,
            kind,
            payload,
        })
    }
}
