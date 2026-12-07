use bevy::clipboard::Clipboard;
use bevy::input::keyboard::{KeyCode, KeyboardInput};
use bevy::input::mouse::{AccumulatedMouseScroll, MouseButton, MouseScrollUnit};
use bevy::input::{ButtonInput, ButtonState};
use bevy::picking::Pickable;
use bevy::prelude::{Entity, MessageReader, NonSendMut, Query, Res, ResMut, Vec2, With};
use bevy::time::{Real, Time};
use bevy::window::{Ime, PrimaryWindow, Window};

use crate::config::{CpuiConfig, CpuiInputState, CpuiSurface};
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
    config: Res<CpuiConfig>,
    mut input_state: ResMut<CpuiInputState>,
) {
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let cursor = window.cursor_position();

    // Read the configured surface, not `runtime.transparent`: the render system
    // applies a surface change later in the frame.
    let transparent = matches!(config.surface, CpuiSurface::FullWindow);
    let pointer_over_ui = if transparent {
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

    // An opaque panel owns its whole rectangle, including after a runtime
    // switch from the transparent surface; an overlay only blocks painted
    // pixels. Writing an unchanged value would still mark the component
    // changed, so only write on a real transition.
    let wanted = if transparent && !pointer_over_ui {
        Pickable::IGNORE
    } else {
        Pickable::default()
    };
    for mut pickable in &mut panels {
        if *pickable != wanted {
            *pickable = wanted;
        }
    }
}

/// The alpha of the snapshot pixel under a logical cursor position.
///
/// Shared with the card surface's optional pixel hit test.
pub(crate) fn snapshot_alpha(snapshot: &cpui::Snapshot, cursor: Vec2, scale: f32) -> u8 {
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

pub(crate) fn snapshot_has_alpha(snapshot: &cpui::Snapshot, cursor: Vec2, scale: f32) -> bool {
    snapshot_alpha(snapshot, cursor, scale) > 0
}

/// Forwards Bevy's window/input state into `cpui::Context::input`.
///
/// CPUI clears `Input` at the end of every frame, so held state (`pointer`, `down`, `shift`,
/// `command`) and the input method's composition have to be rewritten every frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn forward_input(
    mut runtime: Option<NonSendMut<CpuiRuntime>>,
    windows: Query<(Entity, &Window), With<PrimaryWindow>>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    scroll: Res<AccumulatedMouseScroll>,
    config: Res<CpuiConfig>,
    mut keyboard: MessageReader<KeyboardInput>,
    mut ime: MessageReader<Ime>,
    mut clipboard: Option<ResMut<Clipboard>>,
    time: Res<Time<Real>>,
) {
    // The runtime only exists when the setup system found a primary window.
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    let Ok((window_entity, window)) = windows.single() else {
        return;
    };

    let mut input = cpui::Input::default();
    input.time = Some(runtime.base + time.elapsed());

    // A clipboard read completes asynchronously on the web; apply it when it is ready.
    if let Some(mut read) = runtime.pending_paste.take() {
        if let Some(result) = read.poll_result() {
            if let Ok(text) = result {
                input.text.push_str(&text);
            }
        } else {
            runtime.pending_paste = Some(read);
        }
    }

    let size = runtime.logical_size;
    let cursor = window.cursor_position();
    let inside = cursor.is_some_and(|c| c.x >= 0.0 && c.y >= 0.0 && c.x < size.x && c.y < size.y);

    // The panel is anchored at (0, 0), so the window cursor position is already
    // in the panel's local logical coordinates.
    if let Some(c) = cursor.filter(|_| inside) {
        input.pointer = Some((c.x, c.y));
    }

    let left = MouseButton::Left;
    input.pressed = inside && mouse.just_pressed(left);
    // Keep a drag alive while the pointer is outside the panel: CPUI's own window host only
    // clears `down` when the button is released, not when the pointer leaves the surface.
    input.down = mouse.pressed(left) && (runtime.primary_down || input.pressed);
    // Deliver the release even if the pointer left the panel during a drag.
    input.released = mouse.just_released(left) && (inside || runtime.primary_down);
    input.secondary = inside && mouse.just_pressed(MouseButton::Right);
    let was_middle_down = runtime.middle_down;
    let middle_held = mouse.pressed(MouseButton::Middle);
    let middle_ended = was_middle_down && !middle_held;
    input.middle_pressed = inside && mouse.just_pressed(MouseButton::Middle);
    input.middle_down = middle_held && (inside || was_middle_down);
    input.middle_released =
        (mouse.just_released(MouseButton::Middle) || middle_ended) && (inside || was_middle_down);
    runtime.middle_down = input.middle_down;
    input.back = inside && mouse.just_pressed(MouseButton::Back);
    input.forward = inside && mouse.just_pressed(MouseButton::Forward);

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
    let transparent = matches!(config.surface, CpuiSurface::FullWindow);
    let scroll_active = inside && (!transparent || runtime.pointer_over_ui);
    if scroll_active {
        let pixels = match scroll.unit {
            MouseScrollUnit::Line => scroll.delta * 32.0,
            MouseScrollUnit::Pixel => scroll.delta,
        };
        // Bevy reports positive delta upwards; CPUI expects positive downwards.
        input.scroll = -pixels.y;
        input.scroll_x = pixels.x;
        input.scroll_notches = matches!(scroll.unit, MouseScrollUnit::Line);
    }

    let modifiers = convert::Modifiers {
        ctrl: keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight),
        alt: keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight),
        shift: keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight),
        super_key: keys.pressed(KeyCode::SuperLeft) || keys.pressed(KeyCode::SuperRight),
    };
    input.shift = modifiers.shift;
    input.command = modifiers.command(convert::APPLE);

    // Always drain the keyboard messages so they cannot be replayed on a later
    // frame; only apply them while CPUI owns the keyboard. In overlay mode a
    // full window would otherwise steal every key from the Bevy app.
    let keyboard_active = if transparent {
        runtime.text_focus || (config.keyboard_over_pointer && runtime.pointer_over_ui)
    } else {
        inside || runtime.text_focus
    };
    for event in keyboard.read() {
        if !keyboard_active || event.window != window_entity || event.state != ButtonState::Pressed
        {
            continue;
        }

        // CPUI matches accelerators, actions and `Ui::shortcut_pressed` against
        // `Input::shortcuts`, and derives its editing keys from the same shortcut.
        let shortcut = convert::shortcut(
            &event.logical_key,
            event.key_code,
            modifiers,
            convert::APPLE,
        );
        if !event.repeat
            && let Some(shortcut) = shortcut
        {
            input.shortcuts.push(shortcut);
        }

        // Command/Ctrl+V inserts the clipboard's text; on the web the read may finish later.
        if let Some(shortcut) = shortcut
            && convert::pastes(shortcut, convert::APPLE)
        {
            if let Some(clipboard) = clipboard.as_mut() {
                let mut read = clipboard.fetch_text();
                if let Some(result) = read.poll_result() {
                    if let Ok(text) = result {
                        input.text.push_str(&text);
                    }
                } else {
                    runtime.pending_paste = Some(read);
                }
            }
            continue;
        }

        match shortcut.and_then(|shortcut| convert::editing(shortcut, convert::APPLE)) {
            Some(key) => {
                if !event.repeat || convert::repeats(key) {
                    input.push_key(key);
                }
                // A held Space keeps typing, as it does in CPUI's own window.
                if key == cpui::Key::Space {
                    input.text.push(' ');
                }
            }
            // Text arrives with the key press, except while a command key is held.
            None if convert::types_text(shortcut, event.text.as_deref(), modifiers) => {
                for ch in event.text.as_deref().unwrap_or_default().chars() {
                    if !ch.is_control() {
                        input.text.push(ch);
                    }
                }
            }
            None => {}
        }
    }

    // Input method composition belongs to a CPUI text field; drain it either way.
    let mut ime_changed = false;
    for event in ime.read() {
        let event_window = match event {
            Ime::Preedit { window, .. }
            | Ime::Commit { window, .. }
            | Ime::Enabled { window }
            | Ime::Disabled { window } => *window,
        };
        if event_window != window_entity {
            continue;
        }
        match event {
            Ime::Preedit { value, cursor, .. } => {
                runtime.preedit.clone_from(value);
                runtime.preedit_cursor = *cursor;
                ime_changed = true;
            }
            Ime::Commit { value, .. } => {
                runtime.preedit.clear();
                runtime.preedit_cursor = None;
                ime_changed = true;
                if runtime.text_focus {
                    input.text.push_str(value);
                }
            }
            Ime::Enabled { .. } => {}
            Ime::Disabled { .. } => {
                runtime.preedit.clear();
                runtime.preedit_cursor = None;
                ime_changed = true;
            }
        }
    }
    if !runtime.text_focus {
        runtime.preedit.clear();
        runtime.preedit_cursor = None;
    }
    // CPUI keeps the composition between frames, so it is rewritten every frame.
    input.preedit.clone_from(&runtime.preedit);
    input.preedit_cursor = runtime.preedit_cursor;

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
        || !input.preedit.is_empty()
        || ime_changed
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
    use std::time::Instant;

    use bevy::input::keyboard::Key as LogicalKey;
    use bevy::prelude::{App, Entity, Handle, PreUpdate};

    use super::{
        AccumulatedMouseScroll, ButtonInput, ButtonState, CpuiConfig, CpuiRuntime, Ime, KeyCode,
        KeyboardInput, MouseButton, MouseScrollUnit, PrimaryWindow, Real, Time, Vec2, Window,
        convert, forward_input, snapshot_alpha, snapshot_has_alpha,
    };
    use crate::config::CpuiSurface;

    fn snapshot() -> cpui::Snapshot {
        cpui::Snapshot {
            pixels: vec![0, 0x80ff_ffff, 0xff00_0000, 0],
            width: 2,
            height: 2,
        }
    }

    /// A minimal app whose only system is the input bridge; `text_focus` is on so keyboard
    /// input is forwarded without a real window manager.
    fn test_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_message::<KeyboardInput>();
        app.add_message::<Ime>();
        app.init_resource::<ButtonInput<MouseButton>>();
        app.init_resource::<ButtonInput<KeyCode>>();
        app.init_resource::<AccumulatedMouseScroll>();
        app.init_resource::<CpuiConfig>();
        app.insert_resource(Time::<Real>::default());
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();

        let target =
            cpui::Offscreen::new_transparent(320.0, 200.0, 1.0).expect("a transparent target");
        let ctx = cpui::Context::new(cpui::Theme::dark());
        app.world_mut().insert_non_send(CpuiRuntime::new(
            ctx,
            target,
            Handle::default(),
            Vec2::new(320.0, 200.0),
            1.0,
            Instant::now(),
            true,
            true,
            Vec::new(),
            false,
            None,
            false,
        ));
        app.add_systems(PreUpdate, forward_input);
        (app, window)
    }

    fn press_key(
        app: &mut App,
        window: Entity,
        key_code: KeyCode,
        logical_key: LogicalKey,
        text: Option<&str>,
    ) {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: text.map(Into::into),
            repeat: false,
            window,
        });
    }

    fn hold_command(app: &mut App) {
        let key = if convert::APPLE {
            KeyCode::SuperLeft
        } else {
            KeyCode::ControlLeft
        };
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
    }

    fn input(app: &App) -> &cpui::Input {
        &app.world().non_send::<CpuiRuntime>().ctx.input
    }

    #[test]
    fn line_scroll_marks_notches() {
        let (mut app, window) = test_app();
        app.world_mut()
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(Vec2::new(10.0, 10.0)));
        // The test runtime is a transparent overlay; scrolling needs painted UI.
        app.world_mut()
            .non_send_mut::<CpuiRuntime>()
            .pointer_over_ui = true;
        {
            let mut scroll = app.world_mut().resource_mut::<AccumulatedMouseScroll>();
            scroll.unit = MouseScrollUnit::Line;
            scroll.delta = Vec2::new(0.0, 1.0);
        }
        app.update();
        let forwarded = input(&app);
        assert_eq!(forwarded.scroll, -32.0);
        assert!(forwarded.scroll_notches);

        {
            let mut scroll = app.world_mut().resource_mut::<AccumulatedMouseScroll>();
            scroll.unit = MouseScrollUnit::Pixel;
            scroll.delta = Vec2::new(0.0, 10.0);
        }
        app.update();
        let forwarded = input(&app);
        assert_eq!(forwarded.scroll, -10.0);
        assert!(!forwarded.scroll_notches);
    }

    #[test]
    fn middle_and_side_buttons_are_forwarded() {
        let (mut app, window) = test_app();
        app.world_mut()
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(Vec2::new(10.0, 10.0)));
        {
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.press(MouseButton::Middle);
            mouse.press(MouseButton::Back);
            mouse.press(MouseButton::Forward);
        }
        app.update();

        let input = input(&app);
        assert!(input.middle_pressed);
        assert!(input.middle_down);
        assert!(input.back);
        assert!(input.forward);
    }

    #[test]
    fn the_configured_surface_controls_scroll_gating() {
        let (mut app, window) = test_app();
        app.world_mut()
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(Vec2::new(10.0, 10.0)));
        {
            let mut scroll = app.world_mut().resource_mut::<AccumulatedMouseScroll>();
            scroll.unit = MouseScrollUnit::Line;
            scroll.delta = Vec2::new(0.0, 1.0);
        }
        // The default config is the opaque panel: scroll is forwarded inside
        // the panel even when the pointer is not over painted UI.
        app.update();
        assert_eq!(input(&app).scroll, -32.0);

        app.world_mut().resource_mut::<CpuiConfig>().surface = CpuiSurface::FullWindow;
        app.update();
        // The configured overlay only scrolls over painted UI.
        assert_eq!(input(&app).scroll, 0.0);
    }

    #[test]
    fn a_middle_release_outside_the_panel_is_forwarded() {
        let (mut app, window) = test_app();
        let move_to = |app: &mut App, position: Vec2| {
            app.world_mut()
                .get_mut::<Window>(window)
                .expect("the primary window")
                .set_cursor_position(Some(position));
        };
        let clear = |app: &mut App| {
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.clear_just_pressed(MouseButton::Middle);
            mouse.clear_just_released(MouseButton::Middle);
        };

        move_to(&mut app, Vec2::new(10.0, 10.0));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Middle);
        app.update();
        clear(&mut app);
        assert!(input(&app).middle_down);

        move_to(&mut app, Vec2::new(400.0, 300.0));
        app.update();
        clear(&mut app);
        assert!(
            input(&app).middle_down,
            "the hold survives leaving the panel"
        );

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Middle);
        app.update();
        let state = input(&app);
        assert!(state.middle_released);
        assert!(!state.middle_down);
    }

    #[test]
    fn a_drag_that_leaves_the_panel_keeps_the_button_held() {
        let (mut app, window) = test_app();
        let press = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Left);
        };
        let release = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .release(MouseButton::Left);
        };
        let clear = |app: &mut App| {
            let mut buttons = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            buttons.clear_just_pressed(MouseButton::Left);
            buttons.clear_just_released(MouseButton::Left);
        };
        let move_to = |app: &mut App, position: Vec2| {
            app.world_mut()
                .get_mut::<Window>(window)
                .expect("the primary window")
                .set_cursor_position(Some(position));
        };

        move_to(&mut app, Vec2::new(10.0, 10.0));
        press(&mut app);
        app.update();
        clear(&mut app);
        assert!(input(&app).pressed && input(&app).down);

        // The runtime's panel is 320 by 200 logical pixels.
        move_to(&mut app, Vec2::new(400.0, 300.0));
        app.update();
        clear(&mut app);
        let state = input(&app);
        assert!(state.down, "the drag stays held outside the panel");
        assert_eq!(state.pointer, None);

        release(&mut app);
        app.update();
        clear(&mut app);
        let state = input(&app);
        assert!(state.released);
        assert!(!state.down);
    }

    #[test]
    fn keyboard_and_ime_events_from_another_window_are_ignored() {
        let (mut app, window) = test_app();
        let other = app.world_mut().spawn(Window::default()).id();
        press_key(
            &mut app,
            other,
            KeyCode::KeyA,
            LogicalKey::Character("a".into()),
            Some("a"),
        );
        app.world_mut().write_message(Ime::Preedit {
            window: other,
            value: "に".into(),
            cursor: Some((0, 0)),
        });
        app.update();
        assert!(input(&app).text.is_empty());
        assert!(input(&app).preedit.is_empty());

        press_key(
            &mut app,
            window,
            KeyCode::KeyA,
            LogicalKey::Character("a".into()),
            Some("a"),
        );
        app.world_mut().write_message(Ime::Preedit {
            window,
            value: "に".into(),
            cursor: Some((0, 0)),
        });
        app.update();
        assert_eq!(input(&app).text, "a");
        assert_eq!(input(&app).preedit, "に");
    }

    #[test]
    fn space_is_forwarded_as_an_activation_key() {
        let (mut app, window) = test_app();
        press_key(
            &mut app,
            window,
            KeyCode::Space,
            LogicalKey::Space,
            Some(" "),
        );
        app.update();

        let input = input(&app);
        assert!(input.keys.contains(&cpui::Key::Space));
        assert_eq!(input.text, " ");
        assert!(
            input
                .shortcuts
                .iter()
                .any(|shortcut| shortcut.key == cpui::KeyCode::Named(cpui::Key::Space))
        );
    }

    #[test]
    fn command_copy_is_not_typed() {
        let (mut app, window) = test_app();
        hold_command(&mut app);
        press_key(
            &mut app,
            window,
            KeyCode::KeyC,
            LogicalKey::Character("c".into()),
            Some("c"),
        );
        app.update();

        let input = input(&app);
        assert!(input.keys.contains(&cpui::Key::Copy));
        assert!(input.text.is_empty());
        assert!(input.shortcuts.iter().any(|shortcut| {
            shortcut.key == cpui::KeyCode::Char('c')
                && if convert::APPLE {
                    shortcut.mods.cmd
                } else {
                    shortcut.mods.ctrl
                }
        }));
    }

    #[test]
    fn typing_keeps_its_text() {
        let (mut app, window) = test_app();
        press_key(
            &mut app,
            window,
            KeyCode::KeyA,
            LogicalKey::Character("a".into()),
            Some("a"),
        );
        app.update();

        let input = input(&app);
        assert_eq!(input.text, "a");
        assert!(input.keys.is_empty());
    }

    #[test]
    fn paste_without_a_clipboard_resource_is_ignored() {
        // The test app has no `Clipboard` resource; the shortcut still reaches CPUI, but no
        // text is inserted (and nothing panics).
        let (mut app, window) = test_app();
        hold_command(&mut app);
        press_key(
            &mut app,
            window,
            KeyCode::KeyV,
            LogicalKey::Character("v".into()),
            None,
        );
        app.update();

        let input = input(&app);
        assert!(input.text.is_empty());
        assert!(
            input
                .shortcuts
                .iter()
                .any(|shortcut| shortcut.key == cpui::KeyCode::Char('v'))
        );
    }

    #[test]
    fn preedit_persists_until_it_commits() {
        let (mut app, window) = test_app();
        app.world_mut().write_message(Ime::Preedit {
            window,
            value: "に".into(),
            cursor: Some((0, 0)),
        });
        app.update();
        let preedit = input(&app);
        assert_eq!(preedit.preedit, "に");
        assert_eq!(preedit.preedit_cursor, Some((0, 0)));

        app.world_mut().write_message(Ime::Commit {
            window,
            value: "日本".into(),
        });
        app.update();
        let committed = input(&app);
        assert!(committed.preedit.is_empty());
        assert_eq!(committed.text, "日本");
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
