use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Serializes project file writes between the UI thread and background file jobs.
pub type FileOpLock = Arc<Mutex<()>>;

static FILE_OP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub fn file_op_lock() -> &'static Mutex<()> {
    FILE_OP_LOCK.get_or_init(|| Mutex::new(()))
}

pub fn lock_file_ops() -> MutexGuard<'static, ()> {
    file_op_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Writes `bytes` to `path` through a sibling temp file and replacement.
///
/// On Windows `fs::rename` cannot replace an existing file, so the old file is first moved to a
/// sibling backup and restored if the replacement fails.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_stream(path, |file| file.write_all(bytes))
}

pub(crate) fn write_atomic_stream<F>(path: &Path, write: F) -> io::Result<()>
where
    F: FnOnce(&mut fs::File) -> io::Result<()>,
{
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.is_dir()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("cannot write a file over directory {}", path.display()),
        ));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{name}.{}.{id}.tmp", std::process::id()));
    let backup = parent.join(format!(".{name}.{}.{id}.bak", std::process::id()));
    let result = (|| -> io::Result<()> {
        {
            let mut file = fs::File::create(&temp)?;
            write(&mut file)?;
            file.sync_all()?;
        }
        if path.exists() {
            fs::rename(path, &backup)?;
            if let Err(err) = fs::rename(&temp, path) {
                let _ = fs::rename(&backup, path);
                return Err(err);
            }
            let _ = fs::remove_file(&backup);
        } else {
            fs::rename(&temp, path)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::write_atomic;

    #[test]
    fn write_atomic_creates_and_replaces_without_leftovers() {
        let root = std::env::temp_dir().join(format!("engine-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("nested").join("file.ron");
        write_atomic(&path, b"first").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["file.ron".to_string()], "{names:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_atomic_refuses_to_replace_a_directory() {
        let root = std::env::temp_dir().join(format!("engine-atomic-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("target");
        std::fs::create_dir_all(&path).unwrap();
        assert!(write_atomic(&path, b"x").is_err());
        assert!(path.is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }
}
