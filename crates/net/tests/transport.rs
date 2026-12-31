use std::net::SocketAddr;
use std::time::Duration;

use net::handshake::Mode;
use net::virtual_net::LinkProfile;
use net::{
    Channel, Client, ClientEvent, ConnectionId, DisconnectReason, NetConfig, Priority, RejectCode,
    Server, ServerEvent, ServerIdentity, ServerPin, VirtualNetwork,
};

const SERVER_ADDR: &str = "127.0.0.1:27015";
const CLIENT_ADDR: &str = "127.0.0.1:40000";

fn addr(text: &str) -> SocketAddr {
    text.parse().expect("valid test address")
}

fn config(build: u8) -> NetConfig {
    NetConfig {
        build_id: [build; 32],
        ..NetConfig::default()
    }
}

struct Harness {
    net: VirtualNetwork,
    server: Server,
    client: Client,
    server_addr: SocketAddr,
    client_addr: SocketAddr,
    now: u64,
    client_in: Vec<Vec<u8>>,
    server_in: Vec<Vec<u8>>,
    client_events: Vec<ClientEvent>,
    server_events: Vec<ServerEvent>,
    client_conn: Option<ConnectionId>,
    server_conn: Option<ConnectionId>,
}

impl Harness {
    fn new(server_config: NetConfig, client_config: NetConfig, profile: LinkProfile) -> Self {
        let identity = ServerIdentity::generate().expect("identity");
        let server = Server::new(server_config, identity).expect("server");
        let client = Client::new(client_config).expect("client");
        Self {
            net: VirtualNetwork::new(0x5eed, profile),
            server,
            client,
            server_addr: addr(SERVER_ADDR),
            client_addr: addr(CLIENT_ADDR),
            now: 0,
            client_in: Vec::new(),
            server_in: Vec::new(),
            client_events: Vec::new(),
            server_events: Vec::new(),
            client_conn: None,
            server_conn: None,
        }
    }

    fn connect(&mut self, pin: Option<ServerPin>) {
        self.client
            .connect(self.server_addr, pin, self.now)
            .expect("connect");
    }

    fn tick(&mut self, now: u64) {
        self.now = now;
        // deliver what is already due
        while let Some((from, packet)) = self.net.recv(self.server_addr, now) {
            self.server.handle_packet(from, &packet, now);
            self.server_in.push(packet);
        }
        while let Some((_from, packet)) = self.net.recv(self.client_addr, now) {
            let _ = self.client.handle_packet(&packet, now);
            self.client_in.push(packet);
        }
        self.client.update(now);
        self.server.update(now);
        loop {
            let Some(packet) = self.client.poll_transmit(now) else {
                break;
            };
            self.net
                .send(self.client_addr, self.server_addr, now, packet);
        }
        loop {
            let Some((to, packet)) = self.server.poll_transmit(now) else {
                break;
            };
            self.net.send(self.server_addr, to, now, packet);
        }
        while let Some(event) = self.client.pop_event() {
            if let ClientEvent::Connected { connection, .. } = &event {
                self.client_conn = Some(*connection);
            }
            self.client_events.push(event);
        }
        while let Some(event) = self.server.pop_event() {
            if let ServerEvent::Connected { connection, .. } = &event {
                self.server_conn = Some(*connection);
            }
            self.server_events.push(event);
        }
    }

    fn run_until(&mut self, end_ms: u64, step_ms: u64) {
        let mut now = self.now;
        while now <= end_ms {
            self.tick(now);
            now += step_ms;
        }
        self.now = now;
    }

    fn establish(&mut self, pin: Option<ServerPin>) {
        self.connect(pin);
        self.run_until(self.now + 2_000, 1);
        assert!(self.client.is_established(), "client did not establish");
    }

    fn client_messages(&self) -> Vec<(Channel, Vec<u8>)> {
        self.client_events
            .iter()
            .filter_map(|event| match event {
                ClientEvent::Message { channel, data } => Some((*channel, data.clone())),
                _ => None,
            })
            .collect()
    }

    fn server_messages(&self) -> Vec<(Channel, Vec<u8>)> {
        self.server_events
            .iter()
            .filter_map(|event| match event {
                ServerEvent::Message { channel, data, .. } => Some((*channel, data.clone())),
                _ => None,
            })
            .collect()
    }

    fn client_disconnect_reason(&self) -> Option<DisconnectReason> {
        self.client_events.iter().find_map(|event| match event {
            ClientEvent::Disconnected(reason) => Some(*reason),
            _ => None,
        })
    }
}

const STEP: u64 = 1;

#[test]
fn xx_handshake_reliable_and_unreliable_messages() {
    let mut h = Harness::new(config(7), config(7), LinkProfile::perfect());
    h.establish(None);
    let connected = h.client_events.iter().find_map(|event| match event {
        ClientEvent::Connected {
            mode,
            identity,
            static_key,
            public_key,
            ..
        } => Some((*mode, *identity, *static_key, *public_key)),
        _ => None,
    });
    let (mode, fingerprint, static_key, public_key) = connected.expect("connected event");
    assert_eq!(mode, Mode::Xx);
    assert_eq!(fingerprint, h.server.identity().fingerprint());
    assert_eq!(public_key, h.server.identity().identity_public());
    assert_eq!(static_key, h.server.identity().static_public());

    let server_conn = h.server_conn.expect("server connection");
    let client_conn = h.client_conn.expect("client connection");
    assert_eq!(server_conn, client_conn);

    h.client
        .send(
            Channel::ReliableOrdered(1),
            Priority::High,
            b"hello server",
            h.now,
        )
        .expect("send reliable");
    h.client
        .send(
            Channel::Unreliable(2),
            Priority::Normal,
            b"latest input",
            h.now,
        )
        .expect("send unreliable");
    h.run_until(h.now + 50, STEP);

    let messages = h.server_messages();
    assert!(
        messages
            .iter()
            .any(|(channel, data)| *channel == Channel::ReliableOrdered(1)
                && data == b"hello server")
    );
    assert!(
        messages
            .iter()
            .any(|(channel, data)| *channel == Channel::Unreliable(2) && data == b"latest input")
    );

    h.server
        .send(
            server_conn,
            Channel::ReliableOrdered(5),
            Priority::High,
            b"world",
            h.now,
        )
        .expect("server send");
    h.run_until(h.now + 50, STEP);
    assert!(
        h.client_messages()
            .iter()
            .any(|(channel, data)| *channel == Channel::ReliableOrdered(5) && data == b"world")
    );
}

#[test]
fn ik_handshake_with_pinned_server() {
    let mut second = Harness::new(config(3), config(3), LinkProfile::perfect());
    let pin = ServerPin::with_static(
        second.server.identity().identity_public(),
        second.server.identity().static_public(),
    );
    second.establish(Some(pin));
    let mode = second.client_events.iter().find_map(|event| match event {
        ClientEvent::Connected { mode, .. } => Some(*mode),
        _ => None,
    });
    assert_eq!(mode, Some(Mode::Ik));

    second
        .client
        .send(
            Channel::ReliableUnordered(0),
            Priority::Normal,
            b"ik works",
            second.now,
        )
        .expect("send");
    second.run_until(second.now + 50, STEP);
    assert!(
        second
            .server_messages()
            .iter()
            .any(|(_, data)| data == b"ik works")
    );
}

#[test]
fn pin_identity_change_is_rejected() {
    let other_identity = ServerIdentity::generate().expect("identity");
    let pin = ServerPin::identity_only(other_identity.identity_public());

    // New harness with pinned wrong identity and a fresh client.
    let mut pinned = Harness::new(config(3), config(3), LinkProfile::with_latency(20));
    pinned.connect(Some(pin));
    // Identity mismatch is reported right after the server's Noise message.
    pinned.run_until(pinned.now + 100, STEP);
    assert!(!pinned.client.is_established());
    match pinned.client_disconnect_reason() {
        Some(DisconnectReason::IdentityChanged { expected, got }) => {
            assert_eq!(expected, pin.fingerprint());
            assert_ne!(expected, got);
        }
        other => panic!("expected identity change, got {other:?}"),
    }
}

#[test]
fn pinned_ik_key_change_fails() {
    let mut client_config = config(3);
    client_config.handshake_timeout_ms = 400;
    let other = ServerIdentity::generate().expect("identity");
    let pin = ServerPin::with_static(other.identity_public(), other.static_public());
    let mut h2 = Harness::new(config(3), client_config, LinkProfile::with_latency(20));
    h2.client
        .connect(h2.server_addr, Some(pin), 0)
        .expect("connect");
    h2.run_until(600, STEP);
    assert!(!h2.client.is_established());
    let reason = h2.client_disconnect_reason();
    assert!(
        matches!(
            reason,
            Some(DisconnectReason::IdentityChanged { .. }) | Some(DisconnectReason::Timeout)
        ),
        "unexpected reason {reason:?}"
    );
    assert!(h2.server.metrics().auth_failures >= 1);
}

#[test]
fn build_and_protocol_mismatch_return_structured_rejects() {
    let mut h = Harness::new(config(1), config(2), LinkProfile::perfect());
    h.connect(None);
    h.run_until(100, STEP);
    match h.client_disconnect_reason() {
        Some(DisconnectReason::Rejected(reject)) => {
            assert_eq!(reject.code, RejectCode::BuildMismatch);
            assert_eq!(reject.server_protocol, 1);
            assert_eq!(reject.server_build, [1; 32]);
        }
        other => panic!("expected build mismatch, got {other:?}"),
    }

    let mut wrong_proto = config(5);
    wrong_proto.protocol_version = 2;
    let mut h2 = Harness::new(config(5), wrong_proto, LinkProfile::perfect());
    h2.connect(None);
    h2.run_until(100, STEP);
    match h2.client_disconnect_reason() {
        Some(DisconnectReason::Rejected(reject)) => {
            assert_eq!(reject.code, RejectCode::ProtocolVersion);
            assert_eq!(reject.server_protocol, 1);
        }
        other => panic!("expected protocol mismatch, got {other:?}"),
    }
}

#[test]
fn cookie_challenge_is_stateless_and_address_bound() {
    let mut server_config = config(4);
    server_config.require_cookie = true;
    let mut h = Harness::new(server_config, config(4), LinkProfile::perfect());
    h.connect(None);
    h.tick(0);
    // hello queued, delivered at next tick
    h.tick(1);
    assert_eq!(h.client_conn, None);
    assert!(!h.client.is_established());
    // challenge came back; retry should complete
    h.run_until(200, STEP);
    assert!(h.client.is_established());
    // First server response was a short challenge, never larger than the hello.
    let first_server = h.server_events.len();
    let _ = first_server;
    assert!(h.server_in.first().is_some_and(|hello| hello.len() > 19));
    assert!(h.client_in.iter().any(|packet| packet.len() == 19));

    // Replaying the cookie from another client address must not create a handshake.
    let hello = h.server_in.first().expect("hello").clone();
    // Build a cookie-bearing hello by taking the second client packet to the server.
    let with_cookie = h
        .server_in
        .iter()
        .find(|packet| packet.first() == Some(&1) && packet.len() > hello.len())
        .cloned()
        .expect("cookie hello");
    let other_peer = addr("127.0.0.1:55555");
    let before = h.server.pending_count();
    h.server.handle_packet(other_peer, &with_cookie, h.now);
    assert_eq!(h.server.pending_count(), before);
}

#[test]
fn reliable_fragmentation_and_loss_recovery() {
    let profile = LinkProfile {
        latency_ms: 40,
        jitter_ms: 5,
        loss_permille: 60,
        duplicate_permille: 20,
        bandwidth_bytes_per_sec: 0,
    };
    let mut h = Harness::new(config(6), config(6), profile);
    h.establish(None);
    let payload: Vec<u8> = (0..5_000u32).map(|i| (i % 251) as u8).collect();
    h.client
        .send(Channel::ReliableOrdered(3), Priority::High, &payload, h.now)
        .expect("large send");
    h.run_until(h.now + 3_000, 5);
    let received = h.server_messages();
    assert!(
        received
            .iter()
            .any(|(channel, data)| *channel == Channel::ReliableOrdered(3) && *data == payload),
        "large reliable message not delivered"
    );

    // Two ordered lanes do not block each other and unordered is independent.
    h.server_events.clear();
    h.client
        .send(Channel::ReliableOrdered(1), Priority::High, b"lane1", h.now)
        .unwrap();
    h.client
        .send(Channel::ReliableOrdered(2), Priority::High, b"lane2", h.now)
        .unwrap();
    h.client
        .send(
            Channel::ReliableUnordered(1),
            Priority::High,
            b"unordered",
            h.now,
        )
        .unwrap();
    h.run_until(h.now + 1_500, 5);
    let msgs = h.server_messages();
    for expected in [
        (Channel::ReliableOrdered(1), b"lane1".to_vec()),
        (Channel::ReliableOrdered(2), b"lane2".to_vec()),
        (Channel::ReliableUnordered(1), b"unordered".to_vec()),
    ] {
        assert!(msgs.contains(&expected), "missing {expected:?}");
    }
}

#[test]
fn unreliable_loss_does_not_block_newer_sequences() {
    let profile = LinkProfile {
        latency_ms: 20,
        jitter_ms: 0,
        loss_permille: 250,
        duplicate_permille: 0,
        bandwidth_bytes_per_sec: 0,
    };
    let mut h = Harness::new(config(8), config(8), profile);
    h.establish(None);
    let mut sent = 0u32;
    for _ in 0..40 {
        let payload = format!("tick-{sent}").into_bytes();
        h.client
            .send(Channel::Unreliable(0), Priority::High, &payload, h.now)
            .unwrap();
        sent += 1;
        h.run_until(h.now + 10, STEP);
    }
    h.run_until(h.now + 200, STEP);
    let messages = h.server_messages();
    assert!(!messages.is_empty(), "no unreliable messages survived");
    let last_received = messages
        .iter()
        .map(|(_, data)| {
            String::from_utf8_lossy(data)
                .trim_start_matches("tick-")
                .parse::<u32>()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0);
    assert!(last_received > 0);
    // Old sequences must never be delivered after a newer one.
    let seqs: Vec<u32> = messages
        .iter()
        .map(|(_, data)| {
            String::from_utf8_lossy(data)
                .trim_start_matches("tick-")
                .parse()
                .unwrap()
        })
        .collect();
    assert!(seqs.windows(2).all(|pair| pair[1] > pair[0]));
    let metrics = h.client.metrics().expect("metrics");
    assert_eq!(metrics.reliable_retransmits, 0);
}

#[test]
fn ordered_lane_preserves_order_with_reordering_and_duplicates() {
    let profile = LinkProfile {
        latency_ms: 60,
        jitter_ms: 60,
        loss_permille: 80,
        duplicate_permille: 300,
        bandwidth_bytes_per_sec: 0,
    };
    let mut h = Harness::new(config(19), config(19), profile);
    h.establish(None);
    for i in 0..10u32 {
        h.client
            .send(
                Channel::ReliableOrdered(4),
                Priority::High,
                &format!("ordered-{i}").into_bytes(),
                h.now,
            )
            .unwrap();
    }
    h.run_until(h.now + 5_000, 5);
    let ordered: Vec<String> = h
        .client_messages()
        .into_iter()
        .chain(h.server_messages())
        .filter(|(channel, _)| *channel == Channel::ReliableOrdered(4))
        .map(|(_, data)| String::from_utf8(data).unwrap())
        .collect();
    let expected: Vec<String> = (0..10).map(|i| format!("ordered-{i}")).collect();
    assert_eq!(ordered, expected);
}

#[test]
fn duplicate_hello_gets_cached_server_message() {
    let identity = ServerIdentity::generate().unwrap();
    let mut server = Server::new(config(20), identity).unwrap();
    let mut client = Client::new(config(20)).unwrap();
    let server_addr = addr(SERVER_ADDR);
    let client_addr = addr(CLIENT_ADDR);
    client.connect(server_addr, None, 0).unwrap();
    let hello = client.poll_transmit(0).expect("hello");
    server.handle_packet(client_addr, &hello, 0);
    assert_eq!(server.pending_count(), 1);
    let (_, first) = server.poll_transmit(0).expect("server msg");
    server.handle_packet(client_addr, &hello, 1);
    assert_eq!(
        server.pending_count(),
        1,
        "duplicate hello created a second state"
    );
    let (_, second) = server.poll_transmit(1).expect("cached server msg");
    assert_eq!(first, second);
}

#[test]
fn tampered_server_proof_fails_cleanly() {
    let identity = ServerIdentity::generate().unwrap();
    let mut server = Server::new(config(21), identity).unwrap();
    let mut client = Client::new(config(21)).unwrap();
    let server_addr = addr(SERVER_ADDR);
    let client_addr = addr(CLIENT_ADDR);
    client.connect(server_addr, None, 0).unwrap();
    let hello = client.poll_transmit(0).expect("hello");
    server.handle_packet(client_addr, &hello, 0);
    let (_, mut server_msg) = server.poll_transmit(0).expect("server msg");
    let last = server_msg.len() - 1;
    server_msg[last] ^= 0xAA;
    let _ = client.handle_packet(&server_msg, 1);
    let mut reason = None;
    while let Some(event) = client.pop_event() {
        if let ClientEvent::Disconnected(value) = event {
            reason = Some(value);
        }
    }
    assert!(matches!(reason, Some(DisconnectReason::ProtocolError(_))));
    assert!(!client.is_established());
}

fn loss_matrix_profile(rtt_ms: u32, jitter_ms: u32, loss_permille: u16) -> LinkProfile {
    LinkProfile {
        latency_ms: rtt_ms / 2,
        jitter_ms,
        loss_permille,
        duplicate_permille: 50,
        bandwidth_bytes_per_sec: 0,
    }
}

#[test]
fn virtual_network_matrix_delivers_reliable_traffic() {
    for &(rtt, jitter, loss) in &[(0, 0, 0), (100, 20, 50), (250, 50, 100), (300, 50, 100)] {
        let profile = loss_matrix_profile(rtt, jitter, loss);
        let mut h = Harness::new(config(9), config(9), profile);
        h.establish(None);
        let count = 12usize;
        for i in 0..count {
            let payload = vec![i as u8; 300 + i * 97];
            h.client
                .send(
                    Channel::ReliableOrdered((i % 3) as u8),
                    Priority::High,
                    &payload,
                    h.now,
                )
                .expect("send");
        }
        h.run_until(h.now + 8_000, 5);
        let received: Vec<Vec<u8>> = h
            .server_messages()
            .into_iter()
            .map(|(_, data)| data)
            .collect();
        assert_eq!(
            received.len(),
            count,
            "rtt={rtt} jitter={jitter} loss={loss}: got {}",
            received.len()
        );
        for i in 0..count {
            assert!(
                received.contains(&vec![i as u8; 300 + i * 97]),
                "rtt={rtt} jitter={jitter} loss={loss}: missing {i}"
            );
        }
    }
}

#[test]
fn anti_replay_and_tamper_drop() {
    let mut h = Harness::new(config(10), config(10), LinkProfile::with_latency(10));
    h.establish(None);
    h.client
        .send(Channel::ReliableOrdered(0), Priority::High, b"once", h.now)
        .unwrap();
    h.run_until(h.now + 100, STEP);
    let packet = h
        .server_in
        .iter()
        .rev()
        .find(|p| p.first() == Some(&net::wire::TAG_DATA))
        .expect("data packet")
        .clone();
    let before = h
        .server_events
        .iter()
        .filter(|event| matches!(event, ServerEvent::Message { .. }))
        .count();
    h.server.handle_packet(h.client_addr, &packet, h.now);
    h.server.handle_packet(h.client_addr, &packet, h.now);
    let after = h
        .server_events
        .iter()
        .filter(|event| matches!(event, ServerEvent::Message { .. }))
        .count();
    assert_eq!(before, after, "replayed datagram delivered twice");

    let mut tampered = packet.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x55;
    // Advance the packet number so anti-replay does not mask the authentication failure.
    tampered[12] = tampered[12].wrapping_add(1);
    h.server.handle_packet(h.client_addr, &tampered, h.now);
    assert!(h.server.metrics().auth_failures >= 1);
}

#[test]
fn key_update_keeps_session_alive() {
    let mut cfg = config(11);
    cfg.rekey_after_packets = 4;
    let mut h = Harness::new(cfg.clone(), cfg, LinkProfile::with_latency(5));
    h.establish(None);
    for i in 0..30u32 {
        let payload = i.to_le_bytes().to_vec();
        h.client
            .send(Channel::Unreliable(1), Priority::High, &payload, h.now)
            .unwrap();
        h.run_until(h.now + 10, STEP);
    }
    h.run_until(h.now + 100, STEP);
    let metrics = h.client.metrics().expect("metrics");
    assert!(metrics.rekeys >= 1, "sender did not rotate keys");
    assert!(
        h.server_messages()
            .iter()
            .any(|(_, data)| data == &29u32.to_le_bytes())
    );
}

#[test]
fn handshake_timeout_and_idle_timeout() {
    let mut h = Harness::new(config(12), config(12), LinkProfile::perfect());
    h.net.block(h.client_addr, h.server_addr, true);
    h.client.connect(h.server_addr, None, 0).unwrap();
    h.run_until(6_000, 20);
    assert!(matches!(
        h.client_disconnect_reason(),
        Some(DisconnectReason::Timeout)
    ));

    let mut h2 = Harness::new(config(12), config(12), LinkProfile::perfect());
    h2.establish(None);
    // Isolate the client from the server.
    h2.net.block(h.client_addr, h2.server_addr, true);
    h2.net.block(h2.server_addr, h2.client_addr, true);
    h2.run_until(h2.now + 11_000, 50);
    let server_timeout = h2.server_events.iter().any(|event| {
        matches!(
            event,
            ServerEvent::Disconnected {
                reason: DisconnectReason::Timeout,
                ..
            }
        )
    });
    let client_timeout = matches!(
        h2.client_disconnect_reason(),
        Some(DisconnectReason::Timeout)
    );
    assert!(server_timeout || client_timeout, "neither side timed out");
}

#[test]
fn disconnect_reason_is_delivered() {
    let mut h = Harness::new(config(13), config(13), LinkProfile::with_latency(10));
    h.establish(None);
    h.client.disconnect(h.now);
    h.run_until(h.now + 100, STEP);
    assert!(
        h.client_events
            .iter()
            .any(|event| matches!(event, ClientEvent::Disconnected(DisconnectReason::Local)))
    );
    assert!(h.server_events.iter().any(|event| matches!(
        event,
        ServerEvent::Disconnected {
            reason: DisconnectReason::PeerShutdown,
            ..
        }
    )));

    let mut h2 = Harness::new(config(13), config(13), LinkProfile::with_latency(10));
    h2.establish(None);
    let conn = h2.server_conn.unwrap();
    h2.server.disconnect(conn, h2.now);
    h2.run_until(h2.now + 100, STEP);
    assert!(h2.server_events.iter().any(|event| matches!(
        event,
        ServerEvent::Disconnected {
            reason: DisconnectReason::Local,
            ..
        }
    )));
    assert!(h2.client_events.iter().any(|event| matches!(
        event,
        ClientEvent::Disconnected(DisconnectReason::PeerShutdown)
    )));
}

#[test]
fn server_full_and_reconnect() {
    let mut server_config = config(14);
    server_config.max_connections = 1;
    let mut h = Harness::new(server_config, config(14), LinkProfile::with_latency(5));
    h.establish(None);
    let conn = h.server_conn.unwrap();

    // Second client cannot connect.
    let identity2 = net::ServerIdentity::generate().unwrap();
    let mut client2 = Client::new(config(14)).unwrap();
    let mut net2 = VirtualNetwork::new(77, LinkProfile::with_latency(5));
    let c2_addr = addr("127.0.0.1:40001");
    client2.connect(h.server_addr, None, 0).unwrap();
    let mut established = false;
    let mut rejected = None;
    for now in 0..200u64 {
        if let Some(packet) = client2.poll_transmit(now) {
            net2.send(c2_addr, h.server_addr, now, packet);
        }
        while let Some((from, packet)) = net2.recv(h.server_addr, now) {
            h.server.handle_packet(from, &packet, now);
        }
        while let Some((to, packet)) = h.server.poll_transmit(now) {
            net2.send(h.server_addr, to, now, packet);
        }
        while let Some((_from, packet)) = net2.recv(c2_addr, now) {
            let _ = client2.handle_packet(&packet, now);
        }
        while let Some(event) = client2.pop_event() {
            match event {
                ClientEvent::Connected { .. } => established = true,
                ClientEvent::Disconnected(reason) => rejected = Some(reason),
                _ => {}
            }
        }
        if established || rejected.is_some() {
            break;
        }
    }
    assert!(!established);
    match rejected {
        Some(DisconnectReason::Rejected(reject)) => assert_eq!(reject.code, RejectCode::ServerFull),
        other => panic!("expected server full rejection, got {other:?}"),
    }
    let _ = identity2;

    // Disconnect the first client and reconnect with a fresh client after server cleanup.
    h.server.disconnect(conn, h.now);
    h.run_until(h.now + 1_300, 10);
    assert_eq!(h.server.connection_count(), 0);
    h.client = Client::new(config(14)).unwrap();
    h.client_events.clear();
    h.client_conn = None;
    h.server_conn = None;
    h.establish(None);
}

#[test]
fn high_priority_traffic_is_not_starved_by_budget_or_reliable_bulk() {
    let mut server_cfg = config(15);
    server_cfg.send_budget_bytes_per_sec = 2_000;
    server_cfg.send_burst_bytes = 2_000;
    let mut h = Harness::new(config(15), server_cfg.clone(), LinkProfile::perfect());
    h.establish(None);
    let conn = h.server_conn.unwrap();

    // Queue a large reliable stream and low-priority updates on the server.
    for i in 0..20u32 {
        let payload = vec![i as u8; 500];
        h.server
            .send(
                conn,
                Channel::ReliableOrdered(0),
                Priority::Normal,
                &payload,
                h.now,
            )
            .unwrap();
        h.server
            .send(conn, Channel::Unreliable(1), Priority::Low, b"low", h.now)
            .unwrap();
    }
    let high = vec![7u8; 200];
    h.server
        .send(conn, Channel::Unreliable(2), Priority::High, &high, h.now)
        .unwrap();
    h.run_until(h.now + 100, STEP);
    assert!(
        h.client_messages()
            .iter()
            .any(|(channel, data)| *channel == Channel::Unreliable(2) && *data == high),
        "high priority message was blocked by budget/reliable bulk"
    );

    // Reliable bulk eventually completes under the budget as well.
    h.run_until(h.now + 10_000, 5);
    let reliable_count = h
        .client_messages()
        .iter()
        .filter(|(channel, _)| *channel == Channel::ReliableOrdered(0))
        .count();
    assert_eq!(reliable_count, 20);
}

#[test]
fn aimd_reduces_and_recovers() {
    let mut aimd = net::congestion::Aimd::new(20, 64, 0);
    assert_eq!(aimd.hz(), 64);
    aimd.observe(10, 50, true);
    assert_eq!(aimd.hz(), 32);
    aimd.observe(20, 50, true);
    assert_eq!(aimd.hz(), 20);
    aimd.observe(30, 50, true);
    assert_eq!(aimd.hz(), 20);
    let mut now = 1000;
    for _ in 0..10 {
        now += 1_100;
        aimd.observe(now, 50, false);
    }
    assert!(aimd.hz() > 20, "aimd did not recover");
    assert!(aimd.reductions() >= 2);
    assert!(aimd.increases() > 0);
}

#[test]
fn queue_limits_and_message_limits() {
    let mut cfg = config(16);
    cfg.max_message_bytes = 400;
    cfg.max_fragments = 4;
    cfg.max_reliable_queue = 2;
    cfg.max_unreliable_queue = 2;
    let mut h = Harness::new(cfg.clone(), cfg.clone(), LinkProfile::perfect());
    h.establish(None);
    assert!(matches!(
        h.client.send(
            Channel::ReliableOrdered(0),
            Priority::High,
            &vec![0u8; 401],
            h.now
        ),
        Err(net::Error::MessageTooLarge { .. })
    ));
    for i in 0..2 {
        h.client
            .send(
                Channel::ReliableOrdered(0),
                Priority::High,
                &[i as u8; 10],
                h.now,
            )
            .unwrap();
    }
    assert!(matches!(
        h.client.send(
            Channel::ReliableOrdered(1),
            Priority::High,
            b"overflow",
            h.now
        ),
        Err(net::Error::QueueFull)
    ));
}

#[test]
fn fuzz_decoders_never_panic() {
    let mut rng = 0x1234_5678_9abc_def0u64;
    let mut next = || {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        (rng >> 33) as u32
    };
    let mut server =
        Server::new(config(17), ServerIdentity::generate().expect("identity")).expect("server");
    let mut client = Client::new(config(17)).expect("client");
    let peer = addr("127.0.0.1:12345");
    for i in 0..20_000 {
        let len = (next() % 200) as usize;
        let mut bytes = vec![0u8; len];
        for b in &mut bytes {
            *b = next() as u8;
        }
        if !bytes.is_empty() && i % 3 == 0 {
            bytes[0] = (i % 7) as u8;
        }
        let _ = net::wire::decode_data(&bytes);
        let _ = net::wire::decode_hello(&bytes);
        let _ = net::wire::decode_challenge(&bytes);
        let _ = net::wire::decode_server_msg(&bytes);
        let _ = net::wire::decode_client_finish(&bytes);
        let _ = net::wire::decode_reject(&bytes);
        let _ = net::payload::decode(&bytes, 512, 256 * 1024);
        server.handle_packet(peer, &bytes, i as u64);
        let _ = client.handle_packet(&bytes, i as u64);
    }
    // Truncated real handshake packet at every prefix must not panic either.
    let mut h = Harness::new(config(17), config(17), LinkProfile::perfect());
    h.connect(None);
    h.tick(0);
    let hello = h.client.poll_transmit(1).unwrap_or_default();
    let real = h
        .client
        .poll_transmit(1)
        .or_else(|| h.net.recv(h.server_addr, 1).map(|(_, p)| p))
        .unwrap_or(hello);
    for cut in 0..real.len() {
        server.handle_packet(peer, &real[..cut], 5);
    }
}

#[test]
fn real_udp_loopback_handshake_and_reliable() {
    let server_identity = ServerIdentity::generate().expect("identity");
    let mut server = Server::new(config(18), server_identity).expect("server");
    let server_socket = net::udp::UdpEndpoint::bind("127.0.0.1:0").expect("bind server");
    let server_addr = server_socket.local_addr().expect("addr");
    let client_socket = net::udp::UdpEndpoint::bind("127.0.0.1:0").expect("bind client");
    let client_addr = client_socket.local_addr().expect("addr");
    let mut client = Client::new(config(18)).expect("client");
    client.connect(server_addr, None, 0).expect("connect");

    let mut server_conn = None;
    let mut client_connected = false;
    let mut received = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut now = 0u64;
    while std::time::Instant::now() < deadline {
        now += 1;
        if let Some(packet) = client.poll_transmit(now) {
            client_socket
                .send_to(&packet, server_addr)
                .expect("send hello");
        }
        while let Ok(Some((from, packet))) = server_socket.recv_from() {
            server.handle_packet(from, &packet, now);
        }
        while let Ok(Some((to, packet))) = server_socket.recv_from() {
            let _ = (to, packet);
        }
        while let Some((to, packet)) = server.poll_transmit(now) {
            server_socket.send_to(&packet, to).expect("send server");
        }
        // Drain client socket.
        while let Ok(Some((_from, packet))) = client_socket.recv_from() {
            let _ = client.handle_packet(&packet, now);
        }
        client.update(now);
        server.update(now);
        while let Some(event) = client.pop_event() {
            match event {
                ClientEvent::Connected { .. } => client_connected = true,
                ClientEvent::Message { data, .. } => received.push(data),
                _ => {}
            }
        }
        while let Some(event) = server.pop_event() {
            if let ServerEvent::Connected { connection, .. } = event {
                server_conn = Some(connection);
            }
        }
        if client_connected && server_conn.is_some() {
            let payload = b"over real udp".to_vec();
            client
                .send(Channel::ReliableOrdered(0), Priority::High, &payload, now)
                .expect("send");
            let server_conn2 = server_conn.unwrap();
            server
                .send(
                    server_conn2,
                    Channel::ReliableOrdered(1),
                    Priority::High,
                    b"reply",
                    now,
                )
                .expect("server send");
        }
        // Re-check delivery of the messages.
        if !received.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(client_connected, "client never connected over real UDP");
    assert!(server_conn.is_some(), "server never accepted over real UDP");
    assert!(
        received.iter().any(|data| data == b"reply"),
        "reliable reply not received over real UDP"
    );
    // Also verify server received the client's message.
    let mut server_got = false;
    while let Some(event) = server.pop_event() {
        if let ServerEvent::Message { data, .. } = event {
            if data == b"over real udp" {
                server_got = true;
            }
        }
    }
    if !server_got {
        // Give the remaining packets one more iteration.
        for extra in 0..200u64 {
            let now = now + extra + 1;
            if let Some(packet) = client.poll_transmit(now) {
                let _ = client_socket.send_to(&packet, server_addr);
            }
            while let Ok(Some((from, packet))) = server_socket.recv_from() {
                server.handle_packet(from, &packet, now);
            }
            while let Some((to, packet)) = server.poll_transmit(now) {
                let _ = server_socket.send_to(&packet, to);
            }
            while let Ok(Some((_from, packet))) = client_socket.recv_from() {
                let _ = client.handle_packet(&packet, now);
            }
            while let Some(event) = server.pop_event() {
                if let ServerEvent::Message { data, .. } = event {
                    if data == b"over real udp" {
                        server_got = true;
                    }
                }
            }
            if server_got {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert!(server_got, "server did not receive message over real UDP");
    let _ = client_addr;
}
