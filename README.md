# bevy_cpui

Embed [CPUI](https://cpui.io) into [Bevy](https://bevy.org) 0.20.

CPUI is an immediate-mode UI framework that rasterizes entirely on the CPU. It
exposes a host layer (`Context` + `Input` + `Offscreen` + `Snapshot`) intended
for drivers that own their event loop. This crate renders a `cpui::App` into an
offscreen buffer every frame, copies the pixels into a Bevy `Image`, and shows
that image as a texture.

Two surface modes are available:

- **Panel** (default): an opaque sidebar of a fixed logical width.
- **FullWindow**: a transparent, window-sized overlay. The sidebar stays opaque,
  the rest of the window is transparent, and CPUI's own `alert_dialog` can cover
  the whole window while the 3D scene shows through and is dimmed by the scrim.

![CPUI transparent overlay over a Bevy scene](docs/panel_demo.png)

> Status: prototype. Transparent offscreen support needs CPUI after upstream
> PR #121; `Cargo.toml` pins the merged `dev` commit until 0.1.4 is released.

## Run

```text
cargo run --release --example panel_demo

# opaque sidebar mode
CPUI_PANEL=1 cargo run --release --example panel_demo
```

The demo uses `CpuiSurface::FullWindow` by default. The left sidebar is opaque CPUI; the
rest of the window is transparent, so the Bevy cube and the Bevy HUD show
through. Press **Overlays → Alert dialog…**: the CPUI `alert_dialog` is drawn
across the whole window and its scrim dims the 3D scene.

The sidebar is a component gallery split into four tabs: **Basics**,
**Inputs**, **Data** and **Overlays** (menu bar, tabs, cards, fields, inputs,
select/combobox, date/color pickers, table/tree/accordion, virtual list,
dropdown, tooltip, alert dialog).

## Usage

Panel mode (default):

```rust
use bevy::prelude::*;
use bevy_cpui::{CpuiConfig, CpuiPlugin};

struct Ui;

impl cpui::App for Ui {
    fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
        ui.heading("Hello from CPUI");
    }
}

App::new()
    .add_plugins(DefaultPlugins)
    .add_plugins(CpuiPlugin::new(Ui, CpuiConfig::default()))
    .run();
```

Full-window transparent overlay:

```rust
use bevy_cpui::CpuiSurface;

let config = CpuiConfig {
    surface: CpuiSurface::FullWindow,
    ..CpuiConfig::default()
};
```

In `FullWindow` mode the app's root layout should keep its controls in a
sidebar-sized area; the demo uses:

```rust
let sidebar_bg = ui.theme().background.alpha(1.0);
ui.row().w_fill().h_fill().children(|ui| {
    ui.column().w(440.0).h_fill().bg(sidebar_bg).p(12).gap(10).children(|ui| {
        // sidebar widgets; the rest of the window stays transparent
    });
});
// ... then ui.alert_dialog(...) at the root, so it centers in the window.
```

The plugin makes the root `theme.background` transparent in `FullWindow` mode.
If the app switches themes at runtime it must keep alpha at zero (the demo does
this with `theme.background = theme.background.alpha(0.0)`).

The user's app is inserted as `CpuiApp<A>`, so regular systems can read the same
state. Advanced consumers can take `CpuiTexture(Handle<Image>)` and put the
texture on a world-space quad or sprite.

### Input pass-through

In `FullWindow` mode the overlay covers the whole window, so Bevy picking needs
to know which pixels actually belong to CPUI:

- `hit_test_overlay` runs in `PreUpdate` **before** `PickingSystems::ProcessInput`.
  It samples the alpha of the last presented snapshot at the cursor and sets the
  overlay node to `Pickable::default()` over painted pixels, or `Pickable::IGNORE`
  over transparent ones. Sampling in the render system (after picking) would
  leave picking one frame stale.
- The CPUI `alert_dialog` scrim paints the entire window, so an open modal blocks
  the scene and Bevy UI behind it; Cancel/Delete still reach CPUI directly.
- `CpuiInputState { pointer_over_ui, text_focus }` is refreshed every frame.
  Keyboard input is forwarded only while a CPUI text field has focus or the
  pointer is over painted UI; scroll is forwarded only when the pointer is over
  painted UI. Apps reading raw `ButtonInput`/`KeyboardInput` should gate their
  own systems on this resource if they need the same policy.
- Clicking from a CPUI widget onto a Bevy UI control works as soon as the cursor
  moves over it. A pointer that *teleports* and presses in the same event batch
  can lose the first click; this reproduces without the overlay (outside the
  window) and is Bevy picking behavior, not overlay blocking.

## How it works

```text
Bevy PreUpdate:  hit_test_overlay (last snapshot alpha → Pickable + CpuiInputState)
                     ↓
                 Window + ButtonInput + KeyboardInput + AccumulatedMouseScroll
                     ↓
                 cpui::Input  (CPUI clears it at the end of every frame)
                     ↓
Bevy PostUpdate: cpui::Context::frame(&mut Offscreen, &mut App)
                     ↓
                 Snapshot { pixels: Vec<u32>, .. }  0xAARRGGBB
                     ↓
                 Image (Bgra8UnormSrgb, nearest)
                     ↓
                 ImageNode: sidebar (opaque) or full-window (straight alpha)
```

Panel mode:

- `Offscreen::new` is opaque; pixels are non-premultiplied sRGB and become BGRA
  bytes directly. Uploads are gated by `FrameOutput::damaged` (`drawn` is always
  true in offscreen mode).
- A fresh `Offscreen` starts white while `Context` caches the previous
  background, so a resize draws one frame with a contrasting background and one
  with the real theme; otherwise dark themes leave white gaps behind cards.
- Only the panel rectangle is opaque; the 3D scene is visible outside it.

FullWindow mode:

- `Offscreen::new_transparent` keeps a transparent `Snapshot`.
  `Context::frame` routes transparent targets to
  `Renderer::draw_transparent_into`, which paints the frame on black and white
  to recover **premultiplied** alpha.
- When the paints, theme and size are unchanged CPUI keeps the previous image,
  reports `damaged == 0` and skips rasterization. Changed frames still rasterize
  the whole frame twice (black + white).
- The plugin unpremultiplies to straight alpha in BGRA, uploads it, and displays
  a full-window `ImageNode`. Transparent pixels let the 3D scene and Bevy HUD
  show through; the CPUI dialog scrim dims them.
- The snapshot is compared with the previous one and only the changed bounding
  box is uploaded (or the whole image for large changes). With
  `CPUI_IDLE_SKIP=1` the host also stops calling `Context::frame` while CPUI is
  settled, so idle frames cost nothing on the CPU side.

Shared:

- CPUI's `Context` is `!Send + !Sync`, so it lives in a Bevy non-send resource
  and renders on the main thread.
- Fast clicks in reactive/low-power windows can report press and release in one
  update; the input bridge defers the release by one frame. The demo sets
  `WinitSettings::continuous()`.
- Each tab is wrapped in `ui.key(tab, ...)` so it keeps its own scroll offset.

### CPUI dependency

Transparent offscreen targets were merged upstream in
[DEEIX-AI/cpui PR #121](https://github.com/DEEIX-AI/cpui/pull/121), after the
0.1.3 release. `Cargo.toml` keeps `cpui = "=0.1.3"` and patches both CPUI
crates to the merged commit on upstream `dev`:

```toml
[patch.crates-io]
cpui = { git = "https://github.com/DEEIX-AI/cpui", rev = "73826464ffe1006d9b026855db96f44ce0a17e11" }
cpui-render = { git = "https://github.com/DEEIX-AI/cpui", rev = "73826464ffe1006d9b026855db96f44ce0a17e11" }
```

The rev is a full commit SHA on purpose: `dev` keeps moving. Once CPUI 0.1.4 is
released on crates.io, delete the patch and bump the dependency; the host API
used here (`Offscreen::new_transparent`, `Context::frame`, `Snapshot`) is
unchanged.

## CPUI vs bevy_egui

| | bevy_egui | this prototype |
|---|---|---|
| Rendering | egui tessellates, Bevy draws meshes on the GPU | CPUI rasterizes on the CPU, Bevy uploads a texture |
| GPU cost | UI vertices every frame | one textured quad |
| CPU cost | low | panel: ~0.08 ms/frame; overlay: ~0.1 ms idle, ~6 ms when redrawn at 1600×1000 |
| Bandwidth | small vertex buffers | panel: ~2.1 MB/dirty frame; overlay: up to ~6.1 MB per full-window redraw |
| Idle | UI paint still runs | upstream skips raster and the host skips upload when unchanged |
| Alpha / overlay | transparent | transparent full-window with upstream CPUI |
| Maturity | mature | CPUI 0.1.3, young API |
| Widgets | immediate-mode basics | 40+ desktop widgets, CJK/IME-oriented |

CPUI fits tool-style sidebars and desktop overlays over a 3D viewport. The
transparent path is not a fit for 4K/120 Hz overlays or mobile bandwidth budgets.

## What is wired

- Mouse position, primary press/release/hold, right-button press, wheel
  (line and pixel units, 32 px per line).
- Keyboard editing/navigation keys, shift/command modifiers, typed text.
- CPUI cursor icon requests, window title requests, quit requests.
- Resize and DPI-scale changes in both modes.
- Panel mode and transparent full-window mode, including a full-window CPUI
  `alert_dialog` whose Cancel/Delete buttons are CPUI widgets.
- Verified interactively: full-window transparency with the 3D scene behind,
  CPUI alert dialog Cancel/Delete, theme switching, tab switching, wheel
  scrolling, select dropdown, menu bar, dropdown menu, table/tree/accordion,
  date/color pickers, spinner/skeleton, and window resize.

## Not wired (prototype scope)

- IME / CJK composition. `FrameOutput::ime` is only used to gate keyboard
  forwarding; `Input::preedit`/`preedit_cursor` are not fed.
- Clipboard copy/paste. `FrameOutput::clipboard` is ignored and paste is not
  read back.
- File dialogs, drag-and-drop files, multiple CPUI windows, accessibility tree.
- Toast in `FullWindow` mode has not been verified; the CPUI host previously
  ran it in panel mode. The transparent path should support it, but it needs a
  dedicated test.
- The transparent path depends on the pinned upstream commit until CPUI 0.1.4
  is released.

## Measurements

Machine: i5-13500HX, RTX 4060 Laptop, Windows 11, 125% scaling. Window
1280×800 logical. Panel mode uses a 440×800 logical panel (550×1000 physical);
full-window mode uses a 1280×800 logical surface (1600×1000 physical).

| Metric | Panel | FullWindow |
|---|---|---|
| CPUI frame, idle | ~0.08 ms | ~0.06–0.09 ms (unchanged frame skips raster) |
| CPUI frame, interacting | ~0.08 ms | ~5.8–6.1 ms per changed frame |
| Copy/unpremultiply per dirty frame | ~0.36 ms | ~0.7 ms small patch; ~7–10 ms full-window |
| Texture upload, idle | 0 B | 0 B (zero damaged, host skips the diff) |
| Texture upload, dirty | ~2.1 MB | up to ~6.1 MB; small patches while hovering |
| Damaged area reported | actual area | full frame when changed, 0 when unchanged |

The transparent path only rasterizes when something changed; unchanged frames
keep the previous image and report zero damage. Changed frames still rasterize
twice (black + white), so cap the CPUI update rate or lower `scale_override` for
production. A 4K full-window overlay is not practical with this CPU path.

Other numbers: first release build ~10 min (Bevy), incremental ~20 s, release
example ~87 MB. `winit` is not duplicated; `accesskit` is duplicated
(0.24.1 from Bevy, 0.25.2 from CPUI).

## License

MIT for this crate. See [LICENSE](LICENSE).

The CPUI dependency (including the transparent offscreen support) is
Apache-2.0. See the [CPUI repository](https://github.com/DEEIX-AI/cpui).

## Notes on Bevy 0.20

- `MouseWheel`, `KeyboardInput`, `Ime` and `AppExit` are `Message`s, read with
  `MessageReader` and written with `Commands::write_message`.
- `CursorIcon` is a component on the window entity:
  `CursorIcon::System(SystemCursorIcon::Text)`.
- `MouseButton::Right` (not `Secondary`).
- `Commands` has no `insert_non_send_resource`; the plugin inserts the CPUI
  runtime from an exclusive `Startup` system with `World::insert_non_send`.
- If your 3D camera uses a viewport, UI is laid out to that viewport. Spawn a
  full-window UI camera and mark it `IsDefaultUiCamera` (or set
  `UiTargetCamera` on the overlay root) so the overlay is not clipped.
