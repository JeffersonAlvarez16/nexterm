/// <reference types="vitest" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { themeBootstrap } from "./src/lib/theme/startup";

const host = process.env.TAURI_DEV_HOST;

// https://vitejs.dev/config/
export default defineConfig(async () => ({
  plugins: [react(), themeBootstrap()],

  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test/setup.ts"],
  },

  build: {
    // xterm 6.0.0 ships pre-minified ESM. Re-minifying it with esbuild below
    // es2021 (Vite's default "modules" includes es2020) lowers `||=` and turns a
    // local into an undeclared identifier inside InputHandler.requestMode, so
    // DECRQM queries (sent by vim at startup) throw and the terminal stops
    // rendering. See xtermjs/xterm.js#5800 and evanw/esbuild#4508.
    // Keep Safari 14 as the floor (WKWebView on older supported macOS) and
    // never add an engine that lacks `||=` (e.g. firefox78), or the bug returns.
    target: ["es2021", "safari14"],
    // CSS keeps the previous browser list so -webkit- prefixes survive.
    cssTarget: ["es2020", "edge88", "firefox78", "chrome87", "safari14"],
  },

  // Vite options tailored for Tauri development
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // tell vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
