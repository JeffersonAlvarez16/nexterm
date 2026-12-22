import { DEFAULT_THEME_ID, THEME_IDS, THEME_STORAGE_KEY } from "../themes";

// Self-contained so the same implementation runs as a classic script, without
// imports, before the parser reaches the application entry point.
function installTheme(ids: readonly string[], fallback: string, key: string): void {
  let id = fallback;
  try {
    const stored = JSON.parse(localStorage.getItem(key) ?? "null");
    const saved = stored?.state?.themeId;
    if (ids.includes(saved)) id = saved;
  } catch {
    // Storage may be unavailable or contain invalid JSON.
  }
  document.documentElement.dataset.theme = id;
}

export function themeBootstrapSource(): string {
  return `(${installTheme})(${JSON.stringify(THEME_IDS)}, ${JSON.stringify(DEFAULT_THEME_ID)}, ${JSON.stringify(THEME_STORAGE_KEY)});\n`;
}
