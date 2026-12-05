# bevy_cpui

Embed [CPUI](https://cpui.io) in [Bevy](https://bevy.org) 0.20 as **card
textures**.

CPUI is an immediate-mode UI framework that rasterizes entirely on the CPU. This
crate hosts one CPUI context and renders it into an offscreen backing that covers
the visible cards. Each card is extracted into its own Bevy `Image` and shown with
a normal `ImageNode`, so CPUI widgets can sit over a 3D scene while Bevy keeps
input outside the cards. The UI is an ordinary Bevy system with direct access to
your resources:

```rust
fn inspector(mut cards: CpuiCardContext, mut state: ResMut<EditorState>) {
    cards.frame(|ui, _frame| {
        ui.heading("Inspector");
        ui.text_input(&mut state.name);
    });
}
```

![panel_demo](docs/panel_demo.png)

The example above renders a CPUI component gallery in the sidebar of a
full-window card; the cube and label on the right are a Bevy 3D scene showing
through the card's transparent pixels.

## Features

- 40+ desktop widgets: menu bar, tabs, fields, text input/textarea, sliders,
  selects, date/color pickers, table, tree, accordion, lists, dialogs, menus
  and tooltips.
- CJK text and IME support through CPUI.
- Direct access to Bevy resources from the UI closure; no app trait or data
  bridge.
- Lazy CPUI context and card textures: created when the first card appears and
  dropped with the last one.
- Per-card change detection; unchanged cards are compared but not uploaded.
- Keyboard, IME, clipboard, scroll and cursor forwarding with an explicit input
  policy for HUDs.

## Run

```text
cargo run --release --features demo --example panel_demo
cargo run --release --features demo --example hud_cards
cargo run --release --features demo --example card_backing
CPUI_CARD_AUTOSTART=1 cargo run --release --features demo --example card_backing
```

The examples need the `demo` feature: it adds the Bevy 2D/3D scene pieces,
text, and the default font. A host that only embeds the plugin does not pay for
them.

`CPUI_WIDTH`/`CPUI_HEIGHT` set the window size; `CPUI_FULLSCREEN=1` asks for a
borderless fullscreen window. `hud_cards` also reads `CPUI_SCALE` and sets it as
the CPUI render scale.

## Quick start

```rust
use bevy::prelude::*;
use bevy::ui::IsDefaultUiCamera;
use bevy_cpui::{
    CpuiCardContext, CpuiCardLayout, CpuiCardRect, CpuiCardSystems, CpuiCardsConfig,
    CpuiCardsPlugin,
};

#[derive(Resource, Default)]
struct EditorState {
    name: String,
}

fn setup(mut commands: Commands) {
    commands.spawn((Camera2d, IsDefaultUiCamera));
}

fn editor_layout(mut layout: ResMut<CpuiCardLayout>) {
    layout.cards = vec![CpuiCardRect::new(24.0, 24.0, 320.0, 200.0)];
}

fn editor_ui(mut cards: CpuiCardContext, mut state: ResMut<EditorState>) {
    cards.frame(|ui, _frame| {
        ui.heading("Inspector");
        ui.text_input(&mut state.name).placeholder("Name");
    });
}

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(CpuiCardsPlugin::new(CpuiCardsConfig::default()))
        .init_resource::<EditorState>()
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                editor_layout.in_set(CpuiCardSystems::Layout),
                editor_ui.in_set(CpuiCardSystems::Drive),
            ),
        )
        .run();
}
```

`CpuiCardSystems::Layout` runs before the plugin's exclusive `Sync` step, which
creates, resizes or drops the backing when the card list changes.
`CpuiCardSystems::Drive` runs after it, so layout changes and drawing can happen
in the same frame.

## How it works

`CpuiCardLayout::cards` lists window-space rectangles in draw order. Later cards
are above earlier ones. The backing is the union of the rectangles plus
`CpuiCardsConfig::margin`; when the union covers more than `dense_threshold` of
the window (default `0.6`), or a card covers the whole window, the backing
becomes the full window.

Inside the UI closure, `CpuiCardFrame` gives you:

- `frame.backing`: the backing rectangle in window coordinates. Draw a card at
  `card.x - frame.backing.x, card.y - frame.backing.y`.
- `frame.window`: the window size.

A full-screen dialog is just a card covering the window, placed last in the
list. The plugin rebuilds the backing and card images when the card list, window
size or effective scale changes. Cards are Bevy UI nodes with
`GlobalZIndex(config.z_index + index)`.

## Input

`CpuiCardContext::frame` forwards CPUI input from Bevy before it draws:

- Pointer position, primary press/release/hold, secondary press and wheel are
  forwarded only inside the backing. A fast click that reports press and
  release in one update is deferred by one frame.
- Keyboard shortcuts, editing keys, typed text, paste and IME are forwarded
  while CPUI has text focus, or while the pointer is over a card and
  `keyboard_over_pointer` is true (the default). Set it to `false` for HUD cards
  so hovering does not steal application shortcuts; text fields still receive
  keys through text focus.
- Keyboard events are drained even when CPUI does not own the keyboard, so they
  are not replayed later.
- CPUI copy/cut text is written to the system clipboard; Ctrl/Cmd+V pastes the
  clipboard's text. Bevy's `system_clipboard` feature is enabled.
- The window input method is enabled while CPUI reports text focus, and the
  candidate window is placed from CPUI's `ime_area` plus the backing origin.
  Preedit and commit text are forwarded.
- CPUI cursor icon requests (text, pointer, resize, grab, ...) are applied while
  the pointer is over a card; leaving the cards restores the previous cursor.

`CpuiCardInputState` reports `pointer_over_card`, `text_focus` and `modal` so
Bevy systems can gate their own input. `modal` is true whenever any card covers
the window (a full-window card, including a permanent editor card). Pointer
input outside the cards is untouched by the plugin.

The cards are clipped to their own rectangles. Tooltips, menus, selects and
shadows that escape a card are not visible unless a card covers that area; use
a full-window card for overlays that must cross cards. When cards overlap, only
the topmost window-sized card is displayed; if a full-window card is present,
the cards below it are hidden so their pixels are not blended twice.

## Change detection

CPUI reports `FrameOutput::damaged` (the damaged area in logical pixels) and
keeps the previous snapshot when an offscreen frame is unchanged. The card
surface uses it as a coarse gate: when it is zero, no card is copied.

When it is non-zero, the host compares each card's current snapshot pixels with
a per-card copy from the previous frame. Only changed cards are converted from
premultiplied `0xAARRGGBB` to straight BGRA and uploaded. The update granularity
is the card, not a damage rectangle: a change inside a large card re-uploads
that card, and a full-window card (a dialog) is compared and uploaded in full
when it changes.

The flat surface keeps its original whole-snapshot `dirty_bounds` diff and
bounding-box upload.

## Configuration

`CpuiCardsConfig` is a resource:

| Field | Default | Meaning |
|---|---|---|
| `margin` | `12.0` | Backing padding around the card union; the card images still crop to their own rectangles. |
| `dense_threshold` | `0.6` | Above this share of the window, use the full window as the backing. |
| `scale_override` | `None` | Render at this scale instead of the window scale factor. |
| `theme` | dark | CPUI theme used when the context is created. |
| `z_index` | `10` | Base z-index of the card nodes. |
| `pickable` | `true` | Block Bevy picking over each whole card rectangle. |
| `keyboard_over_pointer` | `true` | Forward keys while hovering, not only on text focus. |

`CpuiCardTarget` selects a non-primary window and an explicit UI camera:

```rust
commands.insert_resource(CpuiCardTarget {
    window: editor_window,
    camera: Some(editor_ui_camera),
});
```

Without it the plugin uses the primary window and Bevy's default UI camera.
Insert the resource after the target entities exist; changing its camera updates
the card nodes without rebuilding the CPUI context.

## Examples

### panel_demo

A full-window card with a component gallery, over a rotating Bevy cube. The
sidebar is opaque; the 3D scene and the Bevy label show through the rest of the
card. The CPUI alert dialog is drawn inside that card and its scrim covers the
window.

### hud_cards

Four HUD cards over a rotating 3D cube: avatar, search field, a card with a
button and a text field, and a status card. The cards stay transparent between
them, the scene stays visible, and `keyboard_over_pointer: false` keeps
application shortcuts working while hovering. Text fields still receive typing
and IME.

### card_backing

![card_backing](docs/card_backing.png)

Two cards and a status card over a Bevy grid. Space (or
`CPUI_CARD_AUTOSTART=1`) creates the cards lazily. **Open full-screen dialog**
replaces the card list with one window-sized card; **Close** restores the normal
rectangles. This exercises lazy creation, backing union, per-card extraction,
pointer gating and the full-screen card.

## Legacy flat surfaces

The crate still contains the earlier `CpuiPlugin` API: an opaque panel
(`CpuiSurface::Panel`) or a transparent full-window overlay
(`CpuiSurface::FullWindow`), driven by a `cpui::App` implementation. The
examples no longer use it; `CpuiCardsPlugin` is the recommended embedding. Both
APIs share `convert`; the flat path keeps the original full-image diff and
bounding-box upload.

## Limits

- CPUI rasterizes on the CPU. A full-window redraw is cheap at panel sizes but
  costs tens of milliseconds at 4K; draw a dialog scrim in Bevy/GPU for a
  production 4K editor.
- Card updates are per card, not per changed rectangle. A full-window card is
  scanned and uploaded in full when it changes.
- A card/window/scale/config change rebuilds the CPUI context and card textures;
  open menus, focus, scroll and transient UI state are lost during the rebuild.
- Card picking covers the whole rectangle; there is no per-pixel alpha hit test.
  Set `CpuiCardsConfig::pickable = false` when another layer should receive the
  pointer.
- The card target does not install a CPUI waker; use `WinitSettings::continuous`
  for tooltips/transitions in a low-power or reactive window.
- No custom font configuration for transparent card targets; CPUI uses the
  platform fonts.
- No multiple CPUI windows, file drag-and-drop, file dialogs or accessibility
  tree.
- Clipboard images are not supported; text is.

## CPUI vs bevy_egui

| | bevy_egui | this crate |
|---|---|---|
| Rendering | egui tessellates, Bevy draws meshes on the GPU | CPUI rasterizes on the CPU, Bevy uploads textures |
| GPU cost | UI vertices every frame | one textured quad per card |
| CPU cost | low | bounded by CPUI build/layout/raster; unchanged cards are not uploaded |
| Bandwidth | small vertex buffers | a changed card is copied in full; unchanged cards upload nothing |
| Idle | UI paint still runs | CPUI skips unchanged raster; the host skips unchanged cards |
| Alpha / overlay | transparent | per-card straight alpha; cards can float over a 3D scene |
| Maturity | mature | CPUI 0.1.3, young API |
| Widgets | immediate-mode basics | 40+ desktop widgets, CJK/IME-oriented |

CPUI fits tool-style sidebars, inspectors and HUD cards. It is not a fit for
4K/120 Hz full-window overlays or mobile bandwidth budgets.

## Notes on Bevy 0.20

- `MouseWheel`, `KeyboardInput`, `Ime` and `AppExit` are `Message`s, read with
  `MessageReader` and written with `Commands::write_message`.
- `CursorIcon` is a component on the window entity:
  `CursorIcon::System(SystemCursorIcon::Text)`.
- `MouseButton::Right` (not `Secondary`).
- `Commands` has no `insert_non_send_resource`; the card plugin creates its
  CPUI runtime from an exclusive `Sync` system with `World::insert_non_send`.
- If your 3D camera uses a viewport, UI is laid out to that viewport. Use
  `CpuiCardTarget { window, camera: Some(ui_camera) }` when the cards should
  render into a non-primary window or a specific UI camera.
- `Cargo.toml` turns Bevy's default features off. The crate enables only what it
  uses itself: asset, image, render, window, winit, UI, picking, log and the
  system clipboard. The `demo` feature adds what the examples need (core
  pipeline, PBR, 2D sprites, tonemapping LUTs with their zstd backend, UI
  render, text, the default font, UI picking). Audio, gamepads, glTF, scenes,
  gizmos and post-processing are off.
- The library imports the Bevy items it uses explicitly; `cards.rs` uses the
  Bevy prelude for its UI and window types.

## CPUI dependency

CPUI is used unmodified. `Cargo.toml` pins the latest `remloyal/cpui` `dev`
commit `6a03c16` (transparent offscreen targets, single-pass damage-planned
frames, HarfRust/Skrifa text):

```toml
[patch.crates-io]
cpui = { git = "https://github.com/remloyal/cpui", rev = "6a03c16ad4c0b7d15b7a77f7f51cd142df578e93" }
cpui-render = { git = "https://github.com/remloyal/cpui", rev = "6a03c16ad4c0b7d15b7a77f7f51cd142df578e93" }
```

Transparent offscreen targets were merged upstream in
[DEEIX-AI/cpui PR #121](https://github.com/DEEIX-AI/cpui/pull/121), after the
0.1.3 release. [PR #175](https://github.com/DEEIX-AI/cpui/pull/175) made their
frames single-pass.

CPUI's `App` trait requires `'static`, while a Bevy system closure must borrow
resources. `CpuiCardContext::frame` bridges the two with a private, scoped
`App` adapter: it stores a pointer to the closure for the duration of
`Context::frame` and never lets it escape. That is the only `unsafe` in the
crate; CPUI itself is untouched.

## License

MIT for this crate. See [LICENSE](LICENSE).

The CPUI dependency is Apache-2.0. See the
[CPUI repository](https://github.com/DEEIX-AI/cpui).
