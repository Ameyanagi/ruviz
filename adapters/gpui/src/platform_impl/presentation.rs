use super::*;

impl RuvizPlot {
    /// Maps an absolute GPUI window position to displayed plot data coordinates.
    ///
    /// Returns `Ok(None)` before GPUI layout is available, outside the displayed
    /// frame, or in a frame margin outside the core plot area. Core displayed-frame
    /// conversion errors are returned unchanged.
    pub fn data_at(&self, window_position: Point<Pixels>) -> Result<Option<ViewportPoint>> {
        let Some(base_generation) = self.presented_base_generation() else {
            return Ok(None);
        };
        let Some(viewport_position) = self.local_viewport_point(window_position) else {
            return Ok(None);
        };
        let data_position = self.session.screen_to_data(viewport_position)?;
        if !self.is_base_generation_presented(base_generation) {
            return Ok(None);
        }
        Ok(data_position)
    }

    /// Maps displayed plot data coordinates to an absolute GPUI window position.
    ///
    /// Returns `Ok(None)` before GPUI layout is available or when the data point is
    /// outside the displayed visible bounds. Core displayed-frame conversion errors
    /// are returned unchanged.
    pub fn screen_at(&self, data_position: ViewportPoint) -> Result<Option<Point<Pixels>>> {
        let Some(base_generation) = self.presented_base_generation() else {
            return Ok(None);
        };
        let viewport_position = self.session.data_to_screen(data_position)?;
        if !self.is_base_generation_presented(base_generation) {
            return Ok(None);
        }
        Ok(viewport_position.and_then(|position| self.viewport_point_to_window_position(position)))
    }

    pub(super) fn build_plot_pointer_event(
        &self,
        kind: PlotPointerEventKind,
        mouse_button: Option<MouseButton>,
        window_position: Point<Pixels>,
    ) -> Result<Option<PlotPointerEvent>> {
        let Some(base_generation) = self.presented_base_generation() else {
            return Ok(None);
        };
        let Some(viewport_position) = self.local_viewport_point(window_position) else {
            return Ok(None);
        };
        let data_position = self.session.screen_to_data(viewport_position)?;
        let viewport = self.session.viewport_snapshot()?;
        let hit = self.session.hit_test(viewport_position);
        if !self.is_base_generation_presented(base_generation) {
            return Ok(None);
        }
        Ok(Some(PlotPointerEvent {
            kind,
            mouse_button,
            window_position,
            viewport_position,
            data_position,
            viewport,
            hit,
        }))
    }

    fn presented_base_generation(&self) -> Option<u64> {
        let generation = self.cached_frame.as_ref()?.base_generation;
        self.is_base_generation_presented(generation)
            .then_some(generation)
    }

    fn is_base_generation_presented(&self, generation: u64) -> bool {
        self.cached_frame
            .as_ref()
            .is_some_and(|frame| frame.base_generation == generation)
            && self.session.displayed_frame_generation() == Some(generation)
    }

    pub(super) fn replace_cached_frame(
        &mut self,
        mut request: RenderRequest,
        mut frame: RenderedFrame,
    ) {
        request.presented_base_generation = Some(frame.base_generation);
        let previous = self.cached_frame.take();
        let primary = self
            .resolve_primary_frame(previous.as_ref(), &mut frame)
            .expect("rendered frame must include a primary layer on first render");
        let overlay_image = match frame.overlay {
            RenderedOverlay::Reuse => previous
                .as_ref()
                .and_then(|cached| cached.overlay_image.as_ref().map(Arc::clone)),
            RenderedOverlay::Replace(overlay) => {
                request.presented_overlay = overlay.as_ref().map(|(source, _)| source.clone());
                overlay.map(|(_, image)| image)
            }
        };

        // GPUI 0.3 tracks images weakly and evicts unused tiles after paint.
        // Only the current frame and a live pan anchor need to retain pixels.
        self.cached_frame = Some(CachedFrame {
            request,
            base_generation: frame.base_generation,
            primary,
            overlay_image,
            stats: frame.stats,
            target: frame.target,
            view: frame.view,
        });
    }

    fn resolve_primary_frame(
        &mut self,
        previous: Option<&CachedFrame>,
        frame: &mut RenderedFrame,
    ) -> Option<PrimaryFrame> {
        match frame.primary.take() {
            Some(RenderedPrimary::Image(image)) => Some(PrimaryFrame::Image(image)),
            #[cfg(all(feature = "gpu", target_os = "macos"))]
            Some(RenderedPrimary::Surface(base_layer)) => {
                match self.surface_upload.update(&base_layer) {
                    Ok(surface) => Some(PrimaryFrame::Surface(surface)),
                    Err(_) => Some(PrimaryFrame::Image(render_image_from_layer(&base_layer))),
                }
            }
            None => previous.map(|cached| cached.primary.clone()),
        }
    }

    pub(super) fn ensure_reactive_watcher(
        &mut self,
        entity: Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reactive_watcher.is_some() || self.subscription.is_empty() {
            return;
        }

        let mut receiver = match self.reactive_receiver.take() {
            Some(receiver) => receiver,
            None => return,
        };

        // The plot owns this long-lived task. A strong handle here would keep
        // the entity, its session and its subscriber alive after unmounting.
        let entity = entity.downgrade();
        let pending = Arc::clone(&self.reactive_notify_pending);
        let task = window.spawn(cx, async move |cx| {
            while receiver.next().await.is_some() {
                // A notification often arrives just after prepaint. Start
                // rasterizing against the last visible layout right away so
                // the next frame can paint it. Prepaint still owns resizes
                // and the coalesced follow-up when a render is in flight.
                let _ = cx.update(|window, cx| {
                    if !window.is_visible() {
                        return;
                    }
                    let _ = entity.update(cx, |view, cx| {
                        if Arc::ptr_eq(&pending, &view.reactive_notify_pending)
                            && view.scheduler.in_flight.is_none()
                            && view.focus_handle.is_rendered(window)
                            && let Some(layout) = &view.last_layout
                            && let Some(request) =
                                view.current_request(layout.component_bounds, window)
                        {
                            view.start_render_if_needed(cx.entity(), request, window, cx);
                        }
                    });
                });
                let entity_for_notify = entity.clone();
                let pending_for_notify = Arc::clone(&pending);
                cx.on_next_frame(move |_, cx| {
                    let _ = entity_for_notify.update(cx, |view, cx| {
                        if !Arc::ptr_eq(&pending_for_notify, &view.reactive_notify_pending) {
                            return;
                        }
                        view.failed_request = None;
                        view.last_error = None;
                        pending_for_notify.store(false, Ordering::Release);
                        cx.notify();
                    });
                });
            }
        });

        self.reactive_watcher = Some(task);
    }

    fn effective_presentation_mode(&self) -> PresentationMode {
        resolve_presentation_mode(self.options.presentation_mode)
    }

    fn current_request(&self, bounds: Bounds<Pixels>, window: &Window) -> Option<RenderRequest> {
        let scale_factor = window.scale_factor();
        let logical_size_px = (f64::from(bounds.size.width), f64::from(bounds.size.height));
        let frame_size_px = frame_size_px_for_policy(
            &self.session,
            &self.options.sizing_policy,
            logical_size_px,
            scale_factor,
        )?;

        let mut request = RenderRequest::new(
            frame_size_px,
            scale_factor,
            self.options.interaction.time_seconds,
            self.effective_presentation_mode(),
        )
        .with_presented_base_generation(
            self.cached_frame
                .as_ref()
                .map(|frame| frame.base_generation),
        );
        request.presented_overlay = self
            .cached_frame
            .as_ref()
            .and_then(|frame| frame.request.presented_overlay.clone());
        Some(request)
    }

    pub(super) fn prepaint(
        &mut self,
        entity: Entity<Self>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<PaintFrame> {
        if let Some(request) = self.current_request(bounds, window) {
            let requested_size_px = request.size_px;
            self.start_render_if_needed(entity, request, window, cx);
            let frame_size_px = self
                .cached_frame
                .as_ref()
                .map_or(requested_size_px, |frame| frame.request.size_px);
            self.update_layout_state(bounds, frame_size_px);
        } else {
            self.last_layout = None;
        }

        self.update_pan_anchor();
        self.pan_paint()
    }

    /// Keep the drag anchor in step with the drag: capture the frame on
    /// screen when a pan crosses its threshold, drop it once the drag has
    /// ended and the final raster shows the pending view, and drop it early
    /// when the frame geometry changes (resize, scale, presentation).
    pub(super) fn update_pan_anchor(&mut self) {
        let contract_changed = match (self.pan_anchor.as_ref(), self.cached_frame.as_ref()) {
            (Some(anchor), Some(frame)) => !anchor.request.same_frame_contract(&frame.request),
            _ => false,
        };
        if contract_changed {
            self.pan_anchor = None;
        }
        if self.pan_drag_active() {
            if self.pan_anchor.is_none()
                && let Some(frame) = self.cached_frame.as_ref()
                && let Some(view) = frame.view.as_ref()
            {
                self.pan_anchor = Some(PanAnchor {
                    request: frame.request.clone(),
                    primary: frame.primary.clone(),
                    view: view.clone(),
                });
            }
            return;
        }
        if self.pan_anchor.is_some() && self.pan_preview().is_none() {
            // The drag is over and the frame on screen shows the pending view:
            // its own axes are correct again.
            self.pan_anchor = None;
        }
    }

    /// What to paint: the plot-area content (the newest frame whose plot
    /// area matches the anchor's, else the anchor itself) shifted under the
    /// anchor's axes while a pan drag is in progress, or the cached frame
    /// with a plain pan preview otherwise.
    pub(super) fn pan_paint(&self) -> Option<PaintFrame> {
        let frame = self.cached_frame.as_ref()?;
        let overlay_image = frame.overlay_image.as_ref().map(Arc::clone);
        let Some(anchor) = self.pan_anchor.as_ref() else {
            return Some(PaintFrame {
                primary: frame.primary.clone(),
                overlay_image,
                preview: self.pan_preview(),
                axes: None,
            });
        };
        let layout = self.last_layout.as_ref()?;
        let pending = self.session.view_bounds_snapshot().visible_bounds;
        // A raster whose plot area has the anchor's size slides into the
        // anchor's frame exactly; one whose margins moved cannot, so the
        // anchor's own content stays until the drag ends.
        let (content, view) = match frame.view.as_ref() {
            Some(view) if same_plot_area_size(view, &anchor.view) => (&frame.primary, view),
            _ => (&anchor.primary, &anchor.view),
        };
        let preview = preview_translation_onto(
            view,
            pending,
            anchor.view.plot_area,
            anchor.view.axis_inset_px,
            layout.content_bounds,
            layout.frame_size_px,
            true,
        );
        match preview {
            Some(preview) => Some(PaintFrame {
                primary: content.clone(),
                overlay_image,
                preview: Some(preview),
                axes: Some(anchor.primary.clone()),
            }),
            // Not a pure pan any more (a zoom landed): fall back to the frame.
            None => Some(PaintFrame {
                primary: frame.primary.clone(),
                overlay_image,
                preview: self.pan_preview(),
                axes: None,
            }),
        }
    }

    /// The GPU translation that shows the session's pending view with the
    /// cached frame, or `None` when the frame already shows it (or the
    /// change is not a pure pan).
    pub(super) fn pan_preview(&self) -> Option<PanPreview> {
        let frame = self.cached_frame.as_ref()?;
        let view = frame.view.as_ref()?;
        let layout = self.last_layout.as_ref()?;
        let pending = self.session.view_bounds_snapshot().visible_bounds;
        preview_translation(view, pending, layout.content_bounds, layout.frame_size_px)
    }

    /// Whether a left-button pan drag has crossed its threshold.
    pub(super) fn pan_drag_active(&self) -> bool {
        matches!(
            self.interaction_state.active_drag,
            ActiveDrag::LeftPan {
                crossed_threshold: true,
                ..
            }
        )
    }

    /// Wake the view up once `delay` has passed so a throttled raster is
    /// scheduled even if no further input arrives.
    fn arm_raster_wakeup(
        &mut self,
        entity: Entity<Self>,
        delay: Duration,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.raster_wakeup.is_some() {
            return;
        }
        let entity = entity.downgrade();
        let timer = cx.background_executor().timer(delay);
        let task = window.spawn(cx, async move |cx| {
            timer.await;
            cx.on_next_frame(move |_, cx| {
                let _ = entity.update(cx, |view, cx| {
                    view.raster_wakeup = None;
                    cx.notify();
                });
            });
        });
        self.raster_wakeup = Some(task);
    }

    #[cfg(test)]
    pub(super) fn update_layout(&mut self, bounds: Bounds<Pixels>, frame_size_px: (u32, u32)) {
        self.update_layout_state(bounds, frame_size_px);
    }

    fn update_layout_state(&mut self, bounds: Bounds<Pixels>, frame_size_px: (u32, u32)) {
        let image_size = size(frame_size_px.0.into(), frame_size_px.1.into());
        let content_bounds = self
            .options
            .interaction
            .image_fit
            .into_gpui()
            .get_bounds(bounds, image_size);

        self.last_layout = Some(InteractionLayout {
            component_bounds: bounds,
            content_bounds,
            frame_size_px,
        });
    }

    fn start_render_if_needed(
        &mut self,
        entity: Entity<Self>,
        request: RenderRequest,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.should_start_render(&request) {
            return;
        }

        // During a pan the cached frame is translated on the GPU, so rasters
        // only need to keep the axes fresh: space them out instead of
        // rendering after every pointer move.
        if self.pan_drag_active()
            && self.scheduler.in_flight.is_none()
            && let Some(started) = self.last_render_started
            && started.elapsed() < PAN_RASTER_INTERVAL
        {
            self.arm_raster_wakeup(entity, PAN_RASTER_INTERVAL - started.elapsed(), window, cx);
            return;
        }

        let Some(scheduled) = self.scheduler.schedule(request) else {
            return;
        };

        self.start_render(entity, scheduled, window, cx);
    }

    pub(super) fn should_start_render(&self, request: &RenderRequest) -> bool {
        !self.cache_is_current(request) && self.failed_request.as_ref() != Some(request)
    }

    pub(super) fn cache_is_current(&self, request: &RenderRequest) -> bool {
        self.cached_frame.as_ref().is_some_and(|frame| {
            frame.request == *request
                && self.session.displayed_frame_generation() == Some(frame.base_generation)
                && !request.is_dirty(&self.session)
        })
    }

    fn start_render(
        &mut self,
        entity: Entity<Self>,
        scheduled: ScheduledRender,
        window: &mut Window,
        cx: &mut App,
    ) {
        let session = self.session.clone();
        let request_for_task = scheduled.request.clone();
        let render_job = cx
            .background_executor()
            .spawn(async move { render_frame_from_session(session, request_for_task) });

        let entity_for_update = entity.downgrade();
        let scheduled_for_update = scheduled.clone();
        let task = window.spawn(cx, async move |cx| {
            let result = render_job.await;
            cx.on_next_frame(move |_, cx| {
                let _ = entity_for_update.update(cx, |view, cx| {
                    view.finish_render(scheduled_for_update, result, cx);
                    cx.notify();
                });
            });
        });

        self.scheduler.start(scheduled);
        self.in_flight_render = Some(task);
        self.last_render_started = Some(Instant::now());
    }

    pub(super) fn finish_render(
        &mut self,
        scheduled: ScheduledRender,
        result: Result<RenderedFrame>,
        cx: &mut Context<Self>,
    ) {
        let Some(install) = self.scheduler.finish(&scheduled) else {
            return;
        };

        self.in_flight_render = None;

        if install {
            match result {
                Ok(frame) if self.session.can_present_render_stamp(frame.stamp) => {
                    self.failed_request = None;
                    self.last_error = None;
                    self.replace_cached_frame(scheduled.request.clone(), frame);
                }
                Ok(_) | Err(PlottingError::RenderSuperseded) => {
                    self.failed_request = None;
                }
                Err(error) => {
                    self.failed_request = Some(scheduled.request.clone());
                    self.report_error(error, cx);
                }
            }
        }

        if self.scheduler.take_queued().is_some() {
            cx.notify();
        }
    }

    pub(super) fn local_viewport_point(
        &self,
        window_position: Point<Pixels>,
    ) -> Option<ViewportPoint> {
        let layout = self.last_layout.as_ref()?;
        if !layout.component_bounds.contains(&window_position)
            || !layout.content_bounds.contains(&window_position)
        {
            return None;
        }

        let local_x = f64::from(window_position.x - layout.content_bounds.origin.x);
        let local_y = f64::from(window_position.y - layout.content_bounds.origin.y);
        let content_width = f64::from(layout.content_bounds.size.width).max(1.0);
        let content_height = f64::from(layout.content_bounds.size.height).max(1.0);

        Some(ViewportPoint::new(
            ((local_x / content_width) * layout.frame_size_px.0 as f64)
                .clamp(0.0, layout.frame_size_px.0 as f64),
            ((local_y / content_height) * layout.frame_size_px.1 as f64)
                .clamp(0.0, layout.frame_size_px.1 as f64),
        ))
    }

    pub(super) fn clamped_viewport_point(
        &self,
        window_position: Point<Pixels>,
    ) -> Option<ViewportPoint> {
        let layout = self.last_layout.as_ref()?;
        let min_x = layout.content_bounds.origin.x;
        let min_y = layout.content_bounds.origin.y;
        let max_x = min_x + layout.content_bounds.size.width;
        let max_y = min_y + layout.content_bounds.size.height;
        let clamped = Point {
            x: window_position.x.max(min_x).min(max_x),
            y: window_position.y.max(min_y).min(max_y),
        };
        self.local_viewport_point(clamped)
    }

    pub(super) fn viewport_point_to_window_position(
        &self,
        viewport_point: ViewportPoint,
    ) -> Option<Point<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let content_width = f64::from(layout.content_bounds.size.width).max(1.0);
        let content_height = f64::from(layout.content_bounds.size.height).max(1.0);
        let normalized_x =
            (viewport_point.x / layout.frame_size_px.0.max(1) as f64).clamp(0.0, 1.0);
        let normalized_y =
            (viewport_point.y / layout.frame_size_px.1.max(1) as f64).clamp(0.0, 1.0);
        Some(Point {
            x: layout.component_bounds.origin.x
                + (layout.content_bounds.origin.x - layout.component_bounds.origin.x)
                + px((normalized_x * content_width) as f32),
            y: layout.component_bounds.origin.y
                + (layout.content_bounds.origin.y - layout.component_bounds.origin.y)
                + px((normalized_y * content_height) as f32),
        })
    }

    fn current_capture_target(&self, window: &Window) -> Option<ImageTarget> {
        if let Some(frame) = self.cached_frame.as_ref() {
            return Some(ImageTarget {
                size_px: frame.request.size_px,
                scale_factor: frame.request.scale_factor(),
                time_seconds: frame.request.time_seconds(),
            });
        }

        self.last_layout.as_ref().map(|layout| ImageTarget {
            size_px: layout.frame_size_px,
            scale_factor: window.scale_factor(),
            time_seconds: self.options.interaction.time_seconds,
        })
    }

    /// Capture the last displayed plot as straight-alpha RGBA, including its overlay.
    /// Renders synchronously if the displayed frame has no readable image.
    pub fn capture_visible_view_image(&self, window: &Window) -> Result<RuvizImage> {
        if let Some(image) = self.export_image() {
            return Ok(image);
        }

        let target = self.current_capture_target(window).ok_or_else(|| {
            PlottingError::InvalidInput(
                "plot image capture is unavailable before the GPUI view has been laid out"
                    .to_string(),
            )
        })?;
        let frame = self.session.render_to_image(target)?;
        Ok(Arc::unwrap_or_clone(frame.image))
    }

    /// Return the last image-backed frame with its overlay, without rendering.
    /// Returns `None` before the first frame or for a native macOS surface.
    /// Use [`Self::capture_visible_view_image`] for a rendering fallback.
    pub fn export_image(&self) -> Option<RuvizImage> {
        let frame = self.cached_frame.as_ref()?;
        match &frame.primary {
            PrimaryFrame::Image(primary) => compose_frame(primary, frame.overlay_image.as_deref()),
            #[cfg(all(feature = "gpu", target_os = "macos"))]
            PrimaryFrame::Surface(_) => None,
        }
    }

    pub(super) fn build_action_context(
        &self,
        action_id: String,
        window: &Window,
        cursor_position_px: ViewportPoint,
    ) -> Result<Option<GpuiContextMenuActionContext>> {
        let snapshot = self.session.viewport_snapshot()?;
        let cursor_data_position = self.session.screen_to_data(cursor_position_px)?;
        let image = self.capture_visible_view_image(window)?;
        Ok(Some(GpuiContextMenuActionContext {
            action_id,
            visible_bounds: snapshot.visible_bounds,
            plot_area_px: snapshot.plot_area,
            frame_size_px: (image.width, image.height),
            scale_factor: self
                .current_capture_target(window)
                .map_or(1.0, |t| t.scale_factor),
            cursor_position_px,
            cursor_data_position,
            image,
        }))
    }

    #[cfg(feature = "clipboard")]
    pub(super) fn copy_text_to_clipboard(&self, text: &str) -> Result<()> {
        let mut clipboard = Clipboard::new()
            .map_err(|err| PlottingError::SystemError(format!("clipboard unavailable: {err}")))?;
        clipboard
            .set_text(text.to_string())
            .map_err(|err| PlottingError::SystemError(format!("failed to copy text: {err}")))
    }

    #[cfg(feature = "clipboard")]
    pub(super) fn copy_image_to_clipboard(&self, image: &RuvizImage) -> Result<()> {
        let mut clipboard = Clipboard::new()
            .map_err(|err| PlottingError::SystemError(format!("clipboard unavailable: {err}")))?;
        clipboard
            .set_image(ImageData {
                width: image.width as usize,
                height: image.height as usize,
                bytes: std::borrow::Cow::Borrowed(&image.pixels),
            })
            .map_err(|err| PlottingError::SystemError(format!("failed to copy image: {err}")))
    }
}

pub(super) fn frame_size_px_for_policy(
    session: &InteractivePlotSession,
    sizing_policy: &SizingPolicy,
    logical_size_px: (f64, f64),
    scale_factor: f32,
) -> Option<(u32, u32)> {
    let size_px = match sizing_policy {
        SizingPolicy::Fill => (
            fill_backing_dimension_px(logical_size_px.0, scale_factor),
            fill_backing_dimension_px(logical_size_px.1, scale_factor),
        ),
        SizingPolicy::FixedPixels { width, height } => (*width, *height),
    };

    if size_px.0 == 0 || size_px.1 == 0 {
        return None;
    }

    match sizing_policy {
        SizingPolicy::Fill => Some(session.fitted_frame_size_px(size_px)),
        SizingPolicy::FixedPixels { .. } => Some(size_px),
    }
}

pub(super) fn bind_reactive_session(
    session: &InteractivePlotSession,
) -> (Arc<AtomicBool>, UnboundedReceiver<()>, ReactiveSubscription) {
    let reactive_notify_pending = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = unbounded();
    let pending_for_callback = Arc::clone(&reactive_notify_pending);
    let subscription = session.subscribe_reactive(move || {
        if pending_for_callback
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let _ = sender.unbounded_send(());
        }
    });

    (reactive_notify_pending, receiver, subscription)
}

pub(super) fn apply_performance_options(
    session: &InteractivePlotSession,
    options: PerformanceOptions,
) {
    session.set_frame_pacing(options.frame_pacing);
    session.set_quality_policy(options.quality_policy);
    session.set_prefer_gpu(options.prefer_gpu);
}

pub(super) fn active_backend_for_frame(frame: &CachedFrame) -> ActiveBackend {
    match frame.target {
        RenderTargetKind::Image => ActiveBackend::Image,
        #[cfg(all(feature = "gpu", target_os = "macos"))]
        RenderTargetKind::Surface => match frame.primary {
            PrimaryFrame::Surface(_) => ActiveBackend::HybridFastPath,
            PrimaryFrame::Image(_) => ActiveBackend::HybridFallback,
        },
        #[cfg(not(all(feature = "gpu", target_os = "macos")))]
        RenderTargetKind::Surface => ActiveBackend::HybridFallback,
    }
}

pub(super) fn sanitize_scale_factor(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

#[allow(deprecated)]
pub(super) fn resolve_presentation_mode(requested: PresentationMode) -> PresentationMode {
    match requested {
        PresentationMode::Image => PresentationMode::Image,
        PresentationMode::Hybrid => {
            #[cfg(feature = "gpu")]
            {
                PresentationMode::Hybrid
            }
            #[cfg(not(feature = "gpu"))]
            {
                PresentationMode::Image
            }
        }
        PresentationMode::SurfaceExperimental => {
            #[cfg(feature = "gpu")]
            {
                PresentationMode::Hybrid
            }
            #[cfg(not(feature = "gpu"))]
            {
                PresentationMode::Image
            }
        }
    }
}

#[cfg(all(feature = "gpu", target_os = "macos"))]
#[allow(deprecated)]
pub(super) fn should_use_surface_primary(
    presentation_mode: PresentationMode,
    target: RenderTargetKind,
    surface_capability: SurfaceCapability,
) -> bool {
    matches!(
        presentation_mode,
        PresentationMode::Hybrid | PresentationMode::SurfaceExperimental
    ) && target == RenderTargetKind::Surface
        && surface_capability == SurfaceCapability::FastPath
}

#[cfg(not(all(feature = "gpu", target_os = "macos")))]
pub(super) fn should_use_surface_primary(
    _presentation_mode: PresentationMode,
    _target: RenderTargetKind,
    _surface_capability: SurfaceCapability,
) -> bool {
    false
}

/// Whether two frames lay out their plot area with the same size (within
/// half a frame pixel), so one's content can be shown inside the other's axes.
pub(super) fn same_plot_area_size(a: &FrameView, b: &FrameView) -> bool {
    let (aw, ah) = (
        a.plot_area.max.x - a.plot_area.min.x,
        a.plot_area.max.y - a.plot_area.min.y,
    );
    let (bw, bh) = (
        b.plot_area.max.x - b.plot_area.min.x,
        b.plot_area.max.y - b.plot_area.min.y,
    );
    (aw - bw).abs() <= 0.5 && (ah - bh).abs() <= 0.5
}

pub(super) fn render_frame_from_session(
    session: InteractivePlotSession,
    request: RenderRequest,
) -> Result<RenderedFrame> {
    // Both presentation modes can stack overlays in GPUI. Reuse the base
    // on overlay-only changes even on platforms without native surfaces.
    let layers = match request.presentation_mode {
        PresentationMode::Image => session.render_layers_for_display(ImageTarget {
            size_px: request.size_px,
            scale_factor: request.scale_factor(),
            time_seconds: request.time_seconds(),
        })?,
        #[allow(deprecated)]
        PresentationMode::Hybrid | PresentationMode::SurfaceExperimental => session
            .render_surface_layers_for_display(SurfaceTarget {
                size_px: request.size_px,
                scale_factor: request.scale_factor(),
                time_seconds: request.time_seconds(),
            })?,
    };
    // A host can share the retained session with another renderer. Never pair
    // its newly published geometry with pixels from the previous generation.
    let view = frame_view_from_session(&session);
    if !session.can_present_render_stamp(layers.render_stamp()) {
        return Err(PlottingError::RenderSuperseded);
    }
    let generation_changed = request.presented_base_generation != Some(layers.base_generation);
    let include_base = layers.layer_state.base_dirty || generation_changed;
    let use_surface_primary = should_use_surface_primary(
        request.presentation_mode,
        layers.target,
        layers.surface_capability,
    );
    let primary = if use_surface_primary {
        #[cfg(all(feature = "gpu", target_os = "macos"))]
        {
            include_base.then(|| RenderedPrimary::Surface(layers.base.clone()))
        }
        #[cfg(not(all(feature = "gpu", target_os = "macos")))]
        {
            unreachable!("surface primary is only enabled on macOS with the gpu feature")
        }
    } else {
        include_base.then(|| RenderedPrimary::Image(render_image_from_layer(&layers.base)))
    };
    let overlay = match layers.overlay.as_ref() {
        None => RenderedOverlay::Replace(None),
        Some(layer) => {
            let source = OverlaySource(Arc::downgrade(layer.image()));
            if request.presented_overlay.as_ref() == Some(&source) {
                RenderedOverlay::Reuse
            } else {
                RenderedOverlay::Replace(Some((source, render_image_from_layer(layer))))
            }
        }
    };
    Ok(RenderedFrame {
        stamp: layers.render_stamp(),
        base_generation: layers.base_generation,
        primary,
        overlay,
        stats: layers.stats,
        target: layers.target,
        view,
    })
}

pub(super) fn render_image_from_layer(layer: &RenderedLayer) -> Arc<RenderImage> {
    // Make one upload buffer without populating the layer's cached straight
    // RGBA view. Both the native pixels and the GPUI image can outlive this call.
    render_image_from_ruviz(RuvizImage::with_alpha_mode(
        layer.width(),
        layer.height(),
        layer.pixels().to_vec(),
        layer.alpha_mode(),
    ))
}

pub(super) fn render_image_from_ruviz(image: RuvizImage) -> Arc<RenderImage> {
    let width = image.width;
    let height = image.height;
    // Image owns canonical straight RGBA. Swizzle that allocation for GPUI.
    let mut pixels = image.pixels;
    rgba_to_bgra_in_place(&mut pixels);
    let actual_len = pixels.len();
    let expected_len = width as usize * height as usize * 4;
    let buffer = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, pixels)
        .unwrap_or_else(|| {
            panic!(
                "rendered frame size must match RGBA pixel buffer ({}x{}, expected {} bytes, got {})",
                width, height, expected_len, actual_len
            )
        });
    Arc::new(RenderImage::new(smallvec![Frame::new(buffer)]))
}

#[cfg(any(test, feature = "3d"))]
pub(super) fn render_image_to_ruviz(image: &RenderImage) -> Option<RuvizImage> {
    compose_frame(image, None)
}

fn compose_frame(image: &RenderImage, overlay: Option<&RenderImage>) -> Option<RuvizImage> {
    let size = image.size(0);
    let width = u32::from(size.width);
    let height = u32::from(size.height);
    let mut pixels = image.as_bytes(0)?.to_vec();
    if let Some(overlay) = overlay {
        if overlay.size(0) != size {
            return None;
        }
        // Source-over is channel independent. Blend in BGRA so the overlay
        // stays borrowed and only the final image needs a channel swap.
        blend_straight_pixels(overlay.as_bytes(0)?, &mut pixels);
    }
    rgba_to_bgra_in_place(&mut pixels);
    Some(RuvizImage::new(width, height, pixels))
}

pub(super) fn rgba_to_bgra_in_place(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0.iter_mut() {
        pixel.swap(0, 2);
    }
}

pub(super) fn blend_straight_pixels(source: &[u8], destination: &mut [u8]) {
    for (src, dst) in source
        .as_chunks::<4>()
        .0
        .iter()
        .zip(destination.as_chunks_mut::<4>().0.iter_mut())
    {
        let destination = [dst[0], dst[1], dst[2], dst[3]];
        let source = [src[0], src[1], src[2], src[3]];
        dst.copy_from_slice(&source_over_straight_rgba(destination, source));
    }
}
