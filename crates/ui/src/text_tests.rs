use crate::text::{TextEngine, TextLayout};
use crate::{
    Color, FontId, FontWeight, Point, Rect, TestUi, TextAlign, TextOutline, TextShadow, TextStyle,
    TextureDeltas, TextureRegistry, Vec2,
};

fn draw_once(
    engine: &mut TextEngine,
    textures: &mut TextureRegistry,
    deltas: &mut TextureDeltas,
    text: &str,
    style: &TextStyle,
) {
    let layout = engine.layout(text, style, 1.0).expect("layout");
    engine
        .emit_layout(&layout, Point::new(10.0, 10.0), style, textures, deltas)
        .expect("emit");
}

#[test]
fn latin_and_cyrillic_metrics_wrapping_and_alignment() {
    let mut engine = TextEngine::new();
    engine.begin_frame(1.0);
    let style = TextStyle::new(16.0);
    let latin = engine.layout("Hello, world!", &style, 1.0).expect("latin");
    let cyrillic = engine
        .layout("Привет, мир!", &style, 1.0)
        .expect("cyrillic");
    assert!(latin.size().width > 50.0, "{:?}", latin.size());
    assert!(cyrillic.size().width > 50.0, "{:?}", cyrillic.size());
    assert!(latin.glyph_count() >= 10);
    assert!(cyrillic.glyph_count() >= 10);
    assert!(latin.size().height >= 16.0);
    assert_eq!(latin.line_count(), 1);

    let wrapped_style = TextStyle {
        wrap_width: Some(70.0),
        ..TextStyle::new(16.0)
    };
    let wrapped = engine
        .layout("one two three four five six", &wrapped_style, 1.0)
        .expect("wrapped");
    assert!(wrapped.line_count() > 1, "{}", wrapped.line_count());
    assert!(wrapped.size().height > latin.size().height);
    assert!(wrapped.size().width <= 70.5);

    let left_style = TextStyle {
        wrap_width: Some(200.0),
        align: TextAlign::Left,
        ..TextStyle::new(16.0)
    };
    let center_style = TextStyle {
        align: TextAlign::Center,
        ..left_style.clone()
    };
    let right_style = TextStyle {
        align: TextAlign::Right,
        ..left_style.clone()
    };
    let left = engine.layout("Hi", &left_style, 1.0).expect("left");
    let center = engine.layout("Hi", &center_style, 1.0).expect("center");
    let right = engine.layout("Hi", &right_style, 1.0).expect("right");
    let first_x = |layout: &TextLayout| layout.glyphs.first().map(|g| g.x).expect("glyph");
    assert!(first_x(&center) > first_x(&left));
    assert!(first_x(&right) > first_x(&center));

    let ellipsized_style = TextStyle {
        wrap_width: Some(60.0),
        ellipsis: true,
        max_lines: Some(1),
        ..TextStyle::new(16.0)
    };
    let ellipsized = engine
        .layout(
            "a very long line of text that must be cut",
            &ellipsized_style,
            1.0,
        )
        .expect("ellipsized");
    assert_eq!(ellipsized.line_count(), 1);
    assert!(ellipsized.size().height < wrapped.size().height);
}

#[test]
fn cursor_hit_test_and_selection() {
    let mut engine = TextEngine::new();
    engine.begin_frame(1.0);
    let style = TextStyle::new(16.0);
    let layout = engine.layout("Hello world", &style, 1.0).expect("layout");
    let start = layout.hit_test(Point::new(0.5, 8.0)).expect("hit start");
    assert_eq!(start.index, 0);
    let end = layout
        .hit_test(Point::new(layout.width() + 1.0, 8.0))
        .expect("hit end");
    assert!(end.index >= 10);
    let position = layout.cursor_position(start).expect("cursor position");
    assert!(position.is_finite());
    assert!(position.x.abs() < 1.0);

    let mut rects = Vec::new();
    layout.selection_rects(start, end, &mut rects);
    assert!(!rects.is_empty());
    assert!(
        rects
            .iter()
            .any(|rect| rect.width() > 0.0 && rect.height() >= 16.0)
    );

    let cyrillic = engine
        .layout("Привет", &style, 1.0)
        .expect("cyrillic layout");
    let first = cyrillic.hit_test(Point::new(0.0, 8.0)).expect("hit");
    let mut end_cursor = first;
    end_cursor.index = "При".len();
    let position = cyrillic.cursor_position(end_cursor).expect("cursor");
    assert!(position.x > 0.0);
    let mut rects = Vec::new();
    cyrillic.selection_rects(first, end_cursor, &mut rects);
    assert!(!rects.is_empty());
    assert!(rects.iter().any(|rect| rect.width() > 5.0));
}

#[test]
fn text_paints_through_test_ui_and_second_frame_uploads_nothing() {
    let mut ui = TestUi::new([400, 200], 1.0);
    let style = TextStyle::new(20.0).color(Color::WHITE);
    let draw_text = |painter: &mut crate::Painter<'_>| {
        let size = painter
            .text("HUD Привет", Point::new(12.0, 12.0), &style)
            .expect("text");
        assert!(size.width > 0.0);
        let measured = painter.measure_text("HUD Привет", &style).expect("measure");
        assert_eq!(measured, size);
    };
    ui.frame(draw_text);
    let first_uploads = ui.text().atlas_stats().uploads;
    assert!(first_uploads > 0);
    assert_eq!(ui.text().atlas_stats().pages, 1);
    assert!(!ui.deltas().is_empty());
    assert!(ui.draw_data().vertices_image.len() >= 4);
    assert!(
        ui.draw_data()
            .batches
            .iter()
            .any(|batch| batch.pipeline == crate::Pipeline::Image)
    );
    assert_eq!(
        ui.draw_data().vertices_image[0].flags & crate::IMAGE_FLAG_COVERAGE,
        crate::IMAGE_FLAG_COVERAGE
    );
    let capacities = (
        ui.draw_data().vertices_image.capacity(),
        ui.draw_data().indices.capacity(),
        ui.draw_data().batches.capacity(),
    );
    assert!(ui.textures().dynamic_count() >= 1);

    ui.frame(draw_text);
    assert!(
        ui.deltas().is_empty(),
        "unchanged text must not upload glyphs again"
    );
    assert_eq!(ui.text().atlas_stats().uploads, first_uploads);
    let capacities_after = (
        ui.draw_data().vertices_image.capacity(),
        ui.draw_data().indices.capacity(),
        ui.draw_data().batches.capacity(),
    );
    assert_eq!(capacities, capacities_after);
    let stats = ui.text().stats();
    assert!(stats.cache_hits >= 1, "{stats:?}");
}

#[test]
fn repeated_layouts_reuse_cache_and_retained_slots() {
    let mut engine = TextEngine::new();
    engine.begin_frame(1.0);
    let style = TextStyle::new(16.0);
    let first = engine.layout("stability", &style, 1.0).expect("first");
    let second = engine.layout("stability", &style, 1.0).expect("second");
    assert!(std::rc::Rc::ptr_eq(&first, &second));
    assert_eq!(engine.stats().cache_hits, 1);
    assert_eq!(engine.stats().cache_misses, 1);

    let retained_a = engine
        .layout_retained(42, "score: 1", &style, 1.0)
        .expect("retained a");
    let retained_b = engine
        .layout_retained(42, "score: 2", &style, 1.0)
        .expect("retained b");
    assert_ne!(retained_a.text(), retained_b.text());
    let retained_c = engine
        .layout_retained(42, "score: 2", &style, 1.0)
        .expect("retained c");
    assert!(std::rc::Rc::ptr_eq(&retained_b, &retained_c));
    assert_eq!(engine.stats().retained_slots, 1);
    engine.clear_retained();
    assert_eq!(engine.stats().retained_slots, 0);
}

#[test]
fn dpi_change_clears_layout_cache_and_rerasterizes_at_new_size() {
    let mut ui = TestUi::new([400, 200], 1.0);
    let style = TextStyle::new(16.0);
    ui.frame(|painter| {
        painter
            .text("DPI test", Point::new(5.0, 5.0), &style)
            .expect("text 1x");
    });
    let glyphs_1x = ui.text().atlas_stats().glyphs;
    let uploads_1x = ui.text().atlas_stats().uploads;
    let misses_1x = ui.text().stats().cache_misses;
    assert!(glyphs_1x > 0);

    ui.set_pixels_per_point(2.0);
    ui.frame(|painter| {
        painter
            .text("DPI test", Point::new(5.0, 5.0), &style)
            .expect("text 2x");
    });
    let glyphs_2x = ui.text().atlas_stats().glyphs;
    assert!(glyphs_2x > 0);
    assert!(ui.text().atlas_stats().uploads > uploads_1x);
    assert!(ui.text().stats().cache_misses > misses_1x);
    assert!(!ui.deltas().is_empty());

    // Same DPI and text again: cached layout and glyphs, no uploads.
    ui.frame(|painter| {
        painter
            .text("DPI test", Point::new(5.0, 5.0), &style)
            .expect("text 2x cached");
    });
    assert!(ui.deltas().is_empty());
}

#[test]
fn shadow_and_outline_add_quads_and_a_dilated_glyph() {
    let mut plain = TestUi::new([300, 120], 1.0);
    let plain_style = TextStyle::new(28.0);
    plain.frame(|painter| {
        painter
            .text("A", Point::new(10.0, 10.0), &plain_style)
            .expect("plain");
    });
    let plain_quads = plain.draw_data().vertices_image.len() / 4;
    let plain_glyphs = plain.text().atlas_stats().glyphs;

    let mut decorated = TestUi::new([300, 120], 1.0);
    let style = TextStyle::new(28.0)
        .shadow(TextShadow::new(
            Color::srgba(0.0, 0.0, 0.0, 0.7),
            Vec2::new(2.0, 2.0),
        ))
        .outline(TextOutline::new(1.5, Color::BLACK));
    decorated.frame(|painter| {
        painter
            .text("A", Point::new(10.0, 10.0), &style)
            .expect("decorated");
    });
    let decorated_quads = decorated.draw_data().vertices_image.len() / 4;
    assert!(decorated_quads > plain_quads);
    assert!(decorated.text().atlas_stats().glyphs > plain_glyphs);
}

#[test]
fn atlas_evicts_lru_glyphs_and_rerasterizes_on_demand() {
    let mut engine = TextEngine::with_atlas_limits(16, 1);
    let mut textures = TextureRegistry::new();
    let mut deltas = TextureDeltas::new();
    let style = TextStyle::new(12.0);

    engine.begin_frame(1.0);
    draw_once(&mut engine, &mut textures, &mut deltas, "A", &style);
    let uploads_first = engine.atlas_stats().uploads;
    assert!(uploads_first > 0);
    assert_eq!(engine.atlas_stats().pages, 1);
    assert_eq!(engine.atlas_stats().evictions, 0);

    deltas.clear();
    engine.begin_frame(1.0);
    draw_once(&mut engine, &mut textures, &mut deltas, "B", &style);
    assert!(
        engine.atlas_stats().evictions > 0,
        "{:?}",
        engine.atlas_stats()
    );
    assert_eq!(engine.atlas_stats().pages, 1);
    assert!(!deltas.is_empty());
    let uploads_second = engine.atlas_stats().uploads;
    assert!(uploads_second > uploads_first);

    deltas.clear();
    engine.begin_frame(1.0);
    draw_once(&mut engine, &mut textures, &mut deltas, "A", &style);
    assert!(
        engine.atlas_stats().uploads > uploads_second,
        "{:?} vs {uploads_second}, deltas {}",
        engine.atlas_stats(),
        deltas.len()
    );
    assert_eq!(engine.atlas_stats().pages, 1);

    // Glyphs used in the current frame stay protected; a full page reports overflow instead.
    let mut tiny = TextEngine::with_atlas_limits(24, 1);
    let mut textures = TextureRegistry::new();
    let mut deltas = TextureDeltas::new();
    tiny.begin_frame(1.0);
    let style = TextStyle::new(16.0);
    let layout = tiny.layout("WW", &style, 1.0).expect("layout");
    tiny.emit_layout(&layout, Point::ZERO, &style, &mut textures, &mut deltas)
        .expect("emit");
    assert!(tiny.atlas_stats().overflow > 0, "{:?}", tiny.atlas_stats());
}

#[test]
fn missing_glyph_invalid_font_and_broken_font_bytes_are_safe() {
    let mut engine = TextEngine::new();
    engine.begin_frame(1.0);
    let invalid = TextStyle {
        font: FontId(9_999),
        ..TextStyle::new(16.0)
    };
    let layout = engine
        .layout("fallback", &invalid, 1.0)
        .expect("font fallback");
    assert!(layout.glyph_count() > 0);

    let missing = TextStyle::new(16.0);
    let layout = engine
        .layout("\u{10FFFF}\u{FFFD}", &missing, 1.0)
        .expect("missing glyph");
    let mut textures = TextureRegistry::new();
    let mut deltas = TextureDeltas::new();
    engine
        .emit_layout(&layout, Point::ZERO, &missing, &mut textures, &mut deltas)
        .expect("missing glyph emit");

    assert!(engine.add_font_bytes(Vec::new()).is_err());
    assert!(engine.add_font_bytes(b"not a font".to_vec()).is_err());
    assert!(
        engine
            .add_font_bytes(include_bytes!("../fonts/Inter-Regular.ttf")[..2048].to_vec())
            .is_err()
    );

    let font = engine
        .add_font_bytes(include_bytes!("../fonts/Inter-Regular.ttf").to_vec())
        .expect("valid font");
    assert_eq!(font, FontId(3));
    assert_eq!(engine.font_count(), 4);
    let custom = TextStyle {
        font,
        weight: FontWeight::Bold,
        ..TextStyle::new(18.0)
    };
    let layout = engine.layout("Custom", &custom, 1.0).expect("custom font");
    assert!(layout.glyph_count() > 0);

    assert!(
        engine
            .layout(
                "x",
                &TextStyle {
                    size: f32::NAN,
                    ..TextStyle::new(16.0)
                },
                1.0
            )
            .is_err()
    );
    let mut long = "a".repeat(crate::MAX_TEXT_BYTES + 1);
    assert!(engine.layout(&long, &missing, 1.0).is_err());
    long.clear();
}

#[test]
fn line_height_and_zero_size_are_validated() {
    let mut engine = TextEngine::new();
    engine.begin_frame(1.0);
    let style = TextStyle {
        line_height: 2.0,
        ..TextStyle::new(10.0)
    };
    let layout = engine.layout("line\nline", &style, 1.0).expect("layout");
    assert_eq!(layout.line_count(), 2);
    assert!(layout.size().height >= 40.0);
    let bad = TextStyle {
        line_height: 0.0,
        ..TextStyle::new(10.0)
    };
    assert!(engine.layout("bad", &bad, 1.0).is_err());
}

#[test]
fn selection_rect_scratch_is_reused() {
    let mut engine = TextEngine::new();
    engine.begin_frame(1.0);
    let layout = engine
        .layout("selectable", &TextStyle::new(14.0), 1.0)
        .expect("layout");
    let mut rects = Vec::new();
    layout.selection_rects(Default::default(), crate::TextCursor::new(0, 6), &mut rects);
    let capacity = rects.capacity();
    for _ in 0..5 {
        layout.selection_rects(Default::default(), crate::TextCursor::new(0, 6), &mut rects);
    }
    assert_eq!(rects.capacity(), capacity);
    let _ = Rect::ZERO;
}
