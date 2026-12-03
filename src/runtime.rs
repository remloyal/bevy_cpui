use std::time::Instant;

use bevy::prelude::*;
use bevy::window::SystemCursorIcon;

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
    /// Last transparent snapshot, used to skip idle uploads.
    pub(crate) last_pixels: Vec<u32>,
    /// Whether the primary button was held last frame (for releases outside the panel).
    pub(crate) primary_down: bool,
    /// A release that arrived in the same frame as its press, deferred by one frame.
    pub(crate) pending_release: bool,
    /// Whether CPUI last reported that a text widget wants keyboard input.
    pub(crate) text_focus: bool,
    /// Last cursor icon applied to the window.
    pub(crate) cursor: Option<SystemCursorIcon>,
}

impl CpuiRuntime {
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
            last_pixels,
            primary_down: false,
            pending_release: false,
            text_focus,
            cursor: None,
        }
    }
}
