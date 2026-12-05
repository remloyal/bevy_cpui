//! Screen-space HUD cards over Bevy content.
//!
//! The Bevy scene and a Bevy UI button are the main content. CPUI paints only
//! four small cards; every other pixel stays transparent, so the scene shows
//! through and clicks/scroll/keys pass to Bevy outside the cards.
//!
//! Run:
//!
//! ```text
//! cargo run --release --example hud_cards
//! CPUI_IDLE_SKIP=1 cargo run --release --example hud_cards
//! ```

use bevy::prelude::{
    App, Assets, BackgroundColor, BorderColor, BorderRadius, Camera3d, Color, Commands, Component,
    Cuboid, DefaultPlugins, DirectionalLight, Mesh, Mesh3d, MeshMaterial3d, Node, On, Pickable,
    PositionType, PostUpdate, Query, Rect, Res, ResMut, Resource, StandardMaterial, Startup, Text,
    TextColor, TextFont, Transform, UiRect, Update, Vec2, Vec3, With,
};
use bevy::ui::{ComputedNode, UiGlobalTransform, UiSystems, percent, px};
use bevy::utils::default;
use bevy::window::{MonitorSelection, Window, WindowMode, WindowPlugin};

use bevy::ui_widgets::{Activate, Button};
use bevy::winit::WinitSettings;

use bevy::app::PluginGroup;
use bevy::ecs::schedule::IntoScheduleConfigs;
use bevy_cpui::{CpuiApp, CpuiAppearance, CpuiConfig, CpuiPlugin, CpuiSurface, CpuiSystems, cpui};

#[derive(Resource, Default)]
struct BevyClicks(u32);

#[derive(Component)]
struct HudText;

#[derive(Component)]
struct ContentFrame;

struct Hud {
    dark: bool,
    search: String,
    note: String,
    card_clicks: u32,
    /// Screen-space rect of the Bevy content frame, in logical pixels.
    content: Rect,
}

impl Default for Hud {
    fn default() -> Self {
        Self {
            dark: true,
            search: String::new(),
            note: String::new(),
            card_clicks: 0,
            content: Rect::from_corners(Vec2::new(120.0, 80.0), Vec2::new(1160.0, 740.0)),
        }
    }
}

impl cpui::App for Hud {
    fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
        let content = self.content;
        let left = content.min.x;
        let top = content.min.y;
        let search_width = (content.width() - 400.0).clamp(260.0, 520.0);

        // Avatar: a painted circle, so it blocks picking.
        ui.overlay(cpui::Place::At(left + 16.0, top + 16.0))
            .w(56.0)
            .h(56.0)
            .children(|ui| {
                ui.avatar("A");
            });

        // Top search card.
        ui.overlay(cpui::Place::At(left + 88.0, top + 16.0))
            .w(search_width)
            .p(6.0)
            .bg_surface()
            .rounded(10.0)
            .children(|ui| {
                ui.text_input(&mut self.search).placeholder("Search…");
            });

        // Left card.
        ui.overlay(cpui::Place::At(left + 16.0, top + 88.0))
            .w(240.0)
            .children(|ui| {
                ui.card().children(|ui| {
                    ui.heading("Card");
                    if ui.button("Card action").clicked() {
                        self.card_clicks += 1;
                    }
                    ui.text(format_args!("Card clicks: {}", self.card_clicks))
                        .muted();
                    ui.checkbox(&mut self.dark, "Dark HUD");
                    ui.text_input(&mut self.note).placeholder("Type here…");
                });
            });

        // Right card.
        ui.overlay(cpui::Place::At(content.max.x - 300.0, top + 16.0))
            .w(284.0)
            .children(|ui| {
                ui.card().children(|ui| {
                    ui.heading("Status");
                    ui.text("Transparent pixels pass clicks to Bevy.").muted();
                    ui.text("Only painted cards block picking.").muted();
                });
            });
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
    let scale = std::env::var("CPUI_SCALE")
        .ok()
        .and_then(|value| value.parse::<f32>().ok());

    App::new()
        .insert_resource(WinitSettings::continuous())
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "bevy_cpui - HUD cards".into(),
                resolution: (width, height).into(),
                mode: if fullscreen {
                    WindowMode::BorderlessFullscreen(MonitorSelection::Primary)
                } else {
                    WindowMode::Windowed
                },
                ..default()
            }),
            ..default()
        }))
        .add_plugins(CpuiPlugin::new(
            Hud::default(),
            CpuiConfig {
                surface: CpuiSurface::FullWindow,
                scale_override: scale,
                // Hovering a card should not steal application shortcuts;
                // text fields still get keyboard input through text focus.
                keyboard_over_pointer: false,
                ..CpuiConfig::default()
            },
        ))
        .init_resource::<BevyClicks>()
        .add_systems(Startup, setup_scene)
        .add_systems(Update, (sync_hud, sync_appearance))
        .add_systems(
            PostUpdate,
            track_content
                .after(UiSystems::Layout)
                .before(CpuiSystems::Render),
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
    ));

    commands.spawn((
        DirectionalLight {
            illuminance: 12_000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(4.0, 8.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    // Border-only Bevy content area. The middle stays transparent for the 3D
    // scene; CPUI cards float above it.
    commands.spawn((
        ContentFrame,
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
        // The frame is decorative; clicks inside it should reach the scene.
        Pickable::IGNORE,
    ));

    // A Bevy UI button in the transparent middle: clicks here must not be
    // blocked by the CPUI overlay.
    commands
        .spawn((
            Button,
            Node {
                position_type: PositionType::Absolute,
                left: percent(44.0),
                top: percent(48.0),
                padding: UiRect::axes(px(14.0), px(7.0)),
                border_radius: BorderRadius::all(px(8.0)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.18, 0.20, 0.24)),
            Pickable::default(),
        ))
        .observe(|_: On<Activate>, mut clicks: ResMut<BevyClicks>| {
            clicks.0 += 1;
        })
        .with_children(|button| {
            button.spawn((
                Text::new("Bevy content button"),
                TextFont::from_font_size(px(13.0)),
                TextColor::WHITE,
            ));
        });

    commands.spawn((
        HudText,
        Text::new("Bevy content clicks: 0"),
        TextColor::WHITE,
        Node {
            position_type: PositionType::Absolute,
            left: percent(40.0),
            bottom: px(20.0),
            ..default()
        },
    ));
}

fn sync_hud(
    ui: Res<CpuiApp<Hud>>,
    clicks: Res<BevyClicks>,
    mut texts: Query<&mut Text, With<HudText>>,
) {
    let value = format!(
        "Bevy clicks: {}  |  Card clicks: {}",
        clicks.0, ui.0.card_clicks
    );
    for mut text in &mut texts {
        if text.0 != value {
            text.0 = value.clone();
        }
    }
}

fn sync_appearance(ui: Res<CpuiApp<Hud>>, mut appearance: ResMut<CpuiAppearance>) {
    let mode = if ui.0.dark {
        cpui::Appearance::Dark
    } else {
        cpui::Appearance::Light
    };
    if appearance.mode != mode {
        appearance.mode = mode;
    }
}

fn track_content(
    frame: Query<(&ComputedNode, &UiGlobalTransform), With<ContentFrame>>,
    mut hud: ResMut<CpuiApp<Hud>>,
) {
    let Ok((node, transform)) = frame.single() else {
        return;
    };
    let inverse = node.inverse_scale_factor;
    let size = node.size() * inverse;
    let center = transform.translation * inverse;
    let rect = Rect::from_center_size(center, size);
    if hud.0.content != rect {
        hud.0.content = rect;
    }
}
