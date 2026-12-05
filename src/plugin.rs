use std::ops::Deref;
use std::sync::{Arc, Mutex};

use bevy::asset::Assets;
use bevy::image::Image;
use bevy::input::InputSystems;
use bevy::log::error;
use bevy::math::Vec2;
use bevy::picking::PickingSystems;
use bevy::prelude::{
    App, IntoScheduleConfigs, Plugin, PostUpdate, PreUpdate, Startup, SystemSet, With, World,
};
use bevy::render::Render;
use bevy::render::RenderApp;
use bevy::render::RenderSystems;
use bevy::render::extract_resource::ExtractResourcePlugin;
use bevy::window::{PrimaryWindow, Window};
use bevy::winit::{EventLoopProxyWrapper, WinitUserEvent};

use crate::config::{CpuiAppearance, CpuiConfig, CpuiDirty, CpuiInputState, CpuiPerf, CpuiSurface};
use crate::input::{forward_input, hit_test_overlay};
use crate::node::panel_bundle;
use crate::render::{CpuiPatch, flush_cpui_patch, image_from_snapshot, render_cpui};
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
        let appearance = CpuiAppearance::from_theme(inner.config.theme);
        app.insert_resource(inner.config);
        app.insert_resource(appearance);
        app.init_resource::<CpuiPerf>();
        app.init_resource::<CpuiInputState>();
        app.init_resource::<CpuiDirty>();
        app.init_resource::<CpuiPatch>();
        app.add_plugins(ExtractResourcePlugin::<CpuiPatch>::default());
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.add_systems(Render, flush_cpui_patch.in_set(RenderSystems::Queue));
        }

        app.add_systems(Startup, setup_cpui::<A>);
        app.add_systems(
            PreUpdate,
            (
                // Must run before the picking backend so the current cursor is
                // tested against the frame that is actually on screen.
                hit_test_overlay
                    .before(PickingSystems::ProcessInput)
                    .before(forward_input),
                forward_input.after(InputSystems),
            )
                .in_set(CpuiSystems::Input),
        );
        app.add_systems(PostUpdate, render_cpui::<A>.in_set(CpuiSystems::Render));
    }
}

/// Exclusive so it can insert the `!Send` CPUI runtime directly into the world.
fn setup_cpui<A>(world: &mut World)
where
    A: cpui::App + Send + Sync + 'static,
{
    let (surface, theme, scale_override, log_perf) = {
        let config = world.resource::<CpuiConfig>();
        (
            config.surface.clone(),
            config.theme,
            config.scale_override,
            config.log_perf,
        )
    };
    let transparent = matches!(surface, CpuiSurface::FullWindow);

    let (width, height, scale) = {
        let mut query = world.query_filtered::<&Window, With<PrimaryWindow>>();
        let Ok(window) = query.single(world) else {
            error!("cpui: no primary window; the panel was not created");
            return;
        };
        let width = match &surface {
            CpuiSurface::Panel { width } => width.min(window.width()),
            CpuiSurface::FullWindow => window.width(),
        };
        (
            width.max(1.0),
            window.height().max(1.0),
            scale_override.unwrap_or_else(|| window.scale_factor()),
        )
    };

    let mut theme = theme;
    if transparent {
        // Empty areas must have zero alpha so the 3D scene shows through.
        theme.background = theme.background.alpha(0.0);
    }

    let mut target = match if transparent {
        cpui::Offscreen::new_transparent(width, height, scale)
    } else {
        cpui::Offscreen::new(width, height, scale)
    } {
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
    world
        .resource::<CpuiAppearance>()
        .apply(&mut ctx, transparent);
    let dirty = world.resource::<CpuiDirty>().clone();
    let proxy = world
        .get_resource::<EventLoopProxyWrapper>()
        .map(|wrapper| Arc::new(Mutex::new(wrapper.deref().clone())));
    ctx.set_waker(cpui::Waker::new(move || {
        dirty.mark();
        if let Some(proxy) = &proxy
            && let Ok(proxy) = proxy.lock()
        {
            let _ = proxy.send_event(WinitUserEvent::WakeUp);
        }
    }));
    ctx.input.time = Some(base);
    let output = {
        let mut user = world.resource_mut::<CpuiApp<A>>();
        if transparent {
            ctx.frame(&mut target, &mut user.0)
        } else {
            // The first frame on a fresh offscreen can be partial because CPUI
            // double-buffers its presentation.
            target.invalidate();
            let _ = ctx.frame(&mut target, &mut user.0);
            target.invalidate();
            ctx.frame(&mut target, &mut user.0)
        }
    };

    let (handle, last_pixels) = {
        let snapshot = target.snapshot();
        let last_pixels = if transparent {
            snapshot.pixels.clone()
        } else {
            Vec::new()
        };
        let mut images = world.resource_mut::<Assets<Image>>();
        let handle = images.add(image_from_snapshot(snapshot, transparent));
        (handle, last_pixels)
    };

    world.spawn(panel_bundle(
        handle.clone(),
        if transparent { None } else { Some(width) },
        transparent,
    ));
    world.insert_resource(CpuiTexture(handle.clone()));
    world.insert_non_send(CpuiRuntime::new(
        ctx,
        target,
        handle,
        Vec2::new(width, height),
        scale,
        base,
        output.ime,
        transparent,
        last_pixels,
        output.repaint,
        output.wake,
        std::env::var("CPUI_IDLE_SKIP").is_ok_and(|value| value == "1"),
    ));
    world.resource_mut::<CpuiPerf>().log_perf = log_perf;
    world.resource_mut::<CpuiPerf>().dirty_stats =
        std::env::var("CPUI_DIRTY_STATS").is_ok_and(|value| value == "1");
}
