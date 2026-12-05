//! A CPUI sidebar rendered on the CPU over a Bevy 3D scene rendered on the GPU.
//!
//! The sidebar demonstrates a cross-section of CPUI's components: menu bar,
//! tabs, cards, fields, text input, textarea, checkbox, switch, radio, toggle
//! group, slider, range slider, number input, select, combobox, date picker,
//! color picker, table, tree, accordion, virtual list, badge, kbd, avatar,
//! alert, progress, spinner, skeleton, dropdown menu and tooltip.
//!
//! CPUI renders into a **full-window transparent** offscreen: the sidebar is
//! opaque, the rest of the window is transparent, and the CPUI `alert_dialog`
//! scrim dims the 3D scene behind the whole window.
//!
//! Run with:
//!
//! ```text
//! cargo run --release --example panel_demo
//! ```

use bevy::prelude::{
    App, Assets, BackgroundColor, Camera3d, Color, Commands, Component, Cuboid, DefaultPlugins,
    DirectionalLight, Mesh, Mesh3d, MeshMaterial3d, Node, On, Pickable, PositionType, Query, Res,
    ResMut, StandardMaterial, Startup, Text, TextColor, TextFont, Time, Transform, UiRect, Update,
    Vec3, With,
};
use bevy::ui::px;
use bevy::utils::default;
use bevy::window::{MonitorSelection, Window, WindowMode, WindowPlugin};

use bevy::ui_widgets::{Activate, Button};
use bevy::winit::WinitSettings;

use bevy::app::PluginGroup;
use bevy::ecs::schedule::IntoScheduleConfigs;
use bevy_cpui::{CpuiApp, CpuiConfig, CpuiPlugin, CpuiSurface};

#[derive(Component)]
struct Spinner;

#[derive(Component)]
struct HudText;

const FRUITS: [(usize, &str); 3] = [(0, "Apple"), (1, "Banana"), (2, "Cherry")];
const CITIES: [(usize, &str); 3] = [(0, "Shanghai"), (1, "Tokyo"), (2, "Berlin")];

struct DemoUi {
    // Header state.
    count: u32,
    dark: bool,
    spin: bool,
    tab: usize,
    last_action: String,
    // Inputs.
    name: String,
    note: String,
    notify: bool,
    busy: bool,
    plan: u8,
    align: Option<usize>,
    volume: f64,
    price: (f64, f64),
    seats: f64,
    fruit: usize,
    city: usize,
    due: Option<cpui::Date>,
    color: cpui::Color,
    // Data.
    table_row: Option<usize>,
    tree_selected: Option<u32>,
    // Overlays.
    confirm_delete: bool,
}

impl Default for DemoUi {
    fn default() -> Self {
        Self {
            count: 0,
            dark: true,
            spin: true,
            tab: 0,
            last_action: String::new(),
            name: String::new(),
            note: String::new(),
            notify: true,
            busy: false,
            plan: 1,
            align: Some(1),
            volume: 64.0,
            price: (200.0, 600.0),
            seats: 4.0,
            fruit: 1,
            city: 0,
            due: None,
            color: cpui::Color::hex(0x2563eb),
            table_row: Some(2),
            tree_selected: Some(2),
            confirm_delete: false,
        }
    }
}

impl cpui::App for DemoUi {
    fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
        let dark_before = self.dark;
        let sidebar_bg = ui.theme().background.alpha(1.0);

        ui.row().w_fill().h_fill().children(|ui| {
            ui.column()
                .w(440.0)
                .h_fill()
                .bg(sidebar_bg)
                .p(12)
                .gap(10)
                .children(|ui| {
                    ui.menu_bar().children(|ui| {
                        ui.menu("File").children(|ui| {
                            if ui.menu_item("New window").clicked() {
                                self.last_action = "New window".into();
                            }
                            if ui.menu_item("Save").clicked() {
                                self.last_action = "Save".into();
                            }
                        });
                        ui.menu("Edit").children(|ui| {
                            if ui.menu_item("Duplicate").clicked() {
                                self.last_action = "Duplicate".into();
                            }
                            if ui.menu_item("Delete").clicked() {
                                self.confirm_delete = true;
                            }
                        });
                        ui.menu("Help").children(|ui| {
                            ui.menu_item("About CPUI");
                        });
                    });

                    ui.row().w_fill().gap(8).children(|ui| {
                        if ui
                            .button(format_args!("Count: {}", self.count))
                            .primary()
                            .clicked()
                        {
                            self.count += 1;
                        }
                        if ui.button("Reset").clicked() {
                            self.count = 0;
                        }
                        ui.checkbox(&mut self.spin, "Spin");
                        ui.checkbox(&mut self.dark, "Dark");
                    });

                    ui.tabs(
                        &mut self.tab,
                        &[(0, "Basics"), (1, "Inputs"), (2, "Data"), (3, "Overlays")],
                    );

                    // Keying the subtree gives every tab its own scroll offset and
                    // focus state instead of sharing one scroll area across tabs.
                    let tab = self.tab;
                    ui.key(tab, |ui| {
                        ui.scroll().w_fill().h_fill().children(|ui| {
                            ui.column().w_fill().gap(12).children(|ui| match tab {
                                0 => self.basics(ui),
                                1 => self.inputs(ui),
                                2 => self.data(ui),
                                _ => self.overlays(ui),
                            });
                        });
                    });
                });
        });

        if std::mem::take(&mut self.confirm_delete) {
            ui.open_dialog("confirm-delete");
        }
        let dialog = ui
            .alert_dialog("confirm-delete", "Delete this file?")
            .description(
                "This dialog is drawn by CPUI over the transparent full-window surface. \
                 The 3D scene shows through the scrim.",
            )
            .cancel("Cancel")
            .confirm("Delete")
            .danger();
        if dialog.confirmed() {
            self.last_action = "Deleted".into();
        }

        if dark_before != self.dark {
            let mut theme = if self.dark {
                cpui::Theme::dark()
            } else {
                cpui::Theme::light()
            };
            // Keep the root background transparent so the 3D scene shows
            // through everywhere outside widgets.
            theme.background = theme.background.alpha(0.0);
            ui.set_theme(theme);
        }
    }
}

impl DemoUi {
    fn basics(&mut self, ui: &mut cpui::Ui<'_>) {
        ui.card().children(|ui| {
            ui.heading("Text & display");
            ui.row().gap(6).children(|ui| {
                ui.badge("Draft");
                ui.badge("Synced").success().icon(cpui::IconName::Check);
                ui.badge("Conflict").danger();
            });
            ui.row().gap(8).children(|ui| {
                ui.kbd("Esc");
                ui.kbd(cpui::Shortcut::command('k'));
                ui.kbd(cpui::Shortcut::command('z').shift());
            });
            ui.progress(0.62).w(240);
            ui.row().gap(10).children(|ui| {
                ui.avatar("Bevy");
                ui.avatar("CPUI").small();
                if self.busy {
                    ui.spinner();
                    ui.skeleton().w(120);
                } else {
                    ui.badge("Idle").primary();
                }
            });
            ui.switch(&mut self.busy, "Busy (spinner + skeleton)");
        });

        ui.card().children(|ui| {
            ui.heading("Basic controls");
            ui.field("Your name").children(|ui| {
                ui.text_input(&mut self.name).placeholder("Type here");
            });
            ui.textarea(&mut self.note)
                .placeholder("Notes (Enter adds a line)")
                .multiline(3);
            ui.row().gap(8).children(|ui| {
                ui.checkbox(&mut self.spin, "Rotate cube");
                ui.switch(&mut self.notify, "Notify");
            });
            ui.toggle_group(&mut self.align).children(|group| {
                group.item(0, "Left");
                group.item(1, "Center");
                group.item(2, "Right");
            });
        });

        ui.card().children(|ui| {
            ui.heading("Alerts");
            ui.alert("Saved successfully. You can undo this.").success();
            ui.alert("A file could not be saved.")
                .title("Upload failed")
                .danger();
        });
    }

    fn inputs(&mut self, ui: &mut cpui::Ui<'_>) {
        ui.card().children(|ui| {
            ui.heading("Selection");
            ui.field("Fruit").children(|ui| {
                ui.select(&mut self.fruit, &FRUITS).w_fill();
            });
            ui.field("City").children(|ui| {
                ui.combobox(&mut self.city, &CITIES)
                    .placeholder("Pick a city")
                    .w_fill();
            });
            ui.radio(&mut self.plan, 0, "Free");
            ui.radio(&mut self.plan, 1, "Pro");
            ui.radio(&mut self.plan, 2, "Team");
        });

        ui.card().children(|ui| {
            ui.heading("Numbers");
            ui.field("Volume").children(|ui| {
                ui.slider(&mut self.volume, 0.0..=100.0).step(1.0);
            });
            ui.field("Price range").children(|ui| {
                ui.range_slider(&mut self.price.0, &mut self.price.1, 0.0..=1000.0)
                    .step(50.0);
            });
            ui.field("Seats").children(|ui| {
                ui.number_input(&mut self.seats, 1.0..=99.0).w(120);
            });
            ui.text(format_args!(
                "volume {:.0}, price {:.0}–{:.0}, seats {:.0}",
                self.volume, self.price.0, self.price.1, self.seats
            ))
            .muted();
        });

        ui.card().children(|ui| {
            ui.heading("Date & color");
            ui.field("Due").children(|ui| {
                ui.date_picker(&mut self.due)
                    .placeholder("Pick a date")
                    .w_fill();
            });
            ui.row().gap(10).children(|ui| {
                ui.color_picker(&mut self.color);
                ui.text(format_args!(
                    "#{:02x}{:02x}{:02x}",
                    (self.color.r * 255.0) as u8,
                    (self.color.g * 255.0) as u8,
                    (self.color.b * 255.0) as u8
                ))
                .muted();
            });
        });
    }

    fn data(&mut self, ui: &mut cpui::Ui<'_>) {
        ui.card().children(|ui| {
            ui.heading("Table");
            let columns = [
                cpui::TableColumn::new("File"),
                cpui::TableColumn::new("Type"),
                cpui::TableColumn::new("Size").w(64).align(cpui::Align::End),
            ];
            ui.table(&columns, 50)
                .h(150)
                .selected(&mut self.table_row)
                .show(|row, i| {
                    row.text(format_args!("file-{i:02}.rs"));
                    row.text("Rust").muted();
                    row.text(format_args!("{} KB", 12 + i * 3)).mono();
                });
        });

        ui.card().children(|ui| {
            ui.heading("Tree");
            ui.tree(&mut self.tree_selected).children(|tree| {
                let src = tree
                    .item(1, "src")
                    .icon(cpui::IconName::Folder)
                    .default_open(true);
                src.children(|tree| {
                    tree.item(2, "main.rs").icon(cpui::IconName::File).show();
                    tree.item(3, "ui")
                        .icon(cpui::IconName::Folder)
                        .children(|tree| {
                            tree.item(4, "panel.rs").icon(cpui::IconName::File).show();
                        });
                });
                tree.item(5, "Cargo.toml").icon(cpui::IconName::File).show();
            });
        });

        ui.card().children(|ui| {
            ui.heading("Accordion");
            ui.accordion().default_open(0).children(|a| {
                a.item("What is CPUI?").children(|ui| {
                    ui.text("An immediate-mode UI framework that rasterizes on the CPU.")
                        .text_sm()
                        .muted();
                });
                a.item("Why a texture?").children(|ui| {
                    ui.text("The host copies CPUI's framebuffer into a Bevy image.")
                        .text_sm()
                        .muted();
                });
            });
        });

        ui.card().children(|ui| {
            ui.heading("Virtual list");
            ui.list(500).row_height(22).h(150).show(|ui, i| {
                ui.text(format_args!("Row {}", i + 1)).muted();
            });
        });
    }

    fn overlays(&mut self, ui: &mut cpui::Ui<'_>) {
        ui.card().children(|ui| {
            ui.heading("Menus & popups");
            ui.row().flex_wrap().gap(8).children(|ui| {
                if ui.button("Alert dialog…").outline().clicked() {
                    self.confirm_delete = true;
                }
                let more = ui.button("Actions").outline().response();
                ui.dropdown_menu(&more).children(|ui| {
                    ui.menu_label("Row 7");
                    if ui.menu_item("Duplicate").clicked() {
                        self.last_action = "Duplicate".into();
                    }
                    if ui.menu_item("Remove").clicked() {
                        self.last_action = "Remove".into();
                    }
                });
                ui.button("Hover me")
                    .outline()
                    .tooltip("CPUI tooltips render into the same texture");
            });
            ui.text(format_args!(
                "Last action: {}",
                if self.last_action.is_empty() {
                    "none"
                } else {
                    self.last_action.as_str()
                }
            ))
            .muted();
        });

        ui.card().children(|ui| {
            ui.heading("Tooltip");
            ui.text("Hover the button above; the tooltip is painted by CPUI inside the panel.")
                .muted();
            ui.button("Tooltip target")
                .outline()
                .tooltip("Tooltips, menus and dialogs all live in the CPUI texture");
        });
    }
}

fn main() {
    // `CPUI_PANEL=1` runs the original opaque-sidebar mode; otherwise the demo
    // uses the transparent full-window overlay.
    let surface = if std::env::var_os("CPUI_PANEL").is_some() {
        CpuiSurface::Panel { width: 440.0 }
    } else {
        CpuiSurface::FullWindow
    };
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
        // Keep animating and processing clicks even while the window is not
        // focused; the default low-power mode is easy to mistake for dropped input.
        .insert_resource(WinitSettings::continuous())
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "bevy_cpui - CPUI components inside Bevy".into(),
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
            DemoUi::default(),
            CpuiConfig {
                surface,
                ..CpuiConfig::default()
            },
        ))
        .add_systems(Startup, setup_scene)
        .add_systems(Update, (spin_cube, sync_bevy_hud).chain())
        .run();
}

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // The camera framing keeps the cube in the free area to the right of the
    // CPUI panel.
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

    // A plain Bevy UI node proves both UI stacks coexist.
    commands.spawn((
        HudText,
        Text::new("Bevy sees count = 0"),
        TextColor::WHITE,
        Node {
            position_type: PositionType::Absolute,
            right: px(16.0),
            top: px(16.0),
            ..default()
        },
    ));

    // Clickable Bevy UI control in the transparent part of the overlay. It
    // proves that unpainted CPUI pixels pass pointer picking through.
    commands
        .spawn((
            Button,
            Node {
                position_type: PositionType::Absolute,
                right: px(16.0),
                top: px(52.0),
                padding: UiRect::axes(px(12.0), px(6.0)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.18, 0.20, 0.24)),
            Pickable::default(),
        ))
        .observe(|_: On<Activate>, mut ui: ResMut<CpuiApp<DemoUi>>| {
            ui.0.last_action = "Bevy button".into();
        })
        .with_children(|button| {
            button.spawn((
                Text::new("Bevy button"),
                TextFont::from_font_size(px(13.0)),
                TextColor::WHITE,
            ));
        });
}

fn spin_cube(
    time: Res<Time>,
    ui: Res<CpuiApp<DemoUi>>,
    mut cubes: Query<&mut Transform, With<Spinner>>,
) {
    if !ui.0.spin {
        return;
    }
    let delta = time.delta_secs();
    for mut transform in &mut cubes {
        transform.rotate_y(delta * 0.6);
        transform.rotate_x(delta * 0.25);
    }
}

/// Reads the same state the CPUI app mutates, from a regular Bevy system.
fn sync_bevy_hud(ui: Res<CpuiApp<DemoUi>>, mut texts: Query<&mut Text, With<HudText>>) {
    for mut text in &mut texts {
        text.0 = format!(
            "Bevy sees count = {} | last action = {}",
            ui.0.count,
            if ui.0.last_action.is_empty() {
                "none"
            } else {
                ui.0.last_action.as_str()
            }
        );
    }
}
