//! App-side online client bridge: real UDP I/O, 64 Hz input sampling, prediction and the mirror
//! scene ready for the renderer.
//!
//! The application only draws [`OnlineSession::scene`]: the client owns the scene and writes the
//! predicted local pose plus interpolated remote poses into it every frame. No gameplay state is
//! edited outside that scene, and no network call happens in the simulation tick.

use std::fmt;
use std::net::SocketAddr;

use client::{
    Client, ClientConfig, ClientMetrics, CommandSampler, PredictionSink, TICK_INTERVAL_MS,
};
use net::udp::UdpEndpoint;
use net::ServerPin;
use replication::{NetId, NetSchema};
use scene::{Entity, Scene};
use sim::{UserCmd, ViewTime};

#[derive(Debug)]
pub enum OnlineError {
    Net(net::Error),
    Client(client::Error),
}

impl fmt::Display for OnlineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net(err) => write!(f, "app online: {err}"),
            Self::Client(err) => write!(f, "app online: {err}"),
        }
    }
}

impl std::error::Error for OnlineError {}

impl From<net::Error> for OnlineError {
    fn from(err: net::Error) -> Self {
        Self::Net(err)
    }
}

impl From<client::Error> for OnlineError {
    fn from(err: client::Error) -> Self {
        Self::Client(err)
    }
}

/// Live client session for a windowed game. The caller feeds frame input and draws its scene.
pub struct OnlineSession {
    endpoint: UdpEndpoint,
    server: SocketAddr,
    client: Client,
    sampler: CommandSampler,
    last_now_ms: u64,
}

impl OnlineSession {
    pub fn new(
        server: SocketAddr,
        config: ClientConfig,
        now_ms: u64,
    ) -> Result<Self, OnlineError> {
        let endpoint = UdpEndpoint::bind("0.0.0.0:0")?;
        let mut client = Client::new(config)?;
        client.connect(server, None::<ServerPin>, now_ms)?;
        Ok(Self {
            endpoint,
            server,
            client,
            sampler: CommandSampler::default(),
            last_now_ms: now_ms,
        })
    }

    pub fn attach_prediction(&mut self, sink: Box<dyn PredictionSink>) {
        self.client.attach_prediction(sink);
    }

    pub fn scene(&self) -> &Scene {
        self.client.scene()
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        self.client.scene_mut()
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut Client {
        &mut self.client
    }

    pub fn sampler_mut(&mut self) -> &mut CommandSampler {
        &mut self.sampler
    }

    pub fn metrics(&self) -> ClientMetrics {
        self.client.metrics()
    }

    pub fn entity(&self, id: NetId) -> Option<Entity> {
        self.client.entity(id)
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    pub fn is_closed(&self) -> bool {
        self.client.is_closed()
    }

    pub fn last_disconnect(&self) -> Option<net::DisconnectReason> {
        self.client.last_disconnect()
    }

    /// Receives available datagrams, advances the client, generates due 64 Hz commands, sends
    /// audio-free client packets and writes interpolated remote poses into the mirror scene.
    pub fn pump(
        &mut self,
        now_ms: u64,
        input: Option<&input::Input>,
    ) -> Result<(), OnlineError> {
        self.last_now_ms = now_ms;
        while let Some((from, bytes)) = self.endpoint.recv_from()? {
            if from == self.server {
                self.client.handle_packet(&bytes, now_ms)?;
            }
        }
        self.client.update(now_ms);

        if let Some(input) = input {
            self.sampler.observe(input);
        }
        if self.client.has_world() {
            let delay = self
                .client
                .interpolation_delay_ticks()
                .min(u32::from(u8::MAX)) as u8;
            self.sampler.set_interp_delay(delay);
            let steps = self.client.take_input_steps(now_ms);
            for _ in 0..steps {
                let estimated = self.client.render_tick(now_ms).max(0.0);
                let tick = estimated.floor() as u32;
                let fraction = ((estimated.fract() * 65_536.0) as u32).min(65_535) as u16;
                let command: UserCmd = self.sampler.build_command(ViewTime::new(tick, fraction));
                self.client.send_command(command, now_ms)?;
            }
            self.sync_remote_poses(now_ms);
        }
        self.flush_transmit(now_ms)?;
        self.client.scene_mut().update();
        Ok(())
    }

    pub fn last_update_ms(&self) -> u64 {
        self.last_now_ms
    }

    pub fn tick_interval_ms() -> f64 {
        TICK_INTERVAL_MS
    }

    fn sync_remote_poses(&mut self, now_ms: u64) {
        let samples = self.client.sample_interpolated(now_ms);
        let owner = self.client.owner_net_id();
        for (id, transform) in samples {
            if owner == Some(id) {
                continue;
            }
            let Some(entity) = self.client.entity(id) else {
                continue;
            };
            let _ = self
                .client
                .scene_mut()
                .set_local_position(entity, transform.translation);
            let _ = self
                .client
                .scene_mut()
                .set_local_rotation(entity, transform.rotation);
            let _ = self
                .client
                .scene_mut()
                .set_local_scale(entity, transform.scale);
        }
    }

    fn flush_transmit(&mut self, now_ms: u64) -> Result<(), OnlineError> {
        while let Some(packet) = self.client.poll_transmit(now_ms) {
            self.endpoint.send_to(&packet, self.server)?;
        }
        Ok(())
    }
}

/// Builds the default client configuration for a project's network schema.
pub fn client_config(net: net::NetConfig, schema: NetSchema) -> ClientConfig {
    ClientConfig::new(net, schema)
}
