use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use animation_crate::{
    BakeDocument, ChannelDocument, ClipDocument, InterpolationDocument, JointDocument, Looping,
    Rig, RigDocument, RootMotionMode, RotationKeyDocument, TIME_HZ, TrackDocument,
    VectorKeyDocument, format_clip_document, format_rig_document,
};
use gltf::image::Format;
use gltf::material::AlphaMode;
use gltf::mesh::Mode;
use gltf::texture::{MagFilter, MinFilter, WrappingMode};
use scene::{AssetId, Mat4, MeshData, MeshSkin, MeshVertex, Quat, SkinVertex, Vec3};

use crate::document::{AnimatorValue, Document, MeshValue, Node, TransformValue};
use crate::material::{Material, MaterialSampler};
use crate::texture::{self, TextureUsage};
use crate::{Error, fresh_guid};

const MAX_BAKE_DEPTH: u32 = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportReport {
    pub scene: PathBuf,
    pub warnings: Vec<String>,
}

/// Whether a `.gltf` file points at buffers or images beside it instead of embedding them.
///
/// Duplicating such a file by copying only the `.gltf` would leave broken references.
pub fn model_has_external_resources(path: &Path) -> Result<bool, Error> {
    let gltf = gltf::Gltf::open(path).map_err(|err| Error::Import(err.to_string()))?;
    let external_buffer = gltf.document.buffers().any(|buffer| {
        matches!(buffer.source(), gltf::buffer::Source::Uri(uri) if !uri.starts_with("data:"))
    });
    let external_image = gltf.document.images().any(|image| {
        matches!(image.source(), gltf::image::Source::Uri { uri, .. } if !uri.starts_with("data:"))
    });
    Ok(external_buffer || external_image)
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
    let mut importer = Importer::new(&document, &buffers, &images, output);
    importer.prepare_nodes()?;
    importer.import_skins()?;
    importer.import_animations()?;
    for node in scene.nodes() {
        importer.node(None, &node)?;
    }
    if importer.triangles == 0 {
        return Err(Error::Import("glTF has no triangles".into()));
    }
    let doc = Document {
        guid: fresh_guid(),
        nodes: importer.nodes,
        materials: importer.material_paths,
        meshes: importer.mesh_paths,
        sounds: Default::default(),
        particles: Default::default(),
        rigs: importer.rig_paths,
        animations: importer.animation_paths,
        game_camera: None,
    };
    fs::create_dir_all(output).map_err(|err| Error::Import(err.to_string()))?;
    let text = crate::format_document(&doc)?;
    crate::write_atomic(&scene_file, text.as_bytes())
        .map_err(|err| Error::Import(err.to_string()))?;
    Ok(ImportReport {
        scene: scene_file,
        warnings: importer.warnings,
    })
}

struct SkinImport {
    guid: String,
    name: String,
    relative: String,
    rig: Rig,
    /// Skin declaration position â†’ rig DFS joint index.
    pos_to_dfs: Vec<usize>,
    /// glTF node index â†’ rig DFS joint index.
    node_to_joint: HashMap<usize, usize>,
    /// First skin joint in rig order (used for zero-weight vertices).
    first_joint: usize,
}

struct Importer<'a> {
    document: &'a gltf::Document,
    buffers: &'a [gltf::buffer::Data],
    images: &'a [gltf::image::Data],
    output: &'a Path,
    warnings: Vec<String>,
    claimed: HashSet<String>,
    textures: HashMap<(usize, u8, u32), String>,
    material_guids: HashMap<usize, String>,
    mesh_guids: HashMap<(usize, usize, Option<usize>), String>,
    nodes: Vec<Node>,
    mesh_paths: BTreeMap<String, String>,
    material_paths: BTreeMap<String, String>,
    rig_paths: BTreeMap<String, String>,
    animation_paths: BTreeMap<String, String>,
    skin_infos: Vec<SkinImport>,
    skin_clips: HashMap<usize, String>,
    animator_roots: HashMap<usize, u32>,
    joint_nodes: HashSet<usize>,
    node_parent: Vec<Option<usize>>,
    node_local_values: Vec<TransformValue>,
    node_local_mats: Vec<Mat4>,
    node_local_warnings: Vec<Option<String>>,
    node_world: Vec<Mat4>,
    next_id: u32,
    default_material: Option<String>,
    saw_camera: bool,
    saw_blend: bool,
    saw_double: bool,
    saw_emissive: bool,
    saw_spec_gloss: bool,
    saw_spec_gloss_texture: bool,
    triangles: usize,
}

impl<'a> Importer<'a> {
    fn new(
        document: &'a gltf::Document,
        buffers: &'a [gltf::buffer::Data],
        images: &'a [gltf::image::Data],
        output: &'a Path,
    ) -> Self {
        Self {
            document,
            buffers,
            images,
            output,
            warnings: Vec::new(),
            claimed: HashSet::new(),
            textures: HashMap::new(),
            material_guids: HashMap::new(),
            mesh_guids: HashMap::new(),
            nodes: Vec::new(),
            mesh_paths: BTreeMap::new(),
            material_paths: BTreeMap::new(),
            rig_paths: BTreeMap::new(),
            animation_paths: BTreeMap::new(),
            skin_infos: Vec::new(),
            skin_clips: HashMap::new(),
            animator_roots: HashMap::new(),
            joint_nodes: HashSet::new(),
            node_parent: Vec::new(),
            node_local_values: Vec::new(),
            node_local_mats: Vec::new(),
            node_local_warnings: Vec::new(),
            node_world: Vec::new(),
            next_id: 1,
            default_material: None,
            saw_camera: false,
            saw_blend: false,
            saw_double: false,
            saw_emissive: false,
            saw_spec_gloss: false,
            saw_spec_gloss_texture: false,
            triangles: 0,
        }
    }

    fn prepare_nodes(&mut self) -> Result<(), Error> {
        let count = self.document.nodes().len();
        self.node_parent = vec![None; count];
        for node in self.document.nodes() {
            for child in node.children() {
                self.node_parent[child.index()] = Some(node.index());
            }
        }
        self.node_local_values = Vec::with_capacity(count);
        self.node_local_mats = Vec::with_capacity(count);
        self.node_local_warnings = Vec::with_capacity(count);
        let mut local_warnings = Vec::new();
        for node in self.document.nodes() {
            let (value, warning) = transform_of(node.transform());
            let matrix = transform_matrix(&value);
            local_warnings.push(
                warning.map(|warning| format!("{}: {warning}", node.name().unwrap_or("node"))),
            );
            self.node_local_values.push(value);
            self.node_local_mats.push(matrix);
        }
        self.warnings.extend(local_warnings.into_iter().flatten());
        self.node_local_warnings = vec![None; count];
        let mut world = vec![Mat4::IDENTITY; count];
        let mut state = vec![0u8; count];
        for index in 0..count {
            resolve_world(index, &self.node_parent, &self.node_local_mats, &mut world, &mut state)?;
        }
        self.node_world = world;
        Ok(())
    }

    fn import_skins(&mut self) -> Result<(), Error> {
        let skins: Vec<_> = self.document.skins().collect();
        for skin in skins {
            let skin_info = self.build_skin(&skin)?;
            self.joint_nodes.extend(skin_info.node_to_joint.keys().copied());
            self.skin_infos.push(skin_info);
        }
        Ok(())
    }

    fn build_skin(&mut self, skin: &gltf::Skin<'_>) -> Result<SkinImport, Error> {
        let skin_index = skin.index();
        let joint_nodes: Vec<usize> = skin.joints().map(|node| node.index()).collect();
        if joint_nodes.is_empty() {
            return Err(Error::Import(format!("skin {skin_index} has no joints")));
        }
        let mut joint_set = HashMap::new();
        for (position, node) in joint_nodes.iter().enumerate() {
            if joint_set.insert(*node, position).is_some() {
                return Err(Error::Import(format!(
                    "skin {skin_index} lists node {node} twice"
                )));
            }
        }
        let mesh_world = self.mesh_world_for_skin(skin_index)?;
        let mesh_inverse = invert_matrix(mesh_world).ok_or_else(|| {
            Error::Import(format!("skin {skin_index} mesh transform is singular"))
        })?;
        let count = joint_nodes.len();
        let mut parent_pos = vec![None; count];
        for (position, node) in joint_nodes.iter().enumerate() {
            if let Some(parent) = self.node_parent[*node] {
                parent_pos[position] = joint_set.get(&parent).copied();
            }
        }
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
        let mut roots = Vec::new();
        for position in 0..count {
            match parent_pos[position] {
                Some(parent) => children[parent].push(position),
                None => roots.push(position),
            }
        }
        if roots.is_empty() {
            return Err(Error::Import(format!(
                "skin {skin_index} joint hierarchy has a cycle"
            )));
        }
        let synthetic = roots.len() > 1;
        let mut order: Vec<(Option<usize>, Option<usize>)> = Vec::with_capacity(count + 1);
        let mut visited = vec![false; count];
        fn visit(
            position: usize,
            parent_order: usize,
            children: &[Vec<usize>],
            visited: &mut [bool],
            order: &mut Vec<(Option<usize>, Option<usize>)>,
        ) -> Result<(), Error> {
            if visited[position] {
                return Err(Error::Import("skin joint hierarchy cycle".into()));
            }
            visited[position] = true;
            let current = order.len();
            order.push((Some(position), Some(parent_order)));
            for child in &children[position] {
                visit(*child, current, children, visited, order)?;
            }
            Ok(())
        }
        if synthetic {
            order.push((None, None));
            for root in roots {
                visit(root, 0, &children, &mut visited, &mut order)?;
            }
        } else {
            order.push((Some(roots[0]), None));
            visited[roots[0]] = true;
            let root_children = children[roots[0]].clone();
            for child in root_children {
                visit(child, 0, &children, &mut visited, &mut order)?;
            }
        }
        if visited.iter().any(|seen| !seen) {
            return Err(Error::Import(format!(
                "skin {skin_index} joint hierarchy has a cycle or disconnected joint"
            )));
        }

        let mut used_names = HashSet::new();
        if synthetic {
            used_names.insert("__root".to_string());
        }
        let mut names = Vec::with_capacity(order.len());
        for (position, _) in &order {
            match position {
                None => names.push("__root".to_string()),
                Some(position) => {
                    let node = self
                        .document
                        .nodes()
                        .nth(joint_nodes[*position])
                        .ok_or_else(|| Error::Import("skin joint node is missing".into()))?;
                    let raw = node
                        .name()
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("joint_{}", node.index()));
                    names.push(unique_joint_name(&raw, &mut used_names));
                }
            }
        }
        let mut joints = Vec::with_capacity(order.len());
        for (index, (position, parent_order)) in order.iter().enumerate() {
            let rest = match position {
                None => TransformValue::default(),
                Some(position) => {
                    let node_index = joint_nodes[*position];
                    if parent_pos[*position].is_some() {
                        self.node_local_values[node_index].clone()
                    } else {
                        let local_model = mesh_inverse * self.node_world[node_index];
                        let (value, warning) = decompose_matrix(mat4_columns(local_model));
                        if let Some(warning) = warning {
                            self.warnings.push(format!("{}: {warning}", names[index]));
                        }
                        value
                    }
                }
            };
            joints.push(JointDocument {
                name: names[index].clone(),
                parent: parent_order.map(|parent| names[parent].clone()),
                translation: rest.translation,
                rotation: rest.rotation,
                scale: rest.scale,
            });
        }
        let rig_name = skin
            .name()
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("rig_{skin_index}"));
        let guid = fresh_guid();
        let rig_document = RigDocument {
            version: animation_crate::RIG_DOCUMENT_VERSION,
            guid: guid.clone(),
            name: rig_name.clone(),
            joints,
        };
        let rig = rig_document
            .to_rig()
            .map_err(|err| Error::Import(format!("skin {skin_index}: {err}")))?;
        self.check_inverse_binds(skin, &rig, &joint_nodes, &order, mesh_world)?;

        let mut pos_to_dfs = vec![0usize; count];
        let mut node_to_joint = HashMap::new();
        for (dfs, (position, _)) in order.iter().enumerate() {
            if let Some(position) = position {
                pos_to_dfs[*position] = dfs;
                node_to_joint.insert(joint_nodes[*position], dfs);
            }
        }
        let first_joint = pos_to_dfs.first().copied().unwrap_or(0);
        let stem = sanitize(&rig_name, "rig");
        let stem = self.fresh_stem(&self.output.join("animation"), &stem, ".rig.ron", false);
        let relative = format!("animation/{stem}.rig.ron");
        let text = format_rig_document(&rig_document)
            .map_err(|err| Error::Import(err.to_string()))?;
        if let Some(parent) = self.output.join(&relative).parent() {
            fs::create_dir_all(parent).map_err(|err| Error::Import(err.to_string()))?;
        }
        crate::write_atomic(&self.output.join(&relative), text.as_bytes())
            .map_err(|err| Error::Import(err.to_string()))?;
        self.rig_paths.insert(guid.clone(), relative.clone());
        Ok(SkinImport {
            guid,
            name: rig_name,
            relative,
            rig,
            pos_to_dfs,
            node_to_joint,
            first_joint,
        })
    }

    fn check_inverse_binds(
        &mut self,
        skin: &gltf::Skin<'_>,
        rig: &Rig,
        joint_nodes: &[usize],
        order: &[(Option<usize>, Option<usize>)],
        mesh_world: Mat4,
    ) -> Result<(), Error> {
        let skin_index = skin.index();
        let matrices: Vec<[[f32; 4]; 4]> = {
            let reader = skin.reader(|buffer| Some(&self.buffers[buffer.index()]));
            match reader.read_inverse_bind_matrices() {
                Some(iter) => iter.collect(),
                None => vec![
                    [
                        [1.0, 0.0, 0.0, 0.0],
                        [0.0, 1.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                        [0.0, 0.0, 0.0, 1.0],
                    ];
                    joint_nodes.len()
                ],
            }
        };
        if matrices.len() != joint_nodes.len() {
            return Err(Error::Import(format!(
                "skin {skin_index} has {} inverse bind matrices for {} joints",
                matrices.len(),
                joint_nodes.len()
            )));
        }
        let rest_models = rig.rest_model_matrices();
        let mut pos_to_dfs = vec![0usize; joint_nodes.len()];
        for (dfs, (position, _)) in order.iter().enumerate() {
            if let Some(position) = position {
                pos_to_dfs[*position] = dfs;
            }
        }
        let mut mismatch = false;
        for (position, raw) in matrices.iter().enumerate() {
            if raw.iter().flatten().any(|value| !value.is_finite()) {
                return Err(Error::Import(format!(
                    "skin {skin_index} has a non-finite inverse bind matrix"
                )));
            }
            let dfs = pos_to_dfs[position];
            let model = model_to_mat4(&rest_models[dfs]);
            let inverse_bind = Mat4::from_cols_array_2d(raw) * mesh_world;
            let product = model * inverse_bind;
            let mut scale = 1.0f32;
            for value in model.to_cols_array() {
                scale = scale.max(value.abs());
            }
            for value in inverse_bind.to_cols_array() {
                scale = scale.max(value.abs());
            }
            let tolerance = 1.0e-4 * scale;
            let cols = product.to_cols_array_2d();
            for col in 0..4 {
                for row in 0..4 {
                    let expected = if col == row { 1.0 } else { 0.0 };
                    let value = cols[col][row];
                    if !value.is_finite() || (value - expected).abs() > tolerance {
                        mismatch = true;
                    }
                }
            }
        }
        if mismatch {
            let name = skin.name().unwrap_or("skin");
            self.warnings.push(format!(
                "skin {name}: inverse bind matrices do not match the rest pose; recomputed from the rest pose"
            ));
        }
        Ok(())
    }

    fn mesh_world_for_skin(&self, skin_index: usize) -> Result<Mat4, Error> {
        for node in self.document.nodes() {
            if node
                .skin()
                .is_some_and(|skin| skin.index() == skin_index)
                && node.mesh().is_some()
            {
                return Ok(self.node_world[node.index()]);
            }
        }
        Ok(Mat4::IDENTITY)
    }

    fn ensure_animator_root(&mut self, skin_index: usize) -> u32 {
        if let Some(id) = self.animator_roots.get(&skin_index) {
            return *id;
        }
        let id = self.alloc();
        let name = format!("{}_animator", self.skin_infos[skin_index].name);
        let mut animator = AnimatorValue::new(self.skin_infos[skin_index].guid.clone());
        animator.clip = self.skin_clips.get(&skin_index).cloned();
        self.nodes.push(Node {
            id,
            parent: None,
            name: Some(name),
            transform: TransformValue::default(),
            mesh: None,
            camera: None,
            light: None,
            environment: None,
            collider: None,
            rigid_body: None,
            character: None,
            script: None,
            audio_source: None,
            audio_listener: None,
            particle_emitter: None,
            animator: Some(animator),
            joint_attachment: None,
            extensions: Default::default(),
            prefab: None,
        });
        self.animator_roots.insert(skin_index, id);
        id
    }

    fn node(&mut self, parent: Option<u32>, node: &gltf::Node<'_>) -> Result<(), Error> {
        let node_index = node.index();
        if self.joint_nodes.contains(&node_index) {
            for child in node.children() {
                if !self.joint_nodes.contains(&child.index()) {
                    self.warnings.push(format!(
                        "node {} is parented to a joint and is imported as a separate entity",
                        child.name().unwrap_or("node")
                    ));
                }
                self.node(parent, &child)?;
            }
            return Ok(());
        }
        if node.camera().is_some() && !self.saw_camera {
            self.saw_camera = true;
            self.warnings.push("cameras are not imported".to_string());
        }
        let skin_index = node.skin().map(|skin| skin.index());
        let effective_parent = match skin_index {
            Some(skin) => Some(self.ensure_animator_root(skin)),
            None => parent,
        };
        let (transform, warning) = if skin_index.is_some() {
            let (value, warning) = decompose_matrix(mat4_columns(self.node_world[node_index]));
            (value, warning)
        } else {
            (self.node_local_values[node_index].clone(), None)
        };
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
        let kept = self.kept_primitives(mesh.as_ref(), &primitives, skin_index)?;
        let own_mesh = kept.len() == 1;
        let mesh_value = if own_mesh {
            let (index, guid) = &kept[0];
            Some(self.mesh_value(&primitives[*index], guid, skin_index)?)
        } else {
            None
        };
        self.nodes.push(Node {
            id,
            parent: effective_parent,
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
            audio_source: None,
            audio_listener: None,
            particle_emitter: None,
            animator: None,
            joint_attachment: None,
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
                let mesh = self.mesh_value(&primitives[*primitive_index], guid, skin_index)?;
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
                    audio_source: None,
                    audio_listener: None,
                    particle_emitter: None,
                    animator: None,
                    joint_attachment: None,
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
        skin: Option<usize>,
    ) -> Result<Vec<(usize, String)>, Error> {
        let Some(mesh) = mesh else {
            return Ok(Vec::new());
        };
        let mut kept = Vec::new();
        for (index, primitive) in primitives.iter().enumerate() {
            let Some(guid) = self.primitive(mesh, primitive, skin)? else {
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
        skin: Option<usize>,
    ) -> Result<Option<String>, Error> {
        let key = (mesh.index(), primitive.index(), skin);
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
        let vertex_count = positions.len();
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
        let skin_stream = match skin {
            Some(skin_index) => {
                let mut local_warnings = Vec::new();
                let stream = read_skin_stream(
                    primitive,
                    self.buffers,
                    &self.skin_infos[skin_index],
                    vertex_count,
                    key.0,
                    key.1,
                    &mut local_warnings,
                )?;
                self.warnings.extend(local_warnings);
                stream
            }
            None => None,
        };
        let Some(data) = MeshData::from_parts_with_skin(vertices, indices, skin_stream) else {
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

    fn import_animations(&mut self) -> Result<(), Error> {
        let animations: Vec<_> = self.document.animations().collect();
        let mut used_clip_names = HashSet::new();
        for animation in animations {
            let animation_index = animation.index();
            let animation_name = animation
                .name()
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("animation_{animation_index}"));
            if animation.channels().next().is_none() {
                return Err(Error::Import(format!(
                    "animation {animation_name:?} has no channels"
                )));
            }
            if animation.samplers().next().is_none() {
                return Err(Error::Import(format!(
                    "animation {animation_name:?} has no samplers"
                )));
            }
            let mut best: Option<(usize, usize)> = None;
            for (skin_index, skin) in self.skin_infos.iter().enumerate() {
                let mut count = 0usize;
                for channel in animation.channels() {
                    if channel.target().property() == gltf::animation::Property::MorphTargetWeights {
                        continue;
                    }
                    if skin
                        .node_to_joint
                        .contains_key(&channel.target().node().index())
                    {
                        count += 1;
                    }
                }
                if count > 0 && best.is_none_or(|(_, previous)| count > previous) {
                    best = Some((skin_index, count));
                }
            }
            let Some((skin_index, _)) = best else {
                self.warnings.push(format!(
                    "animation {animation_name:?} targets no rig joints and was skipped"
                ));
                continue;
            };

            let mut local_warnings = Vec::new();
            let converted = {
                let skin = &self.skin_infos[skin_index];
                build_animation_document(
                    &animation,
                    animation_index,
                    &animation_name,
                    skin,
                    &self.buffers,
                    &mut local_warnings,
                )
            };
            self.warnings.extend(local_warnings);
            let Some(mut document) = converted? else {
                continue;
            };
            document.name = unique_clip_name(&document.name, &mut used_clip_names);
            let rig = &self.skin_infos[skin_index].rig;
            let cooked = document
                .cook(rig)
                .map_err(|err| Error::Import(format!("animation {:?}: {err}", document.name)))?;
            for warning in cooked.warnings {
                self.warnings.push(format!(
                    "animation {:?}: {warning:?}",
                    document.name
                ));
            }
            let stem = sanitize(&document.name, "animation");
            let stem = self.fresh_stem(&self.output.join("animation"), &stem, ".anim.ron", false);
            let relative = format!("animation/{stem}.anim.ron");
            let text = format_clip_document(&document)
                .map_err(|err| Error::Import(err.to_string()))?;
            if let Some(parent) = self.output.join(&relative).parent() {
                fs::create_dir_all(parent).map_err(|err| Error::Import(err.to_string()))?;
            }
            crate::write_atomic(&self.output.join(&relative), text.as_bytes())
                .map_err(|err| Error::Import(err.to_string()))?;
            let guid = document.guid.clone();
            self.animation_paths.insert(guid.clone(), relative);
            self.skin_clips.entry(skin_index).or_insert_with(|| guid);
        }
        Ok(())
    }


    fn mesh_value(
        &mut self,
        primitive: &gltf::Primitive<'_>,
        guid: &str,
        _skin: Option<usize>,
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
        let spec_gloss = material.pbr_specular_glossiness();
        let sampler = self.sampler_of(&material);
        let (color, base_color_texture, metallic, roughness) = match &spec_gloss {
            Some(extension) => {
                if !self.saw_spec_gloss {
                    self.saw_spec_gloss = true;
                    self.warnings.push(
                        "specular-glossiness materials are converted to metallic-roughness"
                            .into(),
                    );
                }
                if extension.specular_glossiness_texture().is_some()
                    && !self.saw_spec_gloss_texture
                {
                    self.saw_spec_gloss_texture = true;
                    self.warnings
                        .push("specular-glossiness texture is not imported".into());
                }
                let diffuse = extension.diffuse_factor();
                let specular = extension.specular_factor();
                let glossiness = extension.glossiness_factor();
                let metallic = spec_gloss_metallic(diffuse, specular);
                let color = if metallic > 0.0 {
                    [specular[0], specular[1], specular[2], diffuse[3]]
                } else {
                    diffuse
                };
                (
                    color,
                    extension.diffuse_texture(),
                    metallic,
                    (1.0 - glossiness).clamp(0.0, 1.0),
                )
            }
            None => (
                pbr.base_color_factor(),
                pbr.base_color_texture(),
                pbr.metallic_factor(),
                pbr.roughness_factor(),
            ),
        };
        let albedo = self.material_texture(
            base_color_texture.as_ref(),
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
            color,
            albedo,
            sampler,
            metallic,
            roughness,
            alpha_cutoff,
            normal,
            orm,
            pinned: false,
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
            pinned: false,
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
        let spec_gloss = material.pbr_specular_glossiness();
        let spec_gloss_texture = spec_gloss.as_ref().and_then(|extension| {
            extension
                .diffuse_texture()
                .or_else(|| extension.specular_glossiness_texture())
        });
        let texture = spec_gloss_texture
            .or_else(|| pbr.base_color_texture())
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
        let prepare = match usage {
            TextureUsage::Color => texture::prepare_color_texture(&absolute),
            other => texture::prepare_texture(&absolute, other),
        };
        prepare?;
        let relative = format!("textures/{file_name}");
        self.textures.insert(key, relative.clone());
        Ok(Some(relative))
    }

    fn orm(&mut self, material: &gltf::Material<'_>) -> Result<Option<String>, Error> {
        let pbr = material.pbr_metallic_roughness();
        let mr = pbr
            .metallic_roughness_texture()
            .and_then(|info| self.decoded(info.texture().source().index()));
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
        let ao = occlusion.and_then(|info| self.decoded(info.texture().source().index()));
        if mr.is_none() && ao.is_none() && (strength - 1.0).abs() <= 1.0e-6 {
            let pixels = vec![[255, 255, 255, 255]];
            return Ok(Some(self.write_orm(material, 1, 1, &pixels)?));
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
        Ok(Some(self.write_orm(material, width, height, &pixels)?))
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
        texture::prepare_texture(&absolute, TextureUsage::Orm)?;
        Ok(material_relative(&format!("textures/{file_name}")))
    }

    fn decoded(&mut self, index: usize) -> Option<Decoded> {
        let image = self.images.get(index)?;
        match expand_image(image) {
            Ok((width, height, pixels, wide)) => {
                if wide {
                    self.warnings
                        .push(format!("image {index} was reduced to 8-bit channels"));
                }
                Some(Decoded {
                    width,
                    height,
                    pixels,
                })
            }
            Err(err) => {
                self.warnings.push(err);
                None
            }
        }
    }

    fn alloc(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn fresh_stem(&mut self, dir: &Path, stem: &str, ext: &str, sidecar: bool) -> String {
        let mut candidate = stem.to_string();
        let mut n = 2u32;
        loop {
            let file = format!("{candidate}{ext}");
            let key = file.to_lowercase();
            let extra = format!("{file}.import.ron");
            let blocked = self.claimed.contains(&key)
                || name_exists(dir, &file)
                || (sidecar
                    && (self.claimed.contains(&extra.to_lowercase()) || name_exists(dir, &extra)));
            if !blocked {
                self.claimed.insert(key);
                if sidecar {
                    self.claimed.insert(extra.to_lowercase());
                }
                return candidate;
            }
            candidate = format!("{stem}-{n}");
            n += 1;
        }
    }
}

/// A specular-glossiness material with black diffuse and non-black specular is metal;
/// anything else maps to a dielectric with diffuse as base color.
fn spec_gloss_metallic(diffuse: [f32; 4], specular: [f32; 3]) -> f32 {
    let diffuse_luminance =
        0.2126 * diffuse[0] + 0.7152 * diffuse[1] + 0.0722 * diffuse[2];
    let specular_max = specular[0].max(specular[1]).max(specular[2]);
    if diffuse_luminance <= 1.0e-4 && specular_max > 1.0e-4 {
        1.0
    } else {
        0.0
    }
}

fn transform_matrix(value: &TransformValue) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(value.scale),
        Quat::from_xyzw(
            value.rotation[0],
            value.rotation[1],
            value.rotation[2],
            value.rotation[3],
        ),
        Vec3::from_array(value.translation),
    )
}

fn mat4_columns(matrix: Mat4) -> [[f32; 4]; 4] {
    matrix.to_cols_array_2d()
}

fn invert_matrix(matrix: Mat4) -> Option<Mat4> {
    let determinant = matrix.determinant();
    if !determinant.is_finite() || determinant.abs() < 1.0e-12 {
        return None;
    }
    let inverse = matrix.inverse();
    inverse
        .to_cols_array()
        .iter()
        .all(|value| value.is_finite())
        .then_some(inverse)
}

fn model_to_mat4(model: &animation_crate::Mat4) -> Mat4 {
    Mat4::from_cols_array_2d(&model.cols)
}

fn resolve_world(
    index: usize,
    parent: &[Option<usize>],
    local: &[Mat4],
    world: &mut [Mat4],
    state: &mut [u8],
) -> Result<Mat4, Error> {
    if state[index] == 2 {
        return Ok(world[index]);
    }
    if state[index] == 1 {
        return Err(Error::Import("node hierarchy cycle".into()));
    }
    state[index] = 1;
    let value = match parent[index] {
        None => local[index],
        Some(parent_index) => {
            let parent_world = resolve_world(parent_index, parent, local, world, state)?;
            parent_world * local[index]
        }
    };
    world[index] = value;
    state[index] = 2;
    Ok(value)
}

fn truncate_name(name: &str, max_bytes: usize) -> String {
    let cleaned = name.replace('\0', "_");
    if cleaned.len() <= max_bytes {
        return cleaned;
    }
    let mut end = max_bytes;
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned[..end].to_string()
}

fn unique_joint_name(raw: &str, used: &mut HashSet<String>) -> String {
    let base = truncate_name(raw, 128);
    let base = if base.is_empty() {
        "joint".to_string()
    } else {
        base
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let tail = format!("#{suffix}");
        let keep = 128usize.saturating_sub(tail.len());
        let mut head = base.clone();
        while head.len() > keep {
            head.pop();
        }
        let candidate = format!("{head}{tail}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn unique_clip_name(raw: &str, used: &mut HashSet<String>) -> String {
    let base = truncate_name(raw, 128);
    let base = if base.is_empty() {
        "animation".to_string()
    } else {
        base
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let tail = format!("#{suffix}");
        let keep = 128usize.saturating_sub(tail.len());
        let mut head = base.clone();
        while head.len() > keep {
            head.pop();
        }
        let candidate = format!("{head}{tail}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn read_skin_stream(
    primitive: &gltf::Primitive<'_>,
    buffers: &[gltf::buffer::Data],
    skin: &SkinImport,
    vertex_count: usize,
    mesh_index: usize,
    primitive_index: usize,
    warnings: &mut Vec<String>,
) -> Result<Option<MeshSkin>, Error> {
    let label = format!("mesh {mesh_index} primitive {primitive_index}");
    let reader = primitive.reader(|buffer| Some(&buffers[buffer.index()]));
    let mut joint_sets = Vec::new();
    let mut weight_sets = Vec::new();
    for set in 0..8u32 {
        let joints = reader.read_joints(set);
        let weights = reader.read_weights(set);
        match (joints, weights) {
            (None, None) => break,
            (Some(joints), Some(weights)) => {
                let joints: Vec<[u16; 4]> = joints.into_u16().collect();
                let weights: Vec<[f32; 4]> = weights.into_f32().collect();
                if joints.len() != vertex_count || weights.len() != vertex_count {
                    return Err(Error::Import(format!(
                        "{label}: JOINTS_{set}/WEIGHTS_{set} count does not match vertex count"
                    )));
                }
                joint_sets.push(joints);
                weight_sets.push(weights);
            }
            _ => {
                return Err(Error::Import(format!(
                    "{label}: incomplete JOINTS_{set}/WEIGHTS_{set} pair"
                )));
            }
        }
    }
    if joint_sets.is_empty() {
        warnings.push(format!(
            "{label}: skinned primitive has no JOINTS_0/WEIGHTS_0; bound to the first joint"
        ));
        let joint = u16::try_from(skin.first_joint)
            .map_err(|_| Error::Import(format!("{label}: joint index exceeds u16")))?;
        let vertices = vec![
            SkinVertex {
                joints: [joint, 0, 0, 0],
                weights: [255, 0, 0, 0],
            };
            vertex_count
        ];
        return Ok(Some(MeshSkin {
            rig: AssetId::parse(&skin.guid).ok_or_else(|| Error::Import("invalid rig guid".into()))?,
            rig_hash: skin.rig.rig_hash(),
            joint_count: u16::try_from(skin.rig.joint_count())
                .map_err(|_| Error::Import("rig has too many joints".into()))?,
            vertices,
        }));
    }

    let mut vertices = Vec::with_capacity(vertex_count);
    let mut truncated = false;
    let mut hard_bound = false;
    for vertex in 0..vertex_count {
        let mut influences: Vec<(usize, f32)> = Vec::new();
        let mut first_joint: Option<usize> = None;
        for set in 0..joint_sets.len() {
            let joints = joint_sets[set][vertex];
            let weights = weight_sets[set][vertex];
            for slot in 0..4 {
                let raw_joint = joints[slot];
                if raw_joint as usize >= skin.pos_to_dfs.len() {
                    return Err(Error::Import(format!(
                        "{label}: vertex {vertex} joint index {raw_joint} is outside the skin"
                    )));
                }
                if first_joint.is_none() {
                    first_joint = Some(skin.pos_to_dfs[raw_joint as usize]);
                }
                let weight = weights[slot];
                if !weight.is_finite() {
                    return Err(Error::Import(format!(
                        "{label}: vertex {vertex} has a non-finite skin weight"
                    )));
                }
                let weight = weight.max(0.0);
                if weight == 0.0 {
                    continue;
                }
                let joint = skin.pos_to_dfs[raw_joint as usize];
                if let Some(existing) = influences.iter_mut().find(|(j, _)| *j == joint) {
                    existing.1 += weight;
                } else {
                    influences.push((joint, weight));
                }
            }
        }
        if influences.is_empty() {
            hard_bound = true;
            let joint = first_joint.unwrap_or(skin.first_joint);
            influences.push((joint, 1.0));
        }
        influences.sort_by(|left, right| {
            right
                .1
                .total_cmp(&left.1)
                .then_with(|| left.0.cmp(&right.0))
        });
        if influences.len() > 4 {
            truncated = true;
            influences.truncate(4);
        }
        let sum: f64 = influences.iter().map(|(_, weight)| f64::from(*weight)).sum();
        if !(sum > 0.0) {
            hard_bound = true;
            let joint = first_joint.unwrap_or(skin.first_joint);
            influences.clear();
            influences.push((joint, 1.0));
        }
        let sum: f64 = influences.iter().map(|(_, weight)| f64::from(*weight)).sum();
        let mut quantized: Vec<(usize, u8)> = influences
            .iter()
            .map(|(joint, weight)| {
                let raw = f64::from(*weight) / sum * 255.0;
                let floor = raw.floor().clamp(0.0, 255.0) as u8;
                (*joint, floor)
            })
            .collect();
        let assigned: u32 = quantized.iter().map(|(_, weight)| u32::from(*weight)).sum();
        let mut missing = 255u32.saturating_sub(assigned);
        if missing > 0 {
            let sum: f64 = influences.iter().map(|(_, weight)| f64::from(*weight)).sum();
            let mut order: Vec<(usize, usize, f64)> = influences
                .iter()
                .enumerate()
                .map(|(index, (joint, weight))| {
                    let raw = f64::from(*weight) / sum * 255.0;
                    let remainder = raw - raw.floor();
                    (index, *joint, remainder)
                })
                .collect();
            order.sort_by(|left, right| {
                right
                    .2
                    .total_cmp(&left.2)
                    .then_with(|| left.1.cmp(&right.1))
            });
            for (index, _, _) in order {
                if missing == 0 {
                    break;
                }
                if let Some(slot) = quantized.get_mut(index)
                    && slot.1 < 255
                {
                    slot.1 += 1;
                    missing -= 1;
                }
            }
        }
        let mut joints = [0u16; 4];
        let mut weights = [0u8; 4];
        for (slot, (joint, weight)) in quantized.iter().take(4).enumerate() {
            if *weight == 0 {
                continue;
            }
            joints[slot] = u16::try_from(*joint)
                .map_err(|_| Error::Import(format!("{label}: joint index exceeds u16")))?;
            weights[slot] = *weight;
        }
        vertices.push(SkinVertex { joints, weights });
    }
    if truncated {
        warnings.push(format!("{label}: more than 4 skin influences were truncated to the top 4"));
    }
    if hard_bound {
        warnings.push(format!(
            "{label}: vertices without skin weight were bound to a joint with weight 1"
        ));
    }
    Ok(Some(MeshSkin {
        rig: AssetId::parse(&skin.guid).ok_or_else(|| Error::Import("invalid rig guid".into()))?,
        rig_hash: skin.rig.rig_hash(),
        joint_count: u16::try_from(skin.rig.joint_count())
            .map_err(|_| Error::Import("rig has too many joints".into()))?,
        vertices,
    }))
}


struct ConvertedChannel {
    keys: ConvertedKeys,
    step: bool,
}

enum ConvertedKeys {
    Vector(Vec<(f32, [f32; 3])>),
    Rotation(Vec<(f32, [f32; 4])>),
}

fn normalize_key_times<T: Copy>(keys: Vec<(f32, T)>, duration: f32) -> Vec<(f32, T)> {
    let mut output: Vec<(f32, T)> = Vec::with_capacity(keys.len());
    for (time, value) in keys {
        let time = time.clamp(0.0, duration);
        match output.last_mut() {
            Some(last) if time <= last.0 => last.1 = value,
            _ => output.push((time, value)),
        }
    }
    output
}

fn build_animation_document(
    animation: &gltf::Animation<'_>,
    animation_index: usize,
    animation_name: &str,
    skin: &SkinImport,
    buffers: &[gltf::buffer::Data],
    warnings: &mut Vec<String>,
) -> Result<Option<ClipDocument>, Error> {
    let bake = BakeDocument::default();
    let mut tracks: BTreeMap<usize, TrackDocument> = BTreeMap::new();
    let mut duration = 0.0f32;
    for channel in animation.channels() {
        let target = channel.target();
        let property = target.property();
        let node = target.node();
        let node_name = node
            .name()
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("node_{}", node.index()));
        if property == gltf::animation::Property::MorphTargetWeights {
            warnings.push(format!(
                "animation {animation_name:?}: morph target weights on {node_name:?} are not imported"
            ));
            continue;
        }
        let Some(&joint) = skin.node_to_joint.get(&node.index()) else {
            warnings.push(format!(
                "animation {animation_name:?}: channel on {node_name:?} is outside rig {:?} and was ignored",
                skin.name
            ));
            continue;
        };
        let property_name = match property {
            gltf::animation::Property::Translation => "translation",
            gltf::animation::Property::Rotation => "rotation",
            gltf::animation::Property::Scale => "scale",
            gltf::animation::Property::MorphTargetWeights => unreachable!(),
        };
        let label = format!(
            "animation {animation_name:?} node {node_name:?} channel {property_name}"
        );
        let sampler = channel.sampler();
        let interpolation = sampler.interpolation();
        let inputs = channel
            .reader(|buffer| Some(&buffers[buffer.index()]))
            .read_inputs()
            .ok_or_else(|| Error::Import(format!("{label}: missing input sampler")))?;
        let times: Vec<f32> = inputs.collect();
        if times.is_empty() {
            return Err(Error::Import(format!("{label}: sampler has no keys")));
        }
        if times.iter().any(|time| !time.is_finite() || *time < 0.0) {
            return Err(Error::Import(format!(
                "{label}: input times must be finite and non-negative"
            )));
        }
        if times.windows(2).any(|pair| !(pair[1] > pair[0])) {
            return Err(Error::Import(format!(
                "{label}: input times must be strictly increasing"
            )));
        }
        let last = *times.last().unwrap_or(&0.0);
        if !(last > 0.0) {
            return Err(Error::Import(format!(
                "{label}: animation has zero duration"
            )));
        }
        duration = duration.max(last);
        let outputs = channel
            .reader(|buffer| Some(&buffers[buffer.index()]))
            .read_outputs()
            .ok_or_else(|| Error::Import(format!("{label}: missing output sampler")))?;
        let converted = convert_channel(property, interpolation, times, outputs, &bake, &label)?;
        let track = tracks.entry(joint).or_insert_with(|| TrackDocument {
            joint: skin.rig.name_of(joint).unwrap_or("").to_string(),
            translation: ChannelDocument::default(),
            rotation: ChannelDocument::default(),
            scale: ChannelDocument::default(),
        });
        let interpolation = if converted.step {
            InterpolationDocument::Step
        } else {
            InterpolationDocument::Linear
        };
        match (property, converted.keys) {
            (gltf::animation::Property::Translation, ConvertedKeys::Vector(keys)) => {
                if !track.translation.keys.is_empty() {
                    return Err(Error::Import(format!(
                        "{label}: duplicate translation channel for joint"
                    )));
                }
                track.translation = ChannelDocument {
                    interpolation,
                    keys: normalize_key_times(keys, duration)
                        .into_iter()
                        .map(|(time, value)| VectorKeyDocument { time, value })
                        .collect(),
                };
            }
            (gltf::animation::Property::Rotation, ConvertedKeys::Rotation(keys)) => {
                if !track.rotation.keys.is_empty() {
                    return Err(Error::Import(format!(
                        "{label}: duplicate rotation channel for joint"
                    )));
                }
                track.rotation = ChannelDocument {
                    interpolation,
                    keys: normalize_key_times(keys, duration)
                        .into_iter()
                        .map(|(time, value)| RotationKeyDocument { time, value })
                        .collect(),
                };
            }
            (gltf::animation::Property::Scale, ConvertedKeys::Vector(keys)) => {
                if !track.scale.keys.is_empty() {
                    return Err(Error::Import(format!(
                        "{label}: duplicate scale channel for joint"
                    )));
                }
                track.scale = ChannelDocument {
                    interpolation,
                    keys: normalize_key_times(keys, duration)
                        .into_iter()
                        .map(|(time, value)| VectorKeyDocument { time, value })
                        .collect(),
                };
            }
            _ => {
                return Err(Error::Import(format!(
                    "{label}: output type does not match the target property"
                )));
            }
        }
    }
    if tracks.is_empty() {
        return Ok(None);
    }
    if !duration.is_finite() {
        return Err(Error::Import(format!(
            "animation {animation_name:?}: non-finite duration"
        )));
    }
    let duration_units = animation_crate::det_math::round_ties_even_i64(
        f64::from(duration) * f64::from(TIME_HZ),
    );
    if duration_units < 1 {
        return Err(Error::Import(format!(
            "animation {animation_name:?}: duration {duration} is below one tick unit"
        )));
    }
    let rig_file = Path::new(&skin.relative)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("rig.rig.ron")
        .to_string();
    Ok(Some(ClipDocument {
        version: animation_crate::CLIP_DOCUMENT_VERSION,
        guid: fresh_guid(),
        name: if animation_name.is_empty() {
            format!("animation_{animation_index}")
        } else {
            animation_name.to_string()
        },
        rig: rig_file,
        duration,
        looping: Looping::Loop,
        root_motion: RootMotionMode::None,
        additive: false,
        additive_reference: None,
        bake,
        events: Vec::new(),
        tracks: tracks.into_values().collect(),
    }))
}

fn convert_channel(
    property: gltf::animation::Property,
    interpolation: gltf::animation::Interpolation,
    times: Vec<f32>,
    outputs: gltf::animation::util::ReadOutputs<'_>,
    bake: &BakeDocument,
    label: &str,
) -> Result<ConvertedChannel, Error> {
    match (property, outputs) {
        (gltf::animation::Property::Translation, gltf::animation::util::ReadOutputs::Translations(iter)) => {
            let values: Vec<[f32; 3]> = iter.collect();
            convert_vector_channel(times, values, interpolation, bake.translation_epsilon, label)
        }
        (gltf::animation::Property::Scale, gltf::animation::util::ReadOutputs::Scales(iter)) => {
            let values: Vec<[f32; 3]> = iter.collect();
            convert_vector_channel(times, values, interpolation, bake.translation_epsilon, label)
        }
        (gltf::animation::Property::Rotation, gltf::animation::util::ReadOutputs::Rotations(iter)) => {
            let values: Vec<[f32; 4]> = iter.into_f32().collect();
            convert_rotation_channel(times, values, interpolation, bake.rotation_epsilon_deg, label)
        }
        _ => Err(Error::Import(format!(
            "{label}: unsupported output type for target property"
        ))),
    }
}

fn validate_vec3(value: [f32; 3], label: &str) -> Result<F64s3, Error> {
    if value.iter().any(|component| !component.is_finite()) {
        return Err(Error::Import(format!("{label}: non-finite value")));
    }
    Ok([
        f64::from(value[0]),
        f64::from(value[1]),
        f64::from(value[2]),
    ])
}

type F64s3 = [f64; 3];
type F64s4 = [f64; 4];

fn convert_vector_channel(
    times: Vec<f32>,
    values: Vec<[f32; 3]>,
    interpolation: gltf::animation::Interpolation,
    tolerance: f32,
    label: &str,
) -> Result<ConvertedChannel, Error> {
    use gltf::animation::Interpolation;
    let cubic = matches!(interpolation, Interpolation::CubicSpline);
    let expected = if cubic { times.len() * 3 } else { times.len() };
    if values.len() != expected {
        return Err(Error::Import(format!(
            "{label}: output count {} does not match input count {} for {interpolation:?}",
            values.len(),
            times.len()
        )));
    }
    if cubic {
        let mut triples = Vec::with_capacity(times.len());
        for chunk in values.chunks_exact(3) {
            let in_tangent = validate_vec3(chunk[0], label)?;
            let value = validate_vec3(chunk[1], label)?;
            let out_tangent = validate_vec3(chunk[2], label)?;
            triples.push((in_tangent, value, out_tangent));
        }
        let keys = bake_cubic_vector(&times, &triples, f64::from(tolerance), label)?;
        Ok(ConvertedChannel {
            keys: ConvertedKeys::Vector(keys),
            step: false,
        })
    } else {
        let mut keys = Vec::with_capacity(times.len());
        for (time, value) in times.into_iter().zip(values) {
            validate_vec3(value, label)?;
            keys.push((time, value));
        }
        Ok(ConvertedChannel {
            keys: ConvertedKeys::Vector(keys),
            step: matches!(interpolation, Interpolation::Step),
        })
    }
}

fn normalize_quat4(value: [f32; 4], label: &str) -> Result<[f32; 4], Error> {
    if value.iter().any(|component| !component.is_finite()) {
        return Err(Error::Import(format!("{label}: non-finite quaternion")));
    }
    let length_sq = value.iter().map(|component| component * component).sum::<f32>();
    if !(length_sq > 1.0e-12) || !length_sq.is_finite() {
        return Err(Error::Import(format!("{label}: zero quaternion")));
    }
    let inverse = 1.0 / length_sq.sqrt();
    Ok([
        value[0] * inverse,
        value[1] * inverse,
        value[2] * inverse,
        value[3] * inverse,
    ])
}

fn quat_dot_f64(left: F64s4, right: F64s4) -> f64 {
    ((left[0] * right[0] + left[1] * right[1]) + left[2] * right[2]) + left[3] * right[3]
}

fn quat4_to_f64(value: [f32; 4]) -> F64s4 {
    [
        f64::from(value[0]),
        f64::from(value[1]),
        f64::from(value[2]),
        f64::from(value[3]),
    ]
}

fn convert_rotation_channel(
    times: Vec<f32>,
    values: Vec<[f32; 4]>,
    interpolation: gltf::animation::Interpolation,
    tolerance_deg: f32,
    label: &str,
) -> Result<ConvertedChannel, Error> {
    use gltf::animation::Interpolation;
    let cubic = matches!(interpolation, Interpolation::CubicSpline);
    let expected = if cubic { times.len() * 3 } else { times.len() };
    if values.len() != expected {
        return Err(Error::Import(format!(
            "{label}: output count {} does not match input count {} for {interpolation:?}",
            values.len(),
            times.len()
        )));
    }
    if cubic {
        let mut triples = Vec::with_capacity(times.len());
        let mut previous: Option<[f32; 4]> = None;
        for chunk in values.chunks_exact(3) {
            if chunk[0].iter().chain(chunk[2].iter()).any(|component| !component.is_finite()) {
                return Err(Error::Import(format!("{label}: non-finite tangent")));
            }
            let mut in_tangent = chunk[0];
            let mut value = normalize_quat4(chunk[1], label)?;
            let mut out_tangent = chunk[2];
            if let Some(prev) = previous
                && prev
                    .iter()
                    .zip(value.iter())
                    .map(|(a, b)| a * b)
                    .sum::<f32>()
                    < 0.0
            {
                for component in &mut value {
                    *component = -*component;
                }
                for component in &mut in_tangent {
                    *component = -*component;
                }
                for component in &mut out_tangent {
                    *component = -*component;
                }
            }
            previous = Some(value);
            triples.push((
                quat4_to_f64(in_tangent),
                quat4_to_f64(value),
                quat4_to_f64(out_tangent),
            ));
        }
        let keys = bake_cubic_rotation(&times, &triples, f64::from(tolerance_deg), label)?;
        Ok(ConvertedChannel {
            keys: ConvertedKeys::Rotation(keys),
            step: false,
        })
    } else {
        let mut keys = Vec::with_capacity(times.len());
        for (time, value) in times.into_iter().zip(values) {
            keys.push((time, normalize_quat4(value, label)?));
        }
        Ok(ConvertedChannel {
            keys: ConvertedKeys::Rotation(keys),
            step: matches!(interpolation, Interpolation::Step),
        })
    }
}

fn unit_of_time(time: f64) -> u32 {
    let units = animation_crate::det_math::round_ties_even_i64(time * f64::from(TIME_HZ));
    units.clamp(0, i64::from(u32::MAX)) as u32
}

fn time_of_unit(units: u32) -> f32 {
    (f64::from(units) / f64::from(TIME_HZ)) as f32
}

fn hermite_f64(v0: f64, b0: f64, a1: f64, v1: f64, dt: f64, s: f64) -> f64 {
    let s2 = s * s;
    let s3 = s2 * s;
    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h10 = s3 - 2.0 * s2 + s;
    let h01 = -2.0 * s3 + 3.0 * s2;
    let h11 = s3 - s2;
    h00 * v0 + dt * h10 * b0 + h01 * v1 + dt * h11 * a1
}

fn eval_vector(
    v0: F64s3,
    b0: F64s3,
    a1: F64s3,
    v1: F64s3,
    t0: f64,
    dt: f64,
    time: f64,
) -> F64s3 {
    let s = (time - t0) / dt;
    [
        hermite_f64(v0[0], b0[0], a1[0], v1[0], dt, s),
        hermite_f64(v0[1], b0[1], a1[1], v1[1], dt, s),
        hermite_f64(v0[2], b0[2], a1[2], v1[2], dt, s),
    ]
}

fn eval_quat(
    v0: F64s4,
    b0: F64s4,
    a1: F64s4,
    v1: F64s4,
    t0: f64,
    dt: f64,
    time: f64,
) -> F64s4 {
    let s = (time - t0) / dt;
    let mut out = [
        hermite_f64(v0[0], b0[0], a1[0], v1[0], dt, s),
        hermite_f64(v0[1], b0[1], a1[1], v1[1], dt, s),
        hermite_f64(v0[2], b0[2], a1[2], v1[2], dt, s),
        hermite_f64(v0[3], b0[3], a1[3], v1[3], dt, s),
    ];
    let length = quat_dot_f64(out, out).sqrt();
    if length > 1.0e-12 {
        for component in &mut out {
            *component /= length;
        }
    }
    out
}

fn cubic_poly_roots(a: f64, b: f64, c: f64) -> Vec<f64> {
    let mut roots = Vec::new();
    if a.abs() < 1.0e-14 {
        if b.abs() > 1.0e-14 {
            roots.push(-c / b);
        }
        return roots;
    }
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 {
        return roots;
    }
    let sqrt = discriminant.sqrt();
    roots.push((-b + sqrt) / (2.0 * a));
    roots.push((-b - sqrt) / (2.0 * a));
    roots
}

fn cubic_component_error(
    v0: f64,
    b0: f64,
    a1: f64,
    v1: f64,
    t0: f64,
    dt: f64,
    ta: f64,
    tb: f64,
) -> f64 {
    let va = hermite_f64(v0, b0, a1, v1, dt, (ta - t0) / dt);
    let vb = hermite_f64(v0, b0, a1, v1, dt, (tb - t0) / dt);
    let slope = (vb - va) / (tb - ta);
    let a = 2.0 * v0 - 2.0 * v1 + dt * (b0 + a1);
    let b = -3.0 * v0 + 3.0 * v1 - dt * (2.0 * b0 + a1);
    let c = dt * b0 - slope * dt;
    let d = v0 - (va + slope * (t0 - ta));
    let ua = (ta - t0) / dt;
    let ub = (tb - t0) / dt;
    let value = |u: f64| ((a * u + b) * u + c) * u + d;
    let mut error = value(ua).abs().max(value(ub).abs());
    let derivative_a = 3.0 * a;
    let derivative_b = 2.0 * b;
    for root in cubic_poly_roots(derivative_a, derivative_b, c) {
        if root >= ua && root <= ub {
            error = error.max(value(root).abs());
        }
    }
    error
}

fn vector_segment_error(
    v0: F64s3,
    b0: F64s3,
    a1: F64s3,
    v1: F64s3,
    t0: f64,
    dt: f64,
    ta: f64,
    tb: f64,
) -> f64 {
    let mut error = 0.0f64;
    for component in 0..3 {
        error = error.max(cubic_component_error(
            v0[component],
            b0[component],
            a1[component],
            v1[component],
            t0,
            dt,
            ta,
            tb,
        ));
    }
    error
}

#[allow(clippy::too_many_arguments)]
fn bake_vector_segment(
    v0: F64s3,
    b0: F64s3,
    a1: F64s3,
    v1: F64s3,
    t0: f64,
    dt: f64,
    ua: u32,
    ub: u32,
    depth: u32,
    tolerance: f64,
    output: &mut Vec<(u32, [f32; 3])>,
    label: &str,
) -> Result<(), Error> {
    let ta = f64::from(ua) / f64::from(TIME_HZ);
    let tb = f64::from(ub) / f64::from(TIME_HZ);
    let error = vector_segment_error(v0, b0, a1, v1, t0, dt, ta, tb);
    if error <= tolerance {
        let value = eval_vector(v0, b0, a1, v1, t0, dt, tb);
        output.push((
            ub,
            [
                value[0] as f32,
                value[1] as f32,
                value[2] as f32,
            ],
        ));
        return Ok(());
    }
    if depth >= MAX_BAKE_DEPTH || ub.saturating_sub(ua) <= 1 {
        return Err(Error::Import(format!(
            "{label}: cubic spline exceeds the bake tolerance at {:.6}s",
            tb
        )));
    }
    let mid = ua + (ub - ua) / 2;
    if mid == ua || mid == ub {
        return Err(Error::Import(format!(
            "{label}: cubic spline bake step cannot be split at {:.6}s",
            tb
        )));
    }
    bake_vector_segment(
        v0, b0, a1, v1, t0, dt, ua, mid, depth + 1, tolerance, output, label,
    )?;
    bake_vector_segment(
        v0, b0, a1, v1, t0, dt, mid, ub, depth + 1, tolerance, output, label,
    )
}

fn bake_cubic_vector(
    times: &[f32],
    triples: &[(F64s3, F64s3, F64s3)],
    tolerance: f64,
    label: &str,
) -> Result<Vec<(f32, [f32; 3])>, Error> {
    let mut output: Vec<(u32, [f32; 3])> = Vec::new();
    let first_iter = times.iter().copied().map(f64::from);
    if let (Some(&t0), Some(&(_, v0, _))) = (
        first_iter.clone().next().as_ref(),
        triples.first(),
    ) {
        let units = unit_of_time(t0);
        output.push((
            units,
            [v0[0] as f32, v0[1] as f32, v0[2] as f32],
        ));
    }
    for index in 0..triples.len().saturating_sub(1) {
        let t0 = f64::from(times[index]);
        let t1 = f64::from(times[index + 1]);
        let dt = t1 - t0;
        if !(dt > 0.0) {
            continue;
        }
        let u0 = unit_of_time(t0);
        let u1 = unit_of_time(t1);
        if u1 <= u0 {
            continue;
        }
        let (_, v0, b0) = triples[index];
        let (a1, v1, _) = triples[index + 1];
        let start = output
            .last()
            .map_or(u0, |(last, _)| (*last).max(u0));
        if start >= u1 {
            continue;
        }
        if start == u0 && index > 0 {
            let value = eval_vector(v0, b0, a1, v1, t0, dt, f64::from(u0) / f64::from(TIME_HZ));
            if let Some(last) = output.last_mut()
                && last.0 == u0
            {
                last.1 = [value[0] as f32, value[1] as f32, value[2] as f32];
            }
        }
        let mut segment = Vec::new();
        bake_vector_segment(
            v0, b0, a1, v1, t0, dt, start, u1, 0, tolerance, &mut segment, label,
        )?;
        for (units, value) in segment {
            push_baked_key(&mut output, units, value);
        }
    }
    if output.is_empty() {
        return Err(Error::Import(format!("{label}: sampler has no keys")));
    }
    Ok(convert_baked_vector(output))
}

fn push_baked_key<T: PartialEq>(output: &mut Vec<(u32, T)>, units: u32, value: T) {
    match output.last_mut() {
        Some(last) if last.0 == units => last.1 = value,
        Some(last) if last.0 > units => {}
        _ => output.push((units, value)),
    }
}

fn convert_baked_vector(output: Vec<(u32, [f32; 3])>) -> Vec<(f32, [f32; 3])> {
    output
        .into_iter()
        .map(|(units, value)| (time_of_unit(units), value))
        .collect()
}

fn rotate_shortest_lerp(a: F64s4, b: F64s4, s: f64) -> F64s4 {
    let dot = quat_dot_f64(a, b);
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let mut out = [0.0; 4];
    for index in 0..4 {
        out[index] = a[index] * (1.0 - s) + b[index] * sign * s;
    }
    let length = quat_dot_f64(out, out).sqrt();
    if length > 1.0e-12 {
        for component in &mut out {
            *component /= length;
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn rotation_segment_error(
    v0: F64s4,
    b0: F64s4,
    a1: F64s4,
    v1: F64s4,
    t0: f64,
    dt: f64,
    ta: f64,
    tb: f64,
) -> f64 {
    let va = eval_quat(v0, b0, a1, v1, t0, dt, ta);
    let vb = eval_quat(v0, b0, a1, v1, t0, dt, tb);
    let mut max_angle = 0.0f64;
    for step in 0..=32 {
        let s = f64::from(step) / 32.0;
        let time = ta + (tb - ta) * s;
        let curve = eval_quat(v0, b0, a1, v1, t0, dt, time);
        let linear = rotate_shortest_lerp(va, vb, s);
        let dot = quat_dot_f64(curve, linear).abs().min(1.0);
        let angle = 2.0 * dot.acos();
        max_angle = max_angle.max(angle);
    }
    max_angle
}

#[allow(clippy::too_many_arguments)]
fn bake_rotation_segment(
    v0: F64s4,
    b0: F64s4,
    a1: F64s4,
    v1: F64s4,
    t0: f64,
    dt: f64,
    ua: u32,
    ub: u32,
    depth: u32,
    tolerance: f64,
    output: &mut Vec<(u32, [f32; 4])>,
    label: &str,
) -> Result<(), Error> {
    let ta = f64::from(ua) / f64::from(TIME_HZ);
    let tb = f64::from(ub) / f64::from(TIME_HZ);
    let error = rotation_segment_error(v0, b0, a1, v1, t0, dt, ta, tb);
    if error <= tolerance {
        let value = eval_quat(v0, b0, a1, v1, t0, dt, tb);
        output.push((
            ub,
            [
                value[0] as f32,
                value[1] as f32,
                value[2] as f32,
                value[3] as f32,
            ],
        ));
        return Ok(());
    }
    if depth >= MAX_BAKE_DEPTH || ub.saturating_sub(ua) <= 1 {
        return Err(Error::Import(format!(
            "{label}: cubic rotation spline exceeds the bake tolerance at {:.6}s",
            tb
        )));
    }
    let mid = ua + (ub - ua) / 2;
    if mid == ua || mid == ub {
        return Err(Error::Import(format!(
            "{label}: cubic rotation bake step cannot be split at {:.6}s",
            tb
        )));
    }
    bake_rotation_segment(
        v0, b0, a1, v1, t0, dt, ua, mid, depth + 1, tolerance, output, label,
    )?;
    bake_rotation_segment(
        v0, b0, a1, v1, t0, dt, mid, ub, depth + 1, tolerance, output, label,
    )
}

fn bake_cubic_rotation(
    times: &[f32],
    triples: &[(F64s4, F64s4, F64s4)],
    tolerance_deg: f64,
    label: &str,
) -> Result<Vec<(f32, [f32; 4])>, Error> {
    let tolerance = tolerance_deg.to_radians();
    let mut output: Vec<(u32, [f32; 4])> = Vec::new();
    if let (Some(&first_time), Some(&(_, first_value, _))) =
        (times.first(), triples.first())
    {
        let units = unit_of_time(f64::from(first_time));
        output.push((
            units,
            [
                first_value[0] as f32,
                first_value[1] as f32,
                first_value[2] as f32,
                first_value[3] as f32,
            ],
        ));
    }
    for index in 0..triples.len().saturating_sub(1) {
        let t0 = f64::from(times[index]);
        let t1 = f64::from(times[index + 1]);
        let dt = t1 - t0;
        if !(dt > 0.0) {
            continue;
        }
        let u0 = unit_of_time(t0);
        let u1 = unit_of_time(t1);
        if u1 <= u0 {
            continue;
        }
        let (_, v0, b0) = triples[index];
        let (a1, v1, _) = triples[index + 1];
        let start = output.last().map_or(u0, |(last, _)| (*last).max(u0));
        if start >= u1 {
            continue;
        }
        if start == u0 && index > 0 {
            let value = eval_quat(v0, b0, a1, v1, t0, dt, f64::from(u0) / f64::from(TIME_HZ));
            if let Some(last) = output.last_mut()
                && last.0 == u0
            {
                last.1 = [
                    value[0] as f32,
                    value[1] as f32,
                    value[2] as f32,
                    value[3] as f32,
                ];
            }
        }
        let mut segment = Vec::new();
        bake_rotation_segment(
            v0, b0, a1, v1, t0, dt, start, u1, 0, tolerance, &mut segment, label,
        )?;
        for (units, value) in segment {
            push_baked_key(&mut output, units, value);
        }
    }
    if output.is_empty() {
        return Err(Error::Import(format!("{label}: sampler has no keys")));
    }
    Ok(output
        .into_iter()
        .map(|(units, value)| (time_of_unit(units), value))
        .collect())
}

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









#[cfg(test)]
#[path = "gltf/phase7_tests.rs"]
mod phase7_tests;
