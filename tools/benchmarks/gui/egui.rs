mod common;
use common::Probe;
use eframe::{egui, egui_glow, egui_wgpu, wgpu};
use ruviz::core::DisplayedFrameInfo;
use ruviz_egui::{RuvizPlot, plot_builder};
use std::sync::Arc;

struct App {
    probe: Probe,
    plot: RuvizPlot,
}

struct Marker(Probe, DisplayedFrameInfo);

impl egui_wgpu::CallbackTrait for Marker {
    fn paint(
        &self,
        _: egui::PaintCallbackInfo,
        _: &mut wgpu::RenderPass<'static>,
        _: &egui_wgpu::CallbackResources,
    ) {
        self.0.paint(&self.1);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.probe.done() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let response = self.plot.show(ui);
        if let Some(err) = response.error {
            panic!("egui plot failed: {err}");
        }
        // A UI pass may be discarded. Count paint callbacks that the native
        // renderer actually executes after the plot texture.
        if let Some(info) = self.plot.displayed_frame_info() {
            let probe = self.probe.clone();
            let rect = response.response.rect;
            let marker = if frame.wgpu_render_state().is_some() {
                egui_wgpu::Callback::new_paint_callback(rect, Marker(probe, info))
            } else {
                egui::PaintCallback {
                    rect,
                    callback: Arc::new(egui_glow::CallbackFn::new(move |_, _| {
                        probe.paint(&info);
                    })),
                }
            };
            ui.painter().add(marker);
        }
        if self.probe.continuous_redraws() {
            ui.ctx().request_repaint();
        }
    }
}

fn main() -> eframe::Result {
    let Some((probe, source)) = Probe::setup() else {
        return Ok(());
    };
    let mut options = eframe::NativeOptions {
        renderer: if std::env::var("RUVIZ_EGUI_RENDERER").as_deref() == Ok("wgpu") {
            eframe::Renderer::Wgpu
        } else {
            eframe::Renderer::Glow
        },
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([probe.width, probe.height])
            .with_resizable(false),
        persist_window: false,
        ..Default::default()
    };
    let vsync = std::env::var_os("RUVIZ_FRAME_NO_VSYNC").is_none();
    options.glow_options.vsync = vsync;
    options.wgpu_options.surface.present_mode = if vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    };
    let plot = plot_builder(source)
        .static_view()
        .prefer_gpu(false)
        .fixed_pixels(probe.width, probe.height)
        .build();
    eframe::run_native(
        "ruviz | egui frame timing",
        options,
        Box::new(move |_| Ok(Box::new(App { probe, plot }))),
    )
}
