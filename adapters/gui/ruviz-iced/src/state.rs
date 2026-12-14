#[cfg(feature = "clipboard")]
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
#[cfg(feature = "3d")]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use futures::StreamExt;
use futures::stream::BoxStream;
use iced::{Subscription, Task};
use ruviz::axes::AxisScale;
use ruviz::core::{
    DisplayedFrameInfo, ImageFit, ImageTarget, InteractiveChangeRevision,
    InteractiveChangeSubscription, InteractivePlotSession, IntoPlotSession, LatestRequestScheduler,
    PlotContextMenuAction, PlotInputEvent, PlottingError, ScheduledRequest, ScheduledRequestId,
    ViewportPoint, ViewportRect, physical_backing_size, sanitize_scale_factor,
};

#[cfg(feature = "3d")]
use ruviz::core::{
    BackgroundRenderBackend3D, BackgroundRenderJob3D, BackgroundRenderer3D, InputEvent3D,
    InteractivePlot3DSession, PointerButton3D, TryIntoPlot3DSession,
};

#[cfg(any(feature = "clipboard", feature = "file-dialog"))]
use crate::ContextActionCompletion;
#[cfg(feature = "3d")]
use crate::Rendered3DFrame;
use crate::{
    Event, LayerRole, LayerUpload, Message, MessageKind, PlotSnapshot, PointerButton,
    PreparedLayers, Presentation, PresentedImage, PresentedLayerSources, Sizing, StateIncarnation,
    Update, UploadMode, WidgetEvent,
};

static NEXT_WAKE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
struct RenderRequest2D {
    incarnation: StateIncarnation,
    change_revision: InteractiveChangeRevision,
    size_px: (u32, u32),
    scale_factor: f32,
    time_seconds: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RenderPhase2D {
    Rendering,
    Allocating,
}

struct ActiveRender2D {
    id: ScheduledRequestId,
    request: RenderRequest2D,
    phase: RenderPhase2D,
}

/// All widget views of this request share one attempt. An Iced redraw can
/// rebuild the widget tree and dispatch more than one update before drawing.
pub(crate) struct RedrawUpload {
    incarnation: StateIncarnation,
    request_id: ScheduledRequestId,
    prepared: PreparedLayers,
    attempted: AtomicBool,
}

impl RedrawUpload {
    pub(crate) fn allocate(
        &self,
        renderer: &impl iced::advanced::image::Renderer<Handle = iced::advanced::image::Handle>,
    ) -> Option<Message> {
        if self.attempted.swap(true, Ordering::Relaxed) {
            return None;
        }
        let load = |layer: &LayerUpload| match layer {
            LayerUpload::Reuse(allocation) => Ok(allocation.clone()),
            LayerUpload::New(handle) => renderer.load_image(handle).map_err(|e| e.to_string()),
        };
        let mut allocations = vec![(LayerRole::Base, load(&self.prepared.base))];
        if let Some(overlay) = &self.prepared.overlay {
            allocations.push((LayerRole::Overlay, load(overlay)));
        }
        Some(Message(MessageKind::Allocated2D {
            incarnation: self.incarnation.clone(),
            request_id: self.request_id.clone(),
            layers: Some(Arc::clone(&self.prepared.layers)),
            allocations,
        }))
    }
}

struct Drag2D {
    button: PointerButton,
    anchor: ViewportPoint,
    last: ViewportPoint,
    moved: bool,
}

#[derive(Clone)]
struct WakeData {
    id: u64,
    receiver: async_channel::Receiver<()>,
}

impl PartialEq for WakeData {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for WakeData {}

impl Hash for WakeData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

struct ChangeWake {
    data: WakeData,
    _subscription: InteractiveChangeSubscription,
}

impl ChangeWake {
    fn new(session: &InteractivePlotSession) -> Self {
        let (sender, receiver) = async_channel::bounded(1);
        let subscription = session.subscribe_changes(move |_| {
            let _ = sender.try_send(());
        });
        Self {
            data: WakeData {
                id: NEXT_WAKE_ID.fetch_add(1, Ordering::Relaxed),
                receiver,
            },
            _subscription: subscription,
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run_with(self.data.clone(), wake_stream)
            .map(|()| Message(MessageKind::Changed2D))
    }
}

fn wake_stream(data: &WakeData) -> BoxStream<'static, ()> {
    let receiver = data.receiver.clone();
    futures::stream::unfold(receiver, |receiver| async move {
        receiver.recv().await.ok().map(|()| ((), receiver))
    })
    .boxed()
}

/// Iced-owned state for a static or interactive 2D plot.
pub struct PlotState {
    session: InteractivePlotSession,
    pub(crate) presentation: Presentation,
    pub(crate) interaction_enabled: bool,
    pub(crate) sizing: Sizing,
    pub(crate) fit: ImageFit,
    scale_factor: f32,
    logical_size: (f64, f64),
    time_seconds: f64,
    scheduler: LatestRequestScheduler<RenderRequest2D>,
    active_render: Option<ActiveRender2D>,
    upload_mode: UploadMode,
    pub(crate) redraw_upload: Option<Arc<RedrawUpload>>,
    incarnation: StateIncarnation,
    pub(crate) presented: Option<PresentedImage>,
    pub(crate) presented_stamp: Option<ruviz::core::InteractiveRenderStamp>,
    presented_request: Option<RenderRequest2D>,
    displayed_frame: Option<DisplayedFrameInfo>,
    presented_layers: PresentedLayerSources,
    wake: ChangeWake,
    last_seen_change: InteractiveChangeRevision,
    drag: Option<Drag2D>,
    cursor_px: Option<ViewportPoint>,
    /// Newest cursor position observed while a render was in flight.
    ///
    /// Hover moves are coalesced rather than dropped: no event is derived from
    /// stale geometry, but the position is replayed once the frame is current.
    pending_hover: Option<ViewportPoint>,
}

/// Construct a static 2D state.
pub fn static_view<P: IntoPlotSession>(plot: P) -> PlotState {
    PlotState::static_view(plot)
}

/// Construct an interactive 2D state.
pub fn interactive<P: IntoPlotSession>(plot: P) -> PlotState {
    PlotState::interactive(plot)
}

impl PlotState {
    /// Construct a static image-backed plot.
    pub fn static_view<P: IntoPlotSession>(plot: P) -> Self {
        Self::new(plot.into_plot_session(), Presentation::Static)
    }

    /// Construct an interactive plot with pan, zoom, hover, selection, and
    /// reset gestures.
    pub fn interactive<P: IntoPlotSession>(plot: P) -> Self {
        Self::new(plot.into_plot_session(), Presentation::Interactive)
    }

    fn new(session: InteractivePlotSession, presentation: Presentation) -> Self {
        let wake = ChangeWake::new(&session);
        let last_seen_change = session.change_revision();
        Self {
            session,
            presentation,
            interaction_enabled: presentation == Presentation::Interactive,
            sizing: Sizing::default(),
            fit: ImageFit::Contain,
            scale_factor: 1.0,
            logical_size: Sizing::default().logical_fallback(),
            time_seconds: 0.0,
            scheduler: LatestRequestScheduler::default(),
            active_render: None,
            upload_mode: UploadMode::default(),
            redraw_upload: None,
            incarnation: StateIncarnation::new(),
            presented: None,
            presented_stamp: None,
            presented_request: None,
            displayed_frame: None,
            presented_layers: PresentedLayerSources::default(),
            wake,
            last_seen_change,
            drag: None,
            cursor_px: None,
            pending_hover: None,
        }
    }

    /// Consume this state and use all available Iced layout space.
    pub fn fill(mut self) -> Self {
        self.sizing = Sizing::Fill;
        self
    }

    /// Consume this state and request a fixed logical size.
    pub fn fixed(mut self, width: f32, height: f32) -> Self {
        self = self.fixed_pixels(width, height);
        self
    }

    /// Consume this state and request a fixed size in logical Iced pixels.
    pub fn fixed_pixels(mut self, width: f32, height: f32) -> Self {
        self.sizing = valid_fixed(width, height);
        self.logical_size = self.sizing.logical_fallback();
        self
    }

    /// Select image fitting used for drawing and input mapping.
    pub fn fit(mut self, fit: ImageFit) -> Self {
        self.fit = fit;
        self
    }

    /// Set the initial device scale. Later Iced `Rescaled` window events keep
    /// this value current automatically.
    pub fn scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = sanitize_scale_factor(scale_factor);
        self
    }

    /// Prefer ruviz's GPU backend where it can render and read an image back.
    ///
    /// This does not enable direct or zero-copy Iced presentation.
    pub fn prefer_gpu(self, prefer_gpu: bool) -> Self {
        self.session.set_prefer_gpu(prefer_gpu);
        self
    }

    /// Current presentation mode.
    pub const fn presentation(&self) -> Presentation {
        self.presentation
    }

    /// Whether pan, zoom, hover, and selection gestures are currently enabled.
    ///
    /// The context menu remains available while interaction is disabled.
    pub const fn interaction_enabled(&self) -> bool {
        self.interaction_enabled
    }

    /// Enable or disable plot gestures while keeping the context menu available.
    pub fn set_interaction_enabled(&mut self, enabled: bool) -> Update {
        if self.interaction_enabled == enabled {
            return Update::none();
        }
        self.interaction_enabled = enabled;
        // Both sides must run: a widget-level drag and a session-level
        // interaction can be live at once, and leaving either behind would
        // strand it. Kept as separate statements rather than `|` so the
        // unconditional evaluation is not mistaken for a typo'd `||`.
        let dropped_drag = self.drag.take().is_some();
        let cancelled_interaction = self.session.cancel_interaction();
        let had_drag = dropped_drag || cancelled_interaction;
        let task = if had_drag {
            self.note_direct_change();
            self.queue_render()
        } else {
            Task::none()
        };
        Update::with_event(task, Event::InteractionToggled(enabled))
    }

    /// Choose how the next rendered frames reach Iced. Defaults to
    /// [`UploadMode::Background`]. [`UploadMode::OnRedraw`] requires the
    /// widget to be in the view and trades UI-thread wait time for latency.
    pub fn upload_mode(mut self, mode: UploadMode) -> Self {
        self.upload_mode = mode;
        self
    }

    /// Current sizing policy.
    pub const fn sizing(&self) -> Sizing {
        self.sizing
    }

    /// Current fitted-image policy.
    pub const fn image_fit(&self) -> ImageFit {
        self.fit
    }

    /// Retained ruviz session.
    pub const fn session(&self) -> &InteractivePlotSession {
        &self.session
    }

    /// Metadata for the most recently installed image, or `None` until the
    /// first allocation. Cached redraws keep the same base generation.
    pub fn displayed_frame_info(&self) -> Option<DisplayedFrameInfo> {
        self.displayed_frame.clone()
    }

    /// Source alpha mode of the retained frame. Iced receives straight RGBA.
    pub fn source_alpha_mode(&self) -> Option<ruviz::core::AlphaMode> {
        self.presented.as_ref().map(|frame| frame.source_alpha)
    }

    /// Capture the exact presented image without rendering or copying pixels.
    ///
    /// Returns `None` until Iced has allocated the first frame. During a redraw
    /// this captures the previous frame, including its presented overlays.
    pub fn snapshot(&self) -> Option<PlotSnapshot> {
        self.presented.as_ref().map(PresentedImage::snapshot)
    }

    /// Whether the presented frame matches the latest session changes.
    pub fn is_frame_current(&self) -> bool {
        self.presented_request
            .as_ref()
            .is_some_and(|request| self.request_matches_current(request))
            && self
                .presented_stamp
                .is_some_and(|stamp| self.session.is_render_stamp_current(stamp))
    }

    /// Viewport navigation needs the displayed transform, while point queries
    /// still need the exact latest data revision checked by `is_frame_current`.
    pub(crate) fn is_navigation_current(&self) -> bool {
        self.presented_request
            .as_ref()
            .is_some_and(|request| self.request_matches_current(request))
            && self
                .presented_stamp
                .is_some_and(|stamp| self.session.can_present_render_stamp(stamp))
    }

    /// Request the initial or a forced redraw.
    pub fn request_render(&mut self) -> Update {
        self.last_seen_change = self.session.change_revision();
        Update::task(self.queue_render())
    }

    /// Set the animation/temporal time and redraw.
    pub fn set_time(&mut self, time_seconds: f64) -> Update {
        if !time_seconds.is_finite() {
            return Update::with_event(
                Task::none(),
                Event::Error(PlottingError::InvalidInput(
                    "Iced plot time must be finite".to_owned(),
                )),
            );
        }
        self.time_seconds = time_seconds;
        self.session
            .apply_input(PlotInputEvent::SetTime { time_seconds });
        self.note_direct_change();
        Update::task(self.queue_render())
    }

    /// Replace the plot and reset to the replacement's own viewport.
    pub fn set_plot<P: IntoPlotSession>(&mut self, plot: P) -> Update {
        self.replace_session(plot.into_plot_session(), None);
        Update::task(self.queue_render())
    }

    /// Replace the plot while restoring a user-customized visible view.
    ///
    /// If the old view still matches its base bounds, the replacement keeps
    /// its own natural bounds.
    pub fn set_plot_keep_view<P: IntoPlotSession>(&mut self, plot: P) -> Update {
        let old_view = self.session.view_bounds_snapshot();
        let visible = viewport_bounds_materially_differ(
            old_view.visible_bounds,
            old_view.base_bounds,
            &old_view.x_scale,
            &old_view.y_scale,
        )
        .then_some(old_view.visible_bounds);
        self.replace_session(plot.into_plot_session(), visible);
        Update::task(self.queue_render())
    }

    fn replace_session(&mut self, session: InteractivePlotSession, visible: Option<ViewportRect>) {
        self.session = session;
        if let Some(visible) = visible {
            self.session.defer_visible_bounds_restore(visible);
        }
        self.wake = ChangeWake::new(&self.session);
        self.last_seen_change = self.session.change_revision();
        self.incarnation = StateIncarnation::new();
        self.drag = None;
        self.cursor_px = None;
        self.pending_hover = None;
        self.presented_layers = PresentedLayerSources::default();
        // Keep the previous allocation visible until the replacement is ready.
    }

    /// Subscription that wakes Iced for reactive data and other out-of-band
    /// retained-session changes.
    pub fn subscription(&self) -> Subscription<Message> {
        self.wake.subscription()
    }

    /// Route one adapter message through the Elm-owned state.
    pub fn update(&mut self, message: Message) -> Update {
        match message.0 {
            MessageKind::Widget2D(event) => self.handle_widget_event(event),
            MessageKind::Changed2D => {
                let revision = self.session.change_revision();
                if revision == self.last_seen_change {
                    Update::none()
                } else {
                    self.last_seen_change = revision;
                    Update::task(self.queue_render())
                }
            }
            MessageKind::Rendered2D {
                incarnation,
                request_id,
                change_revision,
                result,
            } => self.complete_render(incarnation, request_id, change_revision, result),
            MessageKind::Allocated2D {
                incarnation,
                request_id,
                layers,
                allocations,
            } => self.complete_allocation(incarnation, request_id, layers, allocations),
            #[cfg(any(feature = "clipboard", feature = "file-dialog"))]
            MessageKind::ContextActionCompleted(result) => complete_context_action(result),
            #[cfg(feature = "3d")]
            _ => Update::none(),
        }
    }

    fn handle_widget_event(&mut self, event: WidgetEvent) -> Update {
        match event {
            WidgetEvent::BoundsChanged { logical_size } => {
                let normalized = (
                    finite_dimension(logical_size.0),
                    finite_dimension(logical_size.1),
                );
                if self.logical_size == normalized {
                    return Update::none();
                }
                self.logical_size = normalized;
                Update::task(self.queue_render())
            }
            WidgetEvent::ScaleFactorChanged(scale_factor) => {
                let scale_factor = sanitize_scale_factor(scale_factor);
                if self.scale_factor.to_bits() == scale_factor.to_bits() {
                    return Update::none();
                }
                self.scale_factor = scale_factor;
                Update::task(self.queue_render())
            }
            WidgetEvent::ContextMenuAction(action) => self.context_menu_action(action),
            _ if !self.interaction_enabled => Update::none(),
            WidgetEvent::PointerMoved(position) => self.pointer_moved(position),
            WidgetEvent::HoverCoalesced { position_px } => {
                // Stale geometry: remember the newest position only. It is
                // replayed against fresh geometry once a frame is installed.
                self.pending_hover = Some(viewport_point(position_px));
                Update::none()
            }
            WidgetEvent::PointerPressed {
                position_px,
                button,
            } => {
                let point = viewport_point(position_px);
                self.cursor_px = Some(point);
                self.drag = Some(Drag2D {
                    button,
                    anchor: point,
                    last: point,
                    moved: false,
                });
                if button == PointerButton::Right {
                    self.session
                        .apply_input(PlotInputEvent::BrushStart { position_px: point });
                    self.note_direct_change();
                    Update::task(self.queue_render())
                } else {
                    Update::none()
                }
            }
            WidgetEvent::PointerReleased {
                position_px,
                button,
            } => self.pointer_released(viewport_point(position_px), button),
            WidgetEvent::DoubleClick { .. } => {
                self.drag = None;
                self.session.cancel_interaction();
                self.session.apply_input(PlotInputEvent::ResetView);
                self.note_direct_change();
                Update::with_event(self.queue_render(), Event::ViewReset)
            }
            WidgetEvent::Escape => {
                let adapter_drag = self.drag.take().is_some();
                let core_interaction = self.session.cancel_interaction();
                if adapter_drag || core_interaction {
                    self.note_direct_change();
                    Update::with_event(self.queue_render(), Event::DragCancelled)
                } else {
                    self.session.apply_input(PlotInputEvent::ResetView);
                    self.note_direct_change();
                    Update::with_event(self.queue_render(), Event::ViewReset)
                }
            }
            WidgetEvent::Wheel {
                position_px,
                delta_y,
            } => {
                let factor = (f64::from(delta_y) * 0.0025).exp();
                self.session.apply_input(PlotInputEvent::Zoom {
                    factor,
                    center_px: viewport_point(position_px),
                });
                self.note_direct_change();
                Update::with_event(self.queue_render(), Event::ViewChanged)
            }
            WidgetEvent::CancelDrag => self.cancel_drag(),
        }
    }

    fn context_menu_action(&mut self, action: PlotContextMenuAction) -> Update {
        match action {
            PlotContextMenuAction::ResetView => {
                self.drag = None;
                self.session.cancel_interaction();
                self.session.apply_input(PlotInputEvent::ResetView);
                self.note_direct_change();
                Update::with_event(self.queue_render(), Event::ViewReset)
            }
            PlotContextMenuAction::FitToContent => {
                self.drag = None;
                self.session.cancel_interaction();
                self.session.apply_input(PlotInputEvent::ResetView);
                self.note_direct_change();
                Update::with_event(self.queue_render(), Event::ViewChanged)
            }
            #[cfg(feature = "file-dialog")]
            PlotContextMenuAction::SaveImage => {
                self.presented.as_ref().map_or_else(Update::none, |image| {
                    Update::task(save_presented_image_task(image, "ruviz-plot.png"))
                })
            }
            #[cfg(feature = "clipboard")]
            PlotContextMenuAction::CopyImage => {
                self.presented.as_ref().map_or_else(Update::none, |image| {
                    Update::task(copy_presented_image_task(image))
                })
            }
            PlotContextMenuAction::ToggleInteraction => {
                self.set_interaction_enabled(!self.interaction_enabled)
            }
            #[cfg(feature = "3d")]
            PlotContextMenuAction::CameraView(_) => Update::none(),
            _ => Update::none(),
        }
    }

    fn pointer_moved(&mut self, position: Option<(f64, f64)>) -> Update {
        self.pending_hover = None;
        let Some(position) = position.map(viewport_point) else {
            let had_cursor = self.cursor_px.take().is_some();
            let before = self.session.change_revision();
            self.session.apply_input(PlotInputEvent::ClearHover);
            let changed = self.session.change_revision() != before;
            let task = if changed {
                self.note_direct_change();
                self.queue_render()
            } else if !had_cursor {
                return Update::none();
            } else {
                Task::none()
            };
            return Update::with_event(task, Event::Hovered2D(None));
        };
        if self.drag.is_none() && !self.is_frame_current() {
            self.pending_hover = Some(position);
            return Update::none();
        }
        self.cursor_px = Some(position);
        if let Some(drag) = &mut self.drag {
            let delta = ViewportPoint::new(position.x - drag.last.x, position.y - drag.last.y);
            let total = (position.x - drag.anchor.x).hypot(position.y - drag.anchor.y);
            drag.moved |= total >= 3.0;
            drag.last = position;
            let view_changed = match drag.button {
                PointerButton::Left | PointerButton::Middle if drag.moved => {
                    self.session
                        .apply_input(PlotInputEvent::Pan { delta_px: delta });
                    true
                }
                PointerButton::Right => {
                    self.session.apply_input(PlotInputEvent::BrushMove {
                        position_px: position,
                    });
                    false
                }
                _ => return Update::none(),
            };
            self.note_direct_change();
            if view_changed {
                Update::with_event(self.queue_render(), Event::ViewChanged)
            } else {
                Update::task(self.queue_render())
            }
        } else {
            let before = self.session.change_revision();
            self.session.apply_input(PlotInputEvent::Hover {
                position_px: position,
            });
            let hit = self.session.hit_test(position);
            let task = if self.session.change_revision() != before {
                self.note_direct_change();
                self.queue_render()
            } else {
                Task::none()
            };
            let hovered = (!matches!(hit, ruviz::core::HitResult::None)).then_some(hit);
            Update::with_event(task, Event::Hovered2D(hovered))
        }
    }

    fn pointer_released(&mut self, position: ViewportPoint, button: PointerButton) -> Update {
        let Some(drag) = self.drag.take() else {
            return Update::none();
        };
        if drag.button != button {
            return self.cancel_captured_drag(drag);
        }
        match button {
            PointerButton::Right => {
                self.session.apply_input(PlotInputEvent::BrushEnd {
                    position_px: position,
                });
                self.session.apply_input(PlotInputEvent::ZoomRect {
                    region_px: ViewportRect::from_points(drag.anchor, position),
                });
                self.note_direct_change();
                Update::with_event(self.queue_render(), Event::ViewChanged)
            }
            PointerButton::Left if !drag.moved && self.is_frame_current() => {
                self.session.apply_input(PlotInputEvent::SelectAt {
                    position_px: position,
                });
                let hit = self.session.hit_test(position);
                self.note_direct_change();
                Update {
                    task: self.queue_render(),
                    events: vec![Event::Clicked2D(hit.clone()), Event::SelectionChanged(hit)],
                }
            }
            _ => Update::none(),
        }
    }

    fn cancel_drag(&mut self) -> Update {
        let Some(drag) = self.drag.take() else {
            return Update::none();
        };
        self.cancel_captured_drag(drag)
    }

    fn cancel_captured_drag(&mut self, drag: Drag2D) -> Update {
        if drag.button == PointerButton::Right && self.session.cancel_interaction() {
            self.note_direct_change();
        }
        Update::with_event(self.queue_render(), Event::DragCancelled)
    }

    fn note_direct_change(&mut self) {
        self.last_seen_change = self.session.change_revision();
    }

    fn queue_render(&mut self) -> Task<Message> {
        // A hidden widget may never get the redraw that would release its
        // slot. Supersede an incompatible pending upload immediately.
        if self.redraw_upload.as_ref().is_some_and(|pending| {
            self.active_render
                .as_ref()
                .is_none_or(|active| !self.request_matches_current(&active.request))
                || !self
                    .session
                    .can_present_render_stamp(pending.prepared.layers.render_stamp())
        }) {
            self.scheduler.reset();
            self.active_render = None;
            self.redraw_upload = None;
        }
        let size_px =
            physical_backing_size(self.logical_size.0, self.logical_size.1, self.scale_factor);
        let request = RenderRequest2D {
            incarnation: self.incarnation.clone(),
            change_revision: self.session.change_revision(),
            size_px,
            scale_factor: self.scale_factor,
            time_seconds: self.time_seconds,
        };
        match self.scheduler.request(request) {
            Some(request) => self.start_render(request),
            None => Task::none(),
        }
    }

    fn start_render(&mut self, scheduled: ScheduledRequest<RenderRequest2D>) -> Task<Message> {
        self.active_render = Some(ActiveRender2D {
            id: scheduled.id(),
            request: scheduled.request().clone(),
            phase: RenderPhase2D::Rendering,
        });
        render_2d_task(
            scheduled,
            self.session.clone(),
            self.presented_layers.clone(),
        )
    }

    fn completion_request(
        &self,
        incarnation: &StateIncarnation,
        request_id: &ScheduledRequestId,
        phase: RenderPhase2D,
    ) -> Option<&RenderRequest2D> {
        self.active_render
            .as_ref()
            .filter(|active| {
                self.scheduler.is_in_flight(request_id)
                    && &active.id == request_id
                    && &active.request.incarnation == incarnation
                    && active.phase == phase
            })
            .map(|active| &active.request)
    }

    fn request_matches_current(&self, request: &RenderRequest2D) -> bool {
        request.incarnation == self.incarnation
            && request.size_px
                == physical_backing_size(
                    self.logical_size.0,
                    self.logical_size.1,
                    self.scale_factor,
                )
            && request.scale_factor.to_bits() == self.scale_factor.to_bits()
            && request.time_seconds.to_bits() == self.time_seconds.to_bits()
    }

    /// Release the slot only after both rendering and image allocation have
    /// finished. Newer reactive data may be queued without discarding a coherent
    /// frame that is already on its way to the display.
    fn finish_render(&mut self, request_id: ScheduledRequestId) -> Task<Message> {
        let Some(completion) = self.scheduler.complete(request_id) else {
            return Task::none();
        };
        self.active_render = None;
        self.redraw_upload = None;
        match completion.next {
            Some(next)
                if self.request_matches_current(next.request()) && self.is_frame_current() =>
            {
                // The render may already include the data notification that
                // queued this request. Consume it without another cache-hit
                // render or upload when the installed frame is fully current.
                let _ = self.scheduler.complete(next.id());
                Task::none()
            }
            Some(next) => self.start_render(next),
            None => Task::none(),
        }
    }

    fn complete_render(
        &mut self,
        incarnation: StateIncarnation,
        request_id: ScheduledRequestId,
        change_revision: InteractiveChangeRevision,
        result: Result<PreparedLayers, PlottingError>,
    ) -> Update {
        let Some(request) = self
            .completion_request(&incarnation, &request_id, RenderPhase2D::Rendering)
            .cloned()
        else {
            return Update::none();
        };
        if !self.request_matches_current(&request) {
            return Update::task(self.finish_render(request_id));
        }

        match result {
            Ok(prepared)
                if self
                    .session
                    .can_present_render_stamp(prepared.layers.render_stamp()) =>
            {
                if let Some(active) = &mut self.active_render {
                    active.phase = RenderPhase2D::Allocating;
                }
                match self.upload_mode {
                    UploadMode::Background => {
                        Update::task(image_allocation_2d_task(incarnation, request_id, prepared))
                    }
                    UploadMode::OnRedraw => {
                        self.redraw_upload = Some(Arc::new(RedrawUpload {
                            incarnation,
                            request_id,
                            prepared,
                            attempted: AtomicBool::new(false),
                        }));
                        Update::none()
                    }
                }
            }
            Ok(_) => Update::task(self.finish_render(request_id)),
            Err(error) => {
                let report = !error.is_render_superseded()
                    && self
                        .session
                        .has_only_reactive_changes_since(change_revision);
                let next_task = self.finish_render(request_id);
                if report {
                    Update::with_event(next_task, Event::Error(error))
                } else {
                    Update::task(next_task)
                }
            }
        }
    }

    fn complete_allocation(
        &mut self,
        incarnation: StateIncarnation,
        request_id: ScheduledRequestId,
        layers: Option<Arc<ruviz::core::StampedInteractiveLayers>>,
        allocations: Vec<(LayerRole, Result<iced::advanced::image::Allocation, String>)>,
    ) -> Update {
        let Some(request) = self
            .completion_request(&incarnation, &request_id, RenderPhase2D::Allocating)
            .cloned()
        else {
            return Update::none();
        };
        let Some(layers) = layers else {
            return Update::task(self.finish_render(request_id));
        };
        if !self.request_matches_current(&request)
            || !self.session.can_present_render_stamp(layers.render_stamp())
        {
            return Update::task(self.finish_render(request_id));
        }

        let mut base = None;
        let mut overlay = None;
        for (role, allocation) in allocations {
            match allocation {
                Ok(allocation) => match role {
                    LayerRole::Base => base = Some(allocation),
                    LayerRole::Overlay => overlay = Some(allocation),
                },
                Err(error) => {
                    let next_task = self.finish_render(request_id);
                    return Update::with_event(
                        next_task,
                        Event::Error(PlottingError::RenderError(format!(
                            "Iced image allocation failed: {error}"
                        ))),
                    );
                }
            }
        }
        let Some(base) = base else {
            return Update::task(self.finish_render(request_id));
        };

        // Identity comparisons use the original layers, even if a translucent
        // layer needed a straight-alpha view on the worker. Installing a frame
        // must never trigger the lazy full-frame conversion on the UI thread.
        let size_px = (layers.base.width(), layers.base.height());
        self.presented = Some(PresentedImage {
            allocation: base.clone(),
            overlay: overlay.clone(),
            size_px,
            source_alpha: ruviz::core::AlphaMode::Straight,
        });
        self.presented_layers = PresentedLayerSources {
            base: Some((layers.base.clone(), base)),
            overlay: layers.overlay.clone().zip(overlay),
        };
        self.presented_stamp = Some(layers.render_stamp());
        self.presented_request = Some(request);
        self.displayed_frame = Some(DisplayedFrameInfo {
            size_px,
            base_generation: layers.base_generation,
            stats: layers.stats.clone(),
        });
        let next_task = self.finish_render(request_id);
        let hover = self.apply_pending_hover();
        Update {
            task: Task::batch([next_task, hover.task]),
            events: hover.events,
        }
    }

    /// Replay the newest coalesced hover position now that geometry is current.
    fn apply_pending_hover(&mut self) -> Update {
        if !self.is_frame_current() {
            return Update::none();
        }
        let Some(position) = self.pending_hover.take() else {
            return Update::none();
        };
        if !self.interaction_enabled || self.drag.is_some() || self.cursor_px == Some(position) {
            return Update::none();
        }
        self.pointer_moved(Some((position.x, position.y)))
    }
}

fn render_2d_task(
    scheduled: ScheduledRequest<RenderRequest2D>,
    session: InteractivePlotSession,
    presented: PresentedLayerSources,
) -> Task<Message> {
    let request_id = scheduled.id();
    let request = scheduled.into_request();
    let incarnation = request.incarnation;
    Task::perform(
        async move {
            // Layered rendering skips the core's full-frame CPU composite, and
            // building the Iced handles here keeps every per-pixel cost off the
            // UI thread.
            let mut change_revision = request.change_revision;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Target synchronization itself can notify a change. Capture
                // the error's baseline afterward so an initial resize cannot
                // hide a real render failure.
                session.resize(request.size_px, request.scale_factor);
                session.apply_input(PlotInputEvent::SetTime {
                    time_seconds: request.time_seconds,
                });
                change_revision = session.change_revision();
                session
                    .render_layers_for_display(ImageTarget {
                        size_px: request.size_px,
                        scale_factor: request.scale_factor,
                        time_seconds: request.time_seconds,
                    })
                    .map(|layers| presented.plan(layers))
            }))
            .unwrap_or_else(|payload| {
                let reason = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("unknown panic payload");
                Err(PlottingError::RenderError(format!(
                    "Iced plot render worker panicked: {reason}"
                )))
            });
            (change_revision, result)
        },
        move |(change_revision, result)| {
            Message(MessageKind::Rendered2D {
                incarnation,
                request_id,
                change_revision,
                result,
            })
        },
    )
}

fn allocate_layer(
    role: LayerRole,
    upload: LayerUpload,
) -> Task<(LayerRole, Result<iced::advanced::image::Allocation, String>)> {
    match upload {
        // Arc-identical to the presented layer: keep the existing allocation
        // instead of re-uploading the same pixels.
        LayerUpload::Reuse(allocation) => Task::done((role, Ok(allocation))),
        LayerUpload::New(handle) => iced_runtime::image::allocate(handle)
            .map(move |allocation| (role, allocation.map_err(|error| error.to_string()))),
    }
}

fn image_allocation_2d_task(
    incarnation: StateIncarnation,
    request_id: ScheduledRequestId,
    prepared: PreparedLayers,
) -> Task<Message> {
    let PreparedLayers {
        layers,
        base,
        overlay,
    } = prepared;
    let mut tasks = vec![allocate_layer(LayerRole::Base, base)];
    if let Some(overlay) = overlay {
        tasks.push(allocate_layer(LayerRole::Overlay, overlay));
    }
    let mut layers = Some(layers);
    Task::batch(tasks).collect().map(move |allocations| {
        Message(MessageKind::Allocated2D {
            incarnation: incarnation.clone(),
            request_id: request_id.clone(),
            layers: layers.take(),
            allocations,
        })
    })
}

#[cfg(feature = "3d")]
#[derive(Clone)]
struct RenderRequest3D {
    incarnation: StateIncarnation,
    job: BackgroundRenderJob3D,
}

#[cfg(feature = "3d")]
/// Iced-owned retained state for a static or interactive 3D plot.
pub struct Plot3DState {
    session: InteractivePlot3DSession,
    pub(crate) presentation: Presentation,
    pub(crate) interaction_enabled: bool,
    pub(crate) sizing: Sizing,
    pub(crate) fit: ImageFit,
    scale_factor: f32,
    logical_size: (f64, f64),
    scheduler: LatestRequestScheduler<RenderRequest3D>,
    incarnation: StateIncarnation,
    renderer: Arc<Mutex<BackgroundRenderer3D>>,
    pub(crate) presented: Option<PresentedImage>,
    pub(crate) presented_view: Option<ruviz::core::ViewStamp3D>,
    cursor_px: Option<(f32, f32)>,
}

#[cfg(feature = "3d")]
/// Construct a static 3D state.
pub fn static_view_3d<P: TryIntoPlot3DSession>(plot: P) -> ruviz::core::Result<Plot3DState> {
    Plot3DState::static_view(plot)
}

#[cfg(feature = "3d")]
/// Construct an interactive 3D state.
pub fn interactive_3d<P: TryIntoPlot3DSession>(plot: P) -> ruviz::core::Result<Plot3DState> {
    Plot3DState::interactive(plot)
}

#[cfg(feature = "3d")]
impl Plot3DState {
    /// Construct a static image-backed 3D state.
    pub fn static_view<P: TryIntoPlot3DSession>(plot: P) -> ruviz::core::Result<Self> {
        Ok(Self::new(
            plot.try_into_plot3d_session()?,
            Presentation::Static,
        ))
    }

    /// Construct an interactive 3D state with orbit, pan, zoom, picking, and
    /// reset gestures.
    pub fn interactive<P: TryIntoPlot3DSession>(plot: P) -> ruviz::core::Result<Self> {
        Ok(Self::new(
            plot.try_into_plot3d_session()?,
            Presentation::Interactive,
        ))
    }

    fn new(session: InteractivePlot3DSession, presentation: Presentation) -> Self {
        Self {
            session,
            presentation,
            interaction_enabled: presentation == Presentation::Interactive,
            sizing: Sizing::default(),
            fit: ImageFit::Contain,
            scale_factor: 1.0,
            logical_size: Sizing::default().logical_fallback(),
            scheduler: LatestRequestScheduler::default(),
            incarnation: StateIncarnation::new(),
            renderer: Arc::new(Mutex::new(background_renderer())),
            presented: None,
            presented_view: None,
            cursor_px: None,
        }
    }

    /// Consume this state and use all available layout space.
    pub fn fill(mut self) -> Self {
        self.sizing = Sizing::Fill;
        self
    }

    /// Consume this state and request a fixed logical size.
    pub fn fixed(mut self, width: f32, height: f32) -> Self {
        self = self.fixed_pixels(width, height);
        self
    }

    /// Consume this state and request a fixed size in logical Iced pixels.
    pub fn fixed_pixels(mut self, width: f32, height: f32) -> Self {
        self.sizing = valid_fixed(width, height);
        self.logical_size = self.sizing.logical_fallback();
        self
    }

    /// Select image fitting used for drawing and input mapping.
    pub fn fit(mut self, fit: ImageFit) -> Self {
        self.fit = fit;
        self
    }

    /// Set the initial device scale.
    pub fn scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = sanitize_scale_factor(scale_factor);
        self
    }

    /// Retained 3D session.
    pub const fn session(&self) -> &InteractivePlot3DSession {
        &self.session
    }

    /// Presentation mode selected when this state was constructed.
    pub const fn presentation(&self) -> Presentation {
        self.presentation
    }

    /// Whether orbit, pan, zoom, and picking gestures are currently enabled.
    ///
    /// The context menu remains available while interaction is disabled.
    pub const fn interaction_enabled(&self) -> bool {
        self.interaction_enabled
    }

    /// Enable or disable plot gestures while keeping the context menu available.
    pub fn set_interaction_enabled(&mut self, enabled: bool) -> Update {
        if self.interaction_enabled == enabled {
            return Update::none();
        }
        self.interaction_enabled = enabled;
        let cancelled = self.session.cancel_drag();
        let mut update = Update::with_event(Task::none(), Event::InteractionToggled(enabled));
        if cancelled {
            update.events.push(Event::DragCancelled);
        }
        update
    }

    /// Source alpha mode of the retained frame. Iced receives straight RGBA.
    pub fn source_alpha_mode(&self) -> Option<ruviz::core::AlphaMode> {
        self.presented.as_ref().map(|frame| frame.source_alpha)
    }

    /// Capture the exact presented image without rendering or copying pixels.
    ///
    /// Returns `None` until Iced has allocated the first frame. During a redraw
    /// this captures the previous frame.
    pub fn snapshot(&self) -> Option<PlotSnapshot> {
        self.presented.as_ref().map(PresentedImage::snapshot)
    }

    /// Whether the presented frame matches the latest scene, camera, and size.
    pub fn is_frame_current(&self) -> bool {
        self.presented_view
            .is_some_and(|stamp| self.session.is_view_current(stamp))
    }

    /// Request the initial or a forced redraw.
    pub fn request_render(&mut self) -> Update {
        match self.queue_render() {
            Ok(task) => Update::task(task),
            Err(error) => Update::with_event(Task::none(), Event::Error(error)),
        }
    }

    /// Replace the plot and reset to its camera.
    pub fn set_plot<P: TryIntoPlot3DSession>(&mut self, plot: P) -> Update {
        let result = plot
            .try_into_plot3d_session()
            .and_then(|replacement| self.session.try_replace(replacement));
        self.complete_replacement(result)
    }

    /// Replace the plot while preserving the authoritative camera.
    pub fn set_plot_keep_view<P: TryIntoPlot3DSession>(&mut self, plot: P) -> Update {
        let result = plot
            .try_into_plot3d_session()
            .and_then(|replacement| self.session.replace_keep_camera(replacement));
        self.complete_replacement(result)
    }

    fn complete_replacement(&mut self, result: ruviz::core::Result<()>) -> Update {
        match result {
            Ok(()) => {
                self.incarnation = StateIncarnation::new();
                self.cursor_px = None;
                self.request_render()
            }
            Err(error) => Update::with_event(Task::none(), Event::Error(error)),
        }
    }

    /// 3D sessions are changed by routed messages, so no extra subscription is
    /// required. This method enables a uniform host integration.
    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::none()
    }

    /// Route one adapter message through the Elm-owned state.
    pub fn update(&mut self, message: Message) -> Update {
        match message.0 {
            MessageKind::Widget3D(event) => self.handle_widget_event(event),
            MessageKind::Rendered3D {
                incarnation,
                request_id,
                result,
            } => self.complete_render(incarnation, request_id, result),
            MessageKind::Allocated3D {
                incarnation,
                request_id,
                stamp,
                size_px,
                source_alpha,
                allocation,
            } => self.complete_allocation(
                incarnation,
                request_id,
                stamp,
                size_px,
                source_alpha,
                allocation,
            ),
            #[cfg(any(feature = "clipboard", feature = "file-dialog"))]
            MessageKind::ContextActionCompleted(result) => complete_context_action(result),
            _ => Update::none(),
        }
    }

    fn handle_widget_event(&mut self, event: WidgetEvent) -> Update {
        let result = match event {
            WidgetEvent::BoundsChanged { logical_size } => {
                let normalized = (
                    finite_dimension(logical_size.0),
                    finite_dimension(logical_size.1),
                );
                if self.logical_size == normalized {
                    return Update::none();
                }
                self.logical_size = normalized;
                self.resize_and_render()
            }
            WidgetEvent::ScaleFactorChanged(scale_factor) => {
                let scale_factor = sanitize_scale_factor(scale_factor);
                if self.scale_factor.to_bits() == scale_factor.to_bits() {
                    return Update::none();
                }
                self.scale_factor = scale_factor;
                self.resize_and_render()
            }
            WidgetEvent::ContextMenuAction(action) => return self.context_menu_action(action),
            _ if !self.interaction_enabled => return Update::none(),
            WidgetEvent::PointerMoved(position) => {
                let Some((x, y)) = position else {
                    self.cursor_px = None;
                    return Update::none();
                };
                let (x, y) = (x as f32, y as f32);
                self.cursor_px = Some((x, y));
                self.apply_3d_input(InputEvent3D::PointerMove { x, y })
            }
            WidgetEvent::HoverCoalesced {
                position_px: (x, y),
            } => {
                // 3D has no hover overlay; only the cursor position is tracked.
                self.cursor_px = Some((x as f32, y as f32));
                return Update::none();
            }
            WidgetEvent::PointerPressed {
                position_px: (x, y),
                button,
            } => {
                let (x, y) = (x as f32, y as f32);
                self.cursor_px = Some((x, y));
                self.apply_3d_input(InputEvent3D::PointerDown {
                    x,
                    y,
                    button: pointer_button_3d(button),
                })
            }
            WidgetEvent::PointerReleased {
                position_px: (x, y),
                button,
            } => self.apply_3d_input(InputEvent3D::PointerUp {
                x: x as f32,
                y: y as f32,
                button: pointer_button_3d(button),
            }),
            WidgetEvent::DoubleClick {
                position_px: (x, y),
            } => {
                self.session.cancel_drag();
                let outcome = self.apply_3d_input(InputEvent3D::DoubleClick {
                    x: x as f32,
                    y: y as f32,
                    button: PointerButton3D::Left,
                });
                return match outcome {
                    Ok(update) => merge_event(update, Event::CameraReset),
                    Err(error) => Update::with_event(Task::none(), Event::Error(error)),
                };
            }
            WidgetEvent::Wheel { delta_y, .. } => {
                self.apply_3d_input(InputEvent3D::Wheel { delta_y })
            }
            WidgetEvent::Escape => {
                if self.session.cancel_drag() {
                    return Update::with_event(Task::none(), Event::DragCancelled);
                }
                let outcome = self.apply_3d_input(InputEvent3D::Escape);
                return match outcome {
                    Ok(update) => merge_event(update, Event::CameraReset),
                    Err(error) => Update::with_event(Task::none(), Event::Error(error)),
                };
            }
            WidgetEvent::CancelDrag => {
                if self.session.cancel_drag() {
                    return Update::with_event(Task::none(), Event::DragCancelled);
                }
                return Update::none();
            }
        };
        match result {
            Ok(update) => update,
            Err(error) => Update::with_event(Task::none(), Event::Error(error)),
        }
    }

    fn context_menu_action(&mut self, action: PlotContextMenuAction) -> Update {
        let before = self.session.camera();
        let cancelled_drag = self.session.cancel_drag();
        let result = match action {
            PlotContextMenuAction::ResetView => self.session.reset_view(),
            PlotContextMenuAction::FitToContent => self.session.fit_to_content(),
            PlotContextMenuAction::CameraView(view) => self.session.apply_camera_view(view),
            #[cfg(feature = "file-dialog")]
            PlotContextMenuAction::SaveImage => {
                return self.presented.as_ref().map_or_else(Update::none, |image| {
                    let file_name = self
                        .session
                        .title()
                        .map(default_export_filename)
                        .unwrap_or_else(|| "ruviz-3d-plot.png".to_owned());
                    Update::task(save_presented_image_task(image, &file_name))
                });
            }
            #[cfg(feature = "clipboard")]
            PlotContextMenuAction::CopyImage => {
                return self.presented.as_ref().map_or_else(Update::none, |image| {
                    Update::task(copy_presented_image_task(image))
                });
            }
            PlotContextMenuAction::ToggleInteraction => {
                return self.set_interaction_enabled(!self.interaction_enabled);
            }
            _ => return Update::none(),
        };
        match result {
            Ok(()) if self.session.camera() != before => {
                let event = if action == PlotContextMenuAction::ResetView {
                    Event::CameraReset
                } else {
                    Event::CameraChanged(self.session.camera_snapshot())
                };
                match self.queue_render() {
                    Ok(task) => Update::with_event(task, event),
                    Err(error) => Update::with_event(Task::none(), Event::Error(error)),
                }
            }
            Ok(()) if cancelled_drag => Update::with_event(Task::none(), Event::DragCancelled),
            Ok(()) => Update::none(),
            Err(error) => Update::with_event(Task::none(), Event::Error(error)),
        }
    }

    fn resize_and_render(&mut self) -> Result<Update, PlottingError> {
        let (width, height) =
            physical_backing_size(self.logical_size.0, self.logical_size.1, self.scale_factor);
        self.session.resize(width, height, self.scale_factor)?;
        Ok(Update::task(self.queue_render()?))
    }

    fn apply_3d_input(&mut self, input: InputEvent3D) -> Result<Update, PlottingError> {
        let outcome = self.session.handle_input(input)?;
        let task = if outcome.request_redraw {
            self.queue_render()?
        } else {
            Task::none()
        };
        match outcome.picked {
            Some(hit) => Ok(Update::with_event(task, Event::Picked3D(hit))),
            None if outcome.camera_changed => Ok(Update::with_event(
                task,
                Event::CameraChanged(self.session.camera_snapshot()),
            )),
            None => Ok(Update::task(task)),
        }
    }

    fn queue_render(&mut self) -> Result<Task<Message>, PlottingError> {
        let (width, height) =
            physical_backing_size(self.logical_size.0, self.logical_size.1, self.scale_factor);
        self.session.resize(width, height, self.scale_factor)?;
        let job = self.session.background_render_job()?;
        let request = RenderRequest3D {
            incarnation: self.incarnation.clone(),
            job,
        };
        Ok(match self.scheduler.request(request) {
            Some(request) => render_3d_task(request, Arc::clone(&self.renderer)),
            None => Task::none(),
        })
    }

    fn complete_render(
        &mut self,
        incarnation: StateIncarnation,
        request_id: ScheduledRequestId,
        result: Result<Rendered3DFrame, PlottingError>,
    ) -> Update {
        let Some(completion) = self.scheduler.complete(request_id.clone()) else {
            return Update::none();
        };
        let next_task = match completion.next {
            Some(next) => render_3d_task(next, Arc::clone(&self.renderer)),
            None => Task::none(),
        };
        if !completion.install || incarnation != self.incarnation {
            return Update::task(next_task);
        }
        match result {
            Ok(frame) if self.session.is_render_current(frame.stamp) => {
                let allocate = image_allocation_3d_task(incarnation, request_id, frame);
                Update::task(Task::batch([next_task, allocate]))
            }
            Ok(_) => Update::task(next_task),
            Err(error) if error.is_render_superseded() => Update::task(next_task),
            Err(error) => Update::with_event(next_task, Event::Error(error)),
        }
    }

    fn complete_allocation(
        &mut self,
        incarnation: StateIncarnation,
        _request_id: ScheduledRequestId,
        stamp: ruviz::core::RenderStamp3D,
        size_px: (u32, u32),
        source_alpha: ruviz::core::AlphaMode,
        allocation: Result<iced::advanced::image::Allocation, String>,
    ) -> Update {
        if incarnation != self.incarnation || !self.session.is_render_current(stamp) {
            return Update::none();
        }
        match allocation {
            Ok(allocation) => {
                self.presented = Some(PresentedImage {
                    allocation,
                    // The 3D pipeline produces a single composed frame.
                    overlay: None,
                    size_px,
                    source_alpha,
                });
                self.presented_view = Some(stamp.view());
                Update::none()
            }
            Err(error) => Update::with_event(
                Task::none(),
                Event::Error(PlottingError::RenderError(format!(
                    "Iced image allocation failed: {error}"
                ))),
            ),
        }
    }
}

#[cfg(feature = "3d")]
fn render_3d_task(
    scheduled: ScheduledRequest<RenderRequest3D>,
    renderer: Arc<Mutex<BackgroundRenderer3D>>,
) -> Task<Message> {
    let request_id = scheduled.id();
    let request = scheduled.into_request();
    let incarnation = request.incarnation;
    Task::perform(
        async move {
            renderer
                .lock()
                .map_err(|_| {
                    PlottingError::RenderError(
                        "ruviz-iced 3D worker renderer lock was poisoned".to_owned(),
                    )
                })
                .and_then(|mut renderer| renderer.render(request.job))
                // Move the owned frame into Iced here. Only the small stamp
                // and size metadata cross the allocation round trip.
                .map(Rendered3DFrame::new)
        },
        move |result| {
            Message(MessageKind::Rendered3D {
                incarnation,
                request_id,
                result,
            })
        },
    )
}

#[cfg(feature = "3d")]
fn image_allocation_3d_task(
    incarnation: StateIncarnation,
    request_id: ScheduledRequestId,
    frame: Rendered3DFrame,
) -> Task<Message> {
    iced_runtime::image::allocate(frame.handle).map(move |allocation| {
        Message(MessageKind::Allocated3D {
            incarnation: incarnation.clone(),
            request_id: request_id.clone(),
            stamp: frame.stamp,
            size_px: frame.size_px,
            source_alpha: frame.source_alpha,
            allocation: allocation.map_err(|error| error.to_string()),
        })
    })
}

#[cfg(feature = "3d")]
fn pointer_button_3d(button: PointerButton) -> PointerButton3D {
    match button {
        PointerButton::Left => PointerButton3D::Left,
        PointerButton::Middle => PointerButton3D::Middle,
        PointerButton::Right => PointerButton3D::Right,
    }
}

#[cfg(feature = "3d")]
fn merge_event(mut update: Update, event: Event) -> Update {
    update.events.push(event);
    update
}

#[cfg(feature = "3d")]
fn background_renderer() -> BackgroundRenderer3D {
    #[cfg(feature = "3d-gpu")]
    {
        BackgroundRenderer3D::new(BackgroundRenderBackend3D::GpuReadback)
    }
    #[cfg(not(feature = "3d-gpu"))]
    {
        BackgroundRenderer3D::new(BackgroundRenderBackend3D::Cpu)
    }
}

#[cfg(any(feature = "clipboard", feature = "file-dialog"))]
fn complete_context_action(result: Result<ContextActionCompletion, PlottingError>) -> Update {
    match result {
        #[cfg(feature = "clipboard")]
        Ok(ContextActionCompletion::ImageCopied) => {
            Update::with_event(Task::none(), Event::ImageCopied)
        }
        #[cfg(feature = "file-dialog")]
        Ok(ContextActionCompletion::ImageSaved) => {
            Update::with_event(Task::none(), Event::ImageSaved)
        }
        #[cfg(feature = "file-dialog")]
        Ok(ContextActionCompletion::SaveCancelled) => Update::none(),
        Err(error) => Update::with_event(Task::none(), Event::Error(error)),
    }
}

#[cfg(feature = "clipboard")]
fn copy_presented_image_task(image: &PresentedImage) -> Task<Message> {
    let snapshot = image.snapshot();
    Task::perform(
        async move {
            let image = snapshot.into_image()?;
            let mut clipboard = arboard::Clipboard::new().map_err(|error| {
                PlottingError::SystemError(format!("clipboard unavailable: {error}"))
            })?;
            clipboard
                .set_image(arboard::ImageData {
                    width: image.width as usize,
                    height: image.height as usize,
                    bytes: Cow::Owned(image.pixels),
                })
                .map_err(|error| {
                    PlottingError::SystemError(format!("failed to copy the plot image: {error}"))
                })?;
            Ok(ContextActionCompletion::ImageCopied)
        },
        |result| Message(MessageKind::ContextActionCompleted(result)),
    )
}

#[cfg(feature = "file-dialog")]
fn save_presented_image_task(image: &PresentedImage, file_name: &str) -> Task<Message> {
    let snapshot = image.snapshot();
    let file_name = file_name.to_owned();
    Task::perform(
        async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("PNG image", &["png"])
                .set_file_name(&file_name)
                .save_file()
                .await
            else {
                return Ok(ContextActionCompletion::SaveCancelled);
            };
            let image = snapshot.into_image()?;
            ruviz::export::write_rgba_png_atomic(file.path(), &image)?;
            Ok(ContextActionCompletion::ImageSaved)
        },
        |result| Message(MessageKind::ContextActionCompleted(result)),
    )
}

#[cfg(all(feature = "3d", feature = "file-dialog"))]
fn default_export_filename(title: &str) -> String {
    let mut slug = title
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>();
    slug = slug.trim_matches('-').to_owned();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    if slug.is_empty() {
        "ruviz-3d-plot.png".to_owned()
    } else {
        format!("{slug}.png")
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

fn valid_fixed(width: f32, height: f32) -> Sizing {
    Sizing::Fixed {
        width: if width.is_finite() && width > 0.0 {
            width
        } else {
            1.0
        },
        height: if height.is_finite() && height > 0.0 {
            height
        } else {
            1.0
        },
    }
}

fn finite_dimension(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        1.0
    }
}

fn viewport_point((x, y): (f64, f64)) -> ViewportPoint {
    ViewportPoint::new(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruviz::data::observable::Observable;
    use ruviz::prelude::Plot;

    /// Deterministic software renderer for widget tests.
    ///
    /// The dev-dependency enables `wgpu`, so `iced::Renderer` is the fallback
    /// renderer. Requesting the `tiny-skia` backend by name makes the wgpu
    /// branch decline before it touches a GPU adapter.
    fn test_renderer() -> iced::Renderer {
        use iced::advanced::renderer::Headless;

        futures::executor::block_on(iced::Renderer::new(
            iced::Font::default(),
            iced::Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("tiny-skia test renderer")
    }

    fn task_output(task: Task<Message>) -> Message {
        let mut actions =
            iced_runtime::task::into_stream(task).expect("test task should produce one message");
        let renderer = test_renderer();
        futures::executor::block_on(async move {
            loop {
                match actions
                    .next()
                    .await
                    .expect("test task ended without output")
                {
                    iced_runtime::Action::Output(message) => return message,
                    iced_runtime::Action::Image(iced_runtime::image::Action::Allocate(
                        handle,
                        sender,
                    )) => {
                        let allocation =
                            iced::advanced::image::Renderer::load_image(&renderer, &handle);
                        let _ = sender.send(allocation);
                    }
                    action => panic!("unexpected Iced test action: {action:?}"),
                }
            }
        })
    }

    fn install_render_update(state: &mut PlotState, update: Update) {
        let rendered = task_output(update.into_task());
        let allocation = state.update(rendered);
        assert!(allocation.events().is_empty());
        let allocated = task_output(allocation.into_task());
        let installed = state.update(allocated);
        assert!(installed.events().is_empty());
        assert!(state.presented.is_some());
        assert!(
            state
                .presented_stamp
                .is_some_and(|stamp| state.session.is_render_stamp_current(stamp))
        );
    }

    fn layered_state() -> PlotState {
        PlotState::interactive(Plot::new().line(&[0.0, 1.0, 2.0], &[0.0, 1.0, 4.0]))
            .fixed_pixels(320.0, 240.0)
    }

    fn layered_target() -> ImageTarget {
        ImageTarget {
            size_px: (320, 240),
            scale_factor: 1.0,
            time_seconds: 0.0,
        }
    }

    fn show_tooltip(state: &PlotState) {
        state.session.apply_input(PlotInputEvent::ShowTooltip {
            content: "layered".to_owned(),
            position_px: ViewportPoint::new(120.0, 80.0),
        });
    }

    #[test]
    fn overlay_only_redraw_reuses_the_base_allocation_and_stacks_the_overlay() {
        let mut state = layered_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        let base_id = state.presented.as_ref().unwrap().handle().id();
        assert!(
            state.presented.as_ref().unwrap().overlay.is_none(),
            "an idle plot must not present an overlay layer"
        );

        show_tooltip(&state);
        let update = state.update(Message(MessageKind::Changed2D));
        install_render_update(&mut state, update);

        let presented = state.presented.as_ref().unwrap();
        assert_eq!(
            presented.handle().id(),
            base_id,
            "an overlay-only redraw must reuse the base allocation instead of re-uploading it"
        );
        assert!(
            presented.overlay.is_some(),
            "the overlay must be presented as its own stacked layer"
        );

        // A base change must still replace the base allocation.
        state.session.apply_input(PlotInputEvent::Zoom {
            factor: 2.0,
            center_px: ViewportPoint::new(160.0, 120.0),
        });
        state.note_direct_change();
        let update = Update::task(state.queue_render());
        install_render_update(&mut state, update);
        assert_ne!(state.presented.as_ref().unwrap().handle().id(), base_id);
    }

    #[test]
    fn export_composes_the_presented_layers_like_the_composed_render_path() {
        let mut state = layered_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        show_tooltip(&state);
        let update = state.update(Message(MessageKind::Changed2D));
        install_render_update(&mut state, update);
        assert!(state.presented.as_ref().unwrap().overlay.is_some());

        let image = state
            .snapshot()
            .expect("presented layers must be exportable")
            .into_image()
            .expect("presented layers must compose");
        let composed = state
            .session
            .render_to_image_stamped(layered_target())
            .expect("composed reference frame");
        assert_eq!(
            (image.width, image.height),
            (composed.frame.image.width, composed.frame.image.height)
        );
        assert_eq!(
            image.pixels, composed.frame.image.pixels,
            "Save PNG and Copy image must still see the flattened frame"
        );
    }

    #[test]
    fn snapshots_share_pixels_and_remain_valid_after_state_is_dropped() {
        let mut state = layered_state();
        assert!(state.snapshot().is_none());
        assert!(!state.is_frame_current());
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        assert!(state.is_frame_current());

        let snapshot = state.snapshot().expect("presented snapshot");
        assert_eq!(snapshot.size_px(), (320, 240));
        let original_pixels = match state.presented.as_ref().unwrap().handle() {
            iced::widget::image::Handle::Rgba { pixels, .. } => pixels,
            _ => panic!("expected RGBA pixels"),
        };
        let captured_pixels = match &snapshot.source.base {
            iced::widget::image::Handle::Rgba { pixels, .. } => pixels,
            _ => panic!("expected RGBA snapshot"),
        };
        assert_eq!(original_pixels.as_ptr(), captured_pixels.as_ptr());
        let expected = original_pixels.to_vec();

        let _ = state.set_plot(Plot::new().line(&[0.0, 1.0], &[1.0, 0.0]));
        assert!(!state.is_frame_current());
        drop(state);
        assert_eq!(snapshot.into_image().unwrap().pixels, expected);
    }

    #[test]
    fn frame_currency_tracks_session_changes_and_overlay_installation() {
        let mut state = layered_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        assert!(state.is_frame_current());

        show_tooltip(&state);
        assert!(!state.is_frame_current());
        let update = state.update(Message(MessageKind::Changed2D));
        install_render_update(&mut state, update);
        assert!(state.is_frame_current());
    }

    #[test]
    fn coalesced_hover_replays_the_newest_position_on_the_next_current_frame() {
        let mut state = layered_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);

        // A render is in flight, so the widget only reports positions.
        let pending = Update::task(state.queue_render());
        let stale = state.handle_widget_event(WidgetEvent::HoverCoalesced {
            position_px: (100.0, 90.0),
        });
        assert!(
            stale.events().is_empty(),
            "a coalesced hover must not derive events from stale geometry"
        );
        let newest = state.handle_widget_event(WidgetEvent::HoverCoalesced {
            position_px: (150.0, 120.0),
        });
        assert!(newest.events().is_empty());
        assert!(state.cursor_px.is_none());

        let rendered = task_output(pending.into_task());
        let allocation = state.update(rendered);
        let allocated = task_output(allocation.into_task());
        let installed = state.update(allocated);

        let cursor = state
            .cursor_px
            .expect("the coalesced hover must be applied");
        assert_eq!(
            (cursor.x, cursor.y),
            (150.0, 120.0),
            "the newest coalesced position must win over the one that arrived first"
        );
        assert!(matches!(installed.event(), Some(Event::Hovered2D(_))));
        assert!(state.pending_hover.is_none());
    }

    #[test]
    fn fixed_size_is_sanitized() {
        let state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]))
            .fixed(f32::NAN, -10.0);
        assert_eq!(
            state.sizing(),
            Sizing::Fixed {
                width: 1.0,
                height: 1.0
            }
        );
    }

    #[test]
    fn keep_view_restores_customized_visible_bounds_on_replacement() {
        let mut state =
            PlotState::interactive(Plot::new().line(&[0.0, 1.0, 2.0], &[0.0, 1.0, 4.0]));
        state
            .session
            .render_to_image(ImageTarget {
                size_px: (400, 300),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        state.session.apply_input(PlotInputEvent::Zoom {
            factor: 2.0,
            center_px: ViewportPoint::new(200.0, 150.0),
        });
        let visible = state.session.view_bounds_snapshot().visible_bounds;
        let _ = state.set_plot_keep_view(Plot::new().line(&[0.0, 1.0, 2.0], &[2.0, 3.0, 4.0]));
        state
            .session
            .render_to_image(ImageTarget {
                size_px: (400, 300),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        let restored = state.session.view_bounds_snapshot().visible_bounds;
        assert!((restored.min.x - visible.min.x).abs() < 1e-12);
        assert!((restored.min.y - visible.min.y).abs() < 1e-12);
        assert!((restored.max.x - visible.max.x).abs() < 1e-12);
        assert!((restored.max.y - visible.max.y).abs() < 1e-12);
    }

    #[test]
    fn keep_view_uses_replacement_bounds_when_old_view_is_untouched() {
        let mut state = PlotState::interactive(
            Plot::new()
                .line(&[0.0, 10.0], &[0.0, 10.0])
                .xlim(0.0, 10.0)
                .ylim(0.0, 10.0),
        );
        let old_base = state.session.view_bounds_snapshot().base_bounds;
        let replacement = Plot::new()
            .line(&[100.0, 200.0], &[-5.0, 5.0])
            .xlim(100.0, 200.0)
            .ylim(-5.0, 5.0);

        let _ = state.set_plot_keep_view(replacement);
        state
            .session
            .render_to_image(ImageTarget {
                size_px: (400, 300),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        let replacement_view = state.session.view_bounds_snapshot();
        assert_eq!(
            replacement_view.visible_bounds,
            replacement_view.base_bounds
        );
        assert_ne!(replacement_view.base_bounds, old_base);
    }

    #[test]
    fn release_outside_cancels_retained_drag() {
        let mut state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]));
        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (20.0, 20.0),
            button: PointerButton::Left,
        });
        assert!(state.drag.is_some());
        let update = state.handle_widget_event(WidgetEvent::CancelDrag);
        assert!(matches!(update.event(), Some(Event::DragCancelled)));
        assert!(state.drag.is_none());
    }

    #[test]
    fn two_d_captured_pan_continues_until_release_while_redraw_is_pending() {
        let mut state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]));
        state
            .session
            .render_to_image(ImageTarget {
                size_px: (320, 240),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (20.0, 20.0),
            button: PointerButton::Left,
        });
        let first = state.handle_widget_event(WidgetEvent::PointerMoved(Some((40.0, 30.0))));
        let after_first = state.session.view_bounds_snapshot().visible_bounds;
        assert!(matches!(first.event(), Some(Event::ViewChanged)));

        let second = state.handle_widget_event(WidgetEvent::PointerMoved(Some((55.0, 45.0))));
        assert!(matches!(second.event(), Some(Event::ViewChanged)));
        assert_ne!(
            state.session.view_bounds_snapshot().visible_bounds,
            after_first
        );

        let _ = state.handle_widget_event(WidgetEvent::PointerReleased {
            position_px: (55.0, 45.0),
            button: PointerButton::Left,
        });
        assert!(state.drag.is_none());
    }

    #[test]
    fn escape_and_mismatched_release_cancel_right_brush_state() {
        let mut state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]));
        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (20.0, 20.0),
            button: PointerButton::Right,
        });
        assert!(state.session.cancel_interaction());

        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (20.0, 20.0),
            button: PointerButton::Right,
        });
        let update = state.handle_widget_event(WidgetEvent::Escape);
        assert!(matches!(update.event(), Some(Event::DragCancelled)));
        assert!(!state.session.cancel_interaction());

        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (20.0, 20.0),
            button: PointerButton::Right,
        });
        let update = state.handle_widget_event(WidgetEvent::PointerReleased {
            position_px: (20.0, 20.0),
            button: PointerButton::Left,
        });
        assert!(matches!(update.event(), Some(Event::DragCancelled)));
        assert!(!state.session.cancel_interaction());
    }

    #[test]
    fn static_state_ignores_interaction() {
        let mut state = PlotState::static_view(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]));
        assert!(!state.interaction_enabled());
        let before = state.session.change_revision();
        let _ = state.handle_widget_event(WidgetEvent::Wheel {
            position_px: (100.0, 100.0),
            delta_y: 120.0,
        });
        assert_eq!(state.session.change_revision(), before);

        let toggled = state.context_menu_action(PlotContextMenuAction::ToggleInteraction);
        assert!(state.interaction_enabled());
        assert!(matches!(
            toggled.event(),
            Some(Event::InteractionToggled(true))
        ));
        let wheel = state.handle_widget_event(WidgetEvent::Wheel {
            position_px: (100.0, 100.0),
            delta_y: 120.0,
        });
        assert!(matches!(wheel.event(), Some(Event::ViewChanged)));
    }

    #[test]
    fn two_d_reset_and_fit_context_actions_restore_natural_bounds() {
        for action in [
            PlotContextMenuAction::ResetView,
            PlotContextMenuAction::FitToContent,
        ] {
            let mut state =
                PlotState::interactive(Plot::new().line(&[0.0, 1.0, 2.0], &[0.0, 1.0, 4.0]));
            state
                .session
                .render_to_image(ImageTarget {
                    size_px: (320, 240),
                    scale_factor: 1.0,
                    time_seconds: 0.0,
                })
                .unwrap();
            let natural = state.session.view_bounds_snapshot().base_bounds;
            state.session.apply_input(PlotInputEvent::Zoom {
                factor: 2.0,
                center_px: ViewportPoint::new(160.0, 120.0),
            });
            assert_ne!(state.session.view_bounds_snapshot().visible_bounds, natural);

            let update = state.context_menu_action(action);
            assert_eq!(state.session.view_bounds_snapshot().visible_bounds, natural);
            assert!(matches!(
                (action, update.event()),
                (PlotContextMenuAction::ResetView, Some(Event::ViewReset))
                    | (
                        PlotContextMenuAction::FitToContent,
                        Some(Event::ViewChanged)
                    )
            ));
        }
    }

    #[test]
    fn stale_pointer_leave_still_clears_hover_overlay() {
        let mut state = layered_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        let _ = state.handle_widget_event(WidgetEvent::PointerMoved(Some((160.0, 120.0))));
        state.session.invalidate();

        let update = state.handle_widget_event(WidgetEvent::PointerMoved(None));
        assert!(matches!(update.event(), Some(Event::Hovered2D(None))));
        assert!(state.drag.is_none());
    }

    #[test]
    fn idle_leave_and_unchanged_hover_do_not_schedule_renders() {
        let mut state = layered_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        let generation = state.scheduler.latest_generation();
        let revision = state.session.change_revision();

        assert!(state.pointer_moved(None).events().is_empty());
        // These positions are outside the axes, so there is no hit or hover
        // overlay to change even though the pointer is inside the image.
        let first = state.pointer_moved(Some((0.0, 0.0)));
        assert!(matches!(first.event(), Some(Event::Hovered2D(None))));
        let second = state.pointer_moved(Some((1.0, 1.0)));
        assert!(matches!(second.event(), Some(Event::Hovered2D(None))));
        let leave = state.pointer_moved(None);
        assert!(matches!(leave.event(), Some(Event::Hovered2D(None))));
        assert!(state.pointer_moved(None).events().is_empty());

        assert_eq!(state.scheduler.latest_generation(), generation);
        assert_eq!(state.session.change_revision(), revision);
        assert!(state.is_frame_current());
    }

    #[test]
    fn leaving_before_coalesced_hover_replays_discards_its_position() {
        let mut state = layered_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        let generation = state.scheduler.latest_generation();
        state.handle_widget_event(WidgetEvent::HoverCoalesced {
            position_px: (100.0, 90.0),
        });
        let leave = state.pointer_moved(None);
        assert!(leave.events().is_empty());
        assert!(state.pending_hover.is_none());
        assert!(state.cursor_px.is_none());
        assert_eq!(state.scheduler.latest_generation(), generation);
    }

    #[test]
    fn observable_change_wakes_schedules_and_installs_reactive_redraw() {
        let values = Observable::new(vec![0.0, 1.0]);
        let plot: Plot = Plot::new()
            .line_source(vec![0.0, 1.0], values.clone())
            .into();
        let mut state = PlotState::interactive(plot);
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        let initial_stamp = state.presented_stamp;
        let first_count = state.displayed_frame_info().unwrap().stats.frame_count;
        while state.wake.data.receiver.try_recv().is_ok() {}
        let previous_generation = state.scheduler.latest_generation();

        values.set(vec![2.0, 3.0]);
        state
            .wake
            .data
            .receiver
            .try_recv()
            .expect("observable change should wake the Iced subscription");
        let update = state.update(Message(MessageKind::Changed2D));
        assert!(!state.scheduler.is_idle());
        assert!(state.scheduler.latest_generation() > previous_generation);
        install_render_update(&mut state, update);

        assert_ne!(state.presented_stamp, initial_stamp);
        assert!(state.displayed_frame_info().unwrap().stats.frame_count > first_count);
    }

    #[test]
    fn independent_states_reject_cross_routed_completion_and_input() {
        let mut first = PlotState::interactive(
            Plot::new()
                .line(&[0.0, 1.0], &[0.0, 1.0])
                .xlim(0.0, 1.0)
                .ylim(0.0, 1.0),
        );
        let mut second = PlotState::interactive(
            Plot::new()
                .line(&[10.0, 20.0], &[10.0, 20.0])
                .xlim(10.0, 20.0)
                .ylim(10.0, 20.0),
        );
        let first_initial = first.request_render();
        install_render_update(&mut first, first_initial);
        let second_initial = second.request_render();
        install_render_update(&mut second, second_initial);
        let second_stamp = second.presented_stamp;
        let second_bounds = second.session.view_bounds_snapshot().visible_bounds;

        let first_update = first.handle_widget_event(WidgetEvent::Wheel {
            position_px: (320.0, 240.0),
            delta_y: 80.0,
        });
        assert_eq!(
            second.session.view_bounds_snapshot().visible_bounds,
            second_bounds
        );
        let rendered_for_first = task_output(first_update.into_task());
        assert!(
            second
                .update(rendered_for_first.clone())
                .events()
                .is_empty()
        );
        assert_eq!(second.presented_stamp, second_stamp);

        let allocation_for_first = first.update(rendered_for_first);
        let allocated_for_first = task_output(allocation_for_first.into_task());
        assert!(
            second
                .update(allocated_for_first.clone())
                .events()
                .is_empty()
        );
        assert_eq!(second.presented_stamp, second_stamp);
        assert!(first.update(allocated_for_first).events().is_empty());
        assert_ne!(first.presented_stamp, second.presented_stamp);
    }

    #[test]
    fn iced_scheduler_coalesces_replacement_and_resize_to_newest_request() {
        let mut scheduler = LatestRequestScheduler::default();
        let revision = PlotState::static_view(Plot::new())
            .session
            .change_revision();
        let first_incarnation = StateIncarnation::new();
        let second_incarnation = StateIncarnation::new();
        let newest_incarnation = StateIncarnation::new();
        let first = scheduler
            .request(RenderRequest2D {
                incarnation: first_incarnation,
                change_revision: revision,
                size_px: (320, 240),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        assert!(
            scheduler
                .request(RenderRequest2D {
                    incarnation: second_incarnation,
                    change_revision: revision,
                    size_px: (400, 300),
                    scale_factor: 1.25,
                    time_seconds: 0.0,
                })
                .is_none()
        );
        assert!(
            scheduler
                .request(RenderRequest2D {
                    incarnation: newest_incarnation.clone(),
                    change_revision: revision,
                    size_px: (800, 600),
                    scale_factor: 2.0,
                    time_seconds: 1.0,
                })
                .is_none()
        );

        let completion = scheduler.complete(first.id()).unwrap();
        assert!(!completion.install);
        let newest = completion.next.unwrap();
        assert_eq!(newest.request().incarnation, newest_incarnation);
        assert_eq!(newest.request().size_px, (800, 600));
        assert_eq!(newest.request().scale_factor, 2.0);
        assert_eq!(newest.request().time_seconds, 1.0);
        assert!(scheduler.complete(newest.id()).unwrap().install);
    }

    #[test]
    fn duplicate_allocation_emission_is_ignored_without_aliasing_incarnations() {
        let mut state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]));
        let current = state.incarnation.clone();
        assert_eq!(current, state.incarnation);
        assert_ne!(current, StateIncarnation::new());

        let mut scheduler = LatestRequestScheduler::default();
        let request = scheduler
            .request(RenderRequest2D {
                incarnation: current.clone(),
                change_revision: state.session.change_revision(),
                size_px: (1, 1),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        let update = state.complete_allocation(
            current,
            request.id(),
            None,
            vec![(
                LayerRole::Base,
                Err("duplicate completion must be ignored".to_owned()),
            )],
        );
        assert!(update.events().is_empty());
    }

    #[test]
    fn obsolete_reactive_render_error_is_suppressed_by_request_revision() {
        let mut state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]));
        let request_revision = state.session.change_revision();
        let _render = state.request_render();
        let request_id = state.active_render.as_ref().unwrap().id.clone();

        state.session.invalidate();
        assert_ne!(state.session.change_revision(), request_revision);
        let update = state.complete_render(
            state.incarnation.clone(),
            request_id,
            request_revision,
            Err(PlottingError::RenderError(
                "obsolete reactive render failure".to_owned(),
            )),
        );
        assert!(update.events().is_empty());
        assert!(state.scheduler.is_idle());
    }

    fn streaming_state() -> (PlotState, Observable<Vec<f64>>) {
        let values = Observable::new(vec![0.0, 1.0]);
        let plot: Plot = Plot::new()
            .line_source(vec![0.0, 1.0], values.clone())
            .xlim(0.0, 1.0)
            .ylim(0.0, 4.0)
            .into();
        (
            PlotState::interactive(plot).fixed_pixels(160.0, 120.0),
            values,
        )
    }

    fn assert_no_work(update: Update) {
        assert!(update.events().is_empty());
        if let Some(mut actions) = iced_runtime::task::into_stream(update.into_task()) {
            assert!(futures::executor::block_on(actions.next()).is_none());
        }
    }

    #[test]
    fn data_churn_keeps_one_render_or_allocation_in_flight_and_catches_up() {
        let (mut state, values) = streaming_state();
        let initial = state.request_render();
        let rendered = task_output(initial.into_task());
        let first_id = state.active_render.as_ref().unwrap().id.clone();

        // A newer request must not discard this coherent render before upload.
        values.set(vec![1.0, 2.0]);
        assert_no_work(state.update(Message(MessageKind::Changed2D)));
        let allocation = state.update(rendered);
        assert_eq!(state.active_render.as_ref().unwrap().id, first_id);
        assert_eq!(
            state.active_render.as_ref().unwrap().phase,
            RenderPhase2D::Allocating
        );
        assert!(!state.scheduler.is_idle());
        let allocated = task_output(allocation.into_task());

        // Churn throughout allocation still occupies just the same slot and
        // replaces the pending request with the newest data revision.
        for offset in [2.0, 3.0] {
            values.set(vec![offset, offset + 1.0]);
            assert_no_work(state.update(Message(MessageKind::Changed2D)));
            assert_eq!(state.active_render.as_ref().unwrap().id, first_id);
        }
        assert_eq!(state.scheduler.dropped_requests(), 2);

        let catch_up = state.update(allocated);
        assert!(catch_up.events().is_empty());
        assert!(
            state.presented.is_some(),
            "data churn must not starve presentation"
        );
        assert!(
            !state.is_frame_current(),
            "display acceptance must not relax input currency"
        );
        let first_frame = state.displayed_frame_info().unwrap().stats.frame_count;
        let first_pixels = state.snapshot().unwrap().into_image().unwrap().pixels;
        assert_eq!(
            state.active_render.as_ref().unwrap().phase,
            RenderPhase2D::Rendering
        );
        assert_ne!(state.active_render.as_ref().unwrap().id, first_id);

        install_render_update(&mut state, catch_up);
        assert!(state.is_frame_current());
        assert!(state.scheduler.is_idle());
        assert!(state.active_render.is_none());
        assert!(state.displayed_frame_info().unwrap().stats.frame_count > first_frame);
        assert_ne!(
            state.snapshot().unwrap().into_image().unwrap().pixels,
            first_pixels
        );
    }

    #[test]
    fn redraw_upload_is_once_per_request_and_reuses_the_base_for_overlays() {
        let renderer = test_renderer();
        let mut state = layered_state().upload_mode(UploadMode::OnRedraw);
        let rendered = task_output(state.request_render().into_task());
        assert_no_work(state.update(rendered));
        assert!(state.displayed_frame_info().is_none());
        let upload = state.redraw_upload.clone().unwrap();
        let allocated = upload.allocate(&renderer).unwrap();
        assert!(upload.allocate(&renderer).is_none());
        assert!(state.snapshot().is_none());
        assert_no_work(state.update(allocated));
        assert!(state.redraw_upload.is_none());
        let initial = state.displayed_frame_info().unwrap();
        assert_eq!(initial.size_px, (320, 240));
        let base_id = state.presented.as_ref().unwrap().handle().id();

        show_tooltip(&state);
        let rendered = task_output(state.request_render().into_task());
        assert_no_work(state.update(rendered));
        assert_eq!(state.displayed_frame_info().unwrap(), initial);
        let upload = state.redraw_upload.clone().unwrap();
        assert!(matches!(upload.prepared.base, LayerUpload::Reuse(_)));
        assert_no_work(state.update(upload.allocate(&renderer).unwrap()));
        let annotated = state.displayed_frame_info().unwrap();
        assert_eq!(annotated.base_generation, initial.base_generation);
        assert!(annotated.stats.frame_count > initial.stats.frame_count);
        assert_eq!(state.presented.as_ref().unwrap().handle().id(), base_id);
        assert!(state.presented.as_ref().unwrap().overlay.is_some());
        assert!(state.is_frame_current());
    }

    #[test]
    fn redraw_upload_rejects_old_widget_messages_after_resize_or_replacement() {
        let renderer = test_renderer();
        for resize in [true, false] {
            let mut state = layered_state().upload_mode(UploadMode::OnRedraw);
            let rendered = task_output(state.request_render().into_task());
            assert_no_work(state.update(rendered));
            let old = state.redraw_upload.clone().unwrap();
            // The first widget may be hidden and never get its redraw.
            let replacement = if resize {
                state.handle_widget_event(WidgetEvent::BoundsChanged {
                    logical_size: (400.0, 260.0),
                })
            } else {
                state.set_plot(Plot::new().line(&[0.0, 1.0], &[1.0, 0.0]))
            };
            let rendered = task_output(replacement.into_task());
            assert_no_work(state.update(rendered));
            let current = state.redraw_upload.clone().unwrap();
            assert_ne!(current.request_id, old.request_id);
            assert_no_work(state.update(old.allocate(&renderer).unwrap()));
            assert!(state.snapshot().is_none());
            assert_no_work(state.update(current.allocate(&renderer).unwrap()));
            assert_eq!(
                state.snapshot().unwrap().size_px(),
                if resize { (400, 260) } else { (320, 240) }
            );
            assert!(state.scheduler.is_idle());
            assert!(state.is_frame_current());
        }
    }

    #[test]
    fn redraw_upload_displays_progress_under_churn_and_catches_up() {
        let (state, values) = streaming_state();
        let mut state = state.upload_mode(UploadMode::OnRedraw);
        let renderer = test_renderer();
        let rendered = task_output(state.request_render().into_task());
        assert_no_work(state.update(rendered));
        let first = state.redraw_upload.clone().unwrap();
        for offset in [1.0, 2.0, 3.0] {
            values.set(vec![offset, offset + 1.0]);
            assert_no_work(state.update(Message(MessageKind::Changed2D)));
            assert!(Arc::ptr_eq(&first, state.redraw_upload.as_ref().unwrap()));
        }
        let next = state.update(first.allocate(&renderer).unwrap());
        let behind = state.displayed_frame_info().unwrap();
        assert!(!state.is_frame_current());
        assert_no_work(state.update(task_output(next.into_task())));
        let latest = state.redraw_upload.clone().unwrap();
        assert_no_work(state.update(latest.allocate(&renderer).unwrap()));
        assert!(state.is_frame_current());
        assert!(state.displayed_frame_info().unwrap().base_generation > behind.base_generation);
    }

    #[test]
    fn reactive_request_already_included_in_installed_frame_needs_no_second_render() {
        let (mut state, values) = streaming_state();
        let initial = state.request_render();
        values.set(vec![2.0, 3.0]);
        assert_no_work(state.update(Message(MessageKind::Changed2D)));
        // Poll the first worker only after queuing the notification: its data
        // snapshot already contains exactly the revision requested by both.
        let rendered = task_output(initial.into_task());
        let allocation = state.update(rendered);
        let allocated = task_output(allocation.into_task());
        assert_no_work(state.update(allocated));
        assert!(state.is_frame_current());
        assert!(state.scheduler.is_idle());
        assert!(state.active_render.is_none());
    }

    #[test]
    fn resize_during_allocation_rejects_old_pixels_before_session_resize() {
        let mut state = layered_state();
        let initial = state.request_render();
        let rendered = task_output(initial.into_task());
        let allocation = state.update(rendered);
        let allocated = task_output(allocation.into_task());
        let old_stamp = match &allocated.0 {
            MessageKind::Allocated2D {
                layers: Some(layers),
                ..
            } => layers.render_stamp(),
            _ => panic!("expected an allocated frame"),
        };
        assert_no_work(state.handle_widget_event(WidgetEvent::BoundsChanged {
            logical_size: (400.0, 260.0),
        }));
        assert!(
            state.session.can_present_render_stamp(old_stamp),
            "the core has not seen the queued resize yet"
        );

        let replacement = state.update(allocated);
        assert!(state.presented.is_none());
        install_render_update(&mut state, replacement);
        assert_eq!(state.snapshot().unwrap().size_px(), (400, 260));
        assert!(state.is_frame_current());
    }

    #[test]
    fn scale_time_and_replacement_reject_completed_render_before_allocation() {
        let changes: [fn(&mut PlotState) -> Update; 3] = [
            |state| state.handle_widget_event(WidgetEvent::ScaleFactorChanged(1.25)),
            |state| state.set_time(1.0),
            |state| state.set_plot(Plot::new().line(&[0.0, 1.0], &[3.0, 2.0])),
        ];
        for change in changes {
            let mut state = layered_state();
            let initial = state.request_render();
            let rendered = task_output(initial.into_task());
            assert_no_work(change(&mut state));
            let replacement = state.update(rendered);
            assert_eq!(
                state.active_render.as_ref().unwrap().phase,
                RenderPhase2D::Rendering,
                "a stale target must advance to the queued render without allocating"
            );
            assert!(state.presented.is_none());
            install_render_update(&mut state, replacement);
            assert!(state.is_frame_current());
        }
    }

    #[test]
    fn render_and_allocation_replays_cannot_release_or_replace_another_request() {
        let mut state = layered_state();
        let initial = state.request_render();
        let rendered = task_output(initial.into_task());
        let premature = match &rendered.0 {
            MessageKind::Rendered2D {
                incarnation,
                request_id,
                result: Ok(prepared),
                ..
            } => task_output(image_allocation_2d_task(
                incarnation.clone(),
                request_id.clone(),
                prepared.clone(),
            )),
            _ => panic!("expected a completed render"),
        };
        assert_no_work(state.update(premature));
        assert_eq!(
            state.active_render.as_ref().unwrap().phase,
            RenderPhase2D::Rendering
        );

        let allocation = state.update(rendered.clone());
        assert_no_work(state.update(rendered));
        assert_eq!(
            state.active_render.as_ref().unwrap().phase,
            RenderPhase2D::Allocating
        );
        let allocated = task_output(allocation.into_task());
        assert_no_work(state.request_render());
        assert_no_work(state.update(allocated.clone()));
        assert!(state.active_render.is_none());
        assert!(state.scheduler.is_idle());
        let presented_id = state.presented.as_ref().unwrap().handle().id();
        assert_no_work(state.update(allocated.clone()));
        assert_eq!(
            state.presented.as_ref().unwrap().handle().id(),
            presented_id
        );

        let next_render = state.request_render();
        let next_id = state.active_render.as_ref().unwrap().id.clone();
        assert_no_work(state.update(allocated.clone()));
        assert_eq!(state.active_render.as_ref().unwrap().id, next_id);
        install_render_update(&mut state, next_render);
        let stats = state.displayed_frame_info().unwrap().stats.frame_count;
        assert_no_work(state.update(allocated));
        assert!(state.scheduler.is_idle());
        assert_eq!(
            state.displayed_frame_info().unwrap().stats.frame_count,
            stats
        );
    }

    #[test]
    fn data_lag_does_not_replay_pending_hover_until_final_current_frame() {
        let (mut state, values) = streaming_state();
        let initial = state.request_render();
        let rendered = task_output(initial.into_task());
        let allocation = state.update(rendered);
        let allocated = task_output(allocation.into_task());
        let position = ViewportPoint::new(80.0, 60.0);
        state.pending_hover = Some(position);
        values.set(vec![2.0, 3.0]);
        assert_no_work(state.update(Message(MessageKind::Changed2D)));

        let next = state.update(allocated);
        assert!(next.events().is_empty());
        assert!(!state.is_frame_current());
        assert_eq!(state.pending_hover, Some(position));
        assert!(state.cursor_px.is_none());
        let rendered = task_output(next.into_task());
        let allocation = state.update(rendered);
        let allocated = task_output(allocation.into_task());
        let current = state.update(allocated);
        assert!(matches!(current.event(), Some(Event::Hovered2D(_))));
        assert!(state.pending_hover.is_none());
        assert_eq!(state.cursor_px, Some(position));
    }

    #[test]
    fn allocation_errors_release_the_slot_and_report_coherent_frames_despite_newer_data() {
        for newer_data in [false, true] {
            let (mut state, values) = streaming_state();
            let initial = state.request_render();
            let rendered = task_output(initial.into_task());
            let (incarnation, request_id, layers) = match &rendered.0 {
                MessageKind::Rendered2D {
                    incarnation,
                    request_id,
                    result: Ok(prepared),
                    ..
                } => (
                    incarnation.clone(),
                    request_id.clone(),
                    prepared.layers.clone(),
                ),
                _ => panic!("expected a completed render"),
            };
            let _allocation = state.update(rendered);
            if newer_data {
                values.set(vec![2.0, 3.0]);
                assert_no_work(state.update(Message(MessageKind::Changed2D)));
            }
            let completed = state.complete_allocation(
                incarnation,
                request_id,
                Some(layers),
                vec![(LayerRole::Base, Err("upload failed".to_owned()))],
            );
            assert!(state.presented.is_none());
            assert!(matches!(completed.event(), Some(Event::Error(_))));
            if newer_data {
                let (task, _) = completed.into_parts();
                install_render_update(&mut state, Update::task(task));
            }
            assert!(state.scheduler.is_idle());
            assert!(state.active_render.is_none());
        }
    }

    #[test]
    fn reactive_stream_keeps_navigation_available_but_point_queries_strict() {
        let (mut state, values) = streaming_state();
        let initial = state.request_render();
        install_render_update(&mut state, initial);
        assert!(state.is_navigation_current());
        values.set(vec![1.0, 2.0]);
        assert!(!state.is_frame_current());
        assert!(state.is_navigation_current());
        assert_no_work(state.pointer_moved(Some((80.0, 60.0))));
        let revision = state.session.change_revision();
        assert_no_work(state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (80.0, 60.0),
            button: PointerButton::Left,
        }));
        assert_no_work(state.handle_widget_event(WidgetEvent::PointerReleased {
            position_px: (80.0, 60.0),
            button: PointerButton::Left,
        }));
        assert_eq!(
            state.session.change_revision(),
            revision,
            "a click on lagging data must not select or hit-test it"
        );
        assert!(state.drag.is_none());

        let before = state.session.view_bounds_snapshot().visible_bounds;
        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (80.0, 60.0),
            button: PointerButton::Left,
        });
        let pan = state.pointer_moved(Some((90.0, 65.0)));
        assert!(matches!(pan.event(), Some(Event::ViewChanged)));
        assert_ne!(state.session.view_bounds_snapshot().visible_bounds, before);
        assert!(
            !state.is_navigation_current(),
            "a changed viewport must invalidate navigation geometry"
        );
    }

    #[test]
    fn navigation_currency_rejects_stale_size_scale_time_and_plot() {
        let changes: [fn(&mut PlotState); 5] = [
            |state| {
                let _ = state.handle_widget_event(WidgetEvent::BoundsChanged {
                    logical_size: (180.0, 120.0),
                });
            },
            |state| {
                let _ = state.handle_widget_event(WidgetEvent::ScaleFactorChanged(1.25));
            },
            |state| {
                let _ = state.set_time(1.0);
            },
            |state| {
                let _ = state.set_plot(Plot::new().line(&[0.0, 1.0], &[1.0, 0.0]));
            },
            |state| state.session.invalidate(),
        ];
        for change in changes {
            let (mut state, values) = streaming_state();
            let initial = state.request_render();
            install_render_update(&mut state, initial);
            values.set(vec![1.0, 2.0]);
            assert!(state.is_navigation_current());
            change(&mut state);
            assert!(!state.is_navigation_current());
        }
    }

    #[test]
    fn genuine_render_failure_is_reported_while_reactive_requests_are_queued() {
        let (mut state, values) = streaming_state();
        let _initial = state.request_render();
        let active = state.active_render.as_ref().unwrap();
        let request_id = active.id.clone();
        let revision = active.request.change_revision;
        values.set(vec![1.0, 2.0]);
        assert_no_work(state.update(Message(MessageKind::Changed2D)));
        let failed = state.complete_render(
            state.incarnation.clone(),
            request_id,
            revision,
            Err(PlottingError::RenderError(
                "reactive render failure".to_owned(),
            )),
        );
        assert!(matches!(failed.event(), Some(Event::Error(_))));
        let (task, _) = failed.into_parts();
        install_render_update(&mut state, Update::task(task));
        assert!(state.scheduler.is_idle());
    }

    #[test]
    fn initial_target_sync_does_not_suppress_a_real_render_failure() {
        let invalid = Arc::new(AtomicBool::new(false));
        let source_flag = Arc::clone(&invalid);
        let source = ruviz::data::signal::of(move |_| {
            if source_flag.load(Ordering::Relaxed) {
                vec![0.0]
            } else {
                vec![0.0, 1.0]
            }
        });
        let plot: Plot = Plot::new().line_source(vec![0.0, 1.0], source).into();
        let mut state = PlotState::interactive(plot).fixed_pixels(160.0, 120.0);
        invalid.store(true, Ordering::Relaxed);
        let initial = state.request_render();
        let rendered = task_output(initial.into_task());
        let failed = state.update(rendered);
        assert!(
            matches!(failed.event(), Some(Event::Error(_))),
            "the initial resize must not hide a source-length failure"
        );
        assert!(state.scheduler.is_idle());
        assert!(state.active_render.is_none());
    }

    #[test]
    fn render_worker_panic_completes_and_releases_its_slot_for_recovery() {
        let panic_once = Arc::new(AtomicBool::new(false));
        let source_flag = Arc::clone(&panic_once);
        let source = ruviz::data::signal::of(move |_| {
            assert!(
                !source_flag.swap(false, Ordering::Relaxed),
                "test render panic"
            );
            vec![0.0, 1.0]
        });
        let plot: Plot = Plot::new().line_source(vec![0.0, 1.0], source).into();
        let mut state = PlotState::interactive(plot).fixed_pixels(160.0, 120.0);
        panic_once.store(true, Ordering::Relaxed);
        let initial = state.request_render();
        let rendered = task_output(initial.into_task());
        assert!(matches!(&rendered.0, MessageKind::Rendered2D {
            result: Err(PlottingError::RenderError(message)), ..
        } if message.contains("test render panic")));
        let _failed = state.update(rendered);
        assert!(state.scheduler.is_idle());
        assert!(state.active_render.is_none());
        let recovery = state.request_render();
        install_render_update(&mut state, recovery);
        assert!(state.is_frame_current());
    }

    #[test]
    fn viewport_change_during_allocation_still_rejects_old_geometry() {
        let mut state = layered_state();
        let initial = state.request_render();
        let rendered = task_output(initial.into_task());
        let allocation = state.update(rendered);
        let allocated = task_output(allocation.into_task());
        state.session.apply_input(PlotInputEvent::Zoom {
            factor: 2.0,
            center_px: ViewportPoint::new(160.0, 120.0),
        });
        assert_no_work(state.request_render());
        let replacement = state.update(allocated);
        assert!(state.presented.is_none());
        install_render_update(&mut state, replacement);
        assert!(state.is_frame_current());
    }

    #[test]
    fn replacement_session_rejects_old_render_stamp_before_allocation() {
        let mut state = PlotState::interactive(Plot::new().line(&[0.0, 1.0], &[0.0, 1.0]));
        let old_frame = state
            .session
            .render_to_image_stamped(ImageTarget {
                size_px: (320, 240),
                scale_factor: 1.0,
                time_seconds: 0.0,
            })
            .unwrap();
        assert!(
            state
                .session
                .is_render_stamp_current(old_frame.render_stamp())
        );
        let old_incarnation = state.incarnation.clone();
        let _ = state.set_plot(Plot::new().line(&[0.0, 1.0], &[2.0, 3.0]));
        assert_ne!(state.incarnation, old_incarnation);
        assert!(
            !state
                .session
                .is_render_stamp_current(old_frame.render_stamp())
        );
    }

    #[test]
    fn opaque_iced_upload_and_snapshot_share_native_rendered_pixels() {
        let mut state = layered_state();
        let update = state.request_render();
        install_render_update(&mut state, update);
        let (layer, _) = state.presented_layers.base.as_ref().unwrap();
        assert_eq!(layer.alpha_mode(), ruviz::core::AlphaMode::Premultiplied);
        assert!(!layer.has_straight_view());
        let pointer = layer.pixels().as_ptr();
        let snapshot = state.snapshot().unwrap();
        let (_, _, pixels) = crate::rgba_parts(snapshot.source.base).unwrap();
        assert_eq!(pixels.as_ptr(), pointer);
        assert_eq!(pixels.as_ref(), layer.pixels());
        drop(state);
        assert_eq!(pixels.as_ptr(), pointer);
        assert!(pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn mixed_alpha_iced_upload_normalizes_the_entire_layer_once() {
        let layer = ruviz::core::RenderedLayer::from_premultiplied_pixels(
            3,
            1,
            vec![9, 2, 4, 255, 64, 32, 16, 128, 0, 0, 0, 0],
        );
        let (_, _, pixels) = crate::rgba_parts(crate::iced_handle(&layer)).unwrap();
        assert!(layer.has_straight_view());
        assert_eq!(pixels.as_ptr(), layer.image().pixels.as_ptr());
        assert_eq!(
            pixels.as_ref(),
            &[9, 2, 4, 255, 128, 64, 32, 128, 0, 0, 0, 0]
        );
        assert_eq!(layer.pixels()[4..8], [64, 32, 16, 128]);
    }

    #[test]
    fn raw_iced_handle_receives_canonical_straight_alpha() {
        let image = Arc::new(ruviz::core::Image::from_premultiplied_rgba(
            1,
            1,
            vec![64, 32, 16, 128],
        ));
        assert_eq!(image.alpha_mode(), ruviz::core::AlphaMode::Straight);
        let handle = crate::iced_handle(&ruviz::core::RenderedLayer::from_straight_image(image));
        match handle {
            iced::widget::image::Handle::Rgba {
                width,
                height,
                pixels,
                ..
            } => {
                assert_eq!((width, height), (1, 1));
                assert_eq!(pixels.as_ref(), &[128, 64, 32, 128]);
            }
            _ => panic!("expected raw RGBA handle"),
        }
    }

    #[cfg(feature = "3d")]
    #[test]
    fn three_d_prepared_frames_move_pixels_and_clone_without_copying() {
        let mut session = ruviz::scatter3d(&[0.0], &[0.0], &[0.0])
            .try_into_plot3d_session()
            .unwrap();
        let stamp = session.background_render_job().unwrap().stamp();
        let image = ruviz::core::Image::new(1, 1, vec![128, 64, 32, 128]);
        let original_pointer = image.pixels.as_ptr();
        let frame = Rendered3DFrame::new(ruviz::core::RenderedImage3D { image, stamp });
        let clone = frame.clone();
        for frame in [frame, clone] {
            assert_eq!(frame.size_px, (1, 1));
            assert_eq!(frame.source_alpha, ruviz::core::AlphaMode::Straight);
            let (_, _, pixels) = crate::rgba_parts(frame.handle).unwrap();
            assert_eq!(pixels.as_ptr(), original_pointer);
            assert_eq!(pixels.as_ref(), &[128, 64, 32, 128]);
        }
    }

    #[cfg(all(feature = "3d", not(feature = "3d-gpu")))]
    #[test]
    fn three_d_allocation_rejects_a_newer_request_for_the_same_view() {
        let mut state = Plot3DState::interactive(ruviz::scatter3d(&[0.0], &[0.0], &[0.0]))
            .unwrap()
            .fixed_pixels(64.0, 48.0);
        assert!(state.snapshot().is_none());
        assert!(!state.is_frame_current());
        let rendered = task_output(state.request_render().into_task());
        let allocated = task_output(state.update(rendered).into_task());
        let view = state.session.view_stamp();

        // A new request has a different generation even with identical view
        // geometry. The earlier image allocation must not install its frame.
        let _ = state.request_render();
        assert_eq!(state.session.view_stamp(), view);
        state.update(allocated);
        assert!(state.snapshot().is_none());
        assert!(!state.is_frame_current());
    }

    #[cfg(feature = "3d")]
    #[test]
    fn three_d_global_cancel_clears_core_drag() {
        let mut state =
            Plot3DState::interactive(ruviz::scatter3d(&[0.0, 1.0], &[0.0, 1.0], &[0.0, 1.0]))
                .unwrap();
        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (20.0, 20.0),
            button: PointerButton::Left,
        });
        assert!(state.session.is_drag_active());
        let update = state.handle_widget_event(WidgetEvent::CancelDrag);
        assert!(matches!(update.event(), Some(Event::DragCancelled)));
        assert!(!state.session.is_drag_active());
    }

    #[cfg(feature = "3d")]
    #[test]
    fn three_d_orbit_reports_camera_change_and_escape_cancels_active_drag() {
        let mut state =
            Plot3DState::interactive(ruviz::scatter3d(&[0.0, 1.0], &[0.0, 1.0], &[0.0, 1.0]))
                .unwrap();
        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (20.0, 20.0),
            button: PointerButton::Left,
        });
        let update = state.handle_widget_event(WidgetEvent::PointerMoved(Some((40.0, 35.0))));
        assert!(matches!(update.event(), Some(Event::CameraChanged(_))));
        let after_first = state.session.camera_snapshot();
        let update = state.handle_widget_event(WidgetEvent::PointerMoved(Some((55.0, 45.0))));
        assert!(matches!(update.event(), Some(Event::CameraChanged(_))));
        assert_ne!(state.session.camera_snapshot().camera, after_first.camera);
        let _ = state.handle_widget_event(WidgetEvent::PointerReleased {
            position_px: (55.0, 45.0),
            button: PointerButton::Left,
        });
        assert!(!state.session.is_drag_active());

        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: (30.0, 30.0),
            button: PointerButton::Left,
        });
        let update = state.handle_widget_event(WidgetEvent::Escape);
        assert!(matches!(update.event(), Some(Event::DragCancelled)));
        assert!(!state.session.is_drag_active());
    }

    #[cfg(feature = "3d")]
    #[test]
    fn three_d_context_views_fit_and_reset_share_the_authoritative_camera() {
        let mut state =
            Plot3DState::interactive(ruviz::scatter3d(&[0.0, 1.0], &[0.0, 1.0], &[0.0, 1.0]))
                .unwrap();
        let initial = state.session.camera();

        let view_update = state.context_menu_action(PlotContextMenuAction::CameraView(
            ruviz::core::CameraView3D::Front,
        ));
        let front = state.session.camera();
        assert_eq!(front.get_azimuth_deg(), -90.0);
        assert_eq!(front.get_elevation_deg(), 0.0);
        assert!(matches!(view_update.event(), Some(Event::CameraChanged(_))));
        assert!(
            state
                .context_menu_action(PlotContextMenuAction::CameraView(
                    ruviz::core::CameraView3D::Front,
                ))
                .events()
                .is_empty(),
            "an already-active camera view must be a no-op"
        );

        state
            .session
            .set_camera(
                front
                    .zoom(3.0)
                    .look_at(ruviz::core::Point3D::new(0.2, 0.3, 0.4)),
            )
            .unwrap();
        let fit_update = state.context_menu_action(PlotContextMenuAction::FitToContent);
        let fitted = state.session.camera();
        assert_eq!(fitted.get_azimuth_deg(), front.get_azimuth_deg());
        assert_eq!(fitted.get_elevation_deg(), front.get_elevation_deg());
        assert_eq!(fitted.get_zoom(), 1.0);
        assert!(fitted.target().is_some());
        assert!(matches!(fit_update.event(), Some(Event::CameraChanged(_))));
        assert!(
            state
                .context_menu_action(PlotContextMenuAction::FitToContent)
                .events()
                .is_empty(),
            "fitting an already-fitted camera must be a no-op"
        );

        let reset_update = state.context_menu_action(PlotContextMenuAction::ResetView);
        assert_eq!(state.session.camera(), initial);
        assert!(matches!(reset_update.event(), Some(Event::CameraReset)));
        assert!(
            state
                .context_menu_action(PlotContextMenuAction::ResetView)
                .events()
                .is_empty(),
            "resetting an already-reset camera must be a no-op"
        );
    }

    #[cfg(feature = "3d")]
    #[test]
    fn three_d_pick_is_forwarded_as_adapter_event() {
        let mut state = Plot3DState::interactive(ruviz::scatter3d(&[0.0], &[0.0], &[0.0])).unwrap();
        let (width, height) = state.session.size_px();
        let mut hit_position = None;
        'outer: for y in (0..height).step_by(8) {
            for x in (0..width).step_by(8) {
                if state.session.pick(x as f32, y as f32).unwrap().is_some() {
                    hit_position = Some((f64::from(x), f64::from(y)));
                    break 'outer;
                }
            }
        }
        let hit_position = hit_position.expect("single origin point should be pickable");
        state.session.clear_pick();
        let _ = state.handle_widget_event(WidgetEvent::PointerPressed {
            position_px: hit_position,
            button: PointerButton::Left,
        });
        let update = state.handle_widget_event(WidgetEvent::PointerReleased {
            position_px: hit_position,
            button: PointerButton::Left,
        });
        assert!(matches!(update.event(), Some(Event::Picked3D(_))));
    }

    #[cfg(feature = "3d")]
    #[test]
    fn three_d_keep_view_and_render_requests_retain_camera_and_worker() {
        let mut state =
            Plot3DState::interactive(ruviz::scatter3d(&[0.0, 1.0], &[0.0, 1.0], &[0.0, 1.0]))
                .unwrap();
        state.session.orbit(12.0, -5.0).unwrap();
        let camera = state.session.camera_snapshot().camera;
        let worker = Arc::clone(&state.renderer);

        let _ = state.set_plot_keep_view(ruviz::line3d(
            &[-1.0, 0.0, 1.0],
            &[0.0, 1.0, 0.0],
            &[1.0, 0.0, -1.0],
        ));
        assert_eq!(state.session.camera_snapshot().camera, camera);
        assert!(Arc::ptr_eq(&state.renderer, &worker));

        let _ = state.request_render();
        assert!(Arc::ptr_eq(&state.renderer, &worker));
    }

    #[cfg(feature = "3d")]
    #[test]
    fn failed_three_d_replacement_reports_error_without_rotating_incarnation() {
        let mut state = Plot3DState::interactive(ruviz::scatter3d(&[0.0], &[0.0], &[0.0])).unwrap();
        let incarnation = state.incarnation.clone();
        let view = state.session.view_stamp();
        let update = state.complete_replacement(Err(PlottingError::RenderError(
            "3D render request space was exhausted during replacement".to_owned(),
        )));

        assert!(matches!(update.event(), Some(Event::Error(_))));
        assert_eq!(state.incarnation, incarnation);
        assert_eq!(state.session.view_stamp(), view);
    }

    #[cfg(all(feature = "3d-gpu", not(target_arch = "wasm32")))]
    #[test]
    fn three_d_gpu_readback_selection_installs_mocked_worker_image() {
        let mut state = Plot3DState::interactive(ruviz::scatter3d(&[0.0], &[0.0], &[0.0])).unwrap();
        assert_eq!(
            state.renderer.lock().expect("renderer lock").backend(),
            BackgroundRenderBackend3D::GpuReadback,
        );

        let job = state.session.background_render_job().unwrap();
        let scheduled = state
            .scheduler
            .request(RenderRequest3D {
                incarnation: state.incarnation.clone(),
                job: job.clone(),
            })
            .unwrap();
        // The adapter boundary receives the same RenderedImage3D regardless of
        // backend. Use deterministic CPU production as a mock GPU-worker result
        // so this installation contract does not require a physical adapter.
        let rendered = BackgroundRenderer3D::new(BackgroundRenderBackend3D::Cpu)
            .render(job)
            .unwrap();
        // Mirror the worker's ownership transfer into the Iced handle.
        let frame = Rendered3DFrame::new(rendered);
        let allocation =
            state.complete_render(state.incarnation.clone(), scheduled.id(), Ok(frame));
        let allocated = task_output(allocation.into_task());
        let installed = state.update(allocated);

        assert!(installed.events().is_empty());
        assert!(state.presented.is_some());
        assert_eq!(state.presented_view, Some(state.session.view_stamp()));
    }
}
