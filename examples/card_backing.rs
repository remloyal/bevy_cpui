//! A card-based CPUI surface: one context renders into a backing offscreen sized
//! to the union of the cards, and each card is copied into its own Bevy texture.
//!
//! A full-screen dialog is just a card covering the whole window. CPUI is
//! created lazily: press Space (or set `CPUI_CARD_AUTOSTART=1`) to open the
//! cards.
//!
//! The UI is an ordinary Bevy system (`editor_ui`), not a trait implementation.
//!
//! Run:
//! ```text
//! cargo run --release --features demo --example card_backing
//! CPUI_CARD_AUTOSTART=1 cargo run --release --features demo --example card_backing
//! ```

use bevy::prelude::*;
use bevy::text::FontSize;
use bevy::window::{MonitorSelection, PrimaryWindow, WindowMode, WindowResolution};
use bevy::winit::WinitSettings;
use bevy_cpui::cpui::{self, Place, Ui};
use bevy_cpui::{
    CpuiCardContext, CpuiCardFrame, CpuiCardLayout, CpuiCardRect, CpuiCardSystems, CpuiCardTarget,
    CpuiCardsConfig, CpuiCardsPlugin,
};

#[derive(Component)]
struct Prompt;

#[derive(Resource, Default)]
struct DemoState {
    normal_cards: Vec<CpuiCardRect>,
    cards: Vec<CpuiCardRect>,
    full: bool,
    clicks: u32,
}

impl DemoState {
    fn full_dialog(&mut self, ui: &mut Ui<'_>, frame: CpuiCardFrame) {
        ui.overlay(Place::At(0.0, 0.0))
            .w(frame.window.x)
            .h(frame.window.y)
            .bg(cpui::Color::hex(0x000000).alpha(0.6))
            .children(|_| {});
        let width = 440.0;
        let height = 240.0;
        ui.overlay(Place::At(
            (frame.window.x - width) / 2.0,
            (frame.window.y - height) / 2.0,
        ))
        .w(width)
        .h(height)
        .bg_surface()
        .rounded(12.0)
        .p(16.0)
        .children(|ui| {
            ui.heading("Full-screen dialog");
            ui.text("This dialog is a card covering the whole window.");
            ui.text("Closing it returns to the normal card regions.");
            if ui.button("Close").clicked() {
                self.full = false;
                self.cards = self.normal_cards.clone();
            }
        });
    }

    fn cards(&mut self, ui: &mut Ui<'_>, frame: CpuiCardFrame) {
        if self.full {
            self.full_dialog(ui, frame);
            return;
        }
        let mut request_full = false;
        for i in 0..self.cards.len() {
            let card = self.cards[i];
            ui.overlay(Place::At(
                card.x - frame.backing.x,
                card.y - frame.backing.y,
            ))
            .w(card.w)
            .h(card.h)
            .bg_surface()
            .rounded(12.0)
            .p(12.0)
            .children(|ui| match i {
                0 => {
                    ui.heading("Card A");
                    ui.text("This card is rendered by CPUI into a backing offscreen.");
                    if ui.button("Click A").clicked() {
                        self.clicks += 1;
                    }
                    ui.text(format!("Clicks: {}", self.clicks));
                    if ui.button("Open full-screen dialog").clicked() {
                        request_full = true;
                    }
                }
                1 => {
                    ui.heading("Card B");
                    ui.text("Each card is extracted into its own Bevy texture.");
                    ui.text("Only the card's pixels are uploaded.");
                }
                _ => {
                    ui.text(
                        "Status: backing = union of cards; a full-screen dialog is one card over the window.",
                    );
                }
            });
        }
        if request_full {
            self.full = true;
            self.cards = vec![CpuiCardRect::new(0.0, 0.0, frame.window.x, frame.window.y)];
        }
    }
}

fn main() {
    let width = std::env::var("CPUI_WIDTH")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1280);
    let height = std::env::var("CPUI_HEIGHT")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(800);
    let fullscreen = std::env::var("CPUI_FULLSCREEN").is_ok_and(|value| value == "1");

    App::new()
        .insert_resource(ClearColor(Color::srgb(0.04, 0.06, 0.08)))
        .insert_resource(WinitSettings::continuous())
        .init_resource::<DemoState>()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "bevy_cpui - card backing".into(),
                resolution: WindowResolution::new(width, height).with_scale_factor_override(1.0),
                mode: if fullscreen {
                    WindowMode::BorderlessFullscreen(MonitorSelection::Primary)
                } else {
                    WindowMode::Windowed
                },
                ..default()
            }),
            ..default()
        }))
        .add_plugins(CpuiCardsPlugin::new(CpuiCardsConfig::default()))
        .add_systems(Startup, setup_scene)
        .add_systems(PreUpdate, open_cards)
        .add_systems(
            Update,
            (
                editor_layout.in_set(CpuiCardSystems::Layout),
                editor_ui.in_set(CpuiCardSystems::Drive),
            ),
        )
        .run();
}

fn setup_scene(mut commands: Commands, windows: Query<Entity, With<PrimaryWindow>>) {
    let camera = commands.spawn((Camera2d, IsDefaultUiCamera)).id();
    if let Ok(window) = windows.single() {
        commands.insert_resource(CpuiCardTarget {
            window,
            camera: Some(camera),
        });
    }
    for row in 0..5 {
        for col in 0..8 {
            let shade = 0.08 + (row + col) as f32 * 0.012;
            commands.spawn((
                Sprite::from_color(
                    Color::srgb(shade, shade * 1.2, shade * 1.4),
                    Vec2::new(150.0, 110.0),
                ),
                Transform::from_xyz(col as f32 * 160.0 - 560.0, row as f32 * 130.0 - 260.0, 0.0),
            ));
        }
    }
    commands.spawn((
        Text::new("Press Space to open CPUI cards (CPUI_CARD_AUTOSTART=1 to auto-open)"),
        TextFont {
            font_size: FontSize::Px(20.0),
            ..default()
        },
        TextColor(Color::WHITE),
        Node {
            position_type: PositionType::Absolute,
            left: px(20.0),
            top: px(20.0),
            ..default()
        },
        Prompt,
    ));
}

fn card_layout() -> Vec<CpuiCardRect> {
    let x = 40.0;
    let y = 80.0;
    let w = 300.0;
    let h = 360.0;
    vec![
        CpuiCardRect::new(x, y, w, h),
        CpuiCardRect::new(x + w + 20.0, y, w, h),
        CpuiCardRect::new(x, y + h + 20.0, 2.0 * w + 20.0, 80.0),
    ]
}

fn editor_layout(mut layout: ResMut<CpuiCardLayout>, state: Res<DemoState>) {
    layout.cards.clone_from(&state.cards);
}

fn editor_ui(mut cards: CpuiCardContext, mut state: ResMut<DemoState>) {
    cards.frame(|ui, frame| {
        state.cards(ui, frame);
    });
}

fn open_cards(
    mut state: ResMut<DemoState>,
    keys: Res<ButtonInput<KeyCode>>,
    prompts: Query<Entity, With<Prompt>>,
    mut commands: Commands,
) {
    if !state.cards.is_empty() {
        return;
    }
    let autostart = std::env::var("CPUI_CARD_AUTOSTART").is_ok_and(|value| value == "1");
    if !(autostart || keys.just_pressed(KeyCode::Space)) {
        return;
    }
    state.normal_cards = card_layout();
    state.cards = state.normal_cards.clone();
    for entity in &prompts {
        commands.entity(entity).despawn();
    }
}
