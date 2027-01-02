//! App-side online client bridge: real UDP I/O, 64 Hz input sampling, prediction and the mirror
//! scene ready for the renderer.
//!
//! The application only draws [`OnlineSession::scene`]: the client owns the scene and writes the
//! predicted local pose plus interpolated remote poses into it every frame. No gameplay state is
//! edited outside that scene, and no network call happens in the simulation tick.

use std::fmt;
use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use client::{Client, ClientConfig, ClientMetrics, PredictionSink, TICK_INTERVAL_MS};
use net::udp::UdpEndpoint;
use net::{NetConfig, ServerPin};
use replication::{NetId, NetSchema, ReplicatedEvent};
use scene::{AssetId, Entity, Quat, Scene, Vec3};
use sim::{InputCommand, ViewTime};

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

/// Project-owned setup for an online client session: schema, archetypes, local map, prediction
/// world and presentation. The application owns the window and renderer; this trait only feeds
/// the client simulation and places the camera.
pub struct CameraView {
    pub translation: Option<Vec3>,
    pub rotation: Quat,
    pub yaw: f32,
    pub pitch: f32,
    pub now_ms: u64,
}

/// Engine-provided values available when a project builds one 64 Hz command.
#[derive(Clone, Copy, Debug, Default)]
pub struct CommandContext {
    pub now_ms: u64,
    pub view_time: ViewTime,
    pub interp_delay_ticks: u32,
}

/// A one-shot sound requested by the project's online presentation layer.
pub struct SoundRequest {
    pub clip: AssetId,
    pub volume: f32,
    pub pitch: f32,
    pub spatial: bool,
    pub position: Option<Vec3>,
    pub min_distance: f32,
    pub max_distance: f32,
}

pub trait OnlineSetup: 'static {
    /// Project-owned command payload carried over the input lane and shared with prediction.
    type Command: InputCommand;

    fn net_config(&self) -> NetConfig;
    fn schema(&self) -> NetSchema;

    /// Registers the project's scene components before the local start scene is loaded. Without
    /// this hook project component extensions in `.ron` are unknown while the render scene is
    /// parsed and never reach the mirror scene.
    fn register_components(&self, _registry: &mut scene::Registry) {}

    /// Registers client archetypes and adds local static scene content (map geometry, lights).
    fn configure_client(&mut self, client: &mut Client<Self::Command>);

    /// Builds the shared-simulation predictor for the authoritative local owner.
    fn build_prediction(
        &mut self,
        _owner: NetId,
    ) -> Option<Box<dyn PredictionSink<Self::Command>>> {
        None
    }

    /// Samples frame input once before the command clock generates commands for this frame.
    fn sample_input(&mut self, _input: &input::Input, _now_ms: u64) {}

    /// Builds the command for one due 64 Hz step. The engine assigns its sequence number,
    /// repeats it for loss recovery and feeds it to prediction.
    fn build_command(&mut self, _context: CommandContext) -> Self::Command {
        Self::Command::default()
    }

    /// Project view angles used for the engine's optional `CameraView` helper.
    fn look_angles(&self) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// Called once when the authoritative owner state first arrives, with its facing.
    fn set_look_angles(&mut self, _yaw: f32, _pitch: f32) {}

    /// Updates local presentation entities (camera rig, viewmodel) for the current view.
    fn on_camera(&mut self, _client: &mut Client<Self::Command>, _view: &CameraView) {}

    /// Places the render camera from the predicted local player state and the sampled look.
    fn update_camera(&mut self, _camera: &mut render::Camera, _view: CameraView) {}

    /// Receives replicated presentation events once per frame.
    fn on_event(&mut self, _client: &mut Client<Self::Command>, _event: &ReplicatedEvent) {}

    /// Called after each network pump with the client for project-specific presentation.
    fn on_frame(&mut self, _client: &mut Client<Self::Command>, _input: &input::Input) {}

    /// Draws the online HUD into the frame's UI paint list.
    fn draw_hud(&mut self, _ui: &mut ui::Ui<'_>, _client: &Client<Self::Command>) {}

    /// One-shot presentation sounds queued since the previous frame.
    fn take_sounds(&mut self) -> Vec<SoundRequest> {
        Vec::new()
    }

    /// Animation commands queued for the next 64 Hz animation step.
    fn take_animation_commands(&mut self) -> Vec<sim::AnimationCommand> {
        Vec::new()
    }

    /// Optional window title carrying connection and gameplay status.
    fn title(&self) -> Option<String> {
        None
    }
}

/// Project and scene data loaded once for an online session.
pub struct OnlineInit {
    pub session: crate::workspace::Session,
    pub loaded: crate::scene_io::Loaded,
    pub scene_path: std::path::PathBuf,
}

/// Live client session for a windowed game. The caller feeds frame input and draws its scene.
pub struct OnlineSession<C: InputCommand> {
    server: SocketAddr,
    client: Client<C>,
    last_now_ms: u64,
    started: Instant,
    connected: bool,
    incoming: Receiver<(Vec<u8>, u64)>,
    outgoing: Sender<Vec<u8>>,
}

impl<C: InputCommand> OnlineSession<C> {
    pub fn new(
        server: SocketAddr,
        config: ClientConfig,
        now_ms: u64,
    ) -> Result<Self, OnlineError> {
        let endpoint = UdpEndpoint::bind("0.0.0.0:0")?;
        let client = Client::new(config)?;
        let started = Instant::now();
        let (incoming_tx, incoming) = mpsc::channel();
        let (outgoing, outgoing_rx) = mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new()
            .name("anchor-online-net".to_string())
            .spawn(move || {
                loop {
                    while let Ok(packet) = outgoing_rx.try_recv() {
                        let _ = endpoint.send_to(&packet, server);
                    }
                    loop {
                        match endpoint.recv_from() {
                            Ok(Some((from, bytes))) => {
                                if from == server {
                                    let arrival_ms = started.elapsed().as_millis() as u64;
                                    if incoming_tx.send((bytes, arrival_ms)).is_err() {
                                        return;
                                    }
                                }
                            }
                            Ok(None) => break,
                            Err(_) => return,
                        }
                    }
                    std::thread::sleep(Duration::from_micros(250));
                }
            })
            .map_err(|err| OnlineError::Net(net::Error::Io(err)))?;
        Ok(Self {
            server,
            client,
            last_now_ms: now_ms,
            started,
            connected: false,
            incoming,
            outgoing,
        })
    }

    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn attach_prediction(&mut self, sink: Box<dyn PredictionSink<C>>) {
        self.client.attach_prediction(sink);
    }

    pub fn scene(&self) -> &Scene {
        self.client.scene()
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        self.client.scene_mut()
    }

    pub fn client(&self) -> &Client<C> {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut Client<C> {
        &mut self.client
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

    /// Receives available datagrams, advances the client, generates due 64 Hz commands through
    /// the caller's builder, sends client packets and writes interpolated remote poses into the
    /// mirror scene.
    pub fn pump<F>(&mut self, now_ms: u64, mut build_command: F) -> Result<(), OnlineError>
    where
        F: FnMut(CommandContext) -> C,
    {
        // Translate the next render frame into a command deadline horizon: a command due before
        // the next frame must be generated and sent now, or a high refresh rate would deliver it
        // after the server tick it belongs to.
        let horizon_ms = now_ms.saturating_sub(self.last_now_ms).min(64);
        self.last_now_ms = now_ms;
        if !self.connected {
            self.client.connect(self.server, None::<ServerPin>, now_ms)?;
            self.connected = true;
        }
        while let Ok((bytes, arrival_ms)) = self.incoming.try_recv() {
            self.client.handle_packet(&bytes, arrival_ms)?;
        }
        self.client.update(now_ms);

        if self.client.has_world() {
            let interp_delay_ticks = self.client.interpolation_delay_ticks();
            let steps = self.client.take_input_steps_until(now_ms, horizon_ms);
            for _ in 0..steps {
                let estimated = self.client.render_tick(now_ms).max(0.0);
                let tick = estimated.floor() as u32;
                let fraction = ((estimated.fract() * 65_536.0) as u32).min(65_535) as u16;
                let context = CommandContext {
                    now_ms,
                    view_time: ViewTime::new(tick, fraction),
                    interp_delay_ticks,
                };
                let command = build_command(context);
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
            self.outgoing
                .send(packet)
                .map_err(|_| OnlineError::Net(net::Error::ChannelClosed))?;
        }
        Ok(())
    }
}

trait OnlineRuntimeOps {
    fn now_ms(&self) -> u64;
    fn pump(&mut self, now_ms: u64, input: &input::Input) -> Result<(), OnlineError>;
    fn draw_hud(&mut self, ui: &mut ui::Ui<'_>);
    fn take_sounds(&mut self) -> Vec<SoundRequest>;
    fn take_animation_commands(&mut self) -> Vec<sim::AnimationCommand>;
    fn scene_mut(&mut self) -> &mut Scene;
    fn apply_camera(&mut self, camera: &mut render::Camera, now_ms: u64);
    fn title(&self) -> Option<String>;
    fn metrics(&self) -> ClientMetrics;
    fn is_closed(&self) -> bool;
    fn last_disconnect(&self) -> Option<net::DisconnectReason>;
}

struct OnlineRuntimeInner<S: OnlineSetup> {
    session: OnlineSession<S::Command>,
    setup: S,
    prediction_key: Option<(u32, u32)>,
    look_key: Option<(u32, u32)>,
}

impl<S: OnlineSetup> OnlineRuntimeInner<S> {
    fn new_with_scene(
        server: SocketAddr,
        mut setup: S,
        local_scene: Option<Scene>,
    ) -> Result<Self, OnlineError> {
        let net = setup.net_config();
        let schema = setup.schema();
        let config = ClientConfig::new(net, schema);
        let mut session = OnlineSession::new(server, config, 0)?;
        if let Some(scene) = local_scene {
            *session.scene_mut() = scene;
        }
        setup.configure_client(session.client_mut());
        Ok(Self {
            session,
            setup,
            prediction_key: None,
            look_key: None,
        })
    }
}

impl<S: OnlineSetup> OnlineRuntimeOps for OnlineRuntimeInner<S> {
    fn now_ms(&self) -> u64 {
        self.session.now_ms()
    }

    fn metrics(&self) -> ClientMetrics {
        self.session.metrics()
    }

    fn is_closed(&self) -> bool {
        self.session.is_closed()
    }

    fn last_disconnect(&self) -> Option<net::DisconnectReason> {
        self.session.last_disconnect()
    }

    fn pump(&mut self, now_ms: u64, input: &input::Input) -> Result<(), OnlineError> {
        self.setup.sample_input(input, now_ms);
        {
            let Self { session, setup, .. } = self;
            session.pump(now_ms, |context| setup.build_command(context))?;
        }
        let key = match (
            self.session.client().epoch(),
            self.session.client().owner_net_id(),
        ) {
            (Some(epoch), Some(owner)) if self.session.client().has_world() => {
                Some((epoch.0, owner.0))
            }
            _ => None,
        };
        if key != self.prediction_key {
            self.prediction_key = key;
            if let Some(owner) = key.map(|(_, owner)| NetId(owner)) {
                if let Some(sink) = self.setup.build_prediction(owner) {
                    self.session.attach_prediction(sink);
                }
            }
        }
        if key != self.look_key {
            self.look_key = key;
            if self.session.client().has_world()
                && let Some((_, state)) = self.session.client().owner_state()
            {
                let forward = state.transform.rotation * Vec3::NEG_Z;
                let yaw = forward.x.atan2(-forward.z);
                let pitch = forward.y.clamp(-1.0, 1.0).asin();
                self.setup.set_look_angles(yaw, pitch);
            }
        }
        let events = self.session.client_mut().take_events();
        for event in &events {
            self.setup.on_event(self.session.client_mut(), event);
        }
        {
            let Self { session, setup, .. } = self;
            setup.on_frame(session.client_mut(), input);
        }
        let (yaw, pitch) = self.setup.look_angles();
        let view = camera_view(self.session.client(), yaw, pitch, now_ms);
        {
            let Self { session, setup, .. } = self;
            setup.on_camera(session.client_mut(), &view);
        }
        Ok(())
    }

    fn draw_hud(&mut self, ui: &mut ui::Ui<'_>) {
        let Self { session, setup, .. } = self;
        setup.draw_hud(ui, session.client());
    }

    fn take_sounds(&mut self) -> Vec<SoundRequest> {
        self.setup.take_sounds()
    }

    fn take_animation_commands(&mut self) -> Vec<sim::AnimationCommand> {
        self.setup.take_animation_commands()
    }

    fn scene_mut(&mut self) -> &mut Scene {
        self.session.scene_mut()
    }

    fn apply_camera(&mut self, camera: &mut render::Camera, now_ms: u64) {
        let (yaw, pitch) = self.setup.look_angles();
        let view = camera_view(self.session.client(), yaw, pitch, now_ms);
        self.setup.update_camera(camera, view);
    }

    fn title(&self) -> Option<String> {
        self.setup.title()
    }
}

/// Owns the live client session plus the project setup: prediction attachment, camera and
/// presentation callback. The application renders its scene.
pub struct OnlineRuntime {
    inner: Box<dyn OnlineRuntimeOps>,
}

impl OnlineRuntime {
    pub fn new<S: OnlineSetup>(server: SocketAddr, setup: S) -> Result<Self, OnlineError> {
        Self::new_with_scene(server, setup, None)
    }

    pub fn new_with_scene<S: OnlineSetup>(
        server: SocketAddr,
        setup: S,
        local_scene: Option<Scene>,
    ) -> Result<Self, OnlineError> {
        Ok(Self {
            inner: Box::new(OnlineRuntimeInner::new_with_scene(
                server,
                setup,
                local_scene,
            )?),
        })
    }

    pub fn now_ms(&self) -> u64 {
        self.inner.now_ms()
    }

    pub fn metrics(&self) -> ClientMetrics {
        self.inner.metrics()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }

    pub fn last_disconnect(&self) -> Option<net::DisconnectReason> {
        self.inner.last_disconnect()
    }

    pub fn pump(&mut self, now_ms: u64, input: &input::Input) -> Result<(), OnlineError> {
        self.inner.pump(now_ms, input)
    }

    pub fn draw_hud(&mut self, ui: &mut ui::Ui<'_>) {
        self.inner.draw_hud(ui);
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        self.inner.scene_mut()
    }

    pub fn take_sounds(&mut self) -> Vec<SoundRequest> {
        self.inner.take_sounds()
    }

    pub fn take_animation_commands(&mut self) -> Vec<sim::AnimationCommand> {
        self.inner.take_animation_commands()
    }

    pub fn apply_camera(&mut self, camera: &mut render::Camera, now_ms: u64) {
        self.inner.apply_camera(camera, now_ms);
    }

    pub fn title(&self) -> Option<String> {
        self.inner.title()
    }
}

fn camera_view<C: InputCommand>(
    client: &Client<C>,
    yaw: f32,
    pitch: f32,
    now_ms: u64,
) -> CameraView {
    let state = client
        .prediction_state()
        .or_else(|| client.owner_state().map(|(_, state)| state));
    let (translation, rotation) = match state {
        Some(state) => (
            Some(state.transform.translation),
            state.transform.rotation,
        ),
        None => (None, Quat::IDENTITY),
    };
    CameraView {
        translation,
        rotation,
        yaw,
        pitch,
        now_ms,
    }
}

/// Builds the default client configuration for a project's network schema.
pub fn client_config(net: NetConfig, schema: NetSchema) -> ClientConfig {
    ClientConfig::new(net, schema)
}
