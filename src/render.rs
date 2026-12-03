use std::time::Instant;

use bevy::app::AppExit;
use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::window::{CursorIcon, PrimaryWindow};

use crate::config::{CpuiConfig, CpuiPerf, CpuiSurface};
use crate::convert;
use crate::node::CpuiPanel;
use crate::runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

/// Turns a CPUI snapshot into a Bevy image.
///
/// CPUI pixels are non-premultiplied sRGB packed as `0xAARRGGBB` for opaque
/// targets. Transparent targets return premultiplied pixels; those are
/// unpremultiplied here and uploaded as straight-alpha BGRA.
pub(crate) fn image_from_snapshot(snapshot: &cpui::Snapshot, transparent: bool) -> Image {
    let mut data = Vec::new();
    write_pixels(&mut data, &snapshot.pixels, transparent);

    let mut image = Image::new(
        Extent3d {
            width: snapshot.width,
            height: snapshot.height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Bgra8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::nearest();
    image
}

fn write_pixels(data: &mut Vec<u8>, pixels: &[u32], transparent: bool) {
    data.clear();
    data.reserve(pixels.len() * 4);

    if transparent {
        for &pixel in pixels {
            let a = (pixel >> 24) & 0xff;
            let r = (pixel >> 16) & 0xff;
            let g = (pixel >> 8) & 0xff;
            let b = pixel & 0xff;
            // Most overlay pixels are either fully transparent (empty) or
            // fully opaque (widgets); avoid the division in those cases.
            let (r, g, b) = match a {
                0 => (0, 0, 0),
                255 => (r, g, b),
                _ => (
                    unpremultiply(r, a),
                    unpremultiply(g, a),
                    unpremultiply(b, a),
                ),
            };
            data.extend_from_slice(&[b as u8, g as u8, r as u8, a as u8]);
        }
    } else {
        for &pixel in pixels {
            data.extend_from_slice(&(pixel | 0xFF00_0000).to_le_bytes());
        }
    }
}

fn unpremultiply(channel: u32, alpha: u32) -> u32 {
    ((channel * 255 + alpha / 2) / alpha).min(255)
}

/// Bounding box of differing pixels, in physical pixels, inclusive.
fn dirty_bounds(prev: &[u32], next: &[u32], width: u32) -> Option<(u32, u32, u32, u32)> {
    let w = width as usize;
    if w == 0 || prev.len() != next.len() || prev.len() % w != 0 {
        return None;
    }

    let mut top = None;
    let mut bottom = 0;
    let mut left = w;
    let mut right = 0;
    for (y, (a, b)) in prev.chunks_exact(w).zip(next.chunks_exact(w)).enumerate() {
        if a == b {
            continue;
        }
        let start = a.iter().zip(b).position(|(x, y)| x != y)?;
        let end = a.iter().zip(b).rposition(|(x, y)| x != y)?;
        left = left.min(start);
        right = right.max(end);
        top.get_or_insert(y);
        bottom = y;
    }

    top.map(|y0| (left as u32, y0 as u32, right as u32, bottom as u32))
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

    let transparent = matches!(config.surface, CpuiSurface::FullWindow);
    let (width, height) = match &config.surface {
        CpuiSurface::Panel { width } => {
            (width.min(window.width()).max(1.0), window.height().max(1.0))
        }
        CpuiSurface::FullWindow => (window.width().max(1.0), window.height().max(1.0)),
    };
    let scale = config
        .scale_override
        .unwrap_or_else(|| window.scale_factor());
    let size = Vec2::new(width, height);

    let resized = (runtime.logical_size - size).abs().max_element() > 0.01
        || (runtime.scale - scale).abs() > 1e-4;

    let (output, frame_time, freshly_uploaded) = if resized {
        if transparent {
            let mut target = match cpui::Offscreen::new_transparent(width, height, scale) {
                Ok(target) => target,
                Err(error) => {
                    warn!("cpui: failed to create transparent offscreen target: {error}");
                    return;
                }
            };
            runtime.ctx.input.time = Some(runtime.base + time.elapsed());
            let start = Instant::now();
            let output = runtime.ctx.frame(&mut target, &mut user.0);
            let frame_time = start.elapsed();

            let snapshot = target.snapshot();
            let handle = images.add(image_from_snapshot(snapshot, true));
            let last_pixels = snapshot.pixels.clone();

            for (mut image_node, mut node) in &mut panels {
                image_node.image = handle.clone();
                node.width = percent(100.0);
                node.height = percent(100.0);
            }
            images.remove(&runtime.image);

            runtime.target = target;
            runtime.image = handle.clone();
            runtime.logical_size = size;
            runtime.scale = scale;
            runtime.transparent = true;
            runtime.last_pixels = last_pixels;
            commands.insert_resource(CpuiTexture(handle));

            (output, frame_time, true)
        } else {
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
            // background; swap to a contrasting background for one frame, then
            // draw the real theme. The second frame also completes CPUI's
            // double-buffered presentation.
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

            let handle = images.add(image_from_snapshot(target.snapshot(), false));
            for (mut image_node, mut node) in &mut panels {
                image_node.image = handle.clone();
                node.width = px(width);
                node.height = percent(100.0);
            }
            images.remove(&runtime.image);

            runtime.target = target;
            runtime.image = handle.clone();
            runtime.logical_size = size;
            runtime.scale = scale;
            runtime.transparent = false;
            runtime.last_pixels.clear();
            commands.insert_resource(CpuiTexture(handle));

            (output, frame_time, true)
        }
    } else {
        runtime.ctx.input.time = Some(runtime.base + time.elapsed());
        let start = Instant::now();
        let output = runtime.ctx.frame(&mut runtime.target, &mut user.0);
        (output, start.elapsed(), false)
    };

    let start = Instant::now();
    let mut uploaded_bytes = 0u64;
    if runtime.transparent {
        // The transparent path has no damage rectangles and always redraws.
        // Compare the snapshot to the previous one so idle frames skip the
        // unpremultiply and texture upload.
        if output.drawn && !freshly_uploaded {
            let snapshot = runtime.target.snapshot();
            if snapshot.pixels != runtime.last_pixels {
                if perf.dirty_stats
                    && let Some((x0, y0, x1, y1)) =
                        dirty_bounds(&runtime.last_pixels, &snapshot.pixels, snapshot.width)
                {
                    let bbox_area = u64::from(x1 - x0 + 1) * u64::from(y1 - y0 + 1);
                    let full_area = u64::from(snapshot.width) * u64::from(snapshot.height);
                    perf.record_dirty_bbox(bbox_area, full_area);
                }

                runtime.last_pixels.clear();
                runtime.last_pixels.extend_from_slice(&snapshot.pixels);

                if let Some(mut image) = images.get_mut(&runtime.image) {
                    let expected = (snapshot.width, snapshot.height);
                    let actual = (
                        image.texture_descriptor.size.width,
                        image.texture_descriptor.size.height,
                    );
                    if expected == actual {
                        let data = image.data.get_or_insert_with(Vec::new);
                        write_pixels(data, &snapshot.pixels, true);
                        uploaded_bytes = data.len() as u64;
                    } else {
                        warn!("cpui: transparent snapshot size changed; waiting for resize");
                    }
                }
            }
        }
    } else if output.damaged > 0.0 && !freshly_uploaded {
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
                write_pixels(data, &snapshot.pixels, false);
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
