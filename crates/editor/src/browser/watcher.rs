use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use notify::{EventKind, RecursiveMode, Watcher as _};

use crate::browser::Roots;

/// How long after the last filesystem event a rescan is allowed to run. Editors write a file in
/// several steps, and a rescan per step would rebuild the index several times.
const QUIET: std::time::Duration = std::time::Duration::from_millis(200);

/// Watches the project roots. Events only mark the browser dirty; the rescan is the browser's.
pub(crate) struct Watch {
    _watcher: notify::RecommendedWatcher,
    events: Receiver<notify::Result<notify::Event>>,
    dirty_at: Option<Instant>,
}

impl Watch {
    pub(crate) fn new(roots: &Roots) -> Result<Self, String> {
        let (sender, events) = channel();
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = sender.send(event);
        })
        .map_err(|err| err.to_string())?;
        for root in [&roots.project, &roots.assets, &roots.scripts] {
            if root.is_dir() {
                watcher
                    .watch(root, RecursiveMode::Recursive)
                    .map_err(|err| err.to_string())?;
            }
        }
        Ok(Self {
            _watcher: watcher,
            events,
            dirty_at: None,
        })
    }

    /// `true` when a relevant change settled and the caller should rescan.
    pub(crate) fn take_dirty(&mut self) -> bool {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Ok(event) => {
                    if matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
                    ) && event.paths.iter().any(|path| relevant(path))
                    {
                        self.dirty_at = Some(Instant::now());
                    }
                }
                Err(_) => self.dirty_at = Some(Instant::now()),
            }
        }
        match self.dirty_at {
            Some(at) if at.elapsed() >= QUIET => {
                self.dirty_at = None;
                true
            }
            _ => false,
        }
    }
}

/// The same directories the index skips; a `cooked/` write must not rescan the world.
fn relevant(path: &Path) -> bool {
    !path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some("cooked" | "target" | ".git" | "src")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{Watch, relevant};
    use crate::browser::Roots;
    use std::path::Path;

    #[test]
    fn cooked_and_target_writes_are_not_relevant() {
        assert!(!relevant(Path::new("assets/textures/cooked/abc.ktx2")));
        assert!(!relevant(Path::new("target/debug/build/x")));
        assert!(relevant(Path::new("assets/textures/wood.png")));
    }

    #[test]
    fn a_new_file_in_a_watched_root_marks_the_browser_dirty() {
        let root =
            std::env::temp_dir().join(format!("engine-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        let roots = Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
            scene: None,
        };
        let mut watch = match Watch::new(&roots) {
            Ok(watch) => watch,
            Err(_) => {
                // A machine without inotify/ReadDirectoryChangesW still has a working browser via
                // the Refresh button; skip rather than fail for the environment.
                let _ = std::fs::remove_dir_all(&root);
                return;
            }
        };
        std::fs::write(root.join("assets").join("new.png"), b"png").unwrap();
        let mut dirty = false;
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            if watch.take_dirty() {
                dirty = true;
                break;
            }
        }
        assert!(dirty, "a created asset must reach the index");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_root_without_the_subfolders_still_watches() {
        let root = std::env::temp_dir().join(format!("engine-watch-bare-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let roots = Roots {
            project: root.clone(),
            assets: root.join("missing"),
            scripts: root.join("missing"),
            scene: None,
        };
        assert!(Watch::new(&roots).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }
}
