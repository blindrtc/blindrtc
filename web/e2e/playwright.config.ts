import { networkInterfaces } from "node:os";
import { defineConfig, devices } from "@playwright/test";

const SERVER = 8137;
const MEDIA = 8138;
const DEMO = 4173;

/** Firefox does not reach an SFU on 127.0.0.1, so it listens on this machine's own address. */
const mediaHost =
  Object.values(networkInterfaces())
    .flatMap((addresses) => addresses ?? [])
    .find((address) => address.family === "IPv4" && !address.internal)?.address ?? "127.0.0.1";

/** Cameras and microphones that are always there, without a prompt. */
export const fakeMedia = {
  chromium: {
    args: [
      "--use-fake-device-for-media-stream=device-count=2",
      "--use-fake-ui-for-media-stream",
      "--autoplay-policy=no-user-gesture-required",
    ],
  },
  firefox: {
    firefoxUserPrefs: {
      "media.navigator.streams.fake": true,
      "media.navigator.permission.disabled": true,
    },
  },
};

export default defineConfig({
  testDir: ".",
  timeout: 60_000,
  workers: 1,
  reporter: [["list"]],
  use: {
    baseURL: `http://127.0.0.1:${DEMO}/?server=ws://127.0.0.1:${SERVER}/`,
  },
  projects: [
    {
      name: "chromium",
      testIgnore: /firefox\.spec\.ts/,
      use: { ...devices["Desktop Chrome"], launchOptions: fakeMedia.chromium },
    },
    {
      name: "firefox",
      testMatch: /firefox\.spec\.ts/,
      use: { ...devices["Desktop Firefox"], launchOptions: fakeMedia.firefox },
    },
  ],
  webServer: [
    {
      command: "cargo build -q -p blindrtc-server && ../../target/debug/blindrtc-server",
      env: {
        BLINDRTC_LISTEN: `127.0.0.1:${SERVER}`,
        BLINDRTC_MEDIA_ADDRESS: `${mediaHost}:${MEDIA}`,
      },
      port: SERVER,
      reuseExistingServer: false,
      timeout: 300_000,
    },
    {
      command: [
        "npm run build -w @blindrtc/sdk",
        "npm run build -w blindrtc-demo",
        "npm run preview -w blindrtc-demo",
      ].join(" && "),
      cwd: "..",
      port: DEMO,
      reuseExistingServer: false,
      timeout: 120_000,
    },
  ],
});
