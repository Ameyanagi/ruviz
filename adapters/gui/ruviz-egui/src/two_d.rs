use std::sync::{
    Arc,
    mpsc::{self, Receiver, Sender},
};

use egui::{Id, PointerButton, Response, Sense, TextureHandle, Ui};
use ruviz::axes::AxisScale;
use ruviz::core::{
    DisplayedFrameInfo, FrameStats, HitResult, Image, ImageFit, ImageTarget,
    InteractiveChangeRevision, InteractiveChangeSubscription, InteractivePlotSession,
    InteractiveRenderStamp, IntoPlotSession, LatestRequestScheduler, LayerRenderState, Plot,
    PlotContextMenuAction, PlotInputEvent, RenderedLayer, ScheduledRequestId,
    StampedInteractiveLayers, ViewportPoint, ViewportRect, physical_backing_size,
};

use crate::shared::{
    AdapterError, AdapterErrorKind, LAYER_TEXTURE_OPTIONS, PlotSize, RenderWorker, ViewMode,
    catch_render_panic, claim_scroll_y, compose_over, copy_image_to_clipboard, fitted_rect,
    layer_image_data, map_delta, map_point, map_point_clamped, next_widget_id, paint_texture,
    press_starts_in, release_is_cancelled, spawn_png_save, upload_texture, visible_content_rect,
};

/// Start an egui adapter builder from any ruviz plot, prepared plot, builder,
/// or retained 2D session.
pub fn plot_builder(plot: impl IntoPlotSession) -> RuvizPlotBuilder {
    RuvizPlotBuilder {
        session: plot.into_plot_session(),
        mode: ViewMode::Interactive,
        size: PlotSize::Fill,
        fit: ImageFit::Contain,
        prefer_gpu: cfg!(feature = "gpu"),
        id: None,
    }
}

/// Configuration builder for [`RuvizPlot`].
pub struct RuvizPlotBuilder {
    session: InteractivePlotSession,
    mode: ViewMode,
    size: PlotSize,
    fit: ImageFit,
    prefer_gpu: bool,
    id: Option<Id>,
}

impl RuvizPlotBuilder {
    /// Disable all user interaction while retaining resize and reactive redraws.
    pub fn static_view(mut self) -> Self {
        self.mode = ViewMode::Static;
        self
    }

    /// Enable pan, zoom, hover, click selection, brushing, and reset.
    pub fn interactive(mut self) -> Self {
        self.mode = ViewMode::Interactive;
        self
    }

    /// Consume the finite space available from the parent egui layout.
    pub fn fill(mut self) -> Self {
        self.size = PlotSize::Fill;
        self
    }

    /// Reserve a fixed size in egui logical points.
    pub fn fixed_pixels(mut self, width: f32, height: f32) -> Self {
        self.size = PlotSize::FixedPixels { width, height };
        self
    }

    /// Choose how the last rendered image is fitted into the widget rectangle.
    pub fn image_fit(mut self, fit: ImageFit) -> Self {
        self.fit = fit;
        self
    }

    /// Prefer ruviz's diagnosed 2D GPU path when the `gpu` feature is enabled.
    ///
    /// egui presentation still requires CPU readback and texture upload.
    pub fn prefer_gpu(mut self, prefer_gpu: bool) -> Self {
        self.prefer_gpu = prefer_gpu;
        self
    }

    /// Supply a stable egui identity. Generated IDs are unique by default.
    pub fn id_source(mut self, source: impl std::hash::Hash + std::fmt::Debug) -> Self {
        self.id = Some(Id::new(source));
        self
    }

    pub fn build(self) -> RuvizPlot {
        RuvizPlot::new(
            self.session,
            self.mode,
            self.size,
            self.fit,
            self.prefer_gpu,
            self.id.unwrap_or_else(|| next_widget_id("2d")),
        )
    }
}

/// Observable event emitted while showing a 2D plot.
///
/// New variants are added in minor releases, so match with a `_` arm.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum PlotEvent {
    Hovered(Option<HitResult>),
    Clicked(HitResult),
    SelectionChanged,
    ViewChanged,
    BrushStarted,
    BrushFinished,
    DragCancelled,
    Reset,
    ContextMenuAction(PlotContextMenuAction),
    Error(AdapterError),
}

/// Framework response plus ruviz-specific interaction results.
#[derive(Clone, Debug)]
pub struct PlotResponse {
    pub response: Response,
    pub clicked: Option<HitResult>,
    pub hovered: Option<HitResult>,
    pub selection_changed: bool,
    pub view_changed: bool,
    pub events: Vec<PlotEvent>,
    pub error: Option<AdapterError>,
}

impl PlotResponse {
    pub fn changed(&self) -> bool {
        self.selection_changed || self.view_changed || !self.events.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RenderKey2D {
    size_px: (u32, u32),
    scale_bits: u32,
    time_bits: u64,
    revision: InteractiveChangeRevision,
}

#[derive(Clone)]
struct RenderRequest2D {
    session: InteractivePlotSession,
    session_epoch: u64,
    target: ImageTarget,
    repaint: egui::Context,
}

enum OverlayPixels {
    Full(egui::ImageData),
    Patch {
        previous: Arc<Image>,
        origin: [usize; 2],
        pixels: egui::ImageData,
    },
}

struct Rendered2D {
    stats: FrameStats,
    base: RenderedLayer,
    overlay: Option<RenderedLayer>,
    layer_state: LayerRenderState,
    stamp: InteractiveRenderStamp,
    base_generation: u64,
    base_pixels: Option<egui::ImageData>,
    overlay_pixels: Option<OverlayPixels>,
}

fn prepare_rendered_layers(layers: StampedInteractiveLayers) -> Rendered2D {
    let base_pixels = layers
        .layer_state
        .base_dirty
        .then(|| layer_image_data(&layers.base));
    let overlay_pixels = layers
        .overlay
        .as_ref()
        .filter(|_| layers.layer_state.overlay_dirty)
        .map(|overlay| {
            let Some((previous, [x, y, width, height])) = layers.overlay_update() else {
                return OverlayPixels::Full(layer_image_data(overlay));
            };
            // Core overlays are always straight RGBA. Convert only the rows
            // needed by the partial update, in the render worker.
            let mut pixels = Vec::with_capacity(width * height);
            for row in y..y + height {
                let start = (row * overlay.width() as usize + x) * 4;
                let bytes = &overlay.pixels()[start..start + width * 4];
                pixels.extend(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&[r, g, b, a]| egui::Color32::from_rgba_unmultiplied(r, g, b, a)),
                );
            }
            OverlayPixels::Patch {
                previous,
                origin: [x, y],
                pixels: egui::ColorImage::new([width, height], pixels).into(),
            }
        });
    Rendered2D {
        stamp: layers.render_stamp(),
        stats: layers.stats,
        base_generation: layers.base_generation,
        layer_state: layers.layer_state,
        base: layers.base,
        overlay: layers.overlay,
        base_pixels,
        overlay_pixels,
    }
}

enum RenderResult2D {
    Frame(Rendered2D),
    Superseded,
    Error(AdapterError, InteractiveChangeRevision),
}

struct RenderCompletion2D {
    id: ScheduledRequestId,
    session_epoch: u64,
    target: ImageTarget,
    result: RenderResult2D,
}

struct WorkerRequest2D {
    id: ScheduledRequestId,
    request: RenderRequest2D,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Drag2D {
    Pan,
    Brush(PointerButton),
}

impl Drag2D {
    fn button(self) -> PointerButton {
        match self {
            Self::Pan => PointerButton::Primary,
            Self::Brush(button) => button,
        }
    }
}

/// App-owned retained egui widget for a 2D ruviz plot.
pub struct RuvizPlot {
    session: InteractivePlotSession,
    mode: ViewMode,
    size: PlotSize,
    fit: ImageFit,
    prefer_gpu: bool,
    id: Id,
    base_texture: Option<TextureHandle>,
    overlay_texture: Option<TextureHandle>,
    installed_base: Option<RenderedLayer>,
    installed_overlay: Option<RenderedLayer>,
    image_size: Option<(u32, u32)>,
    displayed_stamp: Option<InteractiveRenderStamp>,
    displayed_frame: Option<DisplayedFrameInfo>,
    session_epoch: u64,
    scheduler: LatestRequestScheduler<RenderRequest2D>,
    discard_pending_render: bool,
    worker: Option<RenderWorker<WorkerRequest2D>>,
    completion_tx: Sender<RenderCompletion2D>,
    completion_rx: Receiver<RenderCompletion2D>,
    save_completion_tx: Sender<Result<(), AdapterError>>,
    save_completion_rx: Receiver<Result<(), AdapterError>>,
    last_requested: Option<RenderKey2D>,
    presentation_target: Option<ImageTarget>,
    subscription: Option<InteractiveChangeSubscription>,
    subscribed_context: Option<egui::Context>,
    active_drag: Option<Drag2D>,
    drag_revision: Option<InteractiveChangeRevision>,
    last_drag_position: Option<egui::Pos2>,
    last_hover_position: Option<(u64, u64)>,
    last_hover: Option<HitResult>,
    session_hover_active: bool,
    last_error: Option<AdapterError>,
    time_seconds: f64,
}

impl RuvizPlot {
    fn new(
        session: InteractivePlotSession,
        mode: ViewMode,
        size: PlotSize,
        fit: ImageFit,
        prefer_gpu: bool,
        id: Id,
    ) -> Self {
        session.set_prefer_gpu(prefer_gpu);
        let (completion_tx, completion_rx) = mpsc::channel();
        let (save_completion_tx, save_completion_rx) = mpsc::channel();
        Self {
            session,
            mode,
            size,
            fit,
            prefer_gpu,
            id,
            base_texture: None,
            overlay_texture: None,
            installed_base: None,
            installed_overlay: None,
            image_size: None,
            displayed_stamp: None,
            displayed_frame: None,
            session_epoch: 0,
            scheduler: LatestRequestScheduler::default(),
            discard_pending_render: false,
            worker: None,
            completion_tx,
            completion_rx,
            save_completion_tx,
            save_completion_rx,
            last_requested: None,
            presentation_target: None,
            subscription: None,
            subscribed_context: None,
            active_drag: None,
            drag_revision: None,
            last_drag_position: None,
            last_hover_position: None,
            last_hover: None,
            session_hover_active: false,
            last_error: None,
            time_seconds: 0.0,
        }
    }

    pub fn session(&self) -> &InteractivePlotSession {
        &self.session
    }

    /// Metadata for the last installed image, or `None` before the first
    /// installation. Cached repaints keep the same base generation.
    pub fn displayed_frame_info(&self) -> Option<DisplayedFrameInfo> {
        self.displayed_frame.clone()
    }

    pub fn mode(&self) -> ViewMode {
        self.mode
    }

    /// Current space reservation in egui logical points.
    pub fn size(&self) -> PlotSize {
        self.size
    }

    /// Change the layout size while retaining the session and displayed frame.
    pub fn set_size(&mut self, size: PlotSize) {
        if self.size != size {
            self.size = size;
            self.request_repaint();
        }
    }

    /// Current fitting policy for the displayed image.
    pub fn image_fit(&self) -> ImageFit {
        self.fit
    }

    /// Change image fitting without re-rendering the unchanged plot.
    pub fn set_image_fit(&mut self, fit: ImageFit) {
        if self.fit != fit {
            self.fit = fit;
            self.request_repaint();
        }
    }

    pub fn set_mode(&mut self, mode: ViewMode) {
        self.mode = mode;
        if mode == ViewMode::Static {
            self.cancel_drag();
            if self.clear_hover_if_pointer_left(false) {
                self.last_requested = None;
                self.request_repaint();
            }
        }
    }

    pub fn set_time_seconds(&mut self, time_seconds: f64) {
        if self.time_seconds.to_bits() != time_seconds.to_bits() {
            self.time_seconds = time_seconds;
            self.session
                .apply_input(PlotInputEvent::SetTime { time_seconds });
            self.last_requested = None;
            self.request_repaint();
        }
    }

    /// Change the retained session's 2D backend preference.
    pub fn set_prefer_gpu(&mut self, prefer_gpu: bool) {
        if self.prefer_gpu != prefer_gpu {
            self.prefer_gpu = prefer_gpu;
            self.session.set_prefer_gpu(prefer_gpu);
            self.last_requested = None;
            self.request_repaint();
        }
    }

    pub fn last_error(&self) -> Option<&AdapterError> {
        self.last_error.as_ref()
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    /// Clear the last error and request the current frame again.
    pub fn retry_render(&mut self) {
        self.last_error = None;
        self.last_requested = None;
        self.request_repaint();
    }

    /// Replace the retained plot and reset to its view.
    pub fn set_plot(&mut self, plot: impl IntoPlotSession) {
        self.replace_session(plot.into_plot_session(), false);
    }

    /// Replace the retained plot while retaining a customized visible view.
    ///
    /// The previous visible bounds are restored only when they materially
    /// differ from the previous plot's base bounds. An untouched view uses the
    /// replacement plot's natural bounds.
    pub fn set_plot_keep_view(&mut self, plot: impl IntoPlotSession) {
        self.replace_session(plot.into_plot_session(), true);
    }

    /// Mark the current session dirty and request a fresh frame.
    pub fn invalidate(&mut self) {
        self.session.invalidate();
        self.last_requested = None;
        self.request_repaint();
    }

    /// Present the plot. This method never performs image rendering.
    pub fn show(&mut self, ui: &mut Ui) -> PlotResponse {
        let size = self.size.desired(ui);
        let sense = plot_sense(self.mode);
        let (_, outer) = ui.allocate_space(size);
        let mut response = ui.interact(outer, self.id, sense);
        let is_visible = ui.is_rect_visible(outer);
        if is_visible {
            self.ensure_subscription(ui.ctx());
        } else {
            // A scroll area still lays out fully clipped children. Release
            // their reactive wakeups and remember to retire pending work
            // without uploading it or starting a coalesced successor.
            self.subscription = None;
            self.subscribed_context = Some(ui.ctx().clone());
            self.discard_pending_render = !self.scheduler.is_idle();
            if self.discard_pending_render {
                self.last_requested = None;
            }
        }

        let mut events = Vec::new();
        let scale_factor = ui.ctx().pixels_per_point();
        let target_size = physical_backing_size(
            f64::from(outer.width()),
            f64::from(outer.height()),
            scale_factor,
        );
        if is_visible {
            self.session.resize(target_size, scale_factor);
            self.presentation_target = Some(ImageTarget {
                size_px: target_size,
                scale_factor,
                time_seconds: self.time_seconds,
            });
        }
        self.drain_completions(ui.ctx(), &mut events);
        self.drain_save_completions(&mut events);
        let frame_size = self.image_size.unwrap_or(target_size);
        let content = fitted_rect(outer, frame_size, self.fit, scale_factor);
        let visible_content = visible_content_rect(content, outer);

        // Base first, then the overlay blended over it in the same rect. The
        // two layers are never composited on the CPU for presentation.
        if is_visible && let Some(texture) = &self.base_texture {
            paint_texture(ui, texture, content, outer);
            if let Some(overlay) = &self.overlay_texture {
                paint_texture(ui, overlay, content, outer);
            }
        }

        let mut clicked = None;
        let mut hovered = self.last_hover.clone();
        let mut selection_changed = false;
        let mut view_changed = false;

        let frame_is_current = is_visible
            && self
                .displayed_stamp
                .is_some_and(|stamp| self.session.is_render_stamp_current(stamp));
        let pointer_over_visible_content = is_visible
            && response
                .hover_pos()
                .is_some_and(|position| visible_content.contains(position));
        if self.clear_hover_if_pointer_left(pointer_over_visible_content) {
            hovered = None;
            events.push(PlotEvent::Hovered(None));
        }
        if !frame_is_current && self.last_hover.is_some() && !self.displayed_base_is_current() {
            self.last_hover = None;
            self.last_hover_position = None;
            hovered = None;
            events.push(PlotEvent::Hovered(None));
        }
        let navigation_is_current =
            is_visible && (frame_is_current || self.navigation_frame_is_current());
        // A pending frame still owns wheel input over the displayed plot.
        // Wait for matching geometry before applying another zoom, but never
        // let that wheel motion scroll a containing ScrollArea instead.
        if !navigation_is_current
            && self.mode == ViewMode::Interactive
            && self.image_size.is_some()
            && pointer_over_visible_content
        {
            claim_scroll_y(ui);
        }
        if self.mode == ViewMode::Interactive
            && is_visible
            && ui.input(|input| input.focused)
            && self.image_size.is_some()
            && navigation_is_current
        {
            let interaction = self.process_input(
                ui,
                &response,
                content,
                visible_content,
                frame_size,
                frame_is_current,
            );
            clicked = interaction.clicked;
            hovered = interaction.hovered;
            selection_changed = interaction.selection_changed;
            view_changed = interaction.view_changed;
            events.extend(interaction.events);
        } else if self.mode == ViewMode::Static && self.active_drag.is_some() {
            self.cancel_drag();
            events.push(PlotEvent::DragCancelled);
        } else if let Some(active_drag) = self.active_drag {
            let (active_button_down, focused) = ui.input(|input| {
                (
                    input.pointer.button_down(active_drag.button()),
                    input.focused,
                )
            });
            if !is_visible || !active_button_down || !focused {
                let mut outcome = InputOutcome2D::default();
                let pointer = response.interact_pointer_pos();
                let brush_revision_current = self
                    .drag_revision
                    .is_some_and(|revision| self.session.has_only_reactive_changes_since(revision));
                if matches!(active_drag, Drag2D::Brush(_))
                    && is_visible
                    && response.drag_stopped_by(active_drag.button())
                    && !release_is_cancelled(visible_content, pointer, focused)
                    && self.displayed_base_is_current()
                    && brush_revision_current
                {
                    self.finish_drag(pointer, content, frame_size, &mut outcome);
                    selection_changed = outcome.selection_changed;
                } else {
                    self.cancel_active_drag(&mut outcome);
                }
                events.extend(outcome.events);
            }
            // The pointer keeps moving while a frame is in flight. Leaving
            // `last_drag_position` at the last applied position coalesces that
            // motion into the next drag delta instead of discarding it.
        }

        if let Some(action) =
            plot_context_menu_action(&response, self.mode, self.installed_base.is_some())
        {
            self.apply_context_menu_action(action, ui.ctx(), &mut view_changed, &mut events);
        }

        // Scroll areas still lay out their clipped children. Keep their last
        // frame, but defer new work until those plots enter the visible area.
        if is_visible {
            let key = RenderKey2D {
                size_px: target_size,
                scale_bits: scale_factor.to_bits(),
                time_bits: self.time_seconds.to_bits(),
                revision: self.session.change_revision(),
            };
            self.request_render_if_needed(
                key,
                ImageTarget {
                    size_px: target_size,
                    scale_factor,
                    time_seconds: self.time_seconds,
                },
                ui.ctx().clone(),
            );
        }

        if selection_changed || view_changed || !events.is_empty() {
            response.mark_changed();
        }
        let error = events.iter().rev().find_map(|event| match event {
            PlotEvent::Error(error) => Some(error.clone()),
            _ => None,
        });
        PlotResponse {
            response,
            clicked,
            hovered,
            selection_changed,
            view_changed,
            events,
            error,
        }
    }

    fn replace_session(&mut self, replacement: InteractivePlotSession, keep_view: bool) {
        replacement.set_prefer_gpu(self.prefer_gpu);
        self.session.cancel_interaction();
        let old_viewport = self.session.view_bounds_snapshot();
        if keep_view
            && viewport_bounds_materially_differ(
                old_viewport.visible_bounds,
                old_viewport.base_bounds,
                &old_viewport.x_scale,
                &old_viewport.y_scale,
            )
        {
            replacement.defer_visible_bounds_restore(old_viewport.visible_bounds);
        }
        self.session = replacement;
        self.session_epoch = self.session_epoch.wrapping_add(1);
        self.subscription = None;
        self.last_requested = None;
        self.displayed_stamp = None;
        self.presentation_target = None;
        self.active_drag = None;
        self.drag_revision = None;
        self.last_drag_position = None;
        self.last_hover = None;
        self.last_hover_position = None;
        self.session_hover_active = false;
        self.last_error = None;
        self.request_repaint();
    }

    fn ensure_subscription(&mut self, context: &egui::Context) {
        let already_subscribed = self
            .subscribed_context
            .as_ref()
            .is_some_and(|current| current == context);
        if already_subscribed && self.subscription.is_some() {
            return;
        }
        let repaint = context.clone();
        self.subscription = Some(self.session.subscribe_changes(move |_| {
            repaint.request_repaint();
        }));
        self.subscribed_context = Some(context.clone());
    }

    fn request_repaint(&self) {
        if let Some(context) = &self.subscribed_context {
            context.request_repaint();
        }
    }

    fn queue_render(&mut self, target: ImageTarget, repaint: egui::Context) {
        self.presentation_target = Some(target);
        let request = RenderRequest2D {
            session: self.session.clone(),
            session_epoch: self.session_epoch,
            target,
            repaint,
        };
        if let Some(scheduled) = self.scheduler.request(request) {
            self.spawn_render(scheduled.id(), scheduled.into_request());
        }
    }

    fn request_render_if_needed(
        &mut self,
        key: RenderKey2D,
        target: ImageTarget,
        repaint: egui::Context,
    ) -> bool {
        if self.last_requested == Some(key) {
            return false;
        }
        self.last_requested = Some(key);
        self.queue_render(target, repaint);
        true
    }

    fn spawn_render(&mut self, id: ScheduledRequestId, request: RenderRequest2D) {
        let repaint = request.repaint.clone();
        let target = request.target;
        let revision = request.session.change_revision();
        let failure = match self.render_worker() {
            Ok(worker) => match worker.send(WorkerRequest2D { id, request }) {
                Ok(()) => return,
                Err(returned) => Some((
                    returned.0.id,
                    AdapterError::new(
                        AdapterErrorKind::Render,
                        "ruviz-egui 2D render worker is unavailable",
                    ),
                )),
            },
            Err(error) => Some((id, AdapterError::new(AdapterErrorKind::Render, error))),
        };
        if let Some((id, error)) = failure {
            let _ = self.completion_tx.send(RenderCompletion2D {
                id,
                session_epoch: self.session_epoch,
                target,
                result: RenderResult2D::Error(error, revision),
            });
            repaint.request_repaint();
        }
    }

    /// One persistent render thread per widget, started with the first frame.
    fn render_worker(&mut self) -> std::io::Result<&RenderWorker<WorkerRequest2D>> {
        if self.worker.is_none() {
            let completions = self.completion_tx.clone();
            self.worker = Some(RenderWorker::spawn(
                "ruviz-egui-2d-render",
                move |requests| {
                    while let Ok(work) = requests.recv() {
                        let WorkerRequest2D { id, request } = work;
                        let RenderRequest2D {
                            session,
                            session_epoch,
                            target,
                            repaint,
                        } = request;
                        let mut revision = session.change_revision();
                        // A panicking render must not kill the lane, or the
                        // scheduler's in-flight slot would stay occupied and
                        // the widget would freeze with no error reported.
                        let result = match catch_render_panic(|| {
                            // Capture error currency after initial layout
                            // setup, inside the worker's panic boundary.
                            session.resize(target.size_px, target.scale_factor);
                            session.apply_input(PlotInputEvent::SetTime {
                                time_seconds: target.time_seconds,
                            });
                            revision = session.change_revision();
                            session
                                .render_layers_for_display(target)
                                .map(prepare_rendered_layers)
                        }) {
                            Ok(Ok(frame)) => RenderResult2D::Frame(frame),
                            Ok(Err(error)) if error.is_render_superseded() => {
                                RenderResult2D::Superseded
                            }
                            Ok(Err(error)) => RenderResult2D::Error(
                                AdapterError::new(AdapterErrorKind::Render, error),
                                revision,
                            ),
                            Err(message) => RenderResult2D::Error(
                                AdapterError::new(
                                    AdapterErrorKind::Render,
                                    format!("ruviz-egui 2D render panicked: {message}"),
                                ),
                                revision,
                            ),
                        };
                        if completions
                            .send(RenderCompletion2D {
                                id,
                                session_epoch,
                                target,
                                result,
                            })
                            .is_err()
                        {
                            break;
                        }
                        repaint.request_repaint();
                    }
                },
            )?);
        }
        // The worker was just installed above, so `None` is unreachable. Report
        // it rather than asserting: the caller already turns an error into a
        // surfaced `PlotEvent::Error`, and a panic here would take down the
        // host application instead of one plot.
        self.worker
            .as_ref()
            .ok_or_else(|| std::io::Error::other("ruviz-egui 2D render worker was not installed"))
    }

    fn drain_completions(&mut self, context: &egui::Context, events: &mut Vec<PlotEvent>) {
        while let Ok(completed) = self.completion_rx.try_recv() {
            self.handle_completion(context, events, completed);
        }
    }

    fn drain_save_completions(&mut self, events: &mut Vec<PlotEvent>) {
        while let Ok(result) = self.save_completion_rx.try_recv() {
            if let Err(error) = result {
                self.last_error = Some(error.clone());
                events.push(PlotEvent::Error(error));
            }
        }
    }

    fn handle_completion(
        &mut self,
        context: &egui::Context,
        events: &mut Vec<PlotEvent>,
        completed: RenderCompletion2D,
    ) {
        let Some(mut state) = self.scheduler.complete(completed.id) else {
            return;
        };
        let discard = std::mem::take(&mut self.discard_pending_render);
        if discard {
            self.last_requested = None;
        }
        let target_matches = self
            .presentation_target
            .is_some_and(|target| same_render_target(target, completed.target));
        if target_matches && completed.session_epoch == self.session_epoch {
            match completed.result {
                RenderResult2D::Frame(frame)
                    if !discard && self.session.can_present_render_stamp(frame.stamp) =>
                {
                    // A coherent data snapshot may be behind a live producer.
                    // Present it even if another request is queued; input below
                    // still requires a fully current stamp for point picking.
                    let current_key = RenderKey2D {
                        size_px: completed.target.size_px,
                        scale_bits: completed.target.scale_factor.to_bits(),
                        time_bits: completed.target.time_seconds.to_bits(),
                        revision: self.session.change_revision(),
                    };
                    let is_current = self.session.is_render_stamp_current(frame.stamp);
                    let size_px = (frame.base.width(), frame.base.height());
                    self.install_prepared_layers(
                        context,
                        frame.base,
                        frame.overlay,
                        frame.layer_state,
                        frame.base_pixels,
                        frame.overlay_pixels,
                    );
                    self.displayed_stamp = Some(frame.stamp);
                    self.displayed_frame = Some(DisplayedFrameInfo {
                        size_px,
                        base_generation: frame.base_generation,
                        stats: frame.stats,
                    });
                    self.last_error = None;
                    if is_current {
                        self.last_requested = Some(current_key);
                        // Rendering snapshots the session when work starts.
                        // A queued data notification can already be included
                        // in this frame, so do not render it a second time.
                        let next_is_redundant = state.next.as_ref().is_some_and(|next| {
                            let request = next.request();
                            request.session_epoch == self.session_epoch
                                && same_render_target(request.target, completed.target)
                        });
                        if next_is_redundant && let Some(next) = state.next.take() {
                            let _ = self.scheduler.complete(next.id());
                        }
                    }
                }
                RenderResult2D::Frame(_) | RenderResult2D::Superseded => {}
                RenderResult2D::Error(error, revision)
                    if self.session.has_only_reactive_changes_since(revision) =>
                {
                    self.last_error = Some(error.clone());
                    events.push(PlotEvent::Error(error));
                }
                RenderResult2D::Error(..) => {}
            }
        }
        if let Some(next) = state.next {
            if discard {
                // `complete` already promoted the queued request. Complete
                // that slot too, without resetting the scheduler while the
                // original worker could still be running.
                let _ = self.scheduler.complete(next.id());
            } else {
                self.spawn_render(next.id(), next.into_request());
            }
        }
    }

    /// Install a rendered frame as two stacked textures.
    ///
    /// The base layer is `Arc`-identical across an overlay-only redraw, so a
    /// hover or tooltip can update only the affected overlay region.
    #[cfg(test)]
    fn install_layers(
        &mut self,
        context: &egui::Context,
        base: RenderedLayer,
        overlay: Option<RenderedLayer>,
        layer_state: LayerRenderState,
    ) {
        self.install_prepared_layers(context, base, overlay, layer_state, None, None);
    }

    fn install_prepared_layers(
        &mut self,
        context: &egui::Context,
        base: RenderedLayer,
        overlay: Option<RenderedLayer>,
        layer_state: LayerRenderState,
        base_pixels: Option<egui::ImageData>,
        overlay_pixels: Option<OverlayPixels>,
    ) {
        self.image_size = Some((base.width(), base.height()));

        if layer_needs_upload(
            self.installed_base.as_ref(),
            &base,
            layer_state.base_dirty,
            self.base_texture.is_some(),
        ) {
            upload_texture(
                context,
                &mut self.base_texture,
                || format!("ruviz-egui-2d-{:?}", self.id),
                // A clean layer can still be new to this widget if an earlier
                // dirty completion was skipped. Convert only that rare case
                // here; changed layers arrive prepared by the worker.
                base_pixels.unwrap_or_else(|| layer_image_data(&base)),
            );
        }
        self.installed_base = Some(base);

        match overlay {
            Some(overlay) => {
                if layer_needs_upload(
                    self.installed_overlay.as_ref(),
                    &overlay,
                    layer_state.overlay_dirty,
                    self.overlay_texture.is_some(),
                ) {
                    match (overlay_pixels, &mut self.overlay_texture) {
                        (
                            Some(OverlayPixels::Patch {
                                previous,
                                origin,
                                pixels,
                            }),
                            Some(texture),
                        ) if self
                            .installed_overlay
                            .as_ref()
                            .is_some_and(|installed| Arc::ptr_eq(installed.image(), &previous)) =>
                        {
                            texture.set_partial(origin, pixels, LAYER_TEXTURE_OPTIONS);
                        }
                        // A skipped completion may leave a different overlay
                        // installed. Rebuild the whole texture in that case.
                        (prepared, texture) => upload_texture(
                            context,
                            texture,
                            || format!("ruviz-egui-2d-overlay-{:?}", self.id),
                            match prepared {
                                Some(OverlayPixels::Full(pixels)) => pixels,
                                _ => layer_image_data(&overlay),
                            },
                        ),
                    }
                }
                self.installed_overlay = Some(overlay);
            }
            // Nothing overlay-drawn is active: release the overlay texture
            // instead of uploading a transparent frame over the plot.
            None => {
                self.installed_overlay = None;
                self.overlay_texture = None;
            }
        }
    }

    /// Snapshot the last displayed frame without scheduling a render.
    ///
    /// Returns `None` until a frame has been installed. An active overlay is
    /// composited on demand; otherwise the retained image is shared. This
    /// also supports application-owned export UI without `file-dialog`.
    pub fn export_image(&self) -> Option<Arc<Image>> {
        self.export_job().map(|capture| capture())
    }

    // Freeze the displayed layers without converting or compositing pixels on
    // the UI thread. Queued saves must survive redraws and plot replacement.
    fn export_job(&self) -> Option<impl FnOnce() -> Arc<Image> + Send + 'static + use<>> {
        let base = self.installed_base.clone()?;
        let overlay = self.installed_overlay.clone();
        Some(move || match overlay {
            Some(overlay) => Arc::new(compose_over(base.image(), overlay.image())),
            None => Arc::clone(base.image()),
        })
    }

    /// Existing hover and brush coordinates survive overlay updates. New
    /// hit tests still require a fully current stamp.
    fn displayed_base_is_current(&self) -> bool {
        let dirty = self.session.dirty_domains();
        !dirty.layout
            && !dirty.data
            && !dirty.temporal
            && !dirty.interaction
            && self.displayed_stamp.is_some()
            && self.displayed_frame.as_ref().is_some_and(|frame| {
                self.session.displayed_frame_generation() == Some(frame.base_generation)
            })
    }

    fn navigation_frame_is_current(&self) -> bool {
        self.displayed_stamp
            .is_some_and(|stamp| self.session.can_present_render_stamp(stamp))
            || (matches!(self.active_drag, Some(Drag2D::Brush(_)))
                && self
                    .drag_revision
                    .is_some_and(|revision| self.session.has_only_reactive_changes_since(revision))
                && self.displayed_stamp.is_some()
                && self.displayed_frame.as_ref().is_some_and(|frame| {
                    self.session.displayed_frame_generation() == Some(frame.base_generation)
                }))
    }

    fn process_input(
        &mut self,
        ui: &Ui,
        response: &Response,
        content: egui::Rect,
        visible_content: egui::Rect,
        image_size: (u32, u32),
        allow_picking: bool,
    ) -> InputOutcome2D {
        let mut outcome = InputOutcome2D {
            hovered: self.last_hover.clone(),
            ..InputOutcome2D::default()
        };
        let pointer = response.interact_pointer_pos();

        if response.clicked() {
            response.request_focus();
        }
        // egui clears keyboard focus before delivering Escape to the UI.
        // Recognize the plot that just lost it, unless another widget now
        // owns focus. Native focus and visibility are checked by the caller.
        let escape_has_focus = response.has_focus()
            || ui.memory(|memory| {
                memory.focused().is_none() && memory.had_focus_last_frame(self.id)
            });
        if escape_has_focus && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            if self.active_drag.is_some() {
                self.cancel_active_drag(&mut outcome);
            } else {
                self.session.cancel_interaction();
            }
            self.session.apply_input(PlotInputEvent::ResetView);
            outcome.view_changed = true;
            outcome.events.push(PlotEvent::Reset);
            outcome.events.push(PlotEvent::ViewChanged);
        }

        if let Some(position) = response
            .hover_pos()
            .filter(|position| visible_content.contains(*position))
        {
            if let Some((x, y)) = map_point(content, position, image_size) {
                let position_px = ViewportPoint::new(x, y);
                let hover_key = (x.to_bits(), y.to_bits());
                if allow_picking && self.last_hover_position != Some(hover_key) {
                    let hit = self.session.hit_test(position_px);
                    self.session
                        .apply_input(PlotInputEvent::Hover { position_px });
                    self.session_hover_active = true;
                    self.last_hover_position = Some(hover_key);
                    self.last_hover = (!matches!(hit, HitResult::None)).then_some(hit);
                    outcome.hovered = self.last_hover.clone();
                    outcome
                        .events
                        .push(PlotEvent::Hovered(self.last_hover.clone()));
                }

                let scroll_y = claim_scroll_y(ui);
                if scroll_y != 0.0 {
                    let factor = (f64::from(scroll_y) * 0.002).exp();
                    self.session.apply_input(PlotInputEvent::Zoom {
                        factor,
                        center_px: position_px,
                    });
                    outcome.view_changed = true;
                    outcome.events.push(PlotEvent::ViewChanged);
                }
            }
        } else if self.clear_hover_if_pointer_left(false) {
            outcome.hovered = None;
            outcome.events.push(PlotEvent::Hovered(None));
        }

        if response.double_clicked_by(PointerButton::Primary) {
            if self.active_drag.is_some() {
                self.cancel_active_drag(&mut outcome);
            }
            self.session.apply_input(PlotInputEvent::ResetView);
            outcome.view_changed = true;
            outcome.events.push(PlotEvent::Reset);
            outcome.events.push(PlotEvent::ViewChanged);
        } else if response.clicked_by(PointerButton::Primary)
            && allow_picking
            && let Some(position) = pointer.and_then(|point| map_point(content, point, image_size))
        {
            let position_px = ViewportPoint::new(position.0, position.1);
            let hit = self.session.hit_test(position_px);
            self.session
                .apply_input(PlotInputEvent::SelectAt { position_px });
            outcome.selection_changed = true;
            outcome.events.push(PlotEvent::SelectionChanged);
            if !matches!(hit, HitResult::None) {
                outcome.clicked = Some(hit.clone());
                outcome.events.push(PlotEvent::Clicked(hit));
            }
        }

        let started_button = [PointerButton::Secondary, PointerButton::Primary]
            .into_iter()
            .find(|button| response.drag_started_by(*button));
        if let Some(button) = started_button {
            let brush = drag_starts_brush(button, ui.input(|input| input.modifiers.shift));
            let press_origin = ui.input(|input| input.pointer.press_origin());
            if !press_starts_in(visible_content, press_origin) {
                return outcome;
            }
            let Some(start) = press_origin else {
                return outcome;
            };
            response.request_focus();
            self.start_drag(button, brush, start, content, image_size, &mut outcome);
        }

        if let Some(active_drag) = self.active_drag
            && response.dragged_by(active_drag.button())
            && let Some(position) = pointer
        {
            self.move_drag(position, content, image_size, &mut outcome);
        }

        let focused = ui.input(|input| input.focused);
        let active_button = self.active_drag.map(Drag2D::button);
        if active_button.is_some_and(|button| response.drag_stopped_by(button)) {
            if release_is_cancelled(visible_content, pointer, focused) {
                self.cancel_active_drag(&mut outcome);
            } else {
                self.finish_drag(pointer, content, image_size, &mut outcome);
            }
        } else if let Some(button) = active_button {
            let active_button_down = ui.input(|input| input.pointer.button_down(button));
            if !active_button_down || !focused {
                self.cancel_active_drag(&mut outcome);
            }
        }

        outcome
    }

    fn start_drag(
        &mut self,
        button: PointerButton,
        brush: bool,
        start: egui::Pos2,
        content: egui::Rect,
        image_size: (u32, u32),
        outcome: &mut InputOutcome2D,
    ) {
        self.last_drag_position = Some(start);
        if brush {
            let (x, y) = map_point_clamped(content, start, image_size);
            self.session.apply_input(PlotInputEvent::BrushStart {
                position_px: ViewportPoint::new(x, y),
            });
            self.active_drag = Some(Drag2D::Brush(button));
            self.drag_revision = Some(self.session.change_revision());
            outcome.events.push(PlotEvent::BrushStarted);
        } else {
            debug_assert_eq!(button, PointerButton::Primary);
            self.active_drag = Some(Drag2D::Pan);
            self.drag_revision = None;
        }
    }

    fn move_drag(
        &mut self,
        position: egui::Pos2,
        content: egui::Rect,
        image_size: (u32, u32),
        outcome: &mut InputOutcome2D,
    ) {
        match self.active_drag {
            Some(Drag2D::Pan) => {
                let delta = incremental_drag_delta(self.last_drag_position, position);
                let (x, y) = map_delta(content, delta, image_size);
                if x != 0.0 || y != 0.0 {
                    self.session.apply_input(PlotInputEvent::Pan {
                        delta_px: ViewportPoint::new(x, y),
                    });
                    outcome.view_changed = true;
                    outcome.events.push(PlotEvent::ViewChanged);
                }
            }
            Some(Drag2D::Brush(_)) => {
                let (x, y) = map_point_clamped(content, position, image_size);
                self.session.apply_input(PlotInputEvent::BrushMove {
                    position_px: ViewportPoint::new(x, y),
                });
                self.drag_revision = Some(self.session.change_revision());
            }
            None => {}
        }
        self.last_drag_position = Some(position);
    }

    fn clear_hover_if_pointer_left(&mut self, pointer_over_visible_content: bool) -> bool {
        if pointer_over_visible_content || !std::mem::take(&mut self.session_hover_active) {
            return false;
        }
        self.session.apply_input(PlotInputEvent::ClearHover);
        self.last_hover_position = None;
        self.last_hover = None;
        true
    }

    fn apply_context_menu_action(
        &mut self,
        action: PlotContextMenuAction,
        context: &egui::Context,
        view_changed: &mut bool,
        events: &mut Vec<PlotEvent>,
    ) {
        match action {
            PlotContextMenuAction::ResetView => {
                if self.active_drag.is_some() {
                    let mut outcome = InputOutcome2D::default();
                    self.cancel_active_drag(&mut outcome);
                    events.extend(outcome.events);
                }
                self.session.apply_input(PlotInputEvent::ResetView);
                *view_changed = true;
                events.push(PlotEvent::Reset);
                events.push(PlotEvent::ViewChanged);
            }
            PlotContextMenuAction::FitToContent => {
                self.session.apply_input(PlotInputEvent::ResetView);
                *view_changed = true;
                events.push(PlotEvent::ViewChanged);
            }
            PlotContextMenuAction::SaveImage => {
                if let Some(capture) = self.export_job()
                    && let Err(error) = spawn_png_save(
                        capture,
                        "ruviz-plot.png",
                        self.save_completion_tx.clone(),
                        context.clone(),
                    )
                {
                    self.last_error = Some(error.clone());
                    events.push(PlotEvent::Error(error));
                }
            }
            PlotContextMenuAction::CopyImage => {
                if let Some(image) = self.export_image() {
                    copy_image_to_clipboard(context, &image);
                }
            }
            PlotContextMenuAction::ToggleInteraction => {
                let mode = match self.mode {
                    ViewMode::Static => ViewMode::Interactive,
                    ViewMode::Interactive => ViewMode::Static,
                };
                self.set_mode(mode);
            }
            #[cfg(feature = "3d")]
            PlotContextMenuAction::CameraView(_) => {}
            _ => {}
        }
        events.push(PlotEvent::ContextMenuAction(action));
    }

    fn finish_drag(
        &mut self,
        position: Option<egui::Pos2>,
        content: egui::Rect,
        image_size: (u32, u32),
        outcome: &mut InputOutcome2D,
    ) {
        if matches!(self.active_drag.take(), Some(Drag2D::Brush(_))) {
            let (x, y) =
                map_point_clamped(content, position.unwrap_or(content.center()), image_size);
            self.session.apply_input(PlotInputEvent::BrushEnd {
                position_px: ViewportPoint::new(x, y),
            });
            outcome.selection_changed = true;
            outcome.events.push(PlotEvent::SelectionChanged);
            outcome.events.push(PlotEvent::BrushFinished);
        }
        self.last_drag_position = None;
        self.drag_revision = None;
    }

    fn cancel_active_drag(&mut self, outcome: &mut InputOutcome2D) {
        self.active_drag = None;
        self.drag_revision = None;
        self.session.cancel_interaction();
        self.last_drag_position = None;
        outcome.events.push(PlotEvent::DragCancelled);
    }

    fn cancel_drag(&mut self) {
        self.active_drag = None;
        self.drag_revision = None;
        self.session.cancel_interaction();
        self.last_drag_position = None;
    }
}

/// Whether a rendered layer still has to reach its egui texture.
///
/// An overlay-only redraw returns the previous base layer unchanged, so the
/// large base upload is skipped whenever the session hands back the same
/// `Arc` and reports the layer as clean.
/// A layer is already on the GPU when it is not dirty and its native buffer is
/// the very same allocation we uploaded last time.
fn layer_needs_upload(
    installed: Option<&RenderedLayer>,
    rendered: &RenderedLayer,
    layer_dirty: bool,
    has_texture: bool,
) -> bool {
    layer_dirty
        || !has_texture
        || installed.is_none_or(|installed| !installed.same_buffer_as(rendered))
}

fn same_render_target(first: ImageTarget, second: ImageTarget) -> bool {
    first.size_px == second.size_px
        && first.scale_factor.to_bits() == second.scale_factor.to_bits()
        && first.time_seconds.to_bits() == second.time_seconds.to_bits()
}

fn incremental_drag_delta(previous: Option<egui::Pos2>, current: egui::Pos2) -> egui::Vec2 {
    previous.map_or(egui::Vec2::ZERO, |previous| current - previous)
}

fn drag_starts_brush(button: PointerButton, shift: bool) -> bool {
    button == PointerButton::Secondary || (button == PointerButton::Primary && shift)
}

fn plot_sense(mode: ViewMode) -> Sense {
    match mode {
        ViewMode::Static => Sense::click(),
        ViewMode::Interactive => Sense::click_and_drag(),
    }
}

fn plot_context_menu_action(
    response: &Response,
    mode: ViewMode,
    has_image: bool,
) -> Option<PlotContextMenuAction> {
    let mut selected = None;
    response.context_menu(|ui| {
        select_context_action(
            ui,
            &mut selected,
            true,
            "Reset View",
            PlotContextMenuAction::ResetView,
        );
        select_context_action(
            ui,
            &mut selected,
            true,
            "Fit to Content",
            PlotContextMenuAction::FitToContent,
        );
        ui.separator();
        #[cfg(feature = "file-dialog")]
        select_context_action(
            ui,
            &mut selected,
            has_image,
            "Save PNG…",
            PlotContextMenuAction::SaveImage,
        );
        select_context_action(
            ui,
            &mut selected,
            has_image,
            "Copy Image",
            PlotContextMenuAction::CopyImage,
        );
        ui.separator();
        let toggle_label = match mode {
            ViewMode::Static => "Enable Interaction",
            ViewMode::Interactive => "Disable Interaction",
        };
        select_context_action(
            ui,
            &mut selected,
            true,
            toggle_label,
            PlotContextMenuAction::ToggleInteraction,
        );
    });
    selected
}

fn select_context_action(
    ui: &mut Ui,
    selected: &mut Option<PlotContextMenuAction>,
    enabled: bool,
    label: &str,
    action: PlotContextMenuAction,
) {
    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
        *selected = Some(action);
        ui.close();
    }
}

const VIEW_BOUNDS_NORMALIZED_TOLERANCE: f64 = 1e-12;

fn viewport_bounds_materially_differ(
    visible: ViewportRect,
    base: ViewportRect,
    x_scale: &AxisScale,
    y_scale: &AxisScale,
) -> bool {
    !viewport_axis_bounds_close(
        (visible.min.x, visible.max.x),
        (base.min.x, base.max.x),
        x_scale,
    ) || !viewport_axis_bounds_close(
        (visible.min.y, visible.max.y),
        (base.min.y, base.max.y),
        y_scale,
    )
}

fn viewport_axis_bounds_close(visible: (f64, f64), base: (f64, f64), scale: &AxisScale) -> bool {
    if (visible.1 - visible.0).is_sign_negative() != (base.1 - base.0).is_sign_negative() {
        return false;
    }
    let start = scale.normalized_position(visible.0, base.0, base.1);
    let end = scale.normalized_position(visible.1, base.0, base.1);
    start.is_finite()
        && end.is_finite()
        && start.abs() <= VIEW_BOUNDS_NORMALIZED_TOLERANCE
        && (end - 1.0).abs() <= VIEW_BOUNDS_NORMALIZED_TOLERANCE
}

#[derive(Default)]
struct InputOutcome2D {
    clicked: Option<HitResult>,
    hovered: Option<HitResult>,
    selection_changed: bool,
    view_changed: bool,
    events: Vec<PlotEvent>,
}

impl Default for RuvizPlot {
    fn default() -> Self {
        plot_builder(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0])).build()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    use super::*;
    use ruviz::data::Observable;

    fn plot() -> impl IntoPlotSession {
        Plot::new().line(&[0.0, 1.0, 2.0], &[0.0, 1.0, 0.0])
    }

    const BACKGROUND_RENDER_TIMEOUT: Duration = Duration::from_secs(30);

    fn scheduled_completion(
        widget: &mut RuvizPlot,
        target: ImageTarget,
        repaint: egui::Context,
    ) -> RenderCompletion2D {
        widget.presentation_target = Some(target);
        let scheduled = widget
            .scheduler
            .request(RenderRequest2D {
                session: widget.session.clone(),
                session_epoch: widget.session_epoch,
                target,
                repaint,
            })
            .unwrap();
        let id = scheduled.id();
        let request = scheduled.into_request();
        let layers = request
            .session
            .render_layers_for_display(request.target)
            .unwrap();
        RenderCompletion2D {
            id,
            session_epoch: request.session_epoch,
            target: request.target,
            result: RenderResult2D::Frame(prepare_rendered_layers(layers)),
        }
    }

    fn opaque_layer(width: u32, height: u32, red: u8) -> Arc<Image> {
        Arc::new(Image::new(
            width,
            height,
            (0..width * height).flat_map(|_| [red, 0, 0, 255]).collect(),
        ))
    }

    fn live_widget_with_blocked_worker() -> (RuvizPlot, Observable<Vec<f64>>, egui::Context) {
        let values = Observable::new(vec![0.0, 1.0, 0.0]);
        let mut widget = plot_builder(Plot::new().line_source(vec![0.0, 1.0, 2.0], values.clone()))
            .prefer_gpu(false)
            .fixed_pixels(320.0, 200.0)
            .build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (320, 200),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completed = scheduled_completion(&mut widget, target, context.clone());
        widget.handle_completion(&context, &mut Vec::new(), completed);
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_some()
        );
        // Register the widget before pointer presses: egui resolves new
        // interactions against the previous completed UI layout.
        let _ = context.run_ui(egui::RawInput::default(), |ui| {
            widget.show(ui);
        });
        (widget, values, context)
    }

    fn run_widget_input(
        widget: &mut RuvizPlot,
        context: &egui::Context,
        events: Vec<egui::Event>,
        focused: bool,
        visible: bool,
    ) -> PlotResponse {
        let mut result = None;
        let _ = context.run_ui(
            egui::RawInput {
                events,
                focused,
                ..Default::default()
            },
            |ui| {
                if !visible {
                    ui.set_clip_rect(egui::Rect::NOTHING);
                }
                result = Some(widget.show(ui));
            },
        );
        result.unwrap()
    }

    fn pointer_button(position: egui::Pos2, button: PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: position,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn builder_exposes_static_interactive_and_sizing_modes() {
        let static_plot = plot_builder(plot())
            .static_view()
            .fixed_pixels(320.0, 180.0)
            .image_fit(ImageFit::Cover)
            .build();
        assert_eq!(static_plot.mode(), ViewMode::Static);

        let interactive = plot_builder(plot()).interactive().fill().build();
        assert_eq!(interactive.mode(), ViewMode::Interactive);
    }

    #[test]
    fn runtime_layout_changes_keep_the_installed_frame_and_render_key() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let base = opaque_layer(2, 1, 90);
        widget.install_layers(
            &context,
            RenderedLayer::from_straight_image(Arc::clone(&base)),
            None,
            LayerRenderState::default(),
        );
        let texture = widget.base_texture.as_ref().unwrap().id();
        let key = RenderKey2D {
            size_px: (2, 1),
            scale_bits: 1.0_f32.to_bits(),
            time_bits: 0.0_f64.to_bits(),
            revision: widget.session.change_revision(),
        };
        widget.last_requested = Some(key);

        widget.set_size(PlotSize::FixedPixels {
            width: 80.0,
            height: 48.0,
        });
        widget.set_image_fit(ImageFit::Cover);

        assert_eq!(
            widget.size(),
            PlotSize::FixedPixels {
                width: 80.0,
                height: 48.0
            }
        );
        assert_eq!(widget.image_fit(), ImageFit::Cover);
        assert_eq!(widget.last_requested, Some(key));
        assert_eq!(widget.base_texture.as_ref().unwrap().id(), texture);
        assert!(Arc::ptr_eq(&widget.export_image().unwrap(), &base));
        assert!(widget.scheduler.is_idle());
    }

    #[test]
    fn clipped_plots_defer_the_first_render_until_visible() {
        let mut widget = plot_builder(plot())
            .static_view()
            .fixed_pixels(96.0, 64.0)
            .build();
        let context = egui::Context::default();

        let _ = context.run_ui(egui::RawInput::default(), |ui| {
            ui.set_clip_rect(egui::Rect::NOTHING);
            widget.show(ui);
        });

        assert!(widget.worker.is_none());
        assert!(widget.last_requested.is_none());
        assert!(widget.scheduler.is_idle());
        assert!(widget.export_image().is_none());

        let _ = context.run_ui(egui::RawInput::default(), |ui| {
            widget.show(ui);
        });

        assert!(widget.worker.is_some());
        if widget.base_texture.is_none() {
            let completion = widget
                .completion_rx
                .recv_timeout(BACKGROUND_RENDER_TIMEOUT)
                .unwrap();
            widget.handle_completion(&context, &mut Vec::new(), completion);
        }
        assert_eq!(widget.image_size, Some((96, 64)));

        let image = widget.export_image().unwrap();
        widget.invalidate();
        let _ = context.run_ui(egui::RawInput::default(), |ui| {
            ui.set_clip_rect(egui::Rect::NOTHING);
            widget.show(ui);
        });
        assert!(widget.scheduler.is_idle());
        assert!(Arc::ptr_eq(&widget.export_image().unwrap(), &image));
    }

    #[test]
    fn fully_clipped_live_plots_release_wakeups_and_defer_resize_until_visible() {
        let (mut widget, values, context) = live_widget_with_blocked_worker();
        let installed = widget.installed_base.clone().unwrap();
        let before = widget.session.change_revision();
        widget.set_size(PlotSize::FixedPixels {
            width: 640.0,
            height: 360.0,
        });
        run_widget_input(&mut widget, &context, vec![], true, false);

        assert_eq!(widget.session.change_revision(), before);
        assert!(widget.subscription.is_none());
        assert!(widget.subscribed_context.is_some());
        assert!(
            widget
                .installed_base
                .as_ref()
                .unwrap()
                .same_buffer_as(&installed)
        );
        for _ in 0..4 {
            let _ = context.run_ui(egui::RawInput::default(), |_| {});
        }
        assert!(!context.has_requested_repaint());
        values.set(vec![0.0, 2.0, 0.0]);
        assert!(!context.has_requested_repaint());
        widget.set_image_fit(ImageFit::Cover);
        assert!(
            context.has_requested_repaint(),
            "imperative setters must still wake the UI"
        );

        // The held worker slot keeps resumption deterministic and prevents
        // this fixture from starting an actual background render.
        run_widget_input(&mut widget, &context, vec![], true, true);
        assert!(widget.subscription.is_some());
        assert!(widget.subscribed_context.is_some());
        assert_ne!(widget.session.change_revision(), before);
        assert_eq!(widget.presentation_target.unwrap().size_px, (640, 360));
        assert!(widget.worker.is_none());
    }

    #[test]
    fn clipped_completions_keep_installed_pixels_and_retire_the_queued_slot() {
        let mut widget = plot_builder(plot())
            .prefer_gpu(false)
            .static_view()
            .fixed_pixels(96.0, 64.0)
            .build();
        let context = egui::Context::default();
        let retained = opaque_layer(2, 1, 90);
        widget.install_layers(
            &context,
            RenderedLayer::from_straight_image(Arc::clone(&retained)),
            None,
            LayerRenderState::default(),
        );
        let texture = widget.base_texture.as_ref().unwrap().id();
        let _ = context.run_ui(egui::RawInput::default(), |_| {});
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completed = scheduled_completion(&mut widget, target, context.clone());
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_none()
        );
        widget.completion_tx.send(completed).unwrap();

        let output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.set_clip_rect(egui::Rect::NOTHING);
            widget.show(ui);
        });

        assert!(
            output
                .textures_delta
                .set
                .iter()
                .all(|(id, _)| *id != texture)
        );
        assert!(Arc::ptr_eq(&widget.export_image().unwrap(), &retained));
        assert!(widget.scheduler.is_idle());
        assert!(widget.worker.is_none());
        assert!(widget.last_requested.is_none());
        assert!(!widget.discard_pending_render);
    }

    #[test]
    fn clipping_an_idle_clean_plot_keeps_its_request_key_and_installed_frame() {
        let mut widget = plot_builder(plot())
            .prefer_gpu(false)
            .static_view()
            .fixed_pixels(96.0, 64.0)
            .build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completed = scheduled_completion(&mut widget, target, context.clone());
        widget.handle_completion(&context, &mut Vec::new(), completed);
        let key = widget.last_requested;
        let installed = widget.installed_base.clone().unwrap();

        run_widget_input(&mut widget, &context, vec![], true, false);
        assert_eq!(widget.last_requested, key);
        run_widget_input(&mut widget, &context, vec![], true, true);

        assert_eq!(widget.last_requested, key);
        assert!(widget.scheduler.is_idle());
        assert!(widget.worker.is_none());
        assert!(
            widget
                .installed_base
                .as_ref()
                .unwrap()
                .same_buffer_as(&installed)
        );
    }

    #[test]
    fn a_completion_after_clipping_retires_work_before_rendering_the_latest_data() {
        let values = Observable::new(vec![0.0, 1.0, 0.0]);
        let mut widget = plot_builder(Plot::new().line_source(vec![0.0, 1.0, 2.0], values.clone()))
            .prefer_gpu(false)
            .static_view()
            .fixed_pixels(96.0, 64.0)
            .build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let pending = scheduled_completion(&mut widget, target, context.clone());
        for _ in 0..3 {
            run_widget_input(&mut widget, &context, vec![], true, false);
            assert!(!widget.scheduler.is_idle());
            assert!(widget.worker.is_none());
        }
        values.set(vec![0.0, 3.0, 0.0]);
        let (sent, received) = mpsc::channel();
        widget.worker = Some(
            RenderWorker::spawn("ruviz-egui-clipped-resume", move |requests| {
                while let Ok(work) = requests.recv() {
                    if sent.send(work).is_err() {
                        break;
                    }
                }
            })
            .unwrap(),
        );
        run_widget_input(&mut widget, &context, vec![], true, true);
        assert!(
            received.try_recv().is_err(),
            "the original slot must stay occupied"
        );
        widget.completion_tx.send(pending).unwrap();
        run_widget_input(&mut widget, &context, vec![], true, true);
        let work = received.recv_timeout(BACKGROUND_RENDER_TIMEOUT).unwrap();
        assert!(received.try_recv().is_err());
        let layers = work
            .request
            .session
            .render_layers_for_display(work.request.target)
            .unwrap();
        let latest = RenderCompletion2D {
            id: work.id,
            session_epoch: work.request.session_epoch,
            target: work.request.target,
            result: RenderResult2D::Frame(prepare_rendered_layers(layers)),
        };
        widget.handle_completion(&context, &mut Vec::new(), latest);
        assert!(
            widget
                .session
                .is_render_stamp_current(widget.displayed_stamp.unwrap())
        );
        assert!(widget.scheduler.is_idle());
    }

    #[test]
    fn valid_worker_errors_remain_visible_while_clipped() {
        let mut widget = plot_builder(plot())
            .prefer_gpu(false)
            .static_view()
            .fixed_pixels(96.0, 64.0)
            .build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let mut completed = scheduled_completion(&mut widget, target, context.clone());
        completed.result = RenderResult2D::Error(
            AdapterError::new(AdapterErrorKind::Render, "finished while clipped"),
            widget.session.change_revision(),
        );
        widget.completion_tx.send(completed).unwrap();
        let result = run_widget_input(&mut widget, &context, vec![], true, false);
        assert_eq!(
            result.error.as_ref().map(AdapterError::message),
            Some("finished while clipped")
        );
        assert_eq!(
            widget.last_error().map(AdapterError::message),
            Some("finished while clipped")
        );
        assert!(widget.scheduler.is_idle());
        assert!(widget.worker.is_none());
    }

    #[test]
    fn keep_view_restores_compatible_bounds() {
        let initial = Plot::new()
            .line(&[0.0, 10.0], &[0.0, 10.0])
            .xlim(0.0, 10.0)
            .ylim(0.0, 10.0);
        let mut widget = plot_builder(initial).build();
        let custom_view =
            ViewportRect::from_points(ViewportPoint::new(2.0, 1.0), ViewportPoint::new(8.0, 9.0));
        assert!(widget.session.restore_visible_bounds(custom_view));

        let replacement = Plot::new()
            .line(&[0.0, 20.0], &[0.0, 20.0])
            .xlim(0.0, 20.0)
            .ylim(0.0, 20.0);
        widget.set_plot_keep_view(replacement);
        widget
            .session
            .render_to_image_stamped(ImageTarget {
                size_px: (320, 200),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        let after = widget.session.view_bounds_snapshot().visible_bounds;
        assert!((after.min.x - custom_view.min.x).abs() < 1e-12);
        assert!((after.min.y - custom_view.min.y).abs() < 1e-12);
        assert!((after.max.x - custom_view.max.x).abs() < 1e-12);
        assert!((after.max.y - custom_view.max.y).abs() < 1e-12);
    }

    #[test]
    fn keep_view_uses_replacement_bounds_when_old_view_was_untouched() {
        let initial = Plot::new()
            .line(&[0.0, 10.0], &[0.0, 10.0])
            .xlim(0.0, 10.0)
            .ylim(0.0, 10.0);
        let mut widget = plot_builder(initial).build();
        let replacement = Plot::new()
            .line(&[100.0, 200.0], &[-5.0, 5.0])
            .xlim(100.0, 200.0)
            .ylim(-5.0, 5.0);

        widget.set_plot_keep_view(replacement);

        let snapshot = widget.session.view_bounds_snapshot();
        assert_eq!(snapshot.visible_bounds, snapshot.base_bounds);
        assert_eq!(
            snapshot.base_bounds,
            ViewportRect::from_points(
                ViewportPoint::new(100.0, -5.0),
                ViewportPoint::new(200.0, 5.0),
            )
        );
    }

    #[test]
    fn pointer_leave_clears_hover_even_after_stale_bookkeeping_is_retired() {
        let mut widget = plot_builder(plot()).build();
        widget.session_hover_active = true;
        widget.last_hover_position = None;
        widget.last_hover = None;

        assert!(!widget.clear_hover_if_pointer_left(true));
        assert!(widget.session_hover_active);
        assert!(widget.clear_hover_if_pointer_left(false));
        assert!(!widget.session_hover_active);
        assert!(widget.last_hover_position.is_none());
        assert!(widget.last_hover.is_none());
    }

    #[test]
    fn a_pending_overlay_keeps_hover_without_authorizing_new_hits() {
        let mut widget = plot_builder(plot()).fixed_pixels(320.0, 200.0).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (320, 200),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completion = scheduled_completion(&mut widget, target, context.clone());
        widget.handle_completion(&context, &mut Vec::new(), completion);
        let stamp = widget.displayed_stamp.unwrap();
        let point = widget
            .session
            .data_to_screen(ViewportPoint::new(1.0, 1.0))
            .unwrap()
            .unwrap();
        let position = egui::pos2(point.x as f32, point.y as f32);
        let input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(position)],
            ..Default::default()
        };
        // Hold the render slot so this test controls publication explicitly.
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_some()
        );
        let _ = context.run_ui(input.clone(), |ui| {
            widget.show(ui);
        });
        let hit = widget.session.hit_test(point);
        assert!(!matches!(hit, HitResult::None));
        widget
            .session
            .apply_input(PlotInputEvent::Hover { position_px: point });
        widget.last_hover = Some(hit.clone());
        widget.last_hover_position = Some((point.x.to_bits(), point.y.to_bits()));
        widget.session_hover_active = true;

        assert!(!widget.session.is_render_stamp_current(stamp));
        assert!(widget.displayed_base_is_current());
        let _ = context.run_ui(input, |ui| {
            let response = widget.show(ui);
            assert_eq!(response.hovered, Some(hit.clone()));
            assert!(!response.events.contains(&PlotEvent::Hovered(None)));
            assert!(response.clicked.is_none());
        });
        // An overlay may finish before its completion reaches the adapter.
        widget.session.render_layers_stamped(target).unwrap();
        assert!(widget.displayed_base_is_current());
        widget.session.apply_input(PlotInputEvent::Pan {
            delta_px: ViewportPoint::new(5.0, 0.0),
        });
        assert!(!widget.displayed_base_is_current());
        // A newly published base is also rejected after dirty flags clear.
        widget.session.render_layers_stamped(target).unwrap();
        assert!(!widget.displayed_base_is_current());
    }

    #[test]
    fn release_inside_finishes_a_brush_while_its_overlay_is_pending() {
        let mut widget = plot_builder(plot()).fixed_pixels(320.0, 200.0).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (320, 200),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completion = scheduled_completion(&mut widget, target, context.clone());
        widget.handle_completion(&context, &mut Vec::new(), completion);
        // Hold the next render so the release precedes overlay publication.
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_some()
        );
        let start = egui::pos2(45.0, 60.0);
        let end = egui::pos2(130.0, 100.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut run = |events| {
            let mut result = None;
            let _ = context.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    result = Some(widget.show(ui));
                },
            );
            result.unwrap()
        };
        run(vec![]);
        run(vec![egui::Event::PointerMoved(start), button(start, true)]);
        let drag = run(vec![egui::Event::PointerMoved(end)]);
        assert!(drag.events.contains(&PlotEvent::BrushStarted));
        let release = run(vec![button(end, false)]);
        assert!(release.selection_changed);
        assert!(release.events.contains(&PlotEvent::BrushFinished));
        assert!(!release.events.contains(&PlotEvent::DragCancelled));
    }

    #[test]
    fn static_brush_release_cancels_after_external_overlay_change() {
        let mut widget = plot_builder(plot()).fixed_pixels(320.0, 200.0).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (320, 200),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completion = scheduled_completion(&mut widget, target, context.clone());
        widget.handle_completion(&context, &mut Vec::new(), completion);
        // Hold the next render so the brush overlay stays pending.
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_some()
        );
        let start = egui::pos2(45.0, 60.0);
        let end = egui::pos2(130.0, 100.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let run = |widget: &mut RuvizPlot, events| {
            let mut result = None;
            let _ = context.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    result = Some(widget.show(ui));
                },
            );
            result.unwrap()
        };
        run(&mut widget, vec![]);
        run(
            &mut widget,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        let drag = run(&mut widget, vec![egui::Event::PointerMoved(end)]);
        assert!(drag.events.contains(&PlotEvent::BrushStarted));
        widget.session.apply_input(PlotInputEvent::ShowTooltip {
            content: "external overlay".to_owned(),
            position_px: ViewportPoint::new(20.0, 20.0),
        });
        assert!(widget.displayed_base_is_current());
        assert!(!widget.navigation_frame_is_current());
        let release = run(&mut widget, vec![button(end, false)]);
        assert!(release.events.contains(&PlotEvent::DragCancelled));
        assert!(!release.events.contains(&PlotEvent::BrushFinished));
        assert!(!release.selection_changed);
    }

    #[test]
    fn reactive_updates_allow_wheel_navigation_without_new_hover_or_point_selection() {
        let (mut widget, values, context) = live_widget_with_blocked_worker();
        let point = widget
            .session
            .data_to_screen(ViewportPoint::new(1.0, 1.0))
            .unwrap()
            .unwrap();
        let position = egui::pos2(point.x as f32, point.y as f32);
        values.set(vec![0.0, 2.0, 0.0]);
        let hover = run_widget_input(
            &mut widget,
            &context,
            vec![egui::Event::PointerMoved(position)],
            true,
            true,
        );
        assert!(hover.hovered.is_none());
        assert!(!widget.session_hover_active);
        run_widget_input(
            &mut widget,
            &context,
            vec![pointer_button(position, PointerButton::Primary, true)],
            true,
            true,
        );
        let click = run_widget_input(
            &mut widget,
            &context,
            vec![pointer_button(position, PointerButton::Primary, false)],
            true,
            true,
        );
        assert!(click.clicked.is_none());
        assert!(!click.selection_changed);

        let before = widget.session.view_bounds_snapshot().visible_bounds;
        let mut response = None;
        let _ = context.run_ui(egui::RawInput::default(), |ui| {
            ui.input_mut(|input| input.smooth_scroll_delta = egui::vec2(0.0, 40.0));
            response = Some(widget.show(ui));
            assert_eq!(
                ui.input(|input| input.smooth_scroll_delta),
                egui::Vec2::ZERO
            );
        });
        assert!(response.unwrap().view_changed);
        assert_ne!(widget.session.view_bounds_snapshot().visible_bounds, before);
        assert!(!widget.session_hover_active);
    }

    #[test]
    fn reactive_updates_allow_pan_and_focused_escape_reset() {
        let (mut widget, values, context) = live_widget_with_blocked_worker();
        let start = egui::pos2(100.0, 80.0);
        let end = egui::pos2(140.0, 100.0);
        values.set(vec![0.0, 2.0, 0.0]);
        let before = widget.session.view_bounds_snapshot().visible_bounds;
        run_widget_input(
            &mut widget,
            &context,
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, PointerButton::Primary, true),
            ],
            true,
            true,
        );
        values.set(vec![0.0, 3.0, 0.0]);
        let drag = run_widget_input(
            &mut widget,
            &context,
            vec![egui::Event::PointerMoved(end)],
            true,
            true,
        );
        assert!(drag.view_changed);
        assert_ne!(widget.session.view_bounds_snapshot().visible_bounds, before);

        // Render the changed view, then keep advancing only source data.
        widget.cancel_drag();
        widget.scheduler.reset();
        let target = widget.presentation_target.unwrap();
        let completed = scheduled_completion(&mut widget, target, context.clone());
        widget.handle_completion(&context, &mut Vec::new(), completed);
        values.set(vec![0.0, 4.0, 0.0]);
        context.memory_mut(|memory| memory.request_focus(widget.id));
        let reset = run_widget_input(
            &mut widget,
            &context,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            true,
            true,
        );
        assert!(reset.events.contains(&PlotEvent::Reset));
        let bounds = widget.session.view_bounds_snapshot();
        assert_eq!(bounds.visible_bounds, bounds.base_bounds);
    }

    #[test]
    fn a_live_brush_moves_and_finishes_while_newer_data_is_pending() {
        let (mut widget, values, context) = live_widget_with_blocked_worker();
        let start = egui::pos2(80.0, 70.0);
        let middle = egui::pos2(140.0, 100.0);
        let end = egui::pos2(200.0, 130.0);
        values.set(vec![0.0, 2.0, 0.0]);
        run_widget_input(
            &mut widget,
            &context,
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, PointerButton::Secondary, true),
            ],
            true,
            true,
        );
        let drag = run_widget_input(
            &mut widget,
            &context,
            vec![egui::Event::PointerMoved(middle)],
            true,
            true,
        );
        assert!(drag.events.contains(&PlotEvent::BrushStarted));
        values.set(vec![0.0, 3.0, 0.0]);
        run_widget_input(
            &mut widget,
            &context,
            vec![egui::Event::PointerMoved(end)],
            true,
            true,
        );
        assert_eq!(widget.last_drag_position, Some(end));
        values.set(vec![0.0, 4.0, 0.0]);
        let release = run_widget_input(
            &mut widget,
            &context,
            vec![pointer_button(end, PointerButton::Secondary, false)],
            true,
            true,
        );
        assert!(release.selection_changed);
        assert!(release.events.contains(&PlotEvent::BrushFinished));
        assert!(!release.events.contains(&PlotEvent::DragCancelled));
        assert!(widget.drag_revision.is_none());
    }

    #[test]
    fn live_brush_navigation_rejects_external_mutations_focus_loss_and_clipping() {
        for invalidation in 0..5 {
            let (mut widget, values, context) = live_widget_with_blocked_worker();
            let start = egui::pos2(80.0, 70.0);
            let end = egui::pos2(140.0, 100.0);
            values.set(vec![0.0, 2.0, 0.0]);
            run_widget_input(
                &mut widget,
                &context,
                vec![
                    egui::Event::PointerMoved(start),
                    pointer_button(start, PointerButton::Secondary, true),
                ],
                true,
                true,
            );
            let drag = run_widget_input(
                &mut widget,
                &context,
                vec![egui::Event::PointerMoved(end)],
                true,
                true,
            );
            assert!(drag.events.contains(&PlotEvent::BrushStarted));
            match invalidation {
                0 => widget.session.apply_input(PlotInputEvent::ShowTooltip {
                    content: "external overlay".to_owned(),
                    position_px: ViewportPoint::new(20.0, 20.0),
                }),
                1 => widget.set_time_seconds(1.0),
                2 => widget.session.invalidate(),
                _ => {}
            }
            if invalidation < 3 {
                assert!(!widget.navigation_frame_is_current());
            }
            let release = run_widget_input(
                &mut widget,
                &context,
                vec![pointer_button(end, PointerButton::Secondary, false)],
                invalidation != 3,
                invalidation != 4,
            );
            assert!(release.events.contains(&PlotEvent::DragCancelled));
            assert!(!release.events.contains(&PlotEvent::BrushFinished));
            assert!(!release.selection_changed);
        }
    }

    #[test]
    fn pending_frames_claim_wheel_without_changing_the_view() {
        let mut widget = plot_builder(plot()).fixed_pixels(96.0, 64.0).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        widget.image_size = Some(target.size_px);
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_some()
        );
        let input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(egui::pos2(48.0, 32.0))],
            ..Default::default()
        };
        let _ = context.run_ui(input.clone(), |ui| {
            widget.show(ui);
        });
        let before = widget.session.view_bounds_snapshot();

        let _ = context.run_ui(input.clone(), |ui| {
            ui.input_mut(|input| input.smooth_scroll_delta = egui::vec2(0.0, 9.0));
            let response = widget.show(ui);
            assert!(response.response.hovered());
            assert_eq!(
                ui.input(|input| input.smooth_scroll_delta),
                egui::Vec2::ZERO
            );
            assert!(!response.view_changed);
            assert!(response.clicked.is_none());
        });
        assert_eq!(widget.session.view_bounds_snapshot(), before);

        widget.set_mode(ViewMode::Static);
        let _ = context.run_ui(input, |ui| {
            ui.input_mut(|input| input.smooth_scroll_delta = egui::vec2(0.0, 9.0));
            widget.show(ui);
            assert_eq!(ui.input(|input| input.smooth_scroll_delta.y), 9.0);
        });
    }

    #[test]
    fn switching_to_static_clears_drag_hover_and_requests_a_cleanup_frame() {
        let mut widget = plot_builder(plot()).build();
        widget.active_drag = Some(Drag2D::Brush(PointerButton::Primary));
        widget.last_drag_position = Some(egui::pos2(10.0, 20.0));
        widget.session_hover_active = true;
        widget.last_hover_position = Some((10, 20));
        widget.last_requested = Some(RenderKey2D {
            size_px: (80, 48),
            scale_bits: 1.0_f32.to_bits(),
            time_bits: 0.0_f64.to_bits(),
            revision: widget.session.change_revision(),
        });

        widget.set_mode(ViewMode::Static);

        assert_eq!(widget.mode(), ViewMode::Static);
        assert!(widget.active_drag.is_none());
        assert!(widget.last_drag_position.is_none());
        assert!(!widget.session_hover_active);
        assert!(widget.last_hover_position.is_none());
        assert!(widget.last_requested.is_none());
    }

    #[test]
    fn observable_change_wakes_schedules_and_installs_a_reactive_frame() {
        let y = Observable::new(vec![0.0, 1.0, 4.0]);
        let reactive_plot = Plot::new().line_source(vec![0.0, 1.0, 2.0], y.clone());
        let mut widget = plot_builder(reactive_plot).build();
        let context = egui::Context::default();
        let wake_count = Arc::new(AtomicUsize::new(0));
        context.set_request_repaint_callback({
            let wake_count = Arc::clone(&wake_count);
            move |_| {
                wake_count.fetch_add(1, Ordering::SeqCst);
            }
        });
        widget.ensure_subscription(&context);
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let initial_key = RenderKey2D {
            size_px: target.size_px,
            scale_bits: target.scale_factor.to_bits(),
            time_bits: target.time_seconds.to_bits(),
            revision: widget.session.change_revision(),
        };
        assert!(widget.request_render_if_needed(initial_key, target, context.clone()));
        let initial_completion = widget
            .completion_rx
            .recv_timeout(BACKGROUND_RENDER_TIMEOUT)
            .expect("initial reactive frame should complete");
        widget.handle_completion(&context, &mut Vec::new(), initial_completion);
        let initial_stamp = widget.displayed_stamp.unwrap();
        let first_count = widget.displayed_frame_info().unwrap().stats.frame_count;
        assert!(widget.base_texture.is_some());

        for _ in 0..4 {
            let _ = context.run_ui(egui::RawInput::default(), |_| {});
            if !context.has_requested_repaint() {
                break;
            }
        }
        assert!(!context.has_requested_repaint());
        let wakes_before_update = wake_count.load(Ordering::SeqCst);
        let revision_before_update = widget.session.change_revision();

        y.set(vec![0.0, 1.0, 9.0]);

        let updated_revision = widget.session.change_revision();
        assert_ne!(updated_revision, revision_before_update);
        assert!(context.has_requested_repaint());
        assert!(wake_count.load(Ordering::SeqCst) > wakes_before_update);
        let updated_key = RenderKey2D {
            revision: updated_revision,
            ..initial_key
        };
        assert!(widget.request_render_if_needed(updated_key, target, context.clone()));
        let updated_completion = widget
            .completion_rx
            .recv_timeout(BACKGROUND_RENDER_TIMEOUT)
            .expect("updated reactive frame should complete");
        assert_eq!(
            widget.displayed_frame_info().unwrap().stats.frame_count,
            first_count
        );
        widget.handle_completion(&context, &mut Vec::new(), updated_completion);
        assert!(widget.displayed_frame_info().unwrap().stats.frame_count > first_count);

        let updated_stamp = widget.displayed_stamp.unwrap();
        assert_ne!(updated_stamp, initial_stamp);
        assert!(widget.session.is_render_stamp_current(updated_stamp));
        assert_eq!(widget.image_size, Some(target.size_px));
        assert!(widget.base_texture.is_some());
    }

    #[test]
    fn a_pending_data_snapshot_is_presented_before_catching_up_to_newer_sources() {
        let values = Observable::new(vec![0.0, 1.0, 4.0]);
        let mut widget = plot_builder(Plot::new().line_source(vec![0.0, 1.0, 2.0], values.clone()))
            .static_view()
            .build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        // Hold the completed image before UI delivery while its producer
        // publishes more data and the adapter coalesces a catch-up request.
        let pending = scheduled_completion(&mut widget, target, context.clone());
        let pending_stamp = match &pending.result {
            RenderResult2D::Frame(frame) => frame.stamp,
            _ => unreachable!(),
        };
        values.set(vec![0.0, 2.0, 9.0]);
        assert!(!widget.session.is_render_stamp_current(pending_stamp));
        assert!(widget.session.can_present_render_stamp(pending_stamp));
        let newer_key = RenderKey2D {
            size_px: target.size_px,
            scale_bits: target.scale_factor.to_bits(),
            time_bits: target.time_seconds.to_bits(),
            revision: widget.session.change_revision(),
        };
        assert!(widget.request_render_if_needed(newer_key, target, context.clone()));
        values.set(vec![0.0, 3.0, 16.0]);

        widget.handle_completion(&context, &mut Vec::new(), pending);
        assert_eq!(widget.displayed_stamp, Some(pending_stamp));
        assert!(widget.base_texture.is_some());
        let pending_count = widget.displayed_frame_info().unwrap().stats.frame_count;

        // The producer stops. The queued render must install the final source
        // state and leave no duplicate render running or requested.
        let latest = widget
            .completion_rx
            .recv_timeout(BACKGROUND_RENDER_TIMEOUT)
            .expect("the queued render must catch up after the producer stops");
        widget.handle_completion(&context, &mut Vec::new(), latest);
        let final_stamp = widget.displayed_stamp.unwrap();
        assert_ne!(final_stamp, pending_stamp);
        assert!(widget.session.is_render_stamp_current(final_stamp));
        assert!(widget.displayed_frame_info().unwrap().stats.frame_count > pending_count);
        assert!(widget.scheduler.is_idle());
        let final_key = RenderKey2D {
            revision: widget.session.change_revision(),
            ..newer_key
        };
        assert!(!widget.request_render_if_needed(final_key, target, context));
    }

    #[test]
    fn newer_reactive_requests_do_not_hide_a_real_worker_error() {
        let values = Observable::new(vec![0.0, 1.0, 4.0]);
        let mut widget =
            plot_builder(Plot::new().line_source(vec![0.0, 1.0, 2.0], values.clone())).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let mut completed = scheduled_completion(&mut widget, target, context.clone());
        completed.result = RenderResult2D::Error(
            AdapterError::new(AdapterErrorKind::Render, "worker failed on live data"),
            widget.session.change_revision(),
        );
        values.set(vec![0.0, 2.0, 9.0]);
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_none()
        );
        let mut events = Vec::new();

        widget.handle_completion(&context, &mut events, completed);

        assert_eq!(
            widget.last_error().map(AdapterError::message),
            Some("worker failed on live data")
        );
        assert!(matches!(events.as_slice(), [PlotEvent::Error(_)]));
    }

    #[test]
    fn obsolete_worker_errors_and_superseded_results_stay_silent() {
        for invalidation in 0..6 {
            let mut widget = plot_builder(plot()).build();
            let context = egui::Context::default();
            let target = ImageTarget {
                size_px: (96, 64),
                scale_factor: 1.0,
                time_seconds: 0.0,
            };
            let mut completed = scheduled_completion(&mut widget, target, context.clone());
            completed.result = RenderResult2D::Error(
                AdapterError::new(AdapterErrorKind::Render, "obsolete worker error"),
                widget.session.change_revision(),
            );
            match invalidation {
                0 => {
                    widget.presentation_target = Some(ImageTarget {
                        size_px: (120, 80),
                        ..target
                    })
                }
                1 => widget.set_plot(plot()),
                2 => widget
                    .session
                    .apply_input(PlotInputEvent::SetTime { time_seconds: 1.0 }),
                3 => widget.session.apply_input(PlotInputEvent::ShowTooltip {
                    content: "new overlay".to_owned(),
                    position_px: ViewportPoint::new(20.0, 20.0),
                }),
                4 => widget.session.invalidate(),
                5 => completed.result = RenderResult2D::Superseded,
                _ => unreachable!(),
            }
            let mut events = Vec::new();

            widget.handle_completion(&context, &mut events, completed);

            assert!(widget.last_error().is_none());
            assert!(events.is_empty());
        }
    }

    #[test]
    fn an_already_current_snapshot_retires_a_redundant_queued_request() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completed = scheduled_completion(&mut widget, target, context.clone());
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target,
                    repaint: context.clone(),
                })
                .is_none()
        );

        widget.handle_completion(&context, &mut Vec::new(), completed);

        assert!(widget.displayed_stamp.is_some());
        assert!(widget.scheduler.is_idle());
        assert!(
            widget.worker.is_none(),
            "the duplicate must not start a worker"
        );
    }

    #[test]
    fn completions_for_obsolete_size_scale_or_time_are_not_installed() {
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        for replacement in [
            ImageTarget {
                size_px: (120, 80),
                ..target
            },
            ImageTarget {
                scale_factor: 1.25,
                ..target
            },
            ImageTarget {
                time_seconds: 1.0,
                ..target
            },
        ] {
            let mut widget = plot_builder(plot()).build();
            let context = egui::Context::default();
            let completed = scheduled_completion(&mut widget, target, context.clone());
            widget.presentation_target = Some(replacement);

            widget.handle_completion(&context, &mut Vec::new(), completed);

            assert!(widget.displayed_stamp.is_none());
            assert!(widget.displayed_frame_info().is_none());
            assert!(widget.base_texture.is_none());
            assert!(widget.scheduler.is_idle());
        }
    }

    #[test]
    fn replacement_rejects_an_old_session_even_if_its_epoch_is_reused() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let mut completed = scheduled_completion(&mut widget, target, context.clone());
        widget.set_plot(plot());
        widget.presentation_target = Some(target);
        completed.session_epoch = widget.session_epoch;

        widget.handle_completion(&context, &mut Vec::new(), completed);

        assert!(widget.displayed_stamp.is_none());
        assert!(widget.displayed_frame_info().is_none());
        assert!(widget.base_texture.is_none());
    }

    #[test]
    fn a_nonreactive_mutation_invalidates_a_pending_data_snapshot() {
        let values = Observable::new(vec![0.0, 1.0, 4.0]);
        let mut widget =
            plot_builder(Plot::new().line_source(vec![0.0, 1.0, 2.0], values.clone())).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let completed = scheduled_completion(&mut widget, target, context.clone());
        values.set(vec![0.0, 2.0, 9.0]);
        widget
            .session
            .apply_input(PlotInputEvent::SetTime { time_seconds: 1.0 });

        widget.handle_completion(&context, &mut Vec::new(), completed);

        assert!(widget.displayed_stamp.is_none());
        assert!(widget.base_texture.is_none());
    }

    #[test]
    fn multiple_widgets_keep_completion_and_input_routing_independent() {
        let mut first =
            plot_builder(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]).title("first")).build();
        let mut second =
            plot_builder(Plot::new().line(&[0.0, 1.0], &[1.0, 0.0]).title("second")).build();
        let context = egui::Context::default();
        let first_target = ImageTarget {
            size_px: (80, 48),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let second_target = ImageTarget {
            size_px: (120, 72),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let first_completion = scheduled_completion(&mut first, first_target, context.clone());
        let second_completion = scheduled_completion(&mut second, second_target, context.clone());

        let foreign_completion = RenderCompletion2D {
            id: first_completion.id.clone(),
            session_epoch: first_completion.session_epoch,
            target: first_completion.target,
            result: match &first_completion.result {
                RenderResult2D::Frame(frame) => RenderResult2D::Frame(Rendered2D {
                    base: frame.base.clone(),
                    overlay: frame.overlay.clone(),
                    layer_state: frame.layer_state,
                    stamp: frame.stamp,
                    stats: frame.stats.clone(),
                    base_generation: frame.base_generation,
                    base_pixels: None,
                    overlay_pixels: None,
                }),
                RenderResult2D::Superseded | RenderResult2D::Error(..) => unreachable!(),
            },
        };
        second.handle_completion(&context, &mut Vec::new(), foreign_completion);
        assert!(second.displayed_stamp.is_none());
        assert!(!second.scheduler.is_idle());

        first.handle_completion(&context, &mut Vec::new(), first_completion);
        assert_eq!(first.image_size, Some(first_target.size_px));
        assert!(first.base_texture.is_some());
        assert!(second.base_texture.is_none());

        second.handle_completion(&context, &mut Vec::new(), second_completion);
        assert_eq!(second.image_size, Some(second_target.size_px));
        assert!(second.base_texture.is_some());
        assert_ne!(
            first.base_texture.as_ref().map(TextureHandle::id),
            second.base_texture.as_ref().map(TextureHandle::id)
        );

        first.session_hover_active = true;
        second.session_hover_active = true;
        assert!(first.clear_hover_if_pointer_left(false));
        assert!(!first.session_hover_active);
        assert!(second.session_hover_active);

        first.active_drag = Some(Drag2D::Pan);
        second.active_drag = Some(Drag2D::Brush(PointerButton::Primary));
        let mut first_events = InputOutcome2D::default();
        first.cancel_active_drag(&mut first_events);
        assert!(first.active_drag.is_none());
        assert_eq!(
            second.active_drag,
            Some(Drag2D::Brush(PointerButton::Primary))
        );
        assert_eq!(first_events.events, vec![PlotEvent::DragCancelled]);
    }

    #[test]
    fn replacement_does_not_discard_last_good_texture_state_eagerly() {
        let mut widget = plot_builder(plot()).build();
        widget.image_size = Some((640, 360));
        widget.session_epoch = u64::MAX;
        widget.set_plot(plot());
        assert_eq!(widget.image_size, Some((640, 360)));
        assert!(widget.last_requested.is_none());
        assert_eq!(widget.session_epoch, 0);
    }

    #[test]
    fn replacement_keeps_an_existing_render_in_flight_and_coalesces_new_work() {
        let mut widget = plot_builder(plot()).build();
        let repaint = egui::Context::default();
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target: ImageTarget::default(),
                    repaint: repaint.clone(),
                })
                .is_some()
        );

        widget.set_plot(plot());

        assert!(!widget.scheduler.is_idle());
        assert!(
            widget
                .scheduler
                .request(RenderRequest2D {
                    session: widget.session.clone(),
                    session_epoch: widget.session_epoch,
                    target: ImageTarget::default(),
                    repaint,
                })
                .is_none()
        );
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn gpu_feature_defaults_to_readback_preference_and_remains_configurable() {
        let mut widget = plot_builder(plot()).build();
        assert!(widget.session.prefer_gpu());
        widget.set_prefer_gpu(false);
        assert!(!widget.session.prefer_gpu());
    }

    #[test]
    fn render_keys_distinguish_fractional_scale_and_reactive_revision() {
        let widget = plot_builder(plot()).build();
        let first = RenderKey2D {
            size_px: (400, 300),
            scale_bits: 1.25_f32.to_bits(),
            time_bits: 0.0_f64.to_bits(),
            revision: widget.session.change_revision(),
        };
        let second = RenderKey2D {
            scale_bits: 1.5_f32.to_bits(),
            ..first
        };
        assert_ne!(first, second);
    }

    #[test]
    fn retry_render_clears_error_and_request_sentinel() {
        let mut widget = plot_builder(plot()).build();
        widget.last_requested = Some(RenderKey2D {
            size_px: (640, 360),
            scale_bits: 1.0_f32.to_bits(),
            time_bits: 0.0_f64.to_bits(),
            revision: widget.session.change_revision(),
        });
        widget.last_error = Some(AdapterError::new(AdapterErrorKind::Render, "failed"));
        widget.retry_render();
        assert!(widget.last_requested.is_none());
        assert!(widget.last_error.is_none());
    }

    #[test]
    fn pan_uses_only_the_delta_since_the_previous_frame() {
        let first = incremental_drag_delta(Some(egui::pos2(10.0, 20.0)), egui::pos2(13.0, 24.0));
        let second = incremental_drag_delta(Some(egui::pos2(13.0, 24.0)), egui::pos2(15.0, 25.0));
        assert_eq!(first, egui::vec2(3.0, 4.0));
        assert_eq!(second, egui::vec2(2.0, 1.0));
    }

    #[test]
    fn cancelled_brush_does_not_emit_selection_or_finish() {
        let mut widget = plot_builder(plot()).build();
        widget.active_drag = Some(Drag2D::Brush(PointerButton::Primary));
        let mut outcome = InputOutcome2D::default();
        widget.cancel_active_drag(&mut outcome);
        assert_eq!(outcome.events, vec![PlotEvent::DragCancelled]);
        assert!(!outcome.selection_changed);
    }

    #[test]
    fn secondary_drag_starts_moves_and_finishes_a_brush() {
        let mut widget = plot_builder(plot()).build();
        let content = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let image_size = (400, 200);
        let mut outcome = InputOutcome2D::default();

        widget.start_drag(
            PointerButton::Secondary,
            true,
            egui::pos2(60.0, 45.0),
            content,
            image_size,
            &mut outcome,
        );

        assert_eq!(
            widget.active_drag,
            Some(Drag2D::Brush(PointerButton::Secondary))
        );
        assert_eq!(outcome.events, vec![PlotEvent::BrushStarted]);

        widget.move_drag(egui::pos2(160.0, 95.0), content, image_size, &mut outcome);
        assert_eq!(widget.last_drag_position, Some(egui::pos2(160.0, 95.0)));

        widget.finish_drag(
            Some(egui::pos2(160.0, 95.0)),
            content,
            image_size,
            &mut outcome,
        );
        assert!(widget.active_drag.is_none());
        assert!(widget.last_drag_position.is_none());
        assert!(outcome.selection_changed);
        assert_eq!(
            outcome.events,
            vec![
                PlotEvent::BrushStarted,
                PlotEvent::SelectionChanged,
                PlotEvent::BrushFinished,
            ]
        );
    }

    #[test]
    fn cancelled_secondary_brush_does_not_finish_or_select() {
        let mut widget = plot_builder(plot()).build();
        let content = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let mut outcome = InputOutcome2D::default();
        widget.start_drag(
            PointerButton::Secondary,
            true,
            egui::pos2(60.0, 45.0),
            content,
            (400, 200),
            &mut outcome,
        );
        widget.move_drag(egui::pos2(160.0, 95.0), content, (400, 200), &mut outcome);

        widget.cancel_active_drag(&mut outcome);

        assert!(widget.active_drag.is_none());
        assert!(widget.last_drag_position.is_none());
        assert!(!outcome.selection_changed);
        assert_eq!(
            outcome.events,
            vec![PlotEvent::BrushStarted, PlotEvent::DragCancelled]
        );
    }

    #[test]
    fn shift_primary_brush_and_plain_primary_pan_are_unchanged() {
        assert!(drag_starts_brush(PointerButton::Secondary, false));
        assert!(drag_starts_brush(PointerButton::Primary, true));
        assert!(!drag_starts_brush(PointerButton::Primary, false));

        let content = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let image_size = (400, 200);

        let mut brush = plot_builder(plot()).build();
        let mut brush_outcome = InputOutcome2D::default();
        brush.start_drag(
            PointerButton::Primary,
            true,
            egui::pos2(60.0, 45.0),
            content,
            image_size,
            &mut brush_outcome,
        );
        assert_eq!(
            brush.active_drag,
            Some(Drag2D::Brush(PointerButton::Primary))
        );
        assert_eq!(brush_outcome.events, vec![PlotEvent::BrushStarted]);

        let mut pan = plot_builder(plot()).build();
        let mut pan_outcome = InputOutcome2D::default();
        pan.start_drag(
            PointerButton::Primary,
            false,
            egui::pos2(60.0, 45.0),
            content,
            image_size,
            &mut pan_outcome,
        );
        assert_eq!(pan.active_drag, Some(Drag2D::Pan));
        assert!(pan_outcome.events.is_empty());
    }

    #[test]
    fn static_mode_still_senses_context_clicks_without_dragging() {
        let sense = plot_sense(ViewMode::Static);
        assert!(sense.senses_click());
        assert!(!sense.senses_drag());
        assert!(plot_sense(ViewMode::Interactive).senses_drag());
    }

    #[test]
    fn context_actions_toggle_static_mode_and_keep_fit_distinct() {
        let mut widget = plot_builder(plot()).static_view().build();
        let context = egui::Context::default();
        let mut view_changed = false;
        let mut events = Vec::new();

        widget.apply_context_menu_action(
            PlotContextMenuAction::ToggleInteraction,
            &context,
            &mut view_changed,
            &mut events,
        );
        assert_eq!(widget.mode(), ViewMode::Interactive);
        assert_eq!(
            events,
            vec![PlotEvent::ContextMenuAction(
                PlotContextMenuAction::ToggleInteraction
            )]
        );

        events.clear();
        widget.apply_context_menu_action(
            PlotContextMenuAction::FitToContent,
            &context,
            &mut view_changed,
            &mut events,
        );
        assert!(view_changed);
        assert_eq!(
            events,
            vec![
                PlotEvent::ViewChanged,
                PlotEvent::ContextMenuAction(PlotContextMenuAction::FitToContent),
            ]
        );
    }

    #[test]
    fn installed_frame_is_retained_for_menu_export_without_a_render() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let base = Arc::new(Image::new(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 128]));

        widget.install_layers(
            &context,
            RenderedLayer::from_straight_image(Arc::clone(&base)),
            None,
            LayerRenderState {
                base_dirty: true,
                ..LayerRenderState::default()
            },
        );

        let installed = widget.installed_base.as_ref().unwrap();
        assert_eq!((installed.width(), installed.height()), (2, 1));
        assert!(
            Arc::ptr_eq(installed.image(), &base),
            "the rendered Arc is retained instead of a second copy"
        );
        let exported = widget.export_image().unwrap();
        assert!(
            Arc::ptr_eq(&exported, &base),
            "an overlay-free frame exports without composing"
        );
        assert!(widget.scheduler.is_idle());
    }

    #[test]
    fn deferred_export_captures_layers_without_materializing_them_until_save() {
        let mut widget = plot_builder(plot()).build();
        let layer = RenderedLayer::from_premultiplied_pixels(1, 1, vec![64, 32, 16, 128]);
        widget.installed_base = Some(layer.clone());
        let capture = widget.export_job().unwrap();
        widget.installed_base = None;
        assert!(!layer.has_straight_view());
        assert_eq!(capture().pixels, [128, 64, 32, 128]);
    }

    #[test]
    fn export_composes_the_overlay_over_the_base_on_demand() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let base = Arc::new(Image::new(2, 1, vec![255, 0, 0, 255, 10, 20, 30, 255]));
        let overlay = Arc::new(Image::new(2, 1, vec![0, 0, 255, 0, 0, 0, 255, 128]));

        widget.install_layers(
            &context,
            RenderedLayer::from_straight_image(Arc::clone(&base)),
            Some(RenderedLayer::from_straight_image(Arc::clone(&overlay))),
            LayerRenderState {
                base_dirty: true,
                overlay_dirty: true,
                used_incremental_data: false,
            },
        );

        let exported = widget.export_image().unwrap();
        assert_eq!(exported.pixels[..4], base.pixels[..4]);
        assert_eq!(
            exported.pixels[4..],
            ruviz::core::source_over_straight_rgba([10, 20, 30, 255], [0, 0, 255, 128])
        );
        assert!(
            Arc::ptr_eq(widget.installed_base.as_ref().unwrap().image(), &base),
            "export must not disturb the retained layers"
        );
    }

    #[test]
    fn overlay_texture_is_released_when_no_overlay_is_active() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let base = opaque_layer(2, 1, 255);
        let overlay = Arc::new(Image::new(2, 1, vec![0, 0, 255, 0, 0, 0, 255, 128]));

        widget.install_layers(
            &context,
            RenderedLayer::from_straight_image(Arc::clone(&base)),
            Some(RenderedLayer::from_straight_image(overlay)),
            LayerRenderState {
                base_dirty: true,
                overlay_dirty: true,
                used_incremental_data: false,
            },
        );
        let base_texture = widget.base_texture.as_ref().map(TextureHandle::id);
        assert!(widget.overlay_texture.is_some());

        widget.install_layers(
            &context,
            RenderedLayer::from_straight_image(Arc::clone(&base)),
            None,
            LayerRenderState::default(),
        );

        assert!(widget.overlay_texture.is_none());
        assert!(widget.installed_overlay.is_none());
        assert_eq!(
            widget.base_texture.as_ref().map(TextureHandle::id),
            base_texture,
            "an overlay-only change must keep the base texture"
        );
    }

    #[test]
    fn an_overlay_only_redraw_does_not_re_upload_the_base_layer() {
        let session = plot().into_plot_session();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let first = session.render_layers_stamped(target).unwrap();
        session.apply_input(PlotInputEvent::Hover {
            position_px: ViewportPoint::new(48.0, 32.0),
        });

        let second = session.render_layers_stamped(target).unwrap();

        assert!(
            first.base.same_buffer_as(&second.base),
            "the base layer must survive an overlay-only redraw"
        );
        assert!(!second.layer_state.base_dirty);
        // Neither layer got demultiplied: the whole point of the native path.
        assert!(!second.base.has_straight_view());
        assert!(!layer_needs_upload(
            Some(&first.base),
            &second.base,
            second.layer_state.base_dirty,
            true,
        ));
        assert!(layer_needs_upload(
            Some(&first.base),
            &second.base,
            second.layer_state.base_dirty,
            false,
        ));
        assert!(layer_needs_upload(None, &second.base, false, true));
    }

    #[test]
    fn worker_pixel_preparation_skips_a_clean_overlay_base() {
        let session = plot().into_plot_session();
        let target = ImageTarget {
            size_px: (320, 200),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let first = prepare_rendered_layers(session.render_layers_for_display(target).unwrap());
        assert!(first.base_pixels.is_some());
        let position_px = session
            .data_to_screen(ViewportPoint::new(1.0, 1.0))
            .unwrap()
            .expect("the plotted vertex should be visible");
        assert!(!matches!(session.hit_test(position_px), HitResult::None));
        session.apply_input(PlotInputEvent::Hover { position_px });
        let second = prepare_rendered_layers(session.render_layers_for_display(target).unwrap());

        assert!(first.base.same_buffer_as(&second.base));
        assert!(second.base_pixels.is_none());
        assert!(second.overlay.is_some());
        assert!(second.overlay_pixels.is_some());
        assert!(!second.base.has_straight_view());
    }

    #[test]
    fn overlay_uploads_a_patch_only_against_the_installed_frame() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (640, 360),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let render = |widget: &mut RuvizPlot, x| {
            widget.session.apply_input(PlotInputEvent::ShowTooltip {
                content: "tip".to_owned(),
                position_px: ViewportPoint::new(x, 80.0),
            });
            scheduled_completion(widget, target, context.clone())
        };
        let first = render(&mut widget, 100.0);
        widget.handle_completion(&context, &mut Vec::new(), first);
        let texture = widget.overlay_texture.as_ref().unwrap().id();
        let _ = context.run_ui(egui::RawInput::default(), |_| {});
        let moved = render(&mut widget, 105.0);
        widget.handle_completion(&context, &mut Vec::new(), moved);
        let output = context.run_ui(egui::RawInput::default(), |_| {});
        let (_, update) = output
            .textures_delta
            .set
            .iter()
            .find(|(id, _)| *id == texture)
            .unwrap();
        assert!(update.pos.is_some());
        assert!(update.image.width() < 640 && update.image.height() < 360);

        let skipped = render(&mut widget, 400.0);
        let _ = widget.scheduler.complete(skipped.id);
        let later = render(&mut widget, 410.0);
        assert!(matches!(&later.result, RenderResult2D::Frame(frame)
            if matches!(frame.overlay_pixels, Some(OverlayPixels::Patch { .. }))));
        widget.handle_completion(&context, &mut Vec::new(), later);
        let output = context.run_ui(egui::RawInput::default(), |_| {});
        let (_, update) = output
            .textures_delta
            .set
            .iter()
            .find(|(id, _)| *id == texture)
            .unwrap();
        assert!(update.pos.is_none());
        assert_eq!(update.image.size(), [640, 360]);
    }

    #[test]
    fn a_clean_frame_uploads_its_base_when_the_dirty_completion_was_skipped() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (96, 64),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        let skipped = scheduled_completion(&mut widget, target, context.clone());
        let _ = widget.scheduler.complete(skipped.id);
        let clean = scheduled_completion(&mut widget, target, context.clone());
        let native_base = match &clean.result {
            RenderResult2D::Frame(frame) => {
                assert!(!frame.layer_state.base_dirty);
                assert!(frame.base_pixels.is_none());
                frame.base.clone()
            }
            _ => unreachable!(),
        };

        widget.handle_completion(&context, &mut Vec::new(), clean);

        assert!(widget.base_texture.is_some());
        assert!(
            widget
                .installed_base
                .as_ref()
                .unwrap()
                .same_buffer_as(&native_base)
        );
        assert!(!native_base.has_straight_view());
    }

    #[test]
    fn the_render_worker_is_started_once_and_reused_across_frames() {
        let mut widget = plot_builder(plot()).build();
        let context = egui::Context::default();
        let target = ImageTarget {
            size_px: (64, 48),
            scale_factor: 1.0,
            time_seconds: 0.0,
        };
        assert!(widget.worker.is_none());

        for _ in 0..3 {
            widget.last_requested = None;
            let key = RenderKey2D {
                size_px: target.size_px,
                scale_bits: target.scale_factor.to_bits(),
                time_bits: target.time_seconds.to_bits(),
                revision: widget.session.change_revision(),
            };
            assert!(widget.request_render_if_needed(key, target, context.clone()));
            let completion = widget
                .completion_rx
                .recv_timeout(BACKGROUND_RENDER_TIMEOUT)
                .expect("the persistent worker should deliver every frame");
            widget.handle_completion(&context, &mut Vec::new(), completion);
        }

        assert!(widget.worker.is_some());
        assert!(widget.base_texture.is_some());
        assert_eq!(widget.image_size, Some(target.size_px));
    }

    #[test]
    fn asynchronous_save_failures_are_reported_on_the_ui_thread() {
        let mut widget = plot_builder(plot()).build();
        widget
            .save_completion_tx
            .send(Err(AdapterError::new(
                AdapterErrorKind::Interaction,
                "save failed",
            )))
            .unwrap();
        let mut events = Vec::new();

        widget.drain_save_completions(&mut events);

        assert_eq!(
            widget.last_error().map(AdapterError::message),
            Some("save failed")
        );
        assert!(matches!(events.as_slice(), [PlotEvent::Error(_)]));
    }
}
