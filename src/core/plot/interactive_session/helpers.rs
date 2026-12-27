use super::*;

#[cfg(test)]
pub(super) fn compose_images(base: &Image, overlay: &Image) -> Image {
    compose_overlay_region(base, overlay, None)
}

pub(super) fn compose_overlay_region(
    base: &Image,
    overlay: &Image,
    bounds: Option<tiny_skia::IntRect>,
) -> Image {
    debug_assert_eq!(
        (base.width, base.height),
        (overlay.width, overlay.height),
        "overlay raster must match the base layer size or the composite shears"
    );
    let mut pixels = base
        .pixels_in_alpha_mode(crate::core::plot::AlphaMode::Straight)
        .into_owned();
    let overlay_pixels = overlay.pixels_in_alpha_mode(crate::core::plot::AlphaMode::Straight);
    let (columns, rows) = match bounds {
        Some(rect) => (
            rect.left() as usize..rect.right() as usize,
            rect.top() as usize..rect.bottom() as usize,
        ),
        None => (0..base.width as usize, 0..base.height as usize),
    };
    for y in rows {
        let start = (y * base.width as usize + columns.start) * 4;
        let row = start..start + columns.len() * 4;
        for (dst, src) in pixels[row.clone()]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(overlay_pixels[row].as_chunks::<4>().0.iter())
        {
            *dst = crate::core::source_over_straight_rgba(*dst, *src);
        }
    }
    Image::new(base.width, base.height, pixels)
}

pub(super) fn collect_streaming_draw_ops(
    plot: &Plot,
    frame: &ResolvedFrame<'_>,
    rendered_streams: &StreamingFrameWatermarks,
    size_px: (u32, u32),
    scale_factor: f32,
    _time_seconds: f64,
) -> Result<Option<Vec<StreamingDrawOp>>> {
    // Appends paint onto a flattened frame. They are safe only for the
    // topmost series, with no changing content below or foreground above.
    let Some((series, below)) = plot.series_mgr.series.split_last() else {
        return Ok(None);
    };
    if !series.has_live_streaming_pair()
        || series.has_reactive_style_sources()
        || below.iter().any(PlotSeries::is_reactive)
        || !rendered_streams.generic_streams_allow_incremental(frame)
        || plot.annotations.iter().any(Plot::is_overlay_annotation)
        || (frame.style.legend.enabled && !plot.collect_legend_items().is_empty())
        || series.x_errors.is_some()
        || series.y_errors.is_some()
        || series.density == Some(true)
        || series.marker_edge.is_some()
        || [
            &plot.display.title,
            &plot.display.xlabel,
            &plot.display.ylabel,
        ]
        .into_iter()
        .flatten()
        .any(|label| label.is_reactive())
    {
        return Ok(None);
    }
    let Some(source) = series.streaming_source.as_ref() else {
        return Ok(None);
    };
    let Some(snapshot) = frame
        .paired_acknowledgements
        .iter()
        .find(|snapshot| snapshot.source.shares_source(source))
    else {
        return Ok(None);
    };
    let Some(rendered_through) = rendered_streams.paired.iter().find_map(|rendered| {
        rendered
            .source
            .shares_source(source)
            .then_some(rendered.watermark.sequence())
    }) else {
        return Ok(None);
    };
    let appended_count = match snapshot.watermark.render_state_since(rendered_through) {
        crate::data::StreamingRenderState::AppendOnly { visible_appended } => visible_appended,
        _ => return Ok(None),
    };
    if appended_count == 0 {
        return Ok(None);
    }

    let Some(((previous_x, x_values), (previous_y, y_values))) = snapshot
        .x
        .appended(appended_count)
        .zip(snapshot.y.appended(appended_count))
    else {
        return Ok(None);
    };
    let previous_point = previous_x.zip(previous_y);
    let points: Vec<_> = x_values
        .iter()
        .copied()
        .zip(y_values.iter().copied())
        .collect();
    if points.iter().copied().chain(previous_point).any(|(x, y)| {
        !plot.layout.x_scale.is_valid_value(x) || !plot.layout.y_scale.is_valid_value(y)
    }) {
        return Ok(None);
    }

    let prepared_plot = plot.prepared_frame_shell_with_style(size_px, scale_factor, &frame.style);
    let style = frame.style.series.last().ok_or_else(|| {
        PlottingError::RenderError("resolved series style count mismatch".to_string())
    })?;
    let (kind, default_size) = match series.series_type {
        SeriesType::Line { .. } => (StreamingDrawKind::Line, 8.0),
        SeriesType::Scatter { .. } => (StreamingDrawKind::Scatter, 10.0),
        _ => return Ok(None),
    };
    let color = style
        .color
        .with_alpha((f32::from(style.color.a) / 255.0) * style.alpha);
    let width = style
        .line_width
        .unwrap_or(prepared_plot.display.config.lines.data_width);
    Ok(Some(vec![StreamingDrawOp {
        kind,
        points,
        previous_point,
        color,
        line_width_px: prepared_plot.line_width_px(width),
        line_style: style.line_style.clone(),
        marker_style: style.marker_style.unwrap_or(MarkerStyle::Circle),
        marker_size_px: prepared_plot.line_width_px(style.marker_size.unwrap_or(default_size)),
        draw_markers: kind == StreamingDrawKind::Scatter || style.marker_style.is_some(),
    }]))
}

pub(super) fn apply_streaming_draw_ops(
    base: &RenderedLayer,
    geometry: &GeometrySnapshot,
    draw_ops: &[StreamingDrawOp],
) -> Result<Option<RenderedLayer>> {
    debug_assert_eq!(base.alpha_mode(), super::super::AlphaMode::Premultiplied);
    let size = tiny_skia::IntSize::from_wh(base.width(), base.height()).ok_or(
        PlottingError::InvalidData {
            message: "Invalid frame size for incremental streaming render".to_string(),
            position: None,
        },
    )?;
    let mut pixmap = tiny_skia::Pixmap::from_vec(base.pixels().to_vec(), size).ok_or(
        PlottingError::RenderError("Failed to create incremental streaming pixmap".to_string()),
    )?;
    let clip_mask = create_geometry_clip_mask(base.width(), base.height(), geometry.plot_area)?;

    for op in draw_ops {
        let mut mapped_points: Vec<(f32, f32)> = Vec::with_capacity(op.points.len());
        for &(x, y) in &op.points {
            let point = geometry.data_to_screen(ViewportPoint::new(x, y));
            mapped_points.push((point.x as f32, point.y as f32));
        }

        if op.kind == StreamingDrawKind::Line {
            draw_incremental_polyline(
                &mut pixmap,
                geometry,
                op.previous_point,
                &mapped_points,
                op.color,
                op.line_width_px,
                &op.line_style,
                Some(&clip_mask),
            )?;
        }

        if op.draw_markers {
            for &(px, py) in &mapped_points {
                draw_incremental_marker(
                    &mut pixmap,
                    px,
                    py,
                    op.marker_size_px,
                    op.marker_style,
                    op.color,
                    Some(&clip_mask),
                )?;
            }
        }
    }

    // A full draw puts the spines and ticks above the series. If the append
    // altered their band, redraw in that order. Compare only the border so
    // subpixel appends at the edge that deposited no ink stay incremental.
    let Some(area) = geometry
        .plot_area
        .round_out()
        .and_then(|rect| rect.intersect(&size.to_int_rect(0, 0)))
    else {
        return Ok(None);
    };
    let inset = geometry.axis_inset_px.ceil() as i32;
    let Some(inner) = area.inset(inset, inset) else {
        return Ok(None);
    };
    let stride = base.width() as usize * 4;
    for y in area.top()..area.bottom() {
        let changed = |left: i32, right: i32| {
            let row = y as usize * stride;
            let bytes = row + left as usize * 4..row + right as usize * 4;
            base.pixels()[bytes.clone()] != pixmap.data()[bytes]
        };
        let touched = if y < inner.top() || y >= inner.bottom() {
            changed(area.left(), area.right())
        } else {
            changed(area.left(), inner.left()) || changed(inner.right(), area.right())
        };
        if touched {
            return Ok(None);
        }
    }

    Ok(Some(RenderedLayer::from_premultiplied_pixels(
        base.width(),
        base.height(),
        pixmap.take(),
    )))
}

pub(super) fn draw_incremental_polyline(
    pixmap: &mut tiny_skia::Pixmap,
    geometry: &GeometrySnapshot,
    previous_point: Option<(f64, f64)>,
    points: &[(f32, f32)],
    color: Color,
    line_width_px: f32,
    line_style: &LineStyle,
    mask: Option<&tiny_skia::Mask>,
) -> Result<()> {
    let mut path = tiny_skia::PathBuilder::new();

    if let Some((x, y)) = previous_point {
        let point = geometry.data_to_screen(ViewportPoint::new(x, y));
        path.move_to(point.x as f32, point.y as f32);
    } else if let Some(&(px, py)) = points.first() {
        path.move_to(px, py);
    } else {
        return Ok(());
    }

    for &(px, py) in points {
        path.line_to(px, py);
    }

    let Some(path) = path.finish() else {
        return Ok(());
    };

    let mut paint = tiny_skia::Paint::default();
    paint.set_color(color.to_tiny_skia_color());
    paint.anti_alias = true;

    let mut stroke = tiny_skia::Stroke {
        width: line_width_px.max(1.0),
        ..tiny_skia::Stroke::default()
    };
    if let Some(pattern) = line_style.to_dash_array() {
        stroke.dash = tiny_skia::StrokeDash::new(pattern, 0.0);
    }

    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        tiny_skia::Transform::identity(),
        mask,
    );

    Ok(())
}

pub(super) fn draw_incremental_marker(
    pixmap: &mut tiny_skia::Pixmap,
    x: f32,
    y: f32,
    size: f32,
    style: MarkerStyle,
    color: Color,
    mask: Option<&tiny_skia::Mask>,
) -> Result<()> {
    let radius = size * 0.5;
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(color.to_tiny_skia_color());
    paint.anti_alias = true;

    match style {
        MarkerStyle::Circle | MarkerStyle::CircleOpen => {
            let circle = tiny_skia::PathBuilder::from_circle(x, y, radius).ok_or(
                PlottingError::RenderError("Failed to create circle marker path".to_string()),
            )?;
            if style.is_filled() {
                pixmap.fill_path(
                    &circle,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            } else {
                let stroke = tiny_skia::Stroke {
                    width: (size * 0.15).max(1.0),
                    ..tiny_skia::Stroke::default()
                };
                pixmap.stroke_path(
                    &circle,
                    &paint,
                    &stroke,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            }
        }
        MarkerStyle::Square | MarkerStyle::SquareOpen => {
            let rect = tiny_skia::Rect::from_ltrb(x - radius, y - radius, x + radius, y + radius)
                .ok_or(PlottingError::RenderError(
                "Failed to create square marker path".to_string(),
            ))?;
            let path = tiny_skia::PathBuilder::from_rect(rect);
            if style.is_filled() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            } else {
                let stroke = tiny_skia::Stroke {
                    width: (size * 0.15).max(1.0),
                    ..tiny_skia::Stroke::default()
                };
                pixmap.stroke_path(
                    &path,
                    &paint,
                    &stroke,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            }
        }
        MarkerStyle::Triangle | MarkerStyle::TriangleOpen | MarkerStyle::TriangleDown => {
            let mut path = tiny_skia::PathBuilder::new();
            if style == MarkerStyle::TriangleDown {
                path.move_to(x, y + radius);
                path.line_to(x - radius * 0.866, y - radius * 0.5);
                path.line_to(x + radius * 0.866, y - radius * 0.5);
            } else {
                path.move_to(x, y - radius);
                path.line_to(x - radius * 0.866, y + radius * 0.5);
                path.line_to(x + radius * 0.866, y + radius * 0.5);
            }
            path.close();
            let path = path.finish().ok_or(PlottingError::RenderError(
                "Failed to create triangle marker path".to_string(),
            ))?;
            if style.is_filled() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            } else {
                let stroke = tiny_skia::Stroke {
                    width: (size * 0.15).max(1.0),
                    ..tiny_skia::Stroke::default()
                };
                pixmap.stroke_path(
                    &path,
                    &paint,
                    &stroke,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            }
        }
        MarkerStyle::Diamond | MarkerStyle::DiamondOpen => {
            let mut path = tiny_skia::PathBuilder::new();
            path.move_to(x, y - radius);
            path.line_to(x + radius, y);
            path.line_to(x, y + radius);
            path.line_to(x - radius, y);
            path.close();
            let path = path.finish().ok_or(PlottingError::RenderError(
                "Failed to create diamond marker path".to_string(),
            ))?;
            if style.is_filled() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            } else {
                let stroke = tiny_skia::Stroke {
                    width: (size * 0.15).max(1.0),
                    ..tiny_skia::Stroke::default()
                };
                pixmap.stroke_path(
                    &path,
                    &paint,
                    &stroke,
                    tiny_skia::Transform::identity(),
                    mask,
                );
            }
        }
        MarkerStyle::Plus | MarkerStyle::Cross | MarkerStyle::Star => {
            let stroke = tiny_skia::Stroke {
                width: (size * 0.25).max(1.0),
                ..tiny_skia::Stroke::default()
            };
            let mut path = tiny_skia::PathBuilder::new();
            if matches!(style, MarkerStyle::Plus | MarkerStyle::Star) {
                path.move_to(x - radius, y);
                path.line_to(x + radius, y);
                path.move_to(x, y - radius);
                path.line_to(x, y + radius);
            }
            if matches!(style, MarkerStyle::Cross | MarkerStyle::Star) {
                let offset = radius * 0.707;
                path.move_to(x - offset, y - offset);
                path.line_to(x + offset, y + offset);
                path.move_to(x - offset, y + offset);
                path.line_to(x + offset, y - offset);
            }
            let path = path.finish().ok_or(PlottingError::RenderError(
                "Failed to create cross marker path".to_string(),
            ))?;
            pixmap.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                mask,
            );
        }
    }

    Ok(())
}

pub(super) fn create_geometry_clip_mask(
    width: u32,
    height: u32,
    plot_area: tiny_skia::Rect,
) -> Result<tiny_skia::Mask> {
    let mut mask = tiny_skia::Mask::new(width, height).ok_or(PlottingError::RenderError(
        "Failed to create incremental clip mask".to_string(),
    ))?;
    let clip_path = tiny_skia::PathBuilder::from_rect(plot_area);
    mask.fill_path(
        &clip_path,
        tiny_skia::FillRule::Winding,
        false,
        tiny_skia::Transform::identity(),
    );
    Ok(mask)
}

/// Straight-alpha source-over composition of `color` onto one RGBA pixel.
///
/// Unlike a plain channel blend that overwrites destination alpha, this
/// preserves existing coverage (e.g. dynamic annotations underneath a brush
/// or hover marker) so the base layer does not bleed through.
fn blend_pixel_over(dst: &mut [u8], color: Color) {
    let destination = [dst[0], dst[1], dst[2], dst[3]];
    dst.copy_from_slice(&crate::core::source_over_straight_rgba(
        destination,
        [color.r, color.g, color.b, color.a],
    ));
}

pub(super) fn draw_hit(
    pixels: &mut [u8],
    size_px: (u32, u32),
    hit: &HitResult,
    color: Color,
    clip: Option<ViewportRect>,
) -> Option<tiny_skia::IntRect> {
    match hit {
        HitResult::SeriesPoint {
            screen_position, ..
        } => draw_circle_clipped(pixels, size_px, *screen_position, 6.0, color, clip),
        HitResult::HeatmapCell { screen_rect, .. } => {
            draw_rect_clipped(pixels, size_px, *screen_rect, color, clip)
        }
        HitResult::None => None,
    }
}

pub(super) fn draw_circle(
    pixels: &mut [u8],
    size_px: (u32, u32),
    center: ViewportPoint,
    radius: f64,
    color: Color,
) {
    draw_circle_clipped(pixels, size_px, center, radius, color, None);
}

fn draw_circle_clipped(
    pixels: &mut [u8],
    size_px: (u32, u32),
    center: ViewportPoint,
    radius: f64,
    color: Color,
    clip: Option<ViewportRect>,
) -> Option<tiny_skia::IntRect> {
    let width = size_px.0 as i32;
    let height = size_px.1 as i32;
    let radius_sq = (radius * radius) as i32;
    let cx = center.x as i32;
    let cy = center.y as i32;

    for dy in -(radius as i32)..=(radius as i32) {
        for dx in -(radius as i32)..=(radius as i32) {
            if dx * dx + dy * dy > radius_sq {
                continue;
            }
            let x = cx + dx;
            let y = cy + dy;
            if x < 0 || y < 0 || x >= width || y >= height {
                continue;
            }
            if clip.is_some_and(|clip| {
                f64::from(x) < clip.min.x
                    || f64::from(x) > clip.max.x
                    || f64::from(y) < clip.min.y
                    || f64::from(y) > clip.max.y
            }) {
                continue;
            }
            let index = ((y * width + x) * 4) as usize;
            blend_pixel_over(&mut pixels[index..index + 4], color);
        }
    }
    let radius = radius as i32;
    tiny_skia::IntRect::from_ltrb(
        (cx - radius).max(0),
        (cy - radius).max(0),
        (cx + radius + 1).min(width),
        (cy + radius + 1).min(height),
    )
}

pub(super) fn draw_rect(pixels: &mut [u8], size_px: (u32, u32), rect: ViewportRect, color: Color) {
    draw_rect_clipped(pixels, size_px, rect, color, None);
}

fn draw_rect_clipped(
    pixels: &mut [u8],
    size_px: (u32, u32),
    rect: ViewportRect,
    color: Color,
    clip: Option<ViewportRect>,
) -> Option<tiny_skia::IntRect> {
    let width = size_px.0 as i32;
    let height = size_px.1 as i32;
    let x1 = rect.min.x.round() as i32;
    let y1 = rect.min.y.round() as i32;
    let x2 = rect.max.x.round() as i32;
    let y2 = rect.max.y.round() as i32;

    let clip_x1 = clip.map_or(0, |clip| clip.min.x.ceil() as i32);
    let clip_y1 = clip.map_or(0, |clip| clip.min.y.ceil() as i32);
    let clip_x2 = clip.map_or(width, |clip| clip.max.x.floor() as i32 + 1);
    let clip_y2 = clip.map_or(height, |clip| clip.max.y.floor() as i32 + 1);

    let bounds = tiny_skia::IntRect::from_ltrb(
        x1.max(0).max(clip_x1),
        y1.max(0).max(clip_y1),
        x2.min(width).min(clip_x2),
        y2.min(height).min(clip_y2),
    )?;
    for y in bounds.top()..bounds.bottom() {
        for x in bounds.left()..bounds.right() {
            let index = ((y * width + x) * 4) as usize;
            blend_pixel_over(&mut pixels[index..index + 4], color);
        }
    }
    Some(bounds)
}

pub(super) fn draw_rect_outline(
    pixels: &mut [u8],
    size_px: (u32, u32),
    rect: ViewportRect,
    color: Color,
    thickness: i32,
) {
    let width = size_px.0 as i32;
    let height = size_px.1 as i32;
    let x1 = rect.min.x.round() as i32;
    let y1 = rect.min.y.round() as i32;
    let x2 = rect.max.x.round() as i32;
    let y2 = rect.max.y.round() as i32;
    let thickness = thickness.max(1);

    for y in y1.max(0)..=y2.min(height - 1) {
        for x in x1.max(0)..=x2.min(width - 1) {
            let on_border = x - x1 < thickness
                || x2 - x < thickness
                || y - y1 < thickness
                || y2 - y < thickness;
            if !on_border {
                continue;
            }
            let index = ((y * width + x) * 4) as usize;
            if index + 3 < pixels.len() {
                blend_pixel_over(&mut pixels[index..index + 4], color);
            }
        }
    }
}

pub(super) fn draw_brush_rect(
    pixels: &mut [u8],
    size_px: (u32, u32),
    rect: ViewportRect,
    fill_color: Color,
    outline_color: Color,
) -> Option<tiny_skia::IntRect> {
    draw_rect(pixels, size_px, rect, fill_color);
    draw_rect_outline(pixels, size_px, rect, outline_color, 2);
    // The outline includes its rightmost column and bottom row.
    tiny_skia::IntRect::from_ltrb(
        (rect.min.x.round() as i32).max(0),
        (rect.min.y.round() as i32).max(0),
        (rect.max.x.round() as i32)
            .saturating_add(1)
            .min(size_px.0 as i32),
        (rect.max.y.round() as i32)
            .saturating_add(1)
            .min(size_px.1 as i32),
    )
}

pub(super) fn draw_tooltip_overlay(
    pixels: &mut [u8],
    size_px: (u32, u32),
    tooltip: &TooltipState,
) -> Option<tiny_skia::IntRect> {
    const TOOLTIP_FONT_SIZE: f32 = 13.0;
    const TOOLTIP_PADDING_X: f64 = 8.0;
    const TOOLTIP_PADDING_Y: f64 = 6.0;
    const TOOLTIP_CURSOR_GAP: f64 = 12.0;

    let text_renderer = TextRenderer::new();
    let font = FontConfig::new(FontFamily::SansSerif, TOOLTIP_FONT_SIZE);
    let (text_width, text_height) = text_renderer
        .measure_text(&tooltip.content, &font)
        .unwrap_or_else(|_| {
            (
                tooltip.content.chars().count() as f32 * TOOLTIP_FONT_SIZE * 0.6,
                TOOLTIP_FONT_SIZE * 1.2,
            )
        });

    let tooltip_width = f64::from(text_width) + TOOLTIP_PADDING_X * 2.0;
    let tooltip_height = f64::from(text_height) + TOOLTIP_PADDING_Y * 2.0;
    let view_width = size_px.0 as f64;
    let view_height = size_px.1 as f64;
    let max_left = (view_width - tooltip_width).max(0.0);
    let max_top = (view_height - tooltip_height).max(0.0);

    let mut left = tooltip.position_px.x + TOOLTIP_CURSOR_GAP;
    if left + tooltip_width > view_width {
        left = tooltip.position_px.x - tooltip_width - TOOLTIP_CURSOR_GAP;
    }
    let mut top = tooltip.position_px.y - tooltip_height - TOOLTIP_CURSOR_GAP;
    if top < 0.0 {
        top = tooltip.position_px.y + TOOLTIP_CURSOR_GAP;
    }

    left = left.clamp(0.0, max_left);
    top = top.clamp(0.0, max_top);

    let rect = ViewportRect {
        min: ViewportPoint::new(left, top),
        max: ViewportPoint::new(left + tooltip_width, top + tooltip_height),
    };
    draw_rect(pixels, size_px, rect, Color::from_rgba(255, 255, 220, 220));

    // Rasterize the label through tiny-skia on a sub-image just big enough for
    // the tooltip box. Doing it on the whole overlay costs four passes over
    // every pixel in the frame — copy out, premultiply, demultiply, copy back,
    // the last two with a per-pixel divide — to draw a box covering a fraction
    // of a percent of it. The margin absorbs glyph overhang and antialiasing.
    const TOOLTIP_TEXT_MARGIN: f64 = 8.0;
    let frame_width = i64::from(size_px.0);
    let frame_height = i64::from(size_px.1);
    let sub_x = ((left - TOOLTIP_TEXT_MARGIN).floor() as i64).clamp(0, frame_width);
    let sub_y = ((top - TOOLTIP_TEXT_MARGIN).floor() as i64).clamp(0, frame_height);
    let sub_x2 =
        ((left + tooltip_width + TOOLTIP_TEXT_MARGIN).ceil() as i64).clamp(sub_x, frame_width);
    let sub_y2 =
        ((top + tooltip_height + TOOLTIP_TEXT_MARGIN).ceil() as i64).clamp(sub_y, frame_height);
    let Some(size) = tiny_skia::IntSize::from_wh((sub_x2 - sub_x) as u32, (sub_y2 - sub_y) as u32)
    else {
        log::debug!("Skipping tooltip text render because the tooltip area is empty");
        return None;
    };
    let bounds =
        tiny_skia::IntRect::from_xywh(sub_x as i32, sub_y as i32, size.width(), size.height());

    let frame_row_bytes = size_px.0 as usize * 4;
    let sub_row_bytes = size.width() as usize * 4;
    let sub_origin = (sub_x as usize * 4, sub_y as usize);
    let mut premultiplied = Vec::with_capacity(sub_row_bytes * size.height() as usize);
    for row in 0..size.height() as usize {
        let start = (sub_origin.1 + row) * frame_row_bytes + sub_origin.0;
        premultiplied.extend_from_slice(&pixels[start..start + sub_row_bytes]);
    }
    crate::core::plot::convert_rgba_alpha_mode(
        &mut premultiplied,
        crate::core::AlphaMode::Straight,
        crate::core::AlphaMode::Premultiplied,
    );
    let Some(mut pixmap) = tiny_skia::Pixmap::from_vec(premultiplied, size) else {
        log::debug!("Skipping tooltip text render because tooltip pixmap creation failed");
        return bounds;
    };

    if let Err(err) = text_renderer.render_text(
        &mut pixmap,
        &tooltip.content,
        (left + TOOLTIP_PADDING_X - sub_x as f64) as f32,
        (top + TOOLTIP_PADDING_Y - sub_y as f64) as f32,
        &font,
        Color::from_rgba(24, 24, 24, 255),
    ) {
        log::debug!("Skipping tooltip text render after text rasterization failed: {err}");
        return bounds;
    }

    let rendered = pixmap.take_demultiplied();
    for row in 0..size.height() as usize {
        let destination = (sub_origin.1 + row) * frame_row_bytes + sub_origin.0;
        let source = row * sub_row_bytes;
        pixels[destination..destination + sub_row_bytes]
            .copy_from_slice(&rendered[source..source + sub_row_bytes]);
    }
    bounds
}

/// Format one data coordinate for the tooltip: three decimals in the range
/// where they are readable, scientific notation outside it. A soft-X-ray
/// value of 4.2e-5 must never display as `0.000`.
pub(super) fn format_tooltip_value(value: f64) -> String {
    if value != 0.0 && (value.abs() >= 1e5 || value.abs() < 1e-3) {
        format!("{value:.3e}")
    } else {
        format!("{value:.3}")
    }
}

pub(super) fn tooltip_from_hit(plot: &Plot, hit: &HitResult) -> TooltipState {
    match hit {
        HitResult::SeriesPoint {
            series_index,
            screen_position,
            data_position,
            ..
        } => {
            let coordinates = format!(
                "x={}, y={}",
                format_tooltip_value(data_position.x),
                format_tooltip_value(data_position.y)
            );
            let content = match plot.effective_series_label(*series_index) {
                Some(label) => format!("{label}: {coordinates}"),
                None => coordinates,
            };
            TooltipState {
                content,
                position_px: *screen_position,
            }
        }
        HitResult::HeatmapCell {
            series_index,
            screen_rect,
            row,
            col,
            value,
        } => {
            let cell = format!(
                "row={}, col={}, value={}",
                row,
                col,
                format_tooltip_value(*value)
            );
            TooltipState {
                content: match plot.effective_series_label(*series_index) {
                    Some(label) => format!("{label}: {cell}"),
                    None => cell,
                },
                position_px: screen_rect.max,
            }
        }
        HitResult::None => TooltipState {
            content: String::new(),
            position_px: ViewportPoint::default(),
        },
    }
}
