// features/sftp/RemoteEditCoordinator.tsx — Coordinates remote temp-file edits

import { useCallback, useEffect, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { readTextFile } from "@tauri-apps/plugin-fs";
import { Dialog } from "../../components/ui/Dialog";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { FileContent, TransferEvent } from "../../lib/types";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { RemoteDiffModal } from "./RemoteDiffModal";
import { readLocalVersion } from "./externalVersion";
import { useAppExit } from "../lifecycle/exitModel";

export function RemoteEditCoordinator() {
  const { t } = useI18n();
  const sessions = useRemoteEditStore((state) => state.sessions);
  const promptSessionId = useRemoteEditStore((state) => state.promptSessionId);
  const appExitPending = useAppExit((state) => state.snapshot !== null);
  const setPromptSessionId = useRemoteEditStore((state) => state.setPromptSessionId);
  const markDirty = useRemoteEditStore((state) => state.markDirty);
  const markSyncing = useRemoteEditStore((state) => state.markSyncing);
  const markSynced = useRemoteEditStore((state) => state.markSynced);
  const updateMtime = useRemoteEditStore((state) => state.updateMtime);
  const [actionError, setActionError] = useState<string | null>(null);
  const [diffData, setDiffData] = useState<{
    originalText: string;
    modifiedText: string;
    fileName: string;
  } | null>(null);
  const [loadingDiff, setLoadingDiff] = useState(false);

  const promptSession = promptSessionId ? sessions[promptSessionId] ?? null : null;

  useEffect(() => {
    setActionError(null);
    setDiffData(null);
  }, [promptSessionId]);

  useEffect(() => {
    let active = true;
    const pendingPaths = new Set<string>();
    const poll = () => {
      const currentSessions = Object.values(useRemoteEditStore.getState().sessions);
      for (const session of currentSessions) {
        if (session.syncing || session.dirty || pendingPaths.has(session.localPath)) continue;
        pendingPaths.add(session.localPath);
        void readLocalVersion(session.localPath)
          .then((version) => {
            // Ignore a read started before the session was removed, edited, or synced.
            if (!active || useRemoteEditStore.getState().sessions[session.id] !== session) return;
            const known = session.knownVersion;
            const changed = known !== undefined
              ? version.key !== known
              : session.lastKnownMtime !== null && version.mtime !== session.lastKnownMtime;
            if (changed) {
              markDirty(session.id);
            } else if (known === undefined) {
              updateMtime(session.id, version.mtime, version.key);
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

  const markCurrentSynced = useCallback((
    id: string,
    localPath: string,
    version: Awaited<ReturnType<typeof readLocalVersion>> | null,
  ) => {
    const state = useRemoteEditStore.getState();
    if (state.sessions[id]?.localPath !== localPath) return;
    markSynced(id, version?.mtime ?? null, version?.key);
    if (state.promptSessionId === id) setPromptSessionId(null);
  }, [markSynced, setPromptSessionId]);

  const handleUpload = useCallback(async () => {
    if (useAppExit.getState().snapshot || !promptSession || promptSession.syncing) return;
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
  }, [setPromptSessionId]);

  return (
    <>
      <Dialog
        open={!appExitPending && promptSession !== null && diffData === null}
        onClose={handleCancel}
        title={t("sftp.remoteEdit.title")}
        width="540px"
      >
        {promptSession && (
          <div className="cd-stack">
            <p>{t("sftp.remoteEdit.message", { name: promptSession.fileName })}</p>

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

      {!appExitPending && diffData && (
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
