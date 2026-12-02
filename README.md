# bevy_cpui

Embed [CPUI](https://cpui.io) into [Bevy](https://bevy.org) 0.20 as a texture panel.

CPUI is an immediate-mode UI framework that rasterizes entirely on the CPU. It
exposes a host layer (`Context` + `Input` + `Offscreen` + `Snapshot`) intended
for drivers that own their event loop. This crate renders a `cpui::App` into an
offscreen buffer every frame, copies the pixels into a Bevy `Image`, and shows
that image in a full-height sidebar.

![CPUI sidebar over a Bevy scene](docs/panel_demo.png)

> Status: prototype. CPUI 0.1.2 is pinned exactly; its API is young and may change.

## Run

```text
cargo run --release --example panel_demo
```

The left sidebar is CPUI (CPU rasterized). The cube and the text in the
top-right corner are Bevy (GPU rendered). The sidebar is a component gallery
split into four tabs: **Basics**, **Inputs**, **Data** and **Overlays**. It
demonstrates the menu bar, tabs, cards, fields, text input, textarea, checkbox,
switch, radio, toggle group, slider, range slider, number input, select,
combobox, date picker, color picker, table, tree, accordion, virtual list,
badge, kbd, avatar, alert, progress, spinner, skeleton, dropdown menu, tooltip
and alert dialog.

## Usage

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

The user's app is inserted as `CpuiApp<A>`, so regular systems can read the same
state:

```rust
fn read_ui(ui: Res<CpuiApp<Ui>>) { /* ... */ }
```

Advanced consumers can take `CpuiTexture(Handle<Image>)` and put the texture on
a world-space quad or sprite instead of the auto-spawned sidebar.

## How it works

```text
Bevy PreUpdate:  Window + ButtonInput + KeyboardInput + AccumulatedMouseScroll
                     ↓
                 cpui::Input  (CPUI clears it at the end of every frame)
                     ↓
Bevy PostUpdate: cpui::Context::frame(&mut Offscreen, &mut App)
                     ↓
                 Snapshot { pixels: Vec<u32>, .. }  0xAARRGGBB
                     ↓
                 Image (Bgra8UnormSrgb, nearest)
                     ↓
                 full-height ImageNode  (Pickable blocks the scene)
```

- CPUI's `Context` is `!Send + !Sync`, so it lives in a Bevy **non-send**
  resource and renders on the main thread.
- CPUI's offscreen canvas is **opaque** (it does not preserve alpha), so the
  panel is a solid sidebar, not a transparent full-window overlay.
- CPUI pixels are non-premultiplied sRGB `0xAARRGGBB`. On little-endian that is
  exactly BGRA byte order, so the image uses `Bgra8UnormSrgb` without a
  per-pixel swizzle. Alpha is forced to 255.
- **Upload gating uses `damaged`, not `drawn`.** In offscreen mode
  `FrameOutput::drawn` is true on every call, even when nothing changed;
  `damaged == 0` means the pixels are identical and the copy/upload can be
  skipped.
- A dirty frame uploads the whole panel texture: CPUI 0.1.2 reports only a
  damaged *area*, not damage rectangles.
- On resize the offscreen target and image are recreated. A fresh `Offscreen`
  starts **white**, while `Context` caches the previous background and skips
  `set_background` when the theme is unchanged, so widgets repaint but the root
  background stays white between them. The resize path therefore draws one
  frame with a contrasting background (forcing a full clear) and one with the
  real theme. The second frame also completes CPUI's double-buffered
  presentation. Without this, resizing a dark theme leaves white gaps behind
  the cards. Side effect: the workaround applies the active theme to both the
  light and dark slots; apps using two distinct custom themes should re-apply
  their pair after a resize.
- Fast clicks in reactive/low-power windows can report press and release in one
  update, which CPUI would miss. The input bridge defers the release by one
  frame. The demo also sets `WinitSettings::continuous()`; Bevy otherwise drops
  to a few updates per second while the window is unfocused, which looks like
  lost input.
- The demo wraps each tab in `ui.key(tab, ...)` so every tab keeps its own
  scroll offset and focus state instead of sharing one scroll area.

## CPUI vs bevy_egui

| | bevy_egui | this prototype |
|---|---|---|
| Rendering | egui tessellates, Bevy draws meshes on the GPU | CPUI rasterizes on the CPU, Bevy uploads a texture |
| GPU cost | UI vertices every frame | one textured quad |
| CPU cost | low | ~0.08 ms raster + ~0.36 ms copy per dirty frame |
| Bandwidth | small vertex buffers | ~2.1 MB per dirty frame |
| Idle | UI paint still runs | no upload when `damaged == 0` |
| Alpha / overlay | transparent | opaque panel only |
| Maturity | mature | CPUI 0.1.2, young API |
| Widgets | immediate-mode basics | 40+ desktop widgets, CJK/IME-oriented |

CPUI fits tool-style sidebars and desktop-app UI over a 3D viewport. It is a
poor fit for transparent HUDs, 4K/120 Hz overlays, or mobile bandwidth budgets.

## What is wired

- Mouse position, primary press/release/hold, right-button press, wheel
  (line and pixel units, 32 px per line).
- Keyboard editing/navigation keys, shift/command modifiers, typed text.
- CPUI cursor icon requests, window title requests, quit requests.
- Resize and DPI-scale changes.
- Verified interactively: button clicks, text input and focus ring, dark/light
  theme switching, tab switching with independent scroll offsets, wheel
  scrolling (tab content and the 500-row virtual list), select dropdown, menu
  bar, dropdown menu, alert dialog, keyed persistent toast (`ui.toast` +
  `ui.close_toast`), table/tree/accordion, date and color pickers,
  spinner/skeleton, and window resize.

## Not wired (prototype scope)

- IME / CJK composition. `FrameOutput::ime` is only used to gate keyboard
  forwarding; `Input::preedit`/`preedit_cursor` are not fed.
- Clipboard copy/paste. `FrameOutput::clipboard` is ignored and paste is not
  read back.
- File dialogs, drag-and-drop files, multiple CPUI windows, accessibility tree.
- Transparent full-window overlay. Options: render twice on black/white and
  recover alpha (about 2x CPU cost), or patch CPUI's offscreen path.

## Measurements

Machine: i5-13500HX, RTX 4060 Laptop, Windows 11, 125% scaling. Window
1280x800 logical; CPUI panel 440x800 logical = 550x1000 physical.

| Metric | Value |
|---|---|
| CPUI frame (`Context::frame`), idle | ~0.077 ms |
| CPUI frame, interacting | ~0.08 ms |
| Pixel copy + alpha fill, per dirty frame | ~0.36 ms (~2.1 MB) |
| Texture upload, idle | 0 B (`damaged == 0`) |
| Texture upload, dirty | ~2.1 MB per changed frame |
| Click burst | 2 / 330 frames, 4.2 MB, 22 px² damaged |
| Theme switch + resize burst | tens of frames / 2 s, ~70 MB |
| First `cargo build --release` | 10m 07s |
| Incremental rebuild | ~33 s |
| Binary (release example) | 87 MB |
| Duplicate `winit` | none (both use 0.30) |
| Duplicate `accesskit` | 0.24.1 (Bevy) + 0.25.2 (CPUI) |

## License

MIT. See [LICENSE](LICENSE).

CPUI itself is Apache-2.0 and is used as a dependency; see the
[CPUI repository](https://github.com/DEEIX-AI/cpui) for details.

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
  `UiTargetCamera` on the panel root) so the sidebar is not clipped.
