use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use gltf::image::Format;
use gltf::material::AlphaMode;
use gltf::mesh::Mode;
use gltf::texture::{MagFilter, MinFilter, WrappingMode};
use rayon::prelude::*;
use scene::{Mat4, MeshData, MeshVertex, Quat, Vec3};

use crate::document::{Document, MeshValue, Node, TransformValue};
use crate::material::{Material, MaterialSampler};
use crate::texture::{self, TextureUsage};
use crate::{Error, fresh_guid};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportReport {
    pub scene: PathBuf,
    pub warnings: Vec<String>,
}

pub fn import_model(source: &Path, output: &Path) -> Result<ImportReport, Error> {
    let _frame = profile::frame!("import model");
    profile::message(&source.display().to_string());
    let (document, buffers, images) =
        gltf::import(source).map_err(|err| Error::Import(err.to_string()))?;
    let stem = scene_stem(source);
    let scene_file = output.join(format!("{stem}.ron"));
    if name_exists(output, &format!("{stem}.ron")) {
        return Err(Error::Import(format!(
            "{} already exists",
            scene_file.display()
        )));
    }
    let scene = document
        .default_scene()
        .or_else(|| document.scenes().next())
        .ok_or_else(|| Error::Import("glTF has no scene".into()))?;
    let mut importer = Importer {
        document: &document,
        buffers: &buffers,
        images: &images,
        output,
        warnings: Vec::new(),
        claimed: HashSet::new(),
        dir_index: HashMap::new(),
        textures: HashMap::new(),
        material_guids: HashMap::new(),
        mesh_guids: HashMap::new(),
        decoded: HashMap::new(),
        orm_cache: HashMap::new(),
        cook_queue: Vec::new(),
        nodes: Vec::new(),
        mesh_paths: BTreeMap::new(),
        material_paths: BTreeMap::new(),
        next_id: 1,
        default_material: None,
        saw_camera: false,
        saw_skin: false,
        saw_blend: false,
        saw_double: false,
        saw_emissive: false,
        triangles: 0,
    };
    for node in scene.nodes() {
        importer.node(None, &node)?;
    }
    if importer.triangles == 0 {
        return Err(Error::Import("glTF has no triangles".into()));
    }
    importer.cook_pending()?;
    let doc = Document {
        guid: fresh_guid(),
        nodes: importer.nodes,
        materials: importer.material_paths,
        meshes: importer.mesh_paths,
        game_camera: None,
    };
    fs::create_dir_all(output).map_err(|err| Error::Import(err.to_string()))?;
    let text = crate::format_document(&doc)?;
    fs::write(&scene_file, text).map_err(|err| Error::Import(err.to_string()))?;
    Ok(ImportReport {
        scene: scene_file,
        warnings: importer.warnings,
    })
}

struct Importer<'a> {
    document: &'a gltf::Document,
    buffers: &'a [gltf::buffer::Data],
    images: &'a [gltf::image::Data],
    output: &'a Path,
    warnings: Vec<String>,
    claimed: HashSet<String>,
    dir_index: HashMap<PathBuf, HashSet<String>>,
    textures: HashMap<(usize, u8, u32), String>,
    material_guids: HashMap<usize, String>,
    mesh_guids: HashMap<(usize, usize), String>,
    decoded: HashMap<usize, Decoded>,
    orm_cache: HashMap<(Option<usize>, Option<usize>, u32), String>,
    cook_queue: Vec<(PathBuf, TextureUsage)>,
    nodes: Vec<Node>,
    mesh_paths: BTreeMap<String, String>,
    material_paths: BTreeMap<String, String>,
    next_id: u32,
    default_material: Option<String>,
    saw_camera: bool,
    saw_skin: bool,
    saw_blend: bool,
    saw_double: bool,
    saw_emissive: bool,
    triangles: usize,
}

impl<'a> Importer<'a> {
    fn node(&mut self, parent: Option<u32>, node: &gltf::Node<'_>) -> Result<(), Error> {
        if node.camera().is_some() && !self.saw_camera {
            self.saw_camera = true;
            self.warnings.push("cameras are not imported".to_string());
        }
        if node.skin().is_some() && !self.saw_skin {
            self.saw_skin = true;
            self.warnings
                .push("skin is ignored; the bind pose is imported".to_string());
        }
        let (transform, warning) = transform_of(node.transform());
        if let Some(warning) = warning {
            let name = node.name().unwrap_or("node");
            self.warnings.push(format!("{name}: {warning}"));
        }
        let id = self.alloc();
        let name = node.name().map(str::to_string);
        let mesh = node.mesh();
        let primitives: Vec<_> = mesh
            .as_ref()
            .map(|mesh| mesh.primitives().collect())
            .unwrap_or_default();
        let kept = self.kept_primitives(mesh.as_ref(), &primitives)?;
        let own_mesh = kept.len() == 1;
        let mesh_value = if own_mesh {
            let (index, guid) = &kept[0];
            Some(self.mesh_value(&primitives[*index], guid)?)
        } else {
            None
        };
        self.nodes.push(Node {
            id,
            parent,
            name: name.clone(),
            transform,
            mesh: mesh_value,
            camera: None,
            light: None,
            environment: None,
            collider: None,
            rigid_body: None,
            character: None,
            script: None,
            extensions: Default::default(),
            prefab: None,
        });
        if kept.len() > 1 {
            for (child_index, (primitive_index, guid)) in kept.iter().enumerate() {
                let child = self.alloc();
                let child_name = name
                    .as_ref()
                    .map(|name| format!("{name}.{child_index}"))
                    .or_else(|| Some(format!("primitive.{child_index}")));
                let mesh = self.mesh_value(&primitives[*primitive_index], guid)?;
                self.nodes.push(Node {
                    id: child,
                    parent: Some(id),
                    name: child_name,
                    transform: TransformValue::default(),
                    mesh: Some(mesh),
                    camera: None,
                    light: None,
                    environment: None,
                    collider: None,
                    rigid_body: None,
                    character: None,
                    script: None,
                    extensions: Default::default(),
                    prefab: None,
                });
            }
        }
        for child in node.children() {
            self.node(Some(id), &child)?;
        }
        Ok(())
    }

    fn kept_primitives(
        &mut self,
        mesh: Option<&gltf::Mesh<'_>>,
        primitives: &[gltf::Primitive<'_>],
    ) -> Result<Vec<(usize, String)>, Error> {
        let Some(mesh) = mesh else {
            return Ok(Vec::new());
        };
        let mut kept = Vec::new();
        for (index, primitive) in primitives.iter().enumerate() {
            let Some(guid) = self.primitive(mesh, primitive)? else {
                continue;
            };
            kept.push((index, guid));
        }
        Ok(kept)
    }

    fn primitive(
        &mut self,
        mesh: &gltf::Mesh<'_>,
        primitive: &gltf::Primitive<'_>,
    ) -> Result<Option<String>, Error> {
        let key = (mesh.index(), primitive.index());
        if let Some(guid) = self.mesh_guids.get(&key) {
            return Ok(Some(guid.clone()));
        }
        if primitive.mode() != Mode::Triangles {
            self.warnings.push(format!(
                "mesh {} primitive {} is not triangles",
                key.0, key.1
            ));
            return Ok(None);
        }
        if primitive.morph_targets().next().is_some() {
            self.warnings.push(format!(
                "mesh {} primitive {} morph targets are ignored",
                key.0, key.1
            ));
        }
        let reader = primitive.reader(|buffer| Some(&self.buffers[buffer.index()]));
        if reader.read_tangents().is_some() {
            self.warnings.push(format!(
                "mesh {} primitive {} tangents are ignored",
                key.0, key.1
            ));
        }
        let Some(positions) = reader.read_positions() else {
            self.warnings.push(format!(
                "mesh {} primitive {} has no positions",
                key.0, key.1
            ));
            return Ok(None);
        };
        let positions: Vec<[f32; 3]> = positions.collect();
        let raw: Vec<u32> = match reader.read_indices() {
            Some(indices) => indices.into_u32().collect(),
            None => (0..positions.len() as u32).collect(),
        };
        let (indices, tail) = match build_indices(positions.len(), raw) {
            Ok(built) => built,
            Err(bad) => {
                self.warnings.push(if bad == 0 {
                    format!("mesh {} primitive {} has no triangles", key.0, key.1)
                } else {
                    format!(
                        "mesh {} primitive {} has {bad} indices past the vertex buffer",
                        key.0, key.1
                    )
                });
                return Ok(None);
            }
        };
        if tail {
            self.warnings.push(format!(
                "mesh {} primitive {} dropped a partial triangle",
                key.0, key.1
            ));
        }
        let (normals, generated) = match reader.read_normals() {
            Some(normals) => {
                let mut normals: Vec<[f32; 3]> = normals.collect();
                normals.resize(positions.len(), [0.0, 1.0, 0.0]);
                (normals, false)
            }
            None => generate_normals(&positions, &indices),
        };
        if generated {
            self.warnings.push(format!(
                "mesh {} primitive {} replaced a zero normal with +Y",
                key.0, key.1
            ));
        }
        let mut uvs: Vec<[f32; 2]> = reader
            .read_tex_coords(0)
            .map(|coords| coords.into_f32().collect())
            .unwrap_or_default();
        uvs.resize(positions.len(), [0.0, 0.0]);
        let vertices = positions
            .into_iter()
            .zip(normals)
            .zip(uvs)
            .map(|((position, normal), uv)| MeshVertex {
                position,
                normal,
                uv,
            })
            .collect();
        let Some(data) = MeshData::from_parts(vertices, indices) else {
            self.warnings.push(format!(
                "mesh {} primitive {} has no triangles",
                key.0, key.1
            ));
            return Ok(None);
        };
        self.triangles += data.indices.len() / 3;
        let guid = fresh_guid();
        let relative = format!("meshes/{guid}.mesh");
        crate::mesh::write(&self.output.join(&relative), &data)?;
        self.mesh_paths.insert(guid.clone(), relative);
        self.mesh_guids.insert(key, guid.clone());
        Ok(Some(guid))
    }

    fn mesh_value(
        &mut self,
        primitive: &gltf::Primitive<'_>,
        guid: &str,
    ) -> Result<MeshValue, Error> {
        let material = match primitive.material().index() {
            Some(index) => self.material(index)?,
            None => self.default_material()?,
        };
        Ok(MeshValue {
            primitive: crate::document::PrimitiveValue::Cube,
            material,
            source: Some(guid.to_string()),
        })
    }

    fn material(&mut self, index: usize) -> Result<String, Error> {
        if let Some(guid) = self.material_guids.get(&index) {
            return Ok(guid.clone());
        }
        let material = self
            .document
            .materials()
            .nth(index)
            .ok_or_else(|| Error::Import(format!("missing material {index}")))?;
        self.note_material(&material);
        let pbr = material.pbr_metallic_roughness();
        let sampler = self.sampler_of(&material);
        let albedo = self.material_texture(
            pbr.base_color_texture().as_ref(),
            TextureUsage::Color,
            1.0,
            false,
        )?;
        let normal = match material.normal_texture() {
            Some(info) => {
                if info.tex_coord() != 0 {
                    self.warnings
                        .push("a normal texture uses a uv set other than 0".into());
                }
                self.texture_image(
                    info.texture().source().index(),
                    TextureUsage::Normal,
                    info.scale(),
                )?
                .map(|path| material_relative(&path))
            }
            None => None,
        };
        let orm = self.orm(&material)?;
        let alpha_cutoff = match material.alpha_mode() {
            AlphaMode::Opaque => 0.0,
            AlphaMode::Mask => material.alpha_cutoff().unwrap_or(0.5),
            AlphaMode::Blend => {
                if !self.saw_blend {
                    self.saw_blend = true;
                    self.warnings
                        .push("blend materials are imported as opaque".into());
                }
                0.0
            }
        };
        let guid = fresh_guid();
        let stem = self.fresh_stem(
            &self.output.join("materials"),
            &sanitize(material.name().unwrap_or(""), "material"),
            ".mat.ron",
            false,
        );
        let relative = format!("materials/{stem}.mat.ron");
        let file = Material {
            guid: guid.clone(),
            color: pbr.base_color_factor(),
            albedo,
            sampler,
            metallic: pbr.metallic_factor(),
            roughness: pbr.roughness_factor(),
            alpha_cutoff,
            normal,
            orm,
        };
        crate::material::save_material(&self.output.join(&relative), &file)?;
        self.material_paths.insert(guid.clone(), relative);
        self.material_guids.insert(index, guid.clone());
        Ok(guid)
    }

    fn default_material(&mut self) -> Result<String, Error> {
        if let Some(guid) = &self.default_material {
            return Ok(guid.clone());
        }
        let guid = fresh_guid();
        let stem = self.fresh_stem(&self.output.join("materials"), "default", ".mat.ron", false);
        let relative = format!("materials/{stem}.mat.ron");
        let file = Material {
            guid: guid.clone(),
            color: [1.0, 1.0, 1.0, 1.0],
            albedo: None,
            sampler: MaterialSampler::LinearRepeat,
            metallic: 0.0,
            roughness: 0.5,
            alpha_cutoff: 0.0,
            normal: None,
            orm: None,
        };
        crate::material::save_material(&self.output.join(&relative), &file)?;
        self.material_paths.insert(guid.clone(), relative);
        self.default_material = Some(guid.clone());
        Ok(guid)
    }

    fn note_material(&mut self, material: &gltf::Material<'_>) {
        if material.double_sided() && !self.saw_double {
            self.saw_double = true;
            self.warnings
                .push("double sided materials are still back-face culled".into());
        }
        let emissive = material.emissive_factor();
        if (material.emissive_texture().is_some() || emissive.iter().any(|channel| *channel != 0.0))
            && !self.saw_emissive
        {
            self.saw_emissive = true;
            self.warnings.push("emissive is not imported".into());
        }
    }

    fn sampler_of(&mut self, material: &gltf::Material<'_>) -> MaterialSampler {
        let pbr = material.pbr_metallic_roughness();
        let texture = pbr
            .base_color_texture()
            .map(|info| info.texture())
            .or_else(|| pbr.metallic_roughness_texture().map(|info| info.texture()))
            .or_else(|| material.normal_texture().map(|info| info.texture()))
            .or_else(|| material.occlusion_texture().map(|info| info.texture()));
        let Some(texture) = texture else {
            return MaterialSampler::LinearRepeat;
        };
        let sampler = texture.sampler();
        if sampler.wrap_s() == WrappingMode::MirroredRepeat
            || sampler.wrap_t() == WrappingMode::MirroredRepeat
        {
            self.warnings
                .push("mirrored repeat is imported as repeat".into());
        }
        let clamp = sampler.wrap_s() == WrappingMode::ClampToEdge;
        let nearest = matches!(sampler.mag_filter(), Some(MagFilter::Nearest))
            || matches!(
                sampler.min_filter(),
                Some(
                    MinFilter::Nearest
                        | MinFilter::NearestMipmapNearest
                        | MinFilter::NearestMipmapLinear
                )
            );
        match (nearest, clamp) {
            (false, false) => MaterialSampler::LinearRepeat,
            (false, true) => MaterialSampler::LinearClamp,
            (true, false) => MaterialSampler::NearestRepeat,
            (true, true) => MaterialSampler::NearestClamp,
        }
    }

    fn material_texture(
        &mut self,
        info: Option<&gltf::texture::Info<'_>>,
        usage: TextureUsage,
        scale: f32,
        _orm: bool,
    ) -> Result<Option<String>, Error> {
        let Some(info) = info else {
            return Ok(None);
        };
        if info.tex_coord() != 0 {
            self.warnings
                .push("a texture uses a uv set other than 0".into());
        }
        if info.texture_transform().is_some() {
            self.warnings
                .push("texture transform is not imported".into());
        }
        let relative = self.texture_image(info.texture().source().index(), usage, scale)?;
        Ok(relative.map(|path| material_relative(&path)))
    }

    fn texture_image(
        &mut self,
        index: usize,
        usage: TextureUsage,
        scale: f32,
    ) -> Result<Option<String>, Error> {
        let bake =
            usage == TextureUsage::Normal && scale.is_finite() && (scale - 1.0).abs() > 1.0e-6;
        if usage == TextureUsage::Normal && !scale.is_finite() {
            self.warnings
                .push("normal scale is not finite and was ignored".into());
        }
        let key = (index, usage as u8, if bake { scale.to_bits() } else { 0 });
        if let Some(path) = self.textures.get(&key) {
            return Ok(Some(path.clone()));
        }
        let Some(image) = self.images.get(index) else {
            self.warnings.push(format!("missing image {index}"));
            return Ok(None);
        };
        let (width, height, mut pixels, wide) = match expand_image(image) {
            Ok(image) => image,
            Err(err) => {
                self.warnings.push(err);
                return Ok(None);
            }
        };
        if wide {
            self.warnings
                .push(format!("image {index} was reduced to 8-bit channels"));
        }
        if bake && bake_normal(&mut pixels, scale) {
            self.warnings.push(format!(
                "image {index} kept texels that could not be scaled"
            ));
        }
        let source_name = self
            .document
            .images()
            .nth(index)
            .and_then(|image| image.name())
            .unwrap_or("");
        let stem = self.fresh_stem(
            &self.output.join("textures"),
            &sanitize(source_name, "texture"),
            ".png",
            true,
        );
        let file_name = format!("{stem}.png");
        let absolute = self.output.join("textures").join(&file_name);
        write_png(&absolute, width, height, &pixels)?;
        self.queue_cook(absolute, usage);
        let relative = format!("textures/{file_name}");
        self.textures.insert(key, relative.clone());
        Ok(Some(relative))
    }

    fn orm(&mut self, material: &gltf::Material<'_>) -> Result<Option<String>, Error> {
        let pbr = material.pbr_metallic_roughness();
        let mr_index = pbr
            .metallic_roughness_texture()
            .map(|info| info.texture().source().index());
        let occlusion = material.occlusion_texture();
        let strength = occlusion
            .as_ref()
            .map(|info| info.strength())
            .unwrap_or(1.0);
        if let Some(info) = &occlusion
            && info.tex_coord() != 0
        {
            self.warnings
                .push("an occlusion texture uses a uv set other than 0".into());
        }
        let ao_index = occlusion
            .as_ref()
            .map(|info| info.texture().source().index());
        let strength_bits = if strength.is_finite() {
            strength.to_bits()
        } else {
            1.0f32.to_bits()
        };
        let orm_key = (mr_index, ao_index, strength_bits);
        if let Some(path) = self.orm_cache.get(&orm_key) {
            return Ok(Some(path.clone()));
        }
        let mr = mr_index.and_then(|index| self.decoded(index));
        let ao = ao_index.and_then(|index| self.decoded(index));
        if mr.is_none() && ao.is_none() && (strength - 1.0).abs() <= 1.0e-6 {
            let pixels = vec![[255, 255, 255, 255]];
            let path = self.write_orm(material, 1, 1, &pixels)?;
            self.orm_cache.insert(orm_key, path.clone());
            return Ok(Some(path));
        }
        let (width, height) = mr
            .as_ref()
            .or(ao.as_ref())
            .map(|image| (image.width, image.height))
            .unwrap_or((1, 1));
        if let (Some(mr), Some(ao)) = (&mr, &ao)
            && (mr.width != ao.width || mr.height != ao.height)
        {
            self.warnings.push(format!(
                "occlusion {}x{} was resampled to metallic-roughness {}x{}",
                ao.width, ao.height, mr.width, mr.height
            ));
        }
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let ao = ao
                    .as_ref()
                    .map(|image| sample(image, width, height, x, y, 0))
                    .unwrap_or(255);
                let ao = if (strength - 1.0).abs() > 1.0e-6 {
                    apply_strength(ao, strength)
                } else {
                    ao
                };
                let roughness = mr
                    .as_ref()
                    .map(|image| sample(image, width, height, x, y, 1))
                    .unwrap_or(255);
                let metallic = mr
                    .as_ref()
                    .map(|image| sample(image, width, height, x, y, 2))
                    .unwrap_or(255);
                pixels.push([ao, roughness, metallic, 255]);
            }
        }
        let path = self.write_orm(material, width, height, &pixels)?;
        self.orm_cache.insert(orm_key, path.clone());
        Ok(Some(path))
    }

    fn write_orm(
        &mut self,
        material: &gltf::Material<'_>,
        width: u32,
        height: u32,
        pixels: &[[u8; 4]],
    ) -> Result<String, Error> {
        let stem = self.fresh_stem(
            &self.output.join("textures"),
            &format!(
                "orm-{}",
                sanitize(material.name().unwrap_or(""), "material")
            ),
            ".png",
            true,
        );
        let file_name = format!("{stem}.png");
        let absolute = self.output.join("textures").join(&file_name);
        write_png(&absolute, width, height, pixels)?;
        self.queue_cook(absolute, TextureUsage::Orm);
        Ok(material_relative(&format!("textures/{file_name}")))
    }

    fn decoded(&mut self, index: usize) -> Option<Decoded> {
        if let Some(decoded) = self.decoded.get(&index) {
            return Some(decoded.clone());
        }
        let image = self.images.get(index)?;
        match expand_image(image) {
            Ok((width, height, pixels, wide)) => {
                if wide {
                    self.warnings
                        .push(format!("image {index} was reduced to 8-bit channels"));
                }
                let decoded = Decoded {
                    width,
                    height,
                    pixels,
                };
                self.decoded.insert(index, decoded.clone());
                Some(decoded)
            }
            Err(err) => {
                self.warnings.push(err);
                None
            }
        }
    }

    fn queue_cook(&mut self, path: PathBuf, usage: TextureUsage) {
        self.cook_queue.push((path, usage));
    }

    fn cook_pending(&mut self) -> Result<(), Error> {
        let jobs = std::mem::take(&mut self.cook_queue);
        jobs.into_par_iter()
            .try_for_each(|(path, usage)| -> Result<(), Error> {
                match usage {
                    TextureUsage::Color => texture::prepare_color_texture(&path).map(|_| ()),
                    other => texture::prepare_texture(&path, other).map(|_| ()),
                }
            })
    }

    fn alloc(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn ensure_dir_index(&mut self, dir: &Path) {
        if self.dir_index.contains_key(dir) {
            return;
        }
        let mut names = HashSet::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    names.insert(name.to_lowercase());
                }
            }
        }
        self.dir_index.insert(dir.to_path_buf(), names);
    }

    fn fresh_stem(&mut self, dir: &Path, stem: &str, ext: &str, sidecar: bool) -> String {
        self.ensure_dir_index(dir);
        let mut candidate = stem.to_string();
        let mut n = 2u32;
        loop {
            let file = format!("{candidate}{ext}");
            let key = file.to_lowercase();
            let extra = format!("{file}.import.ron");
            let extra_key = extra.to_lowercase();
            let indexed = self.dir_index.get(dir);
            let blocked = self.claimed.contains(&key)
                || indexed.is_some_and(|names| names.contains(&key))
                || (sidecar
                    && (self.claimed.contains(&extra_key)
                        || indexed.is_some_and(|names| names.contains(&extra_key))));
            if !blocked {
                self.claimed.insert(key.clone());
                if let Some(names) = self.dir_index.get_mut(dir) {
                    names.insert(key);
                    if sidecar {
                        names.insert(extra_key.clone());
                    }
                }
                if sidecar {
                    self.claimed.insert(extra_key);
                }
                return candidate;
            }
            candidate = format!("{stem}-{n}");
            n += 1;
        }
    }
}

#[derive(Clone)]
struct Decoded {
    width: u32,
    height: u32,
    pixels: Vec<[u8; 4]>,
}

fn material_relative(path: &str) -> String {
    format!("../{path}")
}

fn scene_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("model");
    sanitize(stem, "model")
}

fn sanitize(name: &str, fallback: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn name_exists(dir: &Path, name: &str) -> bool {
    let wanted = name.to_lowercase();
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|found| found.to_lowercase() == wanted)
    })
}

pub(crate) fn transform_of(transform: gltf::scene::Transform) -> (TransformValue, Option<String>) {
    match transform {
        gltf::scene::Transform::Decomposed {
            translation,
            rotation,
            scale,
        } => (
            TransformValue {
                translation,
                rotation: unit_quat(rotation),
                scale,
            },
            None,
        ),
        gltf::scene::Transform::Matrix { matrix } => decompose_matrix(matrix),
    }
}

pub(crate) fn decompose_matrix(matrix: [[f32; 4]; 4]) -> (TransformValue, Option<String>) {
    let mat = Mat4::from_cols_array_2d(&matrix);
    let det = mat.determinant();
    if !det.is_finite() || det.abs() < 1.0e-8 {
        return (TransformValue::default(), Some("matrix is singular".into()));
    }
    let (scale, rotation, translation) = mat.to_scale_rotation_translation();
    if !scale.is_finite()
        || !rotation.is_finite()
        || !translation.is_finite()
        || scale.x.abs() < 1.0e-8
        || scale.y.abs() < 1.0e-8
        || scale.z.abs() < 1.0e-8
    {
        return (
            TransformValue::default(),
            Some("matrix scale is degenerate".into()),
        );
    }
    let value = TransformValue {
        translation: translation.to_array(),
        rotation: unit_quat(rotation.to_array()),
        scale: scale.to_array(),
    };
    let rebuilt = Mat4::from_scale_rotation_translation(
        Vec3::from_array(value.scale),
        Quat::from_xyzw(
            value.rotation[0],
            value.rotation[1],
            value.rotation[2],
            value.rotation[3],
        ),
        Vec3::from_array(value.translation),
    );
    let mut error = 0.0f32;
    for column in 0..4 {
        let left = mat.col(column);
        let right = rebuilt.col(column);
        for row in 0..4 {
            error = error.max((left[row] - right[row]).abs());
        }
    }
    let warning = (error > 1.0e-4).then(|| {
        "matrix is not a rigid TRS; the stored translation, rotation and scale are an approximation"
            .to_string()
    });
    (value, warning)
}

fn unit_quat(rotation: [f32; 4]) -> [f32; 4] {
    let quat = Quat::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]);
    if !quat.is_finite() || quat.length() < 1.0e-8 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        quat.normalize().to_array()
    }
}

/// `Err` is the number of out-of-range indices, or 0 when no whole triangle remains.
pub(crate) fn build_indices(
    vertex_count: usize,
    mut indices: Vec<u32>,
) -> Result<(Vec<u32>, bool), usize> {
    if vertex_count == 0 || indices.is_empty() {
        return Err(0);
    }
    let bad = indices
        .iter()
        .filter(|index| **index as usize >= vertex_count)
        .count();
    if bad > 0 {
        return Err(bad);
    }
    let tail = indices.len() % 3 != 0;
    indices.truncate(indices.len() - indices.len() % 3);
    if indices.is_empty() {
        return Err(0);
    }
    Ok((indices, tail))
}

pub(crate) fn generate_normals(positions: &[[f32; 3]], indices: &[u32]) -> (Vec<[f32; 3]>, bool) {
    let mut sum = vec![[0.0f32; 3]; positions.len()];
    for triangle in indices.chunks_exact(3) {
        let p0 = positions[triangle[0] as usize];
        let p1 = positions[triangle[1] as usize];
        let p2 = positions[triangle[2] as usize];
        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let cross = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let length = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
        if length < 1.0e-12 {
            continue;
        }
        for index in triangle {
            let acc = &mut sum[*index as usize];
            acc[0] += cross[0];
            acc[1] += cross[1];
            acc[2] += cross[2];
        }
    }
    let mut fallback = false;
    let normals = sum
        .into_iter()
        .map(|normal| {
            let length =
                (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            if length < 1.0e-12 {
                fallback = true;
                [0.0, 1.0, 0.0]
            } else {
                [normal[0] / length, normal[1] / length, normal[2] / length]
            }
        })
        .collect();
    (normals, fallback)
}

pub(crate) fn expand_image(
    image: &gltf::image::Data,
) -> Result<(u32, u32, Vec<[u8; 4]>, bool), String> {
    let pixels = match image.format {
        Format::R8 => map_channels(&image.pixels, 1, false, |px| [px[0], px[0], px[0], 255]),
        Format::R8G8 => map_channels(&image.pixels, 2, false, |px| [px[0], px[1], 0, 255]),
        Format::R8G8B8 => map_channels(&image.pixels, 3, false, |px| [px[0], px[1], px[2], 255]),
        Format::R8G8B8A8 => {
            map_channels(&image.pixels, 4, false, |px| [px[0], px[1], px[2], px[3]])
        }
        Format::R16 => map_channels(&image.pixels, 2, true, |px| {
            let r = wide(px);
            [r, r, r, 255]
        }),
        Format::R16G16 => map_channels(&image.pixels, 4, true, |px| {
            [wide(&px[0..2]), wide(&px[2..4]), 0, 255]
        }),
        Format::R16G16B16 => map_channels(&image.pixels, 6, true, |px| {
            [wide(&px[0..2]), wide(&px[2..4]), wide(&px[4..6]), 255]
        }),
        Format::R16G16B16A16 => map_channels(&image.pixels, 8, true, |px| {
            [
                wide(&px[0..2]),
                wide(&px[2..4]),
                wide(&px[4..6]),
                wide(&px[6..8]),
            ]
        }),
        Format::R32G32B32FLOAT => map_channels(&image.pixels, 12, true, |px| {
            [
                float_byte(&px[0..4]),
                float_byte(&px[4..8]),
                float_byte(&px[8..12]),
                255,
            ]
        }),
        Format::R32G32B32A32FLOAT => map_channels(&image.pixels, 16, true, |px| {
            [
                float_byte(&px[0..4]),
                float_byte(&px[4..8]),
                float_byte(&px[8..12]),
                float_byte(&px[12..16]),
            ]
        }),
    }?;
    let wide = !matches!(
        image.format,
        Format::R8 | Format::R8G8 | Format::R8G8B8 | Format::R8G8B8A8
    );
    Ok((image.width, image.height, pixels, wide))
}

fn map_channels<F>(bytes: &[u8], stride: usize, _wide: bool, map: F) -> Result<Vec<[u8; 4]>, String>
where
    F: Fn(&[u8]) -> [u8; 4],
{
    if stride == 0 || !bytes.len().is_multiple_of(stride) {
        return Err("image byte size does not match its format".into());
    }
    Ok(bytes.chunks_exact(stride).map(map).collect())
}

fn wide(bytes: &[u8]) -> u8 {
    (u16::from_le_bytes([bytes[0], bytes[1]]) >> 8) as u8
}

fn float_byte(bytes: &[u8]) -> u8 {
    let value = f32::from_le_bytes(bytes.try_into().unwrap());
    unorm(value)
}

pub(crate) fn bake_normal(pixels: &mut [[u8; 4]], scale: f32) -> bool {
    let mut kept = false;
    for pixel in pixels.iter_mut() {
        let x = pixel[0] as f32 / 255.0 * 2.0 - 1.0;
        let y = pixel[1] as f32 / 255.0 * 2.0 - 1.0;
        let z = (1.0 - x * x - y * y).max(0.0).sqrt();
        let scaled = [x * scale, y * scale, z];
        let length = (scaled[0] * scaled[0] + scaled[1] * scaled[1] + scaled[2] * scaled[2]).sqrt();
        if !length.is_finite() || length < 1.0e-8 {
            kept = true;
            continue;
        }
        pixel[0] = unorm(scaled[0] / length * 0.5 + 0.5);
        pixel[1] = unorm(scaled[1] / length * 0.5 + 0.5);
        pixel[2] = 0;
        pixel[3] = 255;
    }
    kept
}

fn apply_strength(value: u8, strength: f32) -> u8 {
    let encoded = value as f32 / 255.0;
    unorm(1.0 + strength * (encoded - 1.0))
}

fn unorm(value: f32) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn sample(image: &Decoded, width: u32, height: u32, x: u32, y: u32, channel: usize) -> u8 {
    if image.width == width && image.height == height {
        return image.pixels[(y * width + x) as usize][channel];
    }
    let sx = (x as f32 + 0.5) * image.width as f32 / width as f32 - 0.5;
    let sy = (y as f32 + 0.5) * image.height as f32 / height as f32 - 0.5;
    bilinear(image, sx, sy, channel)
}

fn bilinear(image: &Decoded, x: f32, y: f32, channel: usize) -> u8 {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let sample = |ix: i32, iy: i32| {
        let ix = ix.clamp(0, image.width as i32 - 1) as u32;
        let iy = iy.clamp(0, image.height as i32 - 1) as u32;
        image.pixels[(iy * image.width + ix) as usize][channel] as f32
    };
    let value = sample(x0, y0) * (1.0 - tx) * (1.0 - ty)
        + sample(x0 + 1, y0) * tx * (1.0 - ty)
        + sample(x0, y0 + 1) * (1.0 - tx) * ty
        + sample(x0 + 1, y0 + 1) * tx * ty;
    unorm(value / 255.0)
}

fn write_png(path: &Path, width: u32, height: u32, pixels: &[[u8; 4]]) -> Result<(), Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| Error::Import(err.to_string()))?;
    }
    let bytes = pixels.iter().flat_map(|pixel| *pixel).collect();
    let image = image::RgbaImage::from_raw(width, height, bytes)
        .ok_or_else(|| Error::Import("image size".into()))?;
    image
        .save(path)
        .map_err(|err| Error::Import(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{bake_normal, build_indices, decompose_matrix, expand_image, transform_of};
    use gltf::image::{Data, Format};
    use gltf::scene::Transform;

    #[test]
    fn indices_reject_a_read_past_the_vertices_and_drop_a_partial_triangle() {
        assert_eq!(build_indices(3, vec![0, 1, 99]).unwrap_err(), 1);
        let (indices, tail) = build_indices(3, vec![0, 1, 2, 0]).unwrap();
        assert_eq!(indices, vec![0, 1, 2]);
        assert!(tail);
        let (indices, tail) = build_indices(3, vec![0, 1, 2]).unwrap();
        assert_eq!(indices, vec![0, 1, 2]);
        assert!(!tail);
    }

    #[test]
    fn zero_scale_keeps_a_texel_that_would_be_nan() {
        let mut pixels = [[255, 255, 0, 255]];
        assert!(bake_normal(&mut pixels, 0.0));
        assert_eq!(pixels[0][0], 255);
        assert_eq!(pixels[0][1], 255);
    }

    #[test]
    fn matrix_roundtrip_stays_close_and_authored_z_scale_stays_on_z() {
        let matrix = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let (value, warning) = decompose_matrix(matrix);
        assert!(warning.is_none());
        let rebuilt = scene::Mat4::from_scale_rotation_translation(
            scene::Vec3::from_array(value.scale),
            scene::Quat::from_xyzw(
                value.rotation[0],
                value.rotation[1],
                value.rotation[2],
                value.rotation[3],
            ),
            scene::Vec3::from_array(value.translation),
        );
        let original = scene::Mat4::from_cols_array_2d(&matrix);
        for column in 0..4 {
            for row in 0..4 {
                assert!((rebuilt.col(column)[row] - original.col(column)[row]).abs() < 1.0e-4);
            }
        }
        let (authored, warning) = transform_of(Transform::Decomposed {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, -1.0],
        });
        assert!(warning.is_none());
        assert_eq!(authored.scale, [1.0, 1.0, -1.0]);
    }

    #[test]
    fn r8_expands_to_rgb_with_opaque_alpha() {
        let image = Data {
            pixels: vec![40],
            format: Format::R8,
            width: 1,
            height: 1,
        };
        let (width, height, pixels, wide) = expand_image(&image).unwrap();
        assert_eq!((width, height, wide), (1, 1, false));
        assert_eq!(pixels, vec![[40, 40, 40, 255]]);
    }

    #[test]
    fn import_writes_a_scene_meshes_and_packed_materials() {
        let root = std::env::temp_dir().join(format!(
            "engine-gltf-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        write_rgba(&root.join("color.png"), 1, 1, &[[255, 0, 0, 255]]);
        write_rgba(
            &root.join("mr.png"),
            2,
            2,
            &[
                [0, 200, 50, 255],
                [0, 200, 50, 255],
                [0, 200, 50, 255],
                [0, 200, 50, 255],
            ],
        );
        write_gray(&root.join("ao.png"), 0);
        write_rgba(&root.join("normal.png"), 1, 1, &[[128, 128, 255, 255]]);
        write_rgba(&root.join("flat.png"), 1, 1, &[[255, 255, 0, 255]]);
        write_gray(&root.join("luma.png"), 40);

        let mut bin = Bin::default();
        let positions = bin.f32s(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let normals = bin.f32s(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
        let uvs = bin.f32s(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
        let indices = bin.u16s(&[0, 1, 2]);
        let bad = bin.u16s(&[0, 1, 99]);
        let tail = bin.u16s(&[0, 1, 2, 0]);
        let source = root.join("sample.glb");
        std::fs::write(
            &source,
            pack_glb(
                &sample_json(bin.bytes.len(), positions, normals, uvs, indices, bad, tail),
                &bin.bytes,
            ),
        )
        .unwrap();

        let output = root.join("out");
        let report = crate::import_model(&source, &output).unwrap();
        let scene_bytes = std::fs::read(&report.scene).unwrap();
        let document = crate::parse_document(std::str::from_utf8(&scene_bytes).unwrap()).unwrap();
        assert_eq!(report.scene, output.join("sample.ron"));
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("indices past the vertex buffer"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("dropped a partial triangle"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("1x1") && warning.contains("2x2"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("could not be scaled"))
        );

        let shared = node(&document, "Shared");
        let again = node(&document, "SharedAgain");
        let shared_guid = shared.mesh.as_ref().unwrap().source.clone().unwrap();
        assert_eq!(
            again.mesh.as_ref().unwrap().source.as_deref(),
            Some(shared_guid.as_str())
        );
        let mesh = crate::read_mesh(&output.join(&document.meshes[&shared_guid])).unwrap();
        assert_eq!(mesh.indices, vec![0, 1, 2]);
        assert_eq!(mesh.aabb.min, [0.0, 0.0, 0.0]);
        assert_eq!(mesh.aabb.max, [1.0, 1.0, 0.0]);
        assert_eq!(mesh.vertices[0].position, [0.0, 0.0, 0.0]);
        assert_eq!(mesh.vertices[0].normal, [0.0, 0.0, 1.0]);
        assert_eq!(mesh.vertices[1].uv, [1.0, 0.0]);
        assert_eq!(mesh.vertices.len(), 3);

        let red = crate::parse_material(
            &std::fs::read_to_string(output.join("materials/Red.mat.ron")).unwrap(),
        )
        .unwrap();
        assert_eq!(red.color, [0.5, 0.5, 0.5, 1.0]);
        assert_eq!(red.alpha_cutoff, 0.4);
        let orm = image::open(output.join("textures/orm-Red.png"))
            .unwrap()
            .to_rgba8();
        assert_eq!(orm.dimensions(), (2, 2));
        assert_eq!(orm.get_pixel(0, 0).0, [128, 200, 50, 255]);
        assert_eq!(orm.get_pixel(1, 1).0, [128, 200, 50, 255]);
        assert!(output.join("materials/Red-2.mat.ron").is_file());

        let default_material = crate::parse_material(
            &std::fs::read_to_string(output.join("materials/default.mat.ron")).unwrap(),
        )
        .unwrap();
        assert_eq!(default_material.metallic, 0.0);
        assert_eq!(default_material.roughness, 0.5);
        assert!(default_material.orm.is_none());
        assert_eq!(
            node(&document, "Bare").mesh.as_ref().unwrap().material,
            default_material.guid
        );

        let luma = image::open(output.join("textures/luma.png"))
            .unwrap()
            .to_rgba8();
        assert_eq!(luma.get_pixel(0, 0).0, [40, 40, 40, 255]);
        let flat = image::open(output.join("textures/flat.png"))
            .unwrap()
            .to_rgba8();
        assert_eq!(flat.get_pixel(0, 0).0, [255, 255, 0, 255]);

        let flat_mesh = mesh_of(&document, &output, "Flat");
        assert_eq!(flat_mesh.indices, vec![0, 1, 2]);
        assert_eq!(flat_mesh.vertices[0].normal, [0.0, 0.0, 1.0]);
        assert_eq!(flat_mesh.vertices[1].normal, [0.0, 0.0, 1.0]);
        assert_eq!(flat_mesh.vertices[2].normal, [0.0, 0.0, 1.0]);
        assert!(node(&document, "Bad").mesh.is_none());
        let tail_mesh = mesh_of(&document, &output, "Tail");
        assert_eq!(tail_mesh.indices, vec![0, 1, 2]);

        let group = node(&document, "Group");
        assert!(group.mesh.is_none());
        let children: Vec<_> = document
            .nodes
            .iter()
            .filter(|node| node.parent == Some(group.id))
            .collect();
        assert_eq!(children.len(), 2);
        assert!(children.iter().all(|child| {
            child.transform.translation == [0.0, 0.0, 0.0]
                && child.transform.scale == [1.0, 1.0, 1.0]
                && child.mesh.is_some()
        }));

        let mirror = node(&document, "Mirror");
        let rebuilt = scene::Mat4::from_scale_rotation_translation(
            scene::Vec3::from_array(mirror.transform.scale),
            scene::Quat::from_xyzw(
                mirror.transform.rotation[0],
                mirror.transform.rotation[1],
                mirror.transform.rotation[2],
                mirror.transform.rotation[3],
            ),
            scene::Vec3::from_array(mirror.transform.translation),
        );
        let original = scene::Mat4::from_cols_array_2d(&[
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        for column in 0..4 {
            for row in 0..4 {
                assert!((rebuilt.col(column)[row] - original.col(column)[row]).abs() < 1.0e-4);
            }
        }
        assert_eq!(node(&document, "Flip").transform.scale, [1.0, 1.0, -1.0]);

        let other = root.join("other.glb");
        std::fs::write(
            &other,
            pack_glb(&other_json(bin.bytes.len(), positions, indices), &bin.bytes),
        )
        .unwrap();
        let second = crate::import_model(&other, &output).unwrap();
        assert_eq!(second.scene, output.join("other.ron"));
        assert!(output.join("materials/material-2.mat.ron").is_file());
        assert_eq!(std::fs::read(&report.scene).unwrap(), scene_bytes);

        let error = crate::import_model(&source, &output).unwrap_err();
        assert!(error.to_string().contains("already exists"));
        assert_eq!(std::fs::read(&report.scene).unwrap(), scene_bytes);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn node<'a>(document: &'a crate::Document, name: &str) -> &'a crate::document::Node {
        document
            .nodes
            .iter()
            .find(|node| node.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    fn mesh_of(
        document: &crate::Document,
        output: &std::path::Path,
        name: &str,
    ) -> scene::MeshData {
        let guid = node(document, name)
            .mesh
            .as_ref()
            .unwrap()
            .source
            .clone()
            .unwrap();
        crate::read_mesh(&output.join(&document.meshes[&guid])).unwrap()
    }

    #[derive(Default)]
    struct Bin {
        bytes: Vec<u8>,
    }

    impl Bin {
        fn f32s(&mut self, values: &[f32]) -> (usize, usize) {
            self.align(4);
            let offset = self.bytes.len();
            for value in values {
                self.bytes.extend(value.to_le_bytes());
            }
            (offset, self.bytes.len() - offset)
        }

        fn u16s(&mut self, values: &[u16]) -> (usize, usize) {
            self.align(2);
            let offset = self.bytes.len();
            for value in values {
                self.bytes.extend(value.to_le_bytes());
            }
            (offset, self.bytes.len() - offset)
        }

        fn align(&mut self, align: usize) {
            while self.bytes.len() % align != 0 {
                self.bytes.push(0);
            }
        }
    }

    fn write_rgba(path: &std::path::Path, width: u32, height: u32, pixels: &[[u8; 4]]) {
        let bytes = pixels.iter().flat_map(|pixel| *pixel).collect();
        image::RgbaImage::from_raw(width, height, bytes)
            .unwrap()
            .save(path)
            .unwrap();
    }

    fn write_gray(path: &std::path::Path, value: u8) {
        image::GrayImage::from_raw(1, 1, vec![value])
            .unwrap()
            .save(path)
            .unwrap();
    }

    fn pack_glb(json: &str, bin: &[u8]) -> Vec<u8> {
        let mut json = json.as_bytes().to_vec();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }
        let mut bin = bin.to_vec();
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(b"glTF");
        bytes.extend(2u32.to_le_bytes());
        bytes.extend((total as u32).to_le_bytes());
        bytes.extend((json.len() as u32).to_le_bytes());
        bytes.extend_from_slice(b"JSON");
        bytes.extend(json);
        bytes.extend((bin.len() as u32).to_le_bytes());
        bytes.extend_from_slice(b"BIN\0");
        bytes.extend(bin);
        bytes
    }

    fn view(span: (usize, usize)) -> String {
        format!(
            r#"{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#,
            span.0, span.1
        )
    }

    fn sample_json(
        byte_length: usize,
        positions: (usize, usize),
        normals: (usize, usize),
        uvs: (usize, usize),
        indices: (usize, usize),
        bad: (usize, usize),
        tail: (usize, usize),
    ) -> String {
        let text = format!(
            r#"{{
              "asset":{{"version":"2.0"}},
              "scene":0,
              "scenes":[{{"nodes":[0,1,2,3,4,5,6,7,8,9,10]}}],
              "nodes":[
                {{"name":"Shared","mesh":0}},
                {{"name":"SharedAgain","mesh":0}},
                {{"name":"Group","mesh":1}},
                {{"name":"Flat","mesh":2}},
                {{"name":"Bad","mesh":3}},
                {{"name":"Tail","mesh":4}},
                {{"name":"Bare","mesh":5}},
                {{"name":"Luma","mesh":6}},
                {{"name":"Zero","mesh":7}},
                {{"name":"Mirror","matrix":[1,0,0,0, 0,1,0,0, 0,0,-1,0, 0,0,0,1]}},
                {{"name":"Flip","scale":[1,1,-1]}}
              ],
              "meshes":[
                {{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2}},"indices":3,"material":0}}]}},
                {{"primitives":[
                  {{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2}},"indices":3,"material":0}},
                  {{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2}},"indices":3,"material":1}}
                ]}},
                {{"primitives":[{{"attributes":{{"POSITION":0}},"material":0}}]}},
                {{"primitives":[{{"attributes":{{"POSITION":0}},"indices":4,"material":0}}]}},
                {{"primitives":[{{"attributes":{{"POSITION":0}},"indices":5,"material":0}}]}},
                {{"primitives":[{{"attributes":{{"POSITION":0}},"indices":3}}]}},
                {{"primitives":[{{"attributes":{{"POSITION":0}},"indices":3,"material":2}}]}},
                {{"primitives":[{{"attributes":{{"POSITION":0}},"indices":3,"material":3}}]}}
              ],
              "materials":[
                {{
                  "name":"Red",
                  "alphaMode":"MASK",
                  "alphaCutoff":0.4,
                  "pbrMetallicRoughness":{{
                    "baseColorFactor":[0.5,0.5,0.5,1],
                    "metallicFactor":0,
                    "roughnessFactor":1,
                    "baseColorTexture":{{"index":0}},
                    "metallicRoughnessTexture":{{"index":1}}
                  }},
                  "normalTexture":{{"index":3,"scale":1}},
                  "occlusionTexture":{{"index":2,"strength":0.5}}
                }},
                {{"name":"Red","pbrMetallicRoughness":{{"baseColorFactor":[1,1,1,1]}}}},
                {{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":5}}}}}},
                {{"name":"Flat","normalTexture":{{"index":4,"scale":0}}}}
              ],
              "textures":[
                {{"source":0}},{{"source":1}},{{"source":2}},{{"source":3}},{{"source":4}},{{"source":5}}
              ],
              "images":[
                {{"name":"color","uri":"color.png"}},
                {{"name":"mr","uri":"mr.png"}},
                {{"name":"ao","uri":"ao.png"}},
                {{"name":"normal","uri":"normal.png"}},
                {{"name":"flat","uri":"flat.png"}},
                {{"name":"luma","uri":"luma.png"}}
              ],
              "accessors":[
                {{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}},
                {{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"}},
                {{"bufferView":2,"componentType":5126,"count":3,"type":"VEC2"}},
                {{"bufferView":3,"componentType":5123,"count":3,"type":"SCALAR"}},
                {{"bufferView":4,"componentType":5123,"count":3,"type":"SCALAR"}},
                {{"bufferView":5,"componentType":5123,"count":4,"type":"SCALAR"}}
              ],
              "bufferViews":["V","V","V","V","V","V"],
              "buffers":[{{"byteLength":{byte_length}}}]
            }}"#,
        );
        let mut json = text;
        for span in [positions, normals, uvs, indices, bad, tail] {
            json = json.replacen("\"V\"", &view(span), 1);
        }
        json
    }

    fn other_json(
        byte_length: usize,
        positions: (usize, usize),
        indices: (usize, usize),
    ) -> String {
        let text = format!(
            r#"{{
              "asset":{{"version":"2.0"}},
              "scene":0,
              "scenes":[{{"nodes":[0]}}],
              "nodes":[{{"name":"Only","mesh":0}}],
              "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"indices":1,"material":0}}]}}],
              "materials":[{{"name":"material","pbrMetallicRoughness":{{"baseColorFactor":[1,0,0,1]}}}}],
              "accessors":[
                {{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}},
                {{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}}
              ],
              "bufferViews":["V","V"],
              "buffers":[{{"byteLength":{byte_length}}}]
            }}"#
        );
        let mut json = text;
        for span in [positions, indices] {
            json = json.replacen("\"V\"", &view(span), 1);
        }
        json
    }
}
