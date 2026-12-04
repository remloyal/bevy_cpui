use bevy::input::ButtonState;
use bevy::input::keyboard::{KeyCode, KeyboardInput};
use bevy::input::mouse::{AccumulatedMouseScroll, MouseScrollUnit};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::config::{CpuiConfig, CpuiInputState};
use crate::convert;
use crate::node::CpuiPanel;
use crate::runtime::CpuiRuntime;

/// Hit-tests the CPUI snapshot at the cursor and updates Bevy's `Pickable`
/// state for the overlay.
///
/// This runs in `PreUpdate`, before the picking backend, using the snapshot
/// that was presented last frame. Sampling in the render system (after
/// picking) would leave `Pickable` one frame stale: moving from a CPUI widget
/// to a Bevy button and clicking immediately would send the first click to the
/// overlay instead of the button.
pub(crate) fn hit_test_overlay(
    mut runtime: Option<NonSendMut<CpuiRuntime>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut panels: Query<&mut Pickable, With<CpuiPanel>>,
    mut input_state: ResMut<CpuiInputState>,
) {
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let cursor = window.cursor_position();

    let pointer_over_ui = if runtime.transparent {
        // Only painted CPUI pixels block the scene/UI behind. The dialog scrim
        // paints the whole window, so an open modal blocks everything.
        cursor.is_some_and(|c| snapshot_has_alpha(runtime.target.snapshot(), c, runtime.scale))
    } else {
        cursor.is_some_and(|c| {
            c.x >= 0.0 && c.y >= 0.0 && c.x < runtime.logical_size.x && c.y < runtime.logical_size.y
        })
    };

    runtime.last_pointer_over_ui = runtime.pointer_over_ui;
    runtime.pointer_over_ui = pointer_over_ui;
    input_state.pointer_over_ui = pointer_over_ui;
    input_state.text_focus = runtime.text_focus;

    if runtime.transparent {
        for mut pickable in &mut panels {
            *pickable = if pointer_over_ui {
                Pickable::default()
            } else {
                Pickable::IGNORE
            };
        }
    }
}

fn snapshot_alpha(snapshot: &cpui::Snapshot, cursor: Vec2, scale: f32) -> u8 {
    let x = (cursor.x * scale).floor();
    let y = (cursor.y * scale).floor();
    if x < 0.0 || y < 0.0 {
        return 0;
    }
    let (x, y) = (x as u32, y as u32);
    if x >= snapshot.width || y >= snapshot.height {
        return 0;
    }
    snapshot
        .pixels
        .get((y * snapshot.width + x) as usize)
        .map_or(0, |pixel| (pixel >> 24) as u8)
}

fn snapshot_has_alpha(snapshot: &cpui::Snapshot, cursor: Vec2, scale: f32) -> bool {
    snapshot_alpha(snapshot, cursor, scale) > 0
}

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
    config: Res<CpuiConfig>,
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

    let mut input = cpui::Input::default();
    input.time = Some(runtime.base + time.elapsed());

    let size = runtime.logical_size;
    let cursor = window.cursor_position();
    let inside = cursor.is_some_and(|c| c.x >= 0.0 && c.y >= 0.0 && c.x < size.x && c.y < size.y);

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

    // In overlay mode, only scroll CPUI when the pointer is over painted UI.
    let scroll_active = inside && (!runtime.transparent || runtime.pointer_over_ui);
    if scroll_active {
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
    // frame; only apply them while CPUI owns the keyboard. In overlay mode a
    // full window would otherwise steal every key from the Bevy app.
    let keyboard_active = if runtime.transparent {
        runtime.text_focus || (config.keyboard_over_pointer && runtime.pointer_over_ui)
    } else {
        inside || runtime.text_focus
    };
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

    // CPUI can skip a frame when none of its inputs changed and it is settled.
    let events = input.pressed
        || input.released
        || input.cancel
        || input.secondary
        || input.scroll != 0.0
        || input.scroll_x != 0.0
        || !input.keys.is_empty()
        || !input.text.is_empty()
        || !input.shortcuts.is_empty()
        || !input.dropped.is_empty()
        || input.file_dialog.is_some();
    let pointer_moved = input.pointer != runtime.last_pointer;
    let pointer_relevant = pointer_moved
        && (runtime.pointer_over_ui
            || runtime.last_pointer_over_ui
            || input.down
            || runtime.primary_down);
    runtime.input_dirty = events || pointer_relevant || runtime.pending_release;
    runtime.last_pointer = input.pointer;

    runtime.ctx.input = input;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> cpui::Snapshot {
        cpui::Snapshot {
            pixels: vec![0, 0x80ff_ffff, 0xff00_0000, 0],
            width: 2,
            height: 2,
        }
    }

    #[test]
    fn alpha_samples_the_scaled_cursor() {
        let snapshot = snapshot();
        assert_eq!(snapshot_alpha(&snapshot, Vec2::new(0.5, 0.0), 2.0), 0x80);
        assert_eq!(snapshot_alpha(&snapshot, Vec2::new(0.0, 1.0), 1.0), 0xff);
    }

    #[test]
    fn alpha_outside_the_snapshot_is_zero() {
        let snapshot = snapshot();
        assert_eq!(snapshot_alpha(&snapshot, Vec2::new(-1.0, 0.0), 1.0), 0);
        assert_eq!(snapshot_alpha(&snapshot, Vec2::new(2.0, 0.0), 1.0), 0);
        assert_eq!(snapshot_alpha(&snapshot, Vec2::new(0.0, 2.0), 1.0), 0);
    }

    #[test]
    fn only_painted_pixels_are_over_the_ui() {
        let snapshot = snapshot();
        assert!(!snapshot_has_alpha(&snapshot, Vec2::new(0.0, 0.0), 1.0));
        assert!(snapshot_has_alpha(&snapshot, Vec2::new(1.0, 0.0), 1.0));
    }
}
