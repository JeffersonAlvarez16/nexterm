import { open } from "@tauri-apps/plugin-dialog";
import { useI18n, type TranslationKey } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { SessionId } from "../../lib/types";
import { archiveParent, selectedTargets, type ArchiveRow } from "./archiveEntries";
import {
  closeArchive, currentArchive, hasPendingArchiveWork, isDraftDirty, levelPatch, normalizeText,
  requestArchiveCancel, runArchiveOperation, updateArchive, type ArchiveRecord, type Encoding,
  type ExtractResult, type Level, type ReadText,
} from "./archiveModel";

export interface ArchivePrompt {
  title: TranslationKey;
  body: TranslationKey;
  button: TranslationKey;
  confirm: () => void;
  count?: number;
  danger?: boolean;
  latin?: boolean;
}

export function useArchiveActions({ sessionId, record, prompt, onLocation, focusGrid }: {
  sessionId: SessionId;
  record: ArchiveRecord;
  prompt: (value: ArchivePrompt) => void;
  onLocation: (name?: string, directory?: boolean) => void;
  focusGrid: () => void;
}) {
  const { t } = useI18n();
  const { level, token, trail, folder, draft } = record;
  function args(current: { view: { archiveId: string }; level: Level }) {
    return { archiveId: current.view.archiveId, chain: current.level.chain };
  }
  const run = (perform: Parameters<typeof runArchiveOperation>[2], handle?: Parameters<typeof runArchiveOperation>[3]) =>
    void runArchiveOperation(sessionId, level, perform, handle);
  const patch = (value: Partial<ArchiveRecord>) => updateArchive(sessionId, token, value);
  const admissible = () => {
    const current = currentArchive(sessionId);
    return current?.token === token && current.level === level && !current.lost && !current.activity && !isDraftDirty(current.draft);
  };
  const canNavigate = () => admissible() && !currentArchive(sessionId)?.draft;

  function navigateFolder(name: string, returnTo?: string, directory = true) {
    if (!canNavigate()) return;
    patch({ folder: name, error: undefined, extract: undefined });
    onLocation(returnTo, directory);
  }

  function navigateLevel(depth: number, destination?: string) {
    if (!level || !canNavigate()) return;
    const child = trail[depth];
    const target = destination ?? (child ? archiveParent(child) : "");
    const origin = child ?? folder;
    const prefix = target ? `${target}/` : "";
    const first = origin.startsWith(prefix) ? origin.slice(prefix.length).split("/")[0] : undefined;
    const returnTo = first ? prefix + first : undefined;
    const isDirectory = !child || returnTo !== child;
    if (depth === trail.length) { navigateFolder(target, returnTo, isDirectory); return; }
    run(async (current, alive) => {
      const result = await tauriInvoke<Level>("archive_level", { archiveId: current.view.archiveId, chain: current.level.chain.slice(0, depth) });
      if (!alive()) return;
      onLocation(returnTo, isDirectory);
      return levelPatch(current, result, trail.slice(0, depth), target);
    });
  }

  function up() {
    if (folder) navigateFolder(archiveParent(folder), folder);
    else if (trail.length) navigateLevel(trail.length - 1);
  }

  function read(row: ArchiveRow, encoding: Encoding = "utf-8") {
    const entry = row.entry;
    if (!entry || !canNavigate()) return;
    if (entry.ambiguous) { patch({ error: { code: "ambiguous" } }); return; }
    run(async (current, alive) => {
      const source = await tauriInvoke<ReadText>("archive_read_text", { ...args(current), entryId: entry.id, encoding });
      if (!alive()) return;
      const content = normalizeText(source.text);
      return { draft: { source, name: row.name, entryId: entry.id, revision: current.level.revision, content, baseline: content } };
    }, (error) => {
      if (error.code !== "not_utf8" || encoding !== "utf-8" || !/\.properties$/i.test(entry.name)) return false;
      prompt({ title: "archive.encoding", body: "archive.latinPrompt", button: "archive.openText", latin: true, confirm: () => read(row, "latin-1") });
      return true;
    });
  }

  function openRow(row: ArchiveRow) {
    if (!level || !canNavigate()) return;
    if (row.directory) { navigateFolder(row.name); return; }
    if (row.entry?.ambiguous) { patch({ error: { code: "ambiguous" } }); return; }
    if (!row.entry?.archive) { read(row); return; }
    const entryId = row.entry.id;
    run(async (current, alive) => {
      const result = await tauriInvoke<Level>("archive_level", { archiveId: current.view.archiveId, chain: [...current.level.chain, entryId] });
      if (!alive()) return;
      onLocation();
      return levelPatch(current, result, [...trail, row.name], "");
    });
  }

  function writeText() {
    if (!draft || !isDraftDirty(draft)) return;
    const changed = { code: "text_target_changed" };
    if (level?.revision !== draft.revision || !level.entries.some(entry => entry.id === draft.entryId && !entry.ambiguous && !entry.directory)) {
      patch({ error: changed });
      return;
    }
    run(async (current) => {
      // The textarea provides normalized text. Rust owns restoring line endings and BOM.
      const result = await tauriInvoke<Level>("archive_write_text", {
        ...args(current), entryId: draft.entryId, text: draft.content, encoding: draft.source.encoding,
      });
      const next = result.entries.find(entry => entry.id === result.editedEntryId && !entry.ambiguous && !entry.directory);
      return next
        ? { ...levelPatch(current, result), draft: { ...draft, entryId: next.id, revision: result.revision, baseline: draft.content } }
        : { ...levelPatch(current, result), error: changed };
    }, (error) => {
      if (error.code !== "stale" && error.code !== "not_found" && error.code !== "missing_entry" &&
          error.code !== "duplicate_name" && error.code !== "name_collision") return false;
      patch({ error: changed });
      return true;
    });
  }

  function closeEditor() {
    if (!draft || currentArchive(sessionId)?.activity) return;
    const close = () => { patch({ draft: undefined, error: undefined }); focusGrid(); };
    if (isDraftDirty(draft)) prompt({ title: "archive.textCloseTitle", body: "archive.textCloseBody", button: "archive.discardClose", danger: true, confirm: close });
    else close();
  }

  function add(localPaths?: string[], replaceExisting = false) {
    if (!canNavigate()) return;
    let chosen = localPaths;
    run(async (current, alive) => {
      if (!chosen) {
        const selection = await open({ multiple: true, directory: false, title: t("archive.add") });
        chosen = typeof selection === "string" ? [selection] : selection ?? [];
      }
      if (!chosen.length || !alive()) return;
      const result = await tauriInvoke<Level>("archive_add", { ...args(current), folder, localPaths: chosen, replaceExisting });
      return levelPatch(current, result);
    }, (error) => {
      if (error.code !== "duplicate_name" || replaceExisting || !chosen) return false;
      prompt({ title: "archive.replaceExisting", body: "archive.replaceBody", button: "archive.replaceExisting", danger: true, confirm: () => add(chosen, true) });
      return true;
    });
  }

  function replace(row: ArchiveRow) {
    const entry = row.entry;
    if (!entry || entry.ambiguous || row.directory || !canNavigate()) return;
    run(async (current, alive) => {
      const localPath = await open({ multiple: false, directory: false, title: t("archive.replace") });
      if (typeof localPath !== "string" || !alive()) return;
      return levelPatch(current, await tauriInvoke<Level>("archive_replace", { ...args(current), entryId: entry.id, localPath }));
    });
  }

  function remove(rows: ArchiveRow[]) {
    if (!rows.length || rows.some(row => row.entry?.ambiguous) || !canNavigate()) return;
    prompt({ title: "archive.deleteTitle", body: "archive.deleteBody", button: "archive.deleteSelected", danger: true, count: rows.length, confirm: () => run(async (current) => {
      const result = await tauriInvoke<Level>("archive_delete", { ...args(current), ...selectedTargets(rows) });
      return levelPatch(current, result);
    }) });
  }

  function extract(rows: ArchiveRow[]) {
    if (!rows.length || rows.some(row => row.entry?.ambiguous) || !canNavigate()) return;
    run(async (current, alive) => {
      const destination = await open({ multiple: false, directory: true, title: t("archive.chooseDestination") });
      if (typeof destination !== "string" || !alive()) return;
      const result = await tauriInvoke<ExtractResult>("archive_extract", { ...args(current), ...selectedTargets(rows), destination, overwrite: false });
      return { extract: result };
    });
  }

  function revert(changeId: string) {
    if (!admissible()) return;
    run(async (current, alive) => {
      const result = await tauriInvoke<Level>("archive_revert", { archiveId: current.view.archiveId, changeId });
      if (!alive()) return;
      if (trail.length || folder) onLocation(trail[0] ?? folder.split("/")[0], !trail.length);
      return { ...levelPatch(current, result, [], ""), draft: undefined };
    });
  }

  function discard() {
    prompt({ title: "archive.discardAll", body: "archive.discardBody", button: "archive.discardAll", danger: true, confirm: () => run(async (current, alive) => {
      const result = await tauriInvoke<Level>("archive_discard", { archiveId: current.view.archiveId });
      if (!alive()) return;
      onLocation();
      return { ...levelPatch({ ...current, signedTrails: [] }, result, [], ""), draft: undefined };
    }) });
  }

  function close() {
    const current = currentArchive(sessionId);
    if (current?.activity?.kind === "save") { requestArchiveCancel(sessionId); return; }
    if (current && hasPendingArchiveWork(current)) prompt({ title: "archive.closeTitle", body: "archive.closeBody", button: "archive.discardClose", danger: true, confirm: () => closeArchive(sessionId) });
    else closeArchive(sessionId);
  }

  return { add, close, closeEditor, discard, extract, navigateFolder, navigateLevel, openRow, patch, read, remove, replace, revert, up, writeText };
}
