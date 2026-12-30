use crate::{
    Color, CornerRadius, InputState, Point, Rect, Size, TestUi, TextStyle, Vec2,
    WorldMarkerOptions, WorldProjection, WorldRectStyle,
};

fn identity_projection(size_px: [u32; 2], ppp: f32) -> WorldProjection {
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    WorldProjection::new(identity, [0.0, 0.0, 0.0], size_px, ppp)
}

fn perspective_projection(size_px: [u32; 2], ppp: f32) -> WorldProjection {
    let aspect = size_px[0] as f32 / size_px[1].max(1) as f32;
    let f = 1.0;
    let near = 0.1;
    let far = 100.0;
    let m22 = far / (near - far);
    let m32 = (far * near) / (near - far);
    // Matches `render::Camera::view_proj`: right-handed perspective, Y flipped for Vulkan.
    let view_proj = [
        f / aspect,
        0.0,
        0.0,
        0.0,
        0.0,
        -f,
        0.0,
        0.0,
        0.0,
        0.0,
        m22,
        -1.0,
        0.0,
        0.0,
        m32,
        0.0,
    ];
    WorldProjection::new(view_proj, [0.0, 0.0, 0.0], size_px, ppp)
}

fn frame_markers(
    ui: &mut TestUi,
    projection: WorldProjection,
    build: impl FnOnce(&mut crate::Ui<'_>),
) {
    let input = InputState::new();
    let size_px = ui.size_px();
    let ppp = ui.pixels_per_point();
    let ctx = ui.context_mut();
    ctx.begin_frame(&input, size_px, ppp);
    ctx.set_world_projection(Some(projection));
    let mut builder = ctx.ui();
    build(&mut builder);
    let _ = builder.end();
}

fn rect_centers(ui: &TestUi) -> Vec<[f32; 2]> {
    ui.draw_data()
        .vertices_rect
        .chunks_exact(4)
        .map(|quad| [quad[0].rect[0], quad[0].rect[1]])
        .collect()
}

#[test]
fn projection_maps_front_points_and_marks_points_behind_camera() {
    let projection = perspective_projection([800, 400], 1.0);
    let center = projection.project([0.0, 0.0, -1.0]).unwrap();
    assert!(center.in_front);
    assert!((center.point.x - 400.0).abs() < 1e-3);
    assert!((center.point.y - 200.0).abs() < 1e-3);

    let right = projection.project([1.0, 0.0, -1.0]).unwrap();
    assert!(right.in_front);
    assert!((right.point.x - 600.0).abs() < 1e-3);

    let up = projection.project([0.0, 1.0, -1.0]).unwrap();
    assert!((up.point.y - 0.0).abs() < 1e-3);

    let distance = projection.project([3.0, 0.0, -4.0]).unwrap();
    assert!((distance.distance - 5.0).abs() < 1e-4);

    let behind = projection.project([0.0, 0.0, 1.0]).unwrap();
    assert!(!behind.in_front);
    let behind_right = projection.project([1.0, 0.0, 1.0]).unwrap();
    assert!(!behind_right.in_front);
    assert!(behind_right.point.x > 400.0);

    assert!(projection.project([f32::NAN, 0.0, 0.0]).is_none());

    let scaled = perspective_projection([800, 400], 2.0);
    let logical = scaled.project([1.0, 0.0, -1.0]).unwrap();
    assert!((logical.point.x - 300.0).abs() < 1e-3);
    assert!((logical.point.y - 100.0).abs() < 1e-3);

    let square = perspective_projection([400, 400], 1.0);
    let edge = square.project([1.0, 0.0, -1.0]).unwrap();
    assert!((edge.point.x - 400.0).abs() < 1e-3);
    assert!((edge.point.y - 200.0).abs() < 1e-3);
}

#[test]
fn world_rect_offset_and_clamp_keep_the_marker_inside_margins() {
    let mut ui = TestUi::new([200, 100], 1.0);
    let options = WorldMarkerOptions::default().offset(Vec2::new(10.0, -5.0));
    frame_markers(&mut ui, identity_projection([200, 100], 1.0), |ui| {
        ui.world_rect(
            [0.0, 0.0, 0.0],
            WorldRectStyle::filled(Size::new(10.0, 10.0), Color::WHITE),
            options,
        );
    });
    assert_eq!(rect_centers(&ui), vec![[115.0, 50.0]]);

    let mut ui = TestUi::new([200, 100], 1.0);
    let clamped = WorldMarkerOptions::default().clamp(true, 5.0);
    frame_markers(&mut ui, identity_projection([200, 100], 1.0), |ui| {
        ui.world_rect(
            [2.0, 2.0, 0.0],
            WorldRectStyle::filled(Size::new(10.0, 10.0), Color::WHITE),
            clamped,
        );
    });
    assert_eq!(rect_centers(&ui), vec![[190.0, 90.0]]);
}

#[test]
fn markers_behind_the_camera_are_hidden_or_clamped_to_the_edge() {
    let mut ui = TestUi::new([200, 100], 1.0);
    frame_markers(&mut ui, perspective_projection([200, 100], 1.0), |ui| {
        ui.world_rect(
            [0.0, 0.0, 1.0],
            WorldRectStyle::filled(Size::new(10.0, 10.0), Color::WHITE),
            WorldMarkerOptions::default(),
        );
    });
    assert!(ui.draw_data().vertices_rect.is_empty());

    let mut ui = TestUi::new([200, 100], 1.0);
    let clamped = WorldMarkerOptions::default().clamp(true, 5.0);
    frame_markers(&mut ui, perspective_projection([200, 100], 1.0), |ui| {
        ui.world_rect(
            [0.0, 0.0, 1.0],
            WorldRectStyle::filled(Size::new(10.0, 10.0), Color::WHITE),
            clamped,
        );
    });
    let centers = rect_centers(&ui);
    assert_eq!(centers.len(), 1);
    assert!((centers[0][0] - 105.0).abs() < 1e-3);
    assert!((centers[0][1] - 90.0).abs() < 1e-3);
}

#[test]
fn fade_distance_scales_marker_alpha() {
    let mut ui = TestUi::new([200, 100], 1.0);
    let options = WorldMarkerOptions::default().fade_distance(Some(20.0));
    frame_markers(&mut ui, identity_projection([200, 100], 1.0), |ui| {
        ui.world_rect(
            [0.0, 0.0, 10.0],
            WorldRectStyle::filled(Size::new(10.0, 10.0), Color::WHITE),
            options,
        );
    });
    let fill = ui.draw_data().vertices_rect[0].fill;
    let alpha = Color::from_srgb_u32(fill).a;
    assert!((alpha - 0.5).abs() < 0.01, "alpha {alpha}");
}

#[test]
fn sort_by_depth_orders_markers_far_to_near_without_touching_other_layers() {
    let make = |sort: bool| {
        let mut ui = TestUi::new([200, 100], 1.0);
        let options = WorldMarkerOptions::default().sort_by_depth(sort);
        frame_markers(&mut ui, identity_projection([200, 100], 1.0), |ui| {
            ui.world_rect(
                [0.0, 0.0, 3.0],
                WorldRectStyle::filled(Size::splat(10.0), Color::RED),
                options,
            );
            ui.world_rect(
                [0.0, 0.0, 1.0],
                WorldRectStyle::filled(Size::splat(10.0), Color::GREEN),
                options,
            );
            ui.world_rect(
                [0.0, 0.0, 2.0],
                WorldRectStyle::filled(Size::splat(10.0), Color::BLUE),
                options,
            );
        });
        ui.draw_data()
            .vertices_rect
            .chunks_exact(4)
            .map(|quad| Color::from_srgb_u32(quad[0].fill))
            .collect::<Vec<_>>()
    };
    assert_eq!(make(false), vec![Color::RED, Color::GREEN, Color::BLUE]);
    assert_eq!(make(true), vec![Color::RED, Color::BLUE, Color::GREEN]);

    let mut ui = TestUi::new([200, 100], 1.0);
    let sorted = WorldMarkerOptions::default().sort_by_depth(true);
    frame_markers(&mut ui, identity_projection([200, 100], 1.0), |ui| {
        ui.layer(0);
        ui.world_rect(
            [0.0, 0.0, 5.0],
            WorldRectStyle::filled(Size::splat(10.0), Color::RED),
            sorted,
        );
        ui.layer(10);
        ui.world_rect(
            [0.0, 0.0, 1.0],
            WorldRectStyle::filled(Size::splat(10.0), Color::BLUE),
            sorted,
        );
    });
    let fills = ui
        .draw_data()
        .vertices_rect
        .chunks_exact(4)
        .map(|quad| Color::from_srgb_u32(quad[0].fill))
        .collect::<Vec<_>>();
    assert_eq!(fills, vec![Color::RED, Color::BLUE]);
}

#[test]
fn world_text_projects_and_clamps_inside_the_target() {
    let mut ui = TestUi::new([200, 100], 1.0);
    let options = WorldMarkerOptions::default().clamp(true, 4.0);
    frame_markers(&mut ui, identity_projection([200, 100], 1.0), |ui| {
        ui.world_text(
            [2.0, 2.0, 0.0],
            "HP 100",
            &TextStyle::new(14.0),
            options,
        );
    });
    let draw = ui.draw_data();
    assert!(!draw.vertices_image.is_empty());
    for vertex in &draw.vertices_image {
        assert!(vertex.pos[0] >= 0.0 && vertex.pos[0] <= 200.0, "{:?}", vertex.pos);
        assert!(vertex.pos[1] >= 0.0 && vertex.pos[1] <= 100.0, "{:?}", vertex.pos);
    }
    let mut ui = TestUi::new([200, 100], 1.0);
    frame_markers(&mut ui, identity_projection([200, 100], 1.0), |ui| {
        ui.world_text(
            [0.0, 0.0, 0.0],
            "Centered",
            &TextStyle::new(14.0),
            WorldMarkerOptions::default(),
        );
    });
    let draw = ui.draw_data();
    assert!(!draw.vertices_image.is_empty());
    let bounds = draw
        .vertices_image
        .iter()
        .fold(Rect::from_min_max(Point::new(f32::MAX, f32::MAX), Point::new(f32::MIN, f32::MIN)), |rect, vertex| {
            rect.union(Rect::from_min_max(
                Point::new(vertex.pos[0], vertex.pos[1]),
                Point::new(vertex.pos[0], vertex.pos[1]),
            ))
        });
    assert!(bounds.min.x >= 95.0 && bounds.max.x <= 160.0, "{bounds:?}");
    assert!(bounds.min.y >= 45.0 && bounds.max.y <= 80.0, "{bounds:?}");
}

#[test]
fn world_markers_are_dropped_without_a_projection() {
    let mut ui = TestUi::new([200, 100], 1.0);
    let input = InputState::new();
    let ctx = ui.context_mut();
    ctx.begin_frame(&input, [200, 100], 1.0);
    let mut builder = ctx.ui();
    builder.world_rect(
        [0.0, 0.0, 0.0],
        WorldRectStyle {
            size: Size::splat(10.0),
            corner_radius: CornerRadius::ZERO,
            fill: Some(Color::WHITE),
            border: None,
            shadow: None,
        },
        WorldMarkerOptions::default(),
    );
    let _ = builder.end();
    assert!(ui.draw_data().vertices_rect.is_empty());
}
