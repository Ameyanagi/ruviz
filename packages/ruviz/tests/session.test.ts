import { beforeEach, expect, mock, test } from "bun:test";

const plots = [];
const handles = [];
const sessions = [];
const frames = new Map();
const workers = [];
let observers;
let resizeListeners;
let failure;
let nextFrame = 0;

class Handle {
  freed = false;
  free() {
    if (this.freed) throw new Error("double free");
    this.freed = true;
  }
}

class Observable extends Handle {
  constructor(values) {
    super();
    handles.push(this);
    this.replace(values);
  }
  replace(values) {
    this.values = Array.from(values);
  }
  set_at(index, value) {
    this.values[index] = value;
  }
}

class RawPlot extends Handle {
  label = "";
  constructor() {
    super();
    plots.push(this);
  }
  title(label) {
    this.label = label;
  }
  line() {
    if (failure === "build") throw new Error(failure);
  }
  line_observable(x, y) {
    this.line();
    this.y = y;
  }
  render_png_bytes() {
    return new TextEncoder().encode(this.render_svg());
  }
  render_svg() {
    if (this.freed) throw new Error("freed plot");
    return this.label + (this.y?.values.join(",") ?? "");
  }
}

class RawSession extends Handle {
  calls = [];
  constructor() {
    super();
    sessions.push(this);
  }
  resize() {
    this.calls.push("resize");
    if (failure === "resize") throw new Error(failure);
  }
  set_backend_preference() {}
  set_plot(plot) {
    if (failure === "attach") throw new Error(failure);
    this.calls.push("attach");
    this.plot = plot;
  }
  set_plot_keep_view(plot) {
    this.calls.push("refresh");
    this.plot = plot;
  }
  series_count() {
    return 1;
  }
  has_plot() {
    return !!this.plot;
  }
  render() {
    this.calls.push("render");
  }
  export_svg() {
    return this.plot.y.values.join(",");
  }
  wheel(delta, x, y) {
    this.calls.push(["wheel", delta, x, y]);
  }
  pointer_down() {
    this.calls.push("down");
  }
  pointer_move(x) {
    this.calls.push(["move", x]);
  }
  pointer_up() {
    this.calls.push("up");
  }
  pointer_leave() {
    this.calls.push("leave");
  }
  destroy() {
    this.plot = null;
  }
}

mock.module("../generated/raw/ruviz_web_raw.js", () => ({
  default: async () => {},
  initSync() {},
  register_default_browser_fonts_js() {},
  WebBackendPreference: { Auto: 0 },
  WebCanvasSession: RawSession,
  OffscreenCanvasSession: RawSession,
  JsPlot: RawPlot,
  ObservableVecF64: Observable,
}));
const { createPlot, createObservable, createCanvasSession, createWorkerSession } =
  await import("../src/index.ts");
const { configureNotebookRawModuleSource, NotebookCanvasSession } =
  await import("../src/notebook.ts");
configureNotebookRawModuleSource(new Uint8Array());

// Exercise the actual worker command handler with a structured-clone boundary.
globalThis.self = {
  postMessage(data) {
    workers.at(-1).onmessage?.({ data });
  },
};
await import("../src/session-worker.ts");

class WorkerStub {
  messages = [];
  terminations = 0;
  constructor() {
    workers.push(this);
  }
  postMessage(message) {
    if (failure === "post") throw new Error(failure);
    const data = structuredClone(message);
    this.messages.push(data);
    void self.onmessage({ data });
  }
  terminate() {
    this.terminations++;
  }
}

class Canvas {
  width = 320;
  height = 200;
  listeners = new Map();
  getBoundingClientRect() {
    return { width: 320, height: 200, left: 0, top: 0 };
  }
  transferControlToOffscreen() {
    if (failure === "transfer") throw new Error(failure);
    return {};
  }
  addEventListener(type, listener) {
    this.listeners.set(type, listener);
  }
  removeEventListener(type, listener) {
    if (this.listeners.get(type) === listener) this.listeners.delete(type);
  }
  setPointerCapture(id) {
    this.captured = id;
  }
  hasPointerCapture(id) {
    return this.captured === id;
  }
  releasePointerCapture() {
    this.captured = null;
    this.emit("lostpointercapture");
  }
  emit(type, clientX = 0, deltaY = 5) {
    this.listeners.get(type)?.({
      pointerId: 1,
      clientX,
      clientY: 5,
      button: 0,
      deltaY,
      preventDefault() {},
    });
  }
}

beforeEach(() => {
  plots.length = handles.length = sessions.length = workers.length = 0;
  observers = resizeListeners = 0;
  failure = undefined;
  frames.clear();
  globalThis.window = {
    Worker: WorkerStub,
    OffscreenCanvas: class {},
    devicePixelRatio: 1,
    addEventListener() {
      resizeListeners++;
    },
    removeEventListener() {
      resizeListeners--;
    },
  };
  globalThis.Worker = WorkerStub;
  globalThis.ResizeObserver = class {
    observe() {
      observers++;
    }
    disconnect() {
      observers--;
    }
  };
  globalThis.requestAnimationFrame = (callback) => {
    frames.set(++nextFrame, callback);
    return nextFrame;
  };
  globalThis.cancelAnimationFrame = (frame) => frames.delete(frame);
});

test("parallel exports share a build, cache immutable bytes and allow disposal in flight", async () => {
  const plot = createPlot()
    .title("first")
    .line({ x: [1], y: [2] });
  const [png, svg] = await Promise.all([plot.renderPng(), plot.renderSvg()]);
  expect(plots).toHaveLength(1);
  png.fill(0);
  expect(new TextDecoder().decode(await plot.renderPng())).toBe(svg);
  plot.title("second");
  expect(plots[0].freed).toBe(true);
  const pending = Promise.all([plot.renderPng(), plot.renderSvg()]);
  plot.dispose();
  plot.dispose();
  expect((await pending)[1]).toBe("second");
  expect(plots).toHaveLength(2);
  expect(plots[1].freed).toBe(true);
  expect(await plot.renderSvg()).toBe("second");
  expect(plots).toHaveLength(3);
  plot.dispose();
});

test("mutation during observable construction never publishes an older builder revision", async () => {
  const y = createObservable([1]);
  const plot = createPlot()
    .title("old")
    .line({ x: [1], y });
  const original = y._toRawObservable.bind(y);
  let release;
  let started;
  const paused = new Promise((resolve) => {
    started = resolve;
  });
  y._toRawObservable = async (module) => {
    y._toRawObservable = original;
    started();
    await new Promise((resolve) => {
      release = resolve;
    });
    return original(module);
  };
  const pending = plot.renderSvg();
  await paused;
  plot.title("new");
  expect(await plot.renderSvg()).toBe("new1");
  release();
  expect(await pending).toBe("old1");
  expect(plots.map((plot) => plot.freed)).toEqual([true, false]);
  y.setAt(0, 2);
  expect(await plot.renderSvg()).toBe("new2");
  expect(plots).toHaveLength(2);
  expect(handles.filter((handle) => !handle.freed)).toHaveLength(1);
  plot.dispose();
});

test("failed construction releases partial plots and borrowed temporaries and allows retry", async () => {
  const plot = createPlot().line({ x: [1], y: createObservable([2]) });
  failure = "build";
  const results = await Promise.allSettled([plot.renderPng(), plot.renderSvg()]);
  expect(results.map((result) => result.status)).toEqual(["rejected", "rejected"]);
  expect(plots.map((plot) => plot.freed)).toEqual([true]);
  expect(handles.map((handle) => handle.freed)).toEqual([true, false]);
  failure = undefined;
  expect(await plot.renderSvg()).toBe("2");
  plot.dispose();
});

for (const mode of ["worker", "main-thread"]) {
  test(`${mode} renders observable edits in order and reattaches changed data`, async () => {
    if (mode === "main-thread") delete window.Worker;
    const y = createObservable([0, 1, 0]);
    const plot = createPlot().line({ x: [0, 1, 2], y });
    const session = await plot.mountWorker(new Canvas());
    expect(session.mode).toBe(mode);
    expect(sessions[0].calls).toEqual(["resize", "attach"]);
    y.replace([1, 0, 1]);
    session.render();
    y.setAt(1, 2);
    session.render();
    expect(await session.exportSvg()).toBe("1,2,1");
    await session.setPlot(plot);
    y.setAt(2, 3);
    await session.setPlot(plot);
    expect(await session.exportSvg()).toBe("1,2,3");
    if (mode === "worker") {
      expect(sessions[0].calls).toEqual(["resize", "attach", "refresh", "refresh"]);
      expect(plots.every((plot) => plot.freed)).toBe(true);
      expect(handles.every((handle) => handle.freed)).toBe(true);
    }
    session.dispose();
    plot.dispose();
  });

  test(`${mode} coalesces moves, flushes before release and drops cancelled gestures`, async () => {
    if (mode === "main-thread") delete window.Worker;
    const canvas = new Canvas();
    const plot = createPlot().line({ x: [1], y: [2] });
    const session = await plot.mountWorker(canvas);
    session.resize();
    for (let i = 0; i < 50; i++) canvas.emit("pointermove", i);
    expect(frames.size).toBe(1);
    for (const frame of frames.values()) frame();
    for (let i = 0; i < 5; i++) canvas.emit("wheel");
    canvas.emit("wheel", 10, -120);
    canvas.emit("wheel", 10, 120);
    expect(frames.size).toBe(1);
    canvas.emit("pointerdown");
    canvas.emit("pointermove", 52);
    canvas.emit("pointerup", 53);
    for (const event of ["pointercancel", "lostpointercapture"]) {
      canvas.emit("pointerdown");
      canvas.emit("pointermove", 54);
      canvas.emit(event);
    }
    expect(frames.size).toBe(0);
    expect(await session.seriesCount()).toBe(1);
    expect(sessions[0].calls).toEqual([
      "resize",
      "attach",
      ["move", 49],
      ["wheel", 25, 0, 5],
      ["wheel", -120, 10, 5],
      ["wheel", 120, 10, 5],
      "down",
      ["move", 52],
      "up",
      "down",
      "leave",
      "down",
      "leave",
    ]);
    canvas.emit("pointermove");
    session.dispose();
    session.dispose();
    expect(frames.size).toBe(0);
    expect(canvas.listeners.size + resizeListeners + observers).toBe(0);
    if (mode === "worker") expect(workers[0].terminations).toBe(1);
    else expect(sessions[0].freed).toBe(true);
    plot.dispose();
  });
}

test("worker preserves edits rendered before the first attachment is acknowledged", async () => {
  const data = createObservable([1]);
  const plot = createPlot().line({ x: [0], y: data });
  const session = await createWorkerSession(new Canvas());
  const initial = session.setPlot(plot);
  data.setAt(0, 2);
  session.render();
  data.setAt(0, 3);
  session.render();
  expect(session.hasPlot()).toBe(false);
  await initial;
  expect(await session.exportSvg()).toBe("3");
  expect(sessions[0].calls).toEqual(["resize", "attach", "refresh"]);
  session.dispose();
  plot.dispose();
});

test("worker renders target the latest requested plot before its acknowledgement", async () => {
  const oldData = createObservable([1]);
  const newData = createObservable([2]);
  const first = createPlot().line({ x: [0], y: oldData });
  const second = createPlot().line({ x: [0], y: newData });
  const session = await first.mountWorker(new Canvas());
  const replacement = session.setPlot(second);
  oldData.setAt(0, 3);
  session.render();
  expect(await session.exportSvg()).toBe("2");
  await replacement;
  expect(await session.exportSvg()).toBe("2");

  const back = session.setPlot(first);
  const latest = session.setPlot(second);
  newData.setAt(0, 4);
  session.render();
  expect(await session.exportSvg()).toBe("4");
  await Promise.all([back, latest]);
  expect(await session.exportSvg()).toBe("4");
  session.dispose();
  first.dispose();
  second.dispose();
});

test("notebook wheel batches preserve anchors, zoom limits and input order", async () => {
  const session = new NotebookCanvasSession(new Canvas());
  await session.setPlot({ series: [] });
  session.wheel(700, 10, 20);
  session.wheel(500, 10, 20);
  session.wheel(120, 10, 20);
  session.wheel(120, 30, 20);
  session.wheel(-120, 30, 20);
  session.wheel(120, 30, 20);
  session.wheel(60, 30, 40);
  session.pointerMove(50, 40);
  session.pointerUp(50, 40, 0);
  expect(sessions[0].calls).toEqual([
    "resize",
    "attach",
    ["wheel", 1200, 10, 20],
    ["wheel", 120, 10, 20],
    ["wheel", 120, 30, 20],
    ["wheel", -120, 30, 20],
    ["wheel", 120, 30, 20],
    ["wheel", 60, 30, 40],
    ["move", 50],
    "up",
  ]);
  expect(frames.size).toBe(0);
  session.dispose();
});

test("failed startup and first paint release workers, listeners, observers and sessions", async () => {
  for (const reason of ["transfer", "post", "resize", "attach"]) {
    const canvas = new Canvas();
    const plot = createPlot().line({ x: [1], y: [2] });
    failure = reason;
    await expect(plot.mountWorker(canvas)).rejects.toThrow(reason);
    expect(workers.at(-1).terminations).toBe(1);
    if (reason === "resize" || reason === "attach") {
      await expect(plot.mount(canvas)).rejects.toThrow(reason);
      expect(sessions.at(-1).freed).toBe(true);
    }
    expect(canvas.listeners.size + observers + resizeListeners).toBe(0);
    plot.dispose();
  }
});

test("detaching while a main-thread build is pending prevents a late attachment", async () => {
  const canvas = new Canvas();
  const session = await createCanvasSession(canvas);
  const plot = createPlot().line({ x: [1], y: createObservable([1]) });
  const pending = session.setPlot(plot);
  session.detach();
  await pending;
  expect(session.hasPlot()).toBe(false);
  await session.setPlot(plot);
  expect(session.hasPlot()).toBe(true);
  session.dispose();
  plot.dispose();
});
