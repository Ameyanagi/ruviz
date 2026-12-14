mod common;
use common::Probe;
use gpui::{
    App, Bounds, Context, Entity, Render, Window, WindowBounds, WindowOptions, canvas, div,
    prelude::*, px, size,
};
use ruviz_gpui::{PerformanceOptions, PresentationMode, RuvizPlot, plot_builder};

struct AppView {
    plot: Entity<RuvizPlot>,
    probe: Probe,
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.probe.continuous_redraws() {
            window.request_animation_frame();
        }
        let plot = self.plot.clone();
        let probe = self.probe.clone();
        let marker = canvas(
            |_, _, _| (),
            move |_, (), _, cx| {
                if let Some(info) = plot.read(cx).displayed_frame_info() {
                    probe.paint(&info);
                    if probe.done() {
                        cx.quit();
                    }
                }
            },
        );
        div()
            .relative()
            .w(px(self.probe.width))
            .h(px(self.probe.height))
            .child(self.plot.clone())
            .child(marker.absolute().size_full().top_0().left_0())
    }
}

fn main() {
    let Some((probe, source)) = Probe::setup() else {
        return;
    };
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(probe.width), px(probe.height)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                is_resizable: false,
                ..Default::default()
            },
            move |_, cx| {
                cx.new(|cx| {
                    let plot = plot_builder(source)
                        .static_view()
                        .presentation(PresentationMode::Image)
                        .performance_options(PerformanceOptions {
                            prefer_gpu: false,
                            ..Default::default()
                        })
                        .fill()
                        .on_error(|e| panic!("GPUI plot failed: {e}"))
                        .build(cx);
                    AppView { probe, plot }
                })
            },
        );
        cx.spawn(async move |cx| {
            opening.await.expect("open GPUI benchmark");
            cx.update(|cx| cx.activate(true));
        })
        .detach();
    });
}
