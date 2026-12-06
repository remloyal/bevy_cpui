//! Embed [CPUI](https://cpui.io) into [Bevy](https://bevy.org) as card textures.
//!
//! CPUI is an immediate-mode UI framework that rasterizes on the CPU. One CPUI
//! context renders into an offscreen backing that covers the union of the visible
//! cards ([`CpuiCardLayout`]); each card is copied into its own Bevy `Image` and
//! shown as a normal UI `ImageNode`. A full-screen dialog is just a card covering
//! the window, placed last for z-order.
//!
//! The UI is an ordinary Bevy system driven by [`CpuiCardContext`], so the closure
//! can borrow the caller's resources directly without a data bridge:
//!
//! ```no_run
//! use bevy::prelude::*;
//! use bevy::ui::IsDefaultUiCamera;
//! use bevy_cpui::{
//!     CpuiCardContext, CpuiCardLayout, CpuiCardRect, CpuiCardSystems, CpuiCardsConfig,
//!     CpuiCardsPlugin,
//! };
//!
//! fn setup(mut commands: Commands) {
//!     commands.spawn((Camera2d, IsDefaultUiCamera));
//! }
//!
//! fn layout(mut cards: ResMut<CpuiCardLayout>) {
//!     cards.cards = vec![CpuiCardRect::new(24.0, 24.0, 320.0, 200.0)];
//! }
//!
//! fn ui(mut cards: CpuiCardContext) {
//!     cards.frame(|ui, _frame| {
//!         ui.heading("Hello from CPUI");
//!     });
//! }
//!
//! App::new()
//!     .add_plugins(DefaultPlugins)
//!     .add_plugins(CpuiCardsPlugin::new(CpuiCardsConfig::default()))
//!     .add_systems(Startup, setup)
//!     .add_systems(
//!         Update,
//!         (
//!             layout.in_set(CpuiCardSystems::Layout),
//!             ui.in_set(CpuiCardSystems::Drive),
//!         ),
//!     )
//!     .run();
//! ```
//!
//! The earlier flat-surface API ([`CpuiPlugin`], [`CpuiSurface`], [`CpuiApp`]) is
//! still available for a side panel or a transparent full-window overlay.
//! Use [`CpuiCardTarget`] when the cards render into a non-primary window or a
//! specific UI camera.
//!
//! [`CpuiSurface::Panel`]: CpuiSurface::Panel
//! [`CpuiSurface::FullWindow`]: CpuiSurface::FullWindow

mod cards;
mod config;
mod convert;
mod input;
mod node;
mod plugin;
mod render;
mod runtime;

pub use cards::{
    CpuiCardContext, CpuiCardDirty, CpuiCardFrame, CpuiCardInputState, CpuiCardLayout,
    CpuiCardRect, CpuiCardSystems, CpuiCardTarget, CpuiCardsConfig, CpuiCardsPlugin,
};
pub use config::{CpuiAppearance, CpuiConfig, CpuiDirty, CpuiInputState, CpuiPerf, CpuiSurface};
pub use plugin::{CpuiPlugin, CpuiSystems};
pub use runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

pub use cpui;
