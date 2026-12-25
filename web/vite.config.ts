import { svelte } from "@sveltejs/vite-plugin-svelte";
import type { Plugin } from "vite";
import { defineConfig } from "vitest/config";
import { licenses } from "./licenses.ts";

/** Tells the page which file holds the grid, because its name contains a hash. See `LazyGrid.svelte`. */
const nameGrid: Plugin = {
  name: "name-grid",
  transformIndexHtml(_, { bundle = {} }) {
    const grid = Object.values(bundle).find((file) => file.type === "chunk" && file.facadeModuleId?.endsWith("/Grid.svelte"));
    return grid && [{ tag: "meta", attrs: { name: "grid", content: `/${grid.fileName}` } }];
  },
};

export default defineConfig({
  plugins: [svelte(), nameGrid, licenses()],
  // Inlined files would need `data:` in the content policy.
  build: { target: "es2023", modulePreload: { polyfill: false }, assetsInlineLimit: 0, chunkSizeWarningLimit: 700 },
  server: {
    // The server compares Origin with Host, so the original Host must reach it.
    proxy: { "/api": { target: "http://127.0.0.1:8432", changeOrigin: false } },
  },
  test: { include: ["*.test.ts", "src/**/*.test.ts"] },
});
