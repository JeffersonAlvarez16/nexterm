// stores/profileStore.ts — Zustand store for connection profiles CRUD
//
// Actions call Tauri backend commands via tauriInvoke wrapper.

import { create } from "zustand";
import type { ConnectionProfile } from "../lib/types";
import { tauriInvoke } from "../lib/tauri";

// In-flight saves are unsafe even before their IPC result arrives. Revisions
// track acknowledged profile changes and credential writes that may have started.
const pendingSaves = new Map<string, { count: number; overlapped: boolean }>();
const unconfirmedTargets = new Set<string>();
const revisions = new Map<string, number>();
let profilesVersion = 0;

export function isProfileTargetUnconfirmed(id: string): boolean {
  return pendingSaves.has(id) || unconfirmedTargets.has(id);
}

async function refreshProfiles() {
  const version = profilesVersion;
  const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
  // An older IPC response must not overwrite a newer acknowledged write.
  if (version !== profilesVersion) return;
  for (const id of unconfirmedTargets) {
    if (!pendingSaves.has(id)) unconfirmedTargets.delete(id);
  }
  useProfileStore.setState({ profiles });
}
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
      await refreshProfiles();
      set({ loading: false });
    } catch (err) {
      set({ loading: false, error: String(err) });
    }
  },

  saveProfile: async (profile: ConnectionProfile) => {
    set({ error: null });
    const pending = pendingSaves.get(profile.id) ?? { count: 0, overlapped: false };
    if (pending.count++) pending.overlapped = true;
    pendingSaves.set(profile.id, pending);
    profilesVersion++;
    try {
      const id = await tauriInvoke<string>("save_profile", { profileData: profile });
      bump(id);
      // Overlapping writes need readback to distinguish commit order from reply order.
      if (pending.overlapped) unconfirmedTargets.add(id);
      else unconfirmedTargets.delete(id);
      // Publish the acknowledged target immediately, without waiting for the
      // backend's full refresh (which fills in canonical metadata and ordering).
      const saved = { ...profile, id };
      set(({ profiles }) => {
        const index = profiles.findIndex((item) => item.id === id);
        return {
          profiles: index < 0 ? [...profiles, saved] : profiles.map((item, i) => i === index ? saved : item),
        };
      });
      return id;
    } catch (err) {
      // A native failure can be a partial save (e.g. after a vault cleanup error).
      // Don't use the old target until a read confirms what was actually saved.
      unconfirmedTargets.add(profile.id);
      bump(profile.id);
      set({ error: String(err) });
      throw err;
    } finally {
      if (--pending.count === 0) pendingSaves.delete(profile.id);
      const version = ++profilesVersion;
      void refreshProfiles().catch((err) => {
        if (version === profilesVersion && !useProfileStore.getState().error) set({ error: String(err) });
      });
    }
  },

  deleteProfile: async (id: string) => {
    set({ error: null });
    profilesVersion++;
    try {
      await tauriInvoke<void>("delete_profile", { profileId: id });
      profilesVersion++;
      await refreshProfiles();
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
    profilesVersion++;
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
      profilesVersion++;
    } catch (err) {
      set({ error: String(err) });
      // Reload from backend on error to restore correct order
      try {
        await refreshProfiles();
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
    profilesVersion++;
    try {
      const result = await tauriInvoke<ImportResult>("import_profiles", {
        importPath,
        importPassword: importPassword ?? null,
      });
      profilesVersion++;
      await refreshProfiles();
      return result;
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  clearError: () => set({ error: null }),
}));
