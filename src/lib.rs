//! Embed [CPUI](https://cpui.io) into [Bevy](https://bevy.org) as a texture panel.
//!
//! CPUI is an immediate-mode UI framework that rasterizes on the CPU. It exposes a
//! "host" layer (`Context` + `Input` + `Offscreen` + `Snapshot`) intended for drivers
//! that own their event loop. This crate uses that layer to render a CPUI [`App`] into
//! an offscreen buffer every frame, copies the pixels into a Bevy `Image`, and shows
//! that image in a UI panel.
//!
//! Two surfaces are available through [`CpuiSurface`]:
//!
//! - [`CpuiSurface::Panel`] renders an opaque sidebar ([`Offscreen::new`]).
//! - [`CpuiSurface::FullWindow`] renders a transparent full-window overlay
//!   ([`Offscreen::new_transparent`]); the scene shows through empty pixels and
//!   Bevy picking passes through them. This requires `cpui` after the 0.1.3
//!   release (pinned to upstream `dev` until 0.1.4).
//!
//! ```no_run
//! use bevy::prelude::{App, DefaultPlugins};
//! use bevy_cpui::{CpuiConfig, CpuiPlugin};
//!
//! struct Ui;
//!
//! impl cpui::App for Ui {
//!     fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
//!         ui.heading("Hello from CPUI");
//!     }
//! }
//!
//! App::new()
//!     .add_plugins(DefaultPlugins)
//!     .add_plugins(CpuiPlugin::new(Ui, CpuiConfig::default()))
//!     .run();
//! ```
//!
//! [`App`]: cpui::App
//! [`Offscreen::new`]: cpui::Offscreen::new
//! [`Offscreen::new_transparent`]: cpui::Offscreen::new_transparent

mod config;
mod convert;
mod input;
mod node;
mod plugin;
mod render;
mod runtime;

pub use config::{CpuiAppearance, CpuiConfig, CpuiDirty, CpuiInputState, CpuiPerf, CpuiSurface};
pub use plugin::{CpuiPlugin, CpuiSystems};
pub use runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

pub use cpui;
