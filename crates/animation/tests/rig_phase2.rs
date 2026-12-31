use animation::{
    Error, JointDocument, Mat4, Pose, PosePair, PoseScratch, Quat, RIG_HEADER_SIZE, Rig,
    RigDocument, RigError, RigJoint, SkinPalette, SkinVertex, Transform, Vec3, affine_inverse,
    local_matrix, local_to_model, local_to_model_range, local_to_model_subtree,
    normal_matrix_checked, parse_rig_document, quat_from_axis_angle, skin_normal, skin_position,
    skin_tangent,
};

fn joint(name: &str, parent: Option<&str>, translation: Vec3) -> RigJoint {
    RigJoint {
        name: name.to_string(),
        parent: parent.map(str::to_string),
        rest: Transform {
            translation,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
    }
}

fn joint_full(
    name: &str,
    parent: Option<&str>,
    translation: Vec3,
    rotation: Quat,
    scale: Vec3,
) -> RigJoint {
    RigJoint {
        name: name.to_string(),
        parent: parent.map(str::to_string),
        rest: Transform {
            translation,
            rotation,
            scale,
        },
    }
}

fn approx(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn approx_vec(a: Vec3, b: Vec3, eps: f32) -> bool {
    approx(a.x, b.x, eps) && approx(a.y, b.y, eps) && approx(a.z, b.z, eps)
}

fn approx_mat(a: Mat4, b: Mat4, eps: f32) -> bool {
    for col in 0..4 {
        for row in 0..4 {
            if !approx(a.cols[col][row], b.cols[col][row], eps) {
                return false;
            }
        }
    }
    true
}

fn vertex(joints: [u16; 4], weights: [u8; 4]) -> SkinVertex {
    SkinVertex { joints, weights }
}

fn sample_chain_rig() -> Rig {
    let joints = vec![
        joint_full(
            "root",
            None,
            Vec3::new(1.0, 0.5, -2.0),
            quat_from_axis_angle(Vec3::Y, 0.4),
            Vec3::new(2.0, 0.5, 1.5),
        ),
        joint_full(
            "hips",
            Some("root"),
            Vec3::new(0.0, 1.0, 0.0),
            quat_from_axis_angle(Vec3::X, -0.25),
            Vec3::new(1.0, 2.0, 0.75),
        ),
        joint_full(
            "leg",
            Some("hips"),
            Vec3::new(0.2, -0.4, 0.3),
            quat_from_axis_angle(Vec3::new(1.0, 1.0, 0.0), 0.7),
            Vec3::new(0.5, 1.25, 2.0),
        ),
    ];
    Rig::from_joints("hero", joints).expect("valid chain rig")
}

#[test]
fn bind_pose_is_identity_and_soa4_tail_is_identity() {
    let rig = sample_chain_rig();
    assert_eq!(rig.joint_count(), 3);
    assert_eq!(rig.block_count(), 1);
    let tail = rig.rest_blocks()[0].lane(3);
    assert_eq!(tail, Transform::IDENTITY);

    let pose = Pose::from_rest(&rig);
    let mut models = vec![Mat4::IDENTITY; 3];
    local_to_model(&rig, &pose, Mat4::IDENTITY, &mut models).unwrap();
    let mut palette = SkinPalette::new(3);
    palette.compute(&rig, &models).unwrap();
    for joint in 0..3 {
        let skin = palette.skin(joint).unwrap();
        let normal = palette.normal(joint).unwrap();
        assert!(approx_mat(skin, Mat4::IDENTITY, 1.0e-5));
        assert!(approx_mat(normal, Mat4::IDENTITY, 1.0e-5));
        assert!(!palette.is_degenerate(joint));
    }
    assert_eq!(palette.degenerate_count(), 0);

    let mut five = vec![joint("j0", None, Vec3::ZERO)];
    for index in 1..5 {
        five.push(joint(
            &format!("j{index}"),
            Some(&format!("j{}", index - 1)),
            Vec3::new(1.0, 0.0, 0.0),
        ));
    }
    let rig5 = Rig::from_joints("five", five).unwrap();
    assert_eq!(rig5.block_count(), 2);
    let block1 = &rig5.rest_blocks()[1];
    assert_eq!(block1.lane(1), Transform::IDENTITY);
    assert_eq!(block1.lane(2), Transform::IDENTITY);
    assert_eq!(block1.lane(3), Transform::IDENTITY);
}

#[test]
fn local_to_model_chain_dfs_and_subtree_range() {
    let joints = vec![
        joint("root", None, Vec3::new(1.0, 0.0, 0.0)),
        joint("a", Some("root"), Vec3::new(0.0, 2.0, 0.0)),
        joint("b", Some("root"), Vec3::new(0.0, 0.0, 3.0)),
        joint("a_child", Some("a"), Vec3::new(0.5, 0.0, 0.0)),
    ];
    let rig = Rig::from_joints("tree", joints).unwrap();
    assert_eq!(
        rig.names(),
        &[
            "root".to_string(),
            "a".to_string(),
            "a_child".to_string(),
            "b".to_string()
        ]
    );
    assert_eq!(rig.subtree_range(0), Some(0..4));
    assert_eq!(rig.subtree_range(1), Some(1..3));
    assert_eq!(rig.subtree_range(2), Some(2..3));
    assert_eq!(rig.subtree_range(3), Some(3..4));

    let mut pose = Pose::new(4);
    pose.set_joint(
        0,
        Transform {
            translation: Vec3::new(1.0, 0.0, 0.0),
            rotation: quat_from_axis_angle(Vec3::Y, 0.5),
            scale: Vec3::new(1.0, 1.0, 1.0),
        },
    );
    for index in 1..4 {
        pose.set_joint(
            index,
            Transform {
                translation: Vec3::new(0.0, 2.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        );
    }
    let root = Transform {
        translation: Vec3::new(10.0, 0.0, 0.0),
        rotation: quat_from_axis_angle(Vec3::Z, 0.2),
        scale: Vec3::ONE,
    }
    .to_matrix();
    let mut models = vec![Mat4::IDENTITY; 4];
    local_to_model(&rig, &pose, root, &mut models).unwrap();
    let local0 = local_matrix(&pose.joint(0).unwrap());
    let local1 = local_matrix(&pose.joint(1).unwrap());
    let local2 = local_matrix(&pose.joint(2).unwrap());
    let local3 = local_matrix(&pose.joint(3).unwrap());
    let expected0 = root.mul(local0);
    let expected1 = expected0.mul(local1);
    let expected2 = expected1.mul(local2);
    let expected3 = expected0.mul(local3);
    assert_eq!(models[0], expected0);
    assert_eq!(models[1], expected1);
    assert_eq!(models[2], expected2);
    assert_eq!(models[3], expected3);
    assert!(approx_vec(
        models[2].transform_point(Vec3::ZERO),
        expected2.transform_point(Vec3::ZERO),
        1.0e-5
    ));

    // Updating the subtree of "a" must refresh indices 1..3 and leave "b" alone.
    pose.set_joint(
        2,
        Transform {
            translation: Vec3::new(7.0, 0.0, 0.0),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
    );
    local_to_model_subtree(&rig, &pose, root, 1, &mut models).unwrap();
    let new_local2 = local_matrix(&pose.joint(2).unwrap());
    assert_eq!(models[2], expected1.mul(new_local2));
    assert_eq!(models[3], expected3);
    assert_eq!(models[0], expected0);
    local_to_model_range(&rig, &pose, root, 2..3, &mut models).unwrap();
    assert_eq!(models[2], expected1.mul(new_local2));
}

#[test]
fn nonuniform_scale_and_mirroring_keep_bind_identity_and_normals() {
    let mirrored = Rig::from_joints(
        "mirror",
        vec![
            joint_full(
                "root",
                None,
                Vec3::ZERO,
                Quat::IDENTITY,
                Vec3::new(-1.0, 2.0, 0.5),
            ),
            joint_full(
                "child",
                Some("root"),
                Vec3::new(0.0, 1.0, 0.0),
                quat_from_axis_angle(Vec3::Z, 0.5),
                Vec3::new(2.0, -1.0, 1.0),
            ),
        ],
    )
    .unwrap();
    let pose = Pose::from_rest(&mirrored);
    let mut models = vec![Mat4::IDENTITY; 2];
    local_to_model(&mirrored, &pose, Mat4::IDENTITY, &mut models).unwrap();
    let mut palette = SkinPalette::new(2);
    palette.compute(&mirrored, &models).unwrap();
    for joint in 0..2 {
        assert!(approx_mat(
            palette.skin(joint).unwrap(),
            Mat4::IDENTITY,
            1.0e-5
        ));
    }

    let single = Rig::from_joints("single", vec![joint("root", None, Vec3::ZERO)]).unwrap();
    let pose = Pose::from_rest(&single);
    let model = Transform {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::new(-1.0, 2.0, 0.5),
    }
    .to_matrix();
    let mut models = vec![Mat4::IDENTITY; 1];
    local_to_model(&single, &pose, model, &mut models).unwrap();
    let mut palette = SkinPalette::new(1);
    palette.compute(&single, &models).unwrap();
    let normal = palette.normal(0).unwrap();
    let transformed = normal.transform_vector(Vec3::new(1.0, 2.0, 4.0));
    assert!(approx_vec(transformed, Vec3::new(-1.0, 1.0, 8.0), 1.0e-5));
    assert!(approx_mat(
        normal,
        Mat4::from_cols([
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 0.5, 0.0, 0.0],
            [0.0, 0.0, 2.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]),
        1.0e-5
    ));
}

#[test]
fn cpu_skinning_matches_direct_formula_and_handles_fallbacks() {
    let rig = sample_chain_rig();
    let mut pose = Pose::from_rest(&rig);
    let transforms = [
        Transform {
            translation: Vec3::new(0.5, 1.0, -0.5),
            rotation: quat_from_axis_angle(Vec3::Y, 0.7),
            scale: Vec3::new(1.5, 0.75, 2.0),
        },
        Transform {
            translation: Vec3::new(-1.0, 0.25, 1.0),
            rotation: quat_from_axis_angle(Vec3::X, -0.6),
            scale: Vec3::new(0.8, 1.4, 0.9),
        },
        Transform {
            translation: Vec3::new(0.2, -0.3, 0.4),
            rotation: quat_from_axis_angle(Vec3::new(0.3, 0.5, 0.8), 1.1),
            scale: Vec3::new(1.1, 0.6, 1.3),
        },
    ];
    for (index, transform) in transforms.iter().enumerate() {
        assert!(pose.set_joint(index, *transform));
    }
    let root = Transform {
        translation: Vec3::new(3.0, -1.0, 2.0),
        rotation: quat_from_axis_angle(Vec3::Z, -0.3),
        scale: Vec3::ONE,
    }
    .to_matrix();
    let mut models = vec![Mat4::IDENTITY; 3];
    local_to_model(&rig, &pose, root, &mut models).unwrap();
    let mut palette = SkinPalette::new(3);
    palette.compute(&rig, &models).unwrap();

    let point = Vec3::new(0.4, -0.7, 1.2);
    let normal_input = Vec3::new(0.2, 0.9, -0.3);
    let normal_unit = normal_input.normalize_or(Vec3::Y);
    let skin_vertex = vertex([0, 1, 0, 0], [128, 127, 0, 0]);
    let weights = [128.0f32 / 255.0, 127.0f32 / 255.0, 0.0, 0.0];
    let expected_position = Vec3::ZERO
        .add(
            palette
                .skin(0)
                .unwrap()
                .transform_point(point)
                .scale(weights[0]),
        )
        .add(
            palette
                .skin(1)
                .unwrap()
                .transform_point(point)
                .scale(weights[1]),
        );
    let got_position = skin_position(&palette, &skin_vertex, point);
    assert!(approx_vec(got_position, expected_position, 1.0e-5));
    let expected_normal = Vec3::ZERO
        .add(
            palette
                .normal(0)
                .unwrap()
                .transform_vector(normal_unit)
                .scale(weights[0]),
        )
        .add(
            palette
                .normal(1)
                .unwrap()
                .transform_vector(normal_unit)
                .scale(weights[1]),
        )
        .normalize_or(normal_unit);
    let got_normal = skin_normal(&palette, &skin_vertex, normal_unit);
    assert!(approx_vec(got_normal, expected_normal, 1.0e-5));
    let got_tangent = skin_tangent(&palette, &skin_vertex, Vec3::X);
    let expected_tangent = Vec3::ZERO
        .add(
            palette
                .normal(0)
                .unwrap()
                .transform_vector(Vec3::X)
                .scale(weights[0]),
        )
        .add(
            palette
                .normal(1)
                .unwrap()
                .transform_vector(Vec3::X)
                .scale(weights[1]),
        )
        .normalize_or(Vec3::X);
    assert!(approx_vec(got_tangent, expected_tangent, 1.0e-5));

    // Weights that do not sum to 255 are normalized by the reference path.
    let odd_weights = vertex([0, 1, 0, 0], [100, 100, 0, 0]);
    let expected = Vec3::ZERO
        .add(palette.skin(0).unwrap().transform_point(point).scale(0.5))
        .add(palette.skin(1).unwrap().transform_point(point).scale(0.5));
    assert!(approx_vec(
        skin_position(&palette, &odd_weights, point),
        expected,
        1.0e-5
    ));

    let zero = vertex([0, 1, 2, 0], [0, 0, 0, 0]);
    assert_eq!(skin_position(&palette, &zero, point), point);
    assert_eq!(skin_normal(&palette, &zero, normal_unit), normal_unit);
    assert_eq!(skin_tangent(&palette, &zero, Vec3::X), Vec3::X);

    let invalid = vertex([999, 999, 0, 0], [128, 127, 0, 0]);
    assert_eq!(skin_position(&palette, &invalid, point), point);
    assert_eq!(skin_normal(&palette, &invalid, normal_unit), normal_unit);
}

#[test]
fn bind_pose_skinning_reproduces_original_vertices() {
    let rig = sample_chain_rig();
    let pose = Pose::from_rest(&rig);
    let mut models = vec![Mat4::IDENTITY; 3];
    local_to_model(&rig, &pose, Mat4::IDENTITY, &mut models).unwrap();
    let mut palette = SkinPalette::new(3);
    palette.compute(&rig, &models).unwrap();
    let vertices = [
        vertex([0, 1, 2, 0], [10, 100, 145, 0]),
        vertex([2, 0, 0, 0], [255, 0, 0, 0]),
        vertex([1, 1, 2, 0], [50, 50, 155, 0]),
    ];
    let points = [
        Vec3::new(1.0, 2.0, 3.0),
        Vec3::new(-0.5, 0.25, 4.0),
        Vec3::new(0.0, 0.0, -1.0),
    ];
    let normal = Vec3::new(0.3, 0.8, -0.5).normalize_or(Vec3::Y);
    for (vertex_data, point) in vertices.iter().zip(points) {
        let skinned = skin_position(&palette, vertex_data, point);
        assert!(approx_vec(skinned, point, 1.0e-5));
        let skinned_normal = skin_normal(&palette, vertex_data, normal);
        assert!(approx_vec(skinned_normal, normal, 1.0e-5));
        let tangent = Vec3::new(0.9, -0.1, 0.4).normalize_or(Vec3::X);
        assert!(approx_vec(
            skin_tangent(&palette, vertex_data, tangent),
            tangent,
            1.0e-5
        ));
    }
}

#[test]
fn pose_copy_swap_and_scratch_reuse_buffers() {
    let rig = sample_chain_rig();
    let mut pair = PosePair::from_rest(&rig);
    let block_ptr = pair.curr.blocks().as_ptr();
    let valid_ptr = pair.curr.valid_bits().as_ptr();

    let mut other = Pose::from_rest(&rig);
    other.set_joint(
        1,
        Transform {
            translation: Vec3::new(2.0, 3.0, 4.0),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
    );
    assert!(pair.curr.copy_from(&other));
    assert_eq!(pair.curr.blocks().as_ptr(), block_ptr);
    assert_eq!(pair.curr.valid_bits().as_ptr(), valid_ptr);
    assert!(pair.curr.is_valid(1));
    assert_eq!(pair.curr.joint(1), other.joint(1));
    assert!(!pair.curr.is_valid(3));
    assert!(!pair.curr.set_joint(3, Transform::IDENTITY));

    assert!(pair.copy_curr_to_prev());
    assert_eq!(pair.prev.joint(1), other.joint(1));
    let old_prev_ptr = pair.prev.blocks().as_ptr();
    let old_curr_ptr = pair.curr.blocks().as_ptr();
    pair.swap_buffers();
    assert_eq!(pair.prev.blocks().as_ptr(), old_curr_ptr);
    assert_eq!(pair.curr.blocks().as_ptr(), old_prev_ptr);

    let mut scratch = PoseScratch::from_rig(&rig);
    let model_ptr = scratch.model.as_ptr();
    let palette_ptr = scratch.palette.entries().as_ptr();
    let pose = Pose::from_rest(&rig);
    scratch.local_to_model(&rig, &pose, Mat4::IDENTITY).unwrap();
    scratch.update_palette(&rig).unwrap();
    assert_eq!(scratch.model.as_ptr(), model_ptr);
    assert_eq!(scratch.palette.entries().as_ptr(), palette_ptr);
    assert_eq!(scratch.palette.len(), 3);
    assert_eq!(core::mem::size_of::<SkinVertex>(), 12);
}

#[test]
fn rig_document_roundtrip_preserves_hash_and_poses() {
    let text = r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        name: "hero",
        joints: [
            (name: "root", parent: None, translation: [0.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0, 1.0, 1.0]),
            (name: "hips", parent: Some("root"), translation: [0.0, 0.95, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0, 1.0, 1.0]),
            (name: "leg", parent: Some("hips"), translation: [0.1, -0.4, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0, 1.0, 1.0]),
        ],
    )"#;
    let document = parse_rig_document(text).unwrap();
    let formatted = document.format().unwrap();
    assert_eq!(parse_rig_document(&formatted).unwrap(), document);
    let rig = document.to_rig().unwrap();
    let bytes = rig.encode().unwrap();
    assert!(bytes.len() >= RIG_HEADER_SIZE);
    let decoded = Rig::decode(&bytes).unwrap();
    assert_eq!(decoded.rig_hash(), rig.rig_hash());
    assert_eq!(decoded.name(), rig.name());
    assert_eq!(decoded.names(), rig.names());
    assert_eq!(decoded.parents(), rig.parents());
    for joint in 0..rig.joint_count() {
        let a = rig.rest_pose(joint).unwrap();
        let b = decoded.rest_pose(joint).unwrap();
        assert_eq!(a.translation.x.to_bits(), b.translation.x.to_bits());
        assert_eq!(a.translation.y.to_bits(), b.translation.y.to_bits());
        assert_eq!(a.translation.z.to_bits(), b.translation.z.to_bits());
        assert_eq!(a.rotation.x.to_bits(), b.rotation.x.to_bits());
        assert_eq!(a.rotation.y.to_bits(), b.rotation.y.to_bits());
        assert_eq!(a.rotation.z.to_bits(), b.rotation.z.to_bits());
        assert_eq!(a.rotation.w.to_bits(), b.rotation.w.to_bits());
        assert_eq!(a.scale.x.to_bits(), b.scale.x.to_bits());
        assert_eq!(a.scale.y.to_bits(), b.scale.y.to_bits());
        assert_eq!(a.scale.z.to_bits(), b.scale.z.to_bits());
        assert_eq!(
            rig.inverse_bind(joint).unwrap().cols,
            decoded.inverse_bind(joint).unwrap().cols
        );
    }
    assert_eq!(decoded.encode().unwrap(), bytes);
    assert!(rig.rig_hash() != 0);

    let base_hash = rig.rig_hash();
    let mut changed = document.clone();
    changed.name = "hero2".to_string();
    assert_ne!(changed.to_rig().unwrap().rig_hash(), base_hash);

    changed = document.clone();
    changed.joints[1].name = "pelvis".to_string();
    changed.joints[2].parent = Some("pelvis".to_string());
    assert_ne!(changed.to_rig().unwrap().rig_hash(), base_hash);

    changed = document.clone();
    changed.joints[1].translation[1] = 0.96;
    assert_ne!(changed.to_rig().unwrap().rig_hash(), base_hash);

    changed = document.clone();
    changed.joints[1].rotation = [0.1, 0.0, 0.0, 0.9];
    assert_ne!(changed.to_rig().unwrap().rig_hash(), base_hash);

    changed = document.clone();
    changed.joints[1].scale[0] = 1.1;
    assert_ne!(changed.to_rig().unwrap().rig_hash(), base_hash);

    changed = document.clone();
    changed.joints[1].parent = None;
    assert!(changed.to_rig().is_err());

    // q and -q are the same rotation and canonicalize to the same content hash.
    changed = document.clone();
    changed.joints[1].rotation = [0.0, 0.0, 0.0, -1.0];
    assert_eq!(changed.to_rig().unwrap().rig_hash(), base_hash);
}

fn document(joints: Vec<JointDocument>) -> RigDocument {
    RigDocument {
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222".to_string(),
        name: "rig".to_string(),
        joints,
    }
}

fn doc_joint(name: &str, parent: Option<&str>) -> JointDocument {
    JointDocument {
        name: name.to_string(),
        parent: parent.map(str::to_string),
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
    }
}

#[test]
fn invalid_documents_are_rejected() {
    assert!(matches!(
        document(vec![]).to_rig(),
        Err(Error::Rig(RigError::Empty))
    ));
    assert!(matches!(
        document(vec![doc_joint("a", None), doc_joint("b", None)]).to_rig(),
        Err(Error::Rig(RigError::MultipleRoots))
    ));
    assert!(matches!(
        document(vec![doc_joint("a", Some("missing"))]).to_rig(),
        Err(Error::Rig(RigError::MissingParent(_)))
    ));
    assert!(matches!(
        document(vec![
            doc_joint("a", None),
            doc_joint("b", Some("a")),
            doc_joint("c", Some("d")),
            doc_joint("d", Some("c"))
        ])
        .to_rig(),
        Err(Error::Rig(RigError::Cycle))
    ));
    assert!(matches!(
        document(vec![doc_joint("a", None), doc_joint("a", Some("a"))]).to_rig(),
        Err(Error::Rig(RigError::DuplicateName(_)))
    ));

    let mut bad_name = document(vec![doc_joint("a", None)]);
    bad_name.joints[0].name = String::new();
    assert!(matches!(
        bad_name.to_rig(),
        Err(Error::Rig(RigError::InvalidName(_)))
    ));
    let mut long_name = document(vec![doc_joint("a", None)]);
    long_name.joints[0].name = "x".repeat(129);
    assert!(matches!(
        long_name.to_rig(),
        Err(Error::Rig(RigError::InvalidName(_)))
    ));

    let mut bad = document(vec![doc_joint("a", None)]);
    bad.joints[0].translation[1] = f32::NAN;
    assert!(matches!(
        bad.to_rig(),
        Err(Error::Rig(RigError::NonFinite(_)))
    ));
    bad = document(vec![doc_joint("a", None)]);
    bad.joints[0].scale[2] = f32::INFINITY;
    assert!(matches!(
        bad.to_rig(),
        Err(Error::Rig(RigError::NonFinite(_)))
    ));
    bad = document(vec![doc_joint("a", None)]);
    bad.joints[0].rotation = [0.0, 0.0, 0.0, 0.0];
    assert!(matches!(
        bad.to_rig(),
        Err(Error::Rig(RigError::InvalidRotation(_)))
    ));
    bad = document(vec![doc_joint("a", None)]);
    bad.joints[0].rotation[0] = f32::NAN;
    assert!(matches!(
        bad.to_rig(),
        Err(Error::Rig(RigError::NonFinite(_)))
    ));
    bad = document(vec![doc_joint("a", None)]);
    bad.joints[0].scale[0] = 0.0;
    assert!(matches!(
        bad.to_rig(),
        Err(Error::Rig(RigError::DegenerateBind(_)))
    ));

    bad = document(vec![doc_joint("a", None)]);
    bad.version = 2;
    assert!(matches!(
        bad.to_rig(),
        Err(Error::Rig(RigError::InvalidVersion(2)))
    ));
    bad = document(vec![doc_joint("a", None)]);
    bad.guid = "not-a-guid".to_string();
    assert!(matches!(
        bad.to_rig(),
        Err(Error::Rig(RigError::InvalidGuid(_)))
    ));
    assert!(matches!(
        parse_rig_document("not ron"),
        Err(Error::Rig(RigError::Parse(_)))
    ));

    let mut many = Vec::with_capacity(1025);
    many.push(doc_joint("j0", None));
    for index in 1..=1024 {
        let name = format!("j{index}");
        let parent = format!("j{}", index - 1);
        many.push(doc_joint(&name, Some(&parent)));
    }
    assert_eq!(
        document(many[..1024].to_vec())
            .to_rig()
            .unwrap()
            .joint_count(),
        1024
    );
    assert!(matches!(
        document(many).to_rig(),
        Err(Error::Rig(RigError::TooManyJoints))
    ));
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(raw)
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn section_range(bytes: &[u8], index: usize) -> std::ops::Range<usize> {
    let base = 32 + index * 16;
    let offset = read_u64(bytes, base) as usize;
    let length = read_u64(bytes, base + 8) as usize;
    offset..offset + length
}

#[test]
fn corrupted_rig_files_are_rejected_without_panics() {
    let rig = sample_chain_rig();
    let bytes = rig.encode().unwrap();
    for length in 0..bytes.len() {
        assert!(Rig::decode(&bytes[..length]).is_err(), "length {length}");
    }
    let mut extended = bytes.clone();
    extended.push(0);
    assert!(Rig::decode(&extended).is_err());

    let mut bad = bytes.clone();
    bad[0] = b'X';
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    bad[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        Rig::decode(&bad),
        Err(Error::Rig(RigError::InvalidVersion(2)))
    ));
    bad = bytes.clone();
    bad[16..20].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        Rig::decode(&bad),
        Err(Error::Rig(RigError::Empty))
    ));
    bad = bytes.clone();
    bad[16..20].copy_from_slice(&1025u32.to_le_bytes());
    assert!(matches!(
        Rig::decode(&bad),
        Err(Error::Rig(RigError::TooManyJoints))
    ));
    bad = bytes.clone();
    bad[20..24].copy_from_slice(&4u32.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    bad[24..28].copy_from_slice(&100u32.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    bad[28..32].copy_from_slice(&1u32.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());

    // Misaligned section, out-of-bounds section, overlapping sections, overflow.
    bad = bytes.clone();
    let base = 32;
    let offset = read_u64(&bad, base);
    write_u64(&mut bad, base, offset + 1);
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    write_u64(&mut bad, base + 8, u64::MAX);
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    let parents = section_range(&bytes, 1);
    write_u64(&mut bad, base, parents.start as u64);
    write_u64(&mut bad, base + 8, (parents.end - parents.start) as u64);
    assert!(Rig::decode(&bad).is_err());

    // Parent section corruption.
    bad = bytes.clone();
    let parents = section_range(&bytes, 1);
    bad[parents.start] = 0;
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    bad[parents.start + 2..parents.start + 4].copy_from_slice(&2u16.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());

    // Rest section corruption: tail lane must stay identity, values must be finite.
    bad = bytes.clone();
    let rest = section_range(&bytes, 2);
    bad[rest.start + 12..rest.start + 16].copy_from_slice(&1.0f32.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    bad[rest.start..rest.start + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    let qx = rest.start + 48;
    bad[qx..qx + 4].copy_from_slice(&2.0f32.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());

    // Inverse bind corruption.
    bad = bytes.clone();
    let inverse = section_range(&bytes, 3);
    bad[inverse.start..inverse.start + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    for byte in &mut bad[inverse.start..inverse.end] {
        *byte = 0;
    }
    assert!(Rig::decode(&bad).is_err());

    // Hash field and content mismatch.
    bad = bytes.clone();
    write_u64(&mut bad, 8, 0);
    assert!(matches!(
        Rig::decode(&bad),
        Err(Error::Rig(RigError::HashMismatch { .. }))
    ));
    bad = bytes.clone();
    let names = section_range(&bytes, 0);
    bad[names.start + 8] ^= 0x20;
    assert!(Rig::decode(&bad).is_err());

    // Names section: bad length, duplicate names, invalid UTF-8.
    bad = bytes.clone();
    let names = section_range(&bytes, 0);
    bad[names.start..names.start + 4].copy_from_slice(&0u32.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    bad[names.start + 4..names.start + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Rig::decode(&bad).is_err());
    bad = bytes.clone();
    let first_name_byte = names.start + 4 + 4 + 4; // string count, length of rig name, 4 bytes "hero"
    bad[first_name_byte] = 0xff;
    assert!(Rig::decode(&bad).is_err());

    // Reserved section length must be zero (trailing data is also rejected).
    bad = bytes.clone();
    let reserved = section_range(&bytes, 4);
    write_u64(&mut bad, 32 + 4 * 16 + 8, 1);
    bad.resize(reserved.start + 1, 0);
    assert!(Rig::decode(&bad).is_err());

    // Deterministic byte mutations must never panic.
    let mut state = 0x1234_5678u32;
    for _ in 0..512 {
        let mut mutated = bytes.clone();
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let index = state as usize % mutated.len();
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        mutated[index] ^= (state & 0xff) as u8;
        let _ = Rig::decode(&mutated);
    }
}

#[test]
fn affine_inverse_and_normal_checked_handle_degenerate_inputs() {
    let transform = Transform {
        translation: Vec3::new(1.0, -2.0, 0.5),
        rotation: quat_from_axis_angle(Vec3::new(0.2, 0.8, -0.4), 1.1),
        scale: Vec3::new(2.0, 0.5, 3.0),
    };
    let matrix = transform.to_matrix();
    let inverse = affine_inverse(matrix).unwrap();
    assert!(approx_mat(matrix.mul(inverse), Mat4::IDENTITY, 1.0e-5));
    assert!(approx_mat(inverse.mul(matrix), Mat4::IDENTITY, 1.0e-5));

    let degenerate = Transform {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::new(0.0, 1.0, 1.0),
    }
    .to_matrix();
    assert!(affine_inverse(degenerate).is_none());
    assert!(normal_matrix_checked(degenerate).is_none());
    assert_eq!(animation::normal_matrix(degenerate), Mat4::IDENTITY);
}
