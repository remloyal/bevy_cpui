use bevy::input::ButtonState;
use bevy::input::keyboard::{KeyCode, KeyboardInput};
use bevy::input::mouse::{AccumulatedMouseScroll, MouseScrollUnit};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::convert;
use crate::runtime::CpuiRuntime;

/// Forwards Bevy's window/input state into `cpui::Context::input`.
///
/// CPUI clears `Input` at the end of every frame, so held state (`pointer`,
/// `down`, `shift`, `command`) has to be rewritten every frame.
pub(crate) fn forward_input(
    mut runtime: Option<NonSendMut<CpuiRuntime>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    scroll: Res<AccumulatedMouseScroll>,
    mut keyboard: MessageReader<KeyboardInput>,
    time: Res<Time<Real>>,
) {
    // The runtime only exists when the setup system found a primary window.
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };

    let size = runtime.logical_size;
    let cursor = window.cursor_position();
    let inside = cursor.is_some_and(|c| c.x >= 0.0 && c.y >= 0.0 && c.x < size.x && c.y < size.y);

    let mut input = cpui::Input::default();
    input.time = Some(runtime.base + time.elapsed());

    // The panel is anchored at (0, 0), so the window cursor position is already
    // in the panel's local logical coordinates.
    if inside {
        if let Some(c) = cursor {
            input.pointer = Some((c.x, c.y));
        }
    }

    let left = MouseButton::Left;
    input.down = inside && mouse.pressed(left);
    input.pressed = inside && mouse.just_pressed(left);
    // Deliver the release even if the pointer left the panel during a drag.
    input.released = mouse.just_released(left) && (inside || runtime.primary_down);
    input.secondary = inside && mouse.just_pressed(MouseButton::Right);

    // In reactive/low-power windows a fast click can report both the press and
    // the release in one update. CPUI needs a held frame to see the click, so
    // defer the release to the next frame.
    if input.pressed && input.released {
        input.released = false;
        input.down = true;
        runtime.pending_release = true;
    } else if runtime.pending_release {
        // Release even if the pointer left the panel in the meantime, so a
        // deferred click cannot leave a CPUI widget stuck in the pressed state.
        input.released = true;
        runtime.pending_release = false;
    }
    runtime.primary_down = input.down;

    if inside {
        let pixels = match scroll.unit {
            MouseScrollUnit::Line => scroll.delta * 32.0,
            MouseScrollUnit::Pixel => scroll.delta,
        };
        // Bevy reports positive delta upwards; CPUI expects positive downwards.
        input.scroll = -pixels.y;
        input.scroll_x = pixels.x;
    }

    input.shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);

    #[cfg(target_os = "macos")]
    let command = keys.pressed(KeyCode::SuperLeft) || keys.pressed(KeyCode::SuperRight);
    #[cfg(not(target_os = "macos"))]
    let command = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    input.command = command;

    // Always drain the keyboard messages so they cannot be replayed on a later
    // frame; only apply them while the panel would receive input.
    let keyboard_active = inside || runtime.text_focus;
    for event in keyboard.read() {
        if !keyboard_active || event.state != ButtonState::Pressed {
            continue;
        }

        if let Some(text) = &event.text {
            for ch in text.chars() {
                if !ch.is_control() {
                    input.text.push(ch);
                }
            }
        }

        if let Some(key) = convert::key(event.key_code, command) {
            let repeat_ok = matches!(
                key,
                cpui::Key::Backspace
                    | cpui::Key::Delete
                    | cpui::Key::Left
                    | cpui::Key::Right
                    | cpui::Key::Up
                    | cpui::Key::Down
                    | cpui::Key::WordLeft
                    | cpui::Key::WordRight
            );
            if !event.repeat || repeat_ok {
                input.keys.push(key);
            }
        }
    }

    if keyboard_active && command {
        if keys.just_pressed(KeyCode::KeyA) {
            input.keys.push(cpui::Key::SelectAll);
        }
        if keys.just_pressed(KeyCode::KeyC) {
            input.keys.push(cpui::Key::Copy);
        }
        if keys.just_pressed(KeyCode::KeyX) {
            input.keys.push(cpui::Key::Cut);
        }
    }

    runtime.ctx.input = input;
}
