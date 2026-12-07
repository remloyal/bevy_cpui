//! Editor overlay spike: one full-window CPUI card over a Bevy 2D scene.
//!
//! This mirrors the shape `zz_plot_editor` will use: a single transparent card
//! covering the window, host-computed panel rectangles, and a `Camera.viewport`
//! "hole" where the world shows through and receives clicks.
//!
//! What it is for:
//! - Chinese text and IME in CPUI widgets.
//! - `pixel_hit_test` letting presses reach the world through the hole.
//! - Bevy input gating with `CpuiCardInputState` (`pointer_over_card`,
//!   `text_focus`) while a full-window card makes `modal` permanently true.
//! - Acceptance-style injection: `Window::set_physical_cursor_position` plus
//!   `ButtonInput<MouseButton>` drives the UI without touching CPUI internals.
//! - The known double-keyboard risk: focus a CPUI text field, move the pointer
//!   over the map, and type. The CPUI field and the Bevy side both see the keys.
//!
//! Run:
//! ```text
//! cargo run --release --features demo --example editor_overlay
//! ```
//!
//! Controls:
//! - F5 / F6 inject a click on the "Save" button / the map hole.
//! - Type a text field to check CJK + IME.
//! - `CPUI_EDITOR_FONT` overrides the font path.
//! - `CPUI_OVERLAY_SCALE` renders the CPUI surface at another scale.
//! - `CPUI_OVERLAY_FULLSCREEN=1` starts borderless fullscreen.

use bevy::camera::{Viewport, visibility::RenderLayers};
use bevy::input::keyboard::KeyboardInput;
use bevy::input::mouse::MouseButton;
use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::window::{Ime, MonitorSelection, PrimaryWindow, WindowMode, WindowResolution};
use bevy::winit::WinitSettings;
use bevy_cpui::cpui::{self, FontSet, FontSpec, Place, Shortcut};
use bevy_cpui::{
    CpuiCardContext, CpuiCardDirty, CpuiCardInputState, CpuiCardLayout, CpuiCardRect,
    CpuiCardSystems, CpuiCardTarget, CpuiCardsConfig, CpuiCardsPlugin,
};

/// Layout constants copied from `map_editing::state::layout_contract`.
const TOP_BAR_HEIGHT: f32 = 76.0;
const LEFT_PANEL_WIDTH: f32 = 280.0;
const RIGHT_PANEL_WIDTH: f32 = 320.0;
const DOCK_HEIGHT: f32 = 180.0;
const STATUS_BAR_HEIGHT: f32 = 26.0;

/// Case panel separators, as in the editor.
const SPLITTER: f32 = 5.0;

#[derive(Clone, Copy, Debug, Default)]
struct CanvasRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl CanvasRect {
    fn contains(self, point: Vec2) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x < self.x + self.w
            && point.y < self.y + self.h
    }

    fn center(self) -> Vec2 {
        Vec2::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct CursorGate {
    pointer_over_card: bool,
    text_focus: bool,
    modal: bool,
}

#[derive(Resource)]
struct SpikeState {
    canvas: CanvasRect,
    map_name: String,
    search: String,
    typing: String,
    dirty: bool,
    layer: usize,
    cpui_clicks: u32,
    bevy_clicks: u32,
    canvas_keys: u32,
    saves: u32,
    save_rect: [f32; 4],
    gate: CursorGate,
    ime_enabled: bool,
    ime_position: Vec2,
    /// A press landed in the map hole: hand the keyboard back from CPUI.
    release_focus: bool,
}

impl Default for SpikeState {
    fn default() -> Self {
        Self {
            canvas: CanvasRect::default(),
            map_name: "m00_start".into(),
            search: String::new(),
            typing: String::new(),
            dirty: false,
            layer: 1,
            cpui_clicks: 0,
            bevy_clicks: 0,
            canvas_keys: 0,
            saves: 0,
            save_rect: [0.0; 4],
            gate: CursorGate::default(),
            ime_enabled: false,
            ime_position: Vec2::ZERO,
            release_focus: false,
        }
    }
}

/// One-shot click injection, so acceptance-style probes can be exercised here.
#[derive(Resource, Default)]
struct Injection {
    target: Option<Vec2>,
    frame: u8,
}

/// The camera whose viewport is the map hole.
#[derive(Component)]
struct WorldCamera;

fn main() {
    let width = std::env::var("CPUI_WIDTH")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1280);
    let height = std::env::var("CPUI_HEIGHT")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(800);
    let fullscreen = std::env::var("CPUI_OVERLAY_FULLSCREEN").is_ok_and(|value| value == "1");
    let scale = std::env::var("CPUI_OVERLAY_SCALE")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|value| *value > 0.0);

    // A transparent window background: the CPUI card's own background is zero
    // alpha too, and the world camera draws the map into a viewport hole.
    let mut theme = cpui::Theme::dark();
    theme.background = theme.background.alpha(0.0);

    App::new()
        .insert_resource(ClearColor(Color::srgb(0.02, 0.02, 0.02)))
        // Cards have no waker, so a settled frame still needs frames scheduled.
        .insert_resource(WinitSettings::continuous())
        .init_resource::<SpikeState>()
        .init_resource::<Injection>()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "bevy_cpui - editor overlay spike".into(),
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
        .add_plugins(CpuiCardsPlugin::new(CpuiCardsConfig {
            // The card is the window, so no margin: the backing must not grow
            // past the window or CPUI coordinates stop matching window ones.
            margin: 0.0,
            // Required: without pixel hit testing the full-window card would
            // swallow every press and the map hole would never get a click.
            pixel_hit_test: true,
            // Settled UI costs nothing; the spike is a tool window, not a game.
            idle_skip: true,
            scale_override: scale,
            theme,
            fonts: font_set(),
            z_index: 10,
            ..default()
        }))
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                // Panel rectangles are host-owned: the editor already has these
                // numbers in `EditorUserConfig` + layout constants.
                layout_card.in_set(CpuiCardSystems::Layout),
                inject.before(CpuiCardSystems::Drive),
                editor_ui.in_set(CpuiCardSystems::Drive),
                // Read the gate after Drive, like the editor's canvas input will.
                probe_bevy_input.after(CpuiCardSystems::Drive),
                sync_map_viewport.after(CpuiCardSystems::Drive),
                // IME diagnostics: classify "the keyboard is dead" without guessing.
                log_ime_events.after(CpuiCardSystems::Drive),
                log_key_events,
            ),
        )
        .run();
}

fn font_set() -> FontSet {
    let path = std::env::var("CPUI_EDITOR_FONT")
        .unwrap_or_else(|_| "E:/project/samsara_game/assets/chinese.ttf".into());
    let mut fonts = FontSet::default();
    fonts.ui.push(FontSpec::Path(path.into()));
    fonts.cjk_language = Some("zh-cn".into());
    fonts
}

fn setup(
    mut commands: Commands,
    windows: Query<Entity, With<PrimaryWindow>>,
    state: Res<SpikeState>,
) {
    // World camera: renders the map only inside the hole.
    commands.spawn((
        Camera2d,
        Camera {
            order: 0,
            viewport: Some(viewport_of(state.canvas, 1.0)),
            ..default()
        },
        RenderLayers::layer(1),
        WorldCamera,
    ));

    // UI camera: carries the CPUI card. No render layers, so it draws no world
    // sprites; `IsDefaultUiCamera` gives UI nodes a camera to render on.
    let ui_camera = commands
        .spawn((
            Camera2d,
            Camera {
                order: 10,
                clear_color: ClearColorConfig::None,
                ..default()
            },
            RenderLayers::none(),
            IsDefaultUiCamera,
        ))
        .id();

    if let Ok(window) = windows.single() {
        commands.insert_resource(CpuiCardTarget {
            window,
            camera: Some(ui_camera),
        });
    }

    // A stand-in for the tilemap: a grid of colored tiles around the origin,
    // which is where the canvas viewport points.
    let tile = 64.0;
    for row in 0..9 {
        for col in 0..11 {
            let x = (col as f32 - 5.0) * tile;
            let y = (row as f32 - 4.0) * tile;
            let shade = 0.10 + ((row * 7 + col * 3) % 5) as f32 * 0.03;
            commands.spawn((
                Sprite::from_color(
                    Color::srgb(shade, shade * 1.25, shade * 1.5),
                    Vec2::splat(tile - 2.0),
                ),
                Transform::from_xyz(x, y, 0.0),
                RenderLayers::layer(1),
            ));
        }
    }
}

fn viewport_of(canvas: CanvasRect, scale: f32) -> Viewport {
    let position = UVec2::new(
        (canvas.x * scale).round().max(0.0) as u32,
        (canvas.y * scale).round().max(0.0) as u32,
    );
    let size = UVec2::new(
        (canvas.w * scale).round().max(1.0) as u32,
        (canvas.h * scale).round().max(1.0) as u32,
    );
    Viewport {
        physical_position: position,
        physical_size: size,
        ..default()
    }
}

fn layout_card(mut layout: ResMut<CpuiCardLayout>, windows: Query<&Window>) {
    let Ok(window) = windows.single() else {
        return;
    };
    layout.cards.clear();
    layout
        .cards
        .push(CpuiCardRect::new(0.0, 0.0, window.width(), window.height()));
}

fn inject(
    mut injection: ResMut<Injection>,
    keys: Res<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    state: Res<SpikeState>,
) {
    if keys.just_pressed(KeyCode::F5) {
        let [x, y, w, h] = state.save_rect;
        injection.target = Some(Vec2::new(x + w * 0.5, y + h * 0.5));
        injection.frame = 0;
        info!("inject: click the CPUI Save button");
    }
    if keys.just_pressed(KeyCode::F6) {
        injection.target = Some(state.canvas.center());
        injection.frame = 0;
        info!("inject: click the map hole");
    }

    let Some(target) = injection.target else {
        return;
    };
    let Ok(mut window) = windows.single_mut() else {
        return;
    };
    // winit may write the real pointer back on the next CursorMoved, so the
    // scripted position is re-pinned each frame, as the editor's acceptance
    // scenarios do.
    window.set_physical_cursor_position(Some(DVec2::new(target.x as f64, target.y as f64)));
    match injection.frame {
        0 => {
            mouse.press(MouseButton::Left);
            injection.frame = 1;
        }
        1 => {
            mouse.release(MouseButton::Left);
            injection.frame = 2;
        }
        _ => injection.target = None,
    }
}

fn editor_ui(mut cards: CpuiCardContext, mut state: ResMut<SpikeState>) {
    cards.frame(|ui, frame| {
        // The editor takes the keyboard back when the map is pressed. CPUI only
        // drops widget focus on a press it receives itself, and a press in the
        // hole never reaches it, so the host has to ask (`Ui::clear_focus`).
        if state.release_focus {
            ui.clear_focus();
            state.release_focus = false;
            info!("clear_focus: keyboard handed back to the map");
        }

        let window = frame.window;
        let body_top = TOP_BAR_HEIGHT;
        let body_h = (window.y - TOP_BAR_HEIGHT - DOCK_HEIGHT - STATUS_BAR_HEIGHT).max(1.0);
        let canvas = CanvasRect {
            x: LEFT_PANEL_WIDTH + SPLITTER,
            y: body_top,
            w: (window.x - LEFT_PANEL_WIDTH - RIGHT_PANEL_WIDTH - 2.0 * SPLITTER).max(1.0),
            h: body_h,
        };
        state.canvas = canvas;

        // ---- Top bar: menu row + tool row with a workspace tab strip. ----
        ui.overlay(Place::At(0.0, 0.0))
            .w(window.x)
            .h(TOP_BAR_HEIGHT)
            .bg_surface()
            .p(8.0)
            .children(|ui| {
                ui.column().gap(6.0).children(|ui| {
                    ui.row().gap(8.0).items_center().children(|ui| {
                        ui.heading("地图编辑器 · CPUI spike");
                        ui.text(format!("地图：{}", state.map_name));
                        ui.text(format!("未保存：{}", if state.dirty { "是" } else { "否" }));
                    });
                    ui.row().gap(6.0).items_center().children(|ui| {
                        for (index, name) in ["地图绘制", "碰撞高度", "元素事件"].iter().enumerate()
                        {
                            let selected = state.layer == index;
                            let label = if selected {
                                format!("[{name}]")
                            } else {
                                (*name).to_string()
                            };
                            if ui.button(label).clicked() {
                                state.layer = index;
                            }
                        }
                        ui.separator();
                        let save = ui.button("保存").response();
                        let rect = save.rect();
                        state.save_rect = [rect.x, rect.y, rect.w, rect.h];
                        if save.clicked() {
                            state.saves += 1;
                            state.dirty = false;
                            state.cpui_clicks += 1;
                            info!(
                                "CPUI Save clicked (shortcut works too): {} saves",
                                state.saves
                            );
                        }
                        if ui.shortcut_pressed(Shortcut::command('s')) {
                            state.saves += 1;
                            state.dirty = false;
                            info!("CPUI Ctrl+S consumed: {} saves", state.saves);
                        }
                        if ui.button("模拟修改").clicked() {
                            state.dirty = true;
                            state.cpui_clicks += 1;
                        }
                        ui.text(format!("快捷键保存：{}", state.saves));
                        ui.text("F5=注入保存点击  F6=注入地图点击");
                    });
                });
            });

        // ---- Left panel: navigation, a search field, the gate readout. ----
        ui.overlay(Place::At(0.0, body_top))
            .w(LEFT_PANEL_WIDTH)
            .h(body_h)
            .bg_surface()
            .p(10.0)
            .children(|ui| {
                ui.column().gap(8.0).children(|ui| {
                    ui.heading("地图导航");
                    for (index, name) in ["m00_start", "m01_town", "m02_road"].iter().enumerate() {
                        let label = if index == state.layer {
                            format!("> {name}")
                        } else {
                            (*name).to_string()
                        };
                        if ui.button(label).clicked() {
                            state.map_name = (*name).to_string();
                        }
                    }
                    ui.separator();
                    ui.text("搜索");
                    ui.column().w(240.0).children(|ui| {
                        ui.text_input(&mut state.search);
                    });
                    ui.separator();
                    ui.text("文本焦点探针（在下方面板里输入）：");
                    ui.column().w(240.0).children(|ui| {
                        ui.text_input(&mut state.typing);
                    });
                    ui.text(format!(
                        "门控：指针在卡上={} 文本焦点={} 模态={}",
                        state.gate.pointer_over_card, state.gate.text_focus, state.gate.modal
                    ));
                });
            });

        // ---- Right panel: properties, like the editor's inspector. ----
        ui.overlay(Place::At(window.x - RIGHT_PANEL_WIDTH, body_top))
            .w(RIGHT_PANEL_WIDTH)
            .h(body_h)
            .bg_surface()
            .p(10.0)
            .children(|ui| {
                ui.column().gap(8.0).children(|ui| {
                    ui.heading("属性");
                    ui.text(format!("图层数量：{}", 4));
                    ui.text(format!(
                        "当前工作区：{}",
                        ["地图绘制", "碰撞高度", "元素事件"][state.layer]
                    ));
                    ui.separator();
                    ui.text("备注");
                    ui.column().w(290.0).children(|ui| {
                        ui.text_input(&mut state.map_name);
                    });
                    ui.separator();
                    ui.text("CPUI 点击计数（含按钮）：");
                    ui.text(format!("{}", state.cpui_clicks));
                });
            });

        // ---- Bottom dock and status bar. ----
        ui.overlay(Place::At(0.0, window.y - STATUS_BAR_HEIGHT - DOCK_HEIGHT))
            .w(window.x)
            .h(DOCK_HEIGHT)
            .bg_surface()
            .p(8.0)
            .children(|ui| {
                ui.column().gap(6.0).children(|ui| {
                    ui.row().gap(10.0).items_center().children(|ui| {
                        ui.text("问题");
                        ui.text("历史");
                    });
                    ui.text("0 个问题");
                    ui.text("最近操作：CPUI 初始化完成");
                });
            });

        ui.overlay(Place::At(0.0, window.y - STATUS_BAR_HEIGHT))
            .w(window.x)
            .h(STATUS_BAR_HEIGHT)
            .bg_surface()
            .p(6.0)
            .children(|ui| {
                ui.row().gap(16.0).items_center().children(|ui| {
                    ui.text("就绪");
                    ui.text(format!(
                        "Bevy 侧：地图点击 {} · 画布按键 {}",
                        state.bevy_clicks, state.canvas_keys
                    ));
                    ui.text(format!("CPUI 点击 {}", state.cpui_clicks));
                    ui.text(format!(
                        "焦点：{}",
                        if state.gate.text_focus {
                            "CPUI 文本框"
                        } else {
                            "无"
                        }
                    ));
                    ui.text(format!(
                        "IME：{} @ ({:.0}, {:.0})",
                        if state.ime_enabled { "开" } else { "关" },
                        state.ime_position.x,
                        state.ime_position.y
                    ));
                });
            });

        // The map hole: painted by nothing, so those pixels keep alpha 0 and
        // both the world camera and Bevy-side clicks come through.
    });
}

/// Reads the gate the editor's canvas input would consult, and counts what the
/// Bevy side sees through the hole.
fn probe_bevy_input(
    input: Res<CpuiCardInputState>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    dirty: Res<CpuiCardDirty>,
    mut state: ResMut<SpikeState>,
) {
    state.gate = CursorGate {
        pointer_over_card: input.pointer_over_card,
        text_focus: input.text_focus,
        modal: input.modal,
    };

    let Ok(window) = windows.single() else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let in_canvas = state.canvas.contains(cursor);

    // The editor's map input will gate on `pointer_over_card`; the hole is the
    // only place where the card does not own the pointer.
    if in_canvas && mouse.just_pressed(MouseButton::Left) {
        state.bevy_clicks += 1;
        // The host's focus handoff: next frame's CPUI pass drops text focus.
        // A press in the hole is not CPUI input, so with `idle_skip` the card
        // would stay asleep until the next key: mark it dirty to wake it now.
        state.release_focus = true;
        dirty.mark();
        info!(
            "Bevy map click at ({:.0}, {:.0}) — pointer_over_card={}",
            cursor.x, cursor.y, input.pointer_over_card
        );
    }

    // The double-keyboard risk: with a full-window card `modal` is always true,
    // so CPUI keeps text focus and still receives keys while the pointer sits
    // over the map. Bevy sees the same keys; the count here proves it.
    if in_canvas {
        for _ in keys.get_just_pressed() {
            state.canvas_keys += 1;
        }
        if input.text_focus && keys.get_just_pressed().next().is_some() {
            info!(
                "keys reached the Bevy side while CPUI text focus was active (canvas_keys={})",
                state.canvas_keys
            );
        }
    }
}

/// Logs what the input method reports and how bevy_cpui drives the window's
/// IME, so a "keyboard dead" report can be classified.
fn log_ime_events(
    mut events: MessageReader<Ime>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: ResMut<SpikeState>,
) {
    for event in events.read() {
        match event {
            Ime::Enabled { .. } => info!("IME enabled"),
            Ime::Preedit { value, cursor, .. } => {
                info!("IME preedit {value:?} cursor {cursor:?}");
            }
            Ime::Commit { value, .. } => info!("IME commit {value:?}"),
            Ime::Disabled { .. } => info!("IME disabled"),
        }
    }
    let Ok(window) = windows.single() else {
        return;
    };
    if window.ime_enabled != state.ime_enabled || window.ime_position != state.ime_position {
        info!(
            "window ime_enabled={} ime_position={:?}",
            window.ime_enabled, window.ime_position
        );
    }
    state.ime_enabled = window.ime_enabled;
    state.ime_position = window.ime_position;
}

/// Logs every key winit delivers. If nothing appears here while an input method
/// is enabled, keys are being consumed before they reach the application.
fn log_key_events(mut events: MessageReader<KeyboardInput>) {
    for event in events.read() {
        info!(
            "key {:?} {:?} text={:?}",
            event.logical_key, event.state, event.text
        );
    }
}

fn sync_map_viewport(
    state: Res<SpikeState>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut cameras: Query<&mut Camera, With<WorldCamera>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let Ok(mut camera) = cameras.single_mut() else {
        return;
    };
    let wanted = viewport_of(state.canvas, window.scale_factor());
    let changed = camera.viewport.as_ref().is_none_or(|current| {
        current.physical_position != wanted.physical_position
            || current.physical_size != wanted.physical_size
    });
    if changed {
        camera.viewport = Some(wanted);
    }
}
