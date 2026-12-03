use std::time::Instant;

use bevy::app::AppExit;
use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    Extent3d, Origin3d, TexelCopyBufferLayout, TextureDimension, TextureFormat,
};
use bevy::render::renderer::RenderQueue;
use bevy::render::texture::GpuImage;
use bevy::window::{CursorIcon, PrimaryWindow};

use crate::config::{CpuiAppearance, CpuiConfig, CpuiDirty, CpuiPerf, CpuiSurface};
use crate::convert;
use crate::node::CpuiPanel;
use crate::runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

/// One dirty rectangle of the CPUI image, handed to the render world so it can
/// update the texture in place.
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct CpuiPatch {
    pub image: Handle<Image>,
    pub origin: UVec2,
    pub size: UVec2,
    pub data: Vec<u8>,
    pub serial: u64,
}

impl Default for CpuiPatch {
    fn default() -> Self {
        Self {
            image: Handle::default(),
            origin: UVec2::ZERO,
            size: UVec2::ZERO,
            data: Vec::new(),
            serial: 0,
        }
    }
}

/// Writes the extracted dirty rectangle into the existing GPU texture.
pub(crate) fn flush_cpui_patch(
    patch: Res<CpuiPatch>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    queue: Res<RenderQueue>,
    mut last_serial: Local<u64>,
) {
    if patch.serial == 0 || patch.size == UVec2::ZERO || patch.serial == *last_serial {
        return;
    }
    let Some(gpu) = gpu_images.get(patch.image.id()) else {
        return;
    };

    let mut destination = gpu.texture.as_image_copy();
    destination.origin = Origin3d {
        x: patch.origin.x,
        y: patch.origin.y,
        z: 0,
    };
    queue.write_texture(
        destination,
        &patch.data,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(patch.size.x * 4),
            rows_per_image: Some(patch.size.y),
        },
        Extent3d {
            width: patch.size.x,
            height: patch.size.y,
            depth_or_array_layers: 1,
        },
    );
    *last_serial = patch.serial;
}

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

/// Converts one premultiplied `0xAARRGGBB` pixel to straight-alpha BGRA.
fn straight_bgra(pixel: u32) -> [u8; 4] {
    let a = (pixel >> 24) & 0xff;
    let r = (pixel >> 16) & 0xff;
    let g = (pixel >> 8) & 0xff;
    let b = pixel & 0xff;
    let (r, g, b) = match a {
        0 => (0, 0, 0),
        255 => (r, g, b),
        _ => (
            unpremultiply(r, a),
            unpremultiply(g, a),
            unpremultiply(b, a),
        ),
    };
    [b as u8, g as u8, r as u8, a as u8]
}

/// Writes a snapshot rectangle into a BGRA buffer at `(dst_x, dst_y)`.
fn write_pixel_rect(
    data: &mut [u8],
    stride: usize,
    dst_x: usize,
    dst_y: usize,
    pixels: &[u32],
    src_width: usize,
    rect: (u32, u32, u32, u32),
) {
    let (x0, y0, x1, y1) = rect;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let i = (dst_y + (y - y0) as usize) * stride + (dst_x + (x - x0) as usize) * 4;
            data[i..i + 4]
                .copy_from_slice(&straight_bgra(pixels[y as usize * src_width + x as usize]));
        }
    }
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
    appearance: Res<CpuiAppearance>,
    dirty: Res<CpuiDirty>,
    mut perf: ResMut<CpuiPerf>,
    mut patch: ResMut<CpuiPatch>,
    time: Res<Time<Real>>,
) where
    A: cpui::App + Send + Sync + 'static,
{
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    if appearance.is_changed() {
        appearance.apply(&mut runtime.ctx);
    }
    let dirty_frame = dirty.take();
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
            let output = runtime
                .ctx
                .frame(&mut target, &mut user.bypass_change_detection().0);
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
            patch.size = UVec2::ZERO;
            patch.data.clear();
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
            let _ = runtime
                .ctx
                .frame(&mut target, &mut user.bypass_change_detection().0);
            runtime.ctx.set_theme(real_theme);
            target.invalidate();
            let output = runtime
                .ctx
                .frame(&mut target, &mut user.bypass_change_detection().0);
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
            patch.size = UVec2::ZERO;
            patch.data.clear();
            commands.insert_resource(CpuiTexture(handle));

            (output, frame_time, true)
        }
    } else {
        // Skip `Context::frame` when CPUI is settled and no host-side dirty
        // signal is pending. The transparent path would still run the UI passes
        // and layout even when upstream skips rasterization.
        let now = runtime.base + time.elapsed();
        let draw = !runtime.idle_skip
            || runtime.input_dirty
            || user.is_changed()
            || appearance.is_changed()
            || dirty_frame
            || runtime.last_repaint
            || runtime.last_wake.is_some_and(|wake| now >= wake)
            || runtime.ctx.hover_changed();
        if !draw {
            runtime.input_dirty = false;
            perf.record_skip();
            return;
        }

        runtime.ctx.input.time = Some(now);
        let start = Instant::now();
        let output = runtime
            .ctx
            .frame(&mut runtime.target, &mut user.bypass_change_detection().0);
        (output, start.elapsed(), false)
    };

    runtime.last_repaint = output.repaint;
    runtime.last_wake = output.wake;
    runtime.input_dirty = false;

    let start = Instant::now();
    let mut uploaded_bytes = 0u64;
    if runtime.transparent {
        // Upstream reports `damaged == 0` and keeps the previous image when the
        // paints, theme and size are unchanged; otherwise it redraws the whole
        // frame. Skip the snapshot scan on unchanged frames, then upload only
        // the changed bounding box into the existing GPU texture.
        if output.drawn && output.damaged > 0.0 && !freshly_uploaded {
            let snapshot = runtime.target.snapshot();
            if let Some(rect) = dirty_bounds(&runtime.last_pixels, &snapshot.pixels, snapshot.width)
            {
                let bbox_area = u64::from(rect.2 - rect.0 + 1) * u64::from(rect.3 - rect.1 + 1);
                let full_area = u64::from(snapshot.width) * u64::from(snapshot.height);
                if perf.dirty_stats {
                    perf.record_dirty_bbox(bbox_area, full_area);
                }

                let expected = (snapshot.width, snapshot.height);
                let actual = images.get(&runtime.image).map(|image| {
                    (
                        image.texture_descriptor.size.width,
                        image.texture_descriptor.size.height,
                    )
                });
                if bbox_area * 2 >= full_area {
                    // A large change is cheaper as a normal full-image update:
                    // it avoids the patch buffer and the extra copies. Bevy
                    // re-uploads the whole texture, which is what this case
                    // needs anyway.
                    runtime.last_pixels.clear();
                    runtime.last_pixels.extend_from_slice(&snapshot.pixels);
                    if let Some(mut image) = images.get_mut(&runtime.image) {
                        if actual == Some(expected) {
                            let data = image.data.get_or_insert_with(Vec::new);
                            write_pixels(data, &snapshot.pixels, true);
                            uploaded_bytes = data.len() as u64;
                        } else {
                            warn!("cpui: transparent snapshot size changed; waiting for resize");
                        }
                    }
                    patch.serial = 0;
                    patch.data.clear();
                } else if actual == Some(expected) {
                    let (x0, y0, x1, y1) = rect;
                    let width = (x1 - x0 + 1) as usize;
                    let height = (y1 - y0 + 1) as usize;

                    runtime.patch_data.clear();
                    runtime.patch_data.reserve(width * height * 4);
                    // The patch buffer is tightly packed; `write_texture`
                    // accepts unaligned rows.
                    runtime.patch_data.resize(width * height * 4, 0);
                    write_pixel_rect(
                        &mut runtime.patch_data,
                        width * 4,
                        0,
                        0,
                        &snapshot.pixels,
                        snapshot.width as usize,
                        rect,
                    );
                    uploaded_bytes = runtime.patch_data.len() as u64;

                    // Keep the CPU-side image current without marking it
                    // modified; a full asset update would re-upload everything.
                    // Copy the already-converted patch rows instead of
                    // converting every pixel twice.
                    if let Some(image) = images.get_mut_untracked(&runtime.image)
                        && let Some(data) = image.data.as_mut()
                    {
                        let mirror_stride = snapshot.width as usize * 4;
                        let patch_stride = width * 4;
                        for (row, y) in (y0..=y1).enumerate() {
                            let src =
                                &runtime.patch_data[row * patch_stride..(row + 1) * patch_stride];
                            let start = y as usize * mirror_stride + x0 as usize * 4;
                            data[start..start + patch_stride].copy_from_slice(src);
                        }
                    }

                    // Mirror only the changed rows for the next diff.
                    let stride = snapshot.width as usize;
                    for y in y0..=y1 {
                        let src = &snapshot.pixels
                            [y as usize * stride + x0 as usize..=y as usize * stride + x1 as usize];
                        let dst = &mut runtime.last_pixels
                            [y as usize * stride + x0 as usize..=y as usize * stride + x1 as usize];
                        dst.copy_from_slice(src);
                    }

                    patch.image = runtime.image.clone();
                    patch.origin = UVec2::new(x0, y0);
                    patch.size = UVec2::new(x1 - x0 + 1, y1 - y0 + 1);
                    patch.data.clear();
                    patch.data.extend_from_slice(&runtime.patch_data);
                    patch.serial = patch.serial.wrapping_add(1).max(1);
                } else {
                    warn!("cpui: transparent snapshot size changed; waiting for resize");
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
