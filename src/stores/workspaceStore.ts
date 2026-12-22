// stores/workspaceStore.ts — Persistent workspace snapshots per profile/user

import { create } from "zustand";
import { persist } from "zustand/middleware";
import type { SearchMode } from "../features/sftp/FilePane";
import type { TerminalId } from "../lib/types";

export type PanelSection =
  | "sftp"
  | "tunnel"
  | "history"
  | "monitoring"
  | "docker"
  | "proxmox"
  | null;
export type MainView = "terminal" | "files" | "editor";

export interface WorkspacePaneSnapshot {
  path: string;
  history: string[];
  historyIndex: number;
}

export interface WorkspaceSftpSnapshot {
  local: WorkspacePaneSnapshot;
  remote: WorkspacePaneSnapshot;
  splitPosition: number;
  searchMode: SearchMode;
  searchQuery: string;
}

export interface WorkspaceSnapshot {
  key: string;
  profileId: string;
  userId: string;
  activeTerminalId: TerminalId | null;
  sftp: WorkspaceSftpSnapshot;
  panelSection: PanelSection;
  panelOpen: boolean;
  panelWidth: number;
  mainView: MainView;
  updatedAt: number;
}

export const PANEL_WIDTH_MIN = 320;
export const PANEL_WIDTH_MAX = 820;
export const PANEL_WIDTH_DEFAULT = 420;

interface WorkspaceStoreState {
  workspaces: Record<string, WorkspaceSnapshot>;
  // Persisted list of workspace keys (profileId:userId) with a live SSH session.
  // Survives app restarts AND crashes (written on every connect/disconnect), so
  // the next launch can reconnect exactly what was open.
  openSessions: string[];
  addOpenSession: (profileId: string, userId: string) => void;
  removeOpenSession: (workspaceKey: string) => void;
  // App-global (NOT per-workspace) state for the independent password manager.
  // The password manager is a top-level section reachable with zero SSH sessions,
  // so its open/closed state must live outside the per-workspace map (which is
  // keyed by an active session's profile/user). When open it takes over the main
  // content area as a full-screen view — it is NOT docked in the per-session rail.
  passwordsViewOpen: boolean;
  setPasswordsViewOpen: (open: boolean) => void;
  agentsViewOpen: boolean;
  setAgentsViewOpen: (open: boolean) => void;
  // User-defined order of the sidebar profile groups, by group key. Keys whose
  // group is currently empty are kept so a folder that temporarily has no
  // profiles reclaims its slot instead of jumping to the end.
  sidebarGroupOrder: string[];
  setSidebarGroupOrder: (keys: string[]) => void;
  favoriteProfileIds: string[];
  toggleFavoriteProfile: (id: string) => void;
  pruneFavoriteProfiles: (existing: ReadonlySet<string>) => void;
  getOrCreateWorkspace: (
    profileId: string,
    userId: string,
  ) => WorkspaceSnapshot;
  setActiveTerminalId: (
    workspaceKey: string,
    terminalId: TerminalId | null,
  ) => void;
  setSftpSnapshot: (
    workspaceKey: string,
    snapshot: Partial<WorkspaceSftpSnapshot>,
  ) => void;
  setPanelSection: (workspaceKey: string, section: PanelSection) => void;
  setPanelOpen: (workspaceKey: string, open: boolean) => void;
  setPanelWidth: (workspaceKey: string, px: number) => void;
  setMainView: (workspaceKey: string, view: MainView) => void;
}

const DEFAULT_PANE_SNAPSHOT: WorkspacePaneSnapshot = {
  path: "",
  history: [],
  historyIndex: -1,
};

const DEFAULT_SFTP_SNAPSHOT: WorkspaceSftpSnapshot = {
  local: { ...DEFAULT_PANE_SNAPSHOT },
  remote: { ...DEFAULT_PANE_SNAPSHOT },
  splitPosition: 50,
  searchMode: "filter",
  searchQuery: "",
};

function createWorkspaceSnapshot(
  profileId: string,
  userId: string,
): WorkspaceSnapshot {
  return {
    key: buildWorkspaceKey(profileId, userId),
    profileId,
    userId,
    activeTerminalId: null,
    sftp: {
      local: { ...DEFAULT_PANE_SNAPSHOT },
      remote: { ...DEFAULT_PANE_SNAPSHOT },
      splitPosition: DEFAULT_SFTP_SNAPSHOT.splitPosition,
      searchMode: DEFAULT_SFTP_SNAPSHOT.searchMode,
      searchQuery: DEFAULT_SFTP_SNAPSHOT.searchQuery,
    },
    panelSection: null,
    panelOpen: false,
    panelWidth: PANEL_WIDTH_DEFAULT,
    mainView: "terminal",
    updatedAt: Date.now(),
  };
}

function clonePaneSnapshot(
  pane?: Partial<WorkspacePaneSnapshot>,
): WorkspacePaneSnapshot {
  return {
    path: pane?.path ?? "",
    history: [...(pane?.history ?? [])],
    historyIndex: pane?.historyIndex ?? -1,
  };
}

export function buildWorkspaceKey(profileId: string, userId: string) {
  return `${profileId}:${userId}`;
}

export const useWorkspaceStore = create<WorkspaceStoreState>()(
  persist(
    (set, get) => ({
      workspaces: {},

      openSessions: [],

      addOpenSession: (profileId, userId) =>
        set((state) => {
          const key = buildWorkspaceKey(profileId, userId);
          if (state.openSessions.includes(key)) return state;
          return { openSessions: [...state.openSessions, key] };
        }),

      removeOpenSession: (workspaceKey) =>
        set((state) => ({
          openSessions: state.openSessions.filter((k) => k !== workspaceKey),
        })),

      passwordsViewOpen: false,

      setPasswordsViewOpen: (open) => set({ passwordsViewOpen: open, agentsViewOpen: false }),

      agentsViewOpen: false,

      setAgentsViewOpen: (open) => set(open
        ? { agentsViewOpen: true, passwordsViewOpen: false }
        : { agentsViewOpen: false }),

      sidebarGroupOrder: [],

      setSidebarGroupOrder: (keys) => set({ sidebarGroupOrder: [...keys] }),

      favoriteProfileIds: [],

      toggleFavoriteProfile: (id) => set(({ favoriteProfileIds }) => ({
        favoriteProfileIds: favoriteProfileIds.includes(id)
          ? favoriteProfileIds.filter((item) => item !== id)
          : [...favoriteProfileIds, id],
      })),

      pruneFavoriteProfiles: (existing) => {
        const { favoriteProfileIds } = get();
        const kept = favoriteProfileIds.filter((id) => existing.has(id));
        if (kept.length !== favoriteProfileIds.length) set({ favoriteProfileIds: kept });
      },

      getOrCreateWorkspace: (profileId, userId) => {
        const key = buildWorkspaceKey(profileId, userId);
        const existing = get().workspaces[key];
        if (existing) {
          return existing;
        }

        const created = createWorkspaceSnapshot(profileId, userId);
        set((state) => ({
          workspaces: {
            ...state.workspaces,
            [key]: created,
          },
        }));
        return created;
      },

      setActiveTerminalId: (workspaceKey, terminalId) =>
        set((state) => {
          const current = state.workspaces[workspaceKey];
          if (!current) return state;
          return {
            workspaces: {
              ...state.workspaces,
              [workspaceKey]: {
                ...current,
                activeTerminalId: terminalId,
                updatedAt: Date.now(),
              },
            },
          };
        }),

      setSftpSnapshot: (workspaceKey, snapshot) =>
        set((state) => {
          const current = state.workspaces[workspaceKey];
          if (!current) return state;
          return {
            workspaces: {
              ...state.workspaces,
              [workspaceKey]: {
                ...current,
                sftp: {
                  ...current.sftp,
                  ...snapshot,
                  local: snapshot.local
                    ? clonePaneSnapshot(snapshot.local)
                    : current.sftp.local,
                  remote: snapshot.remote
                    ? clonePaneSnapshot(snapshot.remote)
                    : current.sftp.remote,
                },
                updatedAt: Date.now(),
              },
            },
          };
        }),

      setPanelSection: (workspaceKey, section) =>
        set((state) => {
          const current = state.workspaces[workspaceKey];
          if (!current) return state;
          return {
            workspaces: {
              ...state.workspaces,
              [workspaceKey]: {
                ...current,
                panelSection: section,
                updatedAt: Date.now(),
              },
            },
          };
        }),

      setPanelOpen: (workspaceKey, open) =>
        set((state) => {
          const current = state.workspaces[workspaceKey];
          if (!current) return state;
          return {
            workspaces: {
              ...state.workspaces,
              [workspaceKey]: {
                ...current,
                panelOpen: open,
                updatedAt: Date.now(),
              },
            },
          };
        }),

      setPanelWidth: (workspaceKey, px) =>
        set((state) => {
          const current = state.workspaces[workspaceKey];
          if (!current) return state;
          const clamped = Math.min(
            PANEL_WIDTH_MAX,
            Math.max(PANEL_WIDTH_MIN, px),
          );
          return {
            workspaces: {
              ...state.workspaces,
              [workspaceKey]: {
                ...current,
                panelWidth: clamped,
                updatedAt: Date.now(),
              },
            },
          };
        }),

      setMainView: (workspaceKey, view) =>
        set((state) => {
          const current = state.workspaces[workspaceKey];
          if (!current) return state;
          return {
            workspaces: {
              ...state.workspaces,
              [workspaceKey]: {
                ...current,
                mainView: view,
                updatedAt: Date.now(),
              },
            },
          };
        }),
    }),
    {
      name: "nexterm-workspaces",
      // passwordsViewOpen is intentionally NOT persisted: the password manager is
      // opened on demand, so the app always starts on the connections view, never
      // cold-starting into the passwords section.
      partialize: (state) => ({
        workspaces: state.workspaces,
        openSessions: state.openSessions,
        sidebarGroupOrder: state.sidebarGroupOrder,
        favoriteProfileIds: state.favoriteProfileIds,
      }),
    },
  ),
);
