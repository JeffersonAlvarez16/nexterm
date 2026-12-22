// stores/profileStore.ts — Zustand store for connection profiles CRUD
//
// Actions call Tauri backend commands via tauriInvoke wrapper.

import { create } from "zustand";
import type { ConnectionProfile } from "../lib/types";
import { tauriInvoke } from "../lib/tauri";

// Counts profile saves and credential writes, so a slow or queued connection can
// tell whether its server or secret was replaced after it started. Bumped before
// the backend call: the backend changes before the reloaded profiles arrive.
const revisions = new Map<string, number>();
const userKey = (profileId: string, userId: string | null) => `${profileId}:${userId ?? ""}`;
const bump = (key: string) => revisions.set(key, (revisions.get(key) ?? 0) + 1);

export function credentialRevision(profileId: string, userId: string | null): number {
  return (revisions.get(profileId) ?? 0) + (revisions.get(userKey(profileId, userId)) ?? 0);
}

export interface ExportResult {
  count: number;
  permissionsWarning: boolean;
}

export interface ImportResult {
  imported: number;
  skipped: number;
  errors: string[];
}

interface ProfileStoreState {
  profiles: ConnectionProfile[];
  loading: boolean;
  error: string | null;

  loadProfiles: () => Promise<void>;
  saveProfile: (profile: ConnectionProfile) => Promise<string>;
  deleteProfile: (id: string) => Promise<void>;
  storeCredential: (
    profileId: string,
    userId: string | null,
    value: string,
    type?: "password" | "passphrase",
  ) => Promise<void>;
  reorderProfiles: (ids: string[]) => Promise<void>;
  exportProfiles: (
    exportPath: string,
    includeCredentials: boolean,
    exportPassword?: string,
  ) => Promise<ExportResult>;
  importProfiles: (
    importPath: string,
    importPassword?: string,
  ) => Promise<ImportResult>;
  clearError: () => void;
}

export const useProfileStore = create<ProfileStoreState>((set) => ({
  profiles: [],
  loading: false,
  error: null,

  loadProfiles: async () => {
    set({ loading: true, error: null });
    try {
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles, loading: false });
    } catch (err) {
      set({ loading: false, error: String(err) });
    }
  },

  saveProfile: async (profile: ConnectionProfile) => {
    set({ error: null });
    try {
      bump(profile.id);
      const id = await tauriInvoke<string>("save_profile", {
        profileData: profile,
      });
      // Also covers a connection started while the save was in flight.
      bump(id);
      // Reload profiles to sync state
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles });
      return id;
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  deleteProfile: async (id: string) => {
    set({ error: null });
    try {
      await tauriInvoke<void>("delete_profile", { profileId: id });
      // Reload profiles to sync state
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles });
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  storeCredential: async (
    profileId: string,
    userId: string | null,
    value: string,
    type: "password" | "passphrase" = "password",
  ) => {
    bump(userKey(profileId, userId));
    await tauriInvoke<void>("store_credential", {
      profileId,
      userId,
      credentialType: type,
      value,
    });
  },

  reorderProfiles: async (ids: string[]) => {
    set({ error: null });
    try {
      // Optimistic update — reorder locally first
      set((state) => {
        const profileMap = new Map(state.profiles.map((p) => [p.id, p]));
        const reordered = ids
          .map((id) => profileMap.get(id))
          .filter((p): p is ConnectionProfile => p !== undefined);
        return { profiles: reordered };
      });
      await tauriInvoke<void>("reorder_profiles", { profileIds: ids });
    } catch (err) {
      set({ error: String(err) });
      // Reload from backend on error to restore correct order
      try {
        const profiles =
          await tauriInvoke<ConnectionProfile[]>("load_profiles");
        set({ profiles });
      } catch {
        /* ignore reload error */
      }
    }
  },

  exportProfiles: async (
    exportPath: string,
    includeCredentials: boolean,
    exportPassword?: string,
  ) => {
    set({ error: null });
    try {
      return await tauriInvoke<ExportResult>("export_profiles", {
        exportPath,
        includeCredentials,
        exportPassword: exportPassword ?? null,
      });
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  importProfiles: async (importPath: string, importPassword?: string) => {
    set({ error: null });
    try {
      const result = await tauriInvoke<ImportResult>("import_profiles", {
        importPath,
        importPassword: importPassword ?? null,
      });
      // Reload profiles to sync state after import
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles });
      return result;
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  clearError: () => set({ error: null }),
}));
