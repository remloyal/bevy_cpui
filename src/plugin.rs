use std::sync::Mutex;

use bevy::asset::Assets;
use bevy::input::InputSystems;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::config::{CpuiConfig, CpuiPerf};
use crate::input::forward_input;
use crate::node::panel_bundle;
use crate::render::{image_from_snapshot, render_cpui};
use crate::runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CpuiSystems {
    /// Reads Bevy input and writes `cpui::Context::input`.
    Input,
    /// Renders the CPUI frame and uploads it to the panel image.
    Render,
}

struct Inner<A> {
    app: A,
    config: CpuiConfig,
}

/// Adds a CPUI panel to the app.
///
/// The plugin owns the user's [`cpui::App`] and inserts it as
/// [`CpuiApp<A>`](crate::CpuiApp), so other systems can read it with
/// `Res<CpuiApp<A>>`.
pub struct CpuiPlugin<A: cpui::App + Send + Sync + 'static> {
    inner: Mutex<Option<Inner<A>>>,
}

impl<A: cpui::App + Send + Sync + 'static> CpuiPlugin<A> {
    pub fn new(app: A, config: CpuiConfig) -> Self {
        Self {
            inner: Mutex::new(Some(Inner { app, config })),
        }
    }
}

impl<A: cpui::App + Send + Sync + 'static> Plugin for CpuiPlugin<A> {
    fn build(&self, app: &mut App) {
        let inner = self
            .inner
            .lock()
            .expect("cpui plugin mutex poisoned")
            .take()
            .expect("CpuiPlugin can only be added to one App");

        app.insert_resource(CpuiApp(inner.app));
        app.insert_resource(inner.config);
        app.init_resource::<CpuiPerf>();

        app.add_systems(Startup, setup_cpui::<A>);
        app.add_systems(
            PreUpdate,
            forward_input.after(InputSystems).in_set(CpuiSystems::Input),
        );
        app.add_systems(PostUpdate, render_cpui::<A>.in_set(CpuiSystems::Render));
    }
}

/// Exclusive so it can insert the `!Send` CPUI runtime directly into the world.
fn setup_cpui<A>(world: &mut World)
where
    A: cpui::App + Send + Sync + 'static,
{
    let (panel_width, theme, scale_override, log_perf) = {
        let config = world.resource::<CpuiConfig>();
        (
            config.panel_width,
            config.theme.clone(),
            config.scale_override,
            config.log_perf,
        )
    };

    let (width, height, scale) = {
        let mut query = world.query_filtered::<&Window, With<PrimaryWindow>>();
        let Ok(window) = query.single(world) else {
            error!("cpui: no primary window; the panel was not created");
            return;
        };
        (
            panel_width.min(window.width()).max(1.0),
            window.height().max(1.0),
            scale_override.unwrap_or_else(|| window.scale_factor()),
        )
    };

    let mut target = match cpui::Offscreen::new(width, height, scale) {
        Ok(target) => target,
        Err(error) => {
            error!("cpui: failed to create offscreen target: {error}");
            return;
        }
    };
    let base = std::time::Instant::now();
    let mut ctx = cpui::Context::new(theme);
    // Offscreen hosts still present a single logical window; declaring it lets
    // window-anchored overlays (toasts, popups) resolve their placement.
    ctx.set_windows(cpui::Window::MAIN, &[cpui::Window::MAIN]);
    ctx.input.time = Some(base);
    let output = {
        let mut user = world.resource_mut::<CpuiApp<A>>();
        // Same as the resize path: the first frame on a fresh offscreen can be
        // partial because CPUI double-buffers its presentation.
        target.invalidate();
        let _ = ctx.frame(&mut target, &mut user.0);
        target.invalidate();
        ctx.frame(&mut target, &mut user.0)
    };

    let handle = {
        let mut images = world.resource_mut::<Assets<Image>>();
        images.add(image_from_snapshot(target.snapshot()))
    };

    world.spawn(panel_bundle(handle.clone(), width));
    world.insert_resource(CpuiTexture(handle.clone()));
    world.insert_non_send(CpuiRuntime::new(
        ctx,
        target,
        handle,
        Vec2::new(width, height),
        scale,
        base,
        output.ime,
    ));
    world.resource_mut::<CpuiPerf>().log_perf = log_perf;
}
