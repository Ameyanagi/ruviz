import {
  initSync,
  JsPlot,
  WebCanvasSession,
  register_default_browser_fonts_js,
} from "../generated/raw/ruviz_web_raw.js";
import { applySnapshotMetadata } from "./plot-runtime.js";
import type { PlotSnapshot, YSourceSnapshot } from "./shared.js";

let rawModuleSource: BufferSource | null = null;
let rawModuleInitialized = false;
let rawModuleInitPromise: Promise<void> | null = null;
const DEFAULT_SECONDARY_DRAG_THRESHOLD_PX = 4;

export function configureNotebookRawModuleSource(source: BufferSource): void {
  if (rawModuleInitialized || rawModuleInitPromise !== null) {
    throw new Error("notebook raw module source must be configured before initialization");
  }

  rawModuleSource = source;
}

function registerDefaultBrowserFonts(): void {
  try {
    register_default_browser_fonts_js();
  } catch {
    // A build without the embedded-font feature has no default face until a
    // font is registered — which needs the module first. The render entry
    // points re-check and report the actionable error, so initialization
    // must not fail here.
  }
}

async function ensureRawModuleInitializedAsync(): Promise<void> {
  if (rawModuleInitialized) {
    return;
  }

  if (!rawModuleInitPromise) {
    if (!rawModuleSource) {
      throw new Error("notebook raw module source must be configured before initialization");
    }

    const source = rawModuleSource;
    rawModuleInitPromise = (async () => {
      try {
        // The offline bundle has no URL to fetch. Compile off the main thread
        // and give wasm-bindgen the module directly, bypassing its URL loader.
        const module = await WebAssembly.compile(source);
        if (rawModuleInitialized) return;
        initSync({ module });
        registerDefaultBrowserFonts();
        rawModuleInitialized = true;
      } catch (error) {
        rawModuleInitPromise = null;
        throw error;
      }
    })();
  }

  await rawModuleInitPromise;
}

function ensureRawModuleInitializedSync(): void {
  if (rawModuleInitialized) {
    return;
  }

  if (!rawModuleSource) {
    throw new Error("notebook raw module source must be configured before initialization");
  }

  initSync({ module: rawModuleSource });
  registerDefaultBrowserFonts();
  rawModuleInitialized = true;
}

function sourceValues(
  source: YSourceSnapshot | { kind: "static" | "observable"; values: number[] },
) {
  if (source.kind === "sine-signal") {
    return sineSignalValues(source);
  }

  return Float64Array.from(source.values);
}

function sineSignalValues(source: Extract<YSourceSnapshot, { kind: "sine-signal" }>): Float64Array {
  const { amplitude, cycles, domainEnd, domainStart, phaseOffset, points, verticalOffset } =
    source.options;
  const span = domainEnd - domainStart;
  const denominator = points <= 1 ? 1 : points - 1;

  return Float64Array.from(
    Array.from({ length: points }, (_, index) => {
      const progress = index / denominator;
      const x = domainStart + span * progress;
      return verticalOffset + amplitude * Math.sin(cycles * x + phaseOffset);
    }),
  );
}

function applySnapshot(rawPlot: JsPlot, snapshot: PlotSnapshot): void {
  applySnapshotMetadata(rawPlot, snapshot);

  for (const series of snapshot.series) {
    switch (series.kind) {
      case "line":
        rawPlot.line(sourceValues(series.x), sourceValues(series.y), series.style);
        break;
      case "scatter":
        rawPlot.scatter(sourceValues(series.x), sourceValues(series.y), series.style);
        break;
      case "bar":
        rawPlot.bar(series.categories, sourceValues(series.values), series.style);
        break;
      case "histogram":
        rawPlot.histogram(sourceValues(series.data), series.style);
        break;
      case "boxplot":
        rawPlot.boxplot(sourceValues(series.data), series.style);
        break;
      case "heatmap":
        rawPlot.heatmap(Float64Array.from(series.values), series.rows, series.cols);
        break;
      case "error-bars":
        rawPlot.error_bars(
          sourceValues(series.x),
          sourceValues(series.y),
          sourceValues(series.yErrors),
          series.style,
        );
        break;
      case "error-bars-xy":
        rawPlot.error_bars_xy(
          sourceValues(series.x),
          sourceValues(series.y),
          sourceValues(series.xErrors),
          sourceValues(series.yErrors),
          series.style,
        );
        break;
      case "kde":
        rawPlot.kde(Float64Array.from(series.data), series.style);
        break;
      case "ecdf":
        rawPlot.ecdf(Float64Array.from(series.data), series.style);
        break;
      case "contour":
        rawPlot.contour(
          Float64Array.from(series.x),
          Float64Array.from(series.y),
          Float64Array.from(series.z),
          series.style,
        );
        break;
      case "pie":
        if (series.labels && series.labels.length > 0) {
          rawPlot.pie_with_labels(Float64Array.from(series.values), series.labels);
        } else {
          rawPlot.pie(Float64Array.from(series.values));
        }
        break;
      case "radar": {
        const flattened: number[] = [];
        const names: string[] = [];
        for (const item of series.series) {
          flattened.push(...item.values);
          names.push(item.name ?? "");
        }
        rawPlot.radar(series.labels, names, Float64Array.from(flattened));
        break;
      }
      case "violin":
        rawPlot.violin(Float64Array.from(series.data), series.style);
        break;
      case "polar-line":
        rawPlot.polar_line(
          Float64Array.from(series.r),
          Float64Array.from(series.theta),
          series.style,
        );
        break;
    }
  }
}

class NotebookFrameScheduler {
  #callback: () => void;
  #frame: number | null = null;
  #timeout = false;
  #disposed = false;

  constructor(callback: () => void) {
    this.#callback = callback;
  }

  request(): void {
    if (this.#disposed || this.#frame !== null) {
      return;
    }

    if (typeof globalThis.requestAnimationFrame === "function") {
      this.#timeout = false;
      this.#frame = globalThis.requestAnimationFrame(() => this.#run());
      return;
    }

    this.#timeout = true;
    this.#frame = globalThis.setTimeout(() => this.#run(), 16);
  }

  cancel(): void {
    if (this.#frame === null) {
      return;
    }

    if (this.#timeout) {
      globalThis.clearTimeout(this.#frame);
    } else {
      globalThis.cancelAnimationFrame(this.#frame);
    }
    this.#frame = null;
  }

  dispose(): void {
    this.#disposed = true;
    this.cancel();
  }

  #run(): void {
    this.#frame = null;
    if (!this.#disposed) {
      this.#callback();
    }
  }
}

function getCanvasMetrics(canvas: HTMLCanvasElement): {
  width: number;
  height: number;
  scaleFactor: number;
  rect: DOMRect;
} {
  const rect = canvas.getBoundingClientRect();
  const scaleFactor = window.devicePixelRatio || 1;
  const width = Math.max(1, Math.round(rect.width * scaleFactor));
  const height = Math.max(1, Math.round(rect.height * scaleFactor));

  return { width, height, scaleFactor, rect };
}

function pointerPosition(
  canvas: HTMLCanvasElement,
  event: MouseEvent | PointerEvent | WheelEvent,
): { x: number; y: number } {
  const rect = canvas.getBoundingClientRect();
  const scaleX = rect.width === 0 ? 1 : canvas.width / rect.width;
  const scaleY = rect.height === 0 ? 1 : canvas.height / rect.height;

  return {
    x: (event.clientX - rect.left) * scaleX,
    y: (event.clientY - rect.top) * scaleY,
  };
}

function installCanvasResize(
  canvas: HTMLCanvasElement,
  onResize: (width: number, height: number, scaleFactor: number) => void,
): () => void {
  let lastWidth = 0;
  let lastHeight = 0;
  let lastScaleFactor = 0;

  const sync = () => {
    const { width, height, scaleFactor } = getCanvasMetrics(canvas);

    if (
      width === lastWidth &&
      height === lastHeight &&
      Math.abs(scaleFactor - lastScaleFactor) < 1e-6
    ) {
      return;
    }

    lastWidth = width;
    lastHeight = height;
    lastScaleFactor = scaleFactor;
    onResize(width, height, scaleFactor);
  };

  sync();

  const observer = new ResizeObserver(sync);
  observer.observe(canvas);
  window.addEventListener("resize", sync);

  return () => {
    observer.disconnect();
    window.removeEventListener("resize", sync);
  };
}

interface InputHandlers {
  pointerDown: (x: number, y: number, button: number) => void;
  pointerMove: (x: number, y: number) => void;
  pointerUp: (x: number, y: number, button: number) => void;
  pointerLeave: () => void;
  wheel: (deltaY: number, x: number, y: number) => void;
  secondaryClick?: (clientX: number, clientY: number) => void;
}

interface CanvasEventOptions {
  secondaryDragThresholdPx?: number;
}

function safeSetPointerCapture(canvas: HTMLCanvasElement, pointerId: number): void {
  try {
    canvas.setPointerCapture(pointerId);
  } catch {
    // Synthetic tests can dispatch pointer events without an active browser pointer.
  }
}

function safeHasPointerCapture(canvas: HTMLCanvasElement, pointerId: number): boolean {
  try {
    return typeof canvas.hasPointerCapture === "function" && canvas.hasPointerCapture(pointerId);
  } catch {
    return false;
  }
}

function safeReleasePointerCapture(canvas: HTMLCanvasElement, pointerId: number): void {
  if (!safeHasPointerCapture(canvas, pointerId)) {
    return;
  }
  try {
    canvas.releasePointerCapture(pointerId);
  } catch {
    // Ignore capture release errors on detached canvases or synthetic pointers.
  }
}

function attachCanvasEvents(
  canvas: HTMLCanvasElement,
  handlers: InputHandlers,
  options: CanvasEventOptions = {},
): () => void {
  const secondaryDragThresholdPx =
    options.secondaryDragThresholdPx ?? DEFAULT_SECONDARY_DRAG_THRESHOLD_PX;
  const secondaryDragThresholdSq = secondaryDragThresholdPx * secondaryDragThresholdPx;
  let activePrimaryPointerId: number | null = null;
  let secondaryDrag: {
    pointerId: number;
    anchorPoint: { x: number; y: number };
    anchorClientX: number;
    anchorClientY: number;
    dragging: boolean;
  } | null = null;

  const onContextMenu = (event: MouseEvent) => {
    event.preventDefault();
  };

  const onPointerDown = (event: PointerEvent) => {
    const point = pointerPosition(canvas, event);
    safeSetPointerCapture(canvas, event.pointerId);

    if (event.button === 2) {
      secondaryDrag = {
        pointerId: event.pointerId,
        anchorPoint: point,
        anchorClientX: event.clientX,
        anchorClientY: event.clientY,
        dragging: false,
      };
      return;
    }

    if (event.button === 0) {
      activePrimaryPointerId = event.pointerId;
    }
    handlers.pointerDown(point.x, point.y, event.button);
  };

  const onPointerMove = (event: PointerEvent) => {
    const point = pointerPosition(canvas, event);

    if (secondaryDrag && secondaryDrag.pointerId === event.pointerId) {
      if (!secondaryDrag.dragging) {
        const dx = event.clientX - secondaryDrag.anchorClientX;
        const dy = event.clientY - secondaryDrag.anchorClientY;
        if (dx * dx + dy * dy > secondaryDragThresholdSq) {
          secondaryDrag.dragging = true;
          handlers.pointerDown(secondaryDrag.anchorPoint.x, secondaryDrag.anchorPoint.y, 2);
        }
      }

      if (secondaryDrag.dragging) {
        handlers.pointerMove(point.x, point.y);
      }
      return;
    }

    handlers.pointerMove(point.x, point.y);
  };

  const onPointerUp = (event: PointerEvent) => {
    const point = pointerPosition(canvas, event);

    if (secondaryDrag && secondaryDrag.pointerId === event.pointerId && event.button === 2) {
      const wasDragging = secondaryDrag.dragging;
      secondaryDrag = null;
      safeReleasePointerCapture(canvas, event.pointerId);
      if (wasDragging) {
        handlers.pointerUp(point.x, point.y, event.button);
      } else {
        handlers.secondaryClick?.(event.clientX, event.clientY);
      }
      return;
    }

    if (activePrimaryPointerId === event.pointerId) {
      activePrimaryPointerId = null;
    }
    safeReleasePointerCapture(canvas, event.pointerId);
    handlers.pointerUp(point.x, point.y, event.button);
  };

  const cancelPointerGesture = (pointerId: number, clearUnmatchedHover: boolean) => {
    if (secondaryDrag && secondaryDrag.pointerId === pointerId) {
      const wasDragging = secondaryDrag.dragging;
      secondaryDrag = null;
      safeReleasePointerCapture(canvas, pointerId);
      if (wasDragging || clearUnmatchedHover) {
        handlers.pointerLeave();
      }
      return;
    }

    if (activePrimaryPointerId === pointerId) {
      activePrimaryPointerId = null;
      safeReleasePointerCapture(canvas, pointerId);
      handlers.pointerLeave();
      return;
    }

    safeReleasePointerCapture(canvas, pointerId);
    if (clearUnmatchedHover) {
      handlers.pointerLeave();
    }
  };

  const onPointerCancel = (event: PointerEvent) => {
    cancelPointerGesture(event.pointerId, true);
  };

  const onLostPointerCapture = (event: PointerEvent) => {
    cancelPointerGesture(event.pointerId, false);
  };

  const onPointerLeave = () => {
    if (
      (activePrimaryPointerId !== null && safeHasPointerCapture(canvas, activePrimaryPointerId)) ||
      (secondaryDrag !== null && safeHasPointerCapture(canvas, secondaryDrag.pointerId))
    ) {
      return;
    }

    activePrimaryPointerId = null;
    secondaryDrag = null;
    handlers.pointerLeave();
  };

  const onWheel = (event: WheelEvent) => {
    event.preventDefault();
    const point = pointerPosition(canvas, event);
    handlers.wheel(event.deltaY, point.x, point.y);
  };

  canvas.addEventListener("contextmenu", onContextMenu);
  canvas.addEventListener("pointerdown", onPointerDown);
  canvas.addEventListener("pointermove", onPointerMove);
  canvas.addEventListener("pointerup", onPointerUp);
  canvas.addEventListener("pointercancel", onPointerCancel);
  canvas.addEventListener("lostpointercapture", onLostPointerCapture);
  canvas.addEventListener("pointerleave", onPointerLeave);
  canvas.addEventListener("wheel", onWheel, { passive: false });

  return () => {
    canvas.removeEventListener("contextmenu", onContextMenu);
    canvas.removeEventListener("pointerdown", onPointerDown);
    canvas.removeEventListener("pointermove", onPointerMove);
    canvas.removeEventListener("pointerup", onPointerUp);
    canvas.removeEventListener("pointercancel", onPointerCancel);
    canvas.removeEventListener("lostpointercapture", onLostPointerCapture);
    canvas.removeEventListener("pointerleave", onPointerLeave);
    canvas.removeEventListener("wheel", onWheel);
  };
}

export interface NotebookSetPlotOptions {
  keepView?: boolean;
}

export class NotebookCanvasSession {
  readonly mode = "main-thread";
  #canvas: HTMLCanvasElement;
  #rawSession: WebCanvasSession;
  #cleanup: Array<() => void>;
  #scheduler: NotebookFrameScheduler;
  #pendingMove: { x: number; y: number } | null = null;
  #pendingWheel: { deltaY: number; x: number; y: number } | null = null;
  #lastWidth = 0;
  #lastHeight = 0;
  #lastScaleFactor = 0;
  #disposed = false;

  constructor(canvas: HTMLCanvasElement, options: NotebookCanvasSessionOptions = {}) {
    ensureRawModuleInitializedSync();
    this.#canvas = canvas;
    this.#rawSession = new WebCanvasSession(canvas);
    this.#cleanup = [];
    this.#scheduler = new NotebookFrameScheduler(() => {
      this.#flushPendingInput();
    });

    try {
      this.#cleanup.push(
        installCanvasResize(canvas, (width, height, scaleFactor) => {
          this.resize(width, height, scaleFactor);
        }),
      );
      this.#cleanup.push(
        attachCanvasEvents(
          canvas,
          {
            pointerDown: (x, y, button) => this.pointerDown(x, y, button),
            pointerMove: (x, y) => this.pointerMove(x, y),
            pointerUp: (x, y, button) => this.pointerUp(x, y, button),
            pointerLeave: () => this.pointerLeave(),
            wheel: (deltaY, x, y) => this.wheel(deltaY, x, y),
            secondaryClick: options.onSecondaryClick,
          },
          {
            secondaryDragThresholdPx: options.secondaryDragThresholdPx,
          },
        ),
      );
    } catch (error) {
      this.dispose();
      throw error;
    }
  }

  #clearPendingInput(): void {
    this.#pendingMove = null;
    this.#pendingWheel = null;
    this.#scheduler.cancel();
  }

  #flushPendingInput(): void {
    const move = this.#pendingMove;
    const wheel = this.#pendingWheel;
    this.#pendingMove = null;
    this.#pendingWheel = null;
    this.#scheduler.cancel();

    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    if (move) {
      this.#rawSession.pointer_move(move.x, move.y);
    }
    if (wheel && wheel.deltaY !== 0) {
      this.#rawSession.wheel(wheel.deltaY, wheel.x, wheel.y);
    }
  }

  hasPlot(): boolean {
    if (this.#disposed) {
      return false;
    }

    return this.#rawSession.has_plot();
  }

  async setPlot(snapshot: PlotSnapshot, options: NotebookSetPlotOptions = {}): Promise<void> {
    if (this.#disposed) {
      return;
    }

    const keepView = Boolean(options.keepView) && this.hasPlot();
    if (keepView) {
      this.#flushPendingInput();
    } else {
      this.#clearPendingInput();
    }

    const rawPlot = new JsPlot();
    try {
      applySnapshot(rawPlot, snapshot);
      if (keepView) this.#rawSession.set_plot_keep_view(rawPlot);
      else this.#rawSession.set_plot(rawPlot);
    } finally {
      rawPlot.free();
    }
  }

  resize(width?: number, height?: number, scaleFactor?: number): void {
    if (this.#disposed) {
      return;
    }

    const nextMetrics =
      typeof width === "number" && typeof height === "number" && typeof scaleFactor === "number"
        ? { width, height, scaleFactor }
        : getCanvasMetrics(this.#canvas);

    if (
      nextMetrics.width === this.#lastWidth &&
      nextMetrics.height === this.#lastHeight &&
      Math.abs(nextMetrics.scaleFactor - this.#lastScaleFactor) < 1e-6
    ) {
      return;
    }

    this.#flushPendingInput();
    this.#lastWidth = nextMetrics.width;
    this.#lastHeight = nextMetrics.height;
    this.#lastScaleFactor = nextMetrics.scaleFactor;
    this.#rawSession.resize(nextMetrics.width, nextMetrics.height, nextMetrics.scaleFactor);
  }

  render(): void {
    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    this.#flushPendingInput();
    this.#rawSession.render();
  }

  resetView(): void {
    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    this.#clearPendingInput();
    this.#rawSession.reset_view();
  }

  pointerDown(x: number, y: number, button: number): void {
    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    this.#flushPendingInput();
    this.#rawSession.pointer_down(x, y, button);
  }

  pointerMove(x: number, y: number): void {
    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    if (this.#pendingWheel) this.#flushPendingInput();
    this.#pendingMove = { x, y };
    this.#scheduler.request();
  }

  pointerUp(x: number, y: number, button: number): void {
    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    try {
      this.#flushPendingInput();
    } finally {
      this.#rawSession.pointer_up(x, y, button);
    }
  }

  pointerLeave(): void {
    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    this.#pendingMove = null;
    if (this.#pendingWheel === null) {
      this.#scheduler.cancel();
    }
    this.#rawSession.pointer_leave();
  }

  wheel(deltaY: number, x: number, y: number): void {
    if (this.#disposed || !this.hasPlot()) {
      return;
    }

    // Opposite deltas may not cancel at a zoom limit. The raw session
    // also clamps each wheel command to ten 120-unit steps.
    if (
      this.#pendingWheel &&
      (this.#pendingWheel.x !== x ||
        this.#pendingWheel.y !== y ||
        this.#pendingWheel.deltaY * deltaY < 0 ||
        Math.abs(this.#pendingWheel.deltaY + deltaY) > 1200)
    ) {
      this.#flushPendingInput();
    }
    this.#pendingWheel ??= { deltaY: 0, x, y };
    this.#pendingWheel.deltaY += deltaY;
    this.#scheduler.request();
  }

  async exportPng(): Promise<Uint8Array> {
    if (this.#disposed) {
      throw new Error("notebook session has been disposed");
    }
    if (!this.hasPlot()) {
      throw new Error("no plot is attached to this session");
    }

    this.#flushPendingInput();
    return this.#rawSession.export_png();
  }

  async exportSvg(): Promise<string> {
    if (this.#disposed) {
      throw new Error("notebook session has been disposed");
    }
    if (!this.hasPlot()) {
      throw new Error("no plot is attached to this session");
    }

    this.#flushPendingInput();
    return this.#rawSession.export_svg();
  }

  dispose(): void {
    if (this.#disposed) {
      return;
    }

    this.#disposed = true;
    this.#clearPendingInput();
    this.#scheduler.dispose();

    for (const dispose of this.#cleanup.splice(0)) {
      dispose();
    }

    try {
      this.#rawSession.destroy();
    } finally {
      if (typeof this.#rawSession.free === "function") {
        this.#rawSession.free();
      }
    }
  }
}

export interface NotebookCanvasSessionOptions {
  onSecondaryClick?: (clientX: number, clientY: number) => void;
  secondaryDragThresholdPx?: number;
}

export async function createNotebookCanvasSession(
  canvas: HTMLCanvasElement,
  options: NotebookCanvasSessionOptions = {},
): Promise<NotebookCanvasSession> {
  await ensureRawModuleInitializedAsync();
  return new NotebookCanvasSession(canvas, options);
}
