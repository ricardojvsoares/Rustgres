import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vitest/config";
import { licenses } from "./licenses.ts";

export default defineConfig({
  plugins: [svelte(), licenses()],
  // Inlined files would need `data:` in the content policy.
  build: { target: "es2023", modulePreload: { polyfill: false }, assetsInlineLimit: 0, chunkSizeWarningLimit: 700 },
  server: {
    // The server compares Origin with Host, so the original Host must reach it.
    proxy: { "/api": { target: "http://127.0.0.1:8432", changeOrigin: false } },
  },
  test: { include: ["*.test.ts", "src/**/*.test.ts"] },
});
