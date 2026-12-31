//! Decrypted datagram payload: transport ACKs, reliable message ACKs, control and fragments.

use crate::Error;
use crate::wire::{Cursor, Writer};

pub const MAX_RELIABLE_ACKS: usize = 32;
pub const MAX_FRAGMENTS_PER_PAYLOAD: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AckBlock {
    /// Highest received packet number; `bits` bit `i` covers `latest - 1 - i` for `i < 64`.
    pub latest: u64,
    pub bits: u64,
}

impl AckBlock {
    pub fn acked(&self, number: u64) -> bool {
        if number == self.latest {
            return true;
        }
        if number > self.latest {
            return false;
        }
        let delta = self.latest - number;
        if delta >= 64 {
            return false;
        }
        self.bits & (1u64 << (delta - 1)) != 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReliableAck {
    pub kind: u8,
    pub lane: u8,
    /// All sequence numbers below `prefix` are acknowledged.
    pub prefix: u32,
    /// Bit `i` acknowledges `prefix + i` (for `i < 64`).
    pub bits: u64,
}

impl ReliableAck {
    pub fn acked(&self, seq: u32) -> bool {
        if seq < self.prefix {
            return true;
        }
        let delta = seq - self.prefix;
        delta < 64 && (self.bits & (1u64 << delta)) != 0
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Fragment<'a> {
    pub kind: u8,
    pub lane: u8,
    pub seq: u32,
    pub total_len: u32,
    pub index: u16,
    pub count: u16,
    pub data: &'a [u8],
}

pub struct DataPayload<'a> {
    pub ack: Option<AckBlock>,
    pub disconnect: Option<u16>,
    pub reliable_acks: Vec<ReliableAck>,
    pub fragments: Vec<Fragment<'a>>,
}

const FLAG_ACK: u8 = 1;
const FLAG_DISCONNECT: u8 = 2;

pub fn encode(
    ack: Option<AckBlock>,
    disconnect: Option<u16>,
    reliable_acks: &[ReliableAck],
    fragments: &[Fragment<'_>],
) -> Vec<u8> {
    let mut out = Writer::with_capacity(256);
    let mut flags = 0u8;
    if ack.is_some() {
        flags |= FLAG_ACK;
    }
    if disconnect.is_some() {
        flags |= FLAG_DISCONNECT;
    }
    out.put_u8(flags);
    if let Some(ack) = ack {
        out.put_u64(ack.latest);
        out.put_u64(ack.bits);
    }
    if let Some(code) = disconnect {
        out.put_u16(code);
    }
    let ack_count = reliable_acks.len().min(MAX_RELIABLE_ACKS);
    out.put_u8(ack_count as u8);
    for ack in &reliable_acks[..ack_count] {
        out.put_u8(ack.kind);
        out.put_u8(ack.lane);
        out.put_u32(ack.prefix);
        out.put_u64(ack.bits);
    }
    out.put_u16(fragments.len() as u16);
    for fragment in fragments {
        out.put_u8(fragment.kind);
        out.put_u8(fragment.lane);
        out.put_u32(fragment.seq);
        out.put_u32(fragment.total_len);
        out.put_u16(fragment.index);
        out.put_u16(fragment.count);
        out.put_u16(fragment.data.len() as u16);
        out.put_bytes(fragment.data);
    }
    out.into_vec()
}

pub fn decode(
    bytes: &[u8],
    max_fragments: usize,
    max_message_bytes: usize,
) -> Result<DataPayload<'_>, Error> {
    let mut cursor = Cursor::new(bytes);
    let flags = cursor.read_u8()?;
    if flags & !(FLAG_ACK | FLAG_DISCONNECT) != 0 {
        return Err(Error::Protocol("unknown payload flags"));
    }
    let ack = if flags & FLAG_ACK != 0 {
        let latest = cursor.read_u64()?;
        let bits = cursor.read_u64()?;
        Some(AckBlock { latest, bits })
    } else {
        None
    };
    let disconnect = if flags & FLAG_DISCONNECT != 0 {
        Some(cursor.read_u16()?)
    } else {
        None
    };
    let ack_count = usize::from(cursor.read_u8()?);
    if ack_count > MAX_RELIABLE_ACKS {
        return Err(Error::Protocol("too many reliable acks"));
    }
    let mut reliable_acks = Vec::with_capacity(ack_count);
    for _ in 0..ack_count {
        let kind = cursor.read_u8()?;
        if kind > 2 {
            return Err(Error::Protocol("bad channel kind"));
        }
        let lane = cursor.read_u8()?;
        let prefix = cursor.read_u32()?;
        let bits = cursor.read_u64()?;
        reliable_acks.push(ReliableAck {
            kind,
            lane,
            prefix,
            bits,
        });
    }
    let fragment_count = usize::from(cursor.read_u16()?);
    if fragment_count > MAX_FRAGMENTS_PER_PAYLOAD || fragment_count > max_fragments {
        return Err(Error::Protocol("too many fragments in payload"));
    }
    let mut fragments = Vec::with_capacity(fragment_count);
    for _ in 0..fragment_count {
        let kind = cursor.read_u8()?;
        if kind > 2 {
            return Err(Error::Protocol("bad fragment channel kind"));
        }
        let lane = cursor.read_u8()?;
        let seq = cursor.read_u32()?;
        let total_len = cursor.read_u32()?;
        if total_len as usize > max_message_bytes {
            return Err(Error::Protocol("fragment message exceeds limit"));
        }
        let index = cursor.read_u16()?;
        let count = cursor.read_u16()?;
        if count == 0 || count as usize > max_fragments || index >= count {
            return Err(Error::Protocol("bad fragment indexing"));
        }
        let data_len = usize::from(cursor.read_u16()?);
        let data = cursor.read_bytes(data_len)?;
        fragments.push(Fragment {
            kind,
            lane,
            seq,
            total_len,
            index,
            count,
            data,
        });
    }
    cursor.finish()?;
    Ok(DataPayload {
        ack,
        disconnect,
        reliable_acks,
        fragments,
    })
}
