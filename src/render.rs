use std::time::Instant;

use bevy::app::AppExit;
use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::window::{CursorIcon, PrimaryWindow};

use crate::config::{CpuiConfig, CpuiPerf};
use crate::convert;
use crate::node::CpuiPanel;
use crate::runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

/// Turns a CPUI snapshot into a Bevy image.
///
/// CPUI pixels are non-premultiplied sRGB packed as `0xAARRGGBB`. On little
/// endian machines that is exactly BGRA byte order, which Bevy/wgpu can sample
/// directly. Alpha is forced opaque because CPUI's offscreen canvas is opaque
/// anyway and Bevy UI blends straight alpha.
pub(crate) fn image_from_snapshot(snapshot: &cpui::Snapshot) -> Image {
    let mut image = Image::new(
        Extent3d {
            width: snapshot.width,
            height: snapshot.height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        bgra_bytes(&snapshot.pixels),
        TextureFormat::Bgra8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::nearest();
    image
}

fn bgra_bytes(pixels: &[u32]) -> Vec<u8> {
    let mut data = Vec::with_capacity(pixels.len() * 4);
    for &pixel in pixels {
        data.extend_from_slice(&(pixel | 0xFF00_0000).to_le_bytes());
    }
    data
}

pub(crate) fn render_cpui<A>(
    mut commands: Commands,
    mut runtime: Option<NonSendMut<CpuiRuntime>>,
    mut user: ResMut<CpuiApp<A>>,
    mut images: ResMut<Assets<Image>>,
    mut panels: Query<(&mut ImageNode, &mut Node), With<CpuiPanel>>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    config: Res<CpuiConfig>,
    mut perf: ResMut<CpuiPerf>,
    time: Res<Time<Real>>,
) where
    A: cpui::App + Send + Sync + 'static,
{
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    let Ok((window_entity, mut window)) = windows.single_mut() else {
        return;
    };

    let scale = config
        .scale_override
        .unwrap_or_else(|| window.scale_factor());
    let width = config.panel_width.min(window.width()).max(1.0);
    let height = window.height().max(1.0);
    let size = Vec2::new(width, height);

    let resized = (runtime.logical_size - size).abs().max_element() > 0.01
        || (runtime.scale - scale).abs() > 1e-4;

    let mut freshly_uploaded = false;

    let (output, frame_time) = if resized {
        let mut target = match cpui::Offscreen::new(width, height, scale) {
            Ok(target) => target,
            Err(error) => {
                warn!("cpui: failed to create offscreen target: {error}");
                return;
            }
        };
        runtime.ctx.input.time = Some(runtime.base + time.elapsed());
        let start = Instant::now();
        // A fresh `Offscreen` starts white, while `Context` caches the last
        // background and skips `set_background` when the theme is unchanged.
        // Left alone, the widgets repaint into the new target but the root
        // background stays white. Draw one frame with a contrasting background
        // to force a full clear, then draw the real theme. The second frame also
        // ensures the double-buffered presentation is complete.
        let real_theme = runtime.ctx.theme().clone();
        let mut contrast = real_theme.clone();
        contrast.background = if real_theme.background == cpui::Color::hex(0xffffff) {
            cpui::Color::hex(0x000000)
        } else {
            cpui::Color::hex(0xffffff)
        };
        runtime.ctx.set_theme(contrast);
        target.invalidate();
        let _ = runtime.ctx.frame(&mut target, &mut user.0);
        runtime.ctx.set_theme(real_theme);
        target.invalidate();
        let output = runtime.ctx.frame(&mut target, &mut user.0);
        let frame_time = start.elapsed();

        let handle = images.add(image_from_snapshot(target.snapshot()));
        for (mut image_node, mut node) in &mut panels {
            image_node.image = handle.clone();
            // Keep the node in step with the clamped logical width when the
            // window is narrower than the configured panel.
            node.width = px(width);
        }
        images.remove(&runtime.image);

        runtime.target = target;
        runtime.image = handle.clone();
        runtime.logical_size = size;
        runtime.scale = scale;
        commands.insert_resource(CpuiTexture(handle));
        // The new image already contains this frame's pixels.
        freshly_uploaded = true;

        (output, frame_time)
    } else {
        runtime.ctx.input.time = Some(runtime.base + time.elapsed());
        let start = Instant::now();
        let output = runtime.ctx.frame(&mut runtime.target, &mut user.0);
        (output, start.elapsed())
    };

    let start = Instant::now();
    let mut uploaded_bytes = 0u64;
    // `FrameOutput::drawn` only says the frame was presented; in offscreen mode
    // it is true every call even when nothing changed. `damaged` is the actual
    // damage area, so it is the right gate for the copy and texture upload.
    let dirty = output.damaged > 0.0;
    if dirty && !freshly_uploaded {
        let snapshot = runtime.target.snapshot();
        if let Some(mut image) = images.get_mut(&runtime.image) {
            let expected = (snapshot.width, snapshot.height);
            let actual = (
                image.texture_descriptor.size.width,
                image.texture_descriptor.size.height,
            );
            if expected != actual {
                warn!("cpui: snapshot size {expected:?} does not match image {actual:?}");
            } else {
                let data = image.data.get_or_insert_with(Vec::new);
                data.clear();
                data.reserve(snapshot.pixels.len() * 4);
                for &pixel in &snapshot.pixels {
                    data.extend_from_slice(&(pixel | 0xFF00_0000).to_le_bytes());
                }
                uploaded_bytes = data.len() as u64;
            }
        }
    }
    let copy_time = start.elapsed();

    if let Some(title) = &output.title {
        if window.title != *title {
            window.title.clone_from(title);
        }
    }
    let icon = convert::cursor_icon(output.cursor);
    if runtime.cursor != Some(icon) {
        runtime.cursor = Some(icon);
        commands
            .entity(window_entity)
            .insert(CursorIcon::System(icon));
    }
    runtime.text_focus = output.ime;

    if output.quit || output.close_window {
        commands.write_message(AppExit::Success);
    }

    perf.record(
        uploaded_bytes > 0,
        frame_time,
        copy_time,
        uploaded_bytes,
        output.damaged,
    );
}
