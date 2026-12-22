// features/sftp/RemoteEditCoordinator.tsx — Coordinates remote temp-file edits

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { readTextFile, stat } from "@tauri-apps/plugin-fs";
import { Dialog } from "../../components/ui/Dialog";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { FileContent, TransferEvent } from "../../lib/types";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { RemoteDiffModal } from "./RemoteDiffModal";
import { protectArchiveClose } from "../archive/ArchiveCloseCoordinator";

function normalizeMtime(value: unknown): number | null {
  if (typeof value === "number") return value;
  if (typeof value === "string") {
    const parsed = Date.parse(value);
    return Number.isNaN(parsed) ? null : parsed;
  }
  if (value instanceof Date) {
    return value.getTime();
  }
  return null;
}

async function readLocalVersion(path: string) {
  const { mtime, size, birthtime, dev, ino } = await stat(path);
  const hash = await tauriInvoke<string>("edit_temp_file_sha256", { path });
  const modified = normalizeMtime(mtime);
  // Compare contents as well as metadata: editors can preserve either one.
  return {
    mtime: modified,
    key: JSON.stringify([modified, size, normalizeMtime(birthtime), dev, ino, hash]),
  };
}

export function RemoteEditCoordinator() {
  const { t } = useI18n();
  const sessions = useRemoteEditStore((state) => state.sessions);
  const promptSessionId = useRemoteEditStore((state) => state.promptSessionId);
  const closingRequested = useRemoteEditStore((state) => state.closingRequested);
  const setPromptSessionId = useRemoteEditStore((state) => state.setPromptSessionId);
  const markDirty = useRemoteEditStore((state) => state.markDirty);
  const markSyncing = useRemoteEditStore((state) => state.markSyncing);
  const markSynced = useRemoteEditStore((state) => state.markSynced);
  const updateMtime = useRemoteEditStore((state) => state.updateMtime);
  const requestCloseProtection = useRemoteEditStore(
    (state) => state.requestCloseProtection,
  );
  const clearCloseProtection = useRemoteEditStore(
    (state) => state.clearCloseProtection,
  );

  const [actionError, setActionError] = useState<string | null>(null);
  const [diffData, setDiffData] = useState<{
    originalText: string;
    modifiedText: string;
    fileName: string;
  } | null>(null);
  const [loadingDiff, setLoadingDiff] = useState(false);
  const knownVersions = useRef(new Map<string, string>());

  const sessionList = useMemo(() => Object.values(sessions), [sessions]);
  const promptSession = promptSessionId ? sessions[promptSessionId] : null;

  useEffect(() => {
    setActionError(null);
    setDiffData(null);
  }, [promptSessionId]);

  useEffect(() => {
    let active = true;
    const pendingPaths = new Set<string>();
    const poll = () => {
      const currentSessions = Object.values(useRemoteEditStore.getState().sessions);
      const currentPaths = new Set(currentSessions.map((session) => session.localPath));
      for (const path of knownVersions.current.keys()) {
        if (!currentPaths.has(path)) knownVersions.current.delete(path);
      }
      for (const session of currentSessions) {
        if (session.syncing || session.dirty || pendingPaths.has(session.localPath)) continue;
        pendingPaths.add(session.localPath);
        void readLocalVersion(session.localPath)
          .then((version) => {
            // Ignore a read started before the session was removed, edited, or synced.
            if (!active || useRemoteEditStore.getState().sessions[session.id] !== session) return;
            const known = knownVersions.current.get(session.localPath);
            const changed = known !== undefined
              ? version.key !== known
              : session.lastKnownMtime !== null && version.mtime !== session.lastKnownMtime;
            if (changed) {
              markDirty(session.id);
            } else if (known === undefined) {
              knownVersions.current.set(session.localPath, version.key);
              updateMtime(session.id, version.mtime);
            }
          })
          .catch(() => {
            // Temp file may have been removed by the editor or OS.
          })
          .finally(() => {
            pendingPaths.delete(session.localPath);
          });
      }
    };
    poll();
    const interval = window.setInterval(poll, 1500);

    return () => {
      active = false;
      window.clearInterval(interval);
    };
  }, [markDirty, updateMtime]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;

    void getCurrentWindow()
      .onCloseRequested((event) => {
        if (protectArchiveClose("window", () => { void getCurrentWindow().close(); })) {
          event.preventDefault();
          return;
        }
        const hasPending = Object.values(useRemoteEditStore.getState().sessions).some(
          (session) => session.dirty || session.syncing,
        );
        if (!hasPending) return;
        event.preventDefault();
        requestCloseProtection();
        const nextDirty = Object.values(useRemoteEditStore.getState().sessions).find(
          (session) => session.dirty,
        );
        if (nextDirty) {
          useRemoteEditStore.getState().setPromptSessionId(nextDirty.id);
        }
      })
      .then((fn) => {
        unlisten = fn;
      });

    return () => {
      unlisten?.();
    };
  }, [requestCloseProtection]);

  useEffect(() => {
    if (!closingRequested) return;
    const nextDirty = sessionList.find((session) => session.dirty);
    if (nextDirty) {
      if (promptSessionId !== nextDirty.id) {
        setPromptSessionId(nextDirty.id);
      }
      return;
    }

    const hasSyncing = sessionList.some((session) => session.syncing);
    if (hasSyncing) return;

    clearCloseProtection();
    void getCurrentWindow().close();
  }, [
    clearCloseProtection,
    closingRequested,
    promptSessionId,
    sessionList,
    setPromptSessionId,
  ]);

  const markCurrentSynced = useCallback((
    id: string,
    localPath: string,
    version: Awaited<ReturnType<typeof readLocalVersion>> | null,
  ) => {
    const state = useRemoteEditStore.getState();
    if (state.sessions[id]?.localPath !== localPath) return;
    if (version) knownVersions.current.set(localPath, version.key);
    else knownVersions.current.delete(localPath);
    markSynced(id, version?.mtime ?? null);
    if (state.promptSessionId === id) setPromptSessionId(null);
  }, [markSynced, setPromptSessionId]);

  const handleUpload = useCallback(async () => {
    if (!promptSession || promptSession.syncing) return;
    const { id, sessionId, localPath, remotePath } = promptSession;
    setActionError(null);
    markSyncing(id, true);

    try {
      const before = await readLocalVersion(localPath);
      await tauriInvoke<void>("sftp_upload", {
        sessionId,
        localPath,
        remotePath,
        onProgress: new Channel<TransferEvent>(),
      });
      const after = await readLocalVersion(localPath);
      if (useRemoteEditStore.getState().sessions[id]?.localPath !== localPath) return;
      if (before.key !== after.key) {
        markSyncing(id, false);
        return;
      }
      markCurrentSynced(id, localPath, after);
    } catch (error) {
      if (useRemoteEditStore.getState().sessions[id]?.localPath !== localPath) return;
      markSyncing(id, false);
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }, [markCurrentSynced, markSyncing, promptSession]);

  const handleDiscard = useCallback(async () => {
    if (!promptSession || promptSession.syncing) return;
    const { id, localPath } = promptSession;
    setActionError(null);
    const version = await readLocalVersion(localPath).catch(() => null);
    if (useRemoteEditStore.getState().sessions[id] === promptSession) {
      markCurrentSynced(id, localPath, version);
    }
  }, [markCurrentSynced, promptSession]);

  const handleOpenDiff = useCallback(async () => {
    if (!promptSession) return;
    setActionError(null);
    setLoadingDiff(true);
    try {
      const localContent = await readTextFile(promptSession.localPath);
      const fileData = await tauriInvoke<FileContent>("sftp_read_file", {
        sessionId: promptSession.sessionId,
        remotePath: promptSession.remotePath,
        maxLines: null,
      });

      setDiffData({
        originalText: fileData.content,
        modifiedText: localContent,
        fileName: promptSession.fileName,
      });
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setLoadingDiff(false);
    }
  }, [promptSession]);

  const handleCancel = useCallback(() => {
    setActionError(null);
    setPromptSessionId(null);
    if (closingRequested) {
      clearCloseProtection();
    }
  }, [clearCloseProtection, closingRequested, setPromptSessionId]);

  return (
    <>
      <Dialog
        open={promptSession !== null && diffData === null}
        onClose={handleCancel}
        title={t("sftp.remoteEdit.title")}
        width="540px"
      >
        {promptSession && (
          <div className="cd-stack">
            <p>
              {closingRequested
                ? t("sftp.remoteEdit.closeMessage")
                : t("sftp.remoteEdit.message", { name: promptSession.fileName })}
            </p>

            {actionError && <div className="error-message" role="alert">{actionError}</div>}

            <div className="cd-actions">
              <Button variant="ghost" onClick={handleCancel}>
                {t("sftp.remoteEdit.cancel")}
              </Button>
              <Button
                variant="secondary"
                onClick={() => void handleOpenDiff()}
                disabled={promptSession.syncing || loadingDiff}
              >
                {loadingDiff ? "Loading Diff..." : "Review Diff"}
              </Button>
              <Button variant="secondary" onClick={() => void handleDiscard()} disabled={promptSession.syncing}>
                {t("sftp.remoteEdit.discard")}
              </Button>
              <Button onClick={() => void handleUpload()} disabled={promptSession.syncing}>
                {promptSession.syncing
                  ? t("sftp.remoteEdit.uploading", { name: promptSession.fileName })
                  : t("sftp.remoteEdit.upload")}
              </Button>
            </div>
          </div>
        )}
      </Dialog>

      {diffData && (
        <RemoteDiffModal
          open={true}
          fileName={diffData.fileName}
          originalText={diffData.originalText}
          modifiedText={diffData.modifiedText}
          onClose={() => setDiffData(null)}
          onSave={() => {
            setDiffData(null);
            void handleUpload();
          }}
          saving={promptSession?.syncing ?? false}
        />
      )}
    </>
  );
}

export { RemoteDiffModal };
