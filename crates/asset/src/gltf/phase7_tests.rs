use std::fs;

struct Bin {
    bytes: Vec<u8>,
    accessors: Vec<String>,
    views: Vec<String>,
}

impl Bin {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            accessors: Vec::new(),
            views: Vec::new(),
        }
    }

    fn align(&mut self, align: usize) {
        while self.bytes.len() % align != 0 {
            self.bytes.push(0);
        }
    }

    fn add_raw(
        &mut self,
        bytes: &[u8],
        component: u32,
        count: usize,
        kind: &str,
        minmax: &str,
    ) -> usize {
        self.align(4);
        let offset = self.bytes.len();
        self.bytes.extend_from_slice(bytes);
        let view = self.views.len();
        self.views.push(format!(
            r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{}}}"#,
            bytes.len()
        ));
        let accessor = self.accessors.len();
        self.accessors.push(format!(
            r#"{{"bufferView":{view},"componentType":{component},"count":{count},"type":"{kind}"{minmax}}}"#
        ));
        accessor
    }

    fn f32s(&mut self, values: &[f32], kind: &str, count: usize) -> usize {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for value in values {
            bytes.extend(value.to_le_bytes());
        }
        self.add_raw(&bytes, 5126, count, kind, "")
    }

    fn u16s(&mut self, values: &[u16], kind: &str, count: usize) -> usize {
        let mut bytes = Vec::with_capacity(values.len() * 2);
        for value in values {
            bytes.extend(value.to_le_bytes());
        }
        self.add_raw(&bytes, 5123, count, kind, "")
    }

    fn positions(&mut self, points: &[[f32; 3]]) -> usize {
        let flat: Vec<f32> = points.iter().flat_map(|point| *point).collect();
        let min_x = points.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
        let min_y = points.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
        let min_z = points.iter().map(|p| p[2]).fold(f32::INFINITY, f32::min);
        let max_x = points.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max);
        let max_y = points.iter().map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max);
        let max_z = points.iter().map(|p| p[2]).fold(f32::NEG_INFINITY, f32::max);
        let minmax = format!(
            r#","min":[{min_x},{min_y},{min_z}],"max":[{max_x},{max_y},{max_z}]"#
        );
        self.align(4);
        let offset = self.bytes.len();
        let mut bytes = Vec::with_capacity(flat.len() * 4);
        for value in &flat {
            bytes.extend(value.to_le_bytes());
        }
        self.bytes.extend_from_slice(&bytes);
        let view = self.views.len();
        self.views.push(format!(
            r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{}}}"#,
            bytes.len()
        ));
        let accessor = self.accessors.len();
        self.accessors.push(format!(
            r#"{{"bufferView":{view},"componentType":5126,"count":{},"type":"VEC3"{minmax}}}"#,
            points.len()
        ));
        accessor
    }

    fn finish(&self) -> String {
        let accessors = self.accessors.join(",");
        let views = self.views.join(",");
        format!(
            r#"{{"asset":{{"version":"2.0"}},{{BODY}},"accessors":[{accessors}],"bufferViews":[{views}],"buffers":[{{"byteLength":{}}}]}}"#,
            self.bytes.len()
        )
    }
}

fn finish(bin: &Bin, body: &str) -> String {
    bin.finish().replace("{BODY}", body)
}

fn write_glb(root: &std::path::Path, name: &str, json: &str, bin: &[u8]) -> std::path::PathBuf {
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
    let path = root.join(name);
    fs::write(&path, bytes).unwrap();
    path
}

fn identity_matrix() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn translation_matrix(y: f32) -> [[f32; 4]; 4] {
    let mut matrix = identity_matrix();
    matrix[3][1] = y;
    matrix
}

fn flatten_matrix(matrix: [[f32; 4]; 4]) -> [f32; 16] {
    let mut out = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = matrix[col][row];
        }
    }
    out
}

fn flat_matrices(matrices: &[[[f32; 4]; 4]]) -> Vec<f32> {
    matrices
        .iter()
        .flat_map(|matrix| flatten_matrix(*matrix))
        .collect()
}

fn temp_root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "engine-gltf-phase7-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

fn chain_nodes(joints: usize) -> String {
    let mut nodes = Vec::new();
    for index in 0..joints {
        let children = if index + 1 < joints {
            format!(r#","children":[{}]"#, index + 2)
        } else {
            String::new()
        };
        nodes.push(format!(
            r#"{{"name":"j{index}","translation":[0.0,1.0,0.0]{children}}}"#
        ));
    }
    nodes.join(",")
}

fn write_skinned_source(root: &std::path::Path, name: &str, joints: usize, sets: usize, zero: bool) -> std::path::PathBuf {
    let mut bin = Bin::new();
    let positions = bin.positions(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]);
    let indices = bin.u16s(&[0, 1, 0], "SCALAR", 3);
    let mut joint_attrs = String::new();
    for set in 0..sets {
        let mut joint_values = Vec::new();
        let mut weight_values = Vec::new();
        for vertex in 0..2 {
            for slot in 0..4 {
                let joint = if vertex == 0 {
                    (set * 4 + slot) % joints
                } else {
                    0
                };
                joint_values.push(joint as u16);
                let weight = if vertex == 1 && zero {
                    0.0
                } else if vertex == 1 {
                    if set == 0 && slot == 0 { 1.0 } else { 0.0 }
                } else if set == 0 && slot == 0 {
                    0.4
                } else if set == 0 {
                    0.15
                } else if slot == 0 {
                    0.1
                } else {
                    0.0
                };
                weight_values.push(weight);
            }
        }
        let j = bin.u16s(&joint_values, "VEC4", 2);
        let w = bin.f32s(&weight_values, "VEC4", 2);
        joint_attrs.push_str(&format!(
            r#","JOINTS_{set}":{j},"WEIGHTS_{set}":{w}"#
        ));
    }
    let ibms: Vec<[[f32; 4]; 4]> = (0..joints)
        .map(|index| translation_matrix(-(index as f32)))
        .collect();
    let ibm = bin.f32s(&flat_matrices(&ibms), "MAT4", joints);
    let joint_nodes: Vec<usize> = (1..=joints).collect();
    let body = format!(
        r#""scene":0,"scenes":[{{"nodes":[0,1]}}],
        "nodes":[{{"name":"Mesh","mesh":0,"skin":0}},{}],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{positions}{joint_attrs}}},"indices":{indices}}}]}}],
        "skins":[{{"name":"hero","joints":{joint_nodes:?},"inverseBindMatrices":{ibm}}}]"#,
        chain_nodes(joints)
    );
    let json = finish(&bin, &body);
    write_glb(root, name, &json, &bin.bytes)
}

#[test]
fn imports_a_three_joint_chain_with_animations_and_a_skinned_mesh() {
    let root = temp_root("chain");
    let mut bin = Bin::new();
    let positions = bin.positions(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    let indices = bin.u16s(&[0, 1, 2], "SCALAR", 3);
    let joints = bin.u16s(
        &[0, 1, 2, 0, 0, 1, 2, 0, 1, 2, 0, 0],
        "VEC4",
        3,
    );
    let weights = bin.f32s(
        &[
            0.7, 0.2, 0.1, 0.0, 1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0,
        ],
        "VEC4",
        3,
    );
    let ibm = bin.f32s(
        &flat_matrices(&[
            identity_matrix(),
            translation_matrix(-1.0),
            translation_matrix(-2.0),
        ]),
        "MAT4",
        3,
    );
    let times = bin.f32s(&[0.0, 1.0], "SCALAR", 2);
    let linear_t = bin.f32s(&[0.0, 0.0, 0.0, 0.0, 2.0, 0.0], "VEC3", 2);
    let step_s = bin.f32s(&[1.0, 1.0, 1.0, 2.0, 2.0, 2.0], "VEC3", 2);
    let cubic_values = bin.f32s(
        &[
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
            0.0, 0.0,
        ],
        "VEC3",
        6,
    );
    let rot_times = bin.f32s(&[0.0, 0.5], "SCALAR", 2);
    let half = (0.5f32).sqrt();
    let rot_values = bin.f32s(&[0.0, 0.0, 0.0, 1.0, half, 0.0, 0.0, half], "VEC4", 2);
    let weight_values = bin.f32s(&[0.0, 1.0], "SCALAR", 2);
    let body = format!(
        r#""scene":0,"scenes":[{{"nodes":[0,1]}}],
        "nodes":[
          {{"name":"Mesh","mesh":0,"skin":0}},
          {{"name":"root","children":[2]}},
          {{"name":"mid","translation":[0,1,0],"children":[3]}},
          {{"name":"tip","translation":[0,1,0]}}
        ],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{positions},"JOINTS_0":{joints},"WEIGHTS_0":{weights}}},"indices":{indices}}}]}}],
        "skins":[{{"name":"hero","joints":[1,2,3],"inverseBindMatrices":{ibm}}}],
        "animations":[
          {{"name":"walk","channels":[
            {{"sampler":0,"target":{{"node":2,"path":"translation"}}}},
            {{"sampler":1,"target":{{"node":3,"path":"scale"}}}},
            {{"sampler":2,"target":{{"node":3,"path":"translation"}}}},
            {{"sampler":3,"target":{{"node":3,"path":"rotation"}}}},
            {{"sampler":4,"target":{{"node":2,"path":"weights"}}}}
          ],"samplers":[
            {{"input":{times},"output":{linear_t},"interpolation":"LINEAR"}},
            {{"input":{times},"output":{step_s},"interpolation":"STEP"}},
            {{"input":{times},"output":{cubic_values},"interpolation":"CUBICSPLINE"}},
            {{"input":{rot_times},"output":{rot_values},"interpolation":"LINEAR"}},
            {{"input":{times},"output":{weight_values},"interpolation":"LINEAR"}}
          ]}},
          {{"name":"walk","channels":[
            {{"sampler":0,"target":{{"node":3,"path":"translation"}}}}
          ],"samplers":[
            {{"input":{times},"output":{linear_t},"interpolation":"LINEAR"}}
          ]}}
        ]"#
    );
    let json = finish(&bin, &body);
    let source = write_glb(&root, "chain.glb", &json, &bin.bytes);
    let output = root.join("out");
    let report = crate::import_model(&source, &output).unwrap();
    assert!(!report.warnings.iter().any(|warning| warning.contains("inverse bind")));
    assert!(report.warnings.iter().any(|warning| warning.contains("morph") || warning.contains("weights")));
    let document = crate::parse_document(&fs::read_to_string(&report.scene).unwrap()).unwrap();
    assert_eq!(document.rigs.len(), 1);
    assert_eq!(document.animations.len(), 2);
    let (rig_guid, rig_path) = document.rigs.iter().next().unwrap();
    let rig_doc = crate::rig::load_rig(&output.join(rig_path)).unwrap();
    let names: Vec<&str> = rig_doc.joints.iter().map(|joint| joint.name.as_str()).collect();
    assert_eq!(names, vec!["root", "mid", "tip"]);
    assert_eq!(rig_doc.joints[1].parent.as_deref(), Some("root"));
    assert_eq!(rig_doc.joints[2].parent.as_deref(), Some("mid"));
    assert_eq!(rig_doc.joints[1].translation, [0.0, 1.0, 0.0]);
    let rig = rig_doc.to_rig().unwrap();

    let animator_root = document
        .nodes
        .iter()
        .find(|node| node.animator.is_some())
        .expect("animator root");
    assert_eq!(animator_root.animator.as_ref().unwrap().rig, *rig_guid);
    assert!(!document.nodes.iter().any(|node| node.name.as_deref() == Some("root")));
    let mesh_node = document
        .nodes
        .iter()
        .find(|node| node.mesh.is_some())
        .expect("mesh node");
    assert_eq!(mesh_node.parent, Some(animator_root.id));
    let mesh_guid = mesh_node.mesh.as_ref().unwrap().source.clone().unwrap();
    let mesh = crate::read_mesh(&output.join(&document.meshes[&mesh_guid])).unwrap();
    let skin = mesh.skin.as_ref().expect("skin stream");
    assert_eq!(skin.rig, scene::AssetId::parse(rig_guid).unwrap());
    assert_eq!(skin.rig_hash, rig.rig_hash());
    assert_eq!(skin.joint_count, 3);
    assert_eq!(skin.vertices.len(), 3);
    assert_eq!(skin.vertices.iter().map(|v| v.weights.iter().map(|w| *w as u32).sum::<u32>()).collect::<Vec<_>>(), vec![255, 255, 255]);
    assert_eq!(skin.vertices[1].weights, [255, 0, 0, 0]);
    assert_eq!(skin.vertices[1].joints[0], 0);

    let mut clip_names = Vec::new();
    for (guid, path) in &document.animations {
        let clip_doc = crate::animation::load_clip(&output.join(path)).unwrap();
        clip_names.push(clip_doc.name.clone());
        assert!(!clip_doc.tracks.is_empty());
        let cooked = {
            let _guard = crate::lock_file_ops();
            crate::animation::ensure_cooked(&output.join(path)).unwrap()
        };
        let clip = crate::animation::load_cooked(&cooked.anim).unwrap();
        assert_eq!(clip.rig_hash(), rig.rig_hash());
        assert_eq!(clip.joint_count(), 3);
        let _ = guid;
        if clip_doc.name == "walk" {
            let track = clip_doc
                .tracks
                .iter()
                .find(|track| track.joint == "mid")
                .expect("mid track");
            assert_eq!(track.translation.keys.len(), 2);
            assert_eq!(track.translation.keys[1].value, [0.0, 2.0, 0.0]);
            let scale_track = clip_doc
                .tracks
                .iter()
                .find(|track| track.joint == "tip")
                .expect("tip track");
            assert_eq!(scale_track.scale.interpolation, animation_crate::InterpolationDocument::Step);
            assert!(scale_track.translation.keys.len() > 2);
            assert_eq!(scale_track.rotation.keys.len(), 2);
        }
    }
    clip_names.sort();
    assert_eq!(clip_names, vec!["walk".to_string(), "walk#2".to_string()]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn imports_cubic_spline_by_baking_and_multiple_roots_with_a_synthetic_root() {
    let root = temp_root("cubic");
    let mut bin = Bin::new();
    let positions = bin.positions(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]);
    let indices = bin.u16s(&[0, 1, 0], "SCALAR", 3);
    let joints = bin.u16s(&[0, 0, 1, 0, 0, 1, 0, 0], "VEC4", 2);
    let weights = bin.f32s(&[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0], "VEC4", 2);
    let times = bin.f32s(&[0.0, 1.0], "SCALAR", 2);
    let cubic = bin.f32s(
        &[
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
            0.0, 0.0,
        ],
        "VEC3",
        6,
    );
    // Two independent roots under the skin: no inverseBindMatrices, so the import warns and
    // recomputes the bind pose from the rest pose.
    let body = format!(
        r#""scene":0,"scenes":[{{"nodes":[0,1,2,3]}}],
        "nodes":[
          {{"name":"Mesh","mesh":0,"skin":0}},
          {{"name":"left","translation":[1.0,0.0,0.0]}},
          {{"name":"right","translation":[-1.0,0.0,0.0]}},
          {{"name":"outside"}}
        ],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{positions},"JOINTS_0":{joints},"WEIGHTS_0":{weights}}},"indices":{indices}}}]}}],
        "skins":[{{"name":"pair","joints":[1,2]}}],
        "animations":[
          {{"name":"curve","channels":[
            {{"sampler":0,"target":{{"node":1,"path":"translation"}}}},
            {{"sampler":0,"target":{{"node":3,"path":"translation"}}}}
          ],"samplers":[
            {{"input":{times},"output":{cubic},"interpolation":"CUBICSPLINE"}}
          ]}}
        ]"#
    );
    let json = finish(&bin, &body);
    let source = write_glb(&root, "cubic.glb", &json, &bin.bytes);
    let output = root.join("out");
    let report = crate::import_model(&source, &output).unwrap();
    assert!(report.warnings.iter().any(|warning| warning.contains("inverse bind")));
    assert!(report.warnings.iter().any(|warning| warning.contains("outside rig")));
    let document = crate::parse_document(&fs::read_to_string(&report.scene).unwrap()).unwrap();
    let (_, rig_path) = document.rigs.iter().next().unwrap();
    let rig_doc = crate::rig::load_rig(&output.join(rig_path)).unwrap();
    let names: Vec<&str> = rig_doc.joints.iter().map(|joint| joint.name.as_str()).collect();
    assert_eq!(names, vec!["__root", "left", "right"]);
    assert_eq!(rig_doc.joints[0].translation, [0.0, 0.0, 0.0]);
    assert_eq!(rig_doc.joints[1].parent.as_deref(), Some("__root"));
    let (_, anim_path) = document.animations.iter().next().unwrap();
    let clip_doc = crate::animation::load_clip(&output.join(anim_path)).unwrap();
    let track = clip_doc
        .tracks
        .iter()
        .find(|track| track.joint == "left")
        .unwrap();
    assert!(track.translation.keys.len() > 2, "cubic channel is adaptively baked");
    assert_eq!(track.translation.keys.last().unwrap().value[1], 1.0);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn influence_quantization_truncation_and_zero_weights_warn() {
    let root = temp_root("weights");
    let source = write_skinned_source(&root, "weights.glb", 5, 2, true);
    let output = root.join("out");
    let report = crate::import_model(&source, &output).unwrap();
    assert!(report.warnings.iter().any(|warning| warning.contains("top 4")));
    assert!(report.warnings.iter().any(|warning| warning.contains("without skin weight")));
    let document = crate::parse_document(&fs::read_to_string(&report.scene).unwrap()).unwrap();
    let mesh_node = document.nodes.iter().find(|node| node.mesh.is_some()).unwrap();
    let guid = mesh_node.mesh.as_ref().unwrap().source.clone().unwrap();
    let mesh = crate::read_mesh(&output.join(&document.meshes[&guid])).unwrap();
    let skin = mesh.skin.as_ref().unwrap();
    assert_eq!(skin.joint_count, 5);
    assert_eq!(skin.vertices[0].weights.iter().map(|w| *w as u32).sum::<u32>(), 255);
    assert!(skin.vertices[0].weights.iter().all(|weight| *weight > 0));
    assert_eq!(skin.vertices[1].weights, [255, 0, 0, 0]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn imports_specular_glossiness_materials_as_metallic_roughness() {
    let root = temp_root("spec-gloss");
    let mut bin = Bin::new();
    let positions = bin.positions(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    let indices = bin.u16s(&[0, 1, 2], "SCALAR", 3);
    let body = format!(
        r#""extensionsUsed":["KHR_materials_pbrSpecularGlossiness"],
        "extensionsRequired":["KHR_materials_pbrSpecularGlossiness"],
        "scene":0,"scenes":[{{"nodes":[0,1]}}],
        "nodes":[
          {{"name":"Metal","mesh":0}},
          {{"name":"Dielectric","mesh":1}}
        ],
        "meshes":[
          {{"primitives":[{{"attributes":{{"POSITION":{positions}}},"indices":{indices},"material":0}}]}},
          {{"primitives":[{{"attributes":{{"POSITION":{positions}}},"indices":{indices},"material":1}}]}}
        ],
        "materials":[
          {{"name":"gold","extensions":{{"KHR_materials_pbrSpecularGlossiness":{{
            "diffuseFactor":[0.0,0.0,0.0,1.0],
            "specularFactor":[1.0,0.766,0.336],
            "glossinessFactor":0.75
          }}}}}},
          {{"name":"paint","extensions":{{"KHR_materials_pbrSpecularGlossiness":{{
            "diffuseFactor":[0.5,0.25,0.125,0.8],
            "specularFactor":[0.04,0.04,0.04],
            "glossinessFactor":0.5
          }}}}}}
        ]"#
    );
    let json = finish(&bin, &body);
    let source = write_glb(&root, "materials.glb", &json, &bin.bytes);
    let output = root.join("out");
    let report = crate::import_model(&source, &output).unwrap();
    assert!(report.warnings.iter().any(|warning| warning.contains("specular-glossiness")));
    let document = crate::parse_document(&fs::read_to_string(&report.scene).unwrap()).unwrap();
    let mut materials: Vec<_> = document
        .materials
        .values()
        .map(|path| crate::material::load_material(&output.join(path)).unwrap())
        .collect();
    materials.sort_by(|left, right| left.color[0].total_cmp(&right.color[0]));
    let paint = &materials[0];
    assert_eq!(paint.color, [0.5, 0.25, 0.125, 0.8]);
    assert_eq!(paint.metallic, 0.0);
    assert!((paint.roughness - 0.5).abs() < 1.0e-6);
    let gold = &materials[1];
    assert_eq!(gold.color, [1.0, 0.766, 0.336, 1.0]);
    assert_eq!(gold.metallic, 1.0);
    assert!((gold.roughness - 0.25).abs() < 1.0e-6);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn invalid_skin_indices_weights_and_animations_are_errors() {
    let root = temp_root("invalid");
    let output = root.join("out");

    let mut bin = Bin::new();
    let positions = bin.positions(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]);
    let indices = bin.u16s(&[0, 1, 0], "SCALAR", 3);
    let nonzero_joint = bin.u16s(&[5, 0, 0, 0, 0, 0, 0, 0], "VEC4", 2);
    let weights = bin.f32s(&[0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], "VEC4", 2);
    let ibm = bin.f32s(&flat_matrices(&[identity_matrix(), identity_matrix()]), "MAT4", 2);
    let body = format!(
        r#""scene":0,"scenes":[{{"nodes":[0,1,2]}}],
        "nodes":[{{"name":"Mesh","mesh":0,"skin":0}},{{"name":"root"}},{{"name":"second"}}],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{positions},"JOINTS_0":{nonzero_joint},"WEIGHTS_0":{weights}}},"indices":{indices}}}]}}],
        "skins":[{{"name":"bad","joints":[1,2],"inverseBindMatrices":{ibm}}}]"#
    );
    let json = finish(&bin, &body);
    let source = write_glb(&root, "bad_joint.glb", &json, &bin.bytes);
    assert!(crate::import_model(&source, &output).is_err());

    let mut bin = Bin::new();
    let positions = bin.positions(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]);
    let indices = bin.u16s(&[0, 1, 0], "SCALAR", 3);
    let joints = bin.u16s(&[0, 0, 0, 0, 0, 0, 0, 0], "VEC4", 2);
    let weights = bin.f32s(&[f32::NAN, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], "VEC4", 2);
    let ibm = bin.f32s(&flat_matrices(&[identity_matrix()]), "MAT4", 1);
    let body = format!(
        r#""scene":0,"scenes":[{{"nodes":[0,1]}}],
        "nodes":[{{"name":"Mesh","mesh":0,"skin":0}},{{"name":"root"}}],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{positions},"JOINTS_0":{joints},"WEIGHTS_0":{weights}}},"indices":{indices}}}]}}],
        "skins":[{{"name":"bad","joints":[1],"inverseBindMatrices":{ibm}}}]"#
    );
    let json = finish(&bin, &body);
    let source = write_glb(&root, "nan_weight.glb", &json, &bin.bytes);
    assert!(crate::import_model(&source, &output).is_err());

    let mut bin = Bin::new();
    let positions = bin.positions(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]);
    let indices = bin.u16s(&[0, 1, 0], "SCALAR", 3);
    let joints = bin.u16s(&[0, 0, 0, 0, 0, 0, 0, 0], "VEC4", 2);
    let weights = bin.f32s(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], "VEC4", 2);
    let ibm = bin.f32s(&flat_matrices(&[identity_matrix()]), "MAT4", 1);
    let times = bin.f32s(&[0.0, 0.0], "SCALAR", 2);
    let values = bin.f32s(&[0.0, 0.0, 0.0, 0.0, 1.0, 0.0], "VEC3", 2);
    let body = format!(
        r#""scene":0,"scenes":[{{"nodes":[0,1]}}],
        "nodes":[{{"name":"Mesh","mesh":0,"skin":0}},{{"name":"root"}}],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{positions},"JOINTS_0":{joints},"WEIGHTS_0":{weights}}},"indices":{indices}}}]}}],
        "skins":[{{"name":"ok","joints":[1],"inverseBindMatrices":{ibm}}}],
        "animations":[{{"name":"bad","channels":[{{"sampler":0,"target":{{"node":1,"path":"translation"}}}}],"samplers":[{{"input":{times},"output":{values},"interpolation":"LINEAR"}}]}}]"#
    );
    let mut json = finish(&bin, &body);
    let _ = &mut json;
    // glTF rejects duplicate input times during parse; either way the import must fail without a
    // partially written scene.
    let source = write_glb(&root, "bad_anim.glb", &json, &bin.bytes);
    assert!(crate::import_model(&source, &output).is_err());
    assert!(!output.join("bad_anim.ron").exists());
    let _ = fs::remove_dir_all(&root);
}
