# ruviz-gpui

`ruviz-gpui` is the native GPUI adapter for embedding `ruviz` plots inside a
desktop GPUI application.

It keeps `ruviz` plot construction and interaction behavior, while letting GPUI
own the window, layout tree, and surrounding application shell.

## Install

Use **Rust 1.100 or later** with **GPUI 0.3**. Update the host application's
GPUI dependencies together and remove any workspace override for GPUI 0.2.
The adapter re-exports `gpui` and `ruviz`. An app that opens its own windows
also needs the platform backend.

```toml
[dependencies]
gpui = "0.3"
gpui_platform = { version = "0.3", features = ["font-kit", "runtime_shaders", "wayland", "x11"] }
ruviz = { version = "0.15.2", features = ["3d"] }
ruviz-gpui = { version = "0.15.2", features = ["3d"] }
```

Start the application with `gpui_platform::application()`. GPUI 0.3 opens
windows asynchronously. The [shared example helper](examples/support/mod.rs)
awaits the opening task before activating the app and reports startup failures.

### Smaller builds

The default adapter features are `clipboard`, `parallel` and `ndarray-support`.
For a host that supplies its own export UI and uses ordinary Rust slices, a
minimal 2D configuration is

```toml
[dependencies]
ruviz = { version = "0.15.2", default-features = false }
ruviz-gpui = { version = "0.15.2", default-features = false }
```

Cargo combines features from every dependency. Enable `parallel` for parallel
CPU rendering and `ndarray-support` for ndarray inputs. Disabling `clipboard`
removes the clipboard methods, menu entries and copy shortcut. Save PNG uses
the host GPUI dialog in every build. The platform features shown above support
the examples on all three desktop platforms. Hosts can select just the
backends they use.

## What This Crate Provides

- an embeddable GPUI plot view for static and interactive plots
- configurable image and hybrid presentation modes
- pan, zoom, hover, selection, and context-menu integration
- absolute-window coordinate conversion and frame-aware click/hover callbacks
- PNG save and clipboard-copy actions routed through the host platform
- static and interactive image-backed 3D views with background rendering

## 3D plots

The 3D builder accepts a normal ruviz 3D builder or an existing
`InteractivePlot3DSession`:

```rust,ignore,reason=requires-a-gpui-view-context
let plot = ruviz_gpui::plot3d_builder(
    ruviz::surface(&x, &y, &z)
        .title("Surface")
        .xlabel("x")
        .ylabel("y")
        .zlabel("z"),
)
.interactive()
.fill()
.on_pick(|hit| println!("picked {hit:?}"))
.on_error(|error| eprintln!("render failed: {error}"))
.build(cx);
```

Primary-button drag orbits, secondary/middle drag pans, the wheel zooms, and a
double-click or Escape resets the camera. Use `.static_view()` to keep
responsive resize and replacement while ignoring user input. Rendering runs on
GPUI's background executor with latest-request-wins scheduling, and the last
good frame remains visible while a newer frame is pending.

Use `RuvizPlot3D::set_plot` to replace the scene and reset its camera, or
`RuvizPlot3D::set_plot_keep_view` to replace the scene while retaining the
current camera. The older `set_plot_keep_camera` spelling remains as a
deprecated compatibility alias. Direct `session_mut()` access is also
deprecated because GPUI cannot automatically observe mutations made through
the returned core session.

The adapter is image-backed. With `3d-gpu`, a worker-owned GPU renderer is
created lazily and retained across frames, but each completed frame is read back
and uploaded as a GPUI image. The feature does not imply zero-copy or direct
GPUI texture presentation. Without `3d-gpu`, the worker uses CPU rendering.

## Molecular spheres

Pass `ruviz::spheres3d(&atoms)` directly to `plot3d_builder`. Call
`RuvizPlot3D::set_sphere_shading(enabled, cx)` to update lighting while preserving
camera, zoom, active drag, and selection. `set_plot_keep_view` remains the route
for replacing atom coordinates or whole structures.

Each `Sphere3D` has an application-owned ID, center, data-space radius, and color
including alpha. Sphere hits return the ID in `hit.sources()[0]`. See the
[molecular guide](../../docs/guide/13_molecular_views.md) for lighting, transparent
context, picking, and software/export behavior.

Run the example with:

```sh
cargo run --release --example molecular_spheres --features 3d-gpu
```

Use `--features 3d` for software rendering. The example has a shading toggle,
mixed elements/radii, bonds, a cutoff guide, faded context, and a path overlay.

## Coordinates and pointer callbacks

Context menus are drawn above ordinary host overlays, including range handles.
If the host captures pointer presses before the plot receives them, check
`RuvizPlot::is_context_menu_open()` and leave presses to the menu while it is open.
This display/input state does not change the plot's numerical data or viewport.

![The plot context menu appears above rexafs range overlays](../../docs/assets/rustdoc/gpui-context-menu-rexafs.jpg)

Native macOS validation in rexafs: **Reset View** remains clickable over a
range boundary. The screenshot uses the public CC0
[Cu room-temperature measurement](https://github.com/XraySpectroscopy/XASDataLibrary/blob/284edcc1752ede0dd41c7e66eb2dbf6cf9589980/data/Cu/cu_metal_rt.xdi)
from the XAS Data Library (APS 13-ID-C).

`RuvizPlot::data_at` maps an absolute GPUI window `Point<Pixels>` into the
currently displayed data coordinates. `RuvizPlot::screen_at` performs the inverse
mapping and also returns an absolute window point. Both return `Ok(None)` before a
displayed layout is available or when the requested position is out of bounds;
applications do not need to estimate plot margins or presentation scaling.

Click and hover handlers receive the same `PlotPointerEvent` payload, including
the absolute window position, backing-frame viewport position, optional data
position, displayed viewport snapshot, and frame-aware `HitResult`:

```rust
let plot = plot_builder(plot)
    .on_plot_click(|event| {
        println!("click: data={:?}, hit={:?}", event.data_position, event.hit);
    })
    .on_plot_hover(|event| {
        println!("hover: window={:?}, data={:?}", event.window_position, event.data_position);
    })
    .build(cx);
```

Builder callbacks are convenient for simple thread-safe observers. Host views
that update GPUI state should normally subscribe to the plot entity so the
handler receives a usable GPUI context:

```rust,ignore,reason=gpui-host-subscription
let plot = plot_builder(plot).build(cx);
let subscription = cx.subscribe(
    &plot,
    |this, _plot, event: &ruviz_gpui::PlotPointerEvent, cx| {
        this.last_pointer_event = Some(event.clone());
        cx.notify();
    },
);
```

Keep the returned subscription alive with the host view. Existing
`PlotPointerEvent` subscriptions remain supported. Render failures use a
dedicated API so pointer-event subscription inference remains source
compatible: use `.on_error(...)` for a thread-safe observer and inspect
`RuvizPlot::last_error()` from host state.

The adapter keeps the last good frame visible after a current render error and
suppresses errors from superseded work. An identical failed request is latched
instead of being rescheduled on every GPUI notification. Resize, replacement,
reactive changes, and accepted interaction clear that latch automatically; call
`RuvizPlot::retry_render` to clear the reported error and retry explicitly.

Click events run on a primary-button release for a non-drag gesture. With normal
platform double-click delivery, the completed click-count 1 release may emit
before click-count 2 is known; the click-count 2 release emits no additional
click, so the complete sequence produces at most one click event.
Built-in hover and tooltip processing continues alongside hover callbacks.

## Live 2D plots

For a visible plot with a known layout, a data notification can start a
background render before the next prepaint. Completed snapshots can be
shown while another update is pending. Size, time, and view changes still
supersede obsolete frames. Unchanged overlay textures can be reused across
data updates, including annotations on plots with fixed axes.

`RuvizPlot::displayed_frame_info()` reports the installed backing size in
physical pixels, the base generation, and the core render statistics. Count
changes to `base_generation` within one session to measure new plot bases.
Repainting a retained image or changing only the overlay keeps the same
base generation. Core rendering, GPUI paint callbacks, and monitor refresh
each have their own timing.

## Platform Notes

`ruviz-gpui` currently supports:

- macOS
- Linux
- Windows

On Linux the examples enable X11 and Wayland. PNG export uses GPUI's native
path prompt, so the adapter no longer requires GTK3 for file dialogs. On macOS
the optional hybrid GPU path uses a Core Video pixel buffer pool. GPUI and
the plot can retain earlier frames without subsequent uploads overwriting them.

## Export and interaction

`RuvizPlot::export_image()` and `RuvizPlot3D::export_image()` return an owned
straight-alpha RGBA image of the last installed image-backed frame. The 2D
method includes the overlay. Both return `None` before the first frame. A
native 2D surface also returns `None`. Use
`RuvizPlot::capture_visible_view_image(window)` when a synchronous render is
acceptable as a fallback. During a 3D camera move, `is_frame_current()`
indicates whether the displayed frame matches the current scene, camera and
target. Wheel zoom and active camera drags continue while a previous camera
update renders. Picking waits for a current frame.

## Examples

Runnable examples live in the crate:

```sh
# from adapters/gpui/ (it is its own Cargo workspace)
cargo run --example static_embed
cargo run --example observable_embed
cargo run --example streaming_embed
cargo run --example coordinate_events
cargo run --example plot3d_embed --features 3d
```

## Updating Data and Replacing Plots

For data-only changes, build the plot once with `line_source` or
`scatter_source` and use `Observable<Vec<f64>>` for the changing coordinates.
Replace a complete vector with `Observable::set`; the existing interactive
session and its subscriptions stay in place:

```rust
use ruviz::{data::{BatchUpdate, Observable}, prelude::*};

let x = Observable::new(vec![0.0, 1.0, 2.0]);
let y = Observable::new(vec![0.0, 1.0, 4.0]);
let plot: Plot = Plot::new().line_source(x.clone(), y.clone()).into();

{
    let mut batch = BatchUpdate::new();
    batch.add(&x);
    batch.add(&y);
    x.set(vec![0.0, 2.0, 4.0]);
    y.set(vec![1.0, 3.0, 9.0]);
}
```

Reactive rerendering retains a user-customized visible view. If the visible
view still matches the base view, it may autoscale to the replacement data.
`BatchUpdate` defers each observable's notifications until guard drop, and
repeated changes within each observable are coalesced. Separate observables
still flush independently; the guard is not a shared data lock, so concurrent
readers can observe the two objects independently.

Use `RuvizPlot::set_plot` only when the plot definition itself must change. It
replaces the whole interactive session and resets the visible and home views,
pointer, drag, hover, selection, and reactive subscriptions. The last good frame
stays visible while the replacement renders or if that render fails. Existing
in-flight work remains the sole physical render and is superseded; the newest
replacement request is coalesced behind it. `RuvizPlot::set_plot_keep_view`
performs the same replacement but queues old visible data bounds for restoration
when the old view was customized. Restoration happens during the replacement's
next render, after its data bounds have been resolved for the configured time.
Incompatible bounds are discarded and the replacement keeps its natural view.

## Related Docs

- Root crate docs: <https://docs.rs/ruviz>
- Repository README: <https://github.com/Ameyanagi/ruviz/blob/main/README.md>
- GPUI example directory: <https://github.com/Ameyanagi/ruviz/tree/main/adapters/gpui/examples>
- Release notes: <https://github.com/Ameyanagi/ruviz/tree/main/docs/releases>
