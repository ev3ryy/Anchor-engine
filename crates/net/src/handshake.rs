//! Noise handshake setup, protocol binding and stateless cookies.

use std::net::SocketAddr;

use snow::params::NoiseParams;
use snow::{Builder, HandshakeState};

use crate::{Error, NetConfig, wire};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Xx,
    Ik,
}

impl Mode {
    pub const fn wire(self) -> u8 {
        match self {
            Self::Xx => wire::MODE_XX,
            Self::Ik => wire::MODE_IK,
        }
    }

    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            wire::MODE_XX => Some(Self::Xx),
            wire::MODE_IK => Some(Self::Ik),
            _ => None,
        }
    }

    const fn params_str(self) -> &'static str {
        match self {
            Self::Xx => "Noise_XX_25519_ChaChaPoly_BLAKE2s",
            Self::Ik => "Noise_IK_25519_ChaChaPoly_BLAKE2s",
        }
    }
}

pub fn noise_params(mode: Mode) -> Result<NoiseParams, Error> {
    mode.params_str()
        .parse()
        .map_err(|_| Error::Crypto("invalid noise parameters"))
}

pub fn prologue(config: &NetConfig, mode: Mode) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(b"anchor-net-handshake-v1");
    out.extend_from_slice(&config.protocol_version.to_le_bytes());
    out.extend_from_slice(&config.build_id);
    out.push(mode.wire());
    out
}

pub fn build_initiator(
    config: &NetConfig,
    mode: Mode,
    client_static_private: &[u8; 32],
    server_static: Option<&[u8; 32]>,
) -> Result<HandshakeState, Error> {
    let params = noise_params(mode)?;
    let prologue = prologue(config, mode);
    let mut builder = Builder::new(params)
        .local_private_key(client_static_private)
        .map_err(|_| Error::Crypto("bad local static key"))?
        .prologue(&prologue)
        .map_err(|_| Error::Crypto("bad prologue"))?;
    if let Some(server_static) = server_static {
        builder = builder
            .remote_public_key(server_static)
            .map_err(|_| Error::Crypto("bad server static key"))?;
    }
    builder
        .build_initiator()
        .map_err(|_| Error::Crypto("failed to build noise initiator"))
}

pub fn build_responder(
    config: &NetConfig,
    mode: Mode,
    server_static_private: &[u8; 32],
) -> Result<HandshakeState, Error> {
    let params = noise_params(mode)?;
    let prologue = prologue(config, mode);
    Builder::new(params)
        .local_private_key(server_static_private)
        .map_err(|_| Error::Crypto("bad local static key"))?
        .prologue(&prologue)
        .map_err(|_| Error::Crypto("bad prologue"))?
        .build_responder()
        .map_err(|_| Error::Crypto("failed to build noise responder"))
}

pub fn write_handshake(state: &mut HandshakeState, payload: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; 1024];
    let len = state
        .write_message(payload, &mut out)
        .map_err(|_| Error::Crypto("noise write failed"))?;
    out.truncate(len);
    Ok(out)
}

pub fn read_handshake(
    state: &mut HandshakeState,
    message: &[u8],
    payload_limit: usize,
) -> Result<Vec<u8>, Error> {
    if message.len() > 1024 {
        return Err(Error::Protocol("noise message too large"));
    }
    let mut payload = vec![0u8; payload_limit.max(1)];
    let len = state
        .read_message(message, &mut payload)
        .map_err(|_| Error::Crypto("noise read failed"))?;
    payload.truncate(len);
    Ok(payload)
}

/// Stateless cookie: keyed BLAKE2s over the peer address and the canonical hello fields.
pub struct CookieMaker {
    secret: [u8; 32],
}

impl CookieMaker {
    pub fn generate() -> Result<Self, Error> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|_| Error::Crypto("system randomness failed"))?;
        Ok(Self { secret })
    }

    pub fn make(
        &self,
        peer: SocketAddr,
        protocol: u16,
        mode: u8,
        build: &[u8; 32],
        noise: &[u8],
    ) -> Result<[u8; wire::COOKIE_LEN], Error> {
        use blake2::digest::{KeyInit, Mac, Update};

        let input = wire::cookie_input(peer, protocol, mode, build, noise);
        let mut mac = <blake2::Blake2sMac<blake2::digest::consts::U16> as KeyInit>::new_from_slice(
            &self.secret,
        )
        .map_err(|_| Error::Crypto("cookie key rejected"))?;
        Update::update(&mut mac, &input);
        let tag = mac.finalize().into_bytes();
        let mut out = [0u8; wire::COOKIE_LEN];
        out.copy_from_slice(&tag);
        Ok(out)
    }

    pub fn verify(
        &self,
        peer: SocketAddr,
        protocol: u16,
        mode: u8,
        build: &[u8; 32],
        noise: &[u8],
        cookie: &[u8; wire::COOKIE_LEN],
    ) -> bool {
        let Ok(expected) = self.make(peer, protocol, mode, build, noise) else {
            return false;
        };
        let mut diff = 0u8;
        for (a, b) in expected.iter().zip(cookie.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}
