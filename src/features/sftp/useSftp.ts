// features/sftp/useSftp.ts — SFTP operations hook
//
// Wraps all Tauri SFTP commands. Manages current remote/local path state,
// navigation, and transfer initiation via Tauri Channels.

import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { tauriInvoke } from "../../lib/tauri";
import { useTransferStore } from "../../stores/transferStore";
import type {
  SessionId,
  FileEntry,
  FileContent,
  SearchResult,
  TransferEvent,
} from "../../lib/types";
import type { PaneState } from "./sftp.types";
import type { WorkspacePaneSnapshot } from "../../stores/workspaceStore";
import { normalizeRemotePath } from "./remotePath";
import { startRemoteListing, type RemoteListingPreview } from "./remoteListing";
import type { CompactRemoteEntry } from "./listingEntries";

const INITIAL_PANE_STATE: PaneState<never> = {
  path: "",
  entries: [],
  loading: false,
  error: null,
  history: [],
  historyIndex: -1,
};

type Pane = "local" | "remote";

interface DirectoryNavigation {
  generation: number;
  path: string;
  pending: boolean;
}

interface UseSftpOptions {
  initialLocalPane?: WorkspacePaneSnapshot;
  initialRemotePane?: WorkspacePaneSnapshot;
}

function toPaneState<T = FileEntry>(snapshot?: WorkspacePaneSnapshot, remote = false): PaneState<T> {
  const path = snapshot?.path ?? "";
  const history = snapshot?.history ?? [];
  return {
    ...INITIAL_PANE_STATE,
    path: remote ? normalizeRemotePath(path) : path,
    history: remote ? history.map(normalizeRemotePath) : [...history],
    historyIndex: snapshot?.historyIndex ?? -1,
  };
}

export function useSftp(sessionId: SessionId, options?: UseSftpOptions) {
  const [sftpInitialized, setSftpInitialized] = useState(false);
  const [initError, setInitError] = useState<string | null>(null);
  const initializingRef = useRef(false);
  // Track init state via ref so the callback never has a stale closure (M2 fix)
  const sftpInitializedRef = useRef(false);
  // Store the remote home directory returned by sftp_open (H2 fix)
  const [remoteHome, setRemoteHome] = useState<string | null>(null);

  const [localPane, setLocalPane] = useState<PaneState>(() =>
    toPaneState(options?.initialLocalPane),
  );
  const [remotePane, setRemotePane] = useState<PaneState<CompactRemoteEntry>>(() =>
    toPaneState<CompactRemoteEntry>(options?.initialRemotePane, true),
  );
  const [remotePreview, setRemotePreview] = useState<RemoteListingPreview | null>(null);
  const remoteListing = useRef<ReturnType<typeof startRemoteListing> | null>(null);
  const stopRemoteListing = useCallback(() => {
    remoteListing.current?.cancel();
    remoteListing.current = null;
  }, []);

  // Progress changes the transfer map, not the actions. Do not re-render the
  // directory panes in response to bytes arriving on the IPC channel.
  const addTransfer = useTransferStore((state) => state.addTransfer);
  const updateProgress = useTransferStore((state) => state.updateProgress);
  const completeTransfer = useTransferStore((state) => state.completeTransfer);
  const failTransfer = useTransferStore((state) => state.failTransfer);

  // A distinct identity also rejects callbacks retained from an earlier visit
  // to the same session (e.g. an old transfer's completion callback).
  const scope = useMemo(() => ({ sessionId }), [sessionId]);
  const activeScope = useRef<typeof scope | null>(null);
  const generation = useRef(0);
  const directoryRequest = useRef({ local: 0, remote: 0 });
  const directoryNavigation = useRef<Partial<Record<Pane, DirectoryNavigation>>>({});
  const visiblePaths = useRef({ local: localPane.path, remote: remotePane.path });
  const canUploadRemote = !!remotePane.path &&
    (!remotePreview || remotePreview.path === remotePane.path);
  const uploadTarget = useRef<string | null>(null);
  useLayoutEffect(() => {
    uploadTarget.current = canUploadRemote ? remotePane.path : null;
  }, [canUploadRemote, remotePane, remotePreview?.path]);

  const getRemoteUploadPath = useCallback(
    () => activeScope.current === scope ? uploadTarget.current : null,
    [scope],
  );
  useLayoutEffect(() => {
    visiblePaths.current = { local: localPane.path, remote: remotePane.path };
  }, [localPane.path, remotePane.path]);

  useLayoutEffect(() => {
    activeScope.current = scope;
    return () => {
      activeScope.current = null;
      generation.current++;
      stopRemoteListing();
      sftpInitializedRef.current = false;
      initializingRef.current = false;
    };
  }, [scope, stopRemoteListing]);

  const initSftp = useCallback(async () => {
    if (activeScope.current !== scope || sftpInitializedRef.current || initializingRef.current) return;
    const startedIn = generation.current;
    initializingRef.current = true;
    setInitError(null);

    try {
      const homePath = await tauriInvoke<string>("sftp_open", { sessionId: scope.sessionId });
      if (generation.current !== startedIn) return;
      sftpInitializedRef.current = true;
      setSftpInitialized(true);
      setRemoteHome(normalizeRemotePath(homePath));
    } catch (err) {
      if (generation.current === startedIn) setInitError(String(err));
    } finally {
      if (generation.current === startedIn) initializingRef.current = false;
    }
  }, [scope]);

  const resetPaneState = useCallback(() => {
    setSftpInitialized(false);
    setInitError(null);
    setRemoteHome(null);
    setRemotePreview(null);
    setRemotePane(toPaneState<CompactRemoteEntry>(options?.initialRemotePane, true));
    setLocalPane(toPaneState(options?.initialLocalPane));
  }, [options?.initialLocalPane, options?.initialRemotePane]);

  /** Reset SFTP state so initSftp can be called again (e.g. after reconnect) */
  const resetSftp = useCallback(() => {
    if (activeScope.current !== scope) return;
    generation.current++;
    stopRemoteListing();
    uploadTarget.current = null;
    sftpInitializedRef.current = false;
    initializingRef.current = false;
    resetPaneState();
  }, [scope, resetPaneState, stopRemoteListing]);

  // Reset before committing the new session so other hooks never see the old
  // initialized flag or panes under the new session ID.
  const [paneScope, setPaneScope] = useState(scope);
  if (paneScope !== scope) {
    setPaneScope(scope);
    resetPaneState();
  }

  // ─── Directory Navigation ──────────────────────────────

  const loadDirectory = useCallback(
    async (
      pane: Pane,
      target: string | (() => Promise<string>),
      position?: number | "refresh",
    ) => {
      if (activeScope.current !== scope) return;
      const startedIn = generation.current;
      const previous = directoryNavigation.current[pane];
      const navigation = position === "refresh" ? undefined : {
        generation: startedIn,
        path: previous?.generation === startedIn ? previous.path : visiblePaths.current[pane],
        pending: true,
      };
      if (navigation) directoryNavigation.current[pane] = navigation;

      const request = ++directoryRequest.current[pane];
      const isCurrent = () => generation.current === startedIn && directoryRequest.current[pane] === request;
      const remote = pane === "remote";
      const setLoadState = (loading: boolean, error: string | null) => {
        if (remote) setRemotePane((prev) => ({ ...prev, loading, error }));
        else setLocalPane((prev) => ({ ...prev, loading, error }));
      };
      if (remote) {
        stopRemoteListing();
        // Event handlers from the previous commit may still be called before
        // React has painted the preview for the new destination.
        if (position !== "refresh") uploadTarget.current = null;
      }
      setLoadState(true, null);

      try {
        const targetPath = typeof target === "string" ? target : await target();
        if (!isCurrent()) return;
        const path = remote ? normalizeRemotePath(targetPath) : targetPath;
        const commit = <T,>(prev: PaneState<T>, entries: T[]): PaneState<T> => {
          if (position === "refresh") return { ...prev, entries, loading: false, error: null };
          const history = position === undefined
            ? [...prev.history.slice(0, prev.historyIndex + 1), path]
            : prev.history;
          return {
            path, entries, loading: false, error: null, history,
            historyIndex: position ?? history.length - 1,
          };
        };
        if (remote) {
          setRemotePreview({ path, entries: [], count: 0 });
          const listing = startRemoteListing(scope.sessionId, path, (preview) => {
            if (isCurrent()) setRemotePreview(preview);
          });
          remoteListing.current = listing;
          const entries = await listing.result;
          if (!isCurrent()) return;
          setRemotePane((prev) => commit(prev, entries));
        } else {
          const entries = await tauriInvoke<FileEntry[]>("list_local_dir", { path });
          if (!isCurrent()) return;
          setLocalPane((prev) => commit(prev, entries));
        }
        if (navigation) navigation.path = path;
      } catch (err) {
        if (!isCurrent()) return;
        setLoadState(false, String(err));
      } finally {
        if (remote && isCurrent()) {
          remoteListing.current = null;
          setRemotePreview(null);
        }
        if (navigation) navigation.pending = false;
      }
    },
    [scope, stopRemoteListing],
  );

  const listRemoteDir = useCallback(
    (path: string) => loadDirectory("remote", path),
    [loadDirectory],
  );

  const navigateRemote = useCallback(
    (path: string) => { void listRemoteDir(path); },
    [listRemoteDir],
  );

  const navigateRemoteUp = useCallback(() => {
    const path = remoteListing.current?.path ?? remotePane.path;
    const parent = path.replace(/\/[^/]+\/?$/, "") || "/";
    void listRemoteDir(parent);
  }, [remotePane.path, listRemoteDir]);

  const goRemoteBack = useCallback(() => {
    const index = remotePane.historyIndex - 1;
    const path = remotePane.history[index];
    if (path) void loadDirectory("remote", path, index);
  }, [remotePane.historyIndex, remotePane.history, loadDirectory]);

  const goRemoteForward = useCallback(() => {
    const index = remotePane.historyIndex + 1;
    const path = remotePane.history[index];
    if (path) void loadDirectory("remote", path, index);
  }, [remotePane.historyIndex, remotePane.history, loadDirectory]);

  const goRemoteHome = useCallback(() => {
    if (remoteHome) void listRemoteDir(remoteHome);
  }, [remoteHome, listRemoteDir]);

  const listLocalDir = useCallback(
    (path: string) => loadDirectory("local", path),
    [loadDirectory],
  );

  const navigateLocal = useCallback(
    (path: string) => { void listLocalDir(path); },
    [listLocalDir],
  );

  const navigateLocalUp = useCallback(() => {
    const parent = localPane.path.replace(/\/[^/]+\/?$/, "") || "/";
    void listLocalDir(parent);
  }, [localPane.path, listLocalDir]);

  const goLocalBack = useCallback(() => {
    const index = localPane.historyIndex - 1;
    const path = localPane.history[index];
    if (path) void loadDirectory("local", path, index);
  }, [localPane.historyIndex, localPane.history, loadDirectory]);

  const goLocalForward = useCallback(() => {
    const index = localPane.historyIndex + 1;
    const path = localPane.history[index];
    if (path) void loadDirectory("local", path, index);
  }, [localPane.historyIndex, localPane.history, loadDirectory]);

  const goLocalHome = useCallback(async () => {
    await loadDirectory("local", async () => {
      try {
        const { homeDir } = await import("@tauri-apps/api/path");
        return await homeDir();
      } catch {
        return "/";
      }
    });
  }, [loadDirectory]);

  const refreshPane = useCallback((pane: Pane) => {
    const navigation = directoryNavigation.current[pane];
    const current = navigation?.generation === generation.current ? navigation : undefined;
    if (current?.pending) return;
    const path = current?.path ?? visiblePaths.current[pane];
    if (path) void loadDirectory(pane, path, "refresh");
  }, [loadDirectory]);

  const refreshRemote = useCallback(() => refreshPane("remote"), [refreshPane]);
  const refreshLocal = useCallback(() => refreshPane("local"), [refreshPane]);

  // Navigation retires callbacks from the old directory, but same-directory
  // refreshes still compete by request ID: the last mutation must refresh too.
  const capturePaneRefresh = useCallback((pane: Pane) => {
    const startedIn = generation.current;
    const navigation = directoryNavigation.current[pane];
    if (navigation?.generation === startedIn && navigation.pending) return () => {};
    return () => {
      if (generation.current === startedIn && directoryNavigation.current[pane] === navigation) {
        refreshPane(pane);
      }
    };
  }, [refreshPane]);

  // ─── File Operations ──────────────────────────────────

  const mkdirRemote = useCallback(
    async (path: string) => {
      const refresh = capturePaneRefresh("remote");
      await tauriInvoke<void>("sftp_mkdir", { sessionId, path });
      refresh();
    },
    [sessionId, capturePaneRefresh],
  );

  const deleteRemote = useCallback(
    async (path: string, recursive = false) => {
      const refresh = capturePaneRefresh("remote");
      await tauriInvoke<void>("sftp_delete", { sessionId, path, recursive });
      refresh();
    },
    [sessionId, capturePaneRefresh],
  );

  const renameRemote = useCallback(
    async (oldPath: string, newPath: string) => {
      const refresh = capturePaneRefresh("remote");
      await tauriInvoke<void>("sftp_rename", {
        sessionId,
        from: oldPath,
        to: newPath,
      });
      refresh();
    },
    [sessionId, capturePaneRefresh],
  );

  const readFile = useCallback(
    async (remotePath: string, maxLines?: number) => {
      return await tauriInvoke<FileContent>("sftp_read_file", {
        sessionId,
        remotePath,
        maxLines: maxLines ?? null,
      });
    },
    [sessionId],
  );

  // ─── Open with External App ────────────────────────────

  const openExternal = useCallback(
    async (
      remotePath: string,
      fileName: string,
      onProgress?: (event: TransferEvent) => void,
    ) => {
      const channel = new Channel<TransferEvent>();
      if (onProgress) {
        channel.onmessage = onProgress;
      }
      await tauriInvoke<void>("sftp_open_external", {
        sessionId,
        remotePath,
        fileName,
        onProgress: channel,
      });
    },
    [sessionId],
  );

  const openWithApp = useCallback(
    async (
      remotePath: string,
      fileName: string,
      appPath: string,
      onProgress?: (event: TransferEvent) => void,
    ) => {
      const channel = new Channel<TransferEvent>();
      if (onProgress) {
        channel.onmessage = onProgress;
      }
      return await tauriInvoke<string>("sftp_open_with_app", {
        sessionId,
        remotePath,
        fileName,
        appPath,
        onProgress: channel,
      });
    },
    [sessionId],
  );

  // ─── Save As & Reveal ────────────────────────────────

  const saveAsAndReveal = useCallback(
    async (
      remotePath: string,
      localPath: string,
      fileName: string,
      onProgress?: (event: TransferEvent) => void,
    ) => {
      const channel = new Channel<TransferEvent>();
      if (onProgress) {
        channel.onmessage = onProgress;
      }
      await tauriInvoke<void>("sftp_save_and_reveal", {
        sessionId,
        remotePath,
        localPath,
        fileName,
        onProgress: channel,
      });
    },
    [sessionId],
  );

  // ─── Recursive Search ─────────────────────────────────

  const searchFiles = useCallback(
    async (
      basePath: string,
      query: string,
      maxDepth?: number,
      maxResults?: number,
    ) => {
      return await tauriInvoke<SearchResult[]>("sftp_search", {
        sessionId,
        basePath,
        query,
        maxDepth: maxDepth ?? 5,
        maxResults: maxResults ?? 100,
      });
    },
    [sessionId],
  );

  // ─── Transfers ────────────────────────────────────────

  const uploadFile = useCallback(
    async (localPath: string, remotePath: string) => {
      const refresh = capturePaneRefresh("remote");
      const channel = new Channel<TransferEvent>();

      channel.onmessage = (message) => {
        switch (message.event) {
          case "started":
            addTransfer({
              id: message.data.transferId,
              fileName: message.data.fileName,
              direction: message.data.direction,
              totalBytes: message.data.totalBytes,
              bytesTransferred: 0,
              status: "active",
            });
            break;
          case "progress":
            updateProgress(
              message.data.transferId,
              message.data.bytesTransferred,
              message.data.totalBytes,
            );
            break;
          case "completed":
            completeTransfer(message.data.transferId);
            refresh();
            break;
          case "failed":
            failTransfer(message.data.transferId, message.data.error);
            break;
        }
      };

      await tauriInvoke<void>("sftp_upload", {
        sessionId,
        localPath,
        remotePath,
        onProgress: channel,
      });
    },
    [
      sessionId,
      addTransfer,
      updateProgress,
      completeTransfer,
      failTransfer,
      capturePaneRefresh,
    ],
  );

  const downloadFile = useCallback(
    async (remotePath: string, localPath: string) => {
      const refresh = capturePaneRefresh("local");
      const channel = new Channel<TransferEvent>();

      channel.onmessage = (message) => {
        switch (message.event) {
          case "started":
            addTransfer({
              id: message.data.transferId,
              fileName: message.data.fileName,
              direction: message.data.direction,
              totalBytes: message.data.totalBytes,
              bytesTransferred: 0,
              status: "active",
            });
            break;
          case "progress":
            updateProgress(
              message.data.transferId,
              message.data.bytesTransferred,
              message.data.totalBytes,
            );
            break;
          case "completed":
            completeTransfer(message.data.transferId);
            refresh();
            break;
          case "failed":
            failTransfer(message.data.transferId, message.data.error);
            break;
        }
      };

      await tauriInvoke<void>("sftp_download", {
        sessionId,
        remotePath,
        localPath,
        onProgress: channel,
      });
    },
    [
      sessionId,
      addTransfer,
      updateProgress,
      completeTransfer,
      failTransfer,
      capturePaneRefresh,
    ],
  );

  const downloadFolder = useCallback(
    async (remotePath: string, localPath: string, conflictPolicy?: string, planId?: string) => {
      const refresh = capturePaneRefresh("local");
      const channel = new Channel<TransferEvent>();

      channel.onmessage = (message) => {
        switch (message.event) {
          case "started":
            addTransfer({
              id: message.data.transferId,
              fileName: message.data.fileName,
              direction: message.data.direction,
              totalBytes: message.data.totalBytes,
              bytesTransferred: 0,
              status: "active",
            });
            break;
          case "progress":
            updateProgress(
              message.data.transferId,
              message.data.bytesTransferred,
              message.data.totalBytes,
            );
            break;
          case "completed":
            completeTransfer(message.data.transferId);
            refresh();
            break;
          case "failed":
            failTransfer(message.data.transferId, message.data.error);
            break;
        }
      };

      await tauriInvoke<void>("sftp_download_folder", {
        sessionId,
        remotePath,
        localPath,
        onProgress: channel,
        conflictPolicy: conflictPolicy ?? null,
        ...(planId && { planId }),
      });
    },
    [
      sessionId,
      addTransfer,
      updateProgress,
      completeTransfer,
      failTransfer,
      capturePaneRefresh,
    ],
  );

  const uploadFolder = useCallback(
    async (localPath: string, remotePath: string, conflictPolicy?: string) => {
      const refresh = capturePaneRefresh("remote");
      const channel = new Channel<TransferEvent>();

      channel.onmessage = (message) => {
        switch (message.event) {
          case "started":
            addTransfer({
              id: message.data.transferId,
              fileName: message.data.fileName,
              direction: message.data.direction,
              totalBytes: message.data.totalBytes,
              bytesTransferred: 0,
              status: "active",
            });
            break;
          case "progress":
            updateProgress(
              message.data.transferId,
              message.data.bytesTransferred,
              message.data.totalBytes,
            );
            break;
          case "completed":
            completeTransfer(message.data.transferId);
            refresh();
            break;
          case "failed":
            failTransfer(message.data.transferId, message.data.error);
            break;
        }
      };

      await tauriInvoke<void>("sftp_upload_folder", {
        sessionId,
        localPath,
        remotePath,
        onProgress: channel,
        conflictPolicy: conflictPolicy ?? null,
      });
    },
    [
      sessionId,
      addTransfer,
      updateProgress,
      completeTransfer,
      failTransfer,
      capturePaneRefresh,
    ],
  );

  return {
    // State
    sftpInitialized,
    initError,
    localPane,
    remotePane,
    remotePreview,
    remoteHome,
    canUploadRemote,
    getRemoteUploadPath,

    // Init
    initSftp,
    resetSftp,

    // Remote navigation
    navigateRemote,
    navigateRemoteUp,
    goRemoteBack,
    goRemoteForward,
    goRemoteHome,
    refreshRemote,
    listRemoteDir,

    // Local navigation
    navigateLocal,
    navigateLocalUp,
    goLocalBack,
    goLocalForward,
    goLocalHome,
    refreshLocal,
    listLocalDir,

    // File ops
    mkdirRemote,
    deleteRemote,
    renameRemote,
    readFile,
    searchFiles,
    openExternal,
    openWithApp,
    saveAsAndReveal,

    // Transfers
    uploadFile,
    downloadFile,
    downloadFolder,
    uploadFolder,
  };
}
