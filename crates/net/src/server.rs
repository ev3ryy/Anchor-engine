//! Server-side endpoint: stateless cookie challenges, Noise responder handshakes and sessions.

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;

use snow::HandshakeState;

use crate::handshake::{self, CookieMaker, Mode};
use crate::identity::{IdentityFingerprint, ServerIdentity};
use crate::session::{ConnectionId, Event, Session, SessionMetrics};
use crate::wire;
use crate::{Channel, DisconnectReason, Error, NetConfig, Priority, Reject, RejectCode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    Connected {
        peer: SocketAddr,
        connection: ConnectionId,
        identity: IdentityFingerprint,
    },
    Message {
        peer: SocketAddr,
        connection: ConnectionId,
        channel: Channel,
        data: Vec<u8>,
    },
    Disconnected {
        peer: SocketAddr,
        connection: ConnectionId,
        reason: DisconnectReason,
    },
}

struct PendingHandshake {
    peer: SocketAddr,
    conn_id: u32,
    mode: Mode,
    msg1: Vec<u8>,
    noise: Option<HandshakeState>,
    transport: Option<([u8; 32], [u8; 32])>,
    server_msg: Vec<u8>,
    created_ms: u64,
}

struct ServerConnection {
    peer: SocketAddr,
    session: Session,
}

pub struct Server {
    config: NetConfig,
    identity: ServerIdentity,
    cookie: CookieMaker,
    next_conn_id: u32,
    pending: BTreeMap<u32, PendingHandshake>,
    pending_by_addr: BTreeMap<SocketAddr, u32>,
    connections: BTreeMap<u32, ServerConnection>,
    outbox: VecDeque<(SocketAddr, Vec<u8>)>,
    events: VecDeque<ServerEvent>,
    metrics: ServerMetrics,
    poll_cursor: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ServerMetrics {
    pub malformed_packets: u64,
    pub auth_failures: u64,
    pub rejected_handshakes: u64,
    pub pending_timeouts: u64,
    pub connections_accepted: u64,
    pub connections_timed_out: u64,
}

impl Server {
    pub fn new(config: NetConfig, identity: ServerIdentity) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            identity,
            cookie: CookieMaker::generate()?,
            next_conn_id: 1,
            pending: BTreeMap::new(),
            pending_by_addr: BTreeMap::new(),
            connections: BTreeMap::new(),
            outbox: VecDeque::new(),
            events: VecDeque::new(),
            metrics: ServerMetrics::default(),
            poll_cursor: 0,
        })
    }

    pub fn config(&self) -> &NetConfig {
        &self.config
    }

    pub fn identity(&self) -> &ServerIdentity {
        &self.identity
    }

    pub fn metrics(&self) -> ServerMetrics {
        self.metrics
    }

    pub fn pop_event(&mut self) -> Option<ServerEvent> {
        self.events.pop_front()
    }

    pub fn connection_count(&self) -> usize {
        self.connections.len()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn is_connected(&self, id: ConnectionId) -> bool {
        self.connections.contains_key(&id.0)
    }

    pub fn metrics_for(&self, id: ConnectionId) -> Option<SessionMetrics> {
        self.connections.get(&id.0).map(|c| c.session.metrics())
    }

    pub fn handle_packet(&mut self, peer: SocketAddr, bytes: &[u8], now_ms: u64) {
        let Some(&tag) = bytes.first() else {
            self.metrics.malformed_packets += 1;
            return;
        };
        let result = match tag {
            wire::TAG_HELLO => self.handle_hello(peer, bytes, now_ms),
            wire::TAG_CLIENT_FINISH => self.handle_finish(peer, bytes, now_ms),
            wire::TAG_DATA => self.handle_data(peer, bytes, now_ms),
            _ => {
                self.metrics.malformed_packets += 1;
                return;
            }
        };
        if let Err(err) = result {
            match err {
                Error::Protocol(_) => self.metrics.malformed_packets += 1,
                Error::Crypto(_) => self.metrics.auth_failures += 1,
                _ => {}
            }
        }
    }

    fn send_reject(&mut self, peer: SocketAddr, code: RejectCode) {
        self.metrics.rejected_handshakes += 1;
        let reject = Reject {
            code,
            server_protocol: self.config.protocol_version,
            server_build: self.config.build_id,
        };
        self.outbox.push_back((peer, wire::encode_reject(&reject)));
    }

    fn handle_hello(&mut self, peer: SocketAddr, bytes: &[u8], now_ms: u64) -> Result<(), Error> {
        let hello = wire::decode_hello(bytes)?;
        if hello.protocol != self.config.protocol_version {
            self.send_reject(peer, RejectCode::ProtocolVersion);
            return Ok(());
        }
        if hello.build != self.config.build_id {
            self.send_reject(peer, RejectCode::BuildMismatch);
            return Ok(());
        }
        let Some(mode) = Mode::from_wire(hello.mode) else {
            return Err(Error::Protocol("unknown handshake mode"));
        };
        if self.config.require_cookie {
            match &hello.cookie {
                None => {
                    let cookie = self.cookie.make(
                        peer,
                        hello.protocol,
                        hello.mode,
                        &hello.build,
                        hello.noise,
                    )?;
                    self.outbox
                        .push_back((peer, wire::encode_challenge(hello.protocol, &cookie)));
                    return Ok(());
                }
                Some(cookie) => {
                    if !self.cookie.verify(
                        peer,
                        hello.protocol,
                        hello.mode,
                        &hello.build,
                        hello.noise,
                        cookie,
                    ) {
                        self.metrics.auth_failures += 1;
                        return Ok(());
                    }
                }
            }
        }
        if let Some(existing_id) = self.pending_by_addr.get(&peer).copied() {
            if let Some(existing) = self.pending.get(&existing_id) {
                if existing.mode == mode && existing.msg1 == hello.noise {
                    let packet = existing.server_msg.clone();
                    self.outbox.push_back((peer, packet));
                    return Ok(());
                }
            }
            self.remove_pending(existing_id);
        }
        if self.connections.len() + self.pending.len() >= self.config.max_connections {
            self.send_reject(peer, RejectCode::ServerFull);
            return Ok(());
        }
        let mut noise =
            handshake::build_responder(&self.config, mode, self.identity.static_private())?;
        let _ = handshake::read_handshake(&mut noise, hello.noise, 256)?;
        let proof = self.identity.proof();
        let msg2 = handshake::write_handshake(&mut noise, &proof)?;
        let (transport, noise) = if mode == Mode::Ik {
            let split = noise.dangerously_get_raw_split();
            (Some((split.1, split.0)), None)
        } else {
            (None, Some(noise))
        };
        let conn_id = self.next_conn_id;
        self.next_conn_id = self.next_conn_id.wrapping_add(1).max(1);
        let server_msg = wire::encode_server_msg(self.config.protocol_version, conn_id, &msg2);
        self.outbox.push_back((peer, server_msg.clone()));
        let pending = PendingHandshake {
            peer,
            conn_id,
            mode,
            msg1: hello.noise.to_vec(),
            noise,
            transport,
            server_msg,
            created_ms: now_ms,
        };
        self.pending.insert(conn_id, pending);
        self.pending_by_addr.insert(peer, conn_id);
        Ok(())
    }

    fn remove_pending(&mut self, id: u32) {
        if let Some(pending) = self.pending.remove(&id) {
            if self.pending_by_addr.get(&pending.peer) == Some(&id) {
                self.pending_by_addr.remove(&pending.peer);
            }
        }
    }

    fn handle_finish(&mut self, peer: SocketAddr, bytes: &[u8], now_ms: u64) -> Result<(), Error> {
        let (proto, conn_id, noise3) = wire::decode_client_finish(bytes)?;
        if proto != self.config.protocol_version {
            self.send_reject(peer, RejectCode::ProtocolVersion);
            return Ok(());
        }
        let Some(pending_peer_id) = self.pending_by_addr.get(&peer).copied() else {
            if let Some(conn) = self.connections.get_mut(&conn_id) {
                if conn.peer == peer {
                    conn.session.kick();
                }
            }
            return Ok(());
        };
        if pending_peer_id != conn_id {
            return Ok(());
        }
        let Some(pending) = self.pending.remove(&conn_id) else {
            return Ok(());
        };
        self.pending_by_addr.remove(&peer);
        let (send_key, recv_key) = if let Some(keys) = pending.transport {
            if !noise3.is_empty() {
                return Err(Error::Protocol("unexpected finish payload"));
            }
            keys
        } else {
            let Some(mut noise) = pending.noise else {
                return Err(Error::Protocol("missing responder handshake state"));
            };
            let payload = handshake::read_handshake(&mut noise, noise3, 256)?;
            if !payload.is_empty() {
                return Err(Error::Protocol("unexpected finish payload"));
            }
            let split = noise.dangerously_get_raw_split();
            (split.1, split.0)
        };
        let mut session = Session::new(
            self.config.clone(),
            ConnectionId(conn_id),
            send_key,
            recv_key,
            now_ms,
        );
        session.kick();
        self.connections
            .insert(conn_id, ServerConnection { peer, session });
        self.metrics.connections_accepted += 1;
        self.events.push_back(ServerEvent::Connected {
            peer,
            connection: ConnectionId(conn_id),
            identity: self.identity.fingerprint(),
        });
        Ok(())
    }

    fn handle_data(&mut self, peer: SocketAddr, bytes: &[u8], now_ms: u64) -> Result<(), Error> {
        let (header, _) = wire::decode_data(bytes)?;
        let Some(connection) = self.connections.get_mut(&header.conn_id) else {
            return Ok(());
        };
        if connection.peer != peer {
            self.metrics.malformed_packets += 1;
            return Ok(());
        }
        let id = ConnectionId(header.conn_id);
        if let Err(err) = connection.session.handle_datagram(bytes, now_ms) {
            return Err(err);
        }
        let mut messages = Vec::new();
        let mut disconnected = None;
        while let Some(event) = connection.session.pop_event() {
            match event {
                Event::Message { channel, data } => messages.push((channel, data)),
                Event::Disconnected(reason) => {
                    if disconnected.is_none() {
                        disconnected = Some(reason);
                    }
                }
            }
        }
        for (channel, data) in messages {
            self.events.push_back(ServerEvent::Message {
                peer,
                connection: id,
                channel,
                data,
            });
        }
        if let Some(reason) = disconnected {
            self.events.push_back(ServerEvent::Disconnected {
                peer,
                connection: id,
                reason,
            });
        }
        Ok(())
    }

    pub fn send(
        &mut self,
        id: ConnectionId,
        channel: Channel,
        priority: Priority,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), Error> {
        let connection = self.connections.get_mut(&id.0).ok_or(Error::NotConnected)?;
        connection.session.send(channel, priority, data, now_ms)
    }

    pub fn send_latest(
        &mut self,
        id: ConnectionId,
        lane: u8,
        priority: Priority,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), Error> {
        let connection = self.connections.get_mut(&id.0).ok_or(Error::NotConnected)?;
        connection.session.send_latest(lane, priority, data, now_ms)
    }

    pub fn disconnect(&mut self, id: ConnectionId, now_ms: u64) {
        let Some(connection) = self.connections.get_mut(&id.0) else {
            return;
        };
        if connection.session.is_closing() {
            return;
        }
        connection.session.disconnect(0, now_ms);
        self.events.push_back(ServerEvent::Disconnected {
            peer: connection.peer,
            connection: id,
            reason: DisconnectReason::Local,
        });
    }

    pub fn update(&mut self, now_ms: u64) {
        let expired: Vec<u32> = self
            .pending
            .values()
            .filter(|pending| {
                now_ms.saturating_sub(pending.created_ms) >= self.config.handshake_timeout_ms
            })
            .map(|pending| pending.conn_id)
            .collect();
        for id in expired {
            self.remove_pending(id);
            self.metrics.pending_timeouts += 1;
        }

        let mut timed_out = Vec::new();
        let mut finished = Vec::new();
        for (&id, connection) in &mut self.connections {
            connection.session.update(now_ms);
            if connection.session.timed_out(now_ms) {
                timed_out.push((id, connection.peer, connection.session.connection_id()));
            } else if connection.session.is_finished(now_ms) {
                finished.push(id);
            }
        }
        for (id, peer, connection) in timed_out {
            self.connections.remove(&id);
            self.metrics.connections_timed_out += 1;
            self.events.push_back(ServerEvent::Disconnected {
                peer,
                connection,
                reason: DisconnectReason::Timeout,
            });
        }
        for id in finished {
            self.connections.remove(&id);
        }
    }

    pub fn poll_transmit(&mut self, now_ms: u64) -> Option<(SocketAddr, Vec<u8>)> {
        if let Some(packet) = self.outbox.pop_front() {
            return Some(packet);
        }
        if self.connections.is_empty() {
            return None;
        }
        let ids: Vec<u32> = self.connections.keys().copied().collect();
        let start = ids
            .iter()
            .position(|id| *id > self.poll_cursor)
            .unwrap_or(0);
        for step in 0..ids.len() {
            let key = ids[(start + step) % ids.len()];
            let Some(connection) = self.connections.get_mut(&key) else {
                continue;
            };
            if let Ok(Some(packet)) = connection.session.poll_transmit(now_ms) {
                let peer = connection.peer;
                self.poll_cursor = key;
                return Some((peer, packet));
            }
        }
        None
    }
}
