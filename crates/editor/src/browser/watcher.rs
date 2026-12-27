use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use notify::{EventKind, RecursiveMode, Watcher as _};

use crate::browser::index::IndexHandle;
use crate::browser::{Roots, hidden_file};

const QUIET: Duration = Duration::from_millis(200);
const TICK: Duration = Duration::from_millis(100);

pub(crate) struct Watch {
    stop: Arc<AtomicBool>,
}

impl Watch {
    pub(crate) fn spawn(roots: Roots, index: IndexHandle) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let spawned = std::thread::Builder::new()
            .name("asset-watch".to_string())
            .spawn(move || watch_loop(&roots, index, &worker_stop));
        if let Err(err) = spawned {
            eprintln!("asset browser: failed to start the watch worker: {err}");
        }
        Self { stop }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn watch_loop(roots: &Roots, index: IndexHandle, stop: &AtomicBool) {
    let (sender, events) = mpsc::channel();
    let mut watcher = match notify::recommended_watcher(move |event| {
        let _ = sender.send(event);
    }) {
        Ok(watcher) => watcher,
        Err(err) => {
            eprintln!("asset browser: failed to watch the project: {err}");
            return;
        }
    };
    for root in watch_roots(roots) {
        if !root.is_dir() {
            continue;
        }
        if let Err(err) = watcher.watch(&root, RecursiveMode::Recursive) {
            eprintln!("asset browser: failed to watch {}: {err}", root.display());
            return;
        }
    }
    let mut changed: HashSet<PathBuf> = HashSet::new();
    let mut overflow = false;
    let mut due: Option<Instant> = None;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let timeout = due
            .map(|at| at.saturating_duration_since(Instant::now()).min(TICK))
            .unwrap_or(TICK);
        match events.recv_timeout(timeout) {
            Ok(Ok(event)) => {
                if matches!(
                    event.kind,
                    EventKind::Create(_)
                        | EventKind::Remove(_)
                        | EventKind::Modify(_)
                        | EventKind::Any
                        | EventKind::Other
                ) {
                    let mut any = false;
                    for path in event.paths {
                        if relevant(&path) {
                            changed.insert(path);
                            any = true;
                        }
                    }
                    if any {
                        due = Some(Instant::now() + QUIET);
                    }
                }
            }
            Ok(Err(_)) => {
                overflow = true;
                due = Some(Instant::now() + QUIET);
            }
            Err(RecvTimeoutError::Timeout) => {
                if (overflow || !changed.is_empty())
                    && due.is_some_and(|at| Instant::now() >= at)
                {
                    let paths = if overflow {
                        Vec::new()
                    } else {
                        changed.drain().collect()
                    };
                    overflow = false;
                    due = None;
                    index.dirty(paths);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

pub(crate) fn relevant(path: &Path) -> bool {
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(hidden_file)
    {
        return false;
    }
    !path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some("cooked" | "target" | ".git" | "src" | ".idea" | ".vscode" | "node_modules")
        )
    })
}

pub(crate) fn watch_roots(roots: &Roots) -> Vec<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::{relevant, watch_roots};
    use crate::browser::Roots;
    use std::path::{Path, PathBuf};

    #[test]
    fn cooked_and_target_writes_are_not_relevant() {
        assert!(!relevant(Path::new("assets/textures/cooked/abc.ktx2")));
        assert!(!relevant(Path::new("target/debug/build/x")));
        assert!(relevant(Path::new("assets/textures/wood.png")));
        assert!(!relevant(Path::new("project.ron")));
    }

    #[test]
    fn nested_roots_watch_the_parent_once() {
        let project = PathBuf::from("C:/p");
        let roots = Roots {
            project: project.clone(),
            assets: project.join("assets"),
            scripts: project.join("scripts"),
        };
        assert_eq!(watch_roots(&roots), vec![project]);
    }

    #[test]
    fn missing_subfolders_do_not_drop_the_project_root() {
        let project = PathBuf::from("C:/p");
        let roots = Roots {
            project: project.clone(),
            assets: PathBuf::from("D:/outside/assets"),
            scripts: project.join("scripts"),
        };
        let watched = watch_roots(&roots);
        assert!(watched.contains(&project));
        assert!(watched.contains(&PathBuf::from("D:/outside/assets")));
    }
}
