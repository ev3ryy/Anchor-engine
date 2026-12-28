use std::fs;
use std::path::{Path, PathBuf};

use particles::{CookedEffect, EffectDocument};
use scene::AssetId;

use crate::Error;

const COOK_REVISION: &str = "ptcl-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedParticleEffect {
    pub id: AssetId,
    pub ptcl: PathBuf,
    pub rebuilt: bool,
}

pub fn parse_effect(text: &str) -> Result<EffectDocument, Error> {
    particles::parse_effect(text).map_err(|err| Error::Particle(err.to_string()))
}

pub fn load_effect(source: &Path) -> Result<EffectDocument, Error> {
    let text = fs::read_to_string(source).map_err(|err| Error::Particle(err.to_string()))?;
    parse_effect(&text)
}

pub fn format_effect(document: &EffectDocument) -> Result<String, Error> {
    particles::format_effect(document).map_err(|err| Error::Particle(err.to_string()))
}

pub fn save_effect(source: &Path, document: &EffectDocument) -> Result<(), Error> {
    document
        .validate()
        .map_err(|err| Error::Particle(err.to_string()))?;
    if let Some(parent) = source.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| Error::Particle(err.to_string()))?;
    }
    let text = format_effect(document)?;
    crate::write_atomic(source, text.as_bytes())
        .map_err(|err| Error::Particle(format!("{}: {err}", source.display())))
}

/// Resolves an effect's texture path against the effect file's folder.
pub fn texture_source(source: &Path, effect: &CookedEffect) -> Result<PathBuf, Error> {
    let relative = effect
        .texture_path()
        .map_err(|err| Error::Particle(err.to_string()))?;
    let directory = source.parent().unwrap_or_else(|| Path::new("."));
    let resolved = crate::resolve_stored(relative, directory);
    if !crate::is_within(&resolved, directory) {
        return Err(Error::Particle(format!(
            "texture path {relative:?} leaves the effect folder"
        )));
    }
    Ok(resolved)
}

/// Parses and validates `.particle.ron`, then writes `<guid>.ptcl` when it is missing or stale.
pub fn ensure_cooked(source: &Path) -> Result<CookedParticleEffect, Error> {
    let _frame = profile::frame!("cook");
    let bytes =
        fs::read(source).map_err(|err| Error::Particle(format!("{}: {err}", source.display())))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| Error::Particle(format!("{}: {err}", source.display())))?;
    let document = particles::parse_effect(text).map_err(|err| Error::Particle(err.to_string()))?;
    document
        .validate()
        .map_err(|err| Error::Particle(err.to_string()))?;
    let id = AssetId::parse(&document.guid).ok_or_else(|| Error::Guid(document.guid.clone()))?;
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let ptcl = directory.join(format!("{stem}.ptcl"));
    let revision = directory.join(format!("{stem}.rev"));
    let mut inputs = vec![source.to_path_buf()];
    if let Ok(texture) = texture_source(
        source,
        &particles::cook_document(&document, 0).map_err(|err| Error::Particle(err.to_string()))?,
    ) {
        inputs.push(texture.clone());
        let import = crate::texture_import_path(&texture);
        if import.exists() {
            inputs.push(import);
        }
    }
    let source_hash = particles::hash_source(&bytes);
    let source_matches = fs::read(&ptcl)
        .ok()
        .and_then(|cooked| particles::CookedEffect::decode(&cooked).ok())
        .is_some_and(|effect| effect.source_hash == source_hash && effect.guid == id);
    let rebuilt = stale(&ptcl, &inputs)? || revision_stale(&revision)? || !source_matches;
    if rebuilt {
        profile::message(&source.display().to_string());
        let cooked = particles::cook_document(&document, source_hash)
            .map_err(|err| Error::Particle(err.to_string()))?;
        let encoded = cooked
            .encode()
            .map_err(|err| Error::Particle(err.to_string()))?;
        fs::create_dir_all(&directory).map_err(|err| Error::Particle(err.to_string()))?;
        crate::write_atomic(&ptcl, &encoded)
            .map_err(|err| Error::Particle(format!("{}: {err}", ptcl.display())))?;
        crate::write_atomic(&revision, COOK_REVISION.as_bytes())
            .map_err(|err| Error::Particle(err.to_string()))?;
    }
    Ok(CookedParticleEffect { id, ptcl, rebuilt })
}

pub fn load_cooked(path: &Path) -> Result<CookedEffect, Error> {
    particles::load_ptcl(path).map_err(|err| Error::Particle(err.to_string()))
}

fn revision_stale(path: &Path) -> Result<bool, Error> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.trim() != COOK_REVISION),
        Err(_) => Ok(true),
    }
}

fn stale(output: &Path, inputs: &[PathBuf]) -> Result<bool, Error> {
    let Ok(metadata) = fs::metadata(output) else {
        return Ok(true);
    };
    let cooked = metadata
        .modified()
        .map_err(|err| Error::Particle(err.to_string()))?;
    for input in inputs {
        let Ok(metadata) = fs::metadata(input) else {
            continue;
        };
        let modified = metadata
            .modified()
            .map_err(|err| Error::Particle(err.to_string()))?;
        if modified > cooked {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EFFECT: &str = r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        simulation: gpu,
        deterministic: false,
        budget: (priority: 0),
        blend: alpha,
        render: billboard,
        lighting: unlit,
        texture: "textures/smoke.png",
        atlas: (columns: 1, rows: 1, count: 1),
        soft_distance: 0.0,
        collision_layers: [],
        emitters: [(
            name: "smoke",
            max_particles: 16,
            spawn: (rate: 4.0, bursts: [], duration: 1.0, loop: true, delay: 0.0),
            shape: (kind: sphere, radius: 0.1, surface: false),
            velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 10.0, speed: [0.1, 0.2]),
            lifetime: (0.5, 1.0),
            size: [(0.0, 0.1), (1.0, 0.2)],
            color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
            rotation: (0.0, 0.0),
            frame: random,
            modules: [],
            events: []
        )]
    )"#;

    fn temp_root(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("anchor-particle-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("textures")).unwrap();
        root
    }

    #[test]
    fn cooking_writes_a_ptcl_and_rebuilds_when_source_or_texture_changes() {
        let root = temp_root("cook");
        let source = root.join("smoke.particle.ron");
        let texture = root.join("textures/smoke.png");
        fs::write(&source, EFFECT).unwrap();
        fs::write(&texture, b"texture").unwrap();

        let first = ensure_cooked(&source).expect("cook");
        assert!(first.rebuilt);
        assert_eq!(first.id.canonical(), "11111111-1111-4111-8111-111111111111");
        assert!(first.ptcl.is_file());
        let effect = load_cooked(&first.ptcl).unwrap();
        assert_eq!(effect.total_max_particles(), 16);
        assert_eq!(effect.texture_path().unwrap(), "textures/smoke.png");

        let second = ensure_cooked(&source).expect("cached");
        assert!(!second.rebuilt);

        // A newer texture invalidates the .ptcl cook even though the effect text is unchanged.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&texture, b"changed texture bytes").unwrap();
        let third = ensure_cooked(&source).expect("recook");
        assert!(third.rebuilt);

        let bad = root.join("bad.particle.ron");
        fs::write(&bad, "not ron").unwrap();
        assert!(ensure_cooked(&bad).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
