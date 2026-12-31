# infinipad

A drawing pad you can zoom into forever. Draw something, zoom into a corner of it,
draw another world there, and keep going.

## Run

```sh
nix-shell --run "cargo run --release"
```

The Nix shell only adds the Vulkan, Wayland and xkbcommon libraries to the library
path; the app opens them by name at runtime.

## Controls

| Input | Action |
| --- | --- |
| Pen, left drag, or one finger | Draw |
| Pen eraser end | Paint with the paper colour |
| Mouse wheel, `+` / `-` | Zoom at the pointer (hold a key to dive) |
| Two-finger pinch on the screen | Zoom and slide |
| Middle or right drag, Space + drag | Slide the canvas |
| Pen side button + move | Slide the canvas |
| Touchpad two-finger scroll | Slide (with Ctrl: zoom) |
| `1` to `9` | Colours |
| `0` | Paper colour (an eraser, for now) |
| `[` / `]` | Brush size |
| Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| `B` | Black background on / off (or start with `--dark`) |
| `H` or Home | Back to the starting view |
| F11 | Fullscreen |

While the pen is at the screen, touches are ignored, so you can rest your hand.

The readout in the bottom-left corner shows the brush and the zoom:
`3.2E57` means 3.2 x 10^57 times the starting view.

## How the zoom works

There is no global coordinate system, so there is nothing to run out of.

- The canvas is an endless quadtree of cells (`src/doc.rs`). A stroke is stored in the
  cell the camera was in when it was drawn, in that cell's own coordinates.
- The camera is a cell, a position inside it and a zoom. Zooming in moves it into a
  child cell; zooming or sliding out grows new parents.
- Strokes from shallower levels get astronomically large. A few levels down they are
  used as they are. Deeper, each segment still near the view is re-derived exactly
  from the original stroke with big-integer arithmetic, as distances to its edge
  (`Far` in `src/geom.rs`), so an edge never drifts or jitters.
- Strokes from deeper levels shrink, fade, and are skipped once under a pixel.
- Every segment is drawn as one GPU quad whose shader measures the distance to the
  segment's edge (`src/shader.wgsl`), which gives smooth edges at any size.

## Checks

```sh
cargo test --release                                  # geometry, tree and rendering maths
cargo test --release -- --ignored --nocapture         # timings on a busy canvas
nix-shell --run "cargo run --release -- --snapshot /tmp/shots"   # scripted pictures, no window
```

## Not yet

Nothing is saved when you quit. The pen draws at a fixed width for now. Next up:
pen pressure and smoothing, saving, a real
eraser, cached tiles for very busy drawings, and animated zoom export.

## Dependencies

winit is pinned to a 0.31 beta because that is the first version that reports pens on
Wayland. Move to the stable release once it is out.
