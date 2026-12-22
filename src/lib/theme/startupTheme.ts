import { DEFAULT_THEME_ID, isThemeId, THEME_STORAGE_KEY } from "../themes";

export function applyStartupTheme() {
  let savedTheme: unknown;
  try {
    const saved = JSON.parse(localStorage.getItem(THEME_STORAGE_KEY) ?? "null");
    savedTheme = saved?.state?.themeId;
  } catch {
    // Storage can be unavailable or contain invalid JSON.
  }
  document.documentElement.dataset.theme = isThemeId(savedTheme) ? savedTheme : DEFAULT_THEME_ID;
}
