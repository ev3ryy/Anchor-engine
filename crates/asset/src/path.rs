use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

pub fn lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Lexically normalized absolute path: no filesystem lookup, no `canonicalize`.
///
/// Use this for paths that may not exist yet (`to` of a move, a new asset) and for comparison keys.
pub fn lexical_absolute(path: &Path) -> PathBuf {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    lexical_path(&candidate)
}

/// Comparison key for paths: lexically normalized absolute path, case-folded on Windows.
pub fn path_key(path: &Path) -> String {
    let normalized = lexical_absolute(path);
    let text = normalized.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn strip_prefix_key(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(suffix) = path.strip_prefix(base) {
        return Some(suffix.to_path_buf());
    }
    if !cfg!(windows) {
        return None;
    }
    let path_parts: Vec<_> = path.components().collect();
    let base_parts: Vec<_> = base.components().collect();
    if path_parts.len() < base_parts.len() {
        return None;
    }
    let matches = path_parts
        .iter()
        .zip(&base_parts)
        .all(|(left, right)| {
            left.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
        });
    if !matches {
        return None;
    }
    let mut suffix = PathBuf::new();
    for part in &path_parts[base_parts.len()..] {
        suffix.push(part.as_os_str());
    }
    Some(suffix)
}

/// Path of `path` relative to `base`, lexically normalized without touching the filesystem.
pub fn relative_to_lexical(path: &Path, base: &Path) -> String {
    let path = lexical_absolute(path);
    let base = lexical_absolute(base);
    if let Some(suffix) = strip_prefix_key(&path, &base) {
        let text = suffix.to_string_lossy().replace('\\', "/");
        return if text.is_empty() {
            ".".to_string()
        } else {
            text
        };
    }
    let mut cursor = base.clone();
    let mut ups = 0usize;
    while !path.starts_with(&cursor) {
        if !cursor.pop() || ups > 64 {
            return path.to_string_lossy().replace('\\', "/");
        }
        ups += 1;
    }
    let mut relative = PathBuf::new();
    for _ in 0..ups {
        relative.push("..");
    }
    if let Some(suffix) = strip_prefix_key(&path, &cursor) {
        relative.push(suffix);
    }
    relative.to_string_lossy().replace('\\', "/")
}

/// Whether `path` is `root` or lies under it, compared by [`path_key`].
pub fn is_within(path: &Path, root: &Path) -> bool {
    let path = path_key(path);
    let root = path_key(root);
    if path == root {
        return true;
    }
    if root.ends_with('/') {
        path.starts_with(&root)
    } else {
        path.strip_prefix(&root).is_some_and(|rest| rest.starts_with('/'))
    }
}

/// `directory/<stem><suffix>`, then `<stem>_2<suffix>`, ..., avoiding disk collisions and `reserved`.
pub fn unique_name(
    directory: &Path,
    stem: &str,
    suffix: &str,
    reserved: &mut HashSet<String>,
) -> PathBuf {
    let mut index = 1u64;
    loop {
        let candidate = if index == 1 {
            directory.join(format!("{stem}{suffix}"))
        } else {
            directory.join(format!("{stem}_{index}{suffix}"))
        };
        let key = path_key(&candidate);
        if !candidate.exists() && !reserved.contains(&key) {
            reserved.insert(key);
            return candidate;
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::{lexical_absolute, path_key, unique_name};
    use std::collections::HashSet;
    use std::path::Path;

    #[test]
    fn lexical_absolute_resolves_dots_without_touching_disk() {
        let path = lexical_absolute(Path::new("a/./b/../c"));
        assert!(path.is_absolute());
        assert!(path.ends_with(Path::new("a/c")));
    }

    #[test]
    fn path_key_normalizes_separators_and_case_on_windows() {
        let a = path_key(Path::new("a/b/../c"));
        let b = path_key(Path::new("a/C"));
        if cfg!(windows) {
            assert_eq!(a, b);
        } else {
            assert_ne!(a, b);
        }
    }

    #[test]
    fn unique_name_skips_existing_and_reserved_names() {
        let root = std::env::temp_dir().join(format!("engine-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("new_material.mat.ron"), b"").unwrap();
        let mut reserved = HashSet::new();
        let first = unique_name(&root, "new_material", ".mat.ron", &mut reserved);
        assert_eq!(first, root.join("new_material_2.mat.ron"));
        let second = unique_name(&root, "new_material", ".mat.ron", &mut reserved);
        assert_eq!(second, root.join("new_material_3.mat.ron"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
