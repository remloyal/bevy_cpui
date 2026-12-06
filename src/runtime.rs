use std::time::Instant;

use bevy::prelude::{Handle, Image, Resource, Vec2};
use bevy::window::{CursorIcon, SystemCursorIcon};

/// The user's CPUI app, stored as a normal Bevy resource.
///
/// CPUI's `App` trait is a plain `fn ui(&mut self, ui: &mut Ui)`, so any state
/// that should be visible to systems can live here as well.
#[derive(Resource)]
pub struct CpuiApp<A: cpui::App + Send + Sync + 'static>(pub A);

/// Handle of the CPUI panel texture, for advanced consumers (world-space quads, etc.).
#[derive(Resource, Clone)]
pub struct CpuiTexture(pub Handle<Image>);

/// Main-thread state that cannot live in a normal `Resource`.
///
/// `cpui::Context` is `!Send + !Sync`, so Bevy stores this as a non-send resource.
pub struct CpuiRuntime {
    pub(crate) ctx: cpui::Context,
    pub(crate) target: cpui::Offscreen,
    pub(crate) image: Handle<Image>,
    /// Logical size of the offscreen target, in logical pixels.
    pub(crate) logical_size: Vec2,
    pub(crate) scale: f32,
    pub(crate) base: Instant,
    /// Whether this target preserves alpha (full-window overlay).
    pub(crate) transparent: bool,
    /// Whether the pointer was over a painted CPUI pixel last frame.
    pub(crate) pointer_over_ui: bool,
    /// Whether the pointer was over painted UI before this frame's hit test.
    pub(crate) last_pointer_over_ui: bool,
    /// Whether the previous frame asked for another frame immediately.
    pub(crate) last_repaint: bool,
    /// Timed redraw requested by the previous frame.
    pub(crate) last_wake: Option<Instant>,
    /// Whether any CPUI-relevant input changed this frame.
    pub(crate) input_dirty: bool,
    /// Last pointer position written to CPUI.
    pub(crate) last_pointer: Option<(f32, f32)>,
    /// The `CPUI_IDLE_SKIP=1` fallback; [`CpuiConfig::idle_skip`](crate::CpuiConfig::idle_skip)
    /// is read every frame and combined with this.
    pub(crate) idle_skip: bool,
    /// Last transparent snapshot, used to skip idle uploads.
    pub(crate) last_pixels: Vec<u32>,
    /// Reusable BGRA buffer for one dirty rectangle.
    pub(crate) patch_data: Vec<u8>,
    /// Whether the primary button was held last frame (for releases outside the panel).
    pub(crate) primary_down: bool,
    /// Whether the middle button was held last frame (for releases outside the panel).
    pub(crate) middle_down: bool,
    /// A release that arrived in the same frame as its press, deferred by one frame.
    pub(crate) pending_release: bool,
    /// Whether CPUI last reported that a text widget wants keyboard input.
    pub(crate) text_focus: bool,
    /// Composing text of the input method, kept until it commits or is cancelled.
    pub(crate) preedit: String,
    /// Cursor range inside `preedit`, if the input method shows one.
    pub(crate) preedit_cursor: Option<(usize, usize)>,
    /// Whether the plugin turned the window's input method on for CPUI.
    pub(crate) ime_owned: bool,
    /// Clipboard text still being read (asynchronous on the web).
    pub(crate) pending_paste: Option<bevy::clipboard::ClipboardRead>,
    /// Last cursor icon applied to the window.
    pub(crate) cursor: Option<SystemCursorIcon>,
    /// The cursor the host had before CPUI replaced it.
    pub(crate) cursor_saved: Option<Option<CursorIcon>>,
}

impl CpuiRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        ctx: cpui::Context,
        target: cpui::Offscreen,
        image: Handle<Image>,
        logical_size: Vec2,
        scale: f32,
        base: Instant,
        text_focus: bool,
        transparent: bool,
        last_pixels: Vec<u32>,
        last_repaint: bool,
        last_wake: Option<Instant>,
        idle_skip: bool,
    ) -> Self {
        Self {
            ctx,
            target,
            image,
            logical_size,
            scale,
            base,
            transparent,
            pointer_over_ui: false,
            last_pointer_over_ui: false,
            last_repaint,
            last_wake,
            input_dirty: false,
            last_pointer: None,
            idle_skip,
            last_pixels,
            patch_data: Vec::new(),
            primary_down: false,
            middle_down: false,
            pending_release: false,
            text_focus,
            preedit: String::new(),
            preedit_cursor: None,
            ime_owned: false,
            pending_paste: None,
            cursor: None,
            cursor_saved: None,
        }
    }
}
