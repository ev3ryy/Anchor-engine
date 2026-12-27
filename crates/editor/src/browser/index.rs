use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use scene::AssetId;

use crate::browser::{
    AssetKind, Catalog, Entry, FileStamp, Roots, WakeSlot, catalog_of, hidden_file, relative,
    skipped, wake,
};

struct CachedId {
    stamp: FileStamp,
    id: Option<AssetId>,
}

#[derive(Default)]
pub(crate) struct IndexSnapshot {
    pub entries: Vec<Entry>,
    pub dirs: Vec<String>,
    pub catalog: Catalog,
}

pub(crate) struct IndexReady {
    pub roots: Option<Roots>,
    pub snapshot: IndexSnapshot,
}

enum Command {
    SetRoots {
        roots: Option<Roots>,
        generation: u64,
        force: bool,
    },
    Refresh {
        generation: u64,
        force: bool,
    },
    Dirty {
        generation: u64,
        paths: Vec<PathBuf>,
    },
}

#[derive(Clone)]
pub(crate) struct IndexHandle {
    tx: Sender<Command>,
    generation: Arc<AtomicU64>,
}

impl IndexHandle {
    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn set_roots(&self, roots: Option<Roots>) {
        let generation = self.next_generation();
        let _ = self.tx.send(Command::SetRoots {
            roots,
            generation,
            force: true,
        });
    }

    pub(crate) fn refresh(&self, force: bool) {
        let generation = self.next_generation();
        let _ = self.tx.send(Command::Refresh { generation, force });
    }

    pub(crate) fn dirty(&self, paths: Vec<PathBuf>) {
        let generation = self.next_generation();
        let _ = self.tx.send(Command::Dirty { generation, paths });
    }
}

pub(crate) struct IndexService {
    pub(crate) handle: IndexHandle,
    ready: Receiver<IndexReady>,
}

impl IndexService {
    pub(crate) fn new(wake_slot: WakeSlot) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let handle = IndexHandle {
            tx: command_tx,
            generation: Arc::clone(&generation),
        };
        let worker_generation = Arc::clone(&generation);
        let spawned = std::thread::Builder::new()
            .name("asset-index".to_string())
            .spawn(move || {
                index_loop(
                    command_rx,
                    ready_tx,
                    worker_generation,
                    wake_slot,
                );
            });
        if let Err(err) = spawned {
            eprintln!("asset browser: failed to start the index worker: {err}");
        }
        Self {
            handle,
            ready: ready_rx,
        }
    }

    pub(crate) fn poll(&self) -> Option<IndexReady> {
        let mut latest = None;
        while let Ok(ready) = self.ready.try_recv() {
            latest = Some(ready);
        }
        latest
    }
}

fn index_loop(
    commands: Receiver<Command>,
    ready: Sender<IndexReady>,
    generation: Arc<AtomicU64>,
    wake_slot: WakeSlot,
) {
    let mut roots: Option<Roots> = None;
    let mut cache: HashMap<PathBuf, CachedId> = HashMap::new();
    loop {
        let Ok(mut command) = commands.recv() else {
            break;
        };
        let mut scan = false;
        let mut force = false;
        let mut invalid: Vec<PathBuf> = Vec::new();
        loop {
            match command {
                Command::SetRoots {
                    roots: next,
                    generation: requested,
                    force: requested_force,
                } => {
                    if requested == generation.load(Ordering::SeqCst) {
                        roots = next;
                        scan = true;
                        force |= requested_force;
                    }
                }
                Command::Refresh {
                    generation: requested,
                    force: requested_force,
                } => {
                    if requested == generation.load(Ordering::SeqCst) {
                        scan = true;
                        force |= requested_force;
                    }
                }
                Command::Dirty {
                    generation: requested,
                    paths,
                } => {
                    if requested == generation.load(Ordering::SeqCst) {
                        scan = true;
                        if paths.is_empty() {
                            force = true;
                        } else {
                            invalid.extend(paths);
                        }
                    }
                }
            }
            match commands.try_recv() {
                Ok(next) => command = next,
                Err(_) => break,
            }
        }
        if !scan {
            continue;
        }
        for path in invalid {
            cache.remove(&path);
        }
        let current = generation.load(Ordering::SeqCst);
        let Some(target) = roots.clone() else {
            let _ = ready.send(IndexReady {
                roots: None,
                snapshot: IndexSnapshot::default(),
            });
            wake(&wake_slot);
            continue;
        };
        if let Some(snapshot) = scan_index(
            &target,
            &mut cache,
            force,
            &generation,
            current,
        ) {
            let _ = ready.send(IndexReady {
                roots: Some(target),
                snapshot,
            });
            wake(&wake_slot);
        }
    }
}

fn scan_index(
    roots: &Roots,
    cache: &mut HashMap<PathBuf, CachedId>,
    force: bool,
    generation: &AtomicU64,
    current: u64,
) -> Option<IndexSnapshot> {
    let mut entries = Vec::new();
    let mut dirs = Vec::new();
    let old_cache = std::mem::take(cache);
    let mut next_cache = HashMap::new();
    for root in scan_roots(roots) {
        if !walk(
            &root,
            &roots.project,
            &mut entries,
            &mut dirs,
            &old_cache,
            &mut next_cache,
            force,
            generation,
            current,
        ) {
            *cache = old_cache;
            return None;
        }
    }
    entries.sort_by(|a, b| a.rel.cmp(&b.rel));
    entries.dedup_by(|a, b| a.path == b.path);
    dirs.sort();
    dirs.dedup();
    let catalog = catalog_of(&entries);
    *cache = next_cache;
    Some(IndexSnapshot {
        entries,
        dirs,
        catalog,
    })
}

fn scan_roots(roots: &Roots) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for candidate in [&roots.project, &roots.assets, &roots.scripts] {
        if candidate.as_os_str().is_empty() {
            continue;
        }
        if out
            .iter()
            .any(|existing| candidate == existing || candidate.starts_with(existing))
        {
            continue;
        }
        out.retain(|existing| !existing.starts_with(candidate));
        out.push(candidate.clone());
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn walk(
    directory: &Path,
    project: &Path,
    entries: &mut Vec<Entry>,
    dirs: &mut Vec<String>,
    old_cache: &HashMap<PathBuf, CachedId>,
    next_cache: &mut HashMap<PathBuf, CachedId>,
    force: bool,
    generation: &AtomicU64,
    current: u64,
) -> bool {
    if generation.load(Ordering::Relaxed) != current {
        return false;
    }
    let Ok(listing) = std::fs::read_dir(directory) else {
        return true;
    };
    let rel = relative(directory, project);
    if !rel.is_empty() {
        dirs.push(rel);
    }
    let mut children: Vec<PathBuf> = listing.flatten().map(|item| item.path()).collect();
    children.sort();
    for path in children {
        if generation.load(Ordering::Relaxed) != current {
            return false;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if meta.is_dir() {
            if skipped(&name) {
                continue;
            }
            if !walk(
                &path,
                project,
                entries,
                dirs,
                old_cache,
                next_cache,
                force,
                generation,
                current,
            ) {
                return false;
            }
            continue;
        }
        if !meta.is_file() || hidden_file(&name) {
            continue;
        }
        let Some(kind) = AssetKind::from_path(&path) else {
            continue;
        };
        let stamp = FileStamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        };
        let id = match old_cache.get(&path) {
            Some(cached) if !force && cached.stamp == stamp => cached.id,
            _ => asset_id(&path, kind),
        };
        next_cache.insert(
            path.clone(),
            CachedId {
                stamp,
                id,
            },
        );
        entries.push(Entry {
            rel: relative(&path, project),
            path,
            kind,
            id,
            stamp,
        });
    }
    true
}

fn asset_id(path: &Path, kind: AssetKind) -> Option<AssetId> {
    match kind {
        AssetKind::Mesh | AssetKind::Model => path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(AssetId::parse),
        AssetKind::Material => asset::load_material(path)
            .ok()
            .and_then(|document| AssetId::parse(&document.guid)),
        AssetKind::Scene => std::fs::read_to_string(path)
            .ok()
            .and_then(|text| asset::parse_document(&text).ok())
            .and_then(|document| AssetId::parse(&document.guid)),
        AssetKind::Texture | AssetKind::Hdri => crate::browser::preview::texture_asset(path),
        AssetKind::Script => None,
    }
}

#[cfg(test)]
pub(crate) fn scan_for_test(roots: &Roots) -> IndexSnapshot {
    let mut cache = HashMap::new();
    let generation = AtomicU64::new(1);
    scan_index(roots, &mut cache, true, &generation, 1).expect("test scan completes")
}

#[cfg(test)]
mod tests {
    use super::IndexService;
    use crate::browser::{AssetKind, Roots};
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    #[test]
    fn the_service_scans_roots_on_its_worker() {
        let root = std::env::temp_dir().join(format!("engine-index-async-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        std::fs::write(
            root.join("assets/tile.png.import.ron"),
            format!(
                "(guid: \"{}\", usage: Color, max_extent: 2048)",
                "66666666-6666-4666-8666-666666666666"
            ),
        )
        .unwrap();
        std::fs::write(root.join("assets/tile.png"), b"png").unwrap();
        let roots = Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        let service = IndexService::new(Arc::new(OnceLock::new()));
        service.handle.set_roots(Some(roots));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut ready = None;
        while Instant::now() < deadline {
            if let Some(snapshot) = service.poll() {
                ready = Some(snapshot);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let ready = ready.expect("the background scan delivers a snapshot");
        let entry = ready
            .snapshot
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/tile.png")
            .expect("the png is indexed");
        assert_eq!(entry.kind, AssetKind::Texture);
        assert!(entry.id.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }
}
