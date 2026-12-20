use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use scene::AssetId;

use crate::abi::*;
use crate::plugin_abi::*;
use crate::store::{AssetStore, EntryLookup, Location, Payload};

const MAX_TOOLS_ACTIVE: u32 = 8;

#[repr(C)]
pub struct AssetServiceRoot {
    pub backend: *mut AssetBackend,
    pub resolver: *const LauncherResolver,
    pub scope: *mut c_void,
    pub jobs_binding: u32,
    pub reserved: u32,
}

impl Default for AssetServiceRoot {
    fn default() -> Self {
        Self {
            backend: std::ptr::null_mut(),
            resolver: std::ptr::null(),
            scope: std::ptr::null_mut(),
            jobs_binding: 0,
            reserved: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct JobTable {
    ops: *const LauncherJobs,
    state: *mut c_void,
}

impl JobTable {
    unsafe fn submit(
        &self,
        task: &LauncherBackgroundTask,
        out_ticket: &mut u64,
    ) -> Status {
        // SAFETY: the resolved launcher.jobs table stays live for the session and the state is
        // this plugin's owner scope.
        let ops = unsafe { &*self.ops };
        unsafe { (ops.try_submit_background)(self.state, task, out_ticket) }
    }

    unsafe fn poll(&self, out: &mut [LauncherBackgroundResult]) -> (Status, u32) {
        // SAFETY: same as submit; out is a caller-owned writable slice.
        let ops = unsafe { &*self.ops };
        let mut count = 0u32;
        let status = unsafe {
            (ops.poll_background)(self.state, out.as_mut_ptr(), out.len() as u32, &mut count)
        };
        (status, count)
    }
}

struct RequestJob {
    id: AssetId,
    path: PathBuf,
    kind: u32,
    source_key: PathBuf,
    generation: u64,
    result: Mutex<Option<Result<Vec<u8>, Status>>>,
}

enum ToolTask {
    ImportModel { source: PathBuf, output: PathBuf },
    CookTexture { source: PathBuf, cook: u32 },
    BuildPak { source: PathBuf, output: PathBuf },
}

struct ToolJob {
    kind: u32,
    task: ToolTask,
}

enum InFlightJob {
    Asset(Box<RequestJob>),
    Tool(Box<ToolJob>),
}

#[derive(Clone)]
struct ScanEntry {
    stamp_ns: u64,
    size: u64,
    kind: u32,
}

struct PendingChange {
    change: u32,
    path: String,
    stamp_ns: u64,
    kind: u32,
}

#[derive(Default)]
pub struct AssetBackend {
    store: AssetStore,
    in_flight: BTreeMap<u64, InFlightJob>,
    ready_assets: VecDeque<AnchorAssetReady>,
    ready_tasks: VecDeque<AnchorAssetTaskResult>,
    tools_active: u32,
    next_local_ticket: u64,
    scan_snapshots: HashMap<PathBuf, BTreeMap<String, ScanEntry>>,
    last_scan_strings: Vec<Vec<u8>>,
}

impl AssetBackend {
    fn push_ready(&mut self, id: AssetId, status: Status, kind: u32, generation: u64) {
        self.ready_assets.push_back(AnchorAssetReady {
            struct_size: size_of::<AnchorAssetReady>() as u32,
            status,
            id: AnchorAssetId { bytes: id.0 },
            kind,
            reserved: 0,
            generation,
        });
    }

    fn request_one(&mut self, id: AssetId, jobs: Option<JobTable>) -> Status {
        let Some(entry) = self.store.lookup(id) else {
            self.push_ready(id, MISSING, 0, 0);
            return OK;
        };
        let EntryLookup {
            kind,
            generation,
            source_key,
            location,
        } = entry;
        if self.store.has_current_record(id, generation) {
            self.push_ready(id, OK, kind, generation);
            return OK;
        }
        match location {
            Location::Bytes {
                backing,
                offset,
                len,
            } => {
                let payload = Payload::Bytes {
                    backing,
                    offset,
                    len,
                };
                match self.store.publish(id, generation, kind, payload) {
                    Ok(published) => self.push_ready(id, OK, kind, published),
                    Err(status) => self.push_ready(id, status, 0, 0),
                }
                OK
            }
            Location::File(path) => {
                self.request_file(id, kind, source_key, generation, path, jobs)
            }
        }
    }

    fn request_file(
        &mut self,
        id: AssetId,
        kind: u32,
        source_key: PathBuf,
        generation: u64,
        path: PathBuf,
        jobs: Option<JobTable>,
    ) -> Status {
        let job = Box::new(RequestJob {
            id,
            path,
            kind,
            source_key,
            generation,
            result: Mutex::new(None),
        });
        if let Some(jobs) = jobs {
            let mut boxed = job;
            let context = (&mut *boxed) as *mut RequestJob as *mut c_void;
            let task = LauncherBackgroundTask {
                struct_size: size_of::<LauncherBackgroundTask>() as u32,
                reserved: 0,
                run: asset_job_run,
                context,
            };
            let mut ticket = 0u64;
            // SAFETY: the task descriptor and the job context outlive the call; the launcher
            // keeps the context pointer until the completion is collected here or drained.
            let status = unsafe { jobs.submit(&task, &mut ticket) };
            match status {
                OK => {
                    self.in_flight
                        .insert(ticket, InFlightJob::Asset(boxed));
                    return OK;
                }
                QUEUE_FULL => return QUEUE_FULL,
                UNAVAILABLE => {
                    self.load_direct_asset(&boxed);
                    return OK;
                }
                other => return other,
            }
        }
        self.load_direct_asset(&job);
        OK
    }

    fn load_direct_asset(&mut self, job: &RequestJob) {
        let result = match std::fs::read(&job.path) {
            Ok(bytes) => match crate::store::validate_blob(job.kind, &job.path, &bytes) {
                Ok(()) => Ok(bytes),
                Err(status) => Err(status),
            },
            Err(err) => Err(crate::store::map_io_error(&err)),
        };
        match result {
            Ok(bytes) => {
                let payload = Payload::Owned(Arc::from(bytes.into_boxed_slice()));
                match self
                    .store
                    .publish(job.id, job.generation, job.kind, payload)
                {
                    Ok(generation) => self.push_ready(job.id, OK, job.kind, generation),
                    Err(status) => self.push_ready(job.id, status, 0, 0),
                }
            }
            Err(status) => self.push_ready(job.id, status, 0, 0),
        }
    }

    fn finish_asset_job(&mut self, job: RequestJob, result: LauncherBackgroundResult) {
        let stored = job
            .result
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let (mut status, bytes) = if result.status == OK {
            match stored {
                Some(Ok(bytes)) => (OK, Some(bytes)),
                Some(Err(status)) => (status, None),
                None => (ERROR, None),
            }
        } else {
            (result.status, None)
        };
        let mut generation = 0u64;
        if status == OK {
            if self.store.source_generation(&job.source_key) != Some(job.generation) {
                status = STALE;
            } else if let Some(bytes) = bytes {
                let payload = Payload::Owned(Arc::from(bytes.into_boxed_slice()));
                match self
                    .store
                    .publish(job.id, job.generation, job.kind, payload)
                {
                    Ok(published) => generation = published,
                    Err(published_status) => status = published_status,
                }
            } else {
                status = ERROR;
            }
        }
        self.push_ready(job.id, status, job.kind, generation);
    }

    fn finish_tool_job(&mut self, job: ToolJob, ticket: u64, status: Status) {
        self.tools_active = self.tools_active.saturating_sub(1);
        self.ready_tasks.push_back(AnchorAssetTaskResult {
            struct_size: size_of::<AnchorAssetTaskResult>() as u32,
            status,
            ticket,
            kind: job.kind,
            reserved: 0,
        });
    }

    fn drain_jobs(&mut self, jobs: Option<JobTable>) {
        let Some(jobs) = jobs else {
            return;
        };
        let mut buffer = [LauncherBackgroundResult::default(); 64];
        loop {
            // SAFETY: the jobs table is resolved for this engine thread call.
            let (status, count) = unsafe { jobs.poll(&mut buffer) };
            if status != OK || count == 0 {
                break;
            }
            for result in &buffer[..count as usize] {
                let Some(job) = self.in_flight.remove(&result.ticket) else {
                    continue;
                };
                match job {
                    InFlightJob::Asset(job) => self.finish_asset_job(*job, *result),
                    InFlightJob::Tool(job) => {
                        self.finish_tool_job(*job, result.ticket, result.status)
                    }
                }
            }
            if count < 64 {
                break;
            }
        }
    }

    fn execute_tool(task: &ToolTask) -> Status {
        let ok = match task {
            ToolTask::ImportModel { source, output } => {
                crate::tools::import_model(source, output).is_ok()
            }
            ToolTask::CookTexture { source, cook } => {
                crate::tools::cook_texture(source, *cook).is_ok()
            }
            ToolTask::BuildPak { source, output } => {
                crate::tools::build_pak(source, output).is_ok()
            }
        };
        if ok { OK } else { ERROR }
    }

    fn submit_tool(
        &mut self,
        job: Box<ToolJob>,
        jobs: Option<JobTable>,
        out_ticket: *mut u64,
    ) -> Status {
        if out_ticket.is_null() {
            return INVALID;
        }
        if self.tools_active >= MAX_TOOLS_ACTIVE {
            return QUEUE_FULL;
        }
        if let Some(jobs) = jobs {
            let mut boxed = job;
            let context = (&mut *boxed) as *mut ToolJob as *mut c_void;
            let task = LauncherBackgroundTask {
                struct_size: size_of::<LauncherBackgroundTask>() as u32,
                reserved: 0,
                run: tool_job_run,
                context,
            };
            let mut ticket = 0u64;
            // SAFETY: the tool descriptor and job context live until completion collection/drain.
            let status = unsafe { jobs.submit(&task, &mut ticket) };
            match status {
                OK => {
                    self.tools_active = self.tools_active.saturating_add(1);
                    self.in_flight.insert(ticket, InFlightJob::Tool(boxed));
                    // SAFETY: validated non-null above.
                    unsafe { *out_ticket = ticket };
                    return OK;
                }
                QUEUE_FULL => return QUEUE_FULL,
                UNAVAILABLE => {
                    let status = Self::execute_tool(&boxed.task);
                    let ticket = self.next_local_ticket | (1u64 << 63);
                    self.next_local_ticket = self.next_local_ticket.wrapping_add(1);
                    self.tools_active = self.tools_active.saturating_add(1);
                    self.finish_tool_job(*boxed, ticket, status);
                    // SAFETY: validated non-null above.
                    unsafe { *out_ticket = ticket };
                    return OK;
                }
                other => return other,
            }
        }
        let status = Self::execute_tool(&job.task);
        let ticket = self.next_local_ticket | (1u64 << 63);
        self.next_local_ticket = self.next_local_ticket.wrapping_add(1);
        self.tools_active = self.tools_active.saturating_add(1);
        self.finish_tool_job(*job, ticket, status);
        // SAFETY: validated non-null above.
        unsafe { *out_ticket = ticket };
        OK
    }

    fn poll_ready_output(
        &mut self,
        jobs: Option<JobTable>,
        out: *mut AnchorAssetReady,
        capacity: u32,
        out_count: *mut u32,
    ) -> Status {
        self.drain_jobs(jobs);
        let total = self.ready_assets.len();
        let written = total.min(capacity as usize);
        for index in 0..written {
            let Some(item) = self.ready_assets.pop_front() else {
                break;
            };
            // SAFETY: out_count/out were validated by the caller; written <= capacity.
            unsafe { *out.add(index) = item };
        }
        // SAFETY: non-null validated by the caller.
        unsafe { *out_count = written as u32 };
        if total > written { OVERFLOW } else { OK }
    }

    fn poll_task_output(
        &mut self,
        jobs: Option<JobTable>,
        out: *mut AnchorAssetTaskResult,
        capacity: u32,
        out_count: *mut u32,
    ) -> Status {
        self.drain_jobs(jobs);
        let total = self.ready_tasks.len();
        let written = total.min(capacity as usize);
        for index in 0..written {
            let Some(item) = self.ready_tasks.pop_front() else {
                break;
            };
            // SAFETY: out_count/out were validated by the caller; written <= capacity.
            unsafe { *out.add(index) = item };
        }
        // SAFETY: non-null validated by the caller.
        unsafe { *out_count = written as u32 };
        if total > written { OVERFLOW } else { OK }
    }

    fn scan_changes(
        &mut self,
        root: &Path,
        out: *mut AnchorAssetChange,
        capacity: u32,
        out_count: *mut u32,
    ) -> Status {
        let key = crate::absolute_path(root);
        let mut current: BTreeMap<String, ScanEntry> = BTreeMap::new();
        let mut stack = vec![key.clone()];
        while let Some(directory) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&directory) else {
                return INVALID;
            };
            let mut children = Vec::new();
            for entry in read {
                let Ok(entry) = entry else {
                    continue;
                };
                children.push(entry.path());
            }
            children.sort();
            for path in children {
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if !path.is_file() {
                    continue;
                }
                let Ok(metadata) = std::fs::metadata(&path) else {
                    continue;
                };
                let stamp_ns = metadata
                    .modified()
                    .ok()
                    .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_nanos() as u64)
                    .unwrap_or(0);
                let text = path.to_string_lossy().replace('\\', "/");
                current.insert(
                    text,
                    ScanEntry {
                        stamp_ns,
                        size: metadata.len(),
                        kind: scan_kind(&path),
                    },
                );
            }
        }

        let previous = self.scan_snapshots.get(&key);
        let mut changes = Vec::new();
        for (path, entry) in &current {
            match previous.and_then(|old| old.get(path)) {
                None => changes.push(PendingChange {
                    change: CHANGE_ADDED,
                    path: path.clone(),
                    stamp_ns: entry.stamp_ns,
                    kind: entry.kind,
                }),
                Some(old) if old.stamp_ns != entry.stamp_ns || old.size != entry.size => {
                    changes.push(PendingChange {
                        change: CHANGE_MODIFIED,
                        path: path.clone(),
                        stamp_ns: entry.stamp_ns,
                        kind: entry.kind,
                    });
                }
                Some(_) => {}
            }
        }
        if let Some(previous) = previous {
            for (path, old) in previous {
                if !current.contains_key(path) {
                    changes.push(PendingChange {
                        change: CHANGE_REMOVED,
                        path: path.clone(),
                        stamp_ns: old.stamp_ns,
                        kind: old.kind,
                    });
                }
            }
        }
        changes.sort_by(|left, right| left.path.cmp(&right.path));
        if changes.len() > capacity as usize {
            // SAFETY: out_count is non-null.
            unsafe { *out_count = changes.len() as u32 };
            return OVERFLOW;
        }
        let mut strings = Vec::with_capacity(changes.len());
        let mut lengths = Vec::with_capacity(changes.len());
        for change in &changes {
            let mut bytes = change.path.as_bytes().to_vec();
            lengths.push(bytes.len() as u64);
            bytes.push(0);
            strings.push(bytes);
        }
        self.last_scan_strings = strings;
        for (index, change) in changes.iter().enumerate() {
            let path = self
                .last_scan_strings
                .get(index)
                .map(|bytes| bytes.as_ptr().cast::<c_char>())
                .unwrap_or(std::ptr::null());
            let length = lengths.get(index).copied().unwrap_or(0);
            // SAFETY: the caller provided out with at least `changes.len()` slots.
            unsafe {
                *out.add(index) = AnchorAssetChange {
                    struct_size: size_of::<AnchorAssetChange>() as u32,
                    change: change.change,
                    path,
                    path_len: length,
                    stamp_ns: change.stamp_ns,
                    kind: change.kind,
                    reserved: 0,
                };
            }
        }
        self.scan_snapshots.insert(key, current);
        // SAFETY: out_count is non-null.
        unsafe { *out_count = changes.len() as u32 };
        OK
    }
}

unsafe extern "C" fn asset_job_run(
    context: *mut c_void,
    cancelled: LauncherCancelledFn,
    token: *const c_void,
) -> Status {
    if context.is_null() {
        return INVALID;
    }
    // SAFETY: the backend owns this Box<RequestJob> until completion collection.
    let job = unsafe { &*context.cast::<RequestJob>() };
    let is_cancelled = || unsafe { cancelled(token) } != 0;
    let result = if is_cancelled() {
        Err(CANCELLED)
    } else {
        match std::fs::read(&job.path) {
            Ok(bytes) => match crate::store::validate_blob(job.kind, &job.path, &bytes) {
                Ok(()) => Ok(bytes),
                Err(status) => Err(status),
            },
            Err(err) => Err(crate::store::map_io_error(&err)),
        }
    };
    let result = if is_cancelled() { Err(CANCELLED) } else { result };
    let status = result.as_ref().map(|_| OK).unwrap_or_else(|status| *status);
    let Ok(mut slot) = job.result.lock() else {
        return ERROR;
    };
    *slot = Some(result);
    status
}

unsafe extern "C" fn tool_job_run(
    context: *mut c_void,
    cancelled: LauncherCancelledFn,
    token: *const c_void,
) -> Status {
    if context.is_null() {
        return INVALID;
    }
    // SAFETY: the backend owns this Box<ToolJob> until completion collection.
    let job = unsafe { &*context.cast::<ToolJob>() };
    if unsafe { cancelled(token) } != 0 {
        return CANCELLED;
    }
    let status = AssetBackend::execute_tool(&job.task);
    if status == OK && unsafe { cancelled(token) } != 0 {
        CANCELLED
    } else {
        status
    }
}

fn scan_kind(path: &Path) -> u32 {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    if name.ends_with(".mat.ron") {
        KIND_MATERIAL
    } else if name.ends_with(".import.ron") {
        KIND_TEXTURE
    } else {
        match extension.to_ascii_lowercase().as_str() {
            "ron" => KIND_SCENE,
            "prefab" => KIND_PREFAB,
            "mesh" => KIND_MESH,
            "ktx2" | "png" | "jpg" | "jpeg" | "tga" | "hdr" | "exr" => KIND_TEXTURE,
            _ => KIND_UNKNOWN,
        }
    }
}

fn guard(run: impl FnOnce() -> Status) -> Status {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(status) => status,
        Err(_) => ERROR,
    }
}

unsafe fn root_from<'a>(state: *mut c_void) -> Result<&'a mut AssetServiceRoot, Status> {
    if state.is_null() {
        return Err(INVALID);
    }
    // SAFETY: state is the provider root (first field of PluginState) or a standalone root.
    Ok(unsafe { &mut *state.cast::<AssetServiceRoot>() })
}

unsafe fn backend_from<'a>(root: &mut AssetServiceRoot) -> Result<&'a mut AssetBackend, Status> {
    if root.backend.is_null() {
        return Err(UNAVAILABLE);
    }
    // SAFETY: the root owns this heap backend for the session; only the engine thread calls it.
    Ok(unsafe { &mut *root.backend })
}

unsafe fn resolve_jobs(root: &mut AssetServiceRoot) -> Result<Option<JobTable>, Status> {
    if root.resolver.is_null() || root.scope.is_null() {
        return Ok(None);
    }
    if root.jobs_binding == u32::MAX {
        return Ok(None);
    }
    // SAFETY: resolver and scope are borrowed for the whole session.
    let resolver = unsafe { &*root.resolver };
    if resolver.abi.struct_size < size_of::<LauncherAbi>() as u32
        || resolver.abi.version != VERSION
    {
        return Err(INVALID);
    }
    if root.jobs_binding == 0 {
        let mut binding = 0u32;
        // SAFETY: called on the engine thread during a frame; binding is writable.
        let status = unsafe {
            (resolver.find)(
                root.scope,
                LauncherString::from_bytes(b"launcher.jobs"),
                &mut binding,
            )
        };
        match status {
            OK if binding != 0 => root.jobs_binding = binding,
            OK => return Err(INVALID),
            UNAVAILABLE => {
                root.jobs_binding = u32::MAX;
                return Ok(None);
            }
            other => return Err(other),
        }
    }
    let mut service = LauncherService {
        ops: std::ptr::null(),
        state: std::ptr::null_mut(),
        scope: std::ptr::null_mut(),
    };
    // SAFETY: binding was returned for this scope; service is writable.
    let status = unsafe { (resolver.resolve)(root.scope, root.jobs_binding, &mut service) };
    if status == UNAVAILABLE {
        return Ok(None);
    }
    if status != OK || service.ops.is_null() {
        return Err(if status == OK { INVALID } else { status });
    }
    // SAFETY: every launcher.jobs table begins with LauncherAbi and has LauncherJobs layout.
    let abi = unsafe { &*service.ops.cast::<LauncherAbi>() };
    if abi.struct_size < size_of::<LauncherJobs>() as u32 || abi.version != VERSION {
        return Err(INVALID);
    }
    Ok(Some(JobTable {
        ops: service.ops.cast::<LauncherJobs>(),
        state: service.state,
    }))
}

unsafe extern "C" fn asset_mount(
    state: *mut c_void,
    source: LauncherString,
    out_mount: *mut AnchorAssetMount,
) -> Status {
    guard(|| {
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let path = match unsafe { source.path() } {
            Ok(path) => path,
            Err(()) => return INVALID,
        };
        if !out_mount.is_null() {
            // SAFETY: out_mount is caller-writable; check its declared layout first.
            let mount = unsafe { &mut *out_mount };
            if mount.struct_size < size_of::<AnchorAssetMount>() as u32 {
                return INVALID;
            }
        }
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        match backend.store.mount(&path) {
            Ok(mut mount) => {
                if !out_mount.is_null() {
                    mount.struct_size = size_of::<AnchorAssetMount>() as u32;
                    // SAFETY: validated non-null writable out pointer above.
                    unsafe { *out_mount = mount };
                }
                OK
            }
            Err(_) => ERROR,
        }
    })
}

unsafe extern "C" fn asset_request_batch(
    state: *mut c_void,
    requests: *const AnchorAssetRequest,
    count: u32,
    out_accepted: *mut u32,
) -> Status {
    guard(|| {
        if out_accepted.is_null() || (count != 0 && requests.is_null()) {
            return INVALID;
        }
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let jobs = match unsafe { resolve_jobs(root) } {
            Ok(jobs) => jobs,
            Err(status) => return status,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        let mut accepted = 0u32;
        for index in 0..count as usize {
            // SAFETY: caller borrowed count request descriptors; index < count.
            let request = unsafe { &*requests.add(index) };
            if request.struct_size < size_of::<AnchorAssetRequest>() as u32 {
                // SAFETY: out_accepted is non-null.
                unsafe { *out_accepted = accepted };
                return INVALID;
            }
            let status = backend.request_one(AssetId(request.id.bytes), jobs);
            if status != OK {
                // SAFETY: out_accepted is non-null.
                unsafe { *out_accepted = accepted };
                return status;
            }
            accepted = accepted.saturating_add(1);
        }
        // SAFETY: out_accepted is non-null.
        unsafe { *out_accepted = accepted };
        OK
    })
}

unsafe extern "C" fn asset_poll_ready(
    state: *mut c_void,
    out: *mut AnchorAssetReady,
    capacity: u32,
    out_count: *mut u32,
) -> Status {
    guard(|| {
        if out_count.is_null() || (capacity != 0 && out.is_null()) {
            return INVALID;
        }
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let jobs = match unsafe { resolve_jobs(root) } {
            Ok(jobs) => jobs,
            Err(status) => return status,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        backend.poll_ready_output(jobs, out, capacity, out_count)
    })
}

unsafe extern "C" fn asset_acquire_blob(
    state: *mut c_void,
    id: *const AnchorAssetId,
    generation: u64,
    out_view: *mut AnchorAssetView,
) -> Status {
    guard(|| {
        if id.is_null() || out_view.is_null() {
            return INVALID;
        }
        // SAFETY: id and out_view are caller-borrowed for this call.
        let id = unsafe { &*id };
        let out = unsafe { &mut *out_view };
        if out.struct_size < size_of::<AnchorAssetView>() as u32 {
            return INVALID;
        }
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        match backend.store.acquire(AssetId(id.bytes), generation) {
            Ok(acquired) => {
                *out = AnchorAssetView {
                    struct_size: size_of::<AnchorAssetView>() as u32,
                    kind: acquired.kind,
                    id: *id,
                    generation: acquired.generation,
                    lease: acquired.lease,
                    data: acquired.ptr,
                    len: acquired.len as u64,
                    reserved: 0,
                };
                OK
            }
            Err(status) => status,
        }
    })
}

unsafe extern "C" fn asset_release_blob(state: *mut c_void, lease: u64) -> Status {
    guard(|| {
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        match backend.store.release(lease) {
            Ok(()) => OK,
            Err(status) => status,
        }
    })
}

unsafe extern "C" fn asset_unmount(
    state: *mut c_void,
    source: LauncherString,
) -> Status {
    guard(|| {
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let path = match unsafe { source.path() } {
            Ok(path) => path,
            Err(()) => return INVALID,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        match backend.store.unmount(&path) {
            Ok(()) => OK,
            Err(_) => ERROR,
        }
    })
}

pub static ANCHOR_ASSET_VTABLE: AnchorAsset = AnchorAsset {
    struct_size: size_of::<AnchorAsset>() as u32,
    version: VERSION,
    mount: asset_mount,
    request_batch: asset_request_batch,
    poll_ready: asset_poll_ready,
    acquire_blob: asset_acquire_blob,
    release_blob: asset_release_blob,
    unmount: asset_unmount,
};

unsafe extern "C" fn tools_scan_changes(
    state: *mut c_void,
    root: LauncherString,
    out: *mut AnchorAssetChange,
    capacity: u32,
    out_count: *mut u32,
) -> Status {
    guard(|| {
        if out_count.is_null() || (capacity != 0 && out.is_null()) {
            return INVALID;
        }
        let path = match unsafe { root.path() } {
            Ok(path) => path,
            Err(()) => return INVALID,
        };
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        backend.scan_changes(&path, out, capacity, out_count)
    })
}

fn submit_tool_op(
    state: *mut c_void,
    job: Box<ToolJob>,
    out_ticket: *mut u64,
) -> Status {
    guard(|| {
        if out_ticket.is_null() {
            return INVALID;
        }
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let jobs = match unsafe { resolve_jobs(root) } {
            Ok(jobs) => jobs,
            Err(status) => return status,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        backend.submit_tool(job, jobs, out_ticket)
    })
}

unsafe extern "C" fn tools_import_model(
    state: *mut c_void,
    source: LauncherString,
    output: LauncherString,
    out_ticket: *mut u64,
) -> Status {
    let source = match unsafe { source.path() } {
        Ok(path) => path,
        Err(()) => return INVALID,
    };
    let output = match unsafe { output.path() } {
        Ok(path) => path,
        Err(()) => return INVALID,
    };
    submit_tool_op(
        state,
        Box::new(ToolJob {
            kind: TASK_IMPORT_MODEL,
            task: ToolTask::ImportModel { source, output },
        }),
        out_ticket,
    )
}

unsafe extern "C" fn tools_cook_texture(
    state: *mut c_void,
    source: LauncherString,
    cook: u32,
    out_ticket: *mut u64,
) -> Status {
    let source = match unsafe { source.path() } {
        Ok(path) => path,
        Err(()) => return INVALID,
    };
    submit_tool_op(
        state,
        Box::new(ToolJob {
            kind: TASK_COOK_TEXTURE,
            task: ToolTask::CookTexture { source, cook },
        }),
        out_ticket,
    )
}

unsafe extern "C" fn tools_build_pak(
    state: *mut c_void,
    source: LauncherString,
    output: LauncherString,
    out_ticket: *mut u64,
) -> Status {
    let source = match unsafe { source.path() } {
        Ok(path) => path,
        Err(()) => return INVALID,
    };
    let output = match unsafe { output.path() } {
        Ok(path) => path,
        Err(()) => return INVALID,
    };
    submit_tool_op(
        state,
        Box::new(ToolJob {
            kind: TASK_BUILD_PAK,
            task: ToolTask::BuildPak { source, output },
        }),
        out_ticket,
    )
}

unsafe extern "C" fn tools_poll_task(
    state: *mut c_void,
    out: *mut AnchorAssetTaskResult,
    capacity: u32,
    out_count: *mut u32,
) -> Status {
    guard(|| {
        if out_count.is_null() || (capacity != 0 && out.is_null()) {
            return INVALID;
        }
        let root = match unsafe { root_from(state) } {
            Ok(root) => root,
            Err(status) => return status,
        };
        let jobs = match unsafe { resolve_jobs(root) } {
            Ok(jobs) => jobs,
            Err(status) => return status,
        };
        let backend = match unsafe { backend_from(root) } {
            Ok(backend) => backend,
            Err(status) => return status,
        };
        backend.poll_task_output(jobs, out, capacity, out_count)
    })
}

pub static ANCHOR_ASSET_TOOLS_VTABLE: AnchorAssetTools = AnchorAssetTools {
    struct_size: size_of::<AnchorAssetTools>() as u32,
    version: VERSION,
    scan_changes: tools_scan_changes,
    import_model: tools_import_model,
    cook_texture: tools_cook_texture,
    build_pak: tools_build_pak,
    poll_task: tools_poll_task,
};

/// Rust facade over the `anchor.asset/v1` vtable, used by `runtime` and tests.
pub struct AssetService {
    ops: *const AnchorAsset,
    state: *mut c_void,
    owned_root: Option<*mut AssetServiceRoot>,
}

impl AssetService {
    /// Opens a scoped service from a resolved launcher provider. The caller keeps the provider
    /// loaded for the whole service lifetime.
    pub unsafe fn open_service(ops: *const c_void, state: *mut c_void) -> Result<Self, Status> {
        if ops.is_null() || state.is_null() {
            return Err(INVALID);
        }
        // SAFETY: ops points to an immutable provider table for the session.
        let table = unsafe { &*ops.cast::<AnchorAsset>() };
        if table.struct_size < size_of::<AnchorAsset>() as u32 || table.version != VERSION {
            return Err(INVALID);
        }
        Ok(Self {
            ops: ops.cast::<AnchorAsset>(),
            state,
            owned_root: None,
        })
    }

    /// Builds an in-process provider with the same layout and direct-load fallback as the plugin.
    pub fn open_in_process() -> Self {
        let backend = Box::into_raw(Box::new(AssetBackend::default()));
        let root = Box::into_raw(Box::new(AssetServiceRoot {
            backend,
            resolver: std::ptr::null(),
            scope: std::ptr::null_mut(),
            jobs_binding: 0,
            reserved: 0,
        }));
        Self {
            ops: std::ptr::from_ref(&ANCHOR_ASSET_VTABLE),
            state: root.cast::<c_void>(),
            owned_root: Some(root),
        }
    }

    fn table(&self) -> &AnchorAsset {
        // SAFETY: the provider table is immutable and live while this facade is used.
        unsafe { &*self.ops }
    }

    pub fn mount(&self, path: &Path) -> Result<AnchorAssetMount, Status> {
        let text = path.to_string_lossy();
        let source = LauncherString::from_bytes(text.as_bytes());
        let mut out = AnchorAssetMount::default();
        // SAFETY: state is live and source/out are borrowed for the call.
        let status = unsafe { (self.table().mount)(self.state, source, &mut out) };
        if status == OK { Ok(out) } else { Err(status) }
    }

    pub fn request_one(&self, id: AssetId) -> Status {
        let request = AnchorAssetRequest {
            struct_size: size_of::<AnchorAssetRequest>() as u32,
            reserved: 0,
            id: AnchorAssetId { bytes: id.0 },
        };
        let mut accepted = 0u32;
        // SAFETY: request is a live descriptor for the call and accepted is writable.
        let status = unsafe {
            (self.table().request_batch)(self.state, &request, 1, &mut accepted)
        };
        if status != OK {
            return status;
        }
        if accepted == 1 { OK } else { ERROR }
    }

    pub fn request_batch(&self, ids: &[AssetId]) -> Result<u32, (Status, u32)> {
        let requests: Vec<AnchorAssetRequest> = ids
            .iter()
            .map(|id| AnchorAssetRequest {
                struct_size: size_of::<AnchorAssetRequest>() as u32,
                reserved: 0,
                id: AnchorAssetId { bytes: id.0 },
            })
            .collect();
        let mut accepted = 0u32;
        // SAFETY: requests is a live array for the call and accepted is writable.
        let status = unsafe {
            (self.table().request_batch)(
                self.state,
                requests.as_ptr(),
                requests.len() as u32,
                &mut accepted,
            )
        };
        if status == OK {
            Ok(accepted)
        } else {
            Err((status, accepted))
        }
    }

    /// Drains ready completions into a caller-owned slice. Returns `(status, written)`.
    pub fn poll_ready(&self, out: &mut [AnchorAssetReady]) -> (Status, u32) {
        let mut count = 0u32;
        // SAFETY: out is writable for out.len() entries and count is writable.
        let status = unsafe {
            (self.table().poll_ready)(
                self.state,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut count,
            )
        };
        (status, count)
    }

    /// Acquires a generation without tying the lease to a Rust borrow, for consumers that hold
    /// borrowed bytes across an FFI call and release them on the completion barrier.
    pub fn acquire_raw(
        &self,
        id: AssetId,
        generation: u64,
    ) -> Result<(u64, *const u8, usize), Status> {
        let raw = AnchorAssetId { bytes: id.0 };
        let mut view = AnchorAssetView::default();
        // SAFETY: id and view are borrowed for the call.
        let status = unsafe {
            (self.table().acquire_blob)(self.state, &raw, generation, &mut view)
        };
        if status != OK {
            return Err(status);
        }
        Ok((view.lease, view.data, view.len as usize))
    }

    pub fn release_raw(&self, lease: u64) -> Result<(), Status> {
        // SAFETY: lease was returned by acquire_raw on this live service.
        let status = unsafe { (self.table().release_blob)(self.state, lease) };
        if status == OK { Ok(()) } else { Err(status) }
    }

    pub fn acquire(&self, id: AssetId, generation: u64) -> Result<BlobLease<'_>, Status> {
        let raw = AnchorAssetId { bytes: id.0 };
        let mut view = AnchorAssetView::default();
        // SAFETY: id and view are borrowed for the call.
        let status = unsafe {
            (self.table().acquire_blob)(self.state, &raw, generation, &mut view)
        };
        if status != OK {
            return Err(status);
        }
        Ok(BlobLease {
            service: self,
            id,
            kind: view.kind,
            generation: view.generation,
            lease: view.lease,
            data: view.data,
            len: view.len as usize,
        })
    }

    pub fn unmount(&self, path: &Path) -> Result<(), Status> {
        let text = path.to_string_lossy();
        let source = LauncherString::from_bytes(text.as_bytes());
        // SAFETY: state is live and source is borrowed for the call.
        let status = unsafe { (self.table().unmount)(self.state, source) };
        if status == OK { Ok(()) } else { Err(status) }
    }
}

impl Drop for AssetService {
    fn drop(&mut self) {
        let Some(root) = self.owned_root.take() else {
            return;
        };
        // SAFETY: owned_root implies this facade allocated the root and backend in process.
        unsafe {
            let root_ref = &mut *root;
            if !root_ref.backend.is_null() {
                drop(Box::from_raw(root_ref.backend));
                root_ref.backend = std::ptr::null_mut();
            }
            drop(Box::from_raw(root));
        }
    }
}

pub struct BlobLease<'a> {
    service: &'a AssetService,
    pub id: AssetId,
    pub kind: u32,
    pub generation: u64,
    lease: u64,
    data: *const u8,
    len: usize,
}

impl BlobLease<'_> {
    pub fn as_slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            // SAFETY: the service keeps the generation alive until release in Drop.
            unsafe { std::slice::from_raw_parts(self.data, self.len) }
        }
    }
}

impl Drop for BlobLease<'_> {
    fn drop(&mut self) {
        // SAFETY: state/lease are live; release is idempotent here because Lease is dropped once.
        let _ = unsafe { (self.service.table().release_blob)(self.service.state, self.lease) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SUBMITTED: AtomicU32 = AtomicU32::new(0);
    static LIMIT: AtomicU32 = AtomicU32::new(1);
    static SCOPE: AtomicU32 = AtomicU32::new(1);

    unsafe extern "C" fn fake_run_chunks() {}
    unsafe extern "C" fn fake_submit(
        _state: *mut c_void,
        _task: *const LauncherBackgroundTask,
        out_ticket: *mut u64,
    ) -> Status {
        if SUBMITTED.fetch_add(1, Ordering::SeqCst) >= LIMIT.load(Ordering::SeqCst) {
            SUBMITTED.fetch_sub(1, Ordering::SeqCst);
            return QUEUE_FULL;
        }
        // SAFETY: writable out pointer per the jobs contract.
        unsafe { *out_ticket = 99 };
        OK
    }
    unsafe extern "C" fn fake_poll(
        _state: *mut c_void,
        _out: *mut LauncherBackgroundResult,
        _capacity: u32,
        out_count: *mut u32,
    ) -> Status {
        // SAFETY: writable out_count per the jobs contract.
        unsafe { *out_count = 0 };
        OK
    }
    static FAKE_JOBS: LauncherJobs = LauncherJobs {
        abi: LauncherAbi {
            struct_size: size_of::<LauncherJobs>() as u32,
            version: VERSION,
        },
        run_chunks: fake_run_chunks,
        try_submit_background: fake_submit,
        poll_background: fake_poll,
    };
    unsafe extern "C" fn fake_find(
        _scope: *mut c_void,
        role: LauncherString,
        out: *mut u32,
    ) -> Status {
        // SAFETY: role string is borrowed from the resolver caller.
        let bytes = unsafe { role.as_bytes() }.unwrap_or(&[]);
        if bytes == b"launcher.jobs" {
            // SAFETY: writable out parameter.
            unsafe { *out = 1 };
            OK
        } else {
            UNAVAILABLE
        }
    }
    unsafe extern "C" fn fake_resolve(
        _scope: *mut c_void,
        binding: u32,
        out: *mut LauncherService,
    ) -> Status {
        if binding != 1 {
            return UNAVAILABLE;
        }
        // SAFETY: writable service out parameter.
        unsafe {
            *out = LauncherService {
                ops: std::ptr::from_ref(&FAKE_JOBS).cast(),
                state: std::ptr::from_ref(&SCOPE).cast_mut().cast(),
                scope: std::ptr::from_ref(&SCOPE).cast_mut().cast(),
            };
        }
        OK
    }
    static FAKE_RESOLVER: LauncherResolver = LauncherResolver {
        abi: LauncherAbi {
            struct_size: size_of::<LauncherResolver>() as u32,
            version: VERSION,
        },
        find: fake_find,
        resolve: fake_resolve,
    };

    #[test]
    fn tools_scan_build_pak_and_poll_task_use_the_shared_index() {
        let dir = std::env::temp_dir().join(format!(
            "anchor-asset-tools-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let material = dir.join("white.mat.ron");
        std::fs::write(
            &material,
            r#"(guid: "66666666-6666-4666-8666-666666666666", color: (1.0, 1.0, 1.0, 1.0))"#,
        )
        .unwrap();
        let service = AssetService::open_in_process();
        let state = service.state;
        let source = path_string(&dir);
        let source_string = LauncherString::from_bytes(source.as_bytes());

        let mut changes = [AnchorAssetChange::default(); 8];
        let mut count = 0u32;
        let status = unsafe {
            (ANCHOR_ASSET_TOOLS_VTABLE.scan_changes)(
                state,
                source_string,
                changes.as_mut_ptr(),
                changes.len() as u32,
                &mut count,
            )
        };
        assert_eq!(status, OK);
        assert_eq!(count, 1);
        assert_eq!(changes[0].change, CHANGE_ADDED);
        let status = unsafe {
            (ANCHOR_ASSET_TOOLS_VTABLE.scan_changes)(
                state,
                LauncherString::from_bytes(source.as_bytes()),
                changes.as_mut_ptr(),
                changes.len() as u32,
                &mut count,
            )
        };
        assert_eq!(status, OK);
        assert_eq!(count, 0);

        let pak_path = dir.join("out.pak");
        let pak_string = path_string(&pak_path);
        let mut ticket = 0u64;
        let status = unsafe {
            (ANCHOR_ASSET_TOOLS_VTABLE.build_pak)(
                state,
                LauncherString::from_bytes(source.as_bytes()),
                LauncherString::from_bytes(pak_string.as_bytes()),
                &mut ticket,
            )
        };
        assert_eq!(status, OK);
        let mut tasks = [AnchorAssetTaskResult::default(); 4];
        let mut task_count = 0u32;
        let status = unsafe {
            (ANCHOR_ASSET_TOOLS_VTABLE.poll_task)(
                state,
                tasks.as_mut_ptr(),
                tasks.len() as u32,
                &mut task_count,
            )
        };
        assert_eq!(status, OK);
        assert_eq!(task_count, 1);
        assert_eq!(tasks[0].ticket, ticket);
        assert_eq!(tasks[0].kind, TASK_BUILD_PAK);
        assert_eq!(tasks[0].status, OK);

        let id = scene::AssetId::parse("66666666-6666-4666-8666-666666666666").unwrap();
        let mount = service.mount(&pak_path).unwrap();
        assert_eq!(mount.kind, MOUNT_PAK);
        assert_eq!(mount.entries, 1);
        service.request_batch(&[id]).unwrap();
        let mut ready = [AnchorAssetReady::default(); 1];
        let (_, ready_count) = service.poll_ready(&mut ready);
        assert_eq!(ready_count, 1);
        assert_eq!(ready[0].status, OK);
        let lease = service.acquire(id, ready[0].generation).unwrap();
        assert_eq!(lease.kind, KIND_MATERIAL);
        assert!(std::str::from_utf8(lease.as_slice()).unwrap().contains("66666666"));
        drop(lease);
        drop(service);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn path_string(path: &Path) -> String {
        path.to_string_lossy().to_string()
    }

    #[test]
    fn queue_full_leaves_the_request_with_the_caller_without_blocking() {
        let id = scene::AssetId::parse("55555555-5555-4555-8555-555555555555").unwrap();
        let dir = std::env::temp_dir().join(format!(
            "anchor-asset-queue-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("value.mat.ron"),
            r#"(guid: "55555555-5555-4555-8555-555555555555", color: (1.0, 1.0, 1.0, 1.0))"#,
        )
        .unwrap();
        SUBMITTED.store(0, Ordering::SeqCst);
        LIMIT.store(1, Ordering::SeqCst);
        let backend = Box::into_raw(Box::new(AssetBackend::default()));
        let root_state = Box::into_raw(Box::new(AssetServiceRoot {
            backend,
            resolver: &FAKE_RESOLVER,
            scope: std::ptr::from_ref(&SCOPE).cast_mut().cast(),
            jobs_binding: 0,
            reserved: 0,
        }));
        let service = AssetService {
            ops: std::ptr::from_ref(&ANCHOR_ASSET_VTABLE),
            state: root_state.cast(),
            owned_root: Some(root_state),
        };
        assert!(service.mount(&dir).is_ok());
        assert_eq!(service.request_one(id), OK);
        assert_eq!(service.request_one(id), QUEUE_FULL);
        let mut ready = [AnchorAssetReady::default(); 4];
        let (_, count) = service.poll_ready(&mut ready);
        assert_eq!(count, 0);
        assert_eq!(SUBMITTED.load(Ordering::SeqCst), 1);
        drop(service);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
