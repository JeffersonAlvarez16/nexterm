// features/sftp/filePaneLogic.ts — Pure presentation logic for FilePane
//
// Sorting, filtering, formatting and selection/keyboard decision helpers.
// Kept free of React so they can be unit-tested directly.

import type { FileEntry, SearchResult } from "../../lib/types";
import type { TranslationKey } from "../../lib/i18n";
import type { SortConfig } from "./sftp.types";
import type { SearchMode } from "./filePaneTypes";
import { isCompact, listingName, listingPath, listingPermissions, materializeEntry, remoteEntryName, type ListingEntry } from "./listingEntries";

/** Check if an entry is navigable (directory or symlink pointing to a directory). */
export function isNavigable(entry: ListingEntry): boolean {
  if (isCompact(entry)) return entry[4] === 1 || entry[4] === 2;
  return (
    entry.fileType === "directory" ||
    (entry.fileType === "symlink" && entry.linkTarget === "directory")
  );
}

/** Check if an entry can be opened as a file (file or symlink pointing to a file). */
export function isOpenableFile(entry: FileEntry): boolean {
  return (
    entry.fileType === "file" ||
    (entry.fileType === "symlink" && entry.linkTarget === "file")
  );
}

export function getFileIcon(entry: FileEntry): string {
  if (entry.fileType === "directory") return "\u{1F4C1}";
  if (entry.fileType === "symlink") {
    // Symlink to directory: folder with link overlay
    if (entry.linkTarget === "directory") return "\u{1F4C2}";
    // Broken symlink
    if (entry.linkTarget === "broken") return "\u26D3\uFE0F";
    // Symlink to file: link icon
    return "\u{1F517}";
  }
  // File type detection by extension
  const ext = entry.name.split(".").pop()?.toLowerCase() ?? "";
  if (["jpg", "jpeg", "png", "gif", "svg", "webp", "ico"].includes(ext))
    return "\u{1F5BC}";
  if (["mp3", "wav", "flac", "ogg", "m4a"].includes(ext)) return "\u{1F3B5}";
  if (["mp4", "mkv", "avi", "mov", "webm"].includes(ext)) return "\u{1F3AC}";
  if (["zip", "tar", "gz", "bz2", "xz", "7z", "rar"].includes(ext))
    return "\u{1F4E6}";
  if (
    [
      "js",
      "ts",
      "tsx",
      "jsx",
      "py",
      "rs",
      "go",
      "rb",
      "java",
      "c",
      "cpp",
      "h",
    ].includes(ext)
  )
    return "\u{1F4DD}";
  return "\u{1F4C4}";
}

export function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.floor(Math.log(bytes) / Math.log(1024));
  const val = bytes / 1024 ** i;
  return `${val.toFixed(i > 0 ? 1 : 0)} ${units[i]}`;
}

export function formatDate(timestamp: number | null): string {
  if (timestamp === null) return "\u2014";
  const date = new Date(timestamp * 1000);
  const now = Date.now();
  const diff = now - date.getTime();

  if (diff < 60_000) return "just now";
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)}m ago`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)}h ago`;
  if (diff < 604_800_000) return `${Math.floor(diff / 86_400_000)}d ago`;

  return date.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year:
      date.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
  });
}

const NAME_COLLATOR = new Intl.Collator(undefined, { sensitivity: "base" });
export const SORT_RUN_SIZE = 4_096;

function entryComparator(sort: SortConfig) {
  const dir = sort.direction === "asc" ? 1 : -1;
  return (a: ListingEntry, b: ListingEntry) => {
    // Directories (and symlinks to directories) always first
    const aIsDir = isNavigable(a);
    const bIsDir = isNavigable(b);
    if (aIsDir && !bIsDir) return -1;
    if (!aIsDir && bIsDir) return 1;

    switch (sort.field) {
      case "name":
        return dir * NAME_COLLATOR.compare(listingName(a), listingName(b));
      case "size":
        return dir * ((isCompact(a) ? a[1] : a.size) - (isCompact(b) ? b[1] : b.size));
      case "modified":
        return dir * (((isCompact(a) ? a[2] : a.modified) ?? 0) - ((isCompact(b) ? b[2] : b.modified) ?? 0));
      case "permissions":
        return dir * listingPermissions(a).localeCompare(listingPermissions(b));
      default:
        return 0;
    }
  };
}

export function sortEntries<T extends ListingEntry>(entries: T[], sort: SortConfig): T[] {
  return [...entries].sort(entryComparator(sort));
}

/** Stable merge of small native sorts; yield to input and paint between slices. */
export async function sortEntriesInSlices<T extends ListingEntry>(
  entries: T[], sort: SortConfig, signal: AbortSignal,
): Promise<T[] | undefined> {
  const compare = entryComparator(sort);
  let source: T[] = new Array(entries.length);
  let target: T[] = new Array(entries.length);
  let deadline = performance.now() + 8;
  const yieldToUi = async () => {
    if (performance.now() >= deadline) {
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
      deadline = performance.now() + 8;
    }
    return !signal.aborted;
  };

  for (let start = 0; start < entries.length; start += SORT_RUN_SIZE) {
    const run = entries.slice(start, start + SORT_RUN_SIZE).sort(compare);
    for (let i = 0; i < run.length; i++) source[start + i] = run[i]!;
    if (!(await yieldToUi())) return;
  }
  for (let width = SORT_RUN_SIZE; width < entries.length; width *= 2) {
    for (let start = 0; start < entries.length; start += width * 2) {
      const middle = Math.min(start + width, entries.length);
      const end = Math.min(start + width * 2, entries.length);
      let left = start;
      let right = middle;
      for (let i = start; i < end; i++) {
        if (left < middle && (right === end || compare(source[left]!, source[right]!) <= 0)) {
          target[i] = source[left++]!;
        } else {
          target[i] = source[right++]!;
        }
        if ((i + 1) % SORT_RUN_SIZE === 0 && !(await yieldToUi())) return;
      }
    }
    [source, target] = [target, source];
  }
  return source;
}

/** Apply the local name filter, active only in "filter" search mode. */
export function filterEntries<T extends ListingEntry>(
  entries: T[],
  searchQuery: string | undefined,
  searchMode: SearchMode | undefined,
): T[] {
  if (!searchQuery || searchMode !== "filter") return entries;
  const q = searchQuery.toLowerCase();
  return entries.filter((e) => listingName(e).toLowerCase().includes(q));
}

export function nextSortConfig(
  prev: SortConfig,
  field: SortConfig["field"],
): SortConfig {
  return {
    field,
    direction:
      prev.field === field && prev.direction === "asc" ? "desc" : "asc",
  };
}

/** Translation key for the empty-listing message. */
export function emptyStateKey(
  searchQuery: string | undefined,
  searchMode: SearchMode | undefined,
): TranslationKey {
  if (searchQuery && searchMode === "filter") return "sftp.noFilterMatch";
  if (searchMode === "search" && searchQuery) return "sftp.noSearchResults";
  return "sftp.emptyDir";
}

/** Compute the next selection for a row click, honouring ctrl/meta toggle and shift range. */
export function nextRowClickSelection(
  entry: FileEntry,
  modifiers: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean },
  selectedEntries: Set<string> | undefined,
  sortedEntries: ListingEntry[],
  directory = "",
): Set<string> {
  if (modifiers.ctrlKey || modifiers.metaKey) {
    const next = new Set(selectedEntries);
    if (next.has(entry.path)) {
      next.delete(entry.path);
    } else {
      next.add(entry.path);
    }
    return next;
  }

  if (modifiers.shiftKey && selectedEntries && selectedEntries.size > 0) {
    const lastSelected = Array.from(selectedEntries).pop();
    if (!lastSelected) return new Set([entry.path]);
    const lastName = remoteEntryName(directory, lastSelected);
    const lastIdx = sortedEntries.findIndex((e) => isCompact(e) ? e[0] === lastName : e.path === lastSelected);
    const curIdx = sortedEntries.findIndex((e) => isCompact(e) ? e[0] === entry.name : e.path === entry.path);
    if (lastIdx < 0 || curIdx < 0) return new Set([entry.path]);
    const [start, end] =
      lastIdx < curIdx ? [lastIdx, curIdx] : [curIdx, lastIdx];
    const next = new Set(selectedEntries);
    for (let i = start; i <= end; i++) {
      const e = sortedEntries[i];
      if (e) next.add(listingPath(e, directory));
    }
    return next;
  }

  return new Set([entry.path]);
}

/** Entries carried by a drag: the whole selection when the dragged row is part of it. */
export function draggedEntries(
  entry: FileEntry,
  selectedEntries: Set<string> | undefined,
  sortedEntries: ListingEntry[],
  directory = "",
): FileEntry[] {
  if (!selectedEntries?.has(entry.path)) return [entry];
  const selectedNames = new Set(Array.from(selectedEntries, (path) => remoteEntryName(directory, path)));
  return sortedEntries
    .filter((en) => isCompact(en) ? selectedNames.has(en[0]) : selectedEntries.has(en.path))
    .map((en) => materializeEntry(en, directory));
}

/** Serialize dragged entries, preserving fileType so folder transfers survive the drop. */
export function serializeDragPayload(entries: FileEntry[]): string {
  return JSON.stringify(
    entries.map((s) => ({
      path: s.path,
      name: s.name,
      fileType: s.fileType,
      size: s.size,
      linkTarget: s.linkTarget,
    })),
  );
}

/**
 * Rebuild FileEntry objects from a drag payload. Returns null for payloads that
 * are not a JSON array. Tolerates the old bare-path-string format.
 */
export function parseDragPayload(payload: string): FileEntry[] | null {
  let raw: unknown;
  try {
    raw = JSON.parse(payload);
  } catch {
    return null;
  }
  if (!Array.isArray(raw)) return null;

  return raw.map((item) => {
    const isObject = typeof item === "object" && item !== null;
    const obj = (isObject ? item : {}) as Partial<FileEntry>;
    const path = isObject ? (obj.path ?? "") : String(item);
    const name = obj.name ?? path.split("/").pop() ?? path;
    const fileType: FileEntry["fileType"] = obj.fileType ?? "file";
    return {
      name,
      path,
      fileType,
      size: obj.size ?? 0,
      permissions: 0,
      permissionsStr: "",
      modified: null,
      accessed: null,
      owner: null,
      group: null,
      linkTarget: obj.linkTarget,
    };
  });
}

/** Synthetic FileEntry for opening a search result in the viewer. */
export function searchResultEntry(result: SearchResult): FileEntry {
  return {
    name: result.fileName,
    path: result.path,
    fileType: "file",
    size: result.size,
    permissions: 0,
    permissionsStr: "",
    modified: null,
    accessed: null,
    owner: null,
    group: null,
  };
}

/** Whether a keypress starts/continues type-to-search (printable, no modifier combo). */
export function isTypeSearchKey(
  key: string,
  modifiers: { ctrlKey: boolean; metaKey: boolean; altKey: boolean },
): boolean {
  return (
    key.length === 1 &&
    !modifiers.ctrlKey &&
    !modifiers.metaKey &&
    !modifiers.altKey &&
    /^[a-zA-Z0-9\-._\s]$/.test(key)
  );
}

/** Index of the first entry whose name starts with the query (case-insensitive). */
export function findPrefixMatchIndex(
  entries: ListingEntry[],
  query: string,
): number {
  const lowerQuery = query.toLowerCase();
  return entries.findIndex((item) =>
    listingName(item).toLowerCase().startsWith(lowerQuery),
  );
}
