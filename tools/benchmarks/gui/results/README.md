# Live plot rendering on Apple M1

A new image at every 144 Hz refresh gives the whole application **6.94 ms**
between frames. This 60 Hz panel has a **16.67 ms** refresh period. The
measurements below count new plot images observed by native draw callbacks
before the compositor presents them. They cannot establish which images
reached the display or a framework's maximum refresh rate.

At 720p, GPUI, Iced OnRedraw and egui wgpu each delivered about 60 fresh
plots/s with VSync enabled. The default Iced background upload reached 12.
The highest rate came from egui Glow with a smaller plot and VSync off.
None of the native configurations kept the 95th-percentile gap below
6.94 ms.

## 1280 × 720 with VSync requested

| Host and mode | Cached draws/s | Serial fresh/s | Paced draws/s | Paced fresh/s | Reactive fresh/s | Paced p95 (ms) | Worst gap (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GPUI · Image | 60.0 | 60.0 | 60.0 | 60.0 | 60.0 | 16.77 | 16.87 |
| Iced · Background | 60.0 | 8.5 | 60.0 | 12.0 | 12.0 | 83.71 | 100.04 |
| Iced · OnRedraw | 60.0 | 29.9 | 60.0 | 60.0 | 60.0 | 16.81 | 37.62 |
| egui · Glow | 120.1 | 59.9 | 119.9 | 65.0 | 64.7 | 16.80 | 26.07 |
| egui · wgpu | 60.0 | 29.9 | 60.0 | 60.0 | 60.0 | 16.76 | 17.05 |

**Fresh/s** counts a change in the installed plot base. All cached tests
reported zero fresh bases. **Serial** advances the signal after each fresh
draw. **Paced** feeds the plot at 144 updates/s and keeps requesting redraws.
**Reactive** uses the same producer but relies on the adapter to wake the
window. The last two columns describe gaps between fresh paced draws.

- **GPUI** delivered one fresh plot per 60 Hz refresh interval on average.
  Its longest paced interval was 16.87 ms. A faster display is needed to
  determine where display-driven rendering tops out.
- **Iced** delivered five times as many fresh plots with
  [`UploadMode::OnRedraw`](../../../../adapters/gui/ruviz-iced/README.md#live-2d-plots)
  as with the default background upload. The plot still renders on a worker.
  Uploading during redraw removes a callback round trip and can block the
  UI thread. Its longest paced gap was 37.62 ms. A hidden widget must wait
  until it gets a redraw, so background uploads remain useful.
- **egui** with Glow issued about twice as many draw callbacks as wgpu.
  At 720p this yielded only five additional fresh bases per second in the
  paced test. The 60 Hz panel could not display the extra submissions.
  Glow's reactive result varied from 63.6 to 125.7 fresh/s across the three
  runs. wgpu stayed near 60 with a shorter worst gap.
- **Scheduling matters.** Waiting for a new image before producing the
  next update reduced Iced OnRedraw and egui wgpu to about 30 fresh/s.
  Both reached 60 with a continuous source, even when the app relied on
  worker and data notifications to wake the UI.

### Why the new frames matter

Early diagnostic runs kept issuing draw callbacks but delivered no changed
Iced or egui plot over the four-second measurement window. A new data
notification could invalidate each render before presentation. The display
path now accepts a coherent completed snapshot and keeps newer data queued.
View and size changes still reject older work. Strict snapshot APIs still
require current data. The early probes used a different frame counter, so the
tables use only the final generation-based measurements.

## Plot size and upload overhead

The following tables use the paced producer at 144 updates/s. Each pair
of columns gives fresh plots per second and the 95th percentile of the gap
between them. A higher rate and a smaller gap are better.

### VSync requested

| Host and mode | 360p fresh/s | 360p p95 (ms) | 720p fresh/s | 720p p95 (ms) | 1080p fresh/s | 1080p p95 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| GPUI · Image | 60.0 | 17.03 | 60.0 | 16.77 | 60.0 | 16.83 |
| Iced · Background | 12.0 | 83.66 | 12.0 | 83.71 | 11.7 | 99.91 |
| Iced · OnRedraw | 60.0 | 17.21 | 60.0 | 16.81 | 60.0 | 17.67 |
| egui · Glow | 94.0 | 17.79 | 65.0 | 16.80 | 60.0 | 16.85 |
| egui · wgpu | 60.0 | 16.76 | 60.0 | 16.76 | 60.0 | 16.73 |

### VSync disabled in the application

| Host and mode | 360p fresh/s | 360p p95 (ms) | 720p fresh/s | 720p p95 (ms) | 1080p fresh/s | 1080p p95 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Iced · Background | 26.9 | 47.86 | 23.9 | 51.00 | 21.7 | 59.13 |
| Iced · OnRedraw | 108.7 | 14.87 | 72.1 | 20.08 | 48.7 | 25.95 |
| egui · Glow | 144.1 | 12.55 | 117.4 | 13.75 | 60.1 | 17.96 |
| egui · wgpu | 124.8 | 14.79 | 75.8 | 20.02 | 50.0 | 27.86 |

Turning off VSync requests a different presentation mode. The OS or driver
may still pace the application. GPUI used the platform display link throughout.
The probes have no equivalent unsynchronized GPUI mode.

At 720p, Iced OnRedraw and egui wgpu issued 144.7 and 143.0 paced draw
callbacks per second respectively. Only about half drew new bases. For
egui Glow, relying on reactive wakeups reduced callbacks from 622.8 to
443.5 per second while increasing fresh delivery from 117.4 to 131.3
per second. Its reactive p95 gap was still 11.00 ms.

### Smaller plot with a faster producer

The 640 × 360 test below raises the input target to 240 updates/s and
requests VSync off. Feeding more than 144 updates/s helps distinguish
producer limits from host throughput.

| Host and mode | Input/s | Fresh/s | p95 (ms) | Worst gap (ms) |
| --- | ---: | ---: | ---: | ---: |
| Iced · Background | 240.0 | 26.6 | 47.89 | 63.28 |
| Iced · OnRedraw | 239.9 | 119.7 | 14.18 | 22.54 |
| egui · Glow | 239.9 | 230.3 | 8.69 | 13.13 |
| egui · wgpu | 239.9 | 144.2 | 14.54 | 46.73 |

At 144 updates/s, egui Glow averaged 144.1 fresh plots/s on the smaller
plot. With a faster producer, both Glow and wgpu averaged at least 144.
Even the fastest configuration had a p95 interval of 8.69 ms, above the
6.94 ms target. In the 240 updates/s Glow test, 25.3% of the intervals
between fresh draws exceeded 1/144 second, taking the median share across
the three runs. These gaps include producer timing and system scheduling.
Only a presentation trace could establish how many refreshes were missed.

## CPU reference without a window

| Backing pixels | Plots/s | Median gap (ms) | p95 (ms) | Worst gap (ms) |
| --- | ---: | ---: | ---: | ---: |
| 640 × 360 | 440.6 | 2.22 | 2.56 | 4.23 |
| 1280 × 720 | 186.8 | 5.15 | 6.64 | 30.56 |
| 1920 × 1080 | 105.8 | 9.44 | 10.82 | 11.86 |

The reference advances the same signal and renders layered snapshots in a
tight loop. It includes data generation, rasterization and bookkeeping.
The native hosts add scheduling, pixel conversion, texture upload and draw
work. Those stages can overlap, so subtracting the reference time from
a host interval would give an unreliable estimate of upload cost.

At 720p the p95 interval of 6.64 ms was already close to the 6.94 ms
budget before the window did any work. One interval reached 30.56 ms.
At 1080p the median interval alone exceeded that budget. On this machine
a smaller backing image leaves more room for frequent updates. A 640 × 360
logical widget at 2× scale already renders a 1280 × 720 image.

## Memory and build size

The timing runs preceded a manifest-only cleanup of unused dependencies.
After the cleanup, the rebuilt probes repeated the 720p paced workload
in three new processes per configuration. The
[resource samples](apple-m1-resources.csv) include startup, warm-up and shutdown.
The table reports medians of the macOS `/usr/bin/time -l` peak memory
footprint and maximum resident set size (RSS), plus the on-disk release
executable size. All sizes use MiB (1,048,576 bytes).

| Probe | Executable (MiB) | Peak footprint (MiB) | Max RSS (MiB) | Fresh/s |
| --- | ---: | ---: | ---: | ---: |
| GPUI · Image | 14.74 | 57.2 | 106.3 | 60.0 |
| Iced · Background | 15.16 | 87.6 | 113.5 | 12.0 |
| Iced · OnRedraw | 15.16 | 96.3 | 109.4 | 60.0 |
| egui · Glow | 17.11 | 89.3 | 132.9 | 64.5 |
| egui · wgpu | 17.11 | 83.1 | 137.0 | 60.0 |

Iced OnRedraw used 8.7 MiB more peak footprint than background upload in
these runs, and delivered five times as many fresh plots. Its maximum RSS
was lower. The two memory metrics measure different aspects of the process.

These figures describe complete benchmark processes. The egui probe
includes both eframe renderers in one executable. An application that
selects a single renderer can link a different set of dependencies.
Separate processes such as WindowServer and application bundle resources
are outside the measurement.

The cleanup reduced the measured release executables by 2,304 bytes for
GPUI, 1,888 bytes for Iced and 35,104 bytes for egui. The executable size
changes were all under 0.2%.

The dependency counts below use unique package names and versions from
`cargo tree -e normal --prefix none` for each macOS adapter, including the
adapter itself. The first count covers the build used for the frame
timings. The second reflects the core dependency cleanup. The last also
disables the adapter's default features. The counts exclude development
and build dependencies.

| Adapter | Before cleanup | Final defaults | Without defaults |
| --- | ---: | ---: | ---: |
| GPUI | 271 | 258 | 248 |
| Iced | 168 | 154 | 128 |
| egui | 132 | 114 | 92 |

An opaque 2D image in Iced now shares its existing pixel buffer with
the upload handle. Avoiding one copy of a 4-byte RGBA image saves 3.52 MiB
at 720p or 7.91 MiB at 1080p. These calculated buffer sizes describe one
allocation and should not be subtracted from the measured process peaks.

To measure the same Iced process from the repository root on macOS, run
the following on a 2× display with VSync enabled. Set
`RUVIZ_ICED_UPLOAD=background` for the default mode. The equivalent egui
probe uses `RUVIZ_EGUI_RENDERER=glow` or `RUVIZ_EGUI_RENDERER=wgpu`.

```sh
probe=$(python3 -c 'from tools.benchmarks.gui.run import HOSTS, build; print(build(list(HOSTS))["iced"])')
ICED_BACKEND=wgpu RUVIZ_ICED_UPLOAD=redraw RUVIZ_FRAME_CASE=paced \
  RUVIZ_FRAME_HZ=144 RUVIZ_FRAME_WARMUP=1 RUVIZ_FRAME_SECONDS=4 \
  /usr/bin/time -l "$probe" >/dev/null
```

## Reproduce the measurements

- Measured on 2026-12-14 on an Apple M1 with 8 CPU cores and 16 GB of
  memory, macOS 27.0.1 (26A434), one 60 Hz built-in display at 2× scale.
- The checkout contained the changes in this branch on top of
  `cb5aa36e1e`. Builds used rustc 1.100.1, release optimization, the adapter
  lockfiles, default features and CPU rendering for the plot.
- GPUI 0.3.0 used image presentation. Iced 0.14.0 used wgpu. egui 0.35.0
  used eframe 0.35.0 with either Glow or wgpu.
- The workload replaces a 2,048-point sine wave with fixed axes in one
  noninteractive 2D plot. The paced and reactive producers skip missed ticks.
  These results do not describe 3D rendering, input latency, multiple plots
  or the optional GPUI surface path.
- Each configuration ran three times with one second of warm-up and four
  seconds of recording. Tables show medians of the three rates and of the
  three within-run percentiles. Worst gaps are maxima across repeats,
  including partial intervals at the start and end of the measurement.
  All runs are retained in the [per-run CSV](apple-m1-60hz.csv).

From the repository root, run the [native comparison](../README.md) with
the actual refresh rate and scale of the test display. This machine used
the following settings.

```sh
python3 -m tools.benchmarks.gui.compare --display-hz 60 --display-scale 2
```

To test 144 Hz presentation, use a monitor running at 144 Hz, set
`--display-hz 144` and verify presentation with a compositor or display
trace. The option records the operating conditions. It leaves the system's
display settings unchanged.
