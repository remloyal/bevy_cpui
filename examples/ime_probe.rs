//! IME control probe: stock Bevy 0.20 `TextInput` instead of CPUI.
//!
//! Purpose: on the same machine and the same Microsoft Pinyin layout that
//! breaks CPUI keydowns (`Key::Process`, no `Ime::*`), check whether the
//! official `bevy::ui_widgets::TextInput` receives keys and IME composition.
//! If it fails identically, the problem is winit + MS Pinyin, not CPUI.
//!
//! Diagnostics:
//! - every `KeyboardInput` with logical key, state and produced text,
//! - every `Ime` message,
//! - `InputFocus` changes,
//! - `Window::ime_enabled` / `ime_position` changes.
//!
//! Run:
//! ```text
//! cargo run --release --example ime_probe --features demo
//! ```

use bevy::asset::AssetPlugin;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::InputFocus;
use bevy::input_focus::tab_navigation::TabIndex;
use bevy::prelude::*;
use bevy::text::{EditableText, Font, FontSize, FontSource, TextLayout};
use bevy::ui_widgets::TextInput;
use bevy::window::{Ime, PrimaryWindow, WindowResolution};
use bevy::winit::WinitSettings;

/// The CJK font lives in the other project; the asset root is pointed there so
/// committed Chinese text is visible in screenshots.
const FONT_DIR: &str = "E:/project/samsara_game/assets";
const FONT_FILE: &str = "chinese.ttf";

#[derive(Component)]
struct ValueLabel;

#[derive(Component)]
struct HintLabel;

fn main() {
    App::new()
        .insert_resource(ClearColor(Color::srgb(0.05, 0.06, 0.07)))
        // Input focus and IME only need frames when something happens, but a
        // continuous schedule keeps the diagnostics heartbeat honest.
        .insert_resource(WinitSettings::continuous())
        .add_plugins(
            // With the `bevy_ui_widgets` feature enabled, `DefaultPlugins`
            // already contains `UiWidgetsPlugins` (TextInputPlugin +
            // PointerFocusPlugin) and `InputFocusPlugin`.
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "bevy_cpui - ime probe (bevy TextInput)".into(),
                        resolution: WindowResolution::new(900, 400).with_scale_factor_override(1.0),
                        ..default()
                    }),
                    ..default()
                })
                .set(AssetPlugin {
                    file_path: FONT_DIR.into(),
                    ..default()
                }),
        )
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                log_keys,
                log_ime,
                log_focus,
                log_window_ime,
                log_value,
                update_label,
            ),
        )
        .run();
}

fn setup(mut commands: Commands, asset_server: Res<AssetServer>) {
    commands.spawn((Camera2d, IsDefaultUiCamera));

    let font: Handle<Font> = asset_server.load(FONT_FILE);

    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                top: px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexStart,
                ..default()
            },
            BackgroundColor(Color::srgb(0.08, 0.09, 0.10)),
        ))
        .with_children(|root| {
            // Top row: the text input plus a live view of its value.
            root.spawn(Node {
                width: Val::Percent(100.0),
                height: px(32.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                ..default()
            })
            .with_children(|row| {
                row.spawn((
                    Node {
                        width: px(400.0),
                        height: px(32.0),
                        border: UiRect::all(px(1.0)),
                        padding: UiRect::horizontal(px(6.0)),
                        ..default()
                    },
                    BorderColor::all(Color::srgb(0.30, 0.45, 0.50)),
                    BackgroundColor(Color::srgb(0.12, 0.14, 0.16)),
                    // `TextInput` requires `EditableText`, which in 0.20 renders
                    // its own text: no separate `Text` component is needed (or
                    // wanted) on the input entity.
                    EditableText::new(""),
                    TextInput,
                    // The pointer-focus bridge only acquires focus for entities
                    // carrying `TabIndex`; without it a click clears the window
                    // focus and nothing becomes focused.
                    TabIndex(0),
                    TextLayout::no_wrap(),
                    TextFont {
                        font: FontSource::Handle(font.clone()),
                        font_size: FontSize::Px(16.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ));

                row.spawn((
                    ValueLabel,
                    Text::new("value: \"\""),
                    TextFont {
                        font: FontSource::Handle(font.clone()),
                        font_size: FontSize::Px(14.0),
                        ..default()
                    },
                    TextColor(Color::srgb(0.70, 0.90, 0.60)),
                    Node {
                        margin: UiRect::left(px(12.0)),
                        ..default()
                    },
                ));
            });

            root.spawn((
                HintLabel,
                Text::new(
                    "Click the box, then type. Target: Windows Microsoft Pinyin (PRC). \
                     a / F5 / Ctrl+S are injected and logged below.",
                ),
                TextFont {
                    font: FontSource::Handle(font),
                    font_size: FontSize::Px(13.0),
                    ..default()
                },
                TextColor(Color::srgb(0.65, 0.65, 0.65)),
                Node {
                    margin: UiRect::all(px(8.0)),
                    ..default()
                },
            ));
        });
}

/// Raw winit -> bevy_input keys. `Key::Process` means the OS IME swallowed the
/// key and Bevy produced no character.
fn log_keys(mut keys: MessageReader<KeyboardInput>) {
    for key in keys.read() {
        info!(
            "key {:?} {:?} text={:?} code={:?} repeat={} window={}",
            key.logical_key, key.state, key.text, key.key_code, key.repeat, key.window
        );
    }
}

fn log_ime(mut ime_messages: MessageReader<Ime>) {
    for ime in ime_messages.read() {
        match ime {
            Ime::Enabled { window } => info!("IME enabled window={window}"),
            Ime::Preedit {
                window,
                value,
                cursor,
            } => info!("IME preedit window={window} value={value:?} cursor={cursor:?}"),
            Ime::Commit { window, value } => {
                info!("IME commit window={window} value={value:?}")
            }
            Ime::Disabled { window } => info!("IME disabled window={window}"),
        }
    }
}

fn log_focus(
    focus: Res<InputFocus>,
    text_inputs: Query<Entity, With<TextInput>>,
    mut last: Local<Option<Option<Entity>>>,
) {
    let current = focus.get();
    if last.as_ref() != Some(&current) {
        let is_text_input = current.is_some_and(|entity| text_inputs.contains(entity));
        info!("focus current={current:?} is_text_input={is_text_input}");
        *last = Some(current);
    }
}

fn log_window_ime(
    window: Single<&Window, With<PrimaryWindow>>,
    mut last: Local<Option<(bool, Vec2)>>,
    mut ticks: Local<u64>,
) {
    *ticks += 1;
    let current = (window.ime_enabled, window.ime_position);
    // Log changes, plus a heartbeat so an unchanged window state is visible.
    if last.as_ref() != Some(&current) || ticks.is_multiple_of(180) {
        info!(
            "window ime_enabled={} ime_position={:?} scale_factor={} frame={}",
            window.ime_enabled,
            window.ime_position,
            window.scale_factor(),
            *ticks
        );
        *last = Some(current);
    }
}

fn log_value(
    text_inputs: Query<(Entity, &EditableText), With<TextInput>>,
    mut last: Local<String>,
) {
    for (entity, editable) in &text_inputs {
        let value = editable.value().to_string();
        if *last != value {
            info!(
                "value entity={entity} text={value:?} composing={}",
                editable.is_composing()
            );
            *last = value;
        }
    }
}

fn update_label(
    text_inputs: Query<&EditableText, With<TextInput>>,
    mut labels: Query<&mut Text, With<ValueLabel>>,
) {
    let Ok(editable) = text_inputs.single() else {
        return;
    };
    let Ok(mut label) = labels.single_mut() else {
        return;
    };
    let value = editable.value().to_string();
    let new_text = format!("value: {value:?}  composing={}", editable.is_composing());
    if label.0 != new_text {
        label.0 = new_text;
    }
}
