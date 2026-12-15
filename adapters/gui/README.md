# Ruviz native GUI adapters

This isolated Cargo workspace contains the framework-native adapters for:

- [`ruviz-egui`](ruviz-egui)
- [`ruviz-iced`](ruviz-iced)
- [`ruviz-slint`](ruviz-slint)

Keeping these crates outside the root workspace prevents GUI framework
dependencies from entering the core `ruviz` dependency graph. Build all three
adapter crates with:

```sh
cargo check --manifest-path adapters/gui/Cargo.toml
```

All three crates provide framework-native, image-backed static and interactive
2D widgets plus optional 3D support. Enable `3d` for software 3D or `3d-gpu`
for retained GPU rendering followed by explicit image readback.

For smaller builds, egui and Iced hosts can disable adapter defaults and opt
into `file-dialog`, `parallel` and `ndarray-support` as needed. The
[egui feature guide](ruviz-egui/README.md) covers fonts and the
[Iced feature guide](ruviz-iced/README.md) covers the clipboard and Linux
window backends. The [GPUI 0.3 adapter](../gpui/README.md) lives in a
separate workspace.

The [native frame pacing benchmark](../../tools/benchmarks/gui/README.md)
compares new plot images, cached redraws and rendering without a window.
It covers both Iced upload modes and the Glow and wgpu backends for egui.

Run the headless behavioral and documentation suites with:

```sh
cargo test --manifest-path adapters/gui/Cargo.toml --workspace --all-features
cargo test --manifest-path adapters/gui/Cargo.toml --workspace --doc --all-features
```
