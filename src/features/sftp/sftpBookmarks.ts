// features/sftp/sftpBookmarks.ts — SFTP Directory Bookmarks (Quick Jump)
//
// Manages persistent directory bookmarks for both remote and local SFTP panes,
// enabling users to quickly jump to frequently used paths without manual navigation.

import type { PaneSource } from "./sftp.types";

export interface SftpBookmark {
  id: string;
  name: string;
  path: string;
  isDefault?: boolean;
}

export const DEFAULT_REMOTE_BOOKMARKS: SftpBookmark[] = [
  { id: "default-remote-var-log", name: "System Logs", path: "/var/log", isDefault: true },
  { id: "default-remote-etc", name: "Configuration", path: "/etc", isDefault: true },
  { id: "default-remote-var-www", name: "Web Root", path: "/var/www", isDefault: true },
  { id: "default-remote-home", name: "Home", path: "/home", isDefault: true },
  { id: "default-remote-tmp", name: "Temporary", path: "/tmp", isDefault: true },
];

export const DEFAULT_LOCAL_BOOKMARKS: SftpBookmark[] = [
  { id: "default-local-home", name: "User Home", path: "~", isDefault: true },
  { id: "default-local-downloads", name: "Downloads", path: "~/Downloads", isDefault: true },
  { id: "default-local-documents", name: "Documents", path: "~/Documents", isDefault: true },
  { id: "default-local-tmp", name: "Temporary", path: "/tmp", isDefault: true },
];

export const BOOKMARKS_STORAGE_PREFIX = "nexterm:sftp:bookmarks:";

export function getBookmarksStorageKey(source: PaneSource, scope?: string): string {
  return scope
    ? `${BOOKMARKS_STORAGE_PREFIX}${source}:${scope}`
    : `${BOOKMARKS_STORAGE_PREFIX}${source}`;
}

export function getDefaultBookmarks(source: PaneSource): SftpBookmark[] {
  const defaults = source === "remote" ? DEFAULT_REMOTE_BOOKMARKS : DEFAULT_LOCAL_BOOKMARKS;
  return defaults.map((b) => ({ ...b }));
}

function getSafeStorage(): Storage | null {
  if (typeof window !== "undefined" && window.localStorage) {
    return window.localStorage;
  }
  return null;
}

export function normalizeBookmarkPath(path: string): string {
  if (!path) return "";
  const trimmed = path.trim();
  if (trimmed.length > 1 && trimmed.endsWith("/")) {
    return trimmed.replace(/\/+$/, "");
  }
  return trimmed;
}

export function getDefaultBookmarkName(path: string): string {
  const normalized = normalizeBookmarkPath(path);
  if (!normalized || normalized === "/" || normalized === "~") {
    return normalized || "Root";
  }
  const parts = normalized.split("/").filter(Boolean);
  return parts[parts.length - 1] || normalized;
}

export function isPathBookmarked(bookmarks: SftpBookmark[], path: string): boolean {
  if (!path) return false;
  const normalized = normalizeBookmarkPath(path);
  return bookmarks.some((b) => normalizeBookmarkPath(b.path) === normalized);
}

export function getBookmarks(source: PaneSource, scope?: string): SftpBookmark[] {
  const storage = getSafeStorage();
  if (!storage) {
    return getDefaultBookmarks(source);
  }

  const key = getBookmarksStorageKey(source, scope);
  try {
    const raw = storage.getItem(key);
    if (!raw) {
      return getDefaultBookmarks(source);
    }
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return parsed;
    }
    return getDefaultBookmarks(source);
  } catch {
    return getDefaultBookmarks(source);
  }
}

export function saveBookmarks(
  source: PaneSource,
  bookmarks: SftpBookmark[],
  scope?: string,
): void {
  const storage = getSafeStorage();
  if (!storage) return;

  const key = getBookmarksStorageKey(source, scope);
  try {
    storage.setItem(key, JSON.stringify(bookmarks));
  } catch (err) {
    console.error("Failed to save SFTP bookmarks to localStorage", err);
  }
}

export function addBookmark(
  source: PaneSource,
  bookmark: { name?: string; path: string; id?: string },
  scope?: string,
): SftpBookmark[] {
  const current = getBookmarks(source, scope);
  const normalizedPath = normalizeBookmarkPath(bookmark.path);
  const name = bookmark.name?.trim() || getDefaultBookmarkName(normalizedPath);
  const id = bookmark.id || `custom-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;

  const existingIndex = current.findIndex(
    (b) => normalizeBookmarkPath(b.path) === normalizedPath,
  );

  let updated: SftpBookmark[];
  if (existingIndex >= 0) {
    updated = current.map((b, idx) =>
      idx === existingIndex ? { ...b, name: bookmark.name?.trim() || b.name } : b,
    );
  } else {
    const newBookmark: SftpBookmark = {
      id,
      name,
      path: normalizedPath,
      isDefault: false,
    };
    updated = [...current, newBookmark];
  }

  saveBookmarks(source, updated, scope);
  return updated;
}

export function removeBookmark(
  source: PaneSource,
  idOrPath: string,
  scope?: string,
): SftpBookmark[] {
  const current = getBookmarks(source, scope);
  const normalizedInput = normalizeBookmarkPath(idOrPath);
  const updated = current.filter(
    (b) => b.id !== idOrPath && b.path !== idOrPath && normalizeBookmarkPath(b.path) !== normalizedInput,
  );
  saveBookmarks(source, updated, scope);
  return updated;
}

export function resetBookmarks(source: PaneSource, scope?: string): SftpBookmark[] {
  const storage = getSafeStorage();
  if (storage) {
    const key = getBookmarksStorageKey(source, scope);
    try {
      storage.removeItem(key);
    } catch {
      // Ignore storage errors
    }
  }
  return getDefaultBookmarks(source);
}

