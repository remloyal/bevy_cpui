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

> Status: prototype. Transparent offscreen support needs CPUI after the 0.1.3
> release; `Cargo.toml` pins upstream `dev` at `5784793` until 0.1.4 is
> published.

## Run

```text
cargo run --release --features demo --example panel_demo

# opaque sidebar mode
CPUI_PANEL=1 cargo run --release --features demo --example panel_demo

# HUD cards over Bevy content
cargo run --release --features demo --example hud_cards
CPUI_IDLE_SKIP=1 cargo run --release --features demo --example hud_cards
CPUI_WIDTH=2048 CPUI_HEIGHT=1152 CPUI_SCALE=0.75 cargo run --release --features demo --example hud_cards
```

The examples need the `demo` feature: it adds the 3D scene, Bevy UI widgets and
text, and the default font. A host that only embeds the plugin does not pay for
them.

`CPUI_IDLE_SKIP=1` stops calling `Context::frame` while CPUI is settled.
`CPUI_SCALE` sets `scale_override`; `CPUI_WIDTH`/`CPUI_HEIGHT` set the window
size and `CPUI_FULLSCREEN=1` asks for a borderless fullscreen window.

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

The plugin zeroes the `theme.background` alpha of both `CpuiAppearance` themes in
`FullWindow` mode, so an app that paints the root with `ui.theme().background`
leaves the scene visible even after a runtime theme switch. An app that calls
`ui.set_theme` itself must keep the alpha at zero (the demo does this with
`theme.background = theme.background.alpha(0.0)`).

The user's app is inserted as `CpuiApp<A>`, so regular systems can read the same
state. Advanced consumers can take `CpuiTexture(Handle<Image>)` and put the
texture on a world-space quad or sprite.

### Themes and appearance

`CpuiAppearance` owns both themes and the light/dark/system policy:

```rust
use bevy_cpui::CpuiAppearance;

fn switch(mut appearance: ResMut<CpuiAppearance>) {
    appearance.mode = cpui::Appearance::Light;
}
```

The render system applies a changed `CpuiAppearance` before the next CPUI frame
and forces that frame even while idle skipping. `CpuiAppearance::from_theme`
keeps the initial theme and fills in the opposite default theme, so
`CpuiConfig::theme` still works on its own.

### Forcing a frame

CPUI mutations that happen inside `CpuiApp<A>` are invisible to Bevy's change
detection; the CPUI frame itself is driven by CPUI input and damage. To request
a frame from a system or another thread, mark `CpuiDirty`:

```rust
use bevy_cpui::CpuiDirty;

fn reload(mut dirty: ResMut<CpuiDirty>) {
    dirty.mark();
}
```

The plugin also installs a `cpui::Waker` on the context: when CPUI asks to be
woken, it marks the same resource and, if Bevy's winit loop is present, sends a
`WinitUserEvent::WakeUp`. `CpuiDirty` is an `Arc<AtomicBool>`, so a background
task can clone it and call `mark()` without touching the world.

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
  Keyboard input is forwarded only while a CPUI text field has focus or, when
  `CpuiConfig::keyboard_over_pointer` is true (the default), the pointer is over
  painted UI; scroll is forwarded only when the pointer is over painted UI.
  HUD cards set `keyboard_over_pointer: false` so hovering a card does not steal
  application shortcuts, while text fields still receive keys through
  `text_focus`. Apps reading raw `ButtonInput`/`KeyboardInput` should gate their
  own systems on this resource if they need the same policy.
- Keyboard semantics follow CPUI's own window host. Every key press fills
  `cpui::Input::shortcuts`, so menu accelerators, `ui.action` and
  `ui.shortcut_pressed` work; Space and Enter activate the focused widget;
  Ctrl/Cmd+A/C/X select/copy/cut; Option+arrows on macOS (Ctrl+arrows elsewhere)
  move by word, and Cmd+arrows on macOS jump to the line ends. Typed text is not
  forwarded while Command/Control is held (AltGr still types).
- IME composition follows text focus: the plugin enables the window input method
  while CPUI reports `FrameOutput::ime`, places the candidate window from
  `FrameOutput::ime_area`, and forwards preedit/commit text. Some IMEs (Sogou on
  Windows was tested) only deliver the commit through winit, so no live
  composition preview is shown, but the committed text is inserted.
- Clipboard: CPUI copy/cut text is written to the system clipboard, and
  Ctrl/Cmd+V pastes the clipboard's text into CPUI. The crate enables Bevy's
  `system_clipboard` feature; without a `bevy_clipboard::Clipboard` resource
  (custom plugin sets) clipboard operations are skipped.
- Clicking from a CPUI widget onto a Bevy UI control works as soon as the cursor
  moves over it. A pointer that *teleports* and presses in the same event batch
  can lose the first click; this reproduces without the overlay (outside the
  window) and is Bevy picking behavior, not overlay blocking.

## HUD cards

`examples/hud_cards.rs` puts one full-window transparent CPUI surface over a 3D
scene and paints only four cards. Each card is an `ui.overlay(Place::At(..))`
positioned from the Bevy content rectangle, read from `ComputedNode` and
`UiGlobalTransform` in `PostUpdate` after `UiSystems::Layout`. Everything
outside the cards stays transparent: the scene shows through and clicks, scroll
and keys pass to Bevy. The config sets `keyboard_over_pointer: false`, so
hovering a card does not take application shortcuts; the card's text field
still gets keys through text focus.

Verified at 1280×800 and at 2K with `CPUI_SCALE=0.75`: a Bevy button click
inside the content frame increments only the Bevy counter, a CPUI `Card action`
click increments only the card counter, and hovering does not steal keyboard
focus.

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

- `Offscreen::new_transparent` keeps a transparent `Snapshot`. The canvas keeps
  per-pixel alpha, so a frame is drawn once into it and `Snapshot` returns
  **premultiplied** alpha.
- When the paints, theme and size are unchanged CPUI keeps the previous image,
  reports `damaged == 0` and skips rasterization. A changed frame redraws only
  the declared damage, on the same path as opaque frames; theme, size and scale
  changes redraw the whole frame once.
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
0.1.3 release. [PR #175](https://github.com/DEEIX-AI/cpui/pull/175) made their
frames single-pass and damage-planned, and upstream `dev` also has
[#133](https://github.com/DEEIX-AI/cpui/pull/133) (frameless, transparent and
click-through native windows, which this crate does not use). `Cargo.toml`
keeps `cpui = "=0.1.3"` and patches both CPUI crates to upstream `dev`:

```toml
[patch.crates-io]
cpui = { git = "https://github.com/DEEIX-AI/cpui", rev = "5784793034206a5877dea7e53e3320edc92971a7" }
cpui-render = { git = "https://github.com/DEEIX-AI/cpui", rev = "5784793034206a5877dea7e53e3320edc92971a7" }
```

The rev is a full commit SHA on purpose: `dev` keeps moving. Once CPUI 0.1.4 is
released on crates.io, delete the patch and bump the dependency; the host API
used here (`Offscreen::new_transparent`, `Context::frame`, `Snapshot`,
`Context::set_waker`, `CpuiAppearance`) is unchanged.

## CPUI vs bevy_egui

| | bevy_egui | this prototype |
|---|---|---|
| Rendering | egui tessellates, Bevy draws meshes on the GPU | CPUI rasterizes on the CPU, Bevy uploads a texture |
| GPU cost | UI vertices every frame | one textured quad |
| CPU cost | low | panel: ~0.08 ms/frame; overlay: ~0.1 ms idle, ~0.2 ms per small change, ~6 ms per full-window redraw |
| Bandwidth | small vertex buffers | panel: ~2.1 MB/dirty frame; overlay: ~0.05–0.3 MB small patches, up to ~6.1 MB full-window |
| Idle | UI paint still runs | upstream skips raster and the host skips upload when unchanged |
| Alpha / overlay | transparent | transparent full-window with upstream CPUI |
| Maturity | mature | CPUI 0.1.3, young API |
| Widgets | immediate-mode basics | 40+ desktop widgets, CJK/IME-oriented |

CPUI fits tool-style sidebars and desktop overlays over a 3D viewport. The
transparent path is not a fit for 4K/120 Hz overlays or mobile bandwidth budgets.

## What is wired

- Mouse position, primary press/release/hold, right-button press, wheel
  (line and pixel units, 32 px per line).
- Keyboard editing/navigation keys, Space/Enter activation, Command/Ctrl
  shortcuts and actions, shift/command modifiers, typed text (not while a
  command key is held).
- IME composition: the window input method is enabled on CPUI text focus, the
  candidate area follows CPUI's `ime_area`, and preedit/commit text is forwarded.
- Clipboard copy/cut and Ctrl/Cmd+V paste through Bevy's `Clipboard` resource
  (`system_clipboard` is enabled).
- CPUI cursor icon requests, window title requests, quit requests.
- Resize and DPI-scale changes in both modes.
- Panel mode and transparent full-window mode, including a full-window CPUI
  `alert_dialog` whose Cancel/Delete buttons are CPUI widgets.
- `CpuiAppearance` runtime theme switching, `CpuiDirty`/`cpui::Waker` frame
  requests, idle skipping and dirty-rectangle uploads.
- HUD cards over Bevy content: transparent pass-through, per-pixel picking, and
  card clicks isolated from Bevy clicks.
- Verified interactively: full-window transparency with the 3D scene behind,
  CPUI alert dialog Cancel/Delete, theme switching, tab switching, wheel
  scrolling, select dropdown, menu bar, dropdown menu, table/tree/accordion,
  date/color pickers, spinner/skeleton, window resize, both surface modes at
  1280×800 and at 2K with `CPUI_SCALE=0.75`, Space activation of a focused
  control, Ctrl+A/C writing the system clipboard, Ctrl+V pasting it back, and a
  Chinese IME commit reaching a CPUI text field.

## Not wired (prototype scope)

- File dialogs, drag-and-drop files, multiple CPUI windows, accessibility tree.
- Clipboard images (text is supported).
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
| CPUI frame, interacting | ~0.08 ms | ~0.2 ms for a small change; ~6–12 ms for a full-window change (dialog scrim) |
| Copy/unpremultiply per dirty frame | ~0.36 ms | ~0.2–0.7 ms small patch; ~3 ms full-window (1600×1000), ~8 ms at 2K |
| Texture upload, idle | 0 B | 0 B (zero damaged, host skips the diff) |
| Texture upload, dirty | ~2.1 MB | 0.05–0.3 MB small patches; up to ~6.1 MB full-window |
| Damaged area reported | actual area | declared change area; whole frame on theme/size changes, 0 when unchanged |

On a 20-card 2K surface (2560×1440), a small change (one button hover) takes
~0.2 ms, one changed label 1.3–2.5 ms, and a full theme change 1.9–3.6 ms at
`CPUI_SCALE=0.75`–1; idle stays at ~0.07 ms and uploads nothing. Larger UIs are
bounded by CPUI's UI build/layout pass rather than by rasterization, so
virtualize long lists with `ui.list` instead of relying on damage tracking.

The transparent path redraws only what changed, once; unchanged frames keep the
previous image and report zero damage. A 4K full-window overlay is still not
practical with this CPU path.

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
- `Cargo.toml` turns Bevy's default features off. The crate enables only what it
  uses itself: asset, image, render, window, winit, UI, picking, log and the
  system clipboard. The `demo` feature adds what the examples need (core
  pipeline, PBR, tonemapping LUTs with their zstd backend, UI render, text, UI
  widgets, the default font, UI picking). Audio, gamepads, glTF, scenes, gizmos
  and post-processing are off: `cargo tree` goes from 524 crates to 444 for the
  library and 463 with `demo`.
- Code imports the Bevy items it uses explicitly; there is no
  `use bevy::prelude::*`.
