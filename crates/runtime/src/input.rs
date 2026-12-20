use input::{Input, Key, MouseButton};

pub const KIND_KEY_DOWN: u32 = 1;
pub const KIND_KEY_UP: u32 = 2;
pub const KIND_MOUSE_MOVE: u32 = 3;
pub const KIND_MOUSE_BUTTON_DOWN: u32 = 4;
pub const KIND_MOUSE_BUTTON_UP: u32 = 5;
pub const KIND_MOUSE_WHEEL: u32 = 6;
pub const KIND_GAMEPAD_BUTTON_DOWN: u32 = 7;
pub const KIND_GAMEPAD_BUTTON_UP: u32 = 8;
pub const KIND_GAMEPAD_AXIS: u32 = 9;
pub const KIND_TEXT: u32 = 10;
pub const KIND_IME_PREEDIT: u32 = 11;
pub const KIND_DROP_PATH: u32 = 12;

/// One platform input event with c-engine's `InputEvent` v1 numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub kind: u32,
    pub device: u32,
    pub code: u32,
    pub a: i32,
    pub b: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IngestStats {
    pub dropped: u64,
    pub ignored: u64,
}

/// Applies a frame's platform input batch to the held/edge state.
///
/// Focus loss clears held keys and buttons before the batch is applied, so a key released while
/// another window had focus does not remain stuck. Unknown or device events are counted as ignored.
pub fn ingest_batch(
    input: &mut Input,
    events: &[InputEvent],
    dropped: u64,
    focused: Option<bool>,
) -> IngestStats {
    if let Some(focused) = focused {
        input.set_focused(focused);
    }
    let mut stats = IngestStats {
        dropped,
        ignored: 0,
    };
    for event in events {
        match event.kind {
            KIND_KEY_DOWN | KIND_KEY_UP => {
                let Some(key) = key_from_code(event.code, event.b != 0) else {
                    stats.ignored += 1;
                    continue;
                };
                let down = event.kind == KIND_KEY_DOWN;
                let repeat = down && input.key(key);
                input.set_key(key, down, repeat);
            }
            KIND_MOUSE_MOVE => {
                input.add_mouse_delta(event.a as f32, event.b as f32);
            }
            KIND_MOUSE_BUTTON_DOWN | KIND_MOUSE_BUTTON_UP => {
                let Some(button) = mouse_from_code(event.code) else {
                    stats.ignored += 1;
                    continue;
                };
                input.set_mouse_button(button, event.kind == KIND_MOUSE_BUTTON_DOWN);
            }
            KIND_MOUSE_WHEEL => {
                let delta = event.a as f32 / 120.0;
                if event.code == 1 {
                    input.add_scroll(delta, 0.0);
                } else {
                    input.add_scroll(0.0, delta);
                }
            }
            KIND_GAMEPAD_BUTTON_DOWN
            | KIND_GAMEPAD_BUTTON_UP
            | KIND_GAMEPAD_AXIS
            | KIND_TEXT
            | KIND_IME_PREEDIT
            | KIND_DROP_PATH => {
                stats.ignored += 1;
            }
            _ => {
                stats.ignored += 1;
            }
        }
    }
    stats
}

fn key_from_code(code: u32, extended: bool) -> Option<Key> {
    match code {
        0x41..=0x5a => Some(Key::ALL[(code - 0x41) as usize]),
        0x30..=0x39 => Some(Key::ALL[26 + (code - 0x30) as usize]),
        0x25 => Some(Key::ArrowLeft),
        0x26 => Some(Key::ArrowUp),
        0x27 => Some(Key::ArrowRight),
        0x28 => Some(Key::ArrowDown),
        0x10 => Some(if extended { Key::ShiftRight } else { Key::ShiftLeft }),
        0x11 => Some(if extended {
            Key::ControlRight
        } else {
            Key::ControlLeft
        }),
        0x12 => Some(if extended { Key::AltRight } else { Key::AltLeft }),
        0x5b => Some(Key::SuperLeft),
        0x5c => Some(Key::SuperRight),
        0x1b => Some(Key::Escape),
        0x20 => Some(Key::Space),
        _ => None,
    }
}

fn mouse_from_code(code: u32) -> Option<MouseButton> {
    match code {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Right),
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Back),
        4 => Some(MouseButton::Forward),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_keys_release_edges_and_focus_loss_work() {
        let mut input = Input::default();
        let events = [
            InputEvent {
                kind: KIND_KEY_DOWN,
                device: 0,
                code: b'A' as u32,
                a: 1,
                b: 0,
            },
            InputEvent {
                kind: KIND_KEY_DOWN,
                device: 0,
                code: b'A' as u32,
                a: 1,
                b: 0,
            },
        ];
        let stats = ingest_batch(&mut input, &events, 0, Some(true));
        assert_eq!(stats.ignored, 0);
        assert!(input.key(Key::A));
        assert!(input.key_pressed(Key::A));
        input.end_frame();
        assert!(input.key(Key::A));
        assert!(!input.key_pressed(Key::A));

        let release = [InputEvent {
            kind: KIND_KEY_UP,
            device: 0,
            code: b'A' as u32,
            a: 0,
            b: 0,
        }];
        ingest_batch(&mut input, &release, 0, Some(true));
        assert!(input.key_released(Key::A));

        let down = [InputEvent {
            kind: KIND_KEY_DOWN,
            device: 0,
            code: 0x11,
            a: 1,
            b: 1,
        }];
        ingest_batch(&mut input, &down, 0, Some(true));
        assert!(input.key(Key::ControlRight));
        input.set_focused(false);
        assert!(!input.key(Key::ControlRight));
    }

    #[test]
    fn mouse_buttons_wheel_and_move_are_translated() {
        let mut input = Input::default();
        let events = [
            InputEvent {
                kind: KIND_MOUSE_BUTTON_DOWN,
                device: 0,
                code: 0,
                a: 1,
                b: 0,
            },
            InputEvent {
                kind: KIND_MOUSE_MOVE,
                device: 0,
                code: 0,
                a: 4,
                b: -2,
            },
            InputEvent {
                kind: KIND_MOUSE_WHEEL,
                device: 0,
                code: 0,
                a: 120,
                b: 0,
            },
        ];
        let stats = ingest_batch(&mut input, &events, 3, None);
        assert_eq!(stats.dropped, 3);
        assert!(input.mouse_button_pressed(MouseButton::Left));
        assert_eq!(input.mouse_delta(), [4.0, -2.0]);
        assert_eq!(input.scroll(), [0.0, 1.0]);
    }
}
