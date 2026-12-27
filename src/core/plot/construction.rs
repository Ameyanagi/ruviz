use super::*;
use std::collections::HashMap;

struct CachedResolvedData {
    source: PlotData,
    values: Arc<[f64]>,
}

fn resolve_plot_data<'a>(
    source: &'a PlotData,
    time: f64,
    cache: &mut Vec<CachedResolvedData>,
    acknowledgements: &mut Vec<crate::data::StreamingBuffer<f64>>,
) -> ResolvedData<'a> {
    if let Some(values) = source.as_static() {
        return ResolvedData::Cow(Cow::Borrowed(values));
    }

    if let Some(cached) = cache
        .iter()
        .find(|cached| cached.source.shares_source(source))
    {
        return ResolvedData::shared(Arc::clone(&cached.values));
    }

    let values = match source {
        PlotData::Static(_) => {
            unreachable!("static data returned before cache lookup")
        }
        PlotData::Temporal(signal) => signal.at(time),
        PlotData::Reactive(observable) => observable.get(),
        PlotData::Streaming(stream) => {
            let (values, captured) = stream.snapshot_for_render();
            acknowledgements.push(captured);
            values
        }
    };
    let values = Arc::<[f64]>::from(values);
    cache.push(CachedResolvedData {
        source: source.clone(),
        values: Arc::clone(&values),
    });
    ResolvedData::shared(values)
}

fn resolve_plot_text(source: &PlotText, time: f64, cache: &mut Vec<(PlotText, String)>) -> String {
    if let ReactiveValue::Static(value) = source {
        return value.clone();
    }
    if let Some((_, value)) = cache
        .iter()
        .find(|(cached, _)| cached.shares_source(source))
    {
        return value.clone();
    }

    let value = source.resolve(time);
    cache.push((source.clone(), value.clone()));
    value
}

fn resolve_series_for_frame<'a>(
    series: &'a SeriesType,
    time: f64,
    cache: &mut Vec<CachedResolvedData>,
    acknowledgements: &mut Vec<crate::data::StreamingBuffer<f64>>,
) -> Result<ResolvedSeries<'a>> {
    Ok(match series {
        SeriesType::Line { x_data, y_data } => ResolvedSeries::Line {
            x: resolve_plot_data(x_data, time, cache, acknowledgements),
            y: resolve_plot_data(y_data, time, cache, acknowledgements),
        },
        SeriesType::Scatter { x_data, y_data } => ResolvedSeries::Scatter {
            x: resolve_plot_data(x_data, time, cache, acknowledgements),
            y: resolve_plot_data(y_data, time, cache, acknowledgements),
        },
        SeriesType::Bar {
            categories,
            values,
            config,
        } => ResolvedSeries::Bar {
            categories,
            values: resolve_plot_data(values, time, cache, acknowledgements),
            config,
        },
        SeriesType::ErrorBars {
            x_data,
            y_data,
            y_errors,
        } => ResolvedSeries::ErrorBars {
            x: resolve_plot_data(x_data, time, cache, acknowledgements),
            y: resolve_plot_data(y_data, time, cache, acknowledgements),
            y_errors: resolve_plot_data(y_errors, time, cache, acknowledgements),
        },
        SeriesType::ErrorBarsXY {
            x_data,
            y_data,
            x_errors,
            y_errors,
        } => ResolvedSeries::ErrorBarsXY {
            x: resolve_plot_data(x_data, time, cache, acknowledgements),
            y: resolve_plot_data(y_data, time, cache, acknowledgements),
            x_errors: resolve_plot_data(x_errors, time, cache, acknowledgements),
            y_errors: resolve_plot_data(y_errors, time, cache, acknowledgements),
        },
        SeriesType::Histogram {
            data,
            config,
            prepared,
        } => {
            let resolved = resolve_plot_data(data, time, cache, acknowledgements);
            if resolved.is_empty() {
                return Err(PlottingError::EmptyDataSet);
            }
            PlottingError::validate_data(resolved.as_ref())?;
            let data = if let Some(prepared) = prepared {
                prepared.clone()
            } else {
                crate::plots::histogram::calculate_histogram(&resolved.as_ref(), config).map_err(
                    |error| {
                        PlottingError::RenderError(format!("Histogram calculation failed: {error}"))
                    },
                )?
            };
            ResolvedSeries::Histogram { data }
        }
        SeriesType::BoxPlot { data, config } => ResolvedSeries::BoxPlot {
            data: resolve_plot_data(data, time, cache, acknowledgements),
            config: config.clone(),
        },
        other => ResolvedSeries::Other(other),
    })
}

impl Plot {
    /// Create a new Plot with default settings
    ///
    /// Uses matplotlib-compatible defaults:
    /// - Figure size: 6.4 × 4.8 inches
    /// - DPI: 100 (640 × 480 pixels)
    /// - Font size: 10pt base
    /// - Line width: 1.5pt
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// let x = vec![1.0, 2.0, 3.0, 4.0, 5.0];
    /// let y = vec![1.0, 4.0, 9.0, 16.0, 25.0];
    ///
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .end_series()
    ///     .save("plot.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn new() -> Self {
        let config = PlotConfig::default();
        let theme = Theme::default();
        let (width, height) = config.canvas_size();
        let mut layout = LayoutManager::new();
        layout.grid_style.line_width = config.lines.grid_width;
        let display = PlotConfiguration {
            title: None,
            xlabel: None,
            ylabel: None,
            dimensions: (width, height),
            dpi: config.figure.dpi as u32,
            theme,
            text_engine: TextEngineMode::Plain,
            #[cfg(feature = "typst-math")]
            svg_native_text: false,
            config,
        };
        Self {
            display,
            series_mgr: SeriesManager::new(),
            layout,
            render: RenderPipeline::new(),
            annotations: Vec::new(),
            null_policy: NullPolicy::Error,
            pending_ingestion_error: None,
            series_groups: Vec::new(),
            next_group_id: 0,
        }
    }

    /// Create a new Plot with a specific configuration
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let config = PlotConfig::builder()
    ///     .figure(8.0, 6.0)
    ///     .dpi(300.0)
    ///     .build();
    /// Plot::with_config(config).line(&x, &y).save("plot.png")?;
    /// ```
    pub fn with_config(config: PlotConfig) -> Self {
        let (width, height) = config.canvas_size();
        let mut plot = Self::new();
        plot.display.dimensions = (width, height);
        plot.display.dpi = config.figure.dpi as u32;
        plot.layout.grid_style.line_width = config.lines.grid_width;
        plot.display.config = config;
        plot
    }

    /// Create a reusable prepared runtime for repeated frame rendering.
    pub fn prepare(&self) -> PreparedPlot {
        PreparedPlot::new(self.clone())
    }

    /// Prepare a shared interactive rendering session for repeated viewport-aware frames.
    pub fn prepare_interactive(&self) -> InteractivePlotSession {
        InteractivePlotSession::new(self.prepare())
    }

    /// Show or hide a series by index, in the order series were added.
    ///
    /// A hidden series keeps its palette slot and a dimmed legend entry, is
    /// skipped by rendering and hit testing, and does not affect axis
    /// bounds. Out-of-range indices are ignored. For toggling inside a live
    /// view, use
    /// [`InteractivePlotSession::set_series_visible`](crate::core::InteractivePlotSession::set_series_visible)
    /// instead, which re-renders without rebuilding the plot.
    pub fn series_visible(mut self, series_index: usize, visible: bool) -> Self {
        if let Some(series) = self.series_mgr.series.get_mut(series_index) {
            series.visible = visible;
        }
        self
    }

    /// Create a new Plot with a preset style
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// Plot::with_style(PlotStyle::Publication)
    ///     .line(&x, &y)
    ///     .save("paper_figure.png")?;
    /// ```
    pub fn with_style(style: PlotStyle) -> Self {
        Self::with_config(style.config())
    }

    /// Create a new Plot with a specific theme
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// let x = vec![1.0, 2.0, 3.0, 4.0];
    /// let y = vec![1.0, 4.0, 2.0, 3.0];
    ///
    /// Plot::with_theme(Theme::dark())
    ///     .line(&x, &y)
    ///     .end_series()
    ///     .save("dark_plot.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn with_theme(theme: Theme) -> Self {
        Self::new().theme(theme)
    }

    /// Set null handling policy for dataframe-backed numeric ingestion.
    ///
    /// Default is [`NullPolicy::Error`], which fails on null values with
    /// an explicit plotting error.
    pub fn null_policy(mut self, policy: NullPolicy) -> Self {
        self.null_policy = policy;
        self
    }

    pub(super) fn set_pending_ingestion_error(&mut self, err: PlottingError) {
        if let Some(existing) = &mut self.pending_ingestion_error {
            existing.record_additional_error();
        } else {
            self.pending_ingestion_error = Some(PendingIngestionError::from_plotting_error(err));
        }
    }

    pub(super) fn pending_ingestion_error(&self) -> Option<PlottingError> {
        self.pending_ingestion_error
            .as_ref()
            .map(PendingIngestionError::to_plotting_error)
    }

    pub(super) fn register_series_group(&mut self) -> usize {
        let group_id = self.next_group_id;
        self.next_group_id = self
            .next_group_id
            .checked_add(1)
            .expect("series group id overflow");
        self.series_groups.push(SeriesGroupMeta {
            id: group_id,
            label: None,
        });
        group_id
    }

    pub(super) fn set_series_group_label(&mut self, group_id: usize, label: String) {
        let mut found = false;
        if let Some(group) = self
            .series_groups
            .iter_mut()
            .find(|group| group.id == group_id)
        {
            group.label = Some(label);
            found = true;
        }
        debug_assert!(
            found,
            "set_series_group_label called with unknown group_id: {}",
            group_id
        );
    }

    /// The label a series presents in the legend: its own, or — for a series
    /// created inside `Plot::group(...)` without one — its group's label.
    pub(crate) fn effective_series_label(&self, series_index: usize) -> Option<String> {
        let series = self.series_mgr.series.get(series_index)?;
        if let Some(label) = &series.label {
            return Some(label.clone());
        }
        let group_id = series.group_id?;
        self.series_groups
            .iter()
            .find(|group| group.id == group_id)
            .and_then(|group| group.label.clone())
    }

    pub(super) fn collect_legend_items(&self) -> Vec<LegendItem> {
        let mut legend_items = Vec::new();
        let mut seen_group_ids = HashSet::new();
        let group_labels: HashMap<usize, &str> = self
            .series_groups
            .iter()
            .filter_map(|group| group.label.as_deref().map(|label| (group.id, label)))
            .collect();

        for (idx, series) in self.series_mgr.series.iter().enumerate() {
            let palette_slot = self
                .series_mgr
                .auto_color_slots
                .get(idx)
                .copied()
                .flatten()
                .unwrap_or(idx);
            if let Some(group_id) = series.group_id {
                if !seen_group_ids.insert(group_id) {
                    continue;
                }

                let Some(label) = group_labels.get(&group_id).copied() else {
                    continue;
                };

                let default_color = self.display.theme.get_color(palette_slot);
                if let Some(mut item) = series.to_legend_item_with_label(
                    label.to_string(),
                    default_color,
                    &self.display.theme,
                ) {
                    // The entry stands for the whole group, so it carries
                    // every member and dims only when the group is hidden.
                    let members: Vec<usize> = self
                        .series_mgr
                        .series
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.group_id == Some(group_id))
                        .map(|(i, _)| i)
                        .collect();
                    item.dimmed = members.iter().all(|&i| !self.series_mgr.series[i].visible);
                    item.series_indices = members;
                    legend_items.push(item);
                }
                continue;
            }

            legend_items.extend(
                series
                    .to_legend_items(palette_slot, &self.display.theme)
                    .into_iter()
                    .map(|mut item| {
                        item.series_indices = vec![idx];
                        item
                    }),
            );
        }

        // Labelled fills (confidence bands and friends) are annotations, not series,
        // so they never reached the loop above.
        for annotation in &self.annotations {
            if let Annotation::FillBetween { style, .. } = annotation
                && let Some(label) = &style.label
            {
                legend_items.push(LegendItem::area(
                    label.clone(),
                    style.color.with_alpha(style.alpha),
                    style.edge_color,
                ));
            }
        }

        legend_items
    }

    /// Set the theme for the plot (fluent API)
    ///
    /// Available themes include:
    /// - `Theme::light()` - default light theme
    /// - `Theme::dark()` - dark mode theme
    /// - `Theme::seaborn()` - seaborn-style theme
    /// - `Theme::publication()` - publication-ready theme
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// let x: Vec<f64> = (0..100).map(|i| i as f64 * 0.1).collect();
    /// let y: Vec<f64> = x.iter().map(|&v| v.sin()).collect();
    ///
    /// Plot::new()
    ///     .theme(Theme::dark())
    ///     .line(&x, &y)
    ///     .end_series()
    ///     .save("dark_theme.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// | Default | Dark | Seaborn | Publication |
    /// |---------|------|---------|-------------|
    /// | ![Default](https://raw.githubusercontent.com/Ameyanagi/ruviz/main/docs/assets/rustdoc/theme_default.png) | ![Dark](https://raw.githubusercontent.com/Ameyanagi/ruviz/main/docs/assets/rustdoc/theme_dark.png) | ![Seaborn](https://raw.githubusercontent.com/Ameyanagi/ruviz/main/docs/assets/rustdoc/theme_seaborn.png) | ![Publication](https://raw.githubusercontent.com/Ameyanagi/ruviz/main/docs/assets/rustdoc/theme_publication.png) |
    ///
    /// Builder calls use last-call-wins precedence. Applying a theme replaces
    /// the current typography settings, including the font family. Call
    /// [`Plot::font_family`] after `theme` to override the theme's family.
    pub fn theme(mut self, theme: Theme) -> Self {
        self.layout.grid_style.color = theme.grid_color;
        self.display.apply_theme(theme);
        self.layout.grid_style.line_width = self.display.config.lines.grid_width;
        self.layout.legend.font_size = None;
        self
    }

    /// Get the current theme
    pub fn get_theme(&self) -> Theme {
        self.display.theme.clone()
    }

    /// Scale typography by a factor
    ///
    /// This is useful for rendering plots to smaller canvases (like subplots)
    /// where the default font sizes would be too large.
    ///
    /// # Example
    ///
    /// ```rust
    /// use ruviz::prelude::*;
    ///
    /// let plot = Plot::new()
    ///     .line(&[1.0, 2.0], &[1.0, 4.0])
    ///     .end_series()
    ///     .title("Scaled Plot")
    ///     .scale_typography(0.7); // 70% of normal font sizes
    /// ```
    pub fn scale_typography(mut self, factor: f32) -> Self {
        self.display.config.typography = self.display.config.typography.scale(factor);
        self.layout.legend.font_size = None;
        self
    }

    /// Set the plot title
    ///
    /// Long 2D titles wrap at Unicode line-break opportunities within the axes
    /// width. Automatic wrapping uses at most two lines per authored paragraph;
    /// explicit newlines remain hard breaks. When needed, the title shrinks in
    /// 0.25-point steps to the larger of 6 points or 70% of the configured
    /// title size, then ellipsizes the second automatic line. Fixed and
    /// proportional margins remain authoritative, so rendering returns a
    /// layout error if even the minimum title cannot fit. Auto and
    /// content-driven margins omit the title on transient canvases too small
    /// to hold readable text, allowing responsive widgets to keep rendering.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .title("My Plot Title")
    ///     .line(&[1.0, 2.0, 3.0], &[1.0, 4.0, 9.0])
    ///     .end_series()
    ///     .save("titled.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn title(mut self, title: impl Into<data::PlotText>) -> Self {
        self.display.title = Some(title.into());
        self
    }

    /// Set the plot title as reactive text.
    ///
    /// Temporal `Signal` sources are sampled when the plot is rendered:
    /// `render_at()` uses the requested time, while `render()` and `save()` use
    /// `0.0`. Push-based observables use their latest value when the snapshot is
    /// built.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use ruviz::prelude::*;
    /// use ruviz::animation::signal;
    ///
    /// let title_signal = signal::of(|t| format!("Time: {:.2}s", t));
    /// let x = vec![0.0, 1.0, 2.0];
    /// let y = vec![0.0, 0.5, 1.0];
    /// let plot = Plot::new()
    ///     .title_signal(title_signal)
    ///     .line(&x, &y);
    /// ```
    pub fn title_signal(mut self, title: impl Into<data::PlotText>) -> Self {
        self.display.title = Some(title.into());
        self
    }

    /// Set the X-axis label
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .xlabel("Time (s)")
    ///     .ylabel("Amplitude")
    ///     .line(&[0.0, 1.0, 2.0], &[0.0, 0.5, 1.0])
    ///     .end_series()
    ///     .save("labeled.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn xlabel(mut self, label: impl Into<data::PlotText>) -> Self {
        self.display.xlabel = Some(label.into());
        self
    }

    /// Set the X-axis label as reactive text.
    ///
    /// Temporal `Signal` sources are sampled when the plot is rendered:
    /// `render_at()` uses the requested time, while `render()` and `save()` use
    /// `0.0`. Push-based observables use their latest value when the snapshot is
    /// built.
    pub fn xlabel_signal(mut self, label: impl Into<data::PlotText>) -> Self {
        self.display.xlabel = Some(label.into());
        self
    }

    /// Set the Y-axis label
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .ylabel("Temperature (°C)")
    ///     .line(&[1.0, 2.0, 3.0], &[20.0, 22.0, 21.0])
    ///     .end_series()
    ///     .save("ylabel.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn ylabel(mut self, label: impl Into<data::PlotText>) -> Self {
        self.display.ylabel = Some(label.into());
        self
    }

    /// Set the Y-axis label as reactive text.
    ///
    /// Temporal `Signal` sources are sampled when the plot is rendered:
    /// `render_at()` uses the requested time, while `render()` and `save()` use
    /// `0.0`. Push-based observables use their latest value when the snapshot is
    /// built.
    pub fn ylabel_signal(mut self, label: impl Into<data::PlotText>) -> Self {
        self.display.ylabel = Some(label.into());
        self
    }

    /// Set X-axis limits (min, max)
    ///
    /// Passing descending bounds, such as `xlim(10.0, 0.0)`, preserves a
    /// reversed X axis.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .xlim(0.0, 10.0)
    ///     .ylim(-1.0, 1.0)
    ///     .line(&[0.0, 5.0, 10.0], &[0.0, 1.0, 0.0])
    ///     .end_series()
    ///     .save("limits.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn xlim(mut self, min: f64, max: f64) -> Self {
        if min != max && min.is_finite() && max.is_finite() {
            self.layout.x_limits = Some((min, max));
        }
        self
    }

    #[cfg(feature = "animation")]
    pub(crate) fn clear_axis_limits(&mut self) {
        self.layout.x_limits = None;
        self.layout.y_limits = None;
    }

    /// Set Y-axis limits (min, max)
    ///
    /// Passing descending bounds, such as `ylim(10.0, 0.0)`, preserves a
    /// reversed Y axis.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .ylim(0.0, 100.0)
    ///     .line(&[1.0, 2.0, 3.0], &[25.0, 50.0, 75.0])
    ///     .end_series()
    ///     .save("ylim.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn ylim(mut self, min: f64, max: f64) -> Self {
        if min != max && min.is_finite() && max.is_finite() {
            self.layout.y_limits = Some((min, max));
        }
        self
    }

    /// Set the displayed length of one scaled y-axis unit relative to one
    /// scaled x-axis unit.
    ///
    /// A ratio of `1.0` gives equal unit lengths, so a circle on linear axes
    /// remains circular. A ratio of `2.0` makes a y-axis unit twice as long as
    /// an x-axis unit. On logarithmic axes, a unit is one base-10 decade;
    /// symmetric logarithmic axes use their transformed coordinates.
    ///
    /// This fits and centers the axes rectangle inside the available layout
    /// without changing the resolved data limits. By default, plots fill the
    /// available rectangle automatically. The ratio must be finite and positive;
    /// invalid values produce an error when the plot is rendered or saved.
    pub fn data_aspect(mut self, ratio: f64) -> Self {
        if ratio.is_finite() && ratio > 0.0 {
            self.layout.data_aspect = Some(ratio);
        } else {
            self.set_pending_ingestion_error(PlottingError::InvalidData {
                message: "Data aspect ratio must be finite and positive".to_string(),
                position: None,
            });
        }
        self
    }

    /// Use equal displayed lengths for scaled x-axis and y-axis units.
    ///
    /// Equivalent to [`data_aspect(1.0)`](Self::data_aspect).
    pub fn aspect_equal(self) -> Self {
        self.data_aspect(1.0)
    }

    /// Flip the x axis, so it runs from high on the left to low on the right.
    ///
    /// Applies after the axis range resolves, so it composes with auto-scaled
    /// bounds — no need to know the data's extent, which is what descending
    /// [`xlim`](Self::xlim) limits require.
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .line(&[1.0, 2.0, 3.0], &[2.0, 4.0, 3.0])
    ///     .invert_x()
    ///     .save("inverted.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn invert_x(mut self) -> Self {
        self.layout.invert_x = true;
        self
    }

    /// Flip the y axis, so it runs from high at the bottom to low at the top.
    ///
    /// On a horizontal categorical chart this puts the *first* category at the
    /// top, so the categories read in the order they were given:
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .bar(&["First", "Second", "Third"], &[3.0, 1.0, 2.0])
    ///     .horizontal()
    ///     .invert_y()
    ///     .save("ranked.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn invert_y(mut self) -> Self {
        self.layout.invert_y = true;
        self
    }

    /// Set X-axis scale type
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use ruviz::prelude::*;
    ///
    /// // Logarithmic X axis
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .xscale(AxisScale::Log)
    ///     .save("log_x.png")?;
    ///
    /// // Symmetric log for data with zeros or negatives
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .xscale(AxisScale::symlog(1.0))
    ///     .save("symlog_x.png")?;
    /// ```
    pub fn xscale(mut self, scale: AxisScale) -> Self {
        self.layout.x_scale = scale;
        self
    }

    /// Set Y-axis scale type
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use ruviz::prelude::*;
    ///
    /// // Logarithmic Y axis (common for exponential data)
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .yscale(AxisScale::Log)
    ///     .save("log_y.png")?;
    ///
    /// // Log-log plot
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .xscale(AxisScale::Log)
    ///     .yscale(AxisScale::Log)
    ///     .save("loglog.png")?;
    /// ```
    pub fn yscale(mut self, scale: AxisScale) -> Self {
        self.layout.y_scale = scale;
        self
    }

    /// Set canvas dimensions in pixels
    ///
    /// This method automatically scales DPI based on canvas size to maintain
    /// proportional text and element sizes on larger canvases.
    ///
    /// # Deprecation
    ///
    /// Prefer [`Plot::size`], which takes dimensions in inches for
    /// DPI-independent sizing, or [`Plot::size_px`] for pixel-based sizing.
    ///
    /// Note that neither replacement rescales DPI for you: this method's
    /// implicit DPI bump is exactly the behaviour it is deprecated for. To
    /// reproduce it, call `.size_px(w, h).dpi(d)` with the DPI you want.
    #[deprecated(
        since = "0.2.0",
        note = "use `size(width_in, height_in)` for inches or `size_px(width_px, height_px)` for pixels"
    )]
    pub fn dimensions(mut self, width: u32, height: u32) -> Self {
        self.display.dimensions = (width.max(100), height.max(100));

        // Auto-scale DPI based on canvas size relative to reference (640x480)
        // This ensures text maintains proportional size on larger canvases
        let reference_diagonal = ((640.0_f32).powi(2) + (480.0_f32).powi(2)).sqrt();
        let canvas_diagonal = ((width as f32).powi(2) + (height as f32).powi(2)).sqrt();
        let scale_factor = (canvas_diagonal / reference_diagonal).max(1.0);
        let auto_dpi = (REFERENCE_DPI * scale_factor).round().max(100.0);

        self.display.dpi = auto_dpi as u32;
        self.display.config.figure.dpi = auto_dpi;
        self.display.config.figure.width = width as f32 / auto_dpi;
        self.display.config.figure.height = height as f32 / auto_dpi;
        self
    }

    /// Set figure size in inches
    ///
    /// This is the recommended way to set figure size for DPI-independent plots.
    /// The final pixel dimensions are calculated as `width × dpi` by `height × dpi`.
    ///
    /// # Size and DPI Relationship
    ///
    /// | Size (inches) | DPI | Pixel Dimensions |
    /// |---------------|-----|------------------|
    /// | 8×6           | 100 | 800×600          |
    /// | 8×6           | 150 | 1200×900         |
    /// | 8×6           | 300 | 2400×1800        |
    ///
    /// # Arguments
    ///
    /// * `width` - Figure width in inches (minimum 1.0)
    /// * `height` - Figure height in inches (minimum 1.0)
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // Screen display (100 DPI default)
    /// Plot::new()
    ///     .size(8.0, 6.0)  // 800×600 pixels
    ///     .save("screen.png")?;
    ///
    /// // Print quality (300 DPI)
    /// Plot::new()
    ///     .size(8.0, 6.0)  // Same size in inches
    ///     .dpi(300)        // 2400×1800 pixels
    ///     .save("print.png")?;
    /// ```
    pub fn size(mut self, width: f32, height: f32) -> Self {
        self.display.config.figure.width = width.max(1.0);
        self.display.config.figure.height = height.max(1.0);
        // Update legacy fields for backward compatibility
        let (w, h) = self.display.config.canvas_size();
        self.display.dimensions = (w, h);
        self
    }

    /// Set figure size in pixels
    ///
    /// Convenience method for users who prefer to think in pixels.
    /// Internally converts to inches using reference DPI (100).
    ///
    /// # Arguments
    ///
    /// * `width` - Figure width in pixels
    /// * `height` - Figure height in pixels
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// Plot::new()
    ///     .size_px(800, 600)  // 800×600 pixels at 100 DPI
    ///     .save("figure.png")?;
    /// ```
    pub fn size_px(mut self, width: u32, height: u32) -> Self {
        use crate::core::units::REFERENCE_DPI;
        self.display.config.figure.width = width as f32 / REFERENCE_DPI;
        self.display.config.figure.height = height as f32 / REFERENCE_DPI;
        // Update legacy fields
        let (w, h) = self.display.config.canvas_size();
        self.display.dimensions = (w, h);
        self
    }

    pub(crate) fn set_output_pixels(mut self, width: u32, height: u32) -> Self {
        let dpi = self.display.config.figure.dpi;
        if dpi.is_finite() && dpi != 0.0 {
            self.display.config.figure.width = width as f32 / dpi;
            self.display.config.figure.height = height as f32 / dpi;
        }
        self.display.dimensions = (width, height);
        self.render.explicit_output_pixels = Some((width, height));
        self
    }

    pub(crate) fn set_subplot_output_pixels(mut self, width: u32, height: u32) -> Self {
        self = self.set_output_pixels(width, height);
        self.render.allow_subplot_dimensions = true;
        self
    }

    /// Set DPI for export quality
    ///
    /// DPI only affects output resolution, not layout proportions.
    /// Higher DPI produces larger files with more detail.
    ///
    /// The Rust setter clamps values below 72 to 72 DPI. The Python and
    /// TypeScript 2D APIs and their native and WebAssembly bindings reject
    /// values below 72 before calling this setter.
    ///
    /// # Common values
    ///
    /// * 72-100: Screen/web display
    /// * 150: Good quality print
    /// * 300: Publication quality
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// Plot::new()
    ///     .size(6.4, 4.8)  // Same size in inches
    ///     .dpi(300)        // High resolution: 1920×1440 pixels
    ///     .save("print.png")?;
    /// ```
    pub fn dpi(mut self, dpi: u32) -> Self {
        self.render.explicit_dpi = true;
        self.display.config.figure.dpi = dpi.max(72) as f32;
        self.display.dpi = dpi.max(72);
        // Update dimensions to reflect new DPI
        let (w, h) = self.display.config.canvas_size();
        self.display.dimensions = (w, h);
        self
    }

    /// Set maximum output resolution while preserving figure aspect ratio
    ///
    /// This method provides intuitive pixel-based sizing for screen outputs
    /// (PNG, GIF, video) while maintaining consistent visual styling with
    /// matplotlib/seaborn conventions.
    ///
    /// # How it works
    ///
    /// The `max_width` and `max_height` define a bounding box. The output
    /// dimensions are calculated to fit within this box while preserving
    /// the figure's aspect ratio. The internal DPI is automatically set
    /// to achieve the target pixel size.
    ///
    /// # Examples
    ///
    /// ```rust,ignore
    /// // Fit within 1920×1080 (e.g., for HD video)
    /// // Default 4:3 figure → outputs 1440×1080 (height-constrained)
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .max_resolution(1920, 1080)
    ///     .save("plot.png")?;
    ///
    /// // Fit within 1920×1440 (exact fit for 4:3)
    /// // → outputs 1920×1440 at 300 DPI
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .max_resolution(1920, 1440)
    ///     .save("hires.png")?;
    /// ```
    ///
    /// # Comparison with `dpi()`
    ///
    /// - Use `max_resolution()` for screen outputs where you care about pixel dimensions
    /// - Use `dpi()` for print outputs where you care about physical size and resolution
    ///
    /// Both produce identical results when properly configured:
    /// - `.max_resolution(1920, 1440)` ≈ `.dpi(300)` for default 6.4×4.8 figure
    ///
    /// Combined with an explicit `dpi()`, the bounds act as a cap: a DPI whose
    /// output already fits is kept, a larger one is reduced to fit. Bounds
    /// small enough to imply a DPI below the render minimum are still honoured,
    /// exactly like an explicit pixel size.
    pub fn max_resolution(mut self, max_width: u32, max_height: u32) -> Self {
        let fig_width = self.display.config.figure.width;
        let fig_height = self.display.config.figure.height;

        // An explicitly requested DPI is only capped, never raised: with
        // `dpi(300)` already inside the bounds, the bounds change nothing.
        // A default DPI scales freely to fit the requested resolution.
        if self.render.explicit_dpi {
            let current_dpi = self.display.config.figure.dpi;
            if fig_width * current_dpi <= max_width as f32
                && fig_height * current_dpi <= max_height as f32
            {
                return self;
            }
        }

        let aspect = fig_width / fig_height;

        // Try fitting to max_width
        let by_width = (max_width, (max_width as f32 / aspect).round() as u32);

        // Try fitting to max_height
        let by_height = ((max_height as f32 * aspect).round() as u32, max_height);

        // Choose the one that fits within both constraints
        let (width, height) = if by_width.1 <= max_height {
            by_width // Width-constrained
        } else {
            by_height // Height-constrained
        };

        // Calculate DPI to achieve these dimensions with current figure size
        let dpi = width as f32 / fig_width;

        // The bounds are an explicit pixel budget: like an exact pixel size,
        // honour them even when they imply a DPI below the render minimum.
        self.render.allow_subminimum_dpi = dpi < crate::core::constants::dpi::MIN as f32;
        self.display.config.figure.dpi = dpi;
        self.display.dpi = dpi as u32;
        self.display.dimensions = (width, height);
        self
    }

    /// Apply a style preset
    ///
    /// Style presets configure typography, line widths, and spacing
    /// for specific use cases.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// Plot::new()
    ///     .plot_style(PlotStyle::Publication)
    ///     .line(&x, &y)
    ///     .save("paper.png")?;
    /// ```
    pub fn plot_style(mut self, style: PlotStyle) -> Self {
        self.display.config = style.config();
        self.layout.grid_style.line_width = self.display.config.lines.grid_width;
        self.layout.legend.font_size = None;
        let (w, h) = self.display.config.canvas_size();
        self.display.dimensions = (w, h);
        self.display.dpi = self.display.config.figure.dpi as u32;
        self
    }

    /// Set the full plot configuration
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let config = PlotConfig::builder()
    ///     .figure(10.0, 7.5)
    ///     .font_size(14.0)
    ///     .build();
    /// Plot::new().plot_config(config).line(&x, &y).save("plot.png")?;
    /// ```
    pub fn plot_config(mut self, config: PlotConfig) -> Self {
        let (w, h) = config.canvas_size();
        self.display.dimensions = (w, h);
        self.display.dpi = config.figure.dpi as u32;
        self.layout.grid_style.line_width = config.lines.grid_width;
        self.layout.legend.font_size = None;
        self.display.config = config;
        self
    }

    /// Set the base font size in points
    ///
    /// All other font sizes (title, labels, ticks) scale relative to this.
    pub fn font_size(mut self, size: f32) -> Self {
        self.display.config.typography.base_size = size.max(4.0);
        self.layout.legend.font_size = None;
        self
    }

    /// Set the title font size in points (absolute)
    pub fn title_size(mut self, size: f32) -> Self {
        // Convert to scale factor
        self.display.config.typography.title_scale =
            size / self.display.config.typography.base_size;
        self
    }

    /// Set international typography options.
    pub fn text_options(mut self, value: crate::render::TextOptions) -> Self {
        self.display.config.typography.text_options = value;
        self
    }

    /// Set the text language (for example `ja` or `zh-TW`).
    pub fn language(mut self, value: impl Into<String>) -> Self {
        self.display.config.typography.text_options =
            self.display.config.typography.text_options.language(value);
        self
    }

    /// Set the paragraph direction.
    pub fn text_direction(mut self, value: crate::render::TextDirection) -> Self {
        self.display.config.typography.text_options =
            self.display.config.typography.text_options.direction(value);
        self
    }

    /// Set an installed or registered OpenType math font.
    pub fn math_font(mut self, value: impl Into<String>) -> Self {
        self.display.config.typography.text_options =
            self.display.config.typography.text_options.math_font(value);
        self
    }

    /// Set ordered fallback families after the primary font.
    pub fn font_fallbacks<I, S>(mut self, families: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.display.config.typography.text_options = self
            .display
            .config
            .typography
            .text_options
            .font_fallbacks(families);
        self
    }

    /// Set the font family used for plot text.
    ///
    /// This applies to titles, axis labels, tick labels, legends, and text
    /// rendered through Typst when the `typst-math` feature is enabled.
    pub fn font_family<F>(mut self, family: F) -> Self
    where
        F: Into<crate::render::FontFamily>,
    {
        self.display.config.typography.family = family.into();
        self
    }

    /// Set the data line width in points
    pub fn line_width_pt(mut self, width: f32) -> Self {
        self.display.config.lines.data_width = width.max(0.1);
        self
    }

    /// Get the current PlotConfig
    pub fn get_config(&self) -> &PlotConfig {
        &self.display.config
    }

    /// Adjust margins to tightly fit text with custom padding
    ///
    /// # Arguments
    ///
    /// * `pad` - Extra padding in points around text elements
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// Plot::new()
    ///     .line(&x, &y)
    ///     .tight_layout_pad(4.0)  // 4pt extra padding
    ///     .save("plot.png")?;
    /// ```
    pub fn tight_layout_pad(mut self, pad: f32) -> Self {
        let width = self.display.config.figure.width;
        let height = self.display.config.figure.height;

        // Estimate text sizes in inches
        let pad_in = crate::core::pt_to_in(pad);

        // Calculate required top margin (title)
        let top_margin = if self.display.title.is_some() {
            let title_size = self.display.config.typography.title_size();
            let title_pad = self.display.config.spacing.title_pad;
            crate::core::pt_to_in(title_size) + crate::core::pt_to_in(title_pad) + pad_in
        } else {
            pad_in.max(0.1) // Minimal margin
        };

        // Calculate required bottom margin (xlabel + tick labels)
        let tick_size = self.display.config.typography.tick_size();
        let label_size = self.display.config.typography.label_size();
        let tick_pad = self.display.config.spacing.tick_pad;
        let label_pad = self.display.config.spacing.label_pad;

        let bottom_margin = if self.display.xlabel.is_some() {
            crate::core::pt_to_in(tick_size)
                + crate::core::pt_to_in(tick_pad)
                + crate::core::pt_to_in(label_size)
                + crate::core::pt_to_in(label_pad)
                + pad_in
        } else {
            crate::core::pt_to_in(tick_size) + crate::core::pt_to_in(tick_pad) + pad_in
        };

        // Calculate required left margin (ylabel + tick labels)
        // Y-axis tick labels are typically 4-5 characters wide
        let estimated_tick_width = crate::core::pt_to_in(tick_size) * 4.0;

        let left_margin = if self.display.ylabel.is_some() {
            estimated_tick_width
                + crate::core::pt_to_in(tick_pad)
                + crate::core::pt_to_in(label_size)
                + crate::core::pt_to_in(label_pad)
                + pad_in
        } else {
            estimated_tick_width + crate::core::pt_to_in(tick_pad) + pad_in
        };

        // Right margin is minimal (just padding)
        let right_margin = pad_in.max(0.1);

        // Ensure margins don't exceed half the figure size
        let max_horizontal = width * 0.4;
        let max_vertical = height * 0.4;

        self.display.config.margins = MarginConfig::Fixed {
            left: left_margin.min(max_horizontal),
            right: right_margin.min(max_horizontal),
            top: top_margin.min(max_vertical),
            bottom: bottom_margin.min(max_vertical),
        };

        self
    }

    /// Calculate canvas dimensions from config
    pub(super) fn config_canvas_size(&self) -> (u32, u32) {
        self.render
            .explicit_output_pixels
            .unwrap_or_else(|| self.display.config.figure.canvas_size())
    }

    pub(crate) fn fitted_output_size_for_max_pixels(&self, max_size_px: (u32, u32)) -> (u32, u32) {
        self.fitted_output_for_max_pixels(max_size_px).0
    }

    pub(crate) fn fitted_output_for_max_pixels(
        &self,
        max_size_px: (u32, u32),
    ) -> ((u32, u32), f32) {
        let max_width = max_size_px.0.max(1);
        let max_height = max_size_px.1.max(1);
        let figure = &self.display.config.figure;

        if !figure.width.is_finite()
            || !figure.height.is_finite()
            || figure.width <= 0.0
            || figure.height <= 0.0
        {
            let dpi = if figure.dpi.is_finite() && figure.dpi > 0.0 {
                figure.dpi
            } else {
                REFERENCE_DPI
            };
            return ((max_width, max_height), dpi);
        }

        let aspect = figure.width / figure.height;
        let pixels = crate::core::FigureConfig::pixel_dimension;
        let by_width = (max_width, pixels(max_width as f32 / aspect));
        let by_height = (pixels(max_height as f32 * aspect), max_height);
        let (fitted_size, constrained_dpi) = if by_width.1 <= max_height {
            (by_width, max_width as f32 / figure.width)
        } else {
            (by_height, max_height as f32 / figure.height)
        };
        let fitted_size = (
            fitted_size.0.clamp(1, max_width),
            fitted_size.1.clamp(1, max_height),
        );
        let dpi =
            Self::exact_canvas_dpi_for_figure(figure, fitted_size, None).unwrap_or(constrained_dpi);

        (fitted_size, dpi.max(f32::MIN_POSITIVE))
    }

    fn figure_has_valid_size(figure: &crate::core::FigureConfig) -> bool {
        figure.width.is_finite()
            && figure.height.is_finite()
            && figure.width > 0.0
            && figure.height > 0.0
    }

    /// The canvas the renderer will actually allocate for `figure` at `dpi`.
    ///
    /// This must be the same arithmetic as [`FigureConfig::canvas_size`],
    /// which snaps products within representation noise of an integer
    /// instead of truncating. A plain `(width * dpi) as u32` here disagreed
    /// with it by one pixel for many fitted frame sizes, so the base layer
    /// came out one column wider than the overlay raster that shares its
    /// frame size and the composed overlay sheared diagonally.
    ///
    /// [`FigureConfig::canvas_size`]: crate::core::FigureConfig::canvas_size
    fn canvas_size_for_figure_dpi(figure: &crate::core::FigureConfig, dpi: f32) -> (u32, u32) {
        crate::core::FigureConfig {
            dpi,
            ..figure.clone()
        }
        .canvas_size()
    }

    fn next_positive_f32(value: f32) -> f32 {
        if !value.is_finite() || value < 0.0 {
            return value;
        }
        f32::from_bits(value.to_bits().saturating_add(1))
    }

    fn previous_positive_f32(value: f32) -> f32 {
        if !value.is_finite() || value <= 0.0 {
            return value;
        }
        f32::from_bits(value.to_bits().saturating_sub(1))
    }

    fn exact_canvas_dpi_near(
        figure: &crate::core::FigureConfig,
        size_px: (u32, u32),
        dpi: f32,
    ) -> Option<f32> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return None;
        }

        let mut next = dpi;
        let mut previous = dpi;
        for step in 0..=32 {
            if step == 0 {
                if Self::canvas_size_for_figure_dpi(figure, dpi) == size_px {
                    return Some(dpi);
                }
                continue;
            }

            next = Self::next_positive_f32(next);
            if Self::canvas_size_for_figure_dpi(figure, next) == size_px {
                return Some(next);
            }

            previous = Self::previous_positive_f32(previous);
            if Self::canvas_size_for_figure_dpi(figure, previous) == size_px {
                return Some(previous);
            }
        }

        None
    }

    fn exact_canvas_dpi_for_figure(
        figure: &crate::core::FigureConfig,
        size_px: (u32, u32),
        preferred_dpi: Option<f32>,
    ) -> Option<f32> {
        if !Self::figure_has_valid_size(figure) {
            return None;
        }

        let size_px = (size_px.0.max(1), size_px.1.max(1));

        if let Some(dpi) = preferred_dpi.filter(|dpi| dpi.is_finite() && *dpi > 0.0)
            && Self::canvas_size_for_figure_dpi(figure, dpi) == size_px
        {
            return Some(dpi);
        }

        let figure_width = f64::from(figure.width);
        let figure_height = f64::from(figure.height);
        let lower = (f64::from(size_px.0) / figure_width).max(f64::from(size_px.1) / figure_height);
        let upper = (f64::from(size_px.0.saturating_add(1)) / figure_width)
            .min(f64::from(size_px.1.saturating_add(1)) / figure_height);

        if !lower.is_finite() || !upper.is_finite() || lower <= 0.0 || lower >= upper {
            return None;
        }

        let span = upper - lower;
        let width_lower = f64::from(size_px.0) / figure_width;
        let height_lower = f64::from(size_px.1) / figure_height;
        let width_upper = f64::from(size_px.0.saturating_add(1)) / figure_width;
        let height_upper = f64::from(size_px.1.saturating_add(1)) / figure_height;

        [
            lower,
            width_lower,
            height_lower,
            lower + span * 0.125,
            lower + span * 0.25,
            lower + span * 0.5,
            lower + span * 0.75,
            lower + span * 0.875,
            (f64::from(size_px.0) + 0.5) / figure_width,
            (f64::from(size_px.1) + 0.5) / figure_height,
            width_upper,
            height_upper,
            upper,
        ]
        .into_iter()
        .find_map(|dpi| Self::exact_canvas_dpi_near(figure, size_px, dpi as f32))
    }

    pub(super) fn render_scale(&self) -> RenderScale {
        if let Some((width, height)) = self.render.explicit_output_pixels {
            RenderScale::from_canvas_size(width, height, self.display.config.figure.dpi)
        } else {
            self.display.config.figure.render_scale()
        }
    }

    pub(super) fn render_scale_with_device(&self, device_scale: f32) -> RenderScale {
        self.render_scale().with_host_scale(device_scale)
    }

    pub(super) fn x_data_to_pixel(
        plot_area: tiny_skia::Rect,
        x_data: f64,
        x_min: f64,
        x_max: f64,
    ) -> f32 {
        let x_range = x_max - x_min;
        if x_range.abs() < f64::EPSILON {
            plot_area.left() + plot_area.width() * 0.5
        } else {
            plot_area.left() + ((x_data - x_min) / x_range) as f32 * plot_area.width()
        }
    }

    /// Pixel x of every category tick, or `None` when the figure has no
    /// category axis.
    ///
    /// `category_positions` comes from `CategoryAxis::harvest`, which is the one
    /// place that decides where a category sits. This used to carry a second
    /// answer — a `category_count` from which it re-derived bar positions as
    /// `0..n` — so a figure mixing bars with a positioned distribution could get
    /// ticks in one place and boxes in another.
    pub(super) fn categorical_x_tick_pixels(
        plot_area: tiny_skia::Rect,
        x_min: f64,
        x_max: f64,
        category_positions: &[f64],
    ) -> Option<Vec<f32>> {
        (!category_positions.is_empty()).then(|| {
            category_positions
                .iter()
                .map(|&x_pos| Self::x_data_to_pixel(plot_area, x_pos, x_min, x_max))
                .collect()
        })
    }

    fn resolve_style(&self, time: f64) -> ResolvedStyle {
        let config = self.display.config.clone();
        let mut theme = self.display.theme.clone();
        theme.line_width = config.lines.data_width;
        theme.font_family = config.typography.family.as_str().to_string();
        theme.font_size = config.typography.base_size;
        theme.title_font_size = config.typography.title_size();
        theme.legend_font_size = config.typography.legend_size();
        theme.axis_label_font_size = config.typography.label_size();
        theme.tick_label_font_size = config.typography.tick_size();
        theme.grid_color = self.layout.grid_style.color;

        let resolver = StyleResolver::new(&theme);
        let mut color_cache = HashMap::new();
        let mut f32_cache = HashMap::new();
        let mut line_style_cache = HashMap::new();
        let mut marker_style_cache = HashMap::new();
        let mut series_styles = Vec::with_capacity(self.series_mgr.series.len());

        debug_assert_eq!(
            self.series_mgr.series.len(),
            self.series_mgr.auto_color_slots.len()
        );
        for (series_index, series) in self.series_mgr.series.iter().enumerate() {
            let palette_slot = self
                .series_mgr
                .auto_color_slots
                .get(series_index)
                .copied()
                .flatten()
                .unwrap_or(series_index);

            let color = series.props.color.resolve(time, &mut color_cache);
            let line_width = series.props.line_width.resolve(time, &mut f32_cache);
            let line_style = series
                .props
                .line_style
                .resolve(time, &mut line_style_cache)
                .unwrap_or_else(|| theme.line_style.clone());
            let marker_style = series
                .props
                .marker_style
                .resolve(time, &mut marker_style_cache);
            let marker_size = series.props.marker_size.resolve(time, &mut f32_cache);
            let alpha = series.props.alpha.resolve(time, &mut f32_cache);
            let resolved_color = resolver.series_color(color, palette_slot);
            let has_top_level_color = series.props.color.is_set();
            let radar_colors = match &series.series_type {
                SeriesType::Radar { data } => Some(Arc::from(
                    data.series
                        .iter()
                        .enumerate()
                        .map(|(index, _)| {
                            data.config
                                .colors
                                .as_ref()
                                .and_then(|colors| colors.get(index).copied())
                                .filter(|color| *color != Color::TRANSPARENT)
                                .or_else(|| has_top_level_color.then_some(resolved_color))
                                .unwrap_or_else(|| theme.get_color(palette_slot + index))
                        })
                        .collect::<Vec<_>>(),
                )),
                _ => None,
            };

            series_styles.push(ResolvedSeriesStyle {
                color: resolved_color,
                line_width: line_width.map(|width| resolver.line_width(Some(width)).max(0.1)),
                line_style,
                marker_style,
                marker_size: marker_size.map(|size| resolver.marker_size(Some(size)).max(0.1)),
                alpha: resolver.fill_alpha(alpha, 1.0),
                radar_colors,
            });
        }

        let mut legend = self
            .layout
            .legend
            .to_legend(config.typography.legend_size());
        legend.text_color = theme.foreground;
        if self.layout.legend.style.is_none() {
            legend.style.face_color = theme.background;
            legend.style.edge_color = Some(theme.grid_color);
        }

        ResolvedStyle {
            theme,
            config,
            grid_style: self.layout.grid_style.clone(),
            legend,
            series: series_styles,
        }
    }

    pub(super) fn resolve_frame(&self, time: f64) -> Result<ResolvedFrame<'_>> {
        self.resolve_frame_after(time, &[])
    }

    pub(super) fn resolve_frame_after(
        &self,
        time: f64,
        displayed: &[ResolvedStreamingPair],
    ) -> Result<ResolvedFrame<'_>> {
        let style = self.resolve_style(time);
        let mut data_cache = Vec::new();
        let mut streaming_acknowledgements = Vec::new();
        let mut paired_acknowledgements: Vec<ResolvedStreamingPair> = Vec::new();
        let mut resolved = Vec::with_capacity(self.series_mgr.series.len());

        for series in &self.series_mgr.series {
            if series.has_live_streaming_pair() {
                let stream = series
                    .streaming_source
                    .as_ref()
                    .expect("live streaming pair must retain its source");
                let snapshot_index = paired_acknowledgements
                    .iter()
                    .position(|snapshot| snapshot.source.shares_source(stream));
                let snapshot_index = if let Some(index) = snapshot_index {
                    index
                } else {
                    let append = displayed
                        .iter()
                        .find(|pair| pair.source.shares_source(stream))
                        .and_then(|pair| {
                            stream
                                .snapshot_append_since(pair.watermark.sequence())
                                .map(|delta| (Some(pair), delta))
                        });
                    let (previous, (x, y, watermark)) =
                        append.unwrap_or_else(|| (None, stream.snapshot().into_parts()));
                    paired_acknowledgements.push(ResolvedStreamingPair {
                        source: stream.clone(),
                        x: types::StreamingLane::capture(previous.map(|pair| pair.x.as_ref()), x),
                        y: types::StreamingLane::capture(previous.map(|pair| pair.y.as_ref()), y),
                        watermark,
                    });
                    paired_acknowledgements.len() - 1
                };
                let snapshot = &paired_acknowledgements[snapshot_index];
                let x = Arc::clone(&snapshot.x);
                let y = Arc::clone(&snapshot.y);
                resolved.push(match &series.series_type {
                    SeriesType::Line { .. } => ResolvedSeries::Line {
                        x: ResolvedData::Streaming(x),
                        y: ResolvedData::Streaming(y),
                    },
                    SeriesType::Scatter { .. } => ResolvedSeries::Scatter {
                        x: ResolvedData::Streaming(x),
                        y: ResolvedData::Streaming(y),
                    },
                    _ => unreachable!("live paired source is only used by line/scatter"),
                });
            } else {
                resolved.push(resolve_series_for_frame(
                    &series.series_type,
                    time,
                    &mut data_cache,
                    &mut streaming_acknowledgements,
                )?);
            }
        }

        let mut text_cache = Vec::new();
        Ok(ResolvedFrame {
            series: resolved,
            style,
            title: self
                .display
                .title
                .as_ref()
                .map(|title| resolve_plot_text(title, time, &mut text_cache)),
            xlabel: self
                .display
                .xlabel
                .as_ref()
                .map(|label| resolve_plot_text(label, time, &mut text_cache)),
            ylabel: self
                .display
                .ylabel
                .as_ref()
                .map(|label| resolve_plot_text(label, time, &mut text_cache)),
            streaming_acknowledgements,
            paired_acknowledgements,
        })
    }

    pub(super) fn snapshot_series(&self, time: f64) -> Vec<PlotSeries> {
        let mut streaming_snapshots: Vec<(
            crate::data::StreamingXY,
            crate::data::StreamingXYSnapshot,
        )> = Vec::new();
        self.series_mgr
            .series
            .iter()
            .cloned()
            .map(|mut series| {
                if series.has_live_streaming_pair() {
                    let stream = series
                        .streaming_source
                        .as_ref()
                        .expect("live streaming pair must retain its source");
                    let snapshot = if let Some((_, snapshot)) = streaming_snapshots
                        .iter()
                        .find(|(source, _)| source.shares_source(stream))
                    {
                        snapshot.clone()
                    } else {
                        let snapshot = stream.snapshot();
                        streaming_snapshots.push((stream.clone(), snapshot.clone()));
                        snapshot
                    };
                    series.series_type = match &series.series_type {
                        SeriesType::Line { .. } => SeriesType::Line {
                            x_data: PlotData::Static(snapshot.x().to_vec().into()),
                            y_data: PlotData::Static(snapshot.y().to_vec().into()),
                        },
                        SeriesType::Scatter { .. } => SeriesType::Scatter {
                            x_data: PlotData::Static(snapshot.x().to_vec().into()),
                            y_data: PlotData::Static(snapshot.y().to_vec().into()),
                        },
                        _ => unreachable!("live paired source is only used by line/scatter"),
                    };
                    series.streaming_source = Some(stream.captured_through(snapshot.sequence()));
                } else {
                    series.series_type = series.series_type.resolve(time);
                }
                series
            })
            .collect()
    }

    pub(super) fn resolved_style_shell(&self, style: &ResolvedStyle) -> Plot {
        self.apply_resolved_style(self.clone_for_resolved_frame(), style)
    }

    fn apply_resolved_style(&self, mut resolved: Plot, style: &ResolvedStyle) -> Plot {
        resolved.display.theme = style.theme.clone();
        resolved.display.config = style.config.clone();
        resolved.layout.grid_style = style.grid_style.clone();
        resolved.layout.legend.font_size = Some(style.legend.font_size);

        debug_assert_eq!(resolved.series_mgr.series.len(), style.series.len());
        for (series, series_style) in resolved.series_mgr.series.iter_mut().zip(&style.series) {
            // Each write installs this frame's answer and retires the source
            // that produced it; `clear_sources` then catches any property
            // this loop does not name, so a newly declared one cannot survive as
            // a live source that re-samples over the frame.
            series
                .props
                .color
                .replace_resolved(Some(series_style.color));
            series
                .props
                .line_width
                .replace_resolved(series_style.line_width);
            series
                .props
                .line_style
                .replace_resolved(Some(series_style.line_style.clone()));
            series
                .props
                .marker_style
                .replace_resolved(series_style.marker_style);
            series
                .props
                .marker_size
                .replace_resolved(series_style.marker_size);
            series
                .props
                .alpha
                .replace_resolved(Some(series_style.alpha));
            series.resolved_radar_colors = series_style.radar_colors.clone();
            series.props.clear_sources();
        }
        resolved
    }

    pub(super) fn clone_for_resolved_frame(&self) -> Plot {
        Plot {
            display: self.display.clone(),
            series_mgr: SeriesManager {
                series: self
                    .series_mgr
                    .series
                    .iter()
                    .map(PlotSeries::clone_for_resolved_frame)
                    .collect(),
                auto_color_slots: self.series_mgr.auto_color_slots.clone(),
                auto_color_index: self.series_mgr.auto_color_index,
            },
            layout: self.layout.clone(),
            render: self.render.clone(),
            annotations: self.annotations.clone(),
            null_policy: self.null_policy,
            pending_ingestion_error: self.pending_ingestion_error.clone(),
            series_groups: self.series_groups.clone(),
            next_group_id: self.next_group_id,
        }
    }

    pub(crate) fn prepared_frame_plot(
        &self,
        size_px: (u32, u32),
        scale_factor: f32,
        time: f64,
    ) -> Plot {
        let style = self.resolve_style(time);
        let mut plot = self.apply_resolved_style(self.clone(), &style);
        plot.display.title = self
            .display
            .title
            .as_ref()
            .map(|title| data::PlotText::Static(title.resolve(time)));
        plot.display.xlabel = self
            .display
            .xlabel
            .as_ref()
            .map(|label| data::PlotText::Static(label.resolve(time)));
        plot.display.ylabel = self
            .display
            .ylabel
            .as_ref()
            .map(|label| data::PlotText::Static(label.resolve(time)));
        self.configure_prepared_frame_plot(plot, size_px, scale_factor)
    }

    pub(crate) fn prepared_frame_shell(
        &self,
        size_px: (u32, u32),
        scale_factor: f32,
        time: f64,
    ) -> Plot {
        let style = self.resolve_style(time);
        self.prepared_frame_shell_with_style(size_px, scale_factor, &style)
    }

    pub(crate) fn prepared_frame_shell_with_style(
        &self,
        size_px: (u32, u32),
        scale_factor: f32,
        style: &ResolvedStyle,
    ) -> Plot {
        let plot = self.resolved_style_shell(style);
        self.configure_prepared_frame_plot(plot, size_px, scale_factor)
    }

    fn configure_prepared_frame_plot(
        &self,
        mut plot: Plot,
        size_px: (u32, u32),
        scale_factor: f32,
    ) -> Plot {
        let device_scale = Self::sanitize_prepared_scale_factor(scale_factor);
        let size_px = (size_px.0.max(1), size_px.1.max(1));
        plot.render.allow_subplot_dimensions = true;
        let dpi = Self::exact_canvas_dpi_for_figure(
            &plot.display.config.figure,
            size_px,
            Some(plot.display.config.figure.dpi),
        );

        if let Some(dpi) = dpi {
            plot.render.allow_subminimum_dpi = dpi < crate::core::constants::dpi::MIN as f32;
            plot.display.config.figure.dpi = dpi;
            plot.display.dpi = dpi.round().max(1.0) as u32;
            plot.display.dimensions = size_px;
            plot
        } else {
            let dpi = (crate::core::REFERENCE_DPI * device_scale).round().max(1.0) as u32;
            plot.dpi(dpi).set_output_pixels(size_px.0, size_px.1)
        }
    }

    pub(crate) fn sanitize_prepared_scale_factor(scale_factor: f32) -> f32 {
        let min_device_scale = crate::core::constants::dpi::MIN as f32 / crate::core::REFERENCE_DPI;
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            1.0
        } else {
            scale_factor.max(min_device_scale)
        }
    }

    pub(super) fn has_temporal_sources(&self) -> bool {
        self.display
            .title
            .as_ref()
            .is_some_and(|title| title.is_temporal())
            || self
                .display
                .xlabel
                .as_ref()
                .is_some_and(|label| label.is_temporal())
            || self
                .display
                .ylabel
                .as_ref()
                .is_some_and(|label| label.is_temporal())
            || self
                .series_mgr
                .series
                .iter()
                .any(PlotSeries::has_temporal_sources)
    }

    pub(super) fn has_dynamic_style_sources(&self) -> bool {
        // One traversal, on `PlotSeries` itself: a `*_source` field only ever
        // holds a non-static value, so "is set" and "is reactive" agree.
        self.series_mgr
            .series
            .iter()
            .any(PlotSeries::has_reactive_style_sources)
    }

    pub(crate) fn collect_reactive_versions(&self) -> Vec<u64> {
        let mut versions = Vec::new();
        for text in [
            self.display.title.as_ref(),
            self.display.xlabel.as_ref(),
            self.display.ylabel.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(version) = text.current_version() {
                versions.push(version);
            }
        }

        for series in &self.series_mgr.series {
            series.collect_source_versions(&mut versions);
        }

        versions
    }

    pub(crate) fn subscribe_push_updates(
        &self,
        callback: SharedReactiveCallback,
        teardowns: &mut Vec<ReactiveTeardown>,
    ) {
        for text in [
            self.display.title.as_ref(),
            self.display.xlabel.as_ref(),
            self.display.ylabel.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            text.subscribe_push_updates(Arc::clone(&callback), teardowns);
        }

        for series in &self.series_mgr.series {
            series.subscribe_push_updates(&callback, teardowns);
        }
    }

    pub(super) fn mark_reactive_sources_rendered(&self) {
        for series in &self.series_mgr.series {
            series.mark_rendered_sources();
        }
    }

    pub(super) fn acknowledge_rendered_snapshot(&self, live_plot: &Self) {
        self.mark_reactive_sources_rendered();
        for series in &live_plot.series_mgr.series {
            series.mark_unpaired_streaming_sources_rendered();
        }
    }

    /// Get font size in pixels for rendering
    pub(super) fn font_size_px(&self, points: f32) -> f32 {
        self.render_scale().points_to_pixels(points)
    }

    /// Get line width in pixels for rendering
    pub(super) fn line_width_px(&self, points: f32) -> f32 {
        self.render_scale().points_to_pixels(points)
    }

    /// Convert legacy logical pixels (authored at REFERENCE_DPI) to output pixels.
    pub(super) fn logical_px(&self, logical_pixels: f32) -> f32 {
        self.render_scale().logical_pixels_to_pixels(logical_pixels)
    }

    /// Calculate DPI-scaled canvas dimensions
    /// **Deprecated**: Use config_canvas_size() instead
    pub(super) fn dpi_scaled_dimensions(&self) -> (u32, u32) {
        self.config_canvas_size()
    }

    /// Calculate DPI scaling factor
    /// **Deprecated**: Use config.figure.dpi with pt_to_px/in_to_px instead
    pub(super) fn dpi_scale(&self) -> f32 {
        self.render_scale().reference_scale()
    }

    /// Calculate DPI-scaled font size
    /// **Deprecated**: Use font_size_px() with config.typography instead
    pub fn dpi_scaled_font_size(&self, base_size: f32) -> f32 {
        pt_to_px(base_size, self.display.config.figure.dpi)
    }

    /// Calculate DPI-scaled line width
    /// **Deprecated**: Use line_width_px() with config.lines instead
    pub fn dpi_scaled_line_width(&self, base_width: f32) -> f32 {
        pt_to_px(base_width, self.display.config.figure.dpi)
    }

    /// Set margin around plot area
    ///
    /// The margin is specified as a fraction of the canvas size (0.0 to 0.5).
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use ruviz::prelude::*;
    ///
    /// Plot::new()
    ///     .margin(0.15)  // 15% margin on all sides
    ///     .line(&[1.0, 2.0, 3.0], &[1.0, 4.0, 9.0])
    ///     .end_series()
    ///     .save("margin.png")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn margin(mut self, margin: f32) -> Self {
        let margin = margin.clamp(0.0, 0.5);
        self.display.config.margins = MarginConfig::Proportional {
            left: margin,
            right: margin,
            top: margin,
            bottom: margin,
        };
        self
    }

    /// Force tick labels into scientific (`true`) or plain (`false`) notation
    /// on both axes. Unset, each axis picks automatically per range.
    pub fn scientific_notation(mut self, enabled: bool) -> Self {
        self.layout.scientific_notation = Some(enabled);
        self
    }

    /// Trade exactness for speed on large data.
    ///
    /// Off (the default), every series renders exactly. On, the renderer may
    /// substitute cheaper approximations whose output is close to, but not
    /// byte-identical with, exact rendering. Currently that means two things:
    /// a scatter series whose point count exceeds the plot pixel count
    /// renders through density aggregation (see `ScatterConfig::density`)
    /// instead of compositing every marker, and a marked solid line's stroke
    /// takes the same min/max column reduction a bare solid line always gets,
    /// while its markers stay complete. An explicit `.density(...)` on a
    /// series always wins over the automatic scatter upgrade.
    pub fn fast(mut self, enabled: bool) -> Self {
        self.render.fast = enabled;
        self
    }
}
