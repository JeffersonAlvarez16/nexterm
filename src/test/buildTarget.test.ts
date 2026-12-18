// @vitest-environment node
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { resolveConfig, transformWithEsbuild } from "vite";
import { describe, expect, it } from "vitest";

// Regression guard for xtermjs/xterm.js#5800: minifying xterm 6.0.0 with the
// production build target must keep DECRQM replies working, or vim freezes
// the terminal at startup.
describe("production build of xterm", () => {
  it("answers DECRQM mode queries after minification with the configured target", async () => {
    const config = await resolveConfig({}, "build", "production");
    const require = createRequire(import.meta.url);
    const path = join(dirname(require.resolve("@xterm/xterm")), "xterm.mjs");
    const { code } = await transformWithEsbuild(readFileSync(path, "utf8"), path, {
      loader: "js",
      format: "esm",
      target: config.build.target || "esnext",
      minify: true,
    });

    const probe = `
      const { Terminal } = await import(
        "data:text/javascript;base64," +
        Buffer.from(await new Response(process.stdin).text()).toString("base64")
      );
      const term = new Terminal({ allowProposedApi: true });
      const replies = [];
      term.onData((data) => replies.push(data));
      const timer = setTimeout(() => process.exit(2), 2000);
      term.write("\\x1b[?25$p\\x1b[?2004$p\\x1b[4$pOK", () => {
        clearTimeout(timer);
        console.log(JSON.stringify([replies, term.buffer.active.getLine(0).translateToString(true)]));
        term.dispose();
      });
    `;
    const output = execFileSync(process.execPath, ["--input-type=module", "--eval", probe], {
      input: code,
      encoding: "utf8",
      timeout: 4000,
    });

    expect(JSON.parse(output)).toEqual([["\x1b[?25;1$y", "\x1b[?2004;2$y", "\x1b[4;2$y"], "OK"]);
  }, 20000);
});
