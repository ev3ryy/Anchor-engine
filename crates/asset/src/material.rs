use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaterialSampler {
    #[default]
    LinearRepeat,
    LinearClamp,
    NearestRepeat,
    NearestClamp,
}

impl MaterialSampler {
    pub const ALL: [Self; 4] = [
        Self::LinearRepeat,
        Self::LinearClamp,
        Self::NearestRepeat,
        Self::NearestClamp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LinearRepeat => "Linear Repeat",
            Self::LinearClamp => "Linear Clamp",
            Self::NearestRepeat => "Nearest Repeat",
            Self::NearestClamp => "Nearest Clamp",
        }
    }
}

fn default_roughness() -> f32 {
    0.5
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Material {
    pub guid: String,
    pub color: [f32; 4],
    #[serde(default)]
    pub albedo: Option<String>,
    #[serde(default)]
    pub sampler: MaterialSampler,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default)]
    pub alpha_cutoff: f32,
    #[serde(default)]
    pub normal: Option<String>,
    #[serde(default)]
    pub orm: Option<String>,
}

impl Material {
    pub fn white(guid: impl Into<String>) -> Self {
        Self {
            guid: guid.into(),
            color: [1.0, 1.0, 1.0, 1.0],
            albedo: None,
            sampler: MaterialSampler::LinearRepeat,
            metallic: 0.0,
            roughness: default_roughness(),
            alpha_cutoff: 0.0,
            normal: None,
            orm: None,
        }
    }
}

pub fn new_guid() -> String {
    crate::fresh_guid()
}

pub fn parse_material(text: &str) -> Result<Material, Error> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(text)
        .map_err(|err| Error::Material(err.to_string()))
}

pub fn load_material(path: &Path) -> Result<Material, Error> {
    let text = fs::read_to_string(path).map_err(|err| Error::Material(err.to_string()))?;
    parse_material(&text)
}

pub fn save_material(path: &Path, material: &Material) -> Result<(), Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| Error::Material(err.to_string()))?;
    }
    let text = ron::ser::to_string_pretty(material, ron::ser::PrettyConfig::default())
        .map_err(|err| Error::Material(err.to_string()))?;
    fs::write(path, text).map_err(|err| Error::Material(err.to_string()))
}

pub fn absolute_path(path: &Path) -> PathBuf {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    match fs::canonicalize(&candidate) {
        Ok(canonical) => strip_verbatim(canonical),
        Err(_) => lexical(candidate),
    }
}

/// Path of `path` relative to `base`. Both may be absolute or relative.
pub fn relative_to(path: &Path, base: &Path) -> String {
    let path = absolute_path(path);
    let base = absolute_path(base);
    if let Ok(suffix) = path.strip_prefix(&base) {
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
            return display(&path);
        }
        ups += 1;
    }
    let mut relative = PathBuf::new();
    for _ in 0..ups {
        relative.push("..");
    }
    if let Ok(suffix) = path.strip_prefix(&cursor) {
        relative.push(suffix);
    }
    display(&relative)
}

/// Scene-table path. `outside` is set when the file is not under the scene directory.
pub fn scene_material_path(material: &Path, scene_file: &Path) -> (String, bool) {
    let directory = scene_file.parent().unwrap_or_else(|| Path::new("."));
    let relative = relative_to(material, directory);
    let outside =
        relative == "." || relative.starts_with("../") || Path::new(&relative).is_absolute();
    if outside {
        (display(&absolute_path(material)), true)
    } else {
        (relative, false)
    }
}

pub fn resolve_stored(stored: &str, directory: &Path) -> PathBuf {
    resolve_stored_in(stored, &[directory])
}

/// Resolves a stored path against the first root that contains it, in order. A relative path that
/// exists under no root resolves against the first, so the caller's error names a real location.
pub fn resolve_stored_in(stored: &str, roots: &[&Path]) -> PathBuf {
    let path = PathBuf::from(stored);
    if path.is_absolute() {
        return absolute_path(&path);
    }
    let first = roots
        .first()
        .copied()
        .unwrap_or_else(|| Path::new("."));
    for root in roots {
        let candidate = absolute_path(&root.join(&path));
        if candidate.exists() {
            return candidate;
        }
    }
    absolute_path(&first.join(&path))
}

fn display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    let Some(rest) = text.strip_prefix(r"\\?\") else {
        return path;
    };
    if let Some(unc) = rest.strip_prefix(r"UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else {
        PathBuf::from(rest.to_string())
    }
}

fn lexical(path: PathBuf) -> PathBuf {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Document, format_document, parse_document};

    #[test]
    fn old_scene_without_materials_parses_and_empty_map_is_omitted() {
        let text = r#"(
            guid: "c0ffee00-0000-4000-8000-000000000002",
            nodes: [],
        )"#;
        let document = parse_document(text).unwrap();
        assert!(document.materials.is_empty());
        let formatted = format_document(&document).unwrap();
        assert!(!formatted.contains("materials"));
        let again = parse_document(&formatted).unwrap();
        assert_eq!(again, document);
    }

    #[test]
    fn absolute_and_albedo_paths_roundtrip_relative_to_their_directories() {
        let directory =
            std::env::temp_dir().join(format!("engine-mat-paths-{}", std::process::id()));
        let materials = directory.join("materials");
        fs::create_dir_all(&materials).unwrap();
        let scene = directory.join("room.ron");
        let material = materials.join("wood.mat.ron");
        let albedo = materials.join("wood.png");
        fs::write(&scene, " ").unwrap();
        fs::write(&material, " ").unwrap();
        fs::write(&albedo, " ").unwrap();

        let (stored, outside) = scene_material_path(&material, &scene);
        assert!(!outside, "{stored}");
        assert_eq!(stored, "materials/wood.mat.ron");
        let restored = resolve_stored(&stored, &directory);
        assert_eq!(restored, absolute_path(&material));

        let albedo_stored = relative_to(&albedo, material.parent().unwrap());
        assert_eq!(albedo_stored, "wood.png");

        let mut document = Document {
            guid: "c0ffee00-0000-4000-8000-000000000002".to_string(),
            nodes: Vec::new(),
            materials: std::collections::BTreeMap::new(),
            meshes: std::collections::BTreeMap::new(),
            game_camera: None,
        };
        document
            .materials
            .insert("aabb".to_string(), stored.clone());
        let text = format_document(&document).unwrap();
        assert!(text.contains("materials/wood.mat.ron"));
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn material_file_keeps_albedo_relative() {
        let directory =
            std::env::temp_dir().join(format!("engine-mat-file-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("white.mat.ron");
        let mut material = Material::white(new_guid());
        material.albedo = Some("wood.png".to_string());
        material.color = [1.0, 0.92, 0.75, 1.0];
        save_material(&path, &material).unwrap();
        let loaded = load_material(&path).unwrap();
        assert_eq!(loaded, material);
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn material_without_pbr_fields_defaults_to_a_mid_rough_dielectric() {
        let text = r#"(
            guid: "c0ffee00-0000-4000-8000-000000000009",
            color: (1.0, 1.0, 1.0, 1.0),
        )"#;
        let material = parse_material(text).unwrap();
        assert_eq!(material.metallic, 0.0);
        assert_eq!(material.roughness, 0.5);
        assert_eq!(material.alpha_cutoff, 0.0);
        assert!(material.normal.is_none());
        assert!(material.orm.is_none());
    }
}
