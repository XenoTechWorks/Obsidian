//! Windowing and input.
//!
//! The window and event loop come from winit (Wayland and X11 on Linux).
//! [`Input`] turns winit events into per-frame state: keys held, keys pressed
//! this frame, and accumulated raw mouse motion for camera look.

use std::collections::HashSet;

pub use winit;
use winit::event::{DeviceEvent, ElementState, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window};

/// Per-frame input state.
#[derive(Default)]
pub struct Input {
    held: HashSet<KeyCode>,
    pressed: HashSet<KeyCode>,
    mouse_held: HashSet<MouseButton>,
    mouse_pressed: HashSet<MouseButton>,
    mouse_delta: (f64, f64),
    scroll: f32,
    focused: bool,
    cursor: (f64, f64),
}

impl Input {
    pub fn new() -> Self {
        Self { focused: true, ..Self::default() }
    }

    pub fn window_event(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else { return };
                match event.state {
                    ElementState::Pressed => {
                        if !event.repeat {
                            self.pressed.insert(code);
                        }
                        self.held.insert(code);
                    }
                    ElementState::Released => {
                        self.held.remove(&code);
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match state {
                ElementState::Pressed => {
                    self.mouse_held.insert(*button);
                    self.mouse_pressed.insert(*button);
                }
                ElementState::Released => {
                    self.mouse_held.remove(button);
                }
            },
            WindowEvent::MouseWheel { delta, .. } => {
                self.scroll += match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => *y,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x, position.y);
            }
            WindowEvent::Focused(f) => {
                self.focused = *f;
                if !f {
                    // Keys released while unfocused never reach us.
                    self.held.clear();
                    self.mouse_held.clear();
                }
            }
            _ => {}
        }
    }

    pub fn device_event(&mut self, event: &DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event {
            self.mouse_delta.0 += delta.0;
            self.mouse_delta.1 += delta.1;
        }
    }

    pub fn held(&self, key: KeyCode) -> bool {
        self.held.contains(&key)
    }

    /// True only in the frame the key went down.
    pub fn pressed(&self, key: KeyCode) -> bool {
        self.pressed.contains(&key)
    }

    pub fn mouse_pressed(&self, button: MouseButton) -> bool {
        self.mouse_pressed.contains(&button)
    }

    pub fn mouse_held(&self, button: MouseButton) -> bool {
        self.mouse_held.contains(&button)
    }

    pub fn mouse_delta(&self) -> (f64, f64) {
        self.mouse_delta
    }

    /// Cursor position in window pixels (when not grabbed).
    pub fn cursor(&self) -> (f64, f64) {
        self.cursor
    }

    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Clears per-frame state; call once at the end of each frame.
    pub fn end_frame(&mut self) {
        self.pressed.clear();
        self.mouse_pressed.clear();
        self.mouse_delta = (0.0, 0.0);
        self.scroll = 0.0;
    }
}

/// Grabs or releases the pointer for mouse look. Wayland supports only
/// `Locked`, X11 only `Confined`, so both are tried. Returns whether a grab
/// is in effect.
pub fn set_cursor_grab(window: &Window, grab: bool) -> bool {
    if !grab {
        let _ = window.set_cursor_grab(CursorGrabMode::None);
        window.set_cursor_visible(true);
        return false;
    }
    let ok = window
        .set_cursor_grab(CursorGrabMode::Locked)
        .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined))
        .map_err(|e| tracing::warn!("cannot grab the cursor: {e}"))
        .is_ok();
    window.set_cursor_visible(!ok);
    ok
}
