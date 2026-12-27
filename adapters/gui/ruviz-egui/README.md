# ruviz-egui

App-owned retained egui widgets for static and interactive ruviz plots. The
host supplies the application shell.
`eframe` is a development dependency used by the examples.

```rust
use ruviz::core::Plot;
use ruviz_egui::plot_builder;

let mut plot = plot_builder(
    Plot::new()
        .line(&[0.0, 1.0, 2.0], &[0.0, 1.0, 0.0])
        .title("Interactive"),
)
.interactive()
.fill()
.prefer_gpu(false) // optional; presentation is still image-backed
.build();

egui::CentralPanel::default().show(ctx, |ui| {
    let response = plot.show(ui);
    if let Some(hit) = response.clicked {
        println!("{hit:?}");
    }
});
```

`RuvizPlot::show` never renders an image. It translates current egui input,
drains already-completed work, updates existing `TextureHandle`s, and
schedules at most one background render plus one coalesced newest request. The
last good texture remains visible during rendering and after errors. Reactive
2D session changes call `egui::Context::request_repaint`.

Live 2D sources can advance while a render is in flight. The widget presents
each completed coherent data snapshot and then catches up to the newest
source values. A newer queued data update does not discard the completed
image. Size, scale, time, view, and plot replacement still invalidate obsolete
completions. Pan, wheel zoom, brush, and reset navigation remain available
against matching displayed geometry while only reactive data is pending. New
point picking and hover require a fully current frame. A live brush can finish
through its own pending overlay updates. External view or overlay mutations,
focus loss, and clipping retain the normal stale-input protections.

`displayed_frame_info()` reports the installed image's physical size, base
generation, and core render statistics. Count changes to `base_generation`
within one session to distinguish new base images from cached repaints and
overlay updates. `stats.current_fps` is the reciprocal of core render time.

2D frames are presented as two stacked textures — the plot base and the
interaction overlay — and are never flattened on the CPU for display. A hover,
tooltip, or brush update leaves the base layer untouched, so only the
changed rectangle of the overlay is uploaded when the previous frame is
still installed. If an intermediate frame was skipped, the widget uploads
the complete overlay to avoid stale pixels. Saving or copying the plot composes the two
layers on demand. Changed layers are converted into egui pixels on the render
worker. A clean cached layer is converted on the UI thread only if its earlier
dirty completion never reached this widget. All rendering for one widget
runs on a single background thread that starts when the widget first needs a
frame in a visible area.

Dropping the widget closes the worker's request channel immediately. The
worker finishes any in-flight render and exits.

Fully clipped plots keep their last image and defer resizing, rendering and
texture uploads. A 2D plot also suspends its reactive repaint listener.
Explicit setters can still request a redraw. An in-flight worker may wake
the UI once to report completion or an error. When the plot becomes visible
again, it resumes listening and renders any changes. Scrolling an unchanged
plot back into view reuses its installed frame.

Render errors, including a failed worker startup, are returned in
`response.error` and retained by `last_error()`. Call `retry_render()` to
explicitly retry the unchanged current plot or 3D view.
Newer reactive source values do not hide a 2D worker error. Errors from an
obsolete session, target, view, or overlay remain suppressed.

Static mode disables input but retains resize, replacement, and reactive
redraws. Interactive 2D mode supports hover, click selection, scroll zoom,
drag pan, right-drag or shift-drag brush selection, Escape/double-click reset,
and release-outside cancellation.

Right-click without dragging opens the plot context menu in both interactive
and static mode. It can reset or fit the view, save the installed frame as PNG,
copy that frame to the clipboard, and enable or disable interaction. These
image actions reuse the last displayed frame. Save PNG captures the layer
handles, then opens the native dialog on a worker. Only after you choose a
path does the worker composite the layers and write the PNG atomically.

Use `set_size(PlotSize::FixedPixels { width, height })` or
`set_size(PlotSize::Fill)` to update a retained widget's layout without
replacing its plot. `set_image_fit(ImageFit::Cover)` changes presentation
without requesting an unchanged render. Both APIs also work on 3D widgets.
`size()` and `image_fit()` return the current settings.

`export_image()` returns an `Option<Arc<ruviz::core::Image>>` containing the
last displayed frame without scheduling work. It shares the retained image
when possible and composites an active 2D overlay on demand. This lets hosts
implement their own save UI or process the displayed pixels. Before the first
completed frame, it returns `None`.

Pointer input is accepted only over the visible fitted image. Wheel zoom is
claimed by the plot so a containing egui scroll area does not scroll at the
same time, including while a newer frame is pending. In 2D, navigation can
continue during live updates when the displayed geometry still matches.
An overlay update preserves hover and
lets an active brush finish while the underlying plot is unchanged. In 3D,
wheel zoom continues during camera updates if the scene and target still match.

## 3D

Enable the `3d` feature:

```rust
let mut plot = ruviz_egui::plot3d_builder(
    ruviz::surface(&x, &y, &z).title("Surface"),
)
.interactive()
.fixed_pixels(640.0, 360.0)
.build()?;

let response = plot.show(ui);
if let Some(hit) = response.picked {
    println!("{hit:?}");
}
```

Left-drag orbits, middle/right-drag pans, the wheel zooms, click picks, and
Escape/double-click resets the camera. A 3D context menu also provides
isometric, front, back, left, right, top, and bottom camera views.
`set_plot_keep_view` preserves a user-customized 2D visible view or the 3D
camera where valid. An untouched 2D view uses the replacement plot's natural
bounds.

The 3D render worker converts RGBA pixels to egui's premultiplied-alpha
representation before the UI thread uploads the texture. Pointer coordinates are mapped through the
actual fitted image rectangle at the current fractional HiDPI scale.

The `gpu` and `3d-gpu` features forward ruviz's feature graph. Presentation
always remains image-backed. The `gpu` feature asks the retained 2D session to
use ruviz's diagnosed GPU path where supported. With `3d-gpu`, a dedicated
worker retains the GPU renderer across requests, reads each completed frame
back to CPU memory, and then uploads it to egui. This is not direct or
zero-copy GPU presentation. The default and plain `3d` feature use the
software renderer.

## Dependency controls

Default features preserve native PNG dialogs, egui's bundled fonts, ndarray
data support, and ruviz's parallel rendering. Each is optional:

| Feature | Effect |
| --- | --- |
| `default-fonts` | Include egui's bundled UI fonts. Hosts may supply fonts themselves. |
| `file-dialog` | Include `rfd` and `pollster` for the native Save PNG action. |
| `ndarray-support` | Forward `ruviz/ndarray_support` for ndarray data inputs. |
| `parallel` | Forward `ruviz/parallel` for supported parallel rendering. |

For a host that supplies its own egui fonts and export UI:

```toml
ruviz-egui = { version = "0.17.0", default-features = false, features = ["parallel"] }
```

Without `file-dialog`, the context menu omits Save PNG.
`export_image()` and Copy Image remain available. Clipboard delivery uses
the egui host integration. Without `parallel`, rendering uses ruviz's serial
fallback. Cargo unifies dependency features, so another dependency on `egui`
or `ruviz` may enable fonts, ndarray, or parallelism for the application.

Run the examples with:

```text
cargo run --manifest-path adapters/gui/ruviz-egui/Cargo.toml --example dashboard
cargo run --manifest-path adapters/gui/ruviz-egui/Cargo.toml --features 3d --example three_d
cargo run --manifest-path adapters/gui/ruviz-egui/Cargo.toml --features 3d --example mixed_dashboard
```
