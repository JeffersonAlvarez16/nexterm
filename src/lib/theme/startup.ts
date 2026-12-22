import type { Plugin } from "vite";
import { themeBootstrapSource } from "./startupTheme";

const assetName = "theme-bootstrap.js";

export function themeBootstrap(): Plugin {
  return {
    name: "nexterm-theme-bootstrap",
    configureServer(server) {
      server.middlewares.use(`/${assetName}`, (_request, response) => {
        response.setHeader("Content-Type", "text/javascript; charset=utf-8");
        response.end(themeBootstrapSource());
      });
    },
    generateBundle() {
      this.emitFile({ type: "asset", fileName: assetName, source: themeBootstrapSource() });
    },
  };
}
