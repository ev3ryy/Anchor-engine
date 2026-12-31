//! Client-side connection state machine: handshake, session lifetime and events.

use std::collections::VecDeque;
use std::net::SocketAddr;

use snow::HandshakeState;

use crate::handshake::{self, Mode};
use crate::identity::{self, IdentityFingerprint, ServerPin};
use crate::session::{ConnectionId, Session, SessionMetrics};
use crate::wire::{self, Hello};
use crate::{Channel, DisconnectReason, Error, Event, NetConfig, Priority, Reject};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientEvent {
    Connected {
        connection: ConnectionId,
        identity: IdentityFingerprint,
        public_key: [u8; 32],
        static_key: [u8; 32],
        mode: Mode,
    },
    Message {
        channel: Channel,
        data: Vec<u8>,
    },
    Disconnected(DisconnectReason),
}

struct Handshake {
    mode: Mode,
    pin: Option<ServerPin>,
    noise: Option<HandshakeState>,
    msg1: Vec<u8>,
    hello: Vec<u8>,
    cookie: Option<[u8; 16]>,
    started_ms: u64,
    last_retry_ms: u64,
}

struct FinishRetry {
    packet: Vec<u8>,
    last_sent_ms: u64,
    deadline_ms: u64,
}

enum Phase {
    Idle,
    Handshaking(Handshake),
    Established {
        session: Session,
        finish: Option<FinishRetry>,
    },
    Closing {
        session: Session,
    },
    Closed,
}

pub struct Client {
    config: NetConfig,
    static_private: [u8; 32],
    target: Option<SocketAddr>,
    phase: Phase,
    outbox: VecDeque<Vec<u8>>,
    events: VecDeque<ClientEvent>,
}

impl Client {
    pub fn new(config: NetConfig) -> Result<Self, Error> {
        config.validate()?;
        let params = handshake::noise_params(Mode::Xx)?;
        let keys = snow::Builder::new(params)
            .generate_keypair()
            .map_err(|_| Error::Crypto("client static key generation failed"))?;
        if keys.private.len() != 32 {
            return Err(Error::Crypto("unexpected static key size"));
        }
        let mut static_private = [0u8; 32];
        static_private.copy_from_slice(&keys.private);
        Ok(Self {
            config,
            static_private,
            target: None,
            phase: Phase::Idle,
            outbox: VecDeque::new(),
            events: VecDeque::new(),
        })
    }

    pub fn config(&self) -> &NetConfig {
        &self.config
    }

    pub fn is_established(&self) -> bool {
        matches!(self.phase, Phase::Established { .. })
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.phase, Phase::Closed)
    }

    pub fn connection_id(&self) -> Option<ConnectionId> {
        match &self.phase {
            Phase::Established { session, .. } | Phase::Closing { session } => {
                Some(session.connection_id())
            }
            _ => None,
        }
    }

    pub fn metrics(&self) -> Option<SessionMetrics> {
        match &self.phase {
            Phase::Established { session, .. } | Phase::Closing { session } => {
                Some(session.metrics())
            }
            _ => None,
        }
    }

    pub fn pop_event(&mut self) -> Option<ClientEvent> {
        self.events.pop_front()
    }

    pub fn connect(
        &mut self,
        server: SocketAddr,
        pin: Option<ServerPin>,
        now_ms: u64,
    ) -> Result<(), Error> {
        if matches!(
            self.phase,
            Phase::Handshaking(_) | Phase::Established { .. } | Phase::Closing { .. }
        ) {
            return Err(Error::AlreadyConnected);
        }
        self.outbox.clear();
        self.events.clear();
        self.target = Some(server);
        let mode = if pin.and_then(|p| p.static_key).is_some() {
            Mode::Ik
        } else {
            Mode::Xx
        };
        let server_static = pin.and_then(|p| p.static_key);
        let mut noise = handshake::build_initiator(
            &self.config,
            mode,
            &self.static_private,
            server_static.as_ref(),
        )?;
        let msg1 = handshake::write_handshake(&mut noise, &[])?;
        let hello = wire::encode_hello(&Hello {
            protocol: self.config.protocol_version,
            mode: mode.wire(),
            cookie: None,
            build: self.config.build_id,
            noise: &msg1,
        });
        self.outbox.push_back(hello.clone());
        self.phase = Phase::Handshaking(Handshake {
            mode,
            pin,
            noise: Some(noise),
            msg1,
            hello,
            cookie: None,
            started_ms: now_ms,
            last_retry_ms: now_ms,
        });
        Ok(())
    }

    pub fn send(
        &mut self,
        channel: Channel,
        priority: Priority,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), Error> {
        match &mut self.phase {
            Phase::Established { session, .. } | Phase::Closing { session } => {
                session.send(channel, priority, data, now_ms)
            }
            _ => Err(Error::NotConnected),
        }
    }

    pub fn send_latest(
        &mut self,
        lane: u8,
        priority: Priority,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), Error> {
        match &mut self.phase {
            Phase::Established { session, .. } | Phase::Closing { session } => {
                session.send_latest(lane, priority, data, now_ms)
            }
            _ => Err(Error::NotConnected),
        }
    }

    pub fn disconnect(&mut self, now_ms: u64) {
        let phase = std::mem::replace(&mut self.phase, Phase::Closed);
        match phase {
            Phase::Handshaking(_) => {
                self.events
                    .push_back(ClientEvent::Disconnected(DisconnectReason::Local));
            }
            Phase::Established { mut session, .. } => {
                session.disconnect(0, now_ms);
                self.phase = Phase::Closing { session };
                self.events
                    .push_back(ClientEvent::Disconnected(DisconnectReason::Local));
            }
            Phase::Closing { session } => {
                self.phase = Phase::Closing { session };
            }
            other => {
                self.phase = other;
            }
        }
    }

    pub fn update(&mut self, now_ms: u64) {
        match &mut self.phase {
            Phase::Handshaking(hs) => {
                if now_ms.saturating_sub(hs.started_ms) >= self.config.handshake_timeout_ms {
                    self.phase = Phase::Closed;
                    self.events
                        .push_back(ClientEvent::Disconnected(DisconnectReason::Timeout));
                }
            }
            Phase::Established { session, finish } => {
                session.update(now_ms);
                if let Some(retry) = finish {
                    if now_ms >= retry.deadline_ms {
                        *finish = None;
                    }
                }
                if session.timed_out(now_ms) {
                    self.phase = Phase::Closed;
                    self.events
                        .push_back(ClientEvent::Disconnected(DisconnectReason::Timeout));
                } else if session.is_closing() && session.is_finished(now_ms) {
                    self.phase = Phase::Closed;
                }
            }
            Phase::Closing { session } => {
                session.update(now_ms);
                if session.is_finished(now_ms) {
                    self.phase = Phase::Closed;
                }
            }
            Phase::Idle | Phase::Closed => {}
        }
    }

    pub fn poll_transmit(&mut self, now_ms: u64) -> Option<Vec<u8>> {
        if let Some(packet) = self.outbox.pop_front() {
            return Some(packet);
        }
        match &mut self.phase {
            Phase::Handshaking(hs) => {
                if now_ms.saturating_sub(hs.started_ms) >= self.config.handshake_timeout_ms {
                    return None;
                }
                if now_ms.saturating_sub(hs.last_retry_ms) >= self.config.handshake_retry_ms {
                    hs.last_retry_ms = now_ms;
                    return Some(hs.hello.clone());
                }
                None
            }
            Phase::Established { session, finish } => {
                if let Some(retry) = finish {
                    if now_ms < retry.deadline_ms
                        && now_ms.saturating_sub(retry.last_sent_ms)
                            >= self.config.handshake_retry_ms
                    {
                        retry.last_sent_ms = now_ms;
                        return Some(retry.packet.clone());
                    }
                }
                session.poll_transmit(now_ms).ok().flatten()
            }
            Phase::Closing { session } => session.poll_transmit(now_ms).ok().flatten(),
            Phase::Idle | Phase::Closed => None,
        }
    }

    pub fn handle_packet(&mut self, bytes: &[u8], now_ms: u64) -> Result<(), Error> {
        let tag = *bytes.first().ok_or(Error::Protocol("empty packet"))?;
        if matches!(self.phase, Phase::Idle | Phase::Closed) {
            return Ok(());
        }
        if matches!(self.phase, Phase::Handshaking(_)) {
            return self.handle_handshake_packet(tag, bytes, now_ms);
        }
        if let Phase::Closing { session } = &mut self.phase {
            if tag == wire::TAG_DATA {
                let _ = session.handle_datagram(bytes, now_ms);
            }
            return Ok(());
        }
        {
            let Phase::Established { session, finish } = &mut self.phase else {
                return Ok(());
            };
            if tag != wire::TAG_DATA {
                return Err(Error::Protocol("unexpected packet after handshake"));
            }
            session.handle_datagram(bytes, now_ms)?;
            // Any authenticated server packet proves the server consumed our finish.
            if finish.is_some() {
                *finish = None;
            }
        }
        self.drain_session_events();
        Ok(())
    }

    fn handle_handshake_packet(&mut self, tag: u8, bytes: &[u8], now_ms: u64) -> Result<(), Error> {
        if tag == wire::TAG_REJECT {
            let reject = wire::decode_reject(bytes)?;
            self.fail_handshake(DisconnectReason::Rejected(reject));
            return Ok(());
        }
        if tag == wire::TAG_CHALLENGE {
            let (proto, cookie) = wire::decode_challenge(bytes)?;
            if proto != self.config.protocol_version {
                self.fail_handshake(DisconnectReason::Rejected(Reject {
                    code: crate::RejectCode::ProtocolVersion,
                    server_protocol: proto,
                    server_build: [0; 32],
                }));
                return Ok(());
            }
            let Phase::Handshaking(hs) = &mut self.phase else {
                return Ok(());
            };
            hs.cookie = Some(cookie);
            hs.hello = wire::encode_hello(&Hello {
                protocol: self.config.protocol_version,
                mode: hs.mode.wire(),
                cookie: Some(cookie),
                build: self.config.build_id,
                noise: &hs.msg1,
            });
            hs.last_retry_ms = now_ms;
            self.outbox.push_back(hs.hello.clone());
            return Ok(());
        }
        if tag != wire::TAG_SERVER_MSG {
            return Err(Error::Protocol("unexpected handshake packet"));
        }
        let (proto, conn_id, noise2) = wire::decode_server_msg(bytes)?;
        if proto != self.config.protocol_version {
            self.fail_handshake(DisconnectReason::Rejected(Reject {
                code: crate::RejectCode::ProtocolVersion,
                server_protocol: proto,
                server_build: [0; 32],
            }));
            return Ok(());
        }
        let phase = std::mem::replace(&mut self.phase, Phase::Closed);
        let Phase::Handshaking(mut hs) = phase else {
            return Ok(());
        };
        let Some(mut noise) = hs.noise.take() else {
            return Err(Error::Crypto("missing handshake state"));
        };
        let payload = match handshake::read_handshake(&mut noise, noise2, 256) {
            Ok(payload) => payload,
            Err(_) => {
                if let Some(pin) = hs.pin {
                    if hs.mode == Mode::Ik {
                        self.events.push_back(ClientEvent::Disconnected(
                            DisconnectReason::IdentityChanged {
                                expected: pin.fingerprint(),
                                got: IdentityFingerprint([0; 32]),
                            },
                        ));
                        return Ok(());
                    }
                }
                self.events
                    .push_back(ClientEvent::Disconnected(DisconnectReason::ProtocolError(
                        "handshake authentication failed",
                    )));
                return Ok(());
            }
        };
        let Some(remote) = noise.get_remote_static() else {
            self.events
                .push_back(ClientEvent::Disconnected(DisconnectReason::ProtocolError(
                    "missing server static key",
                )));
            return Ok(());
        };
        if remote.len() != 32 {
            self.events
                .push_back(ClientEvent::Disconnected(DisconnectReason::ProtocolError(
                    "bad server static key size",
                )));
            return Ok(());
        }
        let mut remote_static = [0u8; 32];
        remote_static.copy_from_slice(remote);
        let Ok((identity_pub, fingerprint)) = identity::verify_proof(&payload, &remote_static)
        else {
            self.events
                .push_back(ClientEvent::Disconnected(DisconnectReason::ProtocolError(
                    "server identity proof invalid",
                )));
            return Ok(());
        };
        if let Some(pin) = hs.pin {
            if pin.identity_public != identity_pub {
                self.events.push_back(ClientEvent::Disconnected(
                    DisconnectReason::IdentityChanged {
                        expected: pin.fingerprint(),
                        got: fingerprint,
                    },
                ));
                return Ok(());
            }
        }
        let (send_key, recv_key, finish_noise) = match hs.mode {
            Mode::Xx => {
                let Ok(msg3) = handshake::write_handshake(&mut noise, &[]) else {
                    self.events.push_back(ClientEvent::Disconnected(
                        DisconnectReason::ProtocolError("handshake write failed"),
                    ));
                    return Ok(());
                };
                let split = noise.dangerously_get_raw_split();
                (split.0, split.1, msg3)
            }
            Mode::Ik => {
                let split = noise.dangerously_get_raw_split();
                (split.0, split.1, Vec::new())
            }
        };
        let finish_packet =
            wire::encode_client_finish(self.config.protocol_version, conn_id, &finish_noise);
        let session = Session::new(
            self.config.clone(),
            ConnectionId(conn_id),
            send_key,
            recv_key,
            now_ms,
        );
        self.outbox.push_back(finish_packet.clone());
        self.events.push_back(ClientEvent::Connected {
            connection: ConnectionId(conn_id),
            identity: fingerprint,
            public_key: identity_pub,
            static_key: remote_static,
            mode: hs.mode,
        });
        self.phase = Phase::Established {
            session,
            finish: Some(FinishRetry {
                packet: finish_packet,
                last_sent_ms: now_ms,
                deadline_ms: now_ms.saturating_add(self.config.handshake_timeout_ms),
            }),
        };
        Ok(())
    }

    fn fail_handshake(&mut self, reason: DisconnectReason) {
        self.phase = Phase::Closed;
        self.events.push_back(ClientEvent::Disconnected(reason));
    }

    fn drain_session_events(&mut self) {
        let mut messages = Vec::new();
        let mut disconnected = None;
        if let Phase::Established { session, .. } = &mut self.phase {
            while let Some(event) = session.pop_event() {
                match event {
                    Event::Message { channel, data } => {
                        messages.push(ClientEvent::Message { channel, data })
                    }
                    Event::Disconnected(reason) => {
                        if disconnected.is_none() {
                            disconnected = Some(reason);
                        }
                    }
                }
            }
        }
        for message in messages {
            self.events.push_back(message);
        }
        if let Some(reason) = disconnected {
            let phase = std::mem::replace(&mut self.phase, Phase::Closed);
            if let Phase::Established { session, .. } = phase {
                self.phase = Phase::Closing { session };
            }
            self.events.push_back(ClientEvent::Disconnected(reason));
        }
    }
}
