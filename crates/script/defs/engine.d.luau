--!strict
-- Consumed by `luau-analyze --defs`. Not shipped documentation: the reference lives in Docs/scripting.

export type Entity = {
    set_position: (self: Entity, value: vector) -> (),
    set_rotation: (self: Entity, x: number, y: number, z: number, w: number) -> (),
    set_scale: (self: Entity, value: vector) -> (),
    set_yaw: (self: Entity, radians: number) -> (),
    set_name: (self: Entity, name: string) -> (),
    set_parent: (self: Entity, parent: Entity?) -> (),
    set_mesh: (self: Entity, mesh: MeshDescriptor) -> (),
    set_light: (self: Entity, light: LightDescriptor) -> (),
    set_collider: (self: Entity, collider: ColliderDescriptor) -> (),
    set_rigid_body: (self: Entity, rigid_body: RigidBodyDescriptor) -> (),
    set_character: (self: Entity, character: CharacterDescriptor) -> (),
    set_component: (self: Entity, component: string, fields: { [string]: any }) -> (),
    remove: (self: Entity, component: string) -> (),
    despawn: (self: Entity) -> (),
    apply_impulse: (self: Entity, impulse: vector) -> (),
    apply_impulse_at: (self: Entity, point: vector, impulse: vector) -> (),
    set_linear_velocity: (self: Entity, velocity: vector) -> (),
    play_audio: (self: Entity) -> (),
    stop_audio: (self: Entity) -> (),
}

export type MeshDescriptor = {
    primitive: Primitive?,
    mesh: string?,
    material: string?,
}

export type Primitive = "cube" | "sphere" | "cylinder" | "capsule" | "plane" | "cone" | "wedge"

export type LightDescriptor = {
    kind: LightKind?,
    color: vector?,
    intensity: number?,
    range: number?,
    inner_cone_cos: number?,
    outer_cone_cos: number?,
}

export type LightKind = "directional" | "point" | "spot"

export type ColliderDescriptor = {
    shape: ColliderShapeKind?,
    half_extent: vector?,
    radius: number?,
    half_height: number?,
    normal: vector?,
    constant: number?,
    rotation: { number }?,
    sensor: boolean?,
    layer: CollisionLayer?,
}

export type ColliderShapeKind = "box" | "sphere" | "capsule" | "cylinder" | "plane"

export type CollisionLayer = "world" | "prop" | "character"

export type RigidBodyDescriptor = {
    motion: MotionKind?,
    mass: number?,
    friction: number?,
    restitution: number?,
}

export type MotionKind = "static" | "kinematic" | "dynamic"

export type CharacterDescriptor = {
    height: number?,
    radius: number?,
}

export type SpawnDescriptor = {
    name: string?,
    parent: Entity?,
    position: vector?,
    rotation: { number }?,
    scale: vector?,
    mesh: MeshDescriptor?,
    light: LightDescriptor?,
    collider: ColliderDescriptor?,
    rigid_body: RigidBodyDescriptor?,
    character: CharacterDescriptor?,
}

export type PrefabSpawnDescriptor = {
    parent: Entity?,
    position: vector?,
    rotation: { number }?,
    scale: vector?,
}

export type MeshInfo = {
    primitive: Primitive?,
    mesh: string?,
    material: string?,
}

export type LightInfo = {
    kind: LightKind,
    color: vector,
    intensity: number,
    range: number?,
    inner_cone_cos: number?,
    outer_cone_cos: number?,
}

export type ColliderInfo = {
    shape: ColliderShapeKind,
    half_extent: vector?,
    radius: number?,
    half_height: number?,
    normal: vector?,
    constant: number?,
    sensor: boolean,
    layer: CollisionLayer,
}

export type RigidBodyInfo = {
    motion: MotionKind,
    mass: number?,
    friction: number,
    restitution: number,
}

export type CharacterInfo = {
    height: number,
    radius: number,
}

export type RayHit = {
    entity: Entity,
    point: vector,
    normal: vector,
    distance: number,
}

export type Contact = {
    a: Entity,
    b: Entity,
    began: boolean,
    sensor: boolean,
}

export type Key =
    "a" | "b" | "c" | "d" | "e" | "f" | "g" | "h" | "i" | "j" | "k" | "l" | "m"
    | "n" | "o" | "p" | "q" | "r" | "s" | "t" | "u" | "v" | "w" | "x" | "y" | "z"
    | "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
    | "arrow_left" | "arrow_right" | "arrow_up" | "arrow_down"
    | "shift_left" | "shift_right" | "control_left" | "control_right"
    | "alt_left" | "alt_right" | "super_left" | "super_right"
    | "escape" | "space"
    | "backspace" | "delete" | "home" | "end" | "enter" | "tab"

export type MouseButton = "left" | "right" | "middle" | "back" | "forward"

export type World = {
    time: number,
    tick: number,
    dt: number,
    entity: (self: World, handle: Entity) -> (),
    alive: (self: World, handle: Entity) -> boolean,
    position: (self: World, handle: Entity) -> vector,
    rotation: (self: World, handle: Entity) -> (number, number, number, number),
    scale: (self: World, handle: Entity) -> vector,
    yaw: (self: World, handle: Entity) -> number,
    name: (self: World, handle: Entity) -> string?,
    find: (self: World, name: string) -> Entity?,
    parent: (self: World, handle: Entity) -> Entity?,
    children: (self: World, handle: Entity) -> { Entity },
    entities: (self: World) -> { Entity },
    has: (self: World, handle: Entity, component: string) -> boolean,
    component_names: (self: World) -> { string },
    get_component: (self: World, handle: Entity, component: string) -> { [string]: any }?,
    query: (self: World, components: { string }) -> { Entity },
    for_each: (self: World, components: { string }, callback: (Entity) -> ()) -> (),
    mesh: (self: World, handle: Entity) -> MeshInfo?,
    light: (self: World, handle: Entity) -> LightInfo?,
    collider: (self: World, handle: Entity) -> ColliderInfo?,
    rigid_body: (self: World, handle: Entity) -> RigidBodyInfo?,
    character: (self: World, handle: Entity) -> CharacterInfo?,
    raycast: (self: World, origin: vector, direction: vector, max_distance: number, layer: CollisionLayer?) -> RayHit?,
    raycast_all: (self: World, origin: vector, direction: vector, max_distance: number, layer: CollisionLayer?) -> { RayHit },
    shape_cast: (self: World, shape: ColliderDescriptor, origin: vector, rotation: { number }?, direction: vector, max_distance: number, layer: CollisionLayer?) -> RayHit?,
    overlaps_sphere: (self: World, center: vector, radius: number, layer: CollisionLayer?) -> { Entity },
    linear_velocity: (self: World, handle: Entity) -> vector?,
    angular_velocity: (self: World, handle: Entity) -> vector?,
    character_on_ground: (self: World, handle: Entity) -> boolean?,
    active_camera: (self: World) -> Entity?,
    animation_finished: (self: World, handle: Entity) -> boolean?,
    animation_events: (self: World, handle: Entity) -> { string },
    contacts: (self: World) -> { Contact },
    spawn: (self: World, descriptor: SpawnDescriptor?) -> Entity,
    spawn_prefab: (self: World, source: string, descriptor: PrefabSpawnDescriptor?) -> Entity,
    debug_line: (self: World, a: vector, b: vector, color: vector?) -> (),
    key_down: (self: World, name: Key) -> boolean,
    key_pressed: (self: World, name: Key) -> boolean,
    key_released: (self: World, name: Key) -> boolean,
    mouse_down: (self: World, button: MouseButton) -> boolean,
    mouse_pressed: (self: World, button: MouseButton) -> boolean,
    mouse_released: (self: World, button: MouseButton) -> boolean,
    mouse_delta: (self: World) -> (number, number),
    scroll: (self: World) -> (number, number),
    cursor: (self: World) -> (number, number),
    cursor_inside: (self: World) -> boolean,
}

-- Project bridge. Optional: an engine-only build has no `game` global, so a script that may run
-- under both must check for nil before calling it.
export type Game = {
    call: (self: Game, name: string, ...any) -> (),
    state: (self: Game, handle: Entity) -> { [string]: any },
}

export type AudioBus = "master" | "music" | "sfx" | "ui"

export type AudioPlayOptions = {
    bus: AudioBus?,
    volume: number?,
    pitch: number?,
    loop: boolean?,
    position: vector?,
    parent: Entity?,
    spatial: boolean?,
    min_distance: number?,
    max_distance: number?,
    priority: number?,
}

export type Sound = {
    stop: (self: Sound) -> (),
    set_volume: (self: Sound, volume: number) -> (),
    set_pitch: (self: Sound, pitch: number) -> (),
    set_position: (self: Sound, value: vector) -> (),
    set_parent: (self: Sound, parent: Entity?) -> (),
}

export type Audio = {
    play: (self: Audio, clip: string, opts: AudioPlayOptions?) -> Sound,
    set_bus_volume: (self: Audio, bus: AudioBus, volume: number) -> (),
    stop_all: (self: Audio) -> (),
}

export type ParticlePlayOptions = {
    parent: Entity?,
    position: vector?,
    tint: vector?,
    opacity: number?,
    rate_scale: number?,
    time_scale: number?,
    size_scale: number?,
    seed: number?,
}

export type ParticleEffect = {
    stop: (self: ParticleEffect) -> (),
    set_parent: (self: ParticleEffect, parent: Entity?) -> (),
    set_position: (self: ParticleEffect, value: vector) -> (),
    set_tint: (self: ParticleEffect, color: vector, opacity: number?) -> (),
    set_rate_scale: (self: ParticleEffect, value: number) -> (),
    set_time_scale: (self: ParticleEffect, value: number) -> (),
}

export type Particles = {
    play: (self: Particles, effect: string, opts: ParticlePlayOptions?) -> ParticleEffect,
    stop_all: (self: Particles) -> (),
}

export type ParticleEmitterFields = {
    effect: string?,
    playing: boolean,
    seed: number,
    tint: { x: number, y: number, z: number, w: number },
    rate_scale: number,
    time_scale: number,
    size_scale: number,
}

export type AnimationLoop = "once" | "loop" | "ping_pong"
export type AnimationRootMotion = "none" | "extract"
export type AnimationIkKind = "aim" | "two_bone"
export type AnimationPlayOptions = {
    looping: AnimationLoop?,
    speed: number?,
}
export type AnimationCrossFadeOptions = {
    duration: number?,
    looping: AnimationLoop?,
    speed: number?,
}
export type AnimationLayerOptions = {
    weight: number?,
    looping: AnimationLoop?,
    speed: number?,
}
export type AnimationIkOptions = {
    kind: AnimationIkKind?,
    weight: number?,
    twist: number?,
    pole: vector?,
    forward: vector?,
    offset: vector?,
    up: vector?,
    start: string?,
    mid: string?,
    mid_axis: vector?,
    soften: number?,
}
export type AnimationLayer = {}
export type Animation = {
    play: (self: Animation, entity: Entity, clip: string, opts: AnimationPlayOptions?) -> (),
    crossfade: (self: Animation, entity: Entity, clip: string, opts: AnimationCrossFadeOptions?) -> (),
    stop: (self: Animation, entity: Entity) -> (),
    pause: (self: Animation, entity: Entity, paused: boolean?) -> (),
    set_speed: (self: Animation, entity: Entity, speed: number) -> (),
    add_layer: (self: Animation, entity: Entity, clip: string, opts: AnimationLayerOptions?) -> AnimationLayer,
    remove_layer: (self: Animation, entity: Entity, layer: AnimationLayer) -> (),
    set_ik_goal: (self: Animation, entity: Entity, joint: string, target: vector, opts: AnimationIkOptions?) -> (),
    clear_ik_goal: (self: Animation, entity: Entity, joint: string) -> (),
}
export type AnimatorFields = {
    rig: string,
    clip: string?,
    playing: boolean,
    looping: AnimationLoop?,
    speed: number,
    root_motion: AnimationRootMotion,
}
export type JointAttachmentFields = {
    animator: Entity?,
    joint: string,
    translation: vector,
    rotation: { x: number, y: number, z: number, w: number },
    scale: vector,
}

declare game: Game?
declare audio: Audio
declare particles: Particles
declare animation: Animation

export type UiRect = { x: number, y: number, w: number, h: number }
export type UiPoint = { x: number, y: number }
export type UiCornerRadius = {
    tl: number?,
    tr: number?,
    br: number?,
    bl: number?,
    top_left: number?,
    top_right: number?,
    bottom_right: number?,
    bottom_left: number?,
}
export type UiShadowOptions = {
    blur: number?,
    x: number?,
    y: number?,
    color: vector?,
    opacity: number?,
}
export type UiRectOptions = {
    color: vector?,
    fill: vector?,
    opacity: number?,
    alpha: number?,
    radius: (number | UiCornerRadius)?,
    border_width: number?,
    border_color: vector?,
    border_opacity: number?,
    shadow: UiShadowOptions?,
}
export type UiStrokeOptions = {
    color: vector?,
    fill: vector?,
    opacity: number?,
    alpha: number?,
}
export type UiUvRect = { u0: number, v0: number, u1: number, v1: number }
export type UiUvBox = { x: number, y: number, w: number, h: number }
export type UiSliceBox = {
    left: number?,
    top: number?,
    right: number?,
    bottom: number?,
}
export type UiImageOptions = {
    uv: (UiUvRect | UiUvBox)?,
    tint: vector?,
    opacity: number?,
    alpha: number?,
    nearest: boolean?,
    slice: (number | UiSliceBox)?,
}
export type UiOutlineOptions = {
    width: number,
    color: vector?,
    opacity: number?,
}
export type UiTextShadowOptions = {
    x: number?,
    y: number?,
    color: vector?,
    opacity: number?,
}
export type UiTextOptions = {
    size: number?,
    color: vector?,
    opacity: number?,
    alpha: number?,
    font: string?,
    weight: ("regular" | "medium" | "bold")?,
    bold: boolean?,
    align: ("left" | "center" | "right")?,
    wrap_width: number?,
    outline: UiOutlineOptions?,
    shadow: UiTextShadowOptions?,
}
export type UiWidgetOptions = { enabled: boolean? }
export type UiTextInputOptions = {
    placeholder: string?,
    max_length: number?,
    enabled: boolean?,
}
export type UiPointerMode = "captured" | "free"
export type UiSize = { w: number, h: number }
export type UiWorldTextOptions = {
    size: number?,
    color: vector?,
    opacity: number?,
    alpha: number?,
    font: string?,
    weight: ("regular" | "medium" | "bold")?,
    bold: boolean?,
    align: ("left" | "center" | "right")?,
    wrap_width: number?,
    outline: UiOutlineOptions?,
    shadow: UiTextShadowOptions?,
    offset: (UiPoint | vector)?,
    clamp: boolean?,
    margin: number?,
    sort_by_depth: boolean?,
    fade_distance: number?,
}
export type UiWorldRectOptions = {
    color: vector?,
    fill: vector?,
    opacity: number?,
    alpha: number?,
    radius: (number | UiCornerRadius)?,
    border_width: number?,
    border_color: vector?,
    border_opacity: number?,
    shadow: UiShadowOptions?,
    offset: (UiPoint | vector)?,
    clamp: boolean?,
    margin: number?,
    sort_by_depth: boolean?,
    fade_distance: number?,
}

export type Ui = {
    size: (self: Ui) -> (number, number),
    rect: (self: Ui, rect: UiRect, opts: UiRectOptions?) -> (),
    line: (self: Ui, x1: number, y1: number, x2: number, y2: number, width: number, opts: UiStrokeOptions?) -> (),
    polyline: (self: Ui, points: { UiPoint }, width: number, opts: UiStrokeOptions?) -> (),
    image: (self: Ui, asset: string, rect: UiRect, opts: UiImageOptions?) -> (),
    text: (self: Ui, text: string, pos: (UiPoint | vector), opts: UiTextOptions?) -> (),
    world_text: (self: Ui, text: string, position: vector, opts: UiWorldTextOptions?) -> (),
    world_rect: (self: Ui, position: vector, size: UiSize, opts: UiWorldRectOptions?) -> (),
    button: (self: Ui, id: string, rect: UiRect, label: string, opts: UiWidgetOptions?) -> boolean,
    checkbox: (self: Ui, id: string, rect: UiRect, label: string, checked: boolean, opts: UiWidgetOptions?) -> boolean,
    slider: (self: Ui, id: string, rect: UiRect, value: number, min: number, max: number, opts: UiWidgetOptions?) -> number,
    text_input: (self: Ui, id: string, rect: UiRect, text: string, opts: UiTextInputOptions?) -> string,
    hovered: (self: Ui, id: string) -> boolean,
    clicked: (self: Ui, id: string) -> boolean,
    focused: (self: Ui, id: string) -> boolean,
    focus: (self: Ui, id: string) -> (),
    release_focus: (self: Ui) -> (),
    set_pointer_mode: (self: Ui, mode: UiPointerMode) -> (),
    layer: (self: Ui, name: string, order: number?) -> (),
    push_clip: (self: Ui, rect: UiRect) -> (),
    pop_clip: (self: Ui) -> (),
}

declare ui: Ui
