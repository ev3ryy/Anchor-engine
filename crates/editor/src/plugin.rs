//! `editor` plugin descriptor implementing `anchor.editor/v1` for the c-engine launcher.

#![allow(non_camel_case_types)]

use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr::{self, null_mut};

use asset::abi::{AnchorAssetChange, AnchorAssetId};
use runtime::edit::{ComponentModel, EditCommand, EntityModel, FieldModel, SceneModel};
use runtime::scene_abi::{
    AnchorComponentModel, AnchorEntityModel, AnchorFieldModel, AnchorSceneEdit,
    AnchorSceneSnapshot, EDIT_ADD_COMPONENT, EDIT_DESPAWN, EDIT_DUPLICATE, EDIT_HAS_PARENT,
    EDIT_REMOVE_COMPONENT, EDIT_RESTORE_SNAPSHOT, EDIT_SET_FIELD, EDIT_SET_GAME_CAMERA,
    EDIT_SET_NAME, EDIT_SET_PARENT, EDIT_SET_TRANSFORM, EDIT_SPAWN, SceneArena, bytes,
    decode_value,
};
use scene::{AssetId, Entity, Quat, Vec3};

use crate::abi::*;
use crate::browser::AssetKind;
use crate::session::{
    AssetEntry, AssetModel, Diagnostics, EditReport, EditorConfig, EditorSession, FrameInput,
    InputEvent, ReportData,
};
use crate::{EditorAction, PlaybackState};

#[repr(C)]
pub struct LauncherContext {
    struct_size: u32,
    reserved: u32,
    args: LauncherString,
    initial_window: *const c_void,
    services: *const LauncherResolver,
    scope: *mut c_void,
}

#[repr(C)]
struct LauncherService {
    ops: *const c_void,
    state: *mut c_void,
    scope: *mut c_void,
}

#[repr(C)]
struct LauncherResolver {
    abi: LauncherAbi,
    find: *const c_void,
    resolve: *const c_void,
}

type LogFn = unsafe extern "C" fn(*mut EngineApi, u32, *const std::ffi::c_char, *const std::ffi::c_char);
type ProfZoneFn = unsafe extern "C" fn(*mut EngineApi, *const std::ffi::c_char) -> u16;
type EventRegisterFn =
    unsafe extern "C" fn(*mut EngineApi, *const std::ffi::c_char, usize) -> *mut c_void;
type EventSubscribeFn =
    unsafe extern "C" fn(*mut EngineApi, *mut c_void, *const c_void, *mut c_void) -> i32;
type EventPostFn = unsafe extern "C" fn(*mut EngineApi, *mut c_void, *mut c_void, *const c_void);
type ServiceRegisterFn =
    unsafe extern "C" fn(*mut EngineApi, *const std::ffi::c_char, u32, *mut c_void) -> i32;
type ServiceRefFn =
    unsafe extern "C" fn(*mut EngineApi, *const std::ffi::c_char, u32, *mut c_void) -> i32;
type JobSubmitFn = unsafe extern "C" fn(*mut EngineApi, *const c_void, *const c_void, usize) -> i32;
type JobCancelledFn = unsafe extern "C" fn(*mut EngineApi) -> i32;

#[repr(C)]
pub struct EngineApi {
    api_version: u32,
    struct_size: u32,
    owner: u64,
    host: *mut c_void,
    log: LogFn,
    prof_zone_id: ProfZoneFn,
    event_register: EventRegisterFn,
    event_subscribe: EventSubscribeFn,
    event_post: EventPostFn,
    service_register: ServiceRegisterFn,
    service_ref: ServiceRefFn,
    job_submit: JobSubmitFn,
    job_cancelled: JobCancelledFn,
}

#[repr(C)]
pub struct PluginDesc {
    api_version: u32,
    struct_size: u32,
    name: *const std::ffi::c_char,
    version: u32,
    state_size: usize,
    deps: [*const std::ffi::c_char; 8],
    init: unsafe extern "C" fn(*mut EngineApi, *mut c_void) -> i32,
    update: unsafe extern "C" fn(*mut c_void, *mut c_void, f32) -> i32,
    shutdown: unsafe extern "C" fn(*mut c_void),
    on_reload: Option<unsafe extern "C" fn(*mut EngineApi, *mut c_void, *mut c_void) -> i32>,
    migrate: Option<unsafe extern "C" fn(*const c_void, u32, *mut c_void) -> i32>,
}

// SAFETY: the descriptor and string pointers designate immutable static data.
unsafe impl Sync for PluginDesc {}

#[repr(C)]
pub struct EditorServiceRoot {
    backend: *mut c_void,
    resolver: *const LauncherResolver,
    scope: *mut c_void,
    jobs_binding: u32,
    reserved: u32,
}

#[repr(C)]
pub struct PluginState {
    // Must stay first: the vtable receives this pointer as `void* state`.
    pub root: EditorServiceRoot,
    pub api: *mut EngineApi,
}

const _: () = {
    assert!(size_of::<LauncherAbi>() == 8);
    assert!(size_of::<LauncherString>() == 16);
    assert!(size_of::<LauncherContext>() == 48);
    assert!(std::mem::offset_of!(LauncherContext, scope) == 40);
    assert!(size_of::<LauncherService>() == 24);
    assert!(size_of::<LauncherResolver>() == 24);
    assert!(size_of::<EngineApi>() == 96);
    assert!(size_of::<PluginDesc>() == 136);
    assert!(std::mem::offset_of!(PluginDesc, init) == 96);
    assert!(size_of::<EditorServiceRoot>() == 32);
    assert!(size_of::<PluginState>() == 40);
    assert!(std::mem::offset_of!(PluginState, api) == 32);
};

struct EditorBackend {
    session: Option<EditorSession>,
    edits: Vec<AnchorSceneEdit>,
    actions: Vec<AnchorEditorAction>,
    selection: Vec<u64>,
    strings: Vec<Box<[u8]>>,
    value_arena: SceneArena,
    report_created: Vec<u64>,
}

impl Default for EditorBackend {
    fn default() -> Self {
        Self {
            session: None,
            edits: Vec::new(),
            actions: Vec::new(),
            selection: Vec::new(),
            strings: Vec::new(),
            value_arena: SceneArena::new(),
            report_created: Vec::new(),
        }
    }
}

impl EditorBackend {
    fn string(&mut self, text: &str) -> (*const u8, u64) {
        if text.is_empty() {
            return (ptr::null(), 0);
        }
        let boxed: Box<[u8]> = text.as_bytes().to_vec().into_boxed_slice();
        let ptr = boxed.as_ptr();
        let len = boxed.len() as u64;
        self.strings.push(boxed);
        (ptr, len)
    }
}

fn guard(run: impl FnOnce() -> Status) -> Status {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(status) => status,
        Err(_) => ERROR,
    }
}

unsafe fn root_from<'a>(state: *mut c_void) -> Result<&'a mut EditorServiceRoot, Status> {
    if state.is_null() {
        return Err(INVALID);
    }
    // SAFETY: state is the provider root (first field of PluginState).
    Ok(unsafe { &mut *state.cast::<EditorServiceRoot>() })
}

unsafe fn backend_from<'a>(root: &mut EditorServiceRoot) -> Result<&'a mut EditorBackend, Status> {
    if root.backend.is_null() {
        return Err(UNAVAILABLE);
    }
    // SAFETY: root owns this heap backend for the session; engine thread only.
    Ok(unsafe { &mut *root.backend.cast::<EditorBackend>() })
}

unsafe fn decode_scene(snapshot: &AnchorSceneSnapshot) -> Result<SceneModel, ()> {
    if snapshot.struct_size < size_of::<AnchorSceneSnapshot>() as u32 {
        return Err(());
    }
    if snapshot.entity_count != 0 && snapshot.entities.is_null() {
        return Err(());
    }
    let raw_entities = if snapshot.entity_count == 0 {
        &[][..]
    } else {
        // SAFETY: count entities were supplied for this call.
        unsafe { std::slice::from_raw_parts(snapshot.entities, snapshot.entity_count as usize) }
    };
    let mut entities = Vec::with_capacity(raw_entities.len());
    for raw in raw_entities {
        if raw.struct_size < size_of::<AnchorEntityModel>() as u32 {
            return Err(());
        }
        let entity = Entity::unpacked(raw.entity).ok_or(())?;
        let parent = if raw.flags & 1 != 0 {
            Some(Entity::unpacked(raw.parent).ok_or(())?)
        } else {
            None
        };
        let components_raw = if raw.component_count == 0 {
            &[][..]
        } else {
            if raw.components.is_null() {
                return Err(());
            }
            // SAFETY: count components supplied for this call.
            unsafe { std::slice::from_raw_parts(raw.components, raw.component_count as usize) }
        };
        let mut components = Vec::with_capacity(components_raw.len());
        for component in components_raw {
            if component.struct_size < size_of::<AnchorComponentModel>() as u32
                || (component.key_len != 0 && component.key.is_null())
                || (component.field_count != 0 && component.fields.is_null())
            {
                return Err(());
            }
            // SAFETY: string bytes borrowed for this call.
            let key_bytes = unsafe { bytes(component.key, component.key_len) }?;
            let key = std::str::from_utf8(key_bytes).map_err(|_| ())?.to_string();
            let fields_raw = if component.field_count == 0 {
                &[][..]
            } else {
                // SAFETY: count fields supplied for this call.
                unsafe { std::slice::from_raw_parts(component.fields, component.field_count as usize) }
            };
            let mut fields = Vec::with_capacity(fields_raw.len());
            for field in fields_raw {
                if field.struct_size < size_of::<AnchorFieldModel>() as u32
                    || (field.name_len != 0 && field.name.is_null())
                {
                    return Err(());
                }
                // SAFETY: string bytes borrowed for this call.
                let name_bytes = unsafe { bytes(field.name, field.name_len) }?;
                let name = std::str::from_utf8(name_bytes).map_err(|_| ())?.to_string();
                let value = decode_value(&field.value)?;
                fields.push(FieldModel { name, value });
            }
            components.push(ComponentModel {
                key,
                version: u16::try_from(component.version).map_err(|_| ())?,
                fields,
            });
        }
        entities.push(EntityModel {
            entity,
            parent,
            translation: Vec3::from_array(raw.translation),
            rotation: Quat::from_xyzw(raw.rotation[0], raw.rotation[1], raw.rotation[2], raw.rotation[3]),
            scale: Vec3::from_array(raw.scale),
            components,
        });
    }
    let game_camera = if snapshot.game_camera == 0 {
        None
    } else {
        Some(Entity::unpacked(snapshot.game_camera).ok_or(())?)
    };
    Ok(SceneModel {
        revision: snapshot.revision,
        world: snapshot.world,
        game_camera,
        entities,
    })
}

unsafe fn decode_assets(view: &AnchorEditorAssetView) -> Result<AssetModel, ()> {
    if view.struct_size < size_of::<AnchorEditorAssetView>() as u32 {
        return Err(());
    }
    let decode_list = |pointer: *const AnchorEditorAsset,
                       count: u32|
     -> Result<Vec<AssetEntry>, ()> {
        if count == 0 {
            return Ok(Vec::new());
        }
        if pointer.is_null() {
            return Err(());
        }
        // SAFETY: count entries were supplied for this call.
        let raw = unsafe { std::slice::from_raw_parts(pointer, count as usize) };
        let mut out = Vec::with_capacity(raw.len());
        for entry in raw {
            if entry.struct_size < size_of::<AnchorEditorAsset>() as u32 {
                return Err(());
            }
            if entry.error.len != 0 && entry.error.data.is_null() {
                return Err(());
            }
            // SAFETY: borrowed strings for this call.
            let path = unsafe { entry.path.path() }?;
            let error = if entry.error.len == 0 {
                None
            } else {
                // SAFETY: borrowed string for this call.
                Some(unsafe { entry.error.string() }?)
            };
            out.push(AssetEntry {
                id: AssetId(entry.id.bytes),
                kind: entry.kind,
                generation: entry.generation,
                path,
                error,
            });
        }
        Ok(out)
    };
    Ok(AssetModel {
        materials: decode_list(view.materials, view.material_count)?,
        meshes: decode_list(view.meshes, view.mesh_count)?,
    })
}

unsafe fn decode_diagnostics(diag: &AnchorEditorDiagnostics) -> Result<Diagnostics, ()> {
    if diag.struct_size < size_of::<AnchorEditorDiagnostics>() as u32 {
        return Err(());
    }
    let playback = match diag.playback {
        PLAYBACK_STOPPED => PlaybackState::Stopped,
        PLAYBACK_PLAYING => PlaybackState::Playing,
        PLAYBACK_PAUSED => PlaybackState::Paused,
        _ => return Err(()),
    };
    let debug_lines = if diag.debug_line_count == 0 {
        Vec::new()
    } else {
        if diag.debug_lines.is_null() {
            return Err(());
        }
        // SAFETY: count debug lines supplied for this call.
        let raw = unsafe {
            std::slice::from_raw_parts(diag.debug_lines, diag.debug_line_count as usize)
        };
        raw.iter()
            .map(|line| {
                (
                    Vec3::from_array(line.a),
                    Vec3::from_array(line.b),
                    line.color,
                )
            })
            .collect()
    };
    let failed_scripts = if diag.failed_script_count == 0 {
        Vec::new()
    } else {
        if diag.failed_scripts.is_null() {
            return Err(());
        }
        // SAFETY: count entries supplied for this call.
        let raw = unsafe {
            std::slice::from_raw_parts(diag.failed_scripts, diag.failed_script_count as usize)
        };
        let mut out = Vec::with_capacity(raw.len());
        for failure in raw {
            // SAFETY: borrowed strings for this call.
            out.push((
                unsafe { failure.name.string() }?,
                unsafe { failure.error.string() }?,
            ));
        }
        out
    };
    let console = if diag.console_count == 0 {
        Vec::new()
    } else {
        if diag.console.is_null() {
            return Err(());
        }
        // SAFETY: count strings supplied for this call.
        let raw =
            unsafe { std::slice::from_raw_parts(diag.console, diag.console_count as usize) };
        let mut out = Vec::with_capacity(raw.len());
        for line in raw {
            // SAFETY: borrowed string for this call.
            out.push(unsafe { line.string() }?);
        }
        out
    };
    let status = if diag.status.len == 0 {
        String::new()
    } else {
        // SAFETY: borrowed string for this call.
        unsafe { diag.status.string() }?
    };
    let game_camera = if diag.game_camera == 0 {
        None
    } else {
        Some(Entity::unpacked(diag.game_camera).ok_or(())?)
    };
    Ok(Diagnostics {
        playback,
        game_camera,
        debug_lines,
        failed_scripts,
        console,
        status,
    })
}

unsafe fn decode_input(
    input: &AnchorEditorInput,
    window_width_px: u32,
    window_height_px: u32,
    dpi: u32,
    focused: bool,
) -> Result<(Vec<InputEvent>, String), ()> {
    if input.struct_size < size_of::<AnchorEditorInput>() as u32 {
        return Err(());
    }
    let mut events = Vec::new();
    let mut text = String::new();
    if !input.input.is_null() {
        // SAFETY: launcher input packet borrowed for this call.
        let packet = unsafe { &*input.input };
        if packet.struct_size < size_of::<LauncherInput>() as u32 {
            return Err(());
        }
        if packet.count != 0 && packet.events.is_null() {
            return Err(());
        }
        // SAFETY: packet.text borrowed for this call.
        text = if packet.text.len == 0 {
            String::new()
        } else {
            let bytes = unsafe { packet.text.as_bytes() }?;
            std::str::from_utf8(bytes).map_err(|_| ())?.to_string()
        };
        if packet.count != 0 {
            // SAFETY: count events were supplied.
            let raw = unsafe {
                std::slice::from_raw_parts(packet.events, packet.count as usize)
            };
            events.reserve(raw.len());
            for event in raw {
                events.push(InputEvent {
                    kind: event.kind,
                    device: event.device,
                    code: event.code,
                    a: event.a,
                    b: event.b,
                });
            }
        }
    }
    let _ = (window_width_px, window_height_px, dpi, focused);
    Ok((events, text))
}

fn encode_edit(
    backend: &mut EditorBackend,
    command: &EditCommand,
) -> AnchorSceneEdit {
    let mut edit = AnchorSceneEdit::default();
    match command {
        EditCommand::Spawn {
            parent,
            name,
            translation,
            rotation,
            scale,
        } => {
            edit.kind = EDIT_SPAWN;
            if let Some(parent) = parent {
                edit.flags |= EDIT_HAS_PARENT;
                edit.parent = parent.packed();
            }
            if let Some(name) = name {
                let (ptr, len) = backend.string(name);
                edit.component = ptr;
                edit.component_len = len;
            }
            edit.translation = translation.to_array();
            edit.rotation = rotation.to_array();
            edit.scale = scale.to_array();
        }
        EditCommand::Despawn { entity } => {
            edit.kind = EDIT_DESPAWN;
            edit.entity = entity.packed();
        }
        EditCommand::Duplicate { entity } => {
            edit.kind = EDIT_DUPLICATE;
            edit.entity = entity.packed();
        }
        EditCommand::SetParent { entity, parent } => {
            edit.kind = EDIT_SET_PARENT;
            edit.entity = entity.packed();
            if let Some(parent) = parent {
                edit.flags |= EDIT_HAS_PARENT;
                edit.parent = parent.packed();
            }
        }
        EditCommand::SetTransform {
            entity,
            translation,
            rotation,
            scale,
        } => {
            edit.kind = EDIT_SET_TRANSFORM;
            edit.entity = entity.packed();
            edit.translation = translation.to_array();
            edit.rotation = rotation.to_array();
            edit.scale = scale.to_array();
        }
        EditCommand::SetName { entity, name } => {
            edit.kind = EDIT_SET_NAME;
            edit.entity = entity.packed();
            let (ptr, len) = backend.string(name);
            edit.component = ptr;
            edit.component_len = len;
        }
        EditCommand::SetField {
            entity,
            component,
            field,
            value,
        } => {
            edit.kind = EDIT_SET_FIELD;
            edit.entity = entity.packed();
            let (cptr, clen) = backend.string(component);
            let (fptr, flen) = backend.string(field);
            edit.component = cptr;
            edit.component_len = clen;
            edit.field = fptr;
            edit.field_len = flen;
            edit.value = backend.value_arena.encode_value(value);
        }
        EditCommand::AddComponent { entity, component } => {
            edit.kind = EDIT_ADD_COMPONENT;
            edit.entity = entity.packed();
            let (ptr, len) = backend.string(component);
            edit.component = ptr;
            edit.component_len = len;
        }
        EditCommand::RemoveComponent { entity, component } => {
            edit.kind = EDIT_REMOVE_COMPONENT;
            edit.entity = entity.packed();
            let (ptr, len) = backend.string(component);
            edit.component = ptr;
            edit.component_len = len;
        }
        EditCommand::SetGameCamera { entity } => {
            edit.kind = EDIT_SET_GAME_CAMERA;
            edit.entity = entity.map_or(0, |entity| entity.packed());
        }
        EditCommand::RestoreSnapshot { token } => {
            edit.kind = EDIT_RESTORE_SNAPSHOT;
            edit.entity = *token;
        }
    }
    edit
}

fn encode_actions(backend: &mut EditorBackend, actions: Vec<EditorAction>) {
    for action in actions {
        let mut out = AnchorEditorAction::default();
        match action {
            EditorAction::Open => {
                out.kind = ACTION_OPEN_SCENE;
            }
            EditorAction::Save => {
                out.kind = ACTION_SAVE_SCENE;
            }
            EditorAction::SaveAs => {
                out.kind = ACTION_SAVE_SCENE_AS;
            }
            EditorAction::ImportModel => {
                out.kind = ACTION_IMPORT_MODEL;
            }
            EditorAction::NewProject => {
                out.kind = ACTION_NEW_PROJECT;
            }
            EditorAction::OpenProject => {
                out.kind = ACTION_OPEN_PROJECT;
            }
            EditorAction::ScaffoldProject => {
                out.kind = ACTION_SCAFFOLD_PROJECT;
            }
            EditorAction::Play => {
                out.kind = ACTION_PLAY;
            }
            EditorAction::Pause => {
                out.kind = ACTION_PAUSE;
            }
            EditorAction::Stop => {
                out.kind = ACTION_STOP;
            }
            EditorAction::AssignMaterial { entity, path } => {
                out.kind = ACTION_ASSIGN_MATERIAL;
                out.entity = entity.packed();
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::AssignSkybox { id, path } => {
                out.kind = ACTION_ASSIGN_SKYBOX;
                out.asset = AnchorAssetId { bytes: id.0 };
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::MaterialEdited {
                path,
                document,
                write_disk,
            } => {
                out.kind = ACTION_MATERIAL_EDITED;
                if write_disk {
                    out.flags |= ACTION_FLAG_WRITE_DISK;
                }
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
                let text = ron::ser::to_string(&document).unwrap_or_default();
                let (tptr, tlen) = backend.string(&text);
                out.text = tptr;
                out.text_len = tlen;
            }
            EditorAction::RestoreMaterials { entries } => {
                for (path, document) in entries {
                    out = AnchorEditorAction::default();
                    out.kind = ACTION_RESTORE_MATERIALS;
                    let (ptr, len) = backend.string(&path.to_string_lossy());
                    out.path = ptr;
                    out.path_len = len;
                    let text = ron::ser::to_string(&document).unwrap_or_default();
                    let (tptr, tlen) = backend.string(&text);
                    out.text = tptr;
                    out.text_len = tlen;
                    backend.actions.push(out);
                }
                continue;
            }
            EditorAction::Status(message) => {
                out.kind = ACTION_STATUS;
                let (ptr, len) = backend.string(&message);
                out.text = ptr;
                out.text_len = len;
            }
            EditorAction::OpenAsset { path, kind } => {
                out.kind = ACTION_OPEN_ASSET;
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
                out.asset.bytes[0] = match kind {
                    AssetKind::Scene => 1,
                    AssetKind::Material => 2,
                    AssetKind::Mesh => 3,
                    AssetKind::Texture => 4,
                    AssetKind::Hdri => 5,
                    AssetKind::Script => 6,
                    AssetKind::Model => 7,
                };
            }
            EditorAction::RecookTexture { path } => {
                out.kind = ACTION_RECOOK_TEXTURE;
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::AssignMesh {
                entity,
                asset,
                path,
            } => {
                out.kind = ACTION_STATUS;
                out.entity = entity.packed();
                out.asset = AnchorAssetId { bytes: asset.0 };
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::ImportFiles { paths, folder } => {
                for path in paths {
                    out = AnchorEditorAction::default();
                    out.kind = ACTION_IMPORT_FILES;
                    let (ptr, len) = backend.string(&path.to_string_lossy());
                    out.path = ptr;
                    out.path_len = len;
                    let (tptr, tlen) = backend.string(&folder.to_string_lossy());
                    out.text = tptr;
                    out.text_len = tlen;
                    backend.actions.push(out);
                }
                continue;
            }
            EditorAction::Reveal { path } => {
                out.kind = ACTION_REVEAL;
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::RefreshAssets => {
                out.kind = ACTION_REFRESH_ASSETS;
            }
            EditorAction::OpenProjectFile(path) => {
                out.kind = ACTION_OPEN_PROJECT;
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::OpenSceneFile(path) => {
                out.kind = ACTION_OPEN_SCENE;
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::SaveSceneAsFile(path) => {
                out.kind = ACTION_SAVE_SCENE_AS;
                let (ptr, len) = backend.string(&path.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
            }
            EditorAction::ImportModelAt { source, output } => {
                out.kind = ACTION_IMPORT_MODEL;
                let (ptr, len) = backend.string(&source.to_string_lossy());
                out.path = ptr;
                out.path_len = len;
                let (tptr, tlen) = backend.string(&output.to_string_lossy());
                out.text = tptr;
                out.text_len = tlen;
            }
            EditorAction::EngineSettings(settings) => {
                out.kind = ACTION_ENGINE_SETTINGS;
                let text = ron::ser::to_string(&settings).unwrap_or_default();
                let (tptr, tlen) = backend.string(&text);
                out.text = tptr;
                out.text_len = tlen;
            }
            EditorAction::SetGameCamera(_) => continue,
        }
        backend.actions.push(out);
    }
}

unsafe extern "C" fn editor_open(
    state: *mut c_void,
    config: *const AnchorEditorConfig,
) -> Status {
    guard(|| {
        if config.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: config is borrowed for this call.
        let config = unsafe { &*config };
        if config.struct_size < size_of::<AnchorEditorConfig>() as u32 {
            return INVALID;
        }
        if backend.session.is_some() {
            return INVALID;
        }
        let path = |value: LauncherString| -> Result<PathBuf, ()> {
            // SAFETY: string bytes borrowed for this call.
            unsafe { value.path() }
        };
        let decode = match (
            path(config.project_root),
            path(config.assets_root),
            path(config.scripts_root),
            path(config.scene_path),
            path(config.editor_settings_path),
            path(config.engine_settings_path),
            path(config.project_file),
        ) {
            (Ok(a), Ok(b), Ok(c), Ok(d), Ok(e), Ok(f), Ok(g)) => (a, b, c, d, e, f, g),
            _ => return INVALID,
        };
        let session = EditorSession::new(EditorConfig {
            project_root: (config.has_project != 0).then_some(decode.0),
            assets_root: (config.has_project != 0).then_some(decode.1),
            scripts_root: (config.has_project != 0).then_some(decode.2),
            scene_path: (config.scene_path.len != 0).then_some(decode.3),
            editor_settings_path: (config.editor_settings_path.len != 0).then_some(decode.4),
            engine_settings_path: (config.engine_settings_path.len != 0).then_some(decode.5),
            project_file: (config.project_file.len != 0).then_some(decode.6),
            has_project: config.has_project != 0,
        });
        backend.session = Some(session);
        OK
    })
}

unsafe extern "C" fn editor_close(state: *mut c_void) -> Status {
    guard(|| {
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        if let Some(session) = backend.session.take() {
            if let Err(err) = session.save_settings() {
                eprintln!("editor: save settings failed: {err}");
            }
        }
        backend.edits.clear();
        backend.actions.clear();
        backend.selection.clear();
        backend.strings.clear();
        backend.report_created.clear();
        OK
    })
}

unsafe extern "C" fn editor_begin_frame(
    state: *mut c_void,
    input: *const AnchorEditorInput,
    scene_view: *const AnchorSceneSnapshot,
    asset_view: *const AnchorEditorAssetView,
    diagnostics: *const AnchorEditorDiagnostics,
    out: *mut AnchorEditorFrame,
) -> Status {
    guard(|| {
        if input.is_null()
            || scene_view.is_null()
            || asset_view.is_null()
            || diagnostics.is_null()
            || out.is_null()
        {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        if backend.session.is_none() {
            return UNAVAILABLE;
        }
        // SAFETY: inputs are borrowed for this call.
        let input = unsafe { &*input };
        let scene_view = unsafe { &*scene_view };
        let asset_view = unsafe { &*asset_view };
        let diagnostics = unsafe { &*diagnostics };
        let scene = match unsafe { decode_scene(scene_view) } {
            Ok(scene) => scene,
            Err(()) => return INVALID,
        };
        let assets = match unsafe { decode_assets(asset_view) } {
            Ok(assets) => assets,
            Err(()) => return INVALID,
        };
        let diagnostics = match unsafe { decode_diagnostics(diagnostics) } {
            Ok(diag) => diag,
            Err(()) => return INVALID,
        };
        let focused = input.flags & 1 != 0;
        let (events, text) = match unsafe {
            decode_input(
                input,
                input.window_width_px,
                input.window_height_px,
                input.dpi,
                focused,
            )
        } {
            Ok(value) => value,
            Err(()) => return INVALID,
        };
        backend.edits.clear();
        backend.actions.clear();
        backend.selection.clear();
        backend.strings.clear();
        backend.value_arena = SceneArena::new();
        backend.report_created.clear();
        let Some(session) = backend.session.as_mut() else {
            return UNAVAILABLE;
        };
        let frame = session.begin_frame(
            FrameInput {
                dt: input.dt,
                now_ns: input.now_ns,
                frame_index: input.frame_index,
                width_px: input.window_width_px,
                height_px: input.window_height_px,
                dpi: input.dpi,
                events: &events,
                text: &text,
                focused,
            },
            &scene,
            &assets,
            &diagnostics,
        );
        for edit in &frame.edits {
            let encoded = encode_edit(backend, edit);
            backend.edits.push(encoded);
        }
        backend.selection.clear();
        backend
            .selection
            .extend(frame.selection.iter().map(|entity| entity.packed()));
        encode_actions(backend, frame.actions);
        let mut out_frame = AnchorEditorFrame::default();
        out_frame.flags = frame.flags;
        out_frame.revision = frame.revision;
        out_frame.world = frame.world;
        out_frame.ui = frame.ui_packet;
        out_frame.camera = render::AnchorRenderCamera {
            struct_size: size_of::<render::AnchorRenderCamera>() as u32,
            reserved: 0,
            position: frame.camera.position().to_array(),
            yaw: frame.camera.yaw(),
            pitch: frame.camera.pitch(),
            fov_y: frame.camera.fov_y(),
            near: frame.camera.near(),
            far: frame.camera.far(),
        };
        if let Some(viewport) = frame.viewport_px {
            out_frame.viewport_width_px = viewport[0];
            out_frame.viewport_height_px = viewport[1];
        }
        out_frame.edits = if backend.edits.is_empty() {
            ptr::null()
        } else {
            backend.edits.as_ptr()
        };
        out_frame.edit_count = backend.edits.len() as u32;
        out_frame.actions = if backend.actions.is_empty() {
            ptr::null()
        } else {
            backend.actions.as_ptr()
        };
        out_frame.action_count = backend.actions.len() as u32;
        out_frame.selection = if backend.selection.is_empty() {
            ptr::null()
        } else {
            backend.selection.as_ptr()
        };
        out_frame.selection_count = backend.selection.len() as u32;
        if let Some(pick) = frame.pick {
            out_frame.pick_requested = 1;
            out_frame.pick_id = pick.id;
            out_frame.pick_origin = pick.origin.to_array();
            out_frame.pick_direction = pick.direction.to_array();
            out_frame.pick_max_distance = pick.max_distance;
        }
        // SAFETY: out is caller-writable and laid out as AnchorEditorFrame.
        unsafe { *out = out_frame };
        OK
    })
}

unsafe extern "C" fn editor_report_results(
    state: *mut c_void,
    report: *const AnchorEditorReport,
) -> Status {
    guard(|| {
        if report.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        let Some(session) = backend.session.as_mut() else {
            return UNAVAILABLE;
        };
        // SAFETY: report is borrowed for this call.
        let report = unsafe { &*report };
        if report.struct_size < size_of::<AnchorEditorReport>() as u32 {
            return INVALID;
        }
        if report.result_count != 0 && report.results.is_null() {
            return INVALID;
        }
        let mut data = ReportData {
            revision: report.revision,
            world: report.world,
            ..Default::default()
        };
        if report.result_count != 0 {
            // SAFETY: result_count entries supplied for this call.
            let raw = unsafe {
                std::slice::from_raw_parts(report.results, report.result_count as usize)
            };
            for result in raw {
                if result.struct_size < size_of::<AnchorEditorResult>() as u32 {
                    return INVALID;
                }
                if result.action_kind == 0 {
                    let mut created = Vec::new();
                    if result.created_count != 0 {
                        if result.created.is_null() {
                            return INVALID;
                        }
                        // SAFETY: created_count entries supplied for this call.
                        let raw_created = unsafe {
                            std::slice::from_raw_parts(result.created, result.created_count as usize)
                        };
                        for packed in raw_created {
                            if let Some(entity) = Entity::unpacked(*packed) {
                                created.push(entity);
                            }
                        }
                    }
                    data.edit = Some(EditReport {
                        status: result.status,
                        changed: result.changed != 0,
                        revision: result.revision,
                        world: result.world,
                        undo_token: result.undo_token,
                        created,
                    });
                } else {
                    data.actions
                        .push((result.action_index, result.action_kind, result.status));
                }
            }
        }
        if report.pick_id != 0 {
            data.pick_id = report.pick_id;
            data.pick_hit = report.pick_hit != 0;
            data.pick_entity = if report.pick_entity == 0 {
                None
            } else {
                Entity::unpacked(report.pick_entity)
            };
        }
        session.report_results(data);
        OK
    })
}

unsafe extern "C" fn editor_invalidate_assets(
    state: *mut c_void,
    changes: *const AnchorAssetChange,
    count: u32,
) -> Status {
    guard(|| {
        if count != 0 && changes.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        let Some(session) = backend.session.as_mut() else {
            return UNAVAILABLE;
        };
        let mut paths = Vec::new();
        if count != 0 {
            // SAFETY: count entries supplied for this call.
            let raw = unsafe { std::slice::from_raw_parts(changes, count as usize) };
            for change in raw {
                if change.struct_size < size_of::<AnchorAssetChange>() as u32 {
                    return INVALID;
                }
                let len = change.path_len as usize;
                if len == 0 {
                    continue;
                }
                if change.path.is_null() {
                    return INVALID;
                }
                // SAFETY: path bytes borrowed for this call.
                let slice = unsafe { std::slice::from_raw_parts(change.path.cast::<u8>(), len) };
                if let Ok(text) = std::str::from_utf8(slice) {
                    paths.push(PathBuf::from(text));
                }
            }
        }
        session.invalidate_assets(&paths);
        OK
    })
}

static EDITOR_VTABLE: AnchorEditor = AnchorEditor {
    struct_size: size_of::<AnchorEditor>() as u32,
    version: VERSION,
    open: editor_open,
    close: editor_close,
    begin_frame: editor_begin_frame,
    report_results: editor_report_results,
    invalidate_assets: editor_invalidate_assets,
};

unsafe extern "C" fn plugin_init(api: *mut EngineApi, state: *mut c_void) -> i32 {
    if api.is_null() || state.is_null() {
        return 0;
    }
    // SAFETY: c-engine passes the versioned API table and zeroed host state.
    let api_ref = unsafe { &*api };
    if api_ref.api_version != VERSION || api_ref.struct_size < size_of::<EngineApi>() as u32 {
        return 0;
    }
    // SAFETY: host allocated state_size zeroed bytes for PluginState.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    if !state_ref.root.backend.is_null() {
        return 0;
    }
    state_ref.api = api;
    let backend = Box::into_raw(Box::new(EditorBackend::default()));
    state_ref.root = EditorServiceRoot {
        backend: backend.cast(),
        resolver: ptr::null(),
        scope: null_mut(),
        jobs_binding: 0,
        reserved: 0,
    };
    // SAFETY: vtable is an immutable static table.
    let registered = unsafe {
        (api_ref.service_register)(
            api,
            SERVICE_NAME.as_ptr(),
            VERSION,
            ptr::from_ref(&EDITOR_VTABLE).cast_mut().cast(),
        )
    };
    if registered == 0 {
        // SAFETY: backend allocated above and no service references it yet.
        unsafe { drop(Box::from_raw(state_ref.root.backend.cast::<EditorBackend>())) };
        state_ref.root.backend = null_mut();
        return 0;
    }
    1
}

unsafe extern "C" fn plugin_update(_: *mut c_void, _: *mut c_void, _: f32) -> i32 {
    1
}

unsafe extern "C" fn plugin_shutdown(state: *mut c_void) {
    if state.is_null() {
        return;
    }
    // SAFETY: state is the host-allocated provider root.
    let state_ref = unsafe { &mut *state.cast::<PluginState>() };
    if !state_ref.root.backend.is_null() {
        // SAFETY: backend came from Box::into_raw in plugin_init and is cleared here.
        unsafe { drop(Box::from_raw(state_ref.root.backend.cast::<EditorBackend>())) };
        state_ref.root.backend = null_mut();
    }
    state_ref.api = null_mut();
    #[cfg(feature = "alloc-metrics")]
    profile::write_plugin_allocation_report("editor");
}

/// Optional launcher hook: keeps the provider scope for future service lookups.
#[unsafe(export_name = "plugin_launcher_bind_editor")]
pub unsafe extern "C" fn plugin_launcher_bind(
    state: *mut c_void,
    context: *const LauncherContext,
) -> Status {
    if state.is_null() || context.is_null() {
        return INVALID;
    }
    // SAFETY: launcher borrows context for this call.
    let context = unsafe { &*context };
    if context.struct_size < size_of::<LauncherContext>() as u32 {
        return INVALID;
    }
    // SAFETY: state is PluginState whose first field is EditorServiceRoot.
    let root = unsafe { &mut *state.cast::<EditorServiceRoot>() };
    if root.backend.is_null() {
        return UNAVAILABLE;
    }
    root.resolver = context.services;
    root.scope = context.scope;
    root.jobs_binding = 0;
    root.reserved = 0;
    OK
}

static DESC: PluginDesc = PluginDesc {
    api_version: VERSION,
    struct_size: size_of::<PluginDesc>() as u32,
    name: c"editor".as_ptr(),
    version: 1,
    state_size: size_of::<PluginState>(),
    deps: [ptr::null(); 8],
    init: plugin_init,
    update: plugin_update,
    shutdown: plugin_shutdown,
    on_reload: None,
    migrate: None,
};

#[unsafe(export_name = "plugin_get_desc_editor")]
pub extern "C" fn plugin_get_desc() -> *const PluginDesc {
    &DESC
}
