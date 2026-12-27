//! Incremental Rust heap requests in this benchmark executable, excluding input
//! fixtures and file encoding. The counters cover all threads in the process.

use criterion::{Criterion, criterion_group, criterion_main};
use ruviz::data::{PooledVec, SharedMemoryPool};
use ruviz::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};

struct TrackingAllocator;

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn record_growth(bytes: usize) {
    let live = LIVE.fetch_add(bytes, Ordering::SeqCst) + bytes;
    PEAK.fetch_max(live, Ordering::SeqCst);
}

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_growth(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_growth(layout.size());
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, size) };
        if !new_ptr.is_null() {
            if size >= layout.size() {
                record_growth(size - layout.size());
            } else {
                LIVE.fetch_sub(layout.size() - size, Ordering::SeqCst);
            }
        }
        new_ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
    }
}

fn peak_bytes(work: impl FnOnce()) -> usize {
    let baseline = LIVE.load(Ordering::SeqCst);
    PEAK.store(baseline, Ordering::SeqCst);
    work();
    PEAK.load(Ordering::SeqCst).saturating_sub(baseline)
}

fn verify_allocator(_: &mut Criterion) {
    let bytes = peak_bytes(|| {
        black_box(vec![0_u8; 4096]);
    });
    assert!(
        bytes >= 4096,
        "tracking allocator missed a 4096-byte allocation"
    );
}

/// Building the line series should use less than twice the source data size.
fn bench_memory_line_plot_100k(c: &mut Criterion) {
    let x: Vec<f64> = (0..100_000).map(|i| i as f64).collect();
    let y: Vec<f64> = x.iter().map(|v| v * 2.0).collect();
    let data_size = (x.len() + y.len()) * size_of::<f64>();
    c.bench_function("memory_line_plot_100k", |b| {
        b.iter(|| {
            let peak = peak_bytes(|| {
                black_box(
                    Plot::new()
                        .line(black_box(&x), black_box(&y))
                        .auto_optimize(),
                );
            });
            assert!(
                peak < data_size * 2,
                "line construction peaked at {peak} bytes"
            );
        });
    });
}

/// Render ten series of 10K points within 20 MiB.
fn bench_memory_multi_series(c: &mut Criterion) {
    let x: Vec<f64> = (0..10_000).map(|i| i as f64).collect();
    let series: Vec<Vec<f64>> = (0..10)
        .map(|s| x.iter().map(|v| v * (s as f64 + 1.0)).collect())
        .collect();
    c.bench_function("memory_multi_series", |b| {
        b.iter(|| {
            let peak = peak_bytes(|| {
                let mut builder = Plot::new().line(black_box(&x), black_box(&series[0]));
                for y in &series[1..] {
                    builder = builder.line(black_box(&x), black_box(y));
                }
                black_box(
                    builder
                        .auto_optimize()
                        .render()
                        .expect("render multi-series plot"),
                );
            });
            assert!(
                peak < 20 * 1024 * 1024,
                "multi-series render peaked at {peak} bytes"
            );
        });
    });
}

/// Retain less than 1 MiB after building and dropping 1,000 plots.
fn bench_memory_no_leaks(c: &mut Criterion) {
    let x: Vec<f64> = (0..1000).map(|i| i as f64).collect();
    let y: Vec<f64> = x.iter().map(|v| v * 2.0).collect();
    c.bench_function("memory_no_leaks", |b| {
        b.iter(|| {
            let baseline = LIVE.load(Ordering::SeqCst);
            for _ in 0..1000 {
                black_box(Plot::new().line(black_box(&x), black_box(&y)));
            }
            let growth = LIVE.load(Ordering::SeqCst).saturating_sub(baseline);
            assert!(growth < 1024 * 1024, "retained {growth} bytes");
        });
    });
}

/// Render a million-point histogram within 100 MiB.
fn bench_memory_large_dataset(c: &mut Criterion) {
    let data: Vec<f64> = (0..1_000_000).map(|i| (i as f64).sin() * 100.0).collect();
    c.bench_function("memory_large_dataset", |b| {
        b.iter(|| {
            let peak = peak_bytes(|| {
                black_box(
                    Plot::new()
                        .histogram(black_box(&data))
                        .auto_optimize()
                        .render()
                        .expect("render histogram"),
                );
            });
            assert!(
                peak < 100 * 1024 * 1024,
                "histogram render peaked at {peak} bytes"
            );
        });
    });
}

/// Check the peak for ten uses of a warm pool against three cold-start uses.
fn bench_memory_pool_reuse(c: &mut Criterion) {
    let data: Vec<f64> = (0..10_000).map(|i| i as f64).collect();
    c.bench_function("memory_pool_reuse", |b| {
        b.iter(|| {
            let pool = SharedMemoryPool::new(data.len());
            let run = |count| {
                peak_bytes(|| {
                    for _ in 0..count {
                        black_box(PooledVec::from_slice(black_box(&data), pool.clone()));
                    }
                })
            };
            let warmup = run(3);
            assert!(
                warmup >= data.len() * size_of::<f64>(),
                "pool warmup missed the allocation"
            );
            let ratio = run(10) as f64 / warmup as f64;
            assert!(ratio < 1.0, "warm pool used {ratio}x the cold-start peak");
        });
    });
}

criterion_group!(
    memory_benches,
    verify_allocator,
    bench_memory_line_plot_100k,
    bench_memory_multi_series,
    bench_memory_no_leaks,
    bench_memory_large_dataset,
    bench_memory_pool_reuse
);
criterion_main!(memory_benches);
