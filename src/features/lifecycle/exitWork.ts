import { tauriInvoke } from "../../lib/tauri";
import { isDocDirty, useEditorStore } from "../../stores/editorStore";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { useSessionStore } from "../../stores/sessionStore";
import { hasPendingArchiveWork, isDraftDirty, useArchiveState } from "../archive/archiveModel";

// A new page, not a new React mount, changes ownership of observations.
const instance = crypto.randomUUID();
let sequence = 0;
let lastPayload: string | undefined;

export function exitWork() {
  const archives = Object.values(useArchiveState.getState().archives).filter(record => !record.lost);
  const report = {
    sessions: [...useSessionStore.getState().sessions.keys()],
    archives: archives.flatMap(record => record.view && record.level ? [{
      id: record.view.archiveId, revision: record.level.revision, pending: !!record.level.changes.length,
    }] : []),
    archiveDrafts: archives.map(record => ({
      id: record.view?.archiveId ?? record.token,
      dirty: hasPendingArchiveWork(record) || isDraftDirty(record.draft) || !!record.recoveryPaths.length,
      syncing: !!record.activity,
    })),
    documents: [...useEditorStore.getState().docs.values()].map(doc => ({
      id: doc.exitId, dirty: isDocDirty(doc), syncing: doc.saving,
    })),
    external: Object.values(useRemoteEditStore.getState().sessions).map(({ id, exitId, dirty, syncing }) => ({ id: exitId ?? id, dirty, syncing })),
  };
  const payload = JSON.stringify(report);
  if (payload !== lastPayload) { lastPayload = payload; sequence++; }
  return { ...report, instance, sequence };
}

export function reportExitWork() {
  let sent = 0;
  let active = true;
  const report = () => {
    if (!active) return;
    const work = exitWork();
    if (sent === work.sequence) return;
    sent = work.sequence;
    void tauriInvoke("app_exit_work", { work }).catch(() => {
      if (sent === work.sequence) sent = 0;
    });
  };
  const schedule = () => queueMicrotask(report);
  const stop = [useArchiveState, useEditorStore, useRemoteEditStore, useSessionStore].map(store => store.subscribe(schedule));
  report();
  return () => {
    active = false;
    stop.forEach(unsubscribe => unsubscribe());
  };
}
