// src/lib/theme/ThemeProvider.tsx — Applies [data-theme] on mount and on theme changes.
//
// The theme bootstrap sets data-theme synchronously before React
// mounts using the same persisted IDs and Graphite Orange fallback. Keep the
// saved ID explicit, including Lamplight, so it cannot pick up the default palette.

import { useEffect, type ReactNode } from "react";
import { useThemeStore } from "../../stores/themeStore";
import { applyThemeSideEffects } from "../../stores/themeStore";

interface ThemeProviderProps {
  children: ReactNode;
}

export function ThemeProvider({ children }: ThemeProviderProps) {
  const themeId = useThemeStore((s) => s.themeId);

  // Apply on every themeId change (including initial mount).
  // This is idempotent with the theme bootstrap.
  useEffect(() => {
    applyThemeSideEffects(themeId);
  }, [themeId]);

  return <>{children}</>;
}
