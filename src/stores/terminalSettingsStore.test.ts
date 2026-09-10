// src/stores/terminalSettingsStore.test.ts — Zustand persist + font-size zoom bounds

import { describe, it, expect, vi, beforeEach } from "vitest";
import {
  TERMINAL_FONT_SIZE,
  TERMINAL_FONT_SIZE_MIN,
  TERMINAL_FONT_SIZE_MAX,
} from "../lib/constants";

// ── localStorage stub — must be set up via vi.hoisted so it is in place before any
// module is imported (Zustand persist reads localStorage at store-create time).
// Mirrors the pattern used by themeStore.test.ts.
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
      get length() {
        return store.size;
      },
    },
  });
  return { localStorageMap: store };
});

// ── Mock useTerminal so applyFontSizeToAllTerminals is a spy ──
const { mockApplyFontSizeToAllTerminals } = vi.hoisted(() => ({
  mockApplyFontSizeToAllTerminals: vi.fn(),
}));
vi.mock("../features/terminal/useTerminal", () => ({
  applyFontSizeToAllTerminals: mockApplyFontSizeToAllTerminals,
}));

// ── Import store AFTER mocks/stubs are set up ──
import {
  useTerminalSettingsStore,
  clampFontSize,
} from "./terminalSettingsStore";

beforeEach(() => {
  localStorageMap.clear();
  // Merge-reset fontSize (do NOT use replace=true or the actions are lost)
  useTerminalSettingsStore.setState({
    fontSize: TERMINAL_FONT_SIZE,
    copyOnSelect: true,
    rightClickPaste: true,
  });
  mockApplyFontSizeToAllTerminals.mockClear();
});

describe("terminalSettingsStore — initial state", () => {
  it("defaults fontSize to TERMINAL_FONT_SIZE", () => {
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE,
    );
  });
});

describe("terminalSettingsStore — increase/decrease", () => {
  it("increaseFontSize steps up by one", () => {
    useTerminalSettingsStore.getState().increaseFontSize();
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE + 1,
    );
  });

  it("decreaseFontSize steps down by one", () => {
    useTerminalSettingsStore.getState().decreaseFontSize();
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE - 1,
    );
  });

  it("clamps at TERMINAL_FONT_SIZE_MAX when increasing past the bound", () => {
    useTerminalSettingsStore.setState({ fontSize: TERMINAL_FONT_SIZE_MAX });
    useTerminalSettingsStore.getState().increaseFontSize();
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE_MAX,
    );
  });

  it("clamps at TERMINAL_FONT_SIZE_MIN when decreasing past the bound", () => {
    useTerminalSettingsStore.setState({ fontSize: TERMINAL_FONT_SIZE_MIN });
    useTerminalSettingsStore.getState().decreaseFontSize();
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE_MIN,
    );
  });

  it("does not re-apply to terminals when already at a bound", () => {
    useTerminalSettingsStore.setState({ fontSize: TERMINAL_FONT_SIZE_MAX });
    useTerminalSettingsStore.getState().increaseFontSize();
    expect(mockApplyFontSizeToAllTerminals).not.toHaveBeenCalled();
  });
});

describe("terminalSettingsStore — resetFontSize", () => {
  it("returns fontSize to the default from a zoomed-in state", () => {
    useTerminalSettingsStore.setState({ fontSize: TERMINAL_FONT_SIZE_MAX });
    useTerminalSettingsStore.getState().resetFontSize();
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE,
    );
  });

  it("is a no-op when already at the default", () => {
    useTerminalSettingsStore.getState().resetFontSize();
    expect(mockApplyFontSizeToAllTerminals).not.toHaveBeenCalled();
  });
});

describe("terminalSettingsStore — live terminal side effect", () => {
  it("applies the new size to all live terminals on change", () => {
    useTerminalSettingsStore.getState().increaseFontSize();
    expect(mockApplyFontSizeToAllTerminals).toHaveBeenCalledWith(
      TERMINAL_FONT_SIZE + 1,
    );
  });
});

describe("terminalSettingsStore — persistence", () => {
  it("writes nexterm-terminal-settings with the Zustand envelope shape", () => {
    useTerminalSettingsStore.getState().increaseFontSize();
    const raw = localStorageMap.get("nexterm-terminal-settings");
    expect(raw).toBeDefined();
    const parsed = JSON.parse(raw!);
    expect(parsed.state.fontSize).toBe(TERMINAL_FONT_SIZE + 1);
    expect(parsed.version).toBe(0);
  });

  it("partialize persists only the settings values (no action functions)", () => {
    useTerminalSettingsStore.getState().increaseFontSize();
    const parsed = JSON.parse(
      localStorageMap.get("nexterm-terminal-settings")!,
    );
    expect(Object.keys(parsed.state).sort()).toEqual([
      "copyOnSelect",
      "fontSize",
      "rightClickPaste",
    ]);
  });

  it("persists the mouse-behavior toggles", () => {
    useTerminalSettingsStore.getState().setCopyOnSelect(true);
    useTerminalSettingsStore.getState().setRightClickPaste(true);
    const parsed = JSON.parse(
      localStorageMap.get("nexterm-terminal-settings")!,
    );
    expect(parsed.state.copyOnSelect).toBe(true);
    expect(parsed.state.rightClickPaste).toBe(true);
  });
});

describe("terminalSettingsStore — mouse behavior toggles", () => {
  it("defaults copyOnSelect to true (behavior shipped always-on before it was configurable)", () => {
    expect(useTerminalSettingsStore.getState().copyOnSelect).toBe(true);
  });

  it("defaults rightClickPaste to true (behavior shipped always-on before it was configurable)", () => {
    expect(useTerminalSettingsStore.getState().rightClickPaste).toBe(true);
  });

  it("setCopyOnSelect enables and disables the toggle", () => {
    useTerminalSettingsStore.getState().setCopyOnSelect(true);
    expect(useTerminalSettingsStore.getState().copyOnSelect).toBe(true);
    useTerminalSettingsStore.getState().setCopyOnSelect(false);
    expect(useTerminalSettingsStore.getState().copyOnSelect).toBe(false);
  });

  it("setRightClickPaste enables and disables the toggle", () => {
    useTerminalSettingsStore.getState().setRightClickPaste(true);
    expect(useTerminalSettingsStore.getState().rightClickPaste).toBe(true);
    useTerminalSettingsStore.getState().setRightClickPaste(false);
    expect(useTerminalSettingsStore.getState().rightClickPaste).toBe(false);
  });

  it("toggling one behavior leaves the other untouched", () => {
    useTerminalSettingsStore.getState().setRightClickPaste(false);
    expect(useTerminalSettingsStore.getState().copyOnSelect).toBe(true);
  });

  it("toggling a behavior does not refit live terminals", () => {
    useTerminalSettingsStore.getState().setCopyOnSelect(true);
    expect(mockApplyFontSizeToAllTerminals).not.toHaveBeenCalled();
  });
});

describe("clampFontSize", () => {
  it("passes through an in-range value", () => {
    expect(clampFontSize(16)).toBe(16);
  });

  it("clamps below the minimum", () => {
    expect(clampFontSize(2)).toBe(TERMINAL_FONT_SIZE_MIN);
  });

  it("clamps above the maximum", () => {
    expect(clampFontSize(999)).toBe(TERMINAL_FONT_SIZE_MAX);
  });

  it("falls back to the default for non-finite input", () => {
    expect(clampFontSize(Number.NaN)).toBe(TERMINAL_FONT_SIZE);
  });
});
