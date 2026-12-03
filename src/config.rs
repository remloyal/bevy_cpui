use std::time::{Duration, Instant};

use bevy::prelude::*;

/// Where CPUI renders and how the Bevy node displays it.
#[derive(Clone, Debug)]
pub enum CpuiSurface {
    /// Opaque sidebar of `width` logical pixels on the left.
    Panel { width: f32 },
    /// Full-window transparent overlay.
    ///
    /// Requires the cpui fork branch with transparent offscreen support
    /// (`feat/transparent-offscreen`). The interface background must be
    /// transparent; the 3D scene shows through pixels with zero alpha.
    FullWindow,
}

/// Settings for [`CpuiPlugin`](crate::CpuiPlugin).
#[derive(Resource, Clone)]
pub struct CpuiConfig {
    /// Panel or full-window overlay.
    pub surface: CpuiSurface,
    /// Initial CPUI theme. The UI can change it later with `Ui::set_theme`.
    pub theme: cpui::Theme,
    /// Render at this scale instead of the window's scale factor.
    ///
    /// The texture is still displayed at logical size, so lowering this trades
    /// sharpness for CPU time and upload bandwidth.
    pub scale_override: Option<f32>,
    /// Log average frame/copy/upload timings every two seconds.
    pub log_perf: bool,
}

impl Default for CpuiConfig {
    fn default() -> Self {
        Self {
            surface: CpuiSurface::Panel { width: 360.0 },
            theme: cpui::Theme::dark(),
            scale_override: None,
            log_perf: true,
        }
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
}

impl CpuiPerf {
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

        self.frames = 0;
        self.uploaded_frames = 0;
        self.frame_time = Duration::ZERO;
        self.copy_time = Duration::ZERO;
        self.copy_time_uploaded = Duration::ZERO;
        self.uploaded_bytes = 0;
        self.damaged_area = 0.0;
        self.last_log = Some(now);
    }
}
