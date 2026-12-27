use ruviz::data::StreamingXY;
use ruviz::prelude::*;
use std::time::Instant;

fn target() -> SurfaceTarget {
    SurfaceTarget {
        size_px: (640, 480),
        scale_factor: 1.,
        time_seconds: 0.,
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("capture") {
        capture();
        return;
    }
    let visible = std::env::args().nth(1).as_deref() == Some("visible");
    for n in [1_000, 100_000, 1_000_000] {
        let stream = StreamingXY::new(n + 64);
        stream.push_many((0..n).map(|i| (i as f64, 0.4)));
        // The original one-unit append is subpixel for large series.
        // Use a second workload with the same visible step at every size.
        let step = if visible { n / 100 } else { 1 };
        let limit = if visible { n + 20 * step } else { n + 64 };
        let plot: Plot = Plot::new()
            .line_streaming(&stream)
            .xlim(0., limit as f64)
            .ylim(0., 1.)
            .into();
        let session = plot.prepare_interactive();
        session.render_to_surface(target()).unwrap();
        let mut samples = [0; 13];
        for (i, elapsed) in samples.iter_mut().enumerate() {
            stream.push((n + (i + 1) * step) as f64, 0.4);
            let start = Instant::now();
            let frame = session.render_to_surface(target()).unwrap();
            *elapsed = start.elapsed().as_nanos();
            assert!(frame.layer_state.used_incremental_data);
        }
        print!("{n}");
        for ns in samples {
            print!(",{ns}");
        }
        println!();
    }
}

fn capture() {
    let stream = StreamingXY::new(10);
    stream.push_many([(1., 5.), (2., 5.)]);
    let crossing: Plot = Plot::new()
        .line_streaming(&stream)
        .color(Color::from_rgb(224, 54, 48))
        .line_width(26.)
        .into_plot()
        .line(&[5., 5.], &[1., 9.])
        .color(Color::from_rgb(28, 87, 221))
        .line_width(26.)
        .xlim(0., 10.)
        .ylim(0., 10.)
        .into();
    compare("crossing", crossing, &stream, (8., 5.));

    let stream = StreamingXY::new(10);
    stream.push_many([(1., 1.), (2., 2.)]);
    let theme = Theme {
        background: Color::from_rgba(64, 100, 120, 128),
        ..Theme::default()
    };
    let translucent: Plot = Plot::new()
        .theme(theme)
        .line_streaming(&stream)
        .xlim(0., 10.)
        .ylim(0., 10.)
        .into();
    compare("alpha", translucent, &stream, (4., 3.));
}

fn compare(name: &str, plot: Plot, stream: &StreamingXY, point: (f64, f64)) {
    let session = plot.prepare_interactive();
    session.render_to_surface(target()).unwrap();
    stream.push(point.0, point.1);
    let appended = session.render_to_surface(target()).unwrap();
    let fresh = plot
        .prepare_interactive()
        .render_to_surface(target())
        .unwrap();
    let a = &appended.layers.base;
    let b = &fresh.layers.base;
    let different = a
        .pixels
        .chunks_exact(4)
        .zip(b.pixels.chunks_exact(4))
        .filter(|(p, q)| p != q)
        .count();
    println!("{name}: {different} pixels differ from fresh render");
    for (kind, image) in [("append", a), ("fresh", b)] {
        std::fs::write(
            format!("{name}-{kind}.png"),
            ruviz::export::encode_rgba_png(image).unwrap(),
        )
        .unwrap();
    }
}
