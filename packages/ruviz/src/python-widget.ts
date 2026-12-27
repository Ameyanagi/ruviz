import { configureNotebookRawModuleSource, createNotebookCanvasSession } from "./notebook.js";
import type { PlotSeriesSnapshot, PlotSnapshot } from "./shared.js";
import wasmBytes from "virtual:ruviz-wasm";

interface WidgetModel {
  get(name: string): unknown;
  on(name: string, callback: () => void): void;
  off(name: string, callback: () => void): void;
}

interface RenderContext {
  model: WidgetModel;
  el: HTMLElement;
}

let rawModuleConfigured = false;
let menuIdCounter = 0;

const WIDGET_SURFACE_CLEANUP_KEY = "__ruvizWidgetScopedSurfaceCleanup";
const WIDGET_SURFACE_REFCOUNT_KEY = "__ruvizWidgetScopedSurfaceRefs";
const WIDGET_SURFACE_STYLE_ID = "ruviz-widget-surface-style";
const DOCUMENT_SURFACE_CLEANUP_KEY = "__ruvizWidgetDocumentSurfaceCleanup";
const DOCUMENT_SURFACE_REFCOUNT_KEY = "__ruvizWidgetDocumentSurfaceRefs";
const DOCUMENT_SURFACE_STYLE_ID = "ruviz-widget-document-surface-style";

const REFERENCE_DPI = 100;
const MIN_FIGURE_INCHES = 1;
const DEFAULT_FALLBACK_WIDGET_WIDTH_PX = 640;
const DEFAULT_FALLBACK_WIDGET_HEIGHT_PX = 480;
const CONTEXT_MENU_EDGE_MARGIN_PX = 8;
const CONTEXT_MENU_MIN_WIDTH_PX = 150;
const MIN_WIDGET_HEIGHT_PX = 160;
const MIN_WIDGET_WIDTH_PX = 220;
const RESIZE_HANDLE_SIZE_PX = 16;
const KEYBOARD_RESIZE_STEP_PX = 24;
const DEFAULT_CANVAS_LABEL = "Interactive ruviz plot";

const CONTEXT_MENU_BACKGROUND =
  "var(--vscode-menu-background, var(--jp-layout-color1, rgba(248, 250, 252, 0.98)))";
const CONTEXT_MENU_FOREGROUND = "var(--vscode-menu-foreground, var(--jp-ui-font-color1, #111827))";
const CONTEXT_MENU_BORDER =
  "var(--vscode-widget-border, var(--jp-border-color2, rgba(15, 23, 42, 0.32)))";
const CONTEXT_MENU_HOVER_BACKGROUND =
  "var(--vscode-list-hoverBackground, var(--jp-layout-color2, rgba(15, 23, 42, 0.08)))";
const CONTEXT_MENU_FOCUS_RING = "var(--vscode-focusBorder, rgba(37, 99, 235, 0.85))";
const CONTEXT_MENU_SHADOW = "0 18px 40px rgba(15, 23, 42, 0.28), 0 6px 14px rgba(15, 23, 42, 0.18)";
const RESIZE_HANDLE_BACKGROUND =
  "var(--vscode-button-secondaryBackground, var(--jp-layout-color2, rgba(15, 23, 42, 0.18)))";
const RESIZE_HANDLE_BACKGROUND_ACTIVE =
  "var(--vscode-button-background, var(--jp-brand-color1, rgba(37, 99, 235, 0.92)))";
const RESIZE_HANDLE_BORDER =
  "var(--vscode-widget-border, var(--jp-border-color2, rgba(15, 23, 42, 0.32)))";

function cloneBytes(bytes: Uint8Array<ArrayBufferLike>): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(bytes);
}

function ensureRawModuleConfigured(): void {
  if (rawModuleConfigured) {
    return;
  }

  configureNotebookRawModuleSource(wasmBytes);
  rawModuleConfigured = true;
}

function triggerDownload(
  doc: Document,
  content: BlobPart | Uint8Array<ArrayBufferLike>,
  fileName: string,
  type: string,
): void {
  const payload = content instanceof Uint8Array ? cloneBytes(content) : content;
  const blob = new Blob([payload], { type });
  const href = URL.createObjectURL(blob);
  const link = doc.createElement("a");
  link.href = href;
  link.download = fileName;
  doc.body.appendChild(link);
  link.click();
  doc.body.removeChild(link);
  setTimeout(() => URL.revokeObjectURL(href), 0);
}

function getSnapshot(model: WidgetModel): PlotSnapshot | undefined {
  return model.get("snapshot") as PlotSnapshot | undefined;
}

function isPositiveFinitePair(value: unknown): value is [number, number] {
  return (
    Array.isArray(value) &&
    value.length === 2 &&
    Number.isFinite(value[0]) &&
    Number.isFinite(value[1]) &&
    value[0] > 0 &&
    value[1] > 0
  );
}

function applyMaxResolutionCap(
  width: number,
  height: number,
  maxResolution: unknown,
): { width: number; height: number } {
  if (!isPositiveFinitePair(maxResolution)) {
    return { width, height };
  }

  const [maxWidth, maxHeight] = maxResolution;
  if (width <= maxWidth && height <= maxHeight) {
    return { width, height };
  }

  const aspect = width / height;
  const byWidthHeight = Math.max(1, Math.round(maxWidth / aspect));
  if (byWidthHeight <= maxHeight) {
    return {
      width: Math.max(1, Math.round(maxWidth)),
      height: byWidthHeight,
    };
  }

  return {
    width: Math.max(1, Math.round(maxHeight * aspect)),
    height: Math.max(1, Math.round(maxHeight)),
  };
}

function resolveWidgetDisplaySize(snapshot: PlotSnapshot | undefined): {
  width: number;
  height: number;
} {
  // Match `applySnapshotMetadata` precedence: physical `sizeIn` (inches) wins
  // over `sizePx`, and `maxResolution` caps oversized dimensions while keeping
  // the figure's aspect ratio.
  let width = DEFAULT_FALLBACK_WIDGET_WIDTH_PX;
  let height = DEFAULT_FALLBACK_WIDGET_HEIGHT_PX;

  if (isPositiveFinitePair(snapshot?.sizeIn)) {
    width = Math.max(
      1,
      Math.round(Math.max(MIN_FIGURE_INCHES, snapshot.sizeIn[0]) * REFERENCE_DPI),
    );
    height = Math.max(
      1,
      Math.round(Math.max(MIN_FIGURE_INCHES, snapshot.sizeIn[1]) * REFERENCE_DPI),
    );
  } else if (isPositiveFinitePair(snapshot?.sizePx)) {
    width = Math.max(1, Math.round(snapshot.sizePx[0]));
    height = Math.max(1, Math.round(snapshot.sizePx[1]));
  }

  return applyMaxResolutionCap(width, height, snapshot?.maxResolution);
}

function canonicalSerialize(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => canonicalSerialize(item)).join(",")}]`;
  }

  const entries = Object.entries(value as Record<string, unknown>)
    .filter(([, entryValue]) => entryValue !== undefined)
    .sort(([left], [right]) => left.localeCompare(right));
  return `{${entries
    .map(([key, entryValue]) => `${JSON.stringify(key)}:${canonicalSerialize(entryValue)}`)
    .join(",")}}`;
}

function describeSourceStructure(source: unknown): unknown {
  if (!source || typeof source !== "object") {
    return null;
  }

  const candidate = source as Record<string, unknown>;
  if (candidate.kind === "sine-signal") {
    const options =
      candidate.options && typeof candidate.options === "object"
        ? (candidate.options as Record<string, unknown>)
        : {};
    return {
      kind: "sine-signal",
      points: options.points,
      domainStart: options.domainStart,
      domainEnd: options.domainEnd,
    };
  }

  return { kind: candidate.kind ?? "unknown" };
}

function describeSeriesStructure(series: PlotSeriesSnapshot): unknown {
  switch (series.kind) {
    case "line":
    case "scatter":
      return {
        kind: series.kind,
        style: series.style,
        x: describeSourceStructure(series.x),
        y: describeSourceStructure(series.y),
      };
    case "bar":
      return {
        kind: series.kind,
        style: series.style,
        categories: series.categories,
        values: describeSourceStructure(series.values),
      };
    case "histogram":
    case "boxplot":
      return {
        kind: series.kind,
        style: series.style,
        data: describeSourceStructure(series.data),
      };
    case "heatmap":
      return {
        kind: series.kind,
        rows: series.rows,
        cols: series.cols,
      };
    case "error-bars":
      return {
        kind: series.kind,
        style: series.style,
        x: describeSourceStructure(series.x),
        y: describeSourceStructure(series.y),
        yErrors: describeSourceStructure(series.yErrors),
      };
    case "error-bars-xy":
      return {
        kind: series.kind,
        style: series.style,
        x: describeSourceStructure(series.x),
        y: describeSourceStructure(series.y),
        xErrors: describeSourceStructure(series.xErrors),
        yErrors: describeSourceStructure(series.yErrors),
      };
    case "kde":
    case "ecdf":
    case "violin":
    case "contour":
    case "polar-line":
      return {
        kind: series.kind,
        style: series.style,
      };
    case "pie":
      return {
        kind: series.kind,
        labels: series.labels,
      };
    case "radar":
      return {
        kind: series.kind,
        labels: series.labels,
        seriesNames: series.series.map((item) => item.name ?? ""),
      };
    default:
      return series;
  }
}

function snapshotStructureKey(snapshot: PlotSnapshot): string {
  const metadata: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(snapshot as unknown as Record<string, unknown>)) {
    if (key === "series") {
      continue;
    }
    metadata[key] = value;
  }
  const series = Array.isArray(snapshot.series)
    ? snapshot.series.map((entry) => describeSeriesStructure(entry))
    : [];
  return canonicalSerialize({ metadata, series });
}

function resolveCanvasLabel(snapshot: PlotSnapshot | undefined): string {
  const title = typeof snapshot?.title === "string" ? snapshot.title.trim() : "";
  return title.length > 0 ? title : DEFAULT_CANVAS_LABEL;
}

type StylePatch = ReadonlyArray<
  readonly [property: string, value: string, priority?: "important" | ""]
>;

function patchInlineStyles(target: HTMLElement, patches: StylePatch): () => void {
  const previous = patches.map(
    ([property]) =>
      [
        property,
        target.style.getPropertyValue(property),
        target.style.getPropertyPriority(property),
      ] as const,
  );
  for (const [property, value, priority = ""] of patches) {
    target.style.setProperty(property, value, priority);
  }
  return () => {
    for (const [property, value, priority] of previous) {
      if (value) {
        target.style.setProperty(property, value, priority);
        continue;
      }
      target.style.removeProperty(property);
    }
  };
}

function countContentChildren(element: HTMLElement): number {
  let count = 0;
  for (const child of element.children) {
    const tag = child.tagName;
    if (
      tag !== "STYLE" &&
      tag !== "SCRIPT" &&
      tag !== "LINK" &&
      tag !== "META" &&
      tag !== "NOSCRIPT" &&
      tag !== "TEMPLATE"
    ) {
      count += 1;
    }
  }
  return count;
}

function isIsolatedWidgetDocument(el: HTMLElement): boolean {
  const doc = el.ownerDocument;
  const win = doc.defaultView;
  if (!win || !doc.body || !doc.body.contains(el)) {
    return false;
  }

  let isFramed = false;
  try {
    isFramed = win.self !== win.top;
  } catch {
    isFramed = true;
  }
  if (!isFramed) {
    return false;
  }

  let current: HTMLElement | null = el.parentElement;
  while (current) {
    if (countContentChildren(current) > 1) {
      return false;
    }
    if (current === doc.body) {
      return true;
    }
    current = current.parentElement;
  }
  return false;
}

function acquireRefCountedStyle(
  doc: Document,
  styleId: string,
  refCountKey: string,
  cleanupKey: string,
  cssText: string,
): () => void {
  const trackedDocument = doc as Document & Record<string, unknown>;
  const activeRefs = (trackedDocument[refCountKey] as number | undefined) ?? 0;

  if (activeRefs === 0) {
    const existing = doc.getElementById(styleId);
    const styleElement =
      existing instanceof HTMLStyleElement ? existing : doc.createElement("style");
    styleElement.id = styleId;
    styleElement.textContent = cssText;
    if (!styleElement.parentNode) {
      (doc.head ?? doc.documentElement).appendChild(styleElement);
    }
    trackedDocument[cleanupKey] = () => {
      styleElement.remove();
    };
  }

  trackedDocument[refCountKey] = activeRefs + 1;

  return () => {
    const nextRefs = ((trackedDocument[refCountKey] as number | undefined) ?? 1) - 1;
    if (nextRefs > 0) {
      trackedDocument[refCountKey] = nextRefs;
      return;
    }

    trackedDocument[refCountKey] = 0;
    const cleanup = trackedDocument[cleanupKey] as (() => void) | undefined;
    cleanup?.();
    delete trackedDocument[cleanupKey];
  };
}

function acquireWidgetSurfaceStyles(el: HTMLElement): Array<() => void> {
  const doc = el.ownerDocument;
  const cleanups: Array<() => void> = [
    acquireRefCountedStyle(
      doc,
      WIDGET_SURFACE_STYLE_ID,
      WIDGET_SURFACE_REFCOUNT_KEY,
      WIDGET_SURFACE_CLEANUP_KEY,
      `
      [data-ruviz-widget-shell="true"],
      [data-ruviz-widget-host="true"],
      [data-ruviz-widget-root="true"],
      [data-ruviz-widget-viewport="true"] {
        background: transparent !important;
        background-color: transparent !important;
      }
      `,
    ),
  ];

  if (isIsolatedWidgetDocument(el)) {
    cleanups.push(
      acquireRefCountedStyle(
        doc,
        DOCUMENT_SURFACE_STYLE_ID,
        DOCUMENT_SURFACE_REFCOUNT_KEY,
        DOCUMENT_SURFACE_CLEANUP_KEY,
        `
        html,
        body {
          background: transparent !important;
          background-color: transparent !important;
        }
        `,
      ),
    );
  }

  return cleanups;
}

function patchNotebookWidgetSurface(el: HTMLElement): Array<() => void> {
  const doc = el.ownerDocument;
  const cleanups: Array<() => void> = [];
  const previousHostAttr = el.getAttribute("data-ruviz-widget-host");
  el.dataset.ruvizWidgetHost = "true";
  cleanups.push(() => {
    if (previousHostAttr === null) {
      el.removeAttribute("data-ruviz-widget-host");
    } else {
      el.setAttribute("data-ruviz-widget-host", previousHostAttr);
    }
  });
  cleanups.push(
    patchInlineStyles(el, [
      ["display", "inline-block"],
      ["width", "fit-content"],
      ["max-width", "100%"],
      ["min-width", "0"],
      ["box-sizing", "border-box"],
      ["background", "transparent"],
      ["background-color", "transparent"],
      ["vertical-align", "top"],
      ["align-self", "flex-start"],
      ["justify-self", "start"],
      ["flex", "0 0 auto"],
    ]),
  );

  let ancestor: HTMLElement | null = el.parentElement;
  for (
    let depth = 0;
    depth < 3 &&
    ancestor instanceof HTMLElement &&
    ancestor !== doc.body &&
    ancestor !== doc.documentElement &&
    countContentChildren(ancestor) === 1;
    depth += 1, ancestor = ancestor.parentElement
  ) {
    const shellElement = ancestor;
    const previousShellAttr = shellElement.getAttribute("data-ruviz-widget-shell");
    shellElement.dataset.ruvizWidgetShell = "true";
    cleanups.push(() => {
      if (previousShellAttr === null) {
        shellElement.removeAttribute("data-ruviz-widget-shell");
      } else {
        shellElement.setAttribute("data-ruviz-widget-shell", previousShellAttr);
      }
    });
    cleanups.push(
      patchInlineStyles(shellElement, [
        ["width", "fit-content"],
        ["max-width", "100%"],
        ["min-width", "0"],
        ["box-sizing", "border-box"],
        ["background", "transparent"],
        ["background-color", "transparent"],
        ["align-self", "flex-start"],
        ["justify-self", "start"],
        ["flex", "0 0 auto"],
      ]),
    );
  }

  return cleanups;
}

function applyWidgetLayout(
  wrapper: HTMLDivElement,
  viewport: HTMLDivElement,
  canvas: HTMLCanvasElement,
  snapshot: PlotSnapshot | undefined,
  sizeOverridePx: { width: number; height: number } | null = null,
): { width: number; height: number; naturalWidth: number; naturalHeight: number } {
  const { width: naturalWidth, height: naturalHeight } = resolveWidgetDisplaySize(snapshot);
  const width =
    sizeOverridePx && Number.isFinite(sizeOverridePx.width)
      ? Math.max(MIN_WIDGET_WIDTH_PX, Math.round(sizeOverridePx.width))
      : naturalWidth;
  const height =
    sizeOverridePx && Number.isFinite(sizeOverridePx.height)
      ? Math.max(MIN_WIDGET_HEIGHT_PX, Math.round(sizeOverridePx.height))
      : (width * naturalHeight) / naturalWidth;

  wrapper.style.width = `${width}px`;
  wrapper.style.maxWidth = "100%";
  wrapper.style.boxSizing = "border-box";

  viewport.style.width = "100%";
  viewport.style.display = "block";
  viewport.style.boxSizing = "border-box";
  viewport.style.position = "relative";

  canvas.style.display = "block";
  canvas.style.boxSizing = "border-box";
  canvas.style.width = "100%";
  canvas.style.height = "100%";
  if (sizeOverridePx) {
    viewport.style.aspectRatio = "";
    viewport.style.height = `${height}px`;
  } else {
    viewport.style.aspectRatio = `${naturalWidth} / ${naturalHeight}`;
    viewport.style.height = "";
  }
  return { width, height, naturalWidth, naturalHeight };
}

function resolveLockedResize(
  startWidth: number,
  startHeight: number,
  aspectRatio: number,
  rawWidthDelta: number,
  rawHeightDelta: number,
): { width: number; height: number } {
  if (Math.abs(rawWidthDelta) >= Math.abs(rawHeightDelta * aspectRatio)) {
    const minWidth = Math.max(MIN_WIDGET_WIDTH_PX, MIN_WIDGET_HEIGHT_PX * aspectRatio);
    const width = Math.max(minWidth, startWidth + rawWidthDelta);
    return {
      width,
      height: width / aspectRatio,
    };
  }

  const minHeight = Math.max(MIN_WIDGET_HEIGHT_PX, MIN_WIDGET_WIDTH_PX / aspectRatio);
  const height = Math.max(minHeight, startHeight + rawHeightDelta);
  return {
    width: height * aspectRatio,
    height,
  };
}

function render({ model, el }: RenderContext): () => void {
  ensureRawModuleConfigured();

  const doc = el.ownerDocument;
  const styleCleanups = [...acquireWidgetSurfaceStyles(el), ...patchNotebookWidgetSurface(el)];

  const wrapper = doc.createElement("div");
  wrapper.dataset.ruvizWidgetRoot = "true";
  wrapper.style.display = "block";
  wrapper.style.position = "relative";
  wrapper.style.background = "transparent";

  const viewport = doc.createElement("div");
  viewport.dataset.ruvizWidgetViewport = "true";
  viewport.style.background = "transparent";

  const canvas = doc.createElement("canvas");
  canvas.setAttribute("role", "img");
  canvas.style.border = "1px solid rgba(0, 0, 0, 0.12)";
  // Reserve layout while WASM compiles, but expose the canvas to pointer
  // input only once the first frame and its gesture handlers are ready.
  const status = doc.createElement("div");
  status.setAttribute("role", "status");
  status.textContent = "Loading plot…";
  status.style.cssText =
    "position:absolute;inset:0;display:grid;place-items:center;pointer-events:none";
  canvas.style.visibility = "hidden";
  viewport.append(canvas, status);

  let displaySizeOverridePx: { width: number; height: number } | null = null;
  const initialSnapshot = getSnapshot(model);
  canvas.setAttribute("aria-label", resolveCanvasLabel(initialSnapshot));
  applyWidgetLayout(wrapper, viewport, canvas, initialSnapshot, displaySizeOverridePx);

  const menuId = `ruviz-widget-menu-${(menuIdCounter += 1)}`;
  const actionsButton = doc.createElement("button");
  actionsButton.type = "button";
  actionsButton.disabled = true;
  actionsButton.dataset.ruvizWidgetActionsButton = "true";
  actionsButton.textContent = "Actions";
  actionsButton.setAttribute("aria-label", "Plot actions");
  actionsButton.setAttribute("aria-haspopup", "menu");
  actionsButton.setAttribute("aria-expanded", "false");
  actionsButton.setAttribute("aria-controls", menuId);
  actionsButton.style.position = "absolute";
  actionsButton.style.top = "0.5rem";
  actionsButton.style.right = "0.5rem";
  actionsButton.style.zIndex = "11";
  actionsButton.style.padding = "0.25rem 0.5rem";
  actionsButton.style.border = `1px solid ${CONTEXT_MENU_BORDER}`;
  actionsButton.style.borderRadius = "0.375rem";
  actionsButton.style.background = CONTEXT_MENU_BACKGROUND;
  actionsButton.style.color = CONTEXT_MENU_FOREGROUND;
  actionsButton.style.boxShadow = "0 2px 8px rgba(15, 23, 42, 0.14)";
  actionsButton.style.cursor = "pointer";
  actionsButton.style.font =
    "500 12px/1.2 system-ui, -apple-system, BlinkMacSystemFont, sans-serif";
  actionsButton.style.outline = "none";

  const applyActionsButtonFocusStyle = (focused: boolean): void => {
    actionsButton.style.boxShadow = focused
      ? `0 0 0 2px ${CONTEXT_MENU_FOCUS_RING}, 0 2px 8px rgba(15, 23, 42, 0.14)`
      : "0 2px 8px rgba(15, 23, 42, 0.14)";
  };
  actionsButton.addEventListener("focus", () => applyActionsButtonFocusStyle(true));
  actionsButton.addEventListener("blur", () => applyActionsButtonFocusStyle(false));
  actionsButton.addEventListener("pointerdown", (event) => {
    event.stopPropagation();
  });

  const resizeHandle = doc.createElement("button");
  resizeHandle.type = "button";
  resizeHandle.dataset.ruvizWidgetResizeHandle = "true";
  resizeHandle.setAttribute(
    "aria-label",
    "Resize plot. Use arrow keys to resize, Shift with arrows to keep aspect ratio, or 0 to reset size.",
  );
  resizeHandle.title =
    "Drag or use arrow keys to resize (Shift/Ctrl locks aspect ratio, 0 resets size)";
  resizeHandle.style.position = "absolute";
  resizeHandle.style.right = "0.5rem";
  resizeHandle.style.bottom = "0.5rem";
  resizeHandle.style.width = `${RESIZE_HANDLE_SIZE_PX}px`;
  resizeHandle.style.height = `${RESIZE_HANDLE_SIZE_PX}px`;
  resizeHandle.style.padding = "0";
  resizeHandle.style.border = `1px solid ${RESIZE_HANDLE_BORDER}`;
  resizeHandle.style.borderRadius = "0.35rem";
  resizeHandle.style.background = RESIZE_HANDLE_BACKGROUND;
  resizeHandle.style.boxShadow = "0 2px 8px rgba(15, 23, 42, 0.14)";
  resizeHandle.style.cursor = "nwse-resize";
  resizeHandle.style.zIndex = "11";
  resizeHandle.style.boxSizing = "border-box";
  resizeHandle.style.touchAction = "none";
  resizeHandle.style.userSelect = "none";
  resizeHandle.style.outline = "none";

  const applyResizeHandleFocusStyle = (focused: boolean): void => {
    resizeHandle.style.boxShadow = focused
      ? `0 0 0 2px ${CONTEXT_MENU_FOCUS_RING}, 0 2px 8px rgba(15, 23, 42, 0.14)`
      : "0 2px 8px rgba(15, 23, 42, 0.14)";
  };
  resizeHandle.addEventListener("focus", () => applyResizeHandleFocusStyle(true));
  resizeHandle.addEventListener("blur", () => applyResizeHandleFocusStyle(false));

  const menu = doc.createElement("div");
  menu.id = menuId;
  menu.setAttribute("role", "menu");
  menu.setAttribute("aria-label", "Plot actions");
  menu.dataset.ruvizWidgetMenu = "true";
  menu.hidden = true;
  menu.style.position = "absolute";
  menu.style.display = "none";
  menu.style.zIndex = "12";
  menu.style.minWidth = `${CONTEXT_MENU_MIN_WIDTH_PX}px`;
  menu.style.padding = "0.25rem";
  menu.style.border = `1px solid ${CONTEXT_MENU_BORDER}`;
  menu.style.borderRadius = "0.5rem";
  menu.style.background = CONTEXT_MENU_BACKGROUND;
  menu.style.color = CONTEXT_MENU_FOREGROUND;
  menu.style.boxShadow = CONTEXT_MENU_SHADOW;
  menu.style.backdropFilter = "blur(10px)";
  menu.style.boxSizing = "border-box";
  menu.style.gridAutoFlow = "row";
  menu.style.gap = "0.125rem";

  let disposed = false;
  let menuReturnFocusTarget: HTMLElement | null = null;
  const menuItems: HTMLButtonElement[] = [];

  const closeContextMenu = ({ restoreFocus = false }: { restoreFocus?: boolean } = {}): void => {
    menu.hidden = true;
    menu.style.display = "none";
    actionsButton.setAttribute("aria-expanded", "false");
    const target = menuReturnFocusTarget;
    menuReturnFocusTarget = null;
    if (restoreFocus && !disposed && target && target.isConnected) {
      target.focus();
    }
  };

  const buildMenuItem = (
    actionId: string,
    label: string,
    onActivate: () => Promise<void>,
  ): HTMLButtonElement => {
    const item = doc.createElement("button");
    item.type = "button";
    item.setAttribute("role", "menuitem");
    item.dataset.ruvizWidgetMenuItem = actionId;
    item.textContent = label;
    item.style.display = "block";
    item.style.width = "100%";
    item.style.padding = "0.5rem 0.75rem";
    item.style.border = "none";
    item.style.borderRadius = "0.375rem";
    item.style.background = "transparent";
    item.style.color = "inherit";
    item.style.textAlign = "left";
    item.style.cursor = "pointer";
    item.style.font = "500 13px/1.35 system-ui, -apple-system, BlinkMacSystemFont, sans-serif";
    item.style.outline = "none";

    const setDefaultItemStyle = (): void => {
      item.style.background = "transparent";
      item.style.boxShadow = "none";
    };

    const setHoveredItemStyle = (): void => {
      item.style.background = CONTEXT_MENU_HOVER_BACKGROUND;
    };

    const setFocusedItemStyle = (): void => {
      item.style.background = CONTEXT_MENU_HOVER_BACKGROUND;
      item.style.boxShadow = `inset 0 0 0 1px ${CONTEXT_MENU_FOCUS_RING}`;
    };

    setDefaultItemStyle();

    item.addEventListener("pointerenter", () => {
      setHoveredItemStyle();
    });

    item.addEventListener("pointerleave", () => {
      if (doc.activeElement === item) {
        setFocusedItemStyle();
        return;
      }
      setDefaultItemStyle();
    });

    item.addEventListener("focus", () => {
      setFocusedItemStyle();
    });

    item.addEventListener("blur", () => {
      setDefaultItemStyle();
    });

    item.addEventListener("click", () => {
      closeContextMenu({ restoreFocus: true });
      void onActivate();
    });

    menuItems.push(item);
    return item;
  };

  const positionContextMenu = (clientX: number, clientY: number): void => {
    const rect = wrapper.getBoundingClientRect();
    const menuWidth = menu.offsetWidth || CONTEXT_MENU_MIN_WIDTH_PX;
    const menuHeight = menu.offsetHeight || 0;
    const proposedLeft = clientX - rect.left;
    const proposedTop = clientY - rect.top;
    const maxLeft = Math.max(
      CONTEXT_MENU_EDGE_MARGIN_PX,
      rect.width - menuWidth - CONTEXT_MENU_EDGE_MARGIN_PX,
    );
    const maxTop = Math.max(
      CONTEXT_MENU_EDGE_MARGIN_PX,
      rect.height - menuHeight - CONTEXT_MENU_EDGE_MARGIN_PX,
    );

    menu.style.left = `${Math.min(Math.max(CONTEXT_MENU_EDGE_MARGIN_PX, proposedLeft), maxLeft)}px`;
    menu.style.top = `${Math.min(Math.max(CONTEXT_MENU_EDGE_MARGIN_PX, proposedTop), maxTop)}px`;
  };

  const openContextMenu = (
    clientX: number,
    clientY: number,
    {
      focusIndex = 0,
      returnFocusTo = actionsButton,
    }: { focusIndex?: number; returnFocusTo?: HTMLElement } = {},
  ): void => {
    if (disposed) {
      return;
    }

    menuReturnFocusTarget = returnFocusTo;
    menu.hidden = false;
    menu.style.display = "grid";
    actionsButton.setAttribute("aria-expanded", "true");
    positionContextMenu(clientX, clientY);

    if (menuItems.length > 0) {
      const clampedIndex = ((focusIndex % menuItems.length) + menuItems.length) % menuItems.length;
      menuItems[clampedIndex].focus();
    }
  };

  const openActionsMenuFromButton = (focusIndex = 0): void => {
    const buttonRect = actionsButton.getBoundingClientRect();
    const menuWidth = menu.offsetWidth || CONTEXT_MENU_MIN_WIDTH_PX;
    openContextMenu(buttonRect.right - menuWidth, buttonRect.bottom + 4, {
      focusIndex,
      returnFocusTo: actionsButton,
    });
  };

  let sessionPromise: ReturnType<typeof createNotebookCanvasSession>;

  const triggerPngDownload = async (): Promise<void> => {
    try {
      const session = await sessionPromise;
      if (disposed || !session.hasPlot()) {
        return;
      }
      const png = await session.exportPng();
      if (disposed) {
        return;
      }
      triggerDownload(doc, png, "ruviz.png", "image/png");
    } catch (error) {
      if (!disposed) {
        console.error("Failed to export PNG from the ruviz widget.", error);
      }
    }
  };

  const triggerSvgDownload = async (): Promise<void> => {
    try {
      const session = await sessionPromise;
      if (disposed || !session.hasPlot()) {
        return;
      }
      const svg = await session.exportSvg();
      if (disposed) {
        return;
      }
      triggerDownload(doc, svg, "ruviz.svg", "image/svg+xml");
    } catch (error) {
      if (!disposed) {
        console.error("Failed to export SVG from the ruviz widget.", error);
      }
    }
  };

  const triggerResetView = async (): Promise<void> => {
    try {
      const session = await sessionPromise;
      if (disposed || !session.hasPlot()) {
        return;
      }
      session.resetView();
    } catch (error) {
      if (!disposed) {
        console.error("Failed to reset view in the ruviz widget.", error);
      }
    }
  };

  menu.append(
    buildMenuItem("png", "Save PNG", triggerPngDownload),
    buildMenuItem("svg", "Save SVG", triggerSvgDownload),
    buildMenuItem("reset", "Reset view", triggerResetView),
  );

  const onActionsButtonClick = (): void => {
    if (!menu.hidden) {
      closeContextMenu({ restoreFocus: true });
      return;
    }
    openActionsMenuFromButton(0);
  };

  const onActionsButtonKeyDown = (event: KeyboardEvent): void => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      openActionsMenuFromButton(0);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      openActionsMenuFromButton(menuItems.length - 1);
    }
  };

  const onMenuKeyDown = (event: KeyboardEvent): void => {
    if (menu.hidden || menuItems.length === 0) {
      return;
    }

    const currentIndex = menuItems.indexOf(doc.activeElement as HTMLButtonElement);
    switch (event.key) {
      case "ArrowDown": {
        event.preventDefault();
        const nextIndex = currentIndex >= 0 ? (currentIndex + 1) % menuItems.length : 0;
        menuItems[nextIndex].focus();
        break;
      }
      case "ArrowUp": {
        event.preventDefault();
        const prevIndex =
          currentIndex >= 0
            ? (currentIndex - 1 + menuItems.length) % menuItems.length
            : menuItems.length - 1;
        menuItems[prevIndex].focus();
        break;
      }
      case "Home":
        event.preventDefault();
        menuItems[0].focus();
        break;
      case "End":
        event.preventDefault();
        menuItems[menuItems.length - 1].focus();
        break;
      case "Escape":
        event.preventDefault();
        event.stopPropagation();
        closeContextMenu({ restoreFocus: true });
        break;
      case "Tab":
        closeContextMenu({ restoreFocus: false });
        break;
    }
  };

  actionsButton.addEventListener("click", onActionsButtonClick);
  actionsButton.addEventListener("keydown", onActionsButtonKeyDown);
  menu.addEventListener("keydown", onMenuKeyDown);

  wrapper.append(viewport, actionsButton, resizeHandle, menu);
  el.appendChild(wrapper);
  sessionPromise = createNotebookCanvasSession(canvas, {
    onSecondaryClick: (clientX, clientY) => {
      const active = doc.activeElement;
      const returnFocusTo =
        active instanceof HTMLElement && wrapper.contains(active) ? active : actionsButton;
      openContextMenu(clientX, clientY, { focusIndex: 0, returnFocusTo });
    },
  });

  const applyCurrentLayout = (snapshot: PlotSnapshot | undefined) => {
    return applyWidgetLayout(wrapper, viewport, canvas, snapshot, displaySizeOverridePx);
  };

  let resizeRenderRafId: number | null = null;
  const scheduleResizeRender = (): void => {
    if (disposed || resizeRenderRafId !== null) {
      return;
    }
    resizeRenderRafId = requestAnimationFrame(() => {
      resizeRenderRafId = null;
      if (disposed) {
        return;
      }
      void sessionPromise.then(
        (session) => {
          if (disposed || !session.hasPlot()) {
            return;
          }
          session.resize();
        },
        (error) => {
          if (!disposed) {
            console.error("Failed to resize the ruviz widget after a layout change.", error);
          }
        },
      );
    });
  };

  let isResizingWidget = false;
  let resizeStartClientX = 0;
  let resizeStartClientY = 0;
  let resizeStartWidth = 0;
  let resizeStartHeight = 0;
  let resizeStartAspectRatio = 1;
  let activeResizePointerId: number | null = null;

  const finishResize = (): void => {
    const pointerId = activeResizePointerId;
    if (
      pointerId !== null &&
      typeof resizeHandle.hasPointerCapture === "function" &&
      resizeHandle.hasPointerCapture(pointerId)
    ) {
      resizeHandle.releasePointerCapture(pointerId);
    }
    isResizingWidget = false;
    activeResizePointerId = null;
    resizeHandle.style.background = RESIZE_HANDLE_BACKGROUND;
  };

  const applyResizeDelta = (
    startWidth: number,
    startHeight: number,
    rawWidthDelta: number,
    rawHeightDelta: number,
    lockAspect: boolean,
  ): void => {
    const safeWidth = startWidth > 0 ? startWidth : DEFAULT_FALLBACK_WIDGET_WIDTH_PX;
    const safeHeight = startHeight > 0 ? startHeight : DEFAULT_FALLBACK_WIDGET_HEIGHT_PX;
    const aspectRatio = safeWidth / safeHeight;
    let nextWidth = Math.max(MIN_WIDGET_WIDTH_PX, safeWidth + rawWidthDelta);
    let nextHeight = Math.max(MIN_WIDGET_HEIGHT_PX, safeHeight + rawHeightDelta);

    if (lockAspect) {
      ({ width: nextWidth, height: nextHeight } = resolveLockedResize(
        safeWidth,
        safeHeight,
        aspectRatio,
        rawWidthDelta,
        rawHeightDelta,
      ));
    }

    displaySizeOverridePx = { width: nextWidth, height: nextHeight };
    applyCurrentLayout(getSnapshot(model));
    scheduleResizeRender();
  };

  const onResizeHandlePointerDown = (event: PointerEvent): void => {
    if (event.pointerType === "mouse" && event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    closeContextMenu({ restoreFocus: false });
    isResizingWidget = true;
    activeResizePointerId = event.pointerId;
    resizeStartClientX = event.clientX;
    resizeStartClientY = event.clientY;
    resizeStartWidth = wrapper.getBoundingClientRect().width;
    resizeStartHeight = viewport.getBoundingClientRect().height;
    resizeStartAspectRatio = resizeStartHeight > 0 ? resizeStartWidth / resizeStartHeight : 1;
    resizeHandle.style.background = RESIZE_HANDLE_BACKGROUND_ACTIVE;
    try {
      resizeHandle.setPointerCapture(event.pointerId);
    } catch {
      // Synthetic tests can dispatch pointer events without creating a browser-managed active pointer.
    }
  };

  const onResizeHandlePointerMove = (event: PointerEvent): void => {
    if (!isResizingWidget || activeResizePointerId !== event.pointerId) {
      return;
    }

    event.preventDefault();
    const rawWidthDelta = event.clientX - resizeStartClientX;
    const rawHeightDelta = event.clientY - resizeStartClientY;
    let nextWidth = Math.max(MIN_WIDGET_WIDTH_PX, resizeStartWidth + rawWidthDelta);
    let nextHeight = Math.max(MIN_WIDGET_HEIGHT_PX, resizeStartHeight + rawHeightDelta);

    if (event.shiftKey || event.ctrlKey) {
      ({ width: nextWidth, height: nextHeight } = resolveLockedResize(
        resizeStartWidth,
        resizeStartHeight,
        resizeStartAspectRatio,
        rawWidthDelta,
        rawHeightDelta,
      ));
    }

    displaySizeOverridePx = { width: nextWidth, height: nextHeight };
    applyCurrentLayout(getSnapshot(model));
    scheduleResizeRender();
  };

  const onResizeHandlePointerUp = (event: PointerEvent): void => {
    if (!isResizingWidget || activeResizePointerId !== event.pointerId) {
      return;
    }

    event.preventDefault();
    finishResize();
  };

  const onResizeHandlePointerCancel = (event: PointerEvent): void => {
    if (!isResizingWidget || activeResizePointerId !== event.pointerId) {
      return;
    }

    finishResize();
  };

  const onResizeHandleKeyDown = (event: KeyboardEvent): void => {
    let rawWidthDelta = 0;
    let rawHeightDelta = 0;

    switch (event.key) {
      case "ArrowRight":
        rawWidthDelta = KEYBOARD_RESIZE_STEP_PX;
        break;
      case "ArrowLeft":
        rawWidthDelta = -KEYBOARD_RESIZE_STEP_PX;
        break;
      case "ArrowDown":
        rawHeightDelta = KEYBOARD_RESIZE_STEP_PX;
        break;
      case "ArrowUp":
        rawHeightDelta = -KEYBOARD_RESIZE_STEP_PX;
        break;
      case "0":
      case "Home":
        event.preventDefault();
        event.stopPropagation();
        displaySizeOverridePx = null;
        applyCurrentLayout(getSnapshot(model));
        scheduleResizeRender();
        return;
      default:
        return;
    }

    event.preventDefault();
    event.stopPropagation();
    const snapshot = getSnapshot(model);
    const fallbackSize = displaySizeOverridePx ?? resolveWidgetDisplaySize(snapshot);
    const wrapperWidth = wrapper.getBoundingClientRect().width;
    const viewportHeight = viewport.getBoundingClientRect().height;
    applyResizeDelta(
      wrapperWidth > 0 ? wrapperWidth : fallbackSize.width,
      viewportHeight > 0 ? viewportHeight : fallbackSize.height,
      rawWidthDelta,
      rawHeightDelta,
      event.shiftKey || event.ctrlKey,
    );
  };

  resizeHandle.addEventListener("pointerdown", onResizeHandlePointerDown);
  resizeHandle.addEventListener("keydown", onResizeHandleKeyDown);
  doc.addEventListener("pointermove", onResizeHandlePointerMove, true);
  doc.addEventListener("pointerup", onResizeHandlePointerUp, true);
  doc.addEventListener("pointercancel", onResizeHandlePointerCancel, true);

  let pendingLayoutRafId: number | null = null;
  let pendingLayoutResolve: (() => void) | null = null;

  const cancelPendingLayoutPaint = (): void => {
    if (pendingLayoutRafId !== null) {
      cancelAnimationFrame(pendingLayoutRafId);
      pendingLayoutRafId = null;
    }
    if (pendingLayoutResolve !== null) {
      const resolve = pendingLayoutResolve;
      pendingLayoutResolve = null;
      resolve();
    }
  };

  const waitForLayoutPaintCancellable = (): Promise<void> => {
    if (disposed) {
      return Promise.resolve();
    }

    cancelPendingLayoutPaint();
    return new Promise((resolve) => {
      pendingLayoutResolve = resolve;
      pendingLayoutRafId = requestAnimationFrame(() => {
        pendingLayoutRafId = null;
        if (disposed) {
          cancelPendingLayoutPaint();
          return;
        }
        pendingLayoutRafId = requestAnimationFrame(() => {
          pendingLayoutRafId = null;
          const finish = pendingLayoutResolve;
          pendingLayoutResolve = null;
          finish?.();
        });
      });
    });
  };

  let syncInFlight = false;
  let syncPending = false;
  let snapshotSyncRafId: number | null = null;
  let lastCommittedStructureKey: string | null = null;
  let lastLayoutKey: string | null = null;

  const drainSnapshotSync = async (): Promise<void> => {
    if (disposed || syncInFlight) {
      return;
    }

    syncInFlight = true;
    try {
      while (!disposed && syncPending) {
        syncPending = false;
        const snapshot = getSnapshot(model);
        canvas.setAttribute("aria-label", resolveCanvasLabel(snapshot));
        const layout = applyCurrentLayout(snapshot);
        const nextLayoutKey = `${layout.width}x${layout.height}:${layout.naturalWidth}x${layout.naturalHeight}:${displaySizeOverridePx ? "override" : "natural"}`;
        const layoutChanged = nextLayoutKey !== lastLayoutKey;
        lastLayoutKey = nextLayoutKey;

        if (!snapshot) {
          continue;
        }

        const session = await sessionPromise;
        if (disposed) {
          return;
        }
        if (syncPending) {
          continue;
        }

        if (layoutChanged) {
          await waitForLayoutPaintCancellable();
          if (disposed) {
            return;
          }
          if (syncPending) {
            continue;
          }
        }

        const nextStructureKey = snapshotStructureKey(snapshot);
        const keepView =
          session.hasPlot() &&
          lastCommittedStructureKey !== null &&
          nextStructureKey === lastCommittedStructureKey;

        session.resize();
        await session.setPlot(snapshot, { keepView });
        if (disposed) {
          return;
        }
        canvas.style.visibility = "visible";
        status.textContent = "";
        actionsButton.disabled = false;
        lastCommittedStructureKey = nextStructureKey;
      }
    } catch (error) {
      if (!disposed) {
        status.textContent =
          lastCommittedStructureKey === null
            ? "Could not display the plot."
            : "Could not update the plot.";
        console.error("Failed to sync plot from ruviz widget snapshot.", error);
      }
    } finally {
      syncInFlight = false;
      if (!disposed && syncPending) {
        scheduleSnapshotSync();
      }
    }
  };

  const scheduleSnapshotSync = (): void => {
    if (disposed) {
      return;
    }

    syncPending = true;
    if (syncInFlight || snapshotSyncRafId !== null) {
      return;
    }

    snapshotSyncRafId = requestAnimationFrame(() => {
      snapshotSyncRafId = null;
      if (!disposed) {
        void drainSnapshotSync();
      }
    });
  };

  syncPending = true;
  void drainSnapshotSync();

  const onSnapshotChange = (): void => {
    scheduleSnapshotSync();
  };

  model.on("change:snapshot", onSnapshotChange);

  const onDocumentPointerDown = (event: PointerEvent): void => {
    if (menu.hidden) {
      return;
    }
    if (
      !(event.target instanceof Node) ||
      (!menu.contains(event.target) && !actionsButton.contains(event.target))
    ) {
      closeContextMenu({ restoreFocus: false });
    }
  };

  const onDocumentKeyDown = (event: KeyboardEvent): void => {
    if (event.key === "Escape" && !menu.hidden) {
      event.preventDefault();
      closeContextMenu({ restoreFocus: true });
    }
  };

  doc.addEventListener("pointerdown", onDocumentPointerDown, true);
  doc.addEventListener("keydown", onDocumentKeyDown);

  return () => {
    if (disposed) {
      return;
    }
    disposed = true;
    syncPending = false;
    if (snapshotSyncRafId !== null) {
      cancelAnimationFrame(snapshotSyncRafId);
      snapshotSyncRafId = null;
    }
    if (resizeRenderRafId !== null) {
      cancelAnimationFrame(resizeRenderRafId);
      resizeRenderRafId = null;
    }
    cancelPendingLayoutPaint();
    closeContextMenu({ restoreFocus: false });
    finishResize();
    doc.removeEventListener("pointerdown", onDocumentPointerDown, true);
    doc.removeEventListener("pointermove", onResizeHandlePointerMove, true);
    doc.removeEventListener("pointerup", onResizeHandlePointerUp, true);
    doc.removeEventListener("pointercancel", onResizeHandlePointerCancel, true);
    doc.removeEventListener("keydown", onDocumentKeyDown);
    resizeHandle.removeEventListener("pointerdown", onResizeHandlePointerDown);
    resizeHandle.removeEventListener("keydown", onResizeHandleKeyDown);
    actionsButton.removeEventListener("click", onActionsButtonClick);
    actionsButton.removeEventListener("keydown", onActionsButtonKeyDown);
    menu.removeEventListener("keydown", onMenuKeyDown);
    model.off("change:snapshot", onSnapshotChange);
    void sessionPromise.then(
      (session) => session.dispose(),
      () => {},
    );
    wrapper.remove();
    for (let index = styleCleanups.length - 1; index >= 0; index -= 1) {
      styleCleanups[index]();
    }
  };
}

export default { render };
