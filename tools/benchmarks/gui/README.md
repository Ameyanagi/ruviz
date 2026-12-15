# Native plot frame pacing

This suite measures how often a GPUI, Iced or egui window draws a **new 2D plot
base**. It also times redraws of an unchanged image and runs the same workload
without a GUI. Each native probe opens a visible, fixed-size window, warms it
up, records the samples in memory, prints them after timing ends and quits.

See the [Apple M1 measurements](results/README.md) for a comparison of
GPUI, both Iced upload modes and the two egui renderers at three sizes.

## Quick start

Run from the repository root with Python 3.10 or later, the pinned Rust toolchain
and a working desktop session. The first run builds optimized binaries with the
adapter lockfiles. Keep the windows visible on one display, disable power saving
if appropriate and avoid running other benchmarks or builds at the same time.
With `uv` installed, `make bench-gui` runs one pass with the defaults.
Pass options with `make bench-gui GUI_BENCH_ARGS="--display-hz 144 --repeats 3"`.

```sh
python3 tools/benchmarks/gui/run.py --cases cached serial paced reactive core \
  --hz 144 --warmup 1 --seconds 4 --repeats 3 \
  --output generated/gui/defaults.json --raw-dir generated/gui/defaults

python3 tools/benchmarks/gui/run.py --frameworks iced egui --cases cached serial paced reactive \
  --iced-upload redraw --egui-renderer wgpu --hz 144 --seconds 4 --repeats 3 \
  --output generated/gui/wgpu.json --raw-dir generated/gui/wgpu
```

For a 144 Hz monitor, set the OS to 144 Hz and add `--display-hz 144` to
record that setting in the report. The flag labels the run and warns about
extra draw callbacks. It cannot set the monitor refresh rate or confirm scanout.
The separate `--hz` option controls the input producer. Increase `--seconds`
for longer tail-latency measurements.

## Repeat the full comparison

Run the following from the repository root to collect all 159 runs. Set
`--display-scale` to the number of physical pixels per logical pixel on your
desktop. The example assumes a 144 Hz monitor with 100% scaling.

```sh
python3 -m tools.benchmarks.gui.compare --display-hz 144 --display-scale 1
```

Allow about 15 minutes after compilation. The comparison runs three repeats
per configuration with one second of warm-up and four seconds of recording.
It targets 640 × 360, 1280 × 720 and 1920 × 1080 physical pixels. On a
fractionally scaled display the actual backing size can differ slightly.
Check `width_px` and `height_px` in `generated/gui/comparison/runs.csv`.
The same directory contains each suite's JSON and individual paint samples.
Use `--output-dir` to keep measurements from multiple machines separate.

## Workload

Every probe draws the same 2,048-point sine wave with fixed X and Y limits.
The plot uses CPU rasterization, then each host presents the resulting
image using its own renderer. The default 640 × 360 logical widget gives
1280 × 720 physical pixels at 2× scaling. Change `--width` and `--height`
to vary the workload. A comparison stops if the installed backing sizes differ.
The runner rotates framework order on each repetition.

| Case | How the next update starts | What it measures |
| --- | --- | --- |
| `cached` | Constant repaint requests, no new data | Draw callback rate with a retained image. Expect zero fresh bases. |
| `serial` | Advance the source immediately after drawing a new base | Closed-loop update-to-next-draw time, including scheduling and upload. |
| `paced` | Independent producer publishes at the requested rate | Progress under sustained input with the host continuously requesting redraws. |
| `reactive` | Same producer, with no benchmark redraw loop | Delivery when the app relies on the adapter's own wakeups. |
| `core` | Update and immediately render another layered snapshot without a window | Single-session CPU throughput, including signal generation and excluding host upload and painting. |

The independent producer skips missed ticks to avoid catch-up bursts. The
first three cases continuously request host redraws. A `reactive` run relies
on data and worker notifications, like an otherwise idle dashboard.

The core reference uses the first selected framework's binary, infers scale
from the first GUI image and runs once per repetition. When running only
`--cases core`, specify the desired `--scale` (default 1).

## Reading the numbers

- **input/s** counts producer updates. A host can combine several into one image.
- **draw/s** counts draw callbacks after the plot in the native widget tree. GPUI
  uses a canvas paint callback, Iced a marker widget above the plot, and egui
  a Glow or wgpu paint callback. Their positions in the GPU pipeline differ.
  All run before physical display presentation.
- **fresh/s** counts changes in `displayed_frame_info().base_generation` seen by
  those callbacks. A skipped generation counts once. Repainting a cached frame
  or updating only a tooltip counts zero. Generations are session-local.
- **fresh p95 ms** is the nearest-rank 95th percentile of intervals between
  consecutive fresh draws within one run. Fewer than two fresh draws produce
  no percentile. **max gap ms** also includes the leading and trailing partial
  intervals, so an extended freeze stays visible. The JSON preserves raw
  counts and durations even if there was no progress.
- `render_p50_ms` and `render_p95_ms` use the core timing of each newly
  observed base. `FrameStats::current_fps` is the reciprocal of that core
  duration. The host still has to transfer and draw the pixels.
- CSV samples contain elapsed nanoseconds, cumulative producer updates,
  installed base generation and core render nanoseconds. The first sample is
  the final warm-up draw. The producer count records what had arrived by
  draw time. It does not identify the source version inside a given image.
- With multiple repetitions, the final table and the JSON `summary` use
  the median of each run's rates and percentiles. The longest gap is the
  worst across all repetitions. If a run has too few fresh draws to compute
  a percentile, the summary leaves that percentile empty.

A new plot on each 144 Hz refresh has **6.94 ms** between displays. On a
60 Hz screen the corresponding budget is **16.67 ms**. Count fresh draws
and inspect gaps together. The native probes cannot detect compositor drops,
tearing or which submitted frames a monitor displayed.

## Renderer and upload settings

- GPUI 0.3 uses image presentation with display-driven scheduling. The probe
  leaves the platform's display link in charge.
- Iced 0.14 uses wgpu. `--iced-upload background` is the adapter default.
  `--iced-upload redraw` uses `PlotState::upload_mode(UploadMode::OnRedraw)`.
  It avoids a worker callback round trip but may block the UI during the
  transfer. Check `draw_p99_ms` on the target hardware.
- egui 0.35 uses eframe. `--egui-renderer glow` matches the examples.
  `--egui-renderer wgpu` lets you compare the same host with a different
  graphics backend.

To study submission headroom, request unsynchronized presentation in Iced
and egui. Platforms can still impose pacing. These runs are diagnostic and
cannot establish a monitor's refresh capability.

```sh
python3 tools/benchmarks/gui/run.py --frameworks iced egui --no-vsync \
  --iced-upload redraw --egui-renderer wgpu --repeats 3 \
  --output generated/gui/unpaced.json
```

The deterministic statistics tests run without a window.

```sh
python3 -m unittest discover -s tools/benchmarks/gui -p 'test_*.py'
```
