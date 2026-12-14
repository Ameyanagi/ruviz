use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuiltinContextMenuAction {
    ResetView,
    SetCurrentViewAsHome,
    GoToHomeView,
    SavePng,
    CopyImage,
    CopyCursorCoordinates,
    CopyVisibleBounds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ContextMenuEntryKind {
    Builtin(BuiltinContextMenuAction),
    Custom { id: String },
    Separator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ContextMenuEntry {
    kind: ContextMenuEntryKind,
    label: String,
    enabled: bool,
    bounds: Option<Bounds<Pixels>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ContextMenuState {
    panel_bounds: Bounds<Pixels>,
    entries: Vec<ContextMenuEntry>,
    hovered_index: Option<usize>,
    trigger_position: Point<Pixels>,
    trigger_position_px: ViewportPoint,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum ActiveDrag {
    #[default]
    None,
    LeftPan {
        anchor_px: ViewportPoint,
        anchor_window: Point<Pixels>,
        last_px: ViewportPoint,
        crossed_threshold: bool,
        click_eligible: bool,
    },
    RightZoom {
        anchor_px: ViewportPoint,
        anchor_window: Point<Pixels>,
        current_px: ViewportPoint,
        crossed_threshold: bool,
        zoom_enabled: bool,
    },
    Brush {
        anchor_px: ViewportPoint,
        anchor_window: Point<Pixels>,
        current_px: ViewportPoint,
        crossed_threshold: bool,
    },
    PrimaryClick {
        anchor_px: ViewportPoint,
        anchor_window: Point<Pixels>,
        crossed_threshold: bool,
        click_eligible: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct InteractionState {
    pub(super) last_pointer_px: Option<ViewportPoint>,
    pub(super) active_drag: ActiveDrag,
    pub(super) context_menu: Option<ContextMenuState>,
    pub(super) home_view_bounds: Option<ViewportRect>,
    pub(super) last_hover_event: Option<PlotPointerEvent>,
}

impl InteractionState {
    pub(super) fn reset(&mut self) {
        self.reset_pointer_state();
        self.context_menu = None;
        self.home_view_bounds = None;
    }

    fn reset_pointer_state(&mut self) {
        self.last_pointer_px = None;
        self.active_drag = ActiveDrag::None;
        self.last_hover_event = None;
    }
}

pub(super) fn log_interaction_error(action: &str, err: &PlottingError) {
    eprintln!("ruviz-gpui {action} failed: {err}");
}

pub(super) fn window_distance_px(a: Point<Pixels>, b: Point<Pixels>) -> f64 {
    let dx = f64::from(a.x - b.x);
    let dy = f64::from(a.y - b.y);
    (dx * dx + dy * dy).sqrt()
}

impl RuvizPlot {
    fn accepts_user_input(&self) -> bool {
        self.accepts_user_input
    }

    fn begin_user_input(&mut self) -> bool {
        if !self.accepts_user_input {
            return false;
        }
        self.failed_request = None;
        self.last_error = None;
        true
    }

    pub(super) fn pointer_base_generation_is_current(&mut self, cx: &mut Context<Self>) -> bool {
        let cached_generation = self
            .cached_frame
            .as_ref()
            .map(|frame| frame.base_generation);
        let is_current = cached_generation.is_some()
            && self.session.displayed_frame_generation() == cached_generation;
        if is_current {
            return true;
        }
        // The session moved past the cached frame because this view's own
        // render pipeline is producing the next one (a pan, zoom, hover or
        // reactive data change scheduled a render that has not been installed
        // yet). Pointer math is delta based and the frame size is unchanged,
        // so the drag in progress stays valid; resetting it here would cancel
        // every pan after its first move. Only an externally moved session
        // (nothing of ours in flight or queued) invalidates the pointer state.
        // That only holds while the pending frame keeps the cached frame's
        // geometry: a resize, scale or presentation change in flight would
        // make the delta math lie, so the drag is dropped like any other
        // stale pointer state.
        let own_render_pending = cached_generation.is_some()
            && self
                .cached_frame
                .as_ref()
                .is_some_and(|frame| self.pending_renders_keep_frame_contract(&frame.request));
        if own_render_pending {
            return true;
        }
        self.reset_pointer_state();
        cx.notify();
        false
    }

    /// Whether every render in flight or queued was requested for the same
    /// frame geometry as `request` (and at least one is pending).
    fn pending_renders_keep_frame_contract(&self, request: &RenderRequest) -> bool {
        let pending = [
            self.scheduler.in_flight.as_ref(),
            self.scheduler.queued.as_ref(),
        ];
        let mut any = false;
        for scheduled in pending.into_iter().flatten() {
            any = true;
            if !scheduled.request.same_frame_contract(request) {
                return false;
            }
        }
        any
    }

    fn emit_plot_click(
        &self,
        window_position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.accepts_user_input() {
            return Ok(());
        }
        let Some(event) = self.build_plot_pointer_event(
            PlotPointerEventKind::Click,
            Some(MouseButton::Left),
            window_position,
        )?
        else {
            return Ok(());
        };
        if let Some(handler) = self.pointer_event_handlers.click.as_ref() {
            cx.emit(event.clone());
            handler(event);
        } else {
            cx.emit(event);
        }
        Ok(())
    }

    fn emit_plot_hover(
        &mut self,
        window_position: Point<Pixels>,
        mouse_button: Option<MouseButton>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.begin_user_input() {
            return Ok(());
        }
        let Some(event) = self.build_plot_pointer_event(
            PlotPointerEventKind::Hover,
            mouse_button,
            window_position,
        )?
        else {
            self.interaction_state.last_hover_event = None;
            return Ok(());
        };
        if self.interaction_state.last_hover_event.as_ref() == Some(&event) {
            return Ok(());
        }
        self.interaction_state.last_hover_event = Some(event.clone());
        if let Some(handler) = self.pointer_event_handlers.hover.as_ref() {
            cx.emit(event.clone());
            handler(event);
        } else {
            cx.emit(event);
        }
        Ok(())
    }

    fn cancel_primary_click(&mut self) {
        match &mut self.interaction_state.active_drag {
            ActiveDrag::LeftPan { click_eligible, .. }
            | ActiveDrag::PrimaryClick { click_eligible, .. } => *click_eligible = false,
            _ => {}
        }
    }

    pub(super) fn reset_pointer_state(&mut self) {
        self.interaction_state.reset_pointer_state();
    }

    #[cfg(feature = "clipboard")]
    pub(super) fn current_cursor_position_px(&self) -> Option<ViewportPoint> {
        self.interaction_state.last_pointer_px
    }

    fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.interaction_state.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn update_context_menu_hover(&mut self, hovered_index: Option<usize>, cx: &mut Context<Self>) {
        if let Some(menu) = self.interaction_state.context_menu.as_mut()
            && menu.hovered_index != hovered_index
        {
            menu.hovered_index = hovered_index;
            cx.notify();
        }
    }

    fn context_menu_entry_index_at(&self, position: Point<Pixels>) -> Option<usize> {
        let menu = self.interaction_state.context_menu.as_ref()?;
        menu.entries.iter().position(|entry| {
            !matches!(entry.kind, ContextMenuEntryKind::Separator)
                && entry
                    .bounds
                    .is_some_and(|bounds| bounds.contains(&position))
        })
    }

    fn build_context_menu_entries(
        &self,
        cursor_position_px: ViewportPoint,
    ) -> Result<Vec<ContextMenuEntry>> {
        let mut entries = Vec::new();

        let push_entry = |entries: &mut Vec<ContextMenuEntry>,
                          kind: ContextMenuEntryKind,
                          label: &str,
                          enabled: bool| {
            entries.push(ContextMenuEntry {
                kind,
                label: label.to_string(),
                enabled,
                bounds: None,
            });
        };
        let push_separator = |entries: &mut Vec<ContextMenuEntry>| {
            if !entries.is_empty()
                && !matches!(
                    entries.last().map(|entry| &entry.kind),
                    Some(ContextMenuEntryKind::Separator)
                )
            {
                entries.push(ContextMenuEntry {
                    kind: ContextMenuEntryKind::Separator,
                    label: String::new(),
                    enabled: false,
                    bounds: None,
                });
            }
        };

        if self.options.context_menu.show_reset_view {
            push_entry(
                &mut entries,
                ContextMenuEntryKind::Builtin(BuiltinContextMenuAction::ResetView),
                "Reset View",
                true,
            );
        }
        if self.options.context_menu.show_set_home_view {
            push_entry(
                &mut entries,
                ContextMenuEntryKind::Builtin(BuiltinContextMenuAction::SetCurrentViewAsHome),
                "Set Current View As Home",
                true,
            );
        }
        if self.options.context_menu.show_go_to_home_view {
            push_entry(
                &mut entries,
                ContextMenuEntryKind::Builtin(BuiltinContextMenuAction::GoToHomeView),
                "Go To Home View",
                self.interaction_state.home_view_bounds.is_some(),
            );
        }

        let export_group_enabled = self.options.context_menu.show_save_png
            || self.options.context_menu.show_copy_image
            || self.options.context_menu.show_copy_cursor_coordinates
            || self.options.context_menu.show_copy_visible_bounds;
        if !entries.is_empty() && export_group_enabled {
            push_separator(&mut entries);
        }

        if self.options.context_menu.show_save_png {
            push_entry(
                &mut entries,
                ContextMenuEntryKind::Builtin(BuiltinContextMenuAction::SavePng),
                "Save PNG...",
                true,
            );
        }
        if cfg!(feature = "clipboard") && self.options.context_menu.show_copy_image {
            push_entry(
                &mut entries,
                ContextMenuEntryKind::Builtin(BuiltinContextMenuAction::CopyImage),
                "Copy Image",
                true,
            );
        }
        if cfg!(feature = "clipboard") && self.options.context_menu.show_copy_cursor_coordinates {
            push_entry(
                &mut entries,
                ContextMenuEntryKind::Builtin(BuiltinContextMenuAction::CopyCursorCoordinates),
                "Copy Cursor Coordinates",
                self.session.screen_to_data(cursor_position_px)?.is_some(),
            );
        }
        if cfg!(feature = "clipboard") && self.options.context_menu.show_copy_visible_bounds {
            push_entry(
                &mut entries,
                ContextMenuEntryKind::Builtin(BuiltinContextMenuAction::CopyVisibleBounds),
                "Copy Visible Bounds",
                true,
            );
        }

        if !self.options.context_menu.custom_items.is_empty() {
            push_separator(&mut entries);
            for item in &self.options.context_menu.custom_items {
                entries.push(ContextMenuEntry {
                    kind: ContextMenuEntryKind::Custom {
                        id: item.id.clone(),
                    },
                    label: item.label.clone(),
                    enabled: item.enabled,
                    bounds: None,
                });
            }
        }

        while matches!(
            entries.last().map(|entry| &entry.kind),
            Some(ContextMenuEntryKind::Separator)
        ) {
            entries.pop();
        }

        Ok(entries)
    }

    fn build_context_menu(
        &self,
        position: Point<Pixels>,
        cursor_position_px: ViewportPoint,
    ) -> Result<Option<ContextMenuState>> {
        let layout = match self.last_layout.as_ref() {
            Some(layout) => layout,
            None => return Ok(None),
        };
        let mut entries = self.build_context_menu_entries(cursor_position_px)?;
        if entries.is_empty() {
            return Ok(None);
        }

        let max_chars = entries
            .iter()
            .filter(|entry| !matches!(entry.kind, ContextMenuEntryKind::Separator))
            .map(|entry| entry.label.chars().count())
            .max()
            .unwrap_or(0);
        let panel_width = MENU_MIN_WIDTH_PX.max(max_chars as f32 * 7.2 + MENU_PADDING_X_PX * 2.0);
        let content_height = entries.iter().fold(0.0, |height, entry| {
            height
                + if matches!(entry.kind, ContextMenuEntryKind::Separator) {
                    MENU_SEPARATOR_HEIGHT_PX
                } else {
                    MENU_ITEM_HEIGHT_PX
                }
        });
        let panel_height = content_height + MENU_PADDING_Y_PX * 2.0;

        let min_left = layout.component_bounds.origin.x + px(MENU_EDGE_MARGIN_PX);
        let min_top = layout.component_bounds.origin.y + px(MENU_EDGE_MARGIN_PX);
        let max_left = (layout.component_bounds.origin.x + layout.component_bounds.size.width)
            - px(panel_width + MENU_EDGE_MARGIN_PX);
        let max_top = (layout.component_bounds.origin.y + layout.component_bounds.size.height)
            - px(panel_height + MENU_EDGE_MARGIN_PX);
        let left = position.x.max(min_left).min(max_left.max(min_left));
        let top = position.y.max(min_top).min(max_top.max(min_top));
        let panel_bounds = Bounds::new(point(left, top), size(px(panel_width), px(panel_height)));

        let mut cursor_y = top + px(MENU_PADDING_Y_PX);
        for entry in &mut entries {
            let entry_height = if matches!(entry.kind, ContextMenuEntryKind::Separator) {
                MENU_SEPARATOR_HEIGHT_PX
            } else {
                MENU_ITEM_HEIGHT_PX
            };
            entry.bounds = Some(Bounds::new(
                point(left, cursor_y),
                size(px(panel_width), px(entry_height)),
            ));
            cursor_y += px(entry_height);
        }

        let hovered_index = entries.iter().position(|entry| {
            !matches!(entry.kind, ContextMenuEntryKind::Separator)
                && entry
                    .bounds
                    .is_some_and(|bounds| bounds.contains(&position))
        });
        Ok(Some(ContextMenuState {
            panel_bounds,
            entries,
            hovered_index,
            trigger_position: position,
            trigger_position_px: cursor_position_px,
        }))
    }

    fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        cursor_position_px: ViewportPoint,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.accepts_user_input() || !self.options.context_menu.enabled {
            return Ok(());
        }

        self.session.apply_input(PlotInputEvent::ClearHover);
        self.session.apply_input(PlotInputEvent::HideTooltip);
        self.interaction_state.context_menu =
            self.build_context_menu(position, cursor_position_px)?;
        cx.notify();
        Ok(())
    }

    fn handle_context_menu_left_click(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(index) = self.context_menu_entry_index_at(position) else {
            self.close_context_menu(cx);
            return Ok(());
        };

        let Some(menu) = self.interaction_state.context_menu.as_ref() else {
            return Ok(());
        };
        if !menu.entries.get(index).is_some_and(|entry| entry.enabled) {
            self.close_context_menu(cx);
            return Ok(());
        }

        self.activate_context_menu_entry(index, window, cx)
    }

    fn activate_context_menu_entry(
        &mut self,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(menu) = self.interaction_state.context_menu.as_ref() else {
            return Ok(());
        };
        let Some(entry) = menu.entries.get(index).cloned() else {
            return Ok(());
        };
        let trigger_position_px = menu.trigger_position_px;
        self.close_context_menu(cx);

        match entry.kind {
            ContextMenuEntryKind::Builtin(action) => self.execute_builtin_context_menu_action(
                action,
                Some(trigger_position_px),
                window,
                cx,
            ),
            ContextMenuEntryKind::Custom { id } => {
                let Some(handler) = self.context_menu_action_handler.clone() else {
                    return Ok(());
                };
                let Some(context) = self.build_action_context(id, window, trigger_position_px)?
                else {
                    return Ok(());
                };
                handler(context)
            }
            ContextMenuEntryKind::Separator => Ok(()),
        }
    }

    fn execute_builtin_context_menu_action(
        &mut self,
        action: BuiltinContextMenuAction,
        trigger_position_px: Option<ViewportPoint>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        match action {
            BuiltinContextMenuAction::ResetView => {
                self.reset_view(cx);
                Ok(())
            }
            BuiltinContextMenuAction::SetCurrentViewAsHome => self.set_current_view_as_home(cx),
            BuiltinContextMenuAction::GoToHomeView => self.go_to_home_view(cx),
            BuiltinContextMenuAction::SavePng => self.save_png(window, cx),
            #[cfg(feature = "clipboard")]
            BuiltinContextMenuAction::CopyImage => self.copy_image(window, cx),
            #[cfg(feature = "clipboard")]
            BuiltinContextMenuAction::CopyCursorCoordinates => trigger_position_px.map_or_else(
                || self.copy_cursor_coordinates(),
                |px| self.copy_cursor_coordinates_at(px),
            ),
            #[cfg(feature = "clipboard")]
            BuiltinContextMenuAction::CopyVisibleBounds => self.copy_visible_bounds(),
            #[cfg(not(feature = "clipboard"))]
            BuiltinContextMenuAction::CopyImage
            | BuiltinContextMenuAction::CopyCursorCoordinates
            | BuiltinContextMenuAction::CopyVisibleBounds => {
                let _ = trigger_position_px;
                unreachable!("clipboard entries are disabled")
            }
        }
    }

    pub(super) fn builtin_shortcut_action_for_keystroke(
        &self,
        event: &KeyDownEvent,
        cx: &App,
    ) -> Option<BuiltinContextMenuAction> {
        if !self.accepts_user_input()
            || !event.keystroke.modifiers.secondary(cx)
            || event.keystroke.modifiers.alt
        {
            return None;
        }

        match event.keystroke.key.as_str() {
            "s" if self.options.context_menu.show_save_png => {
                Some(BuiltinContextMenuAction::SavePng)
            }
            "c" if cfg!(feature = "clipboard") && self.options.context_menu.show_copy_image => {
                Some(BuiltinContextMenuAction::CopyImage)
            }
            _ => None,
        }
    }

    pub(super) fn zoom_overlay_bounds(&self) -> Option<Bounds<Pixels>> {
        let ActiveDrag::RightZoom {
            anchor_px,
            current_px,
            crossed_threshold,
            zoom_enabled,
            ..
        } = self.interaction_state.active_drag
        else {
            return None;
        };
        if !crossed_threshold || !zoom_enabled {
            return None;
        }

        let start = self.viewport_point_to_window_position(anchor_px)?;
        let end = self.viewport_point_to_window_position(current_px)?;
        let left = start.x.min(end.x);
        let top = start.y.min(end.y);
        let width = (start.x.max(end.x) - left).max(px(1.0));
        let height = (start.y.max(end.y) - top).max(px(1.0));
        Some(Bounds::new(point(left, top), size(width, height)))
    }

    pub(super) fn handle_left_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.begin_user_input() {
            return Ok(());
        }
        cx.focus_self(window);

        if !self.pointer_base_generation_is_current(cx) {
            return Ok(());
        }

        if self.interaction_state.context_menu.is_some() {
            return self.handle_context_menu_left_click(event.position, window, cx);
        }

        let Some(position_px) = self.local_viewport_point(event.position) else {
            return Ok(());
        };

        self.interaction_state.last_pointer_px = Some(position_px);
        self.interaction_state.last_hover_event = None;
        if event.click_count >= 2 {
            self.reset_view(cx);
            return Ok(());
        }

        if event.modifiers.shift && self.options.interaction.selection {
            self.interaction_state.active_drag = ActiveDrag::Brush {
                anchor_px: position_px,
                anchor_window: event.position,
                current_px: position_px,
                crossed_threshold: false,
            };
            self.session
                .apply_input(PlotInputEvent::BrushStart { position_px });
            cx.notify();
            return Ok(());
        }

        if self.options.interaction.pan {
            self.interaction_state.active_drag = ActiveDrag::LeftPan {
                anchor_px: position_px,
                anchor_window: event.position,
                last_px: position_px,
                crossed_threshold: false,
                click_eligible: true,
            };
        } else {
            self.interaction_state.active_drag = ActiveDrag::PrimaryClick {
                anchor_px: position_px,
                anchor_window: event.position,
                crossed_threshold: false,
                click_eligible: true,
            };
        }
        cx.notify();
        Ok(())
    }

    pub(super) fn handle_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.begin_user_input() {
            return Ok(());
        }
        cx.focus_self(window);
        if !self.pointer_base_generation_is_current(cx) {
            return Ok(());
        }
        if self.interaction_state.context_menu.is_some() {
            self.close_context_menu(cx);
        }

        let Some(position_px) = self.local_viewport_point(event.position) else {
            return Ok(());
        };
        self.interaction_state.last_pointer_px = Some(position_px);
        self.interaction_state.last_hover_event = None;
        self.interaction_state.active_drag = ActiveDrag::RightZoom {
            anchor_px: position_px,
            anchor_window: event.position,
            current_px: position_px,
            crossed_threshold: false,
            zoom_enabled: self.options.interaction.zoom,
        };
        cx.notify();
        Ok(())
    }

    pub(super) fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.begin_user_input() {
            return Ok(());
        }
        if self.interaction_state.context_menu.is_some() {
            let hovered_index = self.context_menu_entry_index_at(event.position);
            self.update_context_menu_hover(hovered_index, cx);
            return Ok(());
        }
        if !self.pointer_base_generation_is_current(cx) {
            return Ok(());
        }

        let position_px = self.local_viewport_point(event.position);
        if let Some(position_px) = position_px {
            self.interaction_state.last_pointer_px = Some(position_px);
        }

        match (self.interaction_state.active_drag, event.pressed_button) {
            (
                ActiveDrag::PrimaryClick {
                    anchor_px,
                    anchor_window,
                    crossed_threshold,
                    click_eligible,
                },
                Some(MouseButton::Left),
            ) => {
                if position_px.is_none() {
                    return Ok(());
                }
                self.interaction_state.active_drag = ActiveDrag::PrimaryClick {
                    anchor_px,
                    anchor_window,
                    crossed_threshold: crossed_threshold
                        || window_distance_px(anchor_window, event.position) > DRAG_THRESHOLD_PX,
                    click_eligible,
                };
                return Ok(());
            }
            (
                ActiveDrag::LeftPan {
                    anchor_px,
                    anchor_window,
                    last_px,
                    crossed_threshold,
                    click_eligible,
                },
                Some(MouseButton::Left),
            ) if self.options.interaction.pan => {
                let Some(position_px) = position_px else {
                    return Ok(());
                };
                let crossed_threshold_now = crossed_threshold
                    || window_distance_px(anchor_window, event.position) > DRAG_THRESHOLD_PX;
                let next_last_px = if crossed_threshold_now {
                    let delta_anchor = if crossed_threshold {
                        last_px
                    } else {
                        anchor_px
                    };
                    let delta_px = ViewportPoint::new(
                        position_px.x - delta_anchor.x,
                        position_px.y - delta_anchor.y,
                    );
                    if delta_px.x.abs() > f64::EPSILON || delta_px.y.abs() > f64::EPSILON {
                        self.session.apply_input(PlotInputEvent::Pan { delta_px });
                        cx.notify();
                    }
                    position_px
                } else {
                    last_px
                };
                self.interaction_state.active_drag = ActiveDrag::LeftPan {
                    anchor_px,
                    anchor_window,
                    last_px: next_last_px,
                    crossed_threshold: crossed_threshold_now,
                    click_eligible,
                };
                return Ok(());
            }
            (
                ActiveDrag::Brush {
                    anchor_px,
                    anchor_window,
                    current_px: _,
                    crossed_threshold,
                },
                Some(MouseButton::Left),
            ) if self.options.interaction.selection => {
                let Some(position_px) = position_px else {
                    return Ok(());
                };
                let crossed_threshold_now = crossed_threshold
                    || window_distance_px(anchor_window, event.position) > DRAG_THRESHOLD_PX;
                self.session
                    .apply_input(PlotInputEvent::BrushMove { position_px });
                self.interaction_state.active_drag = ActiveDrag::Brush {
                    anchor_px,
                    anchor_window,
                    current_px: position_px,
                    crossed_threshold: crossed_threshold_now,
                };
                cx.notify();
                return Ok(());
            }
            (
                ActiveDrag::RightZoom {
                    anchor_px,
                    anchor_window,
                    current_px: _,
                    crossed_threshold,
                    zoom_enabled,
                },
                Some(MouseButton::Right),
            ) => {
                let position_px = if zoom_enabled {
                    self.clamped_viewport_point(event.position)
                        .unwrap_or(anchor_px)
                } else {
                    position_px.unwrap_or(anchor_px)
                };
                let crossed_threshold_now = crossed_threshold
                    || window_distance_px(anchor_window, event.position) > DRAG_THRESHOLD_PX;
                if crossed_threshold_now {
                    self.session.apply_input(PlotInputEvent::ClearHover);
                    self.session.apply_input(PlotInputEvent::HideTooltip);
                }
                self.interaction_state.active_drag = ActiveDrag::RightZoom {
                    anchor_px,
                    anchor_window,
                    current_px: position_px,
                    crossed_threshold: crossed_threshold_now,
                    zoom_enabled,
                };
                cx.notify();
                return Ok(());
            }
            _ => {}
        }

        match position_px {
            Some(position_px) if self.options.interaction.hover => {
                self.session
                    .apply_input(PlotInputEvent::Hover { position_px });
                if !self.options.interaction.tooltips {
                    self.session.apply_input(PlotInputEvent::HideTooltip);
                }
                cx.notify();
            }
            None if self.options.interaction.hover => {
                self.session.apply_input(PlotInputEvent::ClearHover);
                self.session.apply_input(PlotInputEvent::HideTooltip);
                cx.notify();
            }
            None | Some(_) => {}
        }

        if position_px.is_some() {
            self.emit_plot_hover(event.position, event.pressed_button, cx)?;
        } else {
            self.interaction_state.last_hover_event = None;
        }

        Ok(())
    }

    pub(super) fn handle_left_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.begin_user_input() {
            return Ok(());
        }
        if !self.pointer_base_generation_is_current(cx) {
            return Ok(());
        }
        let position_px = self
            .local_viewport_point(event.position)
            .or(self.interaction_state.last_pointer_px);

        let mut is_true_click = false;
        match (self.interaction_state.active_drag, position_px) {
            (ActiveDrag::Brush { .. }, Some(position_px)) if self.options.interaction.selection => {
                self.session
                    .apply_input(PlotInputEvent::BrushEnd { position_px });
                cx.notify();
            }
            (
                ActiveDrag::LeftPan {
                    anchor_px: _,
                    anchor_window,
                    last_px: _,
                    crossed_threshold,
                    click_eligible,
                },
                Some(position_px),
            ) if self.options.interaction.selection && !crossed_threshold => {
                if click_eligible
                    && window_distance_px(anchor_window, event.position) <= DRAG_THRESHOLD_PX
                {
                    self.session
                        .apply_input(PlotInputEvent::SelectAt { position_px });
                    cx.notify();
                    is_true_click = true;
                }
            }
            (
                ActiveDrag::LeftPan {
                    anchor_window,
                    crossed_threshold,
                    click_eligible,
                    ..
                },
                Some(_),
            ) if !crossed_threshold => {
                is_true_click = click_eligible
                    && window_distance_px(anchor_window, event.position) <= DRAG_THRESHOLD_PX;
            }
            (
                ActiveDrag::PrimaryClick {
                    anchor_window,
                    crossed_threshold,
                    click_eligible,
                    ..
                },
                Some(_),
            ) if !crossed_threshold => {
                is_true_click = click_eligible
                    && window_distance_px(anchor_window, event.position) <= DRAG_THRESHOLD_PX;
            }
            _ => {}
        }

        if is_true_click && event.click_count < 2 {
            self.emit_plot_click(event.position, cx)?;
        }

        let pan_ended = self.pan_drag_active();
        self.reset_pointer_state();
        if pan_ended {
            // The final raster after a throttled pan must not wait for the
            // next pointer move.
            cx.notify();
        }
        Ok(())
    }

    pub(super) fn handle_right_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.begin_user_input() {
            return Ok(());
        }
        if !self.pointer_base_generation_is_current(cx) {
            return Ok(());
        }
        let position_px = self
            .local_viewport_point(event.position)
            .or_else(|| self.clamped_viewport_point(event.position))
            .or(self.interaction_state.last_pointer_px);

        match (self.interaction_state.active_drag, position_px) {
            (
                ActiveDrag::RightZoom {
                    anchor_px,
                    anchor_window,
                    current_px: _,
                    crossed_threshold,
                    zoom_enabled,
                },
                Some(position_px),
            ) => {
                let crossed_threshold_now = crossed_threshold
                    || window_distance_px(anchor_window, event.position) > DRAG_THRESHOLD_PX;
                if crossed_threshold_now {
                    if zoom_enabled {
                        let region_px = ViewportRect::from_points(anchor_px, position_px);
                        if f64::from(event.position.x - anchor_window.x).abs() > DRAG_THRESHOLD_PX
                            && f64::from(event.position.y - anchor_window.y).abs()
                                > DRAG_THRESHOLD_PX
                        {
                            self.session
                                .apply_input(PlotInputEvent::ZoomRect { region_px });
                            self.invalidate_frame_state();
                            cx.notify();
                        }
                    }
                } else {
                    self.open_context_menu(event.position, position_px, cx)?;
                }
            }
            (ActiveDrag::RightZoom { .. }, None) => {
                self.close_context_menu(cx);
            }
            _ => {}
        }

        self.reset_pointer_state();
        Ok(())
    }

    pub(super) fn handle_hover_change(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if hovered || !self.begin_user_input() {
            return;
        }

        if self.interaction_state.context_menu.is_some() {
            self.update_context_menu_hover(None, cx);
            return;
        }
        let pointer_base_is_current = self.pointer_base_generation_is_current(cx);
        self.session.apply_input(PlotInputEvent::ClearHover);
        self.session.apply_input(PlotInputEvent::HideTooltip);
        if !pointer_base_is_current {
            cx.notify();
            return;
        }

        if !matches!(
            self.interaction_state.active_drag,
            ActiveDrag::RightZoom { .. }
                | ActiveDrag::LeftPan { .. }
                | ActiveDrag::Brush { .. }
                | ActiveDrag::PrimaryClick { .. }
        ) {
            self.reset_pointer_state();
        }
        cx.notify();
    }

    pub(super) fn normalize_scroll_delta(delta: ScrollDelta) -> f64 {
        match delta {
            ScrollDelta::Pixels(point) => point.y.into(),
            ScrollDelta::Lines(point) => -f64::from(point.y) * f64::from(LINE_SCROLL_DELTA_PX),
        }
    }

    pub(super) fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let delta = Self::normalize_scroll_delta(event.delta);
        if !delta.is_finite() || delta == 0.0 {
            return false;
        }
        if !self.options.interaction.zoom || self.interaction_state.context_menu.is_some() {
            return false;
        }
        if !self.begin_user_input() {
            return false;
        }
        if !self.pointer_base_generation_is_current(cx) {
            return false;
        }

        let Some(center_px) = self.local_viewport_point(event.position) else {
            return false;
        };
        self.cancel_primary_click();
        let factor = (1.0025f64).powf(-delta).clamp(0.25, 4.0);
        self.session
            .apply_input(PlotInputEvent::Zoom { factor, center_px });
        cx.notify();
        true
    }

    pub(super) fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        if !self.begin_user_input() {
            return Ok(false);
        }
        if let Some(action) = self.builtin_shortcut_action_for_keystroke(event, cx) {
            self.close_context_menu(cx);
            self.execute_builtin_context_menu_action(action, None, window, cx)?;
            return Ok(true);
        }

        match event.keystroke.key.as_str() {
            "escape" => {
                if self.interaction_state.context_menu.is_some() {
                    self.close_context_menu(cx);
                } else {
                    self.reset_view(cx);
                }
                Ok(true)
            }
            "delete" | "backspace" if self.options.interaction.selection => {
                self.session.apply_input(PlotInputEvent::ClearSelection);
                cx.notify();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    pub(super) fn render_zoom_overlay(&self, bounds: Bounds<Pixels>) -> AnyElement {
        if !self.accepts_user_input() {
            return div().into_any_element();
        }
        let Some(layout) = self.last_layout.as_ref() else {
            return div().into_any_element();
        };
        let local_left = bounds.origin.x - layout.component_bounds.origin.x;
        let local_top = bounds.origin.y - layout.component_bounds.origin.y;
        div()
            .absolute()
            .left(local_left)
            .top(local_top)
            .w(bounds.size.width)
            .h(bounds.size.height)
            .bg(rgba(0x5aa9e633))
            .border_1()
            .border_color(rgba(0x7fc8f8ff))
            .rounded_sm()
            .into_any_element()
    }

    pub(super) fn render_context_menu_overlay(&self) -> Option<AnyElement> {
        if !self.accepts_user_input() {
            return None;
        }
        let layout = self.last_layout.as_ref()?;
        let menu = self.interaction_state.context_menu.as_ref()?;
        let panel_left = menu.panel_bounds.origin.x - layout.component_bounds.origin.x;
        let panel_top = menu.panel_bounds.origin.y - layout.component_bounds.origin.y;
        let mut panel = div()
            .absolute()
            .left(panel_left)
            .top(panel_top)
            .w(menu.panel_bounds.size.width)
            .h(menu.panel_bounds.size.height)
            .bg(rgb(0x1b1e24))
            .border_1()
            .border_color(rgba(0x46515eff))
            .rounded_md()
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .py(px(MENU_PADDING_Y_PX));

        let mut children = Vec::new();
        for (index, entry) in menu.entries.iter().enumerate() {
            if matches!(entry.kind, ContextMenuEntryKind::Separator) {
                children.push(
                    div()
                        .h(px(1.0))
                        .mx(px(MENU_PADDING_X_PX))
                        .my(px((MENU_SEPARATOR_HEIGHT_PX - 1.0) * 0.5))
                        .bg(rgba(0x46515eff))
                        .into_any_element(),
                );
                continue;
            }

            let is_hovered = menu.hovered_index == Some(index) && entry.enabled;
            let text_color = if entry.enabled {
                rgb(0xf5f7fb)
            } else {
                rgb(0x707781)
            };

            let entry_bg = if is_hovered {
                rgba(0x3b4d6333)
            } else {
                rgba(0x00000000)
            };
            children.push(
                div()
                    .debug_selector(|| format!("ruviz-context-menu-entry-{index}"))
                    .h(px(MENU_ITEM_HEIGHT_PX))
                    .px(px(MENU_PADDING_X_PX))
                    .bg(entry_bg)
                    .text_color(text_color)
                    .text_sm()
                    .flex()
                    .items_center()
                    .child(entry.label.clone())
                    .into_any_element(),
            );
        }
        panel = panel.children(children);
        Some(panel.into_any_element())
    }
}
