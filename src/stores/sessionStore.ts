// stores/sessionStore.ts — Zustand store for active SSH sessions
//
// Manages connection state, active sessions, terminal tabs per session.

import { create } from "zustand";
import type { SessionId, SessionState, TerminalId } from "../lib/types";
import { buildWorkspaceKey, useWorkspaceStore } from "./workspaceStore";

export interface StartupPreview {
  sessionId: SessionId;
  commands: string[];
  profileName?: string;
}

export interface TerminalTab {
  id: TerminalId;
  label: string;
  sessionId: SessionId;
  /** Stable key for React rendering — never changes after creation.
   *  The `id` field may change (pending → real UUID), but this key stays constant
   *  to prevent React from unmounting/remounting the TerminalView DOM. */
  reactKey: string;
}

export interface SessionEntry {
  id: SessionId;
  profileId: string;
  profileName: string;
  /** Presentation only, scoped to this open SSH session. */
  displayName?: string;
  host: string;
  userId: string;
  username: string;
  port: number;
  connectedAt: number; // Date.now() timestamp
  state: SessionState;
  terminals: TerminalTab[];
  activeTerminalId: TerminalId | null;
}

interface SessionStoreState {
  sessions: Map<string, SessionEntry>;
  activeSessionId: string | null;
  startupPreview: StartupPreview | null;

  addSession: (session: SessionEntry, options?: { adopt?: boolean }) => void;
  removeSession: (sessionId: string) => void;
  setActiveSession: (sessionId: string | null) => void;
  updateSessionState: (sessionId: string, state: SessionState) => void;
  renameSession: (sessionId: string, name: string) => void;
  clearSessionTerminals: (sessionId: string) => void;
  setStartupPreview: (preview: StartupPreview) => void;
  clearStartupPreview: () => void;

  // Terminal tab management
  addTerminalTab: (sessionId: string, tab: TerminalTab) => void;
  removeTerminalTab: (sessionId: string, terminalId: string) => void;
  replaceTerminalTab: (
    sessionId: string,
    oldId: string,
    newTab: TerminalTab,
  ) => void;
  renameTerminalTab: (
    sessionId: string,
    terminalId: string,
    label: string,
  ) => void;
  setActiveTerminal: (sessionId: string, terminalId: string | null) => void;
}

export const useSessionStore = create<SessionStoreState>((set) => ({
  sessions: new Map(),
  activeSessionId: null,
  startupPreview: null,

  addSession: (session, { adopt = false } = {}) =>
    set((state) => {
      // Discovery may race a desktop connect completing its normal setup.
      if (adopt && state.sessions.has(session.id)) return state;
      const next = new Map(state.sessions);
      next.set(session.id, session);
      // Ensure the workspace snapshot exists so panel/terminal state is ready.
      useWorkspaceStore
        .getState()
        .getOrCreateWorkspace(session.profileId, session.userId);
      // Adoption is not a new desktop connect. Don't schedule a new login or
      // a startup preview at the next application launch for a phone-opened tab.
      if (adopt) return { sessions: next };
      useWorkspaceStore
        .getState()
        .addOpenSession(session.profileId, session.userId);
      return { sessions: next, activeSessionId: session.id };
    }),

  removeSession: (sessionId) =>
    set((state) => {
      const closing = state.sessions.get(sessionId);
      const next = new Map(state.sessions);
      next.delete(sessionId);
      if (closing) {
        // Only drop the persisted restore entry when no OTHER live session
        // shares the same profile/user identity.
        const stillOpen = [...next.values()].some(
          (s) =>
            s.profileId === closing.profileId && s.userId === closing.userId,
        );
        if (!stillOpen) {
          useWorkspaceStore
            .getState()
            .removeOpenSession(
              buildWorkspaceKey(closing.profileId, closing.userId),
            );
        }
      }
      const activeSessionId =
        state.activeSessionId === sessionId
          ? (next.keys().next().value ?? null)
          : state.activeSessionId;

      const startupPreview =
        state.startupPreview?.sessionId === sessionId
          ? null
          : state.startupPreview;

      return { sessions: next, activeSessionId, startupPreview };
    }),

  setActiveSession: (sessionId) =>
    set((state) => {
      if (!sessionId) {
        return { activeSessionId: null };
      }

      const entry = state.sessions.get(sessionId);
      if (!entry) {
        return { activeSessionId: sessionId };
      }

      const workspace = useWorkspaceStore
        .getState()
        .getOrCreateWorkspace(entry.profileId, entry.userId);

      const restoredTerminalId = workspace.activeTerminalId;
      const next = new Map(state.sessions);
      if (
        restoredTerminalId &&
        restoredTerminalId !== entry.activeTerminalId &&
        entry.terminals.some((terminal) => terminal.id === restoredTerminalId)
      ) {
        next.set(sessionId, {
          ...entry,
          activeTerminalId: restoredTerminalId,
        });
      }

      return {
        sessions: next,
        activeSessionId: sessionId,
      };
    }),

  renameSession: (sessionId, name) =>
    set((state) => {
      const session = state.sessions.get(sessionId);
      if (!session) return state;
      const displayName = name.trim() || undefined;
      if (session.displayName === displayName) return state;
      const sessions = new Map(state.sessions);
      sessions.set(sessionId, { ...session, displayName });
      return { sessions };
    }),

  updateSessionState: (sessionId, newState) =>
    set((state) => {
      const entry = state.sessions.get(sessionId);
      if (!entry) return state;
      const next = new Map(state.sessions);
      next.set(sessionId, { ...entry, state: newState });
      return { sessions: next };
    }),

  // Drops the terminal tabs of a session whose transport died while keeping the
  // entry (and its persisted openSessions key) so the user can reconnect it.
  clearSessionTerminals: (sessionId) =>
    set((state) => {
      const entry = state.sessions.get(sessionId);
      if (!entry) return state;
      const next = new Map(state.sessions);
      next.set(sessionId, { ...entry, terminals: [], activeTerminalId: null });
      useWorkspaceStore
        .getState()
        .setActiveTerminalId(
          buildWorkspaceKey(entry.profileId, entry.userId),
          null,
        );
      return { sessions: next };
    }),

  setStartupPreview: (preview) =>
    set((state) =>
      // Do not clobber an unresolved preview for a different session: the user
      // must resolve (confirm/skip) the visible one first so no connect's
      // commands are silently dropped.
      state.startupPreview &&
      state.startupPreview.sessionId !== preview.sessionId
        ? state
        : { startupPreview: preview },
    ),

  clearStartupPreview: () => set({ startupPreview: null }),

  addTerminalTab: (sessionId, tab) =>
    set((state) => {
      const entry = state.sessions.get(sessionId);
      if (!entry) return state;
      const next = new Map(state.sessions);
      const activeTerminalId = tab.id;
      next.set(sessionId, {
        ...entry,
        terminals: [...entry.terminals, tab],
        activeTerminalId,
      });
      useWorkspaceStore
        .getState()
        .setActiveTerminalId(
          buildWorkspaceKey(entry.profileId, entry.userId),
          activeTerminalId,
        );
      return { sessions: next };
    }),

  // M3 fix: Atomic tab replacement — swaps oldId with newTab in a single state update
  // to avoid the visual flash caused by remove+add as two separate updates.
  replaceTerminalTab: (sessionId, oldId, newTab) =>
    set((state) => {
      const entry = state.sessions.get(sessionId);
      if (!entry) return state;
      const next = new Map(state.sessions);
      const terminals = entry.terminals.map((t) =>
        t.id === oldId ? newTab : t,
      );
      const activeTerminalId =
        entry.activeTerminalId === oldId ? newTab.id : entry.activeTerminalId;
      next.set(sessionId, { ...entry, terminals, activeTerminalId });
      useWorkspaceStore
        .getState()
        .setActiveTerminalId(
          buildWorkspaceKey(entry.profileId, entry.userId),
          activeTerminalId,
        );
      return { sessions: next };
    }),

  removeTerminalTab: (sessionId, terminalId) =>
    set((state) => {
      const entry = state.sessions.get(sessionId);
      if (!entry) return state;
      const next = new Map(state.sessions);
      const terminals = entry.terminals.filter((t) => t.id !== terminalId);
      const activeTerminalId =
        entry.activeTerminalId === terminalId
          ? (terminals[terminals.length - 1]?.id ?? null)
          : entry.activeTerminalId;
      next.set(sessionId, { ...entry, terminals, activeTerminalId });
      useWorkspaceStore
        .getState()
        .setActiveTerminalId(
          buildWorkspaceKey(entry.profileId, entry.userId),
          activeTerminalId,
        );
      return { sessions: next };
    }),

  // Labels are session-scoped only: terminals do not survive a restart, so there is
  // nothing to persist. A blank label is rejected so a tab can never become nameless.
  renameTerminalTab: (sessionId, terminalId, label) =>
    set((state) => {
      const entry = state.sessions.get(sessionId);
      if (!entry) return state;
      const trimmed = label.trim();
      if (!trimmed) return state;
      const next = new Map(state.sessions);
      next.set(sessionId, {
        ...entry,
        terminals: entry.terminals.map((t) =>
          t.id === terminalId ? { ...t, label: trimmed } : t,
        ),
      });
      return { sessions: next };
    }),

  setActiveTerminal: (sessionId, terminalId) =>
    set((state) => {
      const entry = state.sessions.get(sessionId);
      if (!entry) return state;
      const next = new Map(state.sessions);
      next.set(sessionId, { ...entry, activeTerminalId: terminalId });
      useWorkspaceStore
        .getState()
        .setActiveTerminalId(
          buildWorkspaceKey(entry.profileId, entry.userId),
          terminalId,
        );
      return { sessions: next };
    }),
}));
