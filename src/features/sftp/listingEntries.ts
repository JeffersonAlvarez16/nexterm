import type { FileEntry } from "../../lib/types";
import { joinRemotePath, normalizeRemotePath } from "./remotePath";

// Match CompactListingEntry in the sftp_list_dir IPC command. Regular files
// omit kind; symlink kinds carry the lookup result without another field.
export type CompactRemoteEntry = readonly [
    name: string, size: number, modified: number | null, permissions: number,
    kind?: 1 | 2 | 3 | 4 | 5 | 6,
];
export type ListingEntry = FileEntry | CompactRemoteEntry;

export function isCompact(entry: ListingEntry | { path: string }): entry is CompactRemoteEntry {
    return Array.isArray(entry);
}

export function listingName(entry: ListingEntry): string {
    return isCompact(entry) ? entry[0] : entry.name;
}

export function listingPath(entry: ListingEntry, directory: string): string {
    return isCompact(entry) ? joinRemotePath(directory, entry[0]) : entry.path;
}

export function remoteEntryName(directory: string, path: string): string | undefined {
    const dir = normalizeRemotePath(directory);
    const prefix = dir === "/" ? dir : `${dir}/`;
    return path.startsWith(prefix) ? path.slice(prefix.length) : undefined;
}

function typeIndex(kind: CompactRemoteEntry[4]): number {
    if (kind === undefined) return 0;
    if (kind === 1) return 1;
    return kind === 5 ? 3 : 2;
}

const FILE_TYPES = ["file", "directory", "symlink", "other"] as const;
// At most four types × 4096 permission bit patterns. Cache by pattern, not
// entry, so permission sorting never builds an extra string per row.
const permissionStrings = new Map<number, string>();

export function listingPermissions(entry: ListingEntry): string {
    if (!isCompact(entry)) return entry.permissionsStr;
    const type = typeIndex(entry[4]);
    const mode = entry[3] & 0o7777;
    const key = 4096 * type + mode;
    const cached = permissionStrings.get(key);
    if (cached !== undefined) return cached;

    // Match Rust's format_unix_permissions, including special bits without x.
    let text = "-dl?"[type]!;
    for (let index = 0; index < 3; index++) {
        const bits = mode >> (6 - 3 * index);
        const special = (mode & (0o4000 >> index)) !== 0;
        text += (bits & 4) ? "r" : "-";
        text += (bits & 2) ? "w" : "-";
        text += special ? (bits & 1 ? "sst"[index]! : "SST"[index]!) : (bits & 1 ? "x" : "-");
    }
    permissionStrings.set(key, text);
    return text;
}

/** Materialize only visible rows and the entries passed to existing actions. */
export function materializeEntry(entry: ListingEntry, directory: string): FileEntry {
    if (!isCompact(entry)) return entry;
    const [name, size, modified, permissions, kind] = entry;
    const linkTarget = kind === 2 ? "directory" : kind === 3 ? "file" : kind === 4 ? "broken" : undefined;
    return {
        name, path: listingPath(entry, directory), size, modified, permissions,
        fileType: FILE_TYPES[typeIndex(kind)]!, permissionsStr: listingPermissions(entry),
        accessed: null, owner: null, group: null, ...(linkTarget && { linkTarget }),
    };
}

/** Match a selection without building a path for every row in the directory. */
export function selectedRemoteEntries(entries: CompactRemoteEntry[], directory: string, selected: Set<string>): FileEntry[] {
    const names = new Map<string, CompactRemoteEntry | undefined>();
    for (const path of selected) {
        const name = remoteEntryName(directory, path);
        if (name !== undefined) names.set(name, undefined);
    }
    let missing = names.size;
    if (missing === 0) return [];
    for (const entry of entries) {
        if (names.has(entry[0]) && !names.get(entry[0])) {
            names.set(entry[0], entry);
            if (--missing === 0) break;
        }
    }
    // Toolbar transfers historically process the selection in insertion order.
    return Array.from(names.values()).flatMap((entry) => entry ? [materializeEntry(entry, directory)] : []);
}
