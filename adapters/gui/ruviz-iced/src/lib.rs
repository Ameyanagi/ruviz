//! Native [`iced`] integration for [`ruviz`].
//!
//! The adapter follows Iced's Elm architecture: applications own a
//! [`PlotState`] (or [`Plot3DState`]), route the opaque [`Message`] through
//! [`PlotState::update`], return the resulting [`Task`], and include
//! [`PlotState::subscription`] in their application subscription.
//!
//! Rendering is image-backed and never happens in a widget `view`, `layout`, or
//! `draw` callback. CPU rendering is the default. The `gpu` feature only
//! enables ruviz GPU rendering followed by image readback; it is not a
//! zero-copy Iced texture path.

mod state;
mod widget;

use std::sync::Arc;

use iced::Task;
use iced::advanced::image;
use ruviz::core::{
    AlphaMode, HitResult, Image, PlotContextMenuAction, PlottingError, RenderedLayer,
    StampedInteractiveLayers, source_over_straight_rgba,
};

#[cfg(feature = "3d")]
use ruviz::core::{PickHit3D, RenderStamp3D, RenderedImage3D};

pub use iced;
pub use ruviz;
#[cfg(feature = "3d")]
pub use state::{Plot3DState, interactive_3d, static_view_3d};
pub use state::{PlotState, interactive, static_view};
#[cfg(feature = "3d")]
pub use widget::{Plot3DWidget, plot3d};
pub use widget::{PlotWidget, plot};

#[derive(Clone, Debug)]
struct StateIncarnation(Arc<()>);

impl StateIncarnation {
    fn new() -> Self {
        Self(Arc::new(()))
    }
}

impl PartialEq for StateIncarnation {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for StateIncarnation {}

/// Whether a widget accepts plot interaction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Presentation {
    /// Resize and redraw with plot gestures initially disabled.
    ///
    /// The context menu remains available for save, copy, and enabling
    /// interaction.
    Static,
    /// Enable pan, zoom, hover, selection, reset, and 3D camera interaction.
    #[default]
    Interactive,
}

/// When Iced uploads a newly rendered 2D image.
///
/// Both modes rasterize the plot on a worker and keep the previous image
/// visible until the base and overlay allocations are ready.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum UploadMode {
    /// Ask Iced to upload in the background. This keeps GPU waits off the UI
    /// thread and works even if the widget is absent from the current view.
    #[default]
    Background,
    /// Upload during the next widget redraw to reduce presentation latency.
    /// This can block the UI while the renderer completes the transfer. Use
    /// this for a visible, frequently changing plot after measuring frame times.
    OnRedraw,
}

/// Iced layout policy for a plot widget.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sizing {
    /// Consume the available width and height.
    Fill,
    /// Request an exact logical size.
    Fixed { width: f32, height: f32 },
}

impl Default for Sizing {
    fn default() -> Self {
        Self::Fixed {
            width: 640.0,
            height: 480.0,
        }
    }
}

impl Sizing {
    fn logical_fallback(self) -> (f64, f64) {
        match self {
            Self::Fill => (640.0, 480.0),
            Self::Fixed { width, height } => {
                (f64::from(width.max(1.0)), f64::from(height.max(1.0)))
            }
        }
    }
}

/// Observable adapter event produced while handling an Iced message.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Event {
    /// The latest render failed. Superseded renders are intentionally omitted.
    Error(PlottingError),
    /// A 2D click changed the selected hit.
    SelectionChanged(HitResult),
    /// A 2D click completed inside the fitted plot image.
    Clicked2D(HitResult),
    /// The current 2D hover hit, or `None` after the pointer leaves.
    Hovered2D(Option<HitResult>),
    /// A plot was reset to its initial 2D viewport.
    ViewReset,
    /// Pan, wheel zoom, or rectangular zoom changed the 2D viewport.
    ViewChanged,
    /// A pointer capture or drag was cancelled.
    DragCancelled,
    /// Plot interaction was enabled or disabled from the context menu.
    InteractionToggled(bool),
    /// The currently presented image was copied to the native clipboard.
    ImageCopied,
    /// The currently presented image was saved as a PNG.
    ImageSaved,
    /// A 3D click picked a scene primitive.
    #[cfg(feature = "3d")]
    Picked3D(PickHit3D),
    /// Orbit, pan, or zoom changed the authoritative 3D camera.
    #[cfg(feature = "3d")]
    CameraChanged(ruviz::core::CameraSnapshot3D),
    /// A 3D view was reset to its initial camera.
    #[cfg(feature = "3d")]
    CameraReset,
}

/// Result of updating adapter-owned state.
///
/// Return [`into_task`](Self::into_task) (usually after mapping it into the
/// application's message enum) and inspect [`event`](Self::event) when the host
/// wants selection, pick, reset, or error callbacks.
pub struct Update {
    task: Task<Message>,
    events: Vec<Event>,
}

impl Update {
    fn none() -> Self {
        Self {
            task: Task::none(),
            events: Vec::new(),
        }
    }

    fn task(task: Task<Message>) -> Self {
        Self {
            task,
            events: Vec::new(),
        }
    }

    fn with_event(task: Task<Message>, event: Event) -> Self {
        Self {
            task,
            events: vec![event],
        }
    }

    /// First event produced by this update, if any.
    ///
    /// Use [`Self::events`] when an input can produce multiple events.
    pub fn event(&self) -> Option<&Event> {
        self.events.first()
    }

    /// All observable events produced by this update.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Consume the update and return its Iced task.
    pub fn into_task(self) -> Task<Message> {
        self.task
    }

    /// Consume the update and split it into task and event.
    pub fn into_parts(self) -> (Task<Message>, Vec<Event>) {
        (self.task, self.events)
    }
}

/// Opaque Iced message routed to [`PlotState::update`] or
/// [`Plot3DState::update`].
///
/// Keeping adapter internals opaque lets applications wrap one or many plot
/// messages without coupling themselves to render scheduling details.
#[derive(Clone, Debug)]
pub struct Message(MessageKind);

#[derive(Clone, Debug)]
enum MessageKind {
    Widget2D(WidgetEvent),
    Changed2D,
    Rendered2D {
        incarnation: StateIncarnation,
        request_id: ruviz::core::ScheduledRequestId,
        change_revision: ruviz::core::InteractiveChangeRevision,
        result: Result<PreparedLayers, PlottingError>,
    },
    Allocated2D {
        incarnation: StateIncarnation,
        request_id: ruviz::core::ScheduledRequestId,
        layers: Option<Arc<StampedInteractiveLayers>>,
        allocations: Vec<(LayerRole, Result<image::Allocation, String>)>,
    },
    #[cfg(feature = "3d")]
    Widget3D(WidgetEvent),
    #[cfg(feature = "3d")]
    Rendered3D {
        incarnation: StateIncarnation,
        request_id: ruviz::core::ScheduledRequestId,
        result: Result<Rendered3DFrame, PlottingError>,
    },
    #[cfg(feature = "3d")]
    Allocated3D {
        incarnation: StateIncarnation,
        request_id: ruviz::core::ScheduledRequestId,
        stamp: RenderStamp3D,
        size_px: (u32, u32),
        source_alpha: AlphaMode,
        allocation: Result<image::Allocation, String>,
    },
    #[cfg(any(feature = "clipboard", feature = "file-dialog"))]
    ContextActionCompleted(Result<ContextActionCompletion, PlottingError>),
}

#[cfg(any(feature = "clipboard", feature = "file-dialog"))]
#[derive(Clone, Copy, Debug)]
enum ContextActionCompletion {
    #[cfg(feature = "clipboard")]
    ImageCopied,
    #[cfg(feature = "file-dialog")]
    ImageSaved,
    #[cfg(feature = "file-dialog")]
    SaveCancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PointerButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum WidgetEvent {
    BoundsChanged {
        logical_size: (f64, f64),
    },
    ScaleFactorChanged(f32),
    PointerMoved(Option<(f64, f64)>),
    /// Newest hover position observed while the presented frame was stale.
    ///
    /// Carries no geometry-derived data, so it is safe to route while a render
    /// is in flight; the state replays it once the next frame is current.
    HoverCoalesced {
        position_px: (f64, f64),
    },
    PointerPressed {
        position_px: (f64, f64),
        button: PointerButton,
    },
    PointerReleased {
        position_px: (f64, f64),
        button: PointerButton,
    },
    DoubleClick {
        position_px: (f64, f64),
    },
    Wheel {
        position_px: (f64, f64),
        delta_y: f32,
    },
    ContextMenuAction(PlotContextMenuAction),
    CancelDrag,
    Escape,
}

/// Which stacked layer an allocation belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LayerRole {
    Base,
    Overlay,
}

/// One layer's upload plan, decided on the render worker thread.
///
/// `Reuse` is the fast path: the freshly rendered layer is `Arc`-identical to
/// the presented one, so the existing Iced allocation stays valid and nothing
/// is uploaded again.
#[derive(Clone, Debug)]
enum LayerUpload {
    Reuse(image::Allocation),
    New(image::Handle),
}

/// Layered render output plus the Iced handles built for it off the UI thread.
#[derive(Clone, Debug)]
struct PreparedLayers {
    // Share the payload across render, redraw and allocation messages. This
    // also keeps a host application's message enum small on every input event.
    layers: Arc<StampedInteractiveLayers>,
    base: LayerUpload,
    overlay: Option<LayerUpload>,
}

/// Base and overlay images already presented, used to detect reusable layers.
#[derive(Clone, Debug, Default)]
struct PresentedLayerSources {
    base: Option<(RenderedLayer, image::Allocation)>,
    overlay: Option<(RenderedLayer, image::Allocation)>,
}

impl PresentedLayerSources {
    fn upload(
        previous: Option<&(RenderedLayer, image::Allocation)>,
        current: &RenderedLayer,
    ) -> LayerUpload {
        match previous {
            Some((image, allocation)) if image.same_buffer_as(current) => {
                LayerUpload::Reuse(allocation.clone())
            }
            _ => LayerUpload::New(iced_handle(current)),
        }
    }

    fn plan(&self, layers: StampedInteractiveLayers) -> PreparedLayers {
        let base = Self::upload(self.base.as_ref(), &layers.base);
        let overlay = layers
            .overlay
            .as_ref()
            .map(|overlay| Self::upload(self.overlay.as_ref(), overlay));
        PreparedLayers {
            layers: Arc::new(layers),
            base,
            overlay,
        }
    }
}

#[cfg(feature = "3d")]
#[derive(Clone, Debug)]
struct Rendered3DFrame {
    stamp: RenderStamp3D,
    size_px: (u32, u32),
    source_alpha: AlphaMode,
    handle: image::Handle,
}

#[cfg(feature = "3d")]
impl Rendered3DFrame {
    fn new(rendered: RenderedImage3D) -> Self {
        Self {
            stamp: rendered.stamp,
            size_px: (rendered.image.width, rendered.image.height),
            source_alpha: rendered.image.alpha_mode(),
            handle: iced_handle_owned(rendered.image),
        }
    }
}

/// A cheap, immutable snapshot of the exact image currently presented by Iced.
///
/// Capturing a snapshot shares its pixel buffers. Call [`Self::into_image`] on
/// a worker or inside an Iced [`Task::perform`] to compose an owned RGBA image
/// without blocking the UI. The snapshot remains valid after a redraw or plot
/// replacement and includes any presented tooltip or selection overlay.
#[derive(Clone, Debug)]
pub struct PlotSnapshot {
    source: ExportSource,
    size_px: (u32, u32),
}

impl PlotSnapshot {
    /// Physical pixel dimensions of the captured image.
    pub const fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    /// Compose the captured layers into a straight-alpha RGBA image.
    ///
    /// This allocates one full image and visits every pixel when an overlay
    /// is present. It does not render the plot again.
    pub fn into_image(self) -> Result<Image, PlottingError> {
        let (width, height, pixels) = self.source.compose()?;
        Ok(Image::from_straight_rgba(width, height, pixels))
    }
}

#[derive(Clone, Debug)]
struct PresentedImage {
    allocation: image::Allocation,
    /// Overlay drawn over `allocation` in the same fitted rectangle. `None`
    /// means no crosshair, tooltip, selection, or dynamic annotation is active.
    overlay: Option<image::Allocation>,
    size_px: (u32, u32),
    source_alpha: AlphaMode,
}

impl PresentedImage {
    fn snapshot(&self) -> PlotSnapshot {
        PlotSnapshot {
            source: ExportSource {
                base: self.handle().clone(),
                overlay: self.overlay_handle().cloned(),
            },
            size_px: self.size_px,
        }
    }

    fn handle(&self) -> &image::Handle {
        self.allocation.handle()
    }

    fn overlay_handle(&self) -> Option<&image::Handle> {
        self.overlay.as_ref().map(image::Allocation::handle)
    }
}

/// Presented layers retained for "Save PNG" and "Copy image".
#[derive(Clone, Debug)]
struct ExportSource {
    base: image::Handle,
    overlay: Option<image::Handle>,
}

impl ExportSource {
    /// Flatten the presented layers into one straight-alpha RGBA buffer.
    ///
    /// Export is not a hot path, so the composite that the layered
    /// presentation avoids per frame is paid here instead, once per action.
    fn compose(self) -> Result<(u32, u32, Vec<u8>), PlottingError> {
        let (width, height, base) = rgba_parts(self.base)?;
        let mut pixels = base.to_vec();
        if let Some(overlay) = self.overlay {
            let (overlay_width, overlay_height, overlay) = rgba_parts(overlay)?;
            if (overlay_width, overlay_height) != (width, height) {
                return Err(PlottingError::RenderError(
                    "ruviz-iced overlay layer does not match the base image size".to_owned(),
                ));
            }
            for (destination, source) in pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(overlay.as_chunks::<4>().0.iter())
            {
                let composed = source_over_straight_rgba(
                    [
                        destination[0],
                        destination[1],
                        destination[2],
                        destination[3],
                    ],
                    [source[0], source[1], source[2], source[3]],
                );
                destination.copy_from_slice(&composed);
            }
        }
        Ok((width, height, pixels))
    }
}

fn rgba_parts(handle: image::Handle) -> Result<(u32, u32, bytes::Bytes), PlottingError> {
    match handle {
        image::Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => Ok((width, height, pixels)),
        _ => Err(PlottingError::RenderError(
            "ruviz-iced export received an unexpected non-RGBA image handle".to_owned(),
        )),
    }
}

/// Keep a layer alive for Iced without copying its pixel buffer.
struct LayerPixels(RenderedLayer);

impl AsRef<[u8]> for LayerPixels {
    fn as_ref(&self) -> &[u8] {
        self.0.pixels()
    }
}

fn iced_handle(layer: &RenderedLayer) -> image::Handle {
    // Iced expects straight RGBA. Opaque premultiplied pixels already have
    // exactly those values. Scan alpha once on the worker for a new buffer,
    // skipping even that scan when a straight view is available.
    let source = if !layer.has_straight_view()
        && layer
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255)
    {
        layer.clone()
    } else {
        RenderedLayer::from_straight_image(Arc::clone(layer.image()))
    };
    image::Handle::from_rgba(
        layer.width(),
        layer.height(),
        bytes::Bytes::from_owner(LayerPixels(source)),
    )
}

/// Owned-pixel variant for producers that do not retain an [`Arc<Image>`].
#[cfg(feature = "3d")]
fn iced_handle_owned(image: Image) -> image::Handle {
    debug_assert_eq!(image.alpha_mode(), AlphaMode::Straight);
    image::Handle::from_rgba(image.width, image.height, image.pixels)
}
