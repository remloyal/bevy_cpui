//! Embed [CPUI](https://cpui.io) into [Bevy](https://bevy.org) as a texture panel.
//!
//! CPUI is an immediate-mode UI framework that rasterizes on the CPU. It exposes a
//! "host" layer (`Context` + `Input` + `Offscreen` + `Snapshot`) intended for drivers
//! that own their event loop. This crate uses that layer to render a CPUI [`App`] into
//! an offscreen buffer every frame, copies the pixels into a Bevy `Image`, and shows
//! that image in a UI panel.
//!
//! CPUI's offscreen canvases are opaque, so the panel is meant to be a sidebar or
//! toolbar rather than a full-window transparent overlay.
//!
//! ```no_run
//! use bevy::prelude::*;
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

mod config;
mod convert;
mod input;
mod node;
mod plugin;
mod render;
mod runtime;

pub use config::{CpuiConfig, CpuiPerf};
pub use plugin::{CpuiPlugin, CpuiSystems};
pub use runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

pub use cpui;
