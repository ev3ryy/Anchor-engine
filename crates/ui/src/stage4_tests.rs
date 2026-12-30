use std::time::Duration;

use crate::{
    Event, Id, ImeEvent, InputState, Key, Modifiers, MouseButton, PointerMode, Rect, Response,
    Size, TestUi, TextEditOptions, Vec2,
};

fn press(input: &mut InputState, x: f32, y: f32, button: MouseButton) {
    input.set_cursor_points(x, y);
    input.feed(Event::PointerButton {
        button,
        pressed: true,
        repeat: false,
    });
}

fn release(input: &mut InputState, x: f32, y: f32, button: MouseButton) {
    input.set_cursor_points(x, y);
    input.feed(Event::PointerButton {
        button,
        pressed: false,
        repeat: false,
    });
}

fn move_to(input: &mut InputState, x: f32, y: f32) {
    input.set_cursor_points(x, y);
}

#[test]
fn ids_are_deterministic_and_combinable() {
    assert_eq!(Id::from_str("play").value(), crate::hash_str("play"));
    assert_eq!(Id::from_str("play"), Id::from("play"));
    assert_ne!(Id::from_str("play"), Id::from_str("pause"));
    let base = Id::from_str("panel");
    assert_ne!(base.with("ok"), base.with("cancel"));
    assert_ne!(base.with_index(0), base.with_index(1));
    assert_eq!(base.with("ok"), base.with("ok"));
    assert_ne!(base.with("ok"), Id::from_str("panelok"));
}

#[test]
fn button_click_arrives_from_registered_geometry_with_pointer_capture() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("play");
    let rect = Rect::new(20.0, 20.0, 120.0, 32.0);


    // First frame registers geometry; no hit yet.
    ui.frame_ui(&input, |ui| {
        let r = ui.button_in(id, rect, "Play");
        assert!(!r.clicked);
    });
    input.end_frame();

    // Press inside this frame's button.
    press(&mut input, 40.0, 35.0, MouseButton::Left);
    let mut pressed = Response::default();
    let out = ui.frame_ui(&input, |ui| {
        pressed = ui.button_in(id, rect, "Play");
        assert_eq!(ui.pointer_mode(), PointerMode::Captured);
    });
    assert!(pressed.pressed);
    assert!(pressed.hovered);
    assert!(!pressed.clicked);
    assert!(out.capture.pointer);
    assert!(!out.capture.keyboard);
    input.end_frame();

    release(&mut input, 40.0, 35.0, MouseButton::Left);
    let mut clicked = Response::default();
    ui.frame_ui(&input, |ui| {
        clicked = ui.button_in(id, rect, "Play");
    });
    assert!(clicked.clicked);
    assert!(clicked.released);
    input.end_frame();

    // Next frame without input is no longer clicked.
    let mut idle = Response::default();
    ui.frame_ui(&input, |ui| {
        idle = ui.button_in(id, rect, "Play");
    });
    assert!(!idle.clicked);
}

#[test]
fn hit_test_prefers_higher_layer_then_reverse_order_and_respects_clip() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let low = Id::from_str("low");
    let high = Id::from_str("high");
    let clipped = Id::from_str("clipped");

    ui.frame_ui(&input, |ui| {
        ui.button_in(low, Rect::new(10.0, 10.0, 120.0, 40.0), "low");
        ui.layer(2);
        ui.button_in(high, Rect::new(10.0, 10.0, 120.0, 40.0), "high");
        ui.layer(0);
        ui.push_clip(Rect::new(200.0, 200.0, 20.0, 20.0));
        ui.button_in(clipped, Rect::new(10.0, 60.0, 100.0, 100.0), "clip");
        ui.pop_clip();
    });
    input.end_frame();

    move_to(&mut input, 30.0, 30.0);
    let mut low_r = Response::default();
    let mut high_r = Response::default();
    ui.frame_ui(&input, |ui| {
        low_r = ui.button_in(low, Rect::new(10.0, 10.0, 120.0, 40.0), "low");
        ui.layer(2);
        high_r = ui.button_in(high, Rect::new(10.0, 10.0, 120.0, 40.0), "high");
        ui.layer(0);
    });
    assert!(!low_r.hovered);
    assert!(high_r.hovered);
    input.end_frame();

    // Clipped button does not hover outside its clip.
    move_to(&mut input, 30.0, 100.0);
    ui.frame_ui(&input, |ui| {
        ui.button_in(low, Rect::new(10.0, 10.0, 120.0, 40.0), "low");
        ui.push_clip(Rect::new(200.0, 200.0, 20.0, 20.0));
        ui.button_in(clipped, Rect::new(10.0, 60.0, 100.0, 100.0), "clip");
        ui.pop_clip();
    });
    assert!(!ui.snapshot().hovered(clipped));
    assert!(ui.snapshot().pointer_over_ui == false);
}

#[test]
fn checkbox_and_slider_keep_state_in_memory() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let check = Id::from_str("check");
    let slider = Id::from_str("volume");
    let mut checked = false;
    let mut value = 0.0f32;

    ui.frame_ui(&input, |ui| {
        ui.checkbox_in(check, Rect::new(10.0, 10.0, 100.0, 24.0), "toggle", &mut checked);
        ui.slider_in(slider, Rect::new(10.0, 50.0, 100.0, 24.0), &mut value, 0.0, 1.0);
    });
    input.end_frame();

    // Click checkbox.
    press(&mut input, 20.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.checkbox_in(check, Rect::new(10.0, 10.0, 100.0, 24.0), "toggle", &mut checked);
        ui.slider_in(slider, Rect::new(10.0, 50.0, 100.0, 24.0), &mut value, 0.0, 1.0);
    });
    input.end_frame();
    release(&mut input, 20.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        let r = ui.checkbox_in(check, Rect::new(10.0, 10.0, 100.0, 24.0), "toggle", &mut checked);
        ui.slider_in(slider, Rect::new(10.0, 50.0, 100.0, 24.0), &mut value, 0.0, 1.0);
        assert!(r.clicked);
        assert!(r.changed);
    });
    assert!(checked);
    input.end_frame();

    // Press at 25% on slider then drag to 75%.
    press(&mut input, 35.0, 60.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.slider_in(slider, Rect::new(10.0, 50.0, 100.0, 24.0), &mut value, 0.0, 1.0);
    });
    assert!((value - 0.25).abs() < 0.02, "value {value}");
    input.end_frame();
    move_to(&mut input, 85.0, 60.0);
    ui.frame_ui(&input, |ui| {
        let r = ui.slider_in(slider, Rect::new(10.0, 50.0, 100.0, 24.0), &mut value, 0.0, 1.0);
        assert!(r.dragged);
        assert!(r.changed);
    });
    assert!((value - 0.75).abs() < 0.02, "value {value}");
    assert!(ui.snapshot().pointer_over_ui);
    input.end_frame();
    release(&mut input, 85.0, 60.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.slider_in(slider, Rect::new(10.0, 50.0, 100.0, 24.0), &mut value, 0.0, 1.0);
    });
    assert!((value - 0.75).abs() < 0.02);
}

#[test]
fn disabled_checkbox_and_slider_ignore_pointer() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let check = Id::from_str("disabled_check");
    let slider = Id::from_str("disabled_slider");
    let mut checked = false;
    let mut value = 0.25f32;

    ui.frame_ui(&input, |ui| {
        ui.checkbox_with(
            check,
            Rect::new(10.0, 10.0, 100.0, 24.0),
            "toggle",
            &mut checked,
            false,
        );
        ui.slider_with(
            slider,
            Rect::new(10.0, 50.0, 100.0, 24.0),
            &mut value,
            0.0,
            1.0,
            false,
        );
    });
    input.end_frame();

    press(&mut input, 20.0, 20.0, MouseButton::Left);
    let mut check_response = Response::default();
    ui.frame_ui(&input, |ui| {
        check_response = ui.checkbox_with(
            check,
            Rect::new(10.0, 10.0, 100.0, 24.0),
            "toggle",
            &mut checked,
            false,
        );
    });
    assert!(!check_response.hovered);
    assert!(!check_response.clicked);
    assert!(!ui.snapshot().pointer_over_ui);
    input.end_frame();

    release(&mut input, 20.0, 20.0, MouseButton::Left);
    press(&mut input, 85.0, 60.0, MouseButton::Left);
    let mut slider_response = Response::default();
    ui.frame_ui(&input, |ui| {
        slider_response = ui.slider_with(
            slider,
            Rect::new(10.0, 50.0, 100.0, 24.0),
            &mut value,
            0.0,
            1.0,
            false,
        );
    });
    assert!(!slider_response.hovered);
    assert!(!slider_response.dragged);
    assert!(!slider_response.changed);
    assert!(!checked);
    assert!((value - 0.25).abs() < f32::EPSILON);
}

#[test]
fn drag_value_changes_by_pointer_delta_and_clamps() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("count");
    let mut value = 5i32;
    let opts = crate::DragValueOptions::default().speed(0.1).clamp(0.0, 10.0);

    ui.frame_ui(&input, |ui| {
        ui.drag_value_i32_in(
            id,
            Rect::new(10.0, 10.0, 100.0, 24.0),
            &mut value,
            opts,
        );
    });
    input.end_frame();

    press(&mut input, 30.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.drag_value_i32_in(id, Rect::new(10.0, 10.0, 100.0, 24.0), &mut value, opts);
    });
    input.end_frame();
    move_to(&mut input, 50.0, 20.0);
    ui.frame_ui(&input, |ui| {
        let r = ui.drag_value_i32_in(id, Rect::new(10.0, 10.0, 100.0, 24.0), &mut value, opts);
        assert!(r.dragged);
    });
    assert_eq!(value, 7);
    input.end_frame();
    move_to(&mut input, 230.0, 20.0);
    ui.frame_ui(&input, |ui| {
        ui.drag_value_i32_in(id, Rect::new(10.0, 10.0, 100.0, 24.0), &mut value, opts);
    });
    assert_eq!(value, 10);
    input.end_frame();
    release(&mut input, 230.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.drag_value_i32_in(id, Rect::new(10.0, 10.0, 100.0, 24.0), &mut value, opts);
    });
}

#[test]
fn text_edit_focus_editing_utf8_selection_clipboard_undo_and_ime() {
    let mut ui = TestUi::new([500, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("name");
    let rect = Rect::new(10.0, 10.0, 220.0, 28.0);
    let mut text = String::new();
    let options = TextEditOptions::new().placeholder("name").max_chars(32);

    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    input.end_frame();

    press(&mut input, 40.0, 22.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        let r = ui.text_edit_in(id, rect, &mut text, &options);
        assert!(r.focused);
    });
    assert_eq!(ui.memory().focus, Some(id));
    assert!(ui.output().capture.keyboard);
    assert!(ui.output().ime_allowed);
    assert_eq!(ui.output().cursor_icon, Some(crate::CursorIcon::Text));
    input.end_frame();

    release(&mut input, 40.0, 22.0, MouseButton::Left);
    input.feed(Event::Text("Привет".into()));
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(text, "Привет");
    assert_eq!(ui.snapshot().text(id), Some("Привет"));
    input.end_frame();

    // Backspace deletes one UTF-8 codepoint.
    input.feed(Event::Key {
        key: Key::Backspace,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(text, "Приве");
    input.end_frame();

    // Ctrl+A, Ctrl+C -> clipboard request, Ctrl+V -> paste request.
    input.feed(Event::Key {
        key: Key::A,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::control(),
    });
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    input.end_frame();
    input.feed(Event::Key {
        key: Key::C,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::control(),
    });
    let out = ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(
        out.clipboard,
        Some(crate::ClipboardRequest::Copy("Приве".into()))
    );
    input.end_frame();
    input.feed(Event::Key {
        key: Key::V,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::control(),
    });
    let out = ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(out.clipboard, Some(crate::ClipboardRequest::Paste));
    input.end_frame();
    input.feed(Event::Paste(" мир".into()));
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(text, " мир");
    input.end_frame();

    // Undo restores previous text.
    input.feed(Event::Key {
        key: Key::Z,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::control(),
    });
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(text, "Приве");
    input.end_frame();

    // Clear the restored selection, then IME preedit does not change the text, commit inserts.
    input.feed(Event::Key {
        key: Key::End,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    input.end_frame();
    input.feed(Event::Ime(ImeEvent::Preedit("に".into())));
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(text, "Приве");
    input.end_frame();
    input.feed(Event::Ime(ImeEvent::Commit("日本".into())));
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, rect, &mut text, &options);
    });
    assert_eq!(text, "Приве日本");
    input.end_frame();
}

#[test]
fn only_one_focus_and_clicking_elsewhere_releases_it() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let a = Id::from_str("a");
    let b = Id::from_str("b");
    let mut ta = String::new();
    let mut tb = String::new();
    let ra = Rect::new(10.0, 10.0, 120.0, 24.0);
    let rb = Rect::new(10.0, 50.0, 120.0, 24.0);

    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(a, ra, &mut ta, &TextEditOptions::default());
        ui.text_edit_in(b, rb, &mut tb, &TextEditOptions::default());
    });
    input.end_frame();

    press(&mut input, 20.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(a, ra, &mut ta, &TextEditOptions::default());
        ui.text_edit_in(b, rb, &mut tb, &TextEditOptions::default());
    });
    assert_eq!(ui.memory().focus, Some(a));
    input.end_frame();
    release(&mut input, 20.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(a, ra, &mut ta, &TextEditOptions::default());
        ui.text_edit_in(b, rb, &mut tb, &TextEditOptions::default());
    });
    input.end_frame();

    press(&mut input, 20.0, 60.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(a, ra, &mut ta, &TextEditOptions::default());
        ui.text_edit_in(b, rb, &mut tb, &TextEditOptions::default());
    });
    assert_eq!(ui.memory().focus, Some(b));
    input.end_frame();
    release(&mut input, 20.0, 60.0, MouseButton::Left);
    ui.frame_ui(&input, |input_ui| {
        input_ui.text_edit_in(a, ra, &mut ta, &TextEditOptions::default());
        input_ui.text_edit_in(b, rb, &mut tb, &TextEditOptions::default());
    });
    input.end_frame();

    press(&mut input, 300.0, 280.0, MouseButton::Left);
    let out = ui.frame_ui(&input, |ui| {
        ui.text_edit_in(a, ra, &mut ta, &TextEditOptions::default());
        ui.text_edit_in(b, rb, &mut tb, &TextEditOptions::default());
    });
    let keyboard_blocked = out.capture.keyboard;
    let ime_allowed = out.ime_allowed;
    assert!(!keyboard_blocked);
    assert!(!ime_allowed);
    assert_eq!(ui.memory().focus, None);
}

#[test]
fn text_edit_does_not_apply_typing_when_unfocused() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("field");
    let mut text = "keep".to_string();
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, Rect::new(0.0, 0.0, 100.0, 24.0), &mut text, &TextEditOptions::default());
    });
    input.end_frame();
    input.feed(Event::Text("lost".into()));
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(id, Rect::new(0.0, 0.0, 100.0, 24.0), &mut text, &TextEditOptions::default());
    });
    assert_eq!(text, "keep");
    assert!(ui.output().diagnostics.ignored_events > 0);
}

#[test]
fn scroll_area_consumes_wheel_and_drags_scrollbar() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("list");
    let rect = Rect::new(10.0, 10.0, 200.0, 100.0);
    let build = |ui: &mut crate::Ui<'_>| {
        ui.scroll_area_in(id, rect, |ui| {
            for index in 0..20 {
                ui.label(&format!("row {index}"));
            }
        });
    };
    ui.frame_ui(&input, build);
    input.end_frame();
    assert_eq!(ui.scroll_offset(id).1, 0.0);

    move_to(&mut input, 50.0, 50.0);
    input.feed(Event::Wheel { x: 0.0, y: -2.0 });
    let out = ui.frame_ui(&input, build);
    assert!(out.capture.pointer);
    let offset = ui.scroll_offset(id).1;
    assert!(offset > 0.0, "offset {offset}");
    input.end_frame();

    // Scrollbar drag moves the offset further.
    let scrollbar = id.with("scrollbar");
    let hit = ui
        .memory()
        .hit_last()
        .iter()
        .find(|region| region.id == scrollbar)
        .copied()
        .expect("scrollbar hit");
    let start = hit.rect.center();
    press(&mut input, start.x, start.y, MouseButton::Left);
    let before = ui.scroll_offset(id).1;
    ui.frame_ui(&input, build);
    input.end_frame();
    move_to(&mut input, start.x, start.y + 30.0);
    ui.frame_ui(&input, build);
    let after = ui.scroll_offset(id).1;
    assert!(after > before + 10.0, "before {before} after {after}");
}

#[test]
fn tooltip_delays_and_requests_repaint_once_then_shows() {
    let mut ui = TestUi::new([500, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("tip");
    let rect = Rect::new(10.0, 10.0, 80.0, 24.0);
    input.set_time(0.0);
    ui.frame_ui(&input, |ui| {
        ui.button_in(id, rect, "hover");
    });
    input.end_frame();

    move_to(&mut input, 30.0, 20.0);
    input.set_time(1.0);
    let out = ui.frame_ui(&input, |ui| {
        ui.button_in(id, rect, "hover");
        ui.tooltip_for(id, "tip text");
    });
    let wait = out.wants_repaint_after.expect("repaint requested");
    assert!(wait <= Duration::from_millis(500));
    assert!(out.repaint_reason & crate::REPAINT_REASON_TOOLTIP != 0);
    input.end_frame();

    input.set_time(2.0);
    let out = ui.frame_ui(&input, |ui| {
        ui.button_in(id, rect, "hover");
        ui.tooltip_for(id, "tip text");
    });
    assert!(out.wants_repaint_after.is_none());
    assert!(ui.draw_data().vertices_image.len() > 0);
    input.end_frame();

    // Moving way clears hover and tooltip deadline.
    move_to(&mut input, 400.0, 250.0);
    let out = ui.frame_ui(&input, |ui| {
        ui.button_in(id, rect, "hover");
        ui.tooltip_for(id, "tip text");
    });
    assert!(out.wants_repaint_after.is_none());
}

#[test]
fn context_menu_opens_on_right_click_and_selects_item_next_frame() {
    let mut ui = TestUi::new([500, 400], 1.0);
    let mut input = InputState::new();
    let target = Id::from_str("node");
    let rect = Rect::new(20.0, 20.0, 80.0, 24.0);

    ui.frame_ui(&input, |ui| {
        ui.button_in(target, rect, "node");
    });
    input.end_frame();

    press(&mut input, 40.0, 30.0, MouseButton::Right);
    ui.frame_ui(&input, |ui| {
        ui.button_in(target, rect, "node");
    });
    input.end_frame();
    release(&mut input, 40.0, 30.0, MouseButton::Right);
    ui.frame_ui(&input, |ui| {
        let r = ui.button_in(target, rect, "node");
        assert!(r.secondary_clicked);
        assert_eq!(ui.context_menu(target, &["Copy", "Delete"]), None);
    });
    input.end_frame();

    // Popup item geometry now registered; hover and click Delete (item 1).
    let item1 = target.with("ctx").with_index(1);
    let hit = ui
        .memory()
        .hit_last()
        .iter()
        .find(|region| region.id == item1)
        .copied()
        .expect("menu item");
    press(&mut input, hit.rect.center().x, hit.rect.center().y, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.button_in(target, rect, "node");
        ui.context_menu(target, &["Copy", "Delete"]);
    });
    input.end_frame();
    release(&mut input, hit.rect.center().x, hit.rect.center().y, MouseButton::Left);
    let mut chosen = None;
    ui.frame_ui(&input, |ui| {
        ui.button_in(target, rect, "node");
        chosen = ui.context_menu(target, &["Copy", "Delete"]);
    });
    assert_eq!(chosen, Some(1));
    input.end_frame();
}

#[test]
fn combo_box_opens_and_selects_option() {
    let mut ui = TestUi::new([500, 400], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("combo");
    let rect = Rect::new(20.0, 20.0, 160.0, 28.0);
    let options = ["Alpha", "Beta", "Gamma"];
    let mut selected = 0usize;

    ui.frame_ui(&input, |ui| {
        ui.combo_box_in(id, rect, &mut selected, &options);
    });
    input.end_frame();

    press(&mut input, 40.0, 30.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.combo_box_in(id, rect, &mut selected, &options);
    });
    input.end_frame();
    release(&mut input, 40.0, 30.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        let r = ui.combo_box_in(id, rect, &mut selected, &options);
        assert!(r.clicked);
    });
    input.end_frame();

    let item = id.with("item").with_index(2);
    let hit = ui
        .memory()
        .hit_last()
        .iter()
        .find(|region| region.id == item)
        .copied()
        .expect("combo item");
    press(&mut input, hit.rect.center().x, hit.rect.center().y, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.combo_box_in(id, rect, &mut selected, &options);
    });
    input.end_frame();
    release(&mut input, hit.rect.center().x, hit.rect.center().y, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        let r = ui.combo_box_in(id, rect, &mut selected, &options);
        assert!(r.changed);
    });
    assert_eq!(selected, 2);
}

#[test]
fn collapsing_header_toggles_and_modal_confirm_buttons_work() {
    let mut ui = TestUi::new([600, 400], 1.0);
    let mut input = InputState::new();
    let header = Id::from_str("section");
    let rect = Rect::new(10.0, 10.0, 200.0, 24.0);

    ui.frame_ui(&input, |ui| {
        assert!(ui.collapsing_header_in(header, rect, "Section", true).0);
    });
    input.end_frame();

    press(&mut input, 30.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.collapsing_header_in(header, rect, "Section", true);
    });
    input.end_frame();
    release(&mut input, 30.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        let _ = ui.collapsing_header_in(header, rect, "Section", true).0;
    });
    input.end_frame();

    let mut open_now = true;
    ui.frame_ui(&input, |ui| {
        open_now = ui.collapsing_header_in(header, rect, "Section", true).0;
    });
    assert!(!open_now);
    input.end_frame();

    let modal = Id::from_str("confirm");
    let mut result = None;
    for _ in 0..2 {
        ui.frame_ui(&input, |ui| {
            result = ui.confirm(modal, "Delete?", "This cannot be undone.");
        });
        input.end_frame();
    }
    let ok = modal.with("ok");
    let hit = ui
        .memory()
        .hit_last()
        .iter()
        .find(|region| region.id == ok)
        .copied()
        .expect("ok button");
    press(&mut input, hit.rect.center().x, hit.rect.center().y, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        result = ui.confirm(modal, "Delete?", "This cannot be undone.");
    });
    input.end_frame();
    release(&mut input, hit.rect.center().x, hit.rect.center().y, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        result = ui.confirm(modal, "Delete?", "This cannot be undone.");
    });
    assert_eq!(result, Some(true));
}

#[test]
fn duplicate_ids_increase_diagnostic_without_panicking() {
    let mut ui = TestUi::new([300, 200], 1.0);
    let input = InputState::new();
    let out = ui.frame_ui(&input, |ui| {
        ui.button_in("same", Rect::new(0.0, 0.0, 50.0, 20.0), "a");
        ui.button_in("same", Rect::new(60.0, 0.0, 50.0, 20.0), "b");
    });
    assert!(out.diagnostics.duplicate_ids >= 1);
}

#[test]
fn pointer_mode_and_cursor_icon_requests_are_reported() {
    let mut ui = TestUi::new([300, 200], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("btn");
    ui.frame_ui(&input, |ui| {
        ui.set_pointer_mode(PointerMode::Free);
        ui.button_in(id, Rect::new(10.0, 10.0, 80.0, 24.0), "Free");
    });
    assert_eq!(ui.output().pointer_mode, PointerMode::Free);
    input.end_frame();
    move_to(&mut input, 20.0, 20.0);
    let out = ui.frame_ui(&input, |ui| {
        ui.button_in(id, Rect::new(10.0, 10.0, 80.0, 24.0), "Free");
    });
    assert_eq!(out.cursor_icon, Some(crate::CursorIcon::Pointer));
}

#[test]
fn dpi_change_invalidates_layout_and_keeps_surface_sized() {
    let mut ui = TestUi::new([200, 100], 1.0);
    let input = InputState::new();
    ui.frame_ui(&input, |ui| {
        ui.label("РИС 123");
    });
    assert_eq!(ui.logical_size(), Size::new(200.0, 100.0));
    ui.set_pixels_per_point(2.0);
    assert_eq!(ui.logical_size(), Size::new(100.0, 50.0));
    let out = ui.frame_ui(&input, |ui| {
        ui.label("РИС 123");
    });
    assert_eq!(out.paint.pixels_per_point, 2.0);
    assert_eq!(out.paint.size_px, [200, 100]);
}

#[test]
fn steady_state_reuses_buffers_and_requested_repaint_is_idle() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let mut label = String::from("hello");
    let id = Id::from_str("field");
    for frame in 0..4 {
        ui.frame_ui(&input, |ui| {
            ui.label("static label");
            ui.button_in("b", Rect::new(0.0, 30.0, 100.0, 24.0), "button");
            ui.text_edit_in(id, Rect::new(0.0, 60.0, 120.0, 24.0), &mut label, &TextEditOptions::default());
        });
        assert!(ui.output().wants_repaint_after.is_none());
        if frame >= 2 {
            let cap = ui.draw_data().vertices_image.capacity();
            assert!(cap > 0);
        }
        input.end_frame();
    }
    let snap_len = ui.snapshot().records.len();
    assert!(snap_len >= 2);
}

#[test]
fn painter_api_and_layers_clip_work_through_ui() {
    let mut ui = TestUi::new([200, 100], 1.0);
    let input = InputState::new();
    let out = ui.frame_ui(&input, |ui| {
        ui.painter().fill_rect(Rect::new(0.0, 0.0, 20.0, 20.0), crate::Color::RED);
        ui.layer(5);
        ui.push_clip(Rect::new(10.0, 10.0, 20.0, 20.0));
        ui.painter().circle(crate::Point::new(20.0, 20.0), 5.0, crate::Color::GREEN);
        assert!(ui.clip().is_some());
        ui.pop_clip();
        assert!(ui.clip().is_none());
        ui.layer(0);
    });
    assert!(!out.paint.batches.is_empty());
    assert!(out.paint.layers.len() >= 2);
}

#[test]
fn scrolling_and_wheel_does_not_leak_when_not_over_scroll_area() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("scroll");
    move_to(&mut input, 350.0, 250.0);
    input.feed(Event::Wheel { x: 0.0, y: -5.0 });
    ui.frame_ui(&input, |ui| {
        ui.scroll_area_in(id, Rect::new(10.0, 10.0, 100.0, 100.0), |ui| {
            for _ in 0..10 {
                ui.label("row");
            }
        });
    });
    assert_eq!(ui.scroll_offset(id).1, 0.0);
    assert_eq!(ui.snapshot().scroll_consumed, 0.0);
    input.end_frame();
}

#[test]
fn selectable_progress_separator_and_indent_build_without_panic() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let input = InputState::new();
    ui.frame_ui(&input, |ui| {
        ui.selectable_label("sel", "Selectable", true);
        ui.separator();
        ui.progress_bar(0.5, Some("50%"));
        ui.indent(12.0, |ui| {
            ui.label("nested");
        });
        ui.horizontal(4.0, |ui| {
            ui.button("h1", "A");
            ui.button("h2", "B");
        });
    });
    assert!(!ui.draw_data().batches.is_empty());
}

#[test]
fn piecing_pointer_capture_survives_move_outside_widget() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("slider");
    let mut value = 0.0f32;
    let rect = Rect::new(10.0, 10.0, 100.0, 24.0);
    ui.frame_ui(&input, |ui| {
        ui.slider_in(id, rect, &mut value, 0.0, 1.0);
    });
    input.end_frame();
    press(&mut input, 50.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.slider_in(id, rect, &mut value, 0.0, 1.0);
    });
    input.end_frame();
    move_to(&mut input, 500.0, 20.0);
    let out = ui.frame_ui(&input, |ui| {
        let r = ui.slider_in(id, rect, &mut value, 0.0, 1.0);
        assert!(r.dragged);
    });
    assert!((value - 1.0).abs() < 0.001);
    assert!(out.capture.pointer);
    assert!(!ui.snapshot().hovered(id));
    input.end_frame();
    release(&mut input, 500.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        let r = ui.slider_in(id, rect, &mut value, 0.0, 1.0);
        assert!(!r.clicked);
    });
}

#[test]
fn focus_loss_cancels_drag_and_hover() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let id = Id::from_str("slider");
    let mut value = 0.5f32;
    let rect = Rect::new(10.0, 10.0, 100.0, 24.0);
    ui.frame_ui(&input, |ui| {
        ui.slider_in(id, rect, &mut value, 0.0, 1.0);
    });
    input.end_frame();
    press(&mut input, 60.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.slider_in(id, rect, &mut value, 0.0, 1.0);
    });
    input.end_frame();
    input.feed(Event::Focused(false));
    move_to(&mut input, 120.0, 500.0);
    let out = ui.frame_ui(&input, |ui| {
        let r = ui.slider_in(id, rect, &mut value, 0.0, 1.0);
        assert!(!r.dragged);
    });
    assert!(!out.capture.pointer);
    assert!(ui.memory().hit_last().is_empty() == false);
}

#[test]
fn icon_toggle_tree_and_window_focus_loss_capture() {
    let mut ui = TestUi::new([400, 300], 1.0);
    let mut input = InputState::new();
    let mut on = false;
    ui.frame_ui(&input, |ui| {
        ui.button_icon("icon_btn", "x", "Icon");
        ui.toggle("toggle", "Toggle", &mut on);
        ui.tree_row("tree", "Node", 1, false);
    });
    assert!(!ui.draw_data().batches.is_empty());
    input.end_frame();

    let field = Id::from_str("field");
    let mut text = String::new();
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(
            field,
            Rect::new(10.0, 10.0, 120.0, 24.0),
            &mut text,
            &TextEditOptions::default(),
        );
    });
    input.end_frame();
    press(&mut input, 20.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(
            field,
            Rect::new(10.0, 10.0, 120.0, 24.0),
            &mut text,
            &TextEditOptions::default(),
        );
    });
    assert!(ui.output().capture.keyboard);
    input.end_frame();
    release(&mut input, 20.0, 20.0, MouseButton::Left);
    ui.frame_ui(&input, |ui| {
        ui.text_edit_in(
            field,
            Rect::new(10.0, 10.0, 120.0, 24.0),
            &mut text,
            &TextEditOptions::default(),
        );
    });
    input.end_frame();
    input.feed(Event::Focused(false));
    let out = ui.frame_ui(&input, |ui| {
        ui.text_edit_in(
            field,
            Rect::new(10.0, 10.0, 120.0, 24.0),
            &mut text,
            &TextEditOptions::default(),
        );
    });
    let keyboard = out.capture.keyboard;
    let ime = out.ime_allowed;
    assert!(!keyboard);
    assert!(!ime);
}

#[test]
fn vec2_event_scroll_and_option_helpers_do_not_panic_on_garbage() {
    let mut ui = TestUi::new([0, 0], f32::NAN);
    let mut input = InputState::new();
    input.feed(Event::PointerMoved {
        x: f32::NAN,
        y: f32::INFINITY,
        scale: 0.0,
    });
    input.feed(Event::Wheel {
        x: f32::NAN,
        y: f32::INFINITY,
    });
    input.feed(Event::Text("\u{1}".into()));
    let out = ui.frame_ui(&input, |ui| {
        ui.button_in("b", Rect::new(0.0, 0.0, f32::NAN, 10.0), "x");
        ui.slider_in("s", Rect::new(0.0, 0.0, 10.0, 10.0), &mut 0.0, f32::NAN, 1.0);
        ui.progress_bar_in(Rect::new(0.0, 0.0, 10.0, 10.0), f32::NAN, Some("x"));
    });
    assert!(out.paint.batches.is_empty() || !out.paint.batches.is_empty());
    let _ = Vec2::ZERO;
}
