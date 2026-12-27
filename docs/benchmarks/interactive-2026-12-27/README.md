# Interactive rendering measurements, 27 December 2026

## Short-stream fix

A 640 × 480 render has 307,200 pixels regardless of the number of points.
The renderer now checks alpha in blocks of 256 pixels. Opaque blocks need
no conversion. Mixed blocks keep the per-pixel rounding and transparency rules.

The comparison uses the parent (`602c2e8`), the original rendering changes
(`f8b544e`) and the fix (`b257ac9`). Timing cells give median / p95 in microseconds.
The last column compares medians. Each workload includes 312 measured frames
per revision and size on a shared Apple M4 running macOS with Rust 1.99.1.

At 1,000 points the fixed revision beat both earlier revisions in all 24
rounds on the original workload and 23 of 24 on the visible extension. Every
larger case was faster in all 24 rounds. Compare revisions within a workload
because other CPU activity varied between runs. These probes time incremental
renders. When an append changes pixels near ticks or spines the renderer now
falls back to a full redraw, which these timings exclude.

### Original one-unit append

![Render time after one append, by revision and size](fixed-latency.png)

| Initial points | #220 parent | #221 before fix | #221 fixed | Fixed vs parent |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 226.6 / 322.4 | 245.9 / 414.5 | 129.8 / 299.8 | -42.7% |
| 100,000 | 548.3 / 690.6 | 244.9 / 401.0 | 131.3 / 275.5 | -76.1% |
| 1,000,000 | 3,843.9 / 4,940.3 | 258.6 / 329.7 | 139.8 / 219.0 | -96.4% |

### Visible line extension

One unit advances the line by less than a pixel at large sizes. Some appends
can leave the raster unchanged. This second workload advances x by 1% of the
initial point count and fixes the x limits at 0 and 1.2 times that count.
This moves the line endpoint several pixels on every frame at all three sizes.

| Initial points | #220 parent | #221 before fix | #221 fixed | Fixed vs parent |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 313.4 / 488.1 | 336.2 / 742.4 | 195.9 / 451.9 | -37.5% |
| 100,000 | 806.8 / 1,092.7 | 333.8 / 723.0 | 180.3 / 357.6 | -77.7% |
| 1,000,000 | 5,305.2 / 7,219.3 | 361.2 / 506.8 | 182.3 / 343.5 | -96.6% |

[Original workload](original.csv) and [visible extensions](visible.csv) contain
the frame timings in nanoseconds. The [reproduction script](reproduce.sh)
builds each revision separately, runs all six orders four times, and reports
both workloads. Run it from the repository root with the three commits available.

```sh
bash docs/benchmarks/interactive-2026-12-27/reproduce.sh
```

## Before the short-stream fix

![Median render times by revision and stream size](latency.png)

| Initial points | v0.16.0 · `dc206db` | Dependencies · `602c2e8` | Rendering · `f8b544e` |
| ---: | ---: | ---: | ---: |
| 1,000 | 226.4 / 291.8 | 226.1 / 326.3 | 245.5 / 394.9 |
| 100,000 | 543.5 / 702.2 | 546.4 / 897.2 | 247.4 / 368.1 |
| 1,000,000 | 3,646.0 / 4,511.4 | 3,659.6 / 4,751.6 | 250.0 / 315.2 |

Each timing cell gives the median and 95th percentile in microseconds for the same
640 × 480 append workload described below. The comparison uses the default
features, Rust 1.99.1 and a separate release build directory per revision.
Each build starts with its revision's lockfile. All six run orders repeat four
times, yielding 312 timed frames per cell. Each process draws one warmup frame
per size. The p95 uses linear interpolation between sorted samples.

At 100,000 and one million points the rendering revision had a lower median
than its immediate parent in all 24 rounds. At 1,000 points it took about
19 µs longer overall and was slower in 23 of 24 rounds. The dependency
revision alone changed all three medians by less than 1%. Its p95 values
were higher, so the results do not establish equivalent tail latency.

The chart and table use the quieter of two runs. The machine was shared.
An [earlier run with concurrent CPU work](isolated-busy.csv) found the same
direction for the rendering change at all three sizes. The median times for
the dependency and rendering revisions were 354.4 vs 365.4 µs, 835.2 vs
406.0 µs and 5,862.2 vs 378.6 µs, respectively.

[Raw frame timings in nanoseconds](isolated.csv) preserve the order of all
2,808 frames in the earlier comparison. The [probe](probe.rs) also generates
the image comparisons below.

## Initial run under load

The first comparison used the v0.16.0 source (`dc206db`) and the combined stack.
Other builds were running. These measurements include dependency changes.
Keep the two runs separate because the builds and machine load differ.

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

## Streaming image checks

Each pair shows the base layer after the same append with #220 on the left
and #221 on the right. The probe compares all 307,200 RGBA pixels against
a fresh render for that revision.

| Before | After |
| --- | --- |
| ![Red stream incorrectly covers the blue line](crossing-before.png) | ![Blue line stays above the red stream](crossing-after.png) |
| ![Translucent background becomes brighter](alpha-before.png) | ![Translucent background keeps its color](alpha-after.png) |

The crossing went from 1,887 differing pixels to zero. In the second example
the corner changed from `(128, 199, 239, 128)` to the expected `(64, 100, 120, 128)`.
The number of differing pixels fell from 303,290 to eight. Those eight pixels
are at the stroke join and endpoint, so the incremental path still has a
small rasterization difference.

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

| Matching frame | Skipped frame |
| --- | --- |
| ![Moved tooltip with patch boundary marked in red](egui-patch.png) | ![Full replacement clears the old tooltip](egui-fallback.png) |

These are composites from the test. The red outline was added outside the
upload rectangle. All 419 changed pixels fell within it. Applying the patch to
the old overlay reproduced the complete new overlay across all 230,400 pixels.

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

## Pointer input

Chromium pressed at (250, 240) in a 640 × 480 notebook canvas. Under pointer
capture the probe dispatched synthetic moves to (350, 240) and released there.
The table counts `putImageData` calls through release, excluding pointer down.

| Gesture | v0.16.0 | Updated widget |
| --- | ---: | ---: |
| One move to the endpoint | 2 | 2 |
| 50 moves before the next animation frame | 51 | 2 |
| 50 moves with immediate release | 51 | 2 |
| Five batches of ten moves, one per animation frame | 51 | 6 |

[All eight cases](widget-drag.csv) ended with the same canvas PNG as a single
move within each build. The comparison measures canvas writes, excluding
presentation latency and display refresh rate.
