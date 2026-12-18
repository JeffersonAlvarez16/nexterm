// src/stores/themeStore.ts — Persisted theme selection (Zustand)
//
// Dependency direction: themeStore -> useTerminal (one-way, design decision D4).
// useTerminal NEVER imports themeStore at module top; it reads getState() lazily
// inside openTerminal (runtime, not module-eval time).

import { create } from "zustand";
import { persist } from "zustand/middleware";
import { type ThemeId, DEFAULT_THEME_ID, THEMES, isThemeId } from "../lib/themes";
import { applyThemeToAllTerminals } from "../features/terminal/useTerminal";

interface ThemeStoreState {
  themeId: ThemeId;
  setTheme: (id: ThemeId) => void;
}

/**
 * Applies theme side-effects: updates the CSS [data-theme] attribute on <html>
 * and re-colors all live xterm terminal instances.
 *
 * ThemeProvider also calls this on mount, matching the pre-React bootstrap in index.html.
 */
export function applyThemeSideEffects(id: ThemeId): void {
  document.documentElement.dataset.theme = id;
  applyThemeToAllTerminals(THEMES[id].terminalTheme);
}

export const useThemeStore = create<ThemeStoreState>()(
  persist(
    (set) => ({
      themeId: DEFAULT_THEME_ID,
      setTheme: (id) => {
        if (!isThemeId(id)) return;
        set({ themeId: id });
        applyThemeSideEffects(id);
      },
    }),
    {
      name: "nexterm-theme",
      partialize: (s) => ({ themeId: s.themeId }),
      // version: 0 (Zustand default) — matches workspaceStore convention
      // INVARIANT: themeId is always at path .state.themeId in the persisted JSON.
      // The FOUC inline script in index.html reads this path; keep it stable.
      //
      // MAJOR-3: validate rehydrated themeId — reject unknown values (e.g., "blue")
      // and fall back to DEFAULT_THEME_ID so a corrupt store never crashes.
      merge: (persisted, current) => {
        const p = persisted as Partial<ThemeStoreState>;
        const themeId = isThemeId(p?.themeId) ? p.themeId : DEFAULT_THEME_ID;
        return { ...current, themeId };
      },
    },
  ),
);
