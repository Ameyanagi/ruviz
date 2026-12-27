import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, test } from "@playwright/test";
import { openDemo } from "./navigate.js";

const PYTHON_WIDGET_BUNDLE = readFileSync(
  fileURLToPath(new URL("../../../bindings/python/ruviz_py/ruviz/widget.js", import.meta.url)),
  "utf8",
);
// The budget comes from openDemo so its two attempts fit the test timeout.
async function assertDemoBooted(page, timeout) {
  await expect(page.locator("#capability-status")).toContainText("default font:", { timeout });
  await expect(page.locator("#export-status")).toContainText("ready", { timeout });
  await expect(page.locator("#main-status")).toContainText("ready", { timeout });
  await expect(page.locator("#temporal-status")).toContainText("ready", { timeout });
  await expect(page.locator("#observable-status")).toContainText("ready", { timeout });
  await expect(page.locator("#worker-status")).toHaveText(/ready|fallback|unavailable/, {
    timeout,
  });
  await page.waitForFunction(() => Boolean(window.__ruvizDemo?.mainSession), undefined, {
    timeout,
  });
}

async function waitForDemoReady(page) {
  await openDemo(page, "/", "ruviz wasm demo", assertDemoBooted);
}

test("renders the expanded demo panels and runtime diagnostics", async ({ page }) => {
  await waitForDemoReady(page);

  await expect(page.locator("#capability-status")).toContainText("default font: ready");
  await expect(page.locator("#capability-status")).toContainText("worker canvas:");
  await expect(page.locator("#capability-status")).toContainText("WebGPU:");
  await expect(page.locator("#main-status")).toContainText("backend auto");
  await expect(page.locator("#temporal-status")).toContainText("t=0.00 s");
  await expect(page.locator("#observable-status")).toContainText("markers");
});

test("main-thread session controls and zoom work", async ({ page }) => {
  await waitForDemoReady(page);

  await page.locator("#main-backend").selectOption("gpu");
  await expect(page.locator("#main-status")).toContainText("backend gpu");

  await page.locator("#main-destroy").click();
  await expect(page.locator("#main-status")).toContainText("detached");
  await expect(page.locator("#main-status")).toContainText("has_plot false");

  await page.locator("#main-reattach").click();
  await expect(page.locator("#main-status")).toContainText("ready");
  await expect(page.locator("#main-status")).toContainText("has_plot true");

  const canvas = page.locator("#main-canvas");
  const box = await canvas.boundingBox();
  expect(box).not.toBeNull();

  const beforeZoom = await canvas.screenshot();
  await page.evaluate(() => {
    const canvas = document.getElementById("main-canvas");
    const session = window.__ruvizDemo?.mainSession;
    if (!canvas || !session) {
      throw new Error("main session test hook is unavailable");
    }

    const startX = canvas.width * 0.32;
    const startY = canvas.height * 0.24;
    const endX = canvas.width * 0.7;
    const endY = canvas.height * 0.48;

    session.pointerDown(startX, startY, 2);
    session.pointerMove(endX, endY);
    session.pointerUp(endX, endY, 2);
  });

  const afterZoom = await canvas.screenshot();
  expect(beforeZoom.equals(afterZoom)).toBeFalsy();
});

test("temporal playback updates the signal-driven canvas", async ({ page }) => {
  await waitForDemoReady(page);

  const temporalCanvas = page.locator("#temporal-canvas");
  const before = await temporalCanvas.screenshot();

  await page.locator("#temporal-time").evaluate((input, value) => {
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }, "2.40");

  await expect(page.locator("#temporal-status")).toContainText("t=2.40 s");
  const after = await temporalCanvas.screenshot();
  expect(before.equals(after)).toBeFalsy();
});

test("canvas initialTime is preserved before the first plot attachment", async ({ page }) => {
  await waitForDemoReady(page);

  const changed = await page.evaluate(async () => {
    const demo = window.__ruvizDemo;
    if (!demo?.sdk) {
      throw new Error("SDK test hooks are unavailable");
    }

    const { createCanvasSession, createPlot, createSineSignal } = demo.sdk;
    const x = Array.from({ length: 96 }, (_, index) => (index / 95) * Math.PI * 4);

    const createCanvas = () => {
      const canvas = document.createElement("canvas");
      canvas.style.cssText = [
        "position: fixed",
        "left: -10000px",
        "top: -10000px",
        "width: 320px",
        "height: 180px",
      ].join(";");
      document.body.appendChild(canvas);
      return canvas;
    };

    const buildPlot = () =>
      createPlot()
        .setSizePx(320, 180)
        .setTheme("dark")
        .setTitle("initial-time regression")
        .addLine({
          x,
          y: createSineSignal({
            points: x.length,
            domain: [x[0], x[x.length - 1]],
            amplitude: 1,
            cycles: 2,
            phaseVelocity: 1.25,
          }),
        });

    const renderWithTime = async (initialTime) => {
      const canvas = createCanvas();
      const session = await createCanvasSession(canvas, {
        autoResize: false,
        bindInput: false,
        initialTime,
      });

      await session.setPlot(buildPlot());
      const png = await session.exportPng();
      session.dispose();
      canvas.remove();
      return png;
    };

    const [atZero, atOffset] = await Promise.all([renderWithTime(0), renderWithTime(1.5)]);
    if (atZero.length !== atOffset.length) {
      return true;
    }

    for (let index = 0; index < atZero.length; index += 1) {
      if (atZero[index] !== atOffset[index]) {
        return true;
      }
    }

    return false;
  });

  expect(changed).toBeTruthy();
});

test("worker destroy does not leave hasPlot stale after an in-flight setPlot", async ({ page }) => {
  await waitForDemoReady(page);

  const workerStatus = (await page.locator("#worker-status").textContent()) || "";
  test.skip(!workerStatus.includes("ready"), "worker mode is unavailable in this browser");

  const result = await page.evaluate(async () => {
    const demo = window.__ruvizDemo;
    if (!demo?.workerSession || !demo?.directExportPlot) {
      throw new Error("worker session test hook is unavailable");
    }

    const pending = demo.workerSession.setPlot(demo.directExportPlot.clone());
    demo.workerSession.destroy();
    await pending;

    const hasPlotAfterRace = demo.workerSession.hasPlot();
    await demo.workerSession.setPlot(demo.directExportPlot.clone());

    return {
      hasPlotAfterRace,
      hasPlotAfterReattach: demo.workerSession.hasPlot(),
    };
  });

  expect(result.hasPlotAfterRace).toBeFalsy();
  expect(result.hasPlotAfterReattach).toBeTruthy();
});

test("python widget bundle renders when loaded from a blob-backed module", async ({ page }) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  const result = await page.evaluate(async (widgetSource) => {
    const demo = window.__ruvizDemo;
    if (!demo?.sdk) {
      throw new Error("SDK test hooks are unavailable");
    }

    const buildSnapshot = (title, values, sizePx = [640, 360]) =>
      demo.sdk
        .createPlot()
        .setSizePx(sizePx[0], sizePx[1])
        .setTitle(title)
        .setXLabel("x")
        .setYLabel("y")
        .addLine({
          x: values.map((_, index) => index),
          y: values,
        })
        .toSnapshot();

    const listeners = new Map();
    const model = {
      snapshot: buildSnapshot("widget initial", [0.2, 0.9, 0.3, 1.1]),
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on(name, callback) {
        const callbacks = listeners.get(name) ?? [];
        callbacks.push(callback);
        listeners.set(name, callbacks);
      },
      off(name, callback) {
        const callbacks = listeners.get(name);
        if (!callbacks) {
          return;
        }
        listeners.set(
          name,
          callbacks.filter((registered) => registered !== callback),
        );
      },
      setSnapshot(snapshot) {
        this.snapshot = snapshot;
        for (const callback of listeners.get("change:snapshot") ?? []) {
          callback();
        }
      },
    };

    const waitForNextPaint = () =>
      new Promise((resolve) => {
        requestAnimationFrame(() => {
          requestAnimationFrame(resolve);
        });
      });

    const waitForCanvasChange = async (canvas, previousData) => {
      for (let attempt = 0; attempt < 120; attempt += 1) {
        await waitForNextPaint();
        if (getComputedStyle(canvas).visibility !== "visible") continue;
        const currentData = canvas.toDataURL("image/png");

        if (previousData === undefined) {
          const blankCanvas = document.createElement("canvas");
          blankCanvas.width = canvas.width;
          blankCanvas.height = canvas.height;
          if (currentData !== blankCanvas.toDataURL("image/png")) {
            return currentData;
          }
          continue;
        }

        if (currentData !== previousData) {
          return currentData;
        }
      }

      throw new Error("widget canvas did not update");
    };

    const waitForElementBox = async (element, previousBox) => {
      for (let attempt = 0; attempt < 120; attempt += 1) {
        await waitForNextPaint();
        const rect = element.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) {
          continue;
        }
        if (
          previousBox === undefined ||
          Math.abs(rect.width - previousBox.width) > 0.5 ||
          Math.abs(rect.height - previousBox.height) > 0.5
        ) {
          return { width: rect.width, height: rect.height };
        }
      }

      throw new Error("widget element size did not update");
    };

    const frame = document.createElement("div");
    frame.id = "python-widget-test-frame";
    frame.style.width = "1000px";
    document.body.appendChild(frame);

    const shell = document.createElement("div");
    shell.id = "python-widget-test-shell";
    shell.style.display = "flex";
    shell.style.flexDirection = "column";
    shell.style.alignItems = "stretch";
    shell.style.width = "100%";
    shell.style.background = "rgb(255, 255, 255)";
    frame.appendChild(shell);

    const mount = document.createElement("div");
    mount.id = "python-widget-test-host";
    shell.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));

    const initialBodyBackground = getComputedStyle(document.body).backgroundColor;
    const initialHtmlBackground = getComputedStyle(document.documentElement).backgroundColor;

    try {
      const mod = await import(moduleUrl);
      const cleanup = mod.default.render({ model, el: mount });
      const canvas = mount.querySelector("canvas");
      const host = mount;
      const viewport = mount.querySelector("[data-ruviz-widget-viewport='true']");
      const shellBackground = getComputedStyle(shell).backgroundColor;
      const bodyBackground = getComputedStyle(document.body).backgroundColor;
      const htmlBackground = getComputedStyle(document.documentElement).backgroundColor;
      if (!(canvas instanceof HTMLCanvasElement)) {
        throw new Error("widget bundle did not create a canvas");
      }
      if (!(host instanceof HTMLDivElement) || host.dataset.ruvizWidgetHost !== "true") {
        throw new Error("widget bundle did not create a host");
      }
      if (!(viewport instanceof HTMLDivElement)) {
        throw new Error("widget bundle did not create a viewport");
      }

      const initialImage = await waitForCanvasChange(canvas);
      const initialBox = await waitForElementBox(viewport);
      const initialHostBox = await waitForElementBox(host);
      const initialShellBox = await waitForElementBox(shell);
      frame.style.width = "600px";
      const shrunkBox = await waitForElementBox(viewport, initialBox);
      const shrunkHostBox = await waitForElementBox(host, initialHostBox);
      const shrunkShellBox = await waitForElementBox(shell, initialShellBox);
      const shrunkImage = await waitForCanvasChange(canvas, initialImage);
      model.setSnapshot(buildSnapshot("widget updated", [1.1, 0.4, 1.0, 0.2], [360, 360]));
      const updatedImage = await waitForCanvasChange(canvas, shrunkImage);
      const updatedBox = await waitForElementBox(viewport, shrunkBox);
      const updatedHostBox = await waitForElementBox(host, shrunkHostBox);
      const updatedShellBox = await waitForElementBox(shell, shrunkShellBox);

      if (typeof cleanup === "function") {
        cleanup();
      }

      frame.remove();
      shell.remove();
      mount.remove();
      return {
        bodyBackground,
        htmlBackground,
        initialBodyBackground,
        initialHtmlBackground,
        initialBox,
        initialHostBox,
        initialShellBox,
        initialImage,
        shellBackground,
        shrunkBox,
        shrunkHostBox,
        shrunkShellBox,
        shrunkImage,
        updatedBox,
        updatedHostBox,
        updatedShellBox,
        updatedImage,
      };
    } finally {
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
  expect(result.initialBox.width).toBeCloseTo(640, 0);
  expect(result.initialBox.height).toBeCloseTo(360, 0);
  expect(result.initialHostBox.width).toBeCloseTo(640, 0);
  expect(result.initialHostBox.height).toBeCloseTo(result.initialBox.height, 0);
  expect(result.initialShellBox.width).toBeCloseTo(640, 0);
  expect(result.initialShellBox.height).toBeCloseTo(result.initialHostBox.height, 0);
  expect(result.shrunkBox.width).toBeCloseTo(600, 0);
  expect(result.shrunkBox.height).toBeCloseTo(337.5, 0);
  expect(result.shrunkHostBox.width).toBeCloseTo(600, 0);
  expect(result.shrunkHostBox.height).toBeCloseTo(result.shrunkBox.height, 0);
  expect(result.shrunkShellBox.width).toBeCloseTo(600, 0);
  expect(result.shrunkShellBox.height).toBeCloseTo(result.shrunkHostBox.height, 0);
  expect(result.initialImage).not.toEqual(result.shrunkImage);
  expect(result.updatedBox.width).toBeCloseTo(360, 0);
  expect(result.updatedBox.height).toBeCloseTo(360, 0);
  expect(result.updatedHostBox.width).toBeCloseTo(360, 0);
  expect(result.updatedHostBox.height).toBeCloseTo(result.updatedBox.height, 0);
  expect(result.updatedShellBox.width).toBeCloseTo(360, 0);
  expect(result.updatedShellBox.height).toBeCloseTo(result.updatedHostBox.height, 0);
  expect(result.shellBackground).toContain("0, 0, 0, 0");
  expect(result.bodyBackground).toBe(result.initialBodyBackground);
  expect(result.htmlBackground).toBe(result.initialHtmlBackground);
  expect(result.shrunkImage).not.toEqual(result.updatedImage);
});

test("python widget bundle uses the default PNG size when sizePx is omitted", async ({ page }) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  const result = await page.evaluate(async (widgetSource) => {
    const demo = window.__ruvizDemo;
    if (!demo?.sdk) {
      throw new Error("SDK test hooks are unavailable");
    }

    const snapshot = demo.sdk
      .createPlot()
      .setTitle("widget default size")
      .setXLabel("x")
      .setYLabel("y")
      .addLine({
        x: Array.from({ length: 60 }, (_, index) => index / 10),
        y: Array.from({ length: 60 }, (_, index) => Math.sin(index / 10)),
      })
      .toSnapshot();

    const model = {
      snapshot,
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on() {},
      off() {},
    };

    const waitForElementBox = async (element, previousBox = null) => {
      for (let attempt = 0; attempt < 30; attempt += 1) {
        await new Promise((resolve) => setTimeout(resolve, 50));
        const box = element.getBoundingClientRect();
        const candidate = { width: box.width, height: box.height };
        if (
          candidate.width > 0 &&
          candidate.height > 0 &&
          (!previousBox ||
            Math.abs(candidate.width - previousBox.width) > 0.5 ||
            Math.abs(candidate.height - previousBox.height) > 0.5)
        ) {
          return candidate;
        }
      }
      throw new Error("widget element size did not settle");
    };

    const frame = document.createElement("div");
    frame.id = "python-widget-default-size-frame";
    frame.style.width = "1000px";
    document.body.appendChild(frame);

    const shell = document.createElement("div");
    shell.id = "python-widget-default-size-shell";
    shell.style.display = "flex";
    shell.style.flexDirection = "column";
    shell.style.alignItems = "stretch";
    shell.style.width = "100%";
    shell.style.background = "rgb(255, 255, 255)";
    frame.appendChild(shell);

    const mount = document.createElement("div");
    mount.id = "python-widget-default-size-host";
    shell.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));

    try {
      const mod = await import(moduleUrl);
      const cleanup = mod.default.render({ model, el: mount });
      const host = mount;
      const viewport = mount.querySelector("[data-ruviz-widget-viewport='true']");
      const shellBackground = getComputedStyle(shell).backgroundColor;
      if (!(host instanceof HTMLDivElement) || host.dataset.ruvizWidgetHost !== "true") {
        throw new Error("widget bundle did not create a host");
      }
      if (!(viewport instanceof HTMLDivElement)) {
        throw new Error("widget bundle did not create a viewport");
      }

      const roomyBox = await waitForElementBox(viewport);
      const roomyHostBox = await waitForElementBox(host);
      const roomyShellBox = await waitForElementBox(shell);
      frame.style.width = "500px";
      const constrainedBox = await waitForElementBox(viewport, roomyBox);
      const constrainedHostBox = await waitForElementBox(host, roomyHostBox);
      const constrainedShellBox = await waitForElementBox(shell, roomyShellBox);

      if (typeof cleanup === "function") {
        cleanup();
      }

      frame.remove();
      shell.remove();
      mount.remove();
      return {
        roomyBox,
        roomyHostBox,
        roomyShellBox,
        shellBackground,
        constrainedBox,
        constrainedHostBox,
        constrainedShellBox,
      };
    } finally {
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
  expect(result.roomyBox.width).toBeCloseTo(640, 0);
  expect(result.roomyBox.height).toBeCloseTo(480, 0);
  expect(result.roomyHostBox.width).toBeCloseTo(640, 0);
  expect(result.roomyHostBox.height).toBeCloseTo(result.roomyBox.height, 0);
  expect(result.roomyShellBox.width).toBeCloseTo(640, 0);
  expect(result.roomyShellBox.height).toBeCloseTo(result.roomyHostBox.height, 0);
  expect(result.constrainedBox.width).toBeCloseTo(500, 0);
  expect(result.constrainedBox.height).toBeCloseTo(375, 0);
  expect(result.constrainedHostBox.width).toBeCloseTo(500, 0);
  expect(result.constrainedHostBox.height).toBeCloseTo(result.constrainedBox.height, 0);
  expect(result.constrainedShellBox.width).toBeCloseTo(500, 0);
  expect(result.constrainedShellBox.height).toBeCloseTo(result.constrainedHostBox.height, 0);
  expect(result.shellBackground).toContain("0, 0, 0, 0");
});

test("python widget bundle can be resized by dragging the resize handle", async ({ page }) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  await page.evaluate(async (widgetSource) => {
    const demo = window.__ruvizDemo;
    if (!demo?.sdk) {
      throw new Error("SDK test hooks are unavailable");
    }

    const snapshot = demo.sdk
      .createPlot()
      .setSizePx(640, 360)
      .setTitle("widget resize handle")
      .setXLabel("x")
      .setYLabel("y")
      .addLine({
        x: Array.from({ length: 120 }, (_, index) => index / 8),
        y: Array.from({ length: 120 }, (_, index) => Math.sin(index / 8)),
      })
      .toSnapshot();

    const model = {
      snapshot,
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on() {},
      off() {},
    };

    const frame = document.createElement("div");
    frame.id = "python-widget-resize-frame";
    frame.style.width = "900px";
    document.body.appendChild(frame);

    const shell = document.createElement("div");
    shell.id = "python-widget-resize-shell";
    shell.style.display = "flex";
    shell.style.flexDirection = "column";
    shell.style.alignItems = "stretch";
    shell.style.width = "100%";
    shell.style.background = "rgb(255, 255, 255)";
    frame.appendChild(shell);

    const mount = document.createElement("div");
    mount.id = "python-widget-resize-host";
    shell.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));
    const mod = await import(moduleUrl);
    const cleanup = mod.default.render({ model, el: mount });

    window.__ruvizWidgetResizeTest = {
      dispatchGesture: ({
        dx,
        dy,
        pointerId = 1,
        pointerType = "mouse",
        shiftKey = false,
        ctrlKey = false,
      }) => {
        const handle = document.querySelector("[data-ruviz-widget-resize-handle='true']");
        if (!(handle instanceof HTMLElement)) {
          throw new Error("widget bundle did not create a resize handle");
        }
        const rect = handle.getBoundingClientRect();
        const startX = rect.left + rect.width / 2;
        const startY = rect.top + rect.height / 2;
        const baseEvent = {
          bubbles: true,
          cancelable: true,
          composed: true,
          button: 0,
          isPrimary: true,
          pointerId,
          pointerType,
          shiftKey,
          ctrlKey,
        };
        handle.dispatchEvent(
          new PointerEvent("pointerdown", {
            ...baseEvent,
            buttons: 1,
            clientX: startX,
            clientY: startY,
          }),
        );
        document.dispatchEvent(
          new PointerEvent("pointermove", {
            ...baseEvent,
            buttons: 1,
            clientX: startX + dx,
            clientY: startY + dy,
          }),
        );
        document.dispatchEvent(
          new PointerEvent("pointerup", {
            ...baseEvent,
            buttons: 0,
            clientX: startX + dx,
            clientY: startY + dy,
          }),
        );
      },
      cleanup: () => {
        if (typeof cleanup === "function") {
          cleanup();
        }
        frame.remove();
        shell.remove();
        mount.remove();
        URL.revokeObjectURL(moduleUrl);
      },
    };
  }, PYTHON_WIDGET_BUNDLE);

  try {
    const host = page.locator("#python-widget-resize-host");
    const widgetShell = page.locator("#python-widget-resize-shell");
    const widgetHost = page.locator("#python-widget-resize-host[data-ruviz-widget-host='true']");
    const viewport = host.locator("[data-ruviz-widget-viewport='true']");

    const initialBox = await viewport.boundingBox();
    expect(initialBox).not.toBeNull();
    const initialRatio = (initialBox?.width ?? 1) / (initialBox?.height ?? 1);
    const initialHostBox = await widgetHost.boundingBox();
    const initialShellBox = await widgetShell.boundingBox();
    expect(initialHostBox).not.toBeNull();
    expect(initialShellBox).not.toBeNull();
    expect(initialHostBox.width).toBeCloseTo(initialBox.width, 0);
    expect(initialShellBox.width).toBeCloseTo(initialBox.width, 0);

    await page.evaluate(() => {
      window.__ruvizWidgetResizeTest.dispatchGesture({ dx: 120, dy: 60, pointerId: 1 });
    });

    await expect
      .poll(async () => (await viewport.boundingBox())?.width ?? 0)
      .toBeGreaterThan((initialBox?.width ?? 0) + 80);

    const freeformBox = await viewport.boundingBox();
    expect(freeformBox).not.toBeNull();
    const freeformHostBox = await widgetHost.boundingBox();
    const freeformShellBox = await widgetShell.boundingBox();
    expect(freeformHostBox).not.toBeNull();
    expect(freeformShellBox).not.toBeNull();
    expect(freeformBox.width).toBeCloseTo(760, 0);
    expect(freeformBox.height).toBeCloseTo(420, 0);
    expect(freeformHostBox.width).toBeCloseTo(freeformBox.width, 0);
    expect(freeformShellBox.width).toBeCloseTo(freeformBox.width, 0);
    expect(Math.abs(freeformBox.width / freeformBox.height - initialRatio)).toBeGreaterThan(0.01);

    await page.evaluate(() => {
      window.__ruvizWidgetResizeTest.dispatchGesture({
        dx: -40,
        dy: 50,
        pointerId: 2,
        pointerType: "touch",
      });
    });

    await expect
      .poll(async () => (await viewport.boundingBox())?.width ?? 0)
      .toBeLessThan(freeformBox.width - 20);

    const touchBox = await viewport.boundingBox();
    expect(touchBox).not.toBeNull();
    const touchHostBox = await widgetHost.boundingBox();
    const touchShellBox = await widgetShell.boundingBox();
    expect(touchHostBox).not.toBeNull();
    expect(touchShellBox).not.toBeNull();
    expect(touchBox.height).toBeCloseTo(470, 0);
    expect(touchHostBox.width).toBeCloseTo(touchBox.width, 0);
    expect(touchShellBox.width).toBeCloseTo(touchBox.width, 0);
    expect(Math.abs(touchBox.width / touchBox.height - initialRatio)).toBeGreaterThan(0.01);

    const touchRatio = touchBox.width / touchBox.height;
    await page.evaluate(() => {
      window.__ruvizWidgetResizeTest.dispatchGesture({
        dx: 100,
        dy: 20,
        pointerId: 3,
        shiftKey: true,
      });
    });

    await expect
      .poll(async () => (await viewport.boundingBox())?.width ?? 0)
      .toBeGreaterThan(touchBox.width + 60);

    const lockedBox = await viewport.boundingBox();
    expect(lockedBox).not.toBeNull();
    const lockedHostBox = await widgetHost.boundingBox();
    const lockedShellBox = await widgetShell.boundingBox();
    expect(lockedHostBox).not.toBeNull();
    expect(lockedShellBox).not.toBeNull();
    expect(lockedHostBox.width).toBeCloseTo(lockedBox.width, 0);
    expect(lockedShellBox.width).toBeCloseTo(lockedBox.width, 0);
    expect(Math.abs(lockedBox.width / lockedBox.height - touchRatio)).toBeLessThan(0.02);

    await page.evaluate(() => {
      window.__ruvizWidgetResizeTest.dispatchGesture({
        dx: -2000,
        dy: 10,
        pointerId: 4,
        ctrlKey: true,
      });
    });

    await expect
      .poll(async () => (await viewport.boundingBox())?.height ?? 0)
      .toBeLessThan(lockedBox.height - 200);

    const minLockedBox = await viewport.boundingBox();
    expect(minLockedBox).not.toBeNull();
    const minLockedHostBox = await widgetHost.boundingBox();
    const minLockedShellBox = await widgetShell.boundingBox();
    expect(minLockedHostBox).not.toBeNull();
    expect(minLockedShellBox).not.toBeNull();
    const minLockedRatio = lockedBox.width / lockedBox.height;
    const expectedMinWidth = Math.max(220, 160 * minLockedRatio);
    expect(minLockedBox.height).toBeCloseTo(expectedMinWidth / minLockedRatio, 0);
    expect(minLockedBox.width).toBeCloseTo(expectedMinWidth, 0);
    expect(minLockedHostBox.width).toBeCloseTo(minLockedBox.width, 0);
    expect(minLockedShellBox.width).toBeCloseTo(minLockedBox.width, 0);
    expect(Math.abs(minLockedBox.width / minLockedBox.height - minLockedRatio)).toBeLessThan(0.02);
  } finally {
    await page.evaluate(() => {
      window.__ruvizWidgetResizeTest?.cleanup?.();
      delete window.__ruvizWidgetResizeTest;
    });
  }

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test("python widget bundle uses a right-click export menu without breaking zoom", async ({
  page,
}) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  await page.evaluate(async (widgetSource) => {
    const demo = window.__ruvizDemo;
    if (!demo?.sdk) {
      throw new Error("SDK test hooks are unavailable");
    }

    const snapshot = demo.sdk
      .createPlot()
      .setSizePx(640, 360)
      .setTitle("widget export menu")
      .setXLabel("x")
      .setYLabel("y")
      .addLine({
        x: Array.from({ length: 120 }, (_, index) => index / 8),
        y: Array.from({ length: 120 }, (_, index) => Math.sin(index / 8)),
      })
      .toSnapshot();

    const model = {
      snapshot,
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on() {},
      off() {},
    };

    const mount = document.createElement("div");
    mount.id = "python-widget-context-menu-host";
    mount.style.width = "640px";
    document.body.appendChild(mount);

    const downloads = [];
    const originalClick = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function click() {
      downloads.push({ download: this.download, href: this.href });
    };

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));
    const mod = await import(moduleUrl);
    const cleanup = mod.default.render({ model, el: mount });

    window.__ruvizWidgetContextMenuTest = {
      downloads,
      cleanup: () => {
        HTMLAnchorElement.prototype.click = originalClick;
        if (typeof cleanup === "function") {
          cleanup();
        }
        mount.remove();
        URL.revokeObjectURL(moduleUrl);
      },
    };
  }, PYTHON_WIDGET_BUNDLE);

  try {
    const host = page.locator("#python-widget-context-menu-host");
    const canvas = host.locator("canvas");
    const menu = host.locator("[data-ruviz-widget-menu='true']");
    const savePng = host.locator("[data-ruviz-widget-menu-item='png']");
    const saveSvg = host.locator("[data-ruviz-widget-menu-item='svg']");

    await expect(host).not.toContainText("Download PNG");
    await expect(host).not.toContainText("Download SVG");
    await expect(menu).toBeHidden();

    await canvas.click({ button: "right", position: { x: 140, y: 100 } });
    await expect(menu).toBeVisible();
    await expect(savePng).toBeVisible();
    await expect(saveSvg).toBeVisible();

    await page.mouse.click(8, 8);
    await expect(menu).toBeHidden();

    await canvas.click({ button: "right", position: { x: 160, y: 120 } });
    await expect(menu).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(menu).toBeHidden();

    await canvas.click({ button: "right", position: { x: 180, y: 130 } });
    await savePng.click();
    await page.waitForFunction(
      () =>
        window.__ruvizWidgetContextMenuTest?.downloads?.some(
          (entry) => entry.download === "ruviz.png",
        ) ?? false,
    );
    await expect(menu).toBeHidden();

    await canvas.click({ button: "right", position: { x: 200, y: 145 } });
    await saveSvg.click();
    await page.waitForFunction(
      () =>
        window.__ruvizWidgetContextMenuTest?.downloads?.some(
          (entry) => entry.download === "ruviz.svg",
        ) ?? false,
    );

    const beforeZoom = await canvas.screenshot();
    const box = await canvas.boundingBox();
    expect(box).not.toBeNull();

    await page.mouse.move(box.x + box.width * 0.32, box.y + box.height * 0.24);
    await page.mouse.down({ button: "right" });
    await page.mouse.move(box.x + box.width * 0.7, box.y + box.height * 0.48);
    await page.mouse.up({ button: "right" });

    await expect(menu).toBeHidden();
    const afterZoom = await canvas.screenshot();
    expect(beforeZoom.equals(afterZoom)).toBeFalsy();

    const downloads = await page.evaluate(
      () => window.__ruvizWidgetContextMenuTest?.downloads?.map((entry) => entry.download) ?? [],
    );
    expect(downloads).toEqual(["ruviz.png", "ruviz.svg"]);
  } finally {
    await page.evaluate(() => {
      window.__ruvizWidgetContextMenuTest?.cleanup?.();
      delete window.__ruvizWidgetContextMenuTest;
    });
  }

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test("python widget bundle handles a single-point sine signal snapshot", async ({ page }) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  const result = await page.evaluate(async (widgetSource) => {
    const model = {
      snapshot: {
        sizePx: [480, 320],
        title: "single-point sine signal",
        xLabel: "x",
        yLabel: "y",
        series: [
          {
            kind: "line",
            x: { kind: "static", values: [0] },
            y: {
              kind: "sine-signal",
              options: {
                points: 1,
                domainStart: 0,
                domainEnd: 0,
                amplitude: 1,
                cycles: 1,
                phaseVelocity: 0,
                phaseOffset: 0,
                verticalOffset: 0,
              },
            },
          },
        ],
      },
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on() {},
      off() {},
    };

    const waitForNextPaint = () =>
      new Promise((resolve) => {
        requestAnimationFrame(() => {
          requestAnimationFrame(resolve);
        });
      });

    const waitForCanvasChange = async (canvas) => {
      for (let attempt = 0; attempt < 120; attempt += 1) {
        await waitForNextPaint();
        if (getComputedStyle(canvas).visibility !== "visible") continue;
        const currentData = canvas.toDataURL("image/png");
        const blankCanvas = document.createElement("canvas");
        blankCanvas.width = canvas.width;
        blankCanvas.height = canvas.height;
        if (currentData !== blankCanvas.toDataURL("image/png")) {
          return currentData;
        }
      }

      throw new Error("widget canvas did not render");
    };

    const mount = document.createElement("div");
    document.body.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));

    try {
      const mod = await import(moduleUrl);
      const cleanup = mod.default.render({ model, el: mount });
      const canvas = mount.querySelector("canvas");
      if (!(canvas instanceof HTMLCanvasElement)) {
        throw new Error("widget bundle did not create a canvas");
      }

      const image = await waitForCanvasChange(canvas);

      if (typeof cleanup === "function") {
        cleanup();
      }

      mount.remove();
      return { imageLength: image.length };
    } finally {
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
  expect(result.imageLength).toBeGreaterThan(0);
});

test("python widget bundle applies per-series style and plot-level settings", async ({ page }) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  const result = await page.evaluate(async (widgetSource) => {
    const x = [0, 1, 2, 3, 4];
    const y = [0.2, 1.1, 0.7, 1.8, 1.2];
    const buildSnapshot = (series, plotSettings) => ({
      sizePx: [480, 320],
      title: "styled widget",
      xLabel: "x",
      yLabel: "y",
      series: [
        {
          kind: "line",
          x: { kind: "static", values: x },
          y: { kind: "static", values: y },
          ...series,
        },
      ],
      ...plotSettings,
    });

    // No schemaVersion and no style: the shape older ruviz-py versions emit.
    const legacySnapshot = buildSnapshot({}, {});
    const styledSnapshot = buildSnapshot(
      {
        style: {
          label: "Revenue",
          color: "#2563eb",
          alpha: 0.6,
          width: 3.5,
          linestyle: "dashed",
          marker: "square",
          markerSize: 9,
        },
      },
      {
        schemaVersion: 1,
        legend: "upper_left",
        grid: false,
        xLim: [-1, 6],
        yLim: [0, 4],
        xScale: ["linear"],
        yScale: ["symlog", 1],
      },
    );
    // Unknown keys from a future ruviz-py must not break the render, including
    // unknown per-series style keys and an unknown theme name.
    const futureSnapshot = buildSnapshot(
      { unknownSeriesKey: "ignored", style: { futureStyle: "ignored" } },
      { schemaVersion: 99, unknownPlotKey: true, theme: "future-theme" },
    );

    const listeners = new Map();
    const model = {
      snapshot: legacySnapshot,
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on(name, callback) {
        const callbacks = listeners.get(name) ?? [];
        callbacks.push(callback);
        listeners.set(name, callbacks);
      },
      off(name, callback) {
        listeners.set(
          name,
          (listeners.get(name) ?? []).filter((entry) => entry !== callback),
        );
      },
      setSnapshot(snapshot) {
        this.snapshot = snapshot;
        for (const callback of listeners.get("change:snapshot") ?? []) {
          callback();
        }
      },
    };

    const waitForNextPaint = () =>
      new Promise((resolve) => {
        requestAnimationFrame(() => {
          requestAnimationFrame(resolve);
        });
      });

    const waitForCanvasChange = async (canvas, previousData) => {
      for (let attempt = 0; attempt < 120; attempt += 1) {
        await waitForNextPaint();
        if (getComputedStyle(canvas).visibility !== "visible") continue;
        const currentData = canvas.toDataURL("image/png");

        if (previousData === undefined) {
          const blankCanvas = document.createElement("canvas");
          blankCanvas.width = canvas.width;
          blankCanvas.height = canvas.height;
          if (currentData !== blankCanvas.toDataURL("image/png")) {
            return currentData;
          }
          continue;
        }

        if (currentData !== previousData) {
          return currentData;
        }
      }

      throw new Error("widget canvas did not update");
    };

    const mount = document.createElement("div");
    document.body.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));

    try {
      const mod = await import(moduleUrl);
      const cleanup = mod.default.render({ model, el: mount });
      const canvas = mount.querySelector("canvas");
      if (!(canvas instanceof HTMLCanvasElement)) {
        throw new Error("widget bundle did not create a canvas");
      }

      const legacyImage = await waitForCanvasChange(canvas);
      model.setSnapshot(styledSnapshot);
      const styledImage = await waitForCanvasChange(canvas, legacyImage);
      model.setSnapshot(futureSnapshot);
      const futureImage = await waitForCanvasChange(canvas, styledImage);

      if (typeof cleanup === "function") {
        cleanup();
      }

      mount.remove();
      return { legacyImage, styledImage, futureImage };
    } finally {
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
  expect(result.styledImage).not.toEqual(result.legacyImage);
  expect(result.futureImage).toEqual(result.legacyImage);
});

test("python widget bundle renders representative large snapshots without blacking out", async ({
  page,
}) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  const result = await page.evaluate(async (widgetSource) => {
    const demo = window.__ruvizDemo;
    if (!demo?.sdk) {
      throw new Error("SDK test hooks are unavailable");
    }

    const waitForNextPaint = () =>
      new Promise((resolve) => {
        requestAnimationFrame(() => {
          requestAnimationFrame(resolve);
        });
      });

    const waitForCanvasChange = async (canvas, previousData) => {
      for (let attempt = 0; attempt < 180; attempt += 1) {
        await waitForNextPaint();
        if (getComputedStyle(canvas).visibility !== "visible") continue;
        const currentData = canvas.toDataURL("image/png");
        if (previousData === undefined) {
          const blankCanvas = document.createElement("canvas");
          blankCanvas.width = canvas.width;
          blankCanvas.height = canvas.height;
          if (currentData !== blankCanvas.toDataURL("image/png")) {
            return currentData;
          }
          continue;
        }
        if (currentData !== previousData) {
          return currentData;
        }
      }

      throw new Error("widget canvas did not update for large snapshot");
    };

    const analyzeCanvas = (canvas) => {
      const context = canvas.getContext("2d");
      if (!context) {
        throw new Error("widget canvas context is unavailable");
      }
      const { data } = context.getImageData(0, 0, canvas.width, canvas.height);
      const total = data.length / 4;
      let dark = 0;
      let ink = 0;
      for (let index = 0; index < data.length; index += 4) {
        const r = data[index];
        const g = data[index + 1];
        const b = data[index + 2];
        const a = data[index + 3];
        if (r < 32 && g < 32 && b < 32) {
          dark += 1;
        }
        if (a > 0 && (r < 248 || g < 248 || b < 248)) {
          ink += 1;
        }
      }
      return {
        darkFraction: dark / total,
        inkFraction: ink / total,
      };
    };

    const x = Array.from({ length: 100_000 }, (_, index) => index * 0.0001);
    const lineY = x.map((value) => Math.sin(value) + 0.2 * Math.cos(value * 3.0));
    const heatmap = Array.from({ length: 320 }, (_, rowIndex) => {
      const y = -1 + (2 * rowIndex) / 319;
      return Array.from({ length: 320 }, (_, colIndex) => {
        const xValue = -1 + (2 * colIndex) / 319;
        const ridge = Math.exp(-(((xValue - 0.25) ** 2 + (y + 0.1) ** 2) * 9.0));
        const waves = 0.35 * Math.sin(xValue * 8.0) * Math.cos(y * 6.0);
        return ridge + waves;
      });
    });
    const categories = Array.from({ length: 20_000 }, (_, index) => `c${index}`);
    const barValues = Array.from(
      { length: 20_000 },
      (_, index) => 1 + 0.45 * Math.sin(index * 0.001) + 0.1 * Math.cos(index * 0.004),
    );

    const snapshots = [
      {
        slug: "line",
        snapshot: demo.sdk
          .createPlot()
          .setSizePx(320, 200)
          .setTicks(false)
          .setTitle("large widget line")
          .addLine({ x, y: lineY })
          .toSnapshot(),
      },
      {
        slug: "heatmap",
        snapshot: demo.sdk
          .createPlot()
          .setSizePx(320, 200)
          .setTicks(false)
          .setTitle("large widget heatmap")
          .heatmap(heatmap)
          .toSnapshot(),
      },
      {
        slug: "bar",
        snapshot: demo.sdk
          .createPlot()
          .setSizePx(320, 200)
          .setTicks(false)
          .setTitle("large widget bar")
          .bar({ categories, values: barValues })
          .toSnapshot(),
      },
    ];

    const listeners = new Map();
    const model = {
      snapshot: snapshots[0].snapshot,
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on(name, callback) {
        const callbacks = listeners.get(name) ?? [];
        callbacks.push(callback);
        listeners.set(name, callbacks);
      },
      off(name, callback) {
        const callbacks = listeners.get(name);
        if (!callbacks) {
          return;
        }
        listeners.set(
          name,
          callbacks.filter((registered) => registered !== callback),
        );
      },
      setSnapshot(snapshot) {
        this.snapshot = snapshot;
        for (const callback of listeners.get("change:snapshot") ?? []) {
          callback();
        }
      },
    };

    const mount = document.createElement("div");
    mount.id = "python-widget-large-snapshots-host";
    mount.style.width = "720px";
    document.body.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));

    try {
      const mod = await import(moduleUrl);
      const cleanup = mod.default.render({ model, el: mount });
      const canvas = mount.querySelector("canvas");
      const viewport = mount.querySelector("[data-ruviz-widget-viewport='true']");
      if (!(canvas instanceof HTMLCanvasElement)) {
        throw new Error("widget bundle did not create a canvas");
      }
      if (!(viewport instanceof HTMLDivElement)) {
        throw new Error("widget bundle did not create a viewport");
      }

      const metrics = [];
      let previousImage;
      for (const entry of snapshots) {
        if (entry !== snapshots[0]) {
          model.setSnapshot(entry.snapshot);
        }
        previousImage = await waitForCanvasChange(canvas, previousImage);
        metrics.push({
          slug: entry.slug,
          ...analyzeCanvas(canvas),
          width: viewport.getBoundingClientRect().width,
          height: viewport.getBoundingClientRect().height,
        });
      }

      if (typeof cleanup === "function") {
        cleanup();
      }
      mount.remove();
      return metrics;
    } finally {
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);

  for (const entry of result) {
    expect(entry.width, `${entry.slug} widget width`).toBeCloseTo(320, 0);
    expect(entry.height, `${entry.slug} widget height`).toBeCloseTo(200, 0);
    expect(entry.darkFraction, `${entry.slug} widget should not black out`).toBeLessThan(0.8);
    expect(
      entry.inkFraction,
      `${entry.slug} widget should contain visible plot ink`,
    ).toBeGreaterThan(0.001);
  }
});

test("png and svg exports work for the demo panels", async ({ page }) => {
  await waitForDemoReady(page);

  const mainDownload = page.waitForEvent("download");
  await page.locator("#main-export").click();
  expect((await mainDownload).suggestedFilename()).toBe("ruviz-main-thread.png");

  const mainSvgDownload = page.waitForEvent("download");
  await page.locator("#main-export-svg").click();
  expect((await mainSvgDownload).suggestedFilename()).toBe("ruviz-main-thread.svg");

  const workerStatus = (await page.locator("#worker-status").textContent()) || "";
  if (workerStatus.includes("ready")) {
    const workerDownload = page.waitForEvent("download");
    await page.locator("#worker-export").click();
    expect((await workerDownload).suggestedFilename()).toBe("ruviz-offscreen.png");

    const workerSvgDownload = page.waitForEvent("download");
    await page.locator("#worker-export-svg").click();
    expect((await workerSvgDownload).suggestedFilename()).toBe("ruviz-offscreen.svg");
  }

  const temporalDownload = page.waitForEvent("download");
  await page.locator("#temporal-export").click();
  expect((await temporalDownload).suggestedFilename()).toBe("ruviz-temporal.png");

  const observableDownload = page.waitForEvent("download");
  await page.locator("#observable-export").click();
  expect((await observableDownload).suggestedFilename()).toBe("ruviz-observable.png");

  const directPngDownload = page.waitForEvent("download");
  await page.locator("#export-direct-png").click();
  expect((await directPngDownload).suggestedFilename()).toBe("ruviz-direct-export.png");

  const directSvgDownload = page.waitForEvent("download");
  await page.locator("#export-direct-svg").click();
  expect((await directSvgDownload).suggestedFilename()).toBe("ruviz-direct-export.svg");
});

test("direct exports match snapshot and canvas-session exports", async ({ page }) => {
  await waitForDemoReady(page);

  const result = await page.evaluate(async () => {
    const demo = window.__ruvizDemo;
    if (!demo?.sdk) {
      throw new Error("SDK test hooks are unavailable");
    }

    const { createCanvasSession, createPlot, createPlotFromSnapshot } = demo.sdk;

    const sameBytes = (left, right) => {
      if (left.length !== right.length) {
        return {
          equal: false,
          reason: `length mismatch (${left.length} !== ${right.length})`,
        };
      }

      for (let index = 0; index < left.length; index += 1) {
        if (left[index] !== right[index]) {
          return {
            equal: false,
            reason: `first diff at byte ${index} (${left[index]} !== ${right[index]})`,
          };
        }
      }

      return { equal: true };
    };

    const createHiddenCanvas = () => {
      const canvas = document.createElement("canvas");
      canvas.width = 640;
      canvas.height = 320;
      canvas.style.cssText = [
        "position: fixed",
        "left: -10000px",
        "top: -10000px",
        "width: 640px",
        "height: 320px",
      ].join(";");
      document.body.appendChild(canvas);
      return canvas;
    };

    const cases = [
      {
        slug: "line-scatter",
        plot: createPlot()
          .sizePx(640, 320)
          .title("Parity Line + Scatter")
          .xlabel("x")
          .ylabel("y")
          .line({ x: [0, 1, 2, 3], y: [0.2, 1.0, 0.7, 1.5] })
          .scatter({ x: [0, 1, 2, 3], y: [0.3, 0.9, 0.8, 1.3] }),
      },
      {
        slug: "bar",
        plot: createPlot()
          .sizePx(640, 320)
          .title("Parity Bar")
          .ylabel("score")
          .bar({
            categories: ["CPU", "SVG", "GPU", "WASM"],
            values: [3.8, 2.6, 4.4, 4.9],
          }),
      },
      {
        slug: "heatmap",
        plot: createPlot()
          .sizePx(640, 320)
          .theme("dark")
          .title("Parity Heatmap")
          .heatmap([
            [0.1, 0.4, 0.8],
            [0.3, 0.5, 0.7],
            [0.2, 0.6, 0.9],
          ]),
      },
      {
        slug: "radar-mixed-names",
        plot: createPlot()
          .sizePx(640, 320)
          .title("Parity Radar")
          .radar({
            labels: ["Speed", "Power", "Defense", "Magic"],
            series: [
              { name: "Named", values: [0.9, 0.7, 0.8, 0.6] },
              { values: [0.4, 0.6, 0.5, 0.7] },
            ],
          }),
      },
    ];

    const comparisons = [];

    for (const entry of cases) {
      const direct = await entry.plot.renderPng();
      const fromSnapshot = await createPlotFromSnapshot(entry.plot.toSnapshot()).renderPng();

      const canvas = createHiddenCanvas();
      const session = await createCanvasSession(canvas, {
        autoResize: false,
        bindInput: false,
      });
      await session.setPlot(entry.plot.clone());
      session.resize(640, 320, 1);
      session.render();
      const fromSession = await session.exportPng();
      session.dispose();
      canvas.remove();

      comparisons.push({
        slug: entry.slug,
        directVsSnapshot: sameBytes(direct, fromSnapshot),
        directVsSession: sameBytes(direct, fromSession),
      });
    }

    return comparisons;
  });

  for (const entry of result) {
    expect(
      entry.directVsSnapshot.equal,
      `${entry.slug}: ${entry.directVsSnapshot.reason || "snapshot mismatch"}`,
    ).toBeTruthy();
    expect(
      entry.directVsSession.equal,
      `${entry.slug}: ${entry.directVsSession.reason || "session mismatch"}`,
    ).toBeTruthy();
  }
});

test("snapshots keep unknown fields and never alias the caller's object", async ({ page }) => {
  await waitForDemoReady(page);

  const result = await page.evaluate(async () => {
    const { createPlotFromSnapshot } = window.__ruvizDemo.sdk;

    const snapshot = {
      schemaVersion: 99,
      sizePx: [320, 200],
      futurePlotKey: { nested: "plot" },
      series: [
        {
          kind: "line",
          futureSeriesKey: { nested: "series" },
          x: { kind: "static", values: [0, 1, 2], futureSourceKey: { nested: "source" } },
          y: { kind: "static", values: [0, 1, 0] },
        },
      ],
    };

    const builder = createPlotFromSnapshot(snapshot);
    const preserved = builder.toSnapshot();

    // Mutating the caller's snapshot afterwards must not reach the builder.
    snapshot.futurePlotKey.nested = "mutated";
    snapshot.series[0].futureSeriesKey.nested = "mutated";
    snapshot.series[0].x.futureSourceKey.nested = "mutated";
    snapshot.series[0].x.values[0] = 99;

    return { preserved, afterCallerMutation: builder.toSnapshot() };
  });

  expect(result.preserved.futurePlotKey).toEqual({ nested: "plot" });
  expect(result.preserved.series[0].futureSeriesKey).toEqual({ nested: "series" });
  expect(result.preserved.series[0].x.futureSourceKey).toEqual({ nested: "source" });
  expect(result.afterCallerMutation).toEqual(result.preserved);
});

test("annotations render, replay from snapshots, and degrade on bad entries", async ({ page }) => {
  await waitForDemoReady(page);

  const result = await page.evaluate(async () => {
    const { createPlot, createPlotFromSnapshot } = window.__ruvizDemo.sdk;

    const build = () =>
      createPlot()
        .sizePx(240, 180)
        .line({ x: [0, 1, 2, 3], y: [0, 2, 1, 3] });

    const bare = await build().renderPng();
    const annotated = build()
      .vline(1.5, { color: "red", linestyle: "solid" })
      .hline(2, { width: 2 })
      .annotateText(0.5, 2.5, "peak", { fontSize: 12 });
    const annotatedPng = await annotated.renderPng();
    const snapshot = annotated.toSnapshot();

    // Replaying the snapshot must reproduce the annotated render exactly —
    // this is the path the notebook widget takes.
    const replayed = await createPlotFromSnapshot(snapshot).renderPng();

    // A foreign snapshot with malformed annotation entries degrades: the
    // bad entries are skipped, the good one still renders, nothing throws.
    const damaged = structuredClone(snapshot);
    damaged.annotations = [
      { kind: "vline" },
      { kind: "vline", x: null },
      { kind: "text", x: 1, y: 1 },
      { kind: "from-the-future", x: 1 },
      // These pass the coordinate checks and fail inside the wasm style
      // parsers, exercising the try/catch itself.
      { kind: "vline", x: 1, style: { width: 0 } },
      { kind: "hline", y: 1, style: { color: "not-a-color" } },
      { kind: "text", x: 1, y: 1, text: "bad", style: { fontSize: -1 } },
      ...damaged.annotations,
    ];
    const degraded = await createPlotFromSnapshot(damaged).renderPng();

    // A non-array annotations container degrades like a missing field.
    const nonArray = structuredClone(snapshot);
    nonArray.annotations = {};
    const nonArrayPng = await createPlotFromSnapshot(nonArray).renderPng();

    // null style behaves like no style, as it does on every series method.
    const nullStyled = await build().vline(1.5, null).renderPng();
    const unstyled = await build().vline(1.5).renderPng();

    const bytesEqual = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);
    return {
      annotationsChangeOutput: !bytesEqual(annotatedPng, bare),
      replayMatches: bytesEqual(replayed, annotatedPng),
      degradedMatches: bytesEqual(degraded, annotatedPng),
      nonArrayDegrades: bytesEqual(nonArrayPng, bare),
      nullStyleMatchesUnstyled: bytesEqual(nullStyled, unstyled),
      emptyStyleOmitted: !("style" in build().vline(1.5, {}).toSnapshot().annotations[0]),
    };
  });

  expect(result.annotationsChangeOutput).toBe(true);
  expect(result.replayMatches).toBe(true);
  expect(result.degradedMatches).toBe(true);
  expect(result.nonArrayDegrades).toBe(true);
  expect(result.nullStyleMatchesUnstyled).toBe(true);
  expect(result.emptyStyleOmitted).toBe(true);
});

test("dpi scales the pixels exported from sizePx", async ({ page }) => {
  await waitForDemoReady(page);

  const result = await page.evaluate(async () => {
    const { createPlot, createPlotFromSnapshot } = window.__ruvizDemo.sdk;

    // PNG IHDR carries the dimensions as big-endian u32s at bytes 16..24.
    const pngSize = (bytes) => {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      return [view.getUint32(16), view.getUint32(20)];
    };

    const base = createPlot()
      .sizePx(200, 150)
      .line({ x: [0, 1, 2], y: [0, 1, 0] });
    const scaled = createPlot()
      .sizePx(200, 150)
      .dpi(200)
      .line({ x: [0, 1, 2], y: [0, 1, 0] });

    return {
      base: pngSize(await base.renderPng()),
      scaled: pngSize(await scaled.renderPng()),
      snapshotDpi: scaled.toSnapshot().dpi,
      fromSnapshot: pngSize(await createPlotFromSnapshot(scaled.toSnapshot()).renderPng()),
    };
  });

  expect(result.base).toEqual([200, 150]);
  expect(result.scaled).toEqual([400, 300]);
  expect(result.snapshotDpi).toBe(200);
  expect(result.fromSnapshot).toEqual([400, 300]);
});

test("the render path ignores unknown style keys but rejects wrong-kind ones", async ({ page }) => {
  await waitForDemoReady(page);

  const result = await page.evaluate(async () => {
    const { createPlotFromSnapshot } = window.__ruvizDemo.sdk;

    const lineWithStyle = (style) => ({
      sizePx: [320, 200],
      series: [
        {
          kind: "line",
          style,
          x: { kind: "static", values: [0, 1, 2] },
          y: { kind: "static", values: [0, 1, 0] },
        },
      ],
    });

    const plain = await createPlotFromSnapshot(lineWithStyle({})).renderPng();
    const future = await createPlotFromSnapshot(
      lineWithStyle({ futureStyle: "ignored" }),
    ).renderPng();

    let wrongKind = "no error";
    try {
      await createPlotFromSnapshot(lineWithStyle({ bins: 3 })).renderPng();
    } catch (error) {
      wrongKind = String(error);
    }

    return {
      unknownKeyIsIgnored: plain.length === future.length && plain.every((b, i) => b === future[i]),
      wrongKind,
    };
  });

  expect(result.unknownKeyIsIgnored).toBe(true);
  expect(result.wrongKind).toContain(
    "line does not support bins=; accepted: alpha, color, label, linestyle, marker, marker_size, width",
  );
});

test("the builder rejects unusable style and axis names at the call", async ({ page }) => {
  await waitForDemoReady(page);

  const messages = await page.evaluate(() => {
    const { createPlot } = window.__ruvizDemo.sdk;

    const xy = { x: [0, 1], y: [0, 1] };
    const cases = [
      () => createPlot().line({ ...xy, style: { color: "blu" } }),
      () => createPlot().line({ ...xy, style: { marker: "blob" } }),
      () => createPlot().line({ ...xy, style: { linestyle: "wavy" } }),
      () => createPlot().legend("nowhere"),
      () => createPlot().xscale("logarithmic"),
      () => createPlot().dpi(200.5),
    ];

    return cases.map((run) => {
      try {
        run();
        return "no error";
      } catch (error) {
        return error.message;
      }
    });
  });

  expect(messages).toEqual([
    "unsupported color 'blu'; expected a hex string like '#2563eb' or a named color such as red, green, blue, orange, purple, black, white, gray (did you mean 'blue'?)",
    "unsupported marker 'blob'; expected one of: circle, square, triangle, triangle-down, diamond, plus, cross, star, circle-open, square-open, triangle-open, diamond-open",
    "unsupported linestyle 'wavy'; expected one of: solid, dashed, dotted, dash-dot, dash-dot-dot",
    "unsupported legend position 'nowhere'; expected one of: best, upper_right, upper_left, lower_left, lower_right, right, center_left, center_right, lower_center, upper_center, center, outside_right, outside_left, outside_upper, outside_lower",
    "unsupported axis scale 'logarithmic'; expected one of: linear, log, symlog",
    "plot dpi must be an integer between 72 and 4294967295",
  ]);
});

test("series hit queries, legend clicks, and visibility toggling work", async ({ page }) => {
  await waitForDemoReady(page);

  const result = await page.evaluate(async () => {
    const session = window.__ruvizDemo.mainSession;
    const canvas = document.getElementById("main-canvas");

    const scan = (probe) => {
      for (let gy = 0.04; gy < 1; gy += 0.04) {
        for (let gx = 0.04; gx < 1; gx += 0.04) {
          const found = probe(canvas.width * gx, canvas.height * gy);
          if (found !== null) {
            return found;
          }
        }
      }
      return null;
    };

    const hit = scan((x, y) => session.hitAt(x, y));
    const entry = scan((x, y) => session.legendEntryAt(x, y));

    const bytesEqual = (left, right) =>
      left.length === right.length && left.every((value, index) => value === right[index]);
    const baseline = await session.exportPng();

    let hiddenState = null;
    let hiddenChanged = false;
    let restored = false;
    if (entry !== null) {
      session.setSeriesVisible(entry, false);
      hiddenState = session.seriesVisible(entry);
      hiddenChanged = !bytesEqual(await session.exportPng(), baseline);
      session.setSeriesVisible(entry, true);
      restored = bytesEqual(await session.exportPng(), baseline);
    }

    return {
      hit,
      entry,
      hiddenState,
      hiddenChanged,
      restored,
      count: session.seriesCount(),
      labels: [session.seriesLabel(0), session.seriesLabel(1)],
      outOfRange: session.setSeriesVisible(99, false),
    };
  });

  expect(result.count).toBe(2);
  expect(result.labels).toEqual(["wave", "markers"]);
  expect(result.hit).not.toBeNull();
  expect(["wave", "markers"]).toContain(result.hit.seriesLabel);
  expect(Number.isFinite(result.hit.dataX)).toBeTruthy();
  expect(Number.isFinite(result.hit.dataY)).toBeTruthy();
  expect(result.hit.distancePx).toBeGreaterThanOrEqual(0);
  expect(result.entry).not.toBeNull();
  expect(result.hiddenState).toBe(false);
  expect(result.hiddenChanged).toBeTruthy();
  expect(result.restored).toBeTruthy();
  expect(result.outOfRange).toBe(false);
});

test("the hover readout and legend click UI reflect session hits", async ({ page }) => {
  await waitForDemoReady(page);
  // Mouse coordinates do not auto-scroll like locator actions do.
  await page.locator("#main-canvas").scrollIntoViewIfNeeded();

  const probe = await page.evaluate(() => {
    const session = window.__ruvizDemo.mainSession;
    const canvas = document.getElementById("main-canvas");
    const rect = canvas.getBoundingClientRect();
    const toClient = (x, y) => ({
      x: rect.left + (x * rect.width) / canvas.width,
      y: rect.top + (y * rect.height) / canvas.height,
    });

    let hitPoint = null;
    let legendPoint = null;
    for (let gy = 0.04; gy < 1 && (!hitPoint || !legendPoint); gy += 0.04) {
      for (let gx = 0.04; gx < 1 && (!hitPoint || !legendPoint); gx += 0.04) {
        const x = canvas.width * gx;
        const y = canvas.height * gy;
        if (!hitPoint && session.hitAt(x, y)) {
          hitPoint = toClient(x, y);
        }
        if (!legendPoint && session.legendEntryAt(x, y) !== null) {
          legendPoint = toClient(x, y);
        }
      }
    }
    return { hitPoint, legendPoint };
  });

  expect(probe.hitPoint).not.toBeNull();
  expect(probe.legendPoint).not.toBeNull();

  await page.mouse.move(probe.hitPoint.x, probe.hitPoint.y);
  await expect(page.locator("#main-hit")).toContainText(/wave|markers/);

  await page.mouse.click(probe.legendPoint.x, probe.legendPoint.y);
  await expect(page.locator("#main-hit")).toContainText("hidden");
  await page.mouse.click(probe.legendPoint.x, probe.legendPoint.y);
  await expect(page.locator("#main-hit")).toContainText("shown");
});

test("worker sessions answer hit and visibility queries asynchronously", async ({ page }) => {
  await waitForDemoReady(page);

  const result = await page.evaluate(async () => {
    const session = window.__ruvizDemo.workerSession;
    const canvas = document.getElementById("worker-canvas");

    const count = await session.seriesCount();
    let hit = null;
    for (let gy = 0.05; gy < 1 && !hit; gy += 0.05) {
      for (let gx = 0.05; gx < 1 && !hit; gx += 0.05) {
        hit = await session.hitAt(canvas.width * gx, canvas.height * gy);
      }
    }

    const bytesEqual = (left, right) =>
      left.length === right.length && left.every((value, index) => value === right[index]);
    const baseline = await session.exportPng();
    const accepted = await session.setSeriesVisible(0, false);
    const hiddenVisible = await session.seriesVisible(0);
    const hiddenChanged = !bytesEqual(await session.exportPng(), baseline);
    await session.setSeriesVisible(0, true);
    const restored = bytesEqual(await session.exportPng(), baseline);

    return { mode: session.mode, count, hit, accepted, hiddenVisible, hiddenChanged, restored };
  });

  expect(result.count).toBe(2);
  expect(result.hit).not.toBeNull();
  expect(Number.isFinite(result.hit.dataX)).toBeTruthy();
  expect(result.accepted).toBe(true);
  expect(result.hiddenVisible).toBe(false);
  expect(result.hiddenChanged).toBeTruthy();
  expect(result.restored).toBeTruthy();
});

test("keyboard series controls and explicit detach preserve the session lifecycle", async ({
  page,
}) => {
  await waitForDemoReady(page);
  await expect(page.locator("#main-canvas")).toHaveAccessibleName("Explore data");
  await expect(page.locator("#temporal-canvas")).toHaveAccessibleName("Play a signal");
  const wave = page.getByRole("checkbox", { name: "wave", exact: true });
  await wave.focus();
  await page.keyboard.press("Space");
  expect(await page.evaluate(() => window.__ruvizDemo.mainSession.seriesVisible(0))).toBe(false);
  await page.keyboard.press("Space");
  expect(await page.evaluate(() => window.__ruvizDemo.mainSession.seriesVisible(0))).toBe(true);
  await page.locator("#main-destroy").click();
  await expect(page.locator("#main-reset")).toBeDisabled();
  await expect(page.locator("#main-zoom-in")).toBeDisabled();
  await page.locator("#main-reattach").click();
  await expect(page.locator("#main-reset")).toBeEnabled();
  await expect(page.getByRole("checkbox", { name: "wave", exact: true })).toBeChecked();
  const before = await page.locator("#main-canvas").screenshot();
  await page.locator("#main-zoom-in").focus();
  await page.keyboard.press("Enter");
  const after = await page.locator("#main-canvas").screenshot();
  expect(after.equals(before)).toBe(false);
});

test("python widget bundle preserves physical sizeIn aspect ratio and precedence", async ({
  page,
}) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  const result = await page.evaluate(async (widgetSource) => {
    const buildSnapshot = (overrides) => ({
      title: "physical size widget",
      xLabel: "x",
      yLabel: "y",
      series: [
        {
          kind: "line",
          x: { kind: "static", values: [0, 1, 2, 3] },
          y: { kind: "static", values: [0, 1, 0.5, 1.5] },
        },
      ],
      ...overrides,
    });

    const listeners = new Map();
    const model = {
      snapshot: buildSnapshot({ sizeIn: [8, 3], dpi: 100 }),
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on(name, callback) {
        const callbacks = listeners.get(name) ?? [];
        callbacks.push(callback);
        listeners.set(name, callbacks);
      },
      off(name, callback) {
        listeners.set(
          name,
          (listeners.get(name) ?? []).filter((entry) => entry !== callback),
        );
      },
      setSnapshot(snapshot) {
        this.snapshot = snapshot;
        for (const callback of listeners.get("change:snapshot") ?? []) {
          callback();
        }
      },
    };

    const waitForElementBox = async (element, expectedWidth, expectedHeight) => {
      for (let attempt = 0; attempt < 60; attempt += 1) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
        const rect = element.getBoundingClientRect();
        if (
          Math.abs(rect.width - expectedWidth) <= 1.5 &&
          Math.abs(rect.height - expectedHeight) <= 1.5
        ) {
          return { width: rect.width, height: rect.height };
        }
      }
      const rect = element.getBoundingClientRect();
      return { width: rect.width, height: rect.height };
    };

    const frame = document.createElement("div");
    frame.style.width = "1000px";
    document.body.appendChild(frame);

    const mount = document.createElement("div");
    frame.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));
    try {
      const mod = await import(moduleUrl);
      const cleanup = mod.default.render({ model, el: mount });
      const viewport = mount.querySelector("[data-ruviz-widget-viewport='true']");
      if (!(viewport instanceof HTMLDivElement)) {
        throw new Error("widget bundle did not create a viewport");
      }

      const physicalBox = await waitForElementBox(viewport, 800, 300);

      frame.style.width = "600px";
      const cappedBox = await waitForElementBox(viewport, 600, 225);

      frame.style.width = "1000px";
      model.setSnapshot(buildSnapshot({ sizePx: [400, 400], sizeIn: [6, 2], dpi: 300 }));
      const precedenceBox = await waitForElementBox(viewport, 600, 200);

      const handle = mount.querySelector("[data-ruviz-widget-resize-handle='true']");
      if (!(handle instanceof HTMLElement)) {
        throw new Error("widget bundle did not create a resize handle");
      }
      handle.focus();
      handle.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
      const overrideBox = await waitForElementBox(viewport, 624, 200);

      if (typeof cleanup === "function") {
        cleanup();
      }
      frame.remove();
      return { physicalBox, cappedBox, precedenceBox, overrideBox };
    } finally {
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
  expect(result.physicalBox.width).toBeCloseTo(800, 0);
  expect(result.physicalBox.height).toBeCloseTo(300, 0);
  expect(result.cappedBox.width).toBeCloseTo(600, 0);
  expect(result.cappedBox.height).toBeCloseTo(225, 0);
  expect(result.precedenceBox.width).toBeCloseTo(600, 0);
  expect(result.precedenceBox.height).toBeCloseTo(200, 0);
  expect(result.overrideBox.width).toBeCloseTo(624, 0);
  expect(result.overrideBox.height).toBeCloseTo(200, 0);
});

test("python widget bundle scopes surface styles in dark notebooks and restores on unmount", async ({
  page,
}) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  const result = await page.evaluate(async (widgetSource) => {
    const snapshot = {
      sizePx: [400, 240],
      title: "dark notebook widget",
      series: [
        {
          kind: "line",
          x: { kind: "static", values: [0, 1, 2] },
          y: { kind: "static", values: [0, 1, 0] },
        },
      ],
    };
    const model = {
      snapshot,
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on() {},
      off() {},
    };

    const previousBodyBg = document.body.style.backgroundColor;
    document.body.style.backgroundColor = "rgb(17, 24, 39)";

    const notebook = document.createElement("div");
    notebook.style.backgroundColor = "rgb(17, 24, 39)";
    notebook.style.color = "rgb(248, 250, 252)";
    notebook.style.padding = "12px";

    const siblingOutput = document.createElement("div");
    siblingOutput.textContent = "Other notebook output";
    siblingOutput.style.backgroundColor = "rgb(30, 41, 59)";

    const cellWrapper = document.createElement("div");
    cellWrapper.style.backgroundColor = "rgb(255, 255, 255)";
    const mount = document.createElement("div");
    cellWrapper.appendChild(mount);
    notebook.append(siblingOutput, cellWrapper);
    document.body.appendChild(notebook);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));
    try {
      const mod = await import(moduleUrl);
      const cleanup = mod.default.render({ model, el: mount });

      const mountedBodyBg = getComputedStyle(document.body).backgroundColor;
      const mountedNotebookBg = getComputedStyle(notebook).backgroundColor;
      const mountedSiblingBg = getComputedStyle(siblingOutput).backgroundColor;
      const mountedCellBg = getComputedStyle(cellWrapper).backgroundColor;
      const documentStylePresentInShared = Boolean(
        document.getElementById("ruviz-widget-document-surface-style"),
      );

      cleanup();

      const unmountedBodyBg = getComputedStyle(document.body).backgroundColor;
      const unmountedCellBg = getComputedStyle(cellWrapper).backgroundColor;
      const hostAttrAfterCleanup = mount.getAttribute("data-ruviz-widget-host");
      const shellAttrAfterCleanup = cellWrapper.getAttribute("data-ruviz-widget-shell");
      const remainingChildren = mount.childElementCount;
      const scopedStyleAfterCleanup = Boolean(
        document.getElementById("ruviz-widget-surface-style"),
      );

      // Verify isolated iframe host does get document-level transparency and cleans it up.
      const iframe = document.createElement("iframe");
      iframe.style.width = "500px";
      iframe.style.height = "320px";
      document.body.appendChild(iframe);
      const iframeDoc = iframe.contentDocument;
      iframeDoc.body.style.backgroundColor = "rgb(255, 255, 255)";
      const iframeMount = iframeDoc.createElement("div");
      iframeDoc.body.appendChild(iframeMount);
      const iframeCleanup = mod.default.render({ model, el: iframeMount });
      const iframeBodyWhileMounted = iframe.contentWindow.getComputedStyle(
        iframeDoc.body,
      ).backgroundColor;
      const iframeDocStyleWhileMounted = Boolean(
        iframeDoc.getElementById("ruviz-widget-document-surface-style"),
      );
      iframeCleanup();
      const iframeBodyAfterUnmount = iframe.contentWindow.getComputedStyle(
        iframeDoc.body,
      ).backgroundColor;
      const iframeDocStyleAfterUnmount = Boolean(
        iframeDoc.getElementById("ruviz-widget-document-surface-style"),
      );

      iframe.remove();
      notebook.remove();
      document.body.style.backgroundColor = previousBodyBg;

      return {
        mountedBodyBg,
        mountedNotebookBg,
        mountedSiblingBg,
        mountedCellBg,
        documentStylePresentInShared,
        unmountedBodyBg,
        unmountedCellBg,
        hostAttrAfterCleanup,
        shellAttrAfterCleanup,
        remainingChildren,
        scopedStyleAfterCleanup,
        iframeBodyWhileMounted,
        iframeDocStyleWhileMounted,
        iframeBodyAfterUnmount,
        iframeDocStyleAfterUnmount,
      };
    } finally {
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
  expect(result.mountedBodyBg).toBe("rgb(17, 24, 39)");
  expect(result.mountedNotebookBg).toBe("rgb(17, 24, 39)");
  expect(result.mountedSiblingBg).toBe("rgb(30, 41, 59)");
  expect(result.mountedCellBg).toContain("0, 0, 0, 0");
  expect(result.documentStylePresentInShared).toBe(false);
  expect(result.unmountedBodyBg).toBe("rgb(17, 24, 39)");
  expect(result.unmountedCellBg).toBe("rgb(255, 255, 255)");
  expect(result.hostAttrAfterCleanup).toBeNull();
  expect(result.shellAttrAfterCleanup).toBeNull();
  expect(result.remainingChildren).toBe(0);
  expect(result.scopedStyleAfterCleanup).toBe(false);
  expect(result.iframeDocStyleWhileMounted).toBe(true);
  expect(result.iframeBodyWhileMounted).toContain("0, 0, 0, 0");
  expect(result.iframeDocStyleAfterUnmount).toBe(false);
  expect(result.iframeBodyAfterUnmount).toBe("rgb(255, 255, 255)");
});

test("python widget bundle supports keyboard actions, reset view, canvas label, and keyboard resize", async ({
  page,
}) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  await page.evaluate(async (widgetSource) => {
    const buildSnapshot = (title, values) => ({
      sizePx: [480, 300],
      title,
      xLabel: "x",
      yLabel: "y",
      series: [
        {
          kind: "line",
          x: { kind: "static", values: values.map((_, index) => index) },
          y: { kind: "static", values },
        },
      ],
    });

    const listeners = new Map();
    const model = {
      snapshot: buildSnapshot("Keyboard Accessible Plot", [0.1, 0.9, 0.2, 1.1, 0.4]),
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on(name, callback) {
        const callbacks = listeners.get(name) ?? [];
        callbacks.push(callback);
        listeners.set(name, callbacks);
      },
      off(name, callback) {
        listeners.set(
          name,
          (listeners.get(name) ?? []).filter((entry) => entry !== callback),
        );
      },
      setSnapshot(snapshot) {
        this.snapshot = snapshot;
        for (const callback of listeners.get("change:snapshot") ?? []) {
          callback();
        }
      },
    };

    const mount = document.createElement("div");
    mount.id = "python-widget-keyboard-host";
    mount.style.width = "720px";
    document.body.appendChild(mount);

    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));
    const mod = await import(moduleUrl);
    const cleanup = mod.default.render({ model, el: mount });

    window.__ruvizWidgetKeyboardTest = {
      model,
      buildSnapshot,
      cleanup: () => {
        if (typeof cleanup === "function") {
          cleanup();
        }
        mount.remove();
        URL.revokeObjectURL(moduleUrl);
      },
    };
  }, PYTHON_WIDGET_BUNDLE);

  try {
    const host = page.locator("#python-widget-keyboard-host");
    const canvas = host.locator("canvas");
    const viewport = host.locator("[data-ruviz-widget-viewport='true']");
    const actionsButton = host.locator("[data-ruviz-widget-actions-button='true']");
    const resizeHandle = host.locator("[data-ruviz-widget-resize-handle='true']");
    const menu = host.locator("[data-ruviz-widget-menu='true']");
    const resetItem = host.locator("[data-ruviz-widget-menu-item='reset']");

    await expect(canvas).toHaveAccessibleName("Keyboard Accessible Plot");
    await expect(actionsButton).toBeVisible();
    await expect(menu).toBeHidden();

    // Wait for initial paint.
    await expect
      .poll(async () =>
        page.evaluate(() => {
          const el = document.querySelector("#python-widget-keyboard-host canvas");
          if (!(el instanceof HTMLCanvasElement)) return false;
          const blank = document.createElement("canvas");
          blank.width = el.width;
          blank.height = el.height;
          return el.toDataURL("image/png") !== blank.toDataURL("image/png");
        }),
      )
      .toBe(true);

    const initialImage = await canvas.screenshot();

    // Open menu via keyboard on the Actions button, navigate, and Escape restores focus.
    await actionsButton.focus();
    await page.keyboard.press("Enter");
    await expect(menu).toBeVisible();
    await expect(actionsButton).toHaveAttribute("aria-expanded", "true");
    await page.keyboard.press("Escape");
    await expect(menu).toBeHidden();
    await expect(actionsButton).toBeFocused();

    // Zoom with wheel, verify canvas changes, then reset via keyboard Actions menu.
    const box = await canvas.boundingBox();
    expect(box).not.toBeNull();
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
    await page.mouse.wheel(0, -480);

    await expect.poll(async () => !(await canvas.screenshot()).equals(initialImage)).toBe(true);

    // Data-only refresh preserves the customized zoomed view.
    const zoomedBeforeRefresh = await canvas.screenshot();
    await page.evaluate(() => {
      const hook = window.__ruvizWidgetKeyboardTest;
      hook.model.setSnapshot(
        hook.buildSnapshot("Keyboard Accessible Plot", [0.2, 0.8, 0.35, 1.0, 0.5]),
      );
    });
    await expect
      .poll(async () => !(await canvas.screenshot()).equals(zoomedBeforeRefresh))
      .toBe(true);
    const zoomedAfterRefresh = await canvas.screenshot();

    // Reset view through keyboard-only menu interaction.
    await actionsButton.focus();
    await page.keyboard.press("ArrowUp");
    await expect(menu).toBeVisible();
    await expect(resetItem).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(menu).toBeHidden();
    await expect(actionsButton).toBeFocused();

    await expect
      .poll(async () => !(await canvas.screenshot()).equals(zoomedAfterRefresh))
      .toBe(true);

    // Keyboard resizing on the focusable resize handle (freeform, Shift-locked, and reset with 0).
    const beforeResize = await viewport.boundingBox();
    await resizeHandle.focus();
    await page.keyboard.press("ArrowRight");
    await expect
      .poll(async () => (await viewport.boundingBox())?.width ?? 0)
      .toBeCloseTo(beforeResize.width + 24, 0);

    const afterFreeform = await viewport.boundingBox();
    const ratioBeforeLock = afterFreeform.width / afterFreeform.height;
    await page.keyboard.press("Shift+ArrowRight");
    await expect
      .poll(async () => (await viewport.boundingBox())?.width ?? 0)
      .toBeCloseTo(afterFreeform.width + 24, 0);
    const afterLocked = await viewport.boundingBox();
    expect(Math.abs(afterLocked.width / afterLocked.height - ratioBeforeLock)).toBeLessThan(0.03);

    await page.keyboard.press("0");
    await expect.poll(async () => (await viewport.boundingBox())?.width ?? 0).toBeCloseTo(480, 0);
  } finally {
    await page.evaluate(() => {
      window.__ruvizWidgetKeyboardTest?.cleanup?.();
      delete window.__ruvizWidgetKeyboardTest;
    });
  }

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test("python widget bundle coalesces rapid updates and cancels pending work on unmount", async ({
  page,
}) => {
  await waitForDemoReady(page);

  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });

  await page.evaluate(async (widgetSource) => {
    const buildSnapshot = (offset) => ({
      sizePx: [360, 220],
      title: `burst ${offset}`,
      series: [
        {
          kind: "line",
          x: { kind: "static", values: [0, 1, 2, 3] },
          y: { kind: "static", values: [offset, offset + 1, offset + 0.5, offset + 1.5] },
        },
      ],
    });

    const listeners = new Map();
    const model = {
      snapshot: buildSnapshot(0),
      get(name) {
        return name === "snapshot" ? this.snapshot : undefined;
      },
      on(name, callback) {
        const callbacks = listeners.get(name) ?? [];
        callbacks.push(callback);
        listeners.set(name, callbacks);
      },
      off(name, callback) {
        listeners.set(
          name,
          (listeners.get(name) ?? []).filter((entry) => entry !== callback),
        );
      },
      setSnapshot(snapshot) {
        this.snapshot = snapshot;
        for (const callback of listeners.get("change:snapshot") ?? []) {
          callback();
        }
      },
    };

    const mount = document.createElement("div");
    document.body.appendChild(mount);
    const moduleUrl = URL.createObjectURL(new Blob([widgetSource], { type: "text/javascript" }));

    try {
      const mod = await import(moduleUrl);
      // Immediate mount + burst + unmount before RAFs fire must not error or leak DOM.
      const cleanupImmediate = mod.default.render({ model, el: mount });
      for (let i = 1; i <= 10; i += 1) {
        model.setSnapshot(buildSnapshot(i));
      }
      cleanupImmediate();
      cleanupImmediate();

      for (let frame = 0; frame < 4; frame += 1) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
      }
      if (mount.childElementCount !== 0) {
        throw new Error(`expected unmounted host to be empty, found ${mount.childElementCount}`);
      }
    } finally {
      mount.remove();
      URL.revokeObjectURL(moduleUrl);
    }
  }, PYTHON_WIDGET_BUNDLE);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test("accessible playback announces transitions only and updates series checkboxes in place", async ({
  page,
}) => {
  await waitForDemoReady(page);

  // Ordinary visual status readouts must not be live regions.
  await expect(page.locator("#temporal-status")).not.toHaveAttribute("role", "status");
  await expect(page.locator("#observable-status")).not.toHaveAttribute("role", "status");
  await expect(page.locator("#temporal-announcement")).toHaveAttribute("role", "status");
  await expect(page.locator("#observable-announcement")).toHaveAttribute("role", "status");

  // Record live-region mutations during keyboard-driven playback.
  await page.evaluate(() => {
    window.__ruvizLiveLog = { temporal: [], observable: [] };
    for (const key of ["temporal", "observable"]) {
      const node = document.getElementById(`${key}-announcement`);
      const observer = new MutationObserver(() => {
        window.__ruvizLiveLog[key].push(node.textContent);
      });
      observer.observe(node, { childList: true, characterData: true, subtree: true });
    }
  });

  const temporalPlay = page.locator("#temporal-play");
  await temporalPlay.focus();
  await page.keyboard.press("Enter");
  await expect(temporalPlay).toHaveAttribute("aria-pressed", "true");
  await expect(temporalPlay).toBeFocused();
  await expect(page.locator("#temporal-announcement")).toContainText("started");

  const startTimeText = await page.locator("#temporal-time-value").textContent();
  await expect
    .poll(async () => (await page.locator("#temporal-time-value").textContent()) !== startTimeText)
    .toBe(true);

  // While playback advances across frames, live announcements must not spam.
  const temporalDuringPlayback = await page.evaluate(() => [...window.__ruvizLiveLog.temporal]);
  expect(temporalDuringPlayback.length).toBe(1);

  await page.keyboard.press("Space");
  await expect(temporalPlay).toHaveAttribute("aria-pressed", "false");
  await expect(temporalPlay).toBeFocused();
  await expect(page.locator("#temporal-announcement")).toContainText("paused");

  const observablePlay = page.locator("#observable-play");
  await observablePlay.focus();
  await page.keyboard.press("Enter");
  await expect(observablePlay).toHaveAttribute("aria-pressed", "true");
  await expect(observablePlay).toBeFocused();

  const startPhaseText = await page.locator("#observable-phase-value").textContent();
  await expect
    .poll(
      async () => (await page.locator("#observable-phase-value").textContent()) !== startPhaseText,
    )
    .toBe(true);

  const observableDuringPlayback = await page.evaluate(() => [...window.__ruvizLiveLog.observable]);
  expect(observableDuringPlayback.length).toBe(1);

  await page.keyboard.press("Enter");
  await expect(observablePlay).toHaveAttribute("aria-pressed", "false");
  await expect(observablePlay).toBeFocused();
  await expect(page.locator("#observable-announcement")).toContainText("paused");

  // Series checkboxes must update in place (preserving DOM node identity and focus).
  const checkboxPreserved = await page.evaluate(() => {
    const checkboxes = Array.from(document.querySelectorAll("#main-series input[type='checkbox']"));
    if (checkboxes.length < 2) {
      throw new Error("expected at least two series checkboxes");
    }
    const first = checkboxes[0];
    first.focus();
    document.getElementById("main-reset").click();
    const afterReset = document.querySelectorAll("#main-series input[type='checkbox']")[0];
    return {
      sameNode: first === afterReset,
    };
  });
  expect(checkboxPreserved.sameNode).toBe(true);
});

test("interactive benchmark normalizes the intended line and scatter domains", async ({ page }) => {
  await openDemo(page, "/bench-interactive.html", "Ruviz Interactive Benchmark");
  await page.waitForFunction(() => Boolean(window.__ruvizInteractiveBenchmark?.buildPlot));

  const domains = await page.evaluate(async () => {
    const bench = window.__ruvizInteractiveBenchmark;
    const lineRun = {
      plotKind: "line",
      datasetKind: "line_signal",
      canvas: { width: 640, height: 360 },
      size: { points: 64 },
    };
    const scatterRun = {
      plotKind: "scatter",
      datasetKind: "scatter_signal",
      canvas: { width: 640, height: 360 },
      size: { points: 64 },
    };

    const lineDataset = await bench.buildDataset(lineRun);
    const scatterDataset = await bench.buildDataset(scatterRun);
    const linePlot = bench.buildPlot(lineRun, lineDataset);
    const scatterPlot = bench.buildPlot(scatterRun, scatterDataset);
    try {
      const lineOptions = linePlot.toSnapshot().series[0].y.options;
      const scatterOptions = scatterPlot.toSnapshot().series[0].y.options;
      return {
        line: [lineOptions.domainStart, lineOptions.domainEnd],
        scatter: [scatterOptions.domainStart, scatterOptions.domainEnd],
      };
    } finally {
      linePlot.dispose();
      scatterPlot.dispose();
    }
  });

  expect(domains.line).toEqual([0, 200]);
  expect(domains.scatter).toEqual([0, 1]);
});

test("worker selection and hover follow a moving point across data refreshes", async ({ page }) => {
  await waitForDemoReady(page);
  const result = await page.evaluate(async () => {
    const { createCanvasSession, createWorkerSession, createPlot, createObservable } =
      window.__ruvizDemo.sdk;
    const options = { autoResize: false, bindInput: false };
    const reference = await createCanvasSession(document.createElement("canvas"), options);
    const worker = await createWorkerSession(document.createElement("canvas"), options);
    const y = createObservable([0, 0.25, 1]);
    const plot = createPlot()
      .line({ x: [0, 1, 2], y })
      .xlim(0, 2)
      .ylim(0, 1);
    try {
      for (const session of [reference, worker]) {
        session.resize(320, 240, 1);
        await session.setPlot(plot);
      }
      const inspectPoint = (session) => {
        for (let x = 0; x < 320; x += 6) {
          for (let y = 0; y < 240; y += 6) {
            if (reference.hitAt(x, y)?.pointIndex !== 1) continue;
            session.pointerDown(x, y, 0);
            session.pointerUp(x, y, 0);
            session.pointerMove(x, y);
            return;
          }
        }
        throw new Error("middle point was not found");
      };
      inspectPoint(worker);
      y.setAt(1, 0.75);
      worker.render();
      reference.render();
      inspectPoint(reference);
      const matches = async () => {
        const a = await reference.exportPng();
        const b = await worker.exportPng();
        return a.length === b.length && a.every((byte, i) => byte === b[i]);
      };
      const hover = await matches();
      reference.pointerLeave();
      worker.pointerLeave();
      return { hover, selection: await matches() };
    } finally {
      reference.dispose();
      worker.dispose();
      plot.dispose();
    }
  });
  expect(result).toEqual({ hover: true, selection: true });
});

test("worker and fallback exports follow observable edits and preserve the view", async ({
  page,
  browserName,
}) => {
  await waitForDemoReady(page);
  const modes = await page.evaluate(async () => {
    const { createObservable, createPlot, createWorkerSession } = window.__ruvizDemo.sdk;
    const modes = [];
    const equal = (a, b) => a.length === b.length && a.every((value, i) => value === b[i]);
    for (const fallback of [false, true]) {
      const canvas = document.createElement("canvas");
      canvas.style.cssText = "width:400px;height:300px";
      document.body.appendChild(canvas);
      const WorkerClass = window.Worker;
      let session;
      const y = createObservable([0, 1, 0]);
      const plot = createPlot()
        .line({ x: [0, 1, 2], y })
        .line({ x: [0, 1, 2], y: [0.5, 0.5, 0.5] });
      try {
        if (fallback) window.Worker = undefined;
        session = await createWorkerSession(canvas, { fallbackToMainThread: true });
        modes.push(session.mode);
        await Promise.all([plot.renderPng(), plot.renderSvg()]);
        const initial = session.setPlot(plot);
        if (session.mode === "worker") {
          y.setAt(0, 0.4);
          session.render();
        }
        await initial;
        if (session.mode === "worker") {
          const first = await session.exportSvg();
          session.render();
          if (first !== (await session.exportSvg())) throw new Error("first worker edit was lost");
        }
        await session.setSeriesVisible(1, false);
        session.wheel(-350, 200, 150);
        const before = await session.exportPng();
        const svg = await session.exportSvg();
        y.replace([1, 0, 1]);
        session.render();
        const changed = await session.exportPng();
        if (equal(before, changed) || svg === (await session.exportSvg())) {
          throw new Error("obsolete export after replace");
        }
        if (!equal(changed, await session.exportPng())) throw new Error("unstable repeated export");
        y.setAt(1, 0.4);
        await session.setPlot(plot);
        const edited = await session.exportPng();
        if (equal(changed, edited))
          throw new Error("single-element edit did not reach the session");
        if (await session.seriesVisible(1)) throw new Error("data refresh lost hidden series");
        session.resetView();
        if (equal(edited, await session.exportPng())) throw new Error("data refresh lost zoom");

        session.pointerDown(120, 100, 0);
        session.pointerMove(140, 110);
        y.setAt(1, 0.3);
        session.render();
        const midPan = await session.exportSvg();
        session.pointerMove(180, 130);
        session.pointerUp(180, 130, 0);
        if (midPan === (await session.exportSvg())) throw new Error("data refresh ended pan");

        session.resetView();
        session.pointerDown(120, 100, 2);
        session.pointerMove(300, 220);
        y.setAt(1, 0.2);
        session.render();
        const brushed = await session.exportPng();
        const beforeZoom = await session.exportSvg();
        session.pointerUp(300, 220, 2);
        if (beforeZoom === (await session.exportSvg())) throw new Error("data refresh ended zoom");
        session.resetView();
        if (equal(brushed, await session.exportPng())) throw new Error("data refresh lost brush");
      } finally {
        window.Worker = WorkerClass;
        session?.dispose();
        plot.dispose();
        canvas.remove();
      }
    }
    return modes;
  });
  if (browserName === "chromium") expect(modes[0]).toBe("worker");
  expect(modes[1]).toBe("main-thread");
});
