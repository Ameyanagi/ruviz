//! Shared workload and timing for the three native benchmark binaries.
//! The measured path never exports an image, hashes pixels, or writes to stdout.
use ruviz::core::{DisplayedFrameInfo, ImageTarget, Plot};
use ruviz::data::Observable;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

const POINTS: usize = 2048;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Cached,
    Serial,
    Paced,
    Reactive,
    Core,
}

struct Record {
    at: Duration,
    inputs: u64,
    frame: u64,
    render: Duration,
}

#[derive(Default)]
struct Clock {
    start: Option<Instant>,
    last_frame: Option<u64>,
    rows: Vec<Record>,
}

struct Inner {
    mode: Mode,
    hz: f64,
    warmup: Duration,
    duration: Duration,
    y: Observable<Vec<f64>>,
    inputs: AtomicU64,
    done: AtomicBool,
    clock: Mutex<Clock>,
}

#[derive(Clone)]
pub struct Probe {
    inner: Arc<Inner>,
    pub width: f32,
    pub height: f32,
}

fn signal(step: u64) -> Vec<f64> {
    (0..POINTS)
        .map(|i| (i as f64 * 0.015 + step as f64 * 0.08).sin())
        .collect()
}

fn parameter(key: &str, default: f64) -> f64 {
    std::env::var(key).map_or(default, |v| v.parse().expect("numeric benchmark option"))
}

impl Probe {
    /// Cargo can execute custom benches during --all-targets. Only open a
    /// window when explicitly invoked by the native benchmark runner.
    pub fn setup() -> Option<(Self, Plot)> {
        let mode = match std::env::var("RUVIZ_FRAME_CASE").ok()?.as_str() {
            "cached" => Mode::Cached,
            "serial" => Mode::Serial,
            "paced" => Mode::Paced,
            "reactive" => Mode::Reactive,
            "core" => Mode::Core,
            _ => panic!("expected cached, serial, paced, reactive or core"),
        };
        let y = Observable::new(signal(0));
        let width = parameter("RUVIZ_FRAME_WIDTH", 640.0) as f32;
        let height = parameter("RUVIZ_FRAME_HEIGHT", 360.0) as f32;
        let x: Vec<_> = (0..POINTS).map(|i| i as f64).collect();
        let plot = Plot::new()
            .line_source(x, y.clone())
            .xlim(0.0, (POINTS - 1) as f64)
            .ylim(-1.1, 1.1)
            .size_px(width as u32, height as u32)
            .into();
        let probe = Self {
            inner: Arc::new(Inner {
                mode,
                hz: parameter("RUVIZ_FRAME_HZ", 144.0),
                warmup: Duration::from_secs_f64(parameter("RUVIZ_FRAME_WARMUP", 1.0)),
                duration: Duration::from_secs_f64(parameter("RUVIZ_FRAME_SECONDS", 5.0)),
                y,
                inputs: AtomicU64::new(0),
                done: AtomicBool::new(false),
                clock: Mutex::default(),
            }),
            width,
            height,
        };
        if mode == Mode::Core {
            probe.run_core(plot);
            return None;
        }
        Some((probe, plot))
    }

    fn run_core(&self, plot: Plot) {
        let session = plot.prepare_interactive();
        session.set_prefer_gpu(false);
        let scale = parameter("RUVIZ_FRAME_SCALE", 1.0) as f32;
        let target = ImageTarget {
            size_px: (
                (self.width * scale).ceil() as u32,
                (self.height * scale).ceil() as u32,
            ),
            scale_factor: scale,
            time_seconds: 0.0,
        };
        while !self.done() {
            let layers = session
                .render_layers_for_display(target)
                .expect("core render");
            self.paint(&DisplayedFrameInfo {
                size_px: (layers.base.width(), layers.base.height()),
                base_generation: layers.base_generation,
                stats: layers.stats,
            });
        }
    }

    fn advance(&self) {
        // Each case has one producer. Do the signal computation before
        // counting the update so its cost is outside the publication window.
        let step = self.inner.inputs.load(Ordering::Relaxed) + 1;
        let samples = signal(step);
        self.inner.inputs.store(step, Ordering::Relaxed);
        self.inner.y.set(samples);
    }

    fn start_producer(&self, start: Instant) {
        let probe = self.clone();
        std::thread::spawn(move || {
            let mut next = 1;
            while !probe.done() {
                let deadline = start + Duration::from_secs_f64(next as f64 / probe.inner.hz);
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                if probe.done() {
                    break;
                }
                probe.advance();
                // Skip missed ticks instead of submitting a burst to catch up.
                next = (next + 1).max((start.elapsed().as_secs_f64() * probe.inner.hz) as u64 + 1);
            }
        });
    }

    pub fn done(&self) -> bool {
        self.inner.done.load(Ordering::Acquire)
    }

    pub fn continuous_redraws(&self) -> bool {
        self.inner.mode != Mode::Reactive
    }

    /// Called after the plot's draw, before the OS compositor or scanout.
    pub fn paint(&self, info: &DisplayedFrameInfo) {
        if self.done() {
            return;
        }
        let now = Instant::now();
        let mut clock = self.inner.clock.lock().expect("frame timings");
        let start = *clock.start.get_or_insert_with(|| {
            if matches!(self.inner.mode, Mode::Paced | Mode::Reactive) {
                self.start_producer(now);
            }
            now
        });
        let elapsed = now.duration_since(start);
        let fresh = clock.last_frame.replace(info.base_generation) != Some(info.base_generation);
        let end = self.inner.warmup + self.inner.duration;
        // Keep the final pre-window sample as baseline. This lets the runner
        // count a cached frame as zero new images, including at the first tick.
        if elapsed < self.inner.warmup {
            clock.rows.clear();
        }
        clock.rows.push(Record {
            at: elapsed,
            inputs: self.inner.inputs.load(Ordering::Relaxed),
            frame: info.base_generation,
            render: info.stats.last_frame_time,
        });
        if elapsed >= end {
            self.inner.done.store(true, Ordering::Release);
            println!("RUVIZ_SIZE {} {}", info.size_px.0, info.size_px.1);
            for row in &clock.rows {
                println!(
                    "RUVIZ_PAINT {} {} {} {}",
                    row.at.as_nanos(),
                    row.inputs,
                    row.frame,
                    row.render.as_nanos()
                );
            }
            if !self.continuous_redraws() {
                // Wake event-driven apps once more to process their exit.
                // All samples have been recorded and the producer has stopped.
                drop(clock);
                self.inner.y.update(|_| {});
            }
        } else if fresh && matches!(self.inner.mode, Mode::Serial | Mode::Core) {
            drop(clock);
            self.advance();
        }
    }
}
