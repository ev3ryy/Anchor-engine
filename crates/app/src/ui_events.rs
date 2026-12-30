use std::time::Instant;

use ui::{ClipboardRequest, Event, InputState, ImeEvent, Modifiers};
use window::winit::event::WindowEvent;
use window::winit::keyboard::ModifiersState;
use window::winit::window::Window;

use crate::map;

/// Translates winit window events into the neutral UI input state. Pointer motion is coalesced by
/// `InputState`; text keys keep their order for focused text fields.
pub(crate) struct UiEvents {
    input: InputState,
    scale: f32,
    modifiers: Modifiers,
    start: Instant,
}

impl UiEvents {
    pub(crate) fn new(scale: f32) -> Self {
        let mut input = InputState::new();
        let scale = sanitize_scale(scale);
        input.set_scale(scale);
        Self {
            input,
            scale,
            modifiers: Modifiers::NONE,
            start: Instant::now(),
        }
    }

    pub(crate) fn input(&self) -> &InputState {
        &self.input
    }

    pub(crate) fn set_scale(&mut self, scale: f32) {
        let scale = sanitize_scale(scale);
        if scale != self.scale {
            self.scale = scale;
            self.input.feed(Event::ScaleChanged(scale));
        }
    }

    pub(crate) fn tick_time(&mut self) {
        self.input.set_time(self.start.elapsed().as_secs_f64());
    }

    pub(crate) fn end_frame(&mut self) {
        self.input.end_frame();
    }

    pub(crate) fn set_paste(&mut self, text: String) {
        self.input.set_pasted(text);
    }

    pub(crate) fn apply_clipboard(&mut self, request: Option<ClipboardRequest>) {
        match request {
            Some(ClipboardRequest::Copy(text)) | Some(ClipboardRequest::Cut(text)) => {
                window::clipboard_set(&text);
            }
            Some(ClipboardRequest::Paste) => {
                if let Some(text) = window::clipboard_get() {
                    self.set_paste(text);
                }
            }
            None => {}
        }
    }

    pub(crate) fn on_window_event(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.input.feed(Event::PointerMoved {
                    x: position.x as f32,
                    y: position.y as f32,
                    scale: self.scale,
                });
            }
            WindowEvent::CursorEntered { .. } => self.input.feed(Event::PointerEntered),
            WindowEvent::CursorLeft { .. } => self.input.feed(Event::PointerLeft),
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(button) = map::mouse_button(*button) {
                    self.input.feed(Event::PointerButton {
                        button,
                        pressed: state.is_pressed(),
                        repeat: false,
                    });
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = map::scroll(*delta);
                self.input.feed(Event::Wheel { x, y });
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.set_modifiers(modifiers.state());
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                if *is_synthetic && event.state.is_pressed() {
                    return;
                }
                let pressed = event.state.is_pressed();
                if pressed
                    && !self.modifiers.control
                    && !self.modifiers.alt
                    && !self.modifiers.super_key
                    && let Some(text) = event.text.as_ref()
                {
                    let text = text.as_str();
                    if !text.is_empty() && text != "\r" {
                        self.input.feed(Event::Text(text.to_string()));
                    }
                }
                if let window::winit::keyboard::PhysicalKey::Code(code) = event.physical_key
                    && let Some(key) = map::key(code)
                {
                    self.input.feed(Event::Key {
                        key,
                        pressed,
                        repeat: event.repeat,
                        modifiers: self.modifiers,
                    });
                }
            }
            WindowEvent::Ime(ime) => {
                use window::winit::event::Ime;
                let event = match ime {
                    Ime::Preedit(text, _) if !text.is_empty() => ImeEvent::Preedit(text.clone()),
                    Ime::Preedit(_, _) => ImeEvent::Cancel,
                    Ime::Commit(text) if !text.is_empty() => ImeEvent::Commit(text.clone()),
                    Ime::Commit(_) | Ime::Disabled => ImeEvent::Cancel,
                    Ime::Enabled => return,
                };
                self.input.feed(Event::Ime(event));
            }
            WindowEvent::Focused(focused) => self.input.feed(Event::Focused(*focused)),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.set_scale(*scale_factor as f32);
            }
            _ => {}
        }
    }

    fn set_modifiers(&mut self, state: ModifiersState) {
        self.modifiers = Modifiers {
            shift: state.shift_key(),
            control: state.control_key(),
            alt: state.alt_key(),
            super_key: state.super_key(),
        };
        self.input.feed(Event::ModifiersChanged(self.modifiers));
    }
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

#[allow(dead_code)]
fn _window_type_check(_: &Window) {}
