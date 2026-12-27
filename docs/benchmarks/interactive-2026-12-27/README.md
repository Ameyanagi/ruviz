# Interactive rendering measurements, 27 December 2026

These local measurements compare the v0.16.0 source (`dc206db`) with the combined
changes across the stack. They include dependency updates, so they cannot isolate
the effect of a single commit. The machine was an Apple M4 running macOS with
Rust 1.100.1. Other builds were running during timing collection.

## Rendering after one append

| Initial points | Baseline median | Updated median | Change in time |
| ---: | ---: | ---: | ---: |
| 1,000 | 426.5 µs | 450 µs | +5.5% |
| 100,000 | 1,052.5 µs | 449 µs | −57.3% |
| 1,000,000 | 8,199.5 µs | 527 µs | −93.6% |

The short series took 23.5 µs longer in this sample. At one million points the
median fell by 7.67 ms. These timings cover the render call alone and exclude
the append, presentation and input handling.

To repeat the workload, build in release mode with LTO and one codegen unit.

1. Fill a `StreamingXY` of capacity `n + 64` with points `(i, 0.4)` for
   `i` from 0 through `n - 1`. Set the x limits to `[0, n + 64]` and y limits to `[0, 1]`.
2. Prepare an interactive line plot and draw once at 640 × 480, scale 1, time 0.
3. For each `i` from 1 through 13, append `(n + i, 0.4)` and time
   `render_to_surface` in whole microseconds. Check that every measured frame
   reports `used_incremental_data`.
4. Repeat for six pairs, alternating which build runs first. Pool all 78 samples
   for each build and size before taking the median.

[All 468 observations](append.csv) are sorted within each row. The columns
record ranks within one run, so they do not preserve frame order.

## Allocations and frame delays

| Probe | Baseline | Updated |
| --- | ---: | ---: |
| 2,048 × 2,048 heatmap, peak additional requested bytes | 134,348,898 | 33,638,322 |
| Same heatmap, bytes still live after construction | 33,605,554 | 33,605,554 |
| Second 320 × 240 GIF frame, allocation calls | 77,101 | 21 |
| Encoded delay at 10 / 25 / 50 fps | 30 / 30 / 30 ms | 100 / 40 / 20 ms |

The heatmap probe tracked requested heap bytes while constructing
`heatmap_fn` with `x + y` over the unit square, including conversion to a plot.
All three repetitions gave the same counts. Drawing and process RSS are outside
this measurement. For GIFs the probe recorded three solid RGB frames per rate,
reset the allocation counter before each call to `record_frame`, and read the
delays from the GIF control extensions.

## Native overlay upload

The egui test moved a tooltip from (100, 80) to (105, 80) on a 640 × 360 target.
The texture update started at (104, 32) and measured 51 × 44 pixels, or 8,976
bytes at four bytes per pixel. After skipping a completion, egui replaced the
whole texture (921,600 bytes). These are pixel payloads. The test does not
measure GPU transfer time or display frame rate.

Run the [egui regression test](../../../adapters/gui/ruviz-egui/src/two_d.rs)
to check the patch and full replacement paths. Exact patch dimensions can vary
with text metrics.

```sh
cargo test --manifest-path adapters/gui/Cargo.toml --locked -p ruviz-egui --lib --all-features overlay_uploads_a_patch_only_against_the_installed_frame
```

## Notebook and demo

Both Chromium captures use the same 201 points and the same 8 × 3 inch figure
at 100 dpi in a 960 CSS pixel container. The original widget used its default
640 × 480 viewport. The updated widget honors the requested 800 × 300 size.

| Before | After |
| --- | --- |
| ![Original plot at 640 × 480](widget-before.png) | ![Wider plot at 800 × 300 with an Actions button](widget-after.png) |

With **Actions** focused, Enter opens the menu and Down Arrow focuses **Save SVG**.

![Keyboard focus on Save SVG](widget-actions.png)

In the demo, one Right Arrow press moved the slider from 4.25 to 4.26 seconds.
The slider's accessible value and visible label both read `4.26 s`. The live
region announces play and pause transitions.

![Paused signal with the time slider focused at 4.26 seconds](playback.png)
