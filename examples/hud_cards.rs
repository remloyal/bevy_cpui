//! HUD cards over a 3D scene, using the card surface.
//!
//! Four card rectangles are laid out from the window size; the CPUI backing is
//! their union, and each card is extracted into its own Bevy texture. Pixels
//! between the cards stay transparent, so the scene shows through and Bevy
//! input outside the cards is untouched.
//!
//! Run:
//! ```text
//! cargo run --release --features demo --example hud_cards
//! CPUI_SCALE=0.75 cargo run --release --features demo --example hud_cards
//! ```

use bevy::prelude::*;
use bevy::ui::IsDefaultUiCamera;
use bevy::window::{MonitorSelection, PrimaryWindow, WindowMode, WindowResolution};
use bevy::winit::WinitSettings;
use bevy_cpui::cpui::Place;
use bevy_cpui::{
    CpuiCardContext, CpuiCardFrame, CpuiCardLayout, CpuiCardRect, CpuiCardSystems, CpuiCardsConfig,
    CpuiCardsPlugin,
};

#[derive(Resource, Default)]
struct HudState {
    search: String,
    note: String,
    card_clicks: u32,
    cards: Vec<CpuiCardRect>,
}

#[derive(Component)]
struct Spinner;

fn card_layout(window: Vec2) -> Vec<CpuiCardRect> {
    let margin = 16.0;
    let search_width = (window.x - 400.0).clamp(260.0, 520.0);
    let right_width = 284.0_f32.min((window.x - margin * 2.0).max(1.0));
    vec![
        CpuiCardRect::new(margin, margin, 56.0, 56.0),
        CpuiCardRect::new(margin + 72.0, margin, search_width, 56.0),
        CpuiCardRect::new(margin, margin + 72.0, 240.0, 220.0),
        CpuiCardRect::new(
            (window.x - right_width - margin).max(margin),
            margin + 72.0,
            right_width,
            140.0,
        ),
    ]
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
        .init_resource::<HudState>()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "bevy_cpui - HUD cards".into(),
                resolution: WindowResolution::new(width, height),
                mode: if fullscreen {
                    WindowMode::BorderlessFullscreen(MonitorSelection::Primary)
                } else {
                    WindowMode::Windowed
                },
                ..default()
            }),
            ..default()
        }))
        .add_plugins(CpuiCardsPlugin::new(CpuiCardsConfig {
            scale_override: std::env::var("CPUI_SCALE")
                .ok()
                .and_then(|value| value.parse().ok()),
            // Hovering a card must not steal application shortcuts; text fields
            // still receive keys through text focus.
            keyboard_over_pointer: false,
            ..CpuiCardsConfig::default()
        }))
        .add_systems(Startup, setup_scene)
        .add_systems(
            Update,
            (
                layout_cards.in_set(CpuiCardSystems::Layout),
                hud_ui.in_set(CpuiCardSystems::Drive),
                spin_cube,
            ),
        )
        .run();
}

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Camera3d::default(),
        IsDefaultUiCamera,
        Transform::from_xyz(1.7, 1.2, 4.2).looking_at(Vec3::new(1.7, 0.45, 0.0), Vec3::Y),
    ));

    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(1.2, 1.2, 1.2))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.22, 0.52, 0.95),
            metallic: 0.2,
            perceptual_roughness: 0.35,
            ..default()
        })),
        Transform::from_xyz(1.7, 0.45, 0.0),
        Spinner,
    ));

    commands.spawn((
        DirectionalLight {
            illuminance: 12_000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(4.0, 8.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    // A decorative frame showing where the free 3D area is.
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: px(120.0),
            right: px(120.0),
            top: px(80.0),
            bottom: px(60.0),
            border: UiRect::all(px(1.0)),
            border_radius: BorderRadius::all(px(18.0)),
            ..default()
        },
        BorderColor::all(Color::srgba(0.45, 0.5, 0.65, 0.55)),
        Pickable::IGNORE,
    ));
}

fn spin_cube(time: Res<Time>, mut cubes: Query<&mut Transform, With<Spinner>>) {
    let delta = time.delta_secs();
    for mut transform in &mut cubes {
        transform.rotate_y(delta * 0.6);
        transform.rotate_x(delta * 0.25);
    }
}

fn layout_cards(
    mut layout: ResMut<CpuiCardLayout>,
    mut state: ResMut<HudState>,
    windows: Query<&Window, With<PrimaryWindow>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let size = Vec2::new(window.width(), window.height());
    let cards = card_layout(size);
    if state.cards != cards {
        state.cards.clone_from(&cards);
        layout.cards = cards;
    }
}

fn hud_ui(mut cards: CpuiCardContext, mut state: ResMut<HudState>) {
    cards.frame(|ui, frame: CpuiCardFrame| {
        if state.cards.len() < 4 {
            return;
        }
        let avatar = state.cards[0];
        let search = state.cards[1];
        let left = state.cards[2];
        let right = state.cards[3];

        ui.overlay(Place::At(
            avatar.x - frame.backing.x,
            avatar.y - frame.backing.y,
        ))
        .w(avatar.w)
        .h(avatar.h)
        .children(|ui| {
            ui.avatar("A");
        });

        ui.overlay(Place::At(
            search.x - frame.backing.x,
            search.y - frame.backing.y,
        ))
        .w(search.w)
        .h(search.h)
        .bg_surface()
        .rounded(10.0)
        .p(6.0)
        .children(|ui| {
            ui.text_input(&mut state.search).placeholder("Search…");
        });

        ui.overlay(Place::At(
            left.x - frame.backing.x,
            left.y - frame.backing.y,
        ))
        .w(left.w)
        .h(left.h)
        .children(|ui| {
            ui.card().children(|ui| {
                ui.heading("Card");
                if ui.button("Card action").clicked() {
                    state.card_clicks += 1;
                }
                ui.text(format!("Card clicks: {}", state.card_clicks))
                    .muted();
                ui.text_input(&mut state.note).placeholder("Type here…");
            });
        });

        ui.overlay(Place::At(
            right.x - frame.backing.x,
            right.y - frame.backing.y,
        ))
        .w(right.w)
        .h(right.h)
        .children(|ui| {
            ui.card().children(|ui| {
                ui.heading("Status");
                ui.text("Only the painted cards block picking;").muted();
                ui.text("the scene stays interactive between them.").muted();
            });
        });
    });
}
