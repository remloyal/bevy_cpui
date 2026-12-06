use std::sync::{Arc, LazyLock};
use std::time::Instant;

use bevy::app::{App, AppExit};
use bevy::asset::{Assets, Handle, RenderAssetUsages};
use bevy::clipboard::Clipboard;
use bevy::ecs::change_detection::{DetectChanges, DetectChangesMut};
use bevy::ecs::prelude::{Commands, Entity, Local, Query, Res, ResMut};
use bevy::image::{Image, ImageSampler};
use bevy::log::warn;
use bevy::math::{UVec2, Vec2};
use bevy::prelude::{ImageNode, IntoScheduleConfigs, NonSendMut, Resource, With};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    Extent3d, Origin3d, TexelCopyBufferLayout, TextureDimension, TextureFormat,
};
use bevy::render::renderer::RenderQueue;
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::time::{Real, Time};
use bevy::ui::{Node, percent, px};
use bevy::window::{CursorIcon, PrimaryWindow, Window};

use crate::config::{CpuiAppearance, CpuiConfig, CpuiDirty, CpuiPerf, CpuiSurface};
use crate::convert;
use crate::node::CpuiPanel;
use crate::runtime::{CpuiApp, CpuiRuntime, CpuiTexture};

/// One dirty rectangle of a CPUI image, handed to the render world so it can
/// update the texture in place.
#[derive(Clone)]
pub(crate) struct CpuiPatchItem {
    pub image: Handle<Image>,
    pub origin: UVec2,
    pub size: UVec2,
    /// Shared with the render world, so extracting the resource does not copy it.
    pub data: Arc<[u8]>,
}

/// The dirty rectangles queued by one upload path.
///
/// The panel and the cards keep separate batches: they send at different points of the
/// schedule, and a full-image update on one path must not discard the other path's patches.
#[derive(Clone, Default)]
pub(crate) struct CpuiPatchBatch {
    pub items: Vec<CpuiPatchItem>,
    /// The batch is flushed once per serial, even if the render world runs it several times.
    pub serial: u64,
}

impl CpuiPatchBatch {
    /// Drops the pending rectangles without rewinding the serial.
    ///
    /// `flush_cpui_patch` skips a serial it already wrote, so resetting the serial here could
    /// make the next batch equal to the last one and never reach the textures.
    pub(crate) fn clear(&mut self) {
        self.items.clear();
    }

    /// Replaces the queued rectangles and advances the serial.
    pub(crate) fn send(&mut self, items: Vec<CpuiPatchItem>) {
        debug_assert!(
            !items.is_empty(),
            "a patch batch carries at least one rectangle"
        );
        self.items = items;
        self.serial = self.serial.wrapping_add(1).max(1);
    }
}

/// The patch batches extracted into the render world.
#[derive(Resource, Clone, ExtractResource, Default)]
#[extract_app(RenderApp)]
pub(crate) struct CpuiPatch {
    /// Rectangles queued by the flat panel path.
    pub panel: CpuiPatchBatch,
    /// Rectangles queued by the card path.
    pub cards: CpuiPatchBatch,
}

/// Registers the patch extraction and flush systems once for both plugins.
///
/// The plugins call this from `build`, when the `RenderApp` already exists, so
/// add them after `DefaultPlugins` (which adds `RenderPlugin`).
///
/// Adding the same extract or flush system twice would make the schedules
/// ambiguous, so whichever plugin is built first owns the registration.
pub(crate) fn register_patch_pipeline(app: &mut App) {
    // The systems need the `RenderApp`. Do not mark the extract plugin as added
    // before it exists, so a later, correctly ordered plugin can still register.
    app.init_resource::<CpuiPatch>();
    if app.get_sub_app(RenderApp).is_none() {
        warn!(
            "cpui: the RenderApp is not available; add the CPUI plugin after DefaultPlugins \
             so the texture patch pipeline can be registered"
        );
        return;
    }
    if app.is_plugin_added::<ExtractResourcePlugin<CpuiPatch>>() {
        return;
    }
    app.add_plugins(ExtractResourcePlugin::<CpuiPatch>::default());
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app.add_systems(Render, flush_cpui_patch.in_set(RenderSystems::Queue));
    }
}

/// Writes the extracted dirty rectangles into the existing GPU textures.
pub(crate) fn flush_cpui_patch(
    patch: Res<CpuiPatch>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    queue: Res<RenderQueue>,
    mut last_panel_serial: Local<u64>,
    mut last_card_serial: Local<u64>,
) {
    flush_patch_batch(&patch.panel, &gpu_images, &queue, &mut last_panel_serial);
    flush_patch_batch(&patch.cards, &gpu_images, &queue, &mut last_card_serial);
}

/// Writes one batch's rectangles and marks it flushed when every texture was available.
fn flush_patch_batch(
    batch: &CpuiPatchBatch,
    gpu_images: &RenderAssets<GpuImage>,
    queue: &RenderQueue,
    last_serial: &mut u64,
) {
    if batch.serial == 0 || batch.serial == *last_serial || batch.items.is_empty() {
        return;
    }
    let mut wrote = false;
    let mut missing = false;
    for item in &batch.items {
        if item.size == UVec2::ZERO || item.data.is_empty() {
            continue;
        }
        let Some(gpu) = gpu_images.get(item.image.id()) else {
            // The texture is not prepared yet; keep the batch for the next frame so the
            // rectangles are not lost.
            missing = true;
            continue;
        };

        let mut destination = gpu.texture.as_image_copy();
        destination.origin = Origin3d {
            x: item.origin.x,
            y: item.origin.y,
            z: 0,
        };
        queue.write_texture(
            destination,
            item.data.as_ref(),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(item.size.x * 4),
                rows_per_image: Some(item.size.y),
            },
            Extent3d {
                width: item.size.x,
                height: item.size.y,
                depth_or_array_layers: 1,
            },
        );
        wrote = true;
    }
    if wrote && !missing {
        *last_serial = batch.serial;
    }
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
    data.resize(pixels.len() * 4, 0);

    if transparent {
        let (out, _) = data.as_chunks_mut::<4>();
        for (out, &pixel) in out.iter_mut().zip(pixels) {
            let a = (pixel >> 24) & 0xff;
            let r = (pixel >> 16) & 0xff;
            let g = (pixel >> 8) & 0xff;
            let b = pixel & 0xff;
            // Most overlay pixels are either fully transparent (empty) or
            // fully opaque (widgets); avoid the table lookup in those cases.
            let (r, g, b) = match a {
                0 => (0, 0, 0),
                255 => (r, g, b),
                _ => (
                    unpremultiply(r, a),
                    unpremultiply(g, a),
                    unpremultiply(b, a),
                ),
            };
            out.copy_from_slice(&[b as u8, g as u8, r as u8, a as u8]);
        }
    } else {
        let (out, _) = data.as_chunks_mut::<4>();
        for (out, &pixel) in out.iter_mut().zip(pixels) {
            out.copy_from_slice(&(pixel | 0xFF00_0000).to_le_bytes());
        }
    }
}

/// `channel * 255 / alpha`, rounded, for every alpha a premultiplied pixel can have.
///
/// Recovering straight alpha divides per channel; a table replaces those divisions with a
/// 64 KiB lookup, which matters when a dialog scrim makes the whole window semi-transparent.
static UNPREMULTIPLY: LazyLock<[[u8; 256]; 256]> = LazyLock::new(|| {
    let mut table = [[0u8; 256]; 256];
    for alpha in 1..=255u32 {
        for channel in 0..=255u32 {
            let straight = (channel * 255 + alpha / 2) / alpha;
            table[alpha as usize][channel as usize] = straight.min(255) as u8;
        }
    }
    table
});

fn unpremultiply(channel: u32, alpha: u32) -> u32 {
    u32::from(UNPREMULTIPLY[alpha as usize][channel as usize])
}

/// Converts one premultiplied `0xAARRGGBB` pixel to straight-alpha BGRA.
pub(crate) fn straight_bgra(pixel: u32) -> [u8; 4] {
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

#[allow(clippy::too_many_arguments)]
fn write_pixel_rect_with(
    data: &mut [u8],
    stride: usize,
    dst_x: usize,
    dst_y: usize,
    pixels: &[u32],
    src_width: usize,
    rect: (u32, u32, u32, u32),
    convert: impl Fn(u32) -> [u8; 4],
) {
    let (x0, y0, x1, y1) = rect;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let i = (dst_y + (y - y0) as usize) * stride + (dst_x + (x - x0) as usize) * 4;
            let pixel = pixels[y as usize * src_width + x as usize];
            data[i..i + 4].copy_from_slice(&convert(pixel));
        }
    }
}

/// Writes a transparent snapshot rectangle into a BGRA buffer at `(dst_x, dst_y)`.
pub(crate) fn write_pixel_rect(
    data: &mut [u8],
    stride: usize,
    dst_x: usize,
    dst_y: usize,
    pixels: &[u32],
    src_width: usize,
    rect: (u32, u32, u32, u32),
) {
    write_pixel_rect_with(
        data,
        stride,
        dst_x,
        dst_y,
        pixels,
        src_width,
        rect,
        straight_bgra,
    );
}

/// Writes an opaque snapshot rectangle into a BGRA buffer.
///
/// Opaque targets already carry full alpha, so the conversion only forces it and swaps
/// the channels; no unpremultiply is involved.
fn write_opaque_pixel_rect(
    data: &mut [u8],
    pixels: &[u32],
    src_width: usize,
    rect: (u32, u32, u32, u32),
) {
    let width = (rect.2 - rect.0 + 1) as usize;
    write_pixel_rect_with(data, width * 4, 0, 0, pixels, src_width, rect, |pixel| {
        (pixel | 0xFF00_0000).to_le_bytes()
    });
}

/// Above this share of the window, rewriting the whole image beats a patch.
pub(crate) const FULL_UPDATE_PERCENT: u64 = 60;

/// Whether CPUI's declared damage already covers enough of the surface that the pixel diff
/// cannot lead anywhere but the whole-image path.
pub(crate) fn damage_covers_most(damaged: f32, logical_area: f32) -> bool {
    damaged > 0.0 && damaged * 100.0 >= logical_area * FULL_UPDATE_PERCENT as f32
}

/// Bounding box of differing pixels, in physical pixels, inclusive.
pub(crate) fn dirty_bounds(prev: &[u32], next: &[u32], width: u32) -> Option<(u32, u32, u32, u32)> {
    let w = width as usize;
    if w == 0 || prev.len() != next.len() || !prev.len().is_multiple_of(w) {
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

/// Host-side reasons to render a frame even when CPUI is settled.
#[derive(Clone, Copy, Default)]
struct FrameSignals {
    /// CPUI-relevant input changed this frame.
    input_dirty: bool,
    /// A system mutated `CpuiApp<A>`.
    app_changed: bool,
    /// `CpuiAppearance` changed and must be applied.
    appearance_changed: bool,
    /// `CpuiDirty` was marked, for example by the CPUI waker.
    external_dirty: bool,
    /// The previous CPUI frame asked to be drawn again.
    last_repaint: bool,
    /// A timed redraw requested by CPUI is due.
    wake_due: bool,
    /// A different widget (or scroll area) is under the pointer.
    hover_changed: bool,
}

impl FrameSignals {
    fn needs_frame(self) -> bool {
        self.input_dirty
            || self.app_changed
            || self.appearance_changed
            || self.external_dirty
            || self.last_repaint
            || self.wake_due
            || self.hover_changed
    }
}

/// Puts back the cursor the host had before CPUI replaced it.
///
/// Called when the pointer leaves the panel, including on a skipped idle frame:
/// a widget can disappear under a stationary pointer without any input signal.
fn restore_saved_cursor(commands: &mut Commands, runtime: &mut CpuiRuntime, window_entity: Entity) {
    let Some(saved) = runtime.cursor_saved.take() else {
        return;
    };
    match saved {
        Some(icon) => {
            commands.entity(window_entity).insert(icon);
        }
        None => {
            commands.entity(window_entity).remove::<CursorIcon>();
        }
    }
    runtime.cursor = None;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_cpui<A>(
    mut commands: Commands,
    mut runtime: Option<NonSendMut<CpuiRuntime>>,
    mut user: ResMut<CpuiApp<A>>,
    mut images: ResMut<Assets<Image>>,
    mut panels: Query<(&mut ImageNode, &mut Node), With<CpuiPanel>>,
    mut windows: Query<(Entity, &mut Window, Option<&CursorIcon>), With<PrimaryWindow>>,
    config: Res<CpuiConfig>,
    appearance: Res<CpuiAppearance>,
    dirty: Res<CpuiDirty>,
    mut perf: ResMut<CpuiPerf>,
    mut patch: ResMut<CpuiPatch>,
    mut clipboard: Option<ResMut<Clipboard>>,
    time: Res<Time<Real>>,
) where
    A: cpui::App + Send + Sync + 'static,
{
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    let dirty_frame = dirty.take();
    let Ok((window_entity, mut window, existing_cursor)) = windows.single_mut() else {
        return;
    };

    let transparent = matches!(config.surface, CpuiSurface::FullWindow);
    // A runtime-surface change needs the same rebuild as a resize: the target,
    // the panel node and the theme's background alpha all depend on it.
    let surface_changed = runtime.transparent != transparent;
    if appearance.is_changed() || surface_changed {
        appearance.apply(&mut runtime.ctx, transparent);
    }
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

    let resized = surface_changed
        || (runtime.logical_size - size).abs().max_element() > 0.01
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
            patch.panel.clear();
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
            let real_theme = *runtime.ctx.theme();
            let mut contrast = real_theme;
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
            patch.panel.clear();
            commands.insert_resource(CpuiTexture(handle));

            (output, frame_time, true)
        }
    } else {
        // Skip `Context::frame` when CPUI is settled and no host-side dirty
        // signal is pending. The transparent path would still run the UI passes
        // and layout even when upstream skips rasterization.
        let now = runtime.base + time.elapsed();
        // `CpuiConfig::idle_skip` is read every frame so a host can toggle it;
        // the runtime flag only carries the `CPUI_IDLE_SKIP` fallback.
        let idle_skip = config.idle_skip || runtime.idle_skip;
        let draw = !idle_skip
            || FrameSignals {
                input_dirty: runtime.input_dirty,
                app_changed: user.is_changed(),
                appearance_changed: appearance.is_changed(),
                external_dirty: dirty_frame,
                last_repaint: runtime.last_repaint,
                wake_due: runtime.last_wake.is_some_and(|wake| now >= wake),
                hover_changed: runtime.ctx.hover_changed(),
            }
            .needs_frame();
        if !draw {
            runtime.input_dirty = false;
            if !runtime.pointer_over_ui && !runtime.primary_down {
                restore_saved_cursor(&mut commands, runtime, window_entity);
            }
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
            // CPUI already knows which paint rectangles changed. When they cover most of the
            // surface, skip the full-frame diff: the whole-image path below wins anyway.
            let full = (
                0,
                0,
                snapshot.width.saturating_sub(1),
                snapshot.height.saturating_sub(1),
            );
            let rect = if damage_covers_most(
                output.damaged,
                runtime.logical_size.x * runtime.logical_size.y,
            ) {
                Some(full)
            } else {
                dirty_bounds(&runtime.last_pixels, &snapshot.pixels, snapshot.width)
            };
            if let Some(rect) = rect {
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
                // A patch costs more per pixel than a full rewrite (it also mirrors the
                // image and shares its buffer), so past a share of the window the full
                // path wins; at 2K the two meet around 60%.
                if bbox_area * 100 >= full_area * FULL_UPDATE_PERCENT {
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
                    // Drop a batch the render world has not applied yet: resetting the serial
                    // could make the next batch reuse the last flushed serial and be skipped.
                    patch.panel.clear();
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

                    patch.panel.send(vec![CpuiPatchItem {
                        image: runtime.image.clone(),
                        origin: UVec2::new(x0, y0),
                        size: UVec2::new(width as u32, height as u32),
                        data: Arc::from(runtime.patch_data.as_slice()),
                    }]);
                } else {
                    warn!("cpui: transparent snapshot size changed; waiting for resize");
                }
            }
        }
    } else if output.damaged > 0.0 && !freshly_uploaded {
        let snapshot = runtime.target.snapshot();
        let expected = (snapshot.width, snapshot.height);
        let actual = images.get(&runtime.image).map(|image| {
            (
                image.texture_descriptor.size.width,
                image.texture_descriptor.size.height,
            )
        });
        if actual != Some(expected) {
            warn!("cpui: snapshot size {expected:?} does not match image {actual:?}");
        } else {
            let full_area = u64::from(snapshot.width) * u64::from(snapshot.height);
            let full = (
                0,
                0,
                snapshot.width.saturating_sub(1),
                snapshot.height.saturating_sub(1),
            );
            // The mirror is empty after startup and after a resize; the first damaged
            // frame seeds it with a full upload. Afterwards only dirty rectangles go out.
            let rect = if runtime.last_pixels.len() != snapshot.pixels.len()
                || damage_covers_most(
                    output.damaged,
                    runtime.logical_size.x * runtime.logical_size.y,
                ) {
                Some(full)
            } else {
                dirty_bounds(&runtime.last_pixels, &snapshot.pixels, snapshot.width)
            };
            if let Some(rect) = rect {
                let bbox_area = u64::from(rect.2 - rect.0 + 1) * u64::from(rect.3 - rect.1 + 1);
                if perf.dirty_stats {
                    perf.record_dirty_bbox(bbox_area, full_area);
                }
                // Past a share of the surface a normal full-image update is cheaper than a
                // patch: it avoids the patch buffer and the extra copies.
                if bbox_area * 100 >= full_area * FULL_UPDATE_PERCENT {
                    if let Some(mut image) = images.get_mut(&runtime.image) {
                        let data = image.data.get_or_insert_with(Vec::new);
                        write_pixels(data, &snapshot.pixels, false);
                        uploaded_bytes = data.len() as u64;
                    }
                    runtime.last_pixels.clear();
                    runtime.last_pixels.extend_from_slice(&snapshot.pixels);
                    patch.panel.clear();
                } else {
                    let (x0, y0, x1, y1) = rect;
                    let width = (x1 - x0 + 1) as usize;
                    let height = (y1 - y0 + 1) as usize;

                    runtime.patch_data.clear();
                    runtime.patch_data.resize(width * height * 4, 0);
                    write_opaque_pixel_rect(
                        &mut runtime.patch_data,
                        &snapshot.pixels,
                        snapshot.width as usize,
                        rect,
                    );
                    uploaded_bytes = runtime.patch_data.len() as u64;

                    // Keep the CPU-side image current without a full asset re-upload.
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
                        let start = y as usize * stride + x0 as usize;
                        let end = start + width;
                        runtime.last_pixels[start..end]
                            .copy_from_slice(&snapshot.pixels[start..end]);
                    }

                    patch.panel.send(vec![CpuiPatchItem {
                        image: runtime.image.clone(),
                        origin: UVec2::new(x0, y0),
                        size: UVec2::new(width as u32, height as u32),
                        data: Arc::from(runtime.patch_data.as_slice()),
                    }]);
                }
            }
        }
    }
    let copy_time = start.elapsed();

    if let Some(title) = &output.title
        && window.title != *title
    {
        window.title.clone_from(title);
    }
    let cursor_active = runtime.pointer_over_ui || runtime.primary_down;
    if cursor_active {
        let icon = convert::cursor_icon(output.cursor);
        if runtime.cursor != Some(icon) {
            if runtime.cursor_saved.is_none() {
                runtime.cursor_saved = Some(existing_cursor.cloned());
            }
            runtime.cursor = Some(icon);
            commands
                .entity(window_entity)
                .insert(CursorIcon::System(icon));
        }
    } else {
        restore_saved_cursor(&mut commands, runtime, window_entity);
    }
    runtime.text_focus = output.ime;

    // The window's input method follows CPUI's text focus. It is only switched off again when
    // the plugin was the one that switched it on, so an app's own IME setting survives.
    if runtime.text_focus && !window.ime_enabled {
        window.ime_enabled = true;
        runtime.ime_owned = true;
    } else if !runtime.text_focus && runtime.ime_owned {
        window.ime_enabled = false;
        runtime.ime_owned = false;
    }
    if let Some(area) = output.ime_area {
        // The surface sits at the window's origin, so CPUI's logical pixels are the window's.
        let position = Vec2::new(area.x, area.y);
        if window.ime_position != position {
            window.ime_position = position;
        }
    }

    // Copied or cut text goes to the system clipboard.
    if let Some(text) = &output.clipboard
        && let Some(clipboard) = clipboard.as_mut()
        && let Err(error) = clipboard.set_text(text.as_str())
    {
        warn!("cpui: failed to write the clipboard: {error}");
    }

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

#[cfg(test)]
mod tests {
    use super::{
        CpuiPatch, CpuiPatchBatch, CpuiPatchItem, FrameSignals, damage_covers_most, dirty_bounds,
        straight_bgra, unpremultiply, write_opaque_pixel_rect, write_pixel_rect, write_pixels,
    };
    use bevy::asset::Handle;
    use bevy::math::UVec2;
    use std::sync::Arc;

    fn item(origin: UVec2, size: UVec2) -> CpuiPatchItem {
        CpuiPatchItem {
            image: Handle::default(),
            origin,
            size,
            data: Arc::from([0u8; 4]),
        }
    }

    #[test]
    fn clearing_a_patch_keeps_the_serial() {
        let mut patch = CpuiPatchBatch {
            items: vec![item(UVec2::new(1, 2), UVec2::new(2, 2))],
            serial: 7,
        };
        patch.clear();
        assert_eq!(patch.serial, 7);
        assert!(patch.items.is_empty());
    }

    #[test]
    fn sending_a_batch_replaces_the_items_and_advances_the_serial() {
        let mut patch = CpuiPatchBatch::default();
        patch.send(vec![item(UVec2::ZERO, UVec2::new(1, 1))]);
        patch.send(vec![
            item(UVec2::new(1, 0), UVec2::new(2, 1)),
            item(UVec2::new(0, 1), UVec2::new(1, 2)),
        ]);
        assert_eq!(patch.serial, 2);
        assert_eq!(patch.items.len(), 2);
        assert_eq!(patch.items[0].origin, UVec2::new(1, 0));
    }

    #[test]
    fn panel_and_card_batches_advance_independently() {
        let mut patch = CpuiPatch::default();
        patch.panel.send(vec![item(UVec2::ZERO, UVec2::new(1, 1))]);
        patch.cards.send(vec![item(UVec2::ZERO, UVec2::new(2, 2))]);
        patch.panel.send(vec![item(UVec2::ZERO, UVec2::new(1, 1))]);
        assert_eq!(patch.panel.serial, 2);
        assert_eq!(patch.cards.serial, 1);

        patch.cards.clear();
        assert_eq!(patch.cards.serial, 1);
        assert!(patch.cards.items.is_empty());
        assert_eq!(patch.panel.items.len(), 1);
    }

    #[test]
    fn declared_damage_skips_the_diff_past_the_full_update_share() {
        assert!(damage_covers_most(600.0, 1000.0));
        assert!(damage_covers_most(1200.0, 1000.0));
        assert!(!damage_covers_most(599.0, 1000.0));
        assert!(!damage_covers_most(0.0, 1000.0));
    }

    #[test]
    fn dirty_bounds_is_none_for_identical_frames() {
        let pixels = vec![0x1122_3344u32; 4 * 3];
        assert_eq!(dirty_bounds(&pixels, &pixels, 4), None);
    }

    #[test]
    fn dirty_bounds_covers_one_changed_pixel() {
        let mut next = vec![0u32; 4 * 3];
        next[4 + 2] = 0xffff_ffff;
        assert_eq!(dirty_bounds(&[0u32; 4 * 3], &next, 4), Some((2, 1, 2, 1)));
    }

    #[test]
    fn dirty_bounds_spans_rows_and_columns() {
        let prev = vec![0u32; 4 * 3];
        let mut next = prev.clone();
        next[2] = 1;
        next[9] = 1;
        assert_eq!(dirty_bounds(&prev, &next, 4), Some((1, 0, 2, 2)));
    }

    #[test]
    fn dirty_bounds_rejects_mismatched_buffers() {
        let prev = vec![0u32; 4];
        let next = vec![0u32; 8];
        assert_eq!(dirty_bounds(&prev, &next, 4), None);
        assert_eq!(dirty_bounds(&prev, &prev, 0), None);
        assert_eq!(dirty_bounds(&prev, &prev, 3), None);
    }

    #[test]
    fn opaque_pixels_become_bgra_with_full_alpha() {
        let mut data = Vec::new();
        write_pixels(&mut data, &[0x0012_3456], false);
        assert_eq!(data, vec![0x56, 0x34, 0x12, 0xff]);
    }

    #[test]
    fn an_opaque_rect_writes_forced_alpha_bgra() {
        let source = [0x0012_3456u32, 0x00ff_ffff, 0x0000_0000, 0x0011_2233];
        let mut data = vec![0u8; 2 * 2 * 4];
        write_opaque_pixel_rect(&mut data, &source, 2, (1, 0, 1, 1));
        assert_eq!(&data[0..4], &[0xff, 0xff, 0xff, 0xff]);
        assert_eq!(&data[4..8], &[0x33, 0x22, 0x11, 0xff]);
        // Pixels outside the rectangle stay untouched.
        assert_eq!(&data[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn transparent_pixels_are_unpremultiplied() {
        let mut data = Vec::new();
        // Premultiplied red at 50% alpha, clear, and opaque blue.
        write_pixels(&mut data, &[0x8080_0000, 0x0012_3456, 0xff00_00ff], true);
        assert_eq!(&data[0..4], &[0, 0, 255, 128]);
        assert_eq!(&data[4..8], &[0, 0, 0, 0]);
        assert_eq!(&data[8..12], &[255, 0, 0, 255]);
    }

    #[test]
    fn a_patch_copies_its_window_with_the_destination_stride() {
        let source = [
            0xff00_0001u32,
            0xff00_0002,
            0xff00_0003,
            0xff00_0004,
            0xff00_0005,
            0xff00_0006,
        ];
        let mut data = vec![0u8; 4 * 4 * 4];
        write_pixel_rect(&mut data, 16, 1, 1, &source, 3, (1, 0, 2, 1));
        // Row 0 of the patch lands at `(1, 1)` and row 1 at `(1, 2)`.
        assert_eq!(&data[16 + 4..16 + 8], &[0x02, 0x00, 0x00, 0xff]);
        assert_eq!(&data[16 + 8..16 + 12], &[0x03, 0x00, 0x00, 0xff]);
        assert_eq!(&data[2 * 16 + 4..2 * 16 + 8], &[0x05, 0x00, 0x00, 0xff]);
        assert_eq!(&data[2 * 16 + 8..2 * 16 + 12], &[0x06, 0x00, 0x00, 0xff]);
        // Pixels outside the patch stay untouched.
        assert_eq!(&data[0..4], &[0, 0, 0, 0]);
        assert_eq!(&data[16..20], &[0, 0, 0, 0]);
    }

    #[test]
    fn the_unpremultiply_table_matches_the_division() {
        for alpha in 1..=255u32 {
            for channel in 0..=255u32 {
                let expected = ((channel * 255 + alpha / 2) / alpha).min(255);
                assert_eq!(
                    unpremultiply(channel, alpha),
                    expected,
                    "alpha={alpha} channel={channel}"
                );
            }
        }
        assert_eq!(unpremultiply(128, 0), 0);
    }

    #[test]
    fn straight_alpha_handles_the_extremes() {
        assert_eq!(straight_bgra(0x0012_3456), [0, 0, 0, 0]);
        assert_eq!(straight_bgra(0xff12_3456), [0x56, 0x34, 0x12, 0xff]);
        assert_eq!(straight_bgra(0x8012_3456), [0xab, 0x68, 0x24, 0x80]);
    }

    #[test]
    fn idle_needs_no_frame_without_signals() {
        assert!(!FrameSignals::default().needs_frame());
    }

    #[test]
    fn each_signal_alone_needs_a_frame() {
        let cases = [
            FrameSignals {
                input_dirty: true,
                ..default_signals()
            },
            FrameSignals {
                app_changed: true,
                ..default_signals()
            },
            FrameSignals {
                appearance_changed: true,
                ..default_signals()
            },
            FrameSignals {
                external_dirty: true,
                ..default_signals()
            },
            FrameSignals {
                last_repaint: true,
                ..default_signals()
            },
            FrameSignals {
                wake_due: true,
                ..default_signals()
            },
            FrameSignals {
                hover_changed: true,
                ..default_signals()
            },
        ];
        for case in cases {
            assert!(case.needs_frame());
        }
    }

    fn default_signals() -> FrameSignals {
        FrameSignals::default()
    }
}
