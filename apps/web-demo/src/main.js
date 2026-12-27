import {
  createCanvasSession,
  createObservable,
  createPlot,
  createPlotFromSnapshot,
  createSineSignal,
  createWorkerSession,
  getRuntimeCapabilities,
} from "ruviz";

const TAU = Math.PI * 2;
const TEMPORAL_DURATION = TAU * 2;

const mainCanvas = document.getElementById("main-canvas");
const workerCanvas = document.getElementById("worker-canvas");
const temporalCanvas = document.getElementById("temporal-canvas");
const observableCanvas = document.getElementById("observable-canvas");

const capabilityStatus = document.getElementById("capability-status");
const exportStatus = document.getElementById("export-status");
const mainStatus = document.getElementById("main-status");
const workerStatus = document.getElementById("worker-status");
const temporalStatus = document.getElementById("temporal-status");
const temporalAnnouncement = document.getElementById("temporal-announcement");
const observableStatus = document.getElementById("observable-status");
const observableAnnouncement = document.getElementById("observable-announcement");

const mainBackendSelect = document.getElementById("main-backend");
const temporalTimeInput = document.getElementById("temporal-time");
const temporalTimeValue = document.getElementById("temporal-time-value");
const temporalPlayButton = document.getElementById("temporal-play");
const observablePhaseInput = document.getElementById("observable-phase");
const observablePhaseValue = document.getElementById("observable-phase-value");
const observablePlayButton = document.getElementById("observable-play");

function sampleWave(points = 200, extent = Math.PI * 8) {
  const x = Array.from({ length: points }, (_, index) => (index / (points - 1)) * extent);
  const y = x.map((value) => Math.sin(value) * Math.cos(value * 0.3));
  return { x, y };
}

function sampleEvery(x, y, stride) {
  return x.reduce(
    (acc, value, index) => {
      if (index % stride === 0) {
        acc.x.push(value);
        acc.y.push(y[index]);
      }
      return acc;
    },
    { x: [], y: [] },
  );
}

function buildMainPlotTemplate() {
  const { x, y } = sampleWave(220);
  const markers = sampleEvery(x, y, 18);

  return createPlot()
    .setSizePx(640, 360)
    .setTheme("light")
    .setTicks(true)
    .setTitle("Wave and sampled points")
    .setXLabel("x")
    .setYLabel("y")
    .addLine({ x, y, style: { label: "wave" } })
    .addScatter({ x: markers.x, y: markers.y, style: { label: "markers" } })
    .setLegend("best");
}

function buildWorkerPlot() {
  const { x, y } = sampleWave(220);
  const markers = sampleEvery(x, y, 20);

  return createPlot()
    .setSizePx(640, 360)
    .setTheme("dark")
    .setTicks(false)
    .setTitle("Worker canvas")
    .setXLabel("x")
    .setYLabel("y")
    .addLine({ x, y })
    .addScatter({ x: markers.x, y: markers.y });
}

function buildTemporalPlot(domain, waveSignal, markerDomain, markerSignal) {
  return createPlot()
    .setSizePx(960, 360)
    .setTheme("dark")
    .setTicks(true)
    .setTitle("Temporal signal playback")
    .setXLabel("x")
    .setYLabel("signal")
    .addLine({ x: domain, y: waveSignal })
    .addScatter({ x: markerDomain, y: markerSignal });
}

function buildObservablePlot(xObservable, yObservable, markerXObservable, markerYObservable) {
  return createPlot()
    .setSizePx(960, 360)
    .setTheme("light")
    .setTicks(false)
    .setTitle("Observable reactive updates")
    .setXLabel("x")
    .setYLabel("y")
    .addLine({ x: xObservable, y: yObservable })
    .addScatter({ x: markerXObservable, y: markerYObservable });
}

function buildDirectExportPlot() {
  const plot = buildMainPlotTemplate().clone();
  plot.setTitle("Wave and sampled points");
  return plot;
}

function computeObservableSeries(x, phase) {
  return x.map(
    (value) => 0.85 * Math.sin(value + phase) + 0.35 * Math.cos(value * 0.55 - phase * 0.6),
  );
}

function status(node, message) {
  if (node) {
    node.textContent = message;
  }
}

function announce(node, message) {
  if (!node) {
    return;
  }
  if (node.textContent === message) {
    return;
  }
  node.textContent = message;
}

function describeError(error) {
  if (error && typeof error === "object") {
    if ("stack" in error && error.stack) {
      return String(error.stack);
    }
    if ("message" in error && error.message) {
      return String(error.message);
    }
  }
  return String(error);
}

function formatPhase(phase) {
  return `${phase.toFixed(2)} rad`;
}

function formatTime(seconds) {
  return `${seconds.toFixed(2)} s`;
}

function downloadBytes(bytes, filename) {
  const blob = new Blob([bytes], { type: "image/png" });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  link.click();
  URL.revokeObjectURL(url);
}

function downloadText(text, filename, mimeType) {
  const blob = new Blob([text], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  link.click();
  URL.revokeObjectURL(url);
}

function describeCapabilities(capabilities) {
  const workerMode =
    capabilities.offscreenCanvasSupported && capabilities.workerSupported
      ? "available"
      : "fallback";
  const webgpuMode = capabilities.gpuCanvasFastPathAvailable
    ? "ready"
    : capabilities.webgpuSupported
      ? "detected, CPU path active"
      : "unavailable";

  return [
    `default font: ${capabilities.defaultBrowserFontRegistered ? "ready" : "unavailable"}`,
    `touch input: ${capabilities.touchInputSupported ? "supported" : "pointer-only"}`,
    `worker canvas: ${workerMode}`,
    `WebGPU: ${webgpuMode}`,
  ].join(" | ");
}

function backendPreference() {
  return mainBackendSelect.value;
}

function bindZoom(prefix, session, canvas) {
  for (const [direction, delta] of [
    ["in", -120],
    ["out", 120],
  ]) {
    document.getElementById(`${prefix}-zoom-${direction}`).addEventListener("click", () => {
      session.wheel(delta, canvas.width / 2, canvas.height / 2);
    });
  }
}

function onPageExit(dispose) {
  window.addEventListener("pagehide", (event) => {
    // A cached page resumes with the same DOM and sessions on Back/Forward.
    if (!event.persisted) dispose();
  });
}

async function setupMainThreadDemo() {
  const plotTemplate = buildMainPlotTemplate();
  const session = await plotTemplate.mount(mainCanvas, {
    backendPreference: backendPreference(),
  });

  const seriesControls = document.getElementById("main-series");
  function syncSeriesControls() {
    const count = session.hasPlot() ? session.seriesCount() : 0;
    const desired = Array.from({ length: count }, (_, index) => ({
      index,
      label: session.seriesLabel(index) ?? `Series ${index + 1}`,
      visible: session.seriesVisible(index),
    }));
    const existingInputs = Array.from(
      seriesControls.querySelectorAll("input[type='checkbox'][data-series-index]"),
    );
    const canUpdateInPlace =
      existingInputs.length === desired.length &&
      existingInputs.every(
        (input, index) =>
          Number(input.dataset.seriesIndex) === desired[index].index &&
          input.dataset.seriesLabel === desired[index].label,
      );

    if (canUpdateInPlace) {
      for (let i = 0; i < desired.length; i += 1) {
        existingInputs[i].checked = desired[i].visible;
      }
      return;
    }

    const legend = seriesControls.querySelector("legend") ?? document.createElement("legend");
    legend.textContent = "Visible series";
    seriesControls.replaceChildren(legend);
    for (const entry of desired) {
      const label = document.createElement("label");
      const input = document.createElement("input");
      input.type = "checkbox";
      input.dataset.seriesIndex = String(entry.index);
      input.dataset.seriesLabel = entry.label;
      input.checked = entry.visible;
      input.addEventListener("change", () => {
        session.setSeriesVisible(entry.index, input.checked);
      });
      label.append(input, ` ${entry.label}`);
      seriesControls.append(label);
    }
  }
  function syncStatus(mode = session.hasPlot() ? "ready" : "detached") {
    status(mainStatus, `${mode} | backend ${backendPreference()} | has_plot ${session.hasPlot()}`);
    for (const action of ["reset", "export", "export-svg", "destroy", "zoom-in", "zoom-out"]) {
      document.getElementById(`main-${action}`).disabled = !session.hasPlot();
    }
    syncSeriesControls();
  }

  async function attachPlot() {
    session.setBackendPreference(backendPreference());
    await session.setPlot(plotTemplate.clone());
    syncStatus("ready");
  }

  syncStatus("ready");

  mainBackendSelect.addEventListener("change", () => {
    session.setBackendPreference(backendPreference());
    if (session.hasPlot()) {
      session.render();
    }
    syncStatus();
  });

  document.getElementById("main-reset").addEventListener("click", () => {
    if (!session.hasPlot()) {
      syncStatus("detached");
      return;
    }
    session.resetView();
    syncStatus("ready");
  });

  document.getElementById("main-export").addEventListener("click", async () => {
    if (!session.hasPlot()) {
      syncStatus("detached");
      return;
    }
    downloadBytes(await session.exportPng(), "ruviz-main-thread.png");
  });

  document.getElementById("main-export-svg").addEventListener("click", async () => {
    if (!session.hasPlot()) {
      syncStatus("detached");
      return;
    }
    downloadText(await session.exportSvg(), "ruviz-main-thread.svg", "image/svg+xml");
  });

  document.getElementById("main-destroy").addEventListener("click", () => {
    session.detach();
    syncStatus("detached");
  });

  document.getElementById("main-reattach").addEventListener("click", async () => {
    await attachPlot();
  });

  // Series-aware hover readout and legend click-to-toggle (issue #162).
  const hitStatus = document.getElementById("main-hit");
  const canvasPoint = (event) => {
    const rect = mainCanvas.getBoundingClientRect();
    return {
      x: ((event.clientX - rect.left) * mainCanvas.width) / rect.width,
      y: ((event.clientY - rect.top) * mainCanvas.height) / rect.height,
    };
  };

  mainCanvas.addEventListener("pointermove", (event) => {
    if (!session.hasPlot()) {
      return;
    }
    const point = canvasPoint(event);
    const hit = session.hitAt(point.x, point.y);
    if (hit) {
      const label = hit.seriesLabel ?? `series ${hit.seriesIndex}`;
      status(hitStatus, `${label}: x=${hit.dataX.toPrecision(4)}, y=${hit.dataY.toPrecision(4)}`);
    } else {
      status(hitStatus, "no point under cursor");
    }
  });

  mainCanvas.addEventListener("click", (event) => {
    if (!session.hasPlot()) {
      return;
    }
    const point = canvasPoint(event);
    const entry = session.legendEntryAt(point.x, point.y);
    if (entry !== null) {
      session.setSeriesVisible(entry, !session.seriesVisible(entry));
      const label = session.seriesLabel(entry) ?? `series ${entry}`;
      status(hitStatus, `${label} ${session.seriesVisible(entry) ? "shown" : "hidden"}`);
      syncSeriesControls();
    }
  });

  bindZoom("main", session, mainCanvas);
  onPageExit(() => session.dispose());
  return session;
}

async function setupWorkerDemo() {
  const session = await buildWorkerPlot().mountWorker(workerCanvas);

  status(
    workerStatus,
    session.mode === "worker" ? "ready | worker session" : "ready | main-thread fallback",
  );

  document.getElementById("worker-reset").addEventListener("click", () => {
    session.resetView();
  });

  document.getElementById("worker-export").addEventListener("click", async () => {
    downloadBytes(await session.exportPng(), "ruviz-offscreen.png");
  });

  document.getElementById("worker-export-svg").addEventListener("click", async () => {
    downloadText(await session.exportSvg(), "ruviz-offscreen.svg", "image/svg+xml");
  });

  bindZoom("worker", session, workerCanvas);
  onPageExit(() => session.dispose());
  return session;
}

async function setupTemporalDemo() {
  const domain = Array.from({ length: 256 }, (_, index) => (index / 255) * Math.PI * 8);
  const markerDomain = Array.from({ length: 24 }, (_, index) => (index / 23) * Math.PI * 8);
  const waveSignal = createSineSignal({
    points: domain.length,
    domain: [domain[0], domain[domain.length - 1]],
    amplitude: 0.9,
    cycles: 1,
    phaseVelocity: 1.4,
  });
  const markerSignal = createSineSignal({
    points: markerDomain.length,
    domain: [markerDomain[0], markerDomain[markerDomain.length - 1]],
    amplitude: 0.6,
    cycles: 1,
    phaseVelocity: 1.4,
    phaseOffset: Math.PI / 3,
    verticalOffset: 0.12,
  });
  const session = await buildTemporalPlot(domain, waveSignal, markerDomain, markerSignal).mount(
    temporalCanvas,
    { initialTime: 0 },
  );

  let currentTime = 0;
  let playing = false;
  let rafId = null;
  let animationStart = null;

  function updateStatus(mode = playing ? "ready | playing" : "ready") {
    status(
      temporalStatus,
      `${mode} | t=${formatTime(currentTime)} | has_plot ${session.hasPlot()}`,
    );
  }

  function syncTimeDisplay(nextTime) {
    currentTime = ((nextTime % TEMPORAL_DURATION) + TEMPORAL_DURATION) % TEMPORAL_DURATION;
    const formatted = formatTime(currentTime);
    temporalTimeInput.value = String(currentTime);
    temporalTimeInput.setAttribute("aria-valuetext", formatted);
    temporalTimeValue.textContent = formatted;
    updateStatus();
  }

  function renderTime(nextTime) {
    syncTimeDisplay(nextTime);
    session.setTime(currentTime);
  }

  function stopPlayback({ announcePause = true } = {}) {
    const wasPlaying = playing;
    playing = false;
    animationStart = null;
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    temporalPlayButton.textContent = "Play";
    temporalPlayButton.setAttribute("aria-pressed", "false");
    updateStatus("ready");
    if (announcePause && wasPlaying) {
      announce(temporalAnnouncement, `Signal playback paused at ${formatTime(currentTime)}`);
    }
  }

  function animate(timestamp) {
    if (!playing) {
      return;
    }

    if (animationStart === null) {
      animationStart = timestamp - (currentTime / TEMPORAL_DURATION) * 6000;
    }

    const elapsed = timestamp - animationStart;
    renderTime((elapsed / 6000) * TEMPORAL_DURATION);
    rafId = requestAnimationFrame(animate);
  }

  temporalTimeInput.addEventListener("input", () => {
    const nextTime = Number.parseFloat(temporalTimeInput.value);
    stopPlayback();
    renderTime(Number.isFinite(nextTime) ? nextTime : 0);
  });

  temporalPlayButton.addEventListener("click", () => {
    if (playing) {
      stopPlayback();
      return;
    }

    playing = true;
    animationStart = null;
    temporalPlayButton.textContent = "Pause";
    temporalPlayButton.setAttribute("aria-pressed", "true");
    updateStatus("ready | playing");
    announce(temporalAnnouncement, "Signal playback started");
    rafId = requestAnimationFrame(animate);
  });

  document.getElementById("temporal-reset").addEventListener("click", () => {
    session.resetView();
    updateStatus(playing ? "ready | playing" : "ready");
    announce(temporalAnnouncement, "Signal view reset");
  });

  document.getElementById("temporal-export").addEventListener("click", async () => {
    try {
      downloadBytes(await session.exportPng(), "ruviz-temporal.png");
      announce(temporalAnnouncement, "Signal PNG downloaded");
    } catch (error) {
      announce(temporalAnnouncement, `Signal export failed: ${describeError(error)}`);
    }
  });

  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      stopPlayback();
    }
  });

  onPageExit(() => {
    stopPlayback({ announcePause: false });
    session.dispose();
  });

  syncTimeDisplay(0);
  bindZoom("temporal", session, temporalCanvas);
  return session;
}

async function setupObservableDemo() {
  const domain = Array.from({ length: 240 }, (_, index) => (index / 239) * TAU * 2.5);
  const markerDomain = domain.filter((_, index) => index % 12 === 0);
  const xObservable = createObservable(domain);
  const yObservable = createObservable(computeObservableSeries(domain, 0));
  const markerXObservable = createObservable(markerDomain);
  const markerYObservable = createObservable(computeObservableSeries(markerDomain, 0));
  const session = await buildObservablePlot(
    xObservable,
    yObservable,
    markerXObservable,
    markerYObservable,
  ).mount(observableCanvas);

  let currentPhase = 0;
  let playing = false;
  let rafId = null;
  let animationStart = null;

  function updateStatus(mode = playing ? "ready | playing" : "ready") {
    status(
      observableStatus,
      `${mode} | phase ${formatPhase(currentPhase)} | markers ${markerYObservable.length}`,
    );
  }

  function syncPhaseDisplay(phase) {
    currentPhase = phase;
    const formatted = formatPhase(phase);
    observablePhaseInput.value = String(phase);
    observablePhaseInput.setAttribute("aria-valuetext", formatted);
    observablePhaseValue.textContent = formatted;
    updateStatus();
  }

  function renderPhase(phase) {
    syncPhaseDisplay(phase);
    yObservable.replace(computeObservableSeries(domain, phase));

    markerYObservable.replace(computeObservableSeries(markerDomain, phase));

    session.render();
  }

  function stopPlayback({ announcePause = true } = {}) {
    const wasPlaying = playing;
    playing = false;
    animationStart = null;
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    observablePlayButton.textContent = "Play";
    observablePlayButton.setAttribute("aria-pressed", "false");
    updateStatus("ready");
    if (announcePause && wasPlaying) {
      announce(observableAnnouncement, `Live data playback paused at ${formatPhase(currentPhase)}`);
    }
  }

  function animate(timestamp) {
    if (!playing) {
      return;
    }

    if (animationStart === null) {
      animationStart = timestamp - (currentPhase / TAU) * 4000;
    }

    const elapsed = timestamp - animationStart;
    renderPhase(((elapsed / 4000) * TAU) % TAU);
    rafId = requestAnimationFrame(animate);
  }

  observablePhaseInput.addEventListener("input", () => {
    const nextPhase = Number.parseFloat(observablePhaseInput.value);
    stopPlayback();
    renderPhase(Number.isFinite(nextPhase) ? nextPhase : 0);
  });

  observablePlayButton.addEventListener("click", () => {
    if (playing) {
      stopPlayback();
      return;
    }

    playing = true;
    animationStart = null;
    observablePlayButton.textContent = "Pause";
    observablePlayButton.setAttribute("aria-pressed", "true");
    updateStatus("ready | playing");
    announce(observableAnnouncement, "Live data playback started");
    rafId = requestAnimationFrame(animate);
  });

  document.getElementById("observable-reset").addEventListener("click", () => {
    session.resetView();
    updateStatus(playing ? "ready | playing" : "ready");
    announce(observableAnnouncement, "Live data view reset");
  });

  document.getElementById("observable-export").addEventListener("click", async () => {
    try {
      downloadBytes(await session.exportPng(), "ruviz-observable.png");
      announce(observableAnnouncement, "Live data PNG downloaded");
    } catch (error) {
      announce(observableAnnouncement, `Live data export failed: ${describeError(error)}`);
    }
  });

  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      stopPlayback();
    }
  });

  onPageExit(() => {
    stopPlayback({ announcePause: false });
    session.dispose();
  });

  syncPhaseDisplay(0);
  bindZoom("observable", session, observableCanvas);
  return session;
}

async function setupDirectExportDemo() {
  const plot = buildDirectExportPlot();
  onPageExit(() => plot.dispose());
  status(exportStatus, "ready | public SDK direct export");

  document.getElementById("export-direct-png").addEventListener("click", async () => {
    downloadBytes(await plot.renderPng(), "ruviz-direct-export.png");
  });

  document.getElementById("export-direct-svg").addEventListener("click", async () => {
    downloadText(await plot.renderSvg(), "ruviz-direct-export.svg", "image/svg+xml");
  });

  return plot;
}

async function main() {
  const capabilities = await getRuntimeCapabilities();
  status(capabilityStatus, describeCapabilities(capabilities));
  const directExportPlot = await setupDirectExportDemo();
  const mainSession = await setupMainThreadDemo();
  const workerSession = await setupWorkerDemo();
  const temporalSession = await setupTemporalDemo();
  const observableSession = await setupObservableDemo();

  window.__ruvizDemo = {
    capabilities,
    directExportPlot,
    sdk: {
      createCanvasSession,
      createObservable,
      createWorkerSession,
      createPlot,
      createPlotFromSnapshot,
      createSineSignal,
    },
    mainSession,
    workerSession,
    temporalSession,
    observableSession,
  };
}

main().catch((error) => {
  const message = describeError(error);
  console.error(error);
  status(exportStatus, message);
  status(mainStatus, message);
  status(workerStatus, message);
  status(temporalStatus, message);
  announce(temporalAnnouncement, message);
  status(observableStatus, message);
  announce(observableAnnouncement, message);
});
