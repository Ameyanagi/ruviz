# Quick Start Guide

Get started with ruviz in less than 5 minutes!

## What's New in v0.16.0

- `Plot::legend_style` and `Plot::legend_spacing` (also on `PlotBuilder`) expose
  frameless legends, custom frame borders, and font-scaled spacing, with
  `LegendStyle` and `LegendSpacing` re-exported from the prelude.
- `ruviz-gpui` migrated to GPUI 0.3 from crates.io (Rust 1.100 MSRV for GPUI;
  core, `ruviz-egui`, and `ruviz-iced` stay on Rust 1.92), and all three
  desktop adapters improve live-data frame pacing and memory usage.

See the [release notes for v0.16.0](releases/v0.16.0.md) and the
[project changelog](../CHANGELOG.md). v0.15.2 fixed Typst-mode raster legend
frame sizing; see its [release notes](releases/v0.15.2.md).

## Installation

1. **Create a new Rust project**:
```bash
cargo new my_plot
cd my_plot
```

2. **Add ruviz to your `Cargo.toml`**:
```toml
[dependencies]
ruviz = "0.16.0"
```

3. **Write your first plot** in `src/main.rs`:
```rust,check
use ruviz::prelude::*;

fn main() -> PlotResult<()> {
    // Create some data
    let x = vec![0.0, 1.0, 2.0, 3.0, 4.0];
    let y = vec![0.0, 1.0, 4.0, 9.0, 16.0];

    // Create and save a plot
    Plot::new()
        .line(&x, &y)
        .title("My First Plot")
        .xlabel("x")
        .ylabel("y = x^2")
        .save("plot.png")?;

    println!("Plot saved to plot.png!");
    Ok(())
}
```

4. **Run it**:
```bash
cargo run --release
```

You should now have a `plot.png` file in your project directory!

## Optional: Embedded GPUI Interactive Plot

If you're building a GPUI application, use the `ruviz-gpui` adapter crate for
an embedded interactive plot view:

```toml
[dependencies]
ruviz = "0.16.0"
ruviz-gpui = "0.16.0"
```

`ruviz-gpui` is supported on Linux, macOS, and Windows. On Windows, prefer the
MSVC toolchain (`x86_64-pc-windows-msvc`) for the recommended CI/native path.
On Linux, `ruviz-gpui` uses GTK-backed native file dialogs, so install GTK3
development headers before building it, for example `sudo apt-get install
libgtk-3-dev` on Ubuntu/Debian.

The embedded GPUI plot now supports the same core workflow as the standalone
interactive window:

- left drag to pan
- right drag to box zoom
- right click to open the built-in context menu
- `Shift + left drag` to brush-select
- `Cmd/Ctrl+S` to save PNG
- `Cmd/Ctrl+C` to copy the current plot image

See [`adapters/gpui/examples/static_embed.rs`](../adapters/gpui/examples/static_embed.rs)
for a minimal component-wiring example.

## Optional: Math Labels with Typst

If you want publication-style math in labels and titles, enable Typst text rendering:

```toml
[dependencies]
ruviz = { version = "0.16.0", features = ["typst-math"] }
```

`.typst(true)` is only available when `typst-math` is enabled. The configured
family is passed to plain raster, plain SVG, and Typst text. Named-font
consistency depends on that font being available to each renderer or SVG
viewer; otherwise backend-specific fallback or substitution may occur. Typst
resolves `serif`, `sans-serif`, and `monospace` to available concrete families.
Because Typst has no generic cursive or fantasy selector, those two values use
its selected sans-serif fallback. Without the feature, the compile error is:

```text
error[E0599]: no method named `typst` found for struct `ruviz::core::Plot` in the current scope
```

If you want Typst to stay optional in your own crate, forward a local feature first:

```toml
[dependencies]
ruviz = { version = "0.16.0", default-features = false }

[features]
default = []
typst-math = ["ruviz/typst-math"]
```

Then guard the call:

```rust,check
use ruviz::prelude::*;

fn main() -> PlotResult<()> {
    let x = vec![0.0, 1.0, 2.0, 3.0, 4.0];
    let y = vec![0.0, 1.0, 4.0, 9.0, 16.0];

    let mut plot = Plot::new()
        .line(&x, &y)
        .title("Quadratic: $y = x^2$")
        .xlabel("$x$")
        .ylabel("$y$");

    #[cfg(feature = "typst-math")]
    {
        plot = plot.typst(true);
    }

    plot.save("plot_typst.png")?;
    Ok(())
}
```

```rust,check,features=typst-math
use ruviz::prelude::*;

fn main() -> PlotResult<()> {
    let x = vec![0.0, 1.0, 2.0, 3.0, 4.0];
    let y = vec![0.0, 1.0, 4.0, 9.0, 16.0];

    Plot::new()
        .line(&x, &y)
        .title("Quadratic: $y = x^2$")
        .xlabel("$x$")
        .ylabel("$y$")
        .font_family("New Computer Modern Sans")
        .typst(true)
        .save("plot_typst.png")?;

    Ok(())
}
```

Typst-mode SVG draws every label as glyph outlines by default, which vector
editors cannot edit. Add `.svg_native_text(true)` to write labels without math
or markup (tick numbers, `"Energy (eV)"`, legend names, titles) as SVG `<text>`
at the same positions. Math labels such as `"$mu(E)$"` stay outlined and carry
their source in an `aria-label`. Native text uses the viewer's copy of the font,
so it matches only where that font is installed. PNG output is unchanged.

## Your First Real Plot

Let's create a more interesting plot with real data:

```rust,check
use ruviz::prelude::*;

fn main() -> PlotResult<()> {
    // Generate sine wave data
    let x: Vec<f64> = (0..100)
        .map(|i| i as f64 * 0.1)
        .collect();

    let y: Vec<f64> = x.iter()
        .map(|&x| x.sin())
        .collect();

    // Create a styled plot
    Plot::new()
        .line(&x, &y)
        .title("Sine Wave")
        .xlabel("x (radians)")
        .ylabel("sin(x)")
        .theme(Theme::publication())  // Professional theme
        .dpi(300)  // High resolution for print
        .save("sine_wave.png")?;

    println!("✓ Created sine_wave.png");
    Ok(())
}
```

## Common Plot Types

### Line Plot (Continuous Data)
```rust
use ruviz::prelude::*;

let x = vec![0.0, 1.0, 2.0, 3.0, 4.0];
let y = vec![0.0, 1.0, 4.0, 9.0, 16.0];

Plot::new()
    .line(&x, &y)
    .title("Line Plot")
    .save("line.png")?;
```

### Scatter Plot (Discrete Points)
```rust
use ruviz::prelude::*;

let x = vec![1.0, 2.0, 3.0, 4.0, 5.0];
let y = vec![2.3, 3.1, 2.8, 4.2, 3.9];

Plot::new()
    .scatter(&x, &y)
    .marker(MarkerStyle::Circle)
    .marker_size(10.0)
    .title("Scatter Plot")
    .save("scatter.png")?;
```

### Bar Chart (Categories)
```rust
use ruviz::prelude::*;

let categories = vec!["A", "B", "C", "D"];
let values = vec![25.0, 40.0, 30.0, 55.0];

Plot::new()
    .bar(&categories, &values)
    .title("Bar Chart")
    .ylabel("Value")
    .save("bar.png")?;
```

### Histogram (Distribution)
```rust
use ruviz::prelude::*;
use rand::Rng;

// Generate random data
let mut rng = rand::thread_rng();
let data: Vec<f64> = (0..1000)
    .map(|_| rng.gen::<f64>() * 10.0)
    .collect();

Plot::new()
    .histogram(&data)
    .title("Data Distribution")
    .xlabel("Value")
    .ylabel("Frequency")
    .save("histogram.png")?;
```

## Multiple Series

Plot multiple datasets on the same axes:

```rust
use ruviz::prelude::*;

let x = vec![0.0, 1.0, 2.0, 3.0, 4.0];

Plot::new()
    // Linear
    .line(&x, &x.iter().map(|&v| v).collect::<Vec<_>>())
    .label("Linear")
    .color(Color::from_rgb(0, 100, 200))

    // Quadratic
    .line(&x, &x.iter().map(|&v| v * v).collect::<Vec<_>>())
    .label("Quadratic")
    .color(Color::from_rgb(200, 0, 100))

    // Cubic
    .line(&x, &x.iter().map(|&v| v.powi(3)).collect::<Vec<_>>())
    .label("Cubic")
    .color(Color::from_rgb(0, 200, 100))

    .title("Polynomial Functions")
    .xlabel("x")
    .ylabel("y")
    .legend(LegendPosition::UpperLeft)
    .save("polynomials.png")?;
```

## Styling Your Plots

### Themes
```rust
use ruviz::prelude::*;

// Professional publication theme
Plot::new()
    .theme(Theme::publication())
    .line(&x, &y)
    .save("publication.png")?;

// Dark theme
Plot::new()
    .theme(Theme::dark())
    .line(&x, &y)
    .save("dark.png")?;

// Seaborn-style
Plot::new()
    .theme(Theme::seaborn())
    .line(&x, &y)
    .save("seaborn.png")?;
```

### Custom Colors
```rust
use ruviz::prelude::*;

Plot::new()
    .line(&x, &y)
    .color(Color::from_hex("#FF5733")?)  // Hex color
    .line_width(2.5)
    .line_style(LineStyle::Dashed)
    .save("custom.png")?;
```

### High-Resolution Export
```rust
use ruviz::prelude::*;

// Four by three inches at 300 DPI -> 1200 x 900 output pixels
Plot::new()
    .line(&x, &y)
    .size(4.0, 3.0)
    .dpi(300)
    .save("high_res.png")?;

// For web (96 DPI, default)
Plot::new()
    .line(&x, &y)
    .dpi(96)
    .save("web.png")?;
```

## Working with DataFrames

### With ndarray
```rust
use ruviz::prelude::*;
use ndarray::Array1;

let x = Array1::linspace(0.0, 10.0, 100);
let y = x.mapv(|v| v.sin());

Plot::new()
    .line(&x, &y)
    .save("ndarray_plot.png")?;
```

### With polars (requires `polars_support` feature)
```toml
[dependencies]
ruviz = { version = "0.16.0", features = ["polars_support"] }
polars = "0.50"
```

```rust
use ruviz::prelude::*;
use polars::prelude::*;

let df = df! {
    "x" => [1, 2, 3, 4, 5],
    "y" => [2, 4, 6, 8, 10],
}?;

let x = df.column("x")?.f64()?;
let y = df.column("y")?.f64()?;

Plot::new()
    .line(x, y)
    .save("polars_plot.png")?;
```

## Performance Tips

### For Larger Native Builds
2D rendering is single-threaded and needs no feature flags. Add `performance`
only when you have benchmarked a path that benefits from the extra SIMD support:
```toml
[dependencies]
ruviz = { version = "0.16.0", features = ["performance"] }
```

### Large Dataset Export
```rust
Plot::new()
    .line(&huge_x, &huge_y)
    .save("optimized.png")?;
```

For dense plots, reducing or aggregating data before plotting is often more
effective than relying on a backend feature flag.

## Error Handling

ruviz uses `Result` types for proper error handling:

```rust,check
use ruviz::prelude::*;

fn create_plot() -> PlotResult<()> {
    let x = vec![1.0, 2.0, 3.0];
    let y = vec![1.0, 4.0];  // Mismatched length!

    Plot::new()
        .line(&x, &y)  // This will fail
        .save("plot.png")?;

    Ok(())
}

fn main() {
    match create_plot() {
        Ok(_) => println!("Success!"),
        Err(e) => eprintln!("Error: {}", e),
    }
}
```

## Next Steps

Now that you've created your first plots, explore:

1. **[User Guide](guide/README.md)** - Comprehensive tutorials
2. **[API Documentation](https://docs.rs/ruviz)** - Complete reference
3. **[Gallery](gallery/README.md)** - Visual examples
4. **[Performance Guide](PERFORMANCE_GUIDE.md)** - Optimization techniques

## Common Issues

### "Cannot find `ruviz` in the crate root"
Make sure you've added ruviz to `Cargo.toml` and run `cargo build`.

### "Plot is blurry"
Increase DPI: `.dpi(300)` for print quality.

### "Rendering is slow"
Use a release build first. Add `performance` only after benchmarking your plot.

### "Missing font errors"
ruviz automatically falls back to system fonts. If issues persist, check that your system has basic fonts installed.

## Getting Help

- **Issues**: [GitHub Issues](https://github.com/Ameyanagi/ruviz/issues)
- **Discussions**: [GitHub Discussions](https://github.com/Ameyanagi/ruviz/discussions)
- **Documentation**: [docs.rs/ruviz](https://docs.rs/ruviz)

Happy plotting! 📊
