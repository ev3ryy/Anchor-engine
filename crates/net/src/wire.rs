//! Checked binary codec. Decoding never indexes untrusted slices directly and validates lengths
//! against the remaining input before allocating.

use std::net::SocketAddr;

use crate::identity::IdentityFingerprint;
use crate::{Error, Reject, RejectCode};

pub const TAG_HELLO: u8 = 1;
pub const TAG_CHALLENGE: u8 = 2;
pub const TAG_SERVER_MSG: u8 = 3;
pub const TAG_CLIENT_FINISH: u8 = 4;
pub const TAG_DATA: u8 = 5;
pub const TAG_REJECT: u8 = 6;

pub const MODE_XX: u8 = 0;
pub const MODE_IK: u8 = 1;

pub const DATA_HEADER_LEN: usize = 16;
pub const COOKIE_LEN: usize = 16;
pub const BUILD_LEN: usize = 32;
pub const IDENTITY_PUB_LEN: usize = 32;
pub const SIGNATURE_LEN: usize = 64;

pub struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn read_u8(&mut self) -> Result<u8, Error> {
        let bytes = self.read_bytes(1)?;
        Ok(bytes[0])
    }

    pub fn read_u16(&mut self) -> Result<u16, Error> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn read_u32(&mut self) -> Result<u32, Error> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn read_u64(&mut self) -> Result<u64, Error> {
        let bytes = self.read_bytes(8)?;
        let mut out = [0u8; 8];
        out.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(out))
    }

    pub fn read_array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let bytes = self.read_bytes(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(bytes);
        Ok(out)
    }

    pub fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(Error::Protocol("length overflow"))?;
        if end > self.data.len() {
            return Err(Error::Protocol("truncated packet"));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn finish(&self) -> Result<(), Error> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(Error::Protocol("trailing bytes"))
        }
    }
}

pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn put_u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    pub fn put_u16(&mut self, value: u16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Hello<'a> {
    pub protocol: u16,
    pub mode: u8,
    pub cookie: Option<[u8; COOKIE_LEN]>,
    pub build: [u8; BUILD_LEN],
    pub noise: &'a [u8],
}

pub fn encode_hello(hello: &Hello<'_>) -> Vec<u8> {
    let mut out = Writer::with_capacity(64 + hello.noise.len());
    out.put_u8(TAG_HELLO);
    out.put_u16(hello.protocol);
    out.put_u8(hello.mode);
    out.put_u8(u8::from(hello.cookie.is_some()));
    out.put_bytes(&hello.build);
    if let Some(cookie) = &hello.cookie {
        out.put_bytes(cookie);
    }
    out.put_u16(hello.noise.len() as u16);
    out.put_bytes(hello.noise);
    out.into_vec()
}

pub fn decode_hello(data: &[u8]) -> Result<Hello<'_>, Error> {
    let mut cursor = Cursor::new(data);
    let tag = cursor.read_u8()?;
    if tag != TAG_HELLO {
        return Err(Error::Protocol("not a hello"));
    }
    let protocol = cursor.read_u16()?;
    let mode = cursor.read_u8()?;
    if mode != MODE_XX && mode != MODE_IK {
        return Err(Error::Protocol("unknown handshake mode"));
    }
    let has_cookie = cursor.read_u8()?;
    if has_cookie > 1 {
        return Err(Error::Protocol("bad cookie flag"));
    }
    let build = cursor.read_array::<BUILD_LEN>()?;
    let cookie = if has_cookie == 1 {
        Some(cursor.read_array::<COOKIE_LEN>()?)
    } else {
        None
    };
    let noise_len = usize::from(cursor.read_u16()?);
    if noise_len > 1024 {
        return Err(Error::Protocol("noise message too large"));
    }
    let noise = cursor.read_bytes(noise_len)?;
    cursor.finish()?;
    Ok(Hello {
        protocol,
        mode,
        cookie,
        build,
        noise,
    })
}

pub fn encode_challenge(protocol: u16, cookie: &[u8; COOKIE_LEN]) -> Vec<u8> {
    let mut out = Writer::with_capacity(19);
    out.put_u8(TAG_CHALLENGE);
    out.put_u16(protocol);
    out.put_bytes(cookie);
    out.into_vec()
}

pub fn decode_challenge(data: &[u8]) -> Result<(u16, [u8; COOKIE_LEN]), Error> {
    let mut cursor = Cursor::new(data);
    if cursor.read_u8()? != TAG_CHALLENGE {
        return Err(Error::Protocol("not a challenge"));
    }
    let protocol = cursor.read_u16()?;
    let cookie = cursor.read_array::<COOKIE_LEN>()?;
    cursor.finish()?;
    Ok((protocol, cookie))
}

pub fn encode_server_msg(protocol: u16, conn_id: u32, noise: &[u8]) -> Vec<u8> {
    let mut out = Writer::with_capacity(11 + noise.len());
    out.put_u8(TAG_SERVER_MSG);
    out.put_u16(protocol);
    out.put_u32(conn_id);
    out.put_u16(noise.len() as u16);
    out.put_bytes(noise);
    out.into_vec()
}

pub fn decode_server_msg(data: &[u8]) -> Result<(u16, u32, &[u8]), Error> {
    let mut cursor = Cursor::new(data);
    if cursor.read_u8()? != TAG_SERVER_MSG {
        return Err(Error::Protocol("not a server message"));
    }
    let protocol = cursor.read_u16()?;
    let conn_id = cursor.read_u32()?;
    let noise_len = usize::from(cursor.read_u16()?);
    if noise_len > 1024 {
        return Err(Error::Protocol("noise message too large"));
    }
    let noise = cursor.read_bytes(noise_len)?;
    cursor.finish()?;
    Ok((protocol, conn_id, noise))
}

pub fn encode_client_finish(protocol: u16, conn_id: u32, noise: &[u8]) -> Vec<u8> {
    let mut out = Writer::with_capacity(11 + noise.len());
    out.put_u8(TAG_CLIENT_FINISH);
    out.put_u16(protocol);
    out.put_u32(conn_id);
    out.put_u16(noise.len() as u16);
    out.put_bytes(noise);
    out.into_vec()
}

pub fn decode_client_finish(data: &[u8]) -> Result<(u16, u32, &[u8]), Error> {
    let mut cursor = Cursor::new(data);
    if cursor.read_u8()? != TAG_CLIENT_FINISH {
        return Err(Error::Protocol("not a client finish"));
    }
    let protocol = cursor.read_u16()?;
    let conn_id = cursor.read_u32()?;
    let noise_len = usize::from(cursor.read_u16()?);
    if noise_len > 1024 {
        return Err(Error::Protocol("noise message too large"));
    }
    let noise = cursor.read_bytes(noise_len)?;
    cursor.finish()?;
    Ok((protocol, conn_id, noise))
}

pub fn encode_reject(reject: &Reject) -> Vec<u8> {
    let mut out = Writer::with_capacity(38);
    out.put_u8(TAG_REJECT);
    out.put_u16(reject.code.raw());
    out.put_u16(reject.server_protocol);
    out.put_bytes(&reject.server_build);
    out.into_vec()
}

pub fn decode_reject(data: &[u8]) -> Result<Reject, Error> {
    let mut cursor = Cursor::new(data);
    if cursor.read_u8()? != TAG_REJECT {
        return Err(Error::Protocol("not a reject"));
    }
    let raw = cursor.read_u16()?;
    let server_protocol = cursor.read_u16()?;
    let server_build = cursor.read_array::<BUILD_LEN>()?;
    cursor.finish()?;
    Ok(Reject {
        code: RejectCode::from_raw(raw),
        server_protocol,
        server_build,
    })
}

#[derive(Clone, Copy, Debug)]
pub struct DataHeader {
    pub conn_id: u32,
    pub packet_number: u64,
    pub key_generation: u16,
    pub flags: u8,
}

pub fn encode_data_header(header: DataHeader) -> [u8; DATA_HEADER_LEN] {
    let mut out = Writer::with_capacity(DATA_HEADER_LEN);
    out.put_u8(TAG_DATA);
    out.put_u32(header.conn_id);
    out.put_u64(header.packet_number);
    out.put_u16(header.key_generation);
    out.put_u8(header.flags);
    let mut bytes = [0u8; DATA_HEADER_LEN];
    bytes.copy_from_slice(out.as_slice());
    bytes
}

pub fn encode_data(header: DataHeader, ciphertext: &[u8]) -> Vec<u8> {
    let mut out = Writer::with_capacity(DATA_HEADER_LEN + ciphertext.len());
    out.put_bytes(&encode_data_header(header));
    out.put_bytes(ciphertext);
    out.into_vec()
}

pub fn decode_data(data: &[u8]) -> Result<(DataHeader, &[u8]), Error> {
    if data.len() < DATA_HEADER_LEN {
        return Err(Error::Protocol("short data packet"));
    }
    let mut cursor = Cursor::new(data);
    let tag = cursor.read_u8()?;
    if tag != TAG_DATA {
        return Err(Error::Protocol("not a data packet"));
    }
    let header = DataHeader {
        conn_id: cursor.read_u32()?,
        packet_number: cursor.read_u64()?,
        key_generation: cursor.read_u16()?,
        flags: cursor.read_u8()?,
    };
    if header.flags != 0 {
        return Err(Error::Protocol("unknown data flags"));
    }
    let body = &data[DATA_HEADER_LEN..];
    if body.len() < 16 {
        return Err(Error::Protocol("missing auth tag"));
    }
    Ok((header, body))
}

/// Builds the canonical cookie input: peer address, protocol fields and the Noise hello frame.
pub fn cookie_input(
    peer: SocketAddr,
    protocol: u16,
    mode: u8,
    build: &[u8; BUILD_LEN],
    noise: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + noise.len());
    match peer {
        SocketAddr::V4(addr) => {
            out.push(4);
            out.extend_from_slice(&addr.ip().octets());
            out.extend_from_slice(&addr.port().to_le_bytes());
        }
        SocketAddr::V6(addr) => {
            out.push(6);
            out.extend_from_slice(&addr.ip().octets());
            out.extend_from_slice(&addr.port().to_le_bytes());
            out.extend_from_slice(&addr.flowinfo().to_le_bytes());
            out.extend_from_slice(&addr.scope_id().to_le_bytes());
        }
    }
    out.extend_from_slice(&protocol.to_le_bytes());
    out.push(mode);
    out.extend_from_slice(build);
    out.extend_from_slice(&(noise.len() as u16).to_le_bytes());
    out.extend_from_slice(noise);
    out
}

/// Fingerprint helper used by pins and diagnostics.
pub fn fingerprint_from_pub(pubkey: &[u8; 32]) -> IdentityFingerprint {
    use blake2::digest::Digest;

    let mut hasher = blake2::Blake2s256::new();
    Digest::update(&mut hasher, b"anchor-net-identity-v1");
    Digest::update(&mut hasher, pubkey);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    IdentityFingerprint(out)
}
