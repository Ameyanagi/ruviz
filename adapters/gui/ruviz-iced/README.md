# ruviz-iced

Native, image-backed Iced 0.14 widgets for ruviz. The application owns plot
state in the usual Elm model; no rendering occurs in `view`, layout, or paint
callbacks.

## Dependency features

The default features preserve the native menu, core parallel rendering and
ndarray support, and Linux window backends. Smaller applications can disable
defaults and select what they use:

```toml
ruviz-iced = { version = "0.15.2", default-features = false, features = ["parallel", "x11"] }
```

| Feature | Effect |
| --- | --- |
| `clipboard` (default) | Native image copy through arboard. |
| `file-dialog` (default) | Native PNG save dialog through rfd. |
| `parallel` (default) | ruviz's parallel CPU renderer. |
| `ndarray-support` (default) | ruviz's ndarray input support. |
| `x11`, `wayland` (default) | Iced's Linux window backends. |
| `3d`, `gpu`, `3d-gpu` | Additional ruviz render backends, as described below. |

On Linux, enable at least one of `x11` or `wayland`, either here or through the
application's own Iced dependency. Cargo combines features selected by all
dependencies, so a host can still enable features omitted by this adapter.
When a native export feature is disabled, its menu action is omitted. The
snapshot API below works without either native export dependency.

The adapter enables Iced's `image-without-codecs` feature: it uploads RGBA
buffers directly, so it does not enable the full default decoder set, such as
AVIF and EXR. Hosts that also load encoded images can enable Iced's `image`
feature themselves.

## 2D

```rust
use iced::{Element, Subscription, Task};
use ruviz::prelude::Plot;
use ruviz_iced::{Message as PlotMessage, PlotState, plot};

struct App {
    plot: PlotState,
}

enum Message {
    Plot(PlotMessage),
}

fn new() -> (App, Task<Message>) {
    let mut plot = PlotState::interactive(
        Plot::new().line(&[0.0, 1.0], &[1.0, 2.0]),
    )
    .fill();
    let initial = plot.request_render().into_task().map(Message::Plot);
    (App { plot }, initial)
}

fn update(app: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Plot(message) => {
            let update = app.plot.update(message);
            // Inspect update.event() for selection, reset, or render errors.
            update.into_task().map(Message::Plot)
        }
    }
}

fn subscription(app: &App) -> Subscription<Message> {
    app.plot.subscription().map(Message::Plot)
}

fn view(app: &App) -> Element<'_, Message> {
    let plot: Element<'_, PlotMessage> = plot(&app.plot).into();
    plot.map(Message::Plot)
}
```

Use `PlotState::static_view` when the plot should resize but ignore input.
Interactive 2D supports hover, click selection, left/middle drag pan, scroll
zoom, right-drag rectangular zoom, double-click reset, and Escape reset when
idle. A right-click without a drag opens the plot menu with reset, fit, PNG
save, native image copy, and interaction controls. Escape, release outside,
and focus loss cancel an active drag.

Static plots also expose the menu, so their presented image can be saved or
copied. “Enable interaction” turns gestures on without replacing the retained
state; disabling interaction leaves the menu available so it can be enabled
again. The Windows Menu key and Shift+F10 open the menu while the plot is
hovered.

`set_plot` resets the viewport; `set_plot_keep_view` restores the old visible
bounds only when the user customized them. An untouched view uses the
replacement plot's natural bounds. Both retain the last frame until the new
one has rendered and been allocated by Iced.

`is_frame_current()` reports whether the presented frame matches the latest
session changes. It is false before the first image is allocated and while
the visible plot or overlay is stale.

During continuous reactive data updates, a completed 2D frame can be displayed
while a newer data revision is pending. Rendering and image allocation share
one in-flight slot, with only the newest pending request retained. This lets
the plot keep advancing when data arrives faster than a frame can be rendered
and uploaded; after updates stop, it catches up to the final data revision.
Changes to the plot, size, scale, time, viewport, or interaction state still
reject older work. Pan and brush gestures can start while reactive data is
pending if the displayed viewport and adapter target still match. Hover and
click selection require a fully current frame, so displaying an earlier data
revision does not permit picking against stale geometry. A pending request
already covered by the installed current frame is consumed without another
cached render. Render panics release the worker slot, and genuine render or
allocation failures remain observable while reactive producers are active.

## Live 2D plots

Iced normally uploads images on its background worker. For a visible plot
updated frequently, try uploading during the widget's next redraw.

```rust
use ruviz_iced::{PlotState, UploadMode, ruviz::prelude::Plot};

let state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]))
    .upload_mode(UploadMode::OnRedraw);
```

`OnRedraw` avoids waiting for another asynchronous upload callback. The
[`dashboard_2d` example](examples/dashboard_2d.rs) uses this mode. The plot
still renders off the UI thread. Iced may block that thread while transferring
the image to the GPU, and a hidden widget waits until it receives a redraw.
Measure draw intervals on the target hardware. Use the default
`UploadMode::Background` for expensive uploads or widgets that must update
outside the current view. Both modes retain the previous image until the
entire replacement is ready.

`PlotState::displayed_frame_info()` returns the installed physical size,
base generation, and core render statistics. Count changes to
`base_generation` during drawing to measure fresh plots. Cached repaints
and overlay updates can leave the base unchanged. The counters are local
to one session.

## Capturing a presented image

Both `PlotState` and `Plot3DState` expose `snapshot()`. A snapshot shares the
presented pixel buffers and stays valid after a redraw or plot replacement.
It includes the exact presented tooltip or selection overlay. Capturing it
does not render, copy pixels, or retain an Iced renderer allocation.

Compose an owned image on a worker when implementing a custom export flow:

```rust
use ruviz_iced::{PlotSnapshot, ruviz::core::{Image, PlottingError}};

fn export(snapshot: PlotSnapshot) -> iced::Task<Result<Image, PlottingError>> {
    iced::Task::perform(async move { snapshot.into_image() }, |result| result)
}
```

`snapshot()` returns `None` until the first frame has been allocated.
`PlotSnapshot::size_px()` reports its physical dimensions; `into_image()`
allocates one RGBA image and composites any overlay. Release snapshots when
they are no longer needed so their shared frame pixels can be reclaimed.

## 3D

Enable `3d`, then use `Plot3DState::interactive` and `plot3d` with the same
message/task pattern:

```rust
# use ruviz_iced::Plot3DState;
let plot = Plot3DState::interactive(
    ruviz::scatter3d(&[0.0, 1.0], &[0.0, 1.0], &[0.0, 1.0]),
)?;
# Ok::<_, ruviz::core::PlottingError>(plot)
```

Interactive 3D supports left-drag orbit, middle/right-drag pan, scroll zoom,
click picking, reset, and release-outside cancellation. Camera changes are
reported as `Event::CameraChanged`; `set_plot_keep_view` keeps the
authoritative camera. Its right-click menu adds an Iced-native Camera view
submenu with isometric, front, back, left, right, top, and bottom views.

Menu opening and export do not request a plot render. Save and copy operate on
the exact RGBA frame already presented by Iced. Right-drag remains a
full-resolution gesture; no reduced-resolution interaction preview is used.

## Choosing an Iced renderer (required)

`ruviz-iced` depends on `iced` with `default-features = false` so that the
application, not the adapter, picks the renderer. That means **your** crate has
to enable it:

```toml
[dependencies]
iced = { version = "0.14", features = ["wgpu", "crisp"] }
ruviz-iced = "0.15.2"
```

- `wgpu` — GPU presentation. Without it Iced falls back to the `tiny-skia` CPU
  renderer, which rescales the whole plot image on the CPU into the fitted
  content rectangle on every frame. At HiDPI sizes that alone costs more than
  the plot render.
- `crisp` — pixel-snapped drawing, which keeps axes, gridlines, and text sharp
  instead of resampled.
- Keep `tiny-skia` as well if you want a software fallback; Iced prefers `wgpu`
  and falls back automatically when no adapter is available.

Iced's own default feature set contains `wgpu`, `crisp`, and `tiny-skia`, so a
plain `iced = "0.14"` dependency already has all three.

## Sizing, HiDPI, and rendering

- `.fill()` uses available Iced layout space;
  `.fixed_pixels(width, height)` uses logical pixels (`.fixed` is an alias).
- Fractional scale factors round physical backing dimensions up and pointer
  input is mapped through the exact fitted image rectangle.
- Raw Iced image handles always receive straight RGBA. An opaque layer shares
  its native pixels with the handle, saving a full RGBA copy (3.52 MiB for
  1280 × 720). The worker converts translucent premultiplied layers once.
  A reused allocation skips both the alpha scan and the transfer.
- The 2D scheduler permits at most one render or image allocation in flight
  and coalesces pending requests across the whole lifecycle. Replayed or
  out-of-order completions cannot install an image or release another request's
  slot. A coherent frame from an earlier reactive data revision may be shown
  while newer data is queued; old plot incarnations and frames invalidated by
  layout, time, viewport, or interaction changes are rejected.
- Reactive 2D changes wake Iced through a capacity-one coalescing
  subscription.
- 2D frames are presented as two stacked images: the plot base and, when a
  crosshair, tooltip, selection, or dynamic annotation is active, an overlay
  drawn over it in the same fitted rectangle. The blend happens in the
  renderer, not on the CPU. A hover that only changes the overlay reuses the
  existing base allocation, so nothing re-uploads the full plot image. Save
  PNG and Copy image flatten the two layers on demand, off the UI thread.
- 3D moves the renderer's owned RGBA buffer directly into Iced. Render and
  allocation messages carry cheap image handles and stamps; validating an
  allocation does not clone the full image on the UI thread.
- Hover moves that arrive while a render is in flight are coalesced, not
  dropped: the newest pointer position is replayed against the next current
  frame. No hover event is ever derived from stale geometry.
- Pointer motion outside an idle plot does not publish adapter messages.
  Hovering unchanged content and clearing an already-empty hover do not
  schedule image renders; leave transitions and captured drags still route
  while a frame is stale.
- Wheel input is normalized to logical pixels and clamped per event, so a
  trackpad flick is one proportional zoom step instead of several.

CPU image rendering is the default. `3d-gpu` uses a worker-retained GPU
renderer and reads the result back into a CPU RGBA image for Iced. It is not
zero-copy presentation.

## Examples

```sh
cargo run --manifest-path adapters/gui/ruviz-iced/Cargo.toml --example dashboard_2d
cargo run --manifest-path adapters/gui/ruviz-iced/Cargo.toml --features 3d --example dashboard
cargo run --manifest-path adapters/gui/ruviz-iced/Cargo.toml --features 3d --example static_dashboard
```

The mixed dashboard shows independently retained 2D and 3D widgets in one
native window.
