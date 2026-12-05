//! Lazy card surfaces for editors and dashboards.
//!
//! One CPUI context renders into a backing offscreen sized to the union of the
//! visible cards (or the whole window when the union is dense). Each card is
//! extracted into its own Bevy texture and shown as a normal `ImageNode`.
//!
//! Cards are the only layout input: a full-screen dialog is simply a card whose
//! rectangle covers the window, placed last in the list so it draws above the
//! others.
//!
//! The UI itself is a normal Bevy system:
//!
//! ```ignore
//! fn editor_layout(mut layout: ResMut<CpuiCardLayout>, state: Res<EditorState>) {
//!     layout.cards.clone_from(&state.cards);
//! }
//!
//! fn editor_ui(mut cards: CpuiCardContext, mut state: ResMut<EditorState>) {
//!     cards.frame(|ui, frame| {
//!         // `frame.backing` maps card rectangles into the backing.
//!         // `state` is borrowed directly; no trait impl and no data bridge.
//!     });
//! }
//! # app.add_systems(Update, (
//! #     editor_layout.in_set(CpuiCardSystems::Layout),
//! #     editor_ui.in_set(CpuiCardSystems::Drive),
//! # ));
//! ```
//!
//! The CPUI context is created on the first card and dropped when the last card
//! disappears; card textures live in `Assets<Image>`.
//!
//! Each card is clipped to its own rectangle. Overlays that must cross cards
//! (menus, tooltips, dialogs) need a full-window card. [`CpuiCardTarget`]
//! selects a non-primary window and/or an explicit UI camera.

use bevy::asset::RenderAssetUsages;
use bevy::clipboard::{Clipboard, ClipboardRead};
use bevy::ecs::system::{NonSendMut, SystemParam};
use bevy::image::{Image, ImageSampler};
use bevy::input::ButtonState;
use bevy::input::keyboard::{KeyCode, KeyboardInput};
use bevy::input::mouse::{AccumulatedMouseScroll, MouseScrollUnit};
use bevy::log::warn;
use bevy::picking::Pickable;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::ui::widget::NodeImageMode;
use bevy::ui::{GlobalZIndex, UiTargetCamera};
use bevy::window::{CursorIcon, Ime, PrimaryWindow, SystemCursorIcon};

use crate::convert;

/// A card's logical rectangle in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuiCardRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl CpuiCardRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, point: Vec2) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x < self.x + self.w
            && point.y < self.y + self.h
    }

    fn covers_window(&self, window: Vec2) -> bool {
        self.x <= 0.0 && self.y <= 0.0 && self.x + self.w >= window.x && self.y + self.h >= window.y
    }
}

/// Settings for [`CpuiCardsPlugin`].
#[derive(Resource, Clone)]
pub struct CpuiCardsConfig {
    /// Space kept around the card union.
    pub margin: f32,
    /// Above this share of the window, use the full window as the backing.
    pub dense_threshold: f32,
    /// Render at this scale instead of the window's scale factor.
    pub scale_override: Option<f32>,
    /// CPUI theme.
    pub theme: cpui::Theme,
    /// Base z-index of the card nodes; cards later in the list are above.
    pub z_index: i32,
    /// Block Bevy picking over the whole card rectangle.
    ///
    /// Set this to `false` for cards that should pass picking through their
    /// transparent pixels or let another UI layer handle the pointer.
    pub pickable: bool,
    /// Forward keyboard input while the pointer is over a card.
    ///
    /// Disable this for HUD cards so hovering does not steal application
    /// shortcuts; text fields still receive keys through text focus.
    pub keyboard_over_pointer: bool,
}

impl Default for CpuiCardsConfig {
    fn default() -> Self {
        Self {
            margin: 12.0,
            dense_threshold: 0.6,
            scale_override: None,
            theme: cpui::Theme::dark(),
            z_index: 10,
            pickable: true,
            keyboard_over_pointer: true,
        }
    }
}

/// Selects the Bevy window and UI camera used by the card surface.
///
/// Insert this resource when the editor does not render into the primary
/// window, or when its UI camera is not the default UI camera. Without it the
/// plugin uses the primary window and Bevy's default UI camera.
#[derive(Resource, Clone, Copy, Debug)]
pub struct CpuiCardTarget {
    /// The window whose size, pointer and IME drive the cards.
    pub window: Entity,
    /// The UI camera for the card nodes; `None` uses the default UI camera.
    pub camera: Option<Entity>,
}

/// The cards the surface shows this frame, in window coordinates and draw
/// order. Hosts update it in [`CpuiCardSystems::Layout`].
#[derive(Resource, Clone, Default)]
pub struct CpuiCardLayout {
    pub cards: Vec<CpuiCardRect>,
}

/// Pointer ownership for card UIs.
#[derive(Resource, Debug, Default)]
pub struct CpuiCardInputState {
    /// The pointer is over a card rectangle.
    pub pointer_over_card: bool,
    /// CPUI has text focus.
    pub text_focus: bool,
    /// A card covers the whole window (a modal dialog or a permanent
    /// full-window card).
    pub modal: bool,
}

/// Where a card frame is drawn: its backing rectangle and the window size.
#[derive(Clone, Copy, Debug)]
pub struct CpuiCardFrame {
    /// The backing offscreen's rectangle, in window coordinates.
    pub backing: CpuiCardRect,
    /// The window size, in logical pixels.
    pub window: Vec2,
}

/// The card surface system parameter.
///
/// A normal Bevy system calls [`frame`](Self::frame) with a closure that sees
/// both `&mut Ui` and the caller's own resources.
#[derive(SystemParam)]
pub struct CpuiCardContext<'w, 's> {
    runtime: Option<NonSendMut<'w, CpuiCardsRuntime>>,
    layout: Res<'w, CpuiCardLayout>,
    input: ResMut<'w, CpuiCardInputState>,
    config: Res<'w, CpuiCardsConfig>,
    target: Option<Res<'w, CpuiCardTarget>>,
    commands: Commands<'w, 's>,
    windows: Query<'w, 's, (Entity, &'static mut Window, Option<&'static CursorIcon>)>,
    primary: Query<'w, 's, Entity, With<PrimaryWindow>>,
    mouse: Res<'w, ButtonInput<MouseButton>>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    scroll: Res<'w, AccumulatedMouseScroll>,
    keyboard: MessageReader<'w, 's, KeyboardInput>,
    ime: MessageReader<'w, 's, Ime>,
    clipboard: Option<ResMut<'w, Clipboard>>,
    images: ResMut<'w, Assets<Image>>,
}

/// A `'static` adapter around a closure borrowed from the host's system.
///
/// CPUI's `App` requires `'static`; this adapter erases the closure lifetime
/// only for the synchronous `Context::frame` call and is dropped immediately
/// afterwards.
struct ScopedApp {
    draw: *mut (),
    frame: CpuiCardFrame,
    call: fn(*mut (), &mut cpui::Ui<'_>, CpuiCardFrame),
}

impl ScopedApp {
    fn new<F>(draw: &mut F, frame: CpuiCardFrame) -> Self
    where
        F: FnMut(&mut cpui::Ui<'_>, CpuiCardFrame),
    {
        Self {
            draw: std::ptr::from_mut(draw).cast(),
            frame,
            call: call_draw::<F>,
        }
    }
}

fn call_draw<F>(draw: *mut (), ui: &mut cpui::Ui<'_>, frame: CpuiCardFrame)
where
    F: FnMut(&mut cpui::Ui<'_>, CpuiCardFrame),
{
    // SAFETY: `ScopedApp::new` points at a closure that outlives the
    // synchronous `Context::frame` call. CPUI only calls `ui` inside that
    // call and never retains the app.
    let draw = unsafe { &mut *draw.cast::<F>() };
    draw(ui, frame);
}

impl cpui::App for ScopedApp {
    fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
        (self.call)(self.draw, ui, self.frame);
    }
}

fn drain_input(
    keyboard: &mut MessageReader<'_, '_, KeyboardInput>,
    ime: &mut MessageReader<'_, '_, Ime>,
) {
    for _ in keyboard.read() {}
    for _ in ime.read() {}
}

impl CpuiCardContext<'_, '_> {
    /// Draws one CPUI frame for the current card layout.
    ///
    /// The closure is called with the UI and [`CpuiCardFrame`]; it may borrow
    /// the calling system's resources mutably. If no card is visible yet, it is
    /// not called and the input state is cleared.
    pub fn frame(&mut self, mut draw: impl FnMut(&mut cpui::Ui<'_>, CpuiCardFrame)) {
        let Self {
            runtime,
            layout,
            input,
            config,
            target,
            commands,
            windows,
            primary,
            mouse,
            keys,
            scroll,
            keyboard,
            ime,
            clipboard,
            images,
        } = self;
        let Some(runtime) = runtime.as_deref_mut() else {
            drain_input(keyboard, ime);
            input.pointer_over_card = false;
            input.text_focus = false;
            input.modal = false;
            return;
        };
        let window_entity = target
            .as_ref()
            .map(|target| target.window)
            .filter(|entity| windows.get(*entity).is_ok())
            .or_else(|| {
                primary
                    .single()
                    .ok()
                    .filter(|entity| windows.get(*entity).is_ok())
            });
        let Some(window_entity) = window_entity else {
            drain_input(keyboard, ime);
            input.pointer_over_card = false;
            input.text_focus = false;
            input.modal = false;
            return;
        };
        let Ok((_, mut window, existing_cursor)) = windows.get_mut(window_entity) else {
            drain_input(keyboard, ime);
            input.pointer_over_card = false;
            input.text_focus = false;
            input.modal = false;
            return;
        };
        let existing_cursor = existing_cursor.cloned();
        let window_size = Vec2::new(window.width(), window.height());
        let modal = layout
            .cards
            .iter()
            .any(|card| card.covers_window(window_size));
        let cursor = window.cursor_position();
        let pointer_over =
            cursor.is_some_and(|point| layout.cards.iter().any(|card| card.contains(point)));
        let local = cursor.map(|c| Vec2::new(c.x - runtime.backing.x, c.y - runtime.backing.y));
        let inside = local.is_some_and(|point| {
            point.x >= 0.0
                && point.y >= 0.0
                && point.x < runtime.backing.w
                && point.y < runtime.backing.h
        });
        if inside && let Some(point) = local {
            runtime.last_pointer = Some((point.x, point.y));
        }

        let left = MouseButton::Left;
        let was_down = runtime.primary_down;
        let press = pointer_over && mouse.just_pressed(left);
        let held = mouse.pressed(left);
        let ended = was_down && !held;
        let release = (mouse.just_released(left) || ended) && (pointer_over || was_down);
        let mut cpui_input = cpui::Input::default();
        cpui_input.pointer = if inside {
            local.map(|point| (point.x, point.y))
        } else if was_down {
            runtime.last_pointer
        } else {
            None
        };
        cpui_input.pressed = press;
        cpui_input.down = held && (pointer_over || was_down) || press;
        cpui_input.released = release;
        cpui_input.secondary = pointer_over && mouse.just_pressed(MouseButton::Right);

        // A fast click can report press and release in one update; CPUI needs a
        // held frame to see the click, so defer the release by one frame.
        if cpui_input.pressed && cpui_input.released {
            cpui_input.released = false;
            cpui_input.down = true;
            runtime.pending_release = true;
        } else if runtime.pending_release {
            cpui_input.released = true;
            cpui_input.down = false;
            runtime.pending_release = false;
        }
        if cpui_input.pressed {
            runtime.primary_down = true;
        }
        if cpui_input.released || (!held && !press && !runtime.pending_release) {
            runtime.primary_down = false;
        }

        if inside && pointer_over {
            let pixels = match scroll.unit {
                MouseScrollUnit::Line => scroll.delta * 32.0,
                MouseScrollUnit::Pixel => scroll.delta,
            };
            cpui_input.scroll = -pixels.y;
            cpui_input.scroll_x = pixels.x;
        }

        let modifiers = convert::Modifiers {
            ctrl: keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight),
            alt: keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight),
            shift: keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight),
            super_key: keys.pressed(KeyCode::SuperLeft) || keys.pressed(KeyCode::SuperRight),
        };
        cpui_input.shift = modifiers.shift;
        cpui_input.command = modifiers.command(convert::APPLE);

        // A fast clipboard read may finish later.
        let mut reads = std::mem::take(&mut runtime.pending_paste);
        for mut read in reads.drain(..) {
            if let Some(result) = read.poll_result() {
                if let Ok(text) = result
                    && runtime.text_focus
                {
                    cpui_input.text.push_str(&text);
                }
            } else {
                runtime.pending_paste.push(read);
            }
        }

        // Drain keyboard messages even when CPUI does not own the keyboard, so
        // they are not replayed later.
        let keyboard_active =
            modal || runtime.text_focus || (config.keyboard_over_pointer && pointer_over);
        for event in keyboard.read() {
            if !keyboard_active
                || event.window != window_entity
                || event.state != ButtonState::Pressed
            {
                continue;
            }
            let shortcut = convert::shortcut(
                &event.logical_key,
                event.key_code,
                modifiers,
                convert::APPLE,
            );
            if !event.repeat
                && let Some(shortcut) = shortcut
            {
                cpui_input.shortcuts.push(shortcut);
            }
            if let Some(shortcut) = shortcut
                && convert::pastes(shortcut, convert::APPLE)
            {
                if let Some(clipboard) = clipboard.as_mut() {
                    let mut read = clipboard.fetch_text();
                    if let Some(result) = read.poll_result() {
                        if let Ok(text) = result {
                            cpui_input.text.push_str(&text);
                        }
                    } else {
                        runtime.pending_paste.push(read);
                    }
                }
                continue;
            }
            match shortcut.and_then(|shortcut| convert::editing(shortcut, convert::APPLE)) {
                Some(key) => {
                    if !event.repeat || convert::repeats(key) {
                        cpui_input.keys.push(key);
                    }
                    if key == cpui::Key::Space {
                        cpui_input.text.push(' ');
                    }
                }
                None if convert::types_text(shortcut, event.text.as_deref(), modifiers) => {
                    for ch in event.text.as_deref().unwrap_or_default().chars() {
                        if !ch.is_control() {
                            cpui_input.text.push(ch);
                        }
                    }
                }
                None => {}
            }
        }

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
                }
                Ime::Commit { value, .. } => {
                    runtime.preedit.clear();
                    runtime.preedit_cursor = None;
                    if runtime.text_focus {
                        cpui_input.text.push_str(value);
                    }
                }
                Ime::Enabled { .. } => {}
                Ime::Disabled { .. } => {
                    runtime.preedit.clear();
                    runtime.preedit_cursor = None;
                }
            }
        }
        if !runtime.text_focus {
            runtime.preedit.clear();
            runtime.preedit_cursor = None;
        }
        cpui_input.preedit.clone_from(&runtime.preedit);
        cpui_input.preedit_cursor = runtime.preedit_cursor;
        runtime.ctx.input = cpui_input;

        let frame = CpuiCardFrame {
            backing: runtime.backing,
            window: Vec2::new(window.width(), window.height()),
        };
        let mut app = ScopedApp::new(&mut draw, frame);
        let output = runtime.ctx.frame(&mut runtime.target, &mut app);

        runtime.text_focus = output.ime;
        if output.ime && !window.ime_enabled {
            window.ime_enabled = true;
            runtime.ime_owned = true;
        } else if !output.ime && runtime.ime_owned {
            window.ime_enabled = false;
            runtime.ime_owned = false;
        }
        if let Some(area) = output.ime_area {
            window.ime_position = Vec2::new(area.x + runtime.backing.x, area.y + runtime.backing.y);
        }
        if let Some(text) = &output.clipboard
            && let Some(clipboard) = clipboard.as_mut()
            && let Err(error) = clipboard.set_text(text.as_str())
        {
            warn!("cpui: failed to write the clipboard: {error}");
        }

        let cursor_active = pointer_over || runtime.primary_down;
        if cursor_active {
            let icon = convert::cursor_icon(output.cursor);
            if runtime.cursor != Some(icon) {
                if runtime.cursor_saved.is_none() {
                    runtime.cursor_saved = Some(existing_cursor);
                }
                commands
                    .entity(window_entity)
                    .insert(CursorIcon::System(icon));
                runtime.cursor = Some(icon);
            }
        } else if runtime.cursor_saved.is_some() {
            match runtime.cursor_saved.take().flatten() {
                Some(icon) => {
                    commands.entity(window_entity).insert(icon);
                }
                None => {
                    commands.entity(window_entity).remove::<CursorIcon>();
                }
            }
            runtime.cursor = None;
        }

        input.pointer_over_card = pointer_over;
        input.text_focus = output.ime;
        input.modal = modal;

        update_card_images(runtime, &output, images);
    }
}

/// Adds the lazy card surface to the app.
///
/// Host systems update [`CpuiCardLayout`] in [`CpuiCardSystems::Layout`] and
/// call [`CpuiCardContext::frame`] in [`CpuiCardSystems::Drive`].
pub struct CpuiCardsPlugin {
    config: CpuiCardsConfig,
}

impl CpuiCardsPlugin {
    pub fn new(config: CpuiCardsConfig) -> Self {
        Self { config }
    }
}

impl Plugin for CpuiCardsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.config.clone());
        app.init_resource::<CpuiCardLayout>();
        app.init_resource::<CpuiCardInputState>();
        app.configure_sets(
            Update,
            (
                CpuiCardSystems::Layout,
                CpuiCardSystems::Sync,
                CpuiCardSystems::Drive,
            )
                .chain(),
        );
        app.add_systems(Update, sync_cards.in_set(CpuiCardSystems::Sync));
    }
}

/// The plugin's public system sets.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CpuiCardSystems {
    /// Hosts update [`CpuiCardLayout`] here.
    Layout,
    /// The plugin creates, resizes and tears down the card surface.
    Sync,
    /// Hosts call [`CpuiCardContext::frame`] here.
    Drive,
}

struct CpuiCardsRuntime {
    ctx: cpui::Context,
    target: cpui::Offscreen,
    backing: CpuiCardRect,
    window_entity: Entity,
    window: Vec2,
    scale: f32,
    camera: Option<Entity>,
    config: CpuiCardsConfig,
    cards: Vec<CpuiCardRect>,
    card_nodes: Vec<Entity>,
    card_images: Vec<Handle<Image>>,
    card_last: Vec<Vec<u32>>,
    last_pointer: Option<(f32, f32)>,
    preedit: String,
    preedit_cursor: Option<(usize, usize)>,
    pending_paste: Vec<ClipboardRead>,
    primary_down: bool,
    pending_release: bool,
    text_focus: bool,
    ime_owned: bool,
    cursor: Option<SystemCursorIcon>,
    cursor_saved: Option<Option<CursorIcon>>,
}

fn window_info(world: &mut World) -> Option<(Entity, f32, f32, f32)> {
    let target = world.get_resource::<CpuiCardTarget>().copied();
    let window_entity = target
        .map(|target| target.window)
        .filter(|entity| world.get::<Window>(*entity).is_some())
        .or_else(|| {
            let mut windows = world.query_filtered::<Entity, With<PrimaryWindow>>();
            windows.single(world).ok()
        })?;
    let window = world.get::<Window>(window_entity)?;
    Some((
        window_entity,
        window.width(),
        window.height(),
        window.scale_factor(),
    ))
}

fn union(cards: &[CpuiCardRect]) -> CpuiCardRect {
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for card in cards {
        min_x = min_x.min(card.x);
        min_y = min_y.min(card.y);
        max_x = max_x.max(card.x + card.w);
        max_y = max_y.max(card.y + card.h);
    }
    CpuiCardRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

fn backing_for(cards: &[CpuiCardRect], window: Vec2, config: &CpuiCardsConfig) -> CpuiCardRect {
    let bounds = union(cards);
    let backing = CpuiCardRect::new(
        bounds.x - config.margin,
        bounds.y - config.margin,
        bounds.w + config.margin * 2.0,
        bounds.h + config.margin * 2.0,
    );
    if backing.w * backing.h > window.x * window.y * config.dense_threshold {
        CpuiCardRect::new(0.0, 0.0, window.x, window.y)
    } else {
        backing
    }
}

fn covering_card(cards: &[CpuiCardRect], window: Vec2) -> Option<usize> {
    cards.iter().rposition(|card| card.covers_window(window))
}

fn card_pixels(card: CpuiCardRect, backing: CpuiCardRect, scale: f32) -> (u32, u32, u32, u32) {
    let x = ((card.x - backing.x) * scale).round().max(0.0) as u32;
    let y = ((card.y - backing.y) * scale).round().max(0.0) as u32;
    let w = (card.w * scale).round().max(1.0) as u32;
    let h = (card.h * scale).round().max(1.0) as u32;
    (x, y, w, h)
}

fn empty_image(width: u32, height: u32) -> Image {
    let width = width.max(1);
    let height = height.max(1);
    let mut image = Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        vec![0; (width * height * 4) as usize],
        TextureFormat::Bgra8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::nearest();
    image
}

fn straight_bgra_pixel(pixel: u32) -> [u8; 4] {
    let a = (pixel >> 24) & 0xff;
    let (r, g, b) = ((pixel >> 16) & 0xff, (pixel >> 8) & 0xff, pixel & 0xff);
    let channel = |c: u32| {
        if a == 0 {
            0
        } else if a == 255 {
            c as u8
        } else {
            ((c * 255 + a / 2) / a).min(255) as u8
        }
    };
    [channel(b), channel(g), channel(r), a as u8]
}

fn straight_bgra(pixels: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for &pixel in pixels {
        out.extend_from_slice(&straight_bgra_pixel(pixel));
    }
    out
}

fn copy_snapshot_pixels(
    snapshot: &cpui::Snapshot,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Vec<u32> {
    let mut out = vec![0; width as usize * height as usize];
    if x >= snapshot.width {
        return out;
    }
    let cols = width.min(snapshot.width - x) as usize;
    for row in 0..height {
        let source_y = y.saturating_add(row);
        if source_y >= snapshot.height {
            break;
        }
        let source = (source_y * snapshot.width + x) as usize;
        let target = row as usize * width as usize;
        out[target..target + cols].copy_from_slice(&snapshot.pixels[source..source + cols]);
    }
    out
}

fn create_runtime(
    world: &mut World,
    cards: Vec<CpuiCardRect>,
    window_entity: Entity,
    window: Vec2,
    scale: f32,
    camera: Option<Entity>,
    config: &CpuiCardsConfig,
) -> Option<CpuiCardsRuntime> {
    let backing = backing_for(&cards, window, config);
    let target = match cpui::Offscreen::new_transparent(backing.w, backing.h, scale) {
        Ok(target) => target,
        Err(error) => {
            warn!("cpui: failed to create the card backing: {error}");
            return None;
        }
    };
    let mut ctx = cpui::Context::new(config.theme);
    ctx.set_windows(cpui::Window::MAIN, &[cpui::Window::MAIN]);

    let mut card_images = Vec::new();
    {
        let mut images = world.resource_mut::<Assets<Image>>();
        for card in &cards {
            let (_, _, w, h) = card_pixels(*card, backing, scale);
            card_images.push(images.add(empty_image(w, h)));
        }
    }

    // A full-window card already contains the cards below it in its texture.
    // Hide those nodes so they are not blended into the same pixels twice.
    let covering = covering_card(&cards, window);
    let mut card_nodes = Vec::new();
    for (index, (card, image)) in cards.iter().zip(card_images.iter()).enumerate() {
        let mut entity = world.spawn((
            ImageNode::new(image.clone()).with_mode(NodeImageMode::Stretch),
            Node {
                position_type: PositionType::Absolute,
                left: px(card.x),
                top: px(card.y),
                width: px(card.w),
                height: px(card.h),
                ..default()
            },
            GlobalZIndex(config.z_index + index as i32),
        ));
        entity.insert(if config.pickable {
            Pickable::default()
        } else {
            Pickable::IGNORE
        });
        if let Some(camera) = camera {
            entity.insert(UiTargetCamera(camera));
        }
        if covering.is_some_and(|covering| covering != index) {
            entity.insert(Visibility::Hidden);
        }
        card_nodes.push(entity.id());
    }

    Some(CpuiCardsRuntime {
        ctx,
        target,
        backing,
        window_entity,
        window,
        scale,
        camera,
        config: config.clone(),
        card_last: cards.iter().map(|_| Vec::new()).collect(),
        cards,
        card_nodes,
        card_images,
        last_pointer: None,
        preedit: String::new(),
        preedit_cursor: None,
        pending_paste: Vec::new(),
        primary_down: false,
        pending_release: false,
        text_focus: false,
        ime_owned: false,
        cursor: None,
        cursor_saved: None,
    })
}

fn teardown(world: &mut World) {
    let Some(runtime) = world.remove_non_send::<CpuiCardsRuntime>() else {
        return;
    };
    for entity in &runtime.card_nodes {
        if world.get_entity(*entity).is_ok() {
            world.despawn(*entity);
        }
    }
    let window_entity = runtime.window_entity;
    if let Some(mut window) = world.get_mut::<Window>(window_entity)
        && runtime.ime_owned
    {
        window.ime_enabled = false;
        window.ime_position = Vec2::ZERO;
    }
    if let Some(saved) = runtime.cursor_saved
        && world.get_entity(window_entity).is_ok()
    {
        match saved {
            Some(icon) => {
                world.entity_mut(window_entity).insert(icon);
            }
            None => {
                world.entity_mut(window_entity).remove::<CursorIcon>();
            }
        }
    }
    let mut images = world.resource_mut::<Assets<Image>>();
    for handle in &runtime.card_images {
        images.remove(handle);
    }
}

fn creation_config_changed(runtime: &CpuiCardsRuntime, config: &CpuiCardsConfig) -> bool {
    runtime.config.margin != config.margin
        || runtime.config.dense_threshold != config.dense_threshold
        || runtime.config.theme != config.theme
        || runtime.config.z_index != config.z_index
        || runtime.config.pickable != config.pickable
}

/// Creates, resizes and tears down the lazy card runtime.
fn sync_cards(world: &mut World) {
    let cards = world.resource::<CpuiCardLayout>().cards.clone();
    let Some((window_entity, width, height, window_scale)) = window_info(world) else {
        teardown(world);
        return;
    };
    if cards.is_empty() {
        teardown(world);
        return;
    }
    let config = world.resource::<CpuiCardsConfig>().clone();
    let scale = config.scale_override.unwrap_or(window_scale);
    let window = Vec2::new(width, height);
    let camera = world
        .get_resource::<CpuiCardTarget>()
        .and_then(|target| target.camera);

    let rebuild = match world.get_non_send::<CpuiCardsRuntime>() {
        None => true,
        Some(runtime) => {
            runtime.cards != cards
                || runtime.window_entity != window_entity
                || (runtime.window - window).abs().max_element() > 0.01
                || (runtime.scale - scale).abs() > 1e-4
                || creation_config_changed(runtime, &config)
        }
    };
    if rebuild {
        teardown(world);
        if let Some(runtime) =
            create_runtime(world, cards, window_entity, window, scale, camera, &config)
        {
            world.insert_non_send(runtime);
        }
        return;
    }

    let camera_changed = world
        .get_non_send::<CpuiCardsRuntime>()
        .is_some_and(|runtime| runtime.camera != camera);
    if camera_changed {
        let nodes = world
            .get_non_send::<CpuiCardsRuntime>()
            .map(|runtime| runtime.card_nodes.clone())
            .unwrap_or_default();
        for node in nodes {
            if world.get_entity(node).is_err() {
                continue;
            }
            let mut entity = world.entity_mut(node);
            if let Some(camera) = camera {
                entity.insert(UiTargetCamera(camera));
            } else {
                entity.remove::<UiTargetCamera>();
            }
        }
        if let Some(mut runtime) = world.get_non_send_mut::<CpuiCardsRuntime>() {
            runtime.camera = camera;
        }
    }
}

fn update_card_images(
    runtime: &mut CpuiCardsRuntime,
    output: &cpui::FrameOutput,
    images: &mut Assets<Image>,
) {
    // CPUI reports no damaged area when the frame is unchanged. On the first
    // frame the per-card mirrors are still empty, so they are filled even then.
    if output.damaged <= 0.0 && runtime.card_last.iter().all(|pixels| !pixels.is_empty()) {
        return;
    }
    let snapshot = runtime.target.snapshot();
    // Use the rectangles this frame was rendered with; a layout change is
    // picked up by `sync_cards` on the next frame.
    for i in 0..runtime.cards.len() {
        let (x, y, w, h) = card_pixels(runtime.cards[i], runtime.backing, runtime.scale);
        let pixels = copy_snapshot_pixels(snapshot, x, y, w, h);
        if runtime.card_last[i] == pixels {
            continue;
        }
        if let Some(mut image) = images.get_mut(&runtime.card_images[i]) {
            image.data = Some(straight_bgra(&pixels));
            runtime.card_last[i] = pixels;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CpuiCardRect, backing_for, copy_snapshot_pixels, covering_card, union};
    use crate::cards::CpuiCardsConfig;
    use bevy::math::Vec2;
    use cpui::Snapshot;

    fn card(x: f32, y: f32, w: f32, h: f32) -> CpuiCardRect {
        CpuiCardRect::new(x, y, w, h)
    }

    #[test]
    fn union_covers_every_card() {
        let cards = [card(10.0, 20.0, 30.0, 40.0), card(100.0, 5.0, 20.0, 50.0)];
        let bounds = union(&cards);
        assert_eq!(bounds, card(10.0, 5.0, 110.0, 55.0));
    }

    #[test]
    fn card_crop_keeps_its_size_and_pads_outside_the_snapshot() {
        let snapshot = Snapshot {
            width: 2,
            height: 2,
            pixels: vec![1, 2, 3, 4],
        };
        assert_eq!(
            copy_snapshot_pixels(&snapshot, 0, 0, 2, 2),
            vec![1, 2, 3, 4]
        );
        assert_eq!(
            copy_snapshot_pixels(&snapshot, 1, 1, 3, 3),
            vec![4, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn the_last_window_sized_card_is_the_visible_one() {
        let cards = [card(0.0, 0.0, 100.0, 100.0), card(0.0, 0.0, 1000.0, 1000.0)];
        assert_eq!(covering_card(&cards, Vec2::new(1000.0, 1000.0)), Some(1));
        assert_eq!(covering_card(&cards[..1], Vec2::new(1000.0, 1000.0)), None);
    }

    #[test]
    fn sparse_cards_use_the_union_and_dense_cards_the_window() {
        let sparse = [card(10.0, 10.0, 100.0, 100.0)];
        let config = CpuiCardsConfig::default();
        let backing = backing_for(&sparse, Vec2::new(1000.0, 1000.0), &config);
        assert!(backing.w < 200.0 && backing.h < 200.0);

        let dense = [card(0.0, 0.0, 1000.0, 1000.0)];
        let backing = backing_for(&dense, Vec2::new(1000.0, 1000.0), &config);
        assert_eq!(backing, card(0.0, 0.0, 1000.0, 1000.0));
    }
}
