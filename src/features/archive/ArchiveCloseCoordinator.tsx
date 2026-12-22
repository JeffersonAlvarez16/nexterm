import { useEffect } from "react";
import { create } from "zustand";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { useI18n } from "../../lib/i18n";
import type { SessionId } from "../../lib/types";
import { useSessionStore } from "../../stores/sessionStore";
import { ArchiveConfirm, ArchivePaths, ArchiveRecovery } from "./ArchiveFeedback";
import { useAppExit } from "../lifecycle/exitModel";
import { closeArchive, hasPendingArchiveWork, loseArchive, requestArchiveCancel, useArchiveState, type ArchiveRecord } from "./archiveModel";

interface CloseRequest { kind: "session"; sessionId?: SessionId; onConfirm: () => void; activeSaves: Set<string> }
const useCloseRequests = create<{ queue: CloseRequest[] }>(() => ({ queue: [] }));

function affected(archives: Record<SessionId, ArchiveRecord>, sessionId?: SessionId) {
  return Object.entries(archives).filter(([id]) => sessionId === undefined || sessionId === id);
}

/** SSH disconnect protection. Application exits use the lifecycle coordinator. */
export function protectArchiveClose(kind: CloseRequest["kind"], onConfirm: () => void, sessionId?: SessionId): boolean {
  const { queue } = useCloseRequests.getState();
  if (queue.some(item => item.kind === kind && item.sessionId === sessionId)) return true;
  const targets = affected(useArchiveState.getState().archives, sessionId);
  const confirm = targets.some(([, record]) => hasPendingArchiveWork(record) || record.activity?.kind === "save" || record.recoveryPaths.length || record.uncertainSave);
  if (!confirm) {
    if (kind === "session" && sessionId) closeArchive(sessionId);
    return false;
  }
  const activeSaves = new Set(targets.flatMap(([, record]) => record.activity?.kind === "save" ? [record.activity.id] : []));
  useCloseRequests.setState({ queue: [...queue, { kind, onConfirm, sessionId, activeSaves }] });
  for (const [id, record] of targets) if (record.activity?.kind === "save") requestArchiveCancel(id);
  return true;
}

export interface CloseSaveResult {
  transferId: string;
  outcome: string;
  detail?: string | null;
  backupPath?: string | null;
  paths: string[];
}

/** The last save, plus an uncertain one until the user dismisses it: a later undo or retry must not hide its paths. */
export function archiveCloseResults(record: ArchiveRecord): CloseSaveResult[] {
  const results: CloseSaveResult[] = [];
  const { save, uncertainSave } = record;
  if (save && save.result.outcome !== "uncertain") {
    const { result, attempt } = save;
    results.push({
      transferId: attempt,
      outcome: result.outcome,
      detail: "detail" in result ? result.detail : undefined,
      backupPath: "backupPath" in result ? result.backupPath : undefined,
      paths: "paths" in result ? result.paths : [],
    });
  }
  if (uncertainSave) results.push({ transferId: `uncertain:${record.token}`, outcome: "uncertain", ...uncertainSave });
  return results;
}

export function CloseSaveResults({ results, recovery }: { results: CloseSaveResult[]; recovery: string[] }) {
  const { t } = useI18n();
  const backups = [...new Set(results.flatMap(r => r.outcome === "saved" && r.backupPath ? [r.backupPath] : []))];
  const kept = [...new Set([...recovery, ...results.flatMap(r => r.outcome !== "saved" && r.backupPath ? [r.backupPath] : [])])];
  const paths = [...new Set(results.flatMap(r => r.paths))].filter(p => !backups.includes(p) && !kept.includes(p));
  return <>
    {results.some(r => r.outcome === "saved") && <div role="status"><strong>{t("archive.saved")}</strong><p>{t("archive.restart")}</p></div>}
    {results.filter(r => r.outcome !== "saved").map(r => <div key={r.transferId} role={r.outcome === "cancelled" ? "status" : "alert"}>
      <strong>{t(r.outcome === "uncertain" ? "archive.uncertain" : r.outcome === "cancelled" ? "archive.saveCancelled" : r.outcome === "remoteChanged" ? "archive.remoteTitle" : r.outcome === "metadataChange" ? "archive.metadataTitle" : "archive.saveIo")}</strong>
      {r.detail && <p>{r.detail}</p>}
    </div>)}
    <ArchivePaths paths={backups} backup copyable />
    <ArchiveRecovery paths={kept} />
    <ArchivePaths paths={paths} />
  </>;
}

export function ArchiveCloseCoordinator() {
  const { t } = useI18n();
  const request = useCloseRequests(state => state.queue[0]);
  const archives = useArchiveState(state => state.archives);
  const appExit = useAppExit(state => state.snapshot !== null);
  useEffect(() => useSessionStore.subscribe((current, previous) => {
    if (current.sessions === previous.sessions) return;
    for (const id of Object.keys(useArchiveState.getState().archives)) {
      const next = current.sessions.get(id);
      if (previous.sessions.has(id) && (!next || next.state === "disconnected" || typeof next.state === "object")) loseArchive(id);
    }
  }), []);

  if (appExit) return null;
  if (request) {
    const targets = affected(archives, request.sessionId);
    const waiting = targets.some(([, record]) => record.activity?.kind === "save");
    const dirty = targets.some(([, record]) => hasPendingArchiveWork(record));
    // An earlier success does not make new drafts safe to discard.
    const results = targets.flatMap(([, record]) => archiveCloseResults(record))
      .filter(result => request.activeSaves.has(result.transferId) || result.outcome === "uncertain");
    const recovery = targets.flatMap(([, record]) => record.recoveryPaths);
    const finish = (accepted: boolean) => {
      const { queue } = useCloseRequests.getState();
      if (queue[0] !== request) return;
      useCloseRequests.setState({ queue: queue.slice(1) });
      if (accepted) {
        for (const [id] of targets) closeArchive(id);
        request.onConfirm();
      }
    };
    return <ArchiveConfirm key={`${request.kind}-${request.sessionId ?? "all"}`}
      title={t("archive.closeSessionTitle")}
      confirmLabel={t(dirty ? "archive.discardClose" : "general.close")} danger={dirty} disabled={waiting} onCancel={() => finish(false)} onConfirm={() => finish(true)}>
      {waiting ? <p>{t("archive.closeWaiting")}</p> : !results.length && dirty ? <p>{t("archive.closeBody")}</p> : null}
      <CloseSaveResults results={results} recovery={recovery} />
    </ArchiveConfirm>;
  }
  const lost = Object.entries(archives).find(([, record]) => record.lost);
  if (!lost) return null;
  const [id, record] = lost;
  const waiting = record.activity?.kind === "save";
  const dismiss = () => { if (!waiting) closeArchive(id); };
  const title = t("archive.lostTitle");
  return <Dialog key={id} open aria-modal={true} aria-label={title} title={title} onClose={dismiss} dismissable={!waiting}>
    <div className="cd-stack archive-dialog">
      <code>{record.path}</code>
      <p>{t("archive.lost")}</p>
      {waiting && <p role="status">{t("archive.closeWaiting")}</p>}
      <CloseSaveResults results={archiveCloseResults(record)} recovery={record.recoveryPaths} />
      <div className="cd-actions"><Button data-autofocus="true" onClick={dismiss} disabled={waiting}>{t("general.close")}</Button></div>
    </div>
  </Dialog>;
}
