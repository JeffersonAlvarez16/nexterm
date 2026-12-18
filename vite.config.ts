/// <reference types="vitest" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const host = process.env.TAURI_DEV_HOST;

// https://vitejs.dev/config/
export default defineConfig(async () => ({
  plugins: [react()],

  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test/setup.ts"],
  },

  build: {
    // xterm 6.0.0 ships pre-minified ESM; re-minifying it with esbuild at an
    // es2020 target (Vite's default "modules") lowers `||=` and turns a local
    // into an undeclared identifier inside InputHandler.requestMode, so DECRQM
    // queries (sent by vim at startup) throw and the terminal stops rendering.
    // See xtermjs/xterm.js#5800 and evanw/esbuild#4508. WKWebView on supported
    // macOS and WebView2 both run ES2022.
    target: "es2022",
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
