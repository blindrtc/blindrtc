import { defineConfig } from "vite";

export default defineConfig({
  // The SDK loads its wasm and starts its worker by `new URL(..., import.meta.url)`,
  // which survives only if the bundler leaves it unbundled.
  optimizeDeps: { exclude: ["@blindrtc/sdk"] },
  worker: { format: "es" },
  server: { host: "127.0.0.1", port: 5173, strictPort: true },
  preview: { host: "127.0.0.1", port: 4173, strictPort: true },
});
