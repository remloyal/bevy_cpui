//! Lazy card surfaces for editors and dashboards.
//!
//! One CPUI context renders into a backing offscreen sized to the union of the
//! visible cards (or the whole window when the union is dense). Each card is
//! extracted into its own Bevy texture and shown as a normal `ImageNode`.
//!
//! Cards are the only layout input: a full-screen dialog is simply a card whose
//! rectangle covers the window, placed last in the list so it draws above the
//! others. While a window-sized card is present, only that card's node is
//! shown: the other cards are hidden because its texture already contains their
//! pixels. Their widgets remain in the CPUI tree, so the covering card's UI
//! should paint a full-window scrim or otherwise capture input when it must
//! block them.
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

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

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
use bevy::ui::{GlobalZIndex, IsDefaultUiCamera, UiTargetCamera};
use bevy::window::{CursorIcon, Ime, PrimaryWindow, SystemCursorIcon};

use crate::convert;
use crate::input::{snapshot_alpha, snapshot_has_alpha};
use crate::render::{
    CpuiPatch, CpuiPatchItem, FULL_UPDATE_PERCENT, damage_covers_most, register_patch_pipeline,
    straight_bgra as straight_bgra_pixel,
};

/// A card's logical rectangle in window pixels.
///
/// `pickable` is not geometry: it only controls whether the card blocks Bevy
/// picking over its rectangle, and defaults to `true`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuiCardRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Block Bevy picking over this card's rectangle.
    pub pickable: bool,
}

impl CpuiCardRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x,
            y,
            w,
            h,
            pickable: true,
        }
    }

    /// Sets whether this card blocks Bevy picking.
    pub fn pickable(mut self, pickable: bool) -> Self {
        self.pickable = pickable;
        self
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
    /// Block Bevy picking over card rectangles.
    ///
    /// This is the global switch: a card also has to be
    /// [`CpuiCardRect::pickable`] to block. Set it to `false` to let every card
    /// pass picking through to another UI layer.
    pub pickable: bool,
    /// Hit-test the drawn pixels instead of the whole card rectangles.
    ///
    /// When on, a card owns the pointer and blocks Bevy picking only where its
    /// backing snapshot is opaque; a transparent pixel lets the pointer through
    /// to the scene behind. Off by default: a card owns its whole rectangle.
    pub pixel_hit_test: bool,
    /// Fonts the cards draw with.
    ///
    /// The platform's fonts by default. A host that carries its own, such as a
    /// CJK font embedded in the binary, fills a [`cpui::FontSet`] here. CPUI
    /// picks fonts when a target is created, so a new set rebuilds the backing
    /// and with it the interface state.
    pub fonts: cpui::FontSet,
    /// Forward keyboard input while the pointer is over a card.
    ///
    /// Disable this for HUD cards so hovering does not steal application
    /// shortcuts; text fields still receive keys through text focus.
    pub keyboard_over_pointer: bool,
    /// Skip `Context::frame` while the cards are settled and nothing changed.
    ///
    /// Input, pointer movement over a card, a CPUI hover change, a repaint or
    /// timed redraw request, a card layout change and a marked
    /// [`CpuiCardDirty`] still force a frame. Leave this off when the UI
    /// closure reads a clock or another state the plugin cannot see changing:
    /// with it on, call [`CpuiCardDirty::mark`] when that state changes, or the
    /// interface stops updating.
    pub idle_skip: bool,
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
            pixel_hit_test: false,
            fonts: cpui::FontSet::default(),
            keyboard_over_pointer: true,
            idle_skip: false,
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
///
/// Read this after [`CpuiCardSystems::Drive`]; a system in `PreUpdate` (for
/// example, before Bevy's picking) sees the previous frame's state. The
/// resource resets to its default when the card surface is removed.
#[derive(Resource, Debug, Default)]
pub struct CpuiCardInputState {
    /// The pointer is over a card rectangle, and with
    /// [`CpuiCardsConfig::pixel_hit_test`] also over one of its painted pixels.
    pub pointer_over_card: bool,
    /// CPUI has text focus.
    pub text_focus: bool,
    /// A card covers the whole window (a modal dialog or a permanent
    /// full-window card).
    pub modal: bool,
}

/// Marks the card surface dirty from any system or thread.
///
/// This flag is independent of the panel's [`CpuiDirty`](crate::CpuiDirty):
/// the two surfaces have separate backings and render paths, so marking one
/// must not force a frame on the other. Mark it when state read by the UI
/// closure changes and [`CpuiCardsConfig::idle_skip`] is on; with idle
/// skipping off, frames are drawn anyway.
#[derive(Resource, Clone, Default)]
pub struct CpuiCardDirty(Arc<AtomicBool>);

impl CpuiCardDirty {
    pub fn mark(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_dirty(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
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
    dirty: Res<'w, CpuiCardDirty>,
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
    patch: ResMut<'w, CpuiPatch>,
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

/// Puts back the cursor the host had before CPUI replaced it.
///
/// Called once the pointer leaves the cards and no button is held; a skipped
/// frame still ends CPUI's ownership of the cursor.
fn restore_saved_cursor(
    commands: &mut Commands,
    runtime: &mut CpuiCardsRuntime,
    window_entity: Entity,
) {
    let Some(saved) = runtime.cursor_saved.take() else {
        return;
    };
    match saved {
        Some(icon) => {
            commands.entity(window_entity).insert(icon);
        }
        None => {
            commands.entity(window_entity).remove::<CursorIcon>();
        }
    }
    runtime.cursor = None;
}

/// Host-side reasons to draw a card frame even when CPUI is settled.
#[derive(Clone, Copy, Default)]
struct CardFrameSignals {
    /// CPUI-relevant input changed, including text buffered from a skipped frame.
    input_dirty: bool,
    /// The pointer moved over a card, or a drag is in flight.
    pointer_dirty: bool,
    /// A different widget (or scroll area) is under the pointer.
    hover_changed: bool,
    /// A fresh runtime or a card layout change needs a frame.
    forced: bool,
    /// `CpuiCardDirty` was marked.
    external_dirty: bool,
    /// The previous CPUI frame asked to be drawn again.
    last_repaint: bool,
    /// A timed redraw requested by CPUI is due.
    wake_due: bool,
}

impl CardFrameSignals {
    fn needs_frame(self) -> bool {
        self.input_dirty
            || self.pointer_dirty
            || self.hover_changed
            || self.forced
            || self.external_dirty
            || self.last_repaint
            || self.wake_due
    }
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
            dirty,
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
            patch,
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
        let pointer_over = pointer_over_cards(
            &layout.cards,
            cursor,
            runtime.backing,
            runtime.scale,
            runtime.target.snapshot(),
            config.pixel_hit_test,
        );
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
        // The local drag anchor above is not a window position, so movement is
        // detected against the cursor itself.
        let pointer_moved = cursor != runtime.last_cursor;
        runtime.last_cursor = cursor;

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
        let was_middle_down = runtime.middle_down;
        let middle_held = mouse.pressed(MouseButton::Middle);
        let middle_ended = was_middle_down && !middle_held;
        cpui_input.middle_pressed = pointer_over && mouse.just_pressed(MouseButton::Middle);
        cpui_input.middle_down = middle_held && (pointer_over || was_middle_down);
        cpui_input.middle_released = (mouse.just_released(MouseButton::Middle) || middle_ended)
            && (pointer_over || was_middle_down);
        runtime.middle_down = cpui_input.middle_down;
        cpui_input.back = pointer_over && mouse.just_pressed(MouseButton::Back);
        cpui_input.forward = pointer_over && mouse.just_pressed(MouseButton::Forward);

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
            cpui_input.scroll_notches = matches!(scroll.unit, MouseScrollUnit::Line);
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
        let mut paste_completed = false;
        let mut reads = std::mem::take(&mut runtime.pending_paste);
        for mut read in reads.drain(..) {
            if let Some(result) = read.poll_result() {
                if let Ok(text) = result
                    && runtime.text_focus
                {
                    paste_completed = true;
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
                            paste_completed = true;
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
                        cpui_input.push_key(key);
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

        // Preedit changes have to force a frame too: clearing the composition
        // on a commit or disable leaves stale glyphs otherwise.
        let mut ime_dirty = false;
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
                    ime_dirty = true;
                }
                Ime::Commit { value, .. } => {
                    runtime.preedit.clear();
                    runtime.preedit_cursor = None;
                    ime_dirty = true;
                    if runtime.text_focus {
                        cpui_input.text.push_str(value);
                    }
                }
                Ime::Enabled { .. } => {}
                Ime::Disabled { .. } => {
                    runtime.preedit.clear();
                    runtime.preedit_cursor = None;
                    ime_dirty = true;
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

        // Taken only after the runtime and window resolved above, so an early
        // return cannot swallow a mark that a later frame should see.
        let external_dirty = dirty.take();
        let input_dirty = runtime.ctx.input.pressed
            || runtime.ctx.input.released
            || runtime.ctx.input.secondary
            || runtime.ctx.input.scroll != 0.0
            || runtime.ctx.input.scroll_x != 0.0
            || !runtime.ctx.input.keys.is_empty()
            || !runtime.ctx.input.text.is_empty()
            || !runtime.ctx.input.shortcuts.is_empty()
            || !runtime.ctx.input.preedit.is_empty()
            || runtime.pending_release
            || ime_dirty
            || paste_completed;
        let pointer_dirty = pointer_moved
            && (pointer_over
                || input.pointer_over_card
                || runtime.ctx.input.down
                || runtime.primary_down);
        let needs_frame = !config.idle_skip
            || CardFrameSignals {
                input_dirty,
                pointer_dirty,
                // Hover only changes when the pointer moves; scanning the hit
                // lists on every idle frame would cost more than it saves.
                hover_changed: pointer_moved && runtime.ctx.hover_changed(),
                forced: runtime.force_frame || layout.cards != runtime.cards,
                external_dirty,
                last_repaint: runtime.last_repaint,
                wake_due: runtime.last_wake.is_some_and(|wake| Instant::now() >= wake),
            }
            .needs_frame();
        if !needs_frame {
            // Nothing CPUI can see changed: keep the host-side state in sync
            // without running the UI closure or touching the card textures.
            // Keyboard and IME messages were already drained while the input
            // above was built; text, IME commits and completed pastes force a
            // frame themselves, so nothing has to be buffered here.
            input.pointer_over_card = pointer_over;
            input.text_focus = runtime.text_focus;
            input.modal = modal;
            if !pointer_over && !runtime.primary_down {
                restore_saved_cursor(commands, runtime, window_entity);
            }
            return;
        }

        let frame = CpuiCardFrame {
            backing: runtime.backing,
            window: Vec2::new(window.width(), window.height()),
        };
        let mut app = ScopedApp::new(&mut draw, frame);
        let output = runtime.ctx.frame(&mut runtime.target, &mut app);
        runtime.last_repaint = output.repaint;
        runtime.last_wake = output.wake;
        runtime.force_frame = false;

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
        } else {
            restore_saved_cursor(commands, runtime, window_entity);
        }

        input.pointer_over_card = pointer_over;
        input.text_focus = output.ime;
        input.modal = modal;

        update_card_images(runtime, &output, images, patch);
    }
}

/// Adds the lazy card surface to the app.
///
/// Add this plugin after `DefaultPlugins`: the texture patch pipeline is
/// registered when the plugin is built, and that needs the `RenderApp`.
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
        register_patch_pipeline(app);
        app.init_resource::<CpuiCardLayout>();
        app.init_resource::<CpuiCardInputState>();
        app.init_resource::<CpuiCardDirty>();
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
    /// The window size seen last frame, used to detect that a resize is still
    /// in progress.
    pending_window: Vec2,
    /// Consecutive frames `pending_window` has not changed while it differs
    /// from `window`.
    window_stable_frames: u8,
    scale: f32,
    camera: Option<Entity>,
    /// The UI camera's viewport origin in logical pixels, subtracted from the
    /// window-space card rectangles when placing the nodes.
    viewport_origin: Vec2,
    config: CpuiCardsConfig,
    cards: Vec<CpuiCardRect>,
    card_nodes: Vec<Entity>,
    card_images: Vec<Handle<Image>>,
    card_last: Vec<Vec<u32>>,
    /// Reusable BGRA buffer for one card's dirty rectangle.
    card_patch_data: Vec<u8>,
    last_pointer: Option<(f32, f32)>,
    preedit: String,
    preedit_cursor: Option<(usize, usize)>,
    pending_paste: Vec<ClipboardRead>,
    primary_down: bool,
    /// Whether the middle button was held last frame (for releases outside the cards).
    middle_down: bool,
    pending_release: bool,
    text_focus: bool,
    ime_owned: bool,
    cursor: Option<SystemCursorIcon>,
    cursor_saved: Option<Option<CursorIcon>>,
    /// Window-space cursor from the previous frame, for movement detection.
    last_cursor: Option<Vec2>,
    /// Draw the next frame even when no input or CPUI state asks for it.
    force_frame: bool,
    /// The previous CPUI frame asked to be drawn again.
    last_repaint: bool,
    /// A timed redraw requested by CPUI.
    last_wake: Option<Instant>,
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

/// The UI camera's viewport origin in logical window pixels.
///
/// Bevy lays UI nodes out relative to the camera viewport, while card
/// rectangles, the backing and pointer positions are window-space. Only the
/// node positions need this conversion; a missing camera or viewport means the
/// window origin.
fn viewport_origin(world: &mut World, camera: Option<Entity>, window_scale: f32) -> Vec2 {
    let camera = camera.or_else(|| {
        // Without an explicit target camera, Bevy UI uses the camera marked as
        // the default UI camera.
        let mut cameras = world.query_filtered::<Entity, With<IsDefaultUiCamera>>();
        cameras.iter(world).next()
    });
    let viewport = camera
        .and_then(|camera| world.get::<Camera>(camera))
        .and_then(|camera| camera.viewport.as_ref());
    match viewport {
        Some(viewport) => viewport.physical_position.as_vec2() / window_scale,
        None => Vec2::ZERO,
    }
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

/// Whether the pointer is over a card, optionally requiring a painted pixel.
///
/// Without `pixel_hit_test`, any card rectangle owns the pointer. With it, the
/// backing snapshot must also be opaque under the cursor, so a transparent card
/// lets the pointer through to the scene below.
fn pointer_over_cards(
    cards: &[CpuiCardRect],
    cursor: Option<Vec2>,
    backing: CpuiCardRect,
    scale: f32,
    snapshot: &cpui::Snapshot,
    pixel_hit_test: bool,
) -> bool {
    cursor.is_some_and(|point| {
        cards.iter().any(|card| card.contains(point))
            && (!pixel_hit_test
                || snapshot_has_alpha(snapshot, point - Vec2::new(backing.x, backing.y), scale))
    })
}

/// The `Pickable` a card node gets from configuration alone.
fn card_pickable(config: &CpuiCardsConfig, card: CpuiCardRect) -> Pickable {
    if config.pickable && card.pickable {
        Pickable::default()
    } else {
        Pickable::IGNORE
    }
}

/// Applies per-card picking, including the alpha test under the pointer.
///
/// A card under a transparent pointer pixel becomes `Pickable::IGNORE` so Bevy
/// picking reaches the scene behind it; otherwise the card keeps its configured
/// value. Components are only written when the value changes, since every write
/// marks the node changed.
fn update_card_pickables(
    world: &mut World,
    runtime: &CpuiCardsRuntime,
    config: &CpuiCardsConfig,
    cursor: Option<Vec2>,
) {
    let alpha = cursor.map(|point| {
        snapshot_alpha(
            runtime.target.snapshot(),
            point - Vec2::new(runtime.backing.x, runtime.backing.y),
            runtime.scale,
        )
    });
    for (index, node) in runtime.card_nodes.iter().enumerate() {
        let card = runtime.cards[index];
        let mut wanted = card_pickable(config, card);
        // The snapshot is the composited backing, so alpha 0 means no card
        // draws anything there; a painted pixel cannot be attributed to one
        // card, so every card under it keeps its configured value.
        if config.pixel_hit_test
            && alpha == Some(0)
            && cursor.is_some_and(|point| card.contains(point))
        {
            wanted = Pickable::IGNORE;
        }
        if let Some(mut pickable) = world.get_mut::<Pickable>(*node)
            && *pickable != wanted
        {
            *pickable = wanted;
        }
    }
}

fn card_pixels(card: CpuiCardRect, backing: CpuiCardRect, scale: f32) -> (u32, u32, u32, u32) {
    let x = ((card.x - backing.x) * scale).round().max(0.0) as u32;
    let y = ((card.y - backing.y) * scale).round().max(0.0) as u32;
    let w = (card.w * scale).round().max(1.0) as u32;
    let h = (card.h * scale).round().max(1.0) as u32;
    (x, y, w, h)
}

/// Whether two rectangles differ by more than the card layout tolerance.
fn rect_differs(a: CpuiCardRect, b: CpuiCardRect) -> bool {
    (a.x - b.x).abs() > 0.01
        || (a.y - b.y).abs() > 0.01
        || (a.w - b.w).abs() > 0.01
        || (a.h - b.h).abs() > 0.01
}

/// Cards that need a fresh texture because their pixel size changed. Cards
/// past the end of the previous list are new and need one as well.
fn cards_with_new_pixels(
    old_cards: &[CpuiCardRect],
    cards: &[CpuiCardRect],
    backing: CpuiCardRect,
    scale: f32,
) -> Vec<bool> {
    cards
        .iter()
        .enumerate()
        .map(|(index, card)| match old_cards.get(index) {
            Some(old) => {
                let (_, _, old_w, old_h) = card_pixels(*old, backing, scale);
                let (_, _, w, h) = card_pixels(*card, backing, scale);
                (old_w, old_h) != (w, h)
            }
            None => true,
        })
        .collect()
}

/// Cards whose pixel crop moved or resized, including newly added ones. Their
/// pixel mirrors are cleared so the next frame refills the whole texture.
///
/// The crop is what the texture mirrors, so a logical rectangle that only
/// jitters below one pixel keeps its mirror valid.
fn cards_repositioned(
    old_cards: &[CpuiCardRect],
    cards: &[CpuiCardRect],
    backing: CpuiCardRect,
    scale: f32,
) -> Vec<bool> {
    cards
        .iter()
        .enumerate()
        .map(|(index, card)| match old_cards.get(index) {
            Some(old) => card_pixels(*old, backing, scale) != card_pixels(*card, backing, scale),
            None => true,
        })
        .collect()
}

/// Cards hidden because the topmost window-sized card already contains their
/// pixels.
///
/// Every other card is hidden, including cards placed after the covering card:
/// the covering card's texture includes their pixels too.
fn hidden_cards(cards: &[CpuiCardRect], window: Vec2) -> Vec<bool> {
    let covering = covering_card(cards, window);
    cards
        .iter()
        .enumerate()
        .map(|(index, _)| covering.is_some_and(|covering| covering != index))
        .collect()
}

/// Whether every card that needs a mirror has one.
///
/// Cards hidden by a window-sized card are never updated, so their mirrors
/// stay empty and must not keep the unchanged-frame gate open.
fn mirrors_ready(card_last: &[Vec<u32>], covering: Option<usize>) -> bool {
    card_last.iter().enumerate().all(|(index, pixels)| {
        covering.is_some_and(|covering| covering != index) || !pixels.is_empty()
    })
}

/// Whether a card's previous pixel mirror still describes its texture.
///
/// A hidden card is not updated while a window-sized card covers it, so its
/// mirror is dropped; when it becomes visible again the empty mirror forces a
/// full refill even on a frame CPUI reports as unchanged.
fn keep_card_mirror(repositioned: bool, new_pixels: bool, hidden: bool) -> bool {
    !(repositioned || new_pixels || hidden)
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

/// Rewrites a whole card texture from the snapshot.
///
/// Reuses the card's mirror and the image's buffer instead of allocating a crop
/// and a BGRA copy, and fills both in one pass over the card.
fn write_card_full(
    mirror: &mut Vec<u32>,
    image: &mut Image,
    snapshot: &cpui::Snapshot,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) {
    let len = width as usize * height as usize;
    mirror.clear();
    mirror.resize(len, 0);
    let data = image.data.get_or_insert_with(Vec::new);
    data.clear();
    data.resize(len * 4, 0);
    write_card_rect(
        data,
        mirror,
        snapshot,
        x,
        y,
        width,
        (0, 0, width.saturating_sub(1), height.saturating_sub(1)),
    );
}

/// Materializes one card crop, padding pixels outside the snapshot with zeros.
///
/// Only the tests need the materialized crop; the runtime compares and
/// converts in place.
#[cfg(test)]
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

#[allow(clippy::too_many_arguments)]
fn spawn_card_node(
    world: &mut World,
    card: CpuiCardRect,
    image: &Handle<Image>,
    index: usize,
    config: &CpuiCardsConfig,
    camera: Option<Entity>,
    origin: Vec2,
    hidden: bool,
) -> Entity {
    let mut entity = world.spawn((
        ImageNode::new(image.clone()).with_mode(NodeImageMode::Stretch),
        Node {
            position_type: PositionType::Absolute,
            left: px(card.x - origin.x),
            top: px(card.y - origin.y),
            width: px(card.w),
            height: px(card.h),
            ..default()
        },
        GlobalZIndex(config.z_index + index as i32),
    ));
    entity.insert(card_pickable(config, card));
    if let Some(camera) = camera {
        entity.insert(UiTargetCamera(camera));
    }
    if hidden {
        entity.insert(Visibility::Hidden);
    }
    entity.id()
}

/// Points an existing card node at a new rectangle, image and camera without
/// replacing the entity, so its UI node keeps its identity.
#[allow(clippy::too_many_arguments)]
fn update_card_node(
    world: &mut World,
    entity: Entity,
    card: CpuiCardRect,
    image: &Handle<Image>,
    z_index: i32,
    camera: Option<Entity>,
    origin: Vec2,
    pickable: Pickable,
    hidden: bool,
) {
    if let Some(mut node) = world.get_mut::<Node>(entity) {
        node.position_type = PositionType::Absolute;
        node.left = px(card.x - origin.x);
        node.top = px(card.y - origin.y);
        node.width = px(card.w);
        node.height = px(card.h);
    }
    if let Some(mut image_node) = world.get_mut::<ImageNode>(entity) {
        image_node.image = image.clone();
    }
    let Ok(mut entity) = world.get_entity_mut(entity) else {
        return;
    };
    // Only write components whose value changed: a write marks the entity
    // changed even when the value is the same, and animated layouts call this
    // every frame.
    if entity.get::<GlobalZIndex>().map(|z| z.0) != Some(z_index) {
        entity.insert(GlobalZIndex(z_index));
    }
    if entity.get::<Pickable>() != Some(&pickable) {
        entity.insert(pickable);
    }
    if entity.get::<UiTargetCamera>().map(|camera| camera.0) != camera {
        match camera {
            Some(camera) => entity.insert(UiTargetCamera(camera)),
            None => entity.remove::<UiTargetCamera>(),
        };
    }
    let visibility = if hidden {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    };
    if entity.get::<Visibility>() != Some(&visibility) {
        entity.insert(visibility);
    }
}

#[allow(clippy::too_many_arguments)]
fn create_runtime(
    world: &mut World,
    cards: Vec<CpuiCardRect>,
    window_entity: Entity,
    window: Vec2,
    scale: f32,
    camera: Option<Entity>,
    viewport_origin: Vec2,
    config: &CpuiCardsConfig,
) -> Option<CpuiCardsRuntime> {
    let backing = backing_for(&cards, window, config);
    let target = match create_target(backing.w, backing.h, scale, &config.fonts) {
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

    let hidden = hidden_cards(&cards, window);
    let mut card_nodes = Vec::new();
    for (index, (card, image)) in cards.iter().zip(card_images.iter()).enumerate() {
        card_nodes.push(spawn_card_node(
            world,
            *card,
            image,
            index,
            config,
            camera,
            viewport_origin,
            hidden[index],
        ));
    }

    Some(CpuiCardsRuntime {
        ctx,
        target,
        backing,
        window_entity,
        window,
        pending_window: window,
        window_stable_frames: 0,
        scale,
        camera,
        viewport_origin,
        config: config.clone(),
        card_last: cards.iter().map(|_| Vec::new()).collect(),
        card_patch_data: Vec::new(),
        cards,
        card_nodes,
        card_images,
        last_pointer: None,
        preedit: String::new(),
        preedit_cursor: None,
        pending_paste: Vec::new(),
        primary_down: false,
        middle_down: false,
        pending_release: false,
        text_focus: false,
        ime_owned: false,
        cursor: None,
        cursor_saved: None,
        last_cursor: None,
        force_frame: true,
        last_repaint: false,
        last_wake: None,
    })
}

/// The transparent backing the cards are drawn into, with `fonts`.
///
/// A custom set can only be chosen when a target is created, so it belongs to
/// the creation config. A set that cannot be loaded falls back to the
/// platform's instead of dropping the surface.
fn create_target(
    width: f32,
    height: f32,
    scale: f32,
    fonts: &cpui::FontSet,
) -> Result<cpui::Offscreen, cpui::Error> {
    if *fonts == cpui::FontSet::default() {
        return cpui::Offscreen::new_transparent(width, height, scale);
    }
    match cpui::Offscreen::with_fonts(width, height, scale, fonts) {
        Ok(target) => Ok(target.transparent(true)),
        Err(error) => {
            warn!("cpui: failed to load the card fonts: {error}");
            cpui::Offscreen::new_transparent(width, height, scale)
        }
    }
}

/// Applies a new card list to the existing runtime.
///
/// The backing rectangle is unchanged, so the offscreen and the CPUI context
/// are reused; focus, scroll positions and open popups survive the relayout.
fn relayout_cards(
    world: &mut World,
    runtime: &mut CpuiCardsRuntime,
    cards: Vec<CpuiCardRect>,
    config: &CpuiCardsConfig,
    camera: Option<Entity>,
    viewport_origin: Vec2,
) {
    let backing = runtime.backing;
    let scale = runtime.scale;
    let old_cards = std::mem::take(&mut runtime.cards);
    let old_nodes = std::mem::take(&mut runtime.card_nodes);
    let old_images = std::mem::take(&mut runtime.card_images);
    let mut old_last = std::mem::take(&mut runtime.card_last);

    let new_pixels = cards_with_new_pixels(&old_cards, &cards, backing, scale);
    let repositioned = cards_repositioned(&old_cards, &cards, backing, scale);
    let hidden = hidden_cards(&cards, runtime.window);

    // Reuse textures whose pixel size did not change and drop the rest.
    let mut card_images = Vec::with_capacity(cards.len());
    {
        let mut images = world.resource_mut::<Assets<Image>>();
        for (index, card) in cards.iter().enumerate() {
            let image = match old_images.get(index) {
                Some(image) if !new_pixels[index] => image.clone(),
                _ => {
                    let (_, _, w, h) = card_pixels(*card, backing, scale);
                    images.add(empty_image(w, h))
                }
            };
            card_images.push(image);
        }
        for (index, image) in old_images.iter().enumerate() {
            if index >= cards.len() || new_pixels[index] {
                images.remove(image);
            }
        }
    }

    let mut card_nodes = Vec::with_capacity(cards.len());
    for (index, card) in cards.iter().enumerate() {
        let reused = old_nodes
            .get(index)
            .copied()
            .filter(|entity| world.get_entity(*entity).is_ok());
        let node = match reused {
            Some(node) => {
                update_card_node(
                    world,
                    node,
                    *card,
                    &card_images[index],
                    config.z_index + index as i32,
                    camera,
                    viewport_origin,
                    card_pickable(config, *card),
                    hidden[index],
                );
                node
            }
            None => spawn_card_node(
                world,
                *card,
                &card_images[index],
                index,
                config,
                camera,
                viewport_origin,
                hidden[index],
            ),
        };
        card_nodes.push(node);
    }
    for node in old_nodes.iter().skip(cards.len()) {
        if world.get_entity(*node).is_ok() {
            world.despawn(*node);
        }
    }

    // A repositioned, resized or hidden card may overlap stale offscreen pixels;
    // mirror the whole texture on the next frame instead of diffing against the
    // old crop. Dropping a hidden card's mirror also makes unhiding it refill.
    let mut card_last = Vec::with_capacity(cards.len());
    for index in 0..cards.len() {
        let last = if keep_card_mirror(repositioned[index], new_pixels[index], hidden[index]) {
            old_last
                .get_mut(index)
                .map(std::mem::take)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        card_last.push(last);
    }

    runtime.cards = cards;
    runtime.card_nodes = card_nodes;
    runtime.card_images = card_images;
    runtime.card_last = card_last;
    runtime.viewport_origin = viewport_origin;
    // The offscreen still holds the previous layout: draw even when idle.
    runtime.force_frame = true;
}

fn teardown(world: &mut World, reset_input: bool) {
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
    // Pending patches target textures that no longer exist; dropping them avoids
    // a render-world retry that can never succeed.
    if let Some(mut patch) = world.get_resource_mut::<CpuiPatch>() {
        patch.cards.clear();
    }
    if reset_input {
        reset_card_input(world);
    }
}

/// Clears pointer ownership left behind by a card surface that is gone.
fn reset_card_input(world: &mut World) {
    if let Some(mut input) = world.get_resource_mut::<CpuiCardInputState>() {
        *input = CpuiCardInputState::default();
    }
}

fn creation_config_changed(runtime: &CpuiCardsRuntime, config: &CpuiCardsConfig) -> bool {
    runtime.config.margin != config.margin
        || runtime.config.dense_threshold != config.dense_threshold
        || runtime.config.theme != config.theme
        || runtime.config.z_index != config.z_index
        || runtime.config.pickable != config.pickable
        || runtime.config.fonts != config.fonts
}

/// Frames a resized window must keep its size before the card surface is
/// rebuilt for it.
const WINDOW_SETTLE_FRAMES: u8 = 1;

/// Creates, relayouts and tears down the lazy card runtime.
fn sync_cards(world: &mut World) {
    let cards = world.resource::<CpuiCardLayout>().cards.clone();
    let Some((window_entity, width, height, window_scale)) = window_info(world) else {
        teardown(world, true);
        return;
    };
    if cards.is_empty() {
        teardown(world, true);
        return;
    }
    let config = world.resource::<CpuiCardsConfig>().clone();
    let scale = config.scale_override.unwrap_or(window_scale);
    let window = Vec2::new(width, height);
    let camera = world
        .get_resource::<CpuiCardTarget>()
        .and_then(|target| target.camera);
    let origin = viewport_origin(world, camera, window_scale);
    let cursor = world
        .get::<Window>(window_entity)
        .and_then(|window| window.cursor_position());

    let Some(mut runtime) = world.remove_non_send::<CpuiCardsRuntime>() else {
        if let Some(runtime) = create_runtime(
            world,
            cards,
            window_entity,
            window,
            scale,
            camera,
            origin,
            &config,
        ) {
            update_card_pickables(world, &runtime, &config, cursor);
            world.insert_non_send(runtime);
        } else {
            reset_card_input(world);
        }
        return;
    };

    // Only a window, scale or backing change needs a new context: the
    // offscreen owns a font system and cannot be resized. Layout changes
    // within the same backing just move the existing card nodes.
    //
    // Dragging a window edge changes its size every frame, and rebuilding the
    // context, font system and textures each frame costs far more than showing
    // the previous backing for a moment. Wait until the size stops changing,
    // then rebuild once.
    let window_changed = (runtime.window - window).abs().max_element() > 0.01;
    if window_changed {
        if (runtime.pending_window - window).abs().max_element() > 0.01 {
            runtime.pending_window = window;
            runtime.window_stable_frames = 0;
        } else {
            runtime.window_stable_frames = runtime.window_stable_frames.saturating_add(1);
        }
    } else {
        runtime.pending_window = window;
        runtime.window_stable_frames = 0;
    }
    let window_settled = !window_changed || runtime.window_stable_frames >= WINDOW_SETTLE_FRAMES;

    let rebuild = runtime.window_entity != window_entity
        || (window_changed && window_settled)
        || (runtime.scale - scale).abs() > 1e-4
        || creation_config_changed(&runtime, &config)
        || (rect_differs(backing_for(&cards, window, &config), runtime.backing) && window_settled);
    if rebuild {
        // The runtime is recreated below, so keep the input ownership for the
        // new surface instead of clearing it for a frame.
        world.insert_non_send(runtime);
        teardown(world, false);
        if let Some(runtime) = create_runtime(
            world,
            cards,
            window_entity,
            window,
            scale,
            camera,
            origin,
            &config,
        ) {
            update_card_pickables(world, &runtime, &config, cursor);
            world.insert_non_send(runtime);
        } else {
            reset_card_input(world);
        }
        return;
    }

    let moved = (runtime.viewport_origin - origin).abs().max_element() > 0.01;
    if runtime.cards != cards || moved {
        relayout_cards(world, &mut runtime, cards, &config, camera, origin);
    } else if runtime.camera != camera {
        for node in &runtime.card_nodes {
            if world.get_entity(*node).is_err() {
                continue;
            }
            let mut entity = world.entity_mut(*node);
            if let Some(camera) = camera {
                entity.insert(UiTargetCamera(camera));
            } else {
                entity.remove::<UiTargetCamera>();
            }
        }
    }
    runtime.camera = camera;
    update_card_pickables(world, &runtime, &config, cursor);
    world.insert_non_send(runtime);
}

/// Builds the patch that writes one card rectangle into the card's own texture.
///
/// `rect` is card-local: the target image is trimmed to the card, so the card's
/// position inside the backing must not leak into the patch origin.
fn card_patch_item(image: Handle<Image>, rect: (u32, u32, u32, u32), data: &[u8]) -> CpuiPatchItem {
    let (x0, y0, x1, y1) = rect;
    CpuiPatchItem {
        image,
        origin: UVec2::new(x0, y0),
        size: UVec2::new(x1 - x0 + 1, y1 - y0 + 1),
        data: Arc::from(data),
    }
}

/// The pixels of one card row in `snapshot`, or an empty slice when the row is
/// outside it. `copy_snapshot_pixels` pads those pixels with zeros.
fn card_row(snapshot: &cpui::Snapshot, x: usize, y: usize, width: usize) -> &[u32] {
    let snapshot_width = snapshot.width as usize;
    if y >= snapshot.height as usize || x >= snapshot_width {
        return &[];
    }
    let len = width.min(snapshot_width - x);
    &snapshot.pixels[y * snapshot_width + x..][..len]
}

/// First and last differing column in one row.
///
/// The part of `mirror` past `source` is compared against zero, which is how
/// pixels outside the snapshot are padded.
fn row_difference(mirror: &[u32], source: &[u32]) -> Option<(usize, usize)> {
    let common = source.len().min(mirror.len());
    let tail_changed = mirror[common..].iter().any(|&pixel| pixel != 0);
    if &mirror[..common] == source && !tail_changed {
        return None;
    }
    let mut first = None;
    let mut last = 0;
    for (index, (&mirror, &source)) in mirror[..common].iter().zip(source).enumerate() {
        if mirror != source {
            first.get_or_insert(index);
            last = index;
        }
    }
    for (index, &pixel) in mirror[common..].iter().enumerate() {
        if pixel != 0 {
            let index = common + index;
            first.get_or_insert(index);
            last = index;
        }
    }
    first.map(|first| (first, last))
}

/// Bounding box of the pixels that differ between a card crop of `snapshot`
/// and its mirror, in card-local pixels.
///
/// This is `dirty_bounds(&copy_snapshot_pixels(...), mirror, width)` without
/// materializing the crop: a full-window card would otherwise copy several
/// megabytes on every damaged frame just to compare them.
fn card_dirty_bounds(
    snapshot: &cpui::Snapshot,
    mirror: &[u32],
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Option<(u32, u32, u32, u32)> {
    let width = width as usize;
    let height = height as usize;
    if width == 0 || height == 0 || mirror.len() != width * height {
        return None;
    }
    let (mut top, mut bottom, mut left, mut right) = (None, 0, width, 0);
    for row in 0..height {
        let mirror_row = &mirror[row * width..(row + 1) * width];
        let source = card_row(snapshot, x as usize, y as usize + row, width);
        let Some((first, last)) = row_difference(mirror_row, source) else {
            continue;
        };
        top.get_or_insert(row);
        bottom = row;
        left = left.min(first);
        right = right.max(last);
    }
    top.map(|y0| (left as u32, y0 as u32, right as u32, bottom as u32))
}

/// Converts a card-local dirty rectangle from `snapshot` into tightly packed
/// BGRA and updates the mirror rows in the same pass.
fn write_card_rect(
    data: &mut [u8],
    mirror: &mut [u32],
    snapshot: &cpui::Snapshot,
    x: u32,
    y: u32,
    width: u32,
    rect: (u32, u32, u32, u32),
) {
    let (x0, y0, x1, y1) = rect;
    let width = width as usize;
    let patch_width = (x1 - x0 + 1) as usize;
    for row in y0..=y1 {
        let source = card_row(
            snapshot,
            x as usize + x0 as usize,
            y as usize + row as usize,
            patch_width,
        );
        let start = row as usize * width + x0 as usize;
        let mirror_row = &mut mirror[start..start + patch_width];
        mirror_row[..source.len()].copy_from_slice(source);
        mirror_row[source.len()..].fill(0);

        let start = (row - y0) as usize * patch_width * 4;
        let out = &mut data[start..start + patch_width * 4];
        for (chunk, &pixel) in out.as_chunks_mut::<4>().0.iter_mut().zip(mirror_row.iter()) {
            chunk.copy_from_slice(&straight_bgra_pixel(pixel));
        }
    }
}

fn update_card_images(
    runtime: &mut CpuiCardsRuntime,
    output: &cpui::FrameOutput,
    images: &mut Assets<Image>,
    patch: &mut ResMut<CpuiPatch>,
) {
    // Cards other than the covering card are hidden: that card's texture already contains their
    // pixels, so only it needs an update, and their mirrors stay empty.
    let covering = covering_card(&runtime.cards, runtime.window);
    // CPUI reports no damaged area when the frame is unchanged. On the first
    // frame the per-card mirrors are still empty, so they are filled even then;
    // hidden cards never fill theirs and must not keep this gate open.
    if output.damaged <= 0.0 && mirrors_ready(&runtime.card_last, covering) {
        return;
    }
    let snapshot = runtime.target.snapshot();
    // CPUI already knows which paint rectangles changed. When they cover most
    // of the backing, every card's diff can only end in the full-update path,
    // so skip the per-card scan (the panel path makes the same trade).
    let full_backing = damage_covers_most(output.damaged, runtime.backing.w * runtime.backing.h);
    let mut items = Vec::new();
    let mut full_upload = false;
    // Use the rectangles this frame was rendered with; a layout change is
    // picked up by `sync_cards` on the next frame.
    for i in 0..runtime.cards.len() {
        if covering.is_some_and(|covering| covering != i) {
            continue;
        }
        let (x, y, w, h) = card_pixels(runtime.cards[i], runtime.backing, runtime.scale);
        let len = w as usize * h as usize;
        // The CPU mirror and the diff base must both describe this card size;
        // otherwise the next patch would write at the wrong stride.
        let mirrored = runtime.card_last[i].len() == len
            && images
                .get(&runtime.card_images[i])
                .and_then(|image| image.data.as_ref())
                .is_some_and(|data| data.len() == len * 4);
        if !mirrored {
            if let Some(mut image) = images.get_mut(&runtime.card_images[i]) {
                write_card_full(&mut runtime.card_last[i], &mut image, snapshot, x, y, w, h);
                full_upload = true;
            }
            continue;
        }
        // Compare the snapshot directly instead of materializing the whole card:
        // a full-window card would copy several megabytes every damaged frame.
        let rect = if full_backing {
            Some((0, 0, w.saturating_sub(1), h.saturating_sub(1)))
        } else {
            card_dirty_bounds(snapshot, &runtime.card_last[i], x, y, w, h)
        };
        let Some(rect) = rect else {
            continue;
        };
        let bbox_area = u64::from(rect.2 - rect.0 + 1) * u64::from(rect.3 - rect.1 + 1);
        // A patch costs more per pixel than a full rewrite, so a large change is cheaper as a
        // whole-image update.
        if bbox_area * 100 >= len as u64 * FULL_UPDATE_PERCENT {
            if let Some(mut image) = images.get_mut(&runtime.card_images[i]) {
                write_card_full(&mut runtime.card_last[i], &mut image, snapshot, x, y, w, h);
                full_upload = true;
            }
            continue;
        }

        let (x0, y0, x1, y1) = rect;
        let width = (x1 - x0 + 1) as usize;
        let height = (y1 - y0 + 1) as usize;
        // The patch buffer is tightly packed; `write_texture` accepts unaligned rows.
        runtime.card_patch_data.clear();
        runtime.card_patch_data.resize(width * height * 4, 0);
        write_card_rect(
            &mut runtime.card_patch_data,
            &mut runtime.card_last[i],
            snapshot,
            x,
            y,
            w,
            rect,
        );

        // Keep the CPU-side mirror current without marking the asset modified;
        // a full asset update would re-upload the whole card.
        if let Some(image) = images.get_mut_untracked(&runtime.card_images[i])
            && let Some(mirror) = image.data.as_mut()
        {
            let mirror_stride = w as usize * 4;
            let patch_stride = width * 4;
            for (row, y) in (y0..=y1).enumerate() {
                let start = y as usize * mirror_stride + x0 as usize * 4;
                mirror[start..start + patch_stride].copy_from_slice(
                    &runtime.card_patch_data[row * patch_stride..(row + 1) * patch_stride],
                );
            }
        }

        items.push(card_patch_item(
            runtime.card_images[i].clone(),
            rect,
            &runtime.card_patch_data,
        ));
    }

    if full_upload && !patch.cards.items.is_empty() {
        // A full asset update replaces the whole texture; drop a batch the render
        // world has not applied yet so stale pixels cannot land on top of it.
        patch.cards.clear();
    }
    if !items.is_empty() {
        patch.cards.send(items);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CardFrameSignals, CpuiCardContext, CpuiCardDirty, CpuiCardInputState, CpuiCardLayout,
        CpuiCardRect, CpuiCardsRuntime, backing_for, card_dirty_bounds, card_patch_item,
        card_pixels, cards_repositioned, cards_with_new_pixels, copy_snapshot_pixels,
        covering_card, empty_image, hidden_cards, keep_card_mirror, mirrors_ready,
        pointer_over_cards, rect_differs, sync_cards, teardown, union, write_card_full,
        write_card_rect,
    };
    use crate::cards::CpuiCardsConfig;
    use crate::render::{CpuiPatch, dirty_bounds, straight_bgra, write_pixel_rect};
    use bevy::asset::{Assets, Handle};
    use bevy::camera::{Camera, Viewport};
    use bevy::ecs::entity::Entity;
    use bevy::ecs::message::Messages;
    use bevy::ecs::query::With;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::ecs::world::World;
    use bevy::image::Image;
    use bevy::input::ButtonInput;
    use bevy::input::keyboard::{KeyCode, KeyboardInput};
    use bevy::input::mouse::{AccumulatedMouseScroll, MouseButton};
    use bevy::math::{UVec2, Vec2};
    use bevy::picking::Pickable;
    use bevy::prelude::default;
    use bevy::ui::{IsDefaultUiCamera, Node, Val};
    use bevy::window::{Ime, PrimaryWindow, Window};
    use cpui::Snapshot;

    fn card(x: f32, y: f32, w: f32, h: f32) -> CpuiCardRect {
        CpuiCardRect::new(x, y, w, h)
    }

    /// Draws an opaque button so the backing snapshot has painted pixels.
    struct PaintedCard;

    impl cpui::App for PaintedCard {
        fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
            ui.button("Hello");
        }
    }

    /// A world with the card resources and a synced runtime for `cards`.
    fn card_surface(cards: Vec<CpuiCardRect>, config: CpuiCardsConfig) -> World {
        card_surface_in(cards, config, Window::default())
    }

    fn card_surface_in(cards: Vec<CpuiCardRect>, config: CpuiCardsConfig, window: Window) -> World {
        let mut world = World::new();
        world.insert_resource(Assets::<Image>::default());
        world.insert_resource(CpuiCardLayout { cards });
        world.insert_resource(config);
        world.insert_resource(CpuiCardInputState::default());
        world.insert_resource(CpuiCardDirty::default());
        world.insert_resource(CpuiPatch::default());
        world.spawn((window, PrimaryWindow));
        sync_cards(&mut world);
        world
    }

    /// The window-space point of a painted or transparent pixel inside card 0.
    fn card_snapshot_point(world: &World, painted: bool) -> Vec2 {
        let runtime = world.non_send::<CpuiCardsRuntime>();
        let snapshot = runtime.target.snapshot();
        let (x0, y0, w, h) = card_pixels(runtime.cards[0], runtime.backing, runtime.scale);
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let alpha = snapshot.pixels[(y * snapshot.width + x) as usize] >> 24;
                if (alpha > 0) == painted {
                    return Vec2::new(
                        runtime.backing.x + (x as f32 + 0.5) / runtime.scale,
                        runtime.backing.y + (y as f32 + 0.5) / runtime.scale,
                    );
                }
            }
        }
        panic!(
            "the card has no {} pixel",
            if painted { "painted" } else { "transparent" }
        );
    }

    fn card_node_pickable(world: &World, index: usize) -> Pickable {
        let runtime = world.non_send::<CpuiCardsRuntime>();
        *world
            .get::<Pickable>(runtime.card_nodes[index])
            .expect("the card node is pickable")
    }

    fn card_node_position(world: &World, index: usize) -> (Val, Val) {
        let runtime = world.non_send::<CpuiCardsRuntime>();
        let node = world
            .get::<Node>(runtime.card_nodes[index])
            .expect("the card node exists");
        (node.left, node.top)
    }

    #[test]
    fn card_dirty_bounds_matches_the_materialized_diff() {
        let snapshot = Snapshot {
            width: 5,
            height: 4,
            pixels: (0..20).map(|i| 0x1000_0000 | i).collect(),
        };
        let check = |x, y, w, h| {
            let pixels = copy_snapshot_pixels(&snapshot, x, y, w, h);
            assert_eq!(card_dirty_bounds(&snapshot, &pixels, x, y, w, h), None);

            let mut changed = pixels.clone();
            let at = (h as usize / 2) * w as usize + (w as usize / 2);
            changed[at] = !changed[at];
            assert_eq!(
                card_dirty_bounds(&snapshot, &changed, x, y, w, h),
                dirty_bounds(&changed, &pixels, w),
                "crop ({x}, {y}, {w}, {h})"
            );
        };
        check(0, 0, 5, 4);
        check(2, 1, 3, 2);
        // Runs past the snapshot's right and bottom edges.
        check(4, 0, 4, 3);
        check(4, 3, 4, 3);
        // Entirely outside the snapshot: every padded pixel is zero.
        check(9, 9, 2, 2);
    }

    #[test]
    fn hidden_cards_do_not_keep_the_damage_gate_open() {
        let mirrors = [Vec::new(), vec![1], Vec::new()];
        // The middle card covers the window and is the only one with a mirror.
        assert!(mirrors_ready(&mirrors, Some(1)));
        assert!(!mirrors_ready(&mirrors, None));
    }

    #[test]
    fn a_card_patch_matches_the_materialized_rectangle() {
        let snapshot = Snapshot {
            width: 6,
            height: 5,
            pixels: (0..30).map(|i| 0x8000_0000 | (i * 7)).collect(),
        };
        let (x, y, w, h) = (1, 1, 4, 3);
        let rect = (1, 1, 3, 2);
        let pixels = copy_snapshot_pixels(&snapshot, x, y, w, h);

        // Start from a mirror that has stale pixels inside the dirty rectangle.
        let mut mirror = pixels.clone();
        for row in rect.1..=rect.3 {
            for col in rect.0..=rect.2 {
                mirror[row as usize * w as usize + col as usize] = 0xdead_beef;
            }
        }
        let mut data = vec![0u8; 3 * 2 * 4];
        write_card_rect(&mut data, &mut mirror, &snapshot, x, y, w, rect);

        let mut expected = vec![0u8; 3 * 2 * 4];
        write_pixel_rect(&mut expected, 3 * 4, 0, 0, &pixels, w as usize, rect);
        assert_eq!(data, expected);
        assert_eq!(mirror, pixels);
    }

    #[test]
    fn a_card_patch_pads_pixels_past_the_snapshot() {
        let snapshot = Snapshot {
            width: 6,
            height: 5,
            pixels: (0..30).map(|i| 0x8000_0000 | (i * 7)).collect(),
        };
        let (x, y, w, h) = (4, 3, 3, 3);
        let rect = (1, 0, 2, 2);
        let pixels = copy_snapshot_pixels(&snapshot, x, y, w, h);

        let mut mirror = pixels.clone();
        for row in rect.1..=rect.3 {
            for col in rect.0..=rect.2 {
                mirror[row as usize * w as usize + col as usize] = 0xdead_beef;
            }
        }
        let mut data = vec![0u8; 2 * 3 * 4];
        write_card_rect(&mut data, &mut mirror, &snapshot, x, y, w, rect);

        let mut expected = vec![0u8; 2 * 3 * 4];
        write_pixel_rect(&mut expected, 2 * 4, 0, 0, &pixels, w as usize, rect);
        assert_eq!(data, expected);
        assert_eq!(mirror, pixels);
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
    fn card_patches_use_card_texture_coordinates() {
        let backing = card(0.0, 0.0, 500.0, 500.0);
        // The card sits 40 logical pixels into the backing.
        let (x, y, ..) = card_pixels(card(40.0, 40.0, 100.0, 100.0), backing, 1.0);
        assert_eq!((x, y), (40, 40));

        let item = card_patch_item(Handle::<Image>::default(), (3, 5, 9, 11), &[0; 7 * 7 * 4]);
        // The patch targets the card's own texture, so the backing offset must not be added.
        assert_eq!(item.origin, UVec2::new(3, 5));
        assert_eq!(item.size, UVec2::new(7, 7));
    }

    #[test]
    fn the_last_window_sized_card_is_the_visible_one() {
        let cards = [card(0.0, 0.0, 100.0, 100.0), card(0.0, 0.0, 1000.0, 1000.0)];
        assert_eq!(covering_card(&cards, Vec2::new(1000.0, 1000.0)), Some(1));
        assert_eq!(covering_card(&cards[..1], Vec2::new(1000.0, 1000.0)), None);
    }

    #[test]
    fn two_covering_cards_show_only_the_topmost() {
        let cards = [
            card(0.0, 0.0, 1000.0, 1000.0),
            card(5.0, 5.0, 10.0, 10.0),
            card(0.0, 0.0, 1000.0, 1000.0),
        ];
        assert_eq!(
            hidden_cards(&cards, Vec2::new(1000.0, 1000.0)),
            vec![true, true, false]
        );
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

    #[test]
    fn tiny_backing_changes_keep_the_runtime() {
        let backing = card(10.0, 10.0, 100.0, 100.0);
        assert!(!rect_differs(backing, card(10.005, 10.0, 100.0, 100.0)));
        assert!(!rect_differs(backing, card(10.0, 10.0, 100.0, 99.995)));
        assert!(rect_differs(backing, card(10.02, 10.0, 100.0, 100.0)));
        assert!(rect_differs(backing, card(10.0, 10.0, 100.0, 100.02)));
    }

    #[test]
    fn only_cards_that_resize_need_a_new_texture() {
        let backing = card(0.0, 0.0, 500.0, 500.0);
        let old = [
            card(10.0, 10.0, 100.0, 50.0),
            card(200.0, 200.0, 80.0, 80.0),
        ];
        let new = [
            // Moved but same size: the texture is reused.
            card(20.0, 10.0, 100.0, 50.0),
            // Resized.
            card(200.0, 200.0, 90.0, 80.0),
            // Added.
            card(300.0, 300.0, 10.0, 10.0),
        ];
        assert_eq!(
            cards_with_new_pixels(&old, &new, backing, 1.0),
            vec![false, true, true]
        );
    }

    #[test]
    fn repositioned_cards_refill_their_mirrors() {
        let backing = card(0.0, 0.0, 500.0, 500.0);
        let old = [
            card(10.0, 10.0, 100.0, 50.0),
            card(200.0, 200.0, 80.0, 80.0),
        ];
        let new = [
            card(10.0, 10.0, 100.0, 50.0),
            card(200.0, 210.0, 80.0, 80.0),
            card(300.0, 300.0, 10.0, 10.0),
        ];
        assert_eq!(
            cards_repositioned(&old, &new, backing, 1.0),
            vec![false, true, true]
        );
        assert_eq!(
            cards_repositioned(&old, &old[..1], backing, 1.0),
            vec![false]
        );
    }

    #[test]
    fn subpixel_moves_keep_their_mirrors() {
        let backing = card(0.0, 0.0, 500.0, 500.0);
        let old = [card(10.0, 10.0, 100.0, 50.0)];
        // The crop still rounds to the same pixels.
        let jittered = [card(10.004, 10.0, 100.0, 50.0)];
        assert_eq!(
            cards_repositioned(&old, &jittered, backing, 1.0),
            vec![false]
        );
        // The crop rounds to the next pixel.
        let shifted = [card(10.6, 10.0, 100.0, 50.0)];
        assert_eq!(cards_repositioned(&old, &shifted, backing, 1.0), vec![true]);
    }

    #[test]
    fn only_the_covering_card_is_shown() {
        let cards = [
            card(0.0, 0.0, 100.0, 100.0),
            card(10.0, 10.0, 20.0, 20.0),
            card(0.0, 0.0, 1000.0, 1000.0),
            card(5.0, 5.0, 10.0, 10.0),
        ];
        // Index 3 is above the covering card, but the covering card's texture
        // already contains its pixels, so it is hidden as well.
        assert_eq!(
            hidden_cards(&cards, Vec2::new(1000.0, 1000.0)),
            vec![true, true, false, true]
        );
        assert_eq!(
            hidden_cards(&cards[..2], Vec2::new(1000.0, 1000.0)),
            vec![false, false]
        );
    }

    #[test]
    fn idle_cards_need_no_frame_without_signals() {
        assert!(!CardFrameSignals::default().needs_frame());
    }

    #[test]
    fn each_card_signal_alone_needs_a_frame() {
        let cases = [
            CardFrameSignals {
                input_dirty: true,
                ..CardFrameSignals::default()
            },
            CardFrameSignals {
                pointer_dirty: true,
                ..CardFrameSignals::default()
            },
            CardFrameSignals {
                hover_changed: true,
                ..CardFrameSignals::default()
            },
            CardFrameSignals {
                forced: true,
                ..CardFrameSignals::default()
            },
            CardFrameSignals {
                external_dirty: true,
                ..CardFrameSignals::default()
            },
            CardFrameSignals {
                last_repaint: true,
                ..CardFrameSignals::default()
            },
            CardFrameSignals {
                wake_due: true,
                ..CardFrameSignals::default()
            },
        ];
        for case in cases {
            assert!(case.needs_frame());
        }
    }

    #[test]
    fn hiding_a_card_drops_its_mirror_so_unhiding_refills_it() {
        assert!(keep_card_mirror(false, false, false));
        assert!(!keep_card_mirror(true, false, false));
        assert!(!keep_card_mirror(false, true, false));
        // A hidden card keeps no mirror, so becoming visible fills it again.
        assert!(!keep_card_mirror(false, false, true));
    }

    #[test]
    fn teardown_clears_the_card_input_state() {
        let mut world = World::new();
        world.insert_resource(Assets::<Image>::default());
        world.insert_resource(CpuiCardInputState {
            pointer_over_card: true,
            text_focus: true,
            modal: true,
        });
        let window = world.spawn(Window::default()).id();
        let target =
            cpui::Offscreen::new_transparent(10.0, 10.0, 1.0).expect("a transparent target");
        let ctx = cpui::Context::new(cpui::Theme::dark());
        world.insert_non_send(CpuiCardsRuntime {
            ctx,
            target,
            backing: CpuiCardRect::new(0.0, 0.0, 10.0, 10.0),
            window_entity: window,
            window: Vec2::new(10.0, 10.0),
            pending_window: Vec2::new(10.0, 10.0),
            window_stable_frames: 0,
            scale: 1.0,
            camera: None,
            viewport_origin: Vec2::ZERO,
            config: CpuiCardsConfig::default(),
            cards: Vec::new(),
            card_nodes: Vec::new(),
            card_images: Vec::new(),
            card_last: Vec::new(),
            card_patch_data: Vec::new(),
            last_pointer: None,
            preedit: String::new(),
            preedit_cursor: None,
            pending_paste: Vec::new(),
            primary_down: false,
            middle_down: false,
            pending_release: false,
            text_focus: false,
            ime_owned: false,
            cursor: None,
            cursor_saved: None,
            last_cursor: None,
            force_frame: false,
            last_repaint: false,
            last_wake: None,
        });

        teardown(&mut world, true);

        let input = world.resource::<CpuiCardInputState>();
        assert!(!input.pointer_over_card);
        assert!(!input.text_focus);
        assert!(!input.modal);
    }

    #[test]
    fn a_full_card_write_matches_the_materialized_crop() {
        let snapshot = Snapshot {
            width: 5,
            height: 4,
            pixels: (0..20).map(|i| 0x8000_0000 | (i * 3)).collect(),
        };
        let (x, y, w, h) = (1, 1, 3, 2);
        let mut mirror = Vec::new();
        let mut image = empty_image(w, h);
        write_card_full(&mut mirror, &mut image, &snapshot, x, y, w, h);

        let pixels = copy_snapshot_pixels(&snapshot, x, y, w, h);
        assert_eq!(mirror, pixels);
        let expected: Vec<u8> = pixels
            .iter()
            .flat_map(|&pixel| straight_bgra(pixel))
            .collect();
        assert_eq!(image.data.as_deref(), Some(expected.as_slice()));

        // A second write reuses the buffers and still matches.
        write_card_full(&mut mirror, &mut image, &snapshot, x, y, w, h);
        assert_eq!(mirror, pixels);
    }

    #[test]
    fn a_resizing_window_rebuilds_the_runtime_once_it_settles() {
        let mut world = World::new();
        world.insert_resource(Assets::<Image>::default());
        world.insert_resource(CpuiCardLayout {
            cards: vec![card(0.0, 0.0, 20.0, 20.0)],
        });
        world.insert_resource(CpuiCardsConfig::default());
        world.insert_resource(CpuiCardInputState::default());
        world.insert_resource(CpuiCardDirty::default());
        world.insert_resource(CpuiPatch::default());
        let window = world.spawn((Window::default(), PrimaryWindow)).id();

        sync_cards(&mut world);
        let original = world.non_send::<CpuiCardsRuntime>().window;

        // While the window is dragged its size changes every frame: the
        // runtime (and its font system) is kept instead of rebuilt.
        let resized = original + Vec2::new(40.0, 30.0);
        world
            .get_mut::<Window>(window)
            .expect("the primary window")
            .resolution
            .set(resized.x, resized.y);
        sync_cards(&mut world);
        assert_eq!(world.non_send::<CpuiCardsRuntime>().window, original);

        // The same size on the next frame settles the resize.
        sync_cards(&mut world);
        assert_eq!(world.non_send::<CpuiCardsRuntime>().window, resized);
    }

    #[test]
    fn the_card_dirty_flag_is_consumed_once() {
        let dirty = CpuiCardDirty::default();
        assert!(!dirty.is_dirty());
        dirty.mark();
        assert!(dirty.is_dirty());
        assert!(dirty.take());
        assert!(!dirty.is_dirty());
        assert!(!dirty.take());
    }

    #[test]
    fn per_card_pickable_controls_blocking() {
        let cards = vec![
            card(10.0, 10.0, 100.0, 100.0),
            card(200.0, 10.0, 100.0, 100.0).pickable(false),
            card(10.0, 200.0, 100.0, 100.0),
        ];
        let mut world = card_surface(cards, CpuiCardsConfig::default());
        assert_eq!(card_node_pickable(&world, 0), Pickable::default());
        assert_eq!(card_node_pickable(&world, 1), Pickable::IGNORE);
        assert_eq!(card_node_pickable(&world, 2), Pickable::default());

        // A relayout applies a changed per-card value to the existing node.
        world.resource_mut::<CpuiCardLayout>().cards[0] =
            card(10.0, 10.0, 100.0, 100.0).pickable(false);
        sync_cards(&mut world);
        assert_eq!(card_node_pickable(&world, 0), Pickable::IGNORE);

        world.resource_mut::<CpuiCardLayout>().cards[0] = card(10.0, 10.0, 100.0, 100.0);
        sync_cards(&mut world);
        assert_eq!(card_node_pickable(&world, 0), Pickable::default());
    }

    #[test]
    fn the_global_pickable_switch_overrides_every_card() {
        let cards = vec![
            card(10.0, 10.0, 100.0, 100.0),
            card(200.0, 10.0, 100.0, 100.0), // pickable by default
        ];
        let config = CpuiCardsConfig {
            pickable: false,
            ..CpuiCardsConfig::default()
        };
        let world = card_surface(cards, config);
        assert_eq!(card_node_pickable(&world, 0), Pickable::IGNORE);
        assert_eq!(card_node_pickable(&world, 1), Pickable::IGNORE);
    }

    #[test]
    fn the_pixel_hit_test_requires_alpha_under_the_cursor() {
        let mut pixels = vec![0u32; 10 * 10];
        pixels[3 * 10 + 2] = 0xff00_0000;
        let snapshot = Snapshot {
            width: 10,
            height: 10,
            pixels,
        };
        let cards = [card(0.0, 0.0, 10.0, 10.0)];
        let backing = card(0.0, 0.0, 10.0, 10.0);
        let alpha = |point: Vec2, backing, pixel_hit_test| {
            pointer_over_cards(&cards, Some(point), backing, 1.0, &snapshot, pixel_hit_test)
        };
        // The one painted pixel.
        assert!(alpha(Vec2::new(2.5, 3.5), backing, true));
        // A transparent pixel inside the card.
        assert!(!alpha(Vec2::new(5.5, 5.5), backing, true));
        // The default rectangle test ignores alpha.
        assert!(alpha(Vec2::new(5.5, 5.5), backing, false));
        // Outside every card, and with no cursor.
        assert!(!alpha(Vec2::new(10.5, 5.5), backing, false));
        assert!(!pointer_over_cards(
            &cards, None, backing, 1.0, &snapshot, false
        ));
        // The snapshot is in backing-local pixels: a backing offset moves the
        // window point that samples the painted pixel.
        assert!(alpha(Vec2::new(2.5, 3.5), card(0.0, 0.0, 10.0, 10.0), true));
        assert!(!alpha(
            Vec2::new(2.5, 3.5),
            card(1.0, 0.0, 10.0, 10.0),
            true
        ));
    }

    #[test]
    fn pointer_over_card_requires_a_painted_pixel() {
        let cards = vec![card(10.0, 10.0, 100.0, 100.0)];
        let mut world = World::new();
        world.insert_resource(Assets::<Image>::default());
        world.insert_resource(CpuiCardLayout { cards });
        world.insert_resource(CpuiCardsConfig {
            pixel_hit_test: true,
            ..CpuiCardsConfig::default()
        });
        world.insert_resource(CpuiCardInputState::default());
        world.insert_resource(CpuiCardDirty::default());
        world.insert_resource(CpuiPatch::default());
        world.insert_resource(ButtonInput::<MouseButton>::default());
        world.insert_resource(ButtonInput::<KeyCode>::default());
        world.insert_resource(AccumulatedMouseScroll::default());
        world.init_resource::<Messages<KeyboardInput>>();
        world.init_resource::<Messages<Ime>>();
        let window = world.spawn((Window::default(), PrimaryWindow)).id();
        sync_cards(&mut world);

        let draw = |world: &mut World| {
            world
                .run_system_once(|mut cards: CpuiCardContext| {
                    cards.frame(|ui, _| {
                        ui.button("Hello");
                    });
                })
                .expect("the card frame runs");
        };
        // The first frame paints the button; the hit test samples the snapshot
        // from before it, so the assertions below need one more frame each.
        draw(&mut world);
        let painted = card_snapshot_point(&world, true);
        let transparent = card_snapshot_point(&world, false);

        world
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(painted));
        draw(&mut world);
        assert!(world.resource::<CpuiCardInputState>().pointer_over_card);

        world
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(transparent));
        draw(&mut world);
        assert!(!world.resource::<CpuiCardInputState>().pointer_over_card);

        // Without the pixel test the whole card rectangle owns the pointer.
        world
            .get_resource_mut::<CpuiCardsConfig>()
            .expect("the card config")
            .pixel_hit_test = false;
        draw(&mut world);
        assert!(world.resource::<CpuiCardInputState>().pointer_over_card);
    }

    #[test]
    fn pixel_hit_test_ignores_transparent_card_pixels() {
        let cards = vec![card(10.0, 10.0, 100.0, 100.0)];
        let mut world = card_surface(
            cards,
            CpuiCardsConfig {
                pixel_hit_test: true,
                ..CpuiCardsConfig::default()
            },
        );
        {
            let runtime = &mut *world.non_send_mut::<CpuiCardsRuntime>();
            let mut app = PaintedCard;
            runtime.ctx.frame(&mut runtime.target, &mut app);
        }
        let painted = card_snapshot_point(&world, true);
        let transparent = card_snapshot_point(&world, false);
        let window = world
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(&world)
            .expect("the primary window");

        world
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(transparent));
        sync_cards(&mut world);
        assert_eq!(card_node_pickable(&world, 0), Pickable::IGNORE);

        world
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(painted));
        sync_cards(&mut world);
        assert_eq!(card_node_pickable(&world, 0), Pickable::default());

        // Turning the pixel test off restores rectangle picking.
        world
            .get_resource_mut::<CpuiCardsConfig>()
            .expect("the card config")
            .pixel_hit_test = false;
        world
            .get_mut::<Window>(window)
            .expect("the primary window")
            .set_cursor_position(Some(transparent));
        sync_cards(&mut world);
        assert_eq!(card_node_pickable(&world, 0), Pickable::default());
    }

    #[test]
    fn the_ui_camera_viewport_offsets_card_nodes() {
        let mut world = card_surface(
            vec![card(100.0, 50.0, 200.0, 100.0)],
            CpuiCardsConfig::default(),
        );
        // No camera: the nodes sit at the window-space card rectangle.
        assert_eq!(
            card_node_position(&world, 0),
            (Val::Px(100.0), Val::Px(50.0))
        );

        // Bevy lays UI out relative to the camera viewport, so the nodes move
        // by its origin while the card layout stays window-space.
        world.spawn((
            IsDefaultUiCamera,
            Camera {
                viewport: Some(Viewport {
                    physical_position: UVec2::new(40, 20),
                    physical_size: UVec2::new(400, 300),
                    ..default()
                }),
                ..default()
            },
        ));
        sync_cards(&mut world);
        assert_eq!(
            card_node_position(&world, 0),
            (Val::Px(60.0), Val::Px(30.0))
        );
        assert_eq!(
            world.resource::<CpuiCardLayout>().cards[0],
            card(100.0, 50.0, 200.0, 100.0),
            "the card layout stays in window space"
        );
    }

    #[test]
    fn the_viewport_origin_uses_the_window_scale_factor() {
        let mut window = Window::default();
        window.resolution.set_scale_factor(2.0);
        let mut world = card_surface_in(
            vec![card(100.0, 50.0, 200.0, 100.0)],
            CpuiCardsConfig::default(),
            window,
        );
        world.spawn((
            IsDefaultUiCamera,
            Camera {
                viewport: Some(Viewport {
                    physical_position: UVec2::new(40, 20),
                    physical_size: UVec2::new(400, 300),
                    ..default()
                }),
                ..default()
            },
        ));
        sync_cards(&mut world);
        // 40, 20 physical at a scale factor of 2 is a 20, 10 logical origin.
        assert_eq!(
            card_node_position(&world, 0),
            (Val::Px(80.0), Val::Px(40.0))
        );
    }

    #[test]
    fn the_default_fonts_are_the_platforms() {
        assert_eq!(
            CpuiCardsConfig::default().fonts,
            crate::cpui::FontSet::default()
        );
    }

    #[test]
    fn changing_fonts_rebuilds_the_backing() {
        let mut world = card_surface(vec![card(0.0, 0.0, 40.0, 30.0)], CpuiCardsConfig::default());
        // A different set that still loads: the platform's fonts with Japanese
        // glyph forms, so the test needs no font file.
        let mut fonts = crate::cpui::FontSet::default();
        fonts.cjk_language = Some("ja".into());
        world.resource_mut::<CpuiCardsConfig>().fonts = fonts.clone();
        let node = world.non_send::<CpuiCardsRuntime>().card_nodes[0];

        sync_cards(&mut world);

        let runtime = world.non_send::<CpuiCardsRuntime>();
        assert_eq!(runtime.config.fonts, fonts);
        // CPUI chooses fonts when a target is created, so a new set means a new
        // backing and new card nodes.
        assert_ne!(
            runtime.card_nodes[0], node,
            "a new backing replaces the card nodes"
        );
    }

    #[test]
    fn a_font_set_that_cannot_be_loaded_keeps_the_surface() {
        let mut world = card_surface(vec![card(0.0, 0.0, 40.0, 30.0)], CpuiCardsConfig::default());
        let mut fonts = crate::cpui::FontSet::default();
        fonts.ui = vec![crate::cpui::FontSpec::Path("no/such/font.ttf".into())];
        world.resource_mut::<CpuiCardsConfig>().fonts = fonts.clone();

        // Missing fonts are skipped and the platform's fall back in, so this
        // neither panics nor drops the surface.
        sync_cards(&mut world);

        let runtime = world.non_send::<CpuiCardsRuntime>();
        assert_eq!(runtime.cards.len(), 1);
        assert_eq!(runtime.config.fonts, fonts);
    }
}
