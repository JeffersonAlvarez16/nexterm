// src/stores/terminalSettingsStore.ts — Persisted terminal appearance settings (Zustand)
//
// Dependency direction: terminalSettingsStore -> useTerminal (one-way, design decision D4).
// useTerminal NEVER imports this store at module top; it reads getState() lazily inside
// openTerminal and the zoom key handler (runtime, not module-eval time).

import { create } from "zustand";
import { persist } from "zustand/middleware";
import {
  TERMINAL_FONT_SIZE,
  TERMINAL_FONT_SIZE_MIN,
  TERMINAL_FONT_SIZE_MAX,
  TERMINAL_FONT_SIZE_STEP,
} from "../lib/constants";
import { applyFontSizeToAllTerminals } from "../features/terminal/useTerminal";

interface TerminalSettingsState {
  fontSize: number;
  copyOnSelect: boolean;
  rightClickPaste: boolean;
  increaseFontSize: () => void;
  decreaseFontSize: () => void;
  resetFontSize: () => void;
  setCopyOnSelect: (enabled: boolean) => void;
  setRightClickPaste: (enabled: boolean) => void;
}

/** Clamps a font size into [MIN, MAX]. Non-finite input falls back to the default
 *  so a corrupt persisted value can never produce an unrenderable terminal. */
export function clampFontSize(size: number): number {
  if (!Number.isFinite(size)) return TERMINAL_FONT_SIZE;
  return Math.min(
    TERMINAL_FONT_SIZE_MAX,
    Math.max(TERMINAL_FONT_SIZE_MIN, size),
  );
}

export const useTerminalSettingsStore = create<TerminalSettingsState>()(
  persist(
    (set, get) => {
      const setFontSize = (next: number) => {
        const clamped = clampFontSize(next);
        if (clamped === get().fontSize) return; // already at the bound — skip the refit
        set({ fontSize: clamped });
        applyFontSizeToAllTerminals(clamped);
      };

      return {
        fontSize: TERMINAL_FONT_SIZE,
        // Default ON: both behaviors shipped always-on before they became
        // configurable, so upgrading must not silently change terminal UX.
        copyOnSelect: true,
        rightClickPaste: true,
        increaseFontSize: () =>
          setFontSize(get().fontSize + TERMINAL_FONT_SIZE_STEP),
        decreaseFontSize: () =>
          setFontSize(get().fontSize - TERMINAL_FONT_SIZE_STEP),
        resetFontSize: () => setFontSize(TERMINAL_FONT_SIZE),
        setCopyOnSelect: (enabled) => set({ copyOnSelect: enabled }),
        setRightClickPaste: (enabled) => set({ rightClickPaste: enabled }),
      };
    },
    {
      name: "nexterm-terminal-settings",
      partialize: (s) => ({
        fontSize: s.fontSize,
        copyOnSelect: s.copyOnSelect,
        rightClickPaste: s.rightClickPaste,
      }),
      // version: 0 (Zustand default) — matches themeStore/workspaceStore convention.
      // Rehydrated values are clamped: a hand-edited or corrupt fontSize must never
      // escape the supported range.
      merge: (persisted, current) => {
        const p = persisted as Partial<TerminalSettingsState>;
        return {
          ...current,
          fontSize: clampFontSize(p?.fontSize ?? TERMINAL_FONT_SIZE),
          copyOnSelect: p?.copyOnSelect !== false,
          rightClickPaste: p?.rightClickPaste !== false,
        };
      },
    },
  ),
);
