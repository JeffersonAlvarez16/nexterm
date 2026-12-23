import { useEffect, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { tauriInvoke } from "../../lib/tauri";
import type { SessionInfo } from "../../lib/types";
import { useSessionStore } from "../../stores/sessionStore";
import { useTerminal } from "../terminal/useTerminal";

/** Adopt backend-owned sessions, including those registered with no webview. */
export function useBackendSessions(): boolean {
  const { disposeSessionTerminals } = useTerminal();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    let mounted = true;
    let unlisten: UnlistenFn | undefined;
    let revision = 0;
    const sync = async () => {
      const current = ++revision;
      const before = useSessionStore.getState().sessions;
      try {
        const rows = await tauriInvoke<SessionInfo[]>("list_sessions");
        if (!mounted || current !== revision) return;
        for (const row of rows ?? []) {
          const store = useSessionStore.getState();
          const existing = store.sessions.get(row.id);
          if (row.state === "connected") {
            // Do not resurrect an entry the desktop closed during the IPC.
            if (existing || before.has(row.id)) continue;
            store.addSession({
              id: row.id, profileId: row.profileId, profileName: row.profileName,
              host: row.host, port: row.port, userId: row.userId, username: row.username,
              state: "connected", connectedAt: Date.now(), terminals: [], activeTerminalId: null,
            }, { adopt: true });
          } else if (row.state === "disconnected" && existing?.state === "connected") {
            store.updateSessionState(row.id, "disconnected");
            disposeSessionTerminals(row.id);
            store.clearSessionTerminals(row.id);
          }
        }
      } catch {
        // Legacy restore remains available if native inventory cannot be read.
      } finally {
        if (mounted && current === revision) setReady(true);
      }
    };

    void (async () => {
      // Register first: the first inventory read covers anything that happened
      // before listening, and a later notification supersedes a stale snapshot.
      try {
        const off = await listen("remote-session-changed", () => { void sync(); });
        if (!mounted) { off(); return; }
        unlisten = off;
      } catch {
        // A one-time inventory snapshot still supports adoption after reload.
      }
      if (mounted) await sync();
    })();

    return () => {
      mounted = false;
      unlisten?.();
    };
  }, [disposeSessionTerminals]);

  return ready;
}
