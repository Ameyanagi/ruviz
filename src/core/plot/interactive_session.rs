use super::{
    BackendOperation, Image, Plot, PlotData, PlotSeries, PreparedPlot, ReactiveSubscription,
    RenderedLayer, ResolvedData, ResolvedFrame, ResolvedSeries, SeriesType, TextEngineMode,
};
use crate::{
    axes::{AxisScale, expand_degenerate_range},
    core::{
        Annotation, CoordinateTransform, FillStyle, LayoutCalculator, LayoutConfig, MarginConfig,
        PlotLayout, PlottingError, REFERENCE_DPI, RenderScale, Result, ShapeStyle,
    },
    render::{
        Color, FontConfig, FontFamily, LineStyle, MarkerStyle, TextRenderer, Theme,
        skia::SkiaRenderer,
    },
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

thread_local! {
    static ACTIVE_RENDER_SESSIONS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
}

static NEXT_ANNOTATION_SESSION_TOKEN: AtomicU64 = AtomicU64::new(1);
static NEXT_INTERACTIVE_SESSION_TOKEN: AtomicU64 = AtomicU64::new(1);

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Opaque, monotonically increasing revision of an interactive session.
///
/// Revisions may be compared for equality and ordering, but their numeric
/// representation is intentionally private. A revision is meaningful only for
/// the session that produced it.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct InteractiveChangeRevision {
    era: u64,
    sequence: u64,
}

impl InteractiveChangeRevision {
    fn checked_next(self) -> Option<Self> {
        if self.sequence == u64::MAX {
            Some(Self {
                era: self.era.checked_add(1)?,
                sequence: 0,
            })
        } else {
            Some(Self {
                era: self.era,
                sequence: self.sequence + 1,
            })
        }
    }
}

type ChangeCallback = Arc<dyn Fn(InteractiveChangeRevision) + Send + Sync + 'static>;

struct ChangeHubState {
    next_subscription_id: u64,
    revision: InteractiveChangeRevision,
    last_host_change: Option<InteractiveChangeRevision>,
    exhausted: bool,
    dispatching: bool,
    pending: VecDeque<PendingChange>,
    callbacks: HashMap<u64, ChangeCallback>,
}

struct PendingChange {
    revision: InteractiveChangeRevision,
    callbacks: Vec<ChangeCallback>,
}

impl Default for ChangeHubState {
    fn default() -> Self {
        Self {
            next_subscription_id: 0,
            revision: InteractiveChangeRevision {
                era: 0,
                sequence: 0,
            },
            last_host_change: None,
            exhausted: false,
            dispatching: false,
            pending: VecDeque::new(),
            callbacks: HashMap::new(),
        }
    }
}

#[derive(Default)]
struct ChangeHub {
    state: Mutex<ChangeHubState>,
}

impl fmt::Debug for ChangeHub {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock_recover(&self.state);
        formatter
            .debug_struct("ChangeHub")
            .field("revision", &state.revision)
            .field("pending_count", &state.pending.len())
            .field("dispatching", &state.dispatching)
            .field("subscription_count", &state.callbacks.len())
            .finish()
    }
}

impl ChangeHub {
    fn revision(&self) -> InteractiveChangeRevision {
        lock_recover(&self.state).revision
    }

    fn is_exhausted(&self) -> bool {
        lock_recover(&self.state).exhausted
    }

    fn subscribe<F>(self: &Arc<Self>, callback: F) -> InteractiveChangeSubscription
    where
        F: Fn(InteractiveChangeRevision) + Send + Sync + 'static,
    {
        let mut state = lock_recover(&self.state);
        let mut id = state.next_subscription_id.wrapping_add(1).max(1);
        while state.callbacks.contains_key(&id) {
            id = id.wrapping_add(1).max(1);
        }
        state.next_subscription_id = id;
        state.callbacks.insert(id, Arc::new(callback));
        InteractiveChangeSubscription {
            hub: Arc::downgrade(self),
            id,
        }
    }

    fn notify(&self) -> InteractiveChangeRevision {
        self.enqueue_change(false)
    }

    fn notify_reactive(&self) -> InteractiveChangeRevision {
        self.enqueue_change(true)
    }

    fn enqueue_change(&self, reactive: bool) -> InteractiveChangeRevision {
        let (revision, should_dispatch) = {
            let mut state = lock_recover(&self.state);
            let Some(revision) = state.revision.checked_next() else {
                state.exhausted = true;
                return state.revision;
            };
            state.revision = revision;
            if !reactive {
                state.last_host_change = Some(revision);
            }
            let mut callbacks = state
                .callbacks
                .iter()
                .map(|(&id, callback)| (id, Arc::clone(callback)))
                .collect::<Vec<_>>();
            callbacks.sort_unstable_by_key(|(id, _)| *id);
            state.pending.push_back(PendingChange {
                revision,
                callbacks: callbacks
                    .into_iter()
                    .map(|(_, callback)| callback)
                    .collect(),
            });
            let should_dispatch = !state.dispatching;
            if should_dispatch {
                state.dispatching = true;
            }
            (revision, should_dispatch)
        };

        if !should_dispatch {
            return revision;
        }

        let mut dispatch_guard = ChangeDispatchGuard {
            hub: self,
            armed: true,
        };
        let mut first_panic = None;
        loop {
            let pending = {
                let mut state = lock_recover(&self.state);
                match state.pending.pop_front() {
                    Some(pending) => Some(pending),
                    None => {
                        state.dispatching = false;
                        dispatch_guard.armed = false;
                        None
                    }
                }
            };
            let Some(pending) = pending else {
                break;
            };
            for callback in pending.callbacks {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(pending.revision);
                }));
                if first_panic.is_none()
                    && let Err(payload) = result
                {
                    first_panic = Some(payload);
                }
            }
        }
        if let Some(payload) = first_panic {
            std::panic::resume_unwind(payload);
        }
        revision
    }

    fn unsubscribe(&self, id: u64) {
        lock_recover(&self.state).callbacks.remove(&id);
    }
}

struct ChangeDispatchGuard<'a> {
    hub: &'a ChangeHub,
    armed: bool,
}

impl Drop for ChangeDispatchGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            lock_recover(&self.hub.state).dispatching = false;
        }
    }
}

/// Active subscription to all changes that can require an interactive redraw.
///
/// Dropping the subscription unregisters its callback. Callbacks always run
/// after session locks have been released and may safely query or mutate the
/// session.
pub struct InteractiveChangeSubscription {
    hub: Weak<ChangeHub>,
    id: u64,
}

impl fmt::Debug for InteractiveChangeSubscription {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InteractiveChangeSubscription")
            .field("active", &(self.hub.strong_count() > 0))
            .finish_non_exhaustive()
    }
}

impl Drop for InteractiveChangeSubscription {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.unsubscribe(self.id);
        }
    }
}

/// Opaque identity of a fully committed interactive frame.
///
/// A stamp identifies the session, published base image, and state and data
/// captured by the renderer. Check it with [`InteractivePlotSession::is_render_stamp_current`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct InteractiveRenderStamp {
    session_token: u64,
    base_generation: u64,
    mutation_epoch: u64,
    dirty_epoch: u64,
}

/// Opaque identifier for a dynamic annotation owned by one interactive session.
///
/// IDs remain valid only for the session that created them and until the
/// annotation is removed.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AnnotationId {
    session_token: u64,
    value: u64,
}

#[derive(Debug)]
struct DynamicAnnotations {
    session_token: u64,
    next_id: u64,
    revision: u64,
    entries: std::collections::BTreeMap<u64, Annotation>,
}

impl DynamicAnnotations {
    fn new() -> Self {
        // Atomic::try_update requires Rust 1.95; retain support for Rust 1.92.
        #[allow(deprecated)]
        let session_token = NEXT_ANNOTATION_SESSION_TOKEN
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |token| {
                token.checked_add(1)
            })
            .expect("interactive annotation session token space exhausted");
        Self {
            session_token,
            next_id: 1,
            revision: 0,
            entries: std::collections::BTreeMap::new(),
        }
    }

    fn require_local_id(&self, id: AnnotationId) -> Result<u64> {
        if id.session_token != self.session_token || !self.entries.contains_key(&id.value) {
            return Err(PlottingError::UnknownAnnotationId);
        }
        Ok(id.value)
    }

    fn next_revision(&self) -> Result<u64> {
        self.revision.checked_add(1).ok_or_else(|| {
            PlottingError::RenderError("dynamic annotation revision exhausted".to_string())
        })
    }
}

struct ActiveRenderGuard {
    session_id: usize,
}

impl ActiveRenderGuard {
    fn enter(session_id: usize) -> Result<Self> {
        let inserted = ACTIVE_RENDER_SESSIONS.with(|sessions| {
            sessions
                .try_borrow_mut()
                .map(|mut sessions| sessions.insert(session_id))
                .unwrap_or(false)
        });
        if !inserted {
            return Err(PlottingError::RenderError(
                "reentrant interactive render request".to_string(),
            ));
        }
        Ok(Self { session_id })
    }
}

impl Drop for ActiveRenderGuard {
    fn drop(&mut self) {
        ACTIVE_RENDER_SESSIONS.with(|sessions| {
            if let Ok(mut sessions) = sessions.try_borrow_mut() {
                sessions.remove(&self.session_id);
            }
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportPoint {
    pub x: f64,
    pub y: f64,
}

impl ViewportPoint {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportRect {
    pub min: ViewportPoint,
    pub max: ViewportPoint,
}

impl ViewportRect {
    pub fn from_points(a: ViewportPoint, b: ViewportPoint) -> Self {
        Self {
            min: ViewportPoint::new(a.x.min(b.x), a.y.min(b.y)),
            max: ViewportPoint::new(a.x.max(b.x), a.y.max(b.y)),
        }
    }

    pub fn contains(&self, point: ViewportPoint) -> bool {
        point.x >= self.min.x
            && point.x <= self.max.x
            && point.y >= self.min.y
            && point.y <= self.max.y
    }

    pub fn width(&self) -> f64 {
        self.max.x - self.min.x
    }

    pub fn height(&self) -> f64 {
        self.max.y - self.min.y
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InteractiveViewportSnapshot {
    pub zoom_level: f64,
    pub pan_offset: ViewportPoint,
    pub base_bounds: ViewportRect,
    pub visible_bounds: ViewportRect,
    pub plot_area: ViewportRect,
    pub selected_count: usize,
}

/// Current interactive view bounds and their configured axis scales.
///
/// Unlike [`InteractiveViewportSnapshot`], this snapshot reads only the
/// session's current pending view state and immutable scale configuration. It
/// does not require layout or render geometry, and therefore may be used before
/// the first render or after input whose result has not yet been displayed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InteractiveViewBoundsSnapshot {
    /// The session's current base bounds.
    pub base_bounds: ViewportRect,
    /// The session's current pending visible bounds.
    pub visible_bounds: ViewportRect,
    /// The configured X-axis scale used to interpret the bounds.
    pub x_scale: AxisScale,
    /// The configured Y-axis scale used to interpret the bounds.
    pub y_scale: AxisScale,
}

const MIN_ZOOM_LEVEL: f64 = 0.1;
const MAX_ZOOM_LEVEL: f64 = 100.0;
const VIEWPORT_EPSILON: f64 = 1e-9;
const HIT_TEST_TOLERANCE_LOGICAL_PX: f64 = 8.0;
const MIN_INDEXED_POINT_COUNT: usize = 256;
const MAX_INDEX_QUERY_CELLS: u64 = 4096;

#[cfg(not(target_arch = "wasm32"))]
type FrameTimer = Instant;

#[cfg(target_arch = "wasm32")]
type FrameTimer = ();

#[cfg(not(target_arch = "wasm32"))]
fn start_frame_timer() -> FrameTimer {
    Instant::now()
}

#[cfg(target_arch = "wasm32")]
fn start_frame_timer() -> FrameTimer {}

#[cfg(not(target_arch = "wasm32"))]
fn elapsed_frame_time(start: FrameTimer) -> Duration {
    start.elapsed()
}

#[cfg(target_arch = "wasm32")]
fn elapsed_frame_time(_start: FrameTimer) -> Duration {
    Duration::ZERO
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FramePacing {
    #[default]
    Display,
    FixedHz(u16),
    Manual,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum QualityPolicy {
    Interactive,
    #[default]
    Balanced,
    Publication,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RenderTargetKind {
    #[default]
    Image,
    Surface,
}

/// Snapshot APIs require the newest data through final commit. Display
/// adapters can show a coherent intermediate image while a stream advances.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrameOutput {
    Composed,
    Layers,
    DisplayLayers,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SurfaceCapability {
    #[default]
    Unsupported,
    FallbackImage,
    FastPath,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DirtyDomains {
    pub layout: bool,
    pub data: bool,
    pub overlay: bool,
    pub temporal: bool,
    pub interaction: bool,
}

impl DirtyDomains {
    fn with_all() -> Self {
        Self {
            layout: true,
            data: true,
            overlay: true,
            temporal: true,
            interaction: true,
        }
    }

    fn mark(&mut self, domain: DirtyDomain) {
        match domain {
            DirtyDomain::Layout => self.layout = true,
            DirtyDomain::Data => self.data = true,
            DirtyDomain::Overlay => self.overlay = true,
            DirtyDomain::Temporal => self.temporal = true,
            DirtyDomain::Interaction => self.interaction = true,
        }
    }

    fn clear_base(&mut self) {
        self.layout = false;
        self.data = false;
        self.temporal = false;
        self.interaction = false;
    }

    fn clear_overlay(&mut self) {
        self.overlay = false;
    }

    fn needs_base_render(&self) -> bool {
        self.layout || self.data || self.temporal || self.interaction
    }

    fn allows_stream_append(&self) -> bool {
        self.data && !self.layout && !self.temporal && !self.interaction
    }

    #[cfg(test)]
    fn needs_overlay_render(&self) -> bool {
        self.overlay || self.interaction
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirtyDomain {
    Layout,
    Data,
    Overlay,
    Temporal,
    Interaction,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrameStats {
    pub frame_count: u64,
    pub last_frame_time: Duration,
    pub average_frame_time: Duration,
    /// Reciprocal of the last core render duration, excluding the UI, upload,
    /// waiting for a new input and display synchronization.
    pub current_fps: f64,
    /// Explicit nonzero `FixedHz` target. The session does not know the
    /// monitor refresh rate when the host controls display pacing.
    pub target_fps: Option<f64>,
    pub last_target: RenderTargetKind,
    pub last_surface_capability: SurfaceCapability,
}

impl Default for FrameStats {
    fn default() -> Self {
        Self {
            frame_count: 0,
            last_frame_time: Duration::ZERO,
            average_frame_time: Duration::ZERO,
            current_fps: 0.0,
            target_fps: None,
            last_target: RenderTargetKind::Image,
            last_surface_capability: SurfaceCapability::Unsupported,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LayerRenderState {
    pub base_dirty: bool,
    pub overlay_dirty: bool,
    pub used_incremental_data: bool,
}

#[derive(Clone, Debug)]
pub struct LayerImages {
    pub base: Arc<Image>,
    pub overlay: Option<Arc<Image>>,
}

#[derive(Clone, Debug)]
pub struct InteractiveFrame {
    pub image: Arc<Image>,
    pub layers: LayerImages,
    pub layer_state: LayerRenderState,
    pub stats: FrameStats,
    pub target: RenderTargetKind,
    pub surface_capability: SurfaceCapability,
}

/// Render result used by presentation integrations that must associate an image
/// with the exact interactive geometry generation that produced it.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct InteractiveFrameWithGeneration {
    pub frame: InteractiveFrame,
    pub base_generation: u64,
}

/// A committed interactive frame and its opaque currentness stamp.
///
/// Presentation adapters should retain the stamp alongside the displayed
/// frame and validate it with
/// [`InteractivePlotSession::is_render_stamp_current`] before using geometry
/// derived from that frame.
#[derive(Clone, Debug)]
pub struct StampedInteractiveFrame {
    /// Rendered frame associated with the stamp.
    pub frame: InteractiveFrame,
    /// Base-image generation used by the frame's interaction geometry.
    pub base_generation: u64,
    render_stamp: InteractiveRenderStamp,
}

impl StampedInteractiveFrame {
    /// Returns the opaque identity of this committed frame.
    pub fn render_stamp(&self) -> InteractiveRenderStamp {
        self.render_stamp
    }
}

/// A committed interactive frame delivered as separate layers, plus its opaque
/// currentness stamp.
///
/// This is the result of
/// [`InteractivePlotSession::render_layers_stamped`]. It carries no composed
/// image: the base and overlay layers are handed over untouched so a
/// presentation adapter can blend them itself (typically as two stacked GPU
/// textures). Skipping the CPU composite is what makes overlay-only redraws
/// cheap — the base layer keeps the same buffer across them, so an adapter can
/// compare with [`RenderedLayer::same_buffer_as`] and re-upload only the
/// overlay. The two layers may differ in alpha representation; see
/// [`InteractivePlotSession::render_layers_stamped`].
///
/// Everything else matches [`StampedInteractiveFrame`] exactly: the same frame
/// is committed to the session, and `base_generation` / [`render_stamp`] carry
/// the identical currentness contract, validated with
/// [`InteractivePlotSession::is_render_stamp_current`].
///
/// [`render_stamp`]: Self::render_stamp
#[derive(Clone, Debug)]
pub struct StampedInteractiveLayers {
    /// Base layer, in whichever alpha representation the renderer produced
    /// natively. Upload [`RenderedLayer::pixels`] directly, or call
    /// [`RenderedLayer::image`] if you need straight-alpha bytes.
    pub base: RenderedLayer,
    /// Overlay layer, or `None` when nothing overlay-drawn is active.
    pub overlay: Option<RenderedLayer>,
    overlay_update: Option<(Weak<Image>, tiny_skia::IntRect)>,
    /// Which layers were re-rendered for this frame.
    pub layer_state: LayerRenderState,
    /// Frame statistics recorded for this frame.
    pub stats: FrameStats,
    /// Base-image generation used by the frame's interaction geometry.
    pub base_generation: u64,
    /// Render target the layers were produced for.
    pub target: RenderTargetKind,
    /// Whether a surface presenter may upload the base layer directly.
    pub surface_capability: SurfaceCapability,
    render_stamp: InteractiveRenderStamp,
}

impl StampedInteractiveLayers {
    /// Previous overlay and the changed rectangle as `[x, y, width, height]`
    /// in backing pixels. Upload just this region of the new overlay if the
    /// previous image is still installed (compare with [`Arc::ptr_eq`]).
    /// When no update is available or a frame was skipped, use the full layer.
    pub fn overlay_update(&self) -> Option<(Arc<Image>, [usize; 4])> {
        let (previous, rect) = self.overlay_update.as_ref()?;
        Some((
            previous.upgrade()?,
            [
                rect.x() as usize,
                rect.y() as usize,
                rect.width() as usize,
                rect.height() as usize,
            ],
        ))
    }

    /// Returns the opaque identity of this committed frame.
    pub fn render_stamp(&self) -> InteractiveRenderStamp {
        self.render_stamp
    }
}

/// Internal result of one `render_to_target` call.
///
/// The public entry points project from this. Keeping the base layer in its
/// native representation here is what lets `render_layers_stamped` skip the
/// straight-alpha normalization that the composed and Surface paths need.
struct RenderOutcome {
    base_layer: RenderedLayer,
    overlay: Option<Arc<Image>>,
    overlay_update: Option<(Weak<Image>, tiny_skia::IntRect)>,
    /// Composed straight-alpha frame; `None` when composition was skipped.
    composed: Option<Arc<Image>>,
    layer_state: LayerRenderState,
    stats: FrameStats,
    target: RenderTargetKind,
    surface_capability: SurfaceCapability,
    base_generation: u64,
    render_stamp: InteractiveRenderStamp,
}

impl RenderOutcome {
    /// Project into the composed public frame, materializing straight alpha.
    fn into_stamped_frame(self) -> StampedInteractiveFrame {
        let base = Arc::clone(self.base_layer.image());
        StampedInteractiveFrame {
            base_generation: self.base_generation,
            render_stamp: self.render_stamp,
            frame: InteractiveFrame {
                image: self.composed.unwrap_or_else(|| Arc::clone(&base)),
                layers: LayerImages {
                    base,
                    overlay: self.overlay,
                },
                layer_state: self.layer_state,
                stats: self.stats,
                target: self.target,
                surface_capability: self.surface_capability,
            },
        }
    }

    /// Project into the uncomposed public layers, converting nothing.
    fn into_stamped_layers(self) -> StampedInteractiveLayers {
        StampedInteractiveLayers {
            base: self.base_layer,
            overlay: self.overlay.map(RenderedLayer::from_straight_image),
            overlay_update: self.overlay_update,
            layer_state: self.layer_state,
            stats: self.stats,
            base_generation: self.base_generation,
            target: self.target,
            surface_capability: self.surface_capability,
            render_stamp: self.render_stamp,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImageTarget {
    pub size_px: (u32, u32),
    pub scale_factor: f32,
    pub time_seconds: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceTarget {
    pub size_px: (u32, u32),
    pub scale_factor: f32,
    pub time_seconds: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlotInputEvent {
    Resize {
        size_px: (u32, u32),
        scale_factor: f32,
    },
    SetTime {
        time_seconds: f64,
    },
    Zoom {
        factor: f64,
        center_px: ViewportPoint,
    },
    ZoomRect {
        region_px: ViewportRect,
    },
    Pan {
        delta_px: ViewportPoint,
    },
    Hover {
        position_px: ViewportPoint,
    },
    ClearHover,
    ResetView,
    SelectAt {
        position_px: ViewportPoint,
    },
    ClearSelection,
    BrushStart {
        position_px: ViewportPoint,
    },
    BrushMove {
        position_px: ViewportPoint,
    },
    BrushEnd {
        position_px: ViewportPoint,
    },
    ShowTooltip {
        content: String,
        position_px: ViewportPoint,
    },
    HideTooltip,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HitResult {
    None,
    SeriesPoint {
        series_index: usize,
        point_index: usize,
        screen_position: ViewportPoint,
        data_position: ViewportPoint,
        distance_px: f64,
    },
    HeatmapCell {
        series_index: usize,
        row: usize,
        col: usize,
        value: f64,
        screen_rect: ViewportRect,
    },
}

#[derive(Clone, Debug)]
pub struct InteractivePlotSession {
    inner: Arc<InteractivePlotSessionInner>,
}

impl InteractivePlotSession {
    /// The DPI a scale-1 PNG export of this session stamps into its `pHYs`
    /// chunk — the same value [`Plot::render_png_bytes`] stamps, so a session
    /// export and a direct export of the same figure are byte-identical.
    /// An embedder rendering at a device scale factor multiplies it in: the
    /// figure covers the same physical size with denser pixels.
    ///
    /// [`Plot::render_png_bytes`]: crate::core::Plot::render_png_bytes
    pub fn export_dpi(&self) -> f32 {
        self.inner.prepared.dpi()
    }
}

#[derive(Debug)]
struct InteractivePlotSessionInner {
    session_token: Option<u64>,
    prepared: PreparedPlot,
    annotations: Mutex<DynamicAnnotations>,
    frame_pacing: Mutex<FramePacing>,
    quality_policy: Mutex<QualityPolicy>,
    prefer_gpu: Mutex<bool>,
    reactive_subscription: Mutex<ReactiveSubscription>,
    render_gate: Mutex<()>,
    state: Mutex<SessionState>,
    dirty: Arc<Mutex<DirtyDomains>>,
    // All changes advance dirty_epoch. Only host changes (including resize,
    // navigation and invalidation) advance mutation_epoch. Both are sampled
    // while holding dirty, in the same critical section as the dirty flags.
    dirty_epoch: Arc<AtomicU64>,
    mutation_epoch: AtomicU64,
    epoch_exhausted: Arc<AtomicBool>,
    stats: Mutex<FrameStats>,
    change_hub: Arc<ChangeHub>,
    #[cfg(test)]
    render_test_hook: Mutex<Option<RenderTestHook>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RenderEpoch {
    output: FrameOutput,
    mutation: u64,
    dirty: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RenderTestPoint {
    BeforeDirtyMark,
    BeforeBoundsUpdate,
    BeforeBasePublication,
    AfterBasePublication,
    BeforeOverlayRefreshCommit,
    BeforeFinalCommit,
}

#[cfg(test)]
#[derive(Clone, Debug)]
struct RenderTestHook {
    point: RenderTestPoint,
    entered: Arc<std::sync::Barrier>,
    release: Arc<std::sync::Barrier>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DataBounds {
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
}

impl DataBounds {
    fn from_limits(x_min: f64, x_max: f64, y_min: f64, y_max: f64) -> Self {
        Self {
            x_min,
            x_max,
            y_min,
            y_max,
        }
    }

    fn width(&self) -> f64 {
        self.x_max - self.x_min
    }

    fn height(&self) -> f64 {
        self.y_max - self.y_min
    }

    fn center(&self) -> ViewportPoint {
        ViewportPoint::new(
            (self.x_min + self.x_max) * 0.5,
            (self.y_min + self.y_max) * 0.5,
        )
    }

    fn from_screen_corners(top_left: ViewportPoint, bottom_right: ViewportPoint) -> Self {
        Self::from_limits(top_left.x, bottom_right.x, bottom_right.y, top_left.y)
    }

    fn from_viewport_rect(bounds: ViewportRect) -> Self {
        Self::from_limits(bounds.min.x, bounds.max.x, bounds.min.y, bounds.max.y)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct TooltipState {
    content: String,
    position_px: ViewportPoint,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TooltipSource {
    Hover,
    Manual,
}

#[derive(Clone, Debug)]
struct SessionState {
    size_px: (u32, u32),
    scale_factor: f32,
    time_seconds: f64,
    data_bounds: DataBounds,
    base_bounds: DataBounds,
    visible_bounds: DataBounds,
    pending_visible_restore: Option<DataBounds>,
    zoom_level: f64,
    pan_offset: ViewportPoint,
    hovered: Option<HitResult>,
    selected: Vec<HitResult>,
    brush_anchor: Option<ViewportPoint>,
    brushed_region: Option<ViewportRect>,
    tooltip: Option<TooltipState>,
    tooltip_source: Option<TooltipSource>,
    base_generation: u64,
    base_cache: Option<InteractiveFrameCache>,
    overlay_cache: Option<OverlayFrameCache>,
    geometry: Option<GeometrySnapshot>,
    /// Series toggled off via [`InteractivePlotSession::set_series_visible`].
    /// Ordered so the frame key stays deterministic.
    hidden_series: std::collections::BTreeSet<usize>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            size_px: (0, 0),
            scale_factor: 1.0,
            time_seconds: 0.0,
            data_bounds: DataBounds::default(),
            base_bounds: DataBounds::default(),
            visible_bounds: DataBounds::default(),
            pending_visible_restore: None,
            zoom_level: 1.0,
            pan_offset: ViewportPoint::default(),
            hovered: None,
            selected: Vec::new(),
            brush_anchor: None,
            brushed_region: None,
            tooltip: None,
            tooltip_source: None,
            base_generation: 0,
            base_cache: None,
            overlay_cache: None,
            geometry: None,
            hidden_series: std::collections::BTreeSet::new(),
        }
    }
}

impl SessionState {
    fn publish_base_cache(&mut self, mut cache: InteractiveFrameCache) -> Result<u64> {
        let generation = self.base_generation.checked_add(1).ok_or_else(|| {
            PlottingError::RenderError("interactive base frame generation exhausted".to_string())
        })?;
        cache.generation = generation;
        self.base_cache = Some(cache);
        self.base_generation = generation;
        Ok(generation)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct InteractiveFrameKey {
    size_px: (u32, u32),
    scale_bits: u32,
    time_bits: Option<u64>,
    x_min_bits: u64,
    x_max_bits: u64,
    y_min_bits: u64,
    y_max_bits: u64,
    versions: Vec<u64>,
    hidden_series: Vec<usize>,
}

#[derive(Clone, Debug)]
enum DisplayedData {
    Static,
    Shared(Arc<[f64]>),
    Streaming(Arc<super::types::StreamingLane>),
}

impl DisplayedData {
    fn capture(source: &PlotData, resolved: &ResolvedData<'_>) -> Self {
        if source.is_static() {
            Self::Static
        } else if let ResolvedData::Streaming(lane) = resolved {
            Self::Streaming(Arc::clone(lane))
        } else {
            Self::Shared(
                resolved
                    .shared_arc()
                    .expect("dynamic frame data must use owned shared storage"),
            )
        }
    }

    fn values<'a>(&'a self, source: &'a PlotData) -> Option<&'a [f64]> {
        match self {
            Self::Static => source.as_static().map(Vec::as_slice),
            Self::Shared(values) => Some(values),
            Self::Streaming(lane) => Some(lane.values()),
        }
    }
}

#[derive(Clone, Debug)]
struct DisplayedSeriesData {
    x: DisplayedData,
    y: DisplayedData,
}

#[derive(Clone, Debug)]
struct DisplayedFrameData {
    series: Vec<Option<DisplayedSeriesData>>,
}

impl DisplayedFrameData {
    fn capture(plot: &Plot, frame: &ResolvedFrame<'_>) -> Self {
        let series = plot
            .series_mgr
            .series
            .iter()
            .zip(&frame.series)
            .map(|(series, resolved)| match (&series.series_type, resolved) {
                (
                    SeriesType::Line { x_data, y_data }
                    | SeriesType::Scatter { x_data, y_data }
                    | SeriesType::ErrorBars { x_data, y_data, .. }
                    | SeriesType::ErrorBarsXY { x_data, y_data, .. },
                    ResolvedSeries::Line { x, y }
                    | ResolvedSeries::Scatter { x, y }
                    | ResolvedSeries::ErrorBars { x, y, .. }
                    | ResolvedSeries::ErrorBarsXY { x, y, .. },
                ) => Some(DisplayedSeriesData {
                    x: DisplayedData::capture(x_data, x),
                    y: DisplayedData::capture(y_data, y),
                }),
                _ => None,
            })
            .collect();
        Self { series }
    }

    fn xy<'a>(&'a self, plot: &'a Plot, series_index: usize) -> Option<(&'a [f64], &'a [f64])> {
        let displayed = self.series.get(series_index)?.as_ref()?;
        let series = plot.series_mgr.series.get(series_index)?;
        let (x_data, y_data) = match &series.series_type {
            SeriesType::Line { x_data, y_data }
            | SeriesType::Scatter { x_data, y_data }
            | SeriesType::ErrorBars { x_data, y_data, .. }
            | SeriesType::ErrorBarsXY { x_data, y_data, .. } => (x_data, y_data),
            _ => return None,
        };
        Some((displayed.x.values(x_data)?, displayed.y.values(y_data)?))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum AxisScaleIdentity {
    Linear,
    Log,
    SymLog { linthresh_bits: u64 },
}

impl From<&AxisScale> for AxisScaleIdentity {
    fn from(scale: &AxisScale) -> Self {
        match scale {
            AxisScale::Linear => Self::Linear,
            AxisScale::Log => Self::Log,
            AxisScale::SymLog { linthresh } => Self::SymLog {
                linthresh_bits: linthresh.to_bits(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PointHitIndexKey {
    frame_key: InteractiveFrameKey,
    plot_area_bits: [u32; 4],
    x_scale: AxisScaleIdentity,
    y_scale: AxisScaleIdentity,
    cell_size_bits: u64,
}

impl PointHitIndexKey {
    fn from_geometry(geometry: &GeometrySnapshot, cell_size_px: f64) -> Self {
        Self {
            frame_key: geometry.key.clone(),
            plot_area_bits: [
                geometry.plot_area.left().to_bits(),
                geometry.plot_area.top().to_bits(),
                geometry.plot_area.right().to_bits(),
                geometry.plot_area.bottom().to_bits(),
            ],
            x_scale: AxisScaleIdentity::from(&geometry.x_scale),
            y_scale: AxisScaleIdentity::from(&geometry.y_scale),
            cell_size_bits: cell_size_px.to_bits(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct IndexedPoint {
    point_index: usize,
    screen_position: ViewportPoint,
    data_position: ViewportPoint,
}

#[derive(Clone, Debug)]
struct ScreenSpacePointGrid {
    origin: ViewportPoint,
    cell_size_px: f64,
    cells: HashMap<(i64, i64), Vec<usize>>,
    points: Vec<IndexedPoint>,
}

impl ScreenSpacePointGrid {
    fn build(x: &[f64], y: &[f64], geometry: &GeometrySnapshot, cell_size_px: f64) -> Option<Self> {
        if x.len().min(y.len()) < MIN_INDEXED_POINT_COUNT
            || !cell_size_px.is_finite()
            || cell_size_px <= 0.0
            || !geometry.plot_area.width().is_finite()
            || !geometry.plot_area.height().is_finite()
            || geometry.plot_area.width() <= 0.0
            || geometry.plot_area.height() <= 0.0
        {
            return None;
        }

        let origin = ViewportPoint::new(
            geometry.plot_area.left() as f64,
            geometry.plot_area.top() as f64,
        );
        let mut cells = HashMap::<(i64, i64), Vec<usize>>::new();
        let mut points = Vec::with_capacity(x.len().min(y.len()));
        for (point_index, (&x_val, &y_val)) in x.iter().zip(y.iter()).enumerate() {
            let data_position = ViewportPoint::new(x_val, y_val);
            if !geometry.contains_transformable_data(data_position) {
                continue;
            }
            let screen_position = geometry.data_to_screen(data_position);
            if !screen_position.x.is_finite() || !screen_position.y.is_finite() {
                continue;
            }
            let Some(cell) = grid_cell(screen_position, origin, cell_size_px) else {
                continue;
            };
            let indexed_position = points.len();
            points.push(IndexedPoint {
                point_index,
                screen_position,
                data_position,
            });
            cells.entry(cell).or_default().push(indexed_position);
        }

        (points.len() >= MIN_INDEXED_POINT_COUNT).then_some(Self {
            origin,
            cell_size_px,
            cells,
            points,
        })
    }

    fn nearest(&self, position_px: ViewportPoint, tolerance_px: f64) -> GridQueryResult {
        let Some((min_col, min_row)) = grid_cell(
            ViewportPoint::new(position_px.x - tolerance_px, position_px.y - tolerance_px),
            self.origin,
            self.cell_size_px,
        ) else {
            return GridQueryResult::Fallback;
        };
        let Some((max_col, max_row)) = grid_cell(
            ViewportPoint::new(position_px.x + tolerance_px, position_px.y + tolerance_px),
            self.origin,
            self.cell_size_px,
        ) else {
            return GridQueryResult::Fallback;
        };
        let Some(min_col) = min_col.checked_sub(1) else {
            return GridQueryResult::Fallback;
        };
        let Some(min_row) = min_row.checked_sub(1) else {
            return GridQueryResult::Fallback;
        };
        let Some(max_col) = max_col.checked_add(1) else {
            return GridQueryResult::Fallback;
        };
        let Some(max_row) = max_row.checked_add(1) else {
            return GridQueryResult::Fallback;
        };
        let Some(column_count) = inclusive_cell_count(min_col, max_col) else {
            return GridQueryResult::Fallback;
        };
        let Some(row_count) = inclusive_cell_count(min_row, max_row) else {
            return GridQueryResult::Fallback;
        };
        if column_count.saturating_mul(row_count) > MAX_INDEX_QUERY_CELLS {
            return GridQueryResult::Fallback;
        }

        let mut best = None::<PointHitCandidate>;
        for row in min_row..=max_row {
            for col in min_col..=max_col {
                let Some(indexed_positions) = self.cells.get(&(col, row)) else {
                    continue;
                };
                for &indexed_position in indexed_positions {
                    let point = self.points[indexed_position];
                    let distance = screen_distance(position_px, point.screen_position);
                    if distance > tolerance_px {
                        continue;
                    }
                    let should_replace = best.as_ref().is_none_or(|current| {
                        distance < current.distance_px
                            || (distance == current.distance_px
                                && point.point_index < current.point_index)
                    });
                    if should_replace {
                        best = Some(PointHitCandidate {
                            point_index: point.point_index,
                            screen_position: point.screen_position,
                            data_position: point.data_position,
                            distance_px: distance,
                        });
                    }
                }
            }
        }
        GridQueryResult::Indexed(best)
    }
}

#[derive(Clone, Debug)]
struct PointHitIndex {
    key: PointHitIndexKey,
    series: Vec<Option<ScreenSpacePointGrid>>,
}

type LazyPointHitIndex = Arc<OnceLock<Arc<PointHitIndex>>>;

impl PointHitIndex {
    fn build(
        plot: &Plot,
        displayed_data: &DisplayedFrameData,
        geometry: &GeometrySnapshot,
    ) -> Self {
        let cell_size_px = geometry.logical_pixels_to_pixels(HIT_TEST_TOLERANCE_LOGICAL_PX);
        let series = plot
            .series_mgr
            .series
            .iter()
            .enumerate()
            .map(|(series_index, series)| match &series.series_type {
                SeriesType::Line { .. }
                | SeriesType::Scatter { .. }
                | SeriesType::ErrorBars { .. }
                | SeriesType::ErrorBarsXY { .. } => displayed_data
                    .xy(plot, series_index)
                    .and_then(|(x, y)| ScreenSpacePointGrid::build(x, y, geometry, cell_size_px)),
                _ => None,
            })
            .collect();
        Self {
            key: PointHitIndexKey::from_geometry(geometry, cell_size_px),
            series,
        }
    }

    fn matches_geometry(&self, geometry: &GeometrySnapshot) -> bool {
        self.key
            == PointHitIndexKey::from_geometry(geometry, f64::from_bits(self.key.cell_size_bits))
    }

    fn series_grid(&self, series_index: usize) -> Option<&ScreenSpacePointGrid> {
        self.series.get(series_index)?.as_ref()
    }
}

#[derive(Clone, Copy, Debug)]
struct PointHitCandidate {
    point_index: usize,
    screen_position: ViewportPoint,
    data_position: ViewportPoint,
    distance_px: f64,
}

#[derive(Clone, Copy, Debug)]
enum GridQueryResult {
    Indexed(Option<PointHitCandidate>),
    Fallback,
}

fn grid_cell(point: ViewportPoint, origin: ViewportPoint, cell_size_px: f64) -> Option<(i64, i64)> {
    let col = ((point.x - origin.x) / cell_size_px).floor();
    let row = ((point.y - origin.y) / cell_size_px).floor();
    if !col.is_finite()
        || !row.is_finite()
        || col < i64::MIN as f64
        || col > i64::MAX as f64
        || row < i64::MIN as f64
        || row > i64::MAX as f64
    {
        return None;
    }
    Some((col as i64, row as i64))
}

fn inclusive_cell_count(min: i64, max: i64) -> Option<u64> {
    if min > max {
        return None;
    }
    u64::try_from(i128::from(max) - i128::from(min) + 1).ok()
}

#[derive(Clone, Debug)]
struct InteractiveFrameCache {
    generation: u64,
    key: InteractiveFrameKey,
    layer: RenderedLayer,
    geometry: GeometrySnapshot,
    displayed_data: DisplayedFrameData,
    point_hit_index: LazyPointHitIndex,
    streaming_watermarks: StreamingFrameWatermarks,
    /// Clickable regions of the legend drawn into this frame.
    legend_hit_regions: Arc<Vec<crate::core::legend::LegendHitRegion>>,
}

#[derive(Clone, Default)]
struct StreamingFrameWatermarks {
    generic: Vec<crate::data::StreamingBuffer<f64>>,
    paired: Vec<super::ResolvedStreamingPair>,
}

impl std::fmt::Debug for StreamingFrameWatermarks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingFrameWatermarks")
            .field("generic_count", &self.generic.len())
            .field("paired", &self.paired)
            .finish()
    }
}

impl StreamingFrameWatermarks {
    fn capture(frame: &ResolvedFrame<'_>) -> Self {
        Self {
            generic: frame.streaming_acknowledgements.clone(),
            paired: frame.paired_acknowledgements.clone(),
        }
    }

    fn generic_streams_allow_incremental(&self, frame: &ResolvedFrame<'_>) -> bool {
        frame.streaming_acknowledgements.iter().all(|current| {
            self.generic
                .iter()
                .find(|rendered| current.shares_source(rendered))
                .is_some_and(|rendered| {
                    matches!(
                        current.render_state_since(rendered),
                        crate::data::StreamingRenderState::Unchanged
                            | crate::data::StreamingRenderState::AppendOnly { .. }
                    )
                })
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct AnnotationRasterKey {
    size_px: (u32, u32),
    scale_bits: u32,
    annotations_revision: u64,
    /// Displayed data bounds as bit patterns so pan/zoom/temporal geometry
    /// changes invalidate annotation pixels rendered under an older transform.
    view_bounds_bits: [u64; 4],
    plot_area: ViewportRect,
}

#[derive(Clone, Debug, PartialEq)]
struct OverlayFrameKey {
    annotations: AnnotationRasterKey,
    hovered: Option<HitResult>,
    selected: Vec<HitResult>,
    brushed_region: Option<ViewportRect>,
    tooltip: Option<TooltipState>,
}

#[derive(Clone, Debug)]
struct OverlayFrameCache {
    key: OverlayFrameKey,
    annotation_image: Option<Arc<Image>>,
    image: Option<Arc<Image>>,
    transient_bounds: Option<tiny_skia::IntRect>,
}

fn overlay_union(
    first: Option<tiny_skia::IntRect>,
    second: Option<tiny_skia::IntRect>,
) -> Option<tiny_skia::IntRect> {
    match (first, second) {
        (Some(a), Some(b)) => tiny_skia::IntRect::from_ltrb(
            a.left().min(b.left()),
            a.top().min(b.top()),
            a.right().max(b.right()),
            a.bottom().max(b.bottom()),
        ),
        _ => first.or(second),
    }
}

#[derive(Clone, Debug)]
struct GeometrySnapshot {
    key: InteractiveFrameKey,
    plot_area: tiny_skia::Rect,
    /// Frame pixels inside the plot-area edge that belong to the axes
    /// (spine and inward ticks) rather than to the data.
    axis_inset_px: f32,
    x_bounds: (f64, f64),
    y_bounds: (f64, f64),
    x_scale: AxisScale,
    y_scale: AxisScale,
    annotation_theme: Theme,
    annotation_font_family: FontFamily,
    annotation_text_options: crate::render::TextOptions,
    annotation_render_scale: RenderScale,
    annotation_text_engine: TextEngineMode,
    transform: CoordinateTransform,
}

impl GeometrySnapshot {
    fn with_bounds(&self, bounds: DataBounds) -> Self {
        let mut geometry = self.clone();
        geometry.x_bounds = (bounds.x_min, bounds.x_max);
        geometry.y_bounds = (bounds.y_min, bounds.y_max);
        geometry.transform.data_x = bounds.x_min..bounds.x_max;
        geometry.transform.data_y = bounds.y_min..bounds.y_max;
        geometry
    }

    fn logical_pixels_to_pixels(&self, logical_pixels: f64) -> f64 {
        logical_pixels * f64::from(f32::from_bits(self.key.scale_bits))
    }

    fn contains_screen(&self, point: ViewportPoint) -> bool {
        point.x.is_finite()
            && point.y.is_finite()
            && point.x >= self.plot_area.left() as f64
            && point.x <= self.plot_area.right() as f64
            && point.y >= self.plot_area.top() as f64
            && point.y <= self.plot_area.bottom() as f64
    }

    fn contains_data(&self, point: ViewportPoint) -> bool {
        point.x.is_finite()
            && point.y.is_finite()
            && value_in_bounds(point.x, self.x_bounds)
            && value_in_bounds(point.y, self.y_bounds)
    }

    fn contains_transformable_data(&self, point: ViewportPoint) -> bool {
        self.contains_data(point)
            && axis_accepts_value(&self.x_scale, point.x)
            && axis_accepts_value(&self.y_scale, point.y)
    }

    fn screen_to_data(&self, point: ViewportPoint) -> ViewportPoint {
        let (x, y) = self.transform.screen_to_data_scaled(
            point.x as f32,
            point.y as f32,
            &self.x_scale,
            &self.y_scale,
        );
        ViewportPoint::new(x, y)
    }

    fn data_to_screen(&self, point: ViewportPoint) -> ViewportPoint {
        let (x, y) =
            self.transform
                .data_to_screen_scaled(point.x, point.y, &self.x_scale, &self.y_scale);
        ViewportPoint::new(x as f64, y as f64)
    }

    fn clamp_screen(&self, point: ViewportPoint) -> ViewportPoint {
        ViewportPoint::new(
            point
                .x
                .clamp(self.plot_area.left() as f64, self.plot_area.right() as f64),
            point
                .y
                .clamp(self.plot_area.top() as f64, self.plot_area.bottom() as f64),
        )
    }

    fn clamp_data(&self, point: ViewportPoint) -> ViewportPoint {
        ViewportPoint::new(
            clamp_to_bounds(point.x, self.x_bounds),
            clamp_to_bounds(point.y, self.y_bounds),
        )
    }

    fn screen_normalized(&self, point: ViewportPoint) -> (f64, f64) {
        let data = self.screen_to_data(self.clamp_screen(point));
        (
            self.x_scale
                .normalized_position(data.x, self.x_bounds.0, self.x_bounds.1)
                .clamp(0.0, 1.0),
            self.y_scale
                .normalized_position(data.y, self.y_bounds.0, self.y_bounds.1)
                .clamp(0.0, 1.0),
        )
    }

    fn zoomed_bounds(
        &self,
        factor: f64,
        anchor_px: ViewportPoint,
        base_bounds: DataBounds,
    ) -> DataBounds {
        let (anchor_x, anchor_y) = self.screen_normalized(anchor_px);
        let x = zoom_axis_bounds(
            self.x_bounds,
            (base_bounds.x_min, base_bounds.x_max),
            &self.x_scale,
            factor,
            anchor_x,
        );
        let y = zoom_axis_bounds(
            self.y_bounds,
            (base_bounds.y_min, base_bounds.y_max),
            &self.y_scale,
            factor,
            anchor_y,
        );
        DataBounds::from_limits(x.0, x.1, y.0, y.1)
    }

    fn panned_bounds(&self, delta_px: ViewportPoint) -> DataBounds {
        let delta_x = delta_px.x / f64::from(self.plot_area.width()).max(1.0);
        let delta_y = delta_px.y / f64::from(self.plot_area.height()).max(1.0);
        DataBounds::from_limits(
            self.x_scale
                .inverse_normalized_position(-delta_x, self.x_bounds.0, self.x_bounds.1),
            self.x_scale.inverse_normalized_position(
                1.0 - delta_x,
                self.x_bounds.0,
                self.x_bounds.1,
            ),
            self.y_scale
                .inverse_normalized_position(delta_y, self.y_bounds.0, self.y_bounds.1),
            self.y_scale.inverse_normalized_position(
                1.0 + delta_y,
                self.y_bounds.0,
                self.y_bounds.1,
            ),
        )
    }
}

/// Turn raw data bounds into the axis range the static renderer would use.
///
/// Routed through [`Plot::apply_manual_axis_limits`] so an interactive session's
/// initial view matches `Plot::render()` exactly, autoscale margin included.
fn apply_axis_constraints(plot: &Plot, data_bounds: DataBounds) -> DataBounds {
    let (x_min, x_max, y_min, y_max) = plot.apply_manual_axis_limits((
        data_bounds.x_min,
        data_bounds.x_max,
        data_bounds.y_min,
        data_bounds.y_max,
    ));

    DataBounds::from_limits(x_min, x_max, y_min, y_max)
}

#[derive(Clone, Debug)]
struct BaseLayerResult {
    layer: RenderedLayer,
    generation: u64,
    updated: bool,
    used_incremental_data: bool,
}

#[derive(Clone, Debug)]
struct OverlayLayerResult {
    image: Option<Arc<Image>>,
    /// Current coverage for CPU composition, independent of the previous frame.
    composition_bounds: Option<tiny_skia::IntRect>,
    update: Option<(Weak<Image>, tiny_skia::IntRect)>,
    updated: bool,
}

#[derive(Clone, Debug)]
struct StreamingDrawOp {
    kind: StreamingDrawKind,
    points: Vec<(f64, f64)>,
    previous_point: Option<(f64, f64)>,
    color: Color,
    line_width_px: f32,
    line_style: LineStyle,
    marker_style: MarkerStyle,
    marker_size_px: f32,
    draw_markers: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamingDrawKind {
    Line,
    Scatter,
}

impl InteractiveFrameKey {
    fn same_viewport(&self, other: &Self) -> bool {
        self.size_px == other.size_px
            && self.scale_bits == other.scale_bits
            && self.time_bits == other.time_bits
            && self.x_min_bits == other.x_min_bits
            && self.x_max_bits == other.x_max_bits
            && self.y_min_bits == other.y_min_bits
            && self.y_max_bits == other.y_max_bits
    }
}

impl InteractivePlotSession {
    pub(crate) fn new(prepared: PreparedPlot) -> Self {
        let empty_bounds = prepared.plot().empty_cartesian_bounds();
        let initial_data_bounds = compute_data_bounds(prepared.plot(), 0.0).unwrap_or_else(|_| {
            DataBounds::from_limits(
                empty_bounds.0,
                empty_bounds.1,
                empty_bounds.2,
                empty_bounds.3,
            )
        });
        let initial_bounds = apply_axis_constraints(prepared.plot(), initial_data_bounds);
        let dirty = Arc::new(Mutex::new(DirtyDomains::with_all()));
        let dirty_epoch = Arc::new(AtomicU64::new(0));
        let epoch_exhausted = Arc::new(AtomicBool::new(false));
        let change_hub = Arc::new(ChangeHub::default());
        let dirty_for_callback = Arc::clone(&dirty);
        let dirty_epoch_for_callback = Arc::clone(&dirty_epoch);
        let epoch_exhausted_for_callback = Arc::clone(&epoch_exhausted);
        let change_hub_for_callback = Arc::clone(&change_hub);
        let reactive_subscription = prepared.subscribe_reactive(move || {
            let mut domains = lock_recover(&dirty_for_callback);
            advance_atomic_epoch(&dirty_epoch_for_callback, &epoch_exhausted_for_callback);
            domains.mark(DirtyDomain::Data);
            domains.mark(DirtyDomain::Overlay);
            drop(domains);
            change_hub_for_callback.notify_reactive();
        });

        let mut state = SessionState {
            data_bounds: initial_data_bounds,
            base_bounds: initial_bounds,
            visible_bounds: initial_bounds,
            // A series hidden on the plot itself starts hidden here too, so
            // the session's visibility state is the single source of truth
            // and `set_series_visible(index, true)` can reveal it.
            hidden_series: prepared
                .plot()
                .series_mgr
                .series
                .iter()
                .enumerate()
                .filter(|(_, series)| !series.visible)
                .map(|(index, _)| index)
                .collect(),
            ..SessionState::default()
        };
        sync_legacy_viewport_fields(
            &mut state,
            &prepared.plot().layout.x_scale,
            &prepared.plot().layout.y_scale,
        );

        Self {
            inner: Arc::new(InteractivePlotSessionInner {
                session_token: reserve_atomic_id(&NEXT_INTERACTIVE_SESSION_TOKEN),
                prepared,
                annotations: Mutex::new(DynamicAnnotations::new()),
                frame_pacing: Mutex::new(FramePacing::Display),
                quality_policy: Mutex::new(QualityPolicy::Balanced),
                prefer_gpu: Mutex::new(false),
                reactive_subscription: Mutex::new(reactive_subscription),
                render_gate: Mutex::new(()),
                state: Mutex::new(state),
                dirty,
                dirty_epoch,
                mutation_epoch: AtomicU64::new(0),
                epoch_exhausted,
                stats: Mutex::new(FrameStats::default()),
                change_hub,
                #[cfg(test)]
                render_test_hook: Mutex::new(None),
            }),
        }
    }

    pub fn prepared_plot(&self) -> &PreparedPlot {
        &self.inner.prepared
    }

    /// Prepares a replacement session for new data with the same series and point ordering.
    /// The first render resolves the old hits against the new geometry and drops missing points.
    #[doc(hidden)]
    pub fn prepare_data_refresh(&self, plot: &Plot) -> Self {
        self.repair_poisoned_session();
        let next = plot.prepare_interactive();
        {
            let current = lock_recover(&self.inner.state);
            let mut state = lock_recover(&next.inner.state);
            state.pending_visible_restore = current.pending_visible_restore.or_else(|| {
                (current.visible_bounds != current.base_bounds).then_some(current.visible_bounds)
            });
            state
                .hidden_series
                .extend(current.hidden_series.range(..next.series_count()).copied());
            state.brush_anchor = current.brush_anchor;
            if current.brush_anchor.is_some() {
                state.brushed_region = current.brushed_region;
            }
            state.hovered.clone_from(&current.hovered);
            state.selected.clone_from(&current.selected);
            if current.tooltip_source == Some(TooltipSource::Hover) {
                state.tooltip_source = Some(TooltipSource::Hover);
            }
        }
        next
    }

    /// Adds a session-owned annotation to the interactive overlay.
    pub fn add_annotation(&self, annotation: Annotation) -> Result<AnnotationId> {
        self.repair_poisoned_session();
        {
            let layout = &self.inner.prepared.plot().layout;
            validate_dynamic_annotation(&annotation, &layout.x_scale, &layout.y_scale)?;
        }
        let mut annotations = self
            .inner
            .annotations
            .lock()
            .expect("InteractivePlotSession annotations lock poisoned");
        let value = annotations.next_id;
        let next_id = value.checked_add(1).ok_or_else(|| {
            PlottingError::RenderError("dynamic annotation ID space exhausted".to_string())
        })?;
        let revision = annotations.next_revision()?;
        let id = AnnotationId {
            session_token: annotations.session_token,
            value,
        };
        annotations.entries.insert(value, annotation);
        annotations.next_id = next_id;
        annotations.revision = revision;
        self.record_mutation(&[DirtyDomain::Overlay]);
        drop(annotations);
        self.inner.change_hub.notify();
        Ok(id)
    }

    /// Returns a copy of a session-owned dynamic annotation.
    pub fn annotation(&self, id: AnnotationId) -> Result<Annotation> {
        let annotations = self
            .inner
            .annotations
            .lock()
            .expect("InteractivePlotSession annotations lock poisoned");
        let value = annotations.require_local_id(id)?;
        Ok(annotations.entries[&value].clone())
    }

    /// Replaces a session-owned annotation, including all geometry and style.
    pub fn update_annotation(&self, id: AnnotationId, annotation: Annotation) -> Result<()> {
        self.repair_poisoned_session();
        {
            let layout = &self.inner.prepared.plot().layout;
            validate_dynamic_annotation(&annotation, &layout.x_scale, &layout.y_scale)?;
        }
        let mut annotations = self
            .inner
            .annotations
            .lock()
            .expect("InteractivePlotSession annotations lock poisoned");
        let value = annotations.require_local_id(id)?;
        let revision = annotations.next_revision()?;
        annotations.entries.insert(value, annotation);
        annotations.revision = revision;
        self.record_mutation(&[DirtyDomain::Overlay]);
        drop(annotations);
        self.inner.change_hub.notify();
        Ok(())
    }

    /// Removes a session-owned annotation.
    ///
    /// Foreign and stale IDs return [`PlottingError::UnknownAnnotationId`].
    pub fn remove_annotation(&self, id: AnnotationId) -> Result<bool> {
        self.repair_poisoned_session();
        let mut annotations = self
            .inner
            .annotations
            .lock()
            .expect("InteractivePlotSession annotations lock poisoned");
        let value = annotations.require_local_id(id)?;
        let revision = annotations.next_revision()?;
        let removed = annotations.entries.remove(&value).is_some();
        annotations.revision = revision;
        self.record_mutation(&[DirtyDomain::Overlay]);
        drop(annotations);
        self.inner.change_hub.notify();
        Ok(removed)
    }

    pub fn subscribe_reactive<F>(&self, callback: F) -> ReactiveSubscription
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.inner.prepared.subscribe_reactive(callback)
    }

    /// Subscribes to every session change that can require presentation work.
    ///
    /// This combines declarative reactive-source notifications with imperative
    /// input, invalidation, configuration, annotation, and dirty-domain
    /// changes. Each callback receives a session-local monotonically increasing
    /// revision. The callback runs outside all session locks and may safely
    /// query or mutate the session.
    pub fn subscribe_changes<F>(&self, callback: F) -> InteractiveChangeSubscription
    where
        F: Fn(InteractiveChangeRevision) + Send + Sync + 'static,
    {
        let subscription = self.inner.change_hub.subscribe(callback);
        self.repair_poisoned_session();
        subscription
    }

    /// Returns the latest session-local change revision.
    pub fn change_revision(&self) -> InteractiveChangeRevision {
        self.repair_poisoned_session();
        self.change_revision_raw()
    }

    /// Whether the revision is unchanged or every notification since then
    /// came from reactive data. Pass a revision from this session only.
    ///
    /// Adapters can use this to report a worker error even when newer data
    /// has arrived, while discarding failures for an obsolete view. Pixel
    /// installation and input must use a render stamp.
    pub fn has_only_reactive_changes_since(&self, revision: InteractiveChangeRevision) -> bool {
        self.repair_poisoned_session();
        let state = lock_recover(&self.inner.change_hub.state);
        !state.exhausted
            && revision <= state.revision
            && state.last_host_change.is_none_or(|last| revision >= last)
    }
    fn change_revision_raw(&self) -> InteractiveChangeRevision {
        self.inner.change_hub.revision()
    }

    pub fn stats(&self) -> FrameStats {
        self.inner
            .stats
            .lock()
            .expect("InteractivePlotSession stats lock poisoned")
            .clone()
    }

    /// Returns the generation of the base image and geometry currently used for interaction.
    ///
    /// The generation changes whenever a newly rendered base frame is published and is `None`
    /// until a base frame is available. Presentation layers can retain the generation returned
    /// by [`InteractiveFrameWithGeneration`] and reject coordinate queries while it differs from
    /// this value.
    pub fn displayed_frame_generation(&self) -> Option<u64> {
        self.repair_poisoned_session();
        lock_recover(&self.inner.state)
            .base_cache
            .as_ref()
            .map(|cache| cache.generation)
    }

    /// Returns whether a stamped frame still represents the session's current
    /// displayed state.
    ///
    /// Stamps from another session and stamps invalidated by any newer change
    /// are rejected. This remains safe across generation reuse and avoids
    /// presentation adapters comparing raw counters.
    pub fn is_render_stamp_current(&self, stamp: InteractiveRenderStamp) -> bool {
        self.matches_render_stamp(stamp, true)
    }

    /// Whether an adapter can still display a frame when its reactive data
    /// source has advanced. The session, viewport, interaction state and
    /// published base generation must still match. Adapters must also reject
    /// old requests for a different layout or plot before installing pixels.
    ///
    /// This is a presentation check only. Use [`Self::is_render_stamp_current`]
    /// when an operation such as selection must reflect the latest data.
    pub fn can_present_render_stamp(&self, stamp: InteractiveRenderStamp) -> bool {
        self.matches_render_stamp(stamp, false)
    }

    fn matches_render_stamp(&self, stamp: InteractiveRenderStamp, require_latest: bool) -> bool {
        self.repair_poisoned_session();
        let state = lock_recover(&self.inner.state);
        let _dirty = lock_recover(&self.inner.dirty);
        !self.inner.epoch_exhausted.load(Ordering::Acquire)
            && !self.inner.change_hub.is_exhausted()
            && Some(stamp.session_token) == self.inner.session_token
            && stamp.mutation_epoch == self.inner.mutation_epoch.load(Ordering::Acquire)
            && (!require_latest
                || stamp.dirty_epoch == self.inner.dirty_epoch.load(Ordering::Acquire))
            && state.base_cache.as_ref().map(|cache| cache.generation)
                == Some(stamp.base_generation)
    }

    /// Drop cached geometry and layer images so the next frame rebuilds them.
    pub fn invalidate(&self) {
        self.repair_poisoned_session();
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        self.inner.prepared.invalidate();
        let mut dirty = lock_recover(&self.inner.dirty);
        advance_atomic_epoch(&self.inner.mutation_epoch, &self.inner.epoch_exhausted);
        advance_atomic_epoch(&self.inner.dirty_epoch, &self.inner.epoch_exhausted);
        state.base_cache = None;
        state.overlay_cache = None;
        state.geometry = None;
        *dirty = DirtyDomains::with_all();
        drop(dirty);
        drop(state);
        self.inner.change_hub.notify();
    }

    pub fn frame_pacing(&self) -> FramePacing {
        *lock_recover(&self.inner.frame_pacing)
    }

    pub fn set_frame_pacing(&self, pacing: FramePacing) {
        self.repair_poisoned_session();
        let mut current = lock_recover(&self.inner.frame_pacing);
        if *current == pacing {
            return;
        }
        *current = pacing;
        self.record_mutation(&[DirtyDomain::Interaction]);
        drop(current);
        self.inner.change_hub.notify();
    }

    pub fn quality_policy(&self) -> QualityPolicy {
        *lock_recover(&self.inner.quality_policy)
    }

    pub fn set_quality_policy(&self, quality: QualityPolicy) {
        self.repair_poisoned_session();
        let mut current = lock_recover(&self.inner.quality_policy);
        if *current == quality {
            return;
        }
        *current = quality;
        self.record_mutation(&[DirtyDomain::Interaction]);
        drop(current);
        self.inner.change_hub.notify();
    }

    pub fn prefer_gpu(&self) -> bool {
        *lock_recover(&self.inner.prefer_gpu)
    }

    pub fn set_prefer_gpu(&self, prefer_gpu: bool) {
        self.repair_poisoned_session();
        let mut current = lock_recover(&self.inner.prefer_gpu);
        if *current == prefer_gpu {
            return;
        }
        *current = prefer_gpu;
        self.record_mutation(&[DirtyDomain::Interaction]);
        drop(current);
        self.inner.change_hub.notify();
    }

    pub fn fitted_frame_size_px(&self, max_size_px: (u32, u32)) -> (u32, u32) {
        self.inner
            .prepared
            .plot()
            .fitted_output_size_for_max_pixels(max_size_px)
    }

    pub fn resize(&self, size_px: (u32, u32), scale_factor: f32) {
        self.repair_poisoned_session();
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let changed = Self::update_resize_state(&mut state, size_px, scale_factor);
        if changed {
            self.record_mutation(&[DirtyDomain::Layout]);
        }
        drop(state);
        if changed {
            self.inner.change_hub.notify();
        }
    }

    pub fn apply_input(&self, event: PlotInputEvent) {
        self.repair_poisoned_session();
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");

        match event {
            PlotInputEvent::Resize {
                size_px,
                scale_factor,
            } => {
                let changed = Self::update_resize_state(&mut state, size_px, scale_factor);
                if changed {
                    self.record_mutation(&[DirtyDomain::Layout]);
                }
                drop(state);
                if changed {
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::SetTime { time_seconds } => {
                if state.time_seconds.to_bits() != time_seconds.to_bits() {
                    state.time_seconds = time_seconds;
                    self.record_mutation(&[DirtyDomain::Temporal]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::Zoom { factor, center_px } => {
                let state_snapshot = state.clone();
                drop(state);
                let current_geometry = match self.interaction_geometry() {
                    Ok(geometry) => geometry,
                    Err(_) => return,
                };

                if !factor.is_finite() || factor <= 0.0 {
                    return;
                }

                let next_visible =
                    current_geometry.zoomed_bounds(factor, center_px, state_snapshot.base_bounds);
                if !bounds_have_extent(next_visible) {
                    return;
                }

                if bounds_close(state_snapshot.visible_bounds, next_visible) {
                    return;
                }

                let mut state = self
                    .inner
                    .state
                    .lock()
                    .expect("InteractivePlotSession state lock poisoned");
                set_visible_bounds(
                    &mut state,
                    next_visible,
                    &current_geometry.x_scale,
                    &current_geometry.y_scale,
                );
                self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
                drop(state);
                self.inner.change_hub.notify();
            }
            PlotInputEvent::ZoomRect { region_px } => {
                let had_brush_anchor = state.brush_anchor.take().is_some();
                let had_brushed_region = state.brushed_region.take().is_some();
                let had_brush = had_brush_anchor || had_brushed_region;
                if had_brush {
                    self.record_mutation(&[DirtyDomain::Overlay]);
                }
                drop(state);
                if had_brush {
                    self.inner.change_hub.notify();
                }

                if region_px.width() <= 1.0 || region_px.height() <= 1.0 {
                    return;
                }

                let current_geometry = match self.interaction_geometry() {
                    Ok(geometry) => geometry,
                    Err(_) => return,
                };
                let data_min =
                    current_geometry.screen_to_data(current_geometry.clamp_screen(region_px.min));
                let data_max =
                    current_geometry.screen_to_data(current_geometry.clamp_screen(region_px.max));
                let next_visible = DataBounds::from_screen_corners(data_min, data_max);
                if !bounds_have_extent(next_visible) {
                    return;
                }

                let mut state = self
                    .inner
                    .state
                    .lock()
                    .expect("InteractivePlotSession state lock poisoned");
                let viewport_changed = !bounds_close(state.visible_bounds, next_visible);
                state.brush_anchor = None;
                state.brushed_region = None;
                if viewport_changed {
                    set_visible_bounds(
                        &mut state,
                        next_visible,
                        &current_geometry.x_scale,
                        &current_geometry.y_scale,
                    );
                    self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
                }
                drop(state);
                if viewport_changed {
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::Pan { delta_px } => {
                drop(state);
                let current_geometry = match self.interaction_geometry() {
                    Ok(geometry) => geometry,
                    Err(_) => return,
                };
                if !delta_px.x.is_finite() || !delta_px.y.is_finite() {
                    return;
                }
                let next_visible = current_geometry.panned_bounds(delta_px);
                if !bounds_have_extent(next_visible) {
                    return;
                }
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .expect("InteractivePlotSession state lock poisoned");
                if bounds_close(state.visible_bounds, next_visible) {
                    return;
                }
                set_visible_bounds(
                    &mut state,
                    next_visible,
                    &current_geometry.x_scale,
                    &current_geometry.y_scale,
                );
                self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
                drop(state);
                self.inner.change_hub.notify();
            }
            PlotInputEvent::Hover { position_px } => {
                drop(state);
                let hit = self.hit_test(position_px);
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .expect("InteractivePlotSession state lock poisoned");
                let next_hovered = match hit {
                    HitResult::None => None,
                    other => Some(other),
                };
                let next_tooltip = next_hovered
                    .as_ref()
                    .map(|hit| tooltip_from_hit(self.inner.prepared.plot(), hit));
                let changed = state.hovered != next_hovered
                    || state.tooltip != next_tooltip
                    || state.tooltip_source != next_hovered.as_ref().map(|_| TooltipSource::Hover);
                if changed {
                    state.hovered = next_hovered;
                    state.tooltip = next_tooltip;
                    state.tooltip_source = state.hovered.as_ref().map(|_| TooltipSource::Hover);
                    self.record_mutation(&[DirtyDomain::Overlay]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::ClearHover => {
                let hover_changed = state.hovered.take().is_some();
                let tooltip_changed = if state.tooltip_source == Some(TooltipSource::Hover) {
                    state.tooltip_source = None;
                    state.tooltip.take().is_some()
                } else {
                    false
                };
                if hover_changed || tooltip_changed {
                    self.record_mutation(&[DirtyDomain::Overlay]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::ResetView => {
                let changed = state.brush_anchor.is_some()
                    || state.brushed_region.is_some()
                    || state.pending_visible_restore.is_some()
                    || !bounds_close(state.visible_bounds, state.base_bounds);
                if !changed {
                    return;
                }
                state.brush_anchor = None;
                state.brushed_region = None;
                state.pending_visible_restore = None;
                state.visible_bounds = state.base_bounds;
                sync_legacy_viewport_fields(
                    &mut state,
                    &self.inner.prepared.plot().layout.x_scale,
                    &self.inner.prepared.plot().layout.y_scale,
                );
                self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
                drop(state);
                self.inner.change_hub.notify();
            }
            PlotInputEvent::SelectAt { position_px } => {
                drop(state);
                let hit = self.hit_test(position_px);
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .expect("InteractivePlotSession state lock poisoned");
                let next_selected = if matches!(hit, HitResult::None) {
                    Vec::new()
                } else {
                    vec![hit]
                };
                if state.selected != next_selected {
                    state.selected = next_selected;
                    self.record_mutation(&[DirtyDomain::Overlay]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::ClearSelection => {
                if !state.selected.is_empty() {
                    state.selected.clear();
                    self.record_mutation(&[DirtyDomain::Overlay]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::BrushStart { position_px } => {
                let next_region = ViewportRect::from_points(position_px, position_px);
                if state.brush_anchor == Some(position_px)
                    && state.brushed_region == Some(next_region)
                {
                    return;
                }
                state.brush_anchor = Some(position_px);
                state.brushed_region = Some(next_region);
                self.record_mutation(&[DirtyDomain::Overlay]);
                drop(state);
                self.inner.change_hub.notify();
            }
            PlotInputEvent::BrushMove { position_px } => {
                if let Some(anchor) = state.brush_anchor {
                    let next = ViewportRect::from_points(anchor, position_px);
                    if state.brushed_region != Some(next) {
                        state.brushed_region = Some(next);
                        self.record_mutation(&[DirtyDomain::Overlay]);
                        drop(state);
                        self.inner.change_hub.notify();
                    }
                }
            }
            PlotInputEvent::BrushEnd { position_px } => {
                if let Some(anchor) = state.brush_anchor.take() {
                    state.brushed_region = Some(ViewportRect::from_points(anchor, position_px));
                    self.record_mutation(&[DirtyDomain::Overlay]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::ShowTooltip {
                content,
                position_px,
            } => {
                let next = TooltipState {
                    content,
                    position_px,
                };
                if state.tooltip.as_ref() != Some(&next)
                    || state.tooltip_source != Some(TooltipSource::Manual)
                {
                    state.tooltip = Some(next);
                    state.tooltip_source = Some(TooltipSource::Manual);
                    self.record_mutation(&[DirtyDomain::Overlay]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
            PlotInputEvent::HideTooltip => {
                if state.tooltip.take().is_some() {
                    state.tooltip_source = None;
                    self.record_mutation(&[DirtyDomain::Overlay]);
                    drop(state);
                    self.inner.change_hub.notify();
                }
            }
        }
    }

    /// Cancels an in-progress pointer interaction without committing it.
    ///
    /// Native adapters should call this on focus loss, pointer release outside
    /// the widget, or interaction-mode changes. Existing selection is
    /// preserved. Returns `true` only when transient brush state was cleared.
    pub fn cancel_interaction(&self) -> bool {
        self.repair_poisoned_session();
        let changed = {
            let mut state = lock_recover(&self.inner.state);
            let had_anchor = state.brush_anchor.take().is_some();
            let had_region = state.brushed_region.take().is_some();
            let changed = had_anchor || had_region;
            if changed {
                self.record_mutation(&[DirtyDomain::Overlay]);
            }
            changed
        };
        if changed {
            self.inner.change_hub.notify();
        }
        changed
    }

    pub fn hit_test(&self, position_px: ViewportPoint) -> HitResult {
        self.repair_poisoned_session();
        let Some((geometry, displayed_data, point_hit_index)) = self.displayed_hit_test_data()
        else {
            return HitResult::None;
        };
        let tolerance_px = geometry.logical_pixels_to_pixels(HIT_TEST_TOLERANCE_LOGICAL_PX);
        hit_test_displayed_frame(
            self.inner.prepared.plot(),
            &displayed_data,
            &geometry,
            Some(&point_hit_index),
            &self.hidden_series_snapshot(),
            position_px,
            tolerance_px,
        )
    }

    fn hidden_series_snapshot(&self) -> std::collections::BTreeSet<usize> {
        lock_recover(&self.inner.state).hidden_series.clone()
    }

    /// Number of series in the plot, in the order they were added.
    pub fn series_count(&self) -> usize {
        self.inner.prepared.plot().series_mgr.series.len()
    }

    /// The label a series presents in the legend, if any — its own, or its
    /// group's for a series created inside `Plot::group(...)`.
    pub fn series_label(&self, series_index: usize) -> Option<String> {
        self.inner
            .prepared
            .plot()
            .effective_series_label(series_index)
    }

    /// Whether a series is currently drawn. Out-of-range indices read as
    /// visible, matching a plot that never toggled anything.
    pub fn series_visible(&self, series_index: usize) -> bool {
        !lock_recover(&self.inner.state)
            .hidden_series
            .contains(&series_index)
    }

    /// Show or hide one series without rebuilding the plot.
    ///
    /// A hidden series is skipped by rendering and hit testing while its
    /// legend entry stays, dimmed, so it can be toggled back — the way
    /// matplotlib and Plotly legends behave. Axis bounds are untouched, so
    /// the view stays put while series are compared. A series created inside
    /// `Plot::group(...)` shares one legend entry with its group, so the
    /// whole group toggles together.
    ///
    /// Returns `false` when the index is out of range.
    pub fn set_series_visible(&self, series_index: usize, visible: bool) -> bool {
        let plot = self.inner.prepared.plot();
        let Some(series) = plot.series_mgr.series.get(series_index) else {
            return false;
        };
        let members: Vec<usize> = match series.group_id {
            Some(group_id) => plot
                .series_mgr
                .series
                .iter()
                .enumerate()
                .filter(|(_, s)| s.group_id == Some(group_id))
                .map(|(i, _)| i)
                .collect(),
            None => vec![series_index],
        };

        let changed = {
            let mut state = lock_recover(&self.inner.state);
            let mut changed = false;
            for index in members {
                changed |= if visible {
                    state.hidden_series.remove(&index)
                } else {
                    state.hidden_series.insert(index)
                };
            }
            if changed {
                // Canonical order: the mutated value stays locked while the
                // dirty domains and epochs advance.
                self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
            }
            changed
        };

        if changed {
            self.inner.change_hub.notify();
        }
        true
    }

    /// The series a legend entry at this screen position stands for, if any.
    ///
    /// Uses the legend geometry of the most recently rendered frame, so it
    /// answers in the same device pixels as [`hit_test`](Self::hit_test).
    /// Entries for annotations (which represent no series) and positions
    /// outside every entry return `None`.
    pub fn legend_entry_at(&self, position_px: ViewportPoint) -> Option<usize> {
        let regions = lock_recover(&self.inner.state)
            .base_cache
            .as_ref()
            .map(|cache| Arc::clone(&cache.legend_hit_regions))?;
        let (px, py) = (position_px.x as f32, position_px.y as f32);
        regions
            .iter()
            .find(|region| {
                let (x, y, w, h) = region.rect;
                px >= x && px < x + w && py >= y && py < y + h
            })
            .and_then(|region| region.series_indices.first().copied())
    }

    fn displayed_frame_data(
        &self,
    ) -> Option<(GeometrySnapshot, DisplayedFrameData, LazyPointHitIndex)> {
        self.inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned")
            .base_cache
            .as_ref()
            .map(|cache| {
                (
                    cache.geometry.clone(),
                    cache.displayed_data.clone(),
                    Arc::clone(&cache.point_hit_index),
                )
            })
    }

    fn displayed_hit_test_data(
        &self,
    ) -> Option<(GeometrySnapshot, DisplayedFrameData, Arc<PointHitIndex>)> {
        let (geometry, displayed_data, point_hit_index) = self.displayed_frame_data()?;
        let point_hit_index = Arc::clone(point_hit_index.get_or_init(|| {
            Arc::new(PointHitIndex::build(
                self.inner.prepared.plot(),
                &displayed_data,
                &geometry,
            ))
        }));
        Some((geometry, displayed_data, point_hit_index))
    }

    #[cfg(test)]
    fn hit_test_with_tolerance_px(
        &self,
        position_px: ViewportPoint,
        tolerance_px: f64,
    ) -> HitResult {
        let Some((geometry, displayed_data, point_hit_index)) = self.displayed_hit_test_data()
        else {
            return HitResult::None;
        };
        hit_test_displayed_frame(
            self.inner.prepared.plot(),
            &displayed_data,
            &geometry,
            Some(&point_hit_index),
            &self.hidden_series_snapshot(),
            position_px,
            tolerance_px,
        )
    }

    #[cfg(test)]
    fn hit_test_brute_force_with_tolerance_px(
        &self,
        position_px: ViewportPoint,
        tolerance_px: f64,
    ) -> HitResult {
        let Some((geometry, displayed_data, _)) = self.displayed_frame_data() else {
            return HitResult::None;
        };
        hit_test_displayed_frame_brute_force(
            self.inner.prepared.plot(),
            &displayed_data,
            &geometry,
            &self.hidden_series_snapshot(),
            position_px,
            tolerance_px,
        )
    }

    #[cfg(test)]
    fn point_hit_index_initialized(&self) -> bool {
        self.displayed_frame_data()
            .is_some_and(|(_, _, index)| index.get().is_some())
    }

    #[cfg(test)]
    fn indexed_point_series_count(&self) -> usize {
        self.displayed_hit_test_data()
            .map(|(_, _, index)| index.series.iter().flatten().count())
            .unwrap_or(0)
    }

    /// Converts a displayed-frame screen position to data coordinates.
    ///
    /// Returns `Ok(None)` for non-finite positions or positions outside the
    /// displayed plot area. An error is returned until a base frame has been
    /// rendered and its geometry is available.
    pub fn screen_to_data(&self, position_px: ViewportPoint) -> Result<Option<ViewportPoint>> {
        self.repair_poisoned_session();
        let geometry = self.displayed_geometry()?;
        if !geometry.contains_screen(position_px) {
            return Ok(None);
        }
        let data = geometry.screen_to_data(position_px);
        Ok((data.x.is_finite() && data.y.is_finite()).then_some(data))
    }

    /// Converts a screen position to data coordinates after clamping it to the
    /// displayed plot area.
    ///
    /// An error is returned for non-finite input or until displayed geometry is
    /// available.
    pub fn screen_to_data_clamped(&self, position_px: ViewportPoint) -> Result<ViewportPoint> {
        self.repair_poisoned_session();
        require_finite_point(position_px, "screen position")?;
        let geometry = self.displayed_geometry()?;
        let data = geometry.screen_to_data(geometry.clamp_screen(position_px));
        require_finite_point(data, "converted data position")?;
        Ok(data)
    }

    /// Converts a data position to screen coordinates for the displayed frame.
    ///
    /// Returns `Ok(None)` for non-finite positions or positions outside the
    /// displayed data bounds. An error is returned until displayed geometry is
    /// available.
    pub fn data_to_screen(&self, data_position: ViewportPoint) -> Result<Option<ViewportPoint>> {
        self.repair_poisoned_session();
        let geometry = self.displayed_geometry()?;
        if !geometry.contains_data(data_position) {
            return Ok(None);
        }
        let screen = geometry.data_to_screen(data_position);
        Ok((screen.x.is_finite() && screen.y.is_finite()).then_some(screen))
    }

    /// Converts a data position to screen coordinates after clamping it to the
    /// displayed data bounds.
    ///
    /// An error is returned for non-finite input or until displayed geometry is
    /// available.
    pub fn data_to_screen_clamped(&self, data_position: ViewportPoint) -> Result<ViewportPoint> {
        self.repair_poisoned_session();
        require_finite_point(data_position, "data position")?;
        let geometry = self.displayed_geometry()?;
        let screen = geometry.data_to_screen(geometry.clamp_data(data_position));
        require_finite_point(screen, "converted screen position")?;
        Ok(screen)
    }

    pub fn render_to_image(&self, target: ImageTarget) -> Result<InteractiveFrame> {
        self.render_to_image_stamped(target)
            .map(|result| result.frame)
    }

    #[doc(hidden)]
    pub fn render_to_image_with_generation(
        &self,
        target: ImageTarget,
    ) -> Result<InteractiveFrameWithGeneration> {
        self.render_to_image_stamped(target)
            .map(|result| InteractiveFrameWithGeneration {
                frame: result.frame,
                base_generation: result.base_generation,
            })
    }

    /// Renders an image frame with an opaque currentness stamp.
    pub fn render_to_image_stamped(&self, target: ImageTarget) -> Result<StampedInteractiveFrame> {
        self.render_to_target(
            RenderTargetKind::Image,
            FrameOutput::Composed,
            target.size_px,
            target.scale_factor,
            target.time_seconds,
        )
        .map(RenderOutcome::into_stamped_frame)
    }

    /// Renders a frame as separate base and overlay layers, with an opaque
    /// currentness stamp.
    ///
    /// This performs exactly the same work as
    /// [`render_to_image_stamped`](Self::render_to_image_stamped) — same caches,
    /// same committed frame, same stamp semantics — except that the per-pixel
    /// CPU composite of overlay over base is skipped. Use it from presentation
    /// adapters that can stack the two layers themselves (e.g. as two GPU
    /// textures); an overlay-only redraw then reuses the base layer's buffer,
    /// so the overlay can be updated independently. See
    /// [`StampedInteractiveLayers::overlay_update`]. Test base reuse with
    /// [`RenderedLayer::same_buffer_as`], which compares the retained
    /// allocations without touching pixels.
    ///
    /// Both layers are RGBA8 of the same dimensions, and the overlay is `None`
    /// when nothing overlay-drawn is active. They may differ in alpha
    /// representation: the base arrives in whatever the renderer produced
    /// natively — premultiplied for the CPU rasterizer — while the overlay is
    /// straight. Always upload [`RenderedLayer::pixels`] together with
    /// [`RenderedLayer::alpha_mode`] rather than assuming either, or ask for
    /// [`RenderedLayer::image`] when straight-alpha bytes are genuinely
    /// required.
    pub fn render_layers_stamped(&self, target: ImageTarget) -> Result<StampedInteractiveLayers> {
        self.render_to_target(
            RenderTargetKind::Image,
            FrameOutput::Layers,
            target.size_px,
            target.scale_factor,
            target.time_seconds,
        )
        .map(RenderOutcome::into_stamped_layers)
    }

    /// Render a consistent snapshot for a live image presenter. Unlike
    /// [`Self::render_layers_stamped`], an update to a reactive data source
    /// during rendering leaves another redraw pending instead of discarding
    /// the completed work. Resize, view and interaction changes still cancel it.
    ///
    /// Before painting, check [`Self::can_present_render_stamp`]. For input
    /// and precise exports use [`Self::is_render_stamp_current`].
    pub fn render_layers_for_display(
        &self,
        target: ImageTarget,
    ) -> Result<StampedInteractiveLayers> {
        self.render_to_target(
            RenderTargetKind::Image,
            FrameOutput::DisplayLayers,
            target.size_px,
            target.scale_factor,
            target.time_seconds,
        )
        .map(RenderOutcome::into_stamped_layers)
    }

    /// The surface counterpart to [`Self::render_layers_for_display`].
    pub fn render_surface_layers_for_display(
        &self,
        target: SurfaceTarget,
    ) -> Result<StampedInteractiveLayers> {
        self.render_to_target(
            RenderTargetKind::Surface,
            FrameOutput::DisplayLayers,
            target.size_px,
            target.scale_factor,
            target.time_seconds,
        )
        .map(RenderOutcome::into_stamped_layers)
    }

    /// Render for a surface presenter and hand the layers over untouched.
    ///
    /// The surface counterpart of [`render_layers_stamped`]: the base layer
    /// keeps the renderer's native (premultiplied) bytes so a presenter that
    /// converts into its own pixel format — a YCbCr `CVPixelBuffer`, say —
    /// reads them once instead of paying the full-frame straight-alpha divide
    /// first. `target` and `surface_capability` on the result say whether the
    /// fast path applies to this frame.
    ///
    /// [`render_layers_stamped`]: Self::render_layers_stamped
    pub fn render_surface_layers_stamped(
        &self,
        target: SurfaceTarget,
    ) -> Result<StampedInteractiveLayers> {
        self.render_to_target(
            RenderTargetKind::Surface,
            FrameOutput::Layers,
            target.size_px,
            target.scale_factor,
            target.time_seconds,
        )
        .map(RenderOutcome::into_stamped_layers)
    }

    pub fn render_to_surface(&self, target: SurfaceTarget) -> Result<InteractiveFrame> {
        self.render_to_surface_stamped(target)
            .map(|result| result.frame)
    }

    #[doc(hidden)]
    pub fn render_to_surface_with_generation(
        &self,
        target: SurfaceTarget,
    ) -> Result<InteractiveFrameWithGeneration> {
        self.render_to_surface_stamped(target)
            .map(|result| InteractiveFrameWithGeneration {
                frame: result.frame,
                base_generation: result.base_generation,
            })
    }

    /// Renders a surface frame with an opaque currentness stamp.
    pub fn render_to_surface_stamped(
        &self,
        target: SurfaceTarget,
    ) -> Result<StampedInteractiveFrame> {
        self.render_to_target(
            RenderTargetKind::Surface,
            FrameOutput::Composed,
            target.size_px,
            target.scale_factor,
            target.time_seconds,
        )
        .map(RenderOutcome::into_stamped_frame)
    }

    pub fn dirty_domains(&self) -> DirtyDomains {
        self.repair_poisoned_session();
        *self
            .inner
            .dirty
            .lock()
            .expect("InteractivePlotSession dirty lock poisoned")
    }

    fn render_snapshot(&self, output: FrameOutput) -> (SessionState, DirtyDomains, RenderEpoch) {
        let state = lock_recover(&self.inner.state);
        let dirty = self
            .inner
            .dirty
            .lock()
            .expect("InteractivePlotSession dirty lock poisoned");
        (
            state.clone(),
            *dirty,
            // The epochs advance with the dirty flags. Subscriber revisions
            // advance after unlocking, possibly after this frame has rendered.
            RenderEpoch {
                output,
                mutation: self.inner.mutation_epoch.load(Ordering::Acquire),
                dirty: self.inner.dirty_epoch.load(Ordering::Acquire),
            },
        )
    }

    /// Returns the current interactive viewport state.
    /// Frame pixels along the inside of the displayed plot-area edge that the
    /// axes own (spine plus inward tick marks). An embedder that slides the
    /// plot area of a cached frame keeps this band with the axes.
    pub fn axis_inset_px(&self) -> Result<f32> {
        let geometry = self
            .displayed_geometry()
            .or_else(|_| self.geometry_snapshot())?;
        Ok(geometry.axis_inset_px)
    }

    pub fn viewport_snapshot(&self) -> Result<InteractiveViewportSnapshot> {
        self.repair_poisoned_session();
        let geometry = self
            .displayed_geometry()
            .or_else(|_| self.geometry_snapshot())?;
        let state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned")
            .clone();
        let displayed_bounds = DataBounds::from_limits(
            geometry.x_bounds.0,
            geometry.x_bounds.1,
            geometry.y_bounds.0,
            geometry.y_bounds.1,
        );
        let (zoom_level, pan_offset) = legacy_viewport_metrics(
            state.base_bounds,
            displayed_bounds,
            &geometry.x_scale,
            &geometry.y_scale,
        );

        Ok(InteractiveViewportSnapshot {
            zoom_level,
            pan_offset,
            base_bounds: data_bounds_to_viewport_rect(state.base_bounds),
            visible_bounds: data_bounds_to_viewport_rect(displayed_bounds),
            plot_area: plot_area_to_viewport_rect(geometry.plot_area),
            selected_count: state.selected.len(),
        })
    }

    /// Returns the current pending base and visible view bounds.
    ///
    /// This state-only snapshot does not require layout or render geometry. Its
    /// bounds reflect input and restoration changes immediately, even when the
    /// latest displayed frame still uses older bounds.
    pub fn view_bounds_snapshot(&self) -> InteractiveViewBoundsSnapshot {
        self.repair_poisoned_session();
        let state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let plot = self.inner.prepared.plot();
        InteractiveViewBoundsSnapshot {
            base_bounds: data_bounds_to_viewport_rect(state.base_bounds),
            visible_bounds: data_bounds_to_viewport_rect(state.visible_bounds),
            x_scale: plot.layout.x_scale,
            y_scale: plot.layout.y_scale,
        }
    }

    /// Restores the visible bounds for the interactive viewport.
    pub fn restore_visible_bounds(&self, bounds: ViewportRect) -> bool {
        self.repair_poisoned_session();
        let next_visible = DataBounds::from_viewport_rect(bounds);
        if !bounds_have_extent(next_visible) {
            return false;
        }

        let plot = self.inner.prepared.plot();
        if plot
            .layout
            .x_scale
            .validate_range(next_visible.x_min, next_visible.x_max)
            .is_err()
            || plot
                .layout
                .y_scale
                .validate_range(next_visible.y_min, next_visible.y_max)
                .is_err()
        {
            return false;
        }

        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let Some(next_visible) = normalize_visible_bounds(
            next_visible,
            state.base_bounds,
            &plot.layout.x_scale,
            &plot.layout.y_scale,
        ) else {
            return false;
        };
        if !bounds_have_extent(next_visible)
            || plot
                .layout
                .x_scale
                .validate_range(next_visible.x_min, next_visible.x_max)
                .is_err()
            || plot
                .layout
                .y_scale
                .validate_range(next_visible.y_min, next_visible.y_max)
                .is_err()
        {
            return false;
        }
        if scaled_bounds_close(
            state.visible_bounds,
            next_visible,
            state.base_bounds,
            &plot.layout.x_scale,
            &plot.layout.y_scale,
        ) {
            return false;
        }

        state.pending_visible_restore = None;
        state.visible_bounds = next_visible;
        sync_legacy_viewport_fields(&mut state, &plot.layout.x_scale, &plot.layout.y_scale);
        self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
        drop(state);
        self.inner.change_hub.notify();
        true
    }

    /// Queues visible bounds to be restored after the next data or temporal refresh.
    ///
    /// This is intended for adapters that replace a session and need the replacement
    /// plot's current-time data bounds to be resolved before normalization.
    #[doc(hidden)]
    pub fn defer_visible_bounds_restore(&self, bounds: ViewportRect) -> bool {
        self.repair_poisoned_session();
        let requested = DataBounds::from_viewport_rect(bounds);
        if !bounds_have_extent(requested) {
            return false;
        }

        let plot = self.inner.prepared.plot();
        if !bounds_are_valid_for_scales(requested, &plot.layout.x_scale, &plot.layout.y_scale) {
            return false;
        }

        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        if state.pending_visible_restore == Some(requested) {
            return false;
        }
        state.pending_visible_restore = Some(requested);
        self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
        drop(state);
        self.inner.change_hub.notify();
        true
    }

    fn render_to_target(
        &self,
        target: RenderTargetKind,
        output: FrameOutput,
        size_px: (u32, u32),
        scale_factor: f32,
        time_seconds: f64,
    ) -> Result<RenderOutcome> {
        self.repair_poisoned_session();
        self.ensure_epochs_available()?;
        // Synchronizing the request can emit change notifications. It must
        // happen before both the reentrancy guard and render gate so callbacks
        // may safely trigger a render of the latest state.
        self.resize(size_px, scale_factor);
        self.apply_input(PlotInputEvent::SetTime { time_seconds });

        let _active_render = ActiveRenderGuard::enter(Arc::as_ptr(&self.inner) as usize)?;
        // This mutex serializes renderers and holds no data. A panicking
        // user source must not permanently disable subsequent worker jobs.
        // State and dirty-domain poisoning are repaired independently.
        let _render_guard = lock_recover(&self.inner.render_gate);
        self.inner.render_gate.clear_poison();
        #[allow(clippy::let_unit_value)]
        let frame_start = start_frame_timer();

        let mut state_before_render = None;
        let mut render_epoch = None;
        let render_result = (|| -> Result<RenderOutcome> {
            let (state_snapshot, dirty_before_render, epoch_before_render) =
                self.render_snapshot(output);
            state_before_render = Some(state_snapshot);
            render_epoch = Some(epoch_before_render);
            let source_plot = self.inner.prepared.plot();
            // Fixed linear limits never depend on the retained samples. Keep
            // the displayed blocks intact until a full render or hit query.
            let fixed_limits = source_plot.layout.x_limits.is_some()
                && source_plot.layout.y_limits.is_some()
                && matches!(source_plot.layout.x_scale, AxisScale::Linear)
                && matches!(source_plot.layout.y_scale, AxisScale::Linear);
            let resolved_frame = dirty_before_render
                .needs_base_render()
                .then(|| {
                    if fixed_limits
                        && dirty_before_render.allows_stream_append()
                        && let Some(cached) = state_before_render
                            .as_ref()
                            .and_then(|state| state.base_cache.as_ref())
                    {
                        source_plot
                            .resolve_frame_after(time_seconds, &cached.streaming_watermarks.paired)
                    } else {
                        source_plot.resolve_frame(time_seconds)
                    }
                })
                .transpose()?;

            if dirty_before_render.layout
                || dirty_before_render.data
                || dirty_before_render.temporal
            {
                // Scanning data can take much longer than updating the view.
                // Let input proceed during the scan, then reject a superseded
                // viewport before consuming any pending bounds restoration.
                let resolved_bounds = resolved_frame
                    .as_ref()
                    .filter(|_| !fixed_limits)
                    .and_then(|frame| compute_data_bounds_from_frame(source_plot, frame).ok());
                self.run_render_test_hook(RenderTestPoint::BeforeBoundsUpdate);
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .expect("InteractivePlotSession state lock poisoned");
                let _dirty = lock_recover(&self.inner.dirty);
                if !self.epochs_match(epoch_before_render) {
                    return Err(render_superseded_error());
                }
                let previous_base = state.base_bounds;
                let previous_visible = state.visible_bounds;
                let next_data_bounds = resolved_bounds.unwrap_or(state.data_bounds);
                state.data_bounds = next_data_bounds;
                state.base_bounds = apply_axis_constraints(source_plot, next_data_bounds);
                let pending_visible_restore = state.pending_visible_restore.take();
                if let Some(requested) = pending_visible_restore {
                    state.visible_bounds = normalize_visible_bounds(
                        requested,
                        state.base_bounds,
                        &source_plot.layout.x_scale,
                        &source_plot.layout.y_scale,
                    )
                    .filter(|bounds| {
                        bounds_are_valid_for_scales(
                            *bounds,
                            &source_plot.layout.x_scale,
                            &source_plot.layout.y_scale,
                        )
                    })
                    .unwrap_or(state.base_bounds);
                } else if scaled_bounds_close(
                    previous_visible,
                    previous_base,
                    previous_base,
                    &source_plot.layout.x_scale,
                    &source_plot.layout.y_scale,
                ) {
                    state.visible_bounds = state.base_bounds;
                } else {
                    state.visible_bounds = normalize_visible_bounds(
                        previous_visible,
                        state.base_bounds,
                        &source_plot.layout.x_scale,
                        &source_plot.layout.y_scale,
                    )
                    .filter(|bounds| {
                        bounds_are_valid_for_scales(
                            *bounds,
                            &source_plot.layout.x_scale,
                            &source_plot.layout.y_scale,
                        )
                    })
                    .unwrap_or(state.base_bounds);
                }
                sync_legacy_viewport_fields(
                    &mut state,
                    &source_plot.layout.x_scale,
                    &source_plot.layout.y_scale,
                );
            }

            let base_key = {
                let state = self
                    .inner
                    .state
                    .lock()
                    .expect("InteractivePlotSession state lock poisoned")
                    .clone();
                build_frame_key(self.inner.prepared.plot(), &state)
            };

            let geometry = self.ensure_geometry(&base_key, resolved_frame.as_ref())?;
            let base_result = self.ensure_base_image(
                &base_key,
                &geometry,
                dirty_before_render,
                epoch_before_render,
                resolved_frame.as_ref(),
            )?;
            // The overlay raster is allocated at the base layer's actual pixel
            // size rather than the requested `state.size_px`. The two agree
            // whenever the base render honours its frame size, and when they
            // do not, sizing the overlay from the request would hand
            // `compose_overlay_region` (and every straight-alpha compositor
            // downstream) two buffers with different row strides, which
            // shears the whole overlay diagonally.
            let frame_size_px = (base_result.layer.width(), base_result.layer.height());
            self.run_render_test_hook(RenderTestPoint::AfterBasePublication);
            self.refresh_overlay_state(dirty_before_render, epoch_before_render)?;
            // The rollback snapshot needs the interaction state, but its
            // derived overlay can be rebuilt. Release the snapshot's reference
            // so an unshared overlay can reuse its pixel allocation.
            if let Some(previous) = &mut state_before_render {
                previous.overlay_cache = None;
            }
            let overlay_result = self.ensure_overlay_image(frame_size_px)?;
            // Only the composed and Surface paths need straight alpha, and
            // `RenderedLayer::image` materializes it lazily. Leaving it alone
            // here is what keeps `render_layers_stamped` free of the full-frame
            // premultiplied -> straight divide.
            let composed = if output == FrameOutput::Composed {
                if target == RenderTargetKind::Image
                    && let Some(overlay_image) = overlay_result.image.as_ref()
                {
                    Some(Arc::new(compose_overlay_region(
                        base_result.layer.image(),
                        overlay_image,
                        overlay_result.composition_bounds,
                    )))
                } else {
                    Some(Arc::clone(base_result.layer.image()))
                }
            } else {
                None
            };

            self.run_render_test_hook(RenderTestPoint::BeforeFinalCommit);
            let render_stamp =
                self.commit_frame_if_current(epoch_before_render, base_result.generation)?;
            if base_result.updated
                && let Some(frame) = resolved_frame.as_ref()
            {
                frame.acknowledge_rendered(source_plot);
            }

            let surface_capability = if target == RenderTargetKind::Surface {
                if base_result.used_incremental_data
                    || plot_supports_surface_fast_path(self.inner.prepared.plot())
                {
                    SurfaceCapability::FastPath
                } else {
                    SurfaceCapability::FallbackImage
                }
            } else {
                SurfaceCapability::Unsupported
            };
            let stats = self.record_frame_stats(
                elapsed_frame_time(frame_start),
                target,
                surface_capability,
            );
            Ok(RenderOutcome {
                base_layer: base_result.layer,
                overlay: overlay_result.image,
                overlay_update: overlay_result.update,
                composed,
                layer_state: LayerRenderState {
                    base_dirty: base_result.updated,
                    overlay_dirty: overlay_result.updated,
                    used_incremental_data: base_result.used_incremental_data,
                },
                stats,
                target,
                surface_capability,
                base_generation: base_result.generation,
                render_stamp,
            })
        })();

        if render_result.is_err()
            && let (Some(previous), Some(epoch)) = (state_before_render, render_epoch)
            && !self.restore_state_if_epoch(previous, epoch)
        {
            return Err(render_superseded_error());
        }
        render_result
    }

    fn ensure_geometry(
        &self,
        key: &InteractiveFrameKey,
        frame: Option<&ResolvedFrame<'_>>,
    ) -> Result<GeometrySnapshot> {
        {
            let state = self
                .inner
                .state
                .lock()
                .expect("InteractivePlotSession state lock poisoned");
            if let Some(geometry) = &state.geometry
                && geometry.key == *key
            {
                return Ok(geometry.clone());
            }
        }

        let state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned")
            .clone();
        let source_plot = self.inner.prepared.plot();
        let owned_frame = frame
            .is_none()
            .then(|| source_plot.resolve_frame(state.time_seconds))
            .transpose()?;
        let frame = frame.or(owned_frame.as_ref()).expect("geometry frame");
        let geometry = geometry_snapshot_for_state(source_plot, &state, key.clone(), frame)?;

        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        state.geometry = Some(geometry.clone());
        Ok(geometry)
    }

    fn ensure_base_image(
        &self,
        key: &InteractiveFrameKey,
        geometry: &GeometrySnapshot,
        dirty_before_render: DirtyDomains,
        epoch_before_render: RenderEpoch,
        frame: Option<&ResolvedFrame<'_>>,
    ) -> Result<BaseLayerResult> {
        {
            let state = self
                .inner
                .state
                .lock()
                .expect("InteractivePlotSession state lock poisoned");
            let dirty = self
                .inner
                .dirty
                .lock()
                .expect("InteractivePlotSession dirty lock poisoned");
            if !dirty.needs_base_render()
                && let Some(cached) = &state.base_cache
                && cached.key == *key
            {
                return Ok(BaseLayerResult {
                    layer: cached.layer.clone(),
                    generation: cached.generation,
                    updated: false,
                    used_incremental_data: false,
                });
            }
        }

        if dirty_before_render.allows_stream_append()
            && let Some(incremental) = self.try_incremental_stream_render(
                key,
                geometry,
                frame.ok_or_else(render_superseded_error)?,
                epoch_before_render,
            )?
        {
            return Ok(incremental);
        }

        let state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned")
            .clone();
        let source_plot = self.inner.prepared.plot();
        let frame = frame.ok_or_else(render_superseded_error)?;
        let mut plot = source_plot
            .prepared_frame_shell_with_style(state.size_px, state.scale_factor, &frame.style)
            .xlim(geometry.x_bounds.0, geometry.x_bounds.1)
            .ylim(geometry.y_bounds.0, geometry.y_bounds.1);
        for (index, series) in plot.series_mgr.series.iter_mut().enumerate() {
            series.visible = !state.hidden_series.contains(&index);
        }
        if self.prefer_gpu() {
            #[cfg(feature = "gpu")]
            {
                plot = plot.gpu(true);
            }
        }
        let mode = plot.render_execution_mode(BackendOperation::Interactive);
        let (mut renderer, _) = plot.render_renderer_with_frame_and_diagnostics(mode, frame)?;
        let legend_hit_regions = Arc::new(renderer.take_legend_hit_regions());
        // Native premultiplied, no conversion. Straight alpha is derived on
        // demand by whoever needs it (compose, Surface, export).
        let layer = renderer.into_rendered_layer();
        let displayed_data = DisplayedFrameData::capture(source_plot, frame);
        let point_hit_index = Arc::new(OnceLock::new());
        let streaming_watermarks = StreamingFrameWatermarks::capture(frame);

        self.run_render_test_hook(RenderTestPoint::BeforeBasePublication);
        let generation = self.publish_base_cache_if_epoch(
            InteractiveFrameCache {
                generation: 0,
                key: key.clone(),
                layer: layer.clone(),
                geometry: geometry.clone(),
                displayed_data,
                point_hit_index,
                streaming_watermarks,
                legend_hit_regions,
            },
            epoch_before_render,
        )?;
        Ok(BaseLayerResult {
            layer,
            generation,
            updated: true,
            used_incremental_data: false,
        })
    }

    fn ensure_overlay_image(&self, size_px: (u32, u32)) -> Result<OverlayLayerResult> {
        let (annotations_revision, annotations_empty) = {
            let annotations = self
                .inner
                .annotations
                .lock()
                .expect("InteractivePlotSession annotations lock poisoned");
            (annotations.revision, annotations.entries.is_empty())
        };
        let mut state = lock_recover(&self.inner.state);
        let geometry = &state
            .base_cache
            .as_ref()
            .ok_or_else(displayed_geometry_unavailable)?
            .geometry;
        let key = OverlayFrameKey {
            annotations: AnnotationRasterKey {
                size_px,
                scale_bits: geometry.key.scale_bits,
                annotations_revision,
                view_bounds_bits: [
                    geometry.x_bounds.0.to_bits(),
                    geometry.x_bounds.1.to_bits(),
                    geometry.y_bounds.0.to_bits(),
                    geometry.y_bounds.1.to_bits(),
                ],
                plot_area: plot_area_to_viewport_rect(geometry.plot_area),
            },
            hovered: state.hovered.clone(),
            selected: state.selected.clone(),
            brushed_region: state.brushed_region,
            tooltip: state.tooltip.clone(),
        };
        // refresh_overlay_state already recomputed hit positions. An unchanged
        // key can keep the same pixels even across live data notifications.
        if let Some(cache) = &state.overlay_cache
            && cache.key == key
        {
            return Ok(OverlayLayerResult {
                image: cache.image.clone(),
                composition_bounds: cache.transient_bounds.filter(|_| annotations_empty),
                update: None,
                updated: false,
            });
        }

        let reuse = state
            .overlay_cache
            .as_ref()
            .is_some_and(|cache| cache.key.annotations == key.annotations);
        let geometry = (!reuse && !annotations_empty).then(|| geometry.clone());
        let cached = state.overlay_cache.take();
        drop(state);
        let had_overlay = cached.as_ref().is_none_or(|cache| cache.image.is_some());
        let cached = cached.filter(|_| reuse);
        let annotation_image = if let Some(geometry) = geometry {
            // FillBetween can own large vectors. Snapshot those only when
            // the annotations or their projection actually changed.
            let annotations = self
                .inner
                .annotations
                .lock()
                .expect("InteractivePlotSession annotations lock poisoned");
            if annotations.revision != annotations_revision {
                return Err(render_superseded_error());
            }
            let values = annotations.entries.values().cloned().collect::<Vec<_>>();
            drop(annotations);
            let mut theme = geometry.annotation_theme.clone();
            theme.background = Color::TRANSPARENT;
            let mut renderer = SkiaRenderer::with_font_family(
                size_px.0,
                size_px.1,
                theme,
                geometry.annotation_font_family.clone(),
            )?;
            renderer.set_text_options(geometry.annotation_text_options.clone());
            renderer.set_text_engine_mode(geometry.annotation_text_engine);
            let render_scale = geometry.annotation_render_scale;
            renderer.set_render_scale(render_scale);
            renderer.draw_annotations_where_scaled(
                &values,
                geometry.plot_area,
                geometry.x_bounds.0,
                geometry.x_bounds.1,
                geometry.y_bounds.0,
                geometry.y_bounds.1,
                render_scale.dpi(),
                &geometry.x_scale,
                &geometry.y_scale,
                |_| true,
            )?;
            let mut image = renderer.into_image_demultiplied();
            clip_overlay_to_plot_area(&mut image.pixels, size_px, geometry.plot_area);
            Some(Arc::new(image))
        } else {
            cached
                .as_ref()
                .and_then(|cache| cache.annotation_image.clone())
        };

        let old_bounds = cached.as_ref().and_then(|cache| cache.transient_bounds);
        let previous = cached.and_then(|cache| cache.image);
        let previous_image = previous.as_ref().map(Arc::downgrade);
        let mut bounds = None;
        let image = if key.hovered.is_none()
            && key.selected.is_empty()
            && key.brushed_region.is_none()
            && key.tooltip.is_none()
        {
            annotation_image.clone()
        } else {
            // Never alter a caller's retained frame. For an unshared buffer,
            // restore just the old transient region before drawing the new one.
            let mut pixels = if let Some(mut image) =
                previous.and_then(|image| Arc::try_unwrap(image).ok())
            {
                if let Some(rect) = old_bounds {
                    for y in rect.top()..rect.bottom() {
                        let start = (y as usize * size_px.0 as usize + rect.left() as usize) * 4;
                        let row = start..start + rect.width() as usize * 4;
                        if let Some(annotations) = &annotation_image {
                            image.pixels[row.clone()].copy_from_slice(&annotations.pixels[row]);
                        } else {
                            image.pixels[row].fill(0);
                        }
                    }
                }
                image.pixels
            } else if let Some(annotations) = &annotation_image {
                annotations.pixels.clone()
            } else {
                vec![0; size_px.0 as usize * size_px.1 as usize * 4]
            };
            let clip = Some(key.annotations.plot_area);
            if let Some(hit) = &key.hovered {
                bounds = draw_hit(
                    &mut pixels,
                    size_px,
                    hit,
                    Color::from_rgba(255, 165, 0, 180),
                    clip,
                );
            }
            for hit in &key.selected {
                let rect = draw_hit(
                    &mut pixels,
                    size_px,
                    hit,
                    Color::from_rgba(255, 0, 0, 180),
                    clip,
                );
                bounds = overlay_union(bounds, rect);
            }
            if let Some(region) = key.brushed_region {
                let rect = draw_brush_rect(
                    &mut pixels,
                    size_px,
                    region,
                    Color::from_rgba(0, 100, 255, 72),
                    Color::from_rgba(96, 208, 255, 220),
                );
                bounds = overlay_union(bounds, rect);
            }
            if let Some(tooltip) = &key.tooltip {
                bounds = overlay_union(bounds, draw_tooltip_overlay(&mut pixels, size_px, tooltip));
            }
            Some(Arc::new(Image::new(size_px.0, size_px.1, pixels)))
        };

        let update = previous_image
            .zip(overlay_union(old_bounds, bounds))
            .filter(|_| image.is_some());
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        state.overlay_cache = Some(OverlayFrameCache {
            key,
            annotation_image,
            image: image.clone(),
            transient_bounds: bounds,
        });
        Ok(OverlayLayerResult {
            updated: had_overlay || image.is_some(),
            composition_bounds: bounds.filter(|_| annotations_empty),
            image,
            update,
        })
    }

    fn refresh_overlay_state(
        &self,
        dirty_before_render: DirtyDomains,
        expected_epoch: RenderEpoch,
    ) -> Result<()> {
        if !dirty_before_render.layout && !dirty_before_render.data && !dirty_before_render.temporal
        {
            return Ok(());
        }

        let state_snapshot = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned")
            .clone();

        if state_snapshot.hovered.is_none()
            && state_snapshot.selected.is_empty()
            && state_snapshot.tooltip_source != Some(TooltipSource::Hover)
        {
            return Ok(());
        }

        let (geometry, displayed_data) = state_snapshot
            .base_cache
            .as_ref()
            .map(|cache| (cache.geometry.clone(), cache.displayed_data.clone()))
            .ok_or_else(displayed_geometry_unavailable)?;
        let source_plot = self.inner.prepared.plot();
        let refreshed_hovered = state_snapshot.hovered.as_ref().and_then(|hit| {
            refresh_hit_result(
                hit,
                source_plot,
                &displayed_data,
                &geometry,
                &state_snapshot.hidden_series,
            )
        });
        let refreshed_selected = state_snapshot
            .selected
            .iter()
            .filter_map(|hit| {
                refresh_hit_result(
                    hit,
                    source_plot,
                    &displayed_data,
                    &geometry,
                    &state_snapshot.hidden_series,
                )
            })
            .collect::<Vec<_>>();
        let (refreshed_tooltip, refreshed_tooltip_source) =
            if state_snapshot.tooltip_source == Some(TooltipSource::Hover) {
                (
                    refreshed_hovered
                        .as_ref()
                        .map(|hit| tooltip_from_hit(source_plot, hit)),
                    refreshed_hovered.as_ref().map(|_| TooltipSource::Hover),
                )
            } else {
                (
                    state_snapshot.tooltip.clone(),
                    state_snapshot.tooltip_source,
                )
            };

        self.run_render_test_hook(RenderTestPoint::BeforeOverlayRefreshCommit);
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let _dirty = self
            .inner
            .dirty
            .lock()
            .expect("InteractivePlotSession dirty lock poisoned");
        if !self.epochs_match(expected_epoch) {
            return Err(render_superseded_error());
        }
        state.hovered = refreshed_hovered;
        state.selected = refreshed_selected;
        state.tooltip = refreshed_tooltip;
        state.tooltip_source = refreshed_tooltip_source;
        Ok(())
    }

    fn geometry_snapshot(&self) -> Result<GeometrySnapshot> {
        let state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned")
            .clone();
        let key = build_frame_key(self.inner.prepared.plot(), &state);
        self.ensure_geometry(&key, None)
    }

    fn displayed_geometry(&self) -> Result<GeometrySnapshot> {
        self.inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned")
            .base_cache
            .as_ref()
            .map(|cache| cache.geometry.clone())
            .ok_or_else(displayed_geometry_unavailable)
    }

    fn interaction_geometry(&self) -> Result<GeometrySnapshot> {
        let state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        state
            .base_cache
            .as_ref()
            .map(|cache| cache.geometry.with_bounds(state.visible_bounds))
            .ok_or_else(displayed_geometry_unavailable)
    }

    fn publish_base_cache_if_epoch(
        &self,
        cache: InteractiveFrameCache,
        expected_epoch: RenderEpoch,
    ) -> Result<u64> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let _dirty = self
            .inner
            .dirty
            .lock()
            .expect("InteractivePlotSession dirty lock poisoned");
        if !self.epochs_match(expected_epoch) {
            return Err(render_superseded_error());
        }
        state.publish_base_cache(cache)
    }

    fn restore_state_if_epoch(&self, previous: SessionState, expected_epoch: RenderEpoch) -> bool {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let _dirty = self
            .inner
            .dirty
            .lock()
            .expect("InteractivePlotSession dirty lock poisoned");
        if self.epochs_match(expected_epoch) {
            *state = previous;
            true
        } else {
            false
        }
    }

    /// Repairs invariant-bearing session state after a panic while holding the
    /// state or dirty mutex.
    ///
    /// The canonical state-then-dirty lock order matches render snapshots.
    /// Cached output is discarded and both epochs advance before poison is
    /// cleared, so a stamp created before the panic cannot remain current.
    /// Notification is deliberately delayed until both guards are released.
    fn repair_poisoned_session(&self) -> bool {
        if !self.inner.state.is_poisoned() && !self.inner.dirty.is_poisoned() {
            return false;
        }

        let mut state = match self.inner.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut dirty = match self.inner.dirty.lock() {
            Ok(dirty) => dirty,
            Err(poisoned) => poisoned.into_inner(),
        };
        let needs_repair = self.inner.state.is_poisoned() || self.inner.dirty.is_poisoned();
        if !needs_repair {
            return false;
        }

        state.base_cache = None;
        state.overlay_cache = None;
        state.geometry = None;
        *dirty = DirtyDomains::with_all();
        advance_atomic_epoch(&self.inner.mutation_epoch, &self.inner.epoch_exhausted);
        advance_atomic_epoch(&self.inner.dirty_epoch, &self.inner.epoch_exhausted);
        self.inner.state.clear_poison();
        self.inner.dirty.clear_poison();
        drop(dirty);
        drop(state);

        self.inner.prepared.invalidate();
        self.inner.change_hub.notify();
        true
    }

    /// Records a state/configuration mutation while the caller still holds
    /// the lock that protects the mutated value.
    ///
    /// Render snapshots take the state lock followed by the dirty lock. Keeping
    /// the mutated value locked until both epochs and dirty domains advance
    /// prevents a renderer from observing new state with old clean flags.
    fn record_mutation(&self, domains: &[DirtyDomain]) {
        self.run_render_test_hook(RenderTestPoint::BeforeDirtyMark);
        let mut dirty = lock_recover(&self.inner.dirty);
        advance_atomic_epoch(&self.inner.mutation_epoch, &self.inner.epoch_exhausted);
        advance_atomic_epoch(&self.inner.dirty_epoch, &self.inner.epoch_exhausted);
        for &domain in domains {
            dirty.mark(domain);
        }
    }

    fn epochs_match(&self, expected: RenderEpoch) -> bool {
        !self.inner.epoch_exhausted.load(Ordering::Acquire)
            && !self.inner.change_hub.is_exhausted()
            && self.inner.mutation_epoch.load(Ordering::Acquire) == expected.mutation
            && (expected.output == FrameOutput::DisplayLayers
                || self.inner.dirty_epoch.load(Ordering::Acquire) == expected.dirty)
    }

    fn ensure_epochs_available(&self) -> Result<()> {
        if self.inner.epoch_exhausted.load(Ordering::Acquire)
            || self.inner.change_hub.is_exhausted()
        {
            Err(PlottingError::RenderError(
                "interactive session revision space exhausted".to_string(),
            ))
        } else {
            Ok(())
        }
    }

    #[cfg(test)]
    fn run_render_test_hook(&self, point: RenderTestPoint) {
        let hook = {
            let mut slot = self
                .inner
                .render_test_hook
                .lock()
                .expect("InteractivePlotSession render test hook lock poisoned");
            (slot.as_ref().is_some_and(|hook| hook.point == point))
                .then(|| slot.take())
                .flatten()
        };
        if let Some(hook) = hook {
            hook.entered.wait();
            hook.release.wait();
        }
    }

    #[cfg(not(test))]
    fn run_render_test_hook(&self, _point: RenderTestPoint) {}

    fn update_resize_state(
        state: &mut SessionState,
        size_px: (u32, u32),
        scale_factor: f32,
    ) -> bool {
        let normalized_size = (size_px.0.max(1), size_px.1.max(1));
        let normalized_scale = sanitize_scale_factor(scale_factor);
        let size_changed = state.size_px != normalized_size;
        let scale_changed = state.scale_factor.to_bits() != normalized_scale.to_bits();

        if size_changed {
            state.size_px = normalized_size;
        }
        if scale_changed {
            state.scale_factor = normalized_scale;
        }

        size_changed || scale_changed
    }

    fn commit_frame_if_current(
        &self,
        expected_epoch: RenderEpoch,
        generation: u64,
    ) -> Result<InteractiveRenderStamp> {
        let state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let mut dirty = self
            .inner
            .dirty
            .lock()
            .expect("InteractivePlotSession dirty lock poisoned");
        if !self.epochs_match(expected_epoch)
            || state.base_cache.as_ref().map(|cache| cache.generation) != Some(generation)
        {
            return Err(render_superseded_error());
        }
        dirty.clear_base();
        dirty.clear_overlay();
        // If a live source advanced during rasterization, these pixels still
        // represent the resolved snapshot. Keep the newer work pending and
        // retain the captured dirty epoch in the stamp so picking stays gated.
        if self.inner.dirty_epoch.load(Ordering::Acquire) != expected_epoch.dirty {
            dirty.mark(DirtyDomain::Data);
            dirty.mark(DirtyDomain::Overlay);
        }
        let session_token = self.inner.session_token.ok_or_else(|| {
            PlottingError::RenderError("interactive session identity space exhausted".to_string())
        })?;
        Ok(InteractiveRenderStamp {
            session_token,
            base_generation: generation,
            mutation_epoch: expected_epoch.mutation,
            dirty_epoch: expected_epoch.dirty,
        })
    }

    fn try_incremental_stream_render(
        &self,
        key: &InteractiveFrameKey,
        geometry: &GeometrySnapshot,
        frame: &ResolvedFrame<'_>,
        epoch_before_render: RenderEpoch,
    ) -> Result<Option<BaseLayerResult>> {
        let (cached, state) = {
            let state = self
                .inner
                .state
                .lock()
                .expect("InteractivePlotSession state lock poisoned");
            let Some(cached) = state.base_cache.clone() else {
                return Ok(None);
            };
            if !cached.key.same_viewport(key) {
                return Ok(None);
            }
            // The incremental path appends on top of the cached frame, which
            // both bakes in the previous visibility set and would append a
            // hidden stream's new points. With any series hidden — now or in
            // the cached frame — take the full render instead.
            if !key.hidden_series.is_empty() || !cached.key.hidden_series.is_empty() {
                return Ok(None);
            }
            (cached, state.clone())
        };

        let source_plot = self.inner.prepared.plot();
        let Some(draw_ops) = collect_streaming_draw_ops(
            source_plot,
            frame,
            &cached.streaming_watermarks,
            state.size_px,
            state.scale_factor,
            state.time_seconds,
        )?
        else {
            return Ok(None);
        };

        if draw_ops.is_empty() {
            return Ok(None);
        }

        let Some(layer) = apply_streaming_draw_ops(&cached.layer, geometry, &draw_ops)? else {
            return Ok(None);
        };
        let displayed_data = DisplayedFrameData::capture(source_plot, frame);
        let point_hit_index = Arc::new(OnceLock::new());
        let streaming_watermarks = StreamingFrameWatermarks::capture(frame);

        let generation = self.publish_base_cache_if_epoch(
            InteractiveFrameCache {
                generation: 0,
                key: key.clone(),
                layer: layer.clone(),
                geometry: geometry.clone(),
                displayed_data,
                point_hit_index,
                streaming_watermarks,
                legend_hit_regions: Arc::clone(&cached.legend_hit_regions),
            },
            epoch_before_render,
        )?;

        Ok(Some(BaseLayerResult {
            layer,
            generation,
            updated: true,
            used_incremental_data: true,
        }))
    }

    fn record_frame_stats(
        &self,
        frame_time: Duration,
        target: RenderTargetKind,
        surface_capability: SurfaceCapability,
    ) -> FrameStats {
        let mut stats = self
            .inner
            .stats
            .lock()
            .expect("InteractivePlotSession stats lock poisoned");
        stats.frame_count = stats.frame_count.saturating_add(1);
        stats.last_frame_time = frame_time;
        stats.average_frame_time = if stats.frame_count == 1 {
            frame_time
        } else {
            let total_nanos = stats.average_frame_time.as_nanos() * (stats.frame_count - 1) as u128
                + frame_time.as_nanos();
            Duration::from_nanos((total_nanos / stats.frame_count as u128) as u64)
        };
        stats.current_fps = if frame_time.is_zero() {
            0.0
        } else {
            1.0 / frame_time.as_secs_f64()
        };
        stats.target_fps = match self.frame_pacing() {
            FramePacing::FixedHz(hz) if hz > 0 => Some(hz as f64),
            _ => None,
        };
        stats.last_target = target;
        stats.last_surface_capability = surface_capability;
        stats.clone()
    }

    pub(crate) fn sync_legacy_viewport(&self, zoom_level: f64, pan_x: f64, pan_y: f64) {
        self.repair_poisoned_session();
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        let zoom_level = zoom_level.clamp(MIN_ZOOM_LEVEL, MAX_ZOOM_LEVEL);
        let plot = self.inner.prepared.plot();
        let normalized_half_span = 0.5 / zoom_level;
        let next_visible = DataBounds::from_limits(
            plot.layout.x_scale.inverse_normalized_position(
                0.5 - normalized_half_span,
                state.base_bounds.x_min,
                state.base_bounds.x_max,
            ) + pan_x,
            plot.layout.x_scale.inverse_normalized_position(
                0.5 + normalized_half_span,
                state.base_bounds.x_min,
                state.base_bounds.x_max,
            ) + pan_x,
            plot.layout.y_scale.inverse_normalized_position(
                0.5 - normalized_half_span,
                state.base_bounds.y_min,
                state.base_bounds.y_max,
            ) + pan_y,
            plot.layout.y_scale.inverse_normalized_position(
                0.5 + normalized_half_span,
                state.base_bounds.y_min,
                state.base_bounds.y_max,
            ) + pan_y,
        );
        if (state.zoom_level - zoom_level).abs() < f64::EPSILON
            && (state.pan_offset.x - pan_x).abs() < f64::EPSILON
            && (state.pan_offset.y - pan_y).abs() < f64::EPSILON
        {
            return;
        }
        set_visible_bounds(
            &mut state,
            next_visible,
            &plot.layout.x_scale,
            &plot.layout.y_scale,
        );
        self.record_mutation(&[DirtyDomain::Data, DirtyDomain::Overlay]);
        drop(state);
        self.inner.change_hub.notify();
    }

    pub(crate) fn sync_legacy_hover(&self, data_position: Option<ViewportPoint>) {
        self.repair_poisoned_session();
        let mut state = self
            .inner
            .state
            .lock()
            .expect("InteractivePlotSession state lock poisoned");
        state.hovered = data_position.map(|point| HitResult::SeriesPoint {
            series_index: 0,
            point_index: 0,
            screen_position: point,
            data_position: point,
            distance_px: 0.0,
        });
        state.tooltip = state
            .hovered
            .as_ref()
            .map(|hit| tooltip_from_hit(self.inner.prepared.plot(), hit));
        state.tooltip_source = state.hovered.as_ref().map(|_| TooltipSource::Hover);
        self.record_mutation(&[DirtyDomain::Overlay]);
        drop(state);
        self.inner.change_hub.notify();
    }
}

fn compute_data_bounds(plot: &Plot, time: f64) -> Result<DataBounds> {
    let series = plot.snapshot_series(time);
    if series.is_empty() {
        let bounds = plot.empty_cartesian_bounds();
        return Ok(DataBounds::from_limits(
            bounds.0, bounds.1, bounds.2, bounds.3,
        ));
    }

    let (x_min, x_max, y_min, y_max) = plot.calculate_data_bounds_for_series(&series)?;
    Ok(DataBounds::from_limits(x_min, x_max, y_min, y_max))
}

fn compute_data_bounds_from_frame(plot: &Plot, frame: &ResolvedFrame<'_>) -> Result<DataBounds> {
    if frame.series.is_empty() {
        let bounds = plot.empty_cartesian_bounds();
        return Ok(DataBounds::from_limits(
            bounds.0, bounds.1, bounds.2, bounds.3,
        ));
    }

    // Pair each resolved entry with its originating series, exactly as the
    // static render path does: a resolved entry alone cannot see the error bars
    // attached with `with_yerr`/`with_xerr`, so zoom-to-fit would clip their
    // whiskers against the spine.
    let (mut x_min, mut x_max, mut y_min, mut y_max) =
        plot.calculate_data_bounds_for_frame(&plot.series_mgr.series, &frame.series)?;

    (x_min, x_max) = expand_degenerate_range(x_min, x_max, &plot.layout.x_scale);
    (y_min, y_max) = expand_degenerate_range(y_min, y_max, &plot.layout.y_scale);

    Ok(DataBounds::from_limits(x_min, x_max, y_min, y_max))
}

fn plot_supports_surface_fast_path(plot: &Plot) -> bool {
    !plot.series_mgr.series.is_empty()
        && plot
            .series_mgr
            .series
            .iter()
            .all(|series| series.series_type.supports_interactive_surface_fast_path())
}

fn visible_bounds(state: &SessionState) -> DataBounds {
    state.visible_bounds
}

fn bounds_close(a: DataBounds, b: DataBounds) -> bool {
    axis_bounds_close((a.x_min, a.x_max), (b.x_min, b.x_max))
        && axis_bounds_close((a.y_min, a.y_max), (b.y_min, b.y_max))
}

fn scaled_bounds_close(
    a: DataBounds,
    b: DataBounds,
    base: DataBounds,
    x_scale: &AxisScale,
    y_scale: &AxisScale,
) -> bool {
    scaled_axis_bounds_close(
        (a.x_min, a.x_max),
        (b.x_min, b.x_max),
        (base.x_min, base.x_max),
        x_scale,
    ) && scaled_axis_bounds_close(
        (a.y_min, a.y_max),
        (b.y_min, b.y_max),
        (base.y_min, base.y_max),
        y_scale,
    )
}

fn scaled_axis_bounds_close(
    a: (f64, f64),
    b: (f64, f64),
    base: (f64, f64),
    scale: &AxisScale,
) -> bool {
    const NORMALIZED_TOLERANCE: f64 = 1e-12;

    if (a.1 - a.0).is_sign_negative() != (b.1 - b.0).is_sign_negative() {
        return false;
    }

    let a_start = scale.normalized_position(a.0, base.0, base.1);
    let a_end = scale.normalized_position(a.1, base.0, base.1);
    let b_start = scale.normalized_position(b.0, base.0, base.1);
    let b_end = scale.normalized_position(b.1, base.0, base.1);
    a_start.is_finite()
        && a_end.is_finite()
        && b_start.is_finite()
        && b_end.is_finite()
        && (a_start - b_start).abs() <= NORMALIZED_TOLERANCE
        && (a_end - b_end).abs() <= NORMALIZED_TOLERANCE
}

fn axis_bounds_close(a: (f64, f64), b: (f64, f64)) -> bool {
    let tolerance = (a.1 - a.0).abs().max((b.1 - b.0).abs()) * 1e-12;
    (a.0 == b.0 || (a.0 - b.0).abs() <= tolerance) && (a.1 == b.1 || (a.1 - b.1).abs() <= tolerance)
}

fn bounds_have_extent(bounds: DataBounds) -> bool {
    bounds.x_min.is_finite()
        && bounds.x_max.is_finite()
        && bounds.y_min.is_finite()
        && bounds.y_max.is_finite()
        && bounds.x_min != bounds.x_max
        && bounds.y_min != bounds.y_max
}

fn normalize_axis_bounds(
    bounds: (f64, f64),
    base_bounds: (f64, f64),
    scale: &AxisScale,
) -> Option<(f64, f64)> {
    let start = scale.normalized_position(bounds.0, base_bounds.0, base_bounds.1);
    let end = scale.normalized_position(bounds.1, base_bounds.0, base_bounds.1);
    if !start.is_finite() || !end.is_finite() {
        return None;
    }

    let center = start * 0.5 + end * 0.5;
    let half_span = end * 0.5 - start * 0.5;
    if !center.is_finite() || !half_span.is_finite() {
        return None;
    }

    let direction = direction_for_span(half_span, 1.0);
    let half_span = half_span
        .abs()
        .clamp(0.5 / MAX_ZOOM_LEVEL, 0.5 / MIN_ZOOM_LEVEL)
        * direction;
    let normalized_start = center - half_span;
    let normalized_end = center + half_span;
    if !normalized_start.is_finite() || !normalized_end.is_finite() {
        return None;
    }

    let start = scale.inverse_normalized_position(normalized_start, base_bounds.0, base_bounds.1);
    let end = scale.inverse_normalized_position(normalized_end, base_bounds.0, base_bounds.1);
    (start.is_finite() && end.is_finite()).then_some((start, end))
}

fn zoom_axis_bounds(
    bounds: (f64, f64),
    base_bounds: (f64, f64),
    scale: &AxisScale,
    factor: f64,
    anchor: f64,
) -> (f64, f64) {
    let start = scale.normalized_position(bounds.0, base_bounds.0, base_bounds.1);
    let end = scale.normalized_position(bounds.1, base_bounds.0, base_bounds.1);
    let current_span = end - start;
    let direction = direction_for_span(current_span, 1.0);
    let next_span =
        (current_span.abs() / factor).clamp(1.0 / MAX_ZOOM_LEVEL, 1.0 / MIN_ZOOM_LEVEL) * direction;
    let anchor_position = start + anchor * current_span;
    (
        scale.inverse_normalized_position(
            anchor_position - anchor * next_span,
            base_bounds.0,
            base_bounds.1,
        ),
        scale.inverse_normalized_position(
            anchor_position + (1.0 - anchor) * next_span,
            base_bounds.0,
            base_bounds.1,
        ),
    )
}

fn normalize_visible_bounds(
    bounds: DataBounds,
    base_bounds: DataBounds,
    x_scale: &AxisScale,
    y_scale: &AxisScale,
) -> Option<DataBounds> {
    let x = normalize_axis_bounds(
        (bounds.x_min, bounds.x_max),
        (base_bounds.x_min, base_bounds.x_max),
        x_scale,
    )?;
    let y = normalize_axis_bounds(
        (bounds.y_min, bounds.y_max),
        (base_bounds.y_min, base_bounds.y_max),
        y_scale,
    )?;
    Some(DataBounds::from_limits(x.0, x.1, y.0, y.1))
}

fn legacy_viewport_metrics(
    base_bounds: DataBounds,
    visible_bounds: DataBounds,
    x_scale: &AxisScale,
    y_scale: &AxisScale,
) -> (f64, ViewportPoint) {
    let x_span =
        x_scale.normalized_position(visible_bounds.x_max, base_bounds.x_min, base_bounds.x_max)
            - x_scale.normalized_position(
                visible_bounds.x_min,
                base_bounds.x_min,
                base_bounds.x_max,
            );
    let y_span =
        y_scale.normalized_position(visible_bounds.y_max, base_bounds.y_min, base_bounds.y_max)
            - y_scale.normalized_position(
                visible_bounds.y_min,
                base_bounds.y_min,
                base_bounds.y_max,
            );
    let zoom_x = x_span.abs().max(VIEWPORT_EPSILON).recip();
    let zoom_y = y_span.abs().max(VIEWPORT_EPSILON).recip();
    let zoom_level = (zoom_x * zoom_y)
        .abs()
        .sqrt()
        .clamp(MIN_ZOOM_LEVEL, MAX_ZOOM_LEVEL);
    (
        zoom_level,
        ViewportPoint::new(
            visible_bounds.center().x - base_bounds.center().x,
            visible_bounds.center().y - base_bounds.center().y,
        ),
    )
}

fn sync_legacy_viewport_fields(state: &mut SessionState, x_scale: &AxisScale, y_scale: &AxisScale) {
    let (zoom_level, pan_offset) =
        legacy_viewport_metrics(state.base_bounds, state.visible_bounds, x_scale, y_scale);
    state.zoom_level = zoom_level;
    state.pan_offset = pan_offset;
}

fn set_visible_bounds(
    state: &mut SessionState,
    bounds: DataBounds,
    x_scale: &AxisScale,
    y_scale: &AxisScale,
) -> bool {
    let Some(bounds) = normalize_visible_bounds(bounds, state.base_bounds, x_scale, y_scale) else {
        return false;
    };
    if !bounds_are_valid_for_scales(bounds, x_scale, y_scale) {
        return false;
    }

    state.pending_visible_restore = None;
    state.visible_bounds = bounds;
    sync_legacy_viewport_fields(state, x_scale, y_scale);
    true
}

fn bounds_are_valid_for_scales(
    bounds: DataBounds,
    x_scale: &AxisScale,
    y_scale: &AxisScale,
) -> bool {
    bounds_have_extent(bounds)
        && x_scale.validate_range(bounds.x_min, bounds.x_max).is_ok()
        && y_scale.validate_range(bounds.y_min, bounds.y_max).is_ok()
}

fn direction_for_span(span: f64, fallback: f64) -> f64 {
    if span < 0.0 || (span == 0.0 && fallback < 0.0) {
        -1.0
    } else {
        1.0
    }
}

fn data_bounds_to_viewport_rect(bounds: DataBounds) -> ViewportRect {
    ViewportRect {
        min: ViewportPoint::new(bounds.x_min, bounds.y_min),
        max: ViewportPoint::new(bounds.x_max, bounds.y_max),
    }
}

fn plot_area_to_viewport_rect(plot_area: tiny_skia::Rect) -> ViewportRect {
    ViewportRect {
        min: ViewportPoint::new(plot_area.left() as f64, plot_area.top() as f64),
        max: ViewportPoint::new(plot_area.right() as f64, plot_area.bottom() as f64),
    }
}

fn value_in_bounds(value: f64, bounds: (f64, f64)) -> bool {
    value >= bounds.0.min(bounds.1) && value <= bounds.0.max(bounds.1)
}

fn clamp_to_bounds(value: f64, bounds: (f64, f64)) -> f64 {
    value.clamp(bounds.0.min(bounds.1), bounds.0.max(bounds.1))
}

fn require_finite_point(point: ViewportPoint, label: &str) -> Result<()> {
    if point.x.is_finite() && point.y.is_finite() {
        Ok(())
    } else {
        Err(PlottingError::InvalidInput(format!(
            "{label} must contain finite coordinates"
        )))
    }
}

fn invalid_annotation(reason: impl Into<String>) -> PlottingError {
    PlottingError::InvalidAnnotation {
        reason: reason.into(),
    }
}

fn require_finite_annotation_f64(value: f64, label: &str) -> Result<()> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(invalid_annotation(format!("{label} must be finite")))
    }
}

fn require_annotation_coord_in_scale_domain(
    value: f64,
    scale: &crate::axes::AxisScale,
    label: &str,
) -> Result<()> {
    require_finite_annotation_f64(value, label)?;
    // Same predicate the renderer projects through, so an annotation can never
    // be accepted at a coordinate the axis then refuses to place.
    if !scale.is_valid_value(value) {
        return Err(invalid_annotation(format!(
            "{label} must be positive on a logarithmic axis"
        )));
    }
    Ok(())
}

fn require_non_negative_annotation_f64(value: f64, label: &str) -> Result<()> {
    require_finite_annotation_f64(value, label)?;
    if value >= 0.0 {
        Ok(())
    } else {
        Err(invalid_annotation(format!("{label} must be non-negative")))
    }
}

fn require_non_negative_annotation_f32(value: f32, label: &str) -> Result<()> {
    if value.is_finite() && value >= 0.0 {
        Ok(())
    } else {
        Err(invalid_annotation(format!(
            "{label} must be finite and non-negative"
        )))
    }
}

fn validate_annotation_line_style(style: &LineStyle, label: &str) -> Result<()> {
    if let LineStyle::Custom(pattern) = style
        && (!pattern.is_empty()
            && (pattern.len() % 2 != 0
                || pattern
                    .iter()
                    .any(|value| !value.is_finite() || *value <= 0.0)))
    {
        return Err(invalid_annotation(format!(
            "{label} custom dash pattern must contain an even number of finite positive lengths"
        )));
    }
    Ok(())
}

fn validate_annotation_shape_style(style: &ShapeStyle, label: &str) -> Result<()> {
    if !style.fill_alpha.is_finite() || !(0.0..=1.0).contains(&style.fill_alpha) {
        return Err(invalid_annotation(format!(
            "{label} fill alpha must be finite and between 0 and 1"
        )));
    }
    require_non_negative_annotation_f32(style.edge_width, &format!("{label} edge width"))?;
    validate_annotation_line_style(&style.edge_style, &format!("{label} edge style"))
}

fn validate_annotation_fill_style(style: &FillStyle) -> Result<()> {
    if !style.alpha.is_finite() || !(0.0..=1.0).contains(&style.alpha) {
        return Err(invalid_annotation(
            "fill alpha must be finite and between 0 and 1",
        ));
    }
    require_non_negative_annotation_f32(style.edge_width, "fill edge width")
}

fn validate_dynamic_annotation(
    annotation: &Annotation,
    x_scale: &crate::axes::AxisScale,
    y_scale: &crate::axes::AxisScale,
) -> Result<()> {
    match annotation {
        Annotation::Text { x, y, style, .. } => {
            require_annotation_coord_in_scale_domain(*x, x_scale, "text x")?;
            require_annotation_coord_in_scale_domain(*y, y_scale, "text y")?;
            if !style.font_size.is_finite() || style.font_size <= 0.0 {
                return Err(invalid_annotation(
                    "text font size must be finite and positive",
                ));
            }
            require_finite_annotation_f64(f64::from(style.rotation), "text rotation")?;
            require_non_negative_annotation_f32(style.padding, "text padding")?;
            require_non_negative_annotation_f32(style.border_width, "text border width")
        }
        Annotation::Arrow {
            x1,
            y1,
            x2,
            y2,
            style,
        } => {
            for (value, scale, label) in [
                (*x1, x_scale, "arrow x1"),
                (*y1, y_scale, "arrow y1"),
                (*x2, x_scale, "arrow x2"),
                (*y2, y_scale, "arrow y2"),
            ] {
                require_annotation_coord_in_scale_domain(value, scale, label)?;
            }
            require_non_negative_annotation_f32(style.line_width, "arrow line width")?;
            require_non_negative_annotation_f32(style.head_length, "arrow head length")?;
            require_non_negative_annotation_f32(style.head_width, "arrow head width")?;
            validate_annotation_line_style(&style.line_style, "arrow line style")
        }
        Annotation::HLine {
            y, style, width, ..
        } => {
            require_annotation_coord_in_scale_domain(*y, y_scale, "horizontal line y")?;
            require_non_negative_annotation_f32(*width, "horizontal line width")?;
            validate_annotation_line_style(style, "horizontal line style")
        }
        Annotation::VLine {
            x, style, width, ..
        } => {
            require_annotation_coord_in_scale_domain(*x, x_scale, "vertical line x")?;
            require_non_negative_annotation_f32(*width, "vertical line width")?;
            validate_annotation_line_style(style, "vertical line style")
        }
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            style,
        } => {
            require_annotation_coord_in_scale_domain(*x, x_scale, "rectangle x")?;
            require_annotation_coord_in_scale_domain(*y, y_scale, "rectangle y")?;
            require_non_negative_annotation_f64(*width, "rectangle width")?;
            require_non_negative_annotation_f64(*height, "rectangle height")?;
            require_finite_annotation_f64(*x + *width, "rectangle right edge")?;
            require_finite_annotation_f64(*y + *height, "rectangle top edge")?;
            validate_annotation_shape_style(style, "rectangle")
        }
        Annotation::FillBetween {
            x, y1, y2, style, ..
        } => {
            if x.len() < 2 || x.len() != y1.len() || x.len() != y2.len() {
                return Err(invalid_annotation(
                    "FillBetween x, y1, and y2 must have equal lengths of at least 2",
                ));
            }
            for (label, scale, values) in [
                ("FillBetween x", x_scale, x),
                ("FillBetween y1", y_scale, y1),
                ("FillBetween y2", y_scale, y2),
            ] {
                if let Some(index) = values.iter().position(|value| !value.is_finite()) {
                    return Err(invalid_annotation(format!(
                        "{label} contains a non-finite value at index {index}"
                    )));
                }
                // Same predicate the renderer projects through, so a fill can
                // never be accepted at a coordinate the axis then refuses.
                if let Some(index) = values
                    .iter()
                    .position(|value| !scale.is_valid_value(*value))
                {
                    return Err(invalid_annotation(format!(
                        "{label} contains a non-positive value at index {index} on a logarithmic axis"
                    )));
                }
            }
            validate_annotation_fill_style(style)
        }
        Annotation::HSpan {
            x_min,
            x_max,
            style,
        } => {
            require_annotation_coord_in_scale_domain(*x_min, x_scale, "horizontal span x_min")?;
            require_annotation_coord_in_scale_domain(*x_max, x_scale, "horizontal span x_max")?;
            if x_min > x_max {
                return Err(invalid_annotation(
                    "horizontal span x_min must not exceed x_max",
                ));
            }
            validate_annotation_shape_style(style, "horizontal span")
        }
        Annotation::VSpan {
            y_min,
            y_max,
            style,
        } => {
            require_annotation_coord_in_scale_domain(*y_min, y_scale, "vertical span y_min")?;
            require_annotation_coord_in_scale_domain(*y_max, y_scale, "vertical span y_max")?;
            if y_min > y_max {
                return Err(invalid_annotation(
                    "vertical span y_min must not exceed y_max",
                ));
            }
            validate_annotation_shape_style(style, "vertical span")
        }
    }
}

fn clip_overlay_to_plot_area(pixels: &mut [u8], size_px: (u32, u32), plot_area: tiny_skia::Rect) {
    for y in 0..size_px.1 {
        for x in 0..size_px.0 {
            let center_x = x as f32 + 0.5;
            let center_y = y as f32 + 0.5;
            if center_x < plot_area.left()
                || center_x > plot_area.right()
                || center_y < plot_area.top()
                || center_y > plot_area.bottom()
            {
                let index = ((y as usize * size_px.0 as usize) + x as usize) * 4;
                pixels[index..index + 4].fill(0);
            }
        }
    }
}

/// Can this axis place `value` at all?
///
/// Delegates to [`AxisScale::is_valid_value`], the single home of the rule, so
/// the hit test cannot accept a sample the renderer refuses to draw (or the
/// reverse). The hand-written copy this replaced also let `NaN` and `inf`
/// through on linear and symlog axes, making them hit-testable at a garbage
/// screen position.
fn axis_accepts_value(scale: &AxisScale, value: f64) -> bool {
    scale.is_valid_value(value)
}

fn screen_distance(first: ViewportPoint, second: ViewportPoint) -> f64 {
    let dx = first.x - second.x;
    let dy = first.y - second.y;
    (dx * dx + dy * dy).sqrt()
}

fn brute_force_point_candidate(
    x: &[f64],
    y: &[f64],
    geometry: &GeometrySnapshot,
    position_px: ViewportPoint,
    tolerance_px: f64,
) -> Option<PointHitCandidate> {
    let mut best = None::<PointHitCandidate>;
    for (point_index, (&x_val, &y_val)) in x.iter().zip(y.iter()).enumerate() {
        let data_position = ViewportPoint::new(x_val, y_val);
        if !geometry.contains_transformable_data(data_position) {
            continue;
        }
        let screen_position = geometry.data_to_screen(data_position);
        if !screen_position.x.is_finite() || !screen_position.y.is_finite() {
            continue;
        }
        let distance = screen_distance(position_px, screen_position);
        if distance <= tolerance_px
            && best
                .as_ref()
                .is_none_or(|current| distance < current.distance_px)
        {
            best = Some(PointHitCandidate {
                point_index,
                screen_position,
                data_position,
                distance_px: distance,
            });
        }
    }
    best
}

fn hit_test_displayed_frame_brute_force(
    plot: &Plot,
    displayed_data: &DisplayedFrameData,
    geometry: &GeometrySnapshot,
    hidden_series: &std::collections::BTreeSet<usize>,
    position_px: ViewportPoint,
    tolerance_px: f64,
) -> HitResult {
    hit_test_displayed_frame(
        plot,
        displayed_data,
        geometry,
        None,
        hidden_series,
        position_px,
        tolerance_px,
    )
}

fn hit_test_displayed_frame(
    plot: &Plot,
    displayed_data: &DisplayedFrameData,
    geometry: &GeometrySnapshot,
    point_hit_index: Option<&PointHitIndex>,
    hidden_series: &std::collections::BTreeSet<usize>,
    position_px: ViewportPoint,
    tolerance_px: f64,
) -> HitResult {
    if !geometry.contains_screen(position_px) || !tolerance_px.is_finite() || tolerance_px < 0.0 {
        return HitResult::None;
    }
    let point_hit_index = point_hit_index.filter(|index| index.matches_geometry(geometry));
    let mut best_hit = HitResult::None;
    let mut best_distance = f64::INFINITY;

    for (series_index, series) in plot.series_mgr.series.iter().enumerate() {
        if hidden_series.contains(&series_index) {
            continue;
        }
        match &series.series_type {
            SeriesType::Line { .. }
            | SeriesType::Scatter { .. }
            | SeriesType::ErrorBars { .. }
            | SeriesType::ErrorBarsXY { .. } => {
                let Some((x, y)) = displayed_data.xy(plot, series_index) else {
                    continue;
                };
                let candidate = match point_hit_index
                    .and_then(|index| index.series_grid(series_index))
                    .map(|grid| grid.nearest(position_px, tolerance_px))
                {
                    Some(GridQueryResult::Indexed(candidate)) => candidate,
                    Some(GridQueryResult::Fallback) | None => {
                        brute_force_point_candidate(x, y, geometry, position_px, tolerance_px)
                    }
                };
                let Some(candidate) = candidate else {
                    continue;
                };
                if candidate.distance_px < best_distance {
                    best_distance = candidate.distance_px;
                    best_hit = HitResult::SeriesPoint {
                        series_index,
                        point_index: candidate.point_index,
                        screen_position: candidate.screen_position,
                        data_position: candidate.data_position,
                        distance_px: candidate.distance_px,
                    };
                }
            }
            SeriesType::Heatmap { data } => {
                if data.n_rows == 0 || data.n_cols == 0 {
                    continue;
                }
                let data_position = geometry.screen_to_data(position_px);
                let Some((row, col)) = data.cell_at_data_position(data_position.x, data_position.y)
                else {
                    continue;
                };
                let Some(value) = data
                    .values
                    .get(row)
                    .and_then(|values| values.get(col))
                    .copied()
                else {
                    continue;
                };
                if data.should_mask_value(value) {
                    continue;
                }
                let ((x1, x2), (y1, y2)) = data.cell_data_bounds(row, col);
                let first = geometry.data_to_screen(ViewportPoint::new(x1, y2));
                let second = geometry.data_to_screen(ViewportPoint::new(x2, y1));
                if !first.x.is_finite()
                    || !first.y.is_finite()
                    || !second.x.is_finite()
                    || !second.y.is_finite()
                {
                    continue;
                }
                best_hit = HitResult::HeatmapCell {
                    series_index,
                    row,
                    col,
                    value,
                    screen_rect: ViewportRect {
                        min: ViewportPoint::new(first.x.min(second.x), first.y.min(second.y)),
                        max: ViewportPoint::new(first.x.max(second.x), first.y.max(second.y)),
                    },
                };
            }
            _ => {}
        }
    }

    best_hit
}

fn displayed_geometry_unavailable() -> PlottingError {
    PlottingError::InvalidInput(
        "interactive coordinate conversion is unavailable before a base frame is displayed"
            .to_string(),
    )
}

fn render_superseded_error() -> PlottingError {
    PlottingError::RenderSuperseded
}

fn advance_atomic_epoch(epoch: &AtomicU64, exhausted: &AtomicBool) -> bool {
    if exhausted.load(Ordering::Acquire) {
        return false;
    }
    let mut current = epoch.load(Ordering::Acquire);
    loop {
        let Some(next) = current.checked_add(1) else {
            exhausted.store(true, Ordering::Release);
            return false;
        };
        match epoch.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
}

// Atomic::try_update requires Rust 1.95; retain support for Rust 1.92.
#[allow(deprecated)]
fn reserve_atomic_id(counter: &AtomicU64) -> Option<u64> {
    counter
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current.checked_add(1)
        })
        .ok()
        .filter(|&identity| identity != 0)
}

fn build_frame_key(plot: &Plot, state: &SessionState) -> InteractiveFrameKey {
    let visible = state.visible_bounds;
    InteractiveFrameKey {
        size_px: state.size_px,
        scale_bits: sanitize_scale_factor(state.scale_factor).to_bits(),
        time_bits: plot
            .has_temporal_sources()
            .then_some(state.time_seconds.to_bits()),
        x_min_bits: visible.x_min.to_bits(),
        x_max_bits: visible.x_max.to_bits(),
        y_min_bits: visible.y_min.to_bits(),
        y_max_bits: visible.y_max.to_bits(),
        versions: plot.collect_reactive_versions(),
        hidden_series: state.hidden_series.iter().copied().collect(),
    }
}

fn sanitize_scale_factor(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

struct ComputedSessionLayout {
    plot_area_rect: tiny_skia::Rect,
    axis_inset_px: f32,
    annotation_theme: Theme,
    annotation_font_family: FontFamily,
    annotation_text_options: crate::render::TextOptions,
    annotation_render_scale: RenderScale,
    annotation_text_engine: TextEngineMode,
}

fn geometry_snapshot_for_state(
    plot: &Plot,
    state: &SessionState,
    key: InteractiveFrameKey,
    frame: &ResolvedFrame<'_>,
) -> Result<GeometrySnapshot> {
    let visible = state.visible_bounds;
    let layout = compute_plot_layout_from_frame(
        plot,
        state.size_px,
        state.scale_factor,
        state.time_seconds,
        visible,
        frame,
    )?;

    Ok(GeometrySnapshot {
        key,
        plot_area: layout.plot_area_rect,
        axis_inset_px: layout.axis_inset_px,
        x_bounds: (visible.x_min, visible.x_max),
        y_bounds: (visible.y_min, visible.y_max),
        x_scale: plot.layout.x_scale,
        y_scale: plot.layout.y_scale,
        annotation_theme: layout.annotation_theme,
        annotation_font_family: layout.annotation_font_family,
        annotation_text_options: layout.annotation_text_options,
        annotation_render_scale: layout.annotation_render_scale,
        annotation_text_engine: layout.annotation_text_engine,
        transform: CoordinateTransform::new(
            visible.x_min..visible.x_max,
            visible.y_min..visible.y_max,
            layout.plot_area_rect.left()..layout.plot_area_rect.right(),
            layout.plot_area_rect.top()..layout.plot_area_rect.bottom(),
        ),
    })
}

fn refresh_hit_result(
    hit: &HitResult,
    plot: &Plot,
    displayed_data: &DisplayedFrameData,
    geometry: &GeometrySnapshot,
    hidden_series: &std::collections::BTreeSet<usize>,
) -> Option<HitResult> {
    if let HitResult::SeriesPoint { series_index, .. } | HitResult::HeatmapCell { series_index, .. } =
        hit
        && hidden_series.contains(series_index)
    {
        return None;
    }
    match hit {
        HitResult::SeriesPoint {
            series_index,
            point_index,
            distance_px,
            ..
        } => {
            let (x, y) = displayed_data.xy(plot, *series_index)?;
            let (x_val, y_val) = (*x.get(*point_index)?, *y.get(*point_index)?);
            if !x_val.is_finite() || !y_val.is_finite() {
                return None;
            }
            let screen_position = geometry.data_to_screen(ViewportPoint::new(x_val, y_val));

            Some(HitResult::SeriesPoint {
                series_index: *series_index,
                point_index: *point_index,
                screen_position,
                data_position: ViewportPoint::new(x_val, y_val),
                distance_px: *distance_px,
            })
        }
        HitResult::HeatmapCell {
            series_index,
            row,
            col,
            ..
        } => {
            let series = plot.series_mgr.series.get(*series_index)?;
            let SeriesType::Heatmap { data } = &series.series_type else {
                return None;
            };
            if *row >= data.n_rows || *col >= data.n_cols {
                return None;
            }
            let value = data.values[*row][*col];
            if data.should_mask_value(value) {
                return None;
            }

            let ((x1, x2), (y1, y2)) = data.cell_data_bounds(*row, *col);
            let first = geometry.data_to_screen(ViewportPoint::new(x1, y2));
            let second = geometry.data_to_screen(ViewportPoint::new(x2, y1));
            Some(HitResult::HeatmapCell {
                series_index: *series_index,
                row: *row,
                col: *col,
                value,
                screen_rect: ViewportRect {
                    min: ViewportPoint::new(first.x.min(second.x), first.y.min(second.y)),
                    max: ViewportPoint::new(first.x.max(second.x), first.y.max(second.y)),
                },
            })
        }
        HitResult::None => None,
    }
}

fn compute_plot_layout(
    plot: &Plot,
    size_px: (u32, u32),
    scale_factor: f32,
    time_seconds: f64,
    visible: DataBounds,
) -> Result<ComputedSessionLayout> {
    let frame = plot.resolve_frame(time_seconds)?;
    compute_plot_layout_from_frame(plot, size_px, scale_factor, time_seconds, visible, &frame)
}

fn compute_plot_layout_from_frame(
    plot: &Plot,
    size_px: (u32, u32),
    scale_factor: f32,
    _time_seconds: f64,
    visible: DataBounds,
    frame: &ResolvedFrame<'_>,
) -> Result<ComputedSessionLayout> {
    let layout_plot = plot.prepared_frame_shell_with_style(size_px, scale_factor, &frame.style);
    layout_plot.validate_runtime_environment()?;
    let dpi = layout_plot.display.config.figure.dpi;

    let mut renderer = SkiaRenderer::with_font_family(
        size_px.0,
        size_px.1,
        layout_plot.display.theme.clone(),
        layout_plot.display.config.typography.family.clone(),
    )?;
    renderer.set_text_options(layout_plot.display.config.typography.text_options.clone());
    renderer.set_text_engine_mode(layout_plot.display.text_engine);
    renderer.set_tick_notation(layout_plot.layout.scientific_notation);
    renderer.set_render_scale(layout_plot.render_scale());

    let content =
        layout_plot.create_plot_content_from_resolved_text(visible.y_min, visible.y_max, frame);
    let (x_ticks, y_ticks) = layout_plot.configured_major_ticks(
        visible.x_min,
        visible.x_max,
        visible.y_min,
        visible.y_max,
    );
    let mut measured_dimensions = layout_plot.measure_layout_text_with_ticks(
        &renderer,
        &content,
        dpi,
        &crate::axes::format_tick_labels_with_notation(
            &x_ticks,
            &layout_plot.layout.x_scale,
            layout_plot.layout.scientific_notation,
        ),
        &crate::axes::format_tick_labels_with_notation(
            &y_ticks,
            &layout_plot.layout.y_scale,
            layout_plot.layout.scientific_notation,
        ),
    )?;
    measured_dimensions
        .get_or_insert_with(crate::core::layout::LayoutMeasurements::default)
        .data_aspect_bounds = Some((visible.x_min, visible.x_max, visible.y_min, visible.y_max));
    layout_plot.resolve_title_layout_measurements(
        &renderer,
        size_px,
        &content,
        dpi,
        &mut measured_dimensions,
    )?;
    let layout = layout_plot.compute_layout_from_measurements(
        size_px,
        &content,
        dpi,
        measured_dimensions.as_ref(),
    );

    let plot_area_rect = Plot::plot_area_from_layout(&layout)?;

    // The frame is painted over the data. Keep its actual tick length and
    // spine width clear during both pan previews and streaming appends.
    let (axis_width, major_tick, minor_tick, _, _) = layout_plot.axis_tick_metrics_px();
    let tick_length = major_tick.max(minor_tick);
    let tick_inward = match layout_plot.layout.tick_config.direction {
        crate::core::plot::config::TickDirection::Inside => tick_length,
        crate::core::plot::config::TickDirection::InOut => tick_length / 2.0,
        crate::core::plot::config::TickDirection::Outside => 0.0,
    };
    let axis_inset_px = tick_inward + axis_width + 1.0;

    Ok(ComputedSessionLayout {
        plot_area_rect,
        axis_inset_px,
        annotation_theme: layout_plot.display.theme.clone(),
        annotation_font_family: layout_plot.display.config.typography.family.clone(),
        annotation_text_options: layout_plot.display.config.typography.text_options.clone(),
        annotation_render_scale: layout_plot.render_scale(),
        annotation_text_engine: layout_plot.display.text_engine,
    })
}

mod helpers;
#[cfg(test)]
mod overlay_tests;
#[cfg(test)]
mod tests;
use self::helpers::*;

#[cfg(test)]
use crate::render::skia::map_data_to_pixels;

#[cfg(test)]
fn screen_to_data(
    bounds: DataBounds,
    plot_area: tiny_skia::Rect,
    position_px: ViewportPoint,
) -> ViewportPoint {
    let position_px = ViewportPoint::new(
        position_px
            .x
            .clamp(plot_area.left() as f64, plot_area.right() as f64),
        position_px
            .y
            .clamp(plot_area.top() as f64, plot_area.bottom() as f64),
    );
    let transform = CoordinateTransform::new(
        bounds.x_min..bounds.x_max,
        bounds.y_min..bounds.y_max,
        plot_area.left()..plot_area.right(),
        plot_area.top()..plot_area.bottom(),
    );
    let (x, y) = transform.screen_to_data(position_px.x as f32, position_px.y as f32);
    ViewportPoint::new(x, y)
}
