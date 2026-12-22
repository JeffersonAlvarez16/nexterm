// src/lib/theme/ThemeProvider.test.tsx — TDD: ThemeProvider applies data-theme on mount

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render } from "@testing-library/react";
import indexHtml from "../../../index.html?raw";
import { THEME_IDS } from "../themes";
import { themeBootstrapSource } from "./startupTheme";

// ── localStorage stub (same pattern as i18n/index.test.tsx) ──
const { localStorageMap } = vi.hoisted(() => {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, String(v)),
      removeItem: (k: string) => void store.delete(k),
      clear: () => void store.clear(),
      key: (i: number) => [...store.keys()][i] ?? null,
      get length() { return store.size; },
    },
  });
  return { localStorageMap: store };
});

// ── Mock useTerminal so applyThemeToAllTerminals is a no-op ──
vi.mock("../../features/terminal/useTerminal", () => ({
  applyThemeToAllTerminals: vi.fn(),
}));

import { ThemeProvider } from "./ThemeProvider";
import { useThemeStore } from "../../stores/themeStore";

beforeEach(() => {
  useThemeStore.setState({ themeId: "lamplight" });
  localStorageMap.clear();
  document.documentElement.removeAttribute("data-theme");
});

describe("ThemeProvider", () => {
  it("applies data-theme from store themeId on mount (lamplight)", () => {
    render(
      <ThemeProvider>
        <div />
      </ThemeProvider>,
    );
    expect(document.documentElement.dataset.theme).toBe("lamplight");
  });

  it("applies data-theme dark when store is seeded with dark", () => {
    // Pre-seed store as if restored from localStorage
    useThemeStore.setState({ themeId: "dark" });

    render(
      <ThemeProvider>
        <div />
      </ThemeProvider>,
    );
    expect(document.documentElement.dataset.theme).toBe("dark");
  });

  it("renders children transparently", () => {
    const { container } = render(
      <ThemeProvider>
        <span data-testid="child">hello</span>
      </ThemeProvider>,
    );
    expect(container.querySelector('[data-testid="child"]')).not.toBeNull();
  });

  it("reacts to themeId store changes after mount", () => {
    render(
      <ThemeProvider>
        <div />
      </ThemeProvider>,
    );

    // Simulate theme switch
    useThemeStore.getState().setTheme("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");

    useThemeStore.getState().setTheme("lamplight");
    expect(document.documentElement.dataset.theme).toBe("lamplight");
  });

  it("setTheme(lamplight) restores the legacy palette explicitly", () => {
    useThemeStore.setState({ themeId: "dark" });
    document.documentElement.dataset.theme = "dark";

    render(
      <ThemeProvider>
        <div />
      </ThemeProvider>,
    );
    useThemeStore.getState().setTheme("lamplight");
    expect(document.documentElement.dataset.theme).toBe("lamplight");
  });
});

describe("theme bootstrap before React", () => {
  it("declares a parser-blocking same-origin theme script before the app entry", () => {
    const html = new DOMParser().parseFromString(indexHtml, "text/html");
    const [bootstrap, app] = html.querySelectorAll("script[src]");
    expect(bootstrap?.getAttribute("src")).toBe("/theme-bootstrap.js");
    expect(bootstrap?.getAttribute("type")).not.toBe("module");
    expect(bootstrap?.hasAttribute("async")).toBe(false);
    expect(bootstrap?.hasAttribute("defer")).toBe(false);
    expect(bootstrap?.getAttribute("blocking")).toBe("render");
    expect(app?.getAttribute("type")).toBe("module");
    expect(html.querySelector("script:not([src])")).toBeNull();
  });

  it.each(THEME_IDS)("applies saved %s before mounting any components", (id) => {
    localStorage.setItem("nexterm-theme", JSON.stringify({ state: { themeId: id }, version: 0 }));
    new Function(themeBootstrapSource())();
    expect(document.documentElement.dataset.theme).toBe(id);
  });

  it.each([null, "bad json", '{"state":{"themeId":"unknown"}}'])("falls back to Graphite Orange for %s", (value) => {
    if (value !== null) localStorage.setItem("nexterm-theme", value);
    new Function(themeBootstrapSource())();
    expect(document.documentElement.dataset.theme).toBe("graphite-orange");
  });
});
