import { useEffect } from "react";
import { create } from "zustand";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { useI18n } from "../../lib/i18n";
import type { SessionId } from "../../lib/types";
import { useSessionStore } from "../../stores/sessionStore";
import { ArchiveConfirm, ArchivePaths, ArchiveRecovery } from "./ArchiveFeedback";
import { closeArchive, hasPendingArchiveWork, loseArchive, pathsToCheck, requestArchiveCancel, useArchiveState, type ArchiveRecord } from "./archiveModel";

interface CloseRequest { kind: "window" | "session"; sessionId?: SessionId; onConfirm: () => void }
const useCloseRequests = create<{ queue: CloseRequest[] }>(() => ({ queue: [] }));

function affected(archives: Record<SessionId, ArchiveRecord>, sessionId?: SessionId) {
  return Object.entries(archives).filter(([id]) => sessionId === undefined || sessionId === id);
}

/** Called by the existing native close listener and by the SSH disconnect action. */
export function protectArchiveClose(kind: CloseRequest["kind"], onConfirm: () => void, sessionId?: SessionId): boolean {
  const { queue } = useCloseRequests.getState();
  if (queue.some(item => item.kind === kind && item.sessionId === sessionId)) return true;
  const targets = affected(useArchiveState.getState().archives, sessionId);
  const confirm = targets.some(([, record]) => hasPendingArchiveWork(record) || record.activity?.kind === "save" || record.recoveryPaths.length || record.save?.result.outcome === "uncertain");
  if (!confirm) {
    if (kind === "session" && sessionId) closeArchive(sessionId);
    return false;
  }
  useCloseRequests.setState({ queue: [...queue, { kind, onConfirm, sessionId }] });
  for (const [id, record] of targets) if (record.activity?.kind === "save") requestArchiveCancel(id);
  return true;
}

export function ArchiveCloseCoordinator() {
  const { t } = useI18n();
  const request = useCloseRequests(state => state.queue[0]);
  const archives = useArchiveState(state => state.archives);
  useEffect(() => useSessionStore.subscribe((current, previous) => {
    if (current.sessions === previous.sessions) return;
    for (const id of Object.keys(useArchiveState.getState().archives)) {
      const next = current.sessions.get(id);
      if (previous.sessions.has(id) && (!next || next.state === "disconnected" || typeof next.state === "object")) loseArchive(id);
    }
  }), []);

  if (request) {
    const targets = affected(archives, request.sessionId);
    const waiting = targets.some(([, record]) => record.activity?.kind === "save");
    const uncertain = targets.some(([, record]) => record.save?.result.outcome === "uncertain");
    const recovery = [...new Set(targets.flatMap(([, record]) => record.recoveryPaths))];
    const paths = [...new Set(targets.flatMap(([, record]) => pathsToCheck(record)))].filter(path => !recovery.includes(path));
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
      title={t(request.kind === "session" ? "archive.closeSessionTitle" : "archive.closeWindowTitle")}
      confirmLabel={t("archive.discardClose")} danger disabled={waiting} onCancel={() => finish(false)} onConfirm={() => finish(true)}>
      <p>{t(waiting ? "archive.closeWaiting" : "archive.closeBody")}</p>
      {uncertain && <p role="alert">{t("archive.uncertain")}</p>}
      <ArchiveRecovery paths={recovery} /><ArchivePaths paths={paths} />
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
      <ArchiveRecovery paths={record.recoveryPaths} />
      <ArchivePaths paths={pathsToCheck(record).filter(path => !record.recoveryPaths.includes(path))} />
      <div className="cd-actions"><Button data-autofocus="true" onClick={dismiss} disabled={waiting}>{t("general.close")}</Button></div>
    </div>
  </Dialog>;
}
