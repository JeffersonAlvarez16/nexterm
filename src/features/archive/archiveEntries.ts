import type { Entry } from "./archiveModel";

export interface ArchiveRow { key: string; name: string; directory: boolean; entry?: Entry }
export const archiveBaseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);
export const archiveParent = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));

export function archiveRows(entries: Entry[], locale: string): ArchiveRow[] {
  const folders = new Map<string, ArchiveRow>();
  const files: ArchiveRow[] = [];
  const seen = new Map<string, number>();
  function ensureFolder(name: string) {
    for (let cursor = name; cursor && !folders.has(cursor); cursor = archiveParent(cursor)) {
      folders.set(cursor, { key: `folder:${cursor}`, name: cursor, directory: true });
    }
  }
  for (const entry of entries) {
    const name = entry.directory ? entry.name.replace(/\/+$/, "") : entry.name;
    if (entry.directory) {
      ensureFolder(name);
      const row = folders.get(name);
      if (row) row.entry = entry;
    } else {
      const occurrence = seen.get(name) ?? 0;
      seen.set(name, occurrence + 1);
      files.push({ key: `entry:${occurrence}:${name}`, name, directory: false, entry });
      ensureFolder(archiveParent(name));
    }
  }
  const collator = new Intl.Collator(locale, { numeric: true });
  const compare = (a: ArchiveRow, b: ArchiveRow) => collator.compare(a.name, b.name);
  return [...[...folders.values()].sort(compare), ...files.sort(compare)];
}

export function selectedTargets(rows: ArchiveRow[]) {
  const folders = new Set(rows.filter(row => row.directory).map(row => row.name));
  // A recursive folder selection already includes its descendants.
  function hasSelectedAncestor(name: string) {
    for (let parent = archiveParent(name); parent; parent = archiveParent(parent)) {
      if (folders.has(parent)) return true;
    }
    return false;
  }
  return {
    folders: [...folders].filter(name => !hasSelectedAncestor(name)),
    entryIds: rows.flatMap(row => row.entry && !row.directory && !hasSelectedAncestor(row.name) ? [row.entry.id] : []),
  };
}