use std::sync::{Arc, LazyLock};
use std::time::Instant;

use bevy::app::AppExit;
use bevy::asset::{Assets, Handle, RenderAssetUsages};
use bevy::clipboard::Clipboard;
use bevy::ecs::change_detection::{DetectChanges, DetectChangesMut};
use bevy::ecs::prelude::{Commands, Entity, Local, Query, Res, ResMut};
use bevy::image::{Image, ImageSampler};
use bevy::log::warn;
use bevy::math::{UVec2, Vec2};
use bevy::prelude::{ImageNode, NonSendMut, Resource, With};
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    Extent3d, Origin3d, TexelCopyBufferLayout, TextureDimension, TextureFormat,
};
use bevy::render::renderer::RenderQueue;
use bevy::render::texture::GpuImage;
use bevy::time::{Real, Time};
use bevy::ui::{Node, percent, px};
use bevy::window::{CursorIcon, PrimaryWindow, Window};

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
    /// Shared with the render world, so extracting the resource does not copy it.
    pub data: Arc<[u8]>,
    pub serial: u64,
}

impl Default for CpuiPatch {
    fn default() -> Self {
        Self {
            image: Handle::default(),
            origin: UVec2::ZERO,
            size: UVec2::ZERO,
            data: Arc::default(),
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
        patch.data.as_ref(),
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

/// Above this share of the window, rewriting the whole image beats a patch.
const FULL_UPDATE_PERCENT: u64 = 60;

/// Bounding box of differing pixels, in physical pixels, inclusive.
fn dirty_bounds(prev: &[u32], next: &[u32], width: u32) -> Option<(u32, u32, u32, u32)> {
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

#[allow(clippy::too_many_arguments)]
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
    mut clipboard: Option<ResMut<Clipboard>>,
    time: Res<Time<Real>>,
) where
    A: cpui::App + Send + Sync + 'static,
{
    let Some(runtime) = runtime.as_deref_mut() else {
        return;
    };
    if appearance.is_changed() {
        appearance.apply(&mut runtime.ctx, runtime.transparent);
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
            patch.data = Arc::default();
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
            patch.size = UVec2::ZERO;
            patch.data = Arc::default();
            commands.insert_resource(CpuiTexture(handle));

            (output, frame_time, true)
        }
    } else {
        // Skip `Context::frame` when CPUI is settled and no host-side dirty
        // signal is pending. The transparent path would still run the UI passes
        // and layout even when upstream skips rasterization.
        let now = runtime.base + time.elapsed();
        let draw = !runtime.idle_skip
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
                    patch.serial = 0;
                    patch.data = Arc::default();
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
                    patch.data = Arc::from(runtime.patch_data.as_slice());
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

    if let Some(title) = &output.title
        && window.title != *title
    {
        window.title.clone_from(title);
    }
    let icon = convert::cursor_icon(output.cursor);
    if runtime.cursor != Some(icon) {
        runtime.cursor = Some(icon);
        commands
            .entity(window_entity)
            .insert(CursorIcon::System(icon));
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
        FrameSignals, dirty_bounds, straight_bgra, unpremultiply, write_pixel_rect, write_pixels,
    };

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
