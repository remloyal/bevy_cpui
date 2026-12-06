use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use bevy::log::info;
use bevy::prelude::Resource;

/// Where CPUI renders and how the Bevy node displays it.
#[derive(Clone, Debug)]
pub enum CpuiSurface {
    /// Opaque sidebar of `width` logical pixels on the left.
    Panel { width: f32 },
    /// Full-window transparent overlay.
    ///
    /// Requires `cpui` with transparent offscreen support (available since
    /// 0.1.4). The interface background must be transparent; the 3D scene
    /// shows through pixels with zero alpha.
    FullWindow,
}

/// Settings for [`CpuiPlugin`](crate::CpuiPlugin).
#[derive(Resource, Clone)]
pub struct CpuiConfig {
    /// Panel or full-window overlay.
    pub surface: CpuiSurface,
    /// Initial CPUI theme used to build the first context.
    ///
    /// Runtime theme changes go through [`CpuiAppearance`].
    pub theme: cpui::Theme,
    /// Render at this scale instead of the window's scale factor.
    ///
    /// The texture is still displayed at logical size, so lowering this trades
    /// sharpness for CPU time and upload bandwidth.
    pub scale_override: Option<f32>,
    /// Forward keyboard input while the pointer is over painted UI.
    ///
    /// Disable this for HUD cards so that hovering a card does not steal
    /// application shortcuts; text fields still receive keyboard input through
    /// `text_focus`.
    pub keyboard_over_pointer: bool,
    /// Skip `Context::frame` while CPUI is settled and nothing changed.
    ///
    /// Input, appearance changes, a marked [`CpuiDirty`], a CPUI repaint request
    /// and a due timed redraw still force a frame. Read every frame, so a host
    /// can toggle it at runtime. Leave this off while the UI reads a clock or
    /// another resource the plugin cannot see changing.
    pub idle_skip: bool,
    /// Log average frame/copy/upload timings every two seconds.
    pub log_perf: bool,
}

impl Default for CpuiConfig {
    fn default() -> Self {
        Self {
            surface: CpuiSurface::Panel { width: 360.0 },
            theme: cpui::Theme::dark(),
            scale_override: None,
            keyboard_over_pointer: true,
            idle_skip: false,
            log_perf: true,
        }
    }
}

/// Light/dark themes and the appearance policy shared by the CPUI context.
///
/// Any system may mutate this resource; the render system applies it before
/// the next frame and forces that frame even when idle skipping is enabled.
#[derive(Resource, Clone)]
pub struct CpuiAppearance {
    pub light: cpui::Theme,
    pub dark: cpui::Theme,
    pub mode: cpui::Appearance,
    /// Used when `mode` is [`cpui::Appearance::System`].
    pub system_dark: bool,
}

impl CpuiAppearance {
    /// Applies both themes and the appearance policy to `ctx`.
    ///
    /// A transparent surface gets themes whose background has zero alpha, so an app that paints
    /// `theme.background` at its root leaves the scene visible.
    pub(crate) fn apply(&self, ctx: &mut cpui::Context, transparent: bool) {
        let mut light = self.light;
        let mut dark = self.dark;
        if transparent {
            light.background = light.background.alpha(0.0);
            dark.background = dark.background.alpha(0.0);
        }
        ctx.set_themes(light, dark);
        ctx.set_system_dark(self.system_dark);
        ctx.set_appearance(self.mode);
    }

    /// Starts from one theme, keeping the opposite default theme available.
    pub fn from_theme(theme: cpui::Theme) -> Self {
        let dark = theme.is_dark();
        Self {
            light: if dark { cpui::Theme::light() } else { theme },
            dark: if dark { theme } else { cpui::Theme::dark() },
            mode: if dark {
                cpui::Appearance::Dark
            } else {
                cpui::Appearance::Light
            },
            system_dark: false,
        }
    }
}

impl Default for CpuiAppearance {
    fn default() -> Self {
        Self {
            light: cpui::Theme::light(),
            dark: cpui::Theme::dark(),
            mode: cpui::Appearance::Dark,
            system_dark: false,
        }
    }
}

/// Marks the CPUI surface dirty from any system or thread.
///
/// Use this after mutating [`CpuiApp`](crate::CpuiApp) from a Bevy system, or
/// when a background task calls the `cpui::Waker`. The render system consumes
/// the flag and forces a frame even when idle skipping is enabled.
#[derive(Resource, Clone, Default)]
pub struct CpuiDirty(Arc<AtomicBool>);

impl CpuiDirty {
    pub fn mark(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_dirty(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

/// Pointer/keyboard ownership for the current frame.
///
/// `Pickable` only gates Bevy picking. Raw `ButtonInput`/keyboard systems must
/// check this resource when the CPUI overlay should own the input.
#[derive(Resource, Debug, Default)]
pub struct CpuiInputState {
    /// The pointer is over a painted CPUI pixel (or inside the panel).
    pub pointer_over_ui: bool,
    /// CPUI has text focus (`FrameOutput::ime`).
    pub text_focus: bool,
}

/// Rolling counters for the CPUI render path, logged when `CpuiConfig::log_perf` is on.
#[derive(Resource, Default)]
pub struct CpuiPerf {
    pub(crate) log_perf: bool,
    pub(crate) frames: u32,
    pub(crate) uploaded_frames: u32,
    pub(crate) frame_time: Duration,
    pub(crate) copy_time: Duration,
    pub(crate) copy_time_uploaded: Duration,
    pub(crate) uploaded_bytes: u64,
    pub(crate) damaged_area: f64,
    pub(crate) last_log: Option<Instant>,
    // Experiment: dirty bounding-box statistics from the host-side diff.
    pub(crate) dirty_stats: bool,
    pub(crate) dirty_frames: u32,
    pub(crate) dirty_bbox_area: u64,
    pub(crate) dirty_bbox_max: u64,
    pub(crate) dirty_full_area: u64,
    pub(crate) skipped_frames: u32,
    pub(crate) last_skip_log: Option<Instant>,
}

impl CpuiPerf {
    /// Records a frame where CPUI was settled and `Context::frame` was skipped.
    pub(crate) fn record_skip(&mut self) {
        self.skipped_frames += 1;
        let now = Instant::now();
        let last = *self.last_skip_log.get_or_insert(now);
        if !self.log_perf || now.duration_since(last) < Duration::from_secs(2) {
            return;
        }
        info!(
            "cpui: skipped {} idle frames (no frame rasterized)",
            self.skipped_frames
        );
        self.skipped_frames = 0;
        self.last_skip_log = Some(now);
    }
    pub(crate) fn record_dirty_bbox(&mut self, bbox_area: u64, full_area: u64) {
        self.dirty_frames += 1;
        self.dirty_bbox_area += bbox_area;
        self.dirty_bbox_max = self.dirty_bbox_max.max(bbox_area);
        self.dirty_full_area = full_area;
    }

    pub(crate) fn record(
        &mut self,
        uploaded: bool,
        frame_time: Duration,
        copy_time: Duration,
        uploaded_bytes: u64,
        damaged_area: f32,
    ) {
        self.frames += 1;
        self.uploaded_frames += u32::from(uploaded);
        self.frame_time += frame_time;
        self.copy_time += copy_time;
        if uploaded {
            self.copy_time_uploaded += copy_time;
        }
        self.uploaded_bytes += uploaded_bytes;
        self.damaged_area += f64::from(damaged_area);

        let now = Instant::now();
        let last = *self.last_log.get_or_insert(now);
        if !self.log_perf || now.duration_since(last) < Duration::from_secs(2) {
            return;
        }

        let n = f64::from(self.frames.max(1));
        let uploaded = self.uploaded_frames;
        let copy_per_upload = if uploaded > 0 {
            self.copy_time_uploaded.as_secs_f64() * 1000.0 / f64::from(uploaded)
        } else {
            0.0
        };
        info!(
            "cpui: {:.3} ms frame, {:.3} ms copy/frame ({copy_per_upload:.3} ms per upload), {:.1} MB uploaded, {} / {} frames uploaded, {:.0} px² damaged",
            self.frame_time.as_secs_f64() * 1000.0 / n,
            self.copy_time.as_secs_f64() * 1000.0 / n,
            self.uploaded_bytes as f64 / (1024.0 * 1024.0),
            uploaded,
            self.frames,
            self.damaged_area / n,
        );

        if self.dirty_stats && self.dirty_frames > 0 {
            let dirty = f64::from(self.dirty_frames);
            let avg = self.dirty_bbox_area as f64 / dirty;
            let full = self.dirty_full_area.max(1) as f64;
            info!(
                "cpui dirty bbox: avg {avg:.0} px² ({:.1}% of full, {:.2} MB), max {} px² ({:.2} MB), {} dirty frames",
                avg / full * 100.0,
                avg * 4.0 / (1024.0 * 1024.0),
                self.dirty_bbox_max,
                self.dirty_bbox_max as f64 * 4.0 / (1024.0 * 1024.0),
                self.dirty_frames,
            );
        }

        self.frames = 0;
        self.uploaded_frames = 0;
        self.frame_time = Duration::ZERO;
        self.copy_time = Duration::ZERO;
        self.copy_time_uploaded = Duration::ZERO;
        self.uploaded_bytes = 0;
        self.damaged_area = 0.0;
        self.dirty_frames = 0;
        self.dirty_bbox_area = 0;
        self.dirty_bbox_max = 0;
        self.dirty_full_area = 0;
        self.last_log = Some(now);
    }
}
