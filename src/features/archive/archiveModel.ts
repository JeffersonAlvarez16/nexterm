import { Channel } from "@tauri-apps/api/core";
import { create } from "zustand";
import type { TranslationKey } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { SessionId, TransferEvent } from "../../lib/types";

export type Encoding = "utf-8" | "latin-1";
export type ChangeKind = "added" | "changed" | "deleted";
export interface Entry {
  id: string;
  name: string;
  directory: boolean;
  size: number;
  compressedSize: number;
  stored: boolean;
  modified: string | null;
  signature: boolean;
  archive: boolean;
  ambiguous: boolean;
  state: "same" | "added" | "changed";
}
export interface Level {
  revision: number;
  chain: string[];
  signed: boolean;
  entries: Entry[];
  changes: { id: string; path: string[]; kind: ChangeKind; size: number | null }[];
}
export interface ArchiveView { archiveId: string; name: string; path: string; size: number; level: Level }
export interface ReadText { text: string; encoding: Encoding; bom: boolean; lineEnding: "lf" | "crlf" | "mixed" }
export interface Draft { name: string; source: ReadText; content: string; baseline: string }
export interface ExtractResult { written: number; skipped: { name: string; code: string }[] }
export interface SavedMetadata { uid: number | null; gid: number | null; mode: number }
export interface MetadataChange { file: SavedMetadata; backup: SavedMetadata }
export interface SaveFlags { allowRemoteChange: boolean; allowMetadataChange: boolean }
export const SAFE_FLAGS: SaveFlags = { allowRemoteChange: false, allowMetadataChange: false };
export type SaveOutcome =
  | { outcome: "saved"; path: string; backupPath: string; view: ArchiveView; warning?: string }
  | { outcome: "remoteChanged"; canConfirm: boolean; linkMoved: boolean; backupPath?: string }
  | { outcome: "cancelled"; backupPath?: string }
  | { outcome: "metadataChange"; detail: string; change: MetadataChange }
  | { outcome: "failed"; reason: "permission" | "space" | "io"; detail: string; paths: string[] }
  | { outcome: "uncertain"; detail: string; paths: string[] };

export function isSaveQuestion(result: SaveOutcome | undefined): result is Extract<SaveOutcome, { outcome: "remoteChanged" | "metadataChange" }> {
  return result?.outcome === "metadataChange" || (result?.outcome === "remoteChanged" && result.canConfirm && !result.linkMoved);
}

export interface ArchiveError { code: string; detail?: string }
const errorKeys = {
  not_found: "archive.error.not_found",
  session_closed: "archive.error.session_closed",
  stale: "archive.error.stale",
  binary: "archive.error.binary",
  not_utf8: "archive.error.not_utf8",
  not_encodable: "archive.error.not_encodable",
  local_file: "archive.error.local_file",
  io: "archive.error.io",
  cancelled: "archive.error.cancelled",
  busy: "archive.error.busy",
  duplicate_name: "archive.error.duplicate_name",
  text_limit: "archive.error.text_limit",
  ambiguous: "archive.error.ambiguous",
  structure: "archive.error.damaged",
  multiple_ends: "archive.error.multiple_ends",
  overlap: "archive.error.overlap",
  header_mismatch: "archive.error.header_mismatch",
  size_mismatch: "archive.error.size_mismatch",
  crc_mismatch: "archive.error.crc_mismatch",
  unsafe_name: "archive.error.unsafe_path",
  name_collision: "archive.error.name_collision",
  missing_entry: "archive.error.not_found",
  is_directory: "archive.error.is_directory",
  conflicting_change: "archive.error.conflicting_change",
  invalid_date: "archive.error.invalid_date",
  verification: "archive.error.verification",
  compression: "archive.error.compression",
  encrypted: "archive.error.encrypted",
  zip64: "archive.error.zip64",
  split: "archive.error.split",
  archive_limit: "archive.error.archive_limit",
  entry_limit: "archive.error.entry_limit",
  count_limit: "archive.error.count_limit",
  depth_limit: "archive.error.depth_limit",
  total_limit: "archive.error.expansion_limit",
  unsupported_method: "archive.error.unsupported_method",
  unsupported_flags: "archive.error.unsupported_flags",
  read_only: "archive.error.read_only",
  permission: "archive.error.permission",
  space: "archive.error.space",
} satisfies Record<string, TranslationKey>;

export function errorKey(code: string): TranslationKey {
  return Object.prototype.hasOwnProperty.call(errorKeys, code) ? errorKeys[code as keyof typeof errorKeys] : "archive.error.fallback";
}

export function archiveError(error: unknown): ArchiveError {
  if (error instanceof Error && "cause" in error && error.cause !== undefined) return archiveError(error.cause);
  if (error && typeof error === "object" && "code" in error && typeof error.code === "string") {
    return { code: error.code, detail: "detail" in error && typeof error.detail === "string" ? error.detail : undefined };
  }
  if (typeof error === "string" && /^[a-z0-9_]+$/.test(error)) return { code: error };
  return { code: "io", detail: error instanceof Error ? error.message : typeof error === "string" ? error : undefined };
}

interface Activity {
  id: string;
  kind: "open" | "save" | "entry";
  progress?: { bytes: number; total: number };
  cancelRequested?: boolean;
}
export interface ArchiveRecord {
  token: string;
  path: string;
  view?: ArchiveView;
  level?: Level;
  trail: string[];
  folder: string;
  signedTrails: string[][];
  activity?: Activity;
  draft?: Draft;
  error?: ArchiveError;
  lost?: boolean;
  extract?: ExtractResult;
  save?: { attempt: string; result: SaveOutcome; flags: SaveFlags; review: boolean };
  recoveryPaths: string[];
}

export const useArchiveState = create<{ archives: Record<SessionId, ArchiveRecord> }>(() => ({ archives: {} }));
const records = () => useArchiveState.getState().archives;
export const currentArchive = (sessionId: SessionId) => records()[sessionId];

function assign(sessionId: SessionId, record: ArchiveRecord) {
  useArchiveState.setState({ archives: { ...records(), [sessionId]: record } });
}

export function updateArchive(sessionId: SessionId, token: string, patch: Partial<ArchiveRecord>) {
  const current = currentArchive(sessionId);
  if (current?.token === token) assign(sessionId, { ...current, ...patch });
}

const closeHandle = (archiveId: string) => tauriInvoke("archive_close", { archiveId }).catch(() => {});
export const isArchiveName = (name: string) => /\.(jar|war|ear|zip)$/i.test(name);
export const isDraftDirty = (draft: Draft | undefined) => !!draft && draft.content !== draft.baseline;
export const hasPendingArchiveWork = (record: ArchiveRecord) => !record.lost && (!!record.level?.changes.length || isDraftDirty(record.draft) || record.activity?.kind === "save");

function progressChannel(sessionId: SessionId, token: string, id: string) {
  const channel = new Channel<TransferEvent>();
  channel.onmessage = (event) => {
    const current = currentArchive(sessionId);
    const activity = current?.activity;
    if (current?.token !== token || activity?.id !== id || event.data.transferId !== id) return;
    if (event.event === "started" || event.event === "progress") {
      updateArchive(sessionId, token, { activity: { ...activity, progress: { bytes: event.event === "progress" ? event.data.bytesTransferred : 0, total: event.data.totalBytes } } });
    }
  };
  return channel;
}

export function openRemoteArchive(sessionId: SessionId, path: string) {
  const current = currentArchive(sessionId);
  if (current && !current.lost) return;
  const token = crypto.randomUUID();
  const id = crypto.randomUUID();
  assign(sessionId, { token, path, trail: [], folder: "", signedTrails: [], recoveryPaths: [], activity: { id, kind: "open" } });
  void tauriInvoke<ArchiveView>("archive_open", { sessionId, path, transferId: id, onProgress: progressChannel(sessionId, token, id) })
    .then((view) => {
      const record = currentArchive(sessionId);
      if (record?.token !== token || record.lost) { void closeHandle(view.archiveId); return; }
      updateArchive(sessionId, token, { path: view.path, view, activity: undefined, ...levelPatch(record, view.level, [], "") });
    })
    .catch((cause) => applyError(sessionId, token, cause));
}

export function requestArchiveCancel(sessionId: SessionId) {
  const record = currentArchive(sessionId);
  const activity = record?.activity;
  if (!record || !activity || activity.kind === "entry" || activity.cancelRequested) return;
  updateArchive(sessionId, record.token, { activity: { ...activity, cancelRequested: true } });
  void tauriInvoke("sftp_cancel_transfer", { sessionId, transferId: activity.id }).catch((cause) => {
    const active = currentArchive(sessionId)?.activity;
    if (active?.id === activity.id) updateArchive(sessionId, record.token, { activity: { ...active, cancelRequested: false }, error: archiveError(cause) });
  });
}

export function closeArchive(sessionId: SessionId) {
  const record = currentArchive(sessionId);
  if (!record) return;
  if (record.activity?.kind === "save") { requestArchiveCancel(sessionId); return; }
  const next = { ...records() };
  delete next[sessionId];
  useArchiveState.setState({ archives: next });
  if (record.view && !record.lost) void closeHandle(record.view.archiveId);
}

export function loseArchive(sessionId: SessionId) {
  const record = currentArchive(sessionId);
  if (!record || record.lost) return;
  updateArchive(sessionId, record.token, {
    lost: true, level: undefined, draft: undefined, extract: undefined,
    error: { code: "session_closed" },
    activity: record.activity?.kind === "save" ? record.activity : undefined,
  });
}

function applyError(sessionId: SessionId, token: string, cause: unknown) {
  const record = currentArchive(sessionId);
  if (record?.token !== token) return;
  const error = archiveError(cause);
  updateArchive(sessionId, token, { activity: undefined, error });
  if (error.code === "session_closed") loseArchive(sessionId);
}

export function levelPatch(record: ArchiveRecord, level: Level, trail = record.trail, folder = record.folder): Partial<ArchiveRecord> {
  // Remember that a level was signed even if a staged change removes its signature entry.
  const known = record.signedTrails;
  const seen = known.some(item => item.length === trail.length && item.every((part, i) => part === trail[i]));
  return { level, trail, folder, signedTrails: level.signed && !seen ? [...known, trail] : known,
    ...(record.level && record.level.revision !== level.revision ? { save: undefined } : {}) };
}

export function affectsSignedArchive(record: ArchiveRecord) {
  return record.signedTrails.some((trail) => record.level?.changes.some((change) =>
    change.path.length > trail.length && trail.every((name, i) => change.path[i] === name),
  ));
}

/** One operation per archive. A token covers close/reopen; the level snapshot covers replaced revisions. */
export async function runArchiveOperation(
  sessionId: SessionId,
  expected: Level | undefined,
  perform: (record: ArchiveRecord & { view: ArchiveView; level: Level }, alive: () => boolean) => Promise<Partial<ArchiveRecord> | undefined>,
  handle?: (error: ArchiveError) => boolean,
) {
  const record = currentArchive(sessionId);
  if (!record?.view || !record.level || record.level !== expected || record.lost || record.activity) return;
  const { token } = record;
  const id = crypto.randomUUID();
  const alive = () => {
    const latest = currentArchive(sessionId);
    return latest?.token === token && latest?.level === expected && latest.activity?.id === id && !latest.lost;
  };
  updateArchive(sessionId, token, { activity: { id, kind: "entry" }, error: undefined, extract: undefined });
  try {
    const patch = await perform({ ...record, view: record.view, level: record.level }, alive);
    if (alive()) updateArchive(sessionId, token, { ...patch, activity: undefined });
  } catch (cause) {
    if (!alive()) return;
    const error = archiveError(cause);
    if (error.code !== "session_closed" && handle?.(error)) updateArchive(sessionId, token, { activity: undefined });
    else applyError(sessionId, token, cause);
  }
}

export function saveArchive(sessionId: SessionId, expected: Level, flags: SaveFlags) {
  const record = currentArchive(sessionId);
  if (!record?.view || record.level !== expected || record.lost || record.activity || !expected.changes.length || isDraftDirty(record.draft)) return;
  const { token } = record;
  const id = crypto.randomUUID();
  updateArchive(sessionId, token, { activity: { id, kind: "save" }, save: undefined, error: undefined, extract: undefined });
  const alive = () => {
    const latest = currentArchive(sessionId);
    return latest?.token === token && latest.activity?.id === id && (latest.lost || latest.level === expected) ? latest : undefined;
  };
  void tauriInvoke<SaveOutcome>("archive_save", { archiveId: record.view.archiveId, ...flags, transferId: id, onProgress: progressChannel(sessionId, token, id) })
    .then((result) => {
      const latest = alive();
      if (!latest) return;
      const backup = (result.outcome === "remoteChanged" || result.outcome === "cancelled") && result.backupPath;
      const recoveryPaths = backup ? [...new Set([...latest.recoveryPaths, backup])] : latest.recoveryPaths;
      const saved = result.outcome === "saved" && !latest.lost ? {
        view: result.view, path: result.path, draft: undefined,
        ...levelPatch({ ...latest, signedTrails: [] }, result.view.level, [], ""),
      } : {};
      updateArchive(sessionId, token, { ...saved, activity: undefined, recoveryPaths, save: { attempt: id, result, flags, review: !latest.lost && !latest.activity?.cancelRequested } });
    })
    .catch((cause) => { if (alive()) applyError(sessionId, token, cause); });
}

export function pathsToCheck(record: ArchiveRecord): string[] {
  const result = record.save?.result;
  const paths = result && (result.outcome === "uncertain" || result.outcome === "failed") ? result.paths : [];
  const backup = result?.outcome === "saved" ? [result.backupPath] : [];
  return [...new Set([...record.recoveryPaths, ...paths, ...backup])];
}

export const normalizeText = (text: string) => text.replace(/\r\n?/g, "\n");
export function encodeDraft(draft: Draft) {
  if (draft.source.lineEnding === "lf") return draft.content;
  if (draft.source.lineEnding === "crlf") return draft.content.replace(/\n/g, "\r\n");
  // A textarea normalizes CRLF. Keep the original separators for the unchanged
  // prefix/suffix and reuse corresponding separators within the edited block.
  const before = draft.source.text.split(/\r\n|\r|\n/);
  const endings = draft.source.text.match(/\r\n|\r|\n/g) ?? [];
  const after = draft.content.split("\n");
  let prefix = 0;
  while (prefix < Math.min(before.length, after.length) && before[prefix] === after[prefix]) prefix++;
  let suffix = 0;
  while (suffix < Math.min(before.length, after.length) - prefix && before[before.length - 1 - suffix] === after[after.length - 1 - suffix]) suffix++;
  return after.map((line, i) => {
    if (i === after.length - 1) return line;
    const original = i >= after.length - suffix ? i + before.length - after.length : i;
    return line + (original < before.length - 1 && (i < before.length - suffix - 1 || i >= after.length - suffix) ? endings[original] : endings[Math.max(0, prefix - 1)] ?? "\n");
  }).join("");
}
