import { defineConfig, devices } from "@playwright/test";
import { platform } from "node:os";

const previewPort = Number.parseInt(process.env.RUVIZ_WEB_PREVIEW_PORT ?? "4173", 10);
if (!Number.isInteger(previewPort) || previewPort < 1 || previewPort > 65535) {
  throw new Error(`Invalid RUVIZ_WEB_PREVIEW_PORT: ${process.env.RUVIZ_WEB_PREVIEW_PORT}`);
}

const previewBaseUrl = `http://127.0.0.1:${previewPort}`;
const chromiumWebGpuArgs =
  platform() === "linux"
    ? [
        "--no-sandbox",
        "--use-angle=vulkan",
        // Chromium loses the WebGPU device when presenting worker frames
        // with Mesa on headless Linux. Use its bundled SwiftShader driver.
        "--use-vulkan=swiftshader",
        "--enable-features=Vulkan",
        "--disable-vulkan-surface",
        "--enable-unsafe-webgpu",
      ]
    : ["--enable-unsafe-webgpu"];

export default defineConfig({
  testDir: "./tests",
  timeout: 120_000,
  expect: {
    timeout: 15_000,
  },
  fullyParallel: true,
  reporter: process.env.CI ? [["github"], ["html", { open: "never" }]] : "list",
  use: {
    baseURL: previewBaseUrl,
    viewport: { width: 1440, height: 1280 },
    deviceScaleFactor: 2,
    trace: "retain-on-failure",
  },
  webServer: {
    command: `bun run build && bunx vite preview --host 127.0.0.1 --port ${previewPort}`,
    url: previewBaseUrl,
    reuseExistingServer: !process.env.CI,
    timeout: 180_000,
  },
  projects: [
    {
      name: "chromium",
      use: {
        ...devices["Desktop Chrome"],
        // The headless shell can lose the WebGPU device during presentation
        // on Linux and macOS. Use the full bundled browser in headless mode.
        channel: ["linux", "darwin"].includes(platform()) ? "chromium" : undefined,
        launchOptions: {
          args: chromiumWebGpuArgs,
        },
      },
    },
    {
      name: "firefox",
      use: { ...devices["Desktop Firefox"] },
    },
    {
      name: "webkit",
      use: { ...devices["Desktop Safari"] },
    },
  ],
});
