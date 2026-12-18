import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

// Regression guard for xtermjs/xterm.js#5800: re-minifying xterm 6.0.0 with an
// es2020 target breaks DECRQM replies and freezes the terminal when vim starts.
describe("production build target", () => {
  it("targets es2021 or newer so esbuild does not lower ||= inside xterm", () => {
    const config = readFileSync(resolve(process.cwd(), "vite.config.ts"), "utf8");
    const match = config.match(/target:\s*"es(\d{4})"/);
    expect(match).not.toBeNull();
    expect(Number(match![1])).toBeGreaterThanOrEqual(2021);
  });
});
