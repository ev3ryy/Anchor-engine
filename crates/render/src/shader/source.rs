#[cfg(debug_assertions)]
use std::fs;
#[cfg(debug_assertions)]
use std::path::Path;

#[cfg(debug_assertions)]
use super::compile::{self, Optimize};
#[cfg(debug_assertions)]
use super::scan::{self, Listed, SourceFile};
#[cfg(debug_assertions)]
use super::words;
#[cfg(debug_assertions)]
use crate::Error;

pub enum Compiled {
    Graphics {
        name: String,
        vertex_entry: String,
        fragment_entry: Option<String>,
        vertex: Vec<u32>,
        fragment: Option<Vec<u32>>,
    },
    Compute {
        name: String,
        entry: String,
        code: Vec<u32>,
    },
}

impl Compiled {
    pub fn name(&self) -> &str {
        match self {
            Self::Graphics { name, .. } | Self::Compute { name, .. } => name,
        }
    }
}

#[cfg(debug_assertions)]
pub fn load_directory(
    dir: &Path,
    optimize: Optimize,
) -> Result<Vec<Result<Compiled, Error>>, Error> {
    let listed = scan::list_graphics(dir).map_err(|message| Error::ShaderInterface(message))?;
    let mut loaded = Vec::new();
    for item in listed {
        loaded.push(match item {
            Listed::Failed { name, message } => Err(Error::ShaderCompile {
                file: name,
                message,
            }),
            Listed::Program(source) => compile_source(&source, dir, optimize),
        });
    }
    Ok(loaded)
}

#[cfg(debug_assertions)]
fn compile_source(
    source: &SourceFile,
    include_dir: &Path,
    optimize: Optimize,
) -> Result<Compiled, Error> {
    let temp = std::env::temp_dir().join("engine-shaders");
    fs::create_dir_all(&temp).map_err(Error::Shader)?;
    if let Some(entry) = &source.compute {
        let path = temp.join(format!("{}.comp.spv", source.name));
        compile_one(source, include_dir, optimize, "compute", entry, &path)?;
        return Ok(Compiled::Compute {
            name: source.name.clone(),
            entry: entry.clone(),
            code: read_spirv(&path)?,
        });
    }
    let vertex_entry = source.vertex.clone().ok_or_else(|| {
        Error::ShaderInterface(format!("{} is missing a vertex entry", source.name))
    })?;
    let vertex_path = temp.join(format!("{}.vert.spv", source.name));
    compile_one(
        source,
        include_dir,
        optimize,
        "vertex",
        &vertex_entry,
        &vertex_path,
    )?;
    let fragment = if let Some(entry) = &source.fragment {
        let fragment_path = temp.join(format!("{}.frag.spv", source.name));
        compile_one(
            source,
            include_dir,
            optimize,
            "fragment",
            entry,
            &fragment_path,
        )?;
        Some(read_spirv(&fragment_path)?)
    } else {
        None
    };
    Ok(Compiled::Graphics {
        name: source.name.clone(),
        vertex_entry,
        fragment_entry: source.fragment.clone(),
        vertex: read_spirv(&vertex_path)?,
        fragment,
    })
}

#[cfg(debug_assertions)]
fn compile_one(
    source: &SourceFile,
    include_dir: &Path,
    optimize: Optimize,
    stage: &str,
    entry: &str,
    dst: &Path,
) -> Result<(), Error> {
    compile::compile_stage(&source.path, entry, stage, include_dir, optimize, dst).map_err(
        |message| Error::ShaderCompile {
            file: source.name.clone(),
            message,
        },
    )
}

#[cfg(debug_assertions)]
#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::load_directory;
    use crate::shader::compile::Optimize;

    #[test]
    fn frame_shaders_compile() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let loaded = load_directory(&dir, Optimize::Debug).expect("list shaders");
        for shader in loaded {
            shader.expect("slangc");
        }
    }
}

#[cfg(debug_assertions)]
fn read_spirv(path: &Path) -> Result<Vec<u32>, Error> {
    let bytes = fs::read(path).map_err(Error::Shader)?;
    words::spirv_words(&bytes)
        .map_err(|message| Error::ShaderInterface(format!("{}: {message}", path.display())))
}
